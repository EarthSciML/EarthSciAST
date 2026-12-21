#!/usr/bin/env python3
"""Score the Lean mount loader on the `mount_element_type` tier (esm-spec §4.7
"Working precision crosses a mount", CONFORMANCE_SPEC §5.18.2b).

Every fixture in `loads` is loaded through `esm-lean rewrite-templates
--expanded --document`, which resolves mounts, and each variable's
`element_type` (subsystems as `Model.Sub.var`) and the document's
`domain.element_type` are compared with the pinned values. Every fixture in
`load_errors` must be refused at load, with the pinned code, and with the
`load_error_contains` text in the refusal."""

import json
import subprocess
import unittest
from pathlib import Path

FORMAL = Path(__file__).resolve().parents[1]
TIER = FORMAL.parent / "tests/conformance/mount_element_type"
BINARY = FORMAL / ".lake/build/bin/esm-lean"


def load(fixture):
    return subprocess.run(
        [BINARY, "rewrite-templates", "--expanded", "--document", TIER / fixture],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )


def element_types(document):
    found = {}

    def visit(prefix, component):
        for name, variable in (component.get("variables") or {}).items():
            found[f"{prefix}.{name}"] = variable.get("element_type")
        for name, child in (component.get("subsystems") or {}).items():
            visit(f"{prefix}.{name}", child)

    for name, component in (document.get("models") or {}).items():
        visit(name, component)
    return found


class MountElementType(unittest.TestCase):
    expected = json.loads((TIER / "expected.json").read_text())

    def test_loads(self):
        for fixture, pinned in self.expected["loads"].items():
            with self.subTest(fixture=fixture):
                result = load(fixture)
                self.assertEqual(result.returncode, 0, result.stderr)
                document = json.loads(result.stdout)
                domain = (document.get("domain") or {}).get("element_type")
                self.assertEqual(domain, pinned["domain_element_type"])
                found = element_types(document)
                for name, element_type in pinned["element_types"].items():
                    self.assertIn(name, found)
                    self.assertEqual(found[name], element_type, name)

    def test_load_errors(self):
        contains = self.expected.get("load_error_contains", {})
        for fixture, codes in self.expected["load_errors"].items():
            with self.subTest(fixture=fixture):
                result = load(fixture)
                self.assertEqual(result.returncode, 1, result.stdout[:200])
                error = json.loads(result.stderr)
                self.assertIn(error["code"], codes)
                for text in contains.get(fixture, []):
                    self.assertIn(text, error["detail"])


if __name__ == "__main__":
    unittest.main()
