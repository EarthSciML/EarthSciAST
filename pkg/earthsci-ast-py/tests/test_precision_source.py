"""esm-spec §11.3.3 P8: validation warns, on its non-unit ``warnings`` channel,
about an unspecified variable used directly as an equality or join key.
Fixtures shared with the other four bindings
(``tests/conformance/precision_source/``)."""

from __future__ import annotations

import json

import pytest
from conftest import FIXTURES_ROOT

from earthsci_ast import esm_problem, validate
from earthsci_ast.parse import load_string
from earthsci_ast.precision import PrecisionError

FIXTURES = FIXTURES_ROOT / "conformance" / "precision_source"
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


def _evaluated(jax, fixture: str, element_type: str | None = None):
    """The build of ``fixture`` under ``jax``, with the precision of the root."""
    document = json.loads((FIXTURES / fixture).read_text())
    if element_type is not None:
        document["domain"] = {"element_type": element_type}
    return esm_problem(document, (0.0, 1.0), compiler="jax").build


@pytest.mark.parametrize(
    ("element_type", "wanted"),
    [(None, 1.0), ("Float64", 1.0), ("Float32", 0.9999999403953552)],
)
def test_jax_evaluates_in_the_declared_precision_or_in_binary64(jax, element_type, wanted):
    """The value is one correctly rounded operation after another, so it is exact."""
    build = _evaluated(jax, "rounding.esm", element_type)
    assert build.rhs_function(0.0, build.y0).tolist() == [wanted, wanted]


def test_jax_compares_unspecified_keys_in_binary64(jax):
    build = _evaluated(jax, "key_comparison.esm")
    assert build.observed_at("M.x", 0.0, build.y0) == 0.0


def test_jax_refuses_keys_that_binary32_cannot_hold(jax):
    with pytest.raises(PrecisionError) as error:
        _evaluated(jax, "key_comparison.esm", "Float32")
    assert error.value.code == "key_precision_insufficient"
