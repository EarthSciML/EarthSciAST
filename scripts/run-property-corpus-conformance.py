#!/usr/bin/env python3
"""Cross-binding property-corpus conformance runner (gt-3fbf).

Runs every binding's round-trip driver against the shared corpus at
``tests/property_corpus/expressions/`` and diffs the re-serialized output across
bindings.

THE SOURCE IS A PARTICIPANT (2026-09-01)
----------------------------------------
This runner used to collect ``serialize(parse(F))`` from each binding and
compare those outputs TO EACH OTHER. ``F`` itself was never a participant, so
the stage was *cross-binding-agreeing* (see tests/conformance/README.md, "What
shape is a conformance stage?"): five bindings that all drop the same
expression field agree perfectly and the stage passes on a shared wrong answer.
CONFORMANCE_SPEC.md calls this the strictest gate in the repo, which made the
blind spot worth closing rather than merely noting.

``F`` is now a sixth participant, under the name ``SOURCE``. The corpus
fixtures are hypothesis-generated CANONICAL expressions, so
``serialize(parse(F))`` must reproduce ``F`` exactly — a canonical input has no
legitimate normalization left to undergo — which is what makes them an oracle
at zero cost. The stage is now reference-comparing, and a divergence line names
which SIDE is wrong instead of only that the sides differ.

THE CONTRACT, AND WHY IT CHANGED (audit 2026-07-14, F7)
------------------------------------------------------
This gate used to be invoked with ``--require-divergence``, which exits 1 **iff
``diverged_count == 0``** — and without that flag it exited 0 unconditionally. So
in NEITHER polarity could actual cross-binding round-trip divergence fail the
harness, and fixing every divergence would have turned the build RED. The gate
was named for a property it could not test.

The two questions were conflated, and they are separate:

* **Is the round-trip CONFORMANT?**  Two bindings that re-serialize the same
  expression differently do not implement one format. That is a conformance
  failure and it must fail the build → ``--fail-on-divergence`` (what the harness
  now passes).
* **Is the CORPUS still interesting?**  A generator that has drifted into
  emitting only trivially-agreeing shapes is a corpus-quality problem. It is a
  real question, but it belongs to the corpus GENERATOR's own acceptance check —
  spelling it as "the conformance gate fails when the bindings agree" is what
  made the gate structurally incapable of failing on divergence.
  ``--require-divergence`` remains available for that use, and must not be the
  conformance gate.

A binding whose driver is unavailable is SKIPPED by default; pass
``--require-all-bindings`` (the harness does) to make a missing driver a failure,
because a binding that did not run has not been checked (audit F10).

OPTIONAL PARTICIPANTS: ``lean`` (the executable Lean model of the spec,
formal/) joins when ``$EARTHSCI_PROPERTY_CORPUS_ADAPTER_LEAN`` (or
``earthsci-property-corpus-adapter-lean`` on PATH) names a driver speaking the
same protocol as ``scripts/property_corpus/roundtrip_python.py``. It is then a
binding like the others, in the divergence comparison included. Unconfigured, it
is a named, unrequired exclusion (``summary.optional_exclusions``) that
``--require-all-bindings`` does not count.

To check one explicit participant against the original source, pass
``--bindings <name> --fail-on-source-mismatch``. Add
``--check-number-spelling`` to compare the original JSON number tokens.
For the built Lean model,
set ``EARTHSCI_PROPERTY_CORPUS_ADAPTER_LEAN`` to
``formal/.lake/build/bin/esm-lean expressions``.

DRIVING AND COMPARING IN TWO STEPS: ``--save-outputs <dir>`` runs the drivers
and writes what each binding emitted to ``<dir>/<binding>/property_corpus.json``,
comparing nothing. ``--saved-outputs <dir>`` runs no driver and compares those
files, so each binding can be driven on its own machine. In that second step
``--required-bindings`` names the bindings whose file must be there; any other
binding without one is reported as not run.

Usage::

    python3 scripts/run-property-corpus-conformance.py [--corpus <dir>] \\
        [--output <results.json>] [--fail-on-divergence] [--require-all-bindings]
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Tuple

PROJECT_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_CORPUS = PROJECT_ROOT / "tests" / "property_corpus" / "expressions"

sys.path.insert(0, str(Path(__file__).resolve().parent))
from conformance_lib import (  # noqa: E402 — needs the sys.path bootstrap above
    NOT_CONFIGURED,
    OPTIONAL_BINDINGS,
    AdapterHarness,
    optional_exclusion,
)

# Optional participants (`lean`, the executable Lean model of the spec in
# formal/) are addressed the way every manifest runner addresses an adapter:
# $EARTHSCI_PROPERTY_CORPUS_ADAPTER_<NAME>, else
# earthsci-property-corpus-adapter-<name> on PATH. The command speaks THIS
# runner's driver protocol, not the manifest one: it is invoked as
# `<cmd> <fixture.json> ...` and prints `{fixture_name: {"ok": bool,
# "value"|"error": ...}}` on stdout, exactly like
# scripts/property_corpus/roundtrip_python.py.
_OPTIONAL_ADAPTERS = AdapterHarness("property-corpus")


@dataclass
class Binding:
    name: str
    cmd: List[str]
    cwd: Optional[Path] = None
    available: bool = True
    skip_reason: str = ""
    # An optional participant is never required: unavailable, it is a named,
    # unrequired exclusion, and `--require-all-bindings` does not count it.
    optional: bool = False


def detect_bindings(*, saved: bool = False) -> List[Binding]:
    """Return the list of bindings with availability flags for the current host."""
    bindings: List[Binding] = []

    # Python — always available if we're running (this script is Python).
    bindings.append(
        Binding(
            name="python",
            cmd=[
                sys.executable,
                str(PROJECT_ROOT / "scripts" / "property_corpus" / "roundtrip_python.py"),
            ],
        )
    )

    # Julia.
    julia = shutil.which("julia")
    bindings.append(
        Binding(
            name="julia",
            cmd=[
                julia or "julia",
                str(PROJECT_ROOT / "scripts" / "property_corpus" / "roundtrip_julia.jl"),
            ],
            available=julia is not None,
            skip_reason="julia not on PATH" if julia is None else "",
        )
    )

    # CI uses the binary from the shared workspace build. Local runs can
    # still let Cargo build and launch the adapter.
    rust_dir = PROJECT_ROOT / "pkg" / "earthsci-ast-rs"
    rust_bin_dir = os.environ.get("ESM_RUST_CONFORMANCE_BIN_DIR")
    adapter_name = "earthsci-property-corpus-adapter-rust"
    if rust_bin_dir:
        adapter = str(Path(rust_bin_dir) / adapter_name)
        rust_cmd = [adapter]
        rust_available = shutil.which(adapter) is not None
        rust_skip_reason = f"prebuilt Rust adapter is missing or not executable: {adapter}"
    else:
        cargo = shutil.which("cargo")
        rust_cmd = [
            cargo or "cargo",
            "run",
            "--quiet",
            "--features",
            "conformance-adapters",
            "--bin",
            adapter_name,
            "--",
        ]
        rust_available = cargo is not None
        rust_skip_reason = "cargo not on PATH"
    bindings.append(
        Binding(
            name="rust",
            cmd=rust_cmd,
            cwd=rust_dir,
            available=rust_available,
            skip_reason="" if rust_available else rust_skip_reason,
        )
    )

    # Go via `go run`.
    go = shutil.which("go")
    go_dir = PROJECT_ROOT / "pkg" / "earthsci-ast-go"
    bindings.append(
        Binding(
            name="go",
            cmd=[
                go or "go",
                "run",
                "./cmd/roundtrip_expression",
            ],
            cwd=go_dir,
            available=go is not None,
            skip_reason="go not on PATH" if go is None else "",
        )
    )

    # TypeScript via Node.js.
    node = shutil.which("node")
    bindings.append(
        Binding(
            name="typescript",
            cmd=[
                node or "node",
                str(PROJECT_ROOT / "scripts" / "property_corpus" / "roundtrip_typescript.mjs"),
            ],
            available=node is not None,
            skip_reason="node not on PATH" if node is None else "",
        )
    )

    for name in OPTIONAL_BINDINGS:
        argv = None if saved else _OPTIONAL_ADAPTERS.discover(name)
        bindings.append(
            Binding(
                name=name,
                cmd=argv or [],
                available=argv is not None,
                skip_reason=(
                    f"{NOT_CONFIGURED}: set ${_OPTIONAL_ADAPTERS.env_prefix}{name.upper()} "
                    f"or put {_OPTIONAL_ADAPTERS.path_prefix}{name} on PATH"
                    if argv is None
                    else ""
                ),
                optional=True,
            )
        )

    return bindings


@dataclass(frozen=True)
class NumberToken:
    text: str


def parse_wire(text: str, check_number_spelling: bool):
    if not check_number_spelling:
        return json.loads(text)

    def reject_constant(token: str):
        raise ValueError(f"invalid JSON number {token}")

    return json.loads(
        text, parse_int=NumberToken, parse_float=NumberToken, parse_constant=reject_constant
    )


def run_binding(
    binding: Binding, fixtures: List[Path], check_number_spelling: bool = False
) -> Dict[str, dict]:
    """Invoke the binding driver with the fixture paths and parse its JSON output."""
    cmd = binding.cmd + [str(p) for p in fixtures]
    proc = subprocess.run(
        cmd,
        cwd=str(binding.cwd) if binding.cwd else None,
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        # A total driver failure is an operational error, not a divergence.
        raise RuntimeError(
            f"binding {binding.name} driver failed (exit {proc.returncode})\n"
            f"stderr:\n{proc.stderr}\nstdout:\n{proc.stdout}"
        )
    # Some drivers (cargo in particular) may emit warnings before the JSON.
    # Grab the last non-empty line that parses as JSON.
    lines = [ln for ln in proc.stdout.splitlines() if ln.strip()]
    for candidate in reversed(lines):
        try:
            return parse_wire(candidate, check_number_spelling)
        except ValueError:
            continue
    raise RuntimeError(
        f"binding {binding.name} did not emit parseable JSON\n"
        f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
    )


def saved_output_path(directory: Path, binding: str) -> Path:
    """Where ``--save-outputs`` keeps what one binding's driver emitted."""
    return directory / binding / "property_corpus.json"


def load_saved_outputs(
    directory: Path, bindings: List[str], required: List[str]
) -> Tuple[Dict[str, Dict[str, dict]], List[str], List[str]]:
    """The saved driver outputs under `directory`, the bindings that did not
    run, and one problem per file that is unreadable, or absent and required."""
    outputs: Dict[str, Dict[str, dict]] = {}
    not_run: List[str] = []
    problems: List[str] = []
    for name in bindings:
        path = saved_output_path(directory, name)
        if not path.exists():
            if name in required:
                problems.append(f"{name}: required, but {path} is missing")
            else:
                not_run.append(name)
            continue
        try:
            output = json.loads(path.read_text())
            if not isinstance(output, dict):
                raise ValueError("expected a JSON object")
        except (OSError, ValueError) as exc:
            problems.append(f"{name}: cannot read {path}: {exc}")
            continue
        outputs[name] = output
    return outputs, not_run, problems


def canonicalize(value) -> str:
    """Stable stringification for cross-binding comparison."""
    if isinstance(value, NumberToken):
        return value.text
    if isinstance(value, list):
        return "[" + ", ".join(map(canonicalize, value)) + "]"
    if isinstance(value, dict):
        return (
            "{"
            + ", ".join(f"{json.dumps(key)}: {canonicalize(value[key])}" for key in sorted(value))
            + "}"
        )
    return json.dumps(value)


# The name under which the SOURCE fixture enters the comparison. Upper-case so
# it sorts ahead of every binding name and heads each divergence line, where it
# is the one participant that says which SIDE is wrong rather than merely that
# the sides differ.
SOURCE_PARTICIPANT = "SOURCE"


def source_path(fixture: Path) -> Path:
    """The file holding what `serialize(parse(fixture))` must reproduce: the
    fixture itself, unless `<corpus>/../expected/<name>` exists, which holds the
    canonical form of a fixture authored non-canonically on purpose."""
    expected = fixture.parent.parent / "expected" / fixture.name
    return expected if expected.is_file() else fixture


def read_sources(fixtures: List[Path], check_number_spelling: bool = False) -> Dict[str, dict]:
    """The corpus fixtures themselves, shaped like a binding driver's output.

    THE SOURCE IS A PARTICIPANT. Without it this stage was cross-binding-
    agreeing only (see tests/conformance/README.md, "What shape is a
    conformance stage?"): five bindings that drop the same expression field
    agree perfectly, so the stage passes on a shared wrong answer — and
    CONFORMANCE_SPEC.md calls this the strictest gate in the repo.

    The corpus fixtures are hypothesis-generated CANONICAL expressions, so
    `serialize(parse(F))` must reproduce `F` exactly: a canonical input has no
    legitimate normalization left to undergo. That is what makes them usable as
    an oracle at zero cost, and it is why the source is compared with the same
    `canonicalize` the bindings get — object key order is free, everything else
    is not.

    One fixture is deliberately NOT canonical: its point is the normalization
    itself (a `const` table spelled `[100.0, 0.5]` must be written `[100,0.5]`,
    CONFORMANCE_SPEC.md §5.5.3.1 rule 1), which a canonical input cannot
    exercise. Its canonical form is authored beside the corpus, under
    `expected/<same name>` (see `source_path`), and that is the oracle for it.
    """
    out: Dict[str, dict] = {}
    for path in fixtures:
        try:
            out[path.name] = {
                "ok": True,
                "value": parse_wire(source_path(path).read_text(), check_number_spelling),
            }
        except Exception as exc:  # pragma: no cover — a corrupt corpus file
            out[path.name] = {"ok": False, "error": f"{type(exc).__name__}: {exc}"}
    return out


def compare(outputs: Dict[str, Dict[str, dict]]) -> List[dict]:
    """For each fixture, record per-binding canonical outputs and divergences."""
    report: List[dict] = []
    if not outputs:
        return report

    fixture_names = sorted({name for binding_out in outputs.values() for name in binding_out})
    for fixture in fixture_names:
        per_binding: Dict[str, dict] = {}
        for binding_name, binding_out in outputs.items():
            entry = binding_out.get(fixture, {"ok": False, "error": "missing in output"})
            if entry.get("ok"):
                per_binding[binding_name] = {
                    "ok": True,
                    "canonical": canonicalize(entry.get("value")),
                }
            else:
                per_binding[binding_name] = {
                    "ok": False,
                    "error": entry.get("error", "unknown"),
                }

        # TWO SIGNALS, DELIBERATELY NOT MERGED. `diverged` keeps its exact
        # pre-SOURCE meaning — THE BINDINGS DISAGREE WITH EACH OTHER — because
        # folding the source into it would silently change what
        # `--fail-on-divergence` gates, and this module's own history (the
        # `--require-divergence` mix-up below) is what a conflated signal costs.
        def key(e: dict) -> str:
            return e["canonical"] if e["ok"] else f"ERR::{e['error']}"

        binding_results = {n: e for n, e in per_binding.items() if n != SOURCE_PARTICIPANT}
        distinct = {key(e) for e in binding_results.values()}
        diverged = len(distinct) > 1

        # `source_mismatch` is the signal adding the source exists to produce:
        # the bindings AGREE, and are together different from the authored
        # fixture. Cross-binding agreement cannot see this, and it is the exact
        # shape of "five bindings can agree on the wrong answer".
        source = per_binding.get(SOURCE_PARTICIPANT)
        source_mismatch = (
            source is not None
            and source["ok"]
            and not diverged
            and bool(binding_results)
            and key(source) not in distinct
        )

        report.append(
            {
                "fixture": fixture,
                "diverged": diverged,
                "source_mismatch": source_mismatch,
                "bindings": per_binding,
            }
        )
    return report


def summarize(report: List[dict], bindings: List[str]) -> dict:
    """Aggregate per-fixture findings into a run summary."""
    diverged = [r for r in report if r["diverged"]]
    mismatched = [r for r in report if r.get("source_mismatch")]
    any_failures = [r for r in report if any(not b["ok"] for b in r["bindings"].values())]
    return {
        "total_fixtures": len(report),
        "diverged_count": len(diverged),
        "source_mismatch_count": len(mismatched),
        "any_parse_failure_count": len(any_failures),
        "bindings": bindings,
        "diverged_fixtures": [r["fixture"] for r in diverged][:20],
        "source_mismatch_fixtures": [r["fixture"] for r in mismatched][:20],
    }


def printable_result(entry: dict) -> str:
    """Render both a serialized value and a per-fixture driver error."""
    return entry["canonical"] if entry["ok"] else f"error: {entry['error']}"


def self_test() -> int:
    """No live binding: assert the comparison's two signals and the optional-
    participant contract on synthetic driver outputs."""
    failures: List[str] = []

    def check(ok: bool, label: str, detail: str) -> None:
        print(f"self-test {'OK  ' if ok else 'FAIL'} [{label}]", file=sys.stderr)
        if not ok:
            failures.append(f"{label}: {detail}")

    src = {"op": "+", "args": ["x", 1], "units": "m"}
    dropped = {"op": "+", "args": ["x", 1]}

    def out(v: dict) -> Dict[str, dict]:
        return {"expr_0.json": {"ok": True, "value": v}}

    def run(**parts: dict) -> dict:
        outputs = {n: out(v) for n, v in parts.items()}
        outputs[SOURCE_PARTICIPANT] = out(src)
        return compare(outputs)[0]

    r = run(a=src, b=src)
    check(
        not r["diverged"] and not r["source_mismatch"],
        "faithful-round-trip-is-clean",
        str(r),
    )
    r = run(a=dropped, b=dropped)
    check(
        not r["diverged"] and r["source_mismatch"],
        "shared-drop-is-a-source-mismatch",
        f"two bindings dropping the same field: {r}",
    )
    r = run(a=src, b=dropped)
    check(r["diverged"], "single-drop-is-a-divergence", str(r))
    r = run(lean=dropped)
    check(r["source_mismatch"], "single-binding-drop-is-a-source-mismatch", str(r))
    r = compare(
        {SOURCE_PARTICIPANT: out(src), "lean": {"expr_0.json": {"ok": False, "error": "bad arg"}}}
    )[0]
    check(
        r["source_mismatch"] and printable_result(r["bindings"]["lean"]) == "error: bad arg",
        "single-binding-rejection-is-a-source-mismatch",
        str(r),
    )
    r = run(a=src, b={"args": [1, "x"], "op": "+", "units": "m"})
    check(r["diverged"], "argument-order-is-not-free", str(r))
    r = run(a={"units": "m", "args": ["x", 1], "op": "+"}, b=src)
    check(
        not r["diverged"] and not r["source_mismatch"],
        "object-key-order-is-free",
        str(r),
    )
    r = compare(
        {
            SOURCE_PARTICIPANT: out(parse_wire('{"args":[1.0e-9,"1e-9"], "op":"+"}', True)),
            "lean": out(parse_wire('{"op":"+","args":[1e-9,"1e-9"]}', True)),
        }
    )[0]
    check(r["source_mismatch"], "number-token-spelling-is-checked", str(r))

    # The non-canonical fixture is judged against its authored canonical form,
    # and that form differs from the source in spelling only.
    spelled = DEFAULT_CORPUS / "expr_const_integral_floats.json"
    expected = source_path(spelled)
    check(
        expected != spelled
        and json.loads(expected.read_text()) == json.loads(spelled.read_text())
        and canonicalize(json.loads(expected.read_text()))
        != canonicalize(json.loads(spelled.read_text())),
        "non-canonical-fixture-has-its-canonical-oracle",
        str(expected),
    )

    unconfigured = [b for b in detect_bindings() if b.optional and not b.available]
    check(
        all(b.skip_reason.startswith(NOT_CONFIGURED) for b in unconfigured),
        "optional-unconfigured-is-named",
        str([(b.name, b.skip_reason) for b in unconfigured]),
    )
    check(
        {b.name for b in detect_bindings() if b.optional} == set(OPTIONAL_BINDINGS),
        "optional-participants-detected",
        str([b.name for b in detect_bindings()]),
    )

    print(f"self-test: {'OK' if not failures else 'FAILED'}", file=sys.stderr)
    for f in failures:
        print(f"  {f}", file=sys.stderr)
    return 1 if failures else 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "--self-test",
        action="store_true",
        help="Run no binding: assert the comparison's signals (a field every binding "
        "drops is a SOURCE mismatch, one binding's drop is a divergence) and the "
        "optional-participant contract on synthetic outputs, then exit.",
    )
    ap.add_argument("--corpus", default=str(DEFAULT_CORPUS))
    ap.add_argument(
        "--output",
        default=str(PROJECT_ROOT / "conformance-results" / "property_corpus_report.json"),
        help="Where to write the per-fixture comparison report.",
    )
    ap.add_argument(
        "--fail-on-divergence",
        action="store_true",
        help="Exit 1 on ANY cross-binding round-trip divergence (the conformance gate).",
    )
    ap.add_argument(
        "--fail-on-source-mismatch",
        action="store_true",
        help="Exit 1 when the agreeing bindings differ from the authored fixture. "
        "Use with --bindings NAME to check a single required participant against SOURCE. "
        "Mismatches are printed even without this flag.",
    )
    ap.add_argument(
        "--require-all-bindings",
        action="store_true",
        help="Exit 1 if any binding's driver is unavailable (a binding that did not run "
        "has not been checked).",
    )
    ap.add_argument(
        "--check-number-spelling",
        action="store_true",
        help="Compare exact JSON number tokens while allowing whitespace and object-key order.",
    )
    ap.add_argument(
        "--require-divergence",
        action="store_true",
        help="CORPUS-QUALITY check, not a conformance gate: exit 1 if the corpus surfaces "
        "no divergence at all (it has become too tame). Never combine with the "
        "conformance gate — see this module's docstring.",
    )
    ap.add_argument(
        "--bindings",
        nargs="*",
        default=None,
        help="Restrict to a subset of bindings (default: all available).",
    )
    steps = ap.add_mutually_exclusive_group()
    steps.add_argument(
        "--save-outputs",
        type=Path,
        metavar="DIR",
        help="Run the drivers, write each binding's output to DIR/<binding>/"
        "property_corpus.json, and compare nothing.",
    )
    steps.add_argument(
        "--saved-outputs",
        type=Path,
        metavar="DIR",
        help="Compare the files --save-outputs wrote instead of running the bindings' "
        "drivers. Optional participants join when their output is present.",
    )
    ap.add_argument(
        "--required-bindings",
        nargs="*",
        default=None,
        help="With --saved-outputs: the bindings whose saved output must exist (default: "
        "every selected regular binding). Any other binding without one is reported as not run.",
    )
    args = ap.parse_args()
    if args.self_test:
        return self_test()
    if (args.save_outputs or args.saved_outputs) and args.check_number_spelling:
        ap.error("--check-number-spelling needs the drivers' own text, which is not saved")
    if args.required_bindings is not None and not args.saved_outputs:
        ap.error("--required-bindings goes with --saved-outputs")

    # Resolve: the go and rust drivers run with `cwd` set to their own package
    # directory, so a corpus spelled relatively would reach them as a path that
    # does not exist there — reported as `ok: false` and then, indistinguishably,
    # as cross-binding divergence.
    corpus = Path(args.corpus).resolve()
    fixtures = sorted(corpus.glob("expr_*.json"))
    if not fixtures:
        print(f"error: no fixtures in {corpus}", file=sys.stderr)
        return 1

    bindings = detect_bindings(saved=args.saved_outputs is not None)
    if args.bindings:
        bindings = [b for b in bindings if b.name in args.bindings]

    outputs: Dict[str, Dict[str, dict]] = {}
    skipped: List[str] = []
    optional_exclusions: List[dict] = []
    not_run: List[str] = []
    if args.saved_outputs:
        names = [b.name for b in bindings if not b.optional]
        required = names if args.required_bindings is None else args.required_bindings
        if unknown := sorted(set(required) - set(names)):
            ap.error(f"--required-bindings names {unknown}, which is not among {names}")
        selected = [b.name for b in bindings]
        outputs, not_run, problems = load_saved_outputs(args.saved_outputs, selected, required)
        for name in selected:
            if name in OPTIONAL_BINDINGS and name in not_run:
                not_run.remove(name)
                optional_exclusions.append(optional_exclusion(name, "no saved output"))
        for name in not_run:
            print(f"[skip] {name}: not run", file=sys.stderr)
        for problem in problems:
            print(f"[fail] {problem}", file=sys.stderr)
        if problems:
            return 1
        bindings = []
    for binding in bindings:
        if not binding.available:
            if binding.optional:
                # Named, never required: reported, and kept out of `skipped`
                # so `--require-all-bindings` does not count it.
                optional_exclusions.append(optional_exclusion(binding.name, binding.skip_reason))
                print(
                    f"[skip] {binding.name}: optional participant, unrequired "
                    f"({binding.skip_reason})",
                    file=sys.stderr,
                )
                continue
            skipped.append(f"{binding.name} ({binding.skip_reason})")
            print(f"[skip] {binding.name}: {binding.skip_reason}", file=sys.stderr)
            continue
        print(f"[run ] {binding.name}: {len(fixtures)} fixtures", file=sys.stderr)
        try:
            outputs[binding.name] = run_binding(binding, fixtures, args.check_number_spelling)
        except RuntimeError as exc:
            print(f"[fail] {binding.name}: {exc}", file=sys.stderr)
            return 1

    if args.save_outputs:
        for name, output in outputs.items():
            path = saved_output_path(args.save_outputs, name)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(json.dumps(output, indent=2, sort_keys=True))
            print(f"[done] {name}: output written to {path}", file=sys.stderr)
        if skipped or not outputs:
            print(f"error: binding driver(s) did not run: {skipped}", file=sys.stderr)
            return 1
        return 0

    # The cross-binding mode still requires two regular bindings. A check of one
    # participant against the source, asked for by name or because only one
    # binding saved an output, instead needs that participant and the source.
    regular = [b for b in outputs if b not in OPTIONAL_BINDINGS]
    if args.saved_outputs and not regular:
        print(f"error: no binding has a saved output in {args.saved_outputs}", file=sys.stderr)
        return 1
    single_source_check = args.fail_on_source_mismatch and (
        len(args.bindings or []) == 1 or (args.saved_outputs is not None and len(regular) == 1)
    )
    if single_source_check and not outputs:
        print(f"error: requested participant {args.bindings[0]} did not run", file=sys.stderr)
        return 1
    if not single_source_check and len(regular) < 2:
        print(
            f"error: need at least 2 available bindings, optional participants not "
            f"counted (got {list(outputs)}); skipped: {skipped}",
            file=sys.stderr,
        )
        return 1

    if args.require_all_bindings and skipped:
        print(
            f"error: {len(skipped)} binding driver(s) unavailable: {skipped}\n"
            "       a binding that did not run has not been checked",
            file=sys.stderr,
        )
        return 1

    outputs[SOURCE_PARTICIPANT] = read_sources(fixtures, args.check_number_spelling)

    report = compare(outputs)
    summary = summarize(report, sorted(outputs.keys()))
    summary["optional_exclusions"] = optional_exclusions
    if not_run:
        summary["not_run"] = not_run

    out_path = Path(args.output)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(
        json.dumps({"summary": summary, "report": report}, indent=2, sort_keys=True)
    )

    print(
        f"[done] fixtures={summary['total_fixtures']} "
        f"diverged={summary['diverged_count']} "
        f"source_mismatch={summary['source_mismatch_count']} "
        f"any_parse_failure={summary['any_parse_failure_count']} "
        f"bindings={summary['bindings']}",
        file=sys.stderr,
    )
    print(f"[done] report written to {out_path}", file=sys.stderr)

    # SOURCE mismatches are printed UNCONDITIONALLY, whatever the gate flags
    # say. This is the finding adding the source exists to produce, and a
    # finding nobody sees is not a finding.
    if summary["source_mismatch_count"]:
        print(
            f"[source] {summary['source_mismatch_count']} of "
            f"{summary['total_fixtures']} expressions: ALL bindings agree with each "
            "other and DIFFER FROM THE AUTHORED FIXTURE",
            file=sys.stderr,
        )
        for entry in report:
            if not entry.get("source_mismatch"):
                continue
            got = next(
                printable_result(r)
                for n, r in sorted(entry["bindings"].items())
                if n != SOURCE_PARTICIPANT
            )
            print(f"  {entry['fixture']}", file=sys.stderr)
            print(
                f"    SOURCE   {entry['bindings'][SOURCE_PARTICIPANT]['canonical']}",
                file=sys.stderr,
            )
            label = (
                ",".join(n for n in entry["bindings"] if n != SOURCE_PARTICIPANT)
                if single_source_check
                else "bindings"
            )
            print(f"    {label:<8} {got}", file=sys.stderr)

    if args.require_divergence and summary["diverged_count"] == 0:
        print(
            "error: corpus surfaced zero divergences; regenerate with a richer strategy",
            file=sys.stderr,
        )
        return 1

    # THE conformance gate: bindings that re-serialize the same expression
    # differently do not implement one format.
    if args.fail_on_divergence and summary["diverged_count"] > 0:
        print(
            f"error: {summary['diverged_count']} of {summary['total_fixtures']} corpus "
            "expressions round-trip DIFFERENTLY across bindings",
            file=sys.stderr,
        )
        # Group by the SHAPE of the divergence (which bindings said what), so a
        # single root cause reads as one line instead of 44.
        shapes: Dict[str, List[str]] = {}
        for entry in report:
            if not entry.get("diverged"):
                continue
            by_output: Dict[str, List[str]] = {}
            for name, result in sorted(entry.get("bindings", {}).items()):
                key = json.dumps(result.get("canonical"), sort_keys=True)
                by_output.setdefault(key, []).append(name)
            shape = " | ".join(
                f"{','.join(langs)}={out}" for out, langs in sorted(by_output.items())
            )
            shapes.setdefault(shape, []).append(entry.get("fixture", "?"))
        for shape, fixtures in sorted(shapes.items(), key=lambda kv: -len(kv[1])):
            print(f"  [{len(fixtures)}x] {shape}", file=sys.stderr)
            print(f"        e.g. {', '.join(fixtures[:4])}", file=sys.stderr)
        return 1

    # The SOURCE gate, kept separate from the cross-binding one on purpose: a
    # unanimous disagreement with the fixture is a different fault from the
    # bindings disagreeing with each other, and merging them would make the
    # message lie about which one fired.
    if args.fail_on_source_mismatch and summary["source_mismatch_count"] > 0:
        print(
            f"error: {summary['source_mismatch_count']} of {summary['total_fixtures']} "
            "corpus expressions do not survive serialize(parse(F)) == F in ANY binding "
            "(listed above)",
            file=sys.stderr,
        )
        return 1

    if single_source_check and summary["any_parse_failure_count"]:
        for entry in report:
            result = entry["bindings"][SOURCE_PARTICIPANT]
            if not result["ok"]:
                print(
                    f"error: cannot read SOURCE for {entry['fixture']}: {result['error']}",
                    file=sys.stderr,
                )
        return 1

    return 0


if __name__ == "__main__":
    sys.exit(main())
