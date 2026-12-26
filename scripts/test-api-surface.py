"""Exercise the API gate against working-tree edits in an isolated checkout."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
PYTHON = "pkg/earthsci-ast-py/src/earthsci_ast/__init__.py"
GENERATOR = "scripts/gen-api-surface.py"


class ApiGateTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        subprocess.run(
            ["git", "clone", "--quiet", "--shared", "--no-checkout", ROOT, self.root],
            check=True,
        )
        subprocess.run(
            [
                "git",
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "--",
                PYTHON,
                "pkg/EarthSciAST.jl/src/EarthSciAST.jl",
                "pkg/earthsci-ast-ts/src/index.ts",
                "pkg/earthsci-ast-rs/src/lib.rs",
                "pkg/earthsci-ast-go/pkg/esm",
                "MIGRATION.md",
            ],
            cwd=self.root,
            check=True,
        )
        (self.root / "scripts").mkdir()
        for path in (ROOT / "scripts").glob("*-api-surface.py"):
            shutil.copy(path, self.root / "scripts")

    def replace(self, path, old, new):
        file = self.root / path
        text = file.read_text()
        self.assertIn(old, text)
        file.write_text(text.replace(old, new, 1))

    def check_gate(self, status, change):
        result = subprocess.run(
            [sys.executable, "scripts/check-api-surface.py", "--base", "HEAD"],
            cwd=self.root,
            capture_output=True,
            text=True,
            env={**os.environ, "GITHUB_STEP_SUMMARY": ""},
        )
        self.assertEqual(result.returncode, status, result.stderr + result.stdout)
        self.assertIn(change, result.stdout)

    def test_generator_only_demotion(self):
        self.replace(
            GENERATOR,
            "EXTENSION_OVERRIDES = {",
            'EXTENSION_OVERRIDES = {\n    ("validate", "function"),',
        )
        self.check_gate(1, "changed python `validate`: stable function -> extension function")

    def test_kind_change(self):
        self.replace(
            GENERATOR,
            "KIND_OVERRIDES = {",
            'KIND_OVERRIDES = {\n    ("python", "validate"): "type",',
        )
        self.check_gate(1, "changed python `validate`: stable function -> extension type")

    def test_extension_removal(self):
        self.replace(PYTHON, '"assert_partitions",', "")
        self.check_gate(0, "removed python `assert_partitions` (extension function)")

    def test_commented_export_requires_new_migration_note(self):
        self.replace(PYTHON, '"validate",', '# "validate",')
        migration = self.root / "MIGRATION.md"
        self.assertIn("`validate`", migration.read_text())
        change = "removed python `validate` (stable function)"
        self.check_gate(1, change)
        with migration.open("a") as note:
            note.write("\nRemoved Python `validate`.\n")
        self.check_gate(0, change)


if __name__ == "__main__":
    unittest.main()
