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
    def test_build_checks_all_adapter_modules_before_audit(self):
        steps = yaml.safe_load((WORKFLOWS / "formal.yml").read_text())["jobs"]["lean"]["steps"]
        restore = next(s for s in steps if s.get("id") == "lean-build-cache")
        build = next(s for s in steps if s.get("name") == "Build model")
        audit = next(s for s in steps if s.get("name") == "Audit registry against the build")
        self.assertLess(steps.index(restore), steps.index(build))
        self.assertLess(steps.index(build), steps.index(audit))
        self.assertEqual(build["run"].split(), ["lake", "build", "Esm", "Adapter", "esm-lean"])
        self.assertIn('globs = ["Adapter.+"]', (ROOT / "formal/lakefile.toml").read_text())

    def test_lean_build_cache_boundaries(self):
        steps = yaml.safe_load((WORKFLOWS / "formal.yml").read_text())["jobs"]["lean"]["steps"]
        generate = next(s for s in steps if s.get("id") == "lean-build-key")
        restore = next(s for s in steps if s.get("id") == "lean-build-cache")
        self.assertEqual(restore["with"]["key"], "${{ steps.lean-build-key.outputs.key }}")
        self.assertEqual(
            restore["with"]["restore-keys"], "${{ steps.lean-build-key.outputs.prefix }}"
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            formal = root / "formal"
            source = formal / "Adapter" / "Flatten.lean"
            source.parent.mkdir(parents=True)
            source.write_text("original")
            configs = ["lakefile.toml", "lake-manifest.json", "lean-toolchain"]
            for name in configs:
                (formal / name).write_text(name)

            output = root / "outputs"

            def keys():
                subprocess.run(["git", "add", "-A", "formal"], cwd=root, check=True)
                output.write_text("")
                subprocess.run(
                    ["bash", "-eo", "pipefail", "-c", generate["run"]],
                    cwd=root,
                    check=True,
                    env=dict(os.environ, GITHUB_OUTPUT=str(output)),
                )
                values = dict(line.split("=", 1) for line in output.read_text().splitlines())
                self.assertTrue(values["key"].startswith(values["prefix"]))
                return values["prefix"], values["key"]

            prefix, exact = keys()
            source.write_text("edited")
            edited_prefix, edited_key = keys()
            self.assertEqual(edited_prefix, prefix)
            self.assertNotEqual(edited_key, exact)

            extra = formal / "Esm.lean"
            extra.write_text("added")
            added_prefix, _ = keys()
            self.assertNotEqual(added_prefix, prefix)
            extra.unlink()
            self.assertEqual(keys()[0], prefix)
            renamed = source.rename(source.with_name("Renamed.lean"))
            self.assertNotEqual(keys()[0], prefix)
            renamed.rename(source)

            for name in configs:
                with self.subTest(config=name):
                    (formal / name).write_text("changed")
                    self.assertNotEqual(keys()[0], prefix)
                    (formal / name).write_text(name)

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
