"""Test the Julia XLA workflow with PyYAML installed."""

import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github" / "workflows" / "xla-backends.yml"


class XLAWorkflow(unittest.TestCase):
    def test_reactant_setup_instantiates_via_precompile(self):
        workflow = yaml.safe_load(WORKFLOW.read_text())
        steps = workflow["jobs"]["julia-xla"]["steps"]
        setup = next(step for step in steps if step.get("id") == "reactant-setup")
        self.assertIn("Pkg.precompile()", setup["run"])
        self.assertNotIn("Pkg.instantiate(", setup["run"])


if __name__ == "__main__":
    unittest.main()
