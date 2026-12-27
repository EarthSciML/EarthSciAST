"""The record a compiled program returns of the first check that failed."""

from __future__ import annotations

from collections.abc import Sequence
from typing import Any, NamedTuple

import jax
import jax.numpy as jnp
import numpy as np

from ..array_program.nodes import MAX_CHECK_DETAILS, ArrayProgram, Check, Shape
from ..array_program.targets import LaneTarget
from ..errors import SimulationError


class ProgramFaultError(SimulationError):
    """A check of a compiled program that failed. ``code`` is the check's."""

    def __init__(self, code: str, message: str) -> None:
        self.code = code
        super().__init__(f"{code}: {message}")


class FaultRecord(NamedTuple):
    """The first failed check of one evaluation. The shapes are fixed, so a loop
    can carry a record. In a program over lanes every field has a leading lane
    axis, and each lane has its own record."""

    #: ``int32``: the check's position in the program, or -1.
    index: jax.Array  # type: ignore[assignment]
    #: ``int64``: the row-major position of the first element that failed it.
    element: jax.Array
    #: ``int64[4]``: the subscripts the message shows.
    details: jax.Array


def _lanes(program: ArrayProgram) -> Shape:
    """The leading axes of every field of a program's record."""
    target = program.target
    return (target.capacity,) if isinstance(target, LaneTarget) else ()


def no_fault(lanes: Shape = ()) -> FaultRecord:
    """The record of an evaluation in which every check held."""
    return FaultRecord(
        jnp.full(lanes, -1, jnp.int32),
        jnp.zeros(lanes, jnp.int64),
        jnp.zeros((*lanes, MAX_CHECK_DETAILS), jnp.int64),
    )


def collect_faults(program: ArrayProgram, values: Sequence[jax.Array]) -> FaultRecord:
    """The record for the program's checks. ``values`` are those of its block."""
    lanes = _lanes(program)
    record = no_fault(lanes)
    for index, check in enumerate(program.checks):
        record = combine_faults(record, _check_record(index, check, values, lanes))
    return record


def _check_record(
    index: int, check: Check, values: Sequence[jax.Array], lanes: Shape
) -> FaultRecord:
    """The record for one check."""
    held = no_fault(lanes)
    tripped = values[check.tripped]
    if tripped.size == 0:
        return held
    shape = tripped.shape or lanes

    def by_lane(value: jax.Array) -> jax.Array:
        """One row of elements per lane, or one row."""
        return jnp.reshape(jnp.broadcast_to(value, shape), (*lanes, -1))

    tripped = by_lane(tripped)
    # The first of the largest elements is the first that is true.
    element = jnp.argmax(tripped, axis=-1).astype(jnp.int64)
    details = held.details
    for k, value in enumerate(check.details):
        shown = jnp.take_along_axis(by_lane(values[value]), element[..., None], axis=-1)
        details = details.at[..., k].set(shown[..., 0])
    failed = FaultRecord(jnp.full(lanes, index, jnp.int32), element, details)
    return _choose(jnp.any(tripped, axis=-1), failed, held)


def _choose(condition: jax.Array, first: FaultRecord, second: FaultRecord) -> FaultRecord:
    return FaultRecord(
        jnp.where(condition, first.index, second.index),
        jnp.where(condition, first.element, second.element),
        jnp.where(condition[..., None], first.details, second.details),
    )


def faults_where(active: jax.Array, record: FaultRecord) -> FaultRecord:
    """``record`` without the faults of the lanes that are not ``active``."""
    return _choose(jnp.asarray(active, bool), record, no_fault(record.index.shape))


def combine_faults(first: FaultRecord, second: FaultRecord) -> FaultRecord:
    """The earlier of two records: ``first`` if it holds a fault, else
    ``second``. Traceable, and elementwise over lanes."""
    return _choose(first.index >= 0, first, second)


def first_fault(
    program: ArrayProgram, record: FaultRecord, cells: Any = None
) -> ProgramFaultError | None:
    """The exception a record stands for, or ``None``. Runs on the host. Of a
    record with a leading axis, this is the fault of the first lane that has one,
    and the message names the lane, counted from zero. Given the ``cells`` of a
    program over lanes, it names the lane's cell of the whole domain too."""
    failed = np.asarray(record.index) >= 0
    if not failed.any():
        return None
    lane = np.unravel_index(int(np.argmax(failed)), failed.shape)
    check = program.checks[int(np.asarray(record.index)[lane])]
    details = np.asarray(record.details)[lane].tolist()
    where = f"lane {', '.join(map(str, lane))}" if lane else ""
    if cells is not None and isinstance(program.target, LaneTarget):
        cell = zip(program.target.sets, np.asarray(cells)[:, lane[0]].tolist())
        where = ", ".join([where, *(f"{name} {index}" for name, index in cell)])
    message = f"{check.template.format(*details)} in {check.rule}"
    return ProgramFaultError(check.code, f"{message} ({where})" if where else message)
