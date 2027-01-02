"""Regression checks for the formal audit."""

import runpy
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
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


AUDIT = runpy.run_path(str(Path(__file__).with_name("formal-audit.py")))

LEAN = """namespace Esm.Units
/-- The table. -/
@[simp] def table := 1
def bare := 2
/-- Hidden. -/
private def hidden := 3
section Inner
/-- `def commented := 0` is not a declaration. -/
theorem U.law : True := trivial
end Inner
end Esm.Units
/-- At the root. -/
def top := 4
"""

SECTION = """## 1. Units

**Normative definition (Lean).**

- [`Esm.Units.table`]({path}): the table.
"""


class LeanReferences(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        (self.root / "formal" / "Esm").mkdir(parents=True)
        (self.root / "formal" / "Esm" / "Units.lean").write_text(LEAN)
        self.spec = SECTION.format(path="formal/Esm/Units.lean")

    def errors(self, spec):
        """What `references` reports for an esm-spec.md holding `spec`."""
        (self.root / "esm-spec.md").write_text(spec)
        (self.root / "CONFORMANCE_SPEC.md").write_text("## 1. Nothing\n")
        check = AUDIT["check_references"]
        reports = []

        class Recorded(AUDIT["Report"]):
            def done(self, title):
                reports.extend(self.errors)
                return not self.errors

        with patch.dict(check.__globals__, ROOT=self.root, Report=Recorded):
            check(SimpleNamespace(lean=False))
        return "\n".join(reports)

    def clause_errors(self, **changes):
        clause = {"section": "1", "lean": ["Esm.Units.table"], "replaced_quote": "It MUST."}
        path = self.root / "esm-spec.md"
        path.write_text(self.spec + changes.pop("extra", ""))
        text = AUDIT["SpecText"](path)
        return "\n".join(AUDIT["check_lean_clause"](text, path.name, clause | changes))

    def test_declarations(self):
        self.assertEqual(
            AUDIT["lean_declarations"](LEAN),
            {
                "Esm.Units.table": True,
                "Esm.Units.bare": False,
                "Esm.Units.U.law": True,
                "top": True,
            },
        )

    def test_good_reference_passes(self):
        self.assertEqual(self.errors(self.spec), "")

    def test_broken_references_fail(self):
        for old, new, message in (
            ("Units.table", "Units.renamed", "declares no public Esm.Units.renamed"),
            ("Units.table", "Units.hidden", "declares no public Esm.Units.hidden"),
            ("Units.table", "Units.bare", "has no doc comment"),
            ("Units.lean", "Gone.lean", "no file formal/Esm/Gone.lean"),
            ("Units.lean", "Units.lean#L3", "without an anchor"),
            ("`Esm.Units.table`", "the table", "must be labelled with a declaration name"),
            ("**Normative definition (Lean).**", "", "must be in a bullet under"),
            ("- [`Esm.Units.table`](formal/Esm/Units.lean)", "-", "names no definition"),
        ):
            with self.subTest(new=new):
                self.assertIn(message, self.errors(self.spec.replace(old, new)))

    def test_lean_clause(self):
        self.assertEqual(self.clause_errors(), "")
        self.assertIn("no Lean reference to Esm.X", self.clause_errors(lean=["Esm.X"]))
        self.assertIn("non-empty list", self.clause_errors(lean=[]))
        self.assertIn("keeps the sentence", self.clause_errors(replaced_quote=""))
        self.assertIn("still in the spec", self.clause_errors(extra="\nIt MUST.\n"))
        self.assertIn("has 0 headings", self.clause_errors(section="2"))
