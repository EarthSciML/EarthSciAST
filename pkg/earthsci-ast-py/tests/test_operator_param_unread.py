"""esm-spec §9.6.1: validation warns, on its non-unit ``warnings`` channel,
about a definition parameter its body never names (``operator_param_unread``).
Fixtures shared with the other four bindings
(``tests/conformance/operator_param_unread/``)."""

from __future__ import annotations

import json

import pytest
from conftest import FIXTURES_ROOT

from earthsci_ast import validate
from earthsci_ast.parse import load_string

FIXTURES = FIXTURES_ROOT / "conformance" / "operator_param_unread"
EXPECTED = json.loads((FIXTURES / "expected.json").read_text())


def _pairs(warnings) -> list[tuple[str, str]]:
    return sorted(
        (w["code"], w["path"]) if isinstance(w, dict) else (w.code, w.path) for w in warnings
    )


@pytest.mark.parametrize("fixture", sorted(EXPECTED["warnings"]))
def test_an_unread_parameter_warns_on_the_non_unit_channel(fixture):
    result = validate(load_string((FIXTURES / fixture).read_text()))
    want = EXPECTED["warnings"][fixture]
    assert result.is_valid, result
    assert _pairs(result.warnings) == _pairs(want)
    codes = {w["code"] for w in want}
    assert not [w for w in result.unit_warnings if w.code in codes]
