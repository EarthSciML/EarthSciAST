//! The short fixed pattern (`tape/lower/short_pattern.rs`): sums and products
//! that keep a few terms per output position are folded elementwise over the
//! box, and write the per-cell oracle's `dy` with the pass on and off, also at
//! states holding signed zeros, infinities and NaN.

use super::test_support::{
    compare_tape_at_up_to_nan_payload, compile, d_eq_over, idx, opcount, oracle_ab,
};
use crate::passes::PassSwitches;
use serde_json::{Value, json};
use std::collections::HashSet;

const CELLS: usize = 6;
const ROWS: usize = 5;
const TERMS: usize = 11;

/// Weights with five nonzero.
const WEIGHTS: [f64; TERMS] = [0.0, 2.0, 0.0, 0.0, 1.5, 3.0, 0.0, 0.0, 0.25, 0.0, 7.0];

/// `D(v[c, e]) = body` over `[c, e]`, with a state `u[c, i]` and the constant
/// table `K[e, i]`.
fn doc(table: &[[f64; TERMS]; ROWS], body: Value) -> Value {
    let table: Vec<Vec<f64>> = table.iter().map(|r| r.to_vec()).collect();
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "short_pattern"},
        "models": {"M": {
            "operators": {"count_power": {"params": ["x", "n"], "body":
                {"op": "ifelse", "args": [{"op": "==", "args": ["n", 0]}, 1,
                    {"op": "ifelse", "args": [{"op": "==", "args": ["n", 1]}, "x",
                        {"op": "*", "args": ["x", "x"]}]}]}}},
            "variables": {
                "u": {"type": "unknown", "shape": ["c", "i"]},
                "v": {"type": "unknown", "shape": ["c", "e"]},
                "K": {"type": "unknown", "shape": ["e", "i"]},
                "W": {"type": "unknown", "shape": ["i"]}
            },
            "equations": [
                {"lhs": "K", "rhs": {"op": "const", "args": [], "value": table}},
                {"lhs": "W", "rhs": {"op": "const", "args": [], "value": WEIGHTS}},
                d_eq_over("u", &["c", "i"], json!({"c": [1, CELLS], "i": [1, TERMS]}), json!(0)),
                d_eq_over("v", &["c", "e"], json!({"c": [1, CELLS], "e": [1, ROWS]}), body)
            ]
        }}
    })
}

fn k() -> Value {
    idx(json!("K"), &[json!("e"), json!("i")])
}

fn u() -> Value {
    idx(json!("u"), &[json!("c"), json!("i")])
}

fn fold(reduce: &str, expr: Value) -> Value {
    json!({"op": "faq", "args": [], "output_idx": [], "ranges": {"i": [1, TERMS]},
           "reduce": reduce, "expr": expr})
}

/// `terms[e]` nonzero entries in row `e`, at positions that differ by row.
fn table(terms: [usize; ROWS]) -> [[f64; TERMS]; ROWS] {
    let mut t = [[0.0; TERMS]; ROWS];
    for (e, &n) in terms.iter().enumerate() {
        for k in 0..n {
            t[e][(e * 4 + k * 5 + 1) % TERMS] = 1.0 + (e + k) as f64 % 2.0;
        }
    }
    t
}

/// The folds over a list: the one that looks for a dropped `0 * u` that is
/// NaN, and none for a product of powers.
fn folds(doc: &Value) -> usize {
    let (prog, _) = compile(doc.clone()).build_tape(&HashSet::new());
    let prog = prog.expect("tapes");
    opcount(&prog, "SegReduce")
}

/// The states: ordinary, and each special class in one element at a time.
fn check(doc: &Value) {
    oracle_ab(doc.clone());
    for on in [true, false] {
        let mut compiled = compile(doc.clone());
        compiled.passes = PassSwitches::new().with("sparse_contraction", on).unwrap();
        let n = compiled.state_variable_names().len();
        for c in [
            0.0,
            -0.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            1e200,
            -1e-200,
        ] {
            for at in 0..CELLS * TERMS {
                let mut st: Vec<f64> = (0..n).map(|q| 0.5 + (q * 7 % 11) as f64).collect();
                st[at] = c;
                compare_tape_at_up_to_nan_payload(&compiled, &st, 0.0);
            }
        }
    }
}

fn fired(doc: &Value) -> u64 {
    let (_, report) = compile(doc.clone()).build_tape(&HashSet::new());
    report
        .passes
        .iter()
        .find(|r| r.name == "sparse_contraction")
        .map_or(0, |r| r.fired)
}

/// One term per row, uneven rows (one of them empty), and the most terms the
/// form takes: a gather per operand and no list.
#[test]
fn a_sum_with_a_few_terms_per_row_is_elementwise() {
    for terms in [[1; ROWS], [2, 1, 0, 2, 1], [4, 4, 1, 3, 4]] {
        let d = doc(
            &table(terms),
            fold("+", json!({"op": "*", "args": [k(), u()]})),
        );
        assert_eq!((fired(&d), folds(&d)), (1, 1), "{terms:?}");
        check(&d);
    }
}

/// More terms than the form takes, at the tuned kept share: the whole box.
#[test]
fn a_sum_with_many_terms_per_row_stays_whole() {
    let d = doc(
        &table([5; ROWS]),
        fold("+", json!({"op": "*", "args": [k(), u()]})),
    );
    assert_eq!(fired(&d), 0);
    check(&d);
}

/// The same terms for every output position: no table, literal positions, and
/// the guard of the dropped ones a sum per cell beside them, not a list.
#[test]
fn a_sum_that_keeps_the_same_terms_everywhere() {
    let mut t = [[0.0; TERMS]; ROWS];
    for row in &mut t {
        row[3] = 2.0;
    }
    let d = doc(&t, fold("+", json!({"op": "*", "args": [k(), u()]})));
    assert_eq!((fired(&d), folds(&d)), (1, 0));
    check(&d);
}

/// Five of eleven terms, the same for every output position: a fold over them
/// alone, also of a table read at a data subscript.
#[test]
fn a_sum_that_keeps_the_same_half_everywhere_folds_a_shorter_window() {
    let w = idx(json!("W"), &[json!("i")]);
    for other in [
        json!(3),
        idx(json!("u"), &[json!("e"), json!("i")]),
        idx(
            json!("u"),
            &[
                json!({"op": "+", "args": [2, {"op": "sign", "args": [idx(json!("u"), &[json!("c"), json!(1)])]}]}),
                json!("i"),
            ],
        ),
    ] {
        let d = doc(
            &table([TERMS; ROWS]),
            fold(
                "+",
                json!({"op": "*", "args": [w.clone(), u(), other, k()]}),
            ),
        );
        assert_eq!(fired(&d), 1, "{d}");
        check(&d);
    }
}

/// A product of powers whose exponents are known, written with a called
/// operator: a term with exponent zero is exactly 1 whatever its base, and
/// the call stays a call.
#[test]
fn a_product_of_known_powers_keeps_the_terms_with_an_exponent() {
    let term = json!({"op": "apply_operator", "args": [], "name": "count_power",
                      "bindings": {"x": u(), "n": k()}});
    for terms in [[1; ROWS], [2, 1, 0, 2, 1]] {
        let d = doc(&table(terms), fold("*", term.clone()));
        assert_eq!((fired(&d), folds(&d)), (1, 0), "{terms:?}");
        check(&d);
    }
}

/// A base read outside its array raises its fault: the product stays whole.
#[test]
fn a_product_whose_base_may_fault_stays_whole() {
    let base = idx(
        json!("K"),
        &[json!("e"), idx(json!("u"), &[json!("c"), json!("i")])],
    );
    let term = json!({"op": "apply_operator", "args": [], "name": "count_power",
                      "bindings": {"x": base, "n": k()}});
    let d = doc(&table([1; ROWS]), fold("*", term));
    assert_eq!(fired(&d), 0);
}

/// The threshold of the build's analysis counts the axes the known factors
/// read, not the cells: a box above it is folded the same way.
#[test]
fn a_box_of_many_cells_is_folded_the_same_way() {
    let mut d = doc(
        &table([1; ROWS]),
        fold("+", json!({"op": "*", "args": [k(), u()]})),
    );
    let cells = super::lower::KNOWN_MAX_ELEMS / (ROWS * TERMS) + 1;
    let text = d
        .to_string()
        .replace(&format!("[1,{CELLS}]"), &format!("[1,{cells}]"));
    d = serde_json::from_str(&text).unwrap();
    assert_eq!((fired(&d), folds(&d)), (1, 1));
}

/// Consecutive positions of a table are one copy.
#[test]
fn table_positions_become_runs() {
    let segs = super::lower::table_segs(&[3, 4, 5, 9, 2, 0], 1, 8);
    assert_eq!(&segs[..], &[(0, 3, 2), (4, 1, 1)]);
}

#[test]
fn table_and_runtime_subscripts_read_the_original_source_once() {
    // At ROWS the fixed copy fits, but c-1 needs a ghost cell and forces
    // the general gather. At larger n the copy itself would be quadratic.
    for (source, n) in [("u", 32), ("u", 64), ("S", ROWS), ("S", 32), ("S", 64)] {
        let neighbor = json!({"op": "+", "args": [2, {"op": "sign", "args": [idx(json!("u"), &[json!("c"),json!(1),json!(1)])]}]});
        let read = idx(
            json!(source),
            &[json!({"op":"-", "args":["c",1]}), neighbor, json!("i")],
        );
        let body = fold(
            "+",
            json!({"op":"ifelse","args":[{"op":">","args":[k(),0]},read,0]}),
        );
        let mut d = doc(&table([1; ROWS]), json!(0));
        let m = &mut d["models"]["M"];
        m["variables"]["u"]["shape"] = json!(["c", "j", "i"]);
        let rows: Vec<_> = table([1; ROWS]).into_iter().cycle().take(n).collect();
        m["equations"][0]["rhs"]["value"] = json!(rows);
        m["equations"][2] = d_eq_over(
            "u",
            &["c", "j", "i"],
            json!({"c":[1,CELLS],"j":[1,n],"i":[1,TERMS]}),
            json!(0),
        );
        m["equations"][3] = d_eq_over("v", &["c", "e"], json!({"c":[1,CELLS],"e":[1,n]}), body);
        if source == "S" {
            m["variables"]["p"] = json!({"type":"parameter","default":1.5});
            m["variables"]["S"] = json!({"type":"unknown","shape":["c","j","i"]});
            m["equations"].as_array_mut().unwrap().insert(
                2,
                json!({
                    "lhs":"S", "rhs":{"op":"faq","args":[],"output_idx":["c","j","i"],
                        "ranges":{"c":[1,CELLS],"j":[1,n],"i":[1,TERMS]},
                        "expr":{"op":"+", "args":["p","c","j","i"]}}
                }),
            );
        }
        assert_eq!(fired(&d), 1);
        let (prog, _) = oracle_ab(d);
        for slot in &prog.tables.slots {
            assert!(
                slot.shape.iter().product::<usize>() <= CELLS * n * TERMS,
                "{:?}",
                slot.shape
            );
        }
    }
}

/// Beside a runtime subscript a small source is copied with the table's
/// positions, so no element's position is computed on its own.
#[test]
fn table_beside_a_runtime_subscript_copies_a_small_source() {
    let sign = json!({"op": "sign", "args": [idx(json!("u"), &[json!("c"), json!(1)])]});
    let cell = json!({"op": "+", "args": [2, sign]});
    let read = idx(json!("u"), &[cell, json!("i")]);
    let d = doc(
        &table([2; ROWS]),
        fold("+", json!({"op": "*", "args": [k(), read]})),
    );
    assert_eq!(fired(&d), 1);
    let (prog, _) = oracle_ab(d);
    let general = |i: &super::ir::Instr| matches!(i, super::ir::Instr::DataGather { .. });
    assert!(!prog.instrs.iter().any(general), "{:?}", prog.instrs);
}

/// A source fixed between calls is copied once with the table's positions,
/// even when the copy exceeds the box but fits within the source.
#[test]
fn table_beside_a_runtime_subscript_copies_a_fixed_source_once() {
    const LONG: usize = 40;
    let sign = json!({"op": "sign", "args": [idx(json!("u"), &[json!("c"), json!(1)])]});
    let cell = json!({"op": "+", "args": [2, sign]});
    let read = idx(json!("S"), &[cell, json!("i")]);
    let mut d = doc(
        &table([2; ROWS]),
        fold("+", json!({"op": "*", "args": [k(), read, u()]})),
    );
    let held: Vec<Vec<f64>> = (0..LONG)
        .map(|r| (0..TERMS).map(|i| 0.5 + (r * TERMS + i) as f64).collect())
        .collect();
    let m = &mut d["models"]["M"];
    m["variables"]["H"] = json!({"type": "unknown", "shape": ["h", "i"]});
    m["variables"]["S"] = json!({"type": "unknown", "shape": ["h", "i"]});
    m["variables"]["p"] = json!({"type": "parameter", "default": 1.5});
    let scaled = json!({"op": "faq", "args": [], "output_idx": ["h", "i"],
        "ranges": {"h": [1, LONG], "i": [1, TERMS]},
        "expr": {"op": "*", "args": ["p", idx(json!("H"), &[json!("h"), json!("i")])]}});
    m["equations"].as_array_mut().unwrap().splice(
        0..0,
        [
            json!({"lhs": "H", "rhs": {"op": "const", "args": [], "value": held}}),
            json!({"lhs": "S", "rhs": scaled}),
        ],
    );
    assert_eq!(fired(&d), 1);
    let (prog, _) = oracle_ab(d);
    let general = |i: &super::ir::Instr| matches!(i, super::ir::Instr::DataGather { .. });
    assert!(!prog.instrs.iter().any(general), "{:?}", prog.instrs);
}
