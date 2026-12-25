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

    def test_julia_image_publication(self):
        jobs = yaml.safe_load((WORKFLOWS / "conformance-testing.yml").read_text())["jobs"]
        steps = jobs["standard-conformance-testing"]["steps"]
        by_id = {step["id"]: step for step in steps if "id" in step}
        restore = by_id["julia-images"]
        install = by_id["julia-install"]
        check = by_id["rebuilt-images"]
        save = next(s for s in steps if s.get("name") == "Save Julia conformance package images")
        self.assertEqual(
            restore["if"],
            "steps.julia-cache.outputs.cache-hit == 'true' && "
            "steps.julia-manifest.outputs.cache-hit == 'true'",
        )
        self.assertEqual(
            check["if"],
            "github.event_name == 'push' && github.ref == 'refs/heads/main' && "
            "steps.julia-images.outcome == 'success' && steps.julia-images.outputs.cache-hit != 'true'",
        )
        self.assertEqual(save["if"], "steps.rebuilt-images.outputs.rebuilt == 'true'")
        self.assertEqual(save["with"]["key"], "${{ steps.julia-images.outputs.cache-primary-key }}")
        self.assertEqual(save["with"]["path"], restore["with"]["path"])

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            images = root / ".julia/compiled/v1.11/EarthSciAST"
            images.mkdir(parents=True)
            manifest = root / "Manifest.toml"
            output = root / "output"
            marker = root / "julia-install-start"
            env = dict(
                os.environ,
                HOME=directory,
                RUNNER_TEMP=directory,
                ESM_JULIA_CONFORMANCE_ENV=directory,
                GITHUB_OUTPUT=str(output),
                REFRESH_MANIFEST="false",
            )
            for newer, replaced, expected in (
                (None, False, ""),
                ("ji", False, ""),
                ("so", False, "rebuilt=true"),
                ("so", True, ""),
            ):
                with self.subTest(newer=newer, replaced=replaced):
                    manifest.write_text("restored")
                    output.write_text("")
                    stub = (
                        "julia() { echo resolved > Manifest.toml; }"
                        if replaced
                        else "julia() { :; }"
                    )
                    subprocess.run(
                        ["bash", "-ec", stub + "\n" + install["run"]], cwd=root, env=env, check=True
                    )
                    start = marker.stat().st_mtime
                    for suffix in ("ji", "so"):
                        path = images / f"package.{suffix}"
                        path.touch()
                        stamp = start + (10 if newer == suffix else -10)
                        os.utime(path, (stamp, stamp))
                    subprocess.run(["bash", "-ec", check["run"]], cwd=root, env=env, check=True)
                    self.assertEqual(output.read_text().strip(), expected)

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
            ("standard-conformance-testing", "Install Julia dependencies"),
        ):
            with self.subTest(job=job):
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
