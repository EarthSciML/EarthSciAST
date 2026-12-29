//! The `covered_regions` pass ([`crate::passes`],
//! `tape/lower/covered_regions.rs`): which regions it drops, what is left of
//! the array, and the per-cell oracle's `dy` bit for bit with the pass on
//! and off.

use super::ArrayCompiled;
use super::test_support::{
    compare_tape_at, compile, d_eq_over, faq, idx, minus, op, opcount, plus, seeded_state,
};
use crate::passes::PassSwitches;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const N: i64 = 6;
const M: i64 = 4;

/// `D(u) = makearray(regions, values)` over `u[x, y]`, beside a state `v` of
/// one axis.
fn doc(regions: Value, values: Value) -> Value {
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_covered_regions"},
        "index_sets": {
            "x": {"kind": "interval", "size": N},
            "y": {"kind": "interval", "size": M}
        },
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["x", "y"]},
                "v": {"type": "unknown", "shape": ["y"]}
            },
            "equations": [
                {"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                 "rhs": {"op": "makearray", "args": [], "regions": regions, "values": values}},
                {"lhs": {"op": "D", "args": ["v"], "wrt": "t"}, "rhs": minus(json!("v"), json!(1))}
            ]
        }}
    })
}

/// `u[i, j] * u[i, j] - v[j]` over rows `lo ..= hi` and every column.
fn body(lo: i64, hi: i64) -> Value {
    let u = || idx(json!("u"), &[json!("i"), json!("j")]);
    faq(
        &["i", "j"],
        json!({"i": [lo, hi], "j": [1, M]}),
        minus(op("*", vec![u(), u()]), idx(json!("v"), &[json!("j")])),
    )
}

/// A box as large as the array.
fn whole() -> Value {
    json!([[1, N], [1, M]])
}

/// Every element of a generated Jacobian: a zero over the box, then the
/// value over the same box.
pub(super) fn jacobian_entry_doc() -> Value {
    doc(json!([whole(), whole()]), json!([0.0, body(1, N)]))
}

fn with_pass(doc: &Value, on: bool) -> ArrayCompiled {
    let mut compiled = compile(doc.clone());
    compiled.passes = PassSwitches::new()
        .with("covered_regions", on)
        .expect("a pass");
    compiled
}

/// Checks the oracle's bits with the pass on and off, then returns how many
/// regions the pass dropped and the assemblies left in the program.
fn dropped_and_assembled(doc: &Value) -> (u64, usize) {
    for on in [true, false] {
        let compiled = with_pass(doc, on);
        let n = compiled.state_variable_names().len();
        for seed in 0..3 {
            compare_tape_at(
                &compiled,
                &HashMap::new(),
                &seeded_state(n, seed, -2.0, 2.0),
                0.0,
            );
        }
        for special in [f64::NAN, f64::INFINITY, -0.0] {
            let mut state = seeded_state(n, 7, -2.0, 2.0);
            state[1] = special;
            compare_tape_at(&compiled, &HashMap::new(), &state, 0.0);
        }
    }
    // The tape executor's build and the XLA emitter's input.
    let counts = |cfg| {
        let (prog, report) = with_pass(doc, true).build_tape_opts(&HashSet::new(), cfg);
        let fired = report
            .passes
            .iter()
            .find(|r| r.name == "covered_regions")
            .expect("both backends list the pass")
            .fired;
        (
            fired,
            opcount(&prog.expect("the program lowers"), "Assemble"),
        )
    };
    let tape = counts(Some(super::test_support::superop_cfg()));
    assert_eq!(tape, counts(None));
    tape
}

#[test]
fn disjoint_cells_bound_the_search_but_adjacent_overwrites_still_drop() {
    let cells: Vec<_> = (1..=N)
        .flat_map(|i| (1..=M).map(move |j| json!([[i, i], [j, j]])))
        .collect();
    // A distant overwrite of the first cell detects an unbounded scan
    // without relying on wall-clock timings.
    let mut regions = cells.clone();
    regions.push(cells[0].clone());
    let distant = doc(json!(regions), json!(vec![0; regions.len()]));
    assert_eq!(dropped_and_assembled(&distant), (0, 0));

    let pairs: Vec<_> = cells.iter().flat_map(|cell| [cell, cell]).collect();
    let adjacent = doc(json!(pairs), json!(vec![1; pairs.len()]));
    assert_eq!(dropped_and_assembled(&adjacent), (cells.len() as u64, 0));
}

#[test]
fn a_literal_under_a_whole_box_leaves_the_value_alone() {
    let doc = jacobian_entry_doc();
    assert_eq!(dropped_and_assembled(&doc), (1, 0));
    let (prog, _) = with_pass(&doc, false).build_tape(&HashSet::new());
    assert_eq!(opcount(&prog.expect("lowers"), "Assemble"), 1, "pass off");
}

#[test]
fn a_bare_state_over_the_whole_box_is_the_array() {
    let doc = doc(json!([whole(), whole()]), json!([0, "u"]));
    assert_eq!(dropped_and_assembled(&doc), (1, 0));
}

#[test]
fn a_covered_literal_is_dropped_wherever_it_stands() {
    // The third region covers the second, not the first.
    let doc = doc(
        json!([whole(), [[3, 4], [2, 3]], [[2, N], [1, M]]]),
        json!([1.5, 2.5, body(2, N)]),
    );
    assert_eq!(dropped_and_assembled(&doc), (1, 1));
}

#[test]
fn every_literal_under_one_value_is_dropped() {
    let doc = doc(
        json!([whole(), [[1, 1], [1, M]], whole()]),
        json!([0.0, 3, body(1, N)]),
    );
    assert_eq!(dropped_and_assembled(&doc), (2, 0));
}

#[test]
fn a_region_covered_only_by_an_earlier_one_or_only_in_part_stays() {
    for (regions, values) in [
        (json!([whole(), [[2, 3], [1, M]]]), json!([body(1, N), 4.0])),
        (json!([whole(), [[2, N], [1, M]]]), json!([4.0, body(2, N)])),
        // Two regions cover it together, neither alone.
        (
            json!([whole(), [[1, 3], [1, M]], [[4, N], [1, M]]]),
            json!([4.0, body(1, 3), body(4, N)]),
        ),
    ] {
        let (dropped, assembled) = dropped_and_assembled(&doc(regions, values));
        assert_eq!((dropped, assembled), (0, 1));
    }
}

#[test]
fn a_covered_value_that_is_no_literal_is_lowered() {
    let doc = doc(
        json!([whole(), whole()]),
        json!([
            body(1, N),
            faq(
                &["i", "j"],
                json!({"i": [1, N], "j": [1, M]}),
                plus(idx(json!("u"), &[json!("i"), json!("j")]), json!(1))
            )
        ]),
    );
    assert_eq!(dropped_and_assembled(&doc), (0, 1));
}

#[test]
fn a_scalar_over_the_whole_box_is_still_spread_over_it() {
    let doc = doc(
        json!([whole(), whole()]),
        json!([0.0, idx(json!("v"), &[json!(2)])]),
    );
    assert_eq!(dropped_and_assembled(&doc), (1, 1));
}

#[test]
fn an_empty_region_covers_nothing_and_is_not_counted() {
    let doc = doc(
        json!([[[2, 1], [1, M]], whole(), [[1, N], [3, 2]]]),
        json!([1.0, 2.0, 3.0]),
    );
    assert_eq!(dropped_and_assembled(&doc), (0, 0));
}

#[test]
fn literals_alone_build_the_same_constant() {
    let doc = doc(
        json!([whole(), [[2, 3], [1, 2]], [[1, 4], [1, M]]]),
        json!([1.0, 2.0, 3.0]),
    );
    assert_eq!(dropped_and_assembled(&doc), (1, 0));
}

/// `D(u[i, j]) = index(makearray, i + shift, j)`, the makearray's second
/// value a number at each cell of the box.
fn read_per_cell(shift: i64) -> Value {
    let mut d = doc(json!([]), json!([]));
    let u = idx(json!("u"), &[json!("i"), json!("j")]);
    let array = json!({"op": "makearray", "args": [], "regions": [whole(), whole()],
        "values": [0.0, op("*", vec![u.clone(), u])]});
    d["models"]["M"]["equations"][0] = d_eq_over(
        "u",
        &["i", "j"],
        json!({"i": [1, N], "j": [1, M]}),
        idx(array, &[plus(json!("i"), json!(shift)), json!("j")]),
    );
    d
}

#[test]
fn an_array_read_at_each_cell_drops_the_literal_too() {
    assert_eq!(dropped_and_assembled(&read_per_cell(0)), (1, 0));
    // The last row reads past the array, the zero ghost: the value covers
    // only a part of the box.
    assert_eq!(dropped_and_assembled(&read_per_cell(1)), (1, 1));
}
