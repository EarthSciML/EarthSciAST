"""Regression checks for the formal fixture audit."""

import runpy
import subprocess
import unittest
from pathlib import Path
from unittest.mock import patch


class FixtureAudit(unittest.TestCase):
    def test_parallel_inline_reports_are_isolated(self):
        audit = runpy.run_path(str(Path(__file__).with_name("formal-audit.py")))
        with patch(
            "subprocess.run", return_value=subprocess.CompletedProcess([], 0, "OK", "")
        ) as run:
            self.assertTrue(audit["check_fixtures"](None))
        commands = [call.args[0] for call in run.call_args_list]
        outputs = [
            Path(cmd[cmd.index("--output") + 1])
            for cmd in commands
            if cmd[1] == str(audit["INLINE_RUNNER"])
        ]
        self.assertGreater(len(outputs), 1)
        self.assertEqual(len(set(outputs)), len(outputs))
        self.assertTrue(all(not output.parent.exists() for output in outputs))
