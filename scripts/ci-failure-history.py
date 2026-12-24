#!/usr/bin/env python3
"""List which test files failed in recent CI runs, and on how many branches.

Usage: scripts/ci-failure-history.py [--suite julia] [--runs 500] [--workflow FILE]

Looks at the last ``--runs`` runs of the conformance workflow. For every failed
job of the suite it downloads the log (GitHub keeps logs for a limited time;
expired ones are counted, not guessed at) and collects the test files the log
names in a failure. A file that failed on many branches guards against
regressions people really make; one that never fails is a candidate for review.
Read-only: every request is a `gh` GET, one at a time.
"""

import argparse
import json
import re
import subprocess
import sys
from collections import defaultdict
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ANSI = re.compile(r"\x1b\[[0-9;]*m")


@dataclass(frozen=True)
class Suite:
    """How one binding's test failures look in CI."""

    job: re.Pattern  # matches the names of the jobs that run the suite
    failure: re.Pattern  # matches one failure in a log; group 1 is the test file


SUITES = {
    "julia": Suite(
        job=re.compile(r"^julia-tests\b"),
        failure=re.compile(
            r"(?:Test Failed at|Error During Test at|in expression starting at)"
            r" \S*/EarthSciAST\.jl/test/([\w/]+_test\.jl)"
        ),
    ),
}


def gh(*args):
    """Run one `gh` command in the repository; its output, or None if it failed."""
    done = subprocess.run(["gh", *args], cwd=ROOT, capture_output=True)
    if done.returncode != 0:
        print(done.stderr.decode(errors="replace").strip(), file=sys.stderr)
        return None
    return done.stdout.decode(errors="replace")


def recent_runs(workflow, count):
    fields = "databaseId,conclusion,createdAt,headBranch"
    listing = gh("run", "list", "--workflow", workflow, "--limit", str(count), "--json", fields)
    if listing is None:
        sys.exit("could not list the workflow's runs")
    return json.loads(listing)


def failed_jobs(run_id, suite):
    query = '.jobs[] | select(.conclusion == "failure") | [.id, .name] | @tsv'
    listing = gh(
        "api", f"repos/{{owner}}/{{repo}}/actions/runs/{run_id}/jobs?per_page=100", "--jq", query
    )
    if listing is None:
        sys.exit(f"could not list jobs for run {run_id}")
    jobs = (line.split("\t") for line in listing.splitlines())
    return [(job_id, name) for job_id, name in jobs if suite.job.search(name)]


def failed_files(job_id, suite):
    """The test files a job's log names in a failure, or None without a log."""
    log = gh("api", f"repos/{{owner}}/{{repo}}/actions/jobs/{job_id}/logs")
    return None if log is None else set(suite.failure.findall(ANSI.sub("", log)))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--suite", choices=sorted(SUITES), default="julia")
    parser.add_argument("--runs", type=int, default=500, help="runs to look at (default 500)")
    parser.add_argument("--workflow", default="conformance-testing.yml")
    args = parser.parse_args()
    suite = SUITES[args.suite]

    runs = recent_runs(args.workflow, args.runs)
    branches, failing_runs, last = defaultdict(set), defaultdict(set), {}
    jobs = no_log = no_file = 0
    for run in runs:
        if run["conclusion"] != "failure":
            continue
        for job_id, _ in failed_jobs(run["databaseId"], suite):
            jobs += 1
            files = failed_files(job_id, suite)
            if files is None:
                no_log += 1
                continue
            no_file += not files
            for file in files:
                branches[file].add(run["headBranch"])
                failing_runs[file].add(run["databaseId"])
                last[file] = max(last.get(file, ""), run["createdAt"][:10])

    if runs:
        dates = sorted(run["createdAt"][:10] for run in runs)
        print(f"{len(runs)} runs of {args.workflow}, {dates[0]} to {dates[-1]}")
    print(
        f"{jobs} failed {args.suite} jobs: {no_log} without a log, "
        f"{no_file} whose log names no test file"
    )
    if not branches:
        return
    width = max(map(len, branches))
    print(f"\n{'test file':<{width}}  branches  runs  last failed")
    for file in sorted(branches, key=lambda f: (-len(branches[f]), -len(failing_runs[f]), f)):
        print(
            f"{file:<{width}}  {len(branches[file]):>8}  {len(failing_runs[file]):>4}  {last[file]}"
        )


if __name__ == "__main__":
    main()
