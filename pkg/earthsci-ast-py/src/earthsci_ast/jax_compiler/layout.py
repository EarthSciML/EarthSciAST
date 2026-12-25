"""Moves variables between a flat vector and arrays in logical axis order."""

from __future__ import annotations

from collections.abc import Sequence
from math import prod
from typing import NamedTuple

import jax
import jax.numpy as jnp
from jax import lax

from ..array_program.names import column_major_strides
from ..array_program.nodes import Box, ElementType, ForcingSlot, Shape, StateBlock


class DerivativeBlock(NamedTuple):
    """The derivative of one variable, and where it goes in the state vector."""

    name: str
    offset: int
    length: int
    value: jax.Array


def _slowest_first(strides: Sequence[int]) -> list[int]:
    """The axes from the one that varies slowest in the vector to the fastest."""
    return sorted(range(len(strides)), key=lambda axis: -strides[axis])


def _unflatten(flat: jax.Array, shape: Shape, strides: Sequence[int]) -> jax.Array:
    order = _slowest_first(strides)
    array = lax.reshape(flat, [shape[axis] for axis in order])
    return lax.transpose(array, [order.index(axis) for axis in range(len(shape))])


def _flatten(array: jax.Array, strides: Sequence[int]) -> jax.Array:
    return lax.reshape(lax.transpose(array, _slowest_first(strides)), (array.size,))


def unpack_block(vector: jax.Array, block: StateBlock) -> jax.Array:
    """One variable of a flat vector."""
    end = block.offset + prod(block.shape)
    return _unflatten(vector[block.offset : end], block.shape, block.strides)


def unpack_forcing(buffer: jax.Array, slot: ForcingSlot) -> jax.Array:
    """One forcing buffer, which is column-major."""
    return _unflatten(buffer, slot.shape, column_major_strides(slot.shape))


def derivative_blocks(
    blocks: Sequence[StateBlock], pieces: Sequence[tuple[str, Box, jax.Array]]
) -> tuple[DerivativeBlock, ...]:
    """The flat derivative of each variable in ``blocks``, zero where no piece
    writes it. A later piece overwrites an earlier one."""
    result = []
    for block in blocks:
        whole = tuple((0, extent) for extent in block.shape)
        array = jnp.zeros(block.shape, block.element_type)
        for name, box, value in pieces:
            if name == block.name:
                start = [low for low, _ in box]
                array = value if box == whole else lax.dynamic_update_slice(array, value, start)
        flat = _flatten(array, block.strides)
        result.append(DerivativeBlock(block.name, block.offset, flat.size, flat))
    return tuple(result)


def pack_derivative(
    blocks: Sequence[DerivativeBlock], element_type: ElementType = "float64"
) -> jax.Array:
    """The derivative as one vector in the state layout. The blocks are in the
    order of their offsets and leave no gap."""
    if not blocks:
        return jnp.zeros((0,), element_type)
    values = [lax.convert_element_type(block.value, element_type) for block in blocks]
    return lax.concatenate(values, 0)
