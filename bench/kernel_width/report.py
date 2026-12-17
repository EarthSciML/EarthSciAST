"""Tables of the kernel-width benchmark (README.md beside this file).

    python3 report.py --rust <dir> [--rust <dir> ...] [--julia <label>=<dir> ...] \
        [--docs a,b,...] > report.md

Several `--rust` directories (repeated runs) give the median time of each
row; the calibration is the median of theirs.

Each directory holds the JSON files `kernel_width` (Rust) or `kernel_width.jl`
(Julia) wrote with `--json`, one per document; a Rust directory also holds the
`calibration.json` that `kernel_width --calibrate` wrote. For each document
and entry point the report fits `t(w) = a + b w` to the time per call at the
widths measured (weighted least squares on relative error, so the narrow
widths count as much as the wide ones) and, for the tape, splits the time of a
call at each width into

- the fixed cost: `a`, what a call costs whatever its width;
- the arithmetic: the call's element operations (its tape census) at the
  calibrated cost of each operation in compiled loops, the time the same
  arithmetic takes without an interpreter around it;
- the rest of the per-cell cost, `b w` less the arithmetic: the interpreter's
  work per element beyond the arithmetic (loads and stores of the tape's
  buffers, gathers, writes, the loops' own overhead).

The arithmetic share is an estimate from counts and calibrated costs; the
other two come from the measured times.
"""

import argparse
import glob
import json
import math
import os
import re
import statistics

# The calibrated operation each counted operation costs as.
COST_OF = {
    "Add": "Add",
    "Sub": "Add",
    "Neg": "Add",
    "Min": "Add",
    "Max": "Add",
    "And": "Add",
    "Or": "Add",
    "Abs": "Add",
    "Sign": "Add",
    "Floor": "Add",
    "Ceil": "Add",
    "Not": "Add",
    "Count": "Add",
    "Mul": "Mul",
    "Div": "Div",
    "Sqrt": "Sqrt",
    "Select": "Select",
    "Eq": "Lt",
    "Ne": "Lt",
    "Lt": "Lt",
    "Le": "Lt",
    "Gt": "Lt",
    "Ge": "Lt",
    "Pow": "Pow",
    "Exp": "Exp",
    "Ln": "Ln",
    "Log10": "Ln",
}


def op_cost(name, ns):
    base = name.split(":")[-1]
    return ns.get(COST_OF.get(base, "Exp"), ns["Exp"])


def load(d):
    out = {}
    for f in sorted(glob.glob(os.path.join(d, "*.json"))):
        if os.path.basename(f) == "calibration.json":
            continue
        r = json.load(open(f))
        out[os.path.basename(r["document"])[:-4]] = r
    return out


def load_median(dirs):
    """The documents of repeated runs, each row's time the median of the runs'."""
    runs = [load(d) for d in dirs]
    out = {}
    for doc, r in runs[0].items():
        times = {}
        for run in runs:
            for x in run.get(doc, {"rows": []})["rows"]:
                times.setdefault((x["entry"], x["width"]), []).append(x["seconds_per_call"])
        for x in r["rows"]:
            x["seconds_per_call"] = statistics.median(times[(x["entry"], x["width"])])
            x["runs"] = len(times[(x["entry"], x["width"])])
        out[doc] = r
    return out


def fit(points):
    """Weighted least squares of t = a + b w, weights 1 / t^2."""
    sw = swx = swxx = swy = swxy = 0.0
    for w, t in points:
        k = 1.0 / (t * t)
        sw += k
        swx += k * w
        swxx += k * w * w
        swy += k * t
        swxy += k * w * t
    det = sw * swxx - swx * swx
    if len(points) < 2 or det == 0:
        return None
    a = (swxx * swy - swx * swxy) / det
    b = (sw * swxy - swx * swy) / det
    return a, b


def computed(width, chunk):
    """The lanes a call of `width` cells computes, in chunks of `chunk`."""
    if not chunk:
        return width
    return math.ceil(width / chunk) * chunk


def us(x):
    if x is None:
        return "–"
    if x >= 1000:
        return f"{x:,.0f}"
    if x >= 10:
        return f"{x:.0f}"
    if x >= 1:
        return f"{x:.1f}"
    return f"{x:.2f}"


def arithmetic_seconds(census, ns, pow_fast=False):
    """The census's arithmetic at the calibrated costs; with `pow_fast`, every
    `pow` at an exponent of 0 or 1, which the tape answers without the C
    library's `pow` (the census does not see the exponents' values)."""
    cost = dict(ns)
    if pow_fast and "PowZeroOne" in ns:
        cost["Pow"] = ns["PowZeroOne"]
    return sum(n * op_cost(op, cost) for op, n in census["operations"].items()) * 1e-9


# These operations can call the system libm covered by the DSO profile.
LIBM_OPS = {
    "Pow",
    "Exp",
    "Ln",
    "Log10",
    "Sin",
    "Cos",
    "Tan",
    "Asin",
    "Acos",
    "Atan",
    "Atan2",
    "Sinh",
    "Cosh",
    "Tanh",
    "Asinh",
    "Acosh",
    "Atanh",
}


def cheap_seconds(census, ns):
    """The calibrated cost of operations outside the libm profile."""
    return (
        sum(
            n * op_cost(op, ns)
            for op, n in census["operations"].items()
            if op.split(":")[-1] not in LIBM_OPS
        )
        * 1e-9
    )


def libm_share(perf, doc, entry, width):
    """The share of a call's samples in the C maths library, from
    `perf report --sort dso` saved as `<doc>.<entry>.<width>.dso`."""
    if perf is None:
        return None
    p = os.path.join(perf, f"{doc}.{entry}.{width}.dso")
    if not os.path.exists(p):
        return None
    share = 0.0
    for line in open(p):
        m = re.match(r"\s*([\d.]+)%\s+(\S+)", line)
        if m and m.group(2).startswith("libm"):
            share += float(m.group(1)) / 100
    return share


def attribution_limit(census):
    if census.get("behind_jumps"):
        return "jump-dependent"
    if census.get("value_dependent_count"):
        return "value-dependent Count"
    return None


def verdict(fixed, arith_lo, arith_hi):
    """What dominates a call: the fixed cost, the arithmetic or the
    interpretation per element, when the arithmetic is known only between
    `arith_lo` and `arith_hi` (shares of the call's time). Two within 10
    points of each other are reported together."""
    interp_lo = max(0.0, 1.0 - fixed - arith_hi)
    interp_hi = max(0.0, 1.0 - fixed - arith_lo)
    if arith_hi - arith_lo > 0.1 and fixed < max(arith_hi, interp_hi):
        return "arithmetic or interpretation"
    arith = (arith_lo + arith_hi) / 2
    interp = (interp_lo + interp_hi) / 2
    parts = sorted(
        [(fixed, "fixed cost"), (arith, "arithmetic"), (interp, "interpretation")], reverse=True
    )
    if parts[0][0] - parts[1][0] < 0.1:
        return f"{parts[0][1]} and {parts[1][1]}"
    return parts[0][1]


def rust_tables(rs, ns, docs, widths, perf=None):
    lines = []
    lines.append("### Rust: time per call (µs) and per cell (µs), one thread\n")
    lines.append(
        "| Document | whole domain | "
        + " | ".join(f"cells {w}" for w in widths)
        + " | "
        + " | ".join(f"lanes {w}" for w in widths)
        + " |"
    )
    lines.append("|" + " --- |" * (2 + 2 * len(widths)))
    for doc in docs:
        r = rs.get(doc)
        if r is None:
            continue
        rows = {(x["entry"], x["width"]): x for x in r["rows"]}
        whole = [x for x in r["rows"] if x["entry"] == "whole"]
        cells = []
        for entry in ("cells", "lanes"):
            for w in widths:
                x = rows.get((entry, w))
                cells.append(
                    "–"
                    if x is None
                    else f"{us(x['seconds_per_call'] * 1e6)} ({us(x['seconds_per_call'] * 1e6 / w)})"
                )
        lines.append(
            f"| {doc} | "
            + (
                f"{us(whole[0]['seconds_per_call'] * 1e6)} ({whole[0]['width']} cells)"
                if whole
                else "–"
            )
            + " | "
            + " | ".join(cells)
            + " |"
        )
    lines.append("")
    lines.append(
        "### Rust: the tape census per call (cell program; the lane program's is the same but for the cell gather)\n"
    )
    lines.append(
        "| Document | instructions per call | element operations per cell | `pow` / `exp` / `log` per cell | "
        "elements per instruction at 1 / 512 | operations under a select | discarded by the selects (bounds) | "
        "parameter-time section (operations) |"
    )
    lines.append("|" + " --- |" * 8)
    for doc in docs:
        r = rs.get(doc)
        if r is None:
            continue
        rows = {(x["entry"], x["width"]): x for x in r["rows"]}
        c1 = (rows.get(("cells", 1)) or {}).get("census")
        c512 = (rows.get(("cells", 512)) or rows.get(("lanes", 512)) or {}).get("census")
        if c1 is None:
            continue
        a = max(c1["arithmetic"], 1)
        per1 = c1["arithmetic"] / max(c1["dispatches"], 1)
        per512 = c512["arithmetic"] / max(c512["dispatches"], 1) if c512 else None
        lines.append(
            f"| {doc} | {c1['dispatches']:,} | {c1['arithmetic_per_cell']:,.0f} | "
            f"{c1['pow_per_cell']:.0f} / {c1['exp_per_cell']:.0f} / {c1['log_per_cell']:.0f} | "
            f"{per1:.1f} / {per512:.0f} | {100 * c1['under_select'] / a:.0f}% | "
            f"{100 * c1['discarded_min'] / a:.0f}–{100 * c1['discarded_max'] / a:.0f}% | "
            f"{c1['primed_arithmetic']:,} |"
            if per512 is not None
            else f"| {doc} | {c1['dispatches']:,} | {c1['arithmetic_per_cell']:,.0f} | – | – | – | – | – |"
        )
    lines.append("")
    lines.append("### Rust: fixed cost and cost per cell, and what a call's time is made of\n")
    lines.append(
        "Fit of `t(w) = a + b w` over the widths measured. Shares of a call's time at widths 1, 59 and 512: "
        "fixed cost / arithmetic / the rest (the interpretation per element), and the largest. "
        "With a sampling profile, the arithmetic is the samples in the C maths library (measured) "
        "plus the other operations of the census at their calibrated cost (inferred); without one, the census at the "
        "calibrated cost, between every `pow` taking the tape's shortcut for exponents 0 and 1 and none taking it. "
        "The split is unavailable when the census includes skipped jump arms or a value-dependent Count.\n"
    )
    lines.append(
        "| Document | entry | fixed cost `a` (µs) | per cell `b` (µs) | fixed cost per instruction (ns) | "
        "arithmetic per cell in compiled loops (µs) | width 1 | width 59 | width 512 |"
    )
    lines.append("|" + " --- |" * 9)
    verdicts = {}
    for doc in docs:
        r = rs.get(doc)
        if r is None:
            continue
        for entry in ("cells", "lanes"):
            pts = [(x["width"], x["seconds_per_call"]) for x in r["rows"] if x["entry"] == entry]
            f = fit(pts)
            if f is None:
                continue
            a, b = f
            byw = {x["width"]: x for x in r["rows"] if x["entry"] == entry}
            c1 = byw[min(byw)]["census"]
            ar_cell_range = "–"
            if not attribution_limit(c1):
                ar_cell = arithmetic_seconds(c1, ns) / min(byw)
                ar_cell_lo = arithmetic_seconds(c1, ns, pow_fast=True) / min(byw)
                ar_cell_range = f"{us(ar_cell_lo * 1e6)}–{us(ar_cell * 1e6)}"
            cells_txt = []
            for w in (1, 59, 512):
                x = byw.get(w)
                if x is None:
                    cells_txt.append("–")
                    continue
                limit = attribution_limit(x["census"])
                if limit:
                    cells_txt.append(limit)
                    continue
                t = x["seconds_per_call"]
                fixed = max(a, 0.0) / t
                libm = libm_share(perf, doc, entry, w)
                if libm is not None:
                    hi = lo = libm + cheap_seconds(x["census"], ns) / t
                else:
                    hi = arithmetic_seconds(x["census"], ns) / t
                    lo = arithmetic_seconds(x["census"], ns, pow_fast=True) / t
                top = verdict(fixed, lo, hi)
                verdicts[(doc, entry, w)] = (top, fixed, lo, hi)
                ar = (
                    f"{100 * hi:.0f}"
                    if round(100 * lo) == round(100 * hi)
                    else f"{100 * lo:.0f}–{100 * hi:.0f}"
                )
                rest = max(0.0, 1.0 - fixed - hi)
                rest = (
                    f"{100 * rest:.0f}"
                    if lo == hi
                    else f"{100 * rest:.0f}–{100 * max(0.0, 1.0 - fixed - lo):.0f}"
                )
                cells_txt.append(f"{100 * fixed:.0f} / {ar} / {rest}% → {top}")
            per_instr = max(a, 0.0) / max(c1["dispatches"], 1) * 1e9
            lines.append(
                f"| {doc} | {entry} | {us(a * 1e6)} | {b * 1e6:.3f} | {per_instr:.0f} | "
                f"{ar_cell_range} | " + " | ".join(cells_txt) + " |"
            )
    lines.append("")
    return lines, verdicts


def summary_table(rs, docs):
    """One line per document: the times, the fit at cells and the census."""
    lines = [
        "### Rust, every document: one line each\n",
        "| Document | whole domain (µs) | cells 1 (µs) | cells 59, per cell (µs) | lanes 512, per cell (µs) | "
        "fixed cost `a` at cells (µs) | per cell `b` at cells (µs) | element operations per cell | "
        "`pow` per cell | under a select | discarded (bounds) |",
        "|" + " --- |" * 11,
    ]
    for doc in docs:
        r = rs.get(doc)
        if r is None:
            continue
        rows = {(x["entry"], x["width"]): x for x in r["rows"]}
        whole = [x for x in r["rows"] if x["entry"] == "whole"]

        def t(entry, w, per=False):
            x = rows.get((entry, w))
            return "–" if x is None else us(x["seconds_per_call"] * 1e6 / (w if per else 1))

        pts = [(x["width"], x["seconds_per_call"]) for x in r["rows"] if x["entry"] == "cells"]
        f = fit(pts)
        c = (rows.get(("cells", 1)) or (whole[0] if whole else {})).get("census")
        if c:
            a = max(c["arithmetic"], 1)
            census = (
                f"{c['arithmetic_per_cell']:,.0f} | {c['pow_per_cell']:,.0f} | {100 * c['under_select'] / a:.0f}% | "
                f"{100 * c['discarded_min'] / a:.0f}–{100 * c['discarded_max'] / a:.0f}%"
            )
        else:
            census = "– | – | – | –"
        lines.append(
            f"| {doc} | "
            + (
                f"{us(whole[0]['seconds_per_call'] * 1e6)} ({whole[0]['width']} cells)"
                if whole
                else "–"
            )
            + f" | {t('cells', 1)} | {t('cells', 59, True)} | {t('lanes', 512, True)} | "
            + (f"{us(max(f[0], 0) * 1e6)} | {us(f[1] * 1e6)}" if f else "– | –")
            + f" | {census} |"
        )
    lines.append("")
    return lines


def julia_tables(jl_dirs, rs, docs, widths):
    lines = []
    for label, d in jl_dirs:
        js = load(d)
        if not js:
            continue
        lines.append(
            f"### Julia ({label}): time per call (µs), per cell (µs), allocations and bytes per call\n"
        )
        lines.append(
            "| Document | entry | "
            + " | ".join(f"width {w}" for w in widths)
            + " | fixed cost `a` (µs) | per lane computed `b` (µs) | generated functions (sections + sub-functions) | Rust at 1 / 512 (µs) |"
        )
        lines.append("|" + " --- |" * (6 + len(widths)))
        for doc in docs:
            r = js.get(doc)
            if r is None:
                continue
            whole = [x for x in r["rows"] if x["entry"] == "whole"]
            if whole:
                x = whole[0]
                lines.append(
                    f"| {doc} | whole ({x['width']} cells) | {us(x['seconds_per_call'] * 1e6)}; "
                    f"{x['allocations_per_call']} allocations, {x['bytes_per_call']:,} bytes | "
                    + " | " * (len(widths) - 1)
                    + f" | | {x['generated_functions']} + {x['generated_subfunctions']} | |"
                )
            for entry in ("cells", "lanes"):
                byw = {x["width"]: x for x in r["rows"] if x["entry"] == entry}
                if not byw:
                    continue
                # A chunked call computes whole chunks: fit against the
                # lanes computed, not the cells asked for, when there are at
                # least three distinct ones.
                pts = [(computed(w, x.get("chunk")), x["seconds_per_call"]) for w, x in byw.items()]
                f = fit(pts) if len({p for p, _ in pts}) >= 3 else None
                txt = []
                for w in widths:
                    x = byw.get(w)
                    txt.append(
                        "–"
                        if x is None
                        else f"{us(x['seconds_per_call'] * 1e6)} ({us(x['seconds_per_call'] * 1e6 / w)}); "
                        f"{x['allocations_per_call']} / {x['bytes_per_call']:,} B"
                    )
                g = byw[min(byw)]
                chunks = {x.get("chunk") for x in byw.values()}
                chunk = (
                    "chunk = width"
                    if all(x.get("chunk") == w for w, x in byw.items())
                    else "chunk " + ", ".join(str(c) for c in sorted(chunks))
                )
                rr = rs.get(doc, {"rows": []})
                rb = {(x["entry"], x["width"]): x for x in rr["rows"]}
                r1, r512 = rb.get((entry, 1)), rb.get((entry, 512))
                rtxt = (
                    f"{us(r1['seconds_per_call'] * 1e6)} / {us(r512['seconds_per_call'] * 1e6)}"
                    if r1 and r512
                    else "–"
                )
                if f is None:
                    a_txt = b_txt = "–"
                else:
                    a_txt = us(f[0] * 1e6) if f[0] > 0 else "none measurable"
                    b_txt = f"{f[1] * 1e6:.3f}"
                lines.append(
                    f"| {doc} | {entry} ({chunk}) | " + " | ".join(txt) + f" | {a_txt} | {b_txt} | "
                    f"{g['generated_functions']} + {g['generated_subfunctions']} | {rtxt} |"
                )
        lines.append("")
    return lines


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--rust", action="append", required=True)
    ap.add_argument("--julia", action="append", default=[], help="label=dir")
    ap.add_argument("--docs", default=None)
    ap.add_argument("--summary", action="store_true", help="one line per document only")
    ap.add_argument("--perf", default=None, help="directory of `perf report --sort dso` outputs")
    ap.add_argument("--widths", default="1,8,59,512")
    a = ap.parse_args()
    widths = [int(w) for w in a.widths.split(",")]
    rs = load_median(a.rust)
    cals = [json.load(open(os.path.join(d, "calibration.json")))["ns_per_element"] for d in a.rust]
    ns = {k: statistics.median(c[k] for c in cals if k in c) for k in set().union(*cals)}
    docs = a.docs.split(",") if a.docs else sorted(rs)
    out = [
        "## Calibration: compiled arithmetic, ns per element\n",
        " ".join(f"{k} {v:.2f};" for k, v in sorted(ns.items())),
        "",
    ]
    if a.summary:
        print("\n".join(summary_table(rs, docs)))
        return
    lines, _ = rust_tables(rs, ns, docs, widths, a.perf)
    out += lines
    out += julia_tables([tuple(x.rsplit("=", 1)) for x in a.julia], rs, docs, widths)
    print("\n".join(out))


if __name__ == "__main__":
    main()
