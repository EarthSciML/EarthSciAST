"""JAX code for folds, running folds, scatters, ordered loops and calls.

The size of the emitted code never depends on how many terms or passes there
are.
"""

from __future__ import annotations

from collections.abc import Callable
from typing import TYPE_CHECKING, NamedTuple

import jax
import jax.numpy as jnp
from jax import lax

from ..array_program.nodes import Call, Fold, Scan, ScatterFold, Sweep

if TYPE_CHECKING:
    from .emit import BlockWalk

#: A sequential fold of at most this many terms is written out term by term, and
#: a longer one is a loop.
_WRITTEN_OUT = 16


class _Operation(NamedTuple):
    apply: Callable[[jax.Array, jax.Array], jax.Array]
    #: The reduction of an array along its leading axis in any order.
    reduce: Callable[..., jax.Array]
    #: The method of ``array.at[...]`` that folds updates in, in any order.
    scatter: str
    #: Whether the order of the terms makes no difference even to floats.
    order_free: bool


_OPERATIONS: dict[str, _Operation] = {
    "add": _Operation(lax.add, jnp.sum, "add", False),
    "multiply": _Operation(lax.mul, jnp.prod, "multiply", False),
    "minimum": _Operation(lax.min, jnp.min, "min", True),
    "maximum": _Operation(lax.max, jnp.max, "max", True),
    "and": _Operation(lax.bitwise_and, jnp.all, "min", True),
    "or": _Operation(lax.bitwise_or, jnp.any, "max", True),
}


def _in_any_order(walk: BlockWalk, operation: _Operation, terms: jax.Array) -> bool:
    """Whether the device may order the terms: when it was asked to, and when the
    order cannot matter."""
    exact = not jnp.issubdtype(terms.dtype, jnp.floating)
    return operation.order_free or exact or walk.options.fold == "device"


def emit_fold(walk: BlockWalk, node: Fold) -> jax.Array:
    """A fold over the leading axis, in the order the options ask for."""
    operation = _OPERATIONS[node.op]
    x = walk.value(node.x)
    seed = jnp.broadcast_to(walk.value(node.seed), x.shape[1:])
    count = x.shape[0]
    if count == 0:
        return seed
    if _in_any_order(walk, operation, x):
        return operation.apply(seed, operation.reduce(x, axis=0))
    if walk.options.fold == "tree":
        return _fold_tree(operation, lax.concatenate([seed[None], x], 0))
    if count <= _WRITTEN_OUT:
        for k in range(count):
            seed = operation.apply(seed, x[k])
        return seed
    total, _ = lax.scan(lambda total, term: (operation.apply(total, term), None), seed, x)
    return total


def _fold_tree(operation: _Operation, terms: jax.Array) -> jax.Array:
    """Joins neighbouring terms until one is left. A last term without a
    neighbour moves up as it is."""
    while (count := terms.shape[0]) > 1:
        paired = count - count % 2
        joined = operation.apply(terms[0:paired:2], terms[1:paired:2])
        terms = lax.concatenate([joined, terms[paired:]], 0)
    return terms[0]


def emit_scan(walk: BlockWalk, node: Scan) -> jax.Array:
    """A running fold over the leading axis, always in sequence."""
    apply = _OPERATIONS[node.op].apply
    x = walk.value(node.x)
    seed = jnp.broadcast_to(walk.value(node.seed), x.shape[1:])

    def step(total: jax.Array, term: jax.Array) -> tuple[jax.Array, jax.Array]:
        after = apply(total, term)
        return after, after if node.inclusive else total

    return lax.scan(step, seed, x, reverse=node.reverse)[1]


def emit_scatter_fold(walk: BlockWalk, node: ScatterFold) -> jax.Array:
    """Folds updates into positions known only at run time. An admitted update at
    a position outside the result is dropped."""
    operation = _OPERATIONS[node.op]
    updates, seed = walk.value(node.updates), walk.value(node.seed)
    result = jnp.broadcast_to(seed, (node.size, *updates.shape[1:]))
    positions = walk.value(node.positions)
    admitted = walk.value(node.admitted) & (positions >= 0) & (positions < node.size)
    if not result.size or not updates.size:
        return result
    if _in_any_order(walk, operation, updates):
        # JAX drops an update at a position past the end.
        where = jnp.where(admitted, positions, node.size)
        return getattr(result.at[where], operation.scatter)(updates, mode="drop")

    def step(
        result: jax.Array, term: tuple[jax.Array, jax.Array, jax.Array]
    ) -> tuple[jax.Array, None]:
        position, update, is_admitted = term
        position = jnp.where(is_admitted, position, 0)
        before = lax.dynamic_index_in_dim(result, position, keepdims=False)
        after = jnp.where(is_admitted, operation.apply(before, update), before)
        return lax.dynamic_update_index_in_dim(result, after, position, 0), None

    return lax.scan(step, result, (positions, updates, admitted))[0]


def emit_sweep(walk: BlockWalk, node: Sweep) -> tuple[jax.Array, ...]:
    """The carried values of an ordered loop after its last pass."""
    captured = [walk.value(v) for v in node.body.captures]

    def step(
        carried: tuple[jax.Array, ...], counter: jax.Array
    ) -> tuple[tuple[jax.Array, ...], None]:
        values = walk.block(node.body, [counter, *carried, *captured])
        return tuple(values[r] for r in node.body.results), None

    initial = tuple(walk.value(v) for v in node.initial)
    return lax.scan(step, initial, lax.iota(jnp.int64, node.count))[0]


def emit_call(walk: BlockWalk, node: Call) -> tuple[jax.Array, ...]:
    """The results of one of the program's functions. Every call of a function
    with arguments of the same types shares one piece of code."""
    return walk.function(node.function)(walk.inputs, [walk.value(v) for v in node.arguments])
