"""Test the Python lockfile gate with PyYAML installed.

python3 scripts/test_ci_python_workflow.py
"""

from __future__ import annotations

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
LOCKFILE = "pkg/earthsci-ast-py/uv.lock"


class PythonWorkflow(unittest.TestCase):
    def test_lockfile_pr_runs_tests_and_ruff_in_locked_environment(self):
        with tempfile.TemporaryDirectory() as directory:
            paths = Path(directory) / "paths"
            for changed, lock_selected in (
                (LOCKFILE, "true"),
                (f"esm-spec.md\n{LOCKFILE}", "true"),
                ("pkg/earthsci-ast-py/pyproject.toml", "false"),
            ):
                with self.subTest(changed=changed):
                    paths.write_text(f"{changed}\n")
                    selected = subprocess.check_output(
                        [ROOT / "scripts/ci-changed-bindings.sh", "--files", paths],
                        env={**os.environ, "GITHUB_OUTPUT": "", "GITHUB_STEP_SUMMARY": ""},
                        text=True,
                    ).splitlines()
                    self.assertIn("python=true", selected)
                    self.assertIn(f"python_lock={lock_selected}", selected)

        workflow = yaml.safe_load((ROOT / ".github/workflows/conformance-testing.yml").read_text())
        jobs = workflow["jobs"]
        self.assertEqual(
            jobs["changes"]["outputs"]["python_lock"], "${{ steps.select.outputs.python_lock }}"
        )
        steps = {step["name"]: step for step in jobs["python-tests"]["steps"] if "name" in step}
        sync = steps["Install locked Python dependencies"]
        self.assertEqual(sync["if"], "needs.changes.outputs.python_lock == 'true'")
        self.assertEqual(
            steps["Install Python dependencies"]["if"],
            "needs.changes.outputs.python_lock != 'true'",
        )
        self.assertIn("uv sync --locked --extra dev --extra test", sync["run"])
        self.assertIn('echo "$PWD/.venv/bin" >> "$GITHUB_PATH"', sync["run"])
        for name, command in (
            ("Run Python tests", "pytest tests/"),
            ("Run locked Ruff lint", "ruff check "),
            ("Run locked Ruff format check", "ruff format --check "),
        ):
            with self.subTest(step=name):
                self.assertLess(list(steps).index(sync["name"]), list(steps).index(name))
                self.assertTrue(steps[name]["run"].startswith(command))


if __name__ == "__main__":
    unittest.main()
