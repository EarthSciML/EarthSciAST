"""Forcing sets: the buffers a program reads its time-varying inputs from.

A set is an argument of a program and never part of it, so that a program that
is compiled once runs with any set. This module imports JAX only when it moves
data, so that its types can be named without it.
"""

from __future__ import annotations

import itertools
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from math import prod
from typing import TYPE_CHECKING, Any

import numpy as np

from ..array_program.nodes import ArrayProgram, ForcingSlot
from ..errors import SimulationError
from ..precision import refuse_inexact_key

if TYPE_CHECKING:
    import jax

#: One counter for the process, so that no two sets share an epoch.
_EPOCHS = itertools.count(1)


@dataclass(frozen=True, eq=False)
class ForcingSet:
    """One flat column-major buffer on JAX's device for each forcing slot, in
    slot order.

    A set is never changed: :func:`replace_forcing` makes another. A fragment
    takes ``buffers``; the compiled call of a program takes the set. ``epoch``
    belongs to this set alone.
    """

    slots: tuple[ForcingSlot, ...]
    buffers: tuple[jax.Array, ...]
    epoch: int


def make_forcing_set(slots: Sequence[ForcingSlot], buffers: Sequence[Any]) -> ForcingSet:
    """A set for ``slots`` with a new epoch, from one flat column-major buffer for
    each."""
    if len(buffers) != len(slots):
        raise SimulationError(
            f"a forcing set for this program has {len(slots)} buffers "
            f"({', '.join(slot.name for slot in slots) or 'none'}) and is given {len(buffers)}"
        )
    held = tuple(_on_device(slot, buffer) for slot, buffer in zip(slots, buffers))
    return ForcingSet(tuple(slots), held, next(_EPOCHS))


def _on_device(slot: ForcingSlot, buffer: Any) -> jax.Array:
    """``buffer`` on JAX's device. A JAX array of the slot's type is shared,
    anything else copied."""
    import jax

    if not isinstance(buffer, jax.Array) or buffer.dtype != slot.element_type:
        buffer = _in_slot_type(buffer, slot).copy()
    if buffer.shape != (prod(slot.shape),):
        raise SimulationError(
            f"the forcing buffer of '{slot.name}' is flat with {prod(slot.shape)} elements, and "
            f"is given with the shape {buffer.shape}"
        )
    return jax.device_put(buffer)


def _in_slot_type(values: Any, slot: ForcingSlot) -> np.ndarray:
    """``values`` in the type of ``slot``. Refuses those of a key that would change."""
    if slot.exact:
        refuse_inexact_key(slot.name, values)
    return np.asarray(values, dtype=slot.element_type)


def replace_forcing(forcing: ForcingSet, slot: int, buffer: Any) -> ForcingSet:
    """A new set with the buffer of one slot, counted from zero, replaced. The
    other buffers are shared, and ``forcing`` stays as it is."""
    if not 0 <= slot < len(forcing.slots):
        raise SimulationError(
            f"there is no forcing slot {slot}: this set has {len(forcing.slots)}, counted from zero"
        )
    buffers = list(forcing.buffers)
    buffers[slot] = _on_device(forcing.slots[slot], buffer)
    return ForcingSet(forcing.slots, tuple(buffers), next(_EPOCHS))


def forcing_from_sample(sample: Any, slot: ForcingSlot) -> np.ndarray:
    """The flat column-major buffer of ``slot``, a copy, from a provider's sample
    in the axis order of the slot's shape. A 0-d slot takes one value."""
    array = _in_slot_type(sample, slot)
    if array.shape != slot.shape and not (slot.shape == () and array.size == 1):
        raise SimulationError(
            f"the input '{slot.name}' has the shape {slot.shape} and is given a sample of the "
            f"shape {array.shape}"
        )
    return array.flatten(order="F")


def default_forcing(program: ArrayProgram, inputs: Mapping[str, np.ndarray]) -> ForcingSet:
    """The set filled from the arrays a program was built with, by name."""
    slots = program.inputs.forcing
    return make_forcing_set(slots, [forcing_from_sample(inputs[s.name], s) for s in slots])
