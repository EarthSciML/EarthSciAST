"""Range-restricted right-hand sides in Python (CONFORMANCE_SPEC §5.50).

Under ``compiler="jax"`` Python selects an operator, reports its halo and its
element reads, restricts it to a tile and evaluates it over lanes, and runs every
case of the suite.
Under any other compiler every entry point of API_SPEC §5.8 "Range-restricted
right-hand sides" raises ``compiler_unavailable``, naming the call.

The suite compares bit for bit. A program of the ``jax`` compiler is compiled as
one piece, and XLA rounds the same expression differently in another program, so
here a tile or a lane is compared with the whole domain at the tolerance of the
operations it does.
"""

from __future__ import annotations

import functools
import json

import numpy as np
import pytest
from array_program_helpers import ALGEBRAIC, TRANSCENDENTAL
from conftest import CONFORMANCE_DIR
from element_read_helpers import assert_reads_cover, listed, of_output, reach
from lane_helpers import assert_at_cells, assert_lanes, expected_in_lanes, lane_inputs
from public_program_helpers import assert_same_fields
from tile_helpers import evaluated, global_fields, owned_cells, packed, reassembled, whole

import earthsci_ast as esa
from earthsci_ast.error_handling import COMPILER_UNAVAILABLE
from earthsci_ast.errors import RangeRestrictionError, SimulationError

SUITE = CONFORMANCE_DIR / "range_restricted_rhs"
MANIFEST = json.loads((SUITE / "manifest.json").read_text())
CASES = MANIFEST["cases"]


def _problem(case: dict, compiler: str = "native"):
    path = SUITE / case["document"]
    return esa.esm_problem(
        _corrected(json.loads(path.read_text())),
        (0.0, 1.0),
        metaparameters=case.get("metaparameters") or {},
        base_path=str(path.parent),
        compiler=compiler,
    )


def _corrected(document: dict) -> dict:
    """``document`` with an output axis of its own for each axis of an observed.

    One document of the suite defines the boundary values of its tracer, which
    are 1 everywhere, by a ``faq`` that names one symbol for both of its output
    axes. No compiler of this binding can say what that is.
    """
    for model in document["models"].values():
        for equation in model.get("equations", []):
            rhs = equation["rhs"]
            if isinstance(rhs, dict) and rhs.get("output_idx") == ["gl", "gl"]:
                sets = model["variables"][equation["lhs"]]["shape"]
                rhs["output_idx"] = ["gc", "gl"]
                rhs["ranges"] = {s: {"from": name} for s, name in zip(["gc", "gl"], sets)}
    return document


# --------------------------------------------------------------------------- #
# Compilers without programs
# --------------------------------------------------------------------------- #


@pytest.fixture(scope="module", params=["native", "interpreter"])
def prob(request):
    # The suite says of Python what holds under these compilers.
    assert "python" in MANIFEST["scope_excluded"]
    return _problem(CASES[0], request.param)


@pytest.mark.parametrize(
    ("name", "call"),
    [
        ("rhs_program", lambda p: esa.rhs_program(p)),
        ("select", lambda p: esa.select(p, writes="all", terms="all")),
        ("halo", lambda p: esa.halo(p, None)),
        ("element_reads", lambda p: esa.element_reads(p)),
        ("reads_at_cells", lambda p: esa.reads_at_cells(None, ["x"], [[1]])),
        ("restrict", lambda p: esa.restrict(p, None, owned={}, storage={})),
        ("tile_layout", lambda p: esa.tile_layout(p)),
        ("lanes", lambda p: esa.lanes(p, "cells", ["x"], capacity=4)),
        ("cell_program", lambda p: esa.cell_program(p, ["x"])),
    ],
)
def test_entry_point_raises_compiler_unavailable(prob, name, call):
    with pytest.raises(esa.CompilerUnavailableError) as info:
        call(prob)
    assert info.value.code == COMPILER_UNAVAILABLE
    assert f"`{name}`" in str(info.value)


# --------------------------------------------------------------------------- #
# The suite under `jax`
# --------------------------------------------------------------------------- #


@functools.cache
def _whole_program(document: str, metaparameters: str) -> esa.RhsProgram:
    """The whole right-hand side of a document, built once."""
    case = {"document": document, "metaparameters": json.loads(metaparameters)}
    return esa.rhs_program(_problem(case, "jax"))


def _origin(entry: dict) -> esa.TermOrigin:
    return esa.TermOrigin(**entry)


def _selected(prog: esa.RhsProgram, selection: dict) -> esa.RhsProgram:
    terms = selection["terms"]
    return esa.select(
        prog,
        writes=selection["writes"],
        terms=terms if terms == "all" else [_origin(entry) for entry in terms],
    )


def _decomposition(entry: dict) -> esa.Decomposition:
    axes = {axis["index_set"]: axis["period"] for axis in entry["axes"]}
    return esa.Decomposition(axes, dict(entry["faces"]))


def _halo_rows(case: dict) -> dict:
    return {(r["variable"], r["index_set"]): (r["lo"], r["hi"]) for r in case["halo"]}


def _restricted(op, dec, tile: dict) -> esa.TileProgram:
    boxes = {k: {s: tuple(r) for s, r in tile[k].items()} for k in ("owned", "storage")}
    return esa.restrict(op, dec, **boxes)


def _assert_layout(op: esa.RhsProgram, tile: esa.TileProgram, dec: esa.Decomposition) -> None:
    """The blocks are those of the operator in its order, column-major over their
    storage, one after another."""
    layout = esa.tile_layout(tile)
    for blocks, whole_blocks, length in (
        (layout.u, op.state_layout, layout.n_u),
        (layout.aux, op.aux_layout, layout.n_aux),
    ):
        assert [block.name for block in blocks] == [block.name for block in whole_blocks]
        base = 0
        for block, held in zip(blocks, whole_blocks):
            extents = [high - low + 1 for low, high in block.storage]
            assert block.base == base
            assert list(block.strides) == [int(np.prod(extents[:k])) for k in range(len(extents))]
            base += int(np.prod(extents))
            for name, extent, stored in zip(block.sets, held.shape, extents):
                assert name in dec.axes or name in dec.faces or stored == extent
        assert length == base


def _tile_partition(op, case):
    dec = _decomposition(case["decomposition"])
    assert esa.halo(op, dec) == _halo_rows(case)
    fields = global_fields(op)
    expected = whole(op, fields)
    for tiling in case["tilings"]:
        tiles = [_restricted(op, dec, tile) for tile in tiling["tiles"]]
        for tile in tiles:
            _assert_layout(op, tile, dec)
        found = reassembled(op, tiles, fields, dec)
        # The fixtures add, multiply, divide and compare.
        assert_same_fields(op, found, expected, ALGEBRAIC)


def _tile_ok(op, case):
    dec = _decomposition(case["decomposition"])
    tile = _restricted(op, dec, case["tile"])
    fields = global_fields(op)
    there, here = owned_cells(op, esa.tile_layout(tile))
    expected = whole(op, fields)[there]
    found = evaluated(tile, fields, dec)[here]
    assert abs(found - expected).max() <= ALGEBRAIC * abs(expected).max()


def _assert_refused(case, call):
    expect = case["expect_error"]
    with pytest.raises(RangeRestrictionError) as info:
        call()
    assert info.value.code == expect["code"]
    message = str(info.value)
    for name in ("variable", "index_set"):
        if name in expect:
            assert expect[name] in message
            assert getattr(info.value, name) == expect[name]
    if "missing" in expect:
        assert info.value.missing == tuple(expect["missing"])


def _tile_error(op, case):
    dec = _decomposition(case["decomposition"])
    _assert_refused(case, lambda: _restricted(op, dec, case["tile"]))


def _halo_ok(op, case):
    dec = _decomposition(case["decomposition"])
    assert esa.halo(op, dec) == _halo_rows(case)
    assert reach(op, esa.element_reads(op), dec) == _halo_rows(case)


def _halo_error(op, case):
    _assert_refused(case, lambda: esa.halo(op, _decomposition(case["decomposition"])))


def _element_reads(op, case):
    reads = of_output(esa.element_reads(op), case["output"])
    exact = []
    for entry in case["cells"]:
        found = listed(reads, case["sets"], entry["cell"])
        exact += [elements.exact for elements in found.values()]
        assert set(found) == set(entry["reads"])
        for name, expected in entry["reads"].items():
            if expected == "every":
                assert found[name].at is None, name
                continue
            # A scalar has one element, at position 0.
            index = np.array(expected, dtype=int).reshape(len(expected), -1) - 1
            strides = np.cumprod([1, *reads.shapes[name][:-1]])[: index.shape[1]]
            assert sorted(index @ strides) == list(found[name].at), name
    assert all(exact) == case["exact"]


def _element_reads_cost(prog, case):
    """The work follows the lengths of the axes and not the number of cells."""
    counts = []
    for grid in case["grids"]:
        sizes = json.dumps({name: grid[name] for name in ("NX", "NY")})
        op = _selected(_whole_program(case["document"], sizes), case["selection"])
        counts.append((esa.element_reads(op).evaluations, grid["work"]))
    (first, unit), *_ = counts
    assert first > 0
    assert all(count * unit == first * work for count, work in counts)


def _lane_program(op, case, times="shared") -> esa.LaneProgram:
    kind, sets = case["lane_kind"], case["lane_sets"]
    return esa.lanes(op, kind, sets, capacity=case["capacity"], times=times)


def _assert_lane_layout(op: esa.RhsProgram, program: esa.LaneProgram, case: dict) -> None:
    """The blocks are those of the operator in its order, one after another, with
    the axes that are not lane sets."""
    layout = esa.lane_layout(program)
    assert layout.sets == tuple(case["lane_sets"])
    for blocks, whole_blocks, length in (
        (layout.u, op.state_layout, layout.n_u),
        (layout.aux, op.aux_layout, layout.n_aux),
    ):
        whole_names = [block.name for block in whole_blocks]
        assert [b.name for b in blocks] == [n for n in whole_names if n in {b.name for b in blocks}]
        offset = 0
        for block in blocks:
            assert not set(block.sets) & set(layout.sets)
            assert block.offset == offset
            offset += int(np.prod(block.extents))
        assert length == offset


def _assert_cells(op: esa.RhsProgram, case: dict, fields: dict, cells: np.ndarray) -> None:
    """The cells of a batch, on buffers over the whole domain."""
    program = esa.cell_program(op, case["lane_sets"], capacity=case["capacity"])
    u, aux = packed(op.state_layout, fields), packed(op.aux_layout, fields)
    arguments = u, aux, esa.parameter_vector(op), 0.0, esa.default_forcing_set(op)
    found = program(*arguments, cells)
    whole, zeros = op(*arguments), np.zeros(op.n_states)
    assert_at_cells(op, case["lane_sets"], found, whole, zeros, cells, TRANSCENDENTAL)


def _lanes(op, case):
    shared = _lane_program(op, case)
    _assert_lane_layout(op, shared, case)
    fields = global_fields(op)
    p, forcing = esa.parameter_vector(op), esa.default_forcing_set(op)
    # A batch at mixed times is refused by a binding that computes an observed of the
    # time over the whole domain. Here each lane has its value at its own time.
    assert not MANIFEST["whole_domain_time_fill"]["python"]
    # One of the fixtures' functions of the time at most, in sums and products.
    for batch in case["batches"]:
        cells = np.array(batch["cells"], np.int32).reshape(case["capacity"], -1).T
        count, times = batch["n"], batch.get("times", 0.0)
        program = _lane_program(op, case, "per_lane") if "times" in batch else shared
        u, aux = lane_inputs(op, program, fields, cells)
        expected = expected_in_lanes(op, program, fields, cells, times)
        found = program(u, aux, p, times, forcing, cells)
        assert_lanes(program, found, expected, TRANSCENDENTAL, count)
        active = np.arange(case["capacity"]) < count
        masked = program(u, aux, p, times, forcing, cells, active)
        assert_lanes(program, masked, expected, TRANSCENDENTAL, count)
        assert not masked.reshape(-1, case["capacity"])[:, count:].any()
        if "times" not in batch:
            _assert_cells(op, case, fields, cells[:, :count])
        control = case.get("negative_control") or {}
        if control.get("batch") == batch["id"]:
            swapped = np.arange(case["capacity"])
            first, second = (lane - 1 for lane in control["swap_lanes"])
            swapped[[first, second]] = second, first
            u, aux = (v.reshape(-1, case["capacity"])[:, swapped].ravel() for v in (u, aux))
            other = program(u, aux, p, times, forcing, cells)
            with pytest.raises(AssertionError):
                assert_lanes(program, other, expected, TRANSCENDENTAL, count)


def _lanes_error(op, case):
    with pytest.raises(SimulationError) as info:
        _lane_program(op, case)
    assert info.value.code == case["expect_error"]["code"]
    assert "lane" in str(info.value)


def _selection_sum(prog, case):
    for eq in prog.source.prepared.source_equations:
        name = eq.rhs.expr and eq.lhs.expr.args[0].args[0]
        origins = [[o.to_json() for o in c.origins] for c in eq.contributions]
        assert origins == case["contributions"][name]
    fields = global_fields(prog)
    total = {name: np.zeros(field.shape) for name, field in fields.items()}
    size = {name: np.zeros(field.shape) for name, field in fields.items()}
    for entry in case["operators"]:
        op = _selected(prog, entry)
        assert [block.name for block in op.state_layout] == entry["writes"]
        assert [block.name for block in op.aux_layout] == entry["aux"]
        value = whole(op, fields)
        for block in op.state_layout:
            part = value[block.offset : block.offset + int(np.prod(block.shape))]
            part = part.reshape(block.shape, order="F")
            total[block.name] += part
            size[block.name] += abs(part)
    error = abs(packed(prog.state_layout, total) - whole(prog, fields))
    assert (error <= case["tolerance"]["rel"] * packed(prog.state_layout, size)).all()


def _selection_error(prog, case):
    _assert_refused(case, lambda: _selected(prog, case["selection"]))


def _selection_ok(prog, case):
    op = _selected(prog, case["selection"])
    assert [block.name for block in op.aux_layout] == case["aux"]
    value = whole(op, global_fields(op))
    for block in op.state_layout:
        part = value[block.offset : block.offset + int(np.prod(block.shape))]
        assert (part == 0).all() == (block.name in case["zero_rows"])


#: What each kind of case checks, of the selected operator.
CHECKS = {
    "tile_partition": _tile_partition,
    "tile_ok": _tile_ok,
    "tile_error": _tile_error,
    "halo_ok": _halo_ok,
    "halo_error": _halo_error,
    "element_reads": _element_reads,
    "lanes": _lanes,
    "lanes_error": _lanes_error,
}
#: The same, of the whole right-hand side.
SELECTION_CHECKS = {
    "selection_sum": _selection_sum,
    "selection_error": _selection_error,
    "selection_ok": _selection_ok,
    "element_reads_cost": _element_reads_cost,
}


def test_every_kind_of_case_is_known():
    assert {case["kind"] for case in CASES} == {*CHECKS, *SELECTION_CHECKS}


@pytest.mark.parametrize(
    "case",
    [pytest.param(case, id=case["id"]) for case in CASES],
)
def test_case_under_jax(jax, case):
    prog = _whole_program(case["document"], json.dumps(case.get("metaparameters") or {}))
    if case["kind"] in SELECTION_CHECKS:
        SELECTION_CHECKS[case["kind"]](prog, case)
    else:
        CHECKS[case["kind"]](_selected(prog, case["selection"]), case)


def _operators() -> list:
    """Each operator that a case of the suite selects, once. The largest document
    is left out because of its size."""
    found = {}
    for case in CASES:
        if (
            "selection" in case
            and not case["kind"].startswith("selection")
            and "regional_inflow" not in case["document"]
        ):
            sizes = json.dumps(case.get("metaparameters") or {})
            key = case["document"], sizes, json.dumps(case["selection"])
            found.setdefault(key, pytest.param(*key, id=case["id"]))
    return list(found.values())


@pytest.mark.parametrize(("document", "sizes", "selection"), _operators())
def test_no_element_outside_the_report_matters(jax, document, sizes, selection):
    op = _selected(_whole_program(document, sizes), json.loads(selection))
    # Two arms of a limiter both count as read, whichever is taken.
    exact = document.endswith("element_reads.esm")
    assert_reads_cover(op, exact_elements_matter=exact, trials=8 if exact else 1)
