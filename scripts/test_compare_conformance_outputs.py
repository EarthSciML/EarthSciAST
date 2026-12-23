"""Regression tests for diagnostic name pins."""

import runpy
import unittest
from pathlib import Path


check_pinned_names = runpy.run_path(
    str(Path(__file__).with_name("compare-conformance-outputs.py"))
)["_check_pinned_names"]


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


if __name__ == "__main__":
    unittest.main()
