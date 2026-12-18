"""Test the Formal Lean workflow with PyYAML installed."""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

import yaml

WORKFLOW = Path(__file__).resolve().parents[1] / ".github" / "workflows" / "formal.yml"


class FormalWorkflow(unittest.TestCase):
    def test_julia_precompile_input_mtimes_follow_content(self):
        steps = yaml.safe_load(WORKFLOW.read_text())["jobs"]["lean"]["steps"]
        set_mtimes = next(
            s for s in steps if s.get("name") == "Set stable mtimes for Julia precompile inputs"
        )
        instantiate = next(
            s for s in steps if s.get("name") == "Instantiate Julia differential environment"
        )
        self.assertLess(steps.index(set_mtimes), steps.index(instantiate))

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            package = root / "pkg" / "EarthSciAST.jl"
            inputs = (
                "Project.toml",
                "src/EarthSciAST.jl",
                "ext/TestExt.jl",
                "data/esm-schema.json",
            )
            files = [package / name for name in inputs]
            for path in files:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(path.name)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            subprocess.run(["git", "add", "pkg"], cwd=root, check=True)

            def checkout_mtimes(seconds):
                for path in files:
                    os.utime(path, (seconds, seconds))
                subprocess.run(["bash", "-e", "-c", set_mtimes["run"]], cwd=root, check=True)
                return [path.stat().st_mtime_ns for path in files]

            first = checkout_mtimes(1_700_000_000)
            self.assertEqual(checkout_mtimes(1_700_000_010), first)
            files[-1].write_text("updated schema")
            changed = checkout_mtimes(1_700_000_020)
            self.assertEqual(changed[:-1], first[:-1])
            self.assertNotEqual(changed[-1], first[-1])


if __name__ == "__main__":
    unittest.main()
