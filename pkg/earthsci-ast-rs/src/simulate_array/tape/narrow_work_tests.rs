//! Arithmetic computed over only the axes it reads
//! ([`super::narrow_work`]): the same bits on every executor, and the box
//! computed only where the value varies.

use super::super::BinCode;
use super::ir::*;
use super::taped;
use super::test_support::{ab_check, compile, d_eq_over, ix, op, superop_cfg};
use serde_json::{Value, json};
use std::collections::HashSet;

// Dropping e from [c, e] must save at least the default 4096 elements.
const NC: usize = 410;
const NE: usize = 11;

fn at(v: &str, subs: &[&str]) -> Value {
    ix(v, subs.iter().map(|x| json!(x)).collect())
}

/// `D(u[c, a]) = rhs` over `[c, a]`, with states `x[c, e]`, `m[a, e]` and
/// `s[c]`.
fn doc(rhs: Value) -> Value {
    doc_with_cells(NC, rhs)
}

fn doc_with_cells(nc: usize, rhs: Value) -> Value {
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
                d_eq_over("x", &["c", "e"], json!({"c": [1, nc], "e": [1, NE]}), json!(0)),
                d_eq_over("m", &["a", "e"], json!({"a": [1, NE], "e": [1, NE]}), json!(0)),
                d_eq_over("s", &["c"], json!({"c": [1, nc]}), json!(0)),
                d_eq_over("u", &["c", "a"], json!({"c": [1, nc], "a": [1, NE]}), rhs)
            ]
        }}
    })
}

fn sum_e(expr: Value) -> Value {
    json!({"op": "faq", "args": [], "output_idx": [], "reduce": "+",
           "ranges": {"e": [1, NE]}, "expr": expr})
}

/// Element counts for each division, including those inside fused groups.
fn division_sizes(doc: Value) -> Vec<usize> {
    let prog = taped(compile(doc).build_tape_layout(&HashSet::new(), Some(superop_cfg()), false)).0;
    let mut sizes = Vec::new();
    for ins in &prog.instrs {
        match ins {
            Instr::Fused { spec } => {
                let f = &prog.fused[*spec as usize];
                for m in &f.micro {
                    let count = match m {
                        MicroOp::Bin {
                            op: BinCode::Div, ..
                        } => 1,
                        MicroOp::Bin2 { op1, op2, .. } => {
                            usize::from(*op1 == BinCode::Div) + usize::from(*op2 == BinCode::Div)
                        }
                        _ => 0,
                    };
                    sizes.extend(std::iter::repeat_n(
                        f.shape.iter().product::<usize>(),
                        count,
                    ));
                }
            }
            Instr::Bin {
                op: BinCode::Div,
                out,
                ..
            } => {
                sizes.push(prog.tables.slots[*out as usize].shape.iter().product());
            }
            _ => {}
        }
    }
    sizes.sort_unstable();
    sizes
}

/// The mixing sum of the module docs: the factor `x[c, e] * 0.3 / s[c]` does
/// not read `a`.
pub(super) fn mixing_doc(nc: usize) -> Value {
    let f = op(
        "/",
        vec![
            op("*", vec![at("x", &["c", "e"]), json!(0.3)]),
            at("s", &["c"]),
        ],
    );
    doc_with_cells(nc, sum_e(op("*", vec![f, at("m", &["a", "e"])])))
}

#[test]
fn a_factor_is_computed_without_the_output_axis() {
    let d = mixing_doc(NC);
    assert_eq!(division_sizes(d.clone()), [NC * NE]);
    ab_check(d, -2.0, 2.0);
}

/// The pass has its own switch: with `fuse` off it moves the same values, and
/// every result keeps its bits.
#[test]
fn read_axes_moves_the_same_values_without_fusion() {
    let fired = |fuse: bool| {
        let mut compiled = compile(mixing_doc(NC));
        compiled.passes.set("fuse", fuse).unwrap();
        let (_, report) = compiled.build_tape(&HashSet::new());
        let r = report.passes.iter().find(|r| r.name == "read_axes");
        r.map_or(0, |r| r.fired)
    };
    let fused = fired(true);
    assert!(fused > 0);
    assert_eq!(fired(false), fused);
    let mut compiled = compile(mixing_doc(NC));
    compiled.passes.set("fuse", false).unwrap();
    super::passes_tests::harness(&compiled, -2.0, 2.0);
}

#[test]
fn unfused_readers_share_one_full_box_broadcast() {
    let factor = op("/", vec![at("x", &["c", "e"]), at("s", &["c"])]);
    let m = at("m", &["a", "e"]);
    let product = op("*", vec![factor.clone(), m.clone()]);
    let difference = op("-", vec![factor, m]);
    let mut compiled = compile(doc(sum_e(op("+", vec![product, difference]))));
    compiled.passes.set("fuse", false).unwrap();
    let (prog, _) = taped(compiled.build_tape(&HashSet::new()));
    let division = prog
        .instrs
        .iter()
        .find_map(|ins| match ins {
            Instr::Bin {
                op: BinCode::Div,
                out,
                ..
            } => Some(*out),
            _ => None,
        })
        .unwrap();
    assert_eq!(prog.tables.slots[division as usize].elems(), NC * NE);
    let broadcasts = prog.instrs.iter().filter(|ins| {
        matches!(ins,
            Instr::Gather { src: SrcRef::Slot(s), out, .. }
                if *s == division && prog.tables.slots[*out as usize].elems() == NC * NE * NE
        )
    });
    assert_eq!(broadcasts.count(), 1);
    super::passes_tests::harness(&compiled, -2.0, 2.0);
}

/// The pass's setting: a move saving fewer elements than it asks is not made.
#[test]
fn a_move_must_save_what_the_setting_asks() {
    let saved = (NC * NE * NE - NC * NE) as u32;
    for (least, moves) in [(saved, true), (saved + 1, false)] {
        let mut compiled = compile(mixing_doc(NC));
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
    assert_eq!(division_sizes(d.clone()), [NC, NC * NE]);
    ab_check(d, -2.0, 2.0);
}

/// A value its box is reduced over directly stays: moving it would only
/// write its box.
#[test]
fn a_value_a_reduction_reads_stays() {
    let d = doc(sum_e(op("/", vec![at("x", &["c", "e"]), at("s", &["c"])])));
    // Lowering already omits a from the reduction input.
    assert_eq!(division_sizes(d.clone()), [NC * NE]);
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
