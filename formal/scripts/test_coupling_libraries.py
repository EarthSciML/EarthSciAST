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


def flatten(name: str, directory: Path = CATEGORY) -> subprocess.CompletedProcess:
    return subprocess.run(
        [ADAPTER, "flatten", directory / name], capture_output=True, text=True, timeout=60
    )


def derivative(name: str) -> dict:
    return {"op": "D", "args": [name], "wrt": "t"}


def decay(rate: str, name: str) -> dict:
    return {"op": "*", "args": [{"op": "-", "args": [rate]}, name]}


def compose_assembly(coupling: list, placeholder: bool) -> dict:
    """Two models an `operator_compose` merges: Gas.O3 and Dep's sink, written
    on `ozone` or, with `placeholder`, on `_var`."""
    sink = "_var" if placeholder else "ozone"
    return {
        "esm": "2.6.0",
        "metadata": {"name": "ComposeImport"},
        "models": {
            "Gas": {
                "variables": {
                    "O3": {"type": "unknown", "default": 1},
                    "k": {"type": "parameter", "default": 0.1},
                },
                "equations": [{"lhs": derivative("O3"), "rhs": decay("k", "O3")}],
            },
            "Dep": {
                "variables": {
                    "ozone": {"type": "unknown", "default": 1},
                    "kd": {"type": "parameter", "default": 0.5},
                },
                "equations": [{"lhs": derivative(sink), "rhs": decay("kd", sink)}],
            },
        },
        "coupling": coupling,
    }


def check_role_sites(failures: list) -> int:
    """§10.10.2 occurrence sites a library edge may hold that carry no role.

    A `translate` value of `_var` or a bare endpoint is relative to the
    composed systems, so it is neither refused as an unknown role nor
    substituted; the import flattens like its inline form. A `bind` value
    that is not a string keeps its key: an extra key is still an unknown
    role, and a role bound to it is bound to no component.
    """
    bind = {"Chem": "Gas", "Sink": "Dep"}
    cases = [
        ({"O3": "Sink._var"}, True),
        ({"O3": "_var"}, True),
        ({"O3": "ozone"}, False),
        ({"Chem.O3": "Sink.ozone"}, False),
    ]
    scored = 0
    with tempfile.TemporaryDirectory() as name:
        directory = Path(name)
        for translate, placeholder in cases:
            library = {
                "esm": "2.6.0",
                "metadata": {"name": "ComposeLibrary"},
                "coupling_roles": {"Chem": {}, "Sink": {}},
                "coupling": [
                    {
                        "type": "operator_compose",
                        "systems": ["Chem", "Sink"],
                        "translate": translate,
                    }
                ],
            }
            (directory / "library.esm").write_text(json.dumps(library), encoding="utf-8")
            substituted = {
                key.replace("Chem.", "Gas."): value.replace("Sink.", "Dep.")
                for key, value in translate.items()
            }
            inline = [
                {"type": "operator_compose", "systems": ["Gas", "Dep"], "translate": substituted}
            ]
            imported = [{"type": "coupling_import", "ref": "./library.esm", "bind": bind}]
            for file, coupling in (("inline.esm", inline), ("import.esm", imported)):
                (directory / file).write_text(
                    json.dumps(compose_assembly(coupling, placeholder)), encoding="utf-8"
                )
            scored += 1
            got, want = flatten("import.esm", directory), flatten("inline.esm", directory)
            if got.returncode or got.stdout != want.stdout:
                failures.append(
                    f"translate {translate}: import {got.stderr.strip()} differs from inline"
                )
        for bad, code in (
            ({**bind, "Extra": 3}, "coupling_import_unknown_role"),
            ({**bind, "Chem": 3}, "coupling_import_bind_not_a_component"),
        ):
            imported = [{"type": "coupling_import", "ref": "./library.esm", "bind": bad}]
            (directory / "import.esm").write_text(
                json.dumps(compose_assembly(imported, False)), encoding="utf-8"
            )
            scored += 1
            result = flatten("import.esm", directory)
            got = json.loads(result.stderr)["code"] if result.returncode == 1 else "accepted"
            if got != code:
                failures.append(f"bind {bad}: {got}, expected {code}")
    return scored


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
        if flatten(imported).stdout != flatten(inline).stdout:
            failures.append(f"{imported} does not flatten like {inline}")
    scored += check_role_sites(failures)
    for failure in failures:
        print(failure)
    print(f"coupling_libraries: {scored - len(failures)}/{scored} checks")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
