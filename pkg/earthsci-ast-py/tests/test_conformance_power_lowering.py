"""Conformance harness adapter: the power-lowering corpus.

Contract (tests/conformance/power_lowering/README.md): run ``lower_powers`` on
each manifest input and deep-compare the result to the committed golden as
parsed JSON (key order free, numbers by value) and the count to ``fired``;
assert idempotency on the golden and input purity. Also checks, by building
each fixture, that ``esm_problem`` runs the pass by default and reports it.
"""

from __future__ import annotations

import copy
import json
import math
from pathlib import Path

import numpy as np
import pytest

import earthsci_ast as esm
from earthsci_ast import lower_powers, lowers_exponent
from earthsci_ast.esm_types import ExprNode
from earthsci_ast.problem import _rhs_of

_TESTS_DIR = Path(__file__).resolve().parents[3] / "tests"
_MANIFEST = _TESTS_DIR / "conformance" / "power_lowering" / "manifest.json"


def _fixtures():
    manifest = json.loads(_MANIFEST.read_text())
    assert manifest["category"] == "power_lowering"
    assert manifest["fixtures"]
    return [pytest.param(f, id=f["id"]) for f in manifest["fixtures"]]


@pytest.mark.parametrize("fixture", _fixtures())
def test_lower_powers_matches_golden(fixture):
    doc = json.loads((_TESTS_DIR / fixture["input"]).read_text())
    pristine = copy.deepcopy(doc)
    rewritten, fired = lower_powers(doc)
    assert doc == pristine, "lower_powers mutated its input"
    if fixture.get("fires", True) is False:
        assert fired == 0
        assert rewritten == doc
        return
    golden = json.loads((_TESTS_DIR / fixture["golden"]).read_text())
    assert fired == fixture["fired"]
    assert rewritten == golden
    again, refired = lower_powers(golden)
    assert refired == 0
    assert again == golden


@pytest.mark.parametrize("fixture", _fixtures())
def test_esm_problem_reports_the_pass(fixture):
    path = str(_TESTS_DIR / fixture["input"])
    on = esm.esm_problem(path, (0.0, 1.0))
    (record,) = [r for r in on.compiler_report.passes if r.name == "power_lowering"]
    assert record.ran
    assert (record.fired > 0) == (fixture.get("fires", True) is not False)
    off = esm.esm_problem(path, (0.0, 1.0), passes="power_lowering=off")
    (record,) = [r for r in off.compiler_report.passes if r.name == "power_lowering"]
    assert not record.ran and record.fired == 0


def test_exponents_rewritten():
    assert [c / 2 for c in range(-10, 11) if lowers_exponent(c / 2)] == [
        c / 2 for c in range(-8, 9) if c != 0
    ]
    for c in (0, 0.25, 4.5, -4.5, 5, 1 / 3, math.inf, math.nan, True):
        assert not lowers_exponent(c)


def _document(rhs):
    return {
        "esm": "2.6.0",
        "metadata": {"name": "Power"},
        "models": {
            "M": {
                "variables": {"x": {"type": "unknown", "units": "1", "default": 1.0}},
                "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": rhs}],
            }
        },
    }


@pytest.mark.parametrize(("index", "expected"), [(2, 5.0), (3, 0.0)])
def test_power_of_one_preserves_computed_array_ghost(index, expected):
    table = {"op": "const", "args": [], "value": [5, 5]}
    power = {"op": "^", "args": [table, 1]}
    doc = _document({"op": "index", "args": [power, "i"]})
    doc["models"]["M"]["variables"]["i"] = {"type": "parameter", "default": index}

    lowered, fired = lower_powers(doc)
    assert fired == 1
    for source, passes in (
        (doc, "power_lowering=off"),
        (doc, None),
        (lowered, "power_lowering=off"),
    ):
        prob = esm.esm_problem(source, (0.0, 1.0), compiler="interpreter", passes=passes)
        rhs, state, _ = _rhs_of(prob)
        assert rhs(0.0, state)[0] == expected


@pytest.mark.parametrize("c", [c / 2 for c in range(-8, 9) if c != 0])
def test_rewritten_form_within_bound(c):
    doc = _document({"op": "^", "args": ["x", c]})
    on = esm.esm_problem(doc, (0.0, 1.0))
    off = esm.esm_problem(doc, (0.0, 1.0), passes="power_lowering=off")
    assert next(r for r in on.compiler_report.passes if r.name == "power_lowering").fired == 1
    on_rhs, state, _ = _rhs_of(on)
    off_rhs, _, _ = _rhs_of(off)
    bound = 2.0 + math.ceil(abs(c))
    worst = 0.0
    x = 1e-30
    while x < 1e30:
        state[0] = x
        reference = float(off_rhs(0.0, state)[0])
        if 0 < reference < math.inf:
            got = float(on_rhs(0.0, state)[0])
            assert math.isfinite(got)
            worst = max(worst, abs(got - reference) / math.ulp(reference))
        x *= 1.0137
    assert worst <= bound, (c, worst)


def test_tagged_power_base_round_trips():
    base = {"op": "+", "args": [{"op": "abs", "args": ["x"], "id": "base"}, 1]}
    doc = _document({"op": "^", "args": [base, 2]})
    assert esm.validate(esm.load_document(doc)).is_valid
    lowered, fired = lower_powers(doc)
    assert fired == 0
    assert lowered == doc
    assert esm.validate(esm.load_string(json.dumps(lowered))).is_valid


def test_flattened_rebuild_reads_current_defaults_and_equations():
    doc = _document("x")
    doc["models"]["M"]["variables"]["k"] = {"type": "parameter", "default": 2.0}
    flat = esm.flatten(esm.load_document(doc))

    def derivative(fired):
        prob = esm.esm_problem(flat, (0.0, 1.0))
        record = next(r for r in prob.compiler_report.passes if r.name == "power_lowering")
        assert record.fired == fired
        rhs, _, _ = _rhs_of(prob)
        return rhs(0.0, np.array([3.0]))[0]

    assert derivative(0) == 3.0
    equation = flat.equations[0]
    equation.rhs = ExprNode("*", ["M.k", ExprNode("^", ["M.x", 2])])
    assert derivative(1) == 18.0
    flat.parameters["M.k"].default = 5.0
    assert derivative(1) == 45.0
    assert equation.rhs.args[1].op == "^"


def test_operator_parameter_is_not_a_literal_exponent():
    doc = _document(
        {
            "op": "apply_operator",
            "args": [],
            "name": "raise_to",
            "bindings": {"value": "x", "exponent": 4},
        }
    )
    doc["models"]["M"]["operators"] = {
        "raise_to": {
            "params": ["value", "exponent"],
            "body": {"op": "^", "args": ["value", "exponent"]},
        },
    }
    file = esm.load_document(doc)
    for source in (doc, file, esm.flatten(file)):
        on = esm.esm_problem(source, (0.0, 1.0))
        assert next(r for r in on.compiler_report.passes if r.name == "power_lowering").fired == 0
        assert on.flat.equations[0].rhs.op == "^"


@pytest.mark.parametrize("exponent", [1, 2])
def test_operator_power_lifts_over_array_argument(exponent):
    doc = _document("x")
    model = doc["models"]["M"]
    doc["index_sets"] = {"cell": {"kind": "interval", "size": 2}}
    model["variables"].update(
        grid={"type": "parameter", "shape": ["cell"], "default": [2.0, 3.0]},
        field={"type": "unknown", "shape": ["cell"]},
    )
    model["operators"] = {
        "weighted_power": {
            "params": ["value"],
            "body": {
                "op": "^",
                "args": [
                    {
                        "op": "faq",
                        "args": [],
                        "output_idx": [],
                        "ranges": {"k": [1, 2]},
                        "expr": {"op": "*", "args": ["value", "k"]},
                    },
                    exponent,
                ],
            },
        }
    }
    model["equations"].append(
        {
            "lhs": "field",
            "rhs": {
                "op": "apply_operator",
                "args": [],
                "name": "weighted_power",
                "bindings": {"value": "grid"},
            },
        }
    )
    prob = esm.esm_problem(doc, (0.0, 1.0), compiler="interpreter")
    np.testing.assert_array_equal(esm.observed_field(prob, "M.field"), [6**exponent, 9**exponent])


def test_lowered_power_preserves_recurrence_guard():
    doc = _document("x")
    doc["index_sets"] = {"step": {"kind": "interval", "size": 3}}
    model = doc["models"]["M"]
    model["variables"]["s"] = {"type": "unknown", "shape": ["step"]}
    guard = {
        "op": "ifelse",
        "args": [
            {"op": "<=", "args": ["k", 1]},
            2,
            {"op": "index", "args": ["s", {"op": "-", "args": ["k", 1]}]},
        ],
    }
    model["equations"].append(
        {
            "lhs": "s",
            "rhs": {
                "op": "faq",
                "args": [],
                "output_idx": ["k"],
                "ranges": {"k": {"from": "step"}},
                "expr": {"op": "^", "args": [guard, 2]},
            },
        }
    )
    prob = esm.esm_problem(doc, (0.0, 1.0), compiler="interpreter", passes="power_lowering=on")
    assert next(r for r in prob.compiler_report.passes if r.name == "power_lowering").fired == 1
    np.testing.assert_array_equal(esm.observed_field(prob, "M.s"), [4, 16, 256])


def test_lowered_square_caps_negative_power_of_guarded_zero():
    doc = _document("x")
    doc["index_sets"] = {"step": {"kind": "interval", "size": 3}}
    model = doc["models"]["M"]
    model["variables"].update(
        s={"type": "unknown", "shape": ["step"]},
        p={"type": "parameter", "default": -0.5},
    )
    base = {
        "op": "ifelse",
        "args": [
            {"op": "<=", "args": ["k", 2]},
            0,
            {"op": "index", "args": ["s", {"op": "-", "args": ["k", 1]}]},
        ],
    }
    capped = {"op": "min", "args": [{"op": "^", "args": [base, "p"]}, 2]}
    model["equations"].append(
        {
            "lhs": "s",
            "rhs": {
                "op": "faq",
                "args": [],
                "output_idx": ["k"],
                "ranges": {"k": {"from": "step"}},
                "expr": {
                    "op": "ifelse",
                    "args": [{"op": "<=", "args": ["k", 1]}, 2, {"op": "^", "args": [capped, 2]}],
                },
            },
        }
    )
    prob = esm.esm_problem(doc, (0.0, 1.0), compiler="interpreter", passes="power_lowering=on")
    assert next(r for r in prob.compiler_report.passes if r.name == "power_lowering").fired == 1
    np.testing.assert_array_equal(esm.observed_field(prob, "M.s"), [2, 4, 0.25])


@pytest.mark.parametrize("setting", ["on", "off"])
def test_native_faq_map_caps_negative_power_of_zero(setting):
    doc = _document("x")
    doc["index_sets"] = {"cell": {"kind": "interval", "size": 3}}
    model = doc["models"]["M"]
    model["variables"].update(
        s={"type": "unknown", "shape": ["cell"]},
        moisture={"type": "parameter", "default": 0.0},
        p={"type": "parameter", "default": -0.5},
    )
    capped = {"op": "min", "args": [{"op": "^", "args": ["moisture", "p"]}, "k"]}
    model["equations"].append(
        {
            "lhs": "s",
            "rhs": {
                "op": "faq",
                "args": [],
                "output_idx": ["k"],
                "ranges": {"k": {"from": "cell"}},
                "expr": {"op": "^", "args": [capped, 2]},
            },
        }
    )
    prob = esm.esm_problem(doc, (0.0, 1.0), compiler="native", passes=f"power_lowering={setting}")
    assert "codegen" in prob.compiler_report.tiers()
    np.testing.assert_array_equal(esm.observed_field(prob, "M.s"), [1, 4, 9])


@pytest.mark.parametrize("exponent", [4, -3.5])
@pytest.mark.parametrize("compiler", ["native", "interpreter"])
def test_rhs_evaluates_the_reduction_base_once(monkeypatch, exponent, compiler):
    from earthsci_ast import numpy_interpreter

    base = {
        "op": "faq",
        "args": [],
        "output_idx": [],
        "ranges": {"k": [1, 3]},
        "expr": {"op": "index", "args": ["field", "k"]},
    }
    doc = _document({"op": "^", "args": [base, exponent]})
    doc["index_sets"] = {"level": {"kind": "interval", "size": 3}}
    model = doc["models"]["M"]
    model["variables"]["field"] = {
        "type": "unknown",
        "shape": ["level"],
        "default": [1.0, 2.0, 3.0],
    }
    model["equations"].append({"lhs": {"op": "D", "args": ["field"], "wrt": "t"}, "rhs": 0.0})
    calls = 0
    original = numpy_interpreter._eval_faq

    def counted(expr, ctx):
        nonlocal calls
        calls += 1
        return original(expr, ctx)

    monkeypatch.setattr(numpy_interpreter, "_eval_faq", counted)
    prob = esm.esm_problem(doc, (0.0, 1.0), compiler=compiler)
    rhs, state, names = _rhs_of(prob)
    calls = 0
    assert rhs(0.0, state)[names.index("M.x")] == pytest.approx(6.0**exponent)
    assert calls == 1
    state[names.index("M.field[1]")] += 1
    assert rhs(0.0, state)[names.index("M.x")] == pytest.approx(7.0**exponent)
    assert calls == 2


@pytest.mark.parametrize("as_list", [False, True])
def test_typed_updates_and_loader_conversions_are_lowered(as_list):
    doc = _document({"op": "index", "args": ["q", 1]})
    doc["index_sets"] = {"cell": {"kind": "interval", "size": 2}}
    doc["data_sources"] = {
        "load": {"kind": "static", "source": {"url_template": "file:///unused.nc"}}
    }
    doc["models"]["M"]["variables"]["q"] = {
        "type": "parameter",
        "shape": ["cell"],
        "update": {
            "kind": "data",
            "source": "load",
            "from": {
                "file_variable": "q",
                "unit_conversion": {"op": "^", "args": ["q", 3]},
            },
        },
    }
    file = esm.load_document(doc)
    flat = esm.flatten(file)
    if as_list:
        flat.parameters["M.q"].update = [flat.parameters["M.q"].update]

    loaded = []

    def read(field, _t):
        from earthsci_ast.data_sources.variables import apply_unit_conversion

        loaded.append(field.unit_conversion.op)
        return apply_unit_conversion(
            np.array([2.0, 3.0]), field.unit_conversion, variable_name=field.var
        )

    for passes, op in [(None, "*"), ("power_lowering=off", "^")]:
        prob = esm.esm_problem(flat, (0.0, 1.0), passes=passes, loader_provider=read)
        update = prob.flat.parameters["M.q"].update
        rule = update[0] if as_list else update
        assert rule.from_source.unit_conversion.op == op
        result = esm.solve(prob)
        assert result.y[0, -1] == pytest.approx(9.0)
        assert loaded.pop() == op
