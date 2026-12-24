"""Regression tests for diagnostic name and reference pins."""

import runpy
import unittest
from pathlib import Path


_script = runpy.run_path(str(Path(__file__).with_name("compare-conformance-outputs.py")))
check_pinned_names = _script["_check_pinned_names"]
check_pinned_references = _script["_check_pinned_references"]


class PinnedNameTests(unittest.TestCase):
    def test_pin_requires_both_complete_bound_names(self):
        finding = {"code": "undefined_variable", "path": "/models/M/variables/x/ub"}
        pin = {"structural_errors": [{**finding, "names": ["M.x_cap", "M.x"]}]}
        for target, expected_failures in [("M.x", 0), ("x", 1), ("M.M.x", 1), ("M.x.extra", 1)]:
            with self.subTest(target=target):
                record = {
                    "structural_errors": [
                        {
                            **finding,
                            "message": f"Variable \"M.x_cap\" referenced as the ub of '{target}' "
                            "but not declared",
                        }
                    ]
                }
                failures = check_pinned_names("test", "bound", pin, record)
                self.assertEqual(len(failures), expected_failures)


class PinnedReferenceTests(unittest.TestCase):
    def test_details_carry_the_pinned_key_and_value(self):
        finding = {"code": "unresolved_scoped_ref", "path": "/models/A/equations/0/rhs"}
        pin = {"structural_errors": [{**finding, "details": {"variable": "B.k"}}]}
        for details, expected_failures in [
            ({"variable": "B.k", "equation_index": 0}, 0),
            ({"reference": "B.k"}, 1),
            ({"variable": "k"}, 1),
            ({}, 1),
        ]:
            with self.subTest(details=details):
                record = {"structural_errors": [{**finding, "details": details}]}
                failures = check_pinned_references("test", "scoped", pin, record)
                self.assertEqual(len(failures), expected_failures)


if __name__ == "__main__":
    unittest.main()
