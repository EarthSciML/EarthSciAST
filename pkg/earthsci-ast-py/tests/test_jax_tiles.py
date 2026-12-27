"""Tiles of a domain under the ``jax`` compiler: put together, they are the whole
domain, and one compiled program serves every tile that sees the same thing."""

from __future__ import annotations

import json
from itertools import product

import numpy as np
import pytest
from array_program_helpers import REDUCTION, faq, index, op
from public_program_helpers import CONFORMANCE, GRIDDED, assert_same_fields
from tile_helpers import (
    evaluated,
    global_fields,
    owned_cells,
    packed,
    reassembled,
    tile_inputs,
    whole,
)

import earthsci_ast as esa
from earthsci_ast.array_program.builder import Builder
from earthsci_ast.array_program.demand import ConstantValues, Frame
from earthsci_ast.array_program.nodes import Sweep
from earthsci_ast.array_program.recurrences import checks_of_loop
from earthsci_ast.errors import RangeRestrictionError, SimulationError

NZ = 4


def _next(symbol: str, size: int, by: int, periodic: bool) -> object:
    """The cell ``by`` after ``symbol``, round the domain where it is periodic."""
    moved = op("+", symbol, by)
    if not periodic:
        return moved
    edge, other = (1, size) if by < 0 else (size, 1)
    return op("ifelse", op("==", symbol, edge), other, moved)


def plume(nx: int, ny: int, *, periodic: bool, layers: bool = True) -> dict:
    """A tracer ``c[x, y, z]`` (or ``c[x, y]``) carried along ``x`` by a wind given
    as data, spread along ``y``, and, with layers, thinned by the mass above it: a
    running value along ``z`` and a sum over ``z``."""
    cell = ["i", "j", "k"] if layers else ["i", "j"]
    sets = dict(zip(cell, ["x", "y", "z"]))
    x_after, x_before = (_next("i", nx, by, periodic) for by in (1, -1))

    def at(name: str, *cells: object) -> dict:
        return index(name, *cells, *cell[2:])

    # Two reads apart from the flux itself, so that reaches add up.
    flux = op("*", index("wind", "j"), op("-", at("c", "i", "j"), at("c", x_before, "j")))
    spread = op(
        "+",
        at("c", "i", op("-", "j", 1)),
        op("*", -2.0, at("c", "i", "j")),
        at("c", "i", op("+", "j", 1)),
    )
    tendency = op(
        "+",
        op("-", at("flux", "i", "j"), at("flux", x_after, "j")),
        op("*", "kappa", spread),
        op("*", index("area", "i"), at("emis", "i", "j")),
    )
    definitions = {"flux": flux}
    if layers:
        above = op("+", index("above", "i", "j", op("-", "k", 1)), at("c", "i", "j"))
        definitions["above"] = op("ifelse", op("<=", "k", 1), at("c", "i", "j"), above)
        column = faq(index("c", "i", "j", "m"), [], {"m": "z"})
        tendency = op("+", tendency, op("*", -0.01, op("*", at("above", "i", "j"), column)))
    shape = list(sets.values())
    fed = {"update": {"kind": "schedule", "interval": 60.0, "handler": {"handler_id": "h"}}}
    return {
        "esm": "2.6.0",
        "metadata": {"name": "Plume"},
        "index_sets": {
            "x": {"kind": "interval", "size": nx},
            "y": {"kind": "interval", "size": ny},
            "z": {"kind": "interval", "size": NZ},
        },
        "models": {
            "M": {
                "variables": {
                    "c": {"type": "unknown", "shape": shape, "default": 1.0},
                    "kappa": {"type": "parameter", "default": 0.3},
                    "wind": {"type": "parameter", "shape": ["y"], "default": 2.0, **fed},
                    "emis": {"type": "parameter", "shape": shape, "default": 1.0, **fed},
                    "area": {"type": "unknown", "shape": ["x"]},
                    **{name: {"type": "unknown", "shape": shape} for name in definitions},
                },
                "equations": [
                    {
                        "lhs": "area",
                        "rhs": {
                            "op": "const",
                            "args": [],
                            "value": [1.0 + 0.25 * k for k in range(nx)],
                        },
                    },
                    *(
                        {"lhs": name, "rhs": faq(body, cell, sets)}
                        for name, body in definitions.items()
                    ),
                    {
                        "lhs": faq(op("D", at("c", "i", "j"), wrt="t"), cell, sets),
                        "rhs": faq(tendency, cell, sets),
                    },
                ],
            }
        },
    }


def program_of(document: dict) -> esa.RhsProgram:
    return esa.rhs_program(esa.esm_problem(document, (0.0, 1.0), compiler="jax"))


def forced(op: esa.RhsProgram) -> esa.ForcingSet:
    """Forcing that differs from cell to cell."""
    rng = np.random.default_rng(5)
    return esa.forcing_set(
        op, [rng.uniform(0.5, 1.5, slot.shape).ravel() for slot in op.forcing_slots]
    )


def tiled(op, dec, cuts: dict[str, list[tuple[int, int]]], halo: dict[str, tuple[int, int]]):
    """The tiles whose owned boxes are every combination of ``cuts``."""
    tiles = []
    for ranges in product(*cuts.values()):
        owned = dict(zip(cuts, ranges))
        storage = {s: (low - halo[s][0], high + halo[s][1]) for s, (low, high) in owned.items()}
        tiles.append(esa.restrict(op, dec, owned=owned, storage=storage))
    return tiles


# --------------------------------------------------------------------------- #
# Put together
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize("periodic", [True, False], ids=["periodic", "bounded"])
@pytest.mark.parametrize("layers", [False, True], ids=["2d", "3d"])
def test_the_tiles_of_a_domain_make_the_whole(jax, periodic, layers) -> None:
    op = program_of(plume(9, 7, periodic=periodic, layers=layers))
    dec = esa.Decomposition({"x": 9 if periodic else None, "y": None})
    reach = esa.halo(op, dec)
    assert reach == {("M.c", "x"): (1, 1), ("M.c", "y"): (1, 1)}
    fields, forcing = global_fields(op), forced(op)
    tiles = tiled(
        op,
        dec,
        {"x": [(1, 3), (4, 4), (5, 9)], "y": [(1, 4), (5, 7)]},
        {s: reach["M.c", s] for s in ("x", "y")},
    )
    found = reassembled(op, tiles, fields, dec, forcing)
    # The document adds up a column of cells.
    assert_same_fields(op, found, whole(op, fields, forcing), REDUCTION)


def test_a_periodic_axis_may_be_one_tile_or_stored_whole(jax) -> None:
    op = program_of(plume(6, 5, periodic=True))
    dec = esa.Decomposition({"x": 6})
    fields, forcing = global_fields(op), forced(op)
    expected = whole(op, fields, forcing)
    for boxes in (
        [((1, 6), (0, 7))],
        [((1, 6), (1, 6))],
        [((1, 2), (1, 6)), ((3, 6), (1, 6))],
        # Storage that holds some cells twice.
        [((1, 3), (-3, 6)), ((4, 6), (0, 9))],
    ):
        tiles = [esa.restrict(op, dec, owned={"x": o}, storage={"x": s}) for o, s in boxes]
        found = reassembled(op, tiles, fields, dec, forcing)
        assert_same_fields(op, found, expected, REDUCTION)


def test_a_neighbour_table_is_read_across_the_seam(jax) -> None:
    # Which cell lies west is data, and the read is of an observed.
    document = plume(8, 3, periodic=False, layers=False)
    model = document["models"]["M"]
    model["variables"]["west"] = {"type": "unknown", "shape": ["x"]}
    west = {"op": "const", "args": [], "value": [8, 1, 2, 3, 4, 5, 6, 7]}
    model["equations"].insert(0, {"lhs": "west", "rhs": west})
    model["equations"][-1]["rhs"]["expr"] = index("flux", index("west", "i"), "j")
    model["equations"][2]["rhs"]["expr"] = index("c", index("west", "i"), "j")
    op = program_of(document)
    dec = esa.Decomposition({"x": 8})
    assert esa.halo(op, dec) == {("M.c", "x"): (2, 0)}
    fields, forcing = global_fields(op), forced(op)
    tiles = tiled(op, dec, {"x": [(1, 2), (3, 5), (6, 8)]}, {"x": (2, 0)})
    found = reassembled(op, tiles, fields, dec, forcing)
    # Nothing is computed: a value is moved.
    np.testing.assert_array_equal(found, whole(op, fields, forcing))


def test_an_operator_reads_what_it_does_not_write_from_its_own_storage(jax) -> None:
    source = CONFORMANCE / "range_restricted_rhs" / "fixtures" / "selection_two_operator.esm"
    prog = esa.rhs_program(esa.esm_problem(str(source), (0.0, 1.0), compiler="jax"))
    op = esa.select(prog, writes=["Chem.NO2"], terms=[esa.TermOrigin(coupling=0)])
    dec = esa.Decomposition({"x": None})
    tile = esa.restrict(op, dec, owned={"x": (4, 6)}, storage={"x": (3, 8)})
    layout = esa.tile_layout(tile)
    assert (layout.n_u, layout.n_aux) == (6, 6)
    assert layout.aux == (esa.TileBlock("Chem.O3", ("x",), ((3, 8),), (), 0, (1,)),)
    assert layout.u == (esa.TileBlock("Chem.NO2", ("x",), ((3, 8),), ((4, 6),), 0, (1,)),)
    assert esa.tile_layout(op).u[0].owned == ((1, 10),)


def test_data_may_be_summed_along_a_cut_axis(jax) -> None:
    # `total` sums the state, so it is left to another operator.
    prog = esa.rhs_program(esa.esm_problem(str(GRIDDED), (0.0, 1.0), compiler="jax"))
    dec = esa.Decomposition({"x": None, "y": None})
    boxes = {"owned": {"x": (2, 4), "y": (1, 5)}, "storage": {"x": (1, 4), "y": (1, 5)}}
    with pytest.raises(RangeRestrictionError, match="'Grid2D.total' is one number"):
        esa.restrict(prog, dec, **boxes)
    model = json.loads(GRIDDED.read_text())
    grid = model["models"]["Grid2D"]
    grid["equations"] = [e for e in grid["equations"] if "total" not in json.dumps(e["lhs"])]
    del grid["variables"]["total"]
    op = program_of(model)
    fields, forcing = global_fields(op), forced(op)
    tiles = tiled(op, dec, {"x": [(1, 2), (3, 6)], "y": [(1, 5)]}, {"x": (1, 0), "y": (0, 0)})
    found = reassembled(op, tiles, fields, dec, forcing)
    assert_same_fields(op, found, whole(op, fields, forcing), REDUCTION)


# --------------------------------------------------------------------------- #
# One program for many tiles
# --------------------------------------------------------------------------- #


def _interior(nx: int, x: int, *, periodic: bool = True) -> tuple:
    """A tile of 3 by 2 cells that begins at ``x`` and sees no edge."""
    op = program_of(plume(nx, 9, periodic=periodic))
    dec = esa.Decomposition({"x": nx if periodic else None, "y": None})
    owned = {"x": (x, x + 2), "y": (4, 5)}
    storage = {"x": (x - 1, x + 3), "y": (3, 6)}
    return op, dec, esa.restrict(op, dec, owned=owned, storage=storage)


def test_every_interior_tile_has_the_same_program(jax, compilations) -> None:
    op, dec, first = _interior(16, 3)
    fields, forcing = global_fields(op), forced(op)
    expected = whole(op, fields, forcing)
    evaluated(first, fields, dec, forcing)
    done = len(compilations)
    for x in (4, 9, 13):
        tile = esa.restrict(
            op,
            dec,
            owned={"x": (x, x + 2), "y": (6, 7)},
            storage={"x": (x - 1, x + 3), "y": (5, 8)},
        )
        assert tile.program.signature == first.program.signature
        there, here = owned_cells(op, esa.tile_layout(tile))
        found = evaluated(tile, fields, dec, forcing)[here]
        assert abs(found - expected[there]).max() <= REDUCTION * abs(expected).max()
    assert len(compilations) == done
    edge = esa.restrict(
        op, dec, owned={"x": (1, 3), "y": (4, 5)}, storage={"x": (0, 4), "y": (3, 6)}
    )
    assert edge.program.signature != first.program.signature


def test_the_size_of_a_tile_program_does_not_follow_the_domain(jax) -> None:
    def nodes(nx: int, *, periodic: bool) -> int:
        _, _, tile = _interior(nx, 5, periodic=periodic)
        loops = [n.body for n in tile.program.body.nodes if isinstance(n, Sweep)]
        return len(tile.program.body.nodes) + sum(len(body.nodes) for body in loops)

    assert nodes(12, periodic=True) == nodes(60, periodic=True) == nodes(60, periodic=False)


def _origins(op, dec, xs) -> tuple[list, np.ndarray]:
    tiles = [
        esa.restrict(
            op,
            dec,
            owned={"x": (x, x + 2), "y": (4, 5)},
            storage={"x": (x - 1, x + 3), "y": (3, 6)},
        )
        for x in xs
    ]
    return tiles, np.stack([tile.origin for tile in tiles])


@pytest.mark.parametrize("over", ["scan", "vmap"])
def test_a_tile_fragment_runs_in_a_callers_program(jax, over) -> None:
    op, dec, tile = _interior(16, 3)
    fields, forcing = global_fields(op), forced(op)
    tiles, origins = _origins(op, dec, (3, 6, 9, 12))
    states = np.stack([tile_inputs(t, fields, dec)[0] for t in tiles])
    p = esa.parameter_vector(tile)
    traced = []

    def one(u, origin):
        traced.append(1)
        value, checks = tile.fragment(u, np.zeros(0), p, 0.0, forcing.buffers, origin)
        return value, checks.index

    if over == "scan":

        def every(states, origins):
            step = lambda carry, given: (carry, one(*given))  # noqa: E731
            return jax.lax.scan(step, 0, (states, origins))[1]

    else:
        every = jax.vmap(one)
    found, faults = jax.jit(every)(states, origins)
    assert len(traced) == 1
    assert (np.asarray(faults) == -1).all()
    expected = whole(op, fields, forcing)
    for value, t in zip(np.asarray(found), tiles):
        there, here = owned_cells(op, esa.tile_layout(t))
        assert abs(value[here] - expected[there]).max() <= REDUCTION * abs(expected).max()


def test_an_origin_that_needs_another_program_is_refused(jax) -> None:
    op, dec, tile = _interior(16, 5)
    fields, forcing = global_fields(op), forced(op)
    tiles, origins = _origins(op, dec, (8,))
    u, aux = tile_inputs(tiles[0], fields, dec)
    p = esa.parameter_vector(tile)
    found = tile(u, aux, p, 0.0, forcing, origins[0])
    np.testing.assert_array_equal(found, tiles[0](u, aux, p, 0.0, forcing))
    with pytest.raises(SimulationError, match="needs a program of its own"):
        tile(u, aux, p, 0.0, forcing, [-1, 2])
    with pytest.raises(SimulationError, match="does not lie in the domain"):
        tile(u, aux, p, 0.0, forcing, [14, 2])
    with pytest.raises(SimulationError, match="one position for each of the 2 cut axes"):
        tile(u, aux, p, 0.0, forcing, [4])


# --------------------------------------------------------------------------- #
# Checks
# --------------------------------------------------------------------------- #


def _message(call) -> str:
    with pytest.raises(SimulationError) as caught:
        call()
    return str(caught.value)


@pytest.mark.parametrize("kind", ["table", "recurrence"])
def test_a_failed_check_names_the_cell_of_the_whole_domain(jax, kind) -> None:
    from earthsci_ast.jax_compiler.faults import first_fault

    document = plume(12, 5, periodic=False)
    model = document["models"]["M"]
    at_cell = index("c", "i", "j", "k")
    if kind == "table":
        # The state says how far along `area` to read. It is small but in one cell.
        far = index("area", op("+", "i", at_cell))
        model["equations"][-1]["rhs"]["expr"] = far
        reads = (9, 4, 2)
    else:
        # One cell reads itself, because the state is large there.
        model["variables"]["lag"] = {"type": "parameter", "default": 0.0}
        body = next(e for e in model["equations"] if e["lhs"] == "above")["rhs"]["expr"]
        body["args"][0] = op("<", at_cell, 5.0)
        body["args"][2]["args"][0]["args"][3] = op("-", "k", "lag")
        reads = (7, 4, 3)
    prog = program_of(document)
    dec = esa.Decomposition({"x": None, "y": None})
    state = np.zeros((12, 5, NZ))
    state[tuple(k - 1 for k in reads)] = 40.0
    fields = {"M.c": state}
    expected = _message(lambda: whole(prog, fields))
    shown = "at index 49," if kind == "table" else "at cell [7,4,3]"
    assert shown in expected
    bad = esa.restrict(
        prog, dec, owned={"x": (6, 9), "y": (3, 4)}, storage={"x": (5, 10), "y": (2, 5)}
    )
    assert _message(lambda: evaluated(bad, fields, dec)) == expected
    # The fragment returns it.
    u, aux = tile_inputs(bad, fields, dec)
    arguments = (u, aux, esa.parameter_vector(bad), 0.0, esa.default_forcing_set(bad).buffers)
    record = jax.jit(bad.fragment)(*arguments, bad.origin).checks
    assert str(first_fault(bad.program, record)) == expected
    # A tile that owns other cells computes nothing at that one.
    other = esa.restrict(
        prog, dec, owned={"x": (2, 5), "y": (3, 4)}, storage={"x": (1, 6), "y": (2, 5)}
    )
    evaluated(other, fields, dec)


def test_the_checks_of_a_loop_are_read_back_from_its_body(jax) -> None:
    prog = program_of(plume(4, 3, periodic=False))
    (loop,) = {n.body for n in prog.program.body.nodes if isinstance(n, Sweep)}
    ((tripped, details),) = checks_of_loop(loop)
    assert loop.type_of(tripped).shape == (4, 3)
    assert [loop.type_of(v).element_type for v in details] == ["int64"] * 3


# --------------------------------------------------------------------------- #
# Refusals
# --------------------------------------------------------------------------- #


def _refused(call) -> RangeRestrictionError:
    with pytest.raises(RangeRestrictionError) as caught:
        call()
    return caught.value


def test_a_cut_along_a_reduction_or_a_recurrence_is_refused(jax) -> None:
    prog = program_of(plume(5, 4, periodic=False))
    dec = esa.Decomposition({"z": None})
    error = _refused(lambda: esa.halo(prog, dec))
    assert (error.code, error.variable, error.index_set) == ("range_global_locality", "M.c", "z")
    error = _refused(lambda: esa.restrict(prog, dec, owned={"z": (1, 2)}, storage={"z": (1, 4)}))
    assert error.code == "range_global_locality"
    assert "'M.c'" in str(error) and "'z'" in str(error)


def test_a_subscript_known_only_at_run_time_is_refused_along_a_cut(jax) -> None:
    document = plume(5, 4, periodic=False)
    rhs = document["models"]["M"]["equations"][-1]["rhs"]
    rhs["expr"] = index("c", index("c", "i", "j", "k"), "j", "k")
    prog = program_of(document)
    error = _refused(lambda: esa.halo(prog, esa.Decomposition({"x": None})))
    assert "a subscript that is known only when the program runs" in str(error)
    # Along another axis it says nothing.
    assert esa.halo(prog, esa.Decomposition({"y": None})) == {("M.c", "y"): (0, 0)}


@pytest.mark.parametrize(
    ("axes", "faces", "owned", "storage", "index_set"),
    [
        ({"x": 4}, {}, (1, 2), (0, 3), "x"),
        ({"x": None}, {"y": "x"}, (1, 2), (0, 3), "y"),
        ({"x": None}, {}, (3, 2), (0, 3), "x"),
        ({"x": None}, {}, (1, 6), (0, 7), "x"),
    ],
    ids=["period", "face extent", "empty", "too long"],
)
def test_a_box_that_does_not_fit_is_refused(jax, axes, faces, owned, storage, index_set) -> None:
    prog = program_of(plume(5, 4, periodic=False))
    dec = esa.Decomposition(axes, faces)
    error = _refused(lambda: esa.restrict(prog, dec, owned={"x": owned}, storage={"x": storage}))
    assert (error.code, error.index_set) == ("range_box_invalid", index_set)


def test_a_box_names_every_cut_index_set_and_no_other(jax) -> None:
    prog = program_of(plume(5, 4, periodic=False))
    dec = esa.Decomposition({"x": None, "y": None})
    x = {"x": (1, 2)}
    assert _refused(lambda: esa.restrict(prog, dec, owned=x, storage=x)).index_set == "y"
    both = {**x, "y": (1, 4)}
    more = {**both, "z": (1, 4)}
    assert _refused(lambda: esa.restrict(prog, dec, owned=both, storage=more)).index_set == "z"


# --------------------------------------------------------------------------- #
# Constant values
# --------------------------------------------------------------------------- #


def test_a_table_is_computed_once_for_all_tiles(jax) -> None:
    prog = program_of(plume(6, 3, periodic=True))
    calls = []

    def evaluate(program):
        calls.append(program.signature)
        return prog.source.compiled.constants(program)

    values = ConstantValues(prog.program, evaluate)
    frame = Frame(prog.program.body)
    constant = next(
        value
        for value, kind in enumerate(prog.program.body.types)
        if kind.element_type == "int64" and not kind.cadence
    )
    np.testing.assert_array_equal(values(frame, constant), values(frame, constant))
    assert len(calls) <= 1
    assert isinstance(Builder(), Builder)


def test_packed_state_is_in_the_layout_of_the_program(jax) -> None:
    prog = program_of(plume(3, 2, periodic=False, layers=False))
    fields = {"M.c": np.arange(6.0).reshape(3, 2)}
    np.testing.assert_array_equal(packed(prog.state_layout, fields), [0, 2, 4, 1, 3, 5])
