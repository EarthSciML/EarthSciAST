//! The `static_select` and `sparse_contraction` passes ([`crate::passes`],
//! `tape/lower/known.rs`) on the documents both bindings test them on
//! (`tests/fixtures/known_at_build/`): each pass fires on its documents, and
//! the program writes the per-cell oracle's `dy` with each pass on and off,
//! bit for bit at seeded states, and at states holding signed zeros,
//! infinities, NaN, subnormals and values whose products overflow bit for bit
//! wherever the result is not NaN (a NaN stays NaN; `sparse_contraction` does
//! not keep its payload).

use super::test_support::{compare_tape_at_up_to_nan_payload, compile, opcount, oracle_ab};
use crate::passes::PassSwitches;
use serde_json::Value;
use std::collections::HashSet;

/// The shared fixture `name`.
pub(super) fn fixture(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/known_at_build")
        .join(format!("{name}.esm"));
    let text = std::fs::read_to_string(&path).expect("fixture file");
    serde_json::from_str(&text).expect("fixture parses")
}

/// The fixtures, each with the pass it is for.
const FIXTURES: [(&str, &str); 9] = [
    ("select_index_chain", "static_select"),
    ("select_table_condition", "static_select"),
    ("select_uniform", "static_select"),
    ("select_mixed", "static_select"),
    ("sparse_zero_first", "sparse_contraction"),
    ("sparse_zero_inside", "sparse_contraction"),
    ("sparse_index_selects", "sparse_contraction"),
    ("sparse_known_filter", "sparse_contraction"),
    ("sparse_zero_exponents", "sparse_contraction"),
];

fn fired(doc: &Value, pass: &str) -> u64 {
    let compiled = compile(doc.clone());
    let (_, report) = compiled.build_tape(&HashSet::new());
    report
        .passes
        .iter()
        .find(|r| r.name == pass)
        .map_or(0, |r| r.fired)
}

/// States holding every class of value: each class alone in an otherwise
/// ordinary state, and the classes mixed.
fn special_states(n: usize) -> Vec<Vec<f64>> {
    let classes = [
        0.0,
        -0.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        f64::MIN_POSITIVE / 4.0,
        1.5,
        -2.25,
        1e308,
        -1e300,
    ];
    let mut states: Vec<Vec<f64>> = (0..4)
        .map(|s| {
            (0..n)
                .map(|k| classes[(k * 7 + s * 3) % classes.len()])
                .collect()
        })
        .collect();
    for c in classes {
        for k in 0..n {
            let mut st: Vec<f64> = (0..n).map(|q| 0.5 + q as f64).collect();
            st[k] = c;
            states.push(st);
        }
    }
    states
}

#[test]
fn each_pass_fires_on_its_fixtures_and_keeps_the_oracle_bits() {
    for (name, pass) in FIXTURES {
        let doc = fixture(name);
        assert!(fired(&doc, pass) > 0, "{name}: {pass} fired");
        oracle_ab(doc);
    }
}

#[test]
fn a_select_on_indices_is_assembled_from_pieces() {
    let (prog, _) = oracle_ab(fixture("select_index_chain"));
    assert_eq!(opcount(&prog, "Select"), 0, "decided when built");
    assert!(opcount(&prog, "Assemble") > 0, "its pieces are assembled");
    let (prog, _) = oracle_ab(fixture("select_uniform"));
    assert_eq!(opcount(&prog, "Select"), 0);
    assert_eq!(opcount(&prog, "Assemble"), 0, "one operand, no pieces");
}

#[test]
fn a_listed_contraction_is_folded_by_runs() {
    let (prog, _) = oracle_ab(fixture("sparse_zero_first"));
    assert!(opcount(&prog, "SegReduce") > 0);
    assert_eq!(opcount(&prog, "Reduce"), 0);
}

#[test]
fn special_values_keep_the_oracle_results_with_each_pass_on_and_off() {
    for (name, pass) in FIXTURES {
        let doc = fixture(name);
        for on in [true, false] {
            let mut compiled = compile(doc.clone());
            compiled.passes = PassSwitches::new().with(pass, on).expect("a pass");
            let n = compiled.state_variable_names().len();
            eprintln!("{name}, {pass} on = {on}");
            for state in special_states(n) {
                compare_tape_at_up_to_nan_payload(&compiled, &state, 0.0);
            }
        }
    }
}

/// A product over a prefix of its own output axis (`c_p < c_s`, as the
/// derivative of a product with named scans writes it) is a filter the build
/// knows, but it stays the running sweep the scan detection gives it with
/// both passes on: listed, its terms would be quadratic in the axis again.
#[test]
fn a_prefix_product_stays_a_sweep_with_both_passes_on() {
    let doc = fixture("sparse_scan_product");
    let compiled = compile(doc.clone());
    assert!(compiled.passes.on(crate::passes::Pass::SparseContraction));
    assert!(compiled.passes.on(crate::passes::Pass::StaticSelect));
    assert_eq!(fired(&doc, "sparse_contraction"), 0);
    let (prog, _) = oracle_ab(doc);
    assert!(opcount(&prog, "Scan") + super::tests::scan_micro_ops(&prog) > 0);
    assert_eq!(opcount(&prog, "SegReduce"), 0);
}
