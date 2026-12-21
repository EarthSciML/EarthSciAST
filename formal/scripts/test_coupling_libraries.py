#!/usr/bin/env python3
"""Score the Lean flattener on tests/coupling_libraries (esm-spec §10.9-§10.11).

Every `fail` fixture whose driver flattens or loads must be refused with its
code (a mis-bind that expands cleanly must name the unresolved endpoint);
every `pass` assembly must flatten; and an import must flatten exactly like
its substituted inline form (§10.10.3).
"""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CATEGORY = ROOT / "tests/coupling_libraries"
ADAPTER = ROOT / "formal/.lake/build/bin/esm-lean"
EQUIVALENT = [("assembly_import.esm", "assembly_inline.esm")]


def flatten(name: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [ADAPTER, "flatten", CATEGORY / name], capture_output=True, text=True, timeout=60
    )


def check_imported_transforms(directory: Path) -> list[str]:
    version = {"esm": "2.6.0", "metadata": {"name": "BoundTransform"}}
    library = {
        **version,
        "coupling_roles": {"Source": {}, "t": {}},
        "coupling": [{
            "type": "variable_map", "from": "Source.x", "to": "t.y",
        }],
    }
    assembly = {
        **version,
        "models": {
            "Input": {"variables": {"x": {"type": "parameter", "default": 1}}},
            "Receiver": {
                "variables": {"y": {"type": "parameter", "default": 0}},
                "operators": {"twice": {"params": ["v"], "body": {"op": "*", "args": [2, "v"]}}},
            },
        },
        "coupling": [{
            "type": "coupling_import", "ref": "./library.esm",
            "bind": {"Source": "Input", "t": "Receiver"},
        }],
    }

    def write(name, document):
        path = directory / name
        path.write_text(json.dumps(document), encoding="utf-8")
        return path

    failures = []
    imported_path = write("imported.esm", assembly)
    for label in ("independent variable", "receiver operator"):
        def transform(source):
            if label == "independent variable":
                return {"op": "*", "args": [source, "t"]}
            return {"op": "apply_operator", "args": [], "name": "twice", "bindings": {"v": source}}

        edge = library["coupling"][0]
        edge["transform"] = transform("Source.x")
        write("library.esm", library)
        inline_path = write("inline.esm", {
            **assembly,
            "coupling": [{**edge, "from": "Input.x", "to": "Receiver.y",
                          "transform": transform("Input.x")}],
        })
        imported, inline = flatten(imported_path), flatten(inline_path)
        if imported.returncode or inline.returncode or imported.stdout != inline.stdout:
            failures.append(f"{label}: import differs from inline: {imported.stderr}{inline.stderr}")
    return failures


def main() -> int:
    expected = json.loads((CATEGORY / "expected_errors.json").read_text(encoding="utf-8"))
    failures = []
    scored = 0
    for name, case in expected["fail"].items():
        driver = case["driver"]
        if "flatten" not in driver and driver not in ("load", "resolveSubsystemRefs"):
            continue
        scored += 1
        result = flatten(name)
        if result.returncode != 1:
            failures.append(f"{name}: flattened, expected {case['code']}")
            continue
        error = json.loads(result.stderr)
        if error["code"] != case["code"]:
            failures.append(f"{name}: {error['code']}, expected {case['code']}")
        elif case.get("unresolved_endpoint", "") not in error["detail"]:
            failures.append(f"{name}: does not name {case['unresolved_endpoint']}")
    for name, case in expected["pass"].items():
        if case["driver"] != "flatten":
            continue
        scored += 1
        result = flatten(name)
        if result.returncode != 0:
            failures.append(f"{name}: refused: {result.stderr.strip()}")
    for imported, inline in EQUIVALENT:
        scored += 1
        imported_result, inline_result = flatten(imported), flatten(inline)
        if (imported_result.returncode or inline_result.returncode
                or imported_result.stdout != inline_result.stdout):
            failures.append(f"{imported} does not flatten like {inline}")
    with tempfile.TemporaryDirectory() as directory:
        scored += 2
        failures.extend(check_imported_transforms(Path(directory)))
    for failure in failures:
        print(failure)
    print(f"coupling_libraries: {scored - len(failures)}/{scored} checks")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
