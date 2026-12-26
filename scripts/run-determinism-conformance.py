#!/usr/bin/env python3
"""
Cross-binding determinism conformance runner (ess-my4.5).

Backs the normative determinism contract in CONFORMANCE_SPEC.md §5.5 (RFC
semiring-faq-unified-ir §5.7) with an executable, adversarial harness. Value
invention (an integer `edge_key` / `pair_key` key, `distinct`, dense IDs) and
group-by faq joins produce index sets and dense IDs that OTHER nodes consume, so
two bindings that disagree on order or numbering produce *different models*.
This runner asserts they do not.

Two phases, one harness:

  * `--self-test` needs no producer. It asserts that each committed golden is
    coherent (`serialized` is the canonical bytes of `index_set`, the dense IDs
    are its positions), that the rank base-pin round-trips (Julia 1-based
    emission normalizes to the canonical 0-based numbering), and that the
    harness REJECTS non-conforming output (negative controls).

  * PRODUCERS (live — M2 joins + M3 relational engine have landed): each binding
    ships a thin adapter registered via $EARTHSCI_DETERMINISM_ADAPTER_<BINDING>
    (or on PATH as earthsci-determinism-adapter-<binding>). The default run mode
    invokes each adapter on the same manifest — over the canonical input AND
    every adversarial variant — and asserts its serialized index sets + dense IDs
    are byte-identical to the golden (after base normalization) and to each
    other, and that every variant collapses to the golden per binding. Julia /
    Rust / Python are `bindings_required`, so a missing or mismatching producer
    fails the run.

  * THE REFERENCE is the Lean model of the spec (formal/): `--write-golden
    --bindings lean` writes every `expected` block from it, and
    `scripts/formal-audit.py fixtures` (the formal workflow) fails when a
    committed one is not what it computes. In a cross-binding run it is an
    OPTIONAL participant: $EARTHSCI_DETERMINISM_ADAPTER_LEAN (or
    earthsci-determinism-adapter-lean on PATH) enrolls it, and while neither is
    set it is reported as a named, unrequired exclusion (`not_configured`).

See tests/conformance/determinism/README.md for the adapter contract.

Usage:
    python scripts/run-determinism-conformance.py --self-test
    EARTHSCI_DETERMINISM_ADAPTER_LEAN="formal/.lake/build/bin/esm-lean determinism" \\
        python scripts/run-determinism-conformance.py --write-golden --bindings lean
    python scripts/run-determinism-conformance.py \\
        --manifest tests/conformance/determinism/manifest.json \\
        --output  conformance-results/determinism/report.json \\
        [--bindings julia,rust,python]

Exit codes:
    0  self-test passed, or every required binding matched the golden
    1  a contract violation / mismatch (or self-test failed)
    2  manifest / config error (no run attempted)
"""

from __future__ import annotations

import sys
from pathlib import Path
from typing import Any

# The shared harness (manifest loading, adapter dispatch, CLI skeleton) lives
# in scripts/conformance_lib.py; hyphenated runner filenames cannot import
# each other, so put scripts/ on sys.path first.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from conformance_lib import (  # noqa: E402 — needs the sys.path bootstrap above
    ALL_BINDINGS,
    REPO_ROOT,
    AdapterHarness,
    ManifestError,
    _eprint,
    build_parser,
    canonical_serialize as _canonical_serialize,
    cli_main,
    optional_participant_controls,
    print_summary,
    run_producer_suite,
    set_json_value,
    with_optional_bindings,
)
from conformance_lib import load_manifest as _load_manifest  # noqa: E402

# The binding the goldens are minted from (CONFORMANCE_SPEC.md §5.5.4).
REFERENCE_BINDING = "lean"

DEFAULT_MANIFEST = REPO_ROOT / "tests" / "conformance" / "determinism" / "manifest.json"

# Adapter addressing: $EARTHSCI_DETERMINISM_ADAPTER_<BINDING> or
# earthsci-determinism-adapter-<binding> on PATH.
_ADAPTERS = AdapterHarness("determinism")


# The fields of a fixture's `expected` block, and of an adapter's answer.
GOLDEN_FIELDS = ("index_set", "serialized", "dense_ids_canonical")


def canonical_serialize(rows: list) -> str:
    """The canonical byte form of an index set: compact JSON (no spaces),
    UTF-8 (no \\uXXXX escaping), tuples as arrays. Normalizes the index-set
    tuples to lists, then routes through the shared canonical-JSON discipline
    (:func:`conformance_lib.canonical_serialize`) the round-trip idempotence
    contract relies on; it is what 'byte-identical serialized index set' means."""
    return _canonical_serialize([list(r) for r in rows])


def normalize_dense_ids(reported: list[int], emission_base: int) -> list[int]:
    """Rule 3 boundary conversion: map a binding's natively-based dense IDs back
    to the canonical 0-based numbering for comparison."""
    return [i - emission_base for i in reported]


# === Manifest loading =====================================================


def load_manifest(path: Path) -> dict:
    return _load_manifest(
        path,
        categories=("determinism_conformance",),
        fixture_fields=("primitive", "inputs", "expected"),
        validate_fixture=_validate_fixture,
    )


def _validate_fixture(fx: dict, fid: str, path: Path) -> None:
    exp = fx["expected"]
    for field in ("index_set", "serialized", "dense_ids_canonical"):
        if field not in exp:
            raise ManifestError(f"{path}: fixtures[{fid}].expected missing '{field}'")


# === Comparison ===========================================================


def compare_to_golden(fixture: dict, produced: dict, emission_base: int) -> dict:
    """Compare one producer's output for one fixture to the committed golden.
    Byte-identity on the serialized index set; exact equality on dense IDs
    after base normalization."""
    exp = fixture["expected"]
    problems: list[str] = []

    got_ser = produced.get("serialized")
    if got_ser != exp["serialized"]:
        problems.append(
            f"serialized index set differs:\n    golden={exp['serialized']!r}\n"
            f"    got   ={got_ser!r}"
        )

    got_set = produced.get("index_set")
    if got_set != exp["index_set"]:
        problems.append(f"index_set differs: golden={exp['index_set']!r} got={got_set!r}")

    raw_ids = produced.get("dense_ids_canonical")
    if raw_ids is not None and emission_base:
        raw_ids = normalize_dense_ids(raw_ids, emission_base)
    if raw_ids != exp["dense_ids_canonical"]:
        problems.append(
            f"dense IDs differ (after base normalization): "
            f"golden={exp['dense_ids_canonical']!r} got={raw_ids!r}"
        )

    return {"match": not problems, "problems": problems}


def compare_variants(fixture: dict, produced: dict, emission_base: int) -> dict:
    """Assert every adversarial input variant the binding ran collapses to the
    golden output — byte-identical serialized index set and (base-normalized)
    canonical dense IDs. This is the per-binding proof of order-, duplicate-, and
    orientation-independence (CONFORMANCE_SPEC.md §5.5.4): the same engine fed
    permuted / duplicated / reversed inputs MUST emit the identical canonical set.

    A fixture that declares `inputs.variants` whose adapter emitted no matching
    `variants` block is a FAILURE — silence cannot pass the adversarial gate."""
    golden = fixture["expected"]
    declared = fixture.get("inputs", {}).get("variants") or {}
    if not declared:
        return {"match": True, "problems": []}

    produced_variants = produced.get("variants")
    if not isinstance(produced_variants, dict):
        return {
            "match": False,
            "problems": [
                f"adapter emitted no 'variants' for a fixture with "
                f"{len(declared)} adversarial input(s); cannot prove "
                "order-/duplicate-/orientation-independence (§5.5.4)"
            ],
        }

    problems: list[str] = []
    for vname in declared:
        v = produced_variants.get(vname)
        if not isinstance(v, dict):
            problems.append(f"variant {vname!r} missing from adapter output")
            continue
        got_ser = v.get("serialized")
        if got_ser != golden["serialized"]:
            problems.append(
                f"variant {vname!r} did not collapse to golden:\n"
                f"    golden={golden['serialized']!r}\n    got   ={got_ser!r}"
            )
        raw_ids = v.get("dense_ids_canonical")
        if raw_ids is not None and emission_base:
            raw_ids = normalize_dense_ids(raw_ids, emission_base)
        if raw_ids is not None and raw_ids != golden["dense_ids_canonical"]:
            problems.append(
                f"variant {vname!r} dense IDs diverged (after base norm): "
                f"golden={golden['dense_ids_canonical']!r} got={raw_ids!r}"
            )
    return {"match": not problems, "problems": problems}


# === Self-test =============================================================


def self_test(manifest_path: Path) -> int:
    if not manifest_path.is_file():
        _eprint(f"self-test: manifest missing: {manifest_path}")
        return 1
    try:
        manifest = load_manifest(manifest_path)
    except ManifestError as e:
        _eprint(f"self-test: {e}")
        return 1

    rc = 0
    fixtures = manifest["fixtures"]

    # --- Check A: each golden is coherent. ---------------------------------
    for fx in fixtures:
        golden = fx["expected"]
        rows = golden["index_set"]
        ok = golden["serialized"] == canonical_serialize(rows) and golden[
            "dense_ids_canonical"
        ] == list(range(len(rows)))
        if ok:
            print(f"self-test OK   [{fx['id']}]: golden is coherent ({golden['serialized']})")
        else:
            rc = 1
            _eprint(f"self-test FAIL [{fx['id']}]: serialized or dense IDs contradict index_set")

    # --- Check B: rank base-pin round-trips (Julia 1-based -> canonical). ---
    julia_base = manifest.get("rank_base_pin", {}).get("julia", 1)
    for fx in fixtures:
        canonical = fx["expected"]["dense_ids_canonical"]
        julia_emission = [i + julia_base for i in canonical]
        if normalize_dense_ids(julia_emission, julia_base) != canonical:
            rc = 1
            _eprint(f"self-test FAIL [{fx['id']}]: base-pin round-trip broke")
        else:
            print(
                f"self-test OK   [{fx['id']}]: rank base-pin round-trips "
                f"(julia {julia_emission} -> canonical {canonical})"
            )

    # --- Check C: negative controls — the harness must REJECT bad output. --
    # First-seen / unsorted order must be flagged, not accepted.
    ref_fx = next(f for f in fixtures if f["id"] == "edge_enumeration")
    golden_set = ref_fx["expected"]["index_set"]
    if len(golden_set) >= 2:
        scrambled = [golden_set[-1], *golden_set[:-1]]  # rotate: no longer sorted
        bad = {
            "index_set": scrambled,
            "serialized": canonical_serialize(scrambled),
            "dense_ids_canonical": list(range(len(scrambled))),
        }
        verdict = compare_to_golden(ref_fx, bad, emission_base=0)
        if verdict["match"]:
            rc = 1
            _eprint(
                "self-test FAIL [neg/first_seen_order]: harness accepted "
                "unsorted index set (it must reject)"
            )
        else:
            print("self-test OK   [neg/first_seen_order]: unsorted output rejected")

    # A float key component is not the integer it equals.
    floats = [[float(component) for component in row] for row in golden_set]
    bad = {**ref_fx["expected"], "index_set": floats, "serialized": canonical_serialize(floats)}
    if compare_to_golden(ref_fx, bad, emission_base=0)["match"]:
        rc = 1
        _eprint("self-test FAIL [neg/float_in_key]: harness accepted float key components")
    else:
        print("self-test OK   [neg/float_in_key]: float key components rejected")

    # The optional `lean` participant: unconfigured is a named green exclusion.
    for ok, label, detail in optional_participant_controls("determinism"):
        if ok:
            print(f"self-test OK   [{label}]")
        else:
            rc = 1
            _eprint(f"self-test FAIL [{label}]: {detail}")

    print("\nself-test:", "OK" if rc == 0 else "FAILED")
    return rc


# === Default run mode (producers, M2/M3) ==================================


def run_suite(
    manifest_path: Path, bindings: list[str], output_path: Path, timeout: float | None
) -> int:
    manifest = load_manifest(manifest_path)
    pin = manifest.get("rank_base_pin", {})

    if not bindings:
        bindings = list(manifest.get("bindings_required") or [])
        bindings.extend(b for b in (manifest.get("bindings_optional") or []) if b not in bindings)
        # The optional participants (`lean`) join every default run: reported as
        # a named, unrequired exclusion when unconfigured, gated like any binding
        # when configured.
        bindings = with_optional_bindings(bindings)
    for b in bindings:
        if b not in ALL_BINDINGS:
            _eprint(f"error: unknown binding {b!r}; known: {ALL_BINDINGS}")
            return 2

    required = set(manifest.get("bindings_required") or [])
    fixtures = manifest["fixtures"]

    def compare_fixture(binding: str, fx: dict, produced: dict) -> dict:
        # A producer that bothered to REGISTER (adapter_status == ok) must
        # conform — a mismatch always fails the run, optional or not. Optional
        # bindings get a pass only by being absent (reported "skipped").
        b_base = pin.get(binding, 0)
        verdict = compare_to_golden(fx, produced, b_base)
        variants = compare_variants(fx, produced, b_base)
        match = verdict["match"] and variants["match"]
        return {
            "status": "ok" if match else "mismatch",
            "problems": verdict["problems"] + variants["problems"],
        }

    return run_producer_suite(
        harness=_ADAPTERS,
        bindings=bindings,
        required=required,
        fixtures=fixtures,
        manifest_path=manifest_path,
        output_path=output_path,
        timeout=timeout,
        compare_fixture=compare_fixture,
        print_report=lambda r: print_summary(r, "=== Determinism Conformance Report ==="),
        no_producers_message=(
            "No determinism adapters registered for any requested binding, and none are required."
        ),
    )


# === Golden minting =======================================================


def write_golden_mode(args: Any) -> int | None:
    """Write every fixture's `expected` block from the reference, which must send
    every adversarial variant to the same output first."""
    if not args.write_golden:
        return None
    if args.bindings != REFERENCE_BINDING:
        _eprint(f"error: goldens are minted from {REFERENCE_BINDING}; pass --bindings lean")
        return 2
    fixtures = load_manifest(args.manifest)["fixtures"]
    payload = _ADAPTERS.collect([REFERENCE_BINDING], args.manifest, args.timeout)["lean"]
    if payload["adapter_status"] != "ok":
        _eprint(f"error: the reference adapter did not run: {payload.get('error')}")
        _eprint(payload.get("stderr", ""))
        return 1
    text = args.manifest.read_text(encoding="utf-8")
    for fx in fixtures:
        produced = payload["fixtures"][fx["id"]]
        expected = {key: produced[key] for key in GOLDEN_FIELDS}
        verdict = compare_variants({**fx, "expected": expected}, produced, 0)
        if not verdict["match"]:
            _eprint(f"error: {fx['id']}: {verdict['problems']}")
            return 1
        start = text.index('"expected"', text.index(f'"id": "{fx["id"]}"'))
        for key, value in expected.items():
            if fx["expected"].get(key) != value:
                print(f"{fx['id']}: {key} {fx['expected'].get(key)!r} -> {value!r}")
                text = set_json_value(text, key, value, start)
    args.manifest.write_text(text, encoding="utf-8")
    return 0


# === CLI ==================================================================


def parse_args(argv: list[str]):
    parser = build_parser(
        doc=__doc__,
        default_manifest=DEFAULT_MANIFEST,
        default_output=Path("conformance-results/determinism/report.json"),
        manifest_help="Path to the determinism manifest.json.",
        self_test_help="Check the committed goldens' coherence and the harness's "
        "negative controls, then exit.",
    )
    parser.add_argument(
        "--write-golden",
        action="store_true",
        help=f"Write every `expected` block from {REFERENCE_BINDING}.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    return cli_main(
        argv,
        parse_args=parse_args,
        self_test=self_test,
        run_suite=run_suite,
        extra_mode=write_golden_mode,
    )


if __name__ == "__main__":
    sys.exit(main())
