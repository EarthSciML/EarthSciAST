#!/usr/bin/env python3
"""Adapt `esm-lean static-assertions` to the inline-test manifest protocol.

With `--check-reference`, hold the fixtures of `--manifest` whose
`reference_binding` is `lean` to what the model computes instead. That is for the
tiers each binding's own test suite drives, which the inline-test runner does not
read: their expected outcomes are a golden file, an `outcome` of the fixture or
its `cases`. `--write-golden` also rewrites the golden files that differ.
"""

import argparse
import importlib.util
import json
import struct
import subprocess
from pathlib import Path

RUNNER = Path(__file__).with_name("run-inline-tests-conformance.py")
SPEC = importlib.util.spec_from_file_location("inline_tests_conformance", RUNNER)
INLINE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(INLINE)
BINARY = INLINE.REPO_ROOT / "formal" / ".lake" / "build" / "bin" / "esm-lean"
REFUSAL_CODES = {
    "E_TREEWALK_CONSTARRAY_OOB",
    "E_TREEWALK_JOIN_OVERLAP",
    "E_TREEWALK_RECUR_UNAVAILABLE",
    "array_default_without_shape",
    "array_shape_mismatch",
    "assertion_coords_invalid",
    "equation_count_mismatch",
    "faq_array_body",
    "faq_bare_array_operand",
    "float_join_key",
    "float32_unsupported",
    "indexed_definition_unsupported_form",
    "inline_array_shape_mismatch",
    "invalid_broadcast_fn",
    "observed_cycle",
    "output_index_without_range",
    "recurrence_group_axis_mismatch",
    "recurrence_not_wellfounded",
    "recurrence_unsupported_form",
    "unbound_index_symbol",
    "unsupported_construct",
}


def decode_float_bits(value):
    return struct.unpack(">d", int(value).to_bytes(8, "big"))[0]


def run_fixture(manifest_path, fixture):
    scope = INLINE.assertion_exclusions(fixture, "lean", "interpreter")
    authored = [
        a
        for a in INLINE.authored_assertions(manifest_path, fixture)
        if INLINE.exclusion_key(scope, a["variable"]) is None
    ]
    keys = [{"test_id": a["test_id"], "assertion_idx": a["assertion_idx"]} for a in authored]
    proc = subprocess.run(
        [
            BINARY,
            "static-assertions",
            INLINE.fixture_path(manifest_path, fixture),
            fixture["model"],
        ],
        input=json.dumps(keys),
        capture_output=True,
        text=True,
    )
    if proc.returncode:
        message = proc.stderr.strip().removeprefix("type error: ")
        code, _, reason = message.partition(": ")
        if code in REFUSAL_CODES:
            return {"status": "refused", "code": code, "reason": reason}
        return {"error": message or f"esm-lean exited {proc.returncode}"}

    bits = json.loads(proc.stdout)
    if not isinstance(bits, list) or len(bits) != len(keys):
        raise ValueError("esm-lean returned the wrong number of assertions")
    assertions = []
    for key, entry, value in zip(keys, authored, bits):
        actual = decode_float_bits(value)
        assertions.append(
            {
                **key,
                "variable": entry["variable"],
                "passed": INLINE.within(actual, entry["expected"], entry["rtol"], entry["atol"]),
                "actual": INLINE.json_number(actual),
            }
        )
    return {"assertions": assertions}


def reference_outcomes(manifest_path, fixture, golden):
    """The manifest's expected outcome of each assertion it gives one: a number,
    or the code of a refusal and the name the refusal must mention."""
    if golden is not None:
        return {INLINE._key(row): float(row["actual"]) for row in golden["assertions"]}
    cases = fixture.get("cases")
    if cases is None:
        [authored] = INLINE.authored_assertions(manifest_path, fixture)
        cases = [{**fixture, "assertion_idx": authored["assertion_idx"]}]
    return {
        (fixture["test_id"], case["assertion_idx"]): float(case["expected"])
        if case["outcome"] in ("pass", "value")
        else (case.get("code") or case["error_code"], case.get("names", ""))
        for case in cases
    }


def check_reference(manifest_path, manifest, write):
    """The differences between the expected outcomes the model owns in this
    manifest and what it computes, and how many fixtures were compared."""
    problems = []
    owned = [
        fx
        for fx in manifest["fixtures"]
        if fx.get("reference_binding", manifest.get("reference_binding")) == "lean"
    ]
    for fixture in owned:
        name = fixture["id"]
        path = INLINE.golden_path(manifest_path, fixture) if "golden" in fixture else None
        golden = INLINE.read_json(path) if path else None
        # `cases` means something else to the inline-test runner.
        result = run_fixture(manifest_path, {k: v for k, v in fixture.items() if k != "cases"})
        if golden is not None and golden["reference_binding"] != "lean" and not write:
            problems.append(f"{name}: {path.name} names another reference_binding")
        got = {INLINE._key(row): row["actual"] for row in result.get("assertions", [])}
        want = reference_outcomes(manifest_path, fixture, golden)
        for key, expected in want.items():
            if isinstance(expected, tuple):
                code, mentioned = expected
                same = result.get("code") == code and mentioned in result["reason"]
            else:
                same = key in got and INLINE._num(got[key]).hex() == expected.hex()
            if not same:
                problems.append(f"{name} {key}: expected {expected!r}, {got.get(key, result)!r}")
        if got.keys() - want.keys():
            problems.append(f"{name}: no expected outcome for {sorted(got.keys() - want.keys())}")
        if golden is not None and write and got.keys() == want.keys():
            for row in golden["assertions"]:
                actual = got[INLINE._key(row)]
                if INLINE._num(actual).hex() != float(row["actual"]).hex():
                    row["actual"] = actual
            golden["reference_binding"] = "lean"
            path.write_text(
                json.dumps(golden, indent=4, ensure_ascii=False) + "\n", encoding="utf-8"
            )
    return problems, len(owned)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--compiler")
    parser.add_argument("--check-reference", action="store_true")
    parser.add_argument("--write-golden", action="store_true")
    args = parser.parse_args()
    if args.check_reference or args.write_golden:
        manifest = INLINE.read_json(args.manifest)
        problems, count = check_reference(args.manifest, manifest, args.write_golden)
        print("\n".join([*problems, f"{count} fixture(s), {len(problems)} difference(s)"]))
        raise SystemExit(1 if problems or not count else 0)
    if args.output is None or args.compiler is None:
        parser.error("an adapter run needs --output and --compiler")
    manifest = INLINE.load_manifest(args.manifest)
    payload = {"binding": "lean", "compiler": args.compiler}
    if args.compiler != "interpreter":
        payload.update(status="unavailable", reason="Lean provides the AST interpreter")
    else:
        fixtures = {}
        for fixture in manifest["fixtures"]:
            try:
                result = run_fixture(args.manifest, fixture)
            except (OSError, ValueError, OverflowError) as e:
                result = {"error": str(e)}
            fixtures[fixture["id"]] = result
        payload["fixtures"] = fixtures
    args.output.write_text(json.dumps(payload, allow_nan=False) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
