import runpy
import unittest
from pathlib import Path
from unittest.mock import patch


class FailureHistory(unittest.TestCase):
    def test_failed_listing_is_distinct_from_no_failed_jobs(self):
        script = runpy.run_path(str(Path(__file__).with_name("ci-failure-history.py")))
        failed_jobs = script["failed_jobs"]
        suite = script["SUITES"]["julia"]
        with patch.dict(failed_jobs.__globals__, gh=lambda *args: None):
            with self.assertRaisesRegex(SystemExit, "could not list jobs for run 42"):
                failed_jobs(42, suite)
        with patch.dict(failed_jobs.__globals__, gh=lambda *args: ""):
            self.assertEqual(failed_jobs(42, suite), [])


if __name__ == "__main__":
    unittest.main()
