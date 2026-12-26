"""Regression tests for declared inline-test results."""

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

script = Path(__file__).with_name("run-inline-tests-conformance.py")
spec = importlib.util.spec_from_file_location("inline_tests", script)
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)


class DeclaredCases(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name) / "manifest.json"
        source = runner.REPO_ROOT / "tests/conformance/assertion_nonfinite/manifest.json"
        self.manifest = runner.read_json(source)
        self.fx = self.manifest["fixtures"][0]
        self.fx["path"] = "case.esm"
        self.fx["reference_binding"] = "julia"
        self.case = self.fx["cases"][0]
        self.fx["cases"] = [self.case]
        self.assertion = {"variable": self.case["variable"], "expected": 1.0}

    def write_fixture(self, *extra):
        test = {"id": self.case["test_id"], "assertions": [self.assertion, *extra]}
        doc = {"models": {self.fx["model"]: {"tests": [test]}}}
        self.path.with_name("case.esm").write_text(json.dumps(doc))
        self.path.write_text(json.dumps(self.manifest))

    def test_golden_band_crosses_exact_document_boundary(self):
        self.case.update(actual=1.0000000005, passed=False)
        self.assertion["tolerance"] = {"rel": 0, "abs": 0}
        self.write_fixture()
        authored = runner.authored_assertions(self.path, self.fx)
        entry = runner._oracle_entry(authored)
        golden = {"assertions": [self.case]}
        args = (golden, authored, 1e-9, 0, "julia", "native")
        self.assertEqual(runner.compare_fixture(self.fx, entry, *args)["status"], "ok")
        entry["assertions"][0]["actual"] = 1.0
        self.assertEqual(runner.compare_fixture(self.fx, entry, *args)["status"], "fail")
        # The same reference answer mints nothing, in the function and from the
        # command line.
        minted, why = runner.mint_golden(self.fx, entry, authored, 1e-9, 0)
        self.assertIsNone(minted)
        self.assertRegex(why[0], "6.6.3 does not give")
        self.manifest["tolerances"].update(golden_rtol=1e-9, golden_atol=0)
        self.write_fixture()
        payload = {"adapter_status": "ok", "fixtures": {self.fx["id"]: entry}}
        golden = runner.golden_path(self.path, self.fx)
        with patch.object(runner, "InlineTestsHarness") as harness:
            harness.return_value.run.return_value = payload
            args = ["--write-golden", "--manifest", str(self.path)]
            rc = runner.main(args + ["--bindings", "julia", "--compiler", "interpreter"])
        self.assertEqual(rc, 1)
        self.assertFalse(golden.exists())
        # The declared answer does mint.
        payload["fixtures"][self.fx["id"]] = runner._oracle_entry(authored)
        with patch.object(runner, "InlineTestsHarness") as harness:
            harness.return_value.run.return_value = payload
            rc = runner.main(args + ["--bindings", "julia", "--compiler", "interpreter"])
        self.assertEqual(rc, 0)
        self.assertTrue(golden.exists())

    def test_write_requires_each_authored_assertion_once(self):
        self.write_fixture({"variable": "ordinary", "expected": 2.0})
        authored = runner.authored_assertions(self.path, self.fx)
        declared, ordinary = runner._oracle_entry(authored)["assertions"]
        golden = runner.golden_path(self.path, self.fx)
        golden.parent.mkdir(parents=True, exist_ok=True)
        golden.write_text("original")
        args = [
            "--write-golden",
            "--manifest",
            str(self.path),
            "--bindings",
            "julia",
            "--compiler",
            "interpreter",
        ]
        for label, rows in (
            ("missing", [declared]),
            ("extra", [declared, ordinary, dict(ordinary, assertion_idx=99)]),
            ("duplicate", [declared, ordinary, ordinary]),
        ):
            with self.subTest(label=label), patch.object(runner, "InlineTestsHarness") as harness:
                harness.return_value.run.return_value = {
                    "adapter_status": "ok",
                    "fixtures": {self.fx["id"]: {"assertions": rows}},
                }
                self.assertEqual(runner.main(args), 1)
                self.assertEqual(golden.read_text(), "original")

    def test_write_rejects_wrong_variable_before_adapter(self):
        self.case["variable"] = "missing"
        self.write_fixture()
        with patch.object(runner, "InlineTestsHarness") as harness:
            args = ["--write-golden", "--manifest", str(self.path)]
            rc = runner.main(args + ["--bindings", "julia", "--compiler", "interpreter"])
            self.assertEqual(rc, 2)
            harness.assert_not_called()

    def test_fully_declared_oracle(self):
        self.fx.update(golden=None, authored_oracle="NaN fails against a finite expectation")
        self.case.update(actual="NaN", passed=False)
        self.write_fixture()
        for binding in runner.PROPERTIES["lowering_snapshot"]:
            snapshot = runner.lowering_path(self.path, binding)
            snapshot.parent.mkdir(exist_ok=True)
            header = {"binding": binding, "compiler": runner.LOWERING_COMPILER}
            entry = [{"tests": [self.case["test_id"]], "lowering": {"rules": []}}]
            snapshot.write_text(json.dumps({**header, "fixtures": {self.fx["id"]: entry}}))
        self.assertEqual(runner.self_test(self.path), 0)
        snapshot.write_text(json.dumps({**header, "fixtures": {self.fx["id"]: []}}))
        self.assertEqual(runner.self_test(self.path), 1)
        snapshot.unlink()
        self.assertEqual(runner.self_test(self.path), 0)

    def test_document_requires_finite_numbers(self):
        for field in ("expected", "rel", "abs"):
            with self.subTest(field=field):
                self.assertion["expected"] = "Infinity" if field == "expected" else 1.0
                self.case.update(actual="Infinity", passed=field == "expected")
                self.assertion["tolerance"] = {} if field == "expected" else {field: "Infinity"}
                self.write_fixture()
                with self.assertRaisesRegex(runner.ManifestError, "finite number"):
                    runner.authored_assertions(self.path, self.fx)


if __name__ == "__main__":
    unittest.main()
