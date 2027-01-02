#!/usr/bin/env python3
"""Seeded comparison of what each participant makes of a document.

`scalar.py` compares numbers on valid documents. This driver also draws invalid
and unusual ones (`outcome_cases.py`) and compares whether each participant
accepts a document, the errors it reports, the form it saves, the values of the
inline tests, and whether it answers in time.

Any difference fails the run. `known_disagreements.json` lists those already
found, each with a document that shows it, so that the report tells them from new
ones. The generator never avoids a known difference.
"""

from __future__ import annotations

import argparse
import json
import re
import selectors
import shlex
import subprocess
import sys
import tempfile
import time
from collections import Counter
from collections.abc import Iterable
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

from hypothesis import HealthCheck, Phase, given, seed, settings
from outcome_cases import FAMILIES, MODEL
from scalar import agree

ROOT = Path(__file__).resolve().parents[2]
WARMUP_DOCUMENT = Path(__file__).with_name("warmup.esm")
KNOWN = Path(__file__).with_name("known_disagreements.json")
WARMUP = 300.0
SHRUNK = 3
STAGES = ("load", "validate", "flatten")
CODE = re.compile(r"\b(?:E_[A-Z0-9_]+|[a-z][a-z0-9]*(?:_[a-z0-9]+)+)\b")


def registered_codes() -> frozenset[str]:
    """The error codes of the shared registry, which every binding mirrors."""
    registry = ROOT / "pkg/EarthSciAST.jl/src/error_codes.jl"
    return frozenset(re.findall(r'^ +[A-Z0-9_]+ = "(\w+)"', registry.read_text("utf-8"), re.M))


CODES = registered_codes()
# Codes with which Lean says that it does not model a document, as opposed to
# refusing it, and errors that `esm-lean` does not look for: units are checked
# by the `unit_registry` tier.
UNMODELLED = {"unsupported_construct"}
LEAN_OMITS = {"unit_inconsistency"}


def code_of(message: str) -> str:
    """The first error code a message names, or `uncoded`."""
    words = CODE.findall(message)
    return next((w for w in words if w in CODES or w.startswith("E_")), "uncoded")


class Adapter:
    """A participant that answers one JSON line with another, restarted when it stops."""

    def __init__(self, command: list[str], timeout: float, warmup: dict):
        self.command, self.timeout, self.warmup = command, timeout, warmup
        self.process: subprocess.Popen | None = None

    def close(self) -> None:
        if self.process is not None:
            self.process.kill()
            self.process.communicate()
            self.process = None

    def ask(self, request: dict) -> dict:
        if self.process is None:
            self.process = subprocess.Popen(
                self.command, stdin=subprocess.PIPE, stdout=subprocess.PIPE
            )
            # A participant that compiles on first use would exceed the limit.
            if "findings" not in self.exchange(self.warmup, WARMUP):
                raise RuntimeError(f"{self.command[0]} did not answer the warm-up document")
        return self.exchange(request, self.timeout)

    def exchange(self, request: dict, timeout: float) -> dict:
        process = self.process
        assert process is not None and process.stdin is not None and process.stdout is not None
        process.stdin.write((json.dumps(request) + "\n").encode())
        process.stdin.flush()
        deadline = time.monotonic() + timeout
        reply = b""
        with selectors.DefaultSelector() as selector:
            selector.register(process.stdout, selectors.EVENT_READ)
            while not reply.endswith(b"\n"):
                if not selector.select(max(0.0, deadline - time.monotonic())):
                    self.close()
                    return {"slow": True}
                chunk = process.stdout.read1(1 << 20)
                if not chunk:
                    self.close()
                    return {"crashed": True}
                reply += chunk
        return json.loads(reply)


class Lean:
    """`esm-lean`, whose commands each take one document."""

    def __init__(self, binary: Path, timeout: float):
        self.binary, self.timeout = binary, timeout

    def close(self) -> None:
        pass

    def run(self, *args: str, text: str = "") -> tuple[int, str, str]:
        done = subprocess.run(
            [self.binary, *args], input=text, capture_output=True, text=True, timeout=self.timeout
        )
        return done.returncode, done.stdout, done.stderr

    def ask(self, request: dict) -> dict:
        answer: dict[str, Any] = {}
        try:
            status, _, errors = self.run("flatten", request["path"])
            if status:
                answer["flatten_error"] = errors.strip() or f"exit {status}"
            if request["evaluate"]:
                keys = [{"test_id": t, "assertion_idx": i} for t, i in request["assertions"]]
                status, output, errors = self.run(
                    "static-assertions", request["path"], request["model"], text=json.dumps(keys)
                )
                if status:
                    answer["evaluate_error"] = errors.strip() or f"exit {status}"
                else:
                    names = [f"{t}/{i}" for t, i in request["assertions"]]
                    answer["values"] = {
                        n: {"bits": b} for n, b in zip(names, json.loads(output), strict=True)
                    }
        except subprocess.TimeoutExpired:
            return {"slow": True}
        return answer


def numbers(value: Any) -> Any:
    """Integral floats as integers, which is how the canonical form writes them."""
    if isinstance(value, dict):
        return {k: numbers(v) for k, v in value.items()}
    if isinstance(value, list):
        return [numbers(v) for v in value]
    return int(value) if isinstance(value, float) and value.is_integer() else value


def refusal(answer: dict) -> tuple[str, ...]:
    """The distinct codes with which a participant refuses a document, in order."""
    codes = {f["code"] for f in answer.get("findings") or ()}
    codes |= {code_of(answer[f"{s}_error"]) for s in STAGES if f"{s}_error" in answer}
    return tuple(sorted(codes - {"uncoded"})) or (("uncoded",) if codes else ())


def evaluation_error(answer: dict) -> str | None:
    """Why a participant gives no value for some assertion, if so."""
    return answer.get("evaluate_error") or next(
        (v["error"] for v in (answer.get("values") or {}).values() if "error" in v), None
    )


def reference(views: dict[str, Any]) -> Any:
    """The view to hold the others to: Lean's, or else the most common one."""
    if "lean" in views:
        return views["lean"]
    shared = Counter(json.dumps(v, sort_keys=True) for v in views.values())
    return json.loads(shared.most_common(1)[0][0])


def differences(
    answers: dict[str, dict], verdict: tuple[bool, str] | None = None
) -> dict[str, str]:
    """What the participants disagree about, with each other or with `verdict`.

    The keys are signatures `kind:participant[:codes]`, one for each participant
    that departs from the rest. The values explain them.
    """
    found: dict[str, str] = {}

    def report(kind: str, name: str, codes: Iterable[str] = (), *, detail: str) -> None:
        found[":".join([kind, name, *filter(None, ["+".join(sorted(codes))])])] = detail[:1000]

    for name, answer in answers.items():
        if answer.get("crashed"):
            report("crashed", name, detail="the process died")
        elif answer.get("slow"):
            report("slow", name, detail="no answer in time")
    answers = {n: a for n, a in answers.items() if not (a.get("slow") or a.get("crashed"))}
    bindings = {n: a for n, a in answers.items() if n != "lean"}
    codes = {n: refusal(a) for n, a in answers.items()}

    if "lean" in answers:
        late = evaluation_error(answers["lean"])
        refused = any(codes[n] for n in bindings)
        if not codes["lean"] and late and (refused or code_of(late) in UNMODELLED | {"uncoded"}):
            # Lean judges the contents of an array equation when it evaluates it.
            codes["lean"] = (code_of(late),)
        if set(codes["lean"]) & (UNMODELLED | {"uncoded"}):
            # The Lean model does not cover the document, so it has no verdict on it.
            report("unmodelled", "lean", detail=answers["lean"].get("flatten_error") or late)
            del codes["lean"], answers["lean"]
        elif not codes["lean"] and {c for n in bindings for c in codes[n]} & LEAN_OMITS:
            del codes["lean"]

    shown = ", ".join(f"{n}={'+'.join(c) or 'accepted'}" for n, c in sorted(codes.items()))
    if verdict:
        valid, rule = verdict
        for name, refusals in codes.items():
            if bool(refusals) == valid:
                kind = "refuses-valid" if valid else "accepts-invalid"
                report(f"{kind}-{rule}", name, refusals, detail=shown)
    split = len({bool(c) for c in codes.values()}) > 1
    if split and not verdict:
        refuses = reference({n: bool(c) for n, c in codes.items()})
        usual = reference({n: c for n, c in codes.items() if c})
        for name, refusals in codes.items():
            if bool(refusals) != refuses:
                report("accepts" if refuses else "refuses", name, refusals or usual, detail=shown)
    elif not split and any(codes.values()):
        # Lean stops at the first error, so it may report fewer than the bindings.
        usual = set(reference({n: codes[n] for n in bindings})) if bindings else set()
        for name, refusals in codes.items():
            departs = set(refusals) - usual if name == "lean" else set(refusals) ^ usual
            if departs:
                report("codes", name, departs, detail=shown)

    listed = {n: a["findings"] for n, a in bindings.items() if "findings" in a}
    for name, findings in listed.items():
        counts = Counter((f["code"], f["path"]) for f in findings)
        repeated = {c for (c, _), count in counts.items() if count > 1}
        if repeated:
            report("repeats", name, repeated, detail=str(sorted(counts.items())))
    if not split and listed:
        named = {
            n: sorted({(f["code"], f["path"], str(f["details"].get("variable"))) for f in findings})
            for n, findings in listed.items()
        }
        usual = {tuple(entry) for entry in reference(named)}
        for name, entries in named.items():
            departs = set(entries) ^ usual
            if departs:
                report("details", name, {c for c, _, _ in departs}, detail=json.dumps(named))
    if any(codes.values()):
        return found

    saved = {n: numbers(a["saved"]) for n, a in bindings.items() if a.get("saved") is not None}
    usual = reference(saved) if saved else None
    for name, answer in bindings.items():
        if "save_error" in answer:
            report("unsaved", name, detail=answer["save_error"])
        elif name in saved and saved[name] != usual:
            report("saved", name, detail="the saved document differs")

    evaluated = {n: a for n, a in answers.items() if "values" in a or "evaluate_error" in a}
    errors = {n: e for n, a in evaluated.items() if (e := evaluation_error(a)) is not None}
    values = {n: a["values"] for n, a in evaluated.items() if n not in errors}
    # Evaluators may all refuse what the other stages let pass, with one code.
    reasons = {code_of(message) for message in errors.values()}
    if values or len(reasons) > 1 or not reasons <= CODES:
        for name, message in errors.items():
            report("unevaluated", name, [code_of(message)], detail=message)
    if values:
        usual = reference(values)
        for name, results in values.items():
            if any(not agree(int(usual[k]["bits"]), int(results[k]["bits"])) for k in usual):
                report("values", name, detail=json.dumps(values))
    return found


class Participants:
    def __init__(self, commands: dict[str, list[str]], lean: Path, timeout: float):
        warmup = {"path": str(WARMUP_DOCUMENT), "model": MODEL, "evaluate": True}
        self.adapters: dict[str, Adapter | Lean] = {"lean": Lean(lean, timeout)}
        self.adapters |= {n: Adapter(c, timeout, warmup) for n, c in commands.items()}
        self.pool = ThreadPoolExecutor(len(self.adapters))

    def __enter__(self) -> Participants:
        return self

    def __exit__(self, *_: object) -> None:
        for adapter in self.adapters.values():
            adapter.close()
        self.pool.shutdown()

    def ask(self, files: dict[str, dict]) -> dict[str, dict]:
        with tempfile.TemporaryDirectory() as directory:
            for name, content in files.items():
                (Path(directory) / name).write_text(json.dumps(content), encoding="utf-8")
            tests = files["main.esm"]["models"][MODEL].get("tests", ())
            assertions = [(t["id"], i) for t in tests for i, _ in enumerate(t["assertions"], 1)]
            request = {
                "path": str(Path(directory) / "main.esm"),
                "model": MODEL,
                "evaluate": bool(assertions),
                "assertions": assertions,
            }
            replies = {n: self.pool.submit(a.ask, request) for n, a in self.adapters.items()}
            return {name: reply.result() for name, reply in replies.items()}


class New(Exception):
    pass


def sweep(
    participants: Participants, known: dict[str, str], args: argparse.Namespace
) -> dict[str, dict]:
    """Draw `args.cases` documents, split over the families, and return the new differences."""
    new: dict[str, dict] = {}
    seen: Counter[str] = Counter()
    for index, (name, family) in enumerate(FAMILIES.items()):
        if args.family and name not in args.family:
            continue
        drawn = args.cases // len(FAMILIES) + (index < args.cases % len(FAMILIES))
        outcomes: Counter[str] = Counter()
        answers: dict[str, dict[str, str]] = {}

        def check(case: dict, target: str | None) -> None:
            text = json.dumps(case, sort_keys=True)
            if text not in answers:
                answers[text] = differences(participants.ask(case["files"]), case["verdict"])
            found = {f"{name}/{key}": detail for key, detail in answers[text].items()}
            if target is not None:
                if target in found:
                    new[target] = {"detail": found[target], **case}
                    raise New(target)
                return
            outcomes["differing" if found else "agreed"] += 1
            for key, detail in found.items():
                if key in known:
                    seen[key] += 1
                elif key not in new or len(text) < len(json.dumps(new[key])):
                    new[key] = {"detail": detail, **case}

        def explore(target: str | None) -> None:
            phases = (Phase.generate, Phase.shrink) if target else (Phase.generate,)
            configured = settings(
                max_examples=drawn,
                deadline=None,
                database=None,
                phases=phases,
                suppress_health_check=list(HealthCheck),
            )
            test = configured(given(family())(lambda case: check(case, target)))
            try:
                seed(args.seed)(test)()
            except New:
                pass

        if drawn:
            start = time.monotonic()
            explore(None)
            print(
                f"{name}: {sum(outcomes.values())} documents, {outcomes['differing']} with a "
                f"difference, {time.monotonic() - start:.0f} s",
                flush=True,
            )
            if args.shrink:
                # Each takes many documents. The rest keep the shortest one drawn.
                for key in [k for k in new if k.startswith(f"{name}/")][:SHRUNK]:
                    explore(key)
    for key, count in sorted(seen.items()):
        print(f"known: {key} ({count}): {known[key]}")
    return new


def replay(participants: Participants, entries: list[dict]) -> list[tuple[dict, list[str]]]:
    """Each entry with the signatures that its document no longer shows."""
    stale = []
    for entry in entries:
        found = differences(participants.ask(entry["files"]), entry["verdict"])
        gone = [s for s in entry["signatures"] if s.partition("/")[2] not in found]
        if gone:
            stale.append((entry, gone))
    return stale


def record(participants: Participants, entries: list[dict], new: dict[str, dict]) -> list[dict]:
    """`entries` with the new differences added, in as few documents as cover them."""
    shows = []
    for case in {json.dumps({k: e[k] for k in ("files", "verdict")}) for e in new.values()}:
        files, verdict = (content := json.loads(case))["files"], content["verdict"]
        found = differences(participants.ask(files), verdict).keys()
        shows.append((content, {s for s in new if s.partition("/")[2] in found}))
    # A document stands for the differences of its own family only.
    uncovered = set(new)
    while uncovered:
        content, covered = max(
            (
                (content, {s for s in shown & uncovered if s.partition("/")[0] == family})
                for content, shown in shows
                for family in {s.partition("/")[0] for s in shown & uncovered}
            ),
            key=lambda pair: (len(pair[1]), -len(json.dumps(pair[0]))),
        )
        signatures = sorted(covered)
        summary = new[signatures[0]]["detail"]
        entries = [*entries, {"summary": summary, "signatures": signatures, **content}]
        uncovered -= covered
    return sorted(entries, key=lambda e: e["signatures"])


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lean", type=Path, default=ROOT / "formal/.lake/build/bin/esm-lean")
    parser.add_argument("--adapter", action="append", default=[], metavar="NAME=COMMAND")
    parser.add_argument("--seed", type=int, default=20261026)
    parser.add_argument("--cases", type=int, default=300)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--family", action="append", choices=FAMILIES)
    parser.add_argument("--no-replay", dest="replay", action="store_false")
    parser.add_argument("--no-shrink", dest="shrink", action="store_false")
    parser.add_argument("--record", action="store_true", help="list the new differences as known")
    parser.add_argument("--report", type=Path, default=ROOT / "conformance-results/outcomes.json")
    args = parser.parse_args()
    commands = {"python": [sys.executable, str(Path(__file__).with_name("outcome_python.py"))]}
    for spec in args.adapter:
        name, _, command = spec.partition("=")
        commands[name] = shlex.split(command)
    entries = json.loads(KNOWN.read_text("utf-8"))
    known = {s: entry["summary"] for entry in entries for s in entry["signatures"]}
    with Participants(commands, args.lean.resolve(), args.timeout) as participants:
        stale = replay(participants, entries) if args.replay else []
        new = sweep(participants, known, args)
        if args.record:
            for entry, gone in stale:
                entry["signatures"] = [s for s in entry["signatures"] if s not in gone]
            entries = record(participants, [e for e in entries if e["signatures"]], new)
            KNOWN.write_text(json.dumps(entries, indent=1) + "\n", encoding="utf-8")
    for _, gone in stale:
        for key in gone:
            print(f"FIXED: {key} no longer occurs; remove it from {KNOWN.name}")
    for key, entry in sorted(new.items()):
        print(f"NEW: {key}: {entry['detail'][:400]}")
    unfixed = sorted({entry["summary"] for entry in entries})
    print(f"{len(new)} new differences, {len(stale)} fixed, {len(unfixed)} known problems left")
    args.report.parent.mkdir(parents=True, exist_ok=True)
    report = {"new": new, "fixed": [s for _, gone in stale for s in gone], "known": unfixed}
    args.report.write_text(json.dumps(report, indent=1) + "\n", encoding="utf-8")
    if args.record:
        return 0
    return 1 if new or stale or unfixed else 0


if __name__ == "__main__":
    sys.exit(main())
