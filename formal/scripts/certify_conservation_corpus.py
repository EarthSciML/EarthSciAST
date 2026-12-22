#!/usr/bin/env python3
"""Certify the conservation laws of every reaction system in a model corpus.

Runs `esm-lean certify conservation <file> <component>` for each reaction
system of each `.esm` file under the corpus root (EarthSciModels in CI): every
top-level reaction system, and every reaction system mounted below a component
at any depth, inline or by a local `ref`, certified by its dotted component
path. It reports, per system, its species count, reaction count and the number
of independent conserved linear combinations the kernel certified.

Every failure to certify is a failure of the run unless the ledger
(`conservation_ledger.json` beside this script) lists it with its reason:

- a system the command refuses, keyed `<path>#<component>`;
- a file that cannot be read as JSON, or whose `reaction_systems` is not an
  object, or that mounts a component this script cannot inspect (a `ref` that
  is a URL, missing or unreadable), keyed `<path>`.

A ledger reason must equal the reason line of the refusal it excuses (its last
non-empty line, with the corpus root taken off every path), so a system refused
for a new reason fails too; an empty reason fails. Every entry of a
`reaction_systems` map is a system to certify, whatever it holds. A listed system that now certifies, or no longer
exists, also fails, so the ledger stays exact. Nothing is written into the
corpus.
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


def read_json(path):
    try:
        return json.loads(path.read_text(encoding="utf-8")), None
    except (OSError, ValueError) as error:
        return None, f"cannot be read as JSON: {error}"


def counts(system):
    species = system.get("species")
    reactions = system.get("reactions")
    return (
        len(species) if isinstance(species, dict) else None,
        len(reactions) if isinstance(reactions, list) else None,
    )


def is_reaction_system(component):
    """Whether an inline subsystem, which carries no section, is a reaction system."""
    return isinstance(component, dict) and ("species" in component or "reactions" in component)


SECTIONS = {"model": "models", "reaction_system": "reaction_systems"}


def mounted(path, edge):
    """(file, component, is a reaction system) a `ref` subsystem mounts, or
    (None, problem). A selector (`model` or `reaction_system`) names the
    component; a selector naming a component the file lacks is a problem, never
    a reason to try the other section."""
    ref = edge.get("ref")
    if not isinstance(ref, str) or "://" in ref:
        return None, f"mounts {ref!r}, which is not a local file"
    target = (path.parent / ref).resolve()
    document, problem = read_json(target)
    if problem:
        return None, f"mounts {ref}, which {problem}"
    if not isinstance(document, dict):
        return None, f"mounts {ref}, which is not a JSON object"
    sections = {kind: document.get(section) for kind, section in SECTIONS.items()}
    sections = {kind: entries for kind, entries in sections.items() if isinstance(entries, dict)}
    for kind in SECTIONS:
        selector = edge.get(kind)
        if isinstance(selector, str):
            entries = sections.get(kind, {})
            if selector not in entries:
                return None, f"mounts {ref}, which has no {kind} {selector!r}"
            return (target, entries[selector], kind == "reaction_system"), None
    candidates = [
        (component, kind == "reaction_system")
        for kind, entries in sections.items()
        for component in entries.values()
    ]
    if len(candidates) != 1:
        return None, f"mounts {ref}, which does not hold exactly one component"
    return (target, *candidates[0]), None


def components(path, document):
    """(component path, component, is a reaction system) for every component,
    and the problems. Every entry of a `reaction_systems` map, and every
    component mounted from one, is a reaction system whatever it holds."""
    found, problems = [], []

    def walk(prefix, component, where, mounting):
        children = component.get("subsystems")
        if children is None:
            return
        if not isinstance(children, dict):
            problems.append(f"{prefix}.subsystems is not an object")
            return
        for key, child in children.items():
            name = f"{prefix}.{key}"
            here = where
            reaction = is_reaction_system(child)
            if isinstance(child, dict) and "ref" in child:
                target, problem = mounted(where, child)
                if problem:
                    problems.append(f"{name} {problem}")
                    continue
                here, child, reaction = target
                if here in mounting:
                    problems.append(f"{name} mounts {here.name} inside itself")
                    continue
            if not isinstance(child, dict):
                problems.append(f"{name} is not an object")
                continue
            found.append((name, child, reaction))
            walk(name, child, here, mounting | {here})

    for section in ("models", "reaction_systems"):
        entries = document.get(section)
        if entries is None:
            continue
        if not isinstance(entries, dict):
            problems.append(f"{section} is not an object")
            continue
        for key, component in entries.items():
            here = path.resolve()
            reaction = section == "reaction_systems"
            if isinstance(component, dict) and "ref" in component:
                target, problem = mounted(path, component)
                if problem:
                    problems.append(f"{key} {problem}")
                    continue
                here, component, reaction = target
            if not isinstance(component, dict):
                problems.append(f"{section}.{key} is not an object")
                continue
            found.append((key, component, reaction))
            walk(key, component, here, {path.resolve(), here})
    return found, problems


def reaction_systems(root):
    """(key, component, species, reactions) to certify, and (key, problem) failures."""
    systems, problems = [], []
    for path in sorted(root.rglob("*.esm")):
        relative = path.relative_to(root)
        if any(part.startswith(".") for part in relative.parts) or path.is_dir():
            continue
        relative = relative.as_posix()
        document, problem = read_json(path)
        if problem:
            problems.append((relative, problem))
            continue
        if not isinstance(document, dict):
            problems.append((relative, "is not a JSON object"))
            continue
        found, file_problems = components(path, document)
        problems.extend((relative, problem) for problem in file_problems)
        for name, component, reaction in found:
            if reaction:
                systems.append((relative, name, *counts(component)))
    return systems, problems


def reason_line(root, error):
    """The line of a refusal a ledger reason must equal: its last non-empty
    line, with the corpus root taken off every path and `/` as separator."""
    error = error.replace(f"{root}{os.sep}", "").replace(os.sep, "/")
    lines = [line.strip() for line in error.splitlines() if line.strip()]
    return lines[-1] if lines else ""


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
    for key, reason in ledger.items():
        if not isinstance(reason, str) or not reason.strip():
            failures.append(f"{key}: the ledger gives no reason; write the refusal's reason line")

    def excused(key, error):
        reason = ledger.get(key)
        line = reason_line(root, error)
        if reason is None:
            failures.append(f"{key}: not certified and not in the ledger: {line}")
        elif isinstance(reason, str) and reason.strip() and reason.strip() != line:
            failures.append(f"{key}: refusal changed: the ledger says {reason!r}, but now: {line!r}")

    systems, problems = reaction_systems(root)
    for relative, problem in problems:
        seen.add(relative)
        print(f"{relative}: {problem}")
        excused(relative, problem)
    for relative, component, species, reactions in systems:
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
            excused(key, error)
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
            f"refused ({entry['refused'].splitlines()[-1] if entry['refused'] else 'no message'})"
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
