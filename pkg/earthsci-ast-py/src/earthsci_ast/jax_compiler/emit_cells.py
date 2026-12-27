"""JAX code that evaluates a program over lanes at cells of the whole domain."""

from __future__ import annotations

from collections.abc import Sequence
from typing import Any

import jax
import jax.numpy as jnp
from jax import lax

from ..array_program.lanes import LaneAxes
from ..array_program.nodes import ArrayProgram, StateBlock
from .emit import EmitOptions, Fragment, FragmentOutput, emit


class CellFragment(Fragment):
    """A pure function ``(du, u, aux, p, t, forcing, cells, count)`` that returns
    ``du`` with the derivative at the first ``count`` of ``cells``. ``u``, ``aux``
    and ``du`` cover the whole domain. Only what the cells hold of them is read or
    written. The record of the checks has one entry for each cell."""

    def __init__(
        self, whole: ArrayProgram, lanes: ArrayProgram, axes: LaneAxes, options: EmitOptions
    ) -> None:
        super().__init__(whole, options)
        self._lanes = emit(lanes, options)
        self._axes = axes

    def __call__(self, *arguments: Any) -> FragmentOutput:
        if len(arguments) != 8:
            names = "du, u, aux, p, t, forcing, cells, count"
            raise TypeError(f"expected the arguments ({names}), got {len(arguments)}")
        du, u, aux, p, t, forcing, cells, count = arguments
        cells = jnp.asarray(cells, jnp.int64)
        active = lax.iota(jnp.int64, cells.shape[1]) < count
        signature = self.program.inputs
        written = self._places(signature.state, cells)
        held = [
            jnp.asarray(vector).at[places].get(mode="clip")
            for vector, places in ((u, written), (aux, self._places(signature.aux, cells)))
        ]
        value, checks = self._lanes(*held, p, t, forcing, cells, active)
        du = jnp.asarray(du)
        # JAX drops a write past the end.
        places = jnp.where(jnp.tile(active, written.size // active.size), written, du.size)
        return FragmentOutput(du.at[places].set(value, mode="drop"), checks)

    def blocks(self, *arguments: Any) -> Any:
        raise ValueError("a program at cells returns the whole derivative, not blocks of it")

    def _places(self, blocks: Sequence[StateBlock], cells: jax.Array) -> jax.Array:
        """Where the whole vector holds each element of the buffer of the lanes."""
        found = [
            _places_of(block, self._axes[block.name], cells)
            for block in blocks
            if block.name in self._axes
        ]
        return jnp.concatenate([jnp.zeros(0, jnp.int64), *found])


def _places_of(block: StateBlock, slots: Sequence[int | None], cells: jax.Array) -> jax.Array:
    """The places of one state. The lanes are the fastest, and then the axes inside
    each in their order."""
    places = jnp.full(cells.shape[1], block.offset, jnp.int64)
    for slot, stride in zip(slots, block.strides):
        if slot is not None:
            places = places + (cells[slot] - 1) * stride
    for slot, stride, extent in zip(slots, block.strides, block.shape):
        if slot is None:
            along = stride * lax.iota(jnp.int64, extent)
            places = jnp.ravel(along[:, None] + places[None, :])
    return places
