"""The record a compiled program returns of the first check that failed."""

from __future__ import annotations

from collections.abc import Sequence
from typing import NamedTuple

import jax
import jax.numpy as jnp

from ..array_program.nodes import ArrayProgram, ProgramError

#: How many subscripts a record holds.
DETAIL_COUNT = 4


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


def no_fault() -> FaultRecord:
    """The record of an evaluation in which every check held."""
    return FaultRecord(
        jnp.asarray(-1, jnp.int32),
        jnp.asarray(0, jnp.int64),
        jnp.zeros(DETAIL_COUNT, jnp.int64),
    )


def collect_faults(program: ArrayProgram, values: Sequence[jax.Array]) -> FaultRecord:
    """The record for the program's checks. ``values`` are those of its block."""
    if program.checks:
        raise ProgramError("no JAX code for the checks of a program")
    return no_fault()


def combine_faults(first: FaultRecord, second: FaultRecord) -> FaultRecord:
    """The earlier of two records: ``first`` if it holds a fault, else
    ``second``. Traceable, and elementwise over lanes."""
    raise ProgramError("fault records cannot be combined")


def first_fault(program: ArrayProgram, record: FaultRecord) -> Exception | None:
    """The exception a record stands for, or ``None``. Runs on the host."""
    if int(record.index) < 0:
        return None
    raise ProgramError("no message for a failed check")
