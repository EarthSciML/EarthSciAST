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
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CATEGORY = ROOT / "tests/coupling_libraries"
ADAPTER = ROOT / "formal/.lake/build/bin/esm-lean"
EQUIVALENT = [("assembly_import.esm", "assembly_inline.esm")]


def flatten(name: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [ADAPTER, "flatten", CATEGORY / name], capture_output=True, text=True, timeout=60
    )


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
    for failure in failures:
        print(failure)
    print(f"coupling_libraries: {scored - len(failures)}/{scored} checks")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
