"""An operator at a list of cells under ``compiler="jax"``, on buffers over the
whole domain. A cell is compared with the whole derivative there, each state
relative to its largest value, at the tolerance ``REDUCTION`` of the sums the
models do. The cases of the conformance suite's lanes run at cells too, in
``test_range_restricted_rhs.py``."""

from __future__ import annotations

import numpy as np
import pytest
from array_program_helpers import op
from lane_helpers import (
    assert_at_cells,
    chemistry,
    column,
    extents_of,
    forced,
    jaxpr_size,
    program_of,
    program_size,
    table_read,
)
from tile_helpers import global_fields, packed

import earthsci_ast as esa
from earthsci_ast.errors import SimulationError

CELL = ["x", "y", "z"]


def inputs_of(rhs) -> tuple:
    fields = global_fields(rhs)
    return (
        packed(rhs.state_layout, fields),
        packed(rhs.aux_layout, fields),
        esa.parameter_vector(rhs),
    )


@pytest.mark.parametrize(
    ("document", "sets"),
    [
        (chemistry(), CELL),
        (chemistry(), ["z", "x", "y"]),
        (column(), ["x", "y"]),
        (column(), ["y"]),
    ],
    ids=["cells", "cells-reordered", "columns", "slabs"],
)
def test_one_program_at_any_cells(jax, compilations, document, sets) -> None:
    rhs = program_of(document)
    u, aux, p = inputs_of(rhs)
    forcing = forced(rhs)
    whole = rhs(u, aux, p, 0.4, forcing)
    program = esa.cell_program(rhs, sets, capacity=4)
    extents = np.array(extents_of(rhs, sets))[:, None]
    rng = np.random.default_rng(2)
    corners = np.concatenate([np.ones_like(extents), extents], axis=1)
    twice = np.repeat(corners[:, 1:], 3, axis=1)
    before = rng.uniform(size=rhs.n_states)
    done = None
    for cells in (
        corners,
        twice,
        rng.integers(1, extents + 1, (len(sets), 11)),
        rng.integers(1, extents + 1, (len(sets), 4)),
        corners[:, :0],
    ):
        found = program(u, aux, p, 0.4, forcing, cells, before)
        assert_at_cells(rhs, sets, found, whole, before, cells)
        assert done is None or len(compilations) == done
        done = len(compilations)
    assert_at_cells(rhs, sets, program(u, aux, p, 0.4, forcing, corners), whole, 0 * u, corners)


def test_periodic_images_are_read_as_data(jax) -> None:
    """A read of what has no state wraps at the edge of the domain for a cell there."""
    document = chemistry()
    model = document["models"]["M"]
    # The sun of the column to the west, across the seam.
    light = next(e for e in model["equations"] if e["lhs"] == "light")
    sun = light["rhs"]["expr"]["args"][0]
    sun["args"][1] = op("ifelse", op("==", "i", 1), 5, op("-", "i", 1))
    rhs = program_of(document)
    u, aux, p = inputs_of(rhs)
    forcing = forced(rhs)
    whole = rhs(u, aux, p, 0.4, forcing)
    cells = np.array([[1, 5, 2], [1, 4, 2], [3, 1, 2]])
    found = esa.cell_program(rhs, CELL, capacity=8)(u, aux, p, 0.4, forcing, cells)
    assert_at_cells(rhs, CELL, found, whole, 0 * u, cells)


def test_the_size_follows_neither_domain_nor_capacity(jax) -> None:
    def sizes(across: int, capacity: int) -> tuple[int, int]:
        rhs = program_of(chemistry((across, across + 1, 6)))
        program = esa.cell_program(rhs, CELL, capacity=capacity)
        u, aux, p = inputs_of(rhs)
        cells = np.ones((3, capacity), np.int32)
        buffers = esa.default_forcing_set(rhs).buffers
        traced = jaxpr_size(program.fragment, 0 * u, u, aux, p, 0.0, buffers, cells, 1)
        return program_size(program.lanes.program), traced

    # The sum over the 20 or 40 cells of `x` is a loop.
    assert sizes(20, 3) == sizes(40, 3) == sizes(20, 50) == sizes(40, 50)


def test_only_the_listed_cells_can_fail(jax) -> None:
    rhs = program_of(table_read())
    u, aux, p = inputs_of(rhs)
    u = np.full(u.shape, 1.5)
    # The state at x = 3, y = 2, z = 4, column-major.
    u[2 + 3 * 1 + 9 * 3] = 7.0
    forcing = esa.default_forcing_set(rhs)
    program = esa.cell_program(rhs, CELL, capacity=2)
    cells = np.array([[1, 2, 3], [1, 2, 2], [1, 4, 4]])
    with pytest.raises(SimulationError, match=r"index 7, .*\(lane 0, x 3, y 2, z 4\)"):
        program(u, aux, p, 0.0, forcing, cells)
    assert program(u, aux, p, 0.0, forcing, cells[:, :2]).sum() == 2.0


def test_the_fragment_goes_into_a_callers_program(jax) -> None:
    rhs = program_of(chemistry())
    u, aux, p = inputs_of(rhs)
    forcing = forced(rhs)
    program = esa.cell_program(rhs, CELL, capacity=4)
    batches = np.random.default_rng(3).integers(1, [[[5 + 1]], [[4 + 1]], [[3 + 1]]], (3, 3, 4))
    batches = batches.transpose(1, 0, 2)

    @jax.jit
    def every(u, batches, counts):
        def step(du, given):
            cells, count = given
            du, checks = program.fragment(du, u, aux, p, 0.4, forcing.buffers, cells, count)
            return du, checks.index

        return jax.lax.scan(step, jax.numpy.zeros_like(u), (batches, counts))

    counts = np.array([4, 0, 3])
    found, faults = every(u, batches, counts)
    assert (np.asarray(faults) == -1).all()
    cells = np.concatenate([b[:, :n] for b, n in zip(batches, counts)], axis=1)
    whole = rhs(u, aux, p, 0.4, forcing)
    assert_at_cells(rhs, CELL, found, whole, 0 * u, cells)


def test_cells_that_do_not_fit_are_refused(jax) -> None:
    rhs = program_of(chemistry())
    u, aux, p = inputs_of(rhs)
    forcing, program = forced(rhs), esa.cell_program(rhs, CELL)
    assert program.capacity == 64
    with pytest.raises(SimulationError, match="one row for each of the 3 cell sets"):
        program(u, aux, p, 0.0, forcing, [[1], [1]])
    with pytest.raises(SimulationError, match=r"index 0 of 'z', which is not in 1\.\.3"):
        program(u, aux, p, 0.0, forcing, [[1], [1], [0]])
    with pytest.raises(SimulationError, match="du"):
        program(u, aux, p, 0.0, forcing, [[1], [1], [1]], u[:-1])


@pytest.mark.parametrize("size", [4, 16])
def test_batches_reuse_domain_buffers(jax, size, monkeypatch) -> None:
    rhs = program_of(chemistry((5, size, 3)))
    program = esa.cell_program(rhs, CELL, capacity=8)
    u, aux, p = inputs_of(rhs)
    before = u.copy()
    cells = np.indices((5, size, 3)).reshape(3, -1) + 1
    compiled = program._compiled
    states = []

    def batch(du, state, *args):
        states.append(state)
        result = compiled(du, state, *args)
        assert du.is_deleted()
        return result

    monkeypatch.setattr(program, "_compiled", batch)
    forcing = forced(rhs)
    found = program(u, aux, p, 0.4, forcing, cells, du=u)
    assert len(states) == (cells.shape[1] + 7) // 8
    assert isinstance(states[0], jax.Array) and all(s is states[0] for s in states)
    np.testing.assert_array_equal(u, before)
    np.testing.assert_allclose(found, rhs(u, aux, p, 0.4, forcing))
