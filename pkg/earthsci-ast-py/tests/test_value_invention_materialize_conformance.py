"""Cross-language conformance: build-time value invention over a derived index set
(``tests/conformance/value_invention_materialize/``, issue #266).

The Julia runner (``value_invention_materialize_conformance_test.jl``) and the
Rust runner (``value_invention_materialize_conformance.rs``) gate the same
manifest. ``outcome: "value"`` pins the member count a contraction over the
derived axis must read; ``outcome: "refused"`` pins that a producer which cannot
run is refused under the manifest's code, with no actual -- in particular not
the 0 an empty range would contract to.
"""

from __future__ import annotations

import json

import pytest
from conftest import FIXTURES_ROOT, check_inline_cases

CATEGORY = FIXTURES_ROOT / "conformance" / "value_invention_materialize"


def _manifest() -> dict:
    return json.loads((CATEGORY / "manifest.json").read_text())


def test_manifest_shape() -> None:
    m = _manifest()
    assert m["category"] == "value_invention_materialize"
    for binding in ("julia", "python", "rust"):
        assert binding in m["bindings_required"], binding
    for binding, reason in m["scope_excluded"].items():
        assert reason.strip(), f"{binding} is excluded with no reason"
    outcomes = {c["outcome"] for fx in m["fixtures"] for c in fx["cases"]}
    assert outcomes == {"value", "refused"}


@pytest.mark.parametrize("fixture", _manifest()["fixtures"], ids=lambda fx: fx["id"])
def test_value_invention_materialize_outcomes(fixture: dict) -> None:
    check_inline_cases(CATEGORY, fixture)
