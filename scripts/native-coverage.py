#!/usr/bin/env python3
"""Native coverage ledger (the `native_coverage` tier).

A census builds every document of the corpus — every ``.esm`` under ``tests/``
plus every ``.esm`` in a checkout of EarthSciML/EarthSciModels — through
``esm_problem`` twice per binding, once under ``native`` and once under
``interpreter``. A document the interpreter builds and native does not is a
NATIVE COVERAGE GAP. Each binding's gaps are listed, with the refusal's code,
rule and reason, in a committed ledger
(``tests/conformance/native_coverage/<binding>.json``), and the list may only
shrink. Native is required for every document the interpreter builds
(API_SPEC §5.8), so an entry may carry only an out-of-scope code
(``unsupported_construct`` or ``unlowered_operator``) and both ledgers are
empty.

The check compares a fresh census against the ledger:

  * a ledger entry whose code is not out-of-scope is RED — the ledger excuses
    nothing in scope;
  * a gap the ledger does not name is RED — native lost coverage;
  * a ledger entry native now builds is RED, with "remove this entry" — a stale
    entry would let the same document regress again unnoticed;
  * a ledger entry that is no longer a gap for another reason (the interpreter
    stopped building it too, the document left the corpus or became an invalid
    fixture) is RED the same way, since the ledger lists gaps and nothing else;
  * a ledger entry whose refusal CODE drifted is RED — the refusal the ledger
    excuses is not the one native now raises;
  * a census that has no record for some corpus document is RED — a document
    the census lost is not a document native builds.

Excluded from the gap list: documents
under an ``invalid/`` directory (they are meant to fail, and a refusal there is
not coverage), and library fragments (template or coupling libraries, which are
not runnable documents).

Subcommands:

    corpus        list the corpus, one absolute path per line
    check         compare a census against the committed ledger (exit 1 on drift)
    write-ledger  rewrite the ledger from a census: it may drop entries and never
                  add one, unless --baseline (a first measurement)
    self-test     drive the check through every arm on synthetic records, and
                  validate the committed ledgers' shape

Usage:
    python3 scripts/native-coverage.py corpus --earthscimodels ../EarthSciModels --out corpus.txt
    python3 scripts/native-coverage.py check --binding julia \\
        --census out/julia_native.jsonl --census-interpreter out/julia_interpreter.jsonl \\
        --corpus corpus.txt --earthscimodels ../EarthSciModels
    python3 scripts/native-coverage.py check --binding rust --census out/rust.jsonl \\
        --corpus corpus.txt --earthscimodels ../EarthSciModels
    python3 scripts/native-coverage.py self-test

The census drivers are ``pkg/EarthSciAST.jl/scripts/compiler_census.jl`` (Julia,
one sweep per compiler) and ``pkg/earthsci-ast-rs/examples/compiler_census.rs``
(Rust, both compilers per document); ``scripts/native-coverage-census.sh`` runs
both and then this check.

Exit codes:
    0  the census matches the ledger exactly, or the self-test passed
    1  the census and the ledger disagree, the census is incomplete, or the
       self-test failed
    2  a usage or input error (a missing file, a malformed ledger)
"""

from __future__ import annotations

import argparse
import copy
import json
import re
import subprocess
import sys
import tempfile
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
TIER_DIR = REPO_ROOT / "tests" / "conformance" / "native_coverage"
BINDINGS = ("julia", "rust")
# The prefix a corpus path outside this repository is recorded under.
MODELS_PREFIX = "EarthSciModels/"
REASON_CHARS = 400

# A library fragment is a template or coupling library: it is imported by other
# documents and has no model of its own to build. These are the messages the
# research census classified as such.
LIBRARY_FRAGMENT = re.compile(
    r"nothing to flatten|coupling_import_not_library|is_coupling_library|"
    r"template_import_is_coupling"
)


class InputError(Exception):
    """A usage or input error: exit 2, no verdict."""


# ─────────────────────────────────────────────────────────────────────────────
# The corpus
# ─────────────────────────────────────────────────────────────────────────────


def list_corpus(repo_root: Path, models_root: Path | None) -> list[Path]:
    """Every ``.esm`` under ``<repo>/tests`` and under the EarthSciModels checkout."""
    docs = sorted(p.resolve() for p in (repo_root / "tests").rglob("*.esm"))
    if models_root is not None:
        docs += sorted(p.resolve() for p in models_root.rglob("*.esm") if ".git" not in p.parts)
    return docs


def relativize(path: str, repo_root: Path, models_root: Path | None) -> str:
    """A census path as the ledger records it: ``tests/…`` or ``EarthSciModels/…``."""
    p = Path(path).resolve()
    try:
        return p.relative_to(repo_root.resolve()).as_posix()
    except ValueError:
        pass
    if models_root is not None:
        try:
            return MODELS_PREFIX + p.relative_to(models_root.resolve()).as_posix()
        except ValueError:
            pass
    raise InputError(f"{path} is under neither {repo_root} nor the EarthSciModels checkout")


def is_invalid_fixture(rel: str) -> bool:
    return "/invalid/" in f"/{rel}"


# ─────────────────────────────────────────────────────────────────────────────
# Census records → one outcome per document per compiler
# ─────────────────────────────────────────────────────────────────────────────


def _squash(text: str | None) -> str:
    return " ".join((text or "").split())[:REASON_CHARS]


def _read_jsonl(path: Path) -> list[dict[str, Any]]:
    if not path.is_file():
        raise InputError(f"census file {path} does not exist")
    rows = []
    for n, line in enumerate(path.read_text().splitlines(), 1):
        line = line.strip()
        if not line or '"marker"' in line and '"start"' in line:
            continue
        try:
            rows.append(json.loads(line))
        except json.JSONDecodeError as e:
            raise InputError(f"{path}:{n}: not JSON ({e})") from e
    return rows


def inconclusive(code: str, reason: str) -> dict[str, Any]:
    """An outcome the census could not finish because it ran out of wall clock.

    Whether a document finishes inside the census's timeout depends on the
    machine's load, so a timeout says nothing about native's coverage: it is
    reported, and kept out of the comparison with the ledger. Only a timeout is
    inconclusive. A crash, an out-of-memory kill or an abort happens on every
    run, whatever the load, so it is an ordinary failure (see `died`)."""
    return {"ok": False, "inconclusive": True, "code": code, "rule": None, "reason": reason}


def died(code: str, reason: str) -> dict[str, Any]:
    """A build whose process died before it answered: a crash, an out-of-memory
    kill, the census's memory cap, an abort. It did not build, so under native,
    on a document the interpreter builds, it is a gap like any refusal."""
    return {"ok": False, "code": code, "rule": None, "reason": reason}


def julia_outcome(rec: dict[str, Any]) -> dict[str, Any]:
    """One Julia census record (compiler_census.jl) as an outcome.

    Only the front door counts: ``esm_problem`` must build. The census falls back
    to ``_build_evaluator`` for documents that need providers or a model
    selection, but a document only the fallback builds is not one a caller can
    build.

    A build whose right-hand side then fails to evaluate (``rhs_ok`` false: the
    census calls ``f!`` on ``u0`` after the build) does not count as building
    either. Nor does a record with no ``rhs_ok`` that carries an error: the
    right-hand-side call, or what came after it, threw past the census's
    handler. A record from before the census recorded ``rhs_ok`` has neither,
    and reads as a build.

    A ``timeout`` is inconclusive. A worker that died (``crashed``) or never
    loaded (``worker_load_failure``) is a failure."""
    status = rec.get("status")
    if status == "timeout":
        return inconclusive(status, _squash(rec.get("error_message") or rec.get("error_type")))
    if status in ("crashed", "worker_load_failure"):
        return died(status, _squash(rec.get("error_message") or rec.get("error_type")))
    if rec.get("ok") and rec.get("entry") == "esm_problem":
        if rec.get("rhs_ok") is False:
            return {
                "ok": False,
                "code": "rhs_call_failed",
                "rule": None,
                "reason": _squash(rec.get("rhs_error")),
            }
        if rec.get("rhs_ok") is None and (rec.get("error_type") or rec.get("error_message")):
            return {
                "ok": False,
                "code": "rhs_call_failed",
                "rule": None,
                "reason": _squash(
                    ": ".join(x for x in (rec.get("error_type"), rec.get("error_message")) if x)
                ),
            }
        return {"ok": True}
    code = (
        rec.get("esm_problem_error_code")
        or rec.get("error_code")
        or rec.get("esm_problem_error_type")
        or rec.get("error_type")
        or "error"
    )
    msg = rec.get("esm_problem_error_message") or rec.get("error_message") or ""
    m = re.search(r"refuses '([^']*)'", msg)
    return {"ok": False, "code": code, "rule": m.group(1) if m else None, "reason": _squash(msg)}


def rust_outcome(rec: dict[str, Any], tag: str) -> dict[str, Any]:
    """One compiler's half of a Rust census record (examples/compiler_census.rs).

    The census runs each compiler in its own process, so a half that printed
    nothing is that compiler's (``<tag>_killed``): inconclusive when the
    timeout stopped it, a failure otherwise."""
    if rec.get("killed"):
        # A record from before each compiler ran in its own process: the kill
        # names neither compiler, so nothing but a timeout can be read from it.
        if rec.get("rc") == 124:
            return inconclusive("timeout", _squash(f"exit 124: {rec.get('stderr_tail', '')}"))
        raise InputError(
            f"{rec.get('path')}: a Rust record killed with exit {rec.get('rc')} that does not say "
            f"which compiler died; re-run the census (native-coverage-census.sh runs the "
            f"record's document again)"
        )
    if rec.get(f"{tag}_killed"):
        why = _squash(f"exit {rec.get(f'{tag}_rc')}: {rec.get(f'{tag}_stderr_tail', '')}")
        if rec.get(f"{tag}_timed_out"):
            return inconclusive("timeout", why)
        return died("killed", why)
    if rec.get(f"{tag}_ok"):
        return {"ok": True}
    variant = rec.get(f"{tag}_err_variant") or "error"
    if variant == "CompilerRefusedRule":
        tier = rec.get(f"{tag}_refused_tier")
        reason = rec.get(f"{tag}_refused_reason") or ""
        return {
            "ok": False,
            "code": "compiler_refused_rule",
            "rule": rec.get(f"{tag}_refused_rule"),
            "reason": _squash(f"[{tier}] {reason}" if tier else reason),
        }
    return {"ok": False, "code": variant, "rule": None, "reason": _squash(rec.get(f"{tag}_err"))}


def outcomes(
    binding: str,
    census: Path,
    census_interpreter: Path | None,
    repo_root: Path,
    models_root: Path | None,
) -> dict[str, dict[str, dict[str, Any]]]:
    """``{relative path: {"native": outcome, "interpreter": outcome}}``."""
    out: dict[str, dict[str, dict[str, Any]]] = {}
    if binding == "julia":
        if census_interpreter is None:
            raise InputError("julia needs --census (native) and --census-interpreter")
        for compiler, path in (("native", census), ("interpreter", census_interpreter)):
            for rec in _read_jsonl(path):
                if not rec.get("path"):
                    continue
                c = rec.get("compiler")
                if c is not None and c != compiler:
                    raise InputError(
                        f"{path}: a record answers for compiler {c!r}, "
                        f"not {compiler!r}: the two census files are swapped"
                    )
                rel = relativize(rec["path"], repo_root, models_root)
                out.setdefault(rel, {})[compiler] = julia_outcome(rec)
    elif binding == "rust":
        for rec in _read_jsonl(census):
            if not rec.get("path"):
                continue
            rel = relativize(rec["path"], repo_root, models_root)
            out[rel] = {
                "native": rust_outcome(rec, "native"),
                "interpreter": rust_outcome(rec, "interpreter"),
            }
    else:
        raise InputError(f"unknown binding {binding!r}")
    # A message that quotes a document's path quotes the census machine's
    # checkout; the ledger spells it the way it spells `path`.
    prefixes = [(f"{repo_root.resolve()}/", "")]
    if models_root is not None:
        prefixes.append((f"{models_root.resolve()}/", MODELS_PREFIX))
    for o in out.values():
        for r in o.values():
            if r.get("reason"):
                for old, new in prefixes:
                    r["reason"] = r["reason"].replace(old, new)
    return out


def is_inconclusive(o: dict[str, dict[str, Any]] | None) -> bool:
    """Whether either compiler's half of a document's record is inconclusive."""
    return o is not None and any(r.get("inconclusive") for r in o.values())


def classify(outs: dict[str, dict[str, dict[str, Any]]]) -> dict[str, Any]:
    """Split the census into the native gap, the inconclusive documents and
    everything else, with counts."""
    gaps: dict[str, dict[str, Any]] = {}
    unfinished: dict[str, dict[str, Any]] = {}
    counts: Counter[str] = Counter()
    for rel, o in outs.items():
        n, i = o.get("native"), o.get("interpreter")
        if n is None or i is None:
            continue
        if is_invalid_fixture(rel):
            counts["invalid fixture (excluded)"] += 1
            continue
        if is_inconclusive(o):
            counts["inconclusive (excluded)"] += 1
            unfinished[rel] = {
                c: f"{r['code']}: {r.get('reason') or ''}".rstrip(": ")
                for c, r in sorted(o.items())
                if r.get("inconclusive")
            }
            continue
        if not n["ok"] and LIBRARY_FRAGMENT.search(n.get("reason") or ""):
            counts["library fragment (excluded)"] += 1
            continue
        key = {
            (True, True): "both build",
            (False, True): "native gap",
            (True, False): "native only",
            (False, False): "both fail",
        }[(n["ok"], i["ok"])]
        counts[key] += 1
        if key == "native gap":
            gaps[rel] = {
                "path": rel,
                "code": n["code"],
                "rule": n.get("rule"),
                "reason": n.get("reason") or "",
            }
    return {"gaps": gaps, "inconclusive": unfinished, "counts": dict(counts)}


# ─────────────────────────────────────────────────────────────────────────────
# The ledger
# ─────────────────────────────────────────────────────────────────────────────

ENTRY_KEYS = ("path", "code", "rule", "reason")


def load_ledger(path: Path, binding: str) -> dict[str, Any]:
    if not path.is_file():
        raise InputError(f"ledger {path} does not exist")
    try:
        led = json.loads(path.read_text())
    except json.JSONDecodeError as e:
        raise InputError(f"{path}: not JSON ({e})") from e
    validate_ledger(led, path, binding)
    return led


def validate_ledger(led: Any, path: Path | str, binding: str) -> None:
    """The ledger's shape: one binding, native against interpreter, entries sorted
    by path, unique, each carrying the four fields."""
    if not isinstance(led, dict):
        raise InputError(f"{path}: the ledger must be a JSON object")
    for key, want in (
        ("category", "native_coverage"),
        ("binding", binding),
        ("compiler", "native"),
        ("reference_compiler", "interpreter"),
    ):
        if led.get(key) != want:
            raise InputError(f"{path}: {key!r} must be {want!r}, not {led.get(key)!r}")
    entries = led.get("entries")
    if not isinstance(entries, list):
        raise InputError(f"{path}: 'entries' must be a list")
    paths = []
    for k, e in enumerate(entries):
        if not isinstance(e, dict) or set(e) != set(ENTRY_KEYS):
            raise InputError(f"{path}: entries[{k}] must carry exactly {list(ENTRY_KEYS)}")
        if not isinstance(e["path"], str) or not isinstance(e["code"], str) or not e["code"]:
            raise InputError(f"{path}: entries[{k}] needs a string path and a non-empty code")
        if is_invalid_fixture(e["path"]):
            raise InputError(
                f"{path}: entries[{k}] names an invalid fixture, which the ledger never lists"
            )
        paths.append(e["path"])
    if paths != sorted(paths):
        raise InputError(f"{path}: entries must be sorted by path")
    dup = [p for p, c in Counter(paths).items() if c > 1]
    if dup:
        raise InputError(f"{path}: duplicate entries for {dup}")


def compare(
    gaps: dict[str, dict[str, Any]],
    outs: dict[str, dict[str, dict[str, Any]]],
    ledger: dict[str, Any],
    ledger_name: str,
    corpus: list[str] | None,
) -> list[str]:
    """Every way the census and the ledger disagree, as a list of RED findings."""
    red: list[str] = []
    if corpus is not None:
        for rel in corpus:
            o = outs.get(rel, {})
            for c in ("native", "interpreter"):
                if c not in o:
                    red.append(f"census incomplete: no {c} record for {rel}")
    listed = {e["path"]: e for e in ledger["entries"]}
    for rel in sorted(gaps):
        g = gaps[rel]
        if rel not in listed:
            red.append(
                f"NEW native refusal: {rel} builds under interpreter and not under native "
                f"({g['code']}{', rule ' + repr(g['rule']) if g['rule'] else ''}): {g['reason']}. "
                f"The ledger only shrinks; fix native rather than add an entry."
            )
        elif listed[rel]["code"] != g["code"]:
            red.append(
                f"code drift: {rel} is ledgered as {listed[rel]['code']!r} but native now "
                f"answers {g['code']!r}: {g['reason']}. Update the entry's code and reason."
            )
    for rel in sorted(listed):
        if rel in gaps:
            continue
        o = outs.get(rel)
        if is_inconclusive(o) and not is_invalid_fixture(rel):
            # Neither a gap nor a build: the entry is neither confirmed nor stale.
            continue
        if o is None or "native" not in o or "interpreter" not in o:
            why = "the document is not in the census"
        elif is_invalid_fixture(rel):
            why = "the document is an invalid fixture"
        elif o["native"]["ok"]:
            why = "native now builds it"
        elif not o["interpreter"]["ok"]:
            why = f"the interpreter no longer builds it either ({o['interpreter']['code']})"
        else:
            why = "it is excluded from the gap list (library fragment)"
        red.append(f"stale entry: {rel}: {why}. Remove this entry from {ledger_name}.")
    return red


def ledger_gaps(cls: dict[str, Any], old: dict[str, Any] | None) -> dict[str, dict[str, Any]]:
    """The entries a rewritten ledger holds: the census's gaps, plus every entry
    of the ``old`` ledger whose document the census could not finish. An
    inconclusive outcome neither confirms such an entry nor makes it stale, so
    the rewrite leaves it as it was."""
    entries = dict(cls["gaps"])
    for e in (old or {}).get("entries", []):
        if e["path"] in cls["inconclusive"]:
            entries[e["path"]] = e
    return entries


def render_ledger(
    binding: str, gaps: dict[str, dict[str, Any]], counts: dict[str, int], measured: dict[str, Any]
) -> str:
    led = {
        "category": "native_coverage",
        "version": "1.0",
        "binding": binding,
        "compiler": "native",
        "reference_compiler": "interpreter",
        "$comment": (
            "Every corpus document the interpreter builds through esm_problem and native "
            "does not, with native's refusal. The list only shrinks: a document missing "
            "from it that native refuses is RED, and an entry native now builds is RED "
            "until it is removed. See README.md in this directory."
        ),
        "measured": dict(measured, counts=dict(sorted(counts.items()))),
        "entries": [{k: gaps[p][k] for k in ENTRY_KEYS} for p in sorted(gaps)],
    }
    return json.dumps(led, indent=2, ensure_ascii=False) + "\n"


def _git_head(path: Path) -> str | None:
    try:
        return subprocess.run(
            ["git", "-C", str(path), "rev-parse", "HEAD"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return None


# ─────────────────────────────────────────────────────────────────────────────
# Commands
# ─────────────────────────────────────────────────────────────────────────────


def _roots(args) -> tuple[Path, Path | None]:
    repo = Path(args.repo_root).resolve()
    models = Path(args.earthscimodels).resolve() if args.earthscimodels else None
    if models is not None and not models.is_dir():
        raise InputError(f"--earthscimodels {models} is not a directory")
    return repo, models


def _load_corpus(args, repo: Path, models: Path | None) -> list[str] | None:
    if not args.corpus:
        return None
    return [
        relativize(ln.strip(), repo, models)
        for ln in Path(args.corpus).read_text().splitlines()
        if ln.strip()
    ]


def cmd_corpus(args) -> int:
    repo, models = _roots(args)
    docs = list_corpus(repo, models)
    text = "".join(f"{p}\n" for p in docs)
    if args.out:
        Path(args.out).write_text(text)
        print(f"corpus: {len(docs)} documents -> {args.out}")
    else:
        sys.stdout.write(text)
    return 0


def _census(args):
    repo, models = _roots(args)
    outs = outcomes(
        args.binding,
        Path(args.census),
        Path(args.census_interpreter) if args.census_interpreter else None,
        repo,
        models,
    )
    return repo, models, outs, classify(outs)


# The refusals native may give by name (API_SPEC §5.8): events, implicit
# equations and SDE noise, and a spatial operator with no discretization rule.
NATIVE_OUT_OF_SCOPE_CODES = ("unsupported_construct", "unlowered_operator")


def out_of_scope_findings(ledger: dict[str, Any], ledger_name: str) -> list[str]:
    """A committed ledger entry is red unless its code is an out-of-scope
    refusal: native is required for every document the interpreter builds, so
    the ledger excuses nothing else."""
    return [
        f"in-scope entry: {e['path']} is ledgered as {e['code']!r}, but native may refuse "
        f"only {NATIVE_OUT_OF_SCOPE_CODES}. Fix native and remove this entry from {ledger_name}."
        for e in ledger["entries"]
        if e["code"] not in NATIVE_OUT_OF_SCOPE_CODES
    ]


def cmd_check(args) -> int:
    repo, models, outs, cls = _census(args)
    ledger_path = Path(args.ledger) if args.ledger else TIER_DIR / f"{args.binding}.json"
    ledger = load_ledger(ledger_path, args.binding)
    red = compare(cls["gaps"], outs, ledger, str(ledger_path), _load_corpus(args, repo, models))
    red += out_of_scope_findings(ledger, str(ledger_path))
    counts = cls["counts"]
    print(
        f"native coverage ({args.binding}): {len(outs)} documents in the census; "
        + ", ".join(f"{v} {k}" for k, v in sorted(counts.items()))
    )
    print(
        f"  ledger {ledger_path}: {len(ledger['entries'])} entries; "
        f"census: {len(cls['gaps'])} native gaps"
    )
    listed = {e["path"] for e in ledger["entries"]}
    for rel, why in sorted(cls["inconclusive"].items()):
        held = " (ledgered; neither confirmed nor stale)" if rel in listed else ""
        print(f"  INCONCLUSIVE  {rel}{held}: " + "; ".join(f"{c} {w}" for c, w in why.items()))
    if args.report:
        Path(args.report).parent.mkdir(parents=True, exist_ok=True)
        Path(args.report).write_text(
            json.dumps(
                {
                    "binding": args.binding,
                    "counts": counts,
                    "gaps": [cls["gaps"][p] for p in sorted(cls["gaps"])],
                    "inconclusive": cls["inconclusive"],
                    "ledger_entries": len(ledger["entries"]),
                    "findings": red,
                    "passed": not red,
                },
                indent=2,
            )
            + "\n"
        )
    for r in red:
        print(f"  RED  {r}")
    if red:
        print(f"native coverage ({args.binding}): FAILED, {len(red)} finding(s)")
        return 1
    print(f"native coverage ({args.binding}): the census matches the ledger")
    return 0


def cmd_write_ledger(args) -> int:
    repo, models, outs, cls = _census(args)
    corpus = _load_corpus(args, repo, models)
    if corpus is not None:
        missing = [r for r in corpus if len(outs.get(r, {})) < 2]
        if missing:
            print(
                f"refusing to write a ledger from an incomplete census: "
                f"{len(missing)} corpus documents lack a record, e.g. {missing[:3]}"
            )
            return 1
    if args.provenance:
        measured = json.loads(Path(args.provenance).read_text())
    else:
        measured = {
            "date": datetime.now(timezone.utc).strftime("%Y-%m-%d"),
            "earthsciast_commit": _git_head(repo),
            "earthscimodels_commit": _git_head(models) if models else None,
        }
    measured["documents"] = len(outs)
    if args.note:
        measured["note"] = args.note
    ledger_path = Path(args.ledger) if args.ledger else TIER_DIR / f"{args.binding}.json"
    old = load_ledger(ledger_path, args.binding) if ledger_path.is_file() else None
    if old is not None and not args.baseline:
        # The one-way rule holds for a regenerated ledger too: rewriting it may
        # drop entries and update the ones it keeps, never add one.
        added = sorted(set(cls["gaps"]) - {e["path"] for e in old["entries"]})
        if added:
            print(
                f"refusing to grow {ledger_path}: {len(added)} document(s) native now "
                f"refuses are not in it, e.g. {added[:3]}. The ledger only shrinks; "
                f"--baseline is for measuring a new one."
            )
            return 1
    entries = ledger_gaps(cls, old)
    for rel in sorted(cls["inconclusive"]):
        kept = "its entry is kept as it was" if rel in entries else "it is not listed"
        print(f"  inconclusive: {rel}: {kept}")
    ledger_path.write_text(render_ledger(args.binding, entries, cls["counts"], measured))
    print(f"wrote {ledger_path}: {len(entries)} entries")
    return 0


# ─────────────────────────────────────────────────────────────────────────────
# Self-test
# ─────────────────────────────────────────────────────────────────────────────


def _self_test() -> list[str]:
    """Drive `compare` through every arm on synthetic outcomes."""
    fails: list[str] = []
    ok = {"ok": True}

    def refused(code="compiler_refused_rule", reason="no compiled form"):
        return {"ok": False, "code": code, "rule": "M.x", "reason": reason}

    base = {
        "tests/valid/a.esm": {"native": refused(), "interpreter": ok},
        "tests/valid/b.esm": {"native": ok, "interpreter": ok},
        "tests/valid/c.esm": {
            "native": refused("parse_error"),
            "interpreter": refused("parse_error"),
        },
        "tests/invalid/d.esm": {"native": refused(), "interpreter": ok},
        "tests/lib/e.esm": {"native": refused("error", "nothing to flatten"), "interpreter": ok},
        MODELS_PREFIX + "components/f.esm": {"native": refused(), "interpreter": ok},
    }
    cls = classify(base)
    if sorted(cls["gaps"]) != ["EarthSciModels/components/f.esm", "tests/valid/a.esm"]:
        fails.append(
            f"classify: gaps {sorted(cls['gaps'])}; the invalid fixture and the "
            f"library fragment must be excluded"
        )
    ledger = json.loads(render_ledger("rust", cls["gaps"], cls["counts"], {}))
    try:
        validate_ledger(ledger, "<synthetic>", "rust")
    except InputError as e:
        fails.append(f"a rendered ledger does not validate: {e}")
    corpus = sorted(base)

    def run(outs, led=ledger, corp=corpus):
        return compare(classify(outs)["gaps"], outs, led, "<ledger>", corp)

    def expect(label, outs, needle, led=ledger, corp=corpus):
        red = run(outs, led, corp)
        if needle is None and red:
            fails.append(f"{label}: expected green, got {red}")
        if needle is not None and not any(needle in r for r in red):
            fails.append(f"{label}: expected a finding containing {needle!r}, got {red}")

    if not out_of_scope_findings(ledger, "<ledger>"):
        fails.append("a committed compiler_refused_rule entry must be an in-scope finding")
    if out_of_scope_findings(
        {"entries": [{"path": "x", "code": "unsupported_construct"}]}, "<ledger>"
    ):
        fails.append("an unsupported_construct entry is an out-of-scope refusal, not a finding")
    expect("exact match", base, None)
    new = copy.deepcopy(base)
    new["tests/valid/b.esm"]["native"] = refused()
    expect("a new refusal", new, "NEW native refusal: tests/valid/b.esm")
    fixed = copy.deepcopy(base)
    fixed["tests/valid/a.esm"]["native"] = ok
    expect(
        "native now builds a ledgered document", fixed, "native now builds it. Remove this entry"
    )
    both = copy.deepcopy(base)
    both["tests/valid/a.esm"]["interpreter"] = refused()
    expect(
        "the interpreter stops building a ledgered document",
        both,
        "the interpreter no longer builds it either (compiler_refused_rule). Remove this entry",
    )
    drift = copy.deepcopy(base)
    drift["tests/valid/a.esm"]["native"] = refused("unbound_variable")
    expect("a drifted refusal code", drift, "code drift: tests/valid/a.esm")
    gone = copy.deepcopy(base)
    del gone["tests/valid/a.esm"]
    expect(
        "a ledgered document leaves the corpus",
        gone,
        "not in the census. Remove this entry",
        corp=sorted(gone),
    )
    lost = copy.deepcopy(base)
    del lost["tests/valid/b.esm"]["interpreter"]
    expect("a census that lost a record", lost, "census incomplete: no interpreter record")
    reason = copy.deepcopy(base)
    reason["tests/valid/a.esm"]["native"] = refused(reason="a reworded reason")
    expect("a reworded reason alone", reason, None)
    # The shape guard.
    for label, mutate in (
        ("unsorted entries", lambda led: led["entries"].reverse()),
        ("a duplicate entry", lambda led: led["entries"].append(dict(led["entries"][-1]))),
        (
            "an invalid fixture",
            lambda led: led["entries"].__setitem__(
                0, dict(led["entries"][0], path="tests/invalid/x.esm")
            ),
        ),
        ("a missing field", lambda led: led["entries"][0].pop("rule")),
        ("the wrong binding", lambda led: led.__setitem__("binding", "julia")),
    ):
        bad = copy.deepcopy(ledger)
        mutate(bad)
        try:
            validate_ledger(bad, "<synthetic>", "rust")
            fails.append(f"ledger shape: {label} was accepted")
        except InputError:
            pass
    # The two census readers.
    j = julia_outcome(
        {
            "ok": False,
            "entry": None,
            "esm_problem_error_code": "compiler_refused_rule",
            "esm_problem_error_message": "TreeWalkError: compiler=:native refuses 'M.y': why",
        }
    )
    if (j["code"], j["rule"]) != ("compiler_refused_rule", "M.y"):
        fails.append(f"julia_outcome: {j}")
    if julia_outcome({"ok": True, "entry": "_build_evaluator"})["ok"]:
        fails.append(
            "julia_outcome: a build only the fallback entry reaches counted as native building"
        )
    r = rust_outcome(
        {
            "native_ok": False,
            "native_err_variant": "CompilerRefusedRule",
            "native_refused_rule": "M.z",
            "native_refused_tier": "continuous",
            "native_refused_reason": "wholesale: unsupported op",
        },
        "native",
    )
    if (r["code"], r["rule"], r["reason"]) != (
        "compiler_refused_rule",
        "M.z",
        "[continuous] wholesale: unsupported op",
    ):
        fails.append(f"rust_outcome: {r}")
    # Only a timeout is inconclusive; a process that died is a failure.
    rust_timeout = rust_outcome(
        {"native_killed": True, "native_rc": 124, "native_timed_out": True}, "native"
    )
    if rust_timeout["ok"] or not rust_timeout.get("inconclusive"):
        fails.append(f"rust_outcome: a timed-out half must read as inconclusive: {rust_timeout}")
    rust_killed = rust_outcome(
        {
            "native_killed": True,
            "native_rc": 134,
            "native_timed_out": False,
            "interpreter_ok": True,
        },
        "native",
    )
    if rust_killed["ok"] or rust_killed.get("inconclusive") or rust_killed["code"] != "killed":
        fails.append(f"rust_outcome: a killed half must read as a failure: {rust_killed}")
    if not rust_outcome({"native_killed": True, "interpreter_ok": True}, "interpreter")["ok"]:
        fails.append("rust_outcome: the other compiler's kill must not touch this half")
    legacy = rust_outcome({"killed": True, "rc": 124}, "interpreter")
    if not legacy.get("inconclusive"):
        fails.append(f"rust_outcome: a record from before the split, timed out: {legacy}")
    try:
        rust_outcome({"path": "x.esm", "killed": True, "rc": 134}, "native")
        fails.append("rust_outcome: a kill that names no compiler must be refused as input")
    except InputError:
        pass
    o = julia_outcome({"ok": False, "status": "timeout", "error_type": "exceeded 180s"})
    if o["ok"] or not o.get("inconclusive"):
        fails.append(f"julia_outcome: a timeout must read as inconclusive: {o}")
    for status in ("crashed", "worker_load_failure"):
        o = julia_outcome({"ok": False, "status": status, "error_type": "worker died"})
        if o["ok"] or o.get("inconclusive") or o["code"] != status:
            fails.append(f"julia_outcome: a {status} must read as a failure: {o}")
    # A build whose right-hand side then fails is not a build.
    rhs_failed = julia_outcome(
        {"ok": True, "entry": "esm_problem", "rhs_ok": False, "rhs_error": "MethodError: …"}
    )
    if rhs_failed["ok"] or rhs_failed["code"] != "rhs_call_failed":
        fails.append(
            f"julia_outcome: a failed right-hand-side call counted as a build: {rhs_failed}"
        )
    if not julia_outcome({"ok": True, "entry": "esm_problem", "rhs_ok": True})["ok"]:
        fails.append("julia_outcome: a build whose right-hand side ran must count as a build")
    if not julia_outcome({"ok": True, "entry": "esm_problem"})["ok"]:
        fails.append("julia_outcome: a record with no rhs_ok must read as a build")
    if not julia_outcome(
        {
            "ok": True,
            "entry": "esm_problem",
            "rhs_ok": None,
            "error_type": None,
            "error_message": "",
        }
    )["ok"]:
        fails.append("julia_outcome: an empty error message is no error")
    # The right-hand-side call threw past the census's handler (a stack overflow
    # from a census that rethrew it): no rhs_ok, and the record's error set.
    escaped = julia_outcome(
        {
            "ok": True,
            "entry": "esm_problem",
            "rhs_ok": None,
            "error_type": "StackOverflowError",
            "error_message": "",
        }
    )
    if escaped["ok"] or escaped["code"] != "rhs_call_failed":
        fails.append(f"julia_outcome: an error with no rhs_ok counted as a build: {escaped}")
    rhs = copy.deepcopy(base)
    rhs["tests/valid/b.esm"]["native"] = rhs_failed
    expect(
        "native builds but its right-hand side fails",
        rhs,
        "NEW native refusal: tests/valid/b.esm builds under interpreter and not under "
        "native (rhs_call_failed",
    )
    both_rhs = copy.deepcopy(rhs)
    both_rhs["tests/valid/b.esm"]["interpreter"] = rhs_failed
    expect("both right-hand sides fail", both_rhs, None)
    # A process that died is a failure like any other: under native, on a
    # document the interpreter builds, a new gap.
    crashed = julia_outcome({"ok": False, "status": "crashed", "error_type": "worker died"})
    for label, died_outcome, code in (
        ("a Julia native worker dies", crashed, "crashed"),
        ("a Rust native process is killed", rust_killed, "killed"),
    ):
        outs = copy.deepcopy(base)
        outs["tests/valid/b.esm"]["native"] = died_outcome
        expect(
            f"{label} on a document the interpreter builds",
            outs,
            f"NEW native refusal: tests/valid/b.esm builds under interpreter and not under "
            f"native ({code}",
        )
        outs = copy.deepcopy(base)
        outs["tests/valid/a.esm"]["native"] = died_outcome
        expect(f"{label} on a ledgered document", outs, "code drift: tests/valid/a.esm")
        outs = copy.deepcopy(base)
        outs["tests/valid/a.esm"]["interpreter"] = died_outcome
        expect(
            f"the interpreter's {label.split(' ', 2)[1]} process dies on a ledgered document",
            outs,
            f"the interpreter no longer builds it either ({code}). Remove this entry",
        )
    rhs_escaped = copy.deepcopy(base)
    rhs_escaped["tests/valid/b.esm"]["native"] = escaped
    expect(
        "native's right-hand side throws past the census",
        rhs_escaped,
        "NEW native refusal: tests/valid/b.esm",
    )
    # A timeout is inconclusive: never a new refusal, never a stale entry,
    # never a code drift.
    timeout = julia_outcome({"ok": False, "status": "timeout", "error_type": "exceeded 180s"})
    for label, rel, compiler in (
        ("native times out on a document it built", "tests/valid/b.esm", "native"),
        ("native times out on a ledgered document", "tests/valid/a.esm", "native"),
        ("the interpreter times out on a ledgered document", "tests/valid/a.esm", "interpreter"),
        (
            "a Rust native process times out on a ledgered document",
            MODELS_PREFIX + "components/f.esm",
            "native",
        ),
    ):
        outs = copy.deepcopy(base)
        outs[rel][compiler] = rust_timeout if "Rust" in label else timeout
        expect(label, outs, None)
        c = classify(outs)
        if rel in c["gaps"] or rel not in c["inconclusive"]:
            fails.append(f"classify: {label}: must be inconclusive, not a gap: {c}")
        if c["counts"].get("inconclusive (excluded)") != 1:
            fails.append(f"classify: {label}: counts {c['counts']}")
        # A rewrite keeps the ledgered entry as it was, and adds nothing.
        kept = ledger_gaps(c, ledger)
        want = {e["path"] for e in ledger["entries"]}
        if set(kept) != want:
            fails.append(f"ledger_gaps: {label}: wrote {sorted(kept)}, want {sorted(want)}")
    return fails


def _test_julia_manifest() -> list[str]:
    # Capture what each compiler receives, then stop before the ledger check.
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp)
        # Keep a document after the fixture even if it becomes last under tests/.
        (out / "model.esm").touch()
        script = REPO_ROOT / "scripts/native-coverage-census.sh"
        result = subprocess.run(
            [
                "bash",
                "-c",
                """
                julia() {
                    while [[ $# -gt 0 ]]; do
                        case "$1" in
                            --manifest) manifest="$2" ;;
                            --compiler) compiler="$2" ;;
                        esac
                        shift
                    done
                    cp "$manifest" "$CAPTURE/$compiler.txt"
                    return 1
                }
                export -f julia
                export CAPTURE="$2"
                bash "$1" --bindings julia --earthscimodels "$2" --out "$2"
                """,
                "test",
                str(script),
                tmp,
            ],
            capture_output=True,
            text=True,
        )
        if result.returncode != 1 or not (out / "corpus.txt").exists():
            return [f"Julia manifest setup failed: {result.stderr}"]
        expected = (out / "corpus.txt").read_text().splitlines()
        slow = str(REPO_ROOT / "tests/conformance/scaling/fixtures/regrid/regrid_N1000.esm")
        if slow not in expected:
            return [f"missing regrid fixture in corpus: {slow}"]
        expected.remove(slow)
        expected.append(slow)
        for compiler in ("native", "interpreter"):
            manifest = out / f"{compiler}.txt"
            if not manifest.exists() or manifest.read_text().splitlines() != expected:
                return [f"Julia {compiler} must move only {slow} to the end of the corpus"]
    return []


def cmd_self_test(args) -> int:
    fails = _self_test() + _test_julia_manifest()
    for binding in BINDINGS:
        path = TIER_DIR / f"{binding}.json"
        try:
            led = load_ledger(path, binding)
        except InputError as e:
            fails.append(str(e))
            continue
        for e in led["entries"]:
            if e["path"].startswith("tests/") and not (REPO_ROOT / e["path"]).is_file():
                fails.append(
                    f"{path}: entry {e['path']} names a file that does not exist; remove this entry"
                )
        print(f"native coverage: {path.name} holds {len(led['entries'])} entries")
    for f in fails:
        print(f"  FAIL  {f}")
    if fails:
        print(f"native-coverage self-test: FAILED, {len(fails)} finding(s)")
        return 1
    print("native-coverage self-test: every arm of the check and both ledgers are sound")
    return 0


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(
        description=__doc__.split("\n\n")[0], formatter_class=argparse.RawDescriptionHelpFormatter
    )
    sub = ap.add_subparsers(dest="cmd", required=True)

    def roots(p):
        p.add_argument(
            "--repo-root",
            default=str(REPO_ROOT),
            help="the EarthSciAST checkout the corpus's tests/ comes from",
        )
        p.add_argument(
            "--earthscimodels",
            default=None,
            help="the EarthSciModels checkout (omit to leave it out)",
        )

    p = sub.add_parser("corpus", help="list the corpus")
    roots(p)
    p.add_argument("--out", default=None)
    p.set_defaults(fn=cmd_corpus)

    for name, fn in (("check", cmd_check), ("write-ledger", cmd_write_ledger)):
        p = sub.add_parser(name)
        roots(p)
        p.add_argument("--binding", required=True, choices=BINDINGS)
        p.add_argument(
            "--census", required=True, help="Rust: the census JSON Lines; Julia: the native sweep"
        )
        p.add_argument("--census-interpreter", default=None, help="Julia: the interpreter sweep")
        p.add_argument(
            "--corpus",
            default=None,
            help="the corpus list the census ran over; every document in it must have a record",
        )
        p.add_argument(
            "--ledger",
            default=None,
            help="default: tests/conformance/native_coverage/<binding>.json",
        )
        if name == "check":
            p.add_argument("--report", default=None, help="write a JSON report here")
        else:
            p.add_argument("--note", default=None, help="a note for the ledger's 'measured' block")
            p.add_argument(
                "--baseline",
                action="store_true",
                help="write the ledger even if it gains entries (a first "
                "measurement); without it a rewrite may only shrink it",
            )
            p.add_argument(
                "--provenance",
                default=None,
                help="the census's provenance.json (the commits it ran on); "
                "default: the checkouts' current HEADs",
            )
        p.set_defaults(fn=fn)

    p = sub.add_parser("self-test")
    p.set_defaults(fn=cmd_self_test)

    args = ap.parse_args(argv)
    try:
        return args.fn(args)
    except InputError as e:
        print(f"native-coverage: {e}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
