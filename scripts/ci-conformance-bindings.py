#!/usr/bin/env python3
"""Decide which bindings the cross-language comparison covers, and which failed.

Reads the `needs` context of the `standard-conformance-testing` job as JSON from
$NEEDS and prints two lines for $GITHUB_OUTPUT, each a comma-separated list:

    ran=<bindings whose job was not skipped; their outputs must exist>
    failed=<bindings whose job ran and did not succeed>

A pull request skips the jobs of the bindings it does not touch
(scripts/ci-changed-bindings.sh). A job skipped although `changes` selected its
binding was skipped for some other reason, so it counts as failed, not as
skipped.
"""

from __future__ import annotations

import json
import os

# The job that runs each binding's shared fixtures.
JOBS = {
    "julia": "julia-checks",
    "typescript": "typescript-tests",
    "python": "python-tests",
    "rust": "rust-tests",
    "go": "go-tests",
}


def classify(needs: dict) -> tuple[list[str], list[str]]:
    selected = needs["changes"]["outputs"]
    ran, failed = [], []
    for binding, job in JOBS.items():
        results = {needs[job]["result"]}
        if binding == "julia":
            results.add(needs["julia-tests"]["result"])
        if results == {"skipped"} and selected.get(binding) == "false":
            continue
        ran.append(binding)
        if results != {"success"}:
            failed.append(binding)
    return ran, failed


def main() -> None:
    ran, failed = classify(json.loads(os.environ["NEEDS"]))
    print(f"ran={','.join(ran)}")
    print(f"failed={','.join(failed)}")


if __name__ == "__main__":
    main()
