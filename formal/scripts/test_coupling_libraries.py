#!/usr/bin/env python3
"""Score the Lean flattener on tests/coupling_libraries (esm-spec §10.9-§10.11).

Every `fail` fixture whose driver flattens or loads must be refused with its
code (a mis-bind that expands cleanly must name the unresolved endpoint);
every `pass` assembly must flatten; and an import must flatten exactly like
its substituted inline form (§10.10.3).
"""

from __future__ import annotations

import json
import shutil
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
    edge = library["coupling"][0]
    imported_path = write("imported.esm", assembly)
    for label in ("independent variable", "receiver operator"):
        def transform(source):
            if label == "independent variable":
                return {"op": "*", "args": [source, "t"]}
            return {"op": "apply_operator", "args": [], "name": "twice", "bindings": {"v": source}}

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

    assembly["domain"] = {"independent_variable": "s"}
    assembly["models"]["Input"] = {
        "variables": {"x": {"type": "unknown", "default": 1}},
        "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "s"}, "rhs": 3}],
    }
    edge["transform"] = {"op": "D", "args": ["Source.x"], "wrt": "t"}
    write("library.esm", library)
    write("imported.esm", assembly)
    inline_path = write("inline.esm", {
        **assembly,
        "coupling": [{**edge, "from": "Input.x", "to": "Receiver.y",
                      "transform": {**edge["transform"], "args": ["Input.x"]}}],
    })
    imported, inline = flatten(imported_path), flatten(inline_path)
    if imported.returncode or inline.returncode or imported.stdout != inline.stdout:
        failures.append(f"renamed time derivative: import differs from inline: {imported.stderr}{inline.stderr}")
    elif not any(eq["lhs"] == "Receiver.y" and eq["rhs"] == 3
                 for eq in json.loads(imported.stdout)["equations"]):
        failures.append("renamed time derivative: Receiver.y did not resolve to the source tendency")
    return failures


def check_mounted_and_deferred_transforms(directory: Path) -> list[str]:
    fixture = ROOT / "tests/conformance/expression_templates/coupling_transform_rule_and_import"
    assembly = json.loads((fixture / "mounted.esm").read_text(encoding="utf-8"))
    shutil.copyfile(fixture / "sink.esm", directory / "sink.esm")
    shutil.copyfile(fixture / "lib_scale.esm", directory / "lib_scale.esm")
    inline_path = directory / "mounted-inline.esm"
    imported_path = directory / "mounted-imported.esm"
    library_path = directory / "mounted-library.esm"

    def run(transform):
        edge = {**assembly["coupling"][0], "transform": transform}
        inline_path.write_text(json.dumps({**assembly, "coupling": [edge]}), encoding="utf-8")
        library_path.write_text(json.dumps({
            "esm": "2.6.0", "metadata": {"name": "MountedTransform"},
            "coupling_roles": {"Src": {}, "Sink": {}}, "coupling": [edge],
        }), encoding="utf-8")
        imported_path.write_text(json.dumps({
            **assembly, "coupling": [{
                "type": "coupling_import", "ref": "./mounted-library.esm",
                "bind": {"Src": "Src", "Sink": "Sink"},
            }],
        }), encoding="utf-8")
        return flatten(imported_path), flatten(inline_path)

    failures = []
    scale_by = assembly["coupling"][0]["transform"]["args"][0]
    imported, inline = run(scale_by)
    if imported.returncode or inline.returncode or imported.stdout != inline.stdout:
        failures.append(f"mounted receiver: import differs from inline: {imported.stderr}{inline.stderr}")

    # A deferred transform can reach definitions imported by the mount even
    # when the receiver itself doesn't use them.
    operator_library_path = directory / "lib_scale.esm"
    operator_library = json.loads(operator_library_path.read_text(encoding="utf-8"))
    operator_library["expression_templates"].update({
        f"cell_{i}": {"params": ["x"], "body": {"op": "+", "args": ["x", i]}}
        for i in range(128)
    })
    operator_library_path.write_text(json.dumps(operator_library), encoding="utf-8")
    imported, inline = run({
        "op": "apply_expression_template", "args": [], "name": "cell_127",
        "bindings": {"x": "Src.F"},
    })
    if imported.returncode or inline.returncode or imported.stdout != inline.stdout:
        failures.append(f"retained mounted definitions: import differs from inline: {imported.stderr}{inline.stderr}")

    def rhs(result):
        if result.returncode:
            return result.stderr
        return next(eq["rhs"] for eq in json.loads(result.stdout)["equations"]
                    if eq["lhs"] == "Sink.F_in")

    division = {"op": "/", "args": ["Src.F", 2]}
    # Use an inline receiver here so its rule remains in scope during projection.
    receiver = json.loads((fixture / "sink.esm").read_text(encoding="utf-8"))["models"]["Receiver"]
    assembly["models"]["Sink"] = receiver
    imported, inline = run(division)
    if rhs(imported) != division or rhs(inline) != {"op": "*", "args": [0.5, "Src.F"]}:
        failures.append(f"deferred transform root: imported {rhs(imported)}, inline {rhs(inline)}")

    operators = receiver["expression_templates"]
    operators["body"] = {"params": ["x"], "body": {"op": "/", "args": ["x", 2]}}
    operators["grad"] = {
        "params": ["x"], "match": {"op": "grad", "args": ["x"]}, "body": "x",
    }
    call = {"op": "apply_expression_template", "args": [], "name": "body", "bindings": {"x": "Src.F"}}
    imported, inline = run(call)
    if rhs(imported) != division or rhs(inline) != {"op": "*", "args": [0.5, "Src.F"]}:
        failures.append(f"deferred definition body: imported {rhs(imported)}, inline {rhs(inline)}")

    operators["leaf"] = {"params": ["x"], "body": {"op": "grad", "args": ["x"]}}
    operators["body"]["body"] = {
        "op": "apply_expression_template", "args": [], "name": "leaf", "bindings": {"x": "x"},
    }
    imported, inline = run(call)
    if (imported.returncode != 1 or json.loads(imported.stderr)["code"] != "coupling_library_illegal_payload"
            or rhs(inline) != "Src.F"):
        failures.append(f"deferred unlowered definition: imported {imported.stderr}, inline {rhs(inline)}")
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
        scored += 8
        failures.extend(check_imported_transforms(Path(directory)))
        failures.extend(check_mounted_and_deferred_transforms(Path(directory)))
    for failure in failures:
        print(failure)
    print(f"coupling_libraries: {scored - len(failures)}/{scored} checks")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
