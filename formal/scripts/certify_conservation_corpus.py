#!/usr/bin/env python3
"""Certify the conservation laws of every reaction system in a model corpus.

Runs `esm-lean certify conservation <file> <component>` for each top-level
reaction system of each `.esm` file under the corpus root (EarthSciModels in
CI) and reports, per system, its species count, reaction count and the number
of independent conserved linear combinations the kernel certified.

A system the command refuses must be listed in the ledger
(`conservation_ledger.json` beside this script) with the reason it is refused;
an unlisted or changed refusal fails, and so does a listed system that now
certifies or no longer exists. Discovery errors also fail the check.
Nothing is written into the corpus.
"""

import argparse
import json
import os
import subprocess
import sys
import time
from pathlib import Path

FORMAL = Path(__file__).resolve().parents[1]
ADAPTER = FORMAL / ".lake" / "build" / "bin" / "esm-lean"
LEDGER = Path(__file__).resolve().with_name("conservation_ledger.json")


def reaction_systems(root, failures):
    """(relative path, component, species count, reaction count) in path order."""
    for path in sorted(root.rglob("*.esm")):
        relative = path.relative_to(root)
        if any(part.startswith(".") for part in relative.parts):
            continue
        try:
            if path.is_dir():
                continue
            document = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as error:
            failures.append(f"{relative}: cannot discover reaction systems: {error}")
            continue
        systems = document.get("reaction_systems") if isinstance(document, dict) else None
        if not isinstance(systems, dict):
            continue
        for name, system in systems.items():
            system = system if isinstance(system, dict) else {}
            species = system.get("species")
            reactions = system.get("reactions")
            yield (
                relative.as_posix(),
                name,
                len(species) if isinstance(species, dict) else None,
                len(reactions) if isinstance(reactions, list) else None,
            )


def certify(adapter, root, relative, component):
    env = {key: val for key, val in os.environ.items() if key not in {"LEAN_PATH", "LEAN_SYSROOT"}}
    started = time.monotonic()
    proc = subprocess.run(
        [str(adapter), "certify", "conservation", relative, component],
        cwd=root,
        env=env,
        text=True,
        capture_output=True,
    )
    seconds = time.monotonic() - started
    if proc.returncode != 0:
        reason = proc.stderr.strip().removeprefix(f"{relative}: ")
        reason = reason.replace(f"{root}{os.sep}", "")
        return None, reason or f"adapter exited with status {proc.returncode}", seconds
    return json.loads(proc.stdout), None, seconds


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("corpus", type=Path, help="corpus root, e.g. an EarthSciModels checkout")
    parser.add_argument("--adapter", type=Path, default=ADAPTER)
    parser.add_argument("--ledger", type=Path, default=LEDGER)
    parser.add_argument("--report", type=Path, help="write the per-system results as JSON")
    args = parser.parse_args()

    root = args.corpus.resolve()
    ledger = json.loads(args.ledger.read_text(encoding="utf-8")).get("refused", {})
    results = []
    failures = []
    seen = set()
    for relative, component, species, reactions in reaction_systems(root, failures):
        key = f"{relative}#{component}"
        seen.add(key)
        result, error, seconds = certify(args.adapter, root, relative, component)
        entry = {
            "system": key,
            "species": species,
            "reactions": reactions,
            "seconds": round(seconds, 1),
        }
        if result is None:
            entry["refused"] = error
            if key not in ledger:
                failures.append(f"{key}: refused and not in the ledger: {error}")
            elif ledger[key] != error:
                failures.append(f"{key}: refusal changed: expected {ledger[key]!r}, got {error!r}")
        else:
            entry["species"] = len(result["species"])
            entry["reactions"] = result["reaction_count"]
            entry["conserved"] = len(result["basis"])
            if species is not None and len(result["species"]) != species:
                failures.append(
                    f"{key}: certificate lists {len(result['species'])} species, document {species}"
                )
            if key in ledger:
                failures.append(f"{key}: certifies now; remove its ledger entry")
        results.append(entry)
        status = (
            f"refused ({entry['refused'].splitlines()[-1]})"
            if "refused" in entry
            else (f"{entry['conserved']} conserved combinations")
        )
        print(
            f"{key}: {entry['species']} species, {entry['reactions']} reactions: "
            f"{status} [{seconds:.1f} s]"
        )
    for key in sorted(set(ledger) - seen):
        failures.append(f"{key}: in the ledger but not in the corpus; remove its entry")
    if args.report:
        args.report.write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
    if not results:
        failures.append(f"no reaction systems found under {root}")
    certified = sum(1 for entry in results if "conserved" in entry)
    print(f"{certified} of {len(results)} reaction systems certified")
    for failure in failures:
        print(f"FAIL {failure}", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
