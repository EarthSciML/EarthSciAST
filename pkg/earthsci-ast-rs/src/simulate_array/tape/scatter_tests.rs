//! The one-pass equality scatter (`lower/scatter.rs`): which lowering each
//! shape takes, bit-identical to the interpreter in both executors.

use super::test_support::{
    ab_check, ab_check_at_times, ab_check_compiled, apply, compile, fast_dy, op, opcount,
    seeded_state,
};
use serde_json::{Value, json};

thread_local! {
    pub(super) static COMPILES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static EVALS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn repeated_calls_share_work_and_untaken_arguments_do_none() {
    for taken in [false, true] {
        let depth = 6;
        let pin = apply(
            "guarded",
            json!({"c": if taken {1} else {0}, "b": apply("level6", json!({"v":"i"}))}),
        );
        let mut doc = with_operators(scatter_doc(
            6,
            op("==", vec![json!("j"), pin]),
            json!({"op":"index","args":["u","i"]}),
        ));
        let ops = &mut doc["models"]["M"]["operators"];
        ops["level0"] = json!({"params":["v"],"body":"v"});
        for i in 1..=depth {
            let prev = apply(&format!("level{}", i - 1), json!({"v":"v"}));
            ops[format!("level{i}")] =
                json!({"params":["v"],"body":op("max",vec![prev.clone(),prev])});
        }
        COMPILES.set(0);
        CALLS.set(0);
        EVALS.set(0);
        let prog = ab_check(doc, -2.0, 2.0);
        assert_eq!(opcount(&prog, "SegReduce"), 1);
        let builds = COMPILES.get();
        assert!(builds > 0);
        assert_eq!(CALLS.get(), builds * (depth + 2));
        // Guard and condition, plus at most a body and binding per level
        // and the guarded argument itself when taken.
        let per_point = if taken { 3 + 2 * (depth + 1) } else { 2 };
        assert_eq!(EVALS.get(), builds * 6 * per_point);
    }
}

fn fixture(rel: &str) -> Value {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel);
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&text).expect("fixture is JSON")
}

/// `D(u[j]) = Σ_{i : filter} body` over `j, i ∈ [1, n]`.
fn scatter_doc(n: i64, filter: Value, body: Value) -> Value {
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "scatter_tape", "authors": ["tape tests"]},
        "index_sets": {"x": {"kind": "interval", "size": n}},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0}},
            "equations": [{
                "lhs": {"op": "faq", "args": [], "output_idx": ["j"], "ranges": {"j": {"from": "x"}},
                        "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "j"]}], "wrt": "t"}},
                "rhs": {"op": "faq", "args": [], "output_idx": ["j"], "reduce": "+",
                        "ranges": {"j": {"from": "x"}, "i": {"from": "x"}},
                        "filter": filter, "expr": body}
            }]
        }}
    })
}

/// The band transpose's unit shifts are stencil reads: no tuple list, no
/// contracted box.
#[test]
fn a_unit_shift_scatter_lowers_without_a_tuple_list_or_a_box() {
    let mut doc =
        fixture("tests/conformance/scaling/fixtures/band_transpose/band_transpose_N1000.esm");
    // The oracle scans all input/output pairs. Keep both boundaries and
    // interior cells for the time-independent shifts on a small grid.
    doc["index_sets"]["x"]["size"] = json!(17);
    let prog = ab_check_at_times(doc, -2.0, 2.0, &[0.37]);
    assert_eq!(opcount(&prog, "SegReduce"), 0);
    assert_eq!(opcount(&prog, "Reduce"), 0);
    assert_eq!(opcount(&prog, "Select"), 0);
    assert!(
        prog.fused
            .iter()
            .flat_map(|group| &group.micro)
            .all(|op| !matches!(op, super::ir::MicroOp::Select { .. })),
        "the aligned zero-ghost reads need no filter mask"
    );
}

#[test]
fn a_unit_shift_scatter_guards_reads_inside_a_wider_source() {
    let mut doc = scatter_doc(
        12,
        json!({"op": "==", "args": ["j", {"op": "+", "args": ["i", 1]}]}),
        json!({"op": "index", "args": ["u", "i"]}),
    );
    // The excluded second output cell would otherwise read u[1], which
    // exists in the source even though i=1 is outside the contracted range.
    doc["models"]["M"]["equations"][0]["rhs"]["ranges"]["i"] = json!([2, 11]);
    ab_check(doc, -2.0, 2.0);
}

/// A pin that is not a unit shift takes the build-time scatter map: one
/// segmented reduction, no dense reduction.
#[test]
fn a_non_shift_pin_lowers_to_one_segmented_reduction() {
    let body = json!({"op": "index", "args": ["u", "i"]});
    for filter in [
        json!({"op": "==", "args": ["j", {"op": "/", "args": ["i", 2]}]}),
        json!({"op": "==", "args": [{"op": "-", "args": [10, "i"]}, "j"]}),
        json!({"op": "and", "args": [
            {"op": "==", "args": ["j", {"op": "+", "args": ["i", 1]}]},
            {"op": ">", "args": [{"op": "index", "args": ["u", "i"]}, 0]}]}),
        // The pin inside a nested `and`.
        json!({"op": "and", "args": [
            {"op": "and", "args": [
                {"op": "==", "args": ["j", {"op": "+", "args": ["i", 1]}]},
                {"op": ">", "args": [{"op": "index", "args": ["u", "i"]}, 0]}]},
            {"op": "<", "args": ["i", 9]}]}),
    ] {
        let prog = ab_check(scatter_doc(12, filter.clone(), body.clone()), -2.0, 2.0);
        assert_eq!(opcount(&prog, "SegReduce"), 1, "{filter}");
        assert_eq!(opcount(&prog, "Reduce"), 0, "{filter}");
    }
}

/// A pin that reads the state has no build-time map: the dense lowering.
#[test]
fn a_run_time_pin_keeps_the_dense_lowering() {
    let prog = ab_check(
        scatter_doc(
            6,
            json!({"op": "==", "args": ["j", {"op": "index", "args": ["u", "i"]}]}),
            json!({"op": "index", "args": ["u", "i"]}),
        ),
        -2.0,
        2.0,
    );
    assert_eq!(opcount(&prog, "SegReduce"), 0);
}

/// A scatter keeps its list over the program's tuple-list budget: the list
/// holds only the admitted terms, and the dense lowering costs at least as
/// much. Its tuples are still charged, for the lists that follow.
#[test]
fn a_scatter_over_the_tuple_list_budget_keeps_its_list() {
    use super::lower::set_tuple_list_budget;
    let body = json!({"op": "index", "args": ["u", "i"]});
    // j == 13 - i: twelve tuples.
    let filter = json!({"op": "==", "args": ["j", {"op": "-", "args": [13, "i"]}]});
    for budget in [12, 11] {
        let prev = set_tuple_list_budget(budget);
        let prog = ab_check(scatter_doc(12, filter.clone(), body.clone()), -2.0, 2.0);
        set_tuple_list_budget(prev);
        assert_eq!(opcount(&prog, "SegReduce"), 1, "budget {budget}");
    }
    // Two scatters in one program, room in the budget for one: both lists.
    let one = json!({"op": "faq", "args": [], "output_idx": ["j"], "reduce": "+",
        "ranges": {"j": {"from": "x"}, "i": {"from": "x"}},
        "filter": filter, "expr": body});
    let mut doc = scatter_doc(12, filter.clone(), body.clone());
    doc["models"]["M"]["equations"][0]["rhs"] = json!({"op": "+", "args": [one.clone(),
        {"op": "*", "args": [2, {"op": "faq", "args": [], "output_idx": ["j"], "reduce": "+",
            "ranges": {"j": {"from": "x"}, "i": {"from": "x"}},
            "filter": {"op": "==", "args": ["j", {"op": "/", "args": ["i", 1]}]},
            "expr": body}]}]});
    let prev = set_tuple_list_budget(20);
    let prog = ab_check(doc, -2.0, 2.0);
    set_tuple_list_budget(prev);
    assert_eq!(opcount(&prog, "SegReduce"), 2);
}

/// Over the budget at a size whose dense box is past the promotion limit,
/// the scatter keeps its list too.
#[test]
fn a_scatter_over_the_budget_without_a_promotable_box_keeps_its_list() {
    use super::lower::set_tuple_list_budget;
    // 12000 × 12000 cells and points: past the 2^27 promotion limit.
    let doc = scatter_doc(
        12_000,
        json!({"op": "==", "args": ["j", {"op": "/", "args": ["i", 2]}]}),
        json!({"op": "index", "args": ["u", "i"]}),
    );
    let compiled = compile(doc);
    let prev = set_tuple_list_budget(16);
    let (prog, _) = super::taped(compiled.build_tape_opts(&std::collections::HashSet::new(), None));
    set_tuple_list_budget(prev);
    assert_eq!(opcount(&prog, "SegReduce"), 1);
    assert_eq!(opcount(&prog, "Reduce"), 0);
}

/// A ragged range under a free output index: each free cell walks its own
/// row, still one segmented reduction.
#[test]
fn a_ragged_range_under_a_free_index_scatters_per_free_cell() {
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "ragged_free_scatter", "authors": ["tape tests"]},
        "index_sets": {
            "rows": {"kind": "interval", "size": 4},
            "cols": {"kind": "interval", "size": 3},
            "maxLen": {"kind": "interval", "size": 4},
            "row_members": {"kind": "ragged", "of": ["rows"], "offsets": "rowLen",
                            "values": "rowMem"}
        },
        "models": {"M": {
            "variables": {
                "s": {"type": "unknown", "units": "1", "shape": ["cols"], "default": 1.0},
                "pm": {"type": "unknown", "units": "1", "shape": ["rows", "cols"], "default": 0.0},
                "rowLen": {"type": "unknown", "units": "1", "shape": ["rows"]},
                "rowMem": {"type": "unknown", "units": "1", "shape": ["rows", "maxLen"]}
            },
            "equations": [
                {"lhs": {"op": "faq", "args": [], "output_idx": ["q"], "ranges": {"q": {"from": "cols"}},
                         "expr": {"op": "D", "args": [{"op": "index", "args": ["s", "q"]}], "wrt": "t"}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["q"], "ranges": {"q": {"from": "cols"}},
                         "expr": {"op": "index", "args": ["s", "q"]}}},
                {"lhs": "rowLen", "rhs": {"op": "const", "args": [], "value": [3, 1, 4, 2]}},
                {"lhs": "rowMem", "rhs": {"op": "const", "args": [],
                    "value": [[2, 1, 2, 1], [3, 1, 1, 1], [1, 3, 3, 2], [2, 2, 1, 1]]}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["a", "b"],
                         "ranges": {"a": {"from": "rows"}, "b": {"from": "cols"}},
                         "expr": {"op": "D", "args": [{"op": "index", "args": ["pm", "a", "b"]}], "wrt": "t"}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["a", "b"], "reduce": "+",
                         "ranges": {"a": {"from": "rows"}, "b": {"from": "cols"},
                                    "k": {"from": "row_members", "of": ["a"]}},
                         "filter": {"op": "==", "args": ["b", "k"]},
                         "expr": {"op": "index", "args": ["s", {"op": "index", "args": ["rowMem", "a", "k"]}]}}}
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    assert_eq!(opcount(&prog, "SegReduce"), 1);
    // The admitted points only, Σ_a min(|row a|, 3) = 3 + 1 + 3 + 2, not the
    // 3 · (3 + 1 + 4 + 2) pairs the dense tuple list masks at run time.
    assert_eq!(prog.tables.seg_tables[0].rows.last(), Some(&9));
}

/// The transposed product of an `overlap`-gated binning, `D(g) = faq_j Σ_{c,
/// r : r == j} inside(c, r)·λ[c]·X[r]`, as EarthSciASTDiff's vector-Jacobian
/// product document of a regrid writes it: the gate binds only contracted
/// names and the filter pins the output index, so the gate's candidate pairs
/// are walked once and scattered into their cells. The list holds the
/// candidates, one run per record, not one walk of every candidate per output
/// cell (`|recs| × |candidates|` tuples before). The output index ranges over
/// a literal `[1, n]`, as the product documents write it: an `overlap` side
/// resolves by index-set name, so with `j` drawn from `recs` the gate would
/// bind `j` instead. Record `n` sits on the edge between cells 1 and 2, so
/// the broad phase admits both and the body keeps one.
#[test]
fn a_gated_scatter_walks_the_gates_candidates_once() {
    let n = 40usize;
    let ix = |a: &str, i: &str| json!({"op": "index", "args": [a, i]});
    let cells_w: Vec<f64> = (0..n).map(|k| k as f64).collect();
    let cells_e: Vec<f64> = (0..n).map(|k| k as f64 + 1.0).collect();
    // Records at scrambled cell centres, the last one on an edge.
    let mut xs: Vec<f64> = (0..n).map(|r| ((r * 7) % n) as f64 + 0.5).collect();
    xs[n - 1] = 1.0;
    let inside = json!({"op": "ifelse", "args": [{"op": "and", "args": [
        {"op": "<=", "args": [ix("W", "c"), ix("X", "r")]},
        {"op": "<", "args": [ix("X", "r"), ix("E", "c")]},
        {"op": "<=", "args": [ix("S", "c"), ix("Y", "r")]},
        {"op": "<", "args": [ix("Y", "r"), ix("N", "c")]}]}, 1.0, 0.0]});
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "gated_scatter", "authors": ["tape tests"]},
        "index_sets": {"cells": {"kind": "interval", "size": n}, "recs": {"kind": "interval", "size": n}},
        "models": {"M": {
            "variables": {
                "W": {"type": "parameter", "units": "1", "shape": ["cells"], "default": cells_w},
                "E": {"type": "parameter", "units": "1", "shape": ["cells"], "default": cells_e},
                "S": {"type": "parameter", "units": "1", "shape": ["cells"], "default": vec![0.0; n]},
                "N": {"type": "parameter", "units": "1", "shape": ["cells"], "default": vec![1.0; n]},
                "X": {"type": "parameter", "units": "1", "shape": ["recs"], "default": xs},
                "Y": {"type": "parameter", "units": "1", "shape": ["recs"], "default": vec![0.5; n]},
                "lam": {"type": "unknown", "units": "1", "shape": ["cells"], "default": 1.0},
                "g": {"type": "unknown", "units": "1", "shape": ["recs"], "default": 0.0}
            },
            "equations": [
                {"lhs": {"op": "faq", "args": [], "output_idx": ["c"], "ranges": {"c": {"from": "cells"}},
                         "expr": {"op": "D", "args": [ix("lam", "c")], "wrt": "t"}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["c"], "ranges": {"c": {"from": "cells"}},
                         "expr": {"op": "-", "args": [ix("lam", "c")]}}},
                {"lhs": {"op": "D", "args": ["g"], "wrt": "t"},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["j"],
                         "ranges": {"j": [1, n], "c": {"from": "cells"}, "r": {"from": "recs"}},
                         "reduce": "+",
                         "filter": {"op": "==", "args": ["r", "j"]},
                         "join": [{"overlap": {"src_env": ["X", "Y"], "tgt_env": ["W", "S", "E", "N"], "eps": 0.0}}],
                         "expr": {"op": "*", "args": [
                             {"op": "*", "args": [inside, ix("lam", "c")]}, ix("X", "r")]}}}
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    assert_eq!(opcount(&prog, "SegReduce"), 1);
    // One candidate per record, two for the record on the edge.
    let mut rows: Vec<u32> = (0..n as u32).collect();
    rows.push(n as u32 + 1);
    assert_eq!(prog.tables.seg_tables[0].rows, rows);
}

/// `f` with the operators the pinned expressions below call.
fn with_operators(mut doc: Value) -> Value {
    doc["models"]["M"]["operators"] = json!({
        "next": {"params": ["v", "n"], "body":
            op("ifelse", vec![op("<", vec![json!("v"), json!("n")]), op("+", vec![json!("v"), json!(1)]), json!(1)])},
        "next2": {"params": ["v", "n"], "body":
            apply("next", json!({"v": apply("next", json!({"v": "v", "n": "n"})), "n": "n"}))},
        // A parameter with the name of the pinned output index, and one with
        // the name of the contracted index.
        "shifted": {"params": ["j", "i"], "body": op("-", vec![json!("j"), json!("i")])},
        "entry": {"params": ["a", "k"], "body": {"op": "index", "args": ["a", "k"]}},
        // `b` is read only where `c` holds.
        "guarded": {"params": ["c", "b"], "body": op("ifelse", vec![json!("c"), json!("b"), json!(2)])}
    });
    doc
}

/// `D(u[j]) = Σ_{i : j == pin(i)} u[i]` over `[1, 12]` in the interpreter,
/// both executors and by hand, with one segmented reduction and no list of
/// every pair. `slot` is the pin worked out by hand.
fn check_pin(pin: Value, slot: impl Fn(i64) -> f64) {
    let filter = op("==", vec![json!("j"), pin.clone()]);
    let mut doc = with_operators(scatter_doc(
        12,
        filter,
        json!({"op": "index", "args": ["u", "i"]}),
    ));
    let vars = &mut doc["models"]["M"]["variables"];
    vars["map"] = json!({"type": "unknown", "units": "1", "shape": ["x"]});
    let map = json!({"op": "const", "args": [], "value": MAP});
    let eqs = doc["models"]["M"]["equations"].as_array_mut().unwrap();
    eqs.push(json!({"lhs": "map", "rhs": map}));

    let prog = ab_check(doc.clone(), -2.0, 2.0);
    assert_eq!(opcount(&prog, "SegReduce"), 1, "{pin}");
    assert_eq!(opcount(&prog, "Reduce"), 0, "{pin}");
    let admitted = (1..=12).filter(|&i| (1..=12).any(|j| slot(i) == j as f64));
    let listed = prog.tables.seg_tables[0].rows.last().copied();
    assert_eq!(listed, Some(admitted.count() as u32), "{pin}");

    let compiled = compile(doc);
    let u = seeded_state(12, 7, -2.0, 2.0);
    let dy = fast_dy(&compiled, &mut compiled.new_scratch(), &u, 0.0, &[]);
    for j in 1..=12i64 {
        let want = (1..=12)
            .filter(|&i| slot(i) == j as f64)
            .fold(0.0, |s, i| s + u[i as usize - 1]);
        assert_eq!(dy[j as usize - 1], want, "{pin}: cell {j}");
    }
}

const MAP: [i64; 12] = [3, 3, 7, 1, 12, 12, 5, 2, 9, 9, 9, 4];

fn at_map(i: i64) -> f64 {
    MAP[i as usize - 1] as f64
}

/// A pin that chooses between values: only the chosen one is evaluated, so a
/// read outside its array in the other is no fault.
#[test]
fn a_pin_with_a_choice_scatters() {
    let i = || json!("i");
    let map = |e: Value| json!({"op": "index", "args": ["map", e]});
    let next = op("+", vec![i(), json!(1)]);
    let below = op("<", vec![i(), json!(12)]);
    check_pin(
        op("ifelse", vec![below.clone(), next.clone(), json!(1)]),
        |i| (i % 12 + 1) as f64,
    );
    check_pin(op("ifelse", vec![below, map(next), json!(6)]), |i| {
        if i < 12 { at_map(i + 1) } else { 6.0 }
    });
}

/// A pin that calls a definition: a nested call, a parameter with the name of
/// a loop index, an array argument, and an argument read only in one branch.
#[test]
fn a_pin_with_a_call_scatters() {
    let i = || json!("i");
    let wrap = |i: i64, n: i64| if i < n { i + 1 } else { 1 };
    check_pin(apply("next", json!({"v": "i", "n": 12})), |i| {
        wrap(i, 12) as f64
    });
    check_pin(apply("next", json!({"v": "i", "n": 5})), |i| {
        wrap(i, 5) as f64
    });
    check_pin(apply("next2", json!({"v": "i", "n": 12})), |i| {
        wrap(wrap(i, 12), 12) as f64
    });
    check_pin(apply("shifted", json!({"j": 13, "i": "i"})), |i| {
        (13 - i) as f64
    });
    check_pin(apply("shifted", json!({"j": "i", "i": 2})), |i| {
        (i - 2) as f64
    });
    let read = |k: Value| apply("entry", json!({"a": "map", "k": k}));
    check_pin(read(i()), at_map);
    check_pin(read(apply("next", json!({"v": "i", "n": 12}))), |i| {
        at_map(wrap(i, 12))
    });
    let beyond = json!({"op": "index", "args": ["map", op("+", vec![i(), json!(3)])]});
    let inside = op("<=", vec![i(), json!(9)]);
    check_pin(apply("guarded", json!({"c": inside, "b": beyond})), |i| {
        if i <= 9 { at_map(i + 3) } else { 2.0 }
    });
}

/// The other scalar operators, with values that are no cell of the box: a
/// fractional, an infinite and an undefined one receive nothing.
#[test]
fn a_pin_with_any_scalar_operator_scatters() {
    let i = || json!("i");
    let clamp = op(
        "max",
        vec![
            json!(1),
            op("min", vec![json!(4), op("-", vec![i(), json!(3)])]),
        ],
    );
    check_pin(clamp, |i| (i - 3).clamp(1, 4) as f64);
    check_pin(op("sqrt", vec![i()]), |i| (i as f64).sqrt());
    check_pin(op("sqrt", vec![op("-", vec![i(), json!(5)])]), |i| {
        ((i - 5) as f64).sqrt()
    });
    check_pin(op("^", vec![op("-", vec![i(), json!(4)]), json!(2)]), |i| {
        ((i - 4) * (i - 4)) as f64
    });
    check_pin(
        op("/", vec![json!(12), op("-", vec![i(), json!(6)])]),
        |i| 12.0 / (i - 6) as f64,
    );
    let odd = op(
        "not",
        vec![op(
            "==",
            vec![
                op("floor", vec![op("/", vec![i(), json!(2)])]),
                op("/", vec![i(), json!(2)]),
            ],
        )],
    );
    check_pin(op("+", vec![odd, json!(1)]), |i| (i % 2 + 1) as f64);
}

/// A read outside its array that is reached declines the scatter, and the
/// program is the one the filter had without it: the zero the interpreter
/// reads there places the term in no cell.
#[test]
fn a_pin_that_reads_outside_an_array_agrees_with_the_interpreter() {
    let beyond = apply(
        "entry",
        json!({"a": "v", "k": op("+", vec![json!("i"), json!(3)])}),
    );
    let mut doc = with_operators(scatter_doc(
        6,
        op("==", vec![json!("j"), beyond]),
        json!({"op": "index", "args": ["u", "i"]}),
    ));
    doc["models"]["M"]["variables"]["v"] = json!({"type": "unknown", "units": "1", "shape": ["x"]});
    let eqs = doc["models"]["M"]["equations"].as_array_mut().unwrap();
    eqs.push(
        json!({"lhs": "v", "rhs": {"op": "faq", "args": [], "output_idx": ["k"],
        "ranges": {"k": {"from": "x"}}, "expr": op("-", vec![json!(7), json!("k")])}}),
    );
    let prog = ab_check(doc, -2.0, 2.0);
    assert_eq!(opcount(&prog, "SegReduce"), 0);
}

/// A remaining conjunct with no value the build can place stays a run-time
/// mask: the terms are still scattered once.
#[test]
fn a_conjunct_that_reads_outside_an_array_is_a_run_time_mask() {
    let beyond = apply(
        "entry",
        json!({"a": "v", "k": op("+", vec![json!("i"), json!(3)])}),
    );
    let mut doc = with_operators(scatter_doc(
        6,
        op(
            "and",
            vec![
                op("==", vec![json!("j"), json!("i")]),
                op(">", vec![beyond, json!(1)]),
            ],
        ),
        json!({"op": "index", "args": ["u", "i"]}),
    ));
    doc["models"]["M"]["variables"]["v"] = json!({"type": "unknown", "units": "1", "shape": ["x"]});
    let eqs = doc["models"]["M"]["equations"].as_array_mut().unwrap();
    eqs.push(
        json!({"lhs": "v", "rhs": {"op": "faq", "args": [], "output_idx": ["k"],
        "ranges": {"k": {"from": "x"}}, "expr": op("-", vec![json!(7), json!("k")])}}),
    );
    COMPILES.set(0);
    CALLS.set(0);
    let prog = ab_check(doc, -2.0, 2.0);
    // First pass compiles pin and conjunct, retry only the pin.
    assert!(CALLS.get() > 0);
    assert_eq!(COMPILES.get(), 3 * CALLS.get());
    assert_eq!(opcount(&prog, "SegReduce"), 1);
    assert_eq!(prog.tables.seg_tables[0].rows.last(), Some(&6));
}

/// The product of a derivative of polygon overlap areas with `lam`: record
/// `r`'s vertex `next(k, 4)` receives the terms of edge `k`, under an
/// `overlap` join of `n` records with `n` cells.
fn overlap_product(n: usize) -> Value {
    let ix = |a: &str, i: &str| json!({"op": "index", "args": [a, i]});
    let side = |set: &str, v: Vec<f64>| json!({"type": "parameter", "units": "1", "shape": [set], "default": v});
    let along = |x: f64| (0..n).map(|k| k as f64 + x).collect::<Vec<_>>();
    let xs = (0..n).map(|r| ((r * 7) % n) as f64 + 0.5).collect();
    let mut doc = with_operators(json!({
        "esm": "2.0.0",
        "metadata": {"name": "overlap_product", "authors": ["tape tests"]},
        "index_sets": {"cells": {"kind": "interval", "size": n}, "recs": {"kind": "interval", "size": n}},
        "models": {"M": {
            "variables": {
                "W": side("cells", along(0.0)), "E": side("cells", along(1.0)),
                "S": side("cells", vec![0.0; n]), "N": side("cells", vec![1.0; n]),
                "X": side("recs", xs), "Y": side("recs", vec![0.5; n]),
                "lam": {"type": "unknown", "units": "1", "shape": ["cells"], "default": 1.0},
                "g": {"type": "unknown", "units": "1", "shape": ["recs", "verts"], "default": 0.0}
            },
            "equations": [
                {"lhs": {"op": "D", "args": ["lam"], "wrt": "t"}, "rhs": op("-", vec![json!("lam")])},
                {"lhs": {"op": "D", "args": ["g"], "wrt": "t"},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["j", "v"], "reduce": "+",
                         "ranges": {"j": [1, n], "v": [1, 4], "r": {"from": "recs"},
                                    "c": {"from": "cells"}, "k": [1, 4]},
                         "filter": op("and", vec![op("==", vec![json!("r"), json!("j")]),
                             op("==", vec![apply("next", json!({"v": "k", "n": 4})), json!("v")])]),
                         "join": [{"overlap": {"src_env": ["X", "Y"], "tgt_env": ["W", "S", "E", "N"], "eps": 0.0}}],
                         "expr": op("*", vec![ix("lam", "c"), ix("X", "r"), json!("k")])}}
            ]
        }}
    }));
    doc["index_sets"]["verts"] = json!({"kind": "interval", "size": 4});
    doc
}

/// The candidates are walked once whatever expression places the terms: one
/// tuple per candidate and edge.
#[test]
fn a_gated_scatter_with_a_call_in_its_pin_walks_the_candidates_once() {
    // As lowered: the reversed layout groups the list by rows.
    let mut compiled = compile(overlap_product(9));
    compiled.passes = compiled.passes.with("sum_layout", false).unwrap();
    let prog = ab_check_compiled(&compiled, -2.0, 2.0, &[0.0]);
    assert_eq!(opcount(&prog, "SegReduce"), 1);
    let rows: Vec<u32> = (0..=36).collect();
    assert_eq!(prog.tables.seg_tables[0].rows, rows);
}

/// At a size where a list of every cell's candidates passes the limit
/// (12 000 cells × 12 000 tuples), the program still builds.
#[test]
fn a_gated_scatter_with_a_call_in_its_pin_builds_at_a_large_size() {
    let compiled = compile(overlap_product(3000));
    let (prog, report) = compiled.build_tape_opts(&std::collections::HashSet::new(), None);
    assert!(prog.is_ok(), "{:?}", report.fallbacks);
}
