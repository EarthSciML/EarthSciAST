"""Shared pytest configuration and fixture-loading helpers.

The cross-language ESM test fixtures live at the repository root under
``tests/`` (``tests/valid``, ``tests/invalid``, ``tests/conformance``, ...).
This module exposes the canonical paths to those directories plus a single
``load_fixture`` helper so individual test modules no longer recompute
``Path(__file__).resolve().parents[3]`` or hand-roll JSON loading.

Usage from test modules (tests/ is a package, so import via ``conftest``):

    from conftest import REPO_ROOT, VALID_DIR, load_fixture

    doc = load_fixture("valid/minimal.esm")
"""

from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Union

import pytest

# Repository root (this file lives at pkg/earthsci-ast-py/tests/).
REPO_ROOT: Path = Path(__file__).resolve().parents[3]

# Shared cross-language fixture tree at the repository root.
FIXTURES_ROOT: Path = REPO_ROOT / "tests"
VALID_DIR: Path = FIXTURES_ROOT / "valid"
INVALID_DIR: Path = FIXTURES_ROOT / "invalid"
# `scripts/run-program-surface-conformance.py --self-test` puts a copy here that has
# wrong expectations, to see the tests fail.
CONFORMANCE_DIR: Path = Path(
    os.environ.get("EARTHSCI_CONFORMANCE_DIR", FIXTURES_ROOT / "conformance")
)


# ---------------------------------------------------------------------------
# Corpus fixtures in tests/valid/ that the SHARED CORPUS is wrong about, under
# the units severity policy decided in the 2026-07-14 audit:
#
#   * a provable dimensional mismatch is a HARD ERROR;
#   * a unit string that does not denote a real unit is a HARD ERROR (the
#     declaration is false — that is a defect in the FILE);
#   * only a genuinely UNDETERMINABLE dimension stays a warning.
#
# Every binding now rejects these three files, and each rejection is CORRECT.
# The corpus is owned by a different work-stream, so this package cannot repair
# them; they are named — never glob-matched — and carry the exact defect and its
# repair, so the list cannot silently absorb an unrelated regression. Delete an
# entry the moment its fixture is repaired upstream.
# ---------------------------------------------------------------------------
CORPUS_UNIT_DEFECTS: dict[str, str] = {
    "unparseable_unit_warning.esm": (
        "declares units 'not_a_unit' and pins it as a WARNING; the decided policy "
        "makes an unreal unit string a hard error, so this fixture belongs in "
        "tests/invalid/ (repair: move it, or give the variable a real unit)"
    ),
    "events_continuous_affect_neg.esm": (
        "declares units '1/time'; 'time' is not a unit in any binding's registry "
        "(repair: '1/day' or '1/yr' — the model is a logistic population growth rate)"
    ),
    "units_dimensional_analysis.esm": (
        "computes entropy as 'n*R*log(V)' with V in m^3 — the argument of a "
        "logarithm must be dimensionless (repair: 'log(V/V0)'). The same file is "
        "pinned INVALID for ln(mass) in tests/invalid/units_invalid_logarithm.esm, "
        "so the corpus contradicts itself; the valid fixture is the wrong one"
    ),
}


def load_fixture(relative_path: Union[str, Path]) -> dict:
    """Read and JSON-parse a fixture given a path relative to REPO_ROOT/tests.

    ``relative_path`` may be a string like ``"valid/minimal.esm"`` or a Path;
    absolute paths are also accepted and read as-is.
    """
    path = Path(relative_path)
    if not path.is_absolute():
        path = FIXTURES_ROOT / path
    return json.loads(path.read_text(encoding="utf-8"))


def _load_refusal_codes(exc: Exception) -> set[str]:
    """The finding codes a load-time structural refusal carries."""
    codes = {str(r.get("code")) for r in getattr(exc, "records", []) if isinstance(r, dict)}
    codes.update(str(code) for code, _ in getattr(exc, "findings", []))
    return codes


def check_inline_cases(category: Path, fixture: dict) -> None:
    """Run one fixture of a manifest whose cases are ``value`` / ``refused``
    outcomes of inline-test assertions (``value_invention_materialize``,
    ``join_keys``): a ``value`` case passes with the expected actual, a
    ``refused`` case fails with no actual and a message carrying its ``code``
    (and ``names``). A refusal at load is admitted only for a case whose
    ``refused_at`` lists ``load``."""
    from earthsci_ast.inline_tests import run_inline_tests

    path = category / fixture["path"]
    cases = fixture["cases"]
    try:
        results = run_inline_tests(str(path), model_name=fixture["model"])
    except Exception as exc:
        for case in cases:
            assert case["outcome"] == "refused", f"{fixture['id']}: refused at load: {exc}"
            assert "load" in case.get("refused_at", []), f"{fixture['id']}: refused at load: {exc}"
            assert case["code"] in _load_refusal_codes(exc), (
                f"{fixture['id']}: load refusal lacks {case['code']!r}: {exc}"
            )
        return
    assert len(results) == len(cases), (
        f"{fixture['id']}: ran {len(results)} assertions, manifest declares {len(cases)}"
    )
    by_idx = {r.assertion_idx: r for r in results if r.test_id == fixture["test_id"]}
    for case in cases:
        r = by_idx.get(case["assertion_idx"])
        assert r is not None, f"{fixture['id']}#{case['assertion_idx']}: no result row"
        assert r.variable == case["variable"]
        if case["outcome"] == "value":
            assert r.passed, f"{fixture['id']}: {r.message}"
            assert r.actual == pytest.approx(case["expected"], rel=1e-12, abs=0.0)
        else:
            assert not r.passed
            assert r.actual is None, f"{fixture['id']}: refused case produced {r.actual!r}"
            assert case["code"] in r.message, f"{fixture['id']}: {r.message}"
            if "names" in case:
                assert case["names"] in r.message, f"{fixture['id']}: {r.message}"


@pytest.fixture(scope="session")
def repo_root() -> Path:
    """Session-scoped fixture exposing the repository root."""
    return REPO_ROOT


def canonical_expr(expr) -> str:
    """An expression (an ``ExprNode``, a name, a number or its JSON form) as
    canonical JSON text: the form ``canonicalize_document`` writes (API_SPEC
    §5.4) of the serialized expression, keys sorted, numbers in their canonical
    kind (CONFORMANCE §5.5.3.1). Tests compare expressions this way."""
    from earthsci_ast.canonicalize import canonicalize_document
    from earthsci_ast.serialize import _serialize_expression

    if not isinstance(expr, (dict, list)):
        expr = _serialize_expression(expr)
    return json.dumps(canonicalize_document(expr), sort_keys=True, ensure_ascii=False)


def typst_expr(text: str, names) -> str:
    """The canonical JSON text (:func:`canonical_expr`) of an expression written
    as Typst math under the declared ``names``."""
    from earthsci_ast import parse_math

    return canonical_expr(parse_math(text, list(names), "typst"))


@pytest.fixture
def jax():
    """JAX in 64-bit mode, with the setting put back afterwards."""
    module = pytest.importorskip("jax")
    before = module.config.jax_enable_x64
    module.config.update("jax_enable_x64", True)
    yield module
    module.config.update("jax_enable_x64", before)


@pytest.fixture
def compilations(jax):
    """The duration of every compilation JAX does, as it does them."""
    done: list[float] = []

    def listen(event: str, duration: float, **_: object) -> None:
        if event == "/jax/core/compile/backend_compile_duration":
            done.append(duration)

    jax.monitoring.register_event_duration_secs_listener(listen)
    yield done
    jax.monitoring.unregister_event_duration_listener(listen)
