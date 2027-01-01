//! Sums over a table read at the lane's position ([`super::table_sum`]),
//! against the per-cell oracle, in both storage orders and at every executor.

use super::test_support::{
    ab_check_compiled, compile, d_eq_over, document, faq, idx, minus, plus, superop_cfg,
};
use crate::passes::PassSwitches;
use serde_json::{Value, json};
use std::collections::HashSet;

const SPECIES: i64 = 5;

/// `y[e, lane] = Σ_f x[f, lane] * table[f, e, floor(level[lane])]` with the
/// axes of `y` in the order `out`; a level of less than 1 or more than 4 reads
/// zero. `pairs` sums over a second axis too.
pub(super) fn doc(lanes: i64, out: [&str; 2], pairs: bool) -> Value {
    let level = json!({"op": "floor", "args": [idx(json!("level"), &[json!("l")])]});
    let table = idx(json!("table"), &[json!("f"), json!("e"), level.clone()]);
    let x = idx(json!("x"), &[json!("f"), json!("l")]);
    let mut term = json!({"op": "*", "args": [x, table]});
    let mut folded = json!({"f": [1, SPECIES]});
    if pairs {
        // Two folded axes: the second one's factor reads the same table.
        term = json!({"op": "*", "args": [
            idx(json!("x"), &[json!("f"), json!("l")]),
            idx(json!("deep"), &[json!("g"), json!("f"), json!("e"), level])]});
        folded["g"] = json!([1, 3]);
    }
    let sum = faq(&[], folded, term);
    let whole = json!({"e": [1, 3], "l": [1, lanes]});
    let own = |name: &str, at: &[Value]| minus(json!(0.1), idx(json!(name), at));
    let (e, f, d, g, l) = (json!("e"), json!("f"), json!("d"), json!("g"), json!("l"));
    let eqs = vec![
        d_eq_over(
            "y",
            &out,
            whole,
            plus(sum, own("y", &out.map(|a| json!(a)))),
        ),
        d_eq_over(
            "x",
            &["f", "l"],
            json!({"f": [1, SPECIES], "l": [1, lanes]}),
            own("x", &[f.clone(), l.clone()]),
        ),
        d_eq_over(
            "level",
            &["l"],
            json!({"l": [1, lanes]}),
            own("level", std::slice::from_ref(&l)),
        ),
        d_eq_over(
            "table",
            &["f", "e", "d"],
            json!({"f": [1, SPECIES], "e": [1, 3], "d": [1, 4]}),
            own("table", &[f.clone(), e.clone(), d.clone()]),
        ),
        d_eq_over(
            "deep",
            &["g", "f", "e", "d"],
            json!({"g": [1, 3], "f": [1, SPECIES], "e": [1, 3], "d": [1, 4]}),
            own("deep", &[g, f, e, d]),
        ),
    ];
    let shape =
        |axes: &[&str]| json!({"type": "unknown", "units": "1", "default": 1.0, "shape": axes});
    let sets = json!({
        "e": {"kind": "interval", "size": 3},
        "f": {"kind": "interval", "size": SPECIES},
        "d": {"kind": "interval", "size": 4},
        "g": {"kind": "interval", "size": 3},
        "l": {"kind": "interval", "size": lanes}
    });
    let vars = json!({
        "y": shape(&out), "x": shape(&["f", "l"]), "level": shape(&["l"]),
        "table": shape(&["f", "e", "d"]), "deep": shape(&["g", "f", "e", "d"])
    });
    document(
        "table_sum",
        sets,
        json!({"variables": vars, "equations": eqs}),
    )
}

/// How many sums the pass replaced.
fn replaced(doc: Value, passes: PassSwitches) -> usize {
    let mut compiled = compile(doc);
    compiled.passes = passes;
    let prog = compiled
        .build_tape_opts(&HashSet::new(), Some(superop_cfg()))
        .0
        .unwrap();
    ab_check_compiled(&compiled, -1.0, 6.0, &[0.0]);
    prog.instrs
        .iter()
        .filter(|i| i.opcode() == "TableSum")
        .count()
}

#[test]
fn a_sum_reads_its_table_inside_the_loop() {
    for lanes in [2, 7, 40, 131] {
        for out in [["e", "l"], ["l", "e"]] {
            for pairs in [false, true] {
                let n = replaced(doc(lanes, out, pairs), PassSwitches::new());
                // The box ends with the folded axes unless the program is
                // stored reversed, which two folded axes allow from 32 lanes
                // on: then the document's first axis is the innermost one.
                let reversed = !pairs || (lanes >= 32 && out[0] == "l");
                let want = usize::from(reversed && out[0] == "l");
                assert_eq!(n, want, "{lanes} lanes, {out:?}, pairs {pairs}");
            }
        }
    }
    // One lane: the reads of a row are a copy, which the sum already walks.
    assert_eq!(replaced(doc(1, ["l", "e"], false), PassSwitches::new()), 0);
}

#[test]
fn without_fusion_or_narrowing_the_sum_is_replaced_too() {
    for off in ["fuse", "narrow", "read_axes"] {
        let passes = PassSwitches::new().with(off, false).unwrap();
        assert_eq!(replaced(doc(8, ["l", "e"], false), passes), 1, "{off} off");
    }
}

#[test]
fn table_sum_rounds_products_and_sums_in_float32() {
    let mut model = doc(8, ["l", "e"], false);
    for var in model["models"]["M"]["variables"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        var["element_type"] = json!("Float32");
    }
    let (prog, _) = super::test_support::oracle_ab(model);
    assert!(prog.instrs.iter().enumerate().any(|(pc, i)| {
        i.opcode() == "TableSum" && prog.precision[pc] == crate::precision::Precision::Float32
    }));
}

#[test]
fn table_sum_preserves_exported_reads() {
    use super::ir::Instr;
    use super::table_sum::sum_table_reads;

    let mut compiled = compile(doc(8, ["l", "e"], false));
    compiled.passes = PassSwitches::new().with("table_sum", false).unwrap();
    let mut prog = compiled.build_tape_opts(&HashSet::new(), None).0.unwrap();
    let read = prog
        .instrs
        .iter()
        .find_map(|i| match i {
            Instr::IndexGather { out, .. } => Some(*out),
            _ => None,
        })
        .unwrap();
    prog.exports.push(("read".into(), read));
    assert_eq!(sum_table_reads(&mut prog), 0);
    prog.exports.pop();
    assert_eq!(sum_table_reads(&mut prog), 1);
}
