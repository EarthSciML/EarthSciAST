//! Arithmetic computed over only the axes it reads
//! ([`super::narrow_work`]): the same bits on every executor, and the box
//! computed only where the value varies.

use super::super::DimU;
use super::ir::*;
use super::taped;
use super::test_support::{ab_check, compile, d_eq_over, ix, op, superop_cfg};
use serde_json::{Value, json};
use std::collections::HashSet;

const NC: usize = 40;
const NE: usize = 11;

fn at(v: &str, subs: &[&str]) -> Value {
    ix(v, subs.iter().map(|x| json!(x)).collect())
}

/// `D(u[c, a]) = rhs` over `[c, a]`, with states `x[c, e]`, `m[a, e]` and
/// `s[c]`.
fn doc(rhs: Value) -> Value {
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "read_axes"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["c", "a"]},
                "x": {"type": "unknown", "shape": ["c", "e"]},
                "m": {"type": "unknown", "shape": ["a", "e"]},
                "s": {"type": "unknown", "shape": ["c"]}
            },
            "equations": [
                d_eq_over("x", &["c", "e"], json!({"c": [1, NC], "e": [1, NE]}), json!(0)),
                d_eq_over("m", &["a", "e"], json!({"a": [1, NE], "e": [1, NE]}), json!(0)),
                d_eq_over("s", &["c"], json!({"c": [1, NC]}), json!(0)),
                d_eq_over("u", &["c", "a"], json!({"c": [1, NC], "a": [1, NE]}), rhs)
            ]
        }}
    })
}

fn sum_e(expr: Value) -> Value {
    json!({"op": "faq", "args": [], "output_idx": [], "reduce": "+",
           "ranges": {"e": [1, NE]}, "expr": expr})
}

/// The boxes the unfused program divides over.
fn division_boxes(doc: Value) -> Vec<DimU> {
    let prog = taped(compile(doc).build_tape_layout(&HashSet::new(), Some(superop_cfg()), false)).0;
    let mut out: Vec<DimU> = Vec::new();
    let tables = prog.slot_tables();
    for ins in &prog.instrs {
        match ins {
            Instr::Fused { spec } => {
                let f = &prog.fused[*spec as usize];
                let divides = |m: &MicroOp| format!("{m:?}").contains("Div");
                if f.micro.iter().any(divides) {
                    out.push(f.shape.clone());
                }
            }
            Instr::Bin { out: o, .. } if format!("{ins:?}").contains("Div") => {
                ins.for_each_def(&tables, |_| {});
                out.push(prog.tables.slots[*o as usize].shape.clone());
            }
            _ => {}
        }
    }
    out
}

/// The mixing sum of the module docs: the factor `x[c, e] * 0.3 / s[c]` does
/// not read `a`.
pub(super) fn mixing_doc() -> Value {
    let f = op(
        "/",
        vec![
            op("*", vec![at("x", &["c", "e"]), json!(0.3)]),
            at("s", &["c"]),
        ],
    );
    doc(sum_e(op("*", vec![f, at("m", &["a", "e"])])))
}

#[test]
fn a_factor_is_computed_without_the_output_axis() {
    let d = mixing_doc();
    let boxes = division_boxes(d.clone());
    assert_eq!(boxes.len(), 1, "{boxes:?}");
    assert_eq!(boxes[0].iter().product::<usize>(), NC * NE, "{boxes:?}");
    ab_check(d, -2.0, 2.0);
}

/// The pass's setting: a move saving fewer elements than it asks is not made.
#[test]
fn a_move_must_save_what_the_setting_asks() {
    let saved = (NC * NE * NE - NC * NE) as u32;
    for (least, moves) in [(saved, true), (saved + 1, false)] {
        let mut compiled = compile(mixing_doc());
        compiled.passes = compiled.passes.with_read_axes_min_saved(least);
        let (_, report) = compiled.build_tape(&HashSet::new());
        let fired = report.passes.iter().find(|r| r.name == "read_axes");
        assert_eq!(fired.map_or(0, |r| r.fired) > 0, moves, "{least}");
    }
}

/// A chain moves whole, each value over its own axes: `(x / s) + (s * s)`
/// with the second term over `[c]` alone, then a select on both.
#[test]
fn a_chain_moves_with_each_value_over_its_own_axes() {
    let s = || at("s", &["c"]);
    let sq = op("/", vec![op("*", vec![s(), s()]), json!(3.0)]);
    let f = op("+", vec![op("/", vec![at("x", &["c", "e"]), s()]), sq]);
    let pick = op("ifelse", vec![op(">", vec![f.clone(), json!(0.0)]), f, s()]);
    let d = doc(sum_e(op("*", vec![pick, at("m", &["a", "e"])])));
    for b in division_boxes(d.clone()) {
        assert!(b.iter().product::<usize>() <= NC * NE, "{b:?}");
    }
    ab_check(d, -2.0, 2.0);
}

/// A value its box is reduced over directly stays: moving it would only
/// write its box.
#[test]
fn a_value_a_reduction_reads_stays() {
    let d = doc(sum_e(op("/", vec![at("x", &["c", "e"]), at("s", &["c"])])));
    ab_check(d, 0.5, 2.0);
}

/// Powers a select over the box picks from stay: moved, the select would read
/// three broadcast values where it read one.
#[test]
fn powers_a_select_picks_from_stay() {
    let x = || at("x", &["c", "e"]);
    let sq = op("*", vec![x(), x()]);
    let cube = op("*", vec![x(), sq.clone()]);
    let m = || at("m", &["a", "e"]);
    let pick = op(
        "ifelse",
        vec![
            op(">", vec![m(), json!(1.0)]),
            x(),
            op("ifelse", vec![op(">", vec![m(), json!(0.0)]), sq, cube]),
        ],
    );
    let d = doc(sum_e(op("*", vec![pick, m()])));
    let (_, report) = compile(d.clone()).build_tape(&HashSet::new());
    let fired = report.passes.iter().find(|r| r.name == "read_axes");
    assert_eq!(fired.map_or(0, |r| r.fired), 0);
    ab_check(d, -2.0, 2.0);
}
