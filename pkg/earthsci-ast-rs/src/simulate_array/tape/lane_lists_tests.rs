//! Sums over several axes and over term lists in a program stored
//! axis-reversed ([`super::layout`], [`super::lane_lists`]): the oracle's
//! bits, and the row length from which the program is stored so.

use super::super::ArrayCompiled;
use super::ir::*;
use super::lower::with_kept_permille;
use super::test_support::{ab_check_compiled, compile, d_eq_over, ix, op, opcount, superop_cfg};
use serde_json::{Value, json};
use std::collections::HashSet;

/// The lanes.
const NC: usize = 40;
const NA: usize = 3;
const NB: usize = 4;
const NE: usize = 5;

fn at(v: &str, subs: &[&str]) -> Value {
    ix(v, subs.iter().map(|x| json!(x)).collect())
}

/// `D(u[c, a]) = sum over b and e of term`, over the states `x[c, b]` and
/// `y[c, e]` and the array `k` of build-time coefficients, over `axis` (`a` or
/// `c`), `b` and `e`.
pub(super) fn doc(term: Value, axis: &str) -> Value {
    let n = if axis == "a" { NA } else { NC };
    let zero = |v: &str, a: &str, n: usize| {
        d_eq_over(v, &["c", a], json!({"c": [1, NC], a: [1, n]}), json!(0))
    };
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "lane_lists"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["c", "a"]},
                "x": {"type": "unknown", "shape": ["c", "b"]},
                "y": {"type": "unknown", "shape": ["c", "e"]},
                "k": {"type": "unknown", "shape": ["r", "b", "e"]}
            },
            "equations": [
                {"lhs": "k", "rhs": {"op": "const", "args": [], "value": coefficients(n)}},
                zero("x", "b", NB),
                zero("y", "e", NE),
                d_eq_over("u", &["c", "a"], json!({"c": [1, NC], "a": [1, NA]}),
                    json!({"op": "faq", "args": [], "output_idx": [], "reduce": "+",
                           "ranges": {"b": [1, NB], "e": [1, NE]}, "expr": term}))
            ]
        }}
    })
}

/// A coefficient per `(r, b, e)`, zero but for a few that differ from one `r`
/// to the next in number and place.
fn coefficients(n: usize) -> Vec<Vec<Vec<f64>>> {
    let k = |r: usize, b: usize, e: usize| match (r % 3, b, e) {
        (0, 1, 2) => 0.3,
        (0, 3, 0) => -1.7,
        (1, 0, 4) => 2.9,
        (2, 0, 1) => 0.7,
        (2, 0, 3) => -4.3,
        (2, 1, 3) => -0.11,
        (2, 2, 2) => 1.3,
        (2, 3, 4) => 5.1,
        _ => 0.0,
    };
    (0..n)
        .map(|r| {
            (0..NB)
                .map(|b| (0..NE).map(|e| k(r, b, e)).collect())
                .collect()
        })
        .collect()
}

pub(super) fn pair() -> Value {
    op("*", vec![at("x", &["c", "b"]), at("y", &["c", "e"])])
}

/// The fused program at the shortest row `min_row`, its values checked.
fn program(doc: Value, min_row: usize) -> TapeProgram {
    let mut compiled = compile(doc);
    compiled.passes = compiled.passes.with_state_layout_min_row(min_row as u32);
    ab_check_compiled(&compiled, -2.0, 2.0, &[0.0])
}

/// The terms of a sum over two axes are added in their logical order, the last
/// axis fastest, in either layout.
#[test]
fn a_sum_over_two_axes_keeps_its_order_reversed() {
    let term = op("*", vec![pair(), at("x", &["c", "a"])]);
    let reversed = program(doc(term.clone(), "a"), NC);
    assert!(reversed.col_major);
    assert!(
        reversed
            .instrs
            .iter()
            .any(|i| matches!(i, Instr::Reduce { axes, .. } if axes[..] == [1, 0])),
        "the axes in visiting order"
    );
    assert!(!program(doc(term, "a"), NC + 1).col_major, "rows too short");
}

#[test]
fn a_term_list_is_grouped_by_lanes_reversed() {
    with_kept_permille(900, || {
        let term = op("*", vec![at("k", &["a", "b", "e"]), pair()]);
        let reversed = program(doc(term.clone(), "a"), NC);
        assert!(reversed.col_major);
        let lists = &reversed.tables.seg_tables;
        assert!(
            lists
                .iter()
                .any(|t| t.lanes as usize == NC && t.rows == [0, 2, 3, 8]),
            "{lists:?}"
        );
        assert!(
            reversed
                .tables
                .gather_tables
                .iter()
                .any(|t| t.run as usize == NC),
            "the lanes of a term are read as one run"
        );
        let kept = program(doc(term, "a"), NC + 1);
        assert_eq!(lists.len(), kept.tables.seg_tables.len());
        assert_eq!(
            reversed.tables.gather_tables.len(),
            kept.tables.gather_tables.len()
        );
        assert_eq!(
            reversed.tables.const_data.len(),
            kept.tables.const_data.len()
        );
        assert!(!kept.col_major);
        assert!(opcount(&kept, "SegReduce") > 0);
        assert!(kept.tables.seg_tables.iter().all(|t| t.lanes == 1));
    });
}

/// Lanes that keep different terms have no common list: every cell keeps its
/// own run, in the order the reversed box stores the cells.
#[test]
fn lists_that_differ_between_lanes_are_folded_cell_by_cell() {
    with_kept_permille(900, || {
        let term = op(
            "*",
            vec![at("k", &["c", "b", "e"]), pair(), at("x", &["c", "a"])],
        );
        let prog = program(doc(term, "c"), 1);
        assert!(opcount(&prog, "SegReduce") > 0);
        assert!(prog.col_major);
        let lists = &prog.tables.seg_tables;
        assert!(
            lists
                .iter()
                .any(|t| t.lanes == 1 && t.rows.len() == NC * NA + 1),
            "{lists:?}"
        );
    });
}

#[test]
fn grouped_terms_obey_each_lanes_runtime_mask() {
    with_kept_permille(900, || {
        let term = op("*", vec![at("k", &["a", "b", "e"]), pair()]);
        let mut model = doc(term, "a");
        model["models"]["M"]["equations"][3]["rhs"]["expr"]["filter"] =
            op(">", vec![at("x", &["c", "b"]), json!(0)]);
        let prog = program(model, NC);
        assert!(prog.col_major);
        assert!(prog.instrs.iter().any(|ins| matches!(ins,
            Instr::SegReduce { mask: Some(_), table, .. }
            if prog.tables.seg_tables[*table as usize].lanes as usize == NC
        )));
    });
}

/// The rows are the tape executor's: the program the XLA emitter lowers keeps
/// its layout, as the tape does with the pass off.
#[test]
fn only_the_tape_reverses_a_program_with_sums() {
    let mut compiled = compile(doc(pair(), "a"));
    compiled.passes = compiled.passes.with_state_layout_min_row(1);
    let none = HashSet::new();
    let reversed = |c: &ArrayCompiled, backend| {
        let (prog, report) = c.build_tape_backend(&none, backend, superop_cfg(), true);
        let fired = report.passes.iter().find(|r| r.name == "sum_layout");
        (prog.expect("tape").col_major, fired.map(|r| r.fired))
    };
    assert_eq!(reversed(&compiled, "tape"), (true, Some(1)));
    assert_eq!(reversed(&compiled, "xla"), (false, None));
    compiled.passes = compiled.passes.with("sum_layout", false).unwrap();
    assert_eq!(reversed(&compiled, "tape"), (false, Some(0)));
}

/// Folds outside the calls cost a call nothing, so their rows, however short,
/// do not decide the layout: here the only sum over two axes is over build-time
/// coefficients, with three results.
#[test]
fn a_sum_outside_the_calls_does_not_decide_the_layout() {
    let total = json!({"op": "faq", "args": [], "output_idx": ["r"], "reduce": "+",
        "ranges": {"r": [1, NA], "b": [1, NB], "e": [1, NE]},
        "expr": at("k", &["r", "b", "e"])});
    let mut model = doc(json!(0), "a");
    let m = &mut model["models"]["M"];
    m["variables"]["total"] = json!({"type": "unknown", "shape": ["r"]});
    m["equations"][3]["rhs"] = json!({"op": "faq", "args": [], "output_idx": ["c", "a"],
        "ranges": {"c": [1, NC], "a": [1, NA]},
        "expr": op("*", vec![at("total", &["a"]), at("u", &["c", "a"])])});
    m["equations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"lhs": "total", "rhs": total}));
    let mut compiled = compile(model);
    compiled.passes = compiled.passes.with_state_layout_min_row((NC + 1) as u32);
    let prog = ab_check_compiled(&compiled, -2.0, 2.0, &[0.0]);
    let folds = |section| {
        prog.instrs[prog.section_range(section)]
            .iter()
            .filter(|i| matches!(i, Instr::Reduce { axes, .. } if axes.len() > 1))
            .count()
    };
    assert_eq!((folds(Cadence::Const), folds(Cadence::Continuous)), (1, 0));
    assert!(prog.col_major);

    compiled.passes = compiled.passes.with("sum_layout", false).unwrap();
    let (prog, _) = compiled.build_tape_backend(&HashSet::new(), "tape", superop_cfg(), true);
    assert!(!prog.expect("tape").col_major);
}
