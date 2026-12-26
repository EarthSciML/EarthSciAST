"""The programs of an operator over a list of cells or columns given at run time."""

from __future__ import annotations

from collections.abc import Sequence
from functools import cached_property
from typing import TYPE_CHECKING, Any, Literal

import numpy as np

from ..array_program.lanes import LaneAxes, restrict_to_lanes
from ..array_program.targets import LaneTarget
from ..error_handling import RANGE_BOX_INVALID
from ..errors import RangeRestrictionError, SimulationError
from .forcing import ForcingSet
from .lanes import LaneKind, LaneTimes, lane_axes, lane_extents
from .programs import Program, RhsProgram, _length, _vector
from .runtime import require_jax

if TYPE_CHECKING:
    from .emit import Fragment
    from .faults import FaultRecord, ProgramFaultError


class LaneProgram(Program):
    """An operator over ``capacity`` lanes, each one cell or one column.

    The fragment is ``f(u, aux, p, t, forcing, cells, active)``. ``cells`` is
    ``int32[number of lane sets, capacity]``, global indices counted from one;
    ``t`` is one time, or ``[capacity]`` with ``times="per_lane"``. ``active`` is
    ``bool[capacity]`` and may be left out where every lane is in use: a lane that
    is not has the derivative zero and fails no check, whatever its cell and state
    are. Every field of the record of checks has a leading lane axis.

    What depends on the time is computed at each lane's own time. The buffers of the
    forcing set are the same for every lane: an interpolation between two of them is
    at the lane's time, and which two they are is the caller's choice.
    """

    def __init__(
        self, op: RhsProgram, axes: LaneAxes, target: LaneTarget, extents: Sequence[int]
    ) -> None:
        super().__init__(restrict_to_lanes(op.program, axes, target, extents), op.source)
        self.sets = target.sets
        self.capacity = target.capacity
        self.times = target.times
        self._extents = tuple(extents)

    def __call__(
        self,
        u: Any,
        aux: Any,
        p: Any,
        t: Any,
        forcing: ForcingSet,
        cells: Any,
        active: Any = None,
    ) -> Any:
        """The derivative of each lane in the layout of ``u``. Raises the first check
        that a lane in use fails, naming the lane and its cell."""
        used = np.ones(self.capacity, bool) if active is None else np.asarray(active, bool)
        if used.shape != (self.capacity,):
            raise SimulationError(
                f"`active` has one entry for each of the {self.capacity} lanes and is given "
                f"with the shape {used.shape}"
            )
        time = np.asarray(t, dtype=np.float64)
        wanted = (self.capacity,) if self.times == "per_lane" else ()
        if time.shape != wanted:
            raise SimulationError(
                f"`t` has the shape {wanted} in a program with times={self.times!r} and is given "
                f"with the shape {time.shape}"
            )
        held = np.asarray(cells)
        if held.shape != (len(self.sets), self.capacity):
            raise SimulationError(
                f"`cells` has the shape {(len(self.sets), self.capacity)}, one row for each lane "
                f"set and one column for each lane, and is given with the shape {held.shape}"
            )
        held = check_cells(self.sets, self._extents, held, used)
        return self._run(u, aux, p, time, forcing, held, used, cells=held)

    def fault(self, checks: FaultRecord, cells: Any) -> ProgramFaultError | None:
        """The error that a record of the fragment stands for, or ``None``: that of
        the first lane with one, naming the lane and its cell. Runs on the host."""
        from .faults import first_fault

        return first_fault(self.program, checks, cells)


class CellProgram(Program):
    """An operator at a list of cells, on buffers over the whole domain.

    The fragment is ``f(du, u, aux, p, t, forcing, cells, count)`` and returns
    ``du`` with the listed cells replaced. ``cells`` is ``int32[number of cell
    sets, capacity]``, of which the first ``count`` are evaluated.
    """

    def __init__(
        self, op: RhsProgram, axes: LaneAxes, target: LaneTarget, extents: Sequence[int]
    ) -> None:
        super().__init__(op.program, op.source)
        #: The program that evaluates one batch.
        self.lanes = LaneProgram(op, axes, target, extents)
        self.sets = target.sets
        self.capacity = target.capacity
        self._axes = axes
        self._extents = tuple(extents)

    def fragment_with(
        self, *, fold: Literal["sequential", "tree", "device"] = "sequential"
    ) -> Fragment:
        """:attr:`fragment` with another order of its reductions."""
        from .emit import EmitOptions
        from .emit_cells import CellFragment

        return CellFragment(self.program, self.lanes.program, self._axes, EmitOptions(fold=fold))

    @cached_property
    def _compiled(self) -> Any:
        import jax

        return jax.jit(self.fragment, donate_argnums=(0,))

    def __call__(
        self,
        u: Any,
        aux: Any,
        p: Any,
        t: Any,
        forcing: ForcingSet,
        cells: Any,
        du: Any = None,
    ) -> Any:
        """A copy of ``du``, or of zeros, with the derivative at each of ``cells``, an
        integer array of any number of columns. Raises the first check that fails."""
        given = np.asarray(cells)
        if given.ndim != 2 or len(given) != len(self.sets):
            raise SimulationError(
                f"`cells` has one row for each of the {len(self.sets)} cell sets and one column "
                f"for each cell, and is given with the shape {given.shape}"
            )
        given = check_cells(self.sets, self._extents, given)
        held = np.zeros(self.n_states) if du is None else du
        found: Any = _vector("du", held, self.n_states, self.state_type)
        require_jax()
        import jax

        state = (
            _vector("u", u, self.n_states, self.state_type),
            _vector("aux", aux, _length(self.aux_layout), self.aux_type),
        )
        parameters = self.checked_arguments(p, forcing)
        time = np.asarray(t, dtype=np.float64)
        if not given.shape[1]:
            return found.copy()
        # Donate only our own buffer, even when du aliases u on the host.
        found = jax.device_put(found, may_alias=False)
        shared = jax.device_put((*state, parameters, time, forcing.buffers))
        for start in range(0, given.shape[1], self.capacity):
            part = given[:, start : start + self.capacity]
            count = part.shape[1]
            batch = np.pad(part, [(0, 0), (0, self.capacity - count)], mode="edge")
            found, checks = self._compiled(found, *shared, batch, np.int64(count))
            fault = self.lanes.fault(checks, batch)
            if fault is not None:
                raise fault
        return np.array(found)


def check_cells(
    sets: Sequence[str], extents: Sequence[int], cells: np.ndarray, used: Any = slice(None)
) -> np.ndarray:
    """``cells`` as the fragment takes them. Raises for one in use that lies outside
    the domain."""
    if cells.size and not np.issubdtype(cells.dtype, np.integer):
        raise SimulationError(f"`cells` holds integers and is given with type {cells.dtype}")
    for name, extent, row in zip(sets, extents, cells):
        beyond = row[used][(row[used] < 1) | (row[used] > extent)]
        if beyond.size:
            raise SimulationError(
                f"`cells` holds the index {beyond[0]} of '{name}', which is not in 1..{extent}"
            )
    return cells.astype(np.int32)


def _target(
    op: RhsProgram, kind: LaneKind, sets: Sequence[str], capacity: int, times: LaneTimes
) -> tuple[LaneAxes, LaneTarget, tuple[int, ...]]:
    """The states of ``op`` that fit the lanes asked for, and the lanes."""
    if kind not in ("cells", "columns"):
        raise ValueError(f"the kind of lanes is 'cells' or 'columns', not {kind!r}")
    if times not in ("shared", "per_lane"):
        raise ValueError(f"`times` is 'shared' or 'per_lane', not {times!r}")
    if capacity < 1:
        raise ValueError(f"a program has at least one lane, not {capacity}")
    extents = lane_extents(op.source.prepared, sets)
    axes = lane_axes(op.source.prepared, (*op.state_layout, *op.aux_layout), kind, sets)
    if not any(block.name in axes for block in op.state_layout):
        raise RangeRestrictionError(
            RANGE_BOX_INVALID,
            f"no state this program writes fits lanes of {kind} over ({', '.join(sets)})",
            index_set=next(iter(sets), None),
        )
    return axes, LaneTarget(tuple(sets), int(capacity), times), extents


def lanes(
    op: RhsProgram,
    kind: LaneKind,
    sets: Sequence[str],
    *,
    capacity: int,
    times: LaneTimes = "shared",
) -> LaneProgram:
    """``op`` over ``capacity`` lanes along the index sets ``sets``.

    A rule that reads another cell, or for ``"columns"`` another column, is
    ``compiler_refused_rule``. A state that does not fit the lanes and is read is
    ``range_box_invalid``.
    """
    return LaneProgram(op, *_target(op, kind, sets, capacity, times))


def cell_program(op: RhsProgram, sets: Sequence[str], *, capacity: int = 64) -> CellProgram:
    """``op`` at a list of cells along ``sets``, ``capacity`` cells at a time."""
    return CellProgram(op, *_target(op, "columns", sets, capacity, "shared"))
