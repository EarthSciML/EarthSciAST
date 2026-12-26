#!/usr/bin/env python3
"""Report how a branch changes the public API, and refuse unannounced breaks.

    python3 scripts/check-api-surface.py --base origin/main

Builds the manifest (`scripts/gen-api-surface.py`) for the base commit and for the
working tree, and prints the names each binding adds, removes or changes. It
fails when a `stable` name is removed, changes kind, or leaves the `stable` tier
(API_SPEC.md §10), unless the lines the branch adds to MIGRATION.md name it
in any binding's spelling.

Each revision supplies its own generator so changes to tier and alias rules
are included in the comparison.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import re
import subprocess
import sys
import tempfile

_spec = importlib.util.spec_from_file_location(
    "gen_api_surface",
    os.path.join(os.path.dirname(os.path.abspath(__file__)), "gen-api-surface.py"),
)
gen = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(gen)

ROOT = gen.ROOT

# The generator and its inputs.
SOURCES = (
    "scripts/gen-api-surface.py",
    "scripts/extract-api-surface.py",
    "pkg/EarthSciAST.jl/src/EarthSciAST.jl",
    "pkg/earthsci-ast-ts/src/index.ts",
    "pkg/earthsci-ast-py/src/earthsci_ast/__init__.py",
    "pkg/earthsci-ast-rs/src/lib.rs",
    "pkg/earthsci-ast-go/pkg/esm",
)


def git(*args: str) -> bytes:
    return subprocess.run(["git", "-C", ROOT, *args], check=True, stdout=subprocess.PIPE).stdout


def manifest_at(commit: str) -> dict:
    # Earlier releases committed the manifest and inferred Python kinds by
    # importing the installed package, which a source archive cannot reproduce.
    if git("ls-tree", "--name-only", commit, "--", "api-surface.json"):
        return json.loads(git("show", f"{commit}:api-surface.json"))
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run(["tar", "-x", "-C", tmp], input=git("archive", commit, *SOURCES), check=True)
        return json.loads(
            subprocess.check_output(
                [sys.executable, "scripts/gen-api-surface.py", "--stdout"], cwd=tmp
            )
        )


def names(manifest: dict) -> dict[tuple[str, str], tuple[str, str]]:
    """(binding, spelling) -> (kind, tier). Wildcard re-exports and Rust's public
    modules are part of the surface too, as `extension` entries."""
    out = {}
    for sym in manifest["symbols"]:
        for binding, spelling in sym["bindings"].items():
            for name in [spelling] if isinstance(spelling, str) else spelling:
                out[binding, name] = (sym["kind"], sym["tier"])
    profiles = manifest["binding_profiles"]
    for barrel in profiles["typescript"]["star_reexports"]:
        out["typescript", f"* from {barrel}"] = ("wildcard", "extension")
    for module in profiles["rust"]["public_modules"]:
        out["rust", f"mod {module}"] = ("module", "extension")
    return out


def compare(old: dict, new: dict) -> tuple[list[str], list[tuple[str, str]]]:
    """The report's lines, and the (name, line) of each break of a stable name."""
    lines, breaks = [], []
    for key in sorted(old.keys() | new.keys()):
        before, after = old.get(key), new.get(key)
        if before == after:
            continue
        binding, name = key
        if before is None:
            line = f"added {binding} `{name}` ({after[1]} {after[0]})"
        elif after is None:
            line = f"removed {binding} `{name}` ({before[1]} {before[0]})"
        else:
            line = f"changed {binding} `{name}`: {before[1]} {before[0]} -> {after[1]} {after[0]}"
        lines.append(line)
        if before and before[1] == "stable":
            breaks.append((name, line))
    return lines, breaks


def all_spellings(manifest: dict) -> dict[str, set[str]]:
    """Each spelling -> every binding's spelling of the same stable symbol, so that
    one mention in MIGRATION.md covers a symbol all bindings drop together."""
    out: dict[str, set[str]] = {}
    for sym in manifest["symbols"]:
        if sym["tier"] != "stable":
            continue
        group = {
            name
            for spelling in sym["bindings"].values()
            for name in ([spelling] if isinstance(spelling, str) else spelling)
        }
        for name in group:
            out.setdefault(name, set()).update(group)
    return out


def announced(name: str, text: str) -> bool:
    """Whether `text` contains `name` as a whole identifier."""
    return re.search(rf"(?<![A-Za-z0-9_]){re.escape(name)}(?![A-Za-z0-9_!])", text) is not None


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--base", required=True, help="the commit or branch to compare with")
    args = ap.parse_args()

    base = git("merge-base", args.base, "HEAD").decode().strip()
    old = manifest_at(base)
    lines, breaks = compare(names(old), names(gen.build()))
    spellings = all_spellings(old)
    diff = git("diff", "--unified=0", base, "--", "MIGRATION.md").decode()
    added = "\n".join(
        line[1:] for line in diff.splitlines() if line.startswith("+") and line[:4] != "+++ "
    )
    unannounced = [
        line for name, line in breaks if not any(announced(n, added) for n in spellings[name])
    ]

    report = ["### Public API changes", ""]
    report += [f"- {line}" for line in lines] or ["None."]
    if unannounced:
        report += ["", "### Breaking changes MIGRATION.md does not mention", ""]
        report += [f"- {line}" for line in unannounced]
        report += [
            "",
            "A `stable` name breaks only at a major version (API_SPEC.md §10). Keep the old "
            "name as a deprecated alias, or say in MIGRATION.md what replaces it.",
        ]
    text = "\n".join(report) + "\n"
    sys.stdout.write(text)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
            summary.write(text)
    return 1 if unannounced else 0


if __name__ == "__main__":
    raise SystemExit(main())
