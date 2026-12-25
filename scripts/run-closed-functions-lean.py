#!/usr/bin/env python3
"""The Lean model owns the expected values of the closed functions.

Two corpora, both computed by `esm-lean templates` and compared bit for bit:

* every scenario of `tests/closed_functions/<module>/<name>/expected.json`, by
  applying the standard-library definition of that name (`esm:std/interp.esm`,
  `esm:std/calendar.esm`) to the scenario's inputs. A datetime error scenario is a
  time without a calendar date, so its value is NaN (esm-spec §9.8.2). `NOT_LEAN`
  and `out_of_domain` name the few values that are not Lean's.
* every relational rewrite with a golden file
  (`tests/conformance/relational_templates/rewrites/manifest.json`): on each
  caller-data case, each derived set's members (the template's integer keys
  decoded with the entry's `decode`) and extent, the `rank` and `rank_lookup`
  variables and the arg-witness `assignments`. The right-hand side and the inline
  tests need a simulation, keep their Python reference, and count as skipped.

The inline-test tiers of the same definitions (`interp_templates`,
`datetime_templates`, `relational_templates`, `geometry_templates`) are scored by
scripts/run-inline-tests-conformance.py. `scripts/formal-audit.py fixtures` runs
all of them.

    python3 scripts/run-closed-functions-lean.py [--no-build] [--write]

`--write` puts Lean's value into every scenario Lean owns, printing each value it
changes. Prints one summary line; exits 1 on any mismatch or adapter failure.
"""

import argparse
import json
import math
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

from conformance_lib import set_json_value

ROOT = Path(__file__).resolve().parent.parent
FORMAL = ROOT / "formal"
BINARY = FORMAL / ".lake" / "build" / "bin" / "esm-lean"
SCENARIOS = ROOT / "tests" / "closed_functions"
REWRITES = ROOT / "tests" / "conformance" / "relational_templates" / "rewrites"

LIBRARIES = {"datetime": "esm:std/calendar.esm", "interp": "esm:std/interp.esm"}
# The parameter each scenario input binds, in input order.
PARAMETERS = {
    "interp.searchsorted": ("x", "xs"),
    "interp.linear": ("table", "axis", "x"),
    "interp.bilinear": ("table", "axis_x", "axis_y", "x", "y"),
}
# The metaparameters, each the length of the array it sizes.
SIZES = {
    "interp.searchsorted": {"n": "xs"},
    "interp.linear": {"n": "axis"},
    "interp.bilinear": {"nx": "axis_x", "ny": "axis_y"},
}
NONFINITE = {"NaN": math.nan, "Inf": math.inf, "-Inf": -math.inf}
# A committed value the specification does not give, kept until it is ruled on.
NOT_LEAN = {
    ("datetime.julian_day", "jd_plus_0_7_frac"): "the correctly rounded Julian Date, one unit "
    "in the last place from the formula of esm-spec §9.8.2, inside the file's tolerance",
}


def out_of_domain(module, scenario):
    """A datetime scenario at `|t| >= 2^52`: the committed value is that of the
    removed 1.x closed function, and the definition gives NaN (esm-spec §9.8.2)."""
    return module == "datetime" and abs(number(scenario["inputs"][0])) >= 2.0**52


def number(x):
    return NONFINITE[x] if isinstance(x, str) else float(x)


def bits(x):
    return str(struct.unpack("<Q", struct.pack("<d", float(x)))[0])


def exact_value(r):
    """The adapter's value, read from its `bits` (the printed `value` may be
    rounded to a few digits)."""
    return struct.unpack("<d", struct.pack("<Q", int(r["bits"])))[0]


def same(a, b):
    return bits(a) == bits(b) or (math.isnan(a) and math.isnan(b))


def _argument(value):
    if isinstance(value, list):
        return {"op": "const", "args": [], "value": value}
    if isinstance(value, str):  # JSON has no non-finite literal; the quotient is one
        return {"op": "/", "args": [{"NaN": 0, "Inf": 1, "-Inf": -1}[value], 0]}
    return value


def _application(function, inputs):
    names = PARAMETERS.get(function, ("t",))
    given = dict(zip(names, inputs, strict=True))
    bindings = {k: _argument(v) for k, v in given.items()}
    bindings |= {n: len(given[array]) for n, array in SIZES.get(function, {}).items()}
    name = function.split(".")[1]
    return {"op": "apply_operator", "args": [], "name": name, "bindings": bindings}


def evaluate_scenarios(function, scenarios):
    """Lean's value of `function` on each scenario's inputs."""
    module, name = function.split(".")
    doc = {
        "esm": "2.0.0",
        "models": {
            "M": {
                "operator_imports": [{"ref": LIBRARIES[module], "only": [name]}],
                "variables": {},
                "equations": [
                    {"lhs": f"r{i}", "rhs": _application(function, s["inputs"])}
                    for i, s in enumerate(scenarios)
                ],
            }
        },
    }
    with tempfile.TemporaryDirectory() as d:
        path = Path(d) / "scenarios.esm"
        path.write_text(json.dumps(doc))
        proc = subprocess.run(
            [str(BINARY), "templates", str(path)], capture_output=True, text=True, check=False
        )
    if proc.returncode:
        raise RuntimeError(f"esm-lean exited {proc.returncode}: {proc.stderr.strip()}")
    results = {r["name"]: r for r in json.loads(proc.stdout)["results"]}
    return [
        exact_value(r) if "bits" in (r := results.get(f"r{i}", {})) else r
        for i in range(len(scenarios))
    ]


def check_scenarios(write):
    """Every scenario against Lean. Returns (passed, failed, skipped, files, messages)."""
    passed = failed = skipped = 0
    msgs = []
    paths = sorted(SCENARIOS.glob("*/*/expected.json"))
    for path in paths:
        text = path.read_text(encoding="utf-8")
        spec = json.loads(text)
        function = spec["function"]
        module = function.split(".")[0]
        scenarios = spec["scenarios"]
        # An interp error scenario is a misuse the definition has no value for.
        errors = spec.get("error_scenarios", []) if module == "datetime" else []
        values = evaluate_scenarios(function, scenarios + errors)
        for i, (s, got) in enumerate(zip(scenarios + errors, values, strict=True)):
            where = f"{path.relative_to(ROOT)} {s['name']}"
            if not isinstance(got, float):
                failed += 1
                msgs.append(f"FAIL {where}: Lean gives no value: {got}")
                continue
            old = s["expected"] if i < len(scenarios) else "NaN"
            agrees = old is not None and same(got, number(old))
            if out_of_domain(module, s) and i < len(scenarios):
                ok = math.isnan(got)
                skipped += ok
            elif (function, s["name"]) in NOT_LEAN:
                ok = not agrees
                skipped += ok
            else:
                if write and not agrees and i < len(scenarios) and math.isfinite(got):
                    whole = (
                        got.is_integer() and not isinstance(old, float) and bits(got) != bits(-0.0)
                    )
                    new = int(got) if whole else got
                    text = set_json_value(text, "expected", new, text.index(f'"{s["name"]}"'))
                    msgs.append(f"wrote {where}: {old!r} -> {new!r}")
                    agrees = True
                ok = agrees
                passed += ok
            if not ok:
                failed += 1
                msgs.append(f"FAIL {where}: committed {old!r}, Lean {got!r}")
        if write:
            path.write_text(text, encoding="utf-8")
    return passed, failed, skipped, len(paths), msgs


def _rewrite_case(entry, gold, case):
    """One caller-data case of a relational rewrite against its golden values.
    Returns (passed, failed, skipped, messages)."""
    path = ROOT / entry["out"] if "out" in entry else REWRITES / f"{entry['id']}.esm"
    rel = path.relative_to(ROOT)
    model = entry["models"][0]
    cmp = entry["compare"]
    checks = []  # (label, kind, want)
    for faq, want in (gold.get("sets") or {}).items():
        checks.append((f"set {faq}", "set", (faq, want)))
    for key in ("rank", "rank_lookup"):
        if key in gold:
            checks.append(
                (
                    f"{key} {gold[key]['variable']}",
                    "field",
                    (gold[key]["variable"], gold[key]["values"]),
                )
            )
    for var, want in (gold.get("assignments") or {}).items():
        checks.append((f"assignments {var}", "field", (var, want)))
    skipped = 1 if "rhs" in gold else 0
    if not checks:
        return 0, 0, skipped, []
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as fh:
        json.dump(case, fh)
        case_path = fh.name
    try:
        proc = subprocess.run(
            [str(BINARY), "templates", str(path), model, case_path], capture_output=True, text=True
        )
    finally:
        Path(case_path).unlink()
    if proc.returncode != 0:
        return (
            0,
            len(checks),
            skipped,
            [f"FAIL {rel}: esm-lean exited {proc.returncode}: {proc.stderr.strip()}"],
        )
    results = json.loads(proc.stdout)["results"]
    decode = {s["faq"]: s["decode"] for s in cmp.get("sets", [])}
    passed = failed = 0
    msgs = []
    for label, kind, want in checks:
        if kind == "set":
            faq, w = want
            rs = [r for r in results if r.get("set") == faq]
            if not rs or "skipped" in rs[0]:
                skipped += 1
                continue
            r = rs[0]
            if "members" not in r:
                ok, got = False, r.get("error", "no result")
            else:
                d = decode[faq]
                keys = [exact_value({"bits": m["bits"]}) for m in r["members"]]
                got = [
                    [int(k // d["n_b"]) + d["lo"][0], int(k % d["n_b"]) + d["lo"][1]] for k in keys
                ]
                ok = (
                    all(k == math.floor(k) for k in keys)
                    and got == w["members"]
                    and r["extent"] == w["extent"]
                )
        else:
            var, w = want
            rs = [r for r in results if r.get("name") == var]
            if any("skipped" in r for r in rs):
                skipped += 1
                continue
            got = [r.get("bits") for r in rs]
            ok = got == [bits(x) for x in w]
            got = [r.get("value", r.get("error")) for r in rs]
        if ok:
            passed += 1
        else:
            failed += 1
            msgs.append(f"FAIL {rel} {label}: expected {want!r}, got {got!r}")
    return passed, failed, skipped, msgs


def check_rewrites():
    """The relational rewrites with golden files. Returns
    (passed, failed, skipped, fixtures, messages)."""
    manifest = json.loads((REWRITES / "manifest.json").read_text(encoding="utf-8"))
    tp = tf = ts = nf = 0
    msgs = []
    for entry in manifest["rewrites"]:
        if not entry.get("golden"):
            continue
        nf += 1
        gold = json.loads((REWRITES / entry["golden"]).read_text(encoding="utf-8"))
        ts += len(gold.get("inline_tests") or [])
        for case, gc in zip(entry["cases"], gold["cases"]):
            p, f, s, m = _rewrite_case(entry, gc, case)
            tp, tf, ts = tp + p, tf + f, ts + s
            msgs += m
    return tp, tf, ts, nf, msgs


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    ap.add_argument(
        "--no-build", action="store_true", help="do not run `lake build esm-lean` first"
    )
    ap.add_argument("--write", action="store_true", help="write Lean's values into the scenarios")
    args = ap.parse_args()
    if not args.no_build:
        subprocess.run(["lake", "build", "esm-lean"], cwd=FORMAL, check=True)
    totals = [0, 0, 0, 0]
    for *counts, msgs in (check_scenarios(args.write), check_rewrites()):
        totals = [a + b for a, b in zip(totals, counts, strict=True)]
        for m in msgs:
            print(m)
    passed, failed, skipped, files = totals
    print(
        f"closed functions (lean): {passed} passed, {failed} failed, {skipped} skipped "
        f"in {files} files"
    )
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
