"""Cross-language conformance: `join.on` key columns
(``tests/conformance/join_keys/``, CONFORMANCE_SPEC §5.5.8).

The Julia runner (``join_keys_conformance_test.jl``) and the Rust runner
(``join_keys_conformance.rs``) gate the same manifest. A declared data key
column holding a value that is not a finite integer is refused at build with
``float_join_key``; a computed key column is compared by exact binary64
equality whatever its values.
"""

from __future__ import annotations

import json

import pytest
from conftest import FIXTURES_ROOT, check_inline_cases

CATEGORY = FIXTURES_ROOT / "conformance" / "join_keys"


def _manifest() -> dict:
    return json.loads((CATEGORY / "manifest.json").read_text())


def test_manifest_shape() -> None:
    m = _manifest()
    assert m["category"] == "join_keys"
    for binding in ("julia", "python", "rust"):
        assert binding in m["bindings_required"], binding
    outcomes = {c["outcome"] for fx in m["fixtures"] for c in fx["cases"]}
    assert outcomes == {"value", "refused"}


@pytest.mark.parametrize("fixture", _manifest()["fixtures"], ids=lambda fx: fx["id"])
def test_join_keys_outcomes(fixture: dict) -> None:
    check_inline_cases(CATEGORY, fixture)
