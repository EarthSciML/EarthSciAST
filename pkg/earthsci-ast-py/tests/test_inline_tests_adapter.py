"""The Python adapter for the INLINE-TEST conformance tiers (CONFORMANCE_SPEC §5.45).

Pinned here are the ``builds`` rows of §5.45.6 on a document whose right-hand
side is known, and the one outcome the runner cannot check from outside:
``unavailable`` is the WHOLE output. ``run_inline_tests`` catches a build
failure per assertion, so an adapter that waited for ``compiler_unavailable`` to
arrive as an exception never saw it, and answered every fixture as a refusal
that the runner then failed one by one without ever consulting
``bindings_required``. Both routes to the whole-output answer are covered: the
up-front question, and a run in which every assertion failed on
``compiler_unavailable`` alone.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest
from conftest import CONFORMANCE_DIR

from earthsci_ast.cli import inline_tests_adapter
from earthsci_ast.cli.inline_tests_adapter import run_fixture, run_manifest
from earthsci_ast.errors import SimulationError

SRC_DIR = Path(__file__).resolve().parents[1] / "src"
MANIFEST_PATH = CONFORMANCE_DIR / "scalar_operator_semantics" / "manifest.json"


def test_refusal_code_matches_complete_arity_tokens() -> None:
    for code in ("operator_arity", "operator_arity_mismatch"):
        assert inline_tests_adapter.refusal_code(f"[{code}] invalid arguments") == code


@pytest.fixture(scope="module")
def manifest() -> dict:
    return json.loads(MANIFEST_PATH.read_text())


@pytest.mark.parametrize("compiler", ["xla", "mtk"])
def test_an_unprovided_compiler_is_unavailable_for_the_whole_output(manifest, compiler) -> None:
    payload, failed = run_manifest(manifest, MANIFEST_PATH, compiler)
    assert payload["status"] == "unavailable"
    assert payload["compiler"] == compiler
    assert "compiler_unavailable" in payload["reason"]
    assert "fixtures" not in payload
    assert failed == []


def test_a_run_that_says_unavailable_is_unavailable_for_the_whole_output(
    manifest, monkeypatch
) -> None:
    """A compiler whose absence only shows at BUILD reaches the same answer:
    every assertion failed carrying ``compiler_unavailable`` and nothing else."""
    calls = []

    def fake_run_inline_tests(*args, **kwargs):
        calls.append(kwargs["model_name"])
        return [
            SimpleNamespace(
                test_id="t",
                assertion_idx=i,
                variable="x",
                passed=False,
                actual=None,
                message="SimulationError: compiler_unavailable: no runtime here",
            )
            for i in (1, 2)
        ]

    monkeypatch.setattr(inline_tests_adapter, "run_inline_tests", fake_run_inline_tests)
    payload, failed = run_manifest(manifest, MANIFEST_PATH, "native")
    assert payload["status"] == "unavailable"
    assert "no runtime here" in payload["reason"]
    assert "fixtures" not in payload
    assert failed == []
    assert len(calls) == 1, "the remaining fixtures must not be attempted"


@pytest.mark.parametrize("compiler", ["interpreter", "native", "sympy", "jax"])
def test_a_fixture_reports_the_right_hand_side_of_each_test(compiler, request) -> None:
    if compiler == "jax":
        request.getfixturevalue("jax")
    path = CONFORMANCE_DIR / "analytic_trajectories" / "manifest.json"
    manifest = json.loads(path.read_text())
    (fixture,) = [fx for fx in manifest["fixtures"] if fx["id"] == "decay"]
    entry = run_fixture(fixture, manifest, path, compiler)
    assert entry["builds"] == [
        {"test_id": f"k_{rate}", "rhs": {"Decay.A": -rate, "Decay.B": rate}} for rate in (0.1, 0.5)
    ]


def test_cli_preserves_rhs_layout_order(tmp_path, monkeypatch) -> None:
    rhs = {"M.u[2]": 2, "M.u[10]": 10}
    payload = {"fixtures": {"grid": {"builds": [{"test_id": "t", "rhs": rhs}]}}}
    monkeypatch.setattr(inline_tests_adapter, "run_manifest", lambda *args: (payload, []))
    output = tmp_path / "report.json"
    args = ["--manifest", str(MANIFEST_PATH), "--output", str(output), "--compiler", "native"]
    assert inline_tests_adapter.main(args) == 0
    report = json.loads(output.read_text())
    assert list(report["fixtures"]["grid"]["builds"][0]["rhs"]) == list(rhs)


def test_a_right_hand_side_that_fails_is_reported_with_its_error(monkeypatch) -> None:
    def failing(prob):
        raise SimulationError("Non-finite derivatives encountered")

    monkeypatch.setattr(inline_tests_adapter, "initial_rhs", failing)
    row = inline_tests_adapter.build_properties(SimpleNamespace(id="t"), None)
    assert row == {
        "test_id": "t",
        "error": "SimulationError: Non-finite derivatives encountered",
    }


def test_non_finite_values_are_reported_by_name() -> None:
    values = [1.5, float("nan"), float("inf"), float("-inf")]
    assert [inline_tests_adapter.json_number(v) for v in values] == [
        1.5,
        "NaN",
        "Infinity",
        "-Infinity",
    ]


def test_command_line_writes_one_unavailable_answer(tmp_path) -> None:
    out = tmp_path / "out.json"
    env = {**os.environ, "PYTHONPATH": f"{SRC_DIR}{os.pathsep}{os.environ.get('PYTHONPATH', '')}"}
    proc = subprocess.run(
        [
            sys.executable,
            "-m",
            "earthsci_ast.cli.inline_tests_adapter",
            "--manifest",
            str(MANIFEST_PATH),
            "--output",
            str(out),
            "--compiler",
            "xla",
        ],
        capture_output=True,
        text=True,
        env=env,
        check=False,
    )
    assert proc.returncode == 0, proc.stderr
    payload = json.loads(out.read_text())
    assert payload["status"] == "unavailable"
    assert "fixtures" not in payload


def test_a_value_outside_the_vocabulary_is_a_broken_invocation(tmp_path) -> None:
    env = {**os.environ, "PYTHONPATH": f"{SRC_DIR}{os.pathsep}{os.environ.get('PYTHONPATH', '')}"}
    proc = subprocess.run(
        [
            sys.executable,
            "-m",
            "earthsci_ast.cli.inline_tests_adapter",
            "--manifest",
            str(MANIFEST_PATH),
            "--output",
            str(tmp_path / "out.json"),
            "--compiler",
            "bogus",
        ],
        capture_output=True,
        text=True,
        env=env,
        check=False,
    )
    assert proc.returncode == 2
    assert "compiler_unknown" in proc.stderr
    assert not (tmp_path / "out.json").exists()
