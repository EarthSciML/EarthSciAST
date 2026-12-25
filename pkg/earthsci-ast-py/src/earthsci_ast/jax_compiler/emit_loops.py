"""JAX code for folds, running folds, scatters, ordered loops and calls."""

from __future__ import annotations

from typing import TYPE_CHECKING

import jax

from ..array_program.nodes import Call, Fold, ProgramError, Scan, ScatterFold, Sweep

if TYPE_CHECKING:
    from .emit import BlockWalk


def emit_fold(walk: BlockWalk, node: Fold) -> jax.Array:
    """A fold over the leading axis, in the order the options ask for."""
    raise ProgramError(f"no JAX code for this node: {node}")


def emit_scan(walk: BlockWalk, node: Scan) -> jax.Array:
    """A running fold over the leading axis, always in sequence."""
    raise ProgramError(f"no JAX code for this node: {node}")


def emit_scatter_fold(walk: BlockWalk, node: ScatterFold) -> jax.Array:
    """Folds updates into positions known only at run time."""
    raise ProgramError(f"no JAX code for this node: {node}")


def emit_sweep(walk: BlockWalk, node: Sweep) -> jax.Array:
    """An ordered loop. Its body is walked by :meth:`BlockWalk.block`."""
    raise ProgramError(f"no JAX code for this node: {node}")


def emit_call(walk: BlockWalk, node: Call) -> jax.Array:
    """One of the program's functions. Walked by :meth:`BlockWalk.block`."""
    raise ProgramError(f"no JAX code for this node: {node}")
