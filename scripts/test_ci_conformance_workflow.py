"""Test how conformance-testing.yml divides the shared fixtures among its jobs.

Needs PyYAML and Node.js. python3 scripts/test_ci_conformance_workflow.py
"""

from __future__ import annotations

import importlib.util
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
SELECT = ROOT / "scripts" / "ci-conformance-bindings.py"

spec = importlib.util.spec_from_file_location("ci_conformance_bindings", SELECT)
bindings = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bindings)

ALL = list(bindings.JOBS)


def needs(selected=ALL, **results):
    """The `needs` context when `selected` were chosen; `results` overrides by binding."""
    context = {
        "changes": {
            "result": "success",
            "outputs": {b: "true" if b in selected else "false" for b in ALL},
        }
    }
    for binding, job in bindings.JOBS.items():
        default = "success" if binding in selected else "skipped"
        context[job] = {"result": results.get(binding, default), "outputs": {}}
    context["julia-tests"] = {"result": "success" if "julia" in selected else "skipped"}
    return context


class SelectBindings(unittest.TestCase):
    def test_all_ran(self):
        self.assertEqual(bindings.classify(needs()), (ALL, []))

    def test_unselected_bindings_are_neither_ran_nor_failed(self):
        self.assertEqual(bindings.classify(needs(["rust"])), (["rust"], []))

    def test_failed_and_cancelled_jobs_fail_and_must_still_have_outputs(self):
        for result in ("failure", "cancelled"):
            with self.subTest(result=result):
                self.assertEqual(
                    bindings.classify(needs(["rust", "go"], rust=result)),
                    (["rust", "go"], ["rust"]),
                )

    def test_julia_suite_failure_counts_even_when_fixtures_pass(self):
        context = needs()
        context["julia-tests"]["result"] = "failure"
        self.assertEqual(bindings.classify(context), (ALL, ["julia"]))

    def test_a_selected_binding_whose_job_was_skipped_fails(self):
        self.assertEqual(bindings.classify(needs(julia="skipped")), (ALL, ["julia"]))


class ConformanceWorkflow(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        workflow = yaml.safe_load((ROOT / ".github/workflows/conformance-testing.yml").read_text())
        cls.jobs = workflow["jobs"]
        cls.compare = cls.jobs["standard-conformance-testing"]

    def runs(self, job, text):
        return [s for s in self.jobs[job]["steps"] if text in s.get("run", "")]

    def test_each_binding_runs_its_fixtures_in_its_own_job_and_uploads_them(self):
        for binding, job in bindings.JOBS.items():
            with self.subTest(binding=binding):
                steps = self.jobs[job]["steps"]
                (run,) = self.runs(job, "test-conformance.sh")
                self.assertIn(f"--binding-only {binding} --skip-binding-suites", run["run"])
                (upload,) = [
                    s
                    for s in steps
                    if s.get("with", {}).get("name") == f"binding-conformance-{binding}"
                ]
                self.assertLess(steps.index(run), steps.index(upload))
                self.assertIn("always()", upload["if"])
                # Two legs may not upload one artifact, so a matrix names its leg.
                if "strategy" in self.jobs[job]:
                    self.assertRegex(upload["if"], r"matrix\.[\w-]+ == '")

    def test_no_other_job_runs_the_harness(self):
        users = {job for job in self.jobs if self.runs(job, "test-conformance.sh")}
        # `python-jax` gates one compiler, on an environment of its own.
        self.assertEqual(
            users, {*bindings.JOBS.values(), "python-jax", "standard-conformance-testing"}
        )
        self.assertTrue(self.runs("python-jax", "test-conformance.sh --jax-only"))

    def test_comparison_needs_every_binding_and_survives_a_skipped_one(self):
        self.assertEqual(
            set(self.compare["needs"]), {"changes", "julia-tests", *bindings.JOBS.values()}
        )
        self.assertIn("always()", self.compare["if"])
        self.assertIn("needs.changes.result == 'success'", self.compare["if"])

    def test_comment_reports_harness_failure_despite_passing_analysis(self):
        (step,) = [
            s
            for s in self.jobs["conformance-results"]["steps"]
            if "github-script" in s.get("uses", "")
        ]
        script = (
            """
            const context = {issue: {}, repo: {}};
            const github = {rest: {issues: {createComment: ({body}) => console.log(body)}}};
        """
            + "(async () => {\n"
            + step["with"]["script"]
            + "})();"
        )
        with tempfile.TemporaryDirectory() as directory:
            comparison = Path(directory) / "standard-results/comparison"
            comparison.mkdir(parents=True)
            (comparison / "analysis.json").write_text('{"overall_status":"PASS"}')
            comment = subprocess.check_output(
                ["node", "-e", script],
                cwd=directory,
                env=dict(os.environ, HARNESS_RESULT="failure", FAILED_BINDINGS=""),
                text=True,
            )
        self.assertIn("**Overall Status:** FAIL", comment)
        self.assertIn("harness failed", comment)
        self.assertNotIn("Bindings whose own job did not pass", comment)

    def test_comparison_has_only_python(self):
        uses = {re.sub("@.*", "", s["uses"]) for s in self.compare["steps"] if "uses" in s}
        self.assertEqual(
            uses,
            {
                "actions/checkout",
                "actions/setup-python",
                "actions/download-artifact",
                "actions/upload-artifact",
            },
        )

    def test_comparison_downloads_what_the_bindings_upload(self):
        (download,) = [s for s in self.compare["steps"] if "download-artifact" in s.get("uses", "")]
        self.assertEqual(download["with"]["pattern"], "binding-conformance-*")
        self.assertIs(download["with"]["merge-multiple"], True)
        self.assertEqual(download["with"]["path"], "conformance-results")

    def test_comparison_fails_when_a_binding_job_did_not_pass(self):
        last = self.compare["steps"][-1]
        self.assertIn("exit 1", last["run"])
        self.assertIn("always()", last["if"])
        self.assertIn("steps.bindings.outputs.failed != ''", last["if"])
        self.assertIn("steps.bindings.outputs.ran == ''", last["if"])


if __name__ == "__main__":
    unittest.main()
