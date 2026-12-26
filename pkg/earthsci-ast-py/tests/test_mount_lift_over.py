"""A lifted component runs independently at each cell of its mounting document."""

from __future__ import annotations

import json
from itertools import product

import pytest
from conftest import CONFORMANCE_DIR, load_fixture

from earthsci_ast import (
    evaluate_rhs,
    load_document,
    load_path,
    load_string,
    mount_lift,
    resolve_model_refs,
    resolve_subsystem_refs,
    to_json,
)
from earthsci_ast.inline_tests import run_inline_tests
from earthsci_ast.parse import SubsystemRefError, _parse_esm_data

FIXTURES = CONFORMANCE_DIR / "lift_over"


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
def test_lifted_host_runs_the_shared_assertions_and_column_rhs(compiler):
    loaded = load_path(FIXTURES / "host.esm")
    rows = run_inline_tests(loaded, compiler=compiler)
    assert len(rows) == 96
    assert all(row.passed for row in rows), [row for row in rows if not row.passed]

    cells = list(product((1, 2), repeat=2))
    levels = (1, 2, 3)
    state = {f"Col.y[{i},{j},{k}]": 1.0 for i, j in cells for k in levels}
    state.update({f"Col.z[{i},{j}]": 0.0 for i, j in cells})
    lifted = evaluate_rhs(loaded, state, compiler=compiler)

    host = load_fixture(FIXTURES / "host.esm")
    host_vars = host["models"]["Host"]["variables"]
    for i, j in cells:
        column = load_fixture(FIXTURES / "column.esm")
        column_vars = column["models"]["Col"]["variables"]
        column_vars["a"]["default"] = host_vars["F"]["default"][i - 1][j - 1]
        column_vars["T0"]["default"] = host_vars["T"]["default"][i - 1][j - 1]
        column_state = {f"Col.y[{k}]": 1.0 for k in levels} | {"Col.z": 0.0}
        alone = evaluate_rhs(load_document(column), column_state, compiler=compiler)
        for k in levels:
            assert lifted[f"Col.y[{i},{j},{k}]"].hex() == alone[f"Col.y[{k}]"].hex()
        assert lifted[f"Col.z[{i},{j}]"].hex() == alone["Col.z"].hex()


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
@pytest.mark.parametrize("mode", ["map", "singleton", "contraction"])
def test_lifted_computed_faq_operands_keep_their_column_and_output_indices(
    compiler, mode, tmp_path
):
    path = FIXTURES / "computed-host.esm"
    if mode != "map":
        column = load_fixture(FIXTURES / "computed-column.esm")
        rhs = column["models"]["Col"]["equations"][0]["rhs"]
        operands = (rhs["args"][0], rhs["expr"]["args"][0])
        if mode == "singleton":
            for operand in operands:
                operand["output_idx"].append(1)
            rhs["expr"]["args"].append(1)
        else:
            rhs["ranges"]["repeat"] = [1, 2]
            for operand in operands:
                operand["expr"]["args"].append("repeat")
        (tmp_path / "computed-column.esm").write_text(json.dumps(column))
        (tmp_path / path.name).write_text(path.read_text())
        path = tmp_path / path.name
    loaded = load_path(path)
    rhs = json.loads(to_json(loaded))["models"]["Col"]["equations"][0]["rhs"]
    assert rhs["args"][0] == rhs["expr"]["args"][0]
    assert rhs["args"][0]["args"] == ["u", "scale"]
    state = {f"Col.u[{x},{k}]": float(k) for x in (1, 2) for k in (1, 2, 3)}
    actual = evaluate_rhs(loaded, state, compiler=compiler)
    repeats = 3 if mode == "contraction" else 1
    assert actual == {
        f"Col.u[{x},{k}]": repeats * scale * k for x, scale in ((1, 2), (2, 3)) for k in (1, 2, 3)
    }


def test_repeated_computed_operand_keeps_one_binder_name(tmp_path):
    column = load_fixture(FIXTURES / "computed-column.esm")
    rhs = column["models"]["Col"]["equations"][0]["rhs"]
    rhs["expr"] = {
        "op": "+",
        "args": [rhs["expr"], {"op": "index", "args": [rhs["args"][0], 1]}],
    }
    (tmp_path / "computed-column.esm").write_text(json.dumps(column))
    host_path = tmp_path / "computed-host.esm"
    host_path.write_text((FIXTURES / host_path.name).read_text())
    emitted = json.loads(to_json(load_path(host_path)))["models"]["Col"]["equations"][0]["rhs"]
    assert [read["args"][0] for read in emitted["expr"]["args"]] == emitted["args"] * 2


def test_lifting_edge_is_consumed_and_round_trip_is_stable():
    emitted = to_json(load_path(FIXTURES / "host.esm"))
    column = json.loads(emitted)["models"]["Col"]
    assert "ref" not in column
    assert "lift_over" not in column
    assert column["variables"]["y"]["shape"] == ["x", "y", "lev"]
    assert column["subsystems"]["par"]["variables"]["kfac"]["shape"] == ["x", "y"]
    assert to_json(load_string(emitted)) == emitted


def _doc(**fields):
    return {"esm": "2.6.0", "metadata": {"name": "lift_over_test"}, **fields}


def _interval(size):
    return {"kind": "interval", "size": size}


def _leaf():
    return _doc(
        index_sets={"lev": _interval(2)},
        models={
            "Leaf": {
                "variables": {
                    "profile": {"type": "parameter", "shape": ["lev"], "default": [2, 3]},
                    "inferred": {"type": "unknown"},
                },
                "equations": [
                    {"lhs": "inferred", "rhs": {"op": "+", "args": ["profile", 1]}},
                ],
            }
        },
    )


@pytest.mark.parametrize("placement", ["top_level", "subsystem"])
def test_lift_runs_after_rename_and_uses_the_hosts_folded_size(tmp_path, placement):
    (tmp_path / "leaf.esm").write_text(json.dumps(_leaf()))
    edge = {"ref": "leaf.esm", "index_set_rename": {"lev": "column"}, "lift_over": ["lev"]}
    models = (
        {"Leaf": edge}
        if placement == "top_level"
        else {"Host": {"variables": {}, "equations": [], "subsystems": {"Leaf": edge}}}
    )
    host = _doc(
        models=models,
        metaparameters={"NHOST": {"type": "integer", "default": 3}},
        index_sets={"lev": _interval("NHOST")},
    )
    loaded = load_document(host, base_path=tmp_path)
    leaf = (
        loaded.models["Leaf"]
        if placement == "top_level"
        else loaded.models["Host"].subsystems["Leaf"]
    )
    assert leaf.variables["profile"].shape == ["lev", "column"]
    assert leaf.variables["profile"].default == [[2, 3], [2, 3], [2, 3]]
    assert leaf.variables["inferred"].shape == ["lev", "column"]
    assert not leaf.tests
    assert loaded.index_sets == {"lev": _interval(3), "column": _interval(2)}
    assert leaf.equations[0].rhs.ranges == {"_p0": {"from": "lev"}, "_p1": {"from": "column"}}


def test_lifting_an_assembly_renames_axes_contributed_by_its_own_mounts(tmp_path):
    (tmp_path / "leaf.esm").write_text(json.dumps(_leaf()))
    assembly = _doc(
        models={
            "Assembly": {
                "variables": {},
                "equations": [],
                "subsystems": {"Leaf": {"ref": "leaf.esm"}},
            }
        }
    )
    (tmp_path / "assembly.esm").write_text(json.dumps(assembly))
    host = _doc(
        index_sets={"lev": _interval(4)},
        models={
            "A": {
                "ref": "assembly.esm",
                "lift_over": ["lev"],
                "index_set_rename": {"lev": "column"},
            }
        },
    )
    loaded = load_document(host, base_path=tmp_path)
    assert loaded.models["A"].subsystems["Leaf"].variables["profile"].shape == ["lev", "column"]
    assert loaded.index_sets == {"lev": _interval(4), "column": _interval(2)}


@pytest.mark.parametrize(
    ("axes", "code"),
    [
        ([], "lift_over_invalid"),
        (["x", "x"], "lift_over_invalid"),
        (["x", ""], "lift_over_invalid"),
        ("x", "lift_over_invalid"),
        (["x", "lev"], "lift_over_invalid"),
        (["missing"], "undefined_index_set"),
    ],
)
def test_bad_lift_axes_have_coded_diagnostics(axes, code):
    host = load_fixture(FIXTURES / "host.esm")
    host["models"]["Col"]["lift_over"] = axes
    with pytest.raises(SubsystemRefError) as failure:
        load_document(host, base_path=FIXTURES)
    assert failure.value.code == code
    assert failure.value.path == "/models/Col"


def test_events_are_refused_at_the_lifting_edge(tmp_path):
    leaf = _leaf()
    leaf["models"]["Leaf"]["discrete_events"] = [
        {
            "trigger": {"type": "preset_times", "times": [1]},
            "affects": [{"lhs": "inferred", "rhs": 7}],
        }
    ]
    (tmp_path / "leaf.esm").write_text(json.dumps(leaf))
    host = _doc(
        index_sets={"x": _interval(2)},
        models={"Leaf": {"ref": "leaf.esm", "lift_over": ["x"]}},
    )
    with pytest.raises(SubsystemRefError, match="discrete_events") as failure:
        load_document(host, base_path=tmp_path)
    assert failure.value.code == "lift_over_unsupported"


def test_an_array_default_needs_a_lift_axis_with_a_folded_size(tmp_path):
    (tmp_path / "leaf.esm").write_text(json.dumps(_leaf()))
    host = _doc(
        index_sets={"land": {"kind": "categorical", "members": [1, 2]}},
        models={"Leaf": {"ref": "leaf.esm", "lift_over": ["land"]}},
    )
    with pytest.raises(SubsystemRefError, match="array default") as failure:
        load_document(host, base_path=tmp_path)
    assert failure.value.code == "lift_over_unsupported"


@pytest.mark.parametrize(
    ("expression", "message"),
    [
        ({"op": "transpose", "args": ["profile"], "perm": [1]}, "transpose"),
        (
            {
                "op": "+",
                "args": [
                    {"op": "makearray", "args": [], "regions": [[[1, 2], [1, 2]]], "values": [1]},
                    1,
                ],
            },
            "nested makearray",
        ),
    ],
)
def test_whole_array_constructs_without_a_cell_read_are_refused(tmp_path, expression, message):
    leaf = _leaf()
    model = leaf["models"]["Leaf"]
    model["variables"]["inferred"]["shape"] = ["lev"]
    model["equations"][0]["rhs"] = expression
    (tmp_path / "leaf.esm").write_text(json.dumps(leaf))
    host = _doc(
        index_sets={"x": _interval(2)},
        models={"Leaf": {"ref": "leaf.esm", "lift_over": ["x"]}},
    )
    with pytest.raises(SubsystemRefError, match=message) as failure:
        load_document(host, base_path=tmp_path)
    assert failure.value.code == "lift_over_unsupported"


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
def test_nested_makearray_gathers_at_the_regions_offset(tmp_path, compiler):
    leaf = _leaf()
    leaf["index_sets"]["lev"] = _interval(3)
    model = leaf["models"]["Leaf"]
    model["variables"]["profile"]["default"] = [2, 3, 4]
    model["variables"]["inferred"] = {"type": "unknown", "shape": ["lev"], "default": 0}
    model["equations"] = [
        {
            "lhs": {"op": "D", "args": ["inferred"], "wrt": "t"},
            "rhs": {
                "op": "+",
                "args": [
                    {
                        "op": "makearray",
                        "args": [],
                        "regions": [[[1, 2]]],
                        "values": [
                            {
                                "op": "faq",
                                "args": [],
                                "expr": {"op": "index", "args": ["profile", "j"]},
                                "output_idx": ["j"],
                                "ranges": {"j": [2, 3]},
                            }
                        ],
                    },
                    1,
                ],
            },
        },
    ]
    (tmp_path / "leaf.esm").write_text(json.dumps(leaf))
    host = _doc(
        index_sets={"x": _interval(2)},
        models={"Leaf": {"ref": "leaf.esm", "lift_over": ["x"]}},
    )
    loaded = load_document(host, base_path=tmp_path)
    state = {f"Leaf.inferred[{i},{j}]": 0.0 for i, j in product((1, 2), (1, 2, 3))}
    result = evaluate_rhs(loaded, state, compiler=compiler)
    assert result == {
        f"Leaf.inferred[{i},{j}]": [4.0, 5.0, 1.0][j - 1] for i, j in product((1, 2), (1, 2, 3))
    }


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
def test_gathered_faq_keeps_result_coordinates_under_a_shadowing_loop(tmp_path, compiler):
    def faq(range_name, bounds, expr, output_idx):
        return {
            "op": "faq",
            "args": [],
            "expr": expr,
            "output_idx": output_idx,
            "ranges": {range_name: bounds},
        }

    reduction = faq("j", [1, 2], {"op": "+", "args": ["k", "j"]}, [])
    gathered = faq("k", {"from": "lev"}, reduction, ["k"])
    rhs = faq("j", {"from": "lev"}, gathered, ["j"])
    leaf = _doc(
        index_sets={"lev": _interval(2)},
        models={
            "Leaf": {
                "variables": {"u": {"type": "unknown", "shape": ["lev"], "default": 0}},
                "equations": [{"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": rhs}],
            }
        },
    )
    (tmp_path / "leaf.esm").write_text(json.dumps(leaf))
    host = _doc(
        index_sets={"x": _interval(2)},
        models={"Leaf": {"ref": "leaf.esm", "lift_over": ["x"]}},
    )
    loaded = load_document(host, base_path=tmp_path)
    state = {f"Leaf.u[{i},{j}]": 0.0 for i, j in product((1, 2), repeat=2)}
    assert evaluate_rhs(loaded, state, compiler=compiler) == {
        f"Leaf.u[{i},{j}]": [5.0, 7.0][j - 1] for i, j in product((1, 2), repeat=2)
    }


def test_an_integral_keeps_its_axis_when_it_shadows_the_result_loop(tmp_path):
    leaf = _leaf()
    model = leaf["models"]["Leaf"]
    model["equations"][0]["rhs"] = {
        "op": "faq",
        "args": [],
        "output_idx": ["lev"],
        "ranges": {"lev": {"from": "lev"}},
        "expr": {"op": "integral", "args": ["lev"], "var": "lev", "lower": 1, "upper": 2},
    }
    (tmp_path / "leaf.esm").write_text(json.dumps(leaf))
    host = _doc(
        index_sets={"x": _interval(2)},
        models={"Leaf": {"ref": "leaf.esm", "lift_over": ["x"]}},
    )
    loaded = load_document(host, base_path=tmp_path)
    rhs = loaded.models["Leaf"].equations[0].rhs
    assert rhs.output_idx[-1] != "lev"
    assert rhs.ranges[rhs.output_idx[-1]] == {"from": "lev"}
    assert rhs.expr.var == "lev"
    assert rhs.expr.args == ["lev"]


@pytest.mark.parametrize("explicit_parents", [True, False])
def test_a_gathered_faq_preserves_its_dependent_range_parents(tmp_path, explicit_parents):
    leaf = _leaf()
    model = leaf["models"]["Leaf"]
    leaf["index_sets"]["neighbors"] = {
        "kind": "ragged",
        "of": ["lev"],
        "offsets": "offsets",
        "values": "neighbors",
    }
    model["variables"]["offsets"] = {"type": "parameter", "shape": ["lev"]}
    model["variables"]["neighbors"] = {"type": "parameter", "shape": ["lev", "neighbors"]}
    dependent_range = {"from": "neighbors"}
    if explicit_parents:
        dependent_range["of"] = ["lev"]
    reduction = {
        "op": "faq",
        "args": [],
        "output_idx": ["lev"],
        "ranges": {"lev": {"from": "lev"}, "n": dependent_range},
        "expr": {"op": "index", "args": ["neighbors", "lev", "n"]},
    }
    model["equations"][0]["rhs"] = {
        "op": "faq",
        "args": [],
        "output_idx": ["j"],
        "ranges": {"j": {"from": "lev"}},
        "expr": reduction,
    }
    (tmp_path / "leaf.esm").write_text(json.dumps(leaf))
    host = _doc(
        index_sets={"x": _interval(2)},
        models={"Leaf": {"ref": "leaf.esm", "lift_over": ["x"]}},
    )
    loaded = load_document(host, base_path=tmp_path)
    rhs = loaded.models["Leaf"].equations[0].rhs
    assert rhs.expr.ranges == {"n": {"from": "neighbors", "of": ["j"]}}
    assert rhs.expr.expr.args == ["neighbors", rhs.output_idx[0], "j", "n"]


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
@pytest.mark.parametrize("columns", [1, 3])
def test_lifted_region_values_of_both_section_4_3_2_forms_are_read_per_column(compiler, columns):
    """A ``makearray`` region value of lower rank than its region, and one with a
    literal output index, both in one variable too (esm-spec §4.3.2), lifted over
    1 and 3 columns each fed its own ``a``: the shared assertions hold, and each
    column's right-hand side is bit for bit the column's alone on its input."""
    name = f"region-forms-host-{columns}.esm"
    loaded = load_path(FIXTURES / name)
    rows = run_inline_tests(loaded, compiler=compiler)
    assert len(rows) == 4 * 6 * columns
    assert all(row.passed for row in rows), [row for row in rows if not row.passed]

    cells = list(product(range(1, 4), range(1, 3)))
    states = ("ym", "yf", "yc", "yg")
    state = {
        f"Col.{v}[{x},{k},{s}]": 0.0
        for v in states
        for x in range(1, columns + 1)
        for k, s in cells
    }
    lifted = evaluate_rhs(loaded, state, compiler=compiler)
    inputs = load_fixture(FIXTURES / name)["models"]["Host"]["variables"]["A"]["default"]
    for x in range(1, columns + 1):
        column = load_fixture(FIXTURES / "region-forms-column.esm")
        column["models"]["Col"]["variables"]["a"]["default"] = inputs[x - 1]
        alone = evaluate_rhs(
            load_document(column),
            {f"Col.{v}[{k},{s}]": 0.0 for v in states for k, s in cells},
            compiler=compiler,
        )
        for v in states:
            for k, s in cells:
                assert lifted[f"Col.{v}[{x},{k},{s}]"].hex() == alone[f"Col.{v}[{k},{s}]"].hex()


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
def test_lifted_single_species_region_values(compiler, monkeypatch):
    # Count visits to each makearray root to catch a whole-RHS scan per region.
    strings = mount_lift._strings
    visits = []

    def count_makearray(expr):
        if isinstance(expr, dict) and expr.get("op") == "makearray":
            visits.append(expr)
        return strings(expr)

    monkeypatch.setattr(mount_lift, "_strings", count_makearray)
    loaded = load_path(FIXTURES / "region-forms-single-species-host.esm")
    assert len(visits) == 2  # The whole RHS of f and the makearray nested in g.
    rows = run_inline_tests(loaded, compiler=compiler)
    assert len(rows) == 12
    assert all(row.passed for row in rows), [row for row in rows if not row.passed]


@pytest.mark.parametrize(
    ("name", "reason"),
    [
        ("higher-rank", "rank 3 fills a region of rank 2"),
        ("count-mismatch", "2 non-singleton axes"),
    ],
)
def test_lifted_region_values_that_do_not_fit_are_refused(name, reason):
    with pytest.raises(SubsystemRefError, match=reason) as refused:
        load_path(FIXTURES / f"region-forms-refused-{name}-host.esm")
    assert refused.value.code == "lift_over_unsupported"


_INDEX_FORMS = ("yp", "ye", "yw", "yq")


# The interpreter only: this binding's native compiler refuses the column's own
# `p` (an index into a makearray at symbolic subscripts), lifted or not.
@pytest.mark.parametrize("compiler", ["interpreter"])
@pytest.mark.parametrize("columns", [1, 3])
def test_an_index_into_an_expression_reads_the_expression_at_the_cell(compiler, columns):
    """esm-spec §4.7 item 2: ``index(E, s…)`` at a lifted cell is ``E`` with that
    cell's inputs, indexed on ``E``'s own axes. Lifted over 1 and 3 columns, each fed
    its own ``a`` and ``b``: the shared assertions hold, and each column's right-hand
    side is bit for bit the column's alone on its input."""
    name = f"index-forms-host-{columns}.esm"
    loaded = load_path(FIXTURES / name)
    rows = run_inline_tests(loaded, compiler=compiler)
    assert len(rows) == 4 * 6 * columns
    assert all(row.passed for row in rows), [row for row in rows if not row.passed]

    cells = list(product(range(1, 4), range(1, 3)))
    state = {
        f"Col.{v}[{x},{k},{s}]": 0.0
        for v in _INDEX_FORMS
        for x in range(1, columns + 1)
        for k, s in cells
    }
    lifted = evaluate_rhs(loaded, state, compiler=compiler)
    host = load_fixture(FIXTURES / name)["models"]["Host"]["variables"]
    for x in range(1, columns + 1):
        column = load_fixture(FIXTURES / "index-forms-column.esm")
        column["models"]["Col"]["variables"]["a"]["default"] = host["A"]["default"][x - 1]
        column["models"]["Col"]["variables"]["b"]["default"] = host["B"]["default"][x - 1]
        alone = evaluate_rhs(
            load_document(column),
            {f"Col.{v}[{k},{s}]": 0.0 for v in _INDEX_FORMS for k, s in cells},
            compiler=compiler,
        )
        for v in _INDEX_FORMS:
            for k, s in cells:
                assert lifted[f"Col.{v}[{x},{k},{s}]"].hex() == alone[f"Col.{v}[{k},{s}]"].hex()


def test_a_nested_makearray_of_another_rank_is_still_refused():
    with pytest.raises(SubsystemRefError, match="nested makearray") as refused:
        load_path(FIXTURES / "index-forms-refused-nested-rank-host.esm")
    assert refused.value.code == "lift_over_unsupported"


def test_public_resolvers_refuse_a_lifted_subsystem_reading_a_lifted_sibling():
    doc = _parse_esm_data(load_fixture(FIXTURES / "siblings-subsystem-host.esm"))
    base_path = str(FIXTURES)
    resolve_model_refs(doc, base_path)

    with pytest.raises(SubsystemRefError, match="lifted sibling") as refused:
        resolve_subsystem_refs(doc, base_path)
    assert refused.value.code == "lift_over_unsupported"


@pytest.mark.parametrize(
    "document",
    [
        "per-cell-only",
        "reactions",
        "const",
        "siblings",
        "siblings-refused-axes",
        "siblings-bare-array",
        "siblings-nested",
        "siblings-subsystem",
    ],
)
def test_a_construct_the_lifted_equations_cannot_express_is_refused(document):
    with pytest.raises(SubsystemRefError) as refused:
        load_path(FIXTURES / f"{document}-host.esm")
    assert refused.value.code == "lift_over_unsupported"
    if document.startswith("siblings"):
        where = "Host/subsystems/Reader" if document == "siblings-subsystem" else "Reader"
        assert refused.value.path == f"/models/{where}"


@pytest.mark.parametrize("name", ["siblings", "siblings-bare-array"])
def test_public_model_ref_resolver_refuses_sibling_reads(name):
    document = _parse_esm_data(json.loads((FIXTURES / f"{name}-host.esm").read_text()))
    with pytest.raises(SubsystemRefError) as refused:
        resolve_model_refs(document, str(FIXTURES))
    assert refused.value.code == "lift_over_unsupported"
    assert refused.value.path == "/models/Reader"


@pytest.mark.parametrize("compiler", ["native", "interpreter"])
def test_a_sibling_that_is_not_lifted_is_read_by_name(compiler):
    host = load_path(FIXTURES / "siblings-unlifted-host.esm")
    state = {f"Reader.y[{x},{k}]": 0.0 for x in (1, 2) for k in (1, 2, 3)}
    rates = evaluate_rhs(host, state, compiler=compiler)
    # F[x,k] prof[k] + c, by hand.
    want = [[1.5, 20.5, 300.5], [4.5, 50.5, 700.5]]
    assert [[rates[f"Reader.y[{x},{k}]"] for k in (1, 2, 3)] for x in (1, 2)] == want


def test_an_indexed_array_constant_is_read_at_the_cell(tmp_path):
    column = json.loads((FIXTURES / "const-column.esm").read_text())
    equation = column["models"]["Col"]["equations"][0]
    table = equation["rhs"]["args"][0]
    equation["rhs"] = {
        "op": "faq",
        "args": [],
        "output_idx": ["k"],
        "ranges": {"k": {"from": "lev"}},
        "expr": {
            "op": "*",
            "args": [{"op": "index", "args": [table, "k"]}, {"op": "index", "args": ["a", "k"]}],
        },
    }
    (tmp_path / "const-column.esm").write_text(json.dumps(column))
    host = tmp_path / "const-host.esm"
    host.write_text((FIXTURES / "const-host.esm").read_text())
    state = {f"Col.y[{x},{k}]": 0.0 for x in (1, 2) for k in (1, 2, 3)}
    rates = evaluate_rhs(load_path(host), state, compiler="native")
    want = [[1.0, 4.0, 9.0], [4.0, 10.0, 21.0]]
    assert [[rates[f"Col.y[{x},{k}]"] for k in (1, 2, 3)] for x in (1, 2)] == want


def test_lifted_shifted_computed_gather_keeps_its_zero_ghost():
    alone = load_path(FIXTURES / "index-shift-column.esm")
    lifted = load_path(FIXTURES / "index-shift-host.esm")
    state = {f"Col.y[{k}]": 0.0 for k in (1, 2, 3)}
    lifted_state = {f"Col.y[1,{k}]": 0.0 for k in (1, 2, 3)}
    want = evaluate_rhs(alone, state, compiler="interpreter")
    got = evaluate_rhs(lifted, lifted_state, compiler="interpreter")
    assert [got[f"Col.y[1,{k}]"] for k in (1, 2, 3)] == [want[f"Col.y[{k}]"] for k in (1, 2, 3)]
    assert got["Col.y[1,1]"] == 0


def test_lifted_index_preserves_singleton_broadcast(tmp_path):
    column = load_fixture(FIXTURES / "index-shift-column.esm")
    expr = column["models"]["Col"]["equations"][0]["rhs"]["expr"]
    expr["args"] = [
        {
            "op": "+",
            "args": ["a", {"op": "makearray", "args": [], "regions": [[[1, 1]]], "values": [10]}],
        },
        "k",
    ]
    (tmp_path / "index-shift-column.esm").write_text(json.dumps(column))
    host = load_fixture(FIXTURES / "index-shift-host.esm")
    lifted = load_document(host, base_path=tmp_path)
    alone = load_document(column)
    state = {f"Col.y[{k}]": 0.0 for k in (1, 2, 3)}
    lifted_state = {f"Col.y[1,{k}]": 0.0 for k in (1, 2, 3)}
    want = evaluate_rhs(alone, state, compiler="interpreter")
    got = evaluate_rhs(lifted, lifted_state, compiler="interpreter")
    assert list(got.values()) == list(want.values()) == [12, 14, 18]


@pytest.mark.parametrize("operand", ["literal", "gather", "conditional_and_gather"])
def test_lifted_index_into_explicit_broadcast_does_linear_work(tmp_path, monkeypatch, operand):
    import numpy as np

    from earthsci_ast import numpy_interpreter

    # Count cells passed to the actual addition kernel for either spelling.
    add = numpy_interpreter._fold_add
    broadcast_add = numpy_interpreter._SCALAR_OP_APPLY["+"]
    work = 0

    def count(result):
        nonlocal work
        work += np.size(result)
        return result

    monkeypatch.setattr(numpy_interpreter, "_fold_add", lambda args: count(add(args)))
    monkeypatch.setitem(
        numpy_interpreter._SCALAR_OP_APPLY, "+", lambda args: count(broadcast_add(args))
    )
    host = load_fixture(FIXTURES / "index-shift-host.esm")
    for size in (8, 16):
        column = load_fixture(FIXTURES / "index-shift-column.esm")
        column["index_sets"]["lev"]["size"] = size
        model = column["models"]["Col"]
        model["variables"]["a"].update(type="unknown", default=0)
        array = "a"
        scalar = 1
        if operand != "literal":
            model["variables"]["b"] = dict(model["variables"]["a"])
            model["equations"].append({"lhs": {"op": "D", "args": ["b"], "wrt": "t"}, "rhs": 0})
            scalar = {"op": "index", "args": ["b", "k"]}
        if operand == "conditional_and_gather":
            array = {
                "op": "ifelse",
                "args": [{"op": ">", "args": ["a", 0]}, "a", {"op": "-", "args": ["a"]}],
            }
        model["equations"][0]["rhs"]["expr"]["args"] = [
            {"op": "broadcast", "fn": "+", "args": [array, scalar]},
            "k",
        ]
        model["equations"].append({"lhs": {"op": "D", "args": ["a"], "wrt": "t"}, "rhs": 0})
        (tmp_path / "index-shift-column.esm").write_text(json.dumps(column))
        lifted = load_document(host, base_path=tmp_path)
        state = {f"Col.{name}[1,{k}]": float(k) for k in range(1, size + 1) for name in ("y", "a")}
        if operand == "conditional_and_gather":
            state.update({f"Col.a[1,{k}]": float(-k) for k in range(1, size + 1, 2)})
        if operand != "literal":
            state.update({f"Col.b[1,{k}]": float(2 * k) for k in range(1, size + 1)})
        work = 0
        got = evaluate_rhs(lifted, state, compiler="interpreter")
        expected = [k + 1 if operand == "literal" else 3 * k for k in range(1, size + 1)]
        assert [got[f"Col.y[1,{k}]"] for k in range(1, size + 1)] == expected
        assert work == size


def test_lift_leaves_mismatched_named_axis_orders_to_broadcast(tmp_path):
    column = load_fixture(FIXTURES / "index-shift-column.esm")
    column["index_sets"]["sp"] = _interval(2)
    model = column["models"]["Col"]
    model["variables"]["a"].update(shape=["lev", "sp"], default=[[1, 10], [2, 20], [3, 30]])
    model["variables"]["b"] = {
        "type": "parameter",
        "shape": ["sp", "lev"],
        "default": [[10, 20, 30], [1, 2, 3]],
    }
    model["variables"]["y"]["shape"] = ["lev", "sp"]
    rhs = model["equations"][0]["rhs"]
    rhs["output_idx"].append("s")
    rhs["ranges"]["s"] = {"from": "sp"}
    rhs["expr"]["args"] = [{"op": "+", "args": ["a", "b"]}, "k", "s"]
    (tmp_path / "index-shift-column.esm").write_text(json.dumps(column))
    host = load_fixture(FIXTURES / "index-shift-host.esm")
    lifted = load_document(host, base_path=tmp_path)
    equation = json.loads(to_json(lifted))["models"]["Col"]["equations"][0]
    gather = equation["rhs"]["expr"]
    assert gather["op"] == "index"
    assert gather["args"][0]["op"] == "+"


def test_top_level_mounts_share_the_lifted_names(monkeypatch):
    from earthsci_ast import parse

    doc = _parse_esm_data(load_fixture(FIXTURES / "siblings-host.esm"))
    seen = []
    original = parse._resolve_toplevel_mount

    def resolve(*args, lifted_siblings, **kwargs):
        seen.append(lifted_siblings)
        return original(*args, lifted_siblings=lifted_siblings, **kwargs)

    monkeypatch.setattr(parse, "_resolve_toplevel_mount", resolve)
    with pytest.raises(SubsystemRefError, match="lifted sibling"):
        resolve_model_refs(doc, str(FIXTURES))
    assert seen[0] is seen[1]
    assert seen[0] == {"Source", "Reader"}


def test_a_dotted_location_is_not_a_sibling_read():
    load_path(FIXTURES / "siblings-location-host.esm")
