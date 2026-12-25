"""The programs of an operator over a list of cells or columns given at run time."""

from __future__ import annotations

from collections.abc import Sequence

from .lanes import LaneKind, LaneTimes
from .programs import Program, RhsProgram, not_provided


class LaneProgram(Program):
    """An operator over ``capacity`` lanes, each one cell or one column.

    The fragment is ``f(u, aux, p, t, forcing, cells)``. ``cells`` is
    ``int32[number of lane sets, capacity]``, global indices counted from one;
    ``t`` is one time, or ``[capacity]`` with ``times="per_lane"``. Every field
    of the record of checks has a leading lane axis.
    """


class CellProgram(Program):
    """An operator at a list of cells, on buffers over the whole domain.

    The fragment is ``f(du, u, aux, p, t, forcing, cells, count)`` and returns
    ``du`` with the listed cells replaced. ``cells`` is ``int32[number of cell
    sets, capacity]``, of which the first ``count`` are evaluated.
    """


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
    raise not_provided("lanes")


def cell_program(op: RhsProgram, sets: Sequence[str], *, capacity: int = 64) -> CellProgram:
    """``op`` at a list of cells along ``sets``, ``capacity`` cells at a time."""
    raise not_provided("cell_program")
