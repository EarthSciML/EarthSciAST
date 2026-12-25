"""JAX code for positions and gathers.

JAX moves an out-of-range position to the nearest edge without a word, so code
here never relies on what JAX's own indexing does outside an array.
"""

from __future__ import annotations

from typing import TYPE_CHECKING

import jax
from jax import lax

from ..array_program.nodes import (
    AxisPosition,
    Gather,
    OutsideRange,
    PositionValue,
    ProgramError,
    RoundSubscript,
)

if TYPE_CHECKING:
    from .emit import BlockWalk


def emit_gather(walk: BlockWalk, node: Gather) -> jax.Array:
    """A read of one contiguous block, proved to stay inside the array."""
    if not node.is_slice or any(rule != "inside" for rule in node.outside):
        raise ProgramError(f"no JAX code for this gather: {node}")
    starts, stops, reversed_axes = [], [], []
    #: For each axis of the result that the read varies along, the source axis.
    source: dict[int, int] = {}
    for axis, form in enumerate(node.subscripts):
        low, count = form.constant, 1
        for term, coefficient in form.terms:
            assert isinstance(term, AxisPosition)
            source[term.axis] = axis
            count = node.shape[term.axis]
            if coefficient < 0:
                low -= count - 1
                reversed_axes.append(axis)
        # An empty read may start anywhere.
        starts.append(low if count else 0)
        stops.append(low + count if count else 0)
    block = lax.slice(walk.value(node.x), starts, stops)
    if reversed_axes:
        block = lax.rev(block, reversed_axes)
    varying = sorted(source)
    fixed = [axis for axis in range(block.ndim) if axis not in source.values()]
    block = lax.transpose(block, [*fixed, *(source[axis] for axis in varying)])
    block = lax.reshape(block, [node.shape[axis] for axis in varying])
    return lax.broadcast_in_dim(block, node.shape, varying)


def emit_position_value(walk: BlockWalk, node: PositionValue) -> jax.Array:
    """An index form at every position of a box."""
    raise ProgramError(f"no JAX code for this node: {node}")


def emit_round_subscript(walk: BlockWalk, node: RoundSubscript) -> jax.Array:
    """A run-time subscript as a position."""
    raise ProgramError(f"no JAX code for this node: {node}")


def emit_outside_range(walk: BlockWalk, node: OutsideRange) -> jax.Array:
    """Which positions fall outside their extents."""
    raise ProgramError(f"no JAX code for this node: {node}")
