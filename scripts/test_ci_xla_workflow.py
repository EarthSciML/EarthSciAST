"""Test the Julia XLA workflow with PyYAML installed."""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github" / "workflows" / "xla-backends.yml"


class XLAWorkflow(unittest.TestCase):
    def setUp(self):
        workflow = yaml.safe_load(WORKFLOW.read_text())
        self.job = workflow["jobs"]["julia-xla"]
        steps = self.job["steps"]
        self.setup_shell = next(step["run"] for step in steps if step.get("id") == "reactant-setup")

    def test_julia_optimization_level(self):
        self.assertEqual(self.job["env"]["JULIA_XLA_OPT_LEVEL"], "-O0")
        steps = self.job["steps"]
        suite = next(step for step in steps if step.get("name") == "Reactant test suite")
        producer = next(step for step in steps if step.get("id") == "producer")
        adapter = producer["env"]["EARTHSCI_COMPILED_RHS_ADAPTER_JULIA"]

        self.assertIn('julia --project="$project" "$JULIA_XLA_OPT_LEVEL" -e ', self.setup_shell)
        self.assertTrue(suite["run"].startswith('julia "$JULIA_XLA_OPT_LEVEL" '))
        self.assertTrue(adapter.startswith("julia ${{ env.JULIA_XLA_OPT_LEVEL }} "))

    def test_reactant_setup_instantiates_via_precompile(self):
        self.assertIn("Pkg.precompile()", self.setup_shell)
        self.assertNotIn("Pkg.instantiate(", self.setup_shell)

    def test_reactant_setup_reuses_only_current_project_manifests(self):
        prefix = "ast-reactant-depot-v2-Linux-X64-1.13.3-current-"
        cases = (
            ("exact PR restore", prefix + "2026-W52", "false", "restored"),
            ("same-project PR restore", prefix + "2026-W51", "false", "restored"),
            (
                "cross-project PR restore",
                prefix.replace("current", "older") + "2026-W51",
                "false",
                "missing",
            ),
            ("main refresh", prefix + "2026-W51", "true", "missing"),
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = root / "pkg/EarthSciAST.jl/test/reactant/Manifest.toml"
            manifest.parent.mkdir(parents=True)
            julia = root / "julia"
            julia.write_text(
                "#!/bin/bash\n"
                "set -eu\n"
                '[[ "$1" == --project=* ]]\n'
                '[[ "$2" == -O0 ]]\n'
                'manifest="${1#--project=}/Manifest.toml"\n'
                'if [[ -f "$manifest" ]]; then\n'
                '    cat "$manifest"\n'
                "else\n"
                "    echo missing\n"
                "fi\n"
            )
            julia.chmod(0o755)
            for name, cache_key, refresh, expected in cases:
                with self.subTest(name=name):
                    manifest.write_text("restored\n")
                    result = subprocess.run(
                        [
                            "bash",
                            "--noprofile",
                            "--norc",
                            "-eo",
                            "pipefail",
                            "-c",
                            self.setup_shell,
                        ],
                        cwd=root,
                        env={
                            **os.environ,
                            "PATH": f"{root}{os.pathsep}{os.environ['PATH']}",
                            "JULIA_XLA_OPT_LEVEL": self.job["env"]["JULIA_XLA_OPT_LEVEL"],
                            "REACTANT_CACHE_KEY": cache_key,
                            "REACTANT_PROJECT_PREFIX": prefix,
                            "REFRESH_REACTANT_MANIFEST": refresh,
                        },
                        capture_output=True,
                        text=True,
                        check=True,
                    )
                    self.assertEqual(result.stdout, expected + "\n")


if __name__ == "__main__":
    unittest.main()
