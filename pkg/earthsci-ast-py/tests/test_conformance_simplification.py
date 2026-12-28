"""Conformance harness adapter: the simplification corpus.

Contract (tests/conformance/simplification/README.md): run
``simplify_expressions`` on each manifest input and deep-compare the result to
the committed golden as parsed JSON (key order free, numbers by value) and the
count to ``fired``; assert idempotency on the golden and input purity. Also
checks that ``esm_problem`` runs the pass by default and reports it, and that
every rewrite is exact: the rewritten expression evaluates to the bits the
original does at signed zeros, infinities, NaN and subnormal inputs (a NaN
result may differ only in sign and payload).
"""

from __future__ import annotations

import copy
import itertools
import json
import math
import random
import struct
from pathlib import Path

import numpy as np
import pytest

import earthsci_ast as esm
from earthsci_ast import simplification, simplify_expressions
from earthsci_ast.parse import _parse_expression
from earthsci_ast.problem import _rhs_of

_TESTS_DIR = Path(__file__).resolve().parents[3] / "tests"
_MANIFEST = _TESTS_DIR / "conformance" / "simplification" / "manifest.json"


def _fixtures(*, include_json_only=False):
    manifest = json.loads(_MANIFEST.read_text())
    assert manifest["category"] == "simplification"
    assert manifest["fixtures"]
    fixtures = manifest["fixtures"]
    if include_json_only:
        fixtures += manifest["json_only_fixtures"]
    return [pytest.param(f, id=f["id"]) for f in fixtures]


@pytest.mark.parametrize("fixture", _fixtures(include_json_only=True))
def test_simplify_expressions_matches_golden(fixture):
    doc = json.loads((_TESTS_DIR / fixture["input"]).read_text())
    pristine = copy.deepcopy(doc)
    rewritten, fired = simplify_expressions(doc)
    assert doc == pristine, "simplify_expressions mutated its input"
    if fixture.get("fires", True) is False:
        assert fired == 0
        assert rewritten == doc
        return
    golden = json.loads((_TESTS_DIR / fixture["golden"]).read_text())
    assert fired == fixture["fired"]
    assert rewritten == golden
    again, refired = simplify_expressions(golden)
    assert refired == 0
    assert again == golden


@pytest.mark.parametrize("fixture", _fixtures())
def test_esm_problem_reports_the_pass(fixture):
    path = str(_TESTS_DIR / fixture["input"])
    on = esm.esm_problem(path, (0.0, 1.0))
    names = [r.name for r in on.compiler_report.passes]
    assert names.index("power_lowering") < names.index("simplification")
    (record,) = [r for r in on.compiler_report.passes if r.name == "simplification"]
    assert record.ran
    assert (record.fired > 0) == (fixture.get("fires", True) is not False)
    off = esm.esm_problem(path, (0.0, 1.0), passes="simplification=off")
    (record,) = [r for r in off.compiler_report.passes if r.name == "simplification"]
    assert not record.ran and record.fired == 0


def test_simplification_does_not_change_region_balance_check():
    path = _TESTS_DIR / "conformance" / "array_region_cover" / "fixtures" / "cover_gap.esm"
    doc = json.loads(path.read_text())
    lhs = doc["models"]["Rod"]["equations"][0]["lhs"]
    shift = lhs["expr"]["args"][0]["args"][1]
    shift["args"][1] = {"op": "*", "args": [1, 1]}

    # The composed shift is outside the forms the balance check analyses.
    # The compiler may simplify it after the balance check has inspected it.
    for enabled in (False, True):
        problem = esm.esm_problem(doc, (0.0, 1.0), passes={"simplification": enabled})
        record = next(r for r in problem.compiler_report.passes if r.name == "simplification")
        assert (record.fired > 0) == enabled


_SPECIAL = [
    0.0,
    -0.0,
    1.0,
    -1.0,
    2.5,
    -3.0,
    0.1,
    math.inf,
    -math.inf,
    math.nan,
    5e-324,
    -5e-324,
    1e308,
    -1e308,
]


def _bits(x: float) -> int:
    return struct.unpack("<q", struct.pack("<d", x))[0]


def _same(x: float, y: float) -> bool:
    """The pass's promise: the same bits, except a NaN's sign and payload."""
    x, y = float(x), float(y)
    if math.isnan(x) or math.isnan(y):
        return math.isnan(x) and math.isnan(y)
    return _bits(x) == _bits(y)


def _evaluable(e) -> bool:
    if isinstance(e, dict):
        if e.get("op") in ("faq", "index", "apply_operator", "true", "false"):
            return False
        return all(_evaluable(a) for a in e.get("args", []))
    return True


def _assert_exact(expr, names=("a", "b", "c"), values=_SPECIAL):
    simplified, _ = simplify_expressions(expr)
    original = _parse_expression(expr)
    rewritten = _parse_expression(simplified)
    with np.errstate(all="ignore"):
        for point in itertools.product(values, repeat=len(names)):
            bindings = dict(zip(names, point))
            want = esm.evaluate(original, bindings)
            got = esm.evaluate(rewritten, bindings)
            assert _same(want, got), (expr, simplified, bindings, want, got)


def test_fixture_rewrites_are_exact():
    doc = json.loads((_TESTS_DIR / "conformance/simplification/fixtures/forms.esm").read_text())
    checked = 0
    for eq in doc["models"]["M"]["equations"]:
        if _evaluable(eq["rhs"]):
            _assert_exact(eq["rhs"])
            checked += 1
    assert checked > 30


def _random_expr(rng: random.Random, depth: int):
    leaves = ["a", "b", "c", 0, -0.0, 1, -1, 2, 0.5, 3.0]
    if depth == 0 or rng.random() < 0.25:
        return rng.choice(leaves)
    kind = rng.choice(["neg", "neg", "+", "-", "*", "*", "/", "cmp", "abs", "ifelse", "not"])
    sub = lambda: _random_expr(rng, depth - 1)  # noqa: E731
    if kind == "neg":
        return {"op": "-", "args": [sub()]}
    if kind in ("+", "-", "*"):
        return {"op": kind, "args": [sub() for _ in range(rng.randint(1 if kind != "-" else 2, 4))]}
    if kind == "/":
        return {"op": "/", "args": [sub(), sub()]}
    if kind == "abs":
        return {"op": "abs", "args": [sub()]}
    cmp = {"op": rng.choice(["==", "!=", "<", "<=", ">", ">="]), "args": [sub(), sub()]}
    if kind == "cmp":
        return {"op": "ifelse", "args": [cmp, sub(), sub()]}
    if kind == "not":
        return {"op": "ifelse", "args": [{"op": "not", "args": [cmp]}, sub(), sub()]}
    return {"op": "ifelse", "args": [cmp, sub(), sub()]}


def test_random_rewrites_are_exact():
    rng = random.Random(20261222)
    values = [0.0, -0.0, 1.0, -2.0, math.inf, -math.inf, math.nan, 5e-324]
    fired = 0
    for _ in range(400):
        expr = _random_expr(rng, 4)
        fired += simplify_expressions(expr)[1]
        _assert_exact(expr, values=values)
    assert fired > 400


def test_value_path_keeps_a_shaped_branch():
    # ifelse(true, scalar, array) on the value path keeps the array branch,
    # whose shape the variable takes (esm-spec §4.3.4).
    expr = {"op": "ifelse", "args": [1, "a", "field"]}
    assert simplify_expressions(expr) == (expr, 0)
    inside = {"op": "faq", "args": [], "expr": expr, "output_idx": [], "ranges": {"i": [1, 1]}}
    assert simplify_expressions(inside)[0]["expr"] == "a"


def test_build_agrees_bit_for_bit_with_the_pass_off():
    rhs = {
        "op": "+",
        "args": [
            {"op": "*", "args": [{"op": "-", "args": ["x"]}, {"op": "-", "args": ["k"]}]},
            {"op": "-", "args": [{"op": "-", "args": [{"op": "/", "args": ["x", 1]}]}]},
            {"op": "-", "args": ["x"]},
        ],
    }
    doc = {
        "esm": "2.6.0",
        "metadata": {"name": "Simplified"},
        "models": {
            "M": {
                "variables": {
                    "x": {"type": "unknown", "units": "1", "default": 1.0},
                    "k": {"type": "parameter", "units": "1", "default": 2.0},
                },
                "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": rhs}],
            }
        },
    }
    on = esm.esm_problem(doc, (0.0, 1.0), compiler="interpreter")
    off = esm.esm_problem(doc, (0.0, 1.0), compiler="interpreter", passes="simplification=off")
    assert next(r for r in on.compiler_report.passes if r.name == "simplification").fired >= 3
    on_rhs, state, _ = _rhs_of(on)
    off_rhs, _, _ = _rhs_of(off)
    # The right-hand side refuses a non-finite derivative, so the state stays
    # where every derivative is finite.
    for x in (0.0, -0.0, 1.0, -2.5, 0.1, 5e-324, -5e-324, 3e100):
        state[0] = x
        with np.errstate(all="ignore"):
            assert _same(on_rhs(0.0, state)[0], off_rhs(0.0, state)[0]), x


def test_long_literal_prefix():
    for op, values, folded in (("+", [1] * 4096, 4096), ("*", [2, 0] + [2] * 4094, 0)):
        expr = {"op": op, "args": [*values, "x"]}
        assert simplify_expressions(expr) == ({"op": op, "args": [folded, "x"]}, 1)


def _regression_document(rhs):
    return {
        "esm": "2.6.0",
        "metadata": {"name": "SimplificationRegression"},
        "models": {
            "op": {
                "variables": {"x": {"type": "unknown", "units": "1", "default": 1.0}},
                "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": rhs}],
            }
        },
    }


def _op(op, *args, **fields):
    return {"op": op, "args": list(args), **fields}


def test_json_respects_declaration_names_and_metadata():
    doc = _regression_document(_op("*", "x", 1))
    doc["metadata"]["x_esd"] = _op("*", 3, 1)
    rewritten, count = simplify_expressions(doc)
    assert count == 1
    assert rewritten["models"]["op"]["equations"][0]["rhs"] == "x"
    assert rewritten["metadata"] == doc["metadata"]


def test_json_preserves_pending_template_matches():
    rhs = _op("*", "x", 1)
    doc = _regression_document(rhs)
    doc["models"]["op"]["operators"] = {
        "double": {"params": ["u"], "match": _op("*", "u", 1), "body": _op("*", "u", 2)}
    }
    assert simplify_expressions(doc) == (doc, 0)
    problem = esm.esm_problem(doc, (0.0, 1.0), compiler="interpreter")
    evaluate, state, _ = _rhs_of(problem)
    assert evaluate(0.0, state)[0] == 2


def test_json_preserves_pending_shape_overloads():
    path = _TESTS_DIR / "conformance/simplification/fixtures/pending_shape_overload.esm"
    doc = json.loads(path.read_text())

    rewritten, count = simplify_expressions(doc)
    for candidate in (doc, rewritten):
        problem = esm.esm_problem(
            candidate, (0.0, 1.0), compiler="interpreter", passes="simplification=off"
        )
        evaluate, state, _ = _rhs_of(problem)
        assert evaluate(0.0, state)[0] == 3
    assert (rewritten, count) == (doc, 0)

    resolved = esm.lower_expression_templates(doc)
    assert simplify_expressions(resolved)[1] == 1


@pytest.mark.parametrize("call_kind", ["const-body", "reference-body", "by-name"])
def test_json_preserves_gather_through_operator_definitions(call_kind):
    base = _op("const", value=[1, 2])
    if call_kind == "by-name":
        ref = _op("identity", _op("*", base, 1))
        operators = {"identity": {"params": ["a"], "body": "a"}}
    else:
        ref = _op("apply_operator", name="table", bindings={})
        operators = {}
        if call_kind == "reference-body":
            operators["data"] = {"params": [], "body": base}
            base = _op("apply_operator", name="data", bindings={})
        operators["table"] = {"params": [], "body": _op("*", base, 1)}
    doc = _regression_document(_op("index", ref, 3))
    doc["models"]["op"]["operators"] = operators

    for candidate in (doc, simplify_expressions(doc)[0]):
        problem = esm.esm_problem(
            candidate, (0.0, 1.0), compiler="interpreter", passes="simplification=off"
        )
        evaluate, state, _ = _rhs_of(problem)
        assert evaluate(0.0, state)[0] == 0


@pytest.mark.parametrize(
    ("rhs", "expected"),
    [
        (
            _op(
                "index",
                _op(
                    "reshape",
                    _op("ifelse", _op(">", _op("const", value=[1, 2]), 0), 7, 7),
                    shape=[2, 1],
                ),
                2,
                1,
            ),
            7,
        ),
        (_op("index", _op("*", _op("const", value=[1, 2]), 1), 3), 0),
        (
            _op(
                "faq",
                expr=_op("atan", _op("/", 1, _op("ifelse", _op(">", "t", 0), 0.0, -0.0))),
                output_idx=[],
                ranges={"i": [1, 1]},
            ),
            -math.pi / 2,
        ),
        (
            _op(
                "faq",
                expr=_op("ifelse", _op("==", 16777216, 16777217), 1, 2),
                output_idx=[],
                ranges={"i": [1, 1]},
            ),
            2,
        ),
    ],
    ids=["reshape", "zero-ghost", "signed-zero", "literal-precision"],
)
def test_build_preserves_conditional_and_gather_semantics(rhs, expected):
    doc = _regression_document(rhs)
    for passes in ("simplification=off", "simplification=on"):
        problem = esm.esm_problem(doc, (0.0, 1.0), compiler="interpreter", passes=passes)
        evaluate, state, _ = _rhs_of(problem)
        with np.errstate(divide="ignore"):
            assert _same(evaluate(0.0, state)[0], expected)


def _subscript_document(subscript):
    cell = lambda c: {"op": "index", "args": ["u", "k", c]}  # noqa: E731
    read = {
        "op": "index",
        "args": [
            {
                "op": "makearray",
                "args": [],
                "regions": [[[1, 1]], [[2, 2]]],
                "values": [cell(1), cell(2)],
            },
            subscript,
        ],
    }

    def faq(expr):
        return {
            "op": "faq",
            "args": [],
            "output_idx": ["k", "i"],
            "ranges": {"k": {"from": "lev"}, "i": {"from": "comp"}},
            "expr": expr,
        }

    lhs = faq({"op": "D", "args": [{"op": "index", "args": ["u", "k", "i"]}], "wrt": "t"})
    return {
        "esm": "2.6.0",
        "metadata": {"name": "ScalarSubscript"},
        "index_sets": {
            "lev": {"kind": "interval", "size": 3},
            "comp": {"kind": "interval", "size": 2},
        },
        "models": {
            "P": {
                "variables": {"u": {"type": "unknown", "shape": ["lev", "comp"], "default": 1.0}},
                "equations": [{"lhs": lhs, "rhs": faq({"op": "*", "args": [-0.5, read]})}],
            }
        },
    }


def test_scalar_subscript_conditional_is_decided():
    # A gather's subscript is not a scalar FAQ position, but a conditional
    # over loop symbols and literals is one number whatever it keeps.
    true = {"op": "true", "args": []}
    doc = _subscript_document({"op": "ifelse", "args": [true, "i", 1]})
    out, fired = simplify_expressions(doc)
    rhs = out["models"]["P"]["equations"][0]["rhs"]
    assert fired == 1
    assert rhs["expr"]["args"][1]["args"][1] == "i"
    # A name no enclosing node binds may be an array: kept.
    kept = _subscript_document({"op": "ifelse", "args": [true, "i", "w"]})
    assert simplify_expressions(kept) == (kept, 0)
    # Outside the faq, i is not a loop symbol.
    loose = {"op": "index", "args": ["A", {"op": "ifelse", "args": [true, "i", 1]}]}
    assert simplify_expressions(loose) == (loose, 0)
    # The build decides it too and gives the same derivatives.
    results = []
    for passes in ("simplification=off", "simplification=on"):
        problem = esm.esm_problem(doc, (0.0, 1.0), compiler="interpreter", passes=passes)
        record = next(r for r in problem.compiler_report.passes if r.name == "simplification")
        assert (record.fired > 0) == (passes == "simplification=on")
        evaluate, state, _ = _rhs_of(problem)
        state[:] = np.arange(1.0, 1.0 + len(state))
        results.append(evaluate(0.0, state))
    assert np.array_equal(results[0], results[1])
    assert np.array_equal(results[1], -0.5 * state)


def test_lifted_contribution_uses_the_wrappers_loop_scope():
    stencil = _op("makearray", regions=[[[1, 2]]], values=[_op("index", "x", "i")])
    read = _op("index", "A", _op("ifelse", 1, "i", 1))
    doc = _regression_document(_op("+", stencil, read))
    doc["index_sets"] = {"cell": {"kind": "interval", "size": 2}}
    doc["models"]["op"]["variables"]["A"] = {
        "type": "parameter",
        "shape": ["cell"],
        "default": [2, 3],
    }
    problem = esm.esm_problem(doc, (0.0, 1.0), compiler="interpreter")
    record = next(r for r in problem.compiler_report.passes if r.name == "simplification")
    assert record.fired == 1
    evaluate, state, _ = _rhs_of(problem)
    assert np.array_equal(evaluate(0.0, state), state + [2, 3])


@pytest.mark.parametrize(
    ("gathers", "shape", "outside", "undeclared"),
    [
        (["i"], None, "i", None),
        (["i"], None, "k", "k"),
        # The lift takes its loops from the first complete gather only.
        (["i", "j"], None, "j", "j"),
        # A state with a shape is not lifted, so nothing binds the outer name.
        (["i"], ["cell"], "i", "i"),
    ],
)
def test_validation_binds_only_the_loops_of_the_pointwise_lift(gathers, shape, outside, undeclared):
    total = _op("+", *(_op("index", "x", symbol) for symbol in gathers))
    stencil = _op("makearray", regions=[[[1, 2]]], values=[total])
    doc = _regression_document(_op("+", stencil, outside))
    doc["index_sets"] = {"cell": {"kind": "interval", "size": 2}}
    if shape:
        doc["models"]["op"]["variables"]["x"]["shape"] = shape
    if undeclared is None:
        esm.load_string(json.dumps(doc))
        return
    with pytest.raises(Exception, match=f"Variable 'op.{undeclared}' referenced in equation"):
        esm.load_string(json.dumps(doc))


def test_lift_keeps_qualified_subscripts_visible_to_validation():
    gather = _op("index", "x", "missing.i")
    doc = _regression_document(_op("makearray", regions=[[[1, 2]]], values=[gather]))
    result = esm.validate_text(json.dumps(doc))
    assert "unresolved_scoped_ref" in {e.code for e in result.structural_errors}


@pytest.mark.parametrize("outside", ["i", "j"])
def test_lift_skips_gathers_of_states_without_stencils(outside):
    total = _op("+", _op("index", "y", "j"), _op("index", "x", "i"))
    stencil = _op("makearray", regions=[[[1, 2]]], values=[total])
    doc = _regression_document(_op("+", stencil, outside))
    model = doc["models"]["op"]
    model["variables"]["y"] = {"type": "unknown", "default": 1.0}
    model["equations"].append({"lhs": _op("D", "y", wrt="t"), "rhs": "y"})
    if outside == "i":
        esm.load_string(json.dumps(doc))
    else:
        with pytest.raises(Exception, match="Variable 'op.j' referenced in equation"):
            esm.load_string(json.dumps(doc))


def _count_field_walks(monkeypatch):
    """The nodes whose fields typed equality walks, so a test is independent of timing."""
    fields = simplification.fields
    walked = []

    def count_fields(node):
        walked.append(node)
        return fields(node)

    monkeypatch.setattr(simplification, "fields", count_fields)
    return walked


@pytest.mark.parametrize("make", [esm.ExprNode, simplification._TypedTree().make])
def test_equality_compares_shared_nodes_once(monkeypatch, make):
    depth = 10

    def doubled():
        expr = "p"
        for _ in range(depth):
            expr = make(op="*", args=[expr, expr])
        return expr

    compared = _count_field_walks(monkeypatch)
    assert simplification._TypedTree().equal(doubled(), doubled())
    assert len(compared) == depth


def test_lifted_equal_branches_stay_one_node(monkeypatch):
    depth = 10

    def squared_branch():
        expr = "p"
        for _ in range(depth):
            expr = _op("^", expr, 2)
        return expr

    stencil = _op("makearray", regions=[[[1, 2]]], values=[_op("index", "x", "i")])
    conditional = _op("ifelse", _op(">", "p", 0), squared_branch(), squared_branch())
    doc = _regression_document(_op("+", stencil, conditional))
    doc["models"]["op"]["variables"]["p"] = {"type": "parameter", "default": 1.0}

    # The loader shares equal branches and the lift keeps them shared, so they are
    # equal without a comparison of their fields.
    compared = _count_field_walks(monkeypatch)
    problem = esm.esm_problem(doc, (0.0, 1.0), compiler="interpreter")
    counts = {r.name: r.fired for r in problem.compiler_report.passes}
    assert counts["power_lowering"] == 2 * depth
    assert counts["simplification"] == 1
    assert not compared
    evaluate, state, _ = _rhs_of(problem)
    assert np.array_equal(evaluate(0.0, state), state + 1)
