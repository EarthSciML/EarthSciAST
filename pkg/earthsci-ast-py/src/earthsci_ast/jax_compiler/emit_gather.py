"""JAX code for positions, gathers and writes at a position.

JAX moves an out-of-range position to the nearest edge without a word, so code
here never relies on what JAX's own indexing does outside an array.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, NamedTuple

import jax
import jax.numpy as jnp
from jax import lax

from ..array_program.nodes import (
    Affine,
    AxisPosition,
    Gather,
    Outside,
    OutsideRange,
    PositionValue,
    ProgramError,
    RoundSubscript,
    Shape,
    WriteBlock,
)

if TYPE_CHECKING:
    from .emit import BlockWalk

#: Run-time subscripts are limited to this size, which no array reaches, so that
#: arithmetic on them cannot overflow.
_SUBSCRIPT_LIMIT = 2.0**31


# --------------------------------------------------------------------------- #
# Index forms
# --------------------------------------------------------------------------- #


def _along(axis: int, rank: int, values: jax.Array) -> jax.Array:
    """A vector as an array of ``rank`` axes that varies along ``axis`` only."""
    return lax.expand_dims(values, [k for k in range(rank) if k != axis])


def _form_value(walk: BlockWalk, form: Affine, shape: Shape) -> jax.Array:
    """An index form over the box ``shape``. An axis the form does not vary along
    may have extent 1 instead of the box's."""
    rank = len(shape)
    total = jnp.full((1,) * rank, form.constant, jnp.int64)
    for term, coefficient in form.terms:
        if isinstance(term, AxisPosition):
            counted = lax.iota(jnp.int64, shape[term.axis])
            value = _along(term.axis, rank, counted)
        else:
            value = walk.value(term.value)
        total = total + coefficient * value
    return total


def _is_outside(position: jax.Array, extent: int) -> jax.Array:
    return (position < 0) | (position >= extent)


def emit_position_value(walk: BlockWalk, node: PositionValue) -> jax.Array:
    """An index form at every position of a box."""
    return jnp.broadcast_to(_form_value(walk, node.position, node.shape), node.shape)


def emit_outside_range(walk: BlockWalk, node: OutsideRange) -> jax.Array:
    """Which positions fall outside their extents."""
    outside = jnp.zeros((1,) * len(node.shape), bool)
    for form, extent in zip(node.subscripts, node.extents):
        outside = outside | _is_outside(_form_value(walk, form, node.shape), extent)
    return jnp.broadcast_to(outside, node.shape)


def emit_round_subscript(walk: BlockWalk, node: RoundSubscript) -> jax.Array:
    """A run-time subscript as a position."""
    x = walk.value(node.x)
    x = jnp.where(jnp.isnan(x), jnp.zeros_like(x), x)
    x = jnp.clip(x, -_SUBSCRIPT_LIMIT, _SUBSCRIPT_LIMIT)
    rounded = lax.round(x, lax.RoundingMethod.AWAY_FROM_ZERO)
    return lax.convert_element_type(rounded, jnp.int64) - 1


# --------------------------------------------------------------------------- #
# Gathers
# --------------------------------------------------------------------------- #


class _Line(NamedTuple):
    """The positions ``start + offset + step * k`` one subscript takes as ``k``
    runs along the axis ``axis`` of the result, or the one position ``start +
    offset`` when ``axis`` is ``None``."""

    axis: int | None
    step: int
    start: int
    #: A rank 0 value known only at run time.
    offset: jax.Array | None


def _line(walk: BlockWalk, form: Affine) -> _Line | None:
    """``form`` as a line, or ``None`` when it varies in another way."""
    axis, step, offset = None, 1, None
    for term, coefficient in form.terms:
        if isinstance(term, AxisPosition):
            if axis is not None:
                return None
            axis, step = term.axis, coefficient
        else:
            value = walk.value(term.value)
            if value.ndim:
                return None
            offset = coefficient * value + (0 if offset is None else offset)
    return _Line(axis, step, form.constant, offset)


def _effective_rule(rule: Outside, extent: int) -> Outside:
    """An axis without elements has no edge to clamp to and nothing to repeat."""
    return "error" if extent == 0 and rule in ("clamp", "periodic") else rule


def _fill(rule: Outside, like: jax.Array) -> jax.Array:
    """What a position outside the array reads. Only a float can be NaN; for
    other types the check is all that reports the fault."""
    is_nan = rule == "error" and jnp.issubdtype(like.dtype, jnp.floating)
    return jnp.asarray(jnp.nan if is_nan else 0, like.dtype)


def _move_inside(position: jax.Array, extent: int, rule: Outside) -> jax.Array:
    if rule == "periodic":
        return jnp.mod(position, extent)
    return jnp.clip(position, 0, extent - 1)


def emit_gather(walk: BlockWalk, node: Gather) -> jax.Array:
    """A read of ``x`` at one subscript per axis. When each subscript runs along
    an axis of its own the array is cut down one axis at a time, and otherwise it
    is read point by point."""
    lines = [_line(walk, form) for form in node.subscripts]
    axes = [line.axis for line in lines if line is not None and line.axis is not None]
    if None in lines or len(set(axes)) < len(axes):
        return _read_points(walk, node)
    block = walk.value(node.x)
    # Errors come last, so that a position outside two axes reads NaN.
    for source in sorted(range(block.ndim), key=lambda k: node.outside[k] == "error"):
        line = lines[source]
        assert line is not None
        count = 1 if line.axis is None else node.shape[line.axis]
        block = _read_line(block, source, line, count, node.outside[source])
    #: The source axis of each axis of the result that the read varies along.
    source_of = {line.axis: k for k, line in enumerate(lines) if line and line.axis is not None}
    varying = sorted(source_of)
    fixed = [k for k in range(block.ndim) if k not in source_of.values()]
    block = lax.transpose(block, [*fixed, *(source_of[axis] for axis in varying)])
    block = lax.reshape(block, [node.shape[axis] for axis in varying])
    return lax.broadcast_in_dim(block, node.shape, varying)


def _read_line(x: jax.Array, axis: int, line: _Line, count: int, rule: Outside) -> jax.Array:
    """``x`` with ``axis`` replaced by the ``count`` positions of ``line``."""
    extent = x.shape[axis]
    rule = _effective_rule(rule, extent)
    if line.offset is None:
        # The positions that lie inside are ``k`` in ``range(low, high)``.
        start, step = line.start, line.step
        if step < 0:
            start, step = start + step * (count - 1), -step
        low = min(max(0, -(start // step)), count)
        high = max(low, min(count, (extent - 1 - start) // step + 1))
        if high - low == count or rule not in ("clamp", "periodic"):
            if high - low < count and rule == "inside":
                raise ProgramError(f"a read proved to be inside leaves axis {axis}: {line}")
            first = start + step * low if high > low else 0
            stop = start + step * (high - 1) + 1 if high > low else 0
            block = lax.slice_in_dim(x, first, stop, step, axis)
            if high - low < count:
                margins = [(0, 0, 0)] * x.ndim
                margins[axis] = (low, count - high, 0)
                block = lax.pad(block, _fill(rule, x), margins)
            return lax.rev(block, [axis]) if line.step < 0 else block
    first_position = line.start + (0 if line.offset is None else line.offset)
    if rule == "inside" and line.step == 1:
        return lax.dynamic_slice_in_dim(x, first_position, count, axis)
    positions = first_position + line.step * lax.iota(jnp.int64, count)
    if extent == 0:
        shape = (*x.shape[:axis], count, *x.shape[axis + 1 :])
        block = jnp.zeros(shape, x.dtype)
    elif count == 1:
        block = lax.dynamic_slice_in_dim(x, _move_inside(positions[0], extent, rule), 1, axis)
    else:
        block = jnp.take(x, _move_inside(positions, extent, rule), axis, mode="clip")
    if rule in ("ghost", "error"):
        outside = _along(axis, x.ndim, _is_outside(positions, extent))
        block = jnp.where(outside, _fill(rule, x), block)
    return block


def _read_points(walk: BlockWalk, node: Gather) -> jax.Array:
    """One element of ``x`` for each position of the box."""
    x = walk.value(node.x)
    rules = [_effective_rule(rule, extent) for rule, extent in zip(node.outside, x.shape)]
    positions = [_form_value(walk, form, node.shape) for form in node.subscripts]
    if x.size:
        moved = tuple(map(_move_inside, positions, x.shape, rules))
        result = jnp.broadcast_to(x.at[moved].get(mode="clip"), node.shape)
    else:
        result = jnp.zeros(node.shape, x.dtype)
    for filled in ("ghost", "error"):
        for position, extent, rule in zip(positions, x.shape, rules):
            if rule == filled:
                result = jnp.where(_is_outside(position, extent), _fill(rule, x), result)
    return result


def emit_write_block(walk: BlockWalk, node: WriteBlock) -> jax.Array:
    """``x`` with one block replaced, in place where nothing else reads ``x``."""
    starts = [_form_value(walk, form, ()) for form in node.starts]
    return lax.dynamic_update_slice(walk.value(node.x), walk.value(node.value), starts)
