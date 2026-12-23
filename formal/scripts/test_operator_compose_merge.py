#!/usr/bin/env python3
"""Score the Lean flattener on tests/conformance/operator_compose_merge.

esm-libraries-spec §4.7.1 steps 3 and 5: an entry that merges nothing is
refused, a partial merge is a warning, `require_match` is tri-state, and a
bare-name match between two states is refused. Each refusal must carry the
manifest's code; each clean or warning case must flatten, a warning case must
report the warning code, and a case naming its surviving state must keep that
state with its default.
"""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CATEGORY = ROOT / "tests/conformance/operator_compose_merge"
ADAPTER = ROOT / "formal/.lake/build/bin/esm-lean"


def main() -> int:
    manifest = json.loads((CATEGORY / "manifest.json").read_text(encoding="utf-8"))
    failures = []
    for case in manifest["cases"]:
        result = subprocess.run(
            [ADAPTER, "flatten", CATEGORY / case["path"]], capture_output=True, text=True, timeout=60
        )
        name = case["id"]
        if case["outcome"] == "refused":
            if result.returncode != 1:
                failures.append(f"{name}: flattened, expected {case['code']}")
                continue
            error = json.loads(result.stderr)
            if error["code"] != case["code"]:
                failures.append(f"{name}: refused with {error['code']}, expected {case['code']}")
            missing = [dep for dep in case.get("unmatched", []) if dep not in error["detail"]]
            if missing:
                failures.append(f"{name}: the refusal does not name {missing}")
            continue
        if result.returncode != 0:
            failures.append(f"{name}: refused: {result.stderr.strip()}")
            continue
        warnings = [
            json.loads(line)["warning"]
            for line in result.stderr.splitlines()
            if line.startswith('{"warning"')
        ]
        expected = [case["code"]] if case["outcome"] == "warning" else []
        if [warning["code"] for warning in warnings] != expected:
            failures.append(f"{name}: warnings {warnings}, expected {expected}")
        elif warnings:
            _, _, detail = warnings[0]["detail"].partition(": ")
            if detail.split(", ") != case["unmatched"]:
                failures.append(f"{name}: warning detail {detail!r}, expected {case['unmatched']}")
        flat = json.loads(result.stdout)
        states = flat["state_variables"]
        if "state_variables" in case and set(states) != set(case["state_variables"]):
            failures.append(f"{name}: states {list(states)}, expected {case['state_variables']}")
        defined = {
            eq["lhs"]["args"][0]
            for eq in flat["equations"]
            if isinstance(eq["lhs"], dict) and eq["lhs"].get("op") == "D"
        }
        if missing := set(case.get("unmatched", [])) - defined:
            failures.append(f"{name}: missing unmatched tendencies {sorted(missing)}")
        if "surviving_state" in case:
            state = flat["state_variables"].get(case["surviving_state"])
            if state is None:
                failures.append(f"{name}: {case['surviving_state']} is not a state")
            elif state.get("default") != case["surviving_default"]:
                failures.append(f"{name}: default {state.get('default')}")
    for failure in failures:
        print(failure)
    print(f"operator_compose_merge: {len(manifest['cases']) - len(failures)}/{len(manifest['cases'])} cases")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
