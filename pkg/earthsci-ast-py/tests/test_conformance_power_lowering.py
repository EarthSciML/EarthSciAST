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

import pytest

import earthsci_ast as esm
from earthsci_ast import lower_powers, lowers_exponent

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


def _evaluate(tree, x):
    """The rewritten tree's value, each operation rounded as Python's float."""
    if tree == "x":
        return x
    if not isinstance(tree, dict):
        return float(tree)
    a = [_evaluate(t, x) for t in tree["args"]]
    op = tree["op"]
    if op == "*":
        out = a[0]
        for v in a[1:]:
            out *= v
        return out
    if op == "/":
        return a[0] / a[1] if a[1] != 0 else math.copysign(math.inf, a[0]) * math.copysign(1, a[1])
    if op == "sqrt":
        return math.sqrt(a[0])
    if op == "abs":
        return abs(a[0])
    raise AssertionError(op)


@pytest.mark.parametrize("c", [c / 2 for c in range(-8, 9) if c != 0])
def test_rewritten_form_within_bound(c):
    # 2 + ceil(|c|) units in the last place (esm-libraries-spec §2.5.14,
    # "Power lowering").
    bound = 2.0 + math.ceil(abs(c))
    tree, fired = lower_powers({"op": "^", "args": ["x", c]})
    assert fired == 1
    worst = 0.0
    x = 1e-30
    while x < 1e30:
        exact = math.pow(x, c)
        if 0 < exact < math.inf:
            worst = max(worst, abs(_evaluate(tree, x) - exact) / math.ulp(exact))
        x *= 1.0137
    assert worst <= bound, (c, worst)
