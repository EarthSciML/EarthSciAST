"""esm-spec §11.3.3 P8: validation warns, on its non-unit ``warnings`` channel,
about an unspecified variable used directly as an equality or join key.
Fixtures shared with the other four bindings
(``tests/conformance/precision_source/``)."""

from __future__ import annotations

import json

import pytest
from conftest import CONFORMANCE_DIR

from earthsci_ast import esm_problem, validate
from earthsci_ast.parse import load_string
from earthsci_ast.precision import PrecisionError

FIXTURES = CONFORMANCE_DIR / "precision_source"
EXPECTED = json.loads((FIXTURES / "expected.json").read_text())


def _pairs(warnings) -> list[tuple[str, str]]:
    return sorted(
        (w["code"], w["path"]) if isinstance(w, dict) else (w.code, w.path) for w in warnings
    )


@pytest.mark.parametrize("fixture", sorted(EXPECTED["warnings"]))
def test_an_unspecified_key_warns_on_the_non_unit_channel(fixture):
    result = validate(load_string((FIXTURES / fixture).read_text()))
    want = EXPECTED["warnings"][fixture]
    assert result.is_valid, result
    assert _pairs(result.warnings) == _pairs(want)
    codes = {w["code"] for w in want}
    assert not [w for w in result.unit_warnings if w.code in codes]


@pytest.mark.parametrize("fixture", sorted(EXPECTED["warnings"]))
def test_a_root_below_the_gate_draws_no_warning(fixture):
    doc = json.loads((FIXTURES / fixture).read_text())
    doc["esm"] = EXPECTED["legacy_version"]
    assert validate(load_string(json.dumps(doc))).warnings == []


def _build(fixture: str, element_type: str):
    """The build of ``fixture`` under ``jax`` with the precision of its root."""
    document = json.loads((FIXTURES / fixture).read_text())
    if element_type != "unspecified":
        document["domain"] = {"element_type": element_type}
    return esm_problem(document, (0.0, 1.0), compiler="jax").build


def _requests(section: str) -> list:
    return [
        pytest.param(fixture, element_type, id=f"{fixture}-{element_type}")
        for fixture, requests in sorted(EXPECTED[section].items())
        for element_type in requests
    ]


@pytest.mark.parametrize(("fixture", "element_type"), _requests("derivatives"))
def test_jax_evaluates_in_the_requested_precision(jax, fixture, element_type):
    """Compared exactly: the value is one correctly rounded operation after another."""
    assert "python" in EXPECTED["evaluated_by"]
    build = _build(fixture, element_type)
    found = build.rhs_function(0.0, build.y0).tolist()
    assert found == EXPECTED["derivatives"][fixture][element_type]


@pytest.mark.parametrize(("fixture", "element_type"), _requests("build_errors"))
def test_jax_refuses_the_requested_precision(jax, fixture, element_type):
    with pytest.raises(PrecisionError) as error:
        _build(fixture, element_type)
    assert error.value.code == EXPECTED["build_errors"][fixture][element_type]


def test_jax_compares_unspecified_keys_in_binary64(jax):
    build = _build("key_comparison.esm", "unspecified")
    assert build.observed_at("M.x", 0.0, build.y0) == 0.0
