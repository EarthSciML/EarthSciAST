#!/usr/bin/env python3
"""Inline-test conformance runner (CONFORMANCE_SPEC.md §5.45).

The generic driver for a conformance tier whose fixtures are **documents that
carry their own `tests` blocks** (esm-spec §6.6). Each binding runs the same
documents through its OWN §6.6 runner under a NAMED compiler and reports, per
assertion, whether it passed and what the actual reduction value was. The runner
then gates two things that are not the same thing:

  * **the authored expectation** — `actual` against the value the document
    declares, by this runner's OWN §6.6.3 predicate at the resolved §6.6.4
    band, with the binding's `passed` required to agree. The document is the
    oracle here, and it is outside every binding; checking it here rather than
    taking `passed` on trust is what keeps a binding with a broken predicate
    from vouching for its own number.
  * **the reference actual** — `actual` against `golden/<id>.json`, the
    reference `interpreter`'s number for the same assertion: Julia's, or the
    Lean model's where the manifest (or the fixture) names `lean`. Neither
    shares code with the compiled or vectorized tiers it gates, so a compiled
    path that reproduces it has been checked against something it does not share
    code with.

Gating both is the point. An assertion whose band is loose enough to admit two
different answers passes for both bindings and still reports the disagreement,
because the goldens do not move.

Why this runner and not `compiler_agreement`'s: that tier compares whole STATE
trajectories keyed by bare column-major element name, so it can only carry an
anchor that names a state element directly. A §6.6.5 `coords` assertion, a
`reduce` assertion, and an assertion on an OBSERVED all name something that is
not a state element, and those are most of what a semantics fixture asserts.
Delegating the assertion to each binding's own inline-test runner is also what
makes the comparison meaningful: that runner IS the thing under test.

An assertion whose answer is NaN, an infinity or a zero of a particular sign is
one the manifest DECLARES, in the fixture's ``cases`` (CONFORMANCE_SPEC
§5.45.7). The declaration, not a reference run, says what the value is, and it
says whether the document's own assertion passes on it.

A third gate is about the BUILD the assertions ran on (CONFORMANCE_SPEC
§5.45.6): the adapter evaluates the right-hand side of each test's whole-model
problem at its initial state, and the runner requires that it could
(``whole_model_rhs``), that every compiler's agrees with the same binding's
interpreter's (``rhs_agreement``), that a repeated call of a compiled one
allocates nothing (``rhs_zero_allocation``), and that the compiled form each
``native`` build chose is the one ``lowering/<binding>.json`` records for it
(``lowering_snapshot``). A build with no record is reported as ``unrecorded``
and does not fail.

Four modes, one harness (mirrors `run-compiler-agreement-conformance.py`):

  * ``--self-test`` — no live bindings. Validates the manifest and both ledgers,
    and checks every COMMITTED golden against the DOCUMENT's own `expected`
    values at each assertion's resolved §6.6.4 tolerance, so a golden minted
    from a broken build cannot sit there agreeing with itself. Then asserts the
    harness REJECTS a value moved off its band, a missing assertion, an error,
    and a refusal from a binding the fixture's `required` map names — while
    REPORTING an unrequired refusal as a named exclusion. The always-on guard.
  * ``--write-golden --bindings julia|lean --compiler interpreter`` — mint
    ``golden/<id>.json`` only for fixtures the manifest assigns to that binding.
    A null value blocks all writes. A failed assertion or non-finite value
    is accepted only when it matches the value and verdict declared in ``cases``.
  * ``--write-lowering --bindings <one> --compiler native`` — rewrite
    ``lowering/<binding>.json`` from that binding's own builds and print what
    changed. The diff is reviewed in the pull request that makes the change.
  * producers (``--bindings julia,rust,python --compiler native``) — dispatch
    each binding's adapter once and gate every fixture.

The Lean model of the spec (formal/) is an OPTIONAL participant, ``lean``:
``$EARTHSCI_INLINE_TESTS_ADAPTER_LEAN`` (or ``earthsci-inline-tests-adapter-lean``
on PATH) enrolls it, and a default run (no ``--bindings``) always includes it.
Unconfigured, it is reported as a named, unrequired exclusion and never fails
the run; configured, it is gated exactly like a REQUIRED binding (an adapter
that crashes, times out or answers ``unavailable`` fails the run), and its
per-fixture refusals are ledgered under ``named_exclusions`` like any other. A
manifest cannot list it in ``bindings_required`` or in a fixture's ``required``
ledger. Where it is the reference, it is held to its own golden bit for bit, and to
the fault of a fault fixture (``scripts/formal-audit.py fixtures`` runs that check
with ``--reference-only``, which leaves out the other fixtures of the tier). The Lean interpreter can cover part of a
fixture via ``lean_assertion_exclusions``, a variable-to-reason map in which a
bare array name covers all its elements. The report
names the excluded assertions and every other assertion must have a result.

The ``jax`` compiler promises no bits (CONFORMANCE_SPEC §5.38.2). Every band it is
held to, a document's or a golden's, is at least ``conformance_lib.compiler_atol``
wide, which is the one place that tolerance is written. Its exclusions are a list
that has to shrink: a fixture under a ``jax`` named exclusion that runs cleanly, or
an assertion under ``jax_assertion_exclusions`` that passes, FAILS the run until the
entry is removed.

Usage:
    python3 scripts/run-inline-tests-conformance.py \\
        --manifest tests/conformance/broadcast_alignment/manifest.json --self-test
    EARTHSCI_INLINE_TESTS_ADAPTER_JULIA="julia pkg/EarthSciAST.jl/scripts/inline_tests_adapter.jl" \\
        python3 scripts/run-inline-tests-conformance.py \\
            --manifest <m> --write-golden --bindings julia --compiler interpreter
    python3 scripts/run-inline-tests-conformance.py --manifest <m> \\
        --bindings julia --compiler native --output conformance-results/<tier>/julia-native.json

Exit codes:
    0  the self-test passed, or every binding answered within tolerance (a named
       refusal and an unavailable OPTIONAL binding are green, and both are named
       in the report and on the console)
    1  a failed assertion, a value off the golden, an unnamed refusal, an error,
       a build property that failed or was not reported and is not excluded,
       an `unavailable` from a required binding, a broken adapter, or a
       self-test failure
    2  a manifest or configuration error (no run attempted)
"""

from __future__ import annotations

import copy
import difflib
import heapq
import json
import math
import subprocess
import sys
import tempfile
from collections.abc import Iterable
from pathlib import Path
from typing import Any, Optional

# The shared harness (adapter discovery, the CLI skeleton, the report writer)
# lives in scripts/conformance_lib.py; hyphenated runner filenames cannot import
# each other, so put scripts/ on sys.path first.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from conformance_lib import (  # noqa: E402 — needs the sys.path bootstrap above
    ALL_BINDINGS,
    KNOWN_BINDINGS,
    NOT_CONFIGURED,
    REPO_ROOT,
    TOLERANCE_CLASSES,
    AdapterHarness,
    ManifestError,
    _eprint,
    build_parser,
    compiler_atol,
    field_name,
    field_scales,
    optional_exclusions,
    gated_as_required,
    optional_participant_controls,
    values_agree,
    with_optional_bindings,
    write_report,
)

DEFAULT_MANIFEST = REPO_ROOT / "tests" / "conformance" / "broadcast_alignment" / "manifest.json"
DEFAULT_OUTPUT = REPO_ROOT / "conformance-results" / "inline_tests" / "report.json"

# The references a tier may mint its goldens from (CONFORMANCE_SPEC §5.45.2): the
# manifest names one in `reference_binding`, and a fixture may name the other for
# itself. The `interpreter` is complete over the evaluable core
# (esm-libraries-spec §2.5.10) and shares no code with the compiled or vectorized
# tiers it gates.
REFERENCE_BINDINGS = ("julia", "lean")
REFERENCE_COMPILER = "interpreter"

# API_SPEC §5.8's closed compiler vocabulary. A value outside it is a typo, and
# a typo must not read like a missing runtime.
COMPILERS = ("interpreter", "native", "xla", "mtk", "sympy", "jax")

# The diagnostic code that says a COMPILER is missing here, as opposed to one
# that cannot run a document. It is only ever the whole-output `unavailable`.
UNAVAILABLE_CODE = "compiler_unavailable"

# The refusals `native` may give by name: the constructs out of its scope
# (events, implicit equations and SDE noise are `unsupported_construct`; a
# spatial operator with no discretization rule is `unlowered_operator`).
# `native` is required for every fixture of every compiler-driven tier in the
# bindings below, so there a named exclusion of it must carry one of these
# codes, or exclude the interpreter as well (the binding runs the document
# under no compiler, which is not a native gap). API_SPEC §5.8.
NATIVE_OUT_OF_SCOPE_CODES = ("unsupported_construct", "unlowered_operator")

# The bindings the native rule binds: the native plan's two. Any other binding
# (Python) may leave native out of a fixture's `required` list, but only under
# a named exclusion, so each of its native gaps stays listed and visible.
NATIVE_STRICT_BINDINGS = ("julia", "rust")

# The compilers whose exclusions must be removed as soon as they stop holding: for
# these a stale exclusion is a failure, not a note.
STALE_EXCLUSION_FAILS = ("jax",)

# The field that lists the assertions of a fixture one participant does not answer
# as the document says, `{variable: reason}`, by the compiler (or, for `lean`, the
# binding) it speaks about.
LEAN_EXCLUSIONS = "lean_assertion_exclusions"
JAX_EXCLUSIONS = "jax_assertion_exclusions"

# The build properties of CONFORMANCE_SPEC §5.45.6, and the bindings each one
# gates with the compilers it is about (`None`: every compiler the fixture's
# `required` map names). A binding joins an entry when its adapter reports
# `builds`; one that is absent is named in the report as not gated.
PROPERTIES: dict[str, dict[str, tuple[str, ...] | None]] = {
    "whole_model_rhs": {"julia": None, "rust": None, "python": None},
    "rhs_agreement": {"julia": None, "rust": None, "python": None},
    "rhs_zero_allocation": {"julia": ("native",), "rust": ("native",)},
    "lowering_snapshot": {"julia": ("native",), "rust": ("native",)},
}

# The compiler `lowering_snapshot` describes, the command that rewrites every
# tier's snapshot of one binding, and how much of one fixture's diff is printed.
LOWERING_COMPILER = "native"
LOWERING_COMMAND = "./scripts/test-conformance.sh --write-lowering {binding}"
LOWERING_DIFF_LINES = 60

# How a report counts each property's records; `ok_no_state` is the part of `ok`
# whose right-hand side has no elements.
PROPERTY_STATUSES = (
    "ok",
    "ok_no_state",
    "fail",
    "excluded",
    "refused",
    "not_required",
    "unrecorded",
)

# The §5.38.2 class `rhs_agreement` compares under where a manifest's
# `tolerances.rhs_class` names no other.
DEFAULT_RHS_CLASS = "algebraic"

# The §6.6.4 default when no level supplies a bound.
DEFAULT_ASSERTION_REL = 1e-6
DEFAULT_ASSERTION_ABS = 0.0


# How a value JSON has no number for is written, by an adapter, a golden and a
# manifest alike (CONFORMANCE_SPEC §5.45.7). A signed zero needs no name: `0.0`
# and `-0.0` are JSON numbers.
NON_FINITE = {"NaN": math.nan, "Infinity": math.inf, "-Infinity": -math.inf}

# === Manifest =============================================================


def tests_root(manifest_path: Path) -> Path:
    """The repository's `tests/` directory, found by walking UP from the
    manifest. Fixture paths are written relative to it, so a tier can reference
    a document another tier already owns without copying it."""
    for parent in manifest_path.resolve().parents:
        if parent.name == "tests":
            return parent
    return REPO_ROOT / "tests"


def _reject_constant(token: str) -> None:
    raise ValueError(f"the bare token {token} is not JSON; write it as the string {token!r}")


def read_json(path: Path) -> Any:
    """`path` as JSON, without the bare `NaN` / `Infinity` tokens Python's
    parser accepts and no other binding's does."""
    with path.open() as f:
        return json.load(f, parse_constant=_reject_constant)


def load_manifest(path: Path) -> dict:
    try:
        manifest = read_json(path)
    except (OSError, ValueError) as e:
        raise ManifestError(f"failed to load manifest {path}: {e}") from e
    if not isinstance(manifest, dict):
        raise ManifestError(f"{path}: top-level must be a JSON object")
    if manifest.get("runner") != "inline_tests":
        raise ManifestError(
            f"{path}: this runner drives a manifest whose `runner` is "
            f"'inline_tests'; got {manifest.get('runner')!r}"
        )
    for key in ("category", "version", "description"):
        if not isinstance(manifest.get(key), str):
            raise ManifestError(f"{path}: {key} must be a string")
    if manifest.get("reference_binding") not in REFERENCE_BINDINGS:
        raise ManifestError(
            f"{path}: reference_binding must be one of {REFERENCE_BINDINGS} "
            f"(CONFORMANCE_SPEC §5.45.2)"
        )
    if manifest.get("reference_compiler") != REFERENCE_COMPILER:
        raise ManifestError(
            f"{path}: reference_compiler must be {REFERENCE_COMPILER!r} (CONFORMANCE_SPEC §5.45.2)"
        )
    required = manifest.get("bindings_required")
    if not isinstance(required, list) or not required:
        raise ManifestError(f"{path}: bindings_required must be a non-empty array")
    for b in required:
        if b not in KNOWN_BINDINGS:
            raise ManifestError(f"{path}: bindings_required names unknown binding {b!r}")
    _validate_scope_excluded(path, manifest.get("scope_excluded", {}), required)
    tol = manifest.get("tolerances")
    if not isinstance(tol, dict):
        raise ManifestError(f"{path}: tolerances must be an object")
    for key in ("golden_rtol", "golden_atol"):
        if not isinstance(tol.get(key), (int, float)):
            raise ManifestError(f"{path}: tolerances.{key} must be a number")
    if tol.get("rhs_class", DEFAULT_RHS_CLASS) not in TOLERANCE_CLASSES:
        raise ManifestError(
            f"{path}: tolerances.rhs_class {tol['rhs_class']!r} is not a "
            f"CONFORMANCE_SPEC §5.38.2 class {tuple(TOLERANCE_CLASSES)}"
        )

    fixtures = manifest.get("fixtures")
    if not isinstance(fixtures, list) or not fixtures:
        raise ManifestError(f"{path}: fixtures must be a non-empty array")
    seen: set[str] = set()
    for fx in fixtures:
        if not isinstance(fx, dict):
            raise ManifestError(f"{path}: every fixture must be an object")
        fid = fx.get("id")
        if not isinstance(fid, str) or not fid:
            raise ManifestError(f"{path}: every fixture needs a non-empty string id")
        if fid in seen:
            raise ManifestError(f"{path}: duplicate fixture id {fid!r}")
        seen.add(fid)
        for key in ("path", "model"):
            if not isinstance(fx.get(key), str) or not fx[key]:
                raise ManifestError(f"{path}: fixtures[{fid}].{key} must be a non-empty string")
        if fx.setdefault("reference_binding", manifest["reference_binding"]) not in (
            REFERENCE_BINDINGS
        ):
            raise ManifestError(
                f"{path}: fixtures[{fid}].reference_binding must be one of {REFERENCE_BINDINGS}"
            )
        _validate_golden_field(path, fid, fx)
        _validate_cases(path, fid, fx)
        _validate_ledgers(path, fid, fx, required, manifest.get("scope_excluded", {}))
        _validate_property_exclusions(path, fid, fx)
        for key in (LEAN_EXCLUSIONS, JAX_EXCLUSIONS):
            scope = fx.get(key, {})
            if not isinstance(scope, dict) or any(
                not name or not isinstance(reason, str) or not reason.strip()
                for name, reason in scope.items()
            ):
                raise ManifestError(f"{path}: fixtures[{fid}].{key} must map variables to reasons")
    return manifest


def _validate_golden_field(path: Path, fid: str, fx: dict) -> None:
    """`golden` names the committed reference file, or is `null` for the ONE
    case the reference cannot produce: a fixture the reference `interpreter`
    itself REFUSES.

    Such a fixture is not ungated — its assertions are still gated against the
    DOCUMENT's own `expected`, which is an oracle outside every binding — but it
    carries no cross-compiler drift check, and that has to be stated rather than
    inferred from a missing file. So `null` requires a written
    `golden_absent_reason` AND a named exclusion for the reference binding: if
    the reference can run the fixture, there is no excuse for not minting from
    it."""
    g = fx.get("golden")
    fault = fx.get("expected_fault")
    if "authored_oracle" in fx:
        oracle = fx["authored_oracle"]
        if not isinstance(oracle, str) or not oracle.strip() or g is not None or fault is not None:
            raise ManifestError(
                f"{path}: fixtures[{fid}].authored_oracle documents the source of "
                "the expected values and requires a null golden and no expected fault"
            )
        return
    if fault is not None:
        # A fault fixture's conforming outcome is the fault itself, so there is
        # no reference number to mint, and nothing to excuse.
        if (
            not isinstance(fault, dict)
            or not isinstance(fault.get("code"), str)
            or not fault["code"]
        ):
            raise ManifestError(
                f"{path}: fixtures[{fid}].expected_fault must be an object with a non-empty `code`"
            )
        spellings = fault.get("binding_codes", {})
        if not isinstance(spellings, dict) or any(
            b not in KNOWN_BINDINGS or not isinstance(c, str) or not c for b, c in spellings.items()
        ):
            raise ManifestError(
                f"{path}: fixtures[{fid}].expected_fault.binding_codes must map known "
                f"bindings to non-empty codes"
            )
        if g is not None:
            raise ManifestError(
                f"{path}: fixtures[{fid}] declares expected_fault and a golden. A fixture whose "
                f"conforming outcome is a fault has no reference number."
            )
        return
    if isinstance(g, str) and g:
        return
    if g is not None:
        raise ManifestError(f"{path}: fixtures[{fid}].golden must be a non-empty string or null")
    if not isinstance(fx.get("golden_absent_reason"), str) or not fx["golden_absent_reason"]:
        raise ManifestError(
            f"{path}: fixtures[{fid}] has no golden and no golden_absent_reason. "
            f"A missing reference is a statement, and it has to be written down."
        )
    if not any(
        ex.get("binding") == fx["reference_binding"] for ex in (fx.get("named_exclusions") or [])
    ):
        raise ManifestError(
            f"{path}: fixtures[{fid}] has no golden, but nothing records the "
            f"{fx['reference_binding']} reference refusing it. The only reason a fixture may "
            f"carry no golden is that the reference cannot produce one."
        )


def _validate_cases(path: Path, fid: str, fx: dict) -> None:
    """`cases` declares the assertions whose answer an ordinary golden cannot
    carry (CONFORMANCE_SPEC §5.45.7), one `{test_id, assertion_idx, variable,
    actual, passed}` each. What a case says about the document is checked
    against it by `authored_assertions`."""
    entries = fx.get("cases", [])
    where = f"{path}: fixtures[{fid}].cases"
    if not isinstance(entries, list):
        raise ManifestError(f"{where} must be an array")
    if entries and fx.get("expected_fault") is not None:
        raise ManifestError(f"{where} declares values for a fixture whose outcome is a fault")
    seen: set[tuple] = set()
    for case in entries:
        if not isinstance(case, dict):
            raise ManifestError(f"{where} holds a non-object")
        idx = case.get("assertion_idx")
        if (
            not isinstance(case.get("test_id"), str)
            or not isinstance(case.get("variable"), str)
            or isinstance(idx, bool)
            or not isinstance(idx, int)
        ):
            raise ManifestError(f"{where}: {case!r} needs test_id, assertion_idx and variable")
        name = f"{where}: {case['test_id']}#{idx}"
        if _key(case) in seen:
            raise ManifestError(f"{name} is declared twice")
        seen.add(_key(case))
        try:
            actual = _num(case.get("actual"))
        except (TypeError, ValueError) as e:
            raise ManifestError(
                f"{name}: `actual` must be a number or one of {tuple(NON_FINITE)}: {e}"
            ) from e
        if actual == 0 and not isinstance(case["actual"], float):
            raise ManifestError(f"{name}: a zero is declared with its sign, as 0.0 or -0.0")
        if not isinstance(case.get("passed"), bool):
            raise ManifestError(f"{name}: `passed` must be a JSON boolean")
        if case["passed"] and math.isfinite(actual) and actual != 0:
            raise ManifestError(
                f"{name}: a passing assertion on a finite non-zero value is an ordinary one; "
                f"its golden carries it"
            )


def declared_cases(fx: dict) -> dict[tuple[str, int], dict]:
    return {_key(case): case for case in fx.get("cases") or []}


def has_golden(fx: dict) -> bool:
    return isinstance(fx.get("golden"), str) and bool(fx["golden"])


def expected_fault_code(fx: dict, binding: str | None = None) -> str | None:
    """The run-time fault a fixture REQUIRES, or None.

    A fault fixture (CONFORMANCE_SPEC §5.45.3) passes only when the binding
    declines to answer with exactly this code: its authored `expected` values are
    the LAUNDERED answer a non-conforming binding would give, so a binding that
    answers its assertions, even correctly by its own predicate, is red.

    `expected_fault.binding_codes` names the code a binding spells the SAME
    fault with, where its own vocabulary differs (Julia's build-time
    `E_TREEWALK_ARRAY_SHAPE_MISMATCH` is the twin of `array_shape_mismatch`);
    `binding` picks that spelling."""
    fault = fx.get("expected_fault")
    if not isinstance(fault, dict):
        return None
    return (fault.get("binding_codes") or {}).get(binding, fault["code"])


# What a compiler that gives a fault fixture no code reported: a value for at
# least one assertion, or a failure of every assertion with no value. The first
# is the worse, so a named exclusion from the fault records which.
CODELESS_FAULT_OUTCOMES = {
    "evaluated": "answered its assertions",
    "uncoded_failure": "failed its assertions without a value or a coded diagnostic",
}


def codeless_fault_outcome(produced: dict, authored: list[dict]) -> str | None:
    """Classify only complete, well-formed assertion reports."""
    rows = produced.get("assertions")
    if produced.get("status") == "refused" or "error" in produced:
        return None
    if not isinstance(rows, list) or not rows:
        return None
    remaining = {_key(a): a for a in authored}
    outcome = "uncoded_failure"
    for row in rows:
        if (
            not isinstance(row, dict)
            or not isinstance(row.get("test_id"), str)
            or type(row.get("assertion_idx")) is not int
            or not isinstance(row.get("passed"), bool)
            or "actual" not in row
        ):
            return None
        want = remaining.pop(_key(row), None)
        if want is None or row.get("variable") != want["variable"]:
            return None
        if row["actual"] is None:
            if row["passed"]:
                return None
        else:
            try:
                _num(row["actual"])
            except (TypeError, ValueError, OverflowError):
                return None
            outcome = "evaluated"
    return None if remaining else outcome


def scope_exclusion(scope: dict, binding: str, compiler: str) -> str | None:
    """Why this tier does not run ``compiler`` of ``binding`` at all, or None.

    ``scope_excluded[binding]`` is a reason, which takes the whole binding out of
    the tier, or ``{"compilers": [...], "reason": "..."}``, which takes out those
    compilers and leaves the binding's others in."""
    entry = scope.get(binding)
    if isinstance(entry, dict):
        return entry["reason"] if compiler in entry["compilers"] else None
    return entry


def _validate_scope_excluded(path: Path, scope: Any, bindings_required: list) -> None:
    if not isinstance(scope, dict):
        raise ManifestError(f"{path}: scope_excluded must be an object")
    for b, entry in scope.items():
        whole = isinstance(entry, str) and bool(entry)
        if whole and b in bindings_required:
            raise ManifestError(f"{path}: {b!r} is both required and scope-excluded")
        if whole:
            continue
        if (
            not isinstance(entry, dict)
            or not isinstance(entry.get("reason"), str)
            or not entry["reason"]
            or not isinstance(entry.get("compilers"), list)
            or not entry["compilers"]
            or any(c not in COMPILERS for c in entry["compilers"])
        ):
            raise ManifestError(
                f"{path}: scope_excluded[{b}] must be a reason, or an object with a "
                f"non-empty `compilers` list from API_SPEC §5.8's vocabulary and a `reason`"
            )


def _validate_ledgers(
    path: Path, fid: str, fx: dict, bindings_required: list, scope: dict | None = None
) -> None:
    """The two ledgers a fixture carries, and the one contradiction between
    them that must be a manifest error rather than a run-time surprise.

    ``required`` (binding -> the compilers that MUST run THIS document) and
    ``named_exclusions`` (binding + compiler -> the refusal that is expected,
    with its code) answer opposite questions, so a fixture that both REQUIRES
    and EXCLUDES the same pair says two things at once. Catching it here means
    the contradiction is reported once, by the always-on self-test, rather than
    as a confusing red in whichever stage happens to run first.

    On a fault fixture a named exclusion says the opposite: the pair does NOT
    decline the document with the fault. Its ``code`` is what the pair declines
    with instead; without one, ``outcome`` says which of
    ``CODELESS_FAULT_OUTCOMES`` it reports."""
    is_fault = fx.get("expected_fault") is not None
    req = fx.get("required")
    if not isinstance(req, dict):
        raise ManifestError(f"{path}: fixtures[{fid}].required must be an object")
    for b in bindings_required:
        if b not in req:
            raise ManifestError(
                f"{path}: fixtures[{fid}].required has no entry for required binding {b!r}; "
                f"an empty list is how a fixture says 'no compiler of this binding runs it'"
            )
    for b, compilers in req.items():
        if b not in KNOWN_BINDINGS:
            # Not ALL_BINDINGS: an optional participant (`lean`) is never
            # required, so naming it here would be a ledger nothing enforces.
            raise ManifestError(f"{path}: fixtures[{fid}].required names unknown binding {b!r}")
        if not isinstance(compilers, list):
            raise ManifestError(f"{path}: fixtures[{fid}].required[{b}] must be an array")
        for c in compilers:
            if c not in COMPILERS:
                raise ManifestError(
                    f"{path}: fixtures[{fid}].required[{b}] names {c!r}, which is outside "
                    f"API_SPEC §5.8's vocabulary {COMPILERS}"
                )
            if scope_exclusion(scope or {}, b, c) is not None:
                raise ManifestError(
                    f"{path}: fixtures[{fid}].required[{b}] names {c!r}, which scope_excluded "
                    f"takes out of the tier"
                )

    for ex in fx.get("named_exclusions") or []:
        if not isinstance(ex, dict):
            raise ManifestError(f"{path}: fixtures[{fid}].named_exclusions holds a non-object")
        b = ex.get("binding")
        if b not in ALL_BINDINGS:
            raise ManifestError(
                f"{path}: fixtures[{fid}] named exclusion names unknown binding {b!r}"
            )
        compilers = ex.get("compilers")
        if not isinstance(compilers, list) or not compilers:
            raise ManifestError(
                f"{path}: fixtures[{fid}] named exclusion for {b!r} must list compilers"
            )
        codeless = is_fault and "code" not in ex
        if codeless != ("outcome" in ex) or (
            codeless and ex["outcome"] not in CODELESS_FAULT_OUTCOMES
        ):
            raise ManifestError(
                f"{path}: fixtures[{fid}] named exclusion for {b!r} needs a code or, on a "
                f"fault fixture only, an outcome of {tuple(CODELESS_FAULT_OUTCOMES)}, never both"
            )
        for key in ("reason",) if codeless else ("code", "reason"):
            if not isinstance(ex.get(key), str) or not ex[key]:
                raise ManifestError(
                    f"{path}: fixtures[{fid}] named exclusion for {b!r} needs a {key}"
                )
        if ex.get("code") == UNAVAILABLE_CODE:
            raise ManifestError(
                f"{path}: fixtures[{fid}] named exclusion for {b!r} records "
                f"{UNAVAILABLE_CODE!r}. That is a fact about the BINDING, answered as the "
                f"whole-output `unavailable` and gated by `bindings_required`; a "
                f"per-fixture ledger entry for it would merge the two ledgers."
            )
        for c in compilers:
            if c not in COMPILERS:
                raise ManifestError(
                    f"{path}: fixtures[{fid}] named exclusion for {b!r} names compiler {c!r}, "
                    f"which is outside API_SPEC §5.8's vocabulary"
                )
            if c in (req.get(b) or []):
                raise ManifestError(
                    f"{path}: fixtures[{fid}] both REQUIRES and EXCLUDES {b}/{c}. "
                    f"`required` says that compiler must run this document; a named "
                    f"exclusion says it refuses it. One of the two is stale."
                )
        if is_fault and ex.get("code") == expected_fault_code(fx, b):
            raise ManifestError(
                f"{path}: fixtures[{fid}] excludes {b!r} from the fault with the fault's own code "
                f"{ex['code']!r}. A compiler that declines with it belongs in `required`."
            )
        if (
            not is_fault
            and b in NATIVE_STRICT_BINDINGS
            and "native" in compilers
            and "interpreter" not in compilers
            and ex["code"] not in NATIVE_OUT_OF_SCOPE_CODES
        ):
            raise ManifestError(
                f"{path}: fixtures[{fid}] names a {b}/native exclusion with code "
                f"{ex['code']!r}. {b} native is required for every fixture; it may refuse "
                f"only the out-of-scope constructs, by code {NATIVE_OUT_OF_SCOPE_CODES}"
            )

    for b in bindings_required:
        if "native" in (req.get(b) or []) or scope_exclusion(scope or {}, b, "native") is not None:
            continue
        if excluded_reason(fx, b, "native") is None:
            raise ManifestError(
                f"{path}: fixtures[{fid}].required[{b}] does not list native. Only a named "
                f"exclusion may leave it out"
                + (
                    f", and for {b}, one with an out-of-scope code {NATIVE_OUT_OF_SCOPE_CODES} "
                    f"(or one that excludes the interpreter too): native is required for "
                    f"every fixture of every compiler-driven tier"
                    if b in NATIVE_STRICT_BINDINGS and not is_fault
                    else ""
                )
            )


def property_covers(prop: str, binding: str, compiler: str) -> bool:
    """Whether `prop` is about this compiler, in a binding whose adapter reports
    it. The interpreter is what `rhs_agreement` compares against, so it is never
    the side compared."""
    if binding not in PROPERTIES[prop]:
        return False
    if prop == "rhs_agreement" and compiler == REFERENCE_COMPILER:
        return False
    compilers = PROPERTIES[prop][binding]
    return compilers is None or compiler in compilers


def property_applies(prop: str, fx: dict, binding: str, compiler: str) -> bool:
    """Whether `prop` gates this fixture: it covers the compiler, and the
    fixture's `required` map says every compiler it needs must run the document
    (`rhs_agreement` needs the interpreter as well)."""
    needed = {compiler, REFERENCE_COMPILER} if prop == "rhs_agreement" else {compiler}
    required = (fx.get("required") or {}).get(binding) or []
    return property_covers(prop, binding, compiler) and needed <= set(required)


def _validate_property_exclusions(path: Path, fid: str, fx: dict) -> None:
    """`property_exclusions` has `named_exclusions`' shape with `property` in
    place of `code`. An entry for a property that does not gate the binding and
    compiler excuses nothing, so it is an error rather than a silent no-op."""
    entries = fx.get("property_exclusions", [])
    if not isinstance(entries, list):
        raise ManifestError(f"{path}: fixtures[{fid}].property_exclusions must be an array")
    seen: set[tuple] = set()
    for ex in entries:
        where = f"{path}: fixtures[{fid}].property_exclusions"
        if not isinstance(ex, dict):
            raise ManifestError(f"{where} holds a non-object")
        prop, binding, compilers = ex.get("property"), ex.get("binding"), ex.get("compilers")
        if prop not in PROPERTIES:
            raise ManifestError(f"{where} names unknown property {prop!r}; {tuple(PROPERTIES)}")
        if not isinstance(compilers, list) or not compilers:
            raise ManifestError(f"{where}: the {prop} entry for {binding!r} must list compilers")
        if not isinstance(ex.get("reason"), str) or not ex["reason"].strip():
            raise ManifestError(f"{where}: the {prop} entry for {binding!r} needs a reason")
        for c in compilers:
            if not property_applies(prop, fx, binding, c):
                raise ManifestError(
                    f"{where} excludes {prop} for {binding}/{c}, which it does not gate"
                )
            if (prop, binding, c) in seen:
                raise ManifestError(f"{where} excludes {prop} for {binding}/{c} twice")
            seen.add((prop, binding, c))


def property_exclusion(fx: dict, prop: str, binding: str, compiler: str) -> str | None:
    """The reason this property is excluded here, or None."""
    for ex in fx.get("property_exclusions") or []:
        if (ex["property"], ex["binding"]) == (prop, binding) and compiler in ex["compilers"]:
            return ex["reason"]
    return None


def excluded_reason(fx: dict, binding: str, compiler: str) -> dict | None:
    """The named exclusion covering this (binding, compiler), or None."""
    for ex in fx.get("named_exclusions") or []:
        if ex.get("binding") == binding and compiler in (ex.get("compilers") or []):
            return ex
    return None


def reference_fixtures(manifest: dict, bindings: list[str]) -> list[dict]:
    """The fixtures whose reference is the ONE binding named."""
    return [fx for fx in manifest["fixtures"] if bindings == [fx["reference_binding"]]]


# === The documents and their authored expectations ========================


def fixture_path(manifest_path: Path, fx: dict) -> Path:
    """Resolve a fixture's `.esm`: relative to the manifest's own directory
    first (a document the tier authored), then relative to `tests/` (a document
    another tier already owns)."""
    rel = fx["path"]
    local = (manifest_path.parent / rel).resolve()
    if local.is_file():
        return local
    return (tests_root(manifest_path) / rel).resolve()


def golden_path(manifest_path: Path, fx: dict) -> Path:
    return (manifest_path.parent / fx["golden"]).resolve()


def _num(v: Any) -> float:
    """A number the way an adapter may have written it. A non-finite travels as
    its `NON_FINITE` string, so a regression fails its own assertion by name
    instead of arriving as a silent `null`. No other string is a number.

    A JSON `null` and a JSON boolean are NOT numbers and raise `TypeError`:
    Python would read `true` as `1.0`, and a value that is the wrong KIND must
    not be graded as though it were the right number."""
    if v is None or isinstance(v, bool):
        raise TypeError(f"{v!r} is not a number")
    if isinstance(v, str):
        if v not in NON_FINITE:
            raise ValueError(f"{v!r} is neither a number nor one of {tuple(NON_FINITE)}")
        return NON_FINITE[v]
    return float(v)


def json_number(x: float) -> float | str:
    """The inverse of `_num`: a finite value itself, or its `NON_FINITE` name."""
    if math.isfinite(x):
        return x
    return "NaN" if math.isnan(x) else "Infinity" if x > 0 else "-Infinity"


def _document_number(v: Any) -> float:
    if isinstance(v, bool) or not isinstance(v, (int, float)) or not math.isfinite(v):
        raise ValueError(f"{v!r} is not a finite number")
    return float(v)


def authored_assertions(manifest_path: Path, fx: dict) -> list[dict]:
    """Every assertion the DOCUMENT declares for the fixture's model, flattened
    to `{test_id, assertion_idx, variable, expected, rtol, atol, declared}`,
    `declared` being the manifest's `cases` entry for it or `None`.

    `assertion_idx` is 1-based within its test, which is the numbering every
    binding's §6.6 runner reports. Tolerance resolves per FIELD through
    assertion -> test -> model -> the §6.6.4 default, so an assertion that pins
    only `abs` still inherits the model's `rel` (CONFORMANCE_SPEC §5.21)."""
    path = fixture_path(manifest_path, fx)
    try:
        doc = read_json(path)
    except (OSError, ValueError) as e:
        raise ManifestError(f"fixture {fx['id']}: cannot read {path}: {e}") from e
    models = doc.get("models") or {}
    model = models.get(fx["model"])
    if not isinstance(model, dict):
        raise ManifestError(f"fixture {fx['id']}: {path} has no model {fx['model']!r}")
    model_tol = model.get("tolerance") or {}
    cases = declared_cases(fx)
    out: list[dict] = []
    for test in model.get("tests") or []:
        test_tol = test.get("tolerance") or {}
        for i, a in enumerate(test.get("assertions") or [], start=1):
            a_tol = a.get("tolerance") or {}
            where = f"fixture {fx['id']}: {test.get('id')}#{i}"
            try:
                expected = _document_number(a.get("expected"))
                rtol = _document_number(_resolve_bound("rel", a_tol, test_tol, model_tol))
                atol = _document_number(_resolve_bound("abs", a_tol, test_tol, model_tol))
            except (ValueError, OverflowError) as e:
                raise ManifestError(
                    f"{where}: `expected` and every tolerance bound must be numbers "
                    f"(esm-schema `Assertion`): {e}"
                ) from e
            out.append(
                {
                    "test_id": str(test.get("id")),
                    "assertion_idx": i,
                    "variable": str(a.get("variable", "expression")),
                    "expected": expected,
                    "rtol": rtol,
                    "atol": atol,
                    "declared": cases.pop((str(test.get("id")), i), None),
                }
            )
            _check_case_against_document(where, out[-1])
    if cases:
        raise ManifestError(
            f"fixture {fx['id']}: `cases` declares {sorted(cases)}, which the document does not"
        )
    if not out:
        raise ManifestError(
            f"fixture {fx['id']}: model {fx['model']!r} in {path} declares no inline "
            f"assertions, so there is nothing for this tier to gate"
        )
    variables = {a["variable"] for a in out}
    for key in (LEAN_EXCLUSIONS, JAX_EXCLUSIONS):
        scope = fx.get(key, {})
        used = {v: exclusion_key(scope, v) for v in variables}
        unknown = scope.keys() - set(used.values())
        if unknown or None not in used.values():
            raise ManifestError(
                f"fixture {fx['id']}: {key} leaves no assertions "
                f"or names unknown variables {sorted(unknown)}"
            )
    return out


def _check_case_against_document(where: str, a: dict) -> None:
    case = a["declared"]
    if case is None:
        return
    if case["variable"] != a["variable"]:
        raise ManifestError(
            f"{where}: `cases` names {case['variable']!r}, the document {a['variable']!r}"
        )
    if within(_num(case["actual"]), a["expected"], a["rtol"], a["atol"]) is not case["passed"]:
        raise ManifestError(
            f"{where}: `cases` declares passed={case['passed']} for {case['actual']!r}, which "
            f"esm-spec §6.6.3 does not give against expected {a['expected']!r}"
        )


def exclusion_key(scope: dict[str, str], variable: str) -> str | None:
    """The key of ``scope`` that covers ``variable``: its own spelling, or the bare
    name of the array it is an element of."""
    return next((k for k in (variable, variable.partition("[")[0]) if k in scope), None)


def assertion_exclusions(fx: dict, binding: str, compiler: str) -> dict[str, str]:
    """The `{variable: reason}` map of assertions this participant is not held to."""
    if binding == "lean" and compiler == "interpreter":
        return fx.get(LEAN_EXCLUSIONS, {})
    if compiler == "jax":
        return fx.get(JAX_EXCLUSIONS, {})
    return {}


def assertion_scales(rows: Iterable[dict], value: str) -> dict[tuple[str, str], float]:
    """The largest magnitude the assertions of one test carry in ``value``, per
    ``(test_id, field)``: the scale a per-compiler tolerance floor is taken from."""
    by_test: dict[str, dict[str, float]] = {}
    for i, row in enumerate(rows):
        try:
            number = _num(row.get(value))
        except (TypeError, ValueError):
            continue
        # The index keeps two assertions on one element (two times, two reductions) apart.
        by_test.setdefault(str(row["test_id"]), {})[f"{row.get('variable')}[{i}]"] = number
    return {
        (test, field): scale
        for test, values in by_test.items()
        for field, scale in field_scales(values).items()
    }


def _resolve_bound(field: str, a_tol: dict, test_tol: dict, model_tol: dict) -> Any:
    """One §6.6.4 bound, resolved PER FIELD through assertion -> test -> model
    -> the implementation default. Only an ABSENT key falls through: an explicit
    `0` is a declaration ("no bound of this kind") and stops the chain, and a
    JSON `null` is read as absent, which §6.6.4 requires of a runtime that
    accepts one."""
    for level in (a_tol, test_tol, model_tol):
        if level.get(field) is not None:
            return level[field]
    return DEFAULT_ASSERTION_REL if field == "rel" else DEFAULT_ASSERTION_ABS


def _key(entry: dict) -> tuple[str, int]:
    return (str(entry["test_id"]), int(entry["assertion_idx"]))


def within(got: float, want: float, rtol: float, atol: float) -> bool:
    """The esm-spec §6.6.3 pass predicate, as the spec states it:

        actual == expected  OR  (both finite AND |a - e| <= max(abs, rel * max(|a|, |e|)))

    Finiteness is judged BEFORE tolerance, so no bound admits an infinity or a
    NaN; the equality clause is what lets the same infinity match, and what
    makes a `{rel: 0, abs: 0}` band an exact comparison. The relative scale is
    symmetric in the two values and carries no epsilon floor. The golden band
    uses the same predicate at the tier's own `golden_rtol` / `golden_atol`."""
    if got == want:
        return True
    if not (math.isfinite(got) and math.isfinite(want)):
        return False
    return abs(got - want) <= max(atol, rtol * max(abs(got), abs(want)))


def is_declared_value(got: float, want: float, rtol: float, atol: float) -> bool:
    """Whether `got` is the value a `cases` entry declares: a NaN for a NaN
    (whose sign and payload the wire does not carry), a zero of the same sign
    for a zero, and otherwise the same infinity or a finite value in the band."""
    if math.isnan(want):
        return math.isnan(got)
    if want == 0:
        return got == 0 and math.copysign(1.0, got) == math.copysign(1.0, want)
    return within(got, want, rtol, atol)


# === Gating ===============================================================


def compare_fixture(
    fx: dict,
    produced: Any,
    golden: dict | None,
    authored: list[dict],
    rtol: float,
    atol: float,
    binding: str,
    compiler: str,
) -> dict:
    """Gate one fixture's answer from one binding under one compiler.

    `golden` is `None` for the one case the reference cannot produce — a
    fixture the reference `interpreter` itself refuses. The authored expectation is
    then the whole gate, which is still an oracle outside every binding; what is
    missing is the cross-compiler drift check, and the manifest says so in
    `golden_absent_reason`."""
    if not isinstance(produced, dict):
        return {"status": "invalid", "problems": ["adapter entry is not an object"]}

    status = produced.get("status")
    fault = expected_fault_code(fx, binding)
    if fault is not None:
        code = str(produced.get("code") or "")
        outcome = codeless_fault_outcome(produced, authored)
        if status == "refused" and code == fault:
            record = {"status": "ok", "outcome": "expected_fault", "code": code}
            if excluded_reason(fx, binding, compiler) is not None:
                record["stale_exclusion"] = (
                    f"{binding}/{compiler} is excluded from the fault {fault!r} but declines with "
                    f"it; the ledger entry is stale and should be trimmed"
                )
            return record
        if status == "refused":
            what = f"refused with {code!r}"
        elif "error" in produced:
            what = f"errored ({produced['error']})"
        else:
            what = CODELESS_FAULT_OUTCOMES.get(outcome, "reported no assertions")
        ex = excluded_reason(fx, binding, compiler)
        if ex is not None and "error" not in produced:
            # The pair is known not to give the fault. What it does instead, a
            # code or an outcome without one, is part of what the ledger
            # records. An adapter error says nothing about the document, so it
            # stays red.
            if not (
                status == "refused"
                and code == ex.get("code")
                or not code
                and outcome is not None
                and outcome == ex.get("outcome")
            ):
                return {
                    "status": "fail",
                    "problems": [
                        f"{binding}/{compiler} {what}; its named exclusion from the fault "
                        f"{fault!r} records "
                        + (f"the code {ex['code']!r}" if "code" in ex else f"{ex['outcome']!r}")
                        + ". The outcome moved; the ledger did not."
                    ],
                    "code": code,
                }
            return {
                "status": "ok",
                "outcome": "named_exclusion",
                "code": code or outcome,
                "reason": f"{ex['reason']} It {what}.",
            }
        held = compiler in ((fx.get("required") or {}).get(binding) or []) or (
            (binding, compiler) == (fx["reference_binding"], REFERENCE_COMPILER)
        )
        if ex is None and not held:
            # Only the reference and the compilers the fixture's `required` ledger
            # names are held to the fault. What an unrequired participant without a named
            # exclusion did is reported, and gates nothing.
            return {
                "status": "ok",
                "outcome": "fault_not_required",
                "code": code,
                "note": (
                    f"{binding}/{compiler} {what} instead of the fault {fault!r}; it is "
                    f"not in this fixture's `required` ledger, so it is not held to it"
                ),
            }
        return {
            "status": "fail",
            "problems": [
                f"{binding}/{compiler} {what}; this fixture requires the fault {fault!r} "
                f"(CONFORMANCE_SPEC §5.45.3). A finite answer to it is a laundered read."
            ],
            "code": code,
        }
    if status == "refused":
        ex = excluded_reason(fx, binding, compiler)
        code = str(produced.get("code") or "")
        reason = str(produced.get("reason") or "")
        if code == UNAVAILABLE_CODE:
            return {
                "status": "invalid",
                "problems": [
                    f"{binding}/{compiler} answered {UNAVAILABLE_CODE!r} for this ONE fixture "
                    f"({reason}). A missing compiler is a fact about the binding and is the "
                    f"WHOLE adapter output `unavailable` (CONFORMANCE_SPEC §5.45.3), which is "
                    f"what the `bindings_required` ledger is consulted on; the adapter is "
                    f"broken."
                ],
                "code": code,
                "reason": reason,
            }
        if ex is None:
            return {
                "status": "refused_unnamed",
                "problems": [
                    f"{binding}/{compiler} refused this fixture with {code!r} ({reason}), and "
                    f"no named exclusion covers it. A refusal is a NAMED exclusion or a "
                    f"failure; it is never a silent skip."
                ],
                "code": code,
                "reason": reason,
            }
        if ex["code"] != code:
            return {
                "status": "refused_wrong_code",
                "problems": [
                    f"{binding}/{compiler} refused with {code!r}, but the named exclusion "
                    f"records {ex['code']!r}. The refusal moved; the ledger did not."
                ],
                "code": code,
                "reason": reason,
            }
        return {
            "status": "ok",
            "outcome": "named_exclusion",
            "code": code,
            "reason": reason,
            "ledger_reason": ex["reason"],
        }

    if "error" in produced:
        return {"status": "error", "problems": [str(produced["error"])]}

    entries = produced.get("assertions")
    if not isinstance(entries, list):
        return {"status": "invalid", "problems": ["adapter entry carries no `assertions` array"]}

    ex = excluded_reason(fx, binding, compiler)
    by_key = {}
    problems: list[str] = []
    for e in entries:
        if not isinstance(e, dict) or "test_id" not in e or "assertion_idx" not in e:
            problems.append(f"malformed assertion entry {e!r}")
            continue
        by_key[_key(e)] = e

    golden_by_key = {}
    for g in (golden or {}).get("assertions") or []:
        if isinstance(g, dict) and "test_id" in g and "assertion_idx" in g:
            golden_by_key[_key(g)] = g
        else:
            problems.append(f"malformed golden entry {g!r}")
    scope = assertion_exclusions(fx, binding, compiler)
    excluded = [
        {
            "test_id": a["test_id"],
            "assertion_idx": a["assertion_idx"],
            "variable": a["variable"],
            "reason": scope[exclusion_key(scope, a["variable"])],
        }
        for a in authored
        if exclusion_key(scope, a["variable"])
    ]
    authored_by_key = {_key(a): a for a in authored if exclusion_key(scope, a["variable"]) is None}

    # A `lean` exclusion means the interpreter reports nothing for the assertion. A
    # compiler reports every assertion, so an excluded one that now passes shows
    # that its entry has to go.
    if compiler in STALE_EXCLUSION_FAILS:
        for a in excluded:
            got = by_key.pop((a["test_id"], a["assertion_idx"]), None)
            if got is None or got.get("passed") is True:
                problems.append(
                    f"{a['test_id']}#{a['assertion_idx']} ({a['variable']}): excluded for "
                    f"{compiler} in `{JAX_EXCLUSIONS}`, but the adapter "
                    f"{'reported no result' if got is None else 'passed it; remove the entry'}"
                )

    expected_scales = assertion_scales(authored, "expected")
    golden_scales = assertion_scales(golden_by_key.values(), "actual")

    checked = 0
    for key, want in authored_by_key.items():
        field = (key[0], field_name(want["variable"]))
        label = f"{key[0]}#{key[1]} ({want['variable']})"
        got = by_key.get(key)
        if got is None:
            problems.append(f"{key[0]}#{key[1]}: the adapter reported no result")
            continue
        passed = got.get("passed")
        if not isinstance(passed, bool):
            problems.append(f"{label}: `passed` is {passed!r}, not a JSON boolean")
            continue
        raw = got.get("actual")
        case = want["declared"]
        if case is not None and passed is not case["passed"]:
            problems.append(
                f"{label}: the binding reported passed={passed} on actual {raw!r}; the manifest "
                f"declares {case['actual']!r}, on which the assertion is "
                f"passed={case['passed']}: {got.get('message', '')}"
            )
            continue
        if (
            case is None
            and not passed
            and not _admitted_by_floor(raw, want, compiler, expected_scales[field])
        ):
            problems.append(
                f"{label}: the binding's own §6.6.3 predicate FAILED — actual {raw!r} vs "
                f"the document's expected {want['expected']!r}: {got.get('message', '')}"
            )
            continue
        if raw is None:
            problems.append(f"{label}: no `actual` recorded: {got.get('message', '')}")
            continue
        try:
            actual = _num(raw)
        except (TypeError, ValueError):
            problems.append(f"{label}: `actual` {raw!r} is not a number")
            continue
        # The runner's OWN verdict on the authored expectation. `passed` is the
        # binding's word for it, and a binding whose predicate is broken would
        # otherwise be trusted by the one gate a no-golden fixture has.
        if within(actual, want["expected"], want["rtol"], want["atol"]) is not passed:
            problems.append(
                f"{label}: the binding reported passed={passed} for actual {actual!r} vs "
                f"the document's expected {want['expected']!r} "
                f"(rel {want['rtol']!r}, abs {want['atol']!r}); the binding's §6.6.3 "
                f"predicate disagrees with the spec's"
            )
            continue
        if case is not None and not is_declared_value(actual, _num(case["actual"]), rtol, atol):
            problems.append(
                f"{label}: actual {json_number(actual)!r} is not the {case['actual']!r} the "
                f"manifest's `cases` declares"
            )
            continue
        if golden is None:
            checked += 1
            continue
        g = golden_by_key.get(key)
        if g is None:
            problems.append(
                f"{key[0]}#{key[1]}: no golden entry — the golden is stale against the document"
            )
            continue
        try:
            reference = _num(g.get("actual"))
        except (TypeError, ValueError):
            reference = None
        fault = _golden_fault(reference, case, rtol, atol)
        if fault is not None:
            problems.append(
                f"{label}: the committed golden's `actual` is {g.get('actual')!r}, which is "
                f"{fault} — the golden is malformed; re-mint it"
            )
            continue
        golden_atol = compiler_atol(compiler, atol, golden_scales[field])
        agrees = within if case is None else is_declared_value
        # The Lean model computes its own goldens in exact or once-rounded
        # arithmetic, so it reproduces them bit for bit, the sign of a zero too.
        owner = fx["reference_binding"]
        same = (
            actual.hex() == reference.hex()
            if binding == owner == "lean"
            else agrees(actual, reference, rtol, golden_atol)
        )
        if not same:
            problems.append(
                f"{label}: actual {actual!r} is outside the band around the "
                f"{owner} {REFERENCE_COMPILER} golden {reference!r}"
            )
            continue
        checked += 1

    extra = sorted(set(by_key) - set(authored_by_key))
    if extra:
        problems.append(
            f"the adapter reported {len(extra)} assertion(s) outside its expected coverage: "
            f"{extra[:4]}"
        )

    record: dict[str, Any] = {"checked": checked}
    if excluded:
        record["assertion_exclusions"] = excluded
    if problems:
        return {**record, "status": "fail", "problems": problems}
    record.update({"status": "ok", "outcome": "ran"})
    if golden is None:
        record["no_golden"] = fx.get("authored_oracle") or fx.get("golden_absent_reason")
    if ex is not None:
        # An exclusion that no longer excludes anything is an IMPROVEMENT, and
        # reporting it as a failure would fail the binding that got better. It
        # is a visible note so the ledger entry gets trimmed by hand, except for a
        # compiler whose list of exclusions has to reach zero.
        stale = (
            f"{binding}/{compiler} is named as excluded ({ex['code']}) but ran this fixture "
            f"cleanly; the ledger entry is stale and should be trimmed"
        )
        if compiler in STALE_EXCLUSION_FAILS:
            return {**record, "status": "fail", "problems": [stale]}
        record["stale_exclusion"] = stale
    return record


def _admitted_by_floor(raw: Any, want: dict, compiler: str, field_scale: float) -> bool:
    """Whether a value its binding reported as FAILED lies outside the document's
    band and inside the one the compiler's tolerance floor gives."""
    try:
        actual = _num(raw)
    except (TypeError, ValueError):
        return False
    atol = compiler_atol(compiler, want["atol"], field_scale)
    return not within(actual, want["expected"], want["rtol"], want["atol"]) and within(
        actual, want["expected"], want["rtol"], atol
    )


def _golden_fault(
    reference: float | None, case: dict | None, rtol: float, atol: float
) -> str | None:
    """Why this is not the number a golden may hold for an assertion, or None:
    a finite one, or the one the fixture's `cases` declares."""
    if reference is None:
        return "not a number"
    if case is not None:
        if is_declared_value(reference, _num(case["actual"]), rtol, atol):
            return None
        return f"not the {case['actual']!r} the manifest's `cases` declares"
    return None if math.isfinite(reference) else "not finite, and no `cases` entry declares it"


# === Build properties (CONFORMANCE_SPEC §5.45.6) ==========================


def _builds_by_test(produced: Any) -> tuple[dict[str, dict], list[str]]:
    """An adapter entry's `builds` rows keyed by test id, and what is malformed
    about them."""
    rows = produced.get("builds") if isinstance(produced, dict) else None
    if not isinstance(rows, list):
        return {}, ["the adapter reported no `builds` for this fixture"]
    out: dict[str, dict] = {}
    problems: list[str] = []
    for row in rows:
        if not isinstance(row, dict) or not isinstance(row.get("test_id"), str):
            problems.append(f"malformed `builds` row {row!r}")
        elif row["test_id"] in out:
            problems.append(f"{row['test_id']}: reported twice")
        else:
            out[row["test_id"]] = row
    return out, problems


def _rhs_values(row: dict | None) -> tuple[dict[str, float], str | None]:
    """One `builds` row's right-hand side as numbers, or why there is none."""
    if row is None:
        return {}, "the adapter reported no right-hand side"
    if "error" in row:
        return {}, f"the right-hand side could not be evaluated: {row['error']}"
    if not isinstance(row.get("rhs"), dict):
        return {}, "the row carries no `rhs` object"
    try:
        return {str(k): _num(v) for k, v in row["rhs"].items()}, None
    except (TypeError, ValueError) as e:
        return {}, f"a right-hand-side value is not a number: {e}"


_RhsByTest = dict[str, tuple[dict[str, float], Optional[str]]]


def _whole_model_rhs(rhs: _RhsByTest) -> tuple[int, list[str]]:
    elements, problems = 0, []
    for t, (values, why) in rhs.items():
        elements += len(values)
        if why is not None:
            problems.append(f"{t}: {why}")
    return elements, problems


def _rhs_agreement(rhs: _RhsByTest, reference: Any, rhs_class: str) -> tuple[int, list[str]]:
    """Every element of the interpreter's right-hand side, within the §5.38.2
    class band, with no element on one side only."""
    ref_rows, problems = _builds_by_test(reference)
    problems = [f"{REFERENCE_COMPILER}: {p}" for p in problems]
    cls = TOLERANCE_CLASSES[rhs_class]
    elements = 0
    for t, (got, why) in rhs.items():
        want, ref_why = _rhs_values(ref_rows.get(t))
        if why is not None or ref_why is not None:
            problems.append(f"{t}: {why or f'{REFERENCE_COMPILER}: {ref_why}'}")
            continue
        if got.keys() != want.keys():
            differing = (
                name
                for left, right in ((got, want), (want, got))
                for name in left
                if name not in right
            )
            problems.append(
                f"{t}: the state elements differ from the {REFERENCE_COMPILER}'s: "
                f"{heapq.nsmallest(4, differing)}"
            )
            continue
        scale = max((abs(v) for v in want.values() if math.isfinite(v)), default=0.0)
        atol = cls["atol_scaled"] * scale if "atol_scaled" in cls else cls["atol"]
        off = [n for n in want if not values_agree(got[n], want[n], cls["rtol"], atol)]
        elements += len(want)
        if off:
            n = off[0]
            problems.append(
                f"{t}: {len(off)} of {len(want)} element(s) outside the {rhs_class} band around "
                f"the {REFERENCE_COMPILER}'s: {n} = {got[n]!r}, not {want[n]!r}"
            )
    return elements, problems


def _rhs_zero_allocation(rhs: _RhsByTest, rows: dict[str, dict]) -> tuple[int, list[str]]:
    elements, problems = 0, []
    for t, (values, why) in rhs.items():
        n = (rows.get(t) or {}).get("allocated_bytes")
        elements += len(values)
        if why is not None:
            problems.append(f"{t}: {why}")
        elif isinstance(n, bool) or not isinstance(n, int) or n < 0:
            problems.append(f"{t}: `allocated_bytes` is {n!r}, not a byte count")
        elif n:
            problems.append(f"{t}: a warm right-hand-side call allocates {n} bytes")
    return elements, problems


def lowering_path(manifest_path: Path, binding: str) -> Path:
    return manifest_path.parent / "lowering" / f"{binding}.json"


def load_lowering(manifest_path: Path, binding: str) -> dict:
    """The reviewed snapshot of one binding, fixture id to entry; empty when
    there is none."""
    path = lowering_path(manifest_path, binding)
    if not path.is_file():
        return {}
    try:
        snapshot = json.loads(path.read_text())
    except (OSError, json.JSONDecodeError) as e:
        raise ManifestError(f"failed to load lowering snapshot {path}: {e}") from e
    header = (binding, LOWERING_COMPILER)
    if (
        not isinstance(snapshot, dict)
        or (snapshot.get("binding"), snapshot.get("compiler")) != header
        or not isinstance(snapshot.get("fixtures"), dict)
    ):
        raise ManifestError(f"{path}: not a lowering snapshot of {'/'.join(header)}")
    for fid, entry in snapshot["fixtures"].items():
        try:
            tests = [t for group in entry for t in group["tests"]]
            shaped = all(isinstance(g["lowering"], dict) and g["lowering"] for g in entry)
        except (TypeError, KeyError):
            tests, shaped = [], False
        if not shaped or not tests or len(set(map(str, tests))) != len(tests):
            raise ManifestError(
                f"{path}: fixtures[{fid}] must list groups of `tests` and `lowering` that "
                f"name each test once"
            )
    return snapshot["fixtures"]


def recorded_lowerings(entry: Any) -> dict[str, dict]:
    """The compiled form a snapshot entry records for each test it names."""
    return {t: group["lowering"] for group in entry or [] for t in group["tests"]}


def lowering_coverage(
    manifest: dict, authored: dict[str, list[dict]], snapshot: dict, binding: str
) -> dict[str, int]:
    """How many builds the property gates have a record (`recorded`) and have
    none (`unrecorded`), and how many records name no such build (`stale`)."""
    gated = {
        (fx["id"], a["test_id"])
        for fx in manifest["fixtures"]
        if snapshot_covers(manifest, fx, binding)
        for a in authored[fx["id"]]
    }
    held = {(fid, t) for fid, entry in snapshot.items() for t in recorded_lowerings(entry)}
    return {
        "recorded": len(gated & held),
        "unrecorded": len(gated - held),
        "stale": len(held - gated),
    }


def coverage_line(counts: dict[str, int], binding: str) -> str:
    line = (
        f"lowering snapshot of {binding}: {counts['recorded']} build(s) recorded, "
        f"{counts['unrecorded']} unrecorded, {counts['stale']} stale"
    )
    if counts["unrecorded"] or counts["stale"]:
        line += f"; `{LOWERING_COMMAND.format(binding=binding)}` brings it up to date"
    return line


def lowering_entry(tests: list[str], rows: dict[str, dict]) -> tuple[list[dict], list[str]]:
    """One fixture's snapshot entry from its `builds` rows: the distinct
    lowerings, each with the tests whose build has it, in document order. A
    build that reported none is a problem, never an absence."""
    entry: list[dict] = []
    problems: list[str] = []
    for t in tests:
        row = rows.get(t) or {}
        lowering = row.get("lowering")
        if "error" in row:
            problems.append(f"{t}: the build could not be described: {row['error']}")
        elif not isinstance(lowering, dict) or not lowering:
            problems.append(f"{t}: the adapter reported no `lowering`")
        else:
            group = next((g for g in entry if g["lowering"] == lowering), None)
            if group is None:
                entry.append({"tests": [t], "lowering": lowering})
            else:
                group["tests"].append(t)
    return entry, problems


def _lowering_text(value: Any) -> str:
    return json.dumps(value, indent=2, sort_keys=True, ensure_ascii=False)


def lowering_diff(old: Any, new: Any) -> list[str]:
    """A unified diff of two snapshot entries, or `[]` when they are equal."""
    if old == new:
        return []
    lines = list(
        difflib.unified_diff(
            [] if old is None else _lowering_text(old).splitlines(),
            [] if new is None else _lowering_text(new).splitlines(),
            "reviewed snapshot",
            "this build",
            lineterm="",
        )
    )
    more = len(lines) - LOWERING_DIFF_LINES
    return lines if more <= 0 else [*lines[:LOWERING_DIFF_LINES], f"... {more} more line(s)"]


def _lowering_snapshot(
    tests: list[str], rows: dict[str, dict], reviewed: Any
) -> tuple[int, list[str], int]:
    """The builds with a record, what is wrong, and the builds with no record.
    Every build has to report its compiled form; one with a record has to match
    it."""
    _, problems = lowering_entry(tests, rows)
    recorded = recorded_lowerings(reviewed)
    named = [t for t in tests if t in recorded]
    if not problems:
        old, _ = lowering_entry(named, {t: {"lowering": recorded[t]} for t in named})
        new, _ = lowering_entry(named, rows)
        if old != new:
            diff = "\n".join(f"          {line}" for line in lowering_diff(old, new))
            problems.append(f"the compiled form is not the reviewed one:\n{diff}")
    return len(named), problems, len(tests) - len(named)


def check_properties(
    fx: dict,
    produced: Any,
    reference: Any,
    authored: list[dict],
    binding: str,
    compiler: str,
    rhs_class: str = DEFAULT_RHS_CLASS,
    lowering: Any = None,
) -> dict[str, dict]:
    """Grade every build property that gates this fixture, one record each:
    `ok` / `fail` / `excluded`, with the number of state elements (for
    `lowering_snapshot`, of recorded builds) it covered; `unrecorded`, a
    `lowering_snapshot` with nothing wrong and a build it has no record of;
    `refused`, a fixture this compiler declines, which has no build and which
    `compare_fixture` has already gated; or `not_required`, a compiler the
    fixture's `required` map leaves out. `reference` is the same binding's
    interpreter entry, `lowering` the fixture's entry in the binding's reviewed
    snapshot."""
    out: dict[str, dict] = {}
    tests = list(dict.fromkeys(a["test_id"] for a in authored))
    rows, malformed = _builds_by_test(produced)
    rhs = None
    for prop in PROPERTIES:
        if not property_covers(prop, binding, compiler):
            continue
        if isinstance(produced, dict) and produced.get("status") == "refused":
            out[prop] = {"status": "refused", "code": str(produced.get("code") or "")}
            continue
        if not property_applies(prop, fx, binding, compiler):
            out[prop] = {"status": "not_required"}
            continue
        if rhs is None:
            rhs = {t: _rhs_values(rows.get(t)) for t in tests}
        unrecorded = 0
        if prop == "whole_model_rhs":
            elements, problems = _whole_model_rhs(rhs)
        elif prop == "rhs_agreement":
            elements, problems = _rhs_agreement(rhs, reference, rhs_class)
        elif prop == "lowering_snapshot":
            elements, problems, unrecorded = _lowering_snapshot(tests, rows, lowering)
        else:
            elements, problems = _rhs_zero_allocation(rhs, rows)
        problems = malformed + problems
        reason = property_exclusion(fx, prop, binding, compiler)
        if unrecorded and not problems:
            out[prop] = {"status": "unrecorded", "elements": elements, "unrecorded": unrecorded}
            continue
        record: dict[str, Any] = {"status": "ok", "elements": elements}
        if problems:
            record.update({"status": "fail", "problems": problems})
        if reason is not None:
            if problems:
                record.update({"status": "excluded", "reason": reason})
            else:
                record["stale_exclusion"] = (
                    f"{prop} is excluded for {binding}/{compiler} but holds; the entry is "
                    f"stale and should be trimmed"
                )
        out[prop] = record
    return out


# === Adapter harness ======================================================


class InlineTestsHarness(AdapterHarness):
    """``AdapterHarness`` with the two shape differences this contract needs:
    every invocation carries ``--compiler <value>`` (one adapter binary serves
    every compiler its binding offers), and a whole-output ``unavailable``
    payload carries no ``fixtures`` map, which the base class would discard as
    malformed along with the reason the report has to print."""

    def __init__(self, compiler: str) -> None:
        super().__init__("inline-tests", stderr_tail=3000, stderr_on_invalid_json=True)
        self.compiler = compiler

    def run(
        self, binding: str, argv: list[str], manifest_path: Path, timeout: float | None
    ) -> dict:
        with tempfile.NamedTemporaryFile(
            "r", suffix=".json", prefix=f"{self.slug}-{binding}-", delete=False
        ) as tmp:
            out_path = Path(tmp.name)
        try:
            cmd = [
                *argv,
                "--manifest",
                str(manifest_path),
                "--output",
                str(out_path),
                "--compiler",
                self.compiler,
            ]
            try:
                proc = subprocess.run(
                    cmd, capture_output=True, text=True, timeout=timeout, check=False
                )
            except (FileNotFoundError, PermissionError, OSError) as e:
                return self._broken(binding, "missing", str(e))
            except subprocess.TimeoutExpired:
                return self._broken(binding, "timeout", f"adapter timed out after {timeout}s")
            return self.read_output(binding, out_path, proc.returncode, proc.stderr)
        finally:
            try:
                out_path.unlink()
            except OSError:
                pass

    def read_output(
        self, binding: str, out_path: Path, exit_code: int | None, stderr: str | None
    ) -> dict:
        """Classify one adapter output file. ``run`` calls it on the file it
        just had the adapter write; ``--adapter-output`` calls it on a file an
        earlier BATCHED launch wrote (CONFORMANCE_SPEC §5.45.5), for which
        there is no per-manifest exit code or stderr."""
        stderr_tail = (stderr or "").strip()[-self.stderr_tail :]
        if not out_path.exists() or out_path.stat().st_size == 0:
            return self._broken(
                binding,
                "no_output",
                "adapter wrote no output",
                exit_code=exit_code,
                stderr=stderr_tail,
            )
        try:
            payload = read_json(out_path)
        except ValueError as e:
            return self._broken(
                binding,
                "invalid_output",
                f"adapter output not valid JSON: {e}",
                stderr=stderr_tail,
            )
        if not isinstance(payload, dict):
            return self._broken(binding, "invalid_output", "adapter output is not an object")
        for field, expected in (("binding", binding), ("compiler", self.compiler)):
            if payload.get(field) != expected:
                return self._broken(
                    binding,
                    "invalid_output",
                    f"adapter reported {field} {payload.get(field)!r}, expected {expected!r}",
                )
        if payload.get("status") == "unavailable":
            payload.setdefault("fixtures", {})
            payload["adapter_status"] = "unavailable"
            return payload
        if "fixtures" not in payload:
            return self._broken(binding, "invalid_output", "adapter output missing 'fixtures'")
        payload["adapter_status"] = "ok"
        # A non-zero exit WITH a parsable report is read and gated anyway:
        # the per-fixture entries say which fixture broke, and discarding
        # them collapses "one fixture errored" into "the adapter fell over".
        payload["exit_code"] = exit_code
        return payload

    def _broken(self, binding: str, status: str, error: str, **extra: Any) -> dict:
        return {
            "binding": binding,
            "compiler": self.compiler,
            "adapter_status": status,
            "error": error,
            "fixtures": {},
            **extra,
        }


# === Producer mode ========================================================


def run_suite(
    manifest_path: Path,
    bindings: list[str],
    output_path: Path,
    timeout: float | None,
    compiler: str,
    adapter_output: Path | None = None,
    reference_output: Path | None = None,
    reference_only: bool = False,
) -> int:
    manifest = load_manifest(manifest_path)
    fixtures = manifest["fixtures"]
    if reference_only:
        fixtures = reference_fixtures(manifest, bindings)
        if not fixtures or compiler != REFERENCE_COMPILER:
            _eprint(
                f"error: --reference-only takes one binding that is the reference of some "
                f"fixture, and --compiler {REFERENCE_COMPILER}"
            )
            return 2
    required = set(manifest["bindings_required"])
    scope = manifest.get("scope_excluded", {})
    if not bindings:
        # The optional participants (`lean`) join every default run; see
        # conformance_lib.OPTIONAL_BINDINGS.
        bindings = with_optional_bindings(
            sorted(b for b in required if scope_exclusion(scope, b, compiler) is None)
        )
    for b in bindings:
        if b not in ALL_BINDINGS:
            _eprint(f"error: unknown binding {b!r}; known: {ALL_BINDINGS}")
            return 2
        excluded = scope_exclusion(scope, b, compiler)
        if excluded is not None:
            _eprint(f"error: this tier scope-excludes {b}/{compiler}: {excluded}")
            return 2

    rtol = float(manifest["tolerances"]["golden_rtol"])
    atol = float(manifest["tolerances"]["golden_atol"])

    goldens: dict[str, dict | None] = {}
    authored: dict[str, list[dict]] = {}
    for fx in fixtures:
        if not has_golden(fx):
            goldens[fx["id"]] = None
            authored[fx["id"]] = authored_assertions(manifest_path, fx)
            continue
        gp = golden_path(manifest_path, fx)
        if not gp.is_file():
            _eprint(
                f"error: fixture {fx['id']} has no committed golden at {gp}. Mint it with "
                f"--write-golden --bindings {fx['reference_binding']} --compiler {REFERENCE_COMPILER}."
            )
            return 2
        try:
            goldens[fx["id"]] = read_json(gp)
        except ValueError as e:
            raise ManifestError(f"golden {gp}: {e}") from e
        authored[fx["id"]] = authored_assertions(manifest_path, fx)

    harness = InlineTestsHarness(compiler)
    if adapter_output is not None:
        # Grade what a batched launch already wrote; launch nothing.
        if len(bindings) != 1:
            _eprint("error: --adapter-output grades exactly ONE binding; name it with --bindings")
            return 2
        adapters = {bindings[0]: harness.read_output(bindings[0], adapter_output, None, None)}
    else:
        adapters = harness.collect(bindings, manifest_path, timeout)

    # `rhs_agreement` needs the same binding's interpreter answer beside this one.
    references: dict[str, dict] = {}
    comparing = [
        b
        for b in bindings
        if adapters[b].get("adapter_status") == "ok"
        and any(property_applies("rhs_agreement", fx, b, compiler) for fx in fixtures)
    ]
    if comparing:
        reference_harness = InlineTestsHarness(REFERENCE_COMPILER)
        if reference_output is not None:
            if len(bindings) != 1:
                _eprint("error: --reference-output belongs to ONE binding; name it with --bindings")
                return 2
            references = {
                b: reference_harness.read_output(b, reference_output, None, None) for b in comparing
            }
        elif adapter_output is not None:
            _eprint(
                f"error: grading a {compiler} --adapter-output needs the same binding's "
                f"{REFERENCE_COMPILER} output (--reference-output) for the rhs_agreement property"
            )
            return 2
        else:
            references = reference_harness.collect(comparing, manifest_path, timeout)

    report: dict[str, Any] = {
        "manifest_path": str(manifest_path),
        "category": manifest["category"],
        "compiler": compiler,
        "status": "ok",
        "bindings": {},
        "named_exclusions": [],
        "property_exclusions": [],
        "optional_exclusions": optional_exclusions(adapters),
    }
    overall_ok = True
    for b in bindings:
        b_report, exclusions = gate_binding(
            b,
            adapters[b],
            fixtures,
            goldens,
            authored,
            rtol,
            atol,
            compiler,
            gated_as_required(b, required, adapters[b]),
        )
        if adapters[b].get("adapter_status") == "ok":
            snapshot = {}
            if property_covers("lowering_snapshot", b, compiler):
                snapshot = load_lowering(manifest_path, b)
                b_report["lowering_builds"] = lowering_coverage(manifest, authored, snapshot, b)
            report["property_exclusions"].extend(
                gate_properties(
                    b,
                    b_report,
                    adapters[b],
                    references.get(b, {}),
                    fixtures,
                    authored,
                    compiler,
                    manifest["tolerances"].get("rhs_class", DEFAULT_RHS_CLASS),
                    snapshot,
                )
            )
        report["bindings"][b] = b_report
        report["named_exclusions"].extend(exclusions)
        if b_report["status"] == "fail":
            overall_ok = False

    report["status"] = "ok" if overall_ok else "fail"
    write_report(report, output_path)
    print_report(report)
    return 1 if report["status"] == "fail" else 0


def gate_binding(
    binding: str,
    ar: dict,
    fixtures: list[dict],
    goldens: dict[str, dict | None],
    authored: dict[str, list[dict]],
    rtol: float,
    atol: float,
    compiler: str,
    required: bool,
) -> tuple[dict, list[dict]]:
    """Gate one binding's whole adapter answer: its report entry, and the named
    exclusions it recorded. `required` is whether a broken adapter fails the run:
    the manifest lists the binding in `bindings_required`, or it is a configured
    optional participant (`conformance_lib.gated_as_required`)."""
    b_report: dict[str, Any] = {
        "adapter_status": ar.get("adapter_status"),
        "error": ar.get("error"),
        "fixtures": {},
    }
    exclusions: list[dict] = []
    if ar.get("adapter_status") == "unavailable":
        b_report["reason"] = ar.get("reason")
        # Availability and refusal are two ledgers. A binding the manifest
        # REQUIRES must be able to ANSWER for the compiler the stage names;
        # "this build has no such compiler" is a coverage gap, not a fact
        # about any document, so it must not read like a refusal.
        b_report["status"] = "fail" if required else "skipped"
        return b_report, exclusions
    if ar.get("adapter_status") != "ok":
        if ar.get("stderr"):
            b_report["stderr"] = ar["stderr"]
        b_report["status"] = "fail" if required else "skipped"
        return b_report, exclusions
    b_ok = True
    for fx in fixtures:
        produced = ar.get("fixtures", {}).get(fx["id"])
        if produced is None:
            b_report["fixtures"][fx["id"]] = {
                "status": "missing",
                "problems": ["the adapter reported nothing for this fixture"],
            }
            b_ok = False
            continue
        fr = compare_fixture(
            fx, produced, goldens[fx["id"]], authored[fx["id"]], rtol, atol, binding, compiler
        )
        b_report["fixtures"][fx["id"]] = fr
        if fr.get("outcome") == "named_exclusion":
            exclusions.append(
                {
                    "binding": binding,
                    "compiler": compiler,
                    "fixture": fx["id"],
                    "code": fr.get("code"),
                    "reason": fr.get("reason"),
                }
            )
        if fr.get("status") != "ok":
            b_ok = False
    b_report["status"] = "ok" if b_ok else "fail"
    return b_report, exclusions


def gate_properties(
    binding: str,
    b_report: dict,
    ar: dict,
    reference: dict,
    fixtures: list[dict],
    authored: dict[str, list[dict]],
    compiler: str,
    rhs_class: str,
    lowerings: dict,
) -> list[dict]:
    """Add each fixture's property records to `b_report`, failing it where one
    fails, and return the property exclusions the run used."""
    exclusions: list[dict] = []
    totals: dict[str, dict[str, int]] = {}
    for fx in fixtures:
        fid = fx["id"]
        records = check_properties(
            fx,
            (ar.get("fixtures") or {}).get(fid),
            (reference.get("fixtures") or {}).get(fid),
            authored[fid],
            binding,
            compiler,
            rhs_class,
            lowerings.get(fid),
        )
        if records:
            b_report["fixtures"][fid]["properties"] = records
        for prop, rec in records.items():
            t = totals.setdefault(prop, dict.fromkeys(PROPERTY_STATUSES, 0))
            t[rec["status"]] += 1
            if rec["status"] == "ok" and not rec["elements"]:
                t["ok_no_state"] += 1
            if rec["status"] == "fail":
                b_report["status"] = "fail"
            elif rec["status"] == "excluded":
                exclusions.append(
                    {
                        "binding": binding,
                        "compiler": compiler,
                        "fixture": fid,
                        "property": prop,
                        "reason": rec["reason"],
                        "problems": rec["problems"],
                    }
                )
    b_report["properties"] = totals
    b_report["properties_not_gated"] = [p for p in PROPERTIES if binding not in PROPERTIES[p]]
    return exclusions


def print_report(report: dict) -> None:
    print("=== Inline-Test Conformance Report ===")
    print(f"category: {report['category']}")
    print(f"manifest: {report['manifest_path']}")
    print(f"compiler: {report['compiler']}")
    print(f"status:   {report['status'].upper()}")
    for b, br in report.get("bindings", {}).items():
        print(f"  {b:>12}  {br.get('status')}  ({br.get('adapter_status')})")
        if br.get("error"):
            print(f"      adapter: {br['error']}")
        if br.get("reason"):
            print(f"      reason: {br['reason']}")
        for fid, fr in br.get("fixtures", {}).items():
            if fr.get("outcome") == "named_exclusion":
                print(f"      NAMED EXCLUSION {fid}: {fr.get('code')} — {fr.get('reason')}")
            elif fr.get("stale_exclusion"):
                print(f"      NOTE {fid}: {fr['stale_exclusion']}")
            if "checked" in fr and b == "lean":
                print(f"      {fid}: {fr['checked']} static assertion(s) checked")
            for ex in fr.get("assertion_exclusions", []):
                print(
                    f"      ASSERTION EXCLUSION {fid}/{ex['test_id']}#{ex['assertion_idx']} "
                    f"({ex['variable']}) — {ex['reason']}"
                )
            if fr.get("status") != "ok":
                for p in fr.get("problems") or [fr.get("status")]:
                    print(f"      FAIL {fid}: {p}")
            for prop, rec in fr.get("properties", {}).items():
                if rec["status"] == "fail":
                    for p in rec["problems"]:
                        print(f"      FAIL {fid} [{prop}]: {p}")
                elif rec["status"] == "excluded":
                    print(f"      PROPERTY EXCLUSION {fid} [{prop}]: {rec['reason']}")
                elif rec.get("stale_exclusion"):
                    print(f"      NOTE {fid}: {rec['stale_exclusion']}")
        for prop, t in br.get("properties", {}).items():
            print(
                f"      property {prop}: {t['ok']} hold ({t['ok_no_state']} with no state to "
                f"evaluate), {t['fail']} fail, {t['excluded']} excluded, {t['refused']} refused, "
                f"{t['not_required']} not required"
                + (f", {t['unrecorded']} unrecorded" if t["unrecorded"] else "")
            )
        if "lowering_builds" in br:
            print(f"      {coverage_line(br['lowering_builds'], b)}")
        if br.get("properties", {}).get("lowering_snapshot", {}).get("fail"):
            print(
                f"      the compiled form differs from the reviewed snapshot. If that is meant, "
                f"run `{LOWERING_COMMAND.format(binding=b)}` and review the diff it writes"
            )
        if br.get("properties_not_gated"):
            print(f"      properties not gated for {b}: {', '.join(br['properties_not_gated'])}")
    if report.get("named_exclusions"):
        print(f"named exclusions: {len(report['named_exclusions'])}")
    for ex in report.get("optional_exclusions") or []:
        print(f"optional participant {ex['binding']}: not configured (unrequired) — {ex['reason']}")


# === Golden minting =======================================================


def write_golden_mode(args: Any) -> int | None:
    if not args.write_golden:
        return None
    try:
        manifest = load_manifest(args.manifest)
        authored = {
            fx["id"]: authored_assertions(args.manifest, fx)
            for fx in manifest["fixtures"]
            if has_golden(fx) or fx.get("cases")
        }
    except ManifestError as e:
        _eprint(f"manifest error: {e}")
        return 2
    bindings = [b.strip() for b in args.bindings.split(",") if b.strip()]
    owned = reference_fixtures(manifest, bindings)
    if not owned or args.compiler != REFERENCE_COMPILER:
        owners = sorted({fx["reference_binding"] for fx in manifest["fixtures"]})
        _eprint(
            f"error: these goldens are minted from the {' or '.join(owners)} "
            f"{REFERENCE_COMPILER} and from nothing else (CONFORMANCE_SPEC §5.45.2). "
            f"Pass --bindings {owners[0]} --compiler {REFERENCE_COMPILER}."
        )
        return 2
    [reference] = bindings
    harness = InlineTestsHarness(REFERENCE_COMPILER)
    argv = harness.discover(reference)
    if argv is None:
        _eprint(
            f"error: no {reference} adapter registered; set "
            f"$EARTHSCI_INLINE_TESTS_ADAPTER_{reference.upper()}"
        )
        return 2
    payload = harness.run(reference, argv, args.manifest, args.timeout)
    if payload.get("adapter_status") != "ok":
        _eprint(f"error: reference adapter did not run: {payload.get('error')}")
        if payload.get("stderr"):
            _eprint(payload["stderr"])
        return 1
    # Every golden is built and checked BEFORE any is written, so a reference
    # run that is wrong anywhere leaves the committed goldens exactly as they
    # were rather than half-replaced.
    minted: list[tuple[dict, dict]] = []
    problems: list[str] = []
    for fx in owned:
        if not has_golden(fx):
            # The manifest already says the reference cannot produce this one,
            # and the self-test checked that a named exclusion backs the claim
            # (or that the fixture requires a fault, which has no number).
            # Minting is a no-op here, not a failure.
            why = (
                fx.get("authored_oracle")
                or fx.get("golden_absent_reason")
                or f"requires the fault {expected_fault_code(fx)}"
            )
            print(f"skipped {fx['id']}: {why}")
            continue
        tol = manifest["tolerances"]
        golden, why = mint_golden(
            fx,
            payload.get("fixtures", {}).get(fx["id"]),
            authored[fx["id"]],
            float(tol["golden_rtol"]),
            float(tol["golden_atol"]),
        )
        if golden is None:
            problems.extend(why)
        else:
            minted.append((fx, golden))
    if problems:
        for p in problems:
            _eprint(f"error: {p}")
        _eprint(
            f"error: refusing to write any golden — {len(problems)} problem(s) above. A "
            f"golden is the number every other compiler is held to, so it is minted only "
            f"from an assertion the reference itself PASSED with a finite value, or from the "
            f"exact answer the fixture's `cases` declares, and only where the document's own "
            f"predicate gives the verdict the reference reported."
        )
        return 1
    for fx, golden in minted:
        gp = golden_path(args.manifest, fx)
        gp.parent.mkdir(parents=True, exist_ok=True)
        with gp.open("w") as f:
            json.dump(golden, f, indent=2, allow_nan=False)
            f.write("\n")
        print(f"minted {gp}")
    print(f"{len(minted)} golden(s) written from {reference} {REFERENCE_COMPILER}")
    return 0


def mint_golden(
    fx: dict, entry: Any, authored: list[dict], rtol: float, atol: float
) -> tuple[dict | None, list[str]]:
    """The golden for one fixture from the reference's adapter entry, or `None`
    and every reason it cannot be minted.

    Only an assertion the reference PASSED, with a FINITE `actual`, is minted: a
    failed one would commit a number the document itself says is wrong, and a
    `null` or a non-finite one is not a value any band can be drawn around. The
    exception is an assertion the fixture's `cases` declares, which mints only
    if the reference gave the declared value and verdict.

    The reference's verdict is also the one `authored`, the document's own
    assertions, gives its `actual`: `compare_fixture` holds every answer to
    that, the reference's included, so a golden minted without it would be
    refused the first time it was compared."""
    fid = fx["id"]
    documented = {_key(a): a for a in authored}
    if not isinstance(entry, dict) or not isinstance(entry.get("assertions"), list):
        return None, [f"{fid}: the reference produced no assertions: {entry!r}"]
    problems: list[str] = []
    rows: list[dict] = []
    for e in entry["assertions"]:
        if not isinstance(e, dict) or "test_id" not in e or "assertion_idx" not in e:
            problems.append(f"{fid}: malformed assertion entry {e!r}")
            continue
        where = f"{fid} {e['test_id']}#{e['assertion_idx']} ({e.get('variable')})"
        want = documented.pop(_key(e), None)
        if want is None:
            problems.append(f"{where}: unknown or duplicate reference assertion")
            continue
        case = want["declared"]
        if e.get("passed") is not (True if case is None else case["passed"]):
            problems.append(
                f"{where}: the reference did not "
                f"{'pass this assertion' if case is None else 'give the declared verdict'} "
                f"(passed={e.get('passed')!r}, actual={e.get('actual')!r}: "
                f"{e.get('message', '')})"
            )
            continue
        try:
            actual = _num(e.get("actual"))
        except (TypeError, ValueError):
            actual = None
        fault = _golden_fault(actual, case, rtol, atol)
        if fault is not None:
            problems.append(f"{where}: `actual` is {e.get('actual')!r}, {fault}")
            continue
        if within(actual, want["expected"], want["rtol"], want["atol"]) is not e["passed"]:
            problems.append(
                f"{where}: the reference reported passed={e['passed']} for actual "
                f"{e.get('actual')!r} vs the document's expected {want['expected']!r} "
                f"(rel {want['rtol']!r}, abs {want['atol']!r}), which esm-spec §6.6.3 does "
                f"not give"
            )
            continue
        rows.append(
            {
                "test_id": e["test_id"],
                "assertion_idx": e["assertion_idx"],
                "variable": e.get("variable"),
                "actual": json_number(actual),
            }
        )
    problems.extend(
        f"{fid} {t}#{i}: authored assertion not reported" for t, i in sorted(documented)
    )
    if problems:
        return None, problems
    return {
        "fixture": fid,
        "reference_binding": fx["reference_binding"],
        "reference_compiler": REFERENCE_COMPILER,
        "assertions": sorted(rows, key=_key),
    }, []


# === Lowering snapshots (CONFORMANCE_SPEC §5.45.6) ========================


def snapshot_covers(manifest: dict, fx: dict, binding: str) -> bool:
    """Whether a binding's snapshot holds this fixture: the tier has the binding
    in scope, the property gates it, and its conforming outcome is a build rather
    than a fault."""
    return (
        scope_exclusion(manifest.get("scope_excluded", {}), binding, LOWERING_COMPILER) is None
        and property_applies("lowering_snapshot", fx, binding, LOWERING_COMPILER)
        and expected_fault_code(fx, binding) is None
        and property_exclusion(fx, "lowering_snapshot", binding, LOWERING_COMPILER) is None
    )


def write_lowering_mode(args: Any) -> int | None:
    """Rewrite one binding's snapshot from its own builds and print what
    changed. Nothing is written unless every fixture's builds were described. A
    tier with no fixture to describe asks no adapter, and has its snapshot
    removed."""
    if not args.write_lowering:
        return None
    binding = args.bindings.strip()
    if binding not in PROPERTIES["lowering_snapshot"] or args.compiler != LOWERING_COMPILER:
        _eprint(
            f"error: --write-lowering takes --compiler {LOWERING_COMPILER} and one of "
            f"--bindings {', '.join(PROPERTIES['lowering_snapshot'])}"
        )
        return 2
    try:
        manifest = load_manifest(args.manifest)
        old = load_lowering(args.manifest, binding)
        authored = {
            fx["id"]: authored_assertions(args.manifest, fx)
            for fx in manifest["fixtures"]
            if snapshot_covers(manifest, fx, binding)
        }
    except ManifestError as e:
        _eprint(f"manifest error: {e}")
        return 2
    harness = InlineTestsHarness(LOWERING_COMPILER)
    if not authored:
        payload = {"adapter_status": "ok", "fixtures": {}}
    elif args.adapter_output is not None:
        payload = harness.read_output(binding, args.adapter_output, None, None)
    else:
        payload = harness.collect([binding], args.manifest, args.timeout)[binding]
    if payload.get("adapter_status") != "ok":
        _eprint(f"error: the {binding} adapter did not run: {payload.get('error')}")
        if payload.get("stderr"):
            _eprint(payload["stderr"])
        return 1
    new: dict[str, list[dict]] = {}
    problems: list[str] = []
    for fid, assertions in authored.items():
        rows, malformed = _builds_by_test(payload["fixtures"].get(fid))
        tests = list(dict.fromkeys(a["test_id"] for a in assertions))
        new[fid], why = lowering_entry(tests, rows)
        problems.extend(f"{fid}: {p}" for p in malformed + why)
    if problems:
        for p in problems:
            _eprint(f"error: {p}")
        _eprint(f"error: refusing to write the snapshot; {len(problems)} problem(s) above")
        return 1
    path = lowering_path(args.manifest, binding)
    changed = 0
    for fid in sorted(old.keys() | new.keys()):
        if diff := lowering_diff(old.get(fid), new.get(fid)):
            changed += 1
            print(f"{manifest['category']}/{fid}:")
            print("\n".join(f"  {line}" for line in diff))
    if not new:
        path.unlink(missing_ok=True)
        print(f"{path}: no fixture of this tier has a {binding} build to describe")
        return 0
    path.parent.mkdir(parents=True, exist_ok=True)
    snapshot = {"binding": binding, "compiler": LOWERING_COMPILER, "fixtures": new}
    path.write_text(_lowering_text(snapshot) + "\n")
    print(f"{path}: {len(new)} fixture(s), {changed} changed")
    return 0


# === Self-test ============================================================


def _stub_row(a: dict, actual: Any) -> dict:
    """A conforming adapter's row for one authored assertion."""
    return {
        "test_id": a["test_id"],
        "assertion_idx": a["assertion_idx"],
        "variable": a["variable"],
        "passed": a["declared"] is None or a["declared"]["passed"],
        "actual": actual,
        "message": "",
    }


def _stub_entry(authored: list[dict], golden: dict) -> dict:
    by_key = {_key(g): g for g in golden["assertions"]}
    return {"assertions": [_stub_row(a, by_key[_key(a)]["actual"]) for a in authored]}


def _oracle_entry(authored: list[dict]) -> dict:
    """The answer of a binding that computes exactly what the document and the
    manifest's `cases` say."""
    return {
        "assertions": [
            _stub_row(a, a["expected"] if a["declared"] is None else a["declared"]["actual"])
            for a in authored
        ]
    }


def _undeclared(authored: list[dict], golden: dict) -> tuple[list[dict], dict]:
    """The assertions no `cases` entry declares, with their golden rows: what
    the controls on ordinary assertions run on."""
    kept = [a for a in authored if a["declared"] is None]
    keys = {_key(a) for a in kept}
    rows = [g for g in golden["assertions"] if _key(g) in keys]
    return kept, {**golden, "assertions": rows}


def self_test(manifest_path: Path) -> int:
    failures: list[str] = []

    def check(ok: bool, label: str, detail: str = "") -> None:
        if ok:
            print(f"self-test OK   [{label}]")
        else:
            print(f"self-test FAIL [{label}]: {detail}")
            failures.append(f"{label}: {detail}")

    try:
        manifest = load_manifest(manifest_path)
    except ManifestError as e:
        _eprint(f"self-test FAIL [manifest]: {e}")
        return 1
    print(f"self-test: {manifest['category']} ({manifest_path})")

    rtol = float(manifest["tolerances"]["golden_rtol"])
    atol = float(manifest["tolerances"]["golden_atol"])

    for fx in manifest["fixtures"]:
        fid = fx["id"]
        p = fixture_path(manifest_path, fx)
        check(p.is_file(), f"{fid}/document", f"fixture document not found at {p}")
        if not p.is_file():
            continue
        if not has_golden(fx):
            # Nothing to check against a golden that deliberately does not
            # exist; the manifest validator already required a written reason
            # AND a named exclusion for the reference binding.
            try:
                authored = authored_assertions(manifest_path, fx)
            except ManifestError as e:
                check(False, f"{fid}/document-assertions", str(e))
                continue
            if expected_fault_code(fx) is not None:
                print(
                    f"self-test OK   [{fid}/expected-fault]: every required compiler must "
                    f"decline it with {expected_fault_code(fx)}"
                )
                continue
            if "authored_oracle" in fx:
                good = _oracle_entry(authored)
                args = (None, authored, rtol, atol, "julia", "native")
                check(
                    compare_fixture(fx, good, *args)["status"] == "ok",
                    f"{fid}/authored-oracle",
                    "an exact answer did not pass the authored oracle",
                )
                index = next((i for i, a in enumerate(authored) if a["declared"] is None), 0)
                row = good["assertions"][index]
                row["actual"] = "Infinity" if row["actual"] == "NaN" else "NaN"
                check(
                    compare_fixture(fx, good, *args)["status"] == "fail",
                    f"{fid}/authored-oracle-refuses-wrong-value",
                    "an incorrect answer passed the authored oracle",
                )
                continue
            print(
                f"self-test OK   [{fid}/no-golden]: the {fx['reference_binding']} "
                f"{REFERENCE_COMPILER} refuses this fixture, so the document's own "
                f"expectation is the whole gate — {fx['golden_absent_reason']}"
            )
            continue
        gp = golden_path(manifest_path, fx)
        check(gp.is_file(), f"{fid}/golden", f"golden not found at {gp}")
        if not gp.is_file():
            continue
        try:
            golden = read_json(gp)
        except (OSError, ValueError) as e:
            check(False, f"{fid}/golden-shape", str(e))
            continue
        check(
            golden.get("reference_binding") == fx["reference_binding"]
            and golden.get("reference_compiler") == REFERENCE_COMPILER,
            f"{fid}/golden-provenance",
            f"golden was not minted from the {fx['reference_binding']} {REFERENCE_COMPILER}",
        )
        try:
            authored = authored_assertions(manifest_path, fx)
        except ManifestError as e:
            check(False, f"{fid}/document-assertions", str(e))
            continue
        gkeys = {_key(g) for g in golden.get("assertions") or []}
        akeys = {_key(a) for a in authored}
        check(
            gkeys == akeys,
            f"{fid}/golden-covers-document",
            f"golden covers {len(gkeys)} assertion(s), the document declares {len(akeys)}: "
            f"missing {sorted(akeys - gkeys)[:4]}, extra {sorted(gkeys - akeys)[:4]}",
        )
        if gkeys != akeys:
            continue

        # THE load-bearing self-test check: the committed golden must reproduce
        # the DOCUMENT's own expectation, at the assertion's resolved §6.6.4
        # band. Without it the golden only agrees with itself, and a reference
        # minted from a broken build would sit there being reproduced by
        # everyone.
        by_key = {_key(g): g for g in golden["assertions"]}
        off = []
        for a in authored:
            raw = by_key[_key(a)].get("actual")
            where = f"{a['test_id']}#{a['assertion_idx']} ({a['variable']})"
            try:
                value = _num(raw)
            except (TypeError, ValueError):
                off.append(f"{where}: golden `actual` {raw!r} is not a number")
                continue
            fault = _golden_fault(value, a["declared"], rtol, atol)
            if fault is not None:
                off.append(f"{where}: golden `actual` {raw!r} is {fault}")
            elif a["declared"] is None and not within(value, a["expected"], a["rtol"], a["atol"]):
                off.append(f"{where}: golden {value!r} vs document expected {a['expected']!r}")
        check(
            not off,
            f"{fid}/golden-matches-authored-expectation",
            f"{len(off)} assertion(s) disagree: {off[:3]}",
        )

        if fid == "reference_axes_permuted":
            # Excluding q_reference_argument must preserve its longer namesake.
            longer = "q_reference_argument_in_order"
            scope = {k: v for k, v in fx["lean_assertion_exclusions"].items() if k != longer}
            fx = {**fx, "lean_assertion_exclusions": scope}
            entries = _stub_entry(authored, golden)["assertions"]
            retained = [a for a in entries if a["variable"].startswith((f"{longer}[", "x_"))]
            args = (golden, authored, rtol, atol, "lean", "interpreter")
            scored = compare_fixture(fx, {"assertions": retained}, *args)
            excluded = {_key(a) for a in scored.get("assertion_exclusions", [])}
            check(
                scored["status"] == "ok"
                and any(a["variable"].startswith(longer) for a in retained)
                and akeys - excluded == {_key(a) for a in retained},
                f"{fid}/lean-retained-array-keys",
                f"unexpected retained keys: {sorted(akeys - excluded)}",
            )
            missing = {"assertions": retained[1:]}
            check(
                compare_fixture(fx, missing, *args)["status"] == "fail",
                f"{fid}/lean-missing-array-element",
                "a missing retained array element passed comparison",
            )

    for binding in PROPERTIES["lowering_snapshot"]:
        try:
            snapshot = load_lowering(manifest_path, binding)
            asserted = {
                fx["id"]: authored_assertions(manifest_path, fx) for fx in manifest["fixtures"]
            }
        except ManifestError as e:
            check(False, f"lowering/{binding}/shape", str(e))
            continue
        check(True, f"lowering/{binding}/shape")
        print(
            f"  {coverage_line(lowering_coverage(manifest, asserted, snapshot, binding), binding)}"
        )

    if failures:
        print(f"\nself-test: {len(failures)} FAILURE(S)")
        return 1

    # --- Negative controls: the harness must REJECT each of these -----------
    # They run on the ordinary assertions of the first fixture that has a golden
    # and any; `_declared_case_controls` covers the declared ones.
    fx = next(
        (
            f
            for f in manifest["fixtures"]
            if has_golden(f)
            and any(a["declared"] is None for a in authored_assertions(manifest_path, f))
        ),
        None,
    )
    if fx is None:
        _no_golden_controls(check, manifest_path, manifest, rtol, atol)
        if failures:
            print(f"\nself-test: {len(failures)} FAILURE(S)")
            return 1
        print("\nself-test: OK (no fixture carries a golden, so the golden controls do not apply)")
        return 0
    authored, golden = _undeclared(
        authored_assertions(manifest_path, fx), read_json(golden_path(manifest_path, fx))
    )
    fx = {k: v for k, v in fx.items() if k != "cases"}
    good = _stub_entry(authored, golden)
    args = (golden, authored, rtol, atol, "julia", "native")

    check(
        compare_fixture(fx, good, *args)["status"] == "ok",
        "control/clean-answer-passes",
        "a clean answer did not pass",
    )

    # The golden band on its own: the DOCUMENT's band is opened wide so that
    # only the golden can reject the moved value.
    moved = copy.deepcopy(good)
    base = _num(moved["assertions"][0]["actual"])
    moved["assertions"][0]["actual"] = (base + 1.0) * 1e3 + 7.0
    wide = [{**a, "atol": math.inf} for a in authored]
    check(
        compare_fixture(fx, moved, golden, wide, rtol, atol, "julia", "native")["status"] == "fail",
        "control/value-off-the-golden-rejected",
        "a value far outside the golden band was accepted",
    )

    dropped = copy.deepcopy(good)
    dropped["assertions"] = dropped["assertions"][1:]
    check(
        compare_fixture(fx, dropped, *args)["status"] == "fail",
        "control/missing-assertion-rejected",
        "a missing assertion was accepted",
    )

    failed_pred = copy.deepcopy(good)
    failed_pred["assertions"][0]["passed"] = False
    failed_pred["assertions"][0]["message"] = "synthetic"
    check(
        compare_fixture(fx, failed_pred, *args)["status"] == "fail",
        "control/failed-predicate-rejected",
        "an assertion the binding itself failed was accepted",
    )

    check(
        compare_fixture(fx, {"error": "synthetic"}, *args)["status"] == "error",
        "control/error-rejected",
        "an adapter error was accepted",
    )

    refusal = {"status": "refused", "code": "synthetic_code", "reason": "synthetic"}
    check(
        compare_fixture(fx, refusal, *args)["status"] == "refused_unnamed",
        "control/unnamed-refusal-rejected",
        "a refusal no ledger entry covers was accepted",
    )

    # An exclusion the ledger DOES carry is a named exclusion: green, reported.
    named = copy.deepcopy(fx)
    named["required"] = {b: [] for b in manifest["bindings_required"]}
    named["named_exclusions"] = [
        {
            "binding": "julia",
            "compilers": ["native"],
            "code": "synthetic_code",
            "reason": "self-test control",
        }
    ]
    r = compare_fixture(named, refusal, *args)
    check(
        r["status"] == "ok" and r.get("outcome") == "named_exclusion",
        "control/named-refusal-is-an-exclusion",
        f"a ledgered refusal was not reported as a named exclusion: {r}",
    )
    wrong = {"status": "refused", "code": "other_code", "reason": "synthetic"}
    check(
        compare_fixture(named, wrong, *args)["status"] == "refused_wrong_code",
        "control/refusal-code-drift-rejected",
        "a refusal whose code moved away from the ledger was accepted",
    )

    # A snapshot goes when its last fixture does: the fixture now refuses native
    # compilation, or the tier no longer has the binding in scope.
    import argparse

    snapshot_fixture = copy.deepcopy(named)
    snapshot_fixture.pop("property_exclusions", None)
    snapshot_fixture["named_exclusions"][0]["code"] = "unsupported_construct"
    only = {**manifest, "bindings_required": ["julia"], "fixtures": [snapshot_fixture]}
    built = {**snapshot_fixture, "required": {"julia": []}, "named_exclusions": []}
    out_of_scope = {
        "scope_excluded": {"julia": {"compilers": ["native"], "reason": "self-test control"}},
        "fixtures": [built],
    }
    for label, variant in (("refusal", only), ("scope-exclusion", {**only, **out_of_scope})):
        with tempfile.TemporaryDirectory() as directory:
            mp = Path(directory) / "manifest.json"
            mp.write_text(json.dumps(variant))
            snapshot = lowering_path(mp, "julia")
            snapshot.parent.mkdir()
            header = {"binding": "julia", "compiler": LOWERING_COMPILER}
            entry = [{"tests": ["synthetic"], "lowering": {"rules": []}}]
            snapshot.write_text(json.dumps({**header, "fixtures": {fx["id"]: entry}}))
            rc = write_lowering_mode(
                argparse.Namespace(
                    write_lowering=True,
                    manifest=mp,
                    bindings="julia",
                    compiler=LOWERING_COMPILER,
                    adapter_output=Path(directory) / "never-written.json",
                )
            )
            check(
                rc == 0 and not snapshot.exists(),
                f"control/remove-last-lowering-snapshot/{label}",
                f"--write-lowering exited {rc}; the snapshot exists: {snapshot.exists()}",
            )

    _authored_verdict_controls(check, manifest, manifest_path, fx, authored, good, rtol, atol)
    _golden_controls(check, fx, authored, golden, good, rtol, atol)
    _jax_controls(check, fx, named, refusal)
    _declared_case_controls(check, fx, authored[0], rtol, atol)
    _availability_controls(check, manifest, fx, golden, authored, good, rtol, atol)
    _optional_participant_controls(check, manifest_path, manifest, fx, golden, authored, rtol, atol)
    _output_identity_controls(check)
    for binding in dict.fromkeys(b for gated in PROPERTIES.values() for b in gated):
        _property_controls(check, fx, authored, binding)

    if failures:
        print(f"\nself-test: {len(failures)} FAILURE(S)")
        return 1
    print("\nself-test: OK")
    return 0


def _authored_verdict_controls(
    check: Any,
    manifest: dict,
    manifest_path: Path,
    fx: dict,
    authored: list[dict],
    good: dict,
    rtol: float,
    atol: float,
) -> None:
    """The runner's OWN §6.6.3 verdict on the document's `expected`, which it
    must reach whatever the binding's `passed` says. Run with NO golden, the
    shape a fixture the reference refuses has, where this is the whole gate."""
    no_golden = (None, authored, rtol, atol, "python", "native")

    # The predicate itself, on esm-spec §6.6.3's own worked examples.
    cases = [
        ((1.6, 1.0, 0.5, 0.0), True, "the relative scale is max(|a|, |e|), not |e|"),
        ((1e-320, 0.0, 0.5, 0.0), False, "no epsilon floor under the relative bound"),
        ((0.0, 0.0, 0.0, 0.0), True, "an exact band admits the exact value"),
        ((math.nextafter(1.0, 2.0), 1.0, 0.0, 0.0), False, "an exact band is exact"),
        ((-0.0, 0.0, 0.0, 0.0), True, "a signed zero equals zero"),
        ((math.inf, 1.0, 0.5, 1e300), False, "no bound admits an infinity"),
        ((math.inf, math.inf, 0.0, 0.0), True, "the same infinity matches itself"),
        ((math.nan, math.nan, 1.0, 1.0), False, "NaN never passes"),
        ((1.0 + 1e-10, 1.0, 0.0, 1e-9), True, "either bound is sufficient"),
    ]
    for (a, e, rel, ab), want, why in cases:
        check(
            within(a, e, rel, ab) is want,
            f"control/predicate/{why}",
            f"within({a!r}, {e!r}, rel={rel!r}, abs={ab!r}) should be {want}",
        )

    check(
        compare_fixture(fx, good, *no_golden)["status"] == "ok",
        "control/no-golden/clean-answer-passes",
        "a clean answer did not pass on the authored expectation alone",
    )
    lie = copy.deepcopy(good)
    first = authored[0]
    lie["assertions"][0]["actual"] = (abs(first["expected"]) + 1.0) * 1e3 + 7.0
    r = compare_fixture(fx, lie, *no_golden)
    check(
        r["status"] == "fail",
        "control/no-golden/passed-with-wrong-actual-rejected",
        f"a binding that reported PASSED on a value outside the document's band was accepted: {r}",
    )
    for label, patch in (
        ("non-boolean-passed-rejected", {"passed": "true"}),
        ("boolean-actual-rejected", {"actual": True}),
        ("non-finite-actual-rejected", {"actual": "Infinity"}),
        ("misspelled-non-finite-rejected", {"actual": "inf"}),
        ("null-actual-rejected", {"actual": None}),
    ):
        bad = copy.deepcopy(good)
        bad["assertions"][0].update(patch)
        check(
            compare_fixture(fx, bad, *no_golden)["status"] == "fail",
            f"control/no-golden/{label}",
            f"{patch} was accepted",
        )
    exact = [{**a, "rtol": 0.0, "atol": 0.0} for a in authored]
    at = copy.deepcopy(good)
    for row, a in zip(at["assertions"], exact):
        row["actual"] = a["expected"]
    nudged = copy.deepcopy(at)
    nudged["assertions"][0]["actual"] = math.nextafter(exact[0]["expected"], math.inf)
    exact_args = (None, exact, rtol, atol, "python", "native")
    check(
        compare_fixture(fx, at, *exact_args)["status"] == "ok"
        and compare_fixture(fx, nudged, *exact_args)["status"] == "fail",
        "control/no-golden/exact-band-is-exact",
        "a `{rel: 0, abs: 0}` band did not admit exactly the expected value and nothing else",
    )

    _no_golden_controls(check, manifest_path, manifest, rtol, atol)


def _no_golden_controls(
    check: Any, manifest_path: Path, manifest: dict, rtol: float, atol: float
) -> None:
    """The fixtures that carry no golden: the authored expectation, or the
    expected fault, is their whole gate, so a wrong answer must fail there too."""
    for nfx in (f for f in manifest["fixtures"] if not has_golden(f)):
        n_authored = authored_assertions(manifest_path, nfx)
        honest = _oracle_entry(n_authored)
        n_args = (None, n_authored, rtol, atol, "python", "native")
        if expected_fault_code(nfx) is not None:
            # A fault fixture inverts the gate: answering the assertions, even
            # exactly as authored, is the laundered read it exists to catch.
            other = {"status": "refused", "code": "compiler_refused_rule", "reason": "no"}
            nreq = nfx.get("required") or {}
            r_bind = next((b for b in sorted(nreq) if "native" in (nreq[b] or [])), None)
            if r_bind is None:
                check(
                    False,
                    f"control/{nfx['id']}/expected-fault-is-required",
                    "no binding is required to run it natively",
                )
                continue
            faulted = {
                "status": "refused",
                "code": expected_fault_code(nfx, r_bind),
                "reason": "fault",
            }
            n_args = (None, n_authored, rtol, atol, r_bind, "native")
            check(
                compare_fixture(nfx, faulted, *n_args)["status"] == "ok"
                and compare_fixture(nfx, honest, *n_args)["status"] == "fail"
                and compare_fixture(nfx, other, *n_args)["status"] == "fail"
                and compare_fixture(nfx, {"error": "boom"}, *n_args)["status"] == "fail",
                f"control/{nfx['id']}/expected-fault-is-required",
                "a fault fixture admitted a finite answer, another code or an error",
            )
            # ... and ONLY of the compilers `required` names: a participant the
            # ledger leaves out is reported, never failed, whatever it answers.
            u_bind = next(
                b
                for b in ALL_BINDINGS
                if "native" not in (nreq.get(b) or []) and excluded_reason(nfx, b, "native") is None
            )
            u_args = (None, n_authored, rtol, atol, u_bind, "native")
            check(
                all(
                    compare_fixture(nfx, out, *u_args)["status"] == "ok"
                    for out in (faulted, honest, other, {"error": "boom"})
                )
                and compare_fixture(nfx, other, *u_args)["outcome"] == "fault_not_required",
                f"control/{nfx['id']}/expected-fault-binds-only-required",
                "a compiler outside the fixture's `required` ledger was held to the fault",
            )
            # A binding with its own spelling of the fault is held to that
            # spelling, and the common one is another code for it.
            common = nfx["expected_fault"]["code"]
            for b, spelled in sorted((nfx["expected_fault"].get("binding_codes") or {}).items()):
                if spelled == common or "native" not in (nreq.get(b) or []):
                    continue
                b_args = (None, n_authored, rtol, atol, b, "native")
                check(
                    compare_fixture(
                        nfx, {"status": "refused", "code": spelled, "reason": "fault"}, *b_args
                    )["status"]
                    == "ok"
                    and compare_fixture(
                        nfx, {"status": "refused", "code": common, "reason": "fault"}, *b_args
                    )["status"]
                    == "fail",
                    f"control/{nfx['id']}/expected-fault-binding-spelling",
                    f"{b} was not held to its own spelling {spelled!r} of the fault",
                )
            _fault_exclusion_controls(check, nfx, n_authored, honest, rtol, atol)
            continue
        dishonest = copy.deepcopy(honest)
        dishonest["assertions"][0]["actual"] = (abs(n_authored[0]["expected"]) + 1.0) * 1e3 + 7.0
        check(
            compare_fixture(nfx, honest, *n_args)["status"] == "ok"
            and compare_fixture(nfx, dishonest, *n_args)["status"] == "fail",
            f"control/{nfx['id']}/no-golden-fixture-holds-to-the-document",
            "the document's own expectation did not gate a fixture that carries no golden",
        )


def _jax_controls(check: Any, fx: dict, named: dict, refusal: dict) -> None:
    """The tolerance floor of the `jax` compiler and its exclusions, which fail as
    soon as they stop holding. Run on an exact band and a field `x` that holds an
    exact zero beside a large value, where the floor is the whole tolerance."""
    want = {"declared": None, "test_id": "t", "rtol": 0.0, "atol": 0.0}
    authored = [
        {**want, "assertion_idx": 1, "variable": "x", "expected": 1000.0},
        {**want, "assertion_idx": 2, "variable": "x", "expected": 0.0},
        {**want, "assertion_idx": 3, "variable": "y", "expected": 0.0},
    ]
    golden = {"assertions": [{**a, "actual": a["expected"]} for a in authored]}
    floor = compiler_atol("jax", 0.0, 1000.0)
    clean = {k: v for k, v in fx.items() if k not in (JAX_EXCLUSIONS, "named_exclusions")}

    def gate(idx: int, actual: float, compiler: str = "jax", fixture: dict = clean, **row: Any):
        rows = [{**a, "passed": True, "actual": a["expected"]} for a in authored]
        rows[idx].update({"actual": actual, "passed": actual == authored[idx]["expected"], **row})
        args = (golden, authored, 0.0, 0.0, "python", compiler)
        return compare_fixture(fixture, {"assertions": rows}, *args)["status"]

    for ok, label in (
        (gate(1, 0.5 * floor) == "ok", "residue-beside-a-large-value-admitted"),
        (gate(1, 0.5 * floor, "native") == "fail", "floor-is-not-for-native"),
        (gate(1, 10.0 * floor) == "fail", "value-outside-the-floor-rejected"),
        (gate(2, 0.5 * floor) == "fail", "floor-is-per-field"),
        (gate(1, 0.5 * floor, passed=True) == "fail", "broken-predicate-rejected"),
        (gate(0, math.inf) == "fail", "infinity-rejected"),
    ):
        check(ok, f"control/jax/{label}", "the tolerance floor gave the wrong verdict")

    listed = {**clean, JAX_EXCLUSIONS: {"y": "self-test control"}}
    check(
        gate(2, 1.0, fixture=listed) == "ok" and gate(1, 1.0, fixture=listed) == "fail",
        "control/jax/excluded-assertion-is-the-only-one-excused",
        "an assertion exclusion excused the wrong assertion",
    )
    check(
        gate(2, 0.0, fixture=listed) == "fail",
        "control/jax/excluded-assertion-that-passes-rejected",
        "a stale assertion exclusion was accepted",
    )
    entry = {**named["named_exclusions"][0], "binding": "python", "compilers": ["jax"]}
    refusing = {**clean, "required": {}, "named_exclusions": [entry]}
    check(
        compare_fixture(refusing, refusal, golden, authored, 0.0, 0.0, "python", "jax")["status"]
        == "ok"
        and gate(1, 0.0, fixture=refusing) == "fail",
        "control/jax/excluded-fixture-that-runs-rejected",
        "a named exclusion was not honoured, or a stale one was accepted",
    )


def _fault_exclusion_controls(
    check: Any, fx: dict, authored: list[dict], honest: dict, rtol: float, atol: float
) -> None:
    """A compiler excluded from a fault is held to the outcome its entry records:
    another outcome fails, and the fault itself makes the entry stale."""
    binding = "python"
    fault = {"status": "refused", "code": expected_fault_code(fx, binding), "reason": "fault"}
    other = {"status": "refused", "code": "another_code", "reason": "no"}
    error = {"error": "boom"}
    rows = honest["assertions"]
    uncoded = {"assertions": [{**a, "passed": False, "actual": None} for a in rows]}
    wrong = {"assertions": [{**a, "passed": False, "actual": a["actual"] + 1.0} for a in rows]}
    malformed = [
        {"assertions": bad}
        for bad in (
            [],
            [{}],
            [None],
            rows[:-1],
            rows + rows[:1],
            [{**rows[0], "assertion_idx": -1}, *rows[1:]],
            [{**rows[0], "passed": True, "actual": None}, *rows[1:]],
            [{**rows[0], "passed": 0, "actual": None}, *rows[1:]],
            [{**rows[0], "actual": "invalid"}, *rows[1:]],
        )
    ]
    entry = {"binding": binding, "compilers": ["native"], "reason": "a synthetic entry"}
    for label, extra, admitted, rejected in (
        (
            "evaluated",
            {"outcome": "evaluated"},
            (honest, wrong),
            (uncoded, other, error, *malformed),
        ),
        (
            "uncoded-failure",
            {"outcome": "uncoded_failure"},
            (uncoded,),
            (honest, wrong, other, error, *malformed),
        ),
        (
            "with-a-code",
            {"code": "another_code"},
            (other,),
            (honest, wrong, uncoded, error, *malformed),
        ),
    ):
        excluded = {**fx, "named_exclusions": [{**entry, **extra}]}
        excluded["required"] = {**(fx.get("required") or {}), binding: []}

        def grade(out: dict, f: dict = excluded) -> dict:
            return compare_fixture(f, out, None, authored, rtol, atol, binding, "native")

        try:
            _validate_ledgers(Path("<self-test>"), fx["id"], excluded, [binding])
            valid = True
        except ManifestError:
            valid = False
        check(
            valid
            and all(grade(o).get("outcome") == "named_exclusion" for o in admitted)
            and all(grade(o)["status"] == "fail" for o in rejected)
            and grade(fault)["status"] == "ok"
            and "stale_exclusion" in grade(fault),
            f"control/{fx['id']}/fault-exclusion-{label}",
            "an exclusion from a fault did not hold the compiler to the outcome it records",
        )
    for label, extra in (
        ("with-the-fault", {"code": fault["code"]}),
        ("without-an-outcome", {}),
        ("with-an-unknown-outcome", {"outcome": "refused"}),
        ("with-a-code-and-an-outcome", {"code": "another_code", "outcome": "evaluated"}),
    ):
        bad = {**fx, "required": {**(fx.get("required") or {}), binding: []}}
        bad["named_exclusions"] = [{**entry, **extra}]
        try:
            _validate_ledgers(Path("<self-test>"), fx["id"], bad, [binding])
            accepted = True
        except ManifestError:
            accepted = False
        check(
            not accepted,
            f"control/{fx['id']}/fault-exclusion-{label}-is-a-manifest-error",
            f"an exclusion from the fault recording {extra} was accepted",
        )
    outcomes = {
        owner: compare_fixture(
            {**fx, "reference_binding": owner, "named_exclusions": []},
            honest,
            *(None, authored, rtol, atol, "lean", REFERENCE_COMPILER),
        )["status"]
        for owner in REFERENCE_BINDINGS
    }
    check(
        outcomes == {"julia": "ok", "lean": "fail"},
        f"control/{fx['id']}/fault-holds-its-reference",
        f"Lean answered a fault fixture, graded by its reference as {outcomes}",
    )


def _golden_controls(
    check: Any,
    fx: dict,
    authored: list[dict],
    golden: dict,
    good: dict,
    rtol: float,
    atol: float,
) -> None:
    """A malformed committed golden is a gated failure, never a crash; and
    `--write-golden` mints only from an assertion the reference passed with a
    finite value."""
    for label, bad_value in (("null", None), ("string", "abc"), ("non-finite", "NaN")):
        broken = copy.deepcopy(golden)
        broken["assertions"][0]["actual"] = bad_value
        try:
            r = compare_fixture(fx, good, broken, authored, rtol, atol, "julia", "native")
            ok = r["status"] == "fail"
            detail = f"a {label} golden `actual` was accepted: {r}"
        except Exception as e:  # noqa: BLE001 - the control is that nothing raises
            ok, detail = False, f"a {label} golden `actual` crashed the gate: {e!r}"
        check(ok, f"control/malformed-golden-{label}-is-a-failure", detail)

    reference = copy.deepcopy(good)
    minted, why = mint_golden(fx, reference, authored, rtol, atol)
    check(
        minted is not None
        and {_key(g) for g in minted["assertions"]} == {_key(a) for a in authored},
        "control/mint/clean-reference-mints",
        f"a clean reference answer did not mint a golden covering the document: {why}",
    )
    for label, patch in (
        ("failed", {"passed": False, "message": "synthetic"}),
        ("null", {"actual": None}),
        ("non-finite", {"actual": "Infinity"}),
        ("non-boolean-passed", {"passed": 1}),
    ):
        bad = copy.deepcopy(good)
        bad["assertions"][0].update(patch)
        first = bad["assertions"][0]
        minted, why = mint_golden(fx, bad, authored, rtol, atol)
        named = f"{first['test_id']}#{first['assertion_idx']}"
        check(
            minted is None and any(fx["id"] in w and named in w for w in why),
            f"control/mint/{label}-assertion-refused",
            f"minting from a {label} assertion was not refused by name: {minted!r} {why}",
        )
    refusal = {"status": "refused", "code": "x", "reason": "y"}
    minted, why = mint_golden(fx, refusal, authored, rtol, atol)
    check(minted is None and why, "control/mint/refusal-refused", "a refusal minted a golden")


def _declared_case_controls(check: Any, fx: dict, a: dict, rtol: float, atol: float) -> None:
    """The `cases` of §5.45.7, on one synthetic assertion per declared value:
    the declared value passes and mints, and every other one, the opposite sign
    and the finite one among them, is rejected by the gate and by the mint."""
    values: list[Any] = ["NaN", "Infinity", "-Infinity", -0.0, 0.0, 1.5]
    # A document writes a finite `expected`, so each non-finite value fails it
    # and each zero passes it; 1.5 is a finite value declared to fail.
    for declared in values:
        zero = declared in (0.0, -0.0)
        case = {k: a[k] for k in ("test_id", "assertion_idx", "variable")}
        case.update(actual=declared, passed=zero)
        row = {**a, "expected": 0.0, "rtol": 0.0, "atol": 0.0, "declared": case}
        cfx = {**fx, "cases": [case]}
        name = repr(declared).strip("'")

        def answer(value: Any, passed: bool) -> dict:
            return {"assertions": [{**_stub_row(row, value), "passed": passed}]}

        def grade(entry: dict, ref: Any = declared) -> str:
            golden = {"assertions": [{**case, "actual": ref}]}
            g = compare_fixture(cfx, entry, golden, [row], rtol, atol, "julia", "native")
            n = compare_fixture(cfx, entry, None, [row], rtol, atol, "julia", "native")
            return g["status"] if ref is not declared else f"{g['status']}/{n['status']}"

        good = answer(declared, zero)
        minted, why = mint_golden(cfx, good, [row], rtol, atol)
        text = json.dumps(minted, allow_nan=False)
        check(
            grade(good) == "ok/ok"
            and minted is not None
            and is_declared_value(
                _num(json.loads(text)["assertions"][0]["actual"]), _num(declared), 0.0, 0.0
            ),
            f"control/declared/{name}/passes-and-mints",
            f"graded {grade(good)}, minted {text}: {why}",
        )
        for other in values:
            if other is declared:
                continue
            # A binding that computed `other` would pass or fail it by its own predicate.
            bad = answer(other, other in (0.0, -0.0))
            dressed = answer(other, zero)
            check(
                grade(bad) == grade(dressed) == "fail/fail"
                and mint_golden(cfx, dressed, [row], rtol, atol)[0] is None
                and grade(good, other) == "fail",
                f"control/declared/{name}/rejects-{other}",
                f"{other!r} was accepted where {declared!r} is declared",
            )
        check(
            grade(answer(declared, not zero)) == "fail/fail"
            and grade(answer(None, zero)) == "fail/fail"
            and mint_golden(cfx, answer(declared, not zero), [row], rtol, atol)[0] is None
            and mint_golden(cfx, {"assertions": []}, [row], rtol, atol)[0] is None,
            f"control/declared/{name}/verdict-and-value-are-both-required",
            "the opposite verdict, a null `actual` or no row at all was accepted",
        )
        # The same answer with nothing declared: only a zero, whose sign is then free.
        plain = {**row, "declared": None}
        got = compare_fixture(fx, good, None, [plain], rtol, atol, "julia", "native")["status"]
        check(
            got == ("ok" if zero else "fail"),
            f"control/declared/{name}/undeclared",
            f"the answer graded {got} with no declaration",
        )

        def rejected(**patch: Any) -> bool:
            try:
                bad_case = {**case, **patch}
                _validate_cases(Path("<self-test>"), fx["id"], {**cfx, "cases": [bad_case]})
                _check_case_against_document("<self-test>", {**row, "declared": bad_case})
            except ManifestError:
                return True
            return False

        patches = [
            {"actual": "inf"},
            {"actual": None},
            {"actual": 0},
            {"actual": 1.5, "passed": True},
            {"passed": not zero},
            {"passed": None},
            {"variable": f"not {a['variable']}"},
        ]
        accepted = [p for p in patches if not rejected(**p)]
        check(
            not accepted and not rejected(),
            f"control/declared/{name}/malformed-case-is-a-manifest-error",
            f"accepted {accepted}; the well-formed case rejected: {rejected()}",
        )


def _output_identity_controls(check: Any) -> None:
    """An output is graded only as the binding and compiler it names, and only
    if it is JSON: a bare `NaN` token is not."""
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "native.json"
        path.write_text('{"binding": "julia", "compiler": "native", "fixtures": {"f": NaN}}')
        report = InlineTestsHarness("native").read_output("julia", path, None, None)
        check(
            report["adapter_status"] == "invalid_output",
            "control/reject-bare-nan-token",
            str(report),
        )
        path.write_text(json.dumps({"binding": "julia", "compiler": "native", "fixtures": {}}))
        for binding, compiler in (("julia", "interpreter"), ("rust", "native")):
            report = InlineTestsHarness(compiler).read_output(binding, path, None, None)
            check(
                report["adapter_status"] == "invalid_output",
                f"control/reject-native-julia-as-{binding}-{compiler}",
                str(report),
            )


def _property_controls(check: Any, fx: dict, authored: list[dict], binding: str) -> None:
    """The build properties of §5.45.6 on synthetic `builds` rows of one binding:
    what holds, what must fail, and that nothing is skipped without a named
    exclusion."""
    fx = {**fx, "required": {binding: ["interpreter", "native"], "synthetic": ["native"]}}
    fx.pop("property_exclusions", None)
    tests = list(dict.fromkeys(a["test_id"] for a in authored))

    def entry(**patch: Any) -> dict:
        rows = [
            {
                "test_id": t,
                "rhs": {"M.a": 1.0, "M.b": "Infinity", "M.c": "NaN"},
                "allocated_bytes": 0,
                "lowering": {"rules": ["equation D(M.a): affine"], "kernels": {"box": 2}},
            }
            for t in tests
        ]
        rows[0].update(patch)
        return {"builds": rows}

    reviewed, _ = lowering_entry(tests, _builds_by_test(entry())[0])

    def grade(
        got: Any,
        ref: Any = None,
        f: dict = fx,
        compiler: str = "native",
        lowering: Any = reviewed,
    ) -> dict:
        records = check_properties(
            f, got, ref or entry(), authored, binding, compiler, lowering=lowering
        )
        return {p: r["status"] for p, r in records.items()}

    def rhs(value: Any) -> dict:
        return {"rhs": {"M.a": value, "M.b": "Infinity", "M.c": "NaN"}}

    gating = [p for p in PROPERTIES if property_covers(p, binding, "native")]
    ok = dict.fromkeys(gating, "ok")
    failed = dict.fromkeys(gating, "fail")
    allocation_failed = {p: "fail" if p == "rhs_zero_allocation" else "ok" for p in gating}
    lowering_failed = {p: "fail" if p == "lowering_snapshot" else "ok" for p in gating}

    class CountedRhs(dict):
        reads = 0

        def items(self):
            self.reads += 1
            return super().items()

    cells = CountedRhs.fromkeys(["z", "y", "a", "b", "c"], 1.0)
    records = check_properties(
        fx, entry(rhs=cells), entry(rhs={"d": 1.0}), authored, binding, "native"
    )
    check(cells.reads == 1, f"control/property/{binding}/read-rhs-once", str(cells.reads))
    problems = records["rhs_agreement"].get("problems", [])
    check(
        len(problems) == 1 and problems[0].endswith("['a', 'b', 'c', 'd']"),
        f"control/property/{binding}/four-state-mismatches",
        str(problems),
    )

    ulp = math.nextafter(1.0, 2.0)
    missing = {"builds": entry()["builds"][1:]}
    errored = {"builds": [{"test_id": t, "error": "synthetic"} for t in tests]}
    cases = [
        ("clean-build-holds", grade(entry()), ok),
        ("last-bit-is-inside-the-band", grade(entry(**rhs(ulp))), ok),
        ("no-state-holds", grade(entry(rhs={}), entry(rhs={})), ok),
        (
            "value-off-the-interpreter",
            grade(entry(**rhs(1.0 + 1e-9))),
            {**ok, "rhs_agreement": "fail"},
        ),
        (
            "infinity-off-the-interpreter",
            grade(entry(**rhs("Infinity"))),
            {**ok, "rhs_agreement": "fail"},
        ),
        ("missing-element", grade(entry(rhs={"M.a": 1.0})), {**ok, "rhs_agreement": "fail"}),
        ("missing-reference", grade(entry(), errored), {**ok, "rhs_agreement": "fail"}),
        (
            "unreported-reference",
            grade(entry(), {"assertions": []}),
            {**ok, "rhs_agreement": "fail"},
        ),
        (
            "allocating-call",
            grade(entry(allocated_bytes=16)),
            allocation_failed,
        ),
        (
            "unreported-allocation",
            grade(entry(allocated_bytes=None)),
            allocation_failed,
        ),
        (
            "another-tier",
            grade(entry(lowering={"rules": ["equation D(M.a): scan"], "kernels": {"box": 2}})),
            lowering_failed,
        ),
        (
            "another-kernel-count",
            grade(entry(lowering={"rules": ["equation D(M.a): affine"], "kernels": {"box": 3}})),
            lowering_failed,
        ),
        ("unreported-lowering", grade(entry(lowering=None)), lowering_failed),
        (
            "unrecorded-build",
            grade(entry(), lowering=None),
            {p: "unrecorded" if p == "lowering_snapshot" else "ok" for p in gating},
        ),
        ("unrecorded-and-unreported", grade(entry(lowering=None), lowering=None), lowering_failed),
        (
            "non-number",
            grade(entry(**rhs(None))),
            {p: "ok" if p == "lowering_snapshot" else "fail" for p in gating},
        ),
        ("errored-build", grade(errored), failed),
        ("missing-test", grade(missing), failed),
        ("repeated-test", grade({"builds": entry()["builds"] * 2}), failed),
        ("unreported-builds", grade({"assertions": []}), failed),
        ("missing-fixture", grade(None), failed),
        (
            "refused-document-has-no-build",
            grade({"status": "refused", "code": "synthetic"}),
            dict.fromkeys(gating, "refused"),
        ),
        (
            "interpreter-is-the-reference",
            grade(entry(), compiler="interpreter"),
            {"whole_model_rhs": "ok"},
        ),
        (
            "unrequired-compiler-is-reported",
            grade(errored, compiler="xla"),
            {"whole_model_rhs": "not_required", "rhs_agreement": "not_required"},
        ),
        (
            "agreement-needs-a-required-interpreter",
            grade(entry(), errored, {**fx, "required": {binding: ["native"]}}),
            {**ok, "rhs_agreement": "not_required"},
        ),
    ]
    for label, got, want in cases:
        check(got == want, f"control/property/{binding}/{label}", f"graded {got}; want {want}")

    if "lowering_snapshot" in gating:
        _lowering_record_controls(check, binding)
        seeded = entry()
        for row in seeded["builds"]:
            row["lowering"] = {"rules": ["equation D(M.a): scan"], "kernels": {"box": 2}}
        record = check_properties(
            fx, seeded, entry(), authored, binding, "native", lowering=reviewed
        )["lowering_snapshot"]
        text = "\n".join(record.get("problems", []))
        check(
            all(
                any(line.lstrip().startswith(sign) and form in line for line in text.splitlines())
                for sign, form in (("-", "D(M.a): affine"), ("+", "D(M.a): scan"))
            ),
            f"control/property/{binding}/lowering-diff-names-both-forms",
            text,
        )

    entries = [
        {"property": p, "binding": binding, "compilers": ["native"], "reason": "synthetic"}
        for p in gating
    ]
    excused = {**fx, "property_exclusions": entries}
    clean = check_properties(
        excused, entry(), entry(), authored, binding, "native", lowering=reviewed
    )
    check(
        grade(errored, f=excused) == dict.fromkeys(gating, "excluded")
        and all(r["status"] == "ok" and "stale_exclusion" in r for r in clean.values()),
        f"control/property/{binding}/named-exclusion",
        "an excluded failure was not reported as an exclusion, or a stale entry not noted",
    )
    one = {**fx, "property_exclusions": entries[:1]}
    got = grade(errored, f=one)
    check(
        got == {**failed, entries[0]["property"]: "excluded"},
        f"control/property/{binding}/exclusion-covers-one-property",
        f"excluding {entries[0]['property']} alone graded {got}",
    )

    def rejected(**patch: Any) -> bool:
        bad = {**fx, "property_exclusions": [{**entries[0], **patch}]}
        try:
            _validate_property_exclusions(Path("<self-test>"), fx["id"], bad)
        except ManifestError:
            return True
        return False

    patches = [
        {"property": "synthetic"},
        {"reason": " "},
        {"compilers": []},
        {"compilers": ["xla"]},
        {"compilers": ["native", "native"]},
        {"binding": "synthetic"},
        {"property": "rhs_agreement", "compilers": ["interpreter"]},
        {"property": "rhs_zero_allocation", "compilers": ["interpreter"]},
    ]
    accepted = [p for p in patches if not rejected(**p)]
    check(
        not accepted and not rejected(),
        f"control/property/{binding}/malformed-exclusion-is-a-manifest-error",
        f"accepted {accepted}; the well-formed entry rejected: {rejected()}",
    )
    # The gate itself: a failed property fails the binding, an excluded or an
    # unrecorded one does not.
    gates = {}
    for label, f, got, record in (
        ("fails", fx, errored, reviewed),
        ("excluded", excused, errored, reviewed),
        ("unrecorded", fx, entry(), None),
    ):
        b_report = {"status": "ok", "fixtures": {fx["id"]: {"status": "ok"}}}
        used = gate_properties(
            binding,
            b_report,
            {"fixtures": {fx["id"]: got}},
            {"fixtures": {fx["id"]: entry()}},
            [f],
            {fx["id"]: authored},
            "native",
            DEFAULT_RHS_CLASS,
            {fx["id"]: record},
        )
        gates[label] = (b_report["status"], len(used))
    check(
        gates == {"fails": ("fail", 0), "excluded": ("ok", len(gating)), "unrecorded": ("ok", 0)},
        f"control/property/{binding}/gate",
        f"gated as {gates}",
    )


def _lowering_record_controls(check: Any, binding: str) -> None:
    """A snapshot that names one of a fixture's two tests, and one test it no
    longer has: the named build is held to its record, the other is counted as
    unrecorded, and a record of no gated build as stale."""
    form, other = {"kernels": {"box": 2}}, {"kernels": {"box": 3}}
    entry = [{"tests": ["a", "gone"], "lowering": form}]
    for label, a, b, failing in (
        ("match", form, other, False),
        ("mismatch", other, form, True),
    ):
        rows = {"a": {"lowering": a}, "b": {"lowering": b}}
        recorded, problems, unrecorded = _lowering_snapshot(["a", "b"], rows, entry)
        check(
            (recorded, bool(problems), unrecorded) == (1, failing, 1),
            f"control/property/{binding}/partly-recorded/{label}",
            f"{recorded} recorded, {unrecorded} unrecorded, problems {problems}",
        )

    fixture = {"id": "f", "required": {binding: [LOWERING_COMPILER]}}
    authored = {"f": [{"test_id": "a"}, {"test_id": "b"}]}
    snapshot = {"f": entry, "deleted": [{"tests": ["a"], "lowering": form}]}
    for label, manifest, want in (
        ("counted", {"fixtures": [fixture]}, (1, 1, 2)),
        ("not-required", {"fixtures": [{**fixture, "required": {}}]}, (0, 0, 3)),
        ("scope-excluded", {"fixtures": [fixture], "scope_excluded": {binding: ""}}, (0, 0, 3)),
        (
            "jax-excluded",
            {
                "fixtures": [fixture],
                "scope_excluded": {binding: {"compilers": ["jax"], "reason": "self-test"}},
            },
            (1, 1, 2),
        ),
    ):
        counts = lowering_coverage(manifest, authored, snapshot, binding)
        check(
            tuple(counts.values()) == want
            and LOWERING_COMMAND.format(binding=binding) in coverage_line(counts, binding),
            f"control/property/{binding}/stale-record/{label}",
            f"counted {counts}",
        )

    malformed = [None, [], [{"tests": []}], [{"tests": ["a"], "lowering": {}}], entry * 2]
    accepted = []
    with tempfile.TemporaryDirectory() as directory:
        manifest_path = Path(directory) / "manifest.json"
        path = lowering_path(manifest_path, binding)
        path.parent.mkdir()
        for bad in malformed:
            header = {"binding": binding, "compiler": LOWERING_COMPILER}
            path.write_text(json.dumps({**header, "fixtures": {"f": bad}}))
            try:
                load_lowering(manifest_path, binding)
                accepted.append(bad)
            except ManifestError:
                pass
    check(not accepted, f"control/property/{binding}/malformed-snapshot", f"accepted {accepted}")


def _optional_participant_controls(
    check: Any,
    manifest_path: Path,
    manifest: dict,
    fx: dict,
    golden: dict,
    authored: list[dict],
    rtol: float,
    atol: float,
) -> None:
    """The optional `lean` participant: unconfigured it is a green, named
    exclusion; configured and wrong it fails like any binding; it cannot be
    required by a manifest, and it mints only the goldens it is the reference
    for."""
    for ok, label, detail in optional_participant_controls("inline-tests"):
        check(ok, label, detail)
    fixtures = [fx]
    goldens = {fx["id"]: golden}
    authored_by_id = {fx["id"]: authored}
    required = set(manifest["bindings_required"])
    absent = InlineTestsHarness("native").missing_record("lean")
    r, _ = gate_binding(
        "lean",
        absent,
        fixtures,
        goldens,
        authored_by_id,
        rtol,
        atol,
        "native",
        gated_as_required("lean", required, absent),
    )
    check(
        absent["adapter_status"] == NOT_CONFIGURED and r["status"] == "skipped",
        "optional/unconfigured-lean-is-skipped",
        f"an unconfigured lean gated as {r['status']} ({absent['adapter_status']})",
    )
    for status in ("ok", "no_output", "timeout", "invalid_output", "unavailable"):
        broken = {"adapter_status": status, "error": status, "fixtures": {}}
        r, _ = gate_binding(
            "lean",
            broken,
            fixtures,
            goldens,
            authored_by_id,
            rtol,
            atol,
            "native",
            gated_as_required("lean", required, broken),
        )
        check(
            r["status"] == "fail",
            f"optional/configured-lean-is-gated/{status}",
            f"a configured lean whose adapter answered {status!r} with no fixtures "
            f"gated as {r['status']}",
        )
    # Only Lean's interpreter may omit the manifest's named assertions.
    variable = authored[0]["variable"]
    scoped = {**fx, "lean_assertion_exclusions": {variable: "requires a trajectory"}}
    entries = _stub_entry(authored, golden)["assertions"]
    covered = {"assertions": [entry for entry in entries if entry["variable"] != variable]}
    if covered["assertions"]:
        scored = compare_fixture(
            scoped, covered, golden, authored, rtol, atol, "lean", "interpreter"
        )
        check(
            scored["status"] == "ok" and scored.get("assertion_exclusions"),
            "optional/lean-reports-assertion-exclusions",
            str(scored),
        )
        for binding, compiler in (("julia", "interpreter"), ("lean", "native")):
            unscoped = compare_fixture(
                scoped, covered, golden, authored, rtol, atol, binding, compiler
            )
            check(
                unscoped["status"] == "fail",
                f"optional/scoped-omission-rejected/{binding}/{compiler}",
                str(unscoped),
            )
        missing = {"assertions": covered["assertions"][1:]}
        check(
            compare_fixture(scoped, missing, golden, authored, rtol, atol, "lean", "interpreter")[
                "status"
            ]
            == "fail",
            "optional/lean-missing-covered-assertion-rejected",
            "Lean omitted an assertion in its coverage",
        )

    # A golden is minted only from the binding its fixture names as reference,
    # and Lean is held to its own golden exactly.
    import argparse
    import contextlib
    import io

    for owner, other in (("julia", "lean"), ("lean", "julia")):
        # Fixtures without goldens can have owner-specific refusal ledgers.
        fixtures = [
            {**f, "path": str(fixture_path(manifest_path, f)), "reference_binding": owner}
            for f in manifest["fixtures"]
            if has_golden(f)
        ]
        variant = {**manifest, "fixtures": fixtures}
        with tempfile.TemporaryDirectory(prefix="inline-tests-mint-") as d:
            mp = Path(d) / "manifest.json"
            mp.write_text(json.dumps(variant))
            with contextlib.redirect_stderr(io.StringIO()) as stderr:
                rc = write_golden_mode(
                    argparse.Namespace(
                        write_golden=True, manifest=mp, bindings=other, compiler=REFERENCE_COMPILER
                    )
                )
        check(
            rc == 2
            and f"these goldens are minted from the {owner} {REFERENCE_COMPILER}"
            in stderr.getvalue(),
            f"control/mint/{other}-refused-where-{owner}-owns",
            f"--write-golden from {other} exited {rc}: {stderr.getvalue()}",
        )
    lean_owned = {**fx, "reference_binding": "lean", "lean_assertion_exclusions": {}}
    moved = _stub_entry(authored, golden)
    first = moved["assertions"][0]
    first["actual"] = math.nextafter(_num(first["actual"]), math.inf)
    r = compare_fixture(
        lean_owned,
        moved,
        golden,
        [{**a, "atol": math.inf} for a in authored],
        1.0,
        1.0,
        "lean",
        "interpreter",
    )
    check(
        r["status"] == "fail",
        "control/lean-reproduces-its-golden-exactly",
        f"Lean's answer one unit in the last place off its own golden was accepted: {r}",
    )

    def rejected(variant: dict) -> bool:
        with tempfile.TemporaryDirectory(prefix="inline-tests-optional-") as d:
            mp = Path(d) / "manifest.json"
            mp.write_text(json.dumps(variant))
            try:
                load_manifest(mp)
                return False
            except ManifestError:
                return True

    # The unmodified manifest must load from the temp dir, or the two controls
    # below would pass for a reason that has nothing to do with lean.
    check(
        not rejected(manifest),
        "optional/control-baseline-loads",
        "the unmodified manifest was rejected when loaded from a temp dir",
    )
    requiring = copy.deepcopy(manifest)
    requiring["bindings_required"] = [*manifest["bindings_required"], "lean"]
    check(
        rejected(requiring),
        "optional/lean-cannot-be-required",
        "a manifest with lean in bindings_required was accepted",
    )
    ledgered = copy.deepcopy(manifest)
    ledgered["fixtures"][0]["required"]["lean"] = [REFERENCE_COMPILER]
    check(
        rejected(ledgered),
        "optional/lean-cannot-be-required-per-fixture",
        "a fixture whose required ledger names lean was accepted",
    )


def _availability_controls(
    check: Any,
    manifest: dict,
    fx: dict,
    golden: dict,
    authored: list[dict],
    good: dict,
    rtol: float,
    atol: float,
) -> None:
    """`unavailable` is the WHOLE adapter output and is gated by
    `bindings_required`; a per-fixture `compiler_unavailable` is an adapter
    that broke that contract, and must not reach the refusal ledger."""
    fixtures = [fx]
    goldens = {fx["id"]: golden}
    authored_by_id = {fx["id"]: authored}
    whole = {"adapter_status": "unavailable", "reason": "synthetic", "fixtures": {}}
    req, _ = gate_binding(
        "julia", whole, fixtures, goldens, authored_by_id, rtol, atol, "xla", True
    )
    opt, _ = gate_binding(
        "julia", whole, fixtures, goldens, authored_by_id, rtol, atol, "xla", False
    )
    check(
        req["status"] == "fail" and opt["status"] == "skipped",
        "control/unavailable-is-red-only-where-required",
        f"a whole-output `unavailable` gated as {req['status']} (required) / "
        f"{opt['status']} (optional); want fail / skipped",
    )
    per_fixture = {
        "status": "refused",
        "code": UNAVAILABLE_CODE,
        "reason": "synthetic",
    }
    ledgered = copy.deepcopy(fx)
    ledgered["required"] = {b: ["native"] for b in manifest["bindings_required"]}
    ledgered["named_exclusions"] = [
        {"binding": "julia", "compilers": ["xla"], "code": UNAVAILABLE_CODE, "reason": "x"}
    ]
    r_plain = compare_fixture(fx, per_fixture, golden, authored, rtol, atol, "julia", "xla")
    r_ledgered = compare_fixture(
        ledgered, per_fixture, golden, authored, rtol, atol, "julia", "xla"
    )
    check(
        r_plain["status"] == "invalid" and r_ledgered["status"] == "invalid",
        "control/per-fixture-unavailable-is-a-broken-adapter",
        f"a per-fixture {UNAVAILABLE_CODE!r} gated as {r_plain['status']} / "
        f"{r_ledgered['status']} (ledgered); want invalid for both",
    )
    try:
        _validate_ledgers(Path("<self-test>"), fx["id"], ledgered, manifest["bindings_required"])
        rejected = False
    except ManifestError:
        rejected = True
    check(
        rejected,
        "control/unavailable-named-exclusion-is-a-manifest-error",
        f"a named exclusion recording {UNAVAILABLE_CODE!r} was accepted by the manifest",
    )

    # native is required for every fixture: leaving it out of a required
    # binding's list, or excusing its refusal with an in-scope code, is a
    # manifest error; an out-of-scope code excuses it.
    def rejects(f, required=tuple(manifest["bindings_required"])):
        try:
            _validate_ledgers(Path("<self-test>"), f["id"], f, list(required))
        except ManifestError:
            return True
        return False

    b0 = NATIVE_STRICT_BINDINGS[0]
    no_native = copy.deepcopy(fx)
    no_native["required"] = {b: ["native"] for b in manifest["bindings_required"]}
    no_native["required"][b0] = ["interpreter"]
    no_native.pop("named_exclusions", None)
    in_scope = copy.deepcopy(no_native)
    in_scope["named_exclusions"] = [
        {"binding": b0, "compilers": ["native"], "code": "compiler_refused_rule", "reason": "x"}
    ]
    out_of_scope = copy.deepcopy(no_native)
    out_of_scope["named_exclusions"] = [
        {"binding": b0, "compilers": ["native"], "code": "unsupported_construct", "reason": "x"}
    ]
    check(
        rejects(no_native) and rejects(in_scope) and not rejects(out_of_scope),
        "control/native-is-required-for-every-fixture",
        f"native left out of {b0}'s required list: rejected={rejects(no_native)}; excused "
        f"by compiler_refused_rule: rejected={rejects(in_scope)}; excused by "
        f"unsupported_construct: rejected={rejects(out_of_scope)} (want True, True, False)",
    )
    # Python is outside the native rule: an in-scope code excuses its native
    # gap, but the gap must still be a named exclusion. Checked as if Python
    # were required, so a tier that scope-excludes Python still tests the rule.
    with_py = tuple(sorted(set(manifest["bindings_required"]) | {"python"}))
    py_bare = copy.deepcopy(no_native)
    py_bare["required"] = {b: ["native"] for b in with_py}
    py_bare["required"]["python"] = ["interpreter"]
    py_named = copy.deepcopy(py_bare)
    py_named["named_exclusions"] = [
        {
            "binding": "python",
            "compilers": ["native"],
            "code": "compiler_refused_rule",
            "reason": "x",
        }
    ]
    check(
        rejects(py_bare, with_py) and not rejects(py_named, with_py),
        "control/python-native-gap-is-a-named-exclusion",
        f"python native left out unnamed: rejected={rejects(py_bare, with_py)}; named with "
        f"compiler_refused_rule: rejected={rejects(py_named, with_py)} (want True, False)",
    )


# === CLI ==================================================================


def parse_args(argv: list[str]) -> Any:
    p = build_parser(
        doc=__doc__,
        default_manifest=DEFAULT_MANIFEST,
        default_output=DEFAULT_OUTPUT,
        manifest_help="The tier manifest (its `runner` must be 'inline_tests').",
        self_test_help=(
            "Validate the manifest and the committed goldens against the documents' own "
            "expectations, and gate the harness's negative controls. Needs no binding."
        ),
    )
    p.add_argument(
        "--compiler",
        default=None,
        help=(
            "Which compiler each adapter builds with (API_SPEC §5.8). REQUIRED for a "
            "producer run and for --write-golden: a stage that names no compiler measures "
            "whatever the library default happens to be."
        ),
    )
    p.add_argument(
        "--adapter-output",
        type=Path,
        default=None,
        help=(
            "Grade this already-written adapter output instead of launching the adapter. "
            "For a BATCHED launch that ran several manifests in one process "
            "(CONFORMANCE_SPEC §5.45.5); requires exactly one --bindings."
        ),
    )
    p.add_argument(
        "--reference-output",
        type=Path,
        default=None,
        help=(
            "This binding's already-written INTERPRETER output, which the rhs_agreement "
            "property compares against (CONFORMANCE_SPEC §5.45.6). Required with "
            "--adapter-output for another compiler; without it the runner launches the "
            "adapter once more under the interpreter."
        ),
    )
    p.add_argument(
        "--write-golden",
        action="store_true",
        help=(
            f"Mint golden/<id>.json of the fixtures whose reference is the named binding "
            f"({' or '.join(REFERENCE_BINDINGS)}), from its {REFERENCE_COMPILER}."
        ),
    )
    p.add_argument(
        "--reference-only",
        action="store_true",
        help="Gate only the fixtures whose reference is the one named binding.",
    )
    p.add_argument(
        "--write-lowering",
        action="store_true",
        help=(
            f"Rewrite lowering/<binding>.json from one binding's own {LOWERING_COMPILER} builds "
            f"and print what changed (CONFORMANCE_SPEC §5.45.6). With --adapter-output it reads "
            f"an already-written output."
        ),
    )
    return p.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv if argv is not None else sys.argv[1:])
    if not args.manifest.is_file():
        _eprint(f"error: manifest not found: {args.manifest}")
        return 2
    if args.self_test:
        return self_test(args.manifest)
    if args.compiler is None:
        _eprint(
            "error: --compiler is required. Every problem-building stage NAMES its "
            "compiler (CONFORMANCE_SPEC §5.44.5); inheriting the library default would "
            "make this stage's goldens say what they measured before."
        )
        return 2
    if args.compiler not in COMPILERS:
        _eprint(
            f"error: --compiler {args.compiler!r} is outside API_SPEC §5.8's vocabulary "
            f"{COMPILERS}. A typo is not a missing runtime."
        )
        return 2
    for mode in (write_golden_mode, write_lowering_mode):
        rc = mode(args)
        if rc is not None:
            return rc
    bindings = [b.strip() for b in args.bindings.split(",") if b.strip()]
    try:
        return run_suite(
            args.manifest,
            bindings,
            args.output,
            args.timeout,
            args.compiler,
            args.adapter_output,
            args.reference_output,
            args.reference_only,
        )
    except ManifestError as e:
        _eprint(f"manifest error: {e}")
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
