"""Lane programs of ``compiler="jax"``: an operator over a batch of cells or
columns that are given at run time.

A lane is compared with the whole domain at its cells. Each state is compared
relative to its largest value, at ``REDUCTION`` where the model adds up an axis
and at ``TRANSCENDENTAL`` where it only calls ``exp`` or ``cos``: the two programs
do the same operations on arrays of other shapes, which XLA may vectorize
differently.
"""

from __future__ import annotations

import numpy as np
import pytest
from array_program_helpers import REDUCTION, TRANSCENDENTAL, faq, index, op
from lane_helpers import (
    assert_lanes,
    chemistry,
    column,
    expected_in_lanes,
    extents_of,
    forced,
    grid_document,
    jaxpr_size,
    lane_inputs,
    program_of,
    program_size,
    table_read,
    whole_at,
)
from tile_helpers import global_fields

import earthsci_ast as esa
from earthsci_ast.errors import RangeRestrictionError, SimulationError

CELL = ["x", "y", "z"]


def cells_of(rhs, sets, capacity: int, seed: int = 0) -> np.ndarray:
    """Any cells, some of them twice."""
    extents = extents_of(rhs, sets)
    draw = np.random.default_rng(seed).integers
    return np.stack([draw(1, n + 1, capacity) for n in extents]).astype(np.int32)


# --------------------------------------------------------------------------- #
# Equal to the whole domain
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize("times", ["shared", "per_lane"])
@pytest.mark.parametrize(
    ("document", "kind", "sets"),
    [
        (chemistry(), "cells", CELL),
        (chemistry(), "cells", ["z", "x", "y"]),
        (chemistry(), "columns", ["x", "y"]),
        (column(), "columns", ["x", "y"]),
        (column(), "columns", ["y"]),
    ],
    ids=["cells", "cells-reordered", "pointwise-columns", "columns", "slabs"],
)
def test_every_lane_is_the_whole_domain_at_its_cell(jax, document, kind, sets, times) -> None:
    rhs = program_of(document)
    extents = extents_of(rhs, sets)
    cells = np.stack([a.ravel() for a in np.indices(extents)]) + 1
    program = esa.lanes(rhs, kind, sets, capacity=cells.shape[1], times=times)
    fields, forcing = global_fields(rhs), forced(rhs)
    # Few times, so that the whole domain is evaluated at each.
    t = 0.3 if times == "shared" else np.resize([0.0, 0.25, 0.9], cells.shape[1])
    found = program(
        *lane_inputs(rhs, program, fields, cells), esa.parameter_vector(rhs), t, forcing, cells
    )
    expected = expected_in_lanes(rhs, program, fields, cells, t, forcing=forcing)
    assert_lanes(program, found, expected, REDUCTION)


def test_the_layout_of_a_batch(jax) -> None:
    program = esa.lanes(program_of(chemistry((5, 4, 3))), "columns", ["y", "x"], capacity=8)
    layout = esa.lane_layout(program)
    assert layout.sets == ("y", "x")
    assert (layout.n_u, layout.n_aux, layout.aux) == (9, 0, ())
    assert layout.u == tuple(
        esa.LaneBlock(f"M.{name}", ("z",), (3,), 3 * at) for at, name in enumerate("abc")
    )


# --------------------------------------------------------------------------- #
# One compiled program
# --------------------------------------------------------------------------- #


def test_one_program_for_every_batch(jax, compilations) -> None:
    rhs = program_of(chemistry())
    program = esa.lanes(rhs, "cells", CELL, capacity=6, times="per_lane")
    fields, p = global_fields(rhs), esa.parameter_vector(rhs)
    done = None
    for seed in range(4):
        cells, forcing = cells_of(rhs, CELL, 6, seed), forced(rhs, seed)
        scaled, t = p * (1 + 0.1 * seed), np.resize([0.1 * seed, 0.5], 6)
        active = np.arange(6) < 6 - seed
        u, aux = lane_inputs(rhs, program, fields, cells)
        found = program(u, aux, scaled, t, forcing, cells, active)
        compiled = len(compilations)
        assert done is None or compiled == done
        expected = expected_in_lanes(rhs, program, fields, cells, t, scaled, forcing)
        assert_lanes(program, found, expected, TRANSCENDENTAL, 6 - seed)
        # Another whole domain evaluation compiles nothing after the first.
        done = len(compilations)


@pytest.mark.parametrize(
    ("document", "kind", "sets"),
    [(chemistry, "cells", CELL), (column, "columns", ["x", "y"])],
)
def test_the_size_of_a_program_follows_neither_domain_nor_capacity(
    jax, document, kind, sets
) -> None:
    def sizes(across: int, capacity: int) -> tuple[int, int]:
        rhs = program_of(document((across, across + 1, 6)))
        program = esa.lanes(rhs, kind, sets, capacity=capacity, times="per_lane")
        layout = esa.lane_layout(program)
        buffers = [np.zeros(n * capacity) for n in (layout.n_u, layout.n_aux)]
        traced = jaxpr_size(
            program.fragment,
            *buffers,
            esa.parameter_vector(rhs),
            np.zeros(capacity),
            esa.default_forcing_set(rhs).buffers,
            np.ones((len(sets), capacity), np.int32),
            np.ones(capacity, bool),
        )
        return program_size(program.program), traced

    # A sum of a few terms is written out; those over the domain are loops here.
    assert sizes(20, 3) == sizes(40, 3) == sizes(20, 50) == sizes(40, 50)


# --------------------------------------------------------------------------- #
# Lanes that are not in use, and checks that fail
# --------------------------------------------------------------------------- #


def test_a_lane_that_is_not_in_use_gives_zero_and_no_fault(jax) -> None:
    rhs = program_of(table_read())
    program = esa.lanes(rhs, "cells", CELL, capacity=4)
    p, forcing = esa.parameter_vector(rhs), esa.default_forcing_set(rhs)
    cells = np.array([[1, 2, 99, 1], [1, 3, -7, 1], [1, 4, 0, 1]], np.int32)
    u = np.array([1.5, 3.0, -8.0, np.nan])
    found = program(u, [], p, 0.0, forcing, cells, [True, True, False, False])
    np.testing.assert_array_equal(found, [1.0, 3.0, 0.0, 0.0])


def test_a_failed_check_names_the_lane_and_its_cell(jax) -> None:
    rhs = program_of(table_read())
    fields = {"M.c": np.full((3, 3, 4), 1.5)}
    fields["M.c"][2, 1, 3] = 7.0
    with pytest.raises(SimulationError) as whole:
        whole_at(rhs, fields)
    program = esa.lanes(rhs, "cells", CELL, capacity=3)
    cells = np.array([[1, 3, 3], [1, 2, 2], [1, 4, 1]], np.int32)
    u, aux = lane_inputs(rhs, program, fields, cells)
    p, forcing = esa.parameter_vector(rhs), esa.default_forcing_set(rhs)
    with pytest.raises(SimulationError) as raised:
        program(u, aux, p, 0.0, forcing, cells)
    assert raised.value.code == whole.value.code
    assert str(raised.value) == f"{whole.value} (lane 1, x 3, y 2, z 4)"
    # In a compiled program the failure is a value, one for each lane.
    value, checks = jax.jit(program.fragment)(u, aux, p, 0.0, forcing.buffers, cells)
    np.testing.assert_array_equal(checks.index, [-1, 0, -1])
    np.testing.assert_array_equal(np.asarray(value)[[0, 2]], [1.0, 1.0])
    assert str(program.fault(checks, cells)) == str(raised.value)
    assert program.fault(jax.tree.map(lambda field: field[::2], checks), cells[:, ::2]) is None


def test_a_check_inside_a_recurrence_is_that_of_its_lane(jax) -> None:
    here = index("c", "i", "j", "k")
    below = index("run", "i", "j", op("-", "k", 1))
    run = op("ifelse", op(">", here, 0.0), here, op("+", below, here))
    document = grid_document(
        (3, 3, 4), {"c": index("run", "i", "j", "k")}, {"run": (["i", "j", "k"], run)}, {}, {}
    )
    rhs = program_of(document)
    fields = {"M.c": np.full((3, 3, 4), 1.5)}
    # Below the first level is nothing; below the third is the second.
    fields["M.c"][2, 1, 0] = fields["M.c"][0, 0, 2] = -1.0
    program = esa.lanes(rhs, "columns", ["x", "y"], capacity=3)
    cells = np.array([[1, 3, 3], [1, 1, 2]], np.int32)
    u, aux = lane_inputs(rhs, program, fields, cells)
    p, forcing = esa.parameter_vector(rhs), esa.default_forcing_set(rhs)
    with pytest.raises(SimulationError, match=r"\[3,2,0\].*\(lane 2, x 3, y 2\)"):
        program(u, aux, p, 0.0, forcing, cells)
    found = program(u, aux, p, 0.0, forcing, cells, [True, True, False]).reshape(4, 3)
    np.testing.assert_array_equal(found[:, 0], [1.5, 1.5, 0.5, 1.5])
    np.testing.assert_array_equal(found[:, 1:], [[1.5, 0.0]] * 4)


# --------------------------------------------------------------------------- #
# In a caller's program
# --------------------------------------------------------------------------- #


def test_a_pool_of_lanes_refilled_from_a_queue(jax) -> None:
    """Every cell takes its own number of steps of its own size, in a loop of the
    caller. A lane that is done takes the next cell, and is out of use after the
    last. The same steps on the whole domain, one cell's at a time, are the
    reference."""
    jnp, lax = jax.numpy, jax.lax
    rhs = program_of(chemistry((3, 2, 2)))
    capacity, count = 5, 12
    program = esa.lanes(rhs, "cells", CELL, capacity=capacity, times="per_lane")
    fields, forcing, p = global_fields(rhs), forced(rhs), esa.parameter_vector(rhs)
    queue = np.stack([a.ravel() for a in np.indices((3, 2, 2))]) + 1
    start = np.stack([fields[b.name][tuple(queue - 1)] for b in rhs.state_layout])
    steps = np.random.default_rng(1).integers(1, 6, count)
    size = 0.5 / steps
    traced = []

    @jax.jit
    def pooled(start, p, buffers):
        def body(held):
            traced.append(1)
            lane_cell, y, step, following, done, faults = held
            active = lane_cell < count
            at = jnp.minimum(lane_cell, count - 1)
            t = step * jnp.asarray(size)[at]
            value, checks = program.fragment(
                y.ravel(), jnp.zeros(0), p, t, buffers, jnp.asarray(queue)[:, at], active
            )
            y = y + jnp.asarray(size)[at] * value.reshape(y.shape)
            step = step + 1
            finished = active & (step == jnp.asarray(steps)[at])
            done = done.at[:, jnp.where(finished, lane_cell, count)].set(y, mode="drop")
            fresh = following + jnp.cumsum(finished) - 1
            lane_cell = jnp.where(finished, jnp.minimum(fresh, count), lane_cell)
            refill = jnp.asarray(start)[:, jnp.minimum(lane_cell, count - 1)]
            y = jnp.where(finished, refill, y)
            step = jnp.where(finished, 0, step)
            faults = faults + (checks.index >= 0).sum()
            return lane_cell, y, step, following + finished.sum(), done, faults

        lanes = jnp.arange(capacity)
        first = (lanes, start[:, :capacity], 0 * lanes, capacity, jnp.zeros_like(start), 0)
        return lax.while_loop(lambda held: (held[0] < count).any(), body, first)[-2:]

    found, faults = pooled(jnp.asarray(start), p, forcing.buffers)
    # The body of a loop is traced again only to settle the types it carries.
    assert len(traced) <= 2
    assert int(faults) == 0
    expected = np.empty_like(start)
    for cell in range(count):
        at, held = tuple(queue[:, cell] - 1), {k: v.copy() for k, v in fields.items()}
        for step in range(steps[cell]):
            slope = whole_at(rhs, held, step * size[cell], p, forcing)
            held = {name: held[name] + size[cell] * slope[name] for name in held}
        expected[:, cell] = [held[b.name][at] for b in rhs.state_layout]
    # A few steps of a smooth system carry the rounding of each on.
    assert abs(np.asarray(found) - expected).max() <= 10 * TRANSCENDENTAL * abs(expected).max()


@pytest.mark.parametrize(
    ("document", "kind", "sets"),
    [(chemistry(), "cells", CELL), (column(), "columns", ["x", "y"])],
    ids=["cells", "columns"],
)
def test_the_jacobian_of_every_lane_from_one_direction_for_each_unknown(
    jax, document, kind, sets
) -> None:
    jnp = jax.numpy
    rhs, capacity = program_of(document), 4
    program = esa.lanes(rhs, kind, sets, capacity=capacity, times="per_lane")
    fields, forcing, p = global_fields(rhs), forced(rhs), esa.parameter_vector(rhs)
    cells, t = cells_of(rhs, sets, capacity), np.array([0.0, 0.2, 0.4, 0.7])
    u, aux = lane_inputs(rhs, program, fields, cells)
    n = esa.lane_layout(program).n_u

    def value(u):
        return program.fragment(u, aux, p, t, forcing.buffers, cells)[0]

    @jax.jit
    def jacobian(u):
        _, along = jax.linearize(value, u)
        seeds = jnp.repeat(jnp.eye(n), capacity, axis=1)
        return jax.lax.map(along, seeds).reshape(n, n, capacity).transpose(1, 0, 2)

    dense = np.asarray(jax.jit(jax.jacfwd(value))(u)).reshape(n, capacity, n, capacity)
    found = np.asarray(jacobian(u))
    scale = abs(dense).max()
    assert scale > 0
    for lane in range(capacity):
        # The same derivative rules on the same values.
        assert abs(found[..., lane] - dense[:, lane, :, lane]).max() <= REDUCTION * scale
        others = np.arange(capacity) != lane
        assert not dense[:, lane][:, :, others].any()


# --------------------------------------------------------------------------- #
# Refused
# --------------------------------------------------------------------------- #


def test_a_read_of_another_column_is_refused(jax) -> None:
    beside = index("c", op("+", "i", 1), "j", "k")
    rhs = program_of(grid_document((4, 3, 2), {"c": beside}, {}, {}, {}))
    with pytest.raises(esa.CompilerRefusedRuleError, match=r"'M\.c' along the lane set 'x'") as e:
        esa.lanes(rhs, "columns", ["x", "y"], capacity=2)
    assert e.value.code == "compiler_refused_rule"
    # Along `y` alone each lane holds all of `x`.
    program = esa.lanes(rhs, "columns", ["y"], capacity=2)
    fields, cells = global_fields(rhs), np.array([[3, 1]], np.int32)
    p, forcing = esa.parameter_vector(rhs), esa.default_forcing_set(rhs)
    found = program(*lane_inputs(rhs, program, fields, cells), p, 0.0, forcing, cells)
    np.testing.assert_array_equal(found, expected_in_lanes(rhs, program, fields, cells))


def test_a_sum_of_a_state_over_the_lanes_is_refused(jax) -> None:
    total = faq(index("c", "m", "j", "k"), [], {"m": "x"})
    rhs = program_of(grid_document((4, 3, 2), {"c": total}, {}, {}, {}))
    with pytest.raises(esa.CompilerRefusedRuleError, match="lane set 'x'"):
        esa.lanes(rhs, "cells", CELL, capacity=2)


def test_lanes_that_do_not_exist_are_refused(jax) -> None:
    rhs = program_of(chemistry())
    for kind, sets in (("columns", ["w"]), ("columns", ["x", "x"]), ("cells", ["x", "y"])):
        with pytest.raises(RangeRestrictionError) as raised:
            esa.lanes(rhs, kind, sets, capacity=2)
        assert raised.value.code == "range_box_invalid"
    with pytest.raises(ValueError, match="at least one lane"):
        esa.lanes(rhs, "cells", CELL, capacity=0)
    with pytest.raises(ValueError, match="'rows'"):
        esa.lanes(rhs, "rows", CELL, capacity=2)
    with pytest.raises(ValueError, match="'often'"):
        esa.lanes(rhs, "cells", CELL, capacity=2, times="often")


def test_a_batch_that_does_not_fit_the_program_is_refused(jax) -> None:
    rhs = program_of(chemistry())
    shared = esa.lanes(rhs, "cells", CELL, capacity=2)
    timed = esa.lanes(rhs, "cells", CELL, capacity=2, times="per_lane")
    p, forcing, u = esa.parameter_vector(rhs), forced(rhs), np.ones(6)
    cells = np.ones((3, 2), np.int32)
    with pytest.raises(SimulationError, match="`t` has the shape"):
        shared(u, [], p, [0.0, 0.1], forcing, cells)
    with pytest.raises(SimulationError, match="`t` has the shape"):
        timed(u, [], p, 0.0, forcing, cells)
    with pytest.raises(SimulationError, match="`cells` has the shape"):
        shared(u, [], p, 0.0, forcing, cells.T)
    with pytest.raises(SimulationError, match="holds integers"):
        shared(u, [], p, 0.0, forcing, cells * 1.0)
    with pytest.raises(SimulationError, match=r"index 5 of 'y', which is not in 1\.\.4"):
        shared(u, [], p, 0.0, forcing, cells * [[1], [5], [1]])
    with pytest.raises(SimulationError, match="`active`"):
        shared(u, [], p, 0.0, forcing, cells, [True])
