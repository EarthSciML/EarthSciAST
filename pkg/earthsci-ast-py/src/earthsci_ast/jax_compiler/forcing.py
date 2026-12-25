"""The buffers a program reads its time-varying inputs from."""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass

import jax
import numpy as np

from ..array_program.nodes import ArrayProgram
from ..errors import SimulationError


@dataclass(frozen=True)
class ForcingSet:
    """One flat column-major buffer per forcing slot, in slot order. ``epoch``
    counts the replacements made since the first set."""

    buffers: tuple[jax.Array, ...] = ()
    epoch: int = 0


def default_forcing(program: ArrayProgram, inputs: Mapping[str, np.ndarray]) -> ForcingSet:
    """The set filled from the arrays the program was built with, by name."""
    slots = program.inputs.forcing
    return ForcingSet(
        tuple(forcing_from_sample(program, k, inputs[slot.name]) for k, slot in enumerate(slots))
    )


def replace_forcing(forcing: ForcingSet, slot: int, buffer: jax.Array) -> ForcingSet:
    """A new set with one buffer replaced and the next epoch."""
    held = forcing.buffers[slot]
    if buffer.shape != held.shape:
        raise SimulationError(
            f"a forcing buffer of shape {buffer.shape} cannot replace one of {held.shape}"
        )
    buffers = list(forcing.buffers)
    buffers[slot] = buffer
    return ForcingSet(tuple(buffers), forcing.epoch + 1)


def forcing_from_sample(program: ArrayProgram, slot: int, sample: np.ndarray) -> jax.Array:
    """The buffer of one slot, a copy on JAX's device, from an array in logical
    axis order."""
    entry = program.inputs.forcing[slot]
    array = np.array(sample, dtype=np.float64)
    if array.shape != entry.shape:
        raise SimulationError(
            f"the input '{entry.name}' was built with the shape {entry.shape} and is given "
            f"values of the shape {array.shape}"
        )
    return jax.device_put(array.ravel(order="F"))
