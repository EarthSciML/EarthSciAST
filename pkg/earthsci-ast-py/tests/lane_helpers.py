"""Batches of lanes, for the tests of lane programs: the buffers of a batch from
the global state, and the part of a whole derivative that its lanes compute."""

from __future__ import annotations

from collections.abc import Mapping, Sequence

import numpy as np
from array_program_helpers import REDUCTION, assert_field, faq, index, op
from tile_helpers import packed

import earthsci_ast as esa
from earthsci_ast.jax_compiler.tiles import extent_of


def extents_of(rhs: esa.RhsProgram, sets: Sequence[str]) -> list[int]:
    return [extent_of(rhs.source.prepared, name) for name in sets]


def in_lanes(rhs: esa.RhsProgram, blocks, sets: Sequence[str], fields, cells) -> dict:
    """What each lane holds of ``fields``, by name: the axes inside a lane in their
    order, column-major, and then the lanes."""
    held = {}
    for block in blocks:
        axes = rhs.source.prepared.var_axes.get(block.name, ())
        lead = [axes.index(name) for name in sets]
        field = np.moveaxis(fields[block.name], lead, range(len(lead)))
        columns = [field[tuple(cell - 1)] for cell in np.asarray(cells).T]
        assert block.extents == np.shape(columns[0])
        held[block.name] = np.stack([np.ravel(c, order="F") for c in columns], axis=1)
    return held


def _flat(held: Mapping[str, np.ndarray]) -> np.ndarray:
    return np.concatenate([np.zeros(0), *(np.ravel(rows) for rows in held.values())])


def lane_inputs(rhs, program: esa.LaneProgram, fields, cells) -> tuple[np.ndarray, np.ndarray]:
    """``u`` and ``aux`` of a batch."""
    layout = esa.lane_layout(program)
    return tuple(
        _flat(in_lanes(rhs, blocks, layout.sets, fields, cells))
        for blocks in (layout.u, layout.aux)
    )


def by_name(rhs: esa.RhsProgram, vector: np.ndarray) -> dict[str, np.ndarray]:
    """A whole derivative as one array for each state."""
    return {
        b.name: vector[b.offset : b.offset + int(np.prod(b.shape))].reshape(b.shape, order="F")
        for b in rhs.state_layout
    }


def whole_at(rhs, fields, t: float = 0.0, p=None, forcing=None) -> dict[str, np.ndarray]:
    """The derivative over the whole domain at one time, by name."""
    p = esa.parameter_vector(rhs) if p is None else p
    u, aux = packed(rhs.state_layout, fields), packed(rhs.aux_layout, fields)
    return by_name(rhs, rhs(u, aux, p, t, forcing or esa.default_forcing_set(rhs)))


def expected_in_lanes(rhs, program, fields, cells, t=0.0, p=None, forcing=None) -> np.ndarray:
    """The derivative of each lane, from the whole domain evaluated once for each
    time that a lane has."""
    layout = esa.lane_layout(program)
    times = np.broadcast_to(np.asarray(t, dtype=float), program.capacity)
    result = np.zeros((layout.n_u, program.capacity))
    for time in np.unique(times):
        derivative = whole_at(rhs, fields, time, p, forcing)
        rows = in_lanes(rhs, layout.u, layout.sets, derivative, cells)
        found = np.concatenate(list(rows.values()))
        result[:, times == time] = found[:, times == time]
    return result.ravel()


def assert_lanes(program, found, expected, tolerance: float, count: int | None = None) -> None:
    """The first ``count`` lanes agree, each state relative to its largest value."""
    layout, used = esa.lane_layout(program), slice(count)
    found, expected = (np.reshape(v, (layout.n_u, program.capacity)) for v in (found, expected))
    for block in layout.u:
        rows = slice(block.offset, block.offset + int(np.prod(block.extents)))
        assert_field(found[rows, used], expected[rows, used], tolerance, block.name)


def assert_at_cells(rhs, sets, found, whole, before, cells, tolerance=REDUCTION) -> None:
    """``found`` is ``whole`` at the cells and ``before``, unchanged, elsewhere,
    each state relative to its largest value."""
    found, whole, before = (by_name(rhs, np.asarray(v)) for v in (found, whole, before))
    for name, values in found.items():
        axes = rhs.source.prepared.var_axes.get(name, ())
        if not set(sets) <= set(axes):
            np.testing.assert_array_equal(values, before[name], err_msg=name)
            continue
        listed = np.zeros([values.shape[axes.index(s)] for s in sets], bool)
        listed[tuple(np.asarray(cells) - 1)] = True
        order = sorted(range(len(sets)), key=lambda slot: axes.index(sets[slot]))
        listed = listed.transpose(order)
        listed = listed.reshape([n if axis in sets else 1 for axis, n in zip(axes, values.shape)])
        listed = np.broadcast_to(listed, values.shape)
        difference = abs(values - whole[name])[listed]
        assert difference.max(initial=0.0) <= tolerance * abs(whole[name]).max(), name
        np.testing.assert_array_equal(values[~listed], before[name][~listed], err_msg=name)


# --------------------------------------------------------------------------- #
# Documents
# --------------------------------------------------------------------------- #

_CELL = ["i", "j", "k"]
_OVER = dict(zip(_CELL, ["x", "y", "z"]))
#: What gives a parameter's data while a program runs.
FED = {"update": {"kind": "schedule", "interval": 60.0, "handler": {"handler_id": "h"}}}


def grid_document(
    size: tuple[int, int, int],
    states: Mapping[str, object],
    observeds: Mapping[str, tuple[list[str], object]],
    fed: Mapping[str, list[str]],
    parameters: Mapping[str, float],
    fixed: Mapping[str, tuple[list[str], object]] | None = None,
) -> dict:
    """States over ``x``, ``y`` and ``z``, by the expression of each one's derivative
    at the cell ``i, j, k``. An observed is given by the symbols of its axes and its
    expression, and one that is ``fixed`` by its index sets and its values."""
    fixed = fixed or {}
    shape = list(_OVER.values())

    def over(symbols: list[str]) -> dict:
        return {s: _OVER[s] for s in symbols}

    return {
        "esm": "2.6.0",
        "metadata": {"name": "Grid"},
        "index_sets": {name: {"kind": "interval", "size": n} for name, n in zip(shape, size)},
        "models": {
            "M": {
                "variables": {
                    **{
                        name: {"type": "unknown", "shape": shape, "default": 1.0} for name in states
                    },
                    **{
                        name: {"type": "unknown", "shape": list(over(symbols).values())}
                        for name, (symbols, _) in observeds.items()
                    },
                    **{name: {"type": "unknown", "shape": s} for name, (s, _) in fixed.items()},
                    **{
                        name: {"type": "parameter", "shape": sets, "default": 1.0, **FED}
                        for name, sets in fed.items()
                    },
                    **{n: {"type": "parameter", "default": v} for n, v in parameters.items()},
                },
                "equations": [
                    *(
                        {"lhs": name, "rhs": {"op": "const", "args": [], "value": value}}
                        for name, (_, value) in fixed.items()
                    ),
                    *(
                        {"lhs": name, "rhs": faq(body, symbols, over(symbols))}
                        for name, (symbols, body) in observeds.items()
                    ),
                    *(
                        {
                            "lhs": faq(op("D", index(name, *_CELL), wrt="t"), _CELL, _OVER),
                            "rhs": faq(body, _CELL, _OVER),
                        }
                        for name, body in states.items()
                    ),
                ],
            }
        },
    }


def chemistry(size: tuple[int, int, int] = (5, 4, 3)) -> dict:
    """Three species that react in each cell, at a rate that follows a temperature
    interpolated in time between two fields, with the sun of the cell's column, a
    loss at the ground, and a source that is a sum over the whole of ``x``."""
    here = lambda name: index(name, *_CELL)  # noqa: E731
    observeds = {
        "temp": (
            _CELL,
            op("+", here("before"), op("*", "t", op("-", here("after"), here("before")))),
        ),
        "rate": (_CELL, op("*", 2.0, op("exp", op("/", op("neg", "energy"), here("temp"))))),
        "sun": (
            ["i", "j"],
            op("max", 0.0, op("cos", op("+", op("*", 0.4, "i"), op("*", 3.0, "t")))),
        ),
        "light": (["i", "j"], op("*", index("sun", "i", "j"), index("albedo", "j"))),
        # What is far away counts less.
        "source": (
            ["i"],
            faq(
                op("/", index("stack", "m"), op("+", 1.0, op("abs", op("-", "i", "m")))),
                [],
                {"m": "x"},
            ),
        ),
        "react": (_CELL, op("*", here("rate"), here("a"), here("b"))),
    }
    split = op("*", index("light", "i", "j"), here("c"))
    ground = op("ifelse", op("==", "k", 1), op("*", "deposit", here("a")), 0.0)
    states = {
        "a": op("-", op("-", split, here("react")), ground),
        "b": op("+", op("-", split, here("react")), index("source", "i")),
        "c": op("-", here("react"), split),
    }
    fed = {
        "before": list(_OVER.values()),
        "after": list(_OVER.values()),
        "albedo": ["y"],
        "stack": ["x"],
    }
    return grid_document(size, states, observeds, fed, {"energy": 1.0, "deposit": 0.1})


def column(size: tuple[int, int, int] = (5, 4, 6)) -> dict:
    """A tracer that is mixed along ``z`` only, with a flux through each face, a
    running value from the ground up, a running sum from the top down, a sum over
    the column, and a read at a level that the state decides."""
    here = lambda name: index(name, *_CELL)  # noqa: E731
    below = index("c", "i", "j", op("-", "k", 1))
    above = lambda name: index(name, "i", "j", op("+", "k", 1))  # noqa: E731
    observeds = {
        "flux": (
            _CELL,
            op(
                "ifelse",
                op("==", "k", 1),
                op("*", -1.0, index("ground", "i", "j")),
                op("*", index("mix", "j", "k"), op("-", here("c"), below)),
            ),
        ),
        "carried": (
            _CELL,
            op(
                "ifelse",
                op("<=", "k", 1),
                here("c"),
                op("+", op("*", 0.5, index("carried", "i", "j", op("-", "k", 1))), here("c")),
            ),
        ),
        "load": (
            _CELL,
            faq(index("c", "i", "j", "m"), [], {"m": "z"}, filter=op(">=", "m", "k")),
        ),
        "top": (["i", "j"], op("+", 1.0, op("floor", op("*", 2.0, index("c", "i", "j", 1))))),
    }
    tendency = op(
        "+",
        op("-", above("flux"), here("flux")),
        op("*", -0.01, op("*", here("carried"), faq(index("c", "i", "j", "m"), [], {"m": "z"}))),
        op("*", "drag", here("load")),
        op(
            "*",
            op("sin", op("+", "t", index("area", "i"))),
            index("flux", "i", "j", index("top", "i", "j")),
        ),
    )
    fed = {"mix": ["y", "z"], "ground": ["x", "y"]}
    fixed = {"area": (["x"], [1.0 + 0.25 * k for k in range(size[0])])}
    return grid_document(size, {"c": tendency}, observeds, fed, {"drag": -0.05}, fixed)


def program_of(document: dict) -> esa.RhsProgram:
    return esa.rhs_program(esa.esm_problem(document, (0.0, 1.0), compiler="jax"))


def forced(rhs: esa.RhsProgram, seed: int = 5) -> esa.ForcingSet:
    """Forcing that differs from cell to cell."""
    rng = np.random.default_rng(seed)
    return esa.forcing_set(
        rhs, [rng.uniform(0.5, 1.5, int(np.prod(s.shape))) for s in rhs.forcing_slots]
    )


def table_read(size: tuple[int, int, int] = (3, 3, 4)) -> dict:
    """A state that says which entry of a table of three it reads."""
    here = op("floor", index("c", *_CELL))
    fixed = {"table": (["x"], [1.0, 2.0, 3.0])}
    return grid_document(size, {"c": index("table", here)}, {}, {}, {}, fixed)


def program_size(program) -> int:
    """The number of nodes, those in loops included."""

    def size(body) -> int:
        inner = [getattr(node, "body", None) for node in body.nodes]
        return len(body.nodes) + sum(size(part) for part in inner if part is not None)

    return size(program.body)


def jaxpr_size(function, *arguments) -> int:
    """The number of equations JAX traces ``function`` to, those in loops included."""
    import jax

    def size(closed) -> int:
        count = 0
        for equation in closed.eqns:
            count += 1
            for value in equation.params.values():
                for part in value if isinstance(value, (tuple, list)) else (value,):
                    part = getattr(part, "jaxpr", part)
                    count += size(part) if hasattr(part, "eqns") else 0
        return count

    return size(jax.make_jaxpr(function)(*arguments).jaxpr)
