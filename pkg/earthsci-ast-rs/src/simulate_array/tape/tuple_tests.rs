//! Tuple-list contractions (`lower/tuples.rs`): a join-gated or ragged
//! contraction lowers to one [`Instr::SegReduce`] over the tuples it admits,
//! bit-identical to the interpreter in both executors, with a tape that does
//! not grow with the data and a tuple list that grows with the matches rather
//! than with the product.

use super::ir::*;
use super::test_support::{ab_check, opcount};
use serde_json::{Value, json};

fn corpus(rel: &str) -> Value {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel);
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&text).expect("corpus document is JSON")
}

/// The five join documents and the two ragged ones the native compiler used
/// to refuse, each now on the tape in one segmented reduction per gated or
/// ragged contraction.
#[test]
fn the_corpus_join_and_ragged_documents_lower_to_segmented_reductions() {
    for (rel, reductions) in [
        ("tests/valid/faq/join_disaggregation_m2m.esm", 1),
        ("tests/valid/faq/join_disaggregation_m2m_permuted.esm", 1),
        ("tests/valid/faq/join_on_data_columns.esm", 1),
        ("tests/valid/faq/join_on_self_join.esm", 2),
        ("tests/valid/faq/join_on_self_join_syms.esm", 2),
        ("tests/valid/faq/ragged_member_gather.esm", 1),
        (
            "tests/conformance/expression_templates/import_rebind_keyed_factors/expanded.esm",
            1,
        ),
    ] {
        let prog = ab_check(corpus(rel), -2.0, 2.0);
        assert_eq!(opcount(&prog, "SegReduce"), reductions, "{rel}");
    }
}

/// A self-join over `n` rows: row `a`'s key is `a - 1` and row `b`'s is `b`,
/// so exactly `n - 1` of the `n²` pairs match, and the summed payload is
/// state-dependent and spans magnitudes, so a fold in another order would
/// show in the low bits.
fn self_join_doc(n: usize) -> Value {
    let ids: Vec<f64> = (1..=n).map(|k| k as f64).collect();
    let prior: Vec<f64> = (0..n).map(|k| k as f64).collect();
    let payload: Vec<f64> = (0..n)
        .map(|k| (1.0 + 0.3 * k as f64) * 10f64.powi((k % 9) as i32 - 4))
        .collect();
    let ranges = json!({"a": {"from": "rows"}, "b": {"from": "rows"}});
    let join = json!([{"on": [["row_prior", "row_id"]]}]);
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "self_join_scaling", "authors": ["tape tests"]},
        "index_sets": {"rows": {"kind": "interval", "size": n}},
        "models": {"M": {
            "variables": {
                "row_id": {"type": "unknown", "units": "1", "shape": ["rows"]},
                "row_prior": {"type": "unknown", "units": "1", "shape": ["rows"]},
                "payload": {"type": "unknown", "units": "1", "shape": ["rows"]},
                "u": {"type": "unknown", "units": "1", "shape": ["rows"], "default": 1.0},
                "s": {"type": "unknown", "units": "1", "default": 0.0},
                "c": {"type": "unknown", "units": "1", "default": 0.0}
            },
            "equations": [
                {"lhs": "row_id", "rhs": {"op": "const", "args": [], "value": ids}},
                {"lhs": "row_prior", "rhs": {"op": "const", "args": [], "value": prior}},
                {"lhs": "payload", "rhs": {"op": "const", "args": [], "value": payload}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                         "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "i"]}], "wrt": "t"},
                         "ranges": {"i": {"from": "rows"}}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "rows"}},
                         "expr": {"op": "-", "args": [{"op": "index", "args": ["u", "i"]}]}}},
                {"lhs": {"op": "D", "args": ["s"], "wrt": "t"},
                 "rhs": {"op": "faq", "args": [], "output_idx": [], "semiring": "sum_product",
                         "ranges": ranges, "join": join,
                         "expr": {"op": "*", "args": [
                             {"op": "index", "args": ["payload", "b"]},
                             {"op": "index", "args": ["u", "a"]}]}}},
                {"lhs": {"op": "D", "args": ["c"], "wrt": "t"},
                 "rhs": {"op": "faq", "args": [], "output_idx": [], "semiring": "sum_product",
                         "ranges": ranges, "join": join, "expr": 1.0}}
            ]
        }}
    })
}

/// The tuple list holds the matches, not the product, and the tape is the
/// same length at every size.
#[test]
fn a_self_join_materializes_its_matches_and_its_tape_is_flat_in_n() {
    let mut sizes = Vec::new();
    for n in [16usize, 300] {
        let prog = ab_check(self_join_doc(n), -2.0, 2.0);
        assert_eq!(opcount(&prog, "SegReduce"), 2);
        for t in &prog.tables.seg_tables {
            assert_eq!(
                t.rows,
                vec![0, (n - 1) as u32],
                "n = {n}: one cell, n - 1 matches"
            );
        }
        sizes.push((prog.instrs.len(), prog.fuse_stats.instrs_before));
    }
    assert_eq!(sizes[0], sizes[1], "the tape grew with the data");
}

/// A many-to-many join between two data columns, where every key occurs
/// several times on both sides: each match is one term, folded in the
/// interpreter's `(l, r)` order.
#[test]
fn a_many_to_many_data_column_join_folds_in_the_interpreters_order() {
    let (nl, nr) = (11usize, 7usize);
    let kl: Vec<f64> = (0..nl).map(|k| (k % 3) as f64).collect();
    let kr: Vec<f64> = (0..nr).map(|k| ((k * 2) % 3) as f64).collect();
    let w: Vec<f64> = (0..nl)
        .map(|k| (0.7 + k as f64) * 10f64.powi((k % 5) as i32 - 2))
        .collect();
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "m2m_data_columns", "authors": ["tape tests"]},
        "index_sets": {"ls": {"kind": "interval", "size": nl}, "rs": {"kind": "interval", "size": nr}},
        "models": {"M": {
            "variables": {
                "kl": {"type": "unknown", "units": "1", "shape": ["ls"]},
                "kr": {"type": "unknown", "units": "1", "shape": ["rs"]},
                "w": {"type": "unknown", "units": "1", "shape": ["ls"]},
                "v": {"type": "unknown", "units": "1", "shape": ["rs"], "default": 1.0},
                "total": {"type": "unknown", "units": "1", "default": 0.0}
            },
            "equations": [
                {"lhs": "kl", "rhs": {"op": "const", "args": [], "value": kl}},
                {"lhs": "kr", "rhs": {"op": "const", "args": [], "value": kr}},
                {"lhs": "w", "rhs": {"op": "const", "args": [], "value": w}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["j"],
                         "expr": {"op": "D", "args": [{"op": "index", "args": ["v", "j"]}], "wrt": "t"},
                         "ranges": {"j": {"from": "rs"}}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["j"], "ranges": {"j": {"from": "rs"}},
                         "expr": {"op": "*", "args": [0.5, {"op": "index", "args": ["v", "j"]}]}}},
                {"lhs": {"op": "D", "args": ["total"], "wrt": "t"},
                 "rhs": {"op": "faq", "args": [], "output_idx": [], "semiring": "sum_product",
                         "ranges": {"l": {"from": "ls"}, "r": {"from": "rs"}},
                         "join": [{"on": [["kl", "kr"]]}],
                         "expr": {"op": "*", "args": [
                             {"op": "index", "args": ["w", "l"]},
                             {"op": "index", "args": ["v", "r"]}]}}}
            ]
        }}
    });
    let prog = ab_check(doc, -3.0, 3.0);
    let matches = (0..nl)
        .map(|a| (0..nr).filter(|&b| kl[a] == kr[b]).count())
        .sum::<usize>();
    assert_eq!(prog.tables.seg_tables.len(), 1);
    assert_eq!(prog.tables.seg_tables[0].rows, vec![0, matches as u32]);
}

/// A gate with one side an OUTPUT index: each output cell's run lists the
/// records its key column assigns to it (the interpreter's RESTRICT walk),
/// an empty run is the identity, and a record's state-dependent term is
/// gathered from the state in place.
#[test]
fn a_gate_on_an_output_index_restricts_each_cells_run() {
    let (ncell, nrec) = (5usize, 13usize);
    // Records land on cells 1, 2 and 4 only; cells 3 and 5 stay empty.
    let rec_cell: Vec<f64> = (0..nrec).map(|k| [1.0, 2.0, 4.0][k % 3]).collect();
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "gate_restrict", "authors": ["tape tests"]},
        "index_sets": {"cells": {"kind": "interval", "size": ncell}, "recs": {"kind": "interval", "size": nrec}},
        "models": {"M": {
            "variables": {
                "rec_cell": {"type": "unknown", "units": "1", "shape": ["recs"]},
                "q": {"type": "unknown", "units": "1", "shape": ["recs"], "default": 1.0},
                "binned": {"type": "unknown", "units": "1", "shape": ["cells"]},
                "m": {"type": "unknown", "units": "1", "shape": ["cells"], "default": 0.0}
            },
            "equations": [
                {"lhs": "rec_cell", "rhs": {"op": "const", "args": [], "value": rec_cell}},
                {"lhs": "binned", "rhs": {"op": "faq", "args": [], "output_idx": ["c"],
                    "semiring": "sum_product",
                    "ranges": {"c": {"from": "cells"}, "r": {"from": "recs"}},
                    "join": [{"on": [["rec_cell", "c"]]}],
                    "expr": {"op": "*", "args": [
                        {"op": "index", "args": ["q", "r"]},
                        {"op": "index", "args": ["q", "r"]}]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["r"],
                         "expr": {"op": "D", "args": [{"op": "index", "args": ["q", "r"]}], "wrt": "t"},
                         "ranges": {"r": {"from": "recs"}}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["r"], "ranges": {"r": {"from": "recs"}},
                         "expr": {"op": "-", "args": [{"op": "index", "args": ["q", "r"]}]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["c"],
                         "expr": {"op": "D", "args": [{"op": "index", "args": ["m", "c"]}], "wrt": "t"},
                         "ranges": {"c": {"from": "cells"}}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["c"], "ranges": {"c": {"from": "cells"}},
                         "expr": {"op": "index", "args": ["binned", "c"]}}}
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    assert_eq!(opcount(&prog, "SegReduce"), 1);
    let per_cell = |c: f64| rec_cell.iter().filter(|&&x| x == c).count() as u32;
    let mut rows = vec![0u32];
    for c in 1..=ncell {
        rows.push(rows.last().unwrap() + per_cell(c as f64));
    }
    assert_eq!(prog.tables.seg_tables[0].rows, rows);
}

/// A ragged contraction whose body gathers a 2-D STATE through a column of
/// member indices (`u[cols[i, k], 2]`): the state is read in place through
/// its own strides, and a member index past the state's extent reads the
/// zero ghost, as `index_into` does.
#[test]
fn a_ragged_gather_of_a_two_dimensional_state_reads_it_in_place() {
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "ragged_state_gather", "authors": ["tape tests"]},
        "index_sets": {
            "rows": {"kind": "interval", "size": 3},
            "maxnz": {"kind": "interval", "size": 3},
            "nodes": {"kind": "interval", "size": 4},
            "comps": {"kind": "interval", "size": 2},
            "nz": {"kind": "ragged", "of": ["rows"], "offsets": "cnt", "values": "cols"}
        },
        "models": {"M": {
            "variables": {
                "cnt": {"type": "unknown", "units": "1", "shape": ["rows"]},
                "cols": {"type": "unknown", "units": "1", "shape": ["rows", "maxnz"]},
                "w": {"type": "unknown", "units": "1", "shape": ["rows", "maxnz"]},
                "u": {"type": "unknown", "units": "1", "shape": ["nodes", "comps"], "default": 1.0},
                "v": {"type": "unknown", "units": "1", "shape": ["rows"], "default": 0.0}
            },
            "equations": [
                {"lhs": "cnt", "rhs": {"op": "const", "args": [], "value": [2, 3, 1]}},
                {"lhs": "cols", "rhs": {"op": "const", "args": [], "value": [[4, 1, 0], [2, 5, 3], [3, 0, 0]]}},
                {"lhs": "w", "rhs": {"op": "const", "args": [], "value": [[1.5, -2.5, 0.0], [0.125, 7.0, -3.25], [1e-3, 0.0, 0.0]]}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["n", "p"],
                         "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "n", "p"]}], "wrt": "t"},
                         "ranges": {"n": {"from": "nodes"}, "p": {"from": "comps"}}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["n", "p"],
                         "ranges": {"n": {"from": "nodes"}, "p": {"from": "comps"}},
                         "expr": {"op": "*", "args": [-0.25, {"op": "index", "args": ["u", "n", "p"]}]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                         "expr": {"op": "D", "args": [{"op": "index", "args": ["v", "i"]}], "wrt": "t"},
                         "ranges": {"i": {"from": "rows"}}},
                 "rhs": {"op": "faq", "args": [], "semiring": "sum_product", "output_idx": ["i"],
                         "ranges": {"i": {"from": "rows"}, "k": {"from": "nz", "of": ["i"]}},
                         "expr": {"op": "*", "args": [
                             {"op": "index", "args": ["w", "i", "k"]},
                             {"op": "index", "args": ["u", {"op": "index", "args": ["cols", "i", "k"]}, 2]}]}}}
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    assert_eq!(opcount(&prog, "SegReduce"), 1);
    assert_eq!(prog.tables.seg_tables[0].rows, vec![0, 2, 5, 6]);
    // The gather of `u` sees one ghost: row 2's member 5 lies past node 4.
    // A column-major program stores `u`'s box axis-reversed (`layout`).
    let u_box: [usize; 2] = if prog.col_major { [2, 4] } else { [4, 2] };
    let ghosts: usize = prog
        .tables
        .gather_tables
        .iter()
        .filter(|t| t.src_shape[..] == u_box)
        .map(|t| t.pos.iter().filter(|&&p| p == GATHER_GHOST).count())
        .sum();
    assert_eq!(ghosts, 1);
}

// ---------------------------------------------------------------------------
// Build-time data and laziness inside a tuple-list body.
// ---------------------------------------------------------------------------

use super::test_support::{agrees_or_refuses, idx, konst};
use std::collections::HashMap;

/// A ragged contraction `v' = Σ_{k ∈ nz(i)} body` over three rows whose
/// member counts are the observed `cnt`, with a parameter `p` (default 1)
/// and an optional filter.
fn ragged_doc(cnt: Value, body: Value, filter: Option<Value>) -> Value {
    let mut rhs = json!({"op": "faq", "args": [], "semiring": "sum_product", "output_idx": ["i"],
        "ranges": {"i": {"from": "rows"}, "k": {"from": "nz", "of": ["i"]}},
        "expr": body});
    if let Some(f) = filter {
        rhs["filter"] = f;
    }
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "ragged_review", "authors": ["tape tests"]},
        "index_sets": {
            "rows": {"kind": "interval", "size": 3},
            "maxnz": {"kind": "interval", "size": 3},
            "nz": {"kind": "ragged", "of": ["rows"], "offsets": "cnt", "values": "cols"}
        },
        "models": {"M": {
            "variables": {
                "p": {"type": "parameter", "units": "1", "default": 1.0},
                "cnt": {"type": "unknown", "units": "1", "shape": ["rows"]},
                "cols": {"type": "unknown", "units": "1", "shape": ["rows", "maxnz"]},
                "w": {"type": "unknown", "units": "1", "shape": ["rows", "maxnz"]},
                "v": {"type": "unknown", "units": "1", "shape": ["rows"], "default": 1.0}
            },
            "equations": [
                {"lhs": "cnt", "rhs": cnt},
                {"lhs": "cols", "rhs": {"op": "const", "args": [], "value": [[1, 2, 0], [3, 1, 2], [2, 0, 0]]}},
                {"lhs": "w", "rhs": {"op": "const", "args": [], "value": [[1.5, -2.5, 0.0], [0.125, 7.0, -3.25], [1e-3, 0.0, 0.0]]}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                         "expr": {"op": "D", "args": [{"op": "index", "args": ["v", "i"]}], "wrt": "t"},
                         "ranges": {"i": {"from": "rows"}}},
                 "rhs": rhs}
            ]
        }}
    })
}

fn p_positive() -> Value {
    json!({"op": ">", "args": ["p", 0]})
}

/// `p = 1` (the default, the true branch) and `p = -1` (the false branch).
fn both_branches() -> Vec<HashMap<String, f64>> {
    vec![HashMap::new(), HashMap::from([("p".to_string(), -1.0)])]
}

fn wv() -> Value {
    json!({"op": "*", "args": [idx(json!("w"), &[json!("i"), json!("k")]), idx(json!("v"), &[json!("i")])]})
}

fn states() -> Vec<Vec<f64>> {
    vec![vec![0.5, -1.25, 2.0], vec![-0.5, -1.0, -2.0]]
}

/// A runtime-conditioned `ifelse` joins two values in one slot; the build
/// knows neither which branch runs nor, so, the join's value. Ragged
/// offsets chosen by a parameter are therefore not build-time data (the
/// tape refuses rather than reading one branch's), while two branches that
/// agree exactly still are.
#[test]
fn a_branch_join_is_build_time_data_only_when_its_branches_agree() {
    let cnt = json!({"op": "ifelse", "args": [p_positive(), konst(json!([2, 3, 1])), konst(json!([1, 1, 1]))]});
    let compiled = super::test_support::compile(ragged_doc(cnt, wv(), None));
    let refused = agrees_or_refuses(&compiled, &both_branches(), &states());
    assert!(
        refused
            .iter()
            .any(|(_, r)| r.contains("ragged offsets factor `M.cnt`")),
        "{refused:?}"
    );

    let cnt = json!({"op": "ifelse", "args": [p_positive(), konst(json!([2, 3, 1])), konst(json!([2, 3, 1]))]});
    let compiled = super::test_support::compile(ragged_doc(cnt, wv(), None));
    super::test_support::ab(&compiled, &both_branches());
}

/// The same for a gather subscript inside the body: `v[ifelse(p > 0, i, k)]`
/// is not build-time data over the list.
#[test]
fn a_branch_join_subscript_is_not_build_time_data() {
    let body = json!({"op": "*", "args": [
        idx(json!("w"), &[json!("i"), json!("k")]),
        idx(json!("v"), &[json!({"op": "ifelse", "args": [p_positive(), "i", "k"]})])]});
    let compiled = super::test_support::compile(ragged_doc(konst(json!([2, 3, 1])), body, None));
    let refused = agrees_or_refuses(&compiled, &both_branches(), &states());
    assert!(
        refused
            .iter()
            .any(|(_, r)| r.contains("not build-time data over the list")),
        "{refused:?}"
    );
}

/// A loop symbol first read inside one branch of a runtime `ifelse` and then
/// in the other: its column is defined whichever branch runs.
#[test]
fn a_loop_symbol_first_read_in_a_branch_is_defined_on_both_paths() {
    let body = json!({"op": "*", "args": [
        {"op": "ifelse", "args": [p_positive(), "k", {"op": "*", "args": [2, "k"]}]},
        wv()]});
    let compiled = super::test_support::compile(ragged_doc(konst(json!([2, 3, 1])), body, None));
    super::test_support::ab(&compiled, &both_branches());
}

/// A fault site in a filtered body is reached only at the tuples the filter
/// keeps: with no earlier fault to settle it the tape refuses, rather than
/// raising the fault where the oracle (every tuple excluded) raises none. The
/// fault is `index(p, 1)` on the scalar parameter, inside the base of a
/// gather.
#[test]
fn a_fault_in_a_filtered_tuple_body_is_not_certain() {
    let base =
        json!({"op": "+", "args": [konst(json!([1.0, 2.0, 3.0])), idx(json!("p"), &[json!(1)])]});
    let body =
        json!({"op": "*", "args": [idx(base, &[json!("k")]), idx(json!("v"), &[json!("k")])]});
    let filter = json!({"op": ">", "args": [idx(json!("v"), &[json!("k")]), 0]});
    let compiled =
        super::test_support::compile(ragged_doc(konst(json!([2, 3, 1])), body, Some(filter)));
    let refused = agrees_or_refuses(&compiled, &both_branches(), &states());
    assert!(
        refused
            .iter()
            .any(|(_, r)| r.starts_with("fault: `E_TREEWALK_INDEX_ON_SCALAR`")),
        "{refused:?}"
    );
}

/// A gather from a const array with an EMPTY axis under a boundary policy:
/// no index can be wrapped or clamped into it, so, as `index_into` does, the
/// build treats it as out of range whatever the policy (and refuses) rather
/// than dividing by the empty extent.
#[test]
fn a_tuple_gather_from_an_empty_const_axis_is_refused_under_any_policy() {
    use crate::simulate_array::ConstArrayScope;
    use crate::value_invention::BoundaryKind;
    for kind in [BoundaryKind::Periodic, BoundaryKind::Clamp] {
        let body = json!({"op": "*", "args": [idx(json!("C"), &[json!("k")]), idx(json!("v"), &[json!("i")])]});
        let mut doc = ragged_doc(konst(json!([2, 3, 1])), body, None);
        doc["index_sets"]["none"] = json!({"kind": "interval", "size": 0});
        doc["models"]["M"]["variables"]["C"] =
            json!({"type": "unknown", "units": "1", "shape": ["none"]});
        doc["models"]["M"]["equations"]
            .as_array_mut()
            .unwrap()
            .push(json!({"lhs": "C", "rhs": konst(json!([]))}));
        let mut compiled = super::test_support::compile(doc);
        let scope: ConstArrayScope = (*compiled.const_scope).clone();
        compiled.const_scope = std::sync::Arc::new(scope.with_boundary("M.C", vec![kind]));
        let refused = agrees_or_refuses(&compiled, &both_branches(), &states());
        assert!(!refused.is_empty(), "{kind:?}");
    }
}

#[test]
fn a_fixed_tuple_subscript_obeys_the_const_boundary_policy() {
    use crate::value_invention::BoundaryKind;
    let body = json!({"op": "*", "args": [
        idx(json!("C"), &[json!(2.5)]), idx(json!("v"), &[json!("k")])]
    });
    let mut doc = ragged_doc(konst(json!([2, 3, 1])), body, None);
    doc["index_sets"]["two"] = json!({"kind": "interval", "size": 2});
    doc["models"]["M"]["variables"]["C"] =
        json!({"type": "unknown", "units": "1", "shape": ["two"]});
    doc["models"]["M"]["equations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"lhs": "C", "rhs": konst(json!([0.25, 2.0]))}));
    for kind in [BoundaryKind::Periodic, BoundaryKind::Clamp] {
        let mut compiled = super::test_support::compile(doc.clone());
        let scope = (*compiled.const_scope)
            .clone()
            .with_boundary("M.C", vec![kind]);
        compiled.const_scope = std::sync::Arc::new(scope);
        super::test_support::ab(&compiled, &both_branches());
    }
}

// ---------------------------------------------------------------------------
// The tuple-list budget: a CONST contraction is folded a chunk at a time.
// ---------------------------------------------------------------------------

/// F58's star join (EarthSciML/EarthSciAST#418), scaled down: `total[o, f]`
/// sums `val[a] * w[f]` over the `n_big / n_key` fact rows sharing output row
/// `o`'s key, for every value of a free axis `f` the join does not gate. The
/// tuple list is `n_out * n_free * n_big / n_key` long. The values span
/// magnitudes, so a fold in another order would show in the low bits, and a
/// state reads the result so that the interpreter is the reference.
fn star_join_doc(
    n_big: usize,
    n_key: usize,
    n_out: usize,
    n_free: usize,
    reads_state: bool,
) -> Value {
    let key: Vec<f64> = (0..n_big).map(|a| (a % n_key + 1) as f64).collect();
    let val: Vec<f64> = (0..n_big)
        .map(|a| (1.0 + 0.37 * a as f64) * 10f64.powi((a % 7) as i32 - 3))
        .collect();
    let okey: Vec<f64> = (0..n_out).map(|o| (o % n_key + 1) as f64).collect();
    let w: Vec<f64> = (0..n_free).map(|f| 0.5 + f as f64 / 3.0).collect();
    let of = json!({"o": {"from": "outs"}, "f": {"from": "frees"}});
    let factor = if reads_state {
        idx(json!("y"), &[json!("o"), json!("f")])
    } else {
        idx(json!("w"), &[json!("f")])
    };
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "star_join_budget", "authors": ["tape tests"]},
        "index_sets": {
            "bigs": {"kind": "interval", "size": n_big},
            "outs": {"kind": "interval", "size": n_out},
            "frees": {"kind": "interval", "size": n_free}
        },
        "models": {"M": {
            "variables": {
                "key": {"type": "unknown", "units": "1", "shape": ["bigs"]},
                "val": {"type": "unknown", "units": "1", "shape": ["bigs"]},
                "okey": {"type": "unknown", "units": "1", "shape": ["outs"]},
                "w": {"type": "unknown", "units": "1", "shape": ["frees"]},
                "total": {"type": "unknown", "units": "1", "shape": ["outs", "frees"]},
                "y": {"type": "unknown", "units": "1", "shape": ["outs", "frees"], "default": 1.0}
            },
            "equations": [
                {"lhs": "key", "rhs": konst(json!(key))},
                {"lhs": "val", "rhs": konst(json!(val))},
                {"lhs": "okey", "rhs": konst(json!(okey))},
                {"lhs": "w", "rhs": konst(json!(w))},
                {"lhs": "total", "rhs": {"op": "faq", "args": [], "semiring": "sum_product",
                    "output_idx": ["o", "f"],
                    "ranges": {"o": {"from": "outs"}, "f": {"from": "frees"}, "a": {"from": "bigs"}},
                    "join": [{"on": [["okey", "key"]]}],
                    "expr": {"op": "*", "args": [idx(json!("val"), &[json!("a")]), factor]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["o", "f"], "ranges": of,
                         "expr": {"op": "D", "args": [idx(json!("y"), &[json!("o"), json!("f")])], "wrt": "t"}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["o", "f"], "ranges": of,
                         "expr": {"op": "-", "args": [
                             idx(json!("total"), &[json!("o"), json!("f")]),
                             idx(json!("y"), &[json!("o"), json!("f")])]}}}
            ]
        }}
    })
}

/// Every element the program holds that grows with a tuple list: its
/// constant payloads, its gather position tables, its segment tables and its
/// slab.
fn materialized_elems(prog: &TapeProgram) -> usize {
    prog.tables
        .const_data
        .iter()
        .map(|c| c.values.len())
        .sum::<usize>()
        + prog
            .tables
            .gather_tables
            .iter()
            .map(|g| g.pos.len())
            .sum::<usize>()
        + prog
            .tables
            .seg_tables
            .iter()
            .map(|s| s.rows.len())
            .sum::<usize>()
        + prog.slab.total_elems
}

/// The terms of the program's first list: those of a run of lanes that adds
/// the same terms are listed once.
fn listed_terms(prog: &TapeProgram) -> usize {
    let list = &prog.tables.seg_tables[0];
    list.rows.last().map_or(0, |&n| n as usize) * list.lanes as usize
}

/// Over the tuple-list budget, a CONST join contraction is folded at build
/// time a chunk at a time and the program holds only its answer: what the
/// program materializes no longer grows with the candidate pairs the join
/// matches (it did, by ~115 bytes a tuple, which took F58's control from 34
/// to 445 bytes a pair), and the answer is bit-identical to the
/// interpreter's under both arms (`ab_check`).
#[test]
fn a_join_over_the_tuple_list_budget_folds_and_stops_growing_with_its_pairs() {
    use super::lower::set_tuple_list_budget;
    let (n_big, n_out, n_free) = (2400usize, 24usize, 3usize);
    let mut folded = Vec::new();
    let mut whole = Vec::new();
    // Ten times the pairs between the two sizes, the same declared arrays.
    for n_key in [24usize, 3] {
        let tuples = n_out * n_free * (n_big / n_key);
        let prev = set_tuple_list_budget(usize::MAX);
        let prog = ab_check(star_join_doc(n_big, n_key, n_out, n_free, false), -2.0, 2.0);
        set_tuple_list_budget(prev);
        assert_eq!(
            opcount(&prog, "SegReduce"),
            1,
            "n_key = {n_key}: under budget"
        );
        assert_eq!(listed_terms(&prog), tuples);
        whole.push(materialized_elems(&prog));

        // A budget of two cells' runs (chunks that split the free axis
        // inside one output row), and one of a third of a cell's run (each
        // cell folded in windows, carrying its accumulator).
        let mut sizes = Vec::new();
        for b in [2 * n_big / n_key, n_big / n_key / 3] {
            let prev = set_tuple_list_budget(b);
            let prog = ab_check(star_join_doc(n_big, n_key, n_out, n_free, false), -2.0, 2.0);
            set_tuple_list_budget(prev);
            assert_eq!(
                opcount(&prog, "SegReduce"),
                0,
                "n_key = {n_key}, budget {b}"
            );
            assert!(prog.tables.gather_tables.is_empty() && prog.tables.seg_tables.is_empty());
            sizes.push(materialized_elems(&prog));
        }
        assert_eq!(sizes[0], sizes[1]);
        folded.push(sizes[0]);
    }
    assert!(
        whole[1] > 5 * whole[0],
        "the control: a whole list grows with its pairs {whole:?}"
    );
    assert_eq!(folded[0], folded[1], "a folded join grew with its pairs");
    assert!(folded[1] * 10 < whole[1], "{folded:?} vs {whole:?}");
}

/// A contraction that reads a STATE is not build-time data: over the budget it
/// keeps the whole tuple list rather than being folded, and still agrees.
#[test]
fn a_join_reading_a_state_is_not_folded_over_the_budget() {
    use super::lower::set_tuple_list_budget;
    let prev = set_tuple_list_budget(8);
    let prog = ab_check(star_join_doc(240, 3, 6, 2, true), -2.0, 2.0);
    set_tuple_list_budget(prev);
    assert_eq!(opcount(&prog, "SegReduce"), 1);
}

/// The budget is the PROGRAM's, not a list's: two joins that each fit it
/// alone but not together keep the first list and fold the second. A list's
/// arrays live as long as the program, so a per-list cap would let a hundred
/// lists cost a hundred times it.
#[test]
fn the_tuple_list_budget_is_shared_by_every_list_in_a_program() {
    use super::lower::set_tuple_list_budget;
    let (n_big, n_key, n_out, n_free) = (600usize, 6usize, 12usize, 2usize);
    let tuples = n_out * n_free * (n_big / n_key);
    let mut doc = star_join_doc(n_big, n_key, n_out, n_free, false);
    let model = &mut doc["models"]["M"];
    model["variables"]["total2"] = model["variables"]["total"].clone();
    model["variables"]["z"] = model["variables"]["y"].clone();
    let eqs = model["equations"].as_array_mut().unwrap();
    let mut second = eqs[4].clone();
    second["lhs"] = json!("total2");
    second["rhs"]["expr"]["args"][0] = idx(json!("key"), &[json!("a")]);
    let mut ode = eqs[5].clone();
    ode["lhs"]["expr"]["args"][0]["args"][0] = json!("z");
    ode["rhs"]["expr"]["args"][0]["args"][0] = json!("total2");
    ode["rhs"]["expr"]["args"][1]["args"][0] = json!("z");
    eqs.push(second);
    eqs.push(ode);
    for (budget, lists) in [(2 * tuples, 2), (tuples, 1)] {
        let prev = set_tuple_list_budget(budget);
        let prog = ab_check(doc.clone(), -2.0, 2.0);
        set_tuple_list_budget(prev);
        assert_eq!(opcount(&prog, "SegReduce"), lists, "budget {budget}");
    }
}

/// Add to a [`star_join_doc`] a rank-0 contraction `name` over the same
/// join, `Σ_{o, a : okey[o] = key[a]} val[a]`, and a scalar state `z`
/// relaxing to it. Its list holds `n_out · n_big / n_key` tuples.
fn with_grand_total(mut doc: Value, name: &str) -> Value {
    let model = &mut doc["models"]["M"];
    model["variables"][name] = json!({"type": "unknown", "units": "1"});
    model["variables"]["z"] = json!({"type": "unknown", "units": "1", "default": 1.0});
    let eqs = model["equations"].as_array_mut().unwrap();
    eqs.push(
        json!({"lhs": name, "rhs": {"op": "faq", "args": [], "semiring": "sum_product",
        "output_idx": [],
        "ranges": {"o": {"from": "outs"}, "a": {"from": "bigs"}},
        "join": [{"on": [["okey", "key"]]}],
        "expr": idx(json!("val"), &[json!("a")])}}),
    );
    eqs.push(json!({"lhs": {"op": "D", "args": ["z"], "wrt": "t"},
        "rhs": {"op": "-", "args": [name, "z"]}}));
    doc
}

/// A rank-0 contraction is one cell, so over the budget its run is folded a
/// window at a time into a literal, bit-identical to the interpreter's,
/// rather than materialized whole.
#[test]
fn a_rank_zero_join_over_the_tuple_list_budget_folds_in_windows() {
    use super::lower::set_tuple_list_budget;
    let (n_big, n_key, n_out, n_free) = (600usize, 6usize, 12usize, 2usize);
    let grand = n_out * (n_big / n_key);
    let doc = with_grand_total(star_join_doc(n_big, n_key, n_out, n_free, false), "grand");
    let prev = set_tuple_list_budget(usize::MAX);
    let prog = ab_check(doc.clone(), -2.0, 2.0);
    set_tuple_list_budget(prev);
    assert_eq!(opcount(&prog, "SegReduce"), 2, "under budget");
    // Two windows, several, and one tuple a window. Under any budget that
    // holds `grand`'s list, `grand` (lowered first, by name) would keep it.
    for budget in [grand - 1, grand / 7, 1] {
        let prev = set_tuple_list_budget(budget);
        let prog = ab_check(doc.clone(), -2.0, 2.0);
        set_tuple_list_budget(prev);
        assert_eq!(opcount(&prog, "SegReduce"), 0, "budget {budget}");
        assert!(prog.tables.seg_tables.is_empty(), "budget {budget}");
    }
}

/// The shape of a hot-soak fold (moves.esm's `tvh_hotMinutes`): output
/// `[g, v, h]`, contracted `[i, s]` under a join of trips `i` to days `v`,
/// and a body that gathers a large input `big[g, i, s]` at every tuple and
/// keeps it only where a slot's hour matches the output hour. A chunk's tape
/// binds every input by reference ([`TapeBuilder::defer_consts`]) and
/// resolves each gather at build, so this also covers what still has to run:
/// the comparisons, the `ifelse`, and a loop symbol read as a value (`s`).
fn hot_soak_doc(n_g: usize, n_v: usize, n_i: usize, n_s: usize, n_h: usize) -> Value {
    let day: Vec<f64> = (0..n_i).map(|i| (i % n_v + 1) as f64).collect();
    let vday: Vec<f64> = (0..n_v).map(|v| (v + 1) as f64).collect();
    let hour: Vec<Vec<f64>> = (0..n_i)
        .map(|i| {
            (0..n_s)
                .map(|s| ((i * 7 + s * 3) % n_h + 1) as f64)
                .collect()
        })
        .collect();
    let hod: Vec<f64> = (0..n_h).map(|h| (h + 1) as f64).collect();
    let big: Vec<Vec<Vec<f64>>> = (0..n_g)
        .map(|g| {
            (0..n_i)
                .map(|i| {
                    (0..n_s)
                        .map(|s| {
                            let k = (g * n_i + i) * n_s + s;
                            // Some zeros (the `> 0` filter), and magnitudes
                            // that show a reordered fold in the low bits.
                            if k.is_multiple_of(5) {
                                0.0
                            } else {
                                (1.0 + 0.37 * k as f64) * 10f64.powi((k % 7) as i32 - 3)
                            }
                        })
                        .collect()
                })
                .collect()
        })
        .collect();
    let out = json!({"g": {"from": "gs"}, "v": {"from": "vs"}, "h": {"from": "hs"}});
    let gvh = [json!("g"), json!("v"), json!("h")];
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "hot_soak_fold", "authors": ["tape tests"]},
        "index_sets": {
            "gs": {"kind": "interval", "size": n_g},
            "vs": {"kind": "interval", "size": n_v},
            "is": {"kind": "interval", "size": n_i},
            "ss": {"kind": "interval", "size": n_s},
            "hs": {"kind": "interval", "size": n_h}
        },
        "models": {"M": {
            "variables": {
                "day": {"type": "unknown", "units": "1", "shape": ["is"]},
                "vday": {"type": "unknown", "units": "1", "shape": ["vs"]},
                "hour": {"type": "unknown", "units": "1", "shape": ["is", "ss"]},
                "hod": {"type": "unknown", "units": "1", "shape": ["hs"]},
                "big": {"type": "unknown", "units": "1", "shape": ["gs", "is", "ss"]},
                "total": {"type": "unknown", "units": "1", "shape": ["gs", "vs", "hs"]},
                "y": {"type": "unknown", "units": "1", "shape": ["gs", "vs", "hs"], "default": 1.0}
            },
            "equations": [
                {"lhs": "day", "rhs": konst(json!(day))},
                {"lhs": "vday", "rhs": konst(json!(vday))},
                {"lhs": "hour", "rhs": konst(json!(hour))},
                {"lhs": "hod", "rhs": konst(json!(hod))},
                {"lhs": "big", "rhs": konst(json!(big))},
                {"lhs": "total", "rhs": {"op": "faq", "args": [], "semiring": "sum_product",
                    "output_idx": ["g", "v", "h"],
                    "ranges": {"g": {"from": "gs"}, "v": {"from": "vs"}, "h": {"from": "hs"},
                               "i": {"from": "is"}, "s": {"from": "ss"}},
                    "join": [{"on": [["day", "vday"]]}],
                    "expr": {"op": "ifelse", "args": [
                        {"op": "and", "args": [
                            {"op": "==", "args": [
                                idx(json!("hour"), &[json!("i"), json!("s")]),
                                idx(json!("hod"), &[json!("h")])]},
                            {"op": ">", "args": [
                                idx(json!("big"), &[json!("g"), json!("i"), json!("s")]), 0.0]}]},
                        {"op": "*", "args": [
                            idx(json!("big"), &[json!("g"), json!("i"), json!("s")]),
                            {"op": "+", "args": ["s", 0.25]}]},
                        0.0]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["g", "v", "h"], "ranges": out,
                         "expr": {"op": "D", "args": [idx(json!("y"), &gvh)], "wrt": "t"}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["g", "v", "h"], "ranges": out,
                         "expr": {"op": "-", "args": [
                             idx(json!("total"), &gvh), idx(json!("y"), &gvh)]}}}
            ]
        }}
    })
}

/// The folded payload of the one CONST contraction a [`hot_soak_doc`]
/// program holds: the largest `ConstArray` payload over its output box.
fn folded_payload(prog: &TapeProgram, n_cells: usize) -> Vec<u64> {
    let mut found: Vec<&ConstArrayData> = prog
        .tables
        .const_data
        .iter()
        .filter(|c| c.values.len() == n_cells)
        .collect();
    assert_eq!(found.len(), 1, "one folded payload over the output box");
    found.remove(0).values.iter().map(|x| x.to_bits()).collect()
}

/// A fold whose chunk tapes share their inputs answers bit for bit what the
/// whole tuple list does, however many chunks (and windows of one cell's run)
/// it is split into: the interpreter is the reference for every budget
/// (`ab_check`), and the folded payloads are identical across budgets.
#[test]
fn a_fold_over_many_chunks_sharing_its_inputs_is_bit_identical() {
    use super::lower::{set_tuple_list_budget, take_chunk_inputs_held};
    let (n_g, n_v, n_i, n_s, n_h) = (3usize, 4usize, 40usize, 5usize, 6usize);
    let doc = hot_soak_doc(n_g, n_v, n_i, n_s, n_h);
    let tuples = n_g * n_h * n_i * n_s; // every trip joins exactly one day
    let prev = set_tuple_list_budget(usize::MAX);
    let prog = ab_check(doc.clone(), -2.0, 2.0);
    set_tuple_list_budget(prev);
    assert_eq!(
        opcount(&prog, "SegReduce"),
        1,
        "under budget, the whole list"
    );
    assert_eq!(listed_terms(&prog), tuples);
    let run = n_i / n_v * n_s; // one output cell's tuples
    let mut payloads = Vec::new();
    take_chunk_inputs_held();
    // Many chunks of several cells, chunks of one cell, and windows of a
    // cell's run down to one tuple a window.
    for budget in [tuples - 1, 7 * run, run, run - 1, 3, 1] {
        let prev = set_tuple_list_budget(budget);
        let prog = ab_check(doc.clone(), -2.0, 2.0);
        set_tuple_list_budget(prev);
        assert_eq!(opcount(&prog, "SegReduce"), 0, "budget {budget}: folded");
        assert!(prog.tables.gather_tables.is_empty(), "budget {budget}");
        payloads.push(folded_payload(&prog, n_g * n_v * n_h));
        // No chunk's program holds the large input: each gather of it is
        // resolved at build, and only the gathered values are stored.
        let held = take_chunk_inputs_held();
        assert!(
            !held.is_empty(),
            "budget {budget}: chunk programs were built"
        );
        assert!(
            held.iter().all(|h| !h.iter().any(|n| n == "M.big")),
            "budget {budget}: a chunk program holds `big`: {held:?}"
        );
    }
    assert!(payloads.iter().all(|p| *p == payloads[0]));
    assert!(payloads[0].iter().any(|&b| f64::from_bits(b) != 0.0));
}

/// The fold walks the tuples ONCE, chunking them as the walk produces them:
/// one `visit_tuples` per build at every budget, every admitted tuple folded in exactly one chunk,
/// no chunk over the budget, chunks of whole cells as full as the budget
/// allows, and a cell whose run alone is over it in windows of the budget.
/// The payload is bit-identical across budgets and to the interpreter
/// (`a_fold_over_many_chunks_sharing_its_inputs_is_bit_identical`).
#[test]
fn a_folded_contraction_is_walked_once_in_chunks_within_the_budget() {
    use super::lower::{set_tuple_list_budget, take_tuple_walks};
    let (n_g, n_v, n_i, n_s, n_h) = (3usize, 4usize, 40usize, 5usize, 6usize);
    let compiled = super::test_support::compile(hot_soak_doc(n_g, n_v, n_i, n_s, n_h));
    let cells = n_g * n_v * n_h;
    let run = n_i / n_v * n_s; // every output cell's run
    let tuples = cells * run;
    let windows = |w: usize| -> Vec<usize> {
        let mut one = vec![w; run / w];
        if run % w != 0 {
            one.push(run % w);
        }
        one.repeat(cells)
    };
    let mut seven = vec![7 * run; cells / 7];
    seven.push(cells % 7 * run);
    let cases: Vec<(usize, Vec<usize>)> = vec![
        (usize::MAX, vec![]),
        (tuples, vec![]),
        (tuples - 1, vec![tuples - run, run]),
        (7 * run, seven),
        (run, vec![run; cells]),
        (run - 1, windows(run - 1)),
        (3, windows(3)),
        (1, vec![1; tuples]),
    ];
    take_tuple_walks();
    for (budget, want) in cases {
        let prev = set_tuple_list_budget(budget);
        let (prog, _) = compiled.build_tape_opts(&std::collections::HashSet::new(), None);
        let (walks, chunks, empty) = take_tuple_walks();
        set_tuple_list_budget(prev);
        let prog = prog.unwrap_or_else(|_| panic!("budget {budget}: the tape builds"));
        assert_eq!(walks, 1, "budget {budget}: one walk");
        assert_eq!(empty, 0, "budget {budget}: no empty cell folded");
        assert_eq!(
            opcount(&prog, "SegReduce"),
            usize::from(want.is_empty()),
            "budget {budget}"
        );
        assert!(chunks.iter().all(|&n| n <= budget), "budget {budget}");
        assert_eq!(chunks, want, "budget {budget}");
    }
}

/// A [`star_join_doc`] whose output rows `o` with `o % 3 == 1` carry key 99,
/// which no fact row has: every cell of those rows has an empty run. The
/// cells whose rows match are `(n_out - n_out / 3) * n_free` (for `n_out` a
/// multiple of 3), each with a run of `n_big / n_key`.
fn with_unmatched_outputs(mut doc: Value, n_out: usize, n_key: usize) -> Value {
    let okey: Vec<f64> = (0..n_out)
        .map(|o| {
            if o % 3 == 1 {
                99.0
            } else {
                (o % n_key + 1) as f64
            }
        })
        .collect();
    let eqs = doc["models"]["M"]["equations"].as_array_mut().unwrap();
    assert_eq!(eqs[2]["lhs"], json!("okey"));
    eqs[2]["rhs"] = konst(json!(okey));
    doc
}

/// Build `doc` once at `budget` and return its program with what that one
/// build's tuple walks recorded: `(walks, chunk lengths, empty cells folded)`.
fn build_recording(doc: &Value, budget: usize) -> (TapeProgram, (usize, Vec<usize>, usize)) {
    use super::lower::{set_tuple_list_budget, take_tuple_walks};
    let compiled = super::test_support::compile(doc.clone());
    take_tuple_walks();
    let prev = set_tuple_list_budget(budget);
    let (prog, _) = compiled.build_tape_opts(&std::collections::HashSet::new(), None);
    let walked = take_tuple_walks();
    set_tuple_list_budget(prev);
    let prog = prog.unwrap_or_else(|_| panic!("budget {budget}: the tape builds"));
    (prog, walked)
}

/// Assert that the output rows `o % 3 == 1` of the one folded payload over
/// `[outs, frees]` keep the sum's identity, `+0.0`, and that the others do
/// not. The payload is held in either axis order.
fn assert_unmatched_rows_keep_the_identity(
    prog: &TapeProgram,
    n_out: usize,
    n_free: usize,
    budget: usize,
) {
    let found: Vec<&ConstArrayData> = prog
        .tables
        .const_data
        .iter()
        .filter(|c| c.values.len() == n_out * n_free)
        .collect();
    assert_eq!(found.len(), 1, "budget {budget}: one folded payload");
    let outs_fastest = match found[0].shape.as_slice() {
        [o, f] if (*o, *f) == (n_out, n_free) => false,
        [f, o] if (*f, *o) == (n_free, n_out) => true,
        s => panic!("budget {budget}: payload shape {s:?}"),
    };
    for (c, &x) in found[0].values.iter().enumerate() {
        let o = if outs_fastest { c % n_out } else { c / n_free };
        if o % 3 == 1 {
            assert_eq!(
                x.to_bits(),
                0f64.to_bits(),
                "budget {budget}: empty cell {c}"
            );
        } else {
            assert_ne!(x, 0.0, "budget {budget}: cell {c}");
        }
    }
}

/// A fold whose output has cells with no tuple: the empty cells are never
/// folded in a chunk, keep the identity, and the cells around them get their
/// own runs, however the budget breaks the list (chunks of several cells,
/// chunks of one, windows of a cell's run), and wherever the walk switches
/// from listing to folding. The interpreter is the reference (`ab_check`),
/// and the chunks hold every tuple exactly once.
#[test]
fn a_fold_with_empty_output_cells_keeps_them_at_the_identity() {
    use super::lower::set_tuple_list_budget;
    let (n_big, n_key, n_out, n_free) = (600usize, 6usize, 12usize, 2usize);
    let doc = with_unmatched_outputs(
        star_join_doc(n_big, n_key, n_out, n_free, false),
        n_out,
        n_key,
    );
    let run = n_big / n_key;
    let tuples = (n_out - n_out / 3) * n_free * run;
    let (prog, (_, chunks, _)) = build_recording(&doc, usize::MAX);
    assert_eq!(opcount(&prog, "SegReduce"), 1, "under budget");
    assert!(chunks.is_empty());
    assert_eq!(listed_terms(&prog), tuples);
    for budget in [5 * run + 7, 2 * run, run + 1, run, run - 1, 7, 1] {
        let prev = set_tuple_list_budget(budget);
        ab_check(doc.clone(), -2.0, 2.0);
        set_tuple_list_budget(prev);
        let (prog, (walks, chunks, empty)) = build_recording(&doc, budget);
        assert_eq!(walks, 1, "budget {budget}: one walk");
        assert_eq!(opcount(&prog, "SegReduce"), 0, "budget {budget}: folded");
        assert_eq!(empty, 0, "budget {budget}: an empty cell was folded");
        assert!(
            chunks.iter().all(|&n| 0 < n && n <= budget),
            "budget {budget}: {chunks:?}"
        );
        assert_eq!(chunks.iter().sum::<usize>(), tuples, "budget {budget}");
        assert_unmatched_rows_keep_the_identity(&prog, n_out, n_free, budget);
    }
}

/// The program's budget, shared by two lists, can leave the second only part
/// of it: the second list is listed into that room, then switches to folding
/// mid-walk, after empty cells (rows `o % 3 == 1` match nothing) and partway
/// through a cell's run. What it listed carries into the fold: every tuple is
/// folded once, no empty cell is, and the answer is the interpreter's.
#[test]
fn a_list_given_part_of_the_shared_budget_switches_to_folding_mid_walk() {
    use super::lower::set_tuple_list_budget;
    let (n_big, n_key, n_out, n_free) = (600usize, 6usize, 12usize, 2usize);
    let mut doc = with_unmatched_outputs(
        star_join_doc(n_big, n_key, n_out, n_free, false),
        n_out,
        n_key,
    );
    let tuples = (n_out - n_out / 3) * n_free * (n_big / n_key);
    let model = &mut doc["models"]["M"];
    model["variables"]["total2"] = model["variables"]["total"].clone();
    model["variables"]["z"] = model["variables"]["y"].clone();
    let eqs = model["equations"].as_array_mut().unwrap();
    let mut second = eqs[4].clone();
    second["lhs"] = json!("total2");
    second["rhs"]["expr"]["args"][0] = idx(json!("key"), &[json!("a")]);
    let mut ode = eqs[5].clone();
    ode["lhs"]["expr"]["args"][0]["args"][0] = json!("z");
    ode["rhs"]["expr"]["args"][0]["args"][0] = json!("total2");
    ode["rhs"]["expr"]["args"][1]["args"][0] = json!("z");
    eqs.push(second);
    eqs.push(ode);
    // `total` (lowered first, by name) keeps its list; `total2` has the
    // rest: one tuple, half a cell's run, a cell's run and a few tuples of
    // the next, and all but one tuple.
    for room in [1, 50, 103, tuples - 1] {
        let budget = tuples + room;
        let prev = set_tuple_list_budget(budget);
        ab_check(doc.clone(), -2.0, 2.0);
        set_tuple_list_budget(prev);
        let (prog, (walks, chunks, empty)) = build_recording(&doc, budget);
        assert_eq!(walks, 2, "budget {budget}");
        assert_eq!(
            opcount(&prog, "SegReduce"),
            1,
            "budget {budget}: one list kept"
        );
        assert_eq!(empty, 0, "budget {budget}: an empty cell was folded");
        assert_eq!(
            chunks,
            vec![tuples],
            "budget {budget}: one chunk, every tuple"
        );
        assert_unmatched_rows_keep_the_identity(&prog, n_out, n_free, budget);
    }
}

/// The tape PRICES an `on` gate before building it, as the interpreter's
/// planner does (PR #423): a clause whose key barely discriminates — here a
/// constant, so it matches the whole product — is declined once a selective
/// sibling already drives, and its equality is left to the filter. Building it
/// anyway is how a six-valued key against a 1.4-million-row table came to
/// hold a 1.2-billion-pair index under `native`. Same answer either way
/// (`ab_check`), and the same tuple list, since the declined clause admits
/// every pair. The constant clause names its `syms`, so it is not merged into
/// its sibling's composite key (see the test below) and is priced on its own.
#[test]
fn an_uneconomic_on_gate_is_declined_when_a_sibling_drives() {
    let n = 200usize;
    // `k` matches 20 of the 40 000 pairs; `c` matches all of them.
    let kl: Vec<f64> = (1..=n).map(|i| i as f64).collect();
    let kr: Vec<f64> = (1..=n)
        .map(|i| if i <= 20 { i as f64 } else { (1000 + i) as f64 })
        .collect();
    let ones = vec![1.0f64; n];
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "gate_planner", "authors": ["tape tests"]},
        "index_sets": {"ls": {"kind": "interval", "size": n}, "rs": {"kind": "interval", "size": n}},
        "models": {"M": {
            "variables": {
                "kl": {"type": "unknown", "units": "1", "shape": ["ls"]},
                "kr": {"type": "unknown", "units": "1", "shape": ["rs"]},
                "cl": {"type": "unknown", "units": "1", "shape": ["ls"]},
                "cr": {"type": "unknown", "units": "1", "shape": ["rs"]},
                "v": {"type": "unknown", "units": "1", "shape": ["rs"], "default": 1.0},
                "total": {"type": "unknown", "units": "1", "default": 0.0}
            },
            "equations": [
                {"lhs": "kl", "rhs": konst(json!(kl))},
                {"lhs": "kr", "rhs": konst(json!(kr))},
                {"lhs": "cl", "rhs": konst(json!(ones))},
                {"lhs": "cr", "rhs": konst(json!(ones))},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["j"],
                         "expr": {"op": "D", "args": [idx(json!("v"), &[json!("j")])], "wrt": "t"},
                         "ranges": {"j": {"from": "rs"}}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["j"], "ranges": {"j": {"from": "rs"}},
                         "expr": {"op": "*", "args": [-0.5, idx(json!("v"), &[json!("j")])]}}},
                {"lhs": {"op": "D", "args": ["total"], "wrt": "t"},
                 "rhs": {"op": "faq", "args": [], "output_idx": [], "semiring": "sum_product",
                         "ranges": {"l": {"from": "ls"}, "r": {"from": "rs"}},
                         "join": [{"on": [["cl", "cr"]], "syms": ["l", "r"]}, {"on": [["kl", "kr"]]}],
                         "expr": {"op": "*", "args": [
                             idx(json!("kl"), &[json!("l")]),
                             idx(json!("v"), &[json!("r")])]}}}
            ]
        }}
    });
    let declines = crate::broad_phase::gate_plan_declines;
    // The default floor keeps a gate this small; with no floor it is declined.
    let before = declines();
    let prog = ab_check(doc.clone(), -2.0, 2.0);
    assert_eq!(declines(), before, "under the floor nothing is declined");
    assert_eq!(prog.tables.seg_tables[0].rows, vec![0, 20]);
    let prev = crate::broad_phase::set_gate_plan(4, 0);
    let prog = ab_check(doc.clone(), -2.0, 2.0);
    // One tape build on its own, so no interpreter evaluation is counted.
    let compiled = super::test_support::compile(doc);
    let before = declines();
    let built = compiled.build_tape_opts(&std::collections::HashSet::new(), None);
    let declined = declines() - before;
    crate::broad_phase::set_gate_plan(prev.0, prev.1);
    assert!(built.0.is_ok());
    assert_eq!(declined, 1, "the constant-key gate was built");
    assert_eq!(
        prog.tables.seg_tables[0].rows,
        vec![0, 20],
        "the selective gate still drives"
    );
}

/// Two `on` clauses over the SAME two loop symbols are one composite-key gate
/// (`join::merge_same_pair_gates`): the constant clause cannot be priced and
/// built on its own, so nothing is declined even with no floor, and the
/// composite still drives the same 20 pairs with the same answer.
#[test]
fn two_on_clauses_over_one_symbol_pair_are_one_composite_gate() {
    let n = 200usize;
    // `k` matches 20 of the 40 000 pairs; `c` matches all of them.
    let kl: Vec<f64> = (1..=n).map(|i| i as f64).collect();
    let kr: Vec<f64> = (1..=n)
        .map(|i| if i <= 20 { i as f64 } else { (1000 + i) as f64 })
        .collect();
    let ones = vec![1.0f64; n];
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "gate_planner", "authors": ["tape tests"]},
        "index_sets": {"ls": {"kind": "interval", "size": n}, "rs": {"kind": "interval", "size": n}},
        "models": {"M": {
            "variables": {
                "kl": {"type": "unknown", "units": "1", "shape": ["ls"]},
                "kr": {"type": "unknown", "units": "1", "shape": ["rs"]},
                "cl": {"type": "unknown", "units": "1", "shape": ["ls"]},
                "cr": {"type": "unknown", "units": "1", "shape": ["rs"]},
                "v": {"type": "unknown", "units": "1", "shape": ["rs"], "default": 1.0},
                "total": {"type": "unknown", "units": "1", "default": 0.0}
            },
            "equations": [
                {"lhs": "kl", "rhs": konst(json!(kl))},
                {"lhs": "kr", "rhs": konst(json!(kr))},
                {"lhs": "cl", "rhs": konst(json!(ones))},
                {"lhs": "cr", "rhs": konst(json!(ones))},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["j"],
                         "expr": {"op": "D", "args": [idx(json!("v"), &[json!("j")])], "wrt": "t"},
                         "ranges": {"j": {"from": "rs"}}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["j"], "ranges": {"j": {"from": "rs"}},
                         "expr": {"op": "*", "args": [-0.5, idx(json!("v"), &[json!("j")])]}}},
                {"lhs": {"op": "D", "args": ["total"], "wrt": "t"},
                 "rhs": {"op": "faq", "args": [], "output_idx": [], "semiring": "sum_product",
                         "ranges": {"l": {"from": "ls"}, "r": {"from": "rs"}},
                         "join": [{"on": [["cl", "cr"]]}, {"on": [["kl", "kr"]]}],
                         "expr": {"op": "*", "args": [
                             idx(json!("kl"), &[json!("l")]),
                             idx(json!("v"), &[json!("r")])]}}}
            ]
        }}
    });
    let declines = crate::broad_phase::gate_plan_declines;
    // The default floor keeps a gate this small; with no floor it is declined.
    let before = declines();
    let prog = ab_check(doc.clone(), -2.0, 2.0);
    assert_eq!(declines(), before, "under the floor nothing is declined");
    assert_eq!(prog.tables.seg_tables[0].rows, vec![0, 20]);
    let prev = crate::broad_phase::set_gate_plan(4, 0);
    let prog = ab_check(doc.clone(), -2.0, 2.0);
    // One tape build on its own, so no interpreter evaluation is counted.
    let compiled = super::test_support::compile(doc);
    let before = declines();
    let built = compiled.build_tape_opts(&std::collections::HashSet::new(), None);
    let declined = declines() - before;
    crate::broad_phase::set_gate_plan(prev.0, prev.1);
    assert!(built.0.is_ok());
    assert_eq!(declined, 0, "a merged clause is not priced on its own");
    assert_eq!(
        prog.tables.seg_tables[0].rows,
        vec![0, 20],
        "the composite gate drives"
    );
}

/// A constant-key clause (the two loop symbols' own ids) and a computed
/// column clause over the same pair stay two gates: merged, a composite of a
/// literal key and a column that is not exact integers has no drivable form
/// and the strict tape build refuses it, where each gate alone is driven (the
/// literal on its integers, the column on its float bits). The columns are
/// computed observeds: a declared data column holding these values is refused
/// with `float_join_key` (CONFORMANCE_SPEC §5.5.8).
#[test]
fn a_constant_key_clause_and_a_float_column_clause_stay_separate_gates() {
    let n = 200usize;
    // Non-integer keys: `kl[i] == kr[i]` for the first 20 rows only.
    let kl = json!({"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "ls"}},
                    "expr": {"op": "+", "args": ["i", 0.5]}});
    let kr = json!({"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "rs"}},
                    "expr": {"op": "ifelse", "args": [
                        {"op": "<=", "args": ["i", 20]},
                        {"op": "+", "args": ["i", 0.5]},
                        {"op": "+", "args": ["i", 1000.25]}]}});
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "gate_planner", "authors": ["tape tests"]},
        "index_sets": {"ls": {"kind": "interval", "size": n}, "rs": {"kind": "interval", "size": n}},
        "models": {"M": {
            "variables": {
                "kl": {"type": "unknown", "units": "1", "shape": ["ls"]},
                "kr": {"type": "unknown", "units": "1", "shape": ["rs"]},
                "v": {"type": "unknown", "units": "1", "shape": ["rs"], "default": 1.0},
                "total": {"type": "unknown", "units": "1", "default": 0.0}
            },
            "equations": [
                {"lhs": "kl", "rhs": kl},
                {"lhs": "kr", "rhs": kr},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["j"],
                         "expr": {"op": "D", "args": [idx(json!("v"), &[json!("j")])], "wrt": "t"},
                         "ranges": {"j": {"from": "rs"}}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["j"], "ranges": {"j": {"from": "rs"}},
                         "expr": {"op": "*", "args": [-0.5, idx(json!("v"), &[json!("j")])]}}},
                {"lhs": {"op": "D", "args": ["total"], "wrt": "t"},
                 "rhs": {"op": "faq", "args": [], "output_idx": [], "semiring": "sum_product",
                         "ranges": {"l": {"from": "ls"}, "r": {"from": "rs"}},
                         "join": [{"on": [["ls", "rs"]]}, {"on": [["kl", "kr"]]}],
                         "expr": {"op": "*", "args": [
                             idx(json!("kl"), &[json!("l")]),
                             idx(json!("v"), &[json!("r")])]}}}
            ]
        }}
    });
    // Builds on the tape and agrees with the interpreter bit for bit.
    ab_check(doc, -2.0, 2.0);
}

/// A ragged `+` contraction is seeded from `0` like every other (esm-spec
/// §4.3.1): a row whose terms are all `-0.0` sums to `+0.0`, one term or
/// several, on the tape and in the interpreter.
#[test]
fn an_all_negative_zero_ragged_row_sums_to_positive_zero() {
    let body = json!({"op": "-", "args": [{"op": "*", "args": [0.0, {"op": "exp", "args": [
        idx(json!("v"), &[idx(json!("cols"), &[json!("i"), json!("k")])])]}]}]});
    for cnt in [json!([2, 3, 1]), json!([1, 1, 1])] {
        let doc = ragged_doc(konst(cnt), body.clone(), None);
        let prog = ab_check(doc.clone(), -2.0, 2.0);
        assert_eq!(opcount(&prog, "SegReduce"), 1);
        let compiled = super::test_support::compile(doc);
        for state in states() {
            let (dy, _) = compiled.debug_eval_rhs(&state, 0.0, &HashMap::new());
            assert!(dy.iter().all(|v| v.to_bits() == 0), "{dy:?}");
        }
    }
}

// ---------------------------------------------------------------------------
// A ragged range whose parent is itself contracted (esm-spec §4.3.1).
// ---------------------------------------------------------------------------

/// `v'[d] = Σ_z Σ_{k ∈ nz(z)} w[z, k] · g[cols[z, k]] · v[d]`: the ragged
/// symbol's parent `z` is contracted, not an output index, so `k`'s bound is
/// read under each `z` and `z` runs outer to `k` (although `k` sorts first).
/// `out` adds a free output index, or leaves the node rank-0 into a scalar.
fn contracted_parent_doc(free_output: bool) -> Value {
    let body = json!({"op": "*", "args": [
        {"op": "index", "args": ["w", "z", "k"]},
        {"op": "index", "args": ["g", {"op": "index", "args": ["cols", "z", "k"]}]}]});
    let (lhs, rhs, v_shape) = if free_output {
        (
            json!({"op": "faq", "args": [], "output_idx": ["d"],
                   "expr": {"op": "D", "args": [{"op": "index", "args": ["v", "d"]}], "wrt": "t"},
                   "ranges": {"d": {"from": "dd"}}}),
            json!({"op": "faq", "args": [], "output_idx": ["d"],
                   "ranges": {"d": {"from": "dd"}, "z": {"from": "rows"}, "k": {"from": "nz", "of": ["z"]}},
                   "expr": {"op": "*", "args": [body, {"op": "index", "args": ["v", "d"]}]}}),
            json!(["dd"]),
        )
    } else {
        (
            json!({"op": "D", "args": ["v"], "wrt": "t"}),
            json!({"op": "faq", "args": [], "output_idx": [],
                   "ranges": {"z": {"from": "rows"}, "k": {"from": "nz", "of": ["z"]}},
                   "expr": body}),
            json!([]),
        )
    };
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "ragged_contracted_parent", "authors": ["tape tests"]},
        "index_sets": {
            "rows": {"kind": "interval", "size": 4},
            "maxnz": {"kind": "interval", "size": 3},
            "members": {"kind": "interval", "size": 5},
            "dd": {"kind": "interval", "size": 2},
            "nz": {"kind": "ragged", "of": ["rows"], "offsets": "cnt", "values": "cols"}
        },
        "models": {"M": {
            "variables": {
                "cnt": {"type": "unknown", "units": "1", "shape": ["rows"]},
                "cols": {"type": "unknown", "units": "1", "shape": ["rows", "maxnz"]},
                "w": {"type": "unknown", "units": "1", "shape": ["rows", "maxnz"]},
                "g": {"type": "unknown", "units": "1", "shape": ["members"]},
                "v": {"type": "unknown", "units": "1", "shape": v_shape, "default": 1.0}
            },
            "equations": [
                {"lhs": "cnt", "rhs": konst(json!(CP_CNT))},
                {"lhs": "cols", "rhs": konst(json!(CP_COLS))},
                {"lhs": "w", "rhs": konst(json!(CP_W))},
                {"lhs": "g", "rhs": konst(json!(CP_G))},
                {"lhs": lhs, "rhs": rhs}
            ]
        }}
    })
}

const CP_CNT: [f64; 4] = [2.0, 0.0, 3.0, 1.0];
const CP_COLS: [[f64; 3]; 4] = [
    [4.0, 1.0, 0.0],
    [0.0, 0.0, 0.0],
    [2.0, 5.0, 3.0],
    [3.0, 0.0, 0.0],
];
const CP_W: [[f64; 3]; 4] = [
    [1e16, 1.5, 0.0],
    [0.0, 0.0, 0.0],
    [-1e16, 0.125, 7.0],
    [-3.25, 0.0, 0.0],
];
const CP_G: [f64; 5] = [1.0, 0.5, 3.0, 1.0, 2.0];

/// The naive nest: `z` outer, `k` ascending, one left fold from `+0.0`.
fn contracted_parent_sum() -> f64 {
    let mut acc = 0.0;
    for z in 0..4 {
        for k in 0..CP_CNT[z] as usize {
            acc += CP_W[z][k] * CP_G[CP_COLS[z][k] as usize - 1];
        }
    }
    acc
}

#[test]
fn a_ragged_range_whose_parent_is_contracted_folds_the_parent_outer() {
    let want = contracted_parent_sum();
    // Cancelling magnitudes: any other visit order shows in the bits.
    assert_ne!(want, 0.0);
    for free_output in [false, true] {
        let doc = contracted_parent_doc(free_output);
        let prog = ab_check(doc.clone(), -2.0, 2.0);
        assert_eq!(opcount(&prog, "SegReduce"), 1, "free output: {free_output}");
        let compiled = super::test_support::compile(doc);
        let state: Vec<f64> = if free_output {
            vec![1.0, -2.0]
        } else {
            vec![1.0]
        };
        let (dy, _) = compiled.debug_eval_rhs(&state, 0.0, &HashMap::new());
        let expect: Vec<f64> = state.iter().map(|&v| want * v).collect();
        assert_eq!(dy, expect, "free output: {free_output}");
    }
}
