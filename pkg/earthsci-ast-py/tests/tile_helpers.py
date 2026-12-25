"""Tiles of a domain, for the tests of range-restricted programs: the global
state a tile's storage is filled from, and the whole derivative put together from
the cells each tile owns."""

from __future__ import annotations

from collections.abc import Iterable, Mapping

import numpy as np

import earthsci_ast as esa

Boxes = Mapping[str, tuple[int, int]]


def generated(name: str, count: int) -> np.ndarray:
    """``count`` values between 0.5 and 1.5 of the state ``name``, column-major, by
    the formula of the suite ``range_restricted_rhs``."""
    seed = 0x811C9DC5
    for byte in name.encode():
        seed = ((seed ^ byte) * 0x01000193) % 2**32
    x = np.arange(1, count + 1, dtype=np.uint64) * np.uint64(0x9E3779B1) + np.uint64(seed)
    x &= np.uint64(0xFFFFFFFF)
    for shift, factor in ((16, 0x85EBCA6B), (13, 0xC2B2AE35), (16, 1)):
        x ^= x >> np.uint64(shift)
        x = (x * np.uint64(factor)) & np.uint64(0xFFFFFFFF)
    return 0.5 + x / 2**32


def global_fields(op: esa.RhsProgram) -> dict[str, np.ndarray]:
    """The global state of what ``op`` writes and reads, by name."""
    return {
        block.name: generated(block.name, int(np.prod(block.shape))).reshape(block.shape, order="F")
        for block in (*op.state_layout, *op.aux_layout)
    }


def packed(blocks: Iterable, fields: Mapping[str, np.ndarray]) -> np.ndarray:
    parts = [fields[block.name].ravel(order="F") for block in blocks]
    return np.concatenate([np.zeros(0), *parts])


def whole(op: esa.RhsProgram, fields: Mapping[str, np.ndarray], forcing=None) -> np.ndarray:
    """The derivative ``op`` computes over the whole domain."""
    return op(
        packed(op.state_layout, fields),
        packed(op.aux_layout, fields),
        esa.parameter_vector(op),
        0.0,
        forcing or esa.default_forcing_set(op),
    )


def _periods(dec: esa.Decomposition) -> dict[str, int | None]:
    return {**dec.axes, **{faces: dec.axes[cells] for faces, cells in dec.faces.items()}}


def stored(blocks, fields: Mapping[str, np.ndarray], dec: esa.Decomposition) -> np.ndarray:
    """Storage filled from the global state: a cell outside a periodic axis holds
    the value at its wrapped index, and one outside any other axis is NaN."""
    parts = [np.zeros(0)]
    for block in blocks:
        field = fields[block.name]
        grid = []
        dead = np.zeros([high - low + 1 for low, high in block.storage], dtype=bool)
        for axis, (name, (low, high)) in enumerate(zip(block.sets, block.storage)):
            places = np.arange(low - 1, high)
            extent = field.shape[axis]
            outside = (places < 0) | (places >= extent)
            period = _periods(dec).get(name)
            if period is not None:
                places = np.where(outside, places % period, places)
            else:
                shape = [1] * field.ndim
                shape[axis] = -1
                dead |= outside.reshape(shape)
            grid.append(np.clip(places, 0, extent - 1))
        held = np.where(dead, np.nan, field[np.ix_(*grid)]) if grid else field
        parts.append(held.ravel(order="F"))
    return np.concatenate(parts)


def tile_inputs(tile: esa.TileProgram, fields, dec) -> tuple[np.ndarray, np.ndarray]:
    layout = esa.tile_layout(tile)
    return stored(layout.u, fields, dec), stored(layout.aux, fields, dec)


def evaluated(tile: esa.TileProgram, fields, dec, forcing=None) -> np.ndarray:
    """What ``tile`` computes from the global state."""
    u, aux = tile_inputs(tile, fields, dec)
    forcing = forcing or esa.default_forcing_set(tile)
    return tile(u, aux, esa.parameter_vector(tile), 0.0, forcing)


def owned_cells(op: esa.RhsProgram, layout: esa.TileLayout) -> tuple[np.ndarray, np.ndarray]:
    """The places of the cells a tile owns, in the state of ``op`` and in the
    tile's storage."""
    there, here = [], []
    for block, held in zip(op.state_layout, layout.u):
        axes = [np.arange(low - 1, high) for low, high in held.owned]
        cells = np.meshgrid(*axes, indexing="ij")
        there.append(block.offset + sum(c * s for c, s in zip(cells, block.strides)))
        here.append(
            held.base
            + sum((c - (low - 1)) * s for c, (low, _), s in zip(cells, held.storage, held.strides))
        )
    return tuple(np.concatenate([np.ravel(p) for p in places]) for places in (there, here))


def reassembled(op, tiles, fields, dec, forcing=None) -> np.ndarray:
    """The derivative of ``op`` from the cells each of ``tiles`` owns. Every cell is
    owned once, and a tile writes zero in the cells it does not own."""
    total = np.full(op.n_states, np.nan)
    for tile in tiles:
        found = evaluated(tile, fields, dec, forcing)
        there, here = owned_cells(op, esa.tile_layout(tile))
        assert np.isnan(total[there]).all(), "a cell is owned twice"
        total[there] = found[here]
        rest = np.delete(found, here)
        assert (rest == 0).all(), "a tile writes a cell it does not own"
    assert not np.isnan(total).any(), "a cell is owned by no tile, or a tile reads a dead cell"
    return total
