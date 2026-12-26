"""Test the Formal Lean workflow with PyYAML installed."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"
MTIME_SCRIPT = Path("scripts/set-julia-precompile-mtimes.py")


class FormalWorkflow(unittest.TestCase):
    def test_julia_precompile_mtime_helper_triggers_formal(self):
        workflow = yaml.safe_load((WORKFLOWS / "formal.yml").read_text())
        # PyYAML reads the unquoted `on` key as a boolean.
        triggers = workflow[True]
        for event in ("push", "pull_request"):
            with self.subTest(event=event):
                self.assertIn(MTIME_SCRIPT.as_posix(), triggers[event]["paths"])

    def test_julia_precompile_input_mtimes_follow_content(self):
        steps = yaml.safe_load((WORKFLOWS / "formal.yml").read_text())["jobs"]["lean"]["steps"]
        set_mtimes = next(
            s for s in steps if s.get("name") == "Set stable mtimes for Julia precompile inputs"
        )
        instantiate = next(
            s for s in steps if s.get("name") == "Instantiate Julia differential environment"
        )
        self.assertLess(steps.index(set_mtimes), steps.index(instantiate))
        jobs = yaml.safe_load((WORKFLOWS / "conformance-testing.yml").read_text())["jobs"]
        for job, compile_step in (
            ("julia-tests", "Run Julia tests"),
            ("julia-checks", "Install Julia dependencies"),
            ("julia-checks", "Run the shared fixtures (Julia)"),
        ):
            with self.subTest(job=job, step=compile_step):
                job_steps = jobs[job]["steps"]
                names = [step.get("name") for step in job_steps]
                normalize = names.index(set_mtimes["name"])
                self.assertLess(normalize, names.index(compile_step))
                self.assertEqual(job_steps[normalize]["run"], set_mtimes["run"])

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / MTIME_SCRIPT.parent).mkdir()
            shutil.copyfile(ROOT / MTIME_SCRIPT, root / MTIME_SCRIPT)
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
