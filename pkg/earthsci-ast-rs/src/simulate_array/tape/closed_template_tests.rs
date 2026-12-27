//! The phase-3 standard-library templates on the tape: `lib/calendar.esm`,
//! `lib/geometry.esm` and `lib/relational.esm`, expanded inside a `faq` over
//! an index set, lower with no declined rule and write the per-cell oracle's
//! `dy` bit for bit through every executor ([`oracle_ab`]):
//!
//!   * the nine calendar fields per cell;
//!   * the planar and spherical overlap areas of every source x target cell
//!     pair, whose next-vertex subscript `ifelse(k < nv, k + 1, 1)` is known
//!     to stay in range ([`super::lower`]'s `int_range`), so the gathers at it
//!     record no fault;
//!   * the argmin of a per-call distance (its candidates read a state).
//!
//! And the subscript bounds on their own: the cyclic successor and the clamp
//! `min(k + 1, n)` inside an `ifelse` arm of a rank-0 reduction lower and
//! agree with the oracle; a successor that does leave the array
//! (`ifelse(k < n, k + 2, 1)`, `ifelse(k <= n, k + 1, 1)`) still declines.

use super::ir::Instr;
use super::template_fixtures::{argmin_doc, calendar_doc, cells, overlap_doc, relational_doc};
use super::test_support::{
    ab_check_at_times, apply, compare_tape_at, compile, count_where, d_lhs, document, faq, fast_dy,
    idx, ix, library, op, oracle_ab, seeded_state,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// The taped `dy` of `doc` at a few seeded states, as bits.
fn taped_dy(doc: &Value) -> Vec<Vec<u64>> {
    let compiled = compile(doc.clone());
    let n = compiled.state_variable_names().len();
    let p = compiled.debug_resolve_params(&HashMap::new());
    let mut scratch = compiled.debug_new_scratch_taped().expect("taped");
    (0..4u64)
        .map(|seed| {
            let state = seeded_state(n, seed, 0.25, 2.5);
            fast_dy(&compiled, &mut scratch, &state, 0.7, &p)
                .iter()
                .map(|x| x.to_bits())
                .collect()
        })
        .collect()
}

#[test]
fn calendar_templates_match_the_oracle() {
    for t0 in [1.6e9, -2.2e9, 951_782_400.0] {
        oracle_ab(calendar_doc(t0));
    }
}

#[test]
fn overlap_area_templates_lower_and_match_the_oracle() {
    let (planar, _) = oracle_ab(overlap_doc(false));
    assert_unique_build_time_instructions(&planar);
    oracle_ab(overlap_doc(true));
}

#[test]
fn argmin_template_lowers_and_matches_the_oracle() {
    oracle_ab(argmin_doc());
}

/// `s[c] = sum_k ifelse(P[c, k, 1] > 0.5, P[c, sub, 1], 0)` over a const
/// ring stack: the gather at `sub` sits in a lazily evaluated arm of a
/// rank-0 reduction, where a read that may leave the array is refused.
fn successor_doc(sub: Value) -> Value {
    let p = json!([
        [[0, 0], [1, 0], [1, 1], [0, 1]],
        [[1, 0], [2, 0], [2, 1], [1, 1]]
    ]);
    let body = op(
        "ifelse",
        vec![
            op(
                ">",
                vec![ix("P", vec![json!("c"), json!("k"), json!(1)]), json!(0.5)],
            ),
            ix("P", vec![json!("c"), sub, json!(1)]),
            json!(0),
        ],
    );
    let inner = json!({"op": "faq", "args": [], "output_idx": [], "reduce": "+",
                       "ranges": {"k": [1, 4]}, "expr": body});
    let c = json!({"c": [1, 2]});
    document(
        "successor",
        json!({"cells": {"kind": "interval", "size": 2},
               "verts": {"kind": "interval", "size": 4}, "coord": {"kind": "interval", "size": 2}}),
        json!({
            "variables": {
                "P": {"type": "unknown", "shape": ["cells", "verts", "coord"]},
                "s": {"type": "unknown", "shape": ["cells"]},
                "u": {"type": "unknown", "shape": ["cells"], "default": 0.0}
            },
            "equations": [
                {"lhs": "P", "rhs": {"op": "const", "args": [], "value": p}},
                {"lhs": "s", "rhs": faq(&["c"], c.clone(), inner)},
                {"lhs": d_lhs("u", &["c"], c.clone()),
                 "rhs": faq(&["c"], c.clone(), op("-", vec![ix("s", vec![json!("c")]), ix("u", vec![json!("c")])]))}
            ]
        }),
    )
}

/// Whether every rule of `doc` lowers.
fn lowers(doc: &Value) -> bool {
    let compiled = compile(doc.clone());
    compiled.build_tape_opts(&HashSet::new(), None).0.is_ok()
}

#[test]
fn successor_subscripts_bounded_by_their_condition() {
    let k = || json!("k");
    let succ = |cmp: &str, step: i64| {
        op(
            "ifelse",
            vec![
                op(cmp, vec![k(), json!(4)]),
                op("+", vec![k(), json!(step)]),
                json!(1),
            ],
        )
    };
    // In range: the cyclic successor (either comparison spelling) and a clamp.
    for sub in [
        succ("<", 1),
        op(
            "ifelse",
            vec![
                op(">=", vec![k(), json!(4)]),
                json!(1),
                op("+", vec![k(), json!(1)]),
            ],
        ),
        op("min", vec![op("+", vec![k(), json!(1)]), json!(4)]),
    ] {
        oracle_ab(successor_doc(sub));
    }
    // Near misses: each reads past the last vertex at some cell the oracle
    // reaches, so the read may fault and the rule is refused as before.
    for sub in [succ("<", 2), succ("<=", 1), op("+", vec![k(), json!(1)])] {
        assert!(!lowers(&successor_doc(sub.clone())), "{sub}: must decline");
    }
}

/// The scaling family's conservative regrid with its overlap areas written
/// as the planar template, using a prefix of the source cells and selected
/// target cells. `dx` is the bin width.
fn template_regrid(src_n: usize, targets: &[usize], dx: f64) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/conformance/scaling/fixtures/regrid/regrid_N100.esm");
    let mut doc: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("fixture")).expect("parses");
    doc["index_sets"]["src_cells"]["size"] = json!(src_n);
    doc["index_sets"]["tgt_cells"]["size"] = json!(targets.len());
    let m = &mut doc["models"]["Regrid"];
    for eq in m["equations"].as_array_mut().expect("equations") {
        match eq["lhs"].as_str() {
            Some("src_poly") => {
                let rings = eq["rhs"]["value"].as_array_mut().expect("polygon rings");
                assert!(rings.len() >= src_n);
                rings.truncate(src_n);
            }
            Some("tgt_poly") => {
                let rings = eq["rhs"]["value"].as_array_mut().expect("polygon rings");
                *rings = targets.iter().map(|&i| rings[i].clone()).collect();
            }
            Some("A_ij") => {
                eq["rhs"]["expr"] = apply(
                    "overlap_area_planar",
                    json!({"ring_a": "src_poly", "cell_a": "i", "nv_a": 4,
                       "ring_b": "tgt_poly", "cell_b": "j", "nv_b": 4}),
                )
            }
            _ => {}
        }
    }
    m["variables"]["dx"]["default"] = json!(dx);
    m["operators"] = library("geometry.esm");
    doc
}

/// The largest element count any instruction of `prog` writes.
fn widest(prog: &super::ir::TapeProgram) -> usize {
    // The widest box of the program and of every function it calls.
    let own = widest_own(prog);
    prog.funcs
        .iter()
        .map(|f| widest_own(f))
        .fold(own, usize::max)
}

fn widest_own(prog: &super::ir::TapeProgram) -> usize {
    prog.instrs
        .iter()
        .map(|ins| match ins {
            Instr::Fused { spec } => prog.fused[*spec as usize].shape.iter().product::<usize>(),
            _ => ins.out().map_or(0, |o| {
                prog.tables.slots[o as usize]
                    .shape
                    .iter()
                    .product::<usize>()
            }),
        })
        .max()
        .unwrap_or(0)
}

/// A join-gated pointwise `faq` whose gate keeps few cells evaluates its body
/// at the candidate cells only: no instruction spans the source x target box
/// times a vertex loop, and every executor writes the oracle's `dy`. When
/// the gate keeps most cells (one bin holds every cell) the body runs over
/// the whole box, as before, with the same agreement.
#[test]
fn gated_pointwise_faq_compacts_to_its_candidate_cells() {
    // Only the first two source and target cells share a bin. The four
    // admitted pairs have zero, half and full overlaps, and their 64 vertex
    // pairs fit within the 8 × 9 output box.
    let sparse_src = 8;
    let sparse_targets = [0, 1, 20, 21, 22, 23, 24, 25, 26];
    // The RHS has no time input.
    let times = &[0.37];
    let sparse = ab_check_at_times(
        template_regrid(sparse_src, &sparse_targets, 2.0),
        0.5,
        2.0,
        times,
    );
    assert!(
        widest(&sparse) <= sparse_src * sparse_targets.len(),
        "the overlap body ran over a box of {} elements",
        widest(&sparse)
    );
    // The build holds nothing per cell of the source x target box: no mask
    // over it and no table with an entry per cell, in the program or in any
    // function it calls.
    let cells_of_box = sparse_src * sparse_targets.len();
    for prog in std::iter::once(&sparse).chain(sparse.funcs.iter().map(|f| &**f)) {
        for d in &prog.tables.const_data {
            assert_ne!(
                d.shape.as_slice(),
                [sparse_src, sparse_targets.len()],
                "a build-time payload over the output box"
            );
        }
        for g in &prog.tables.gather_tables {
            assert!(
                g.pos.len() < cells_of_box,
                "a gather table with {} entries for a box of {cells_of_box} cells",
                g.pos.len()
            );
        }
    }

    // A single bin admits all 20 pairs, including zero and nonzero overlaps.
    let dense_src = 5;
    let dense_targets = [0, 1, 2, 3];
    let dense = ab_check_at_times(
        template_regrid(dense_src, &dense_targets, 1.0e6),
        0.5,
        2.0,
        times,
    );
    assert!(
        widest(&dense) >= dense_src * dense_targets.len() * 4,
        "a gate keeping every cell is not compacted"
    );
}

#[test]
fn keyed_and_gated_relational_templates_lower_and_match_the_oracle() {
    oracle_ab(relational_doc());
}

/// A mesh's per-face state relaxing to the sum of the per-edge state over its
/// three edges, read through the face-to-edge connectivity:
/// `D(q[f]) = Σ_le w[edge(f, le)] - q[f]` (the `mesh_rank` workload's shape),
/// the sum an array-producing nested `faq` over `f` under the `-`. The
/// connectivity is an observed's values or an inline const. With `observed`,
/// the same shape also defines an array observed `r[f] = 2 Σ_le w[…] - q[f]`
/// that a second state reads, so the observed per-cell walk is covered too.
fn mesh_face_sum_doc(observed_connectivity: bool, observed: bool) -> Value {
    let conn = [[1, 2, 3], [3, 4, 5], [5, 6, 1], [2, 4, 6]];
    let conn_lit = json!({"op": "const", "args": [], "value": conn});
    let fl = json!({"f": {"from": "faces"}, "le": {"from": "local_edges"}});
    let f = json!({"f": {"from": "faces"}});
    let e = if observed_connectivity {
        json!("edge_of")
    } else {
        conn_lit.clone()
    };
    let face_sum = || {
        let mut s = faq(
            &["f"],
            fl.clone(),
            ix("w", vec![idx(e.clone(), &[json!("f"), json!("le")])]),
        );
        s["semiring"] = json!("sum_product");
        s
    };
    let qf = || ix("q", vec![json!("f")]);
    let mut vars = json!({
        "w": {"type": "unknown", "shape": ["edge_ids"], "default": 0.0},
        "q": {"type": "unknown", "shape": ["faces"], "default": 0.0}
    });
    let mut eqs = vec![
        json!({"lhs": d_lhs("w", &["e"], json!({"e": {"from": "edge_ids"}})),
               "rhs": faq(&["e"], json!({"e": {"from": "edge_ids"}}), op("-", vec![json!("e"), ix("w", vec![json!("e")])]))}),
        json!({"lhs": d_lhs("q", &["f"], f.clone()),
               "rhs": op("-", vec![face_sum(), qf()])}),
    ];
    if observed_connectivity {
        vars["edge_of"] = json!({"type": "unknown", "shape": ["faces", "local_edges"]});
        eqs.insert(0, json!({"lhs": "edge_of", "rhs": conn_lit}));
    }
    if observed {
        vars["r"] = json!({"type": "unknown", "shape": ["faces"]});
        vars["p"] = json!({"type": "unknown", "shape": ["faces"], "default": 0.0});
        eqs.push(json!({"lhs": ix("r", vec![json!("f")]),
            "rhs": faq(&["f"], f.clone(), op("-", vec![op("*", vec![json!(2.0), face_sum()]), qf()]))}));
        eqs.push(json!({"lhs": d_lhs("p", &["f"], f.clone()),
            "rhs": faq(&["f"], f, ix("r", vec![json!("f")]))}));
    }
    document(
        "mesh_face_sum",
        json!({
            "faces": {"kind": "interval", "size": 4},
            "local_edges": {"kind": "interval", "size": 3},
            "edge_ids": {"kind": "interval", "size": 6}
        }),
        json!({"variables": vars, "equations": eqs}),
    )
}

/// The per-cell oracle reads an array-producing nested `faq` under an
/// elementwise operator at the current output cell, as the tape does.
#[test]
fn nested_face_sum_through_connectivity_matches_the_oracle() {
    for observed_connectivity in [true, false] {
        for observed in [false, true] {
            let doc = mesh_face_sum_doc(observed_connectivity, observed);
            let compiled = compile(doc.clone());
            let n = compiled.state_variable_names().len();
            let state = seeded_state(n, 1, 0.25, 2.5);
            let (dy, _) = compiled.debug_eval_rhs(&state, 0.0, &HashMap::new());
            assert!(
                dy.iter().all(|x| x.is_finite()),
                "the per-cell oracle answers every face: {dy:?}"
            );
            oracle_ab(doc);
        }
    }
}

/// `D(q[f]) = faq_g(faq_g(w[g]) - q[g])` over faces 1..4, the nested node's `g`
/// over `nested_range` instead (a sub-range, or the same range by another set).
/// Beside the left-hand side's own `f` such an array is refused at build
/// (`indexed_rhs_*_beside_symbol` of `tests/conformance/broadcast_alignment`).
fn mismatched_nested_box_doc(nested: Value) -> Value {
    let f = json!({"f": {"from": "faces"}});
    let mut inner = faq(&["g"], json!({"g": nested}), ix("w", vec![json!("g")]));
    inner["semiring"] = json!("sum_product");
    document(
        "nested_box",
        json!({
            "faces": {"kind": "interval", "size": 4},
            "cells": {"kind": "interval", "size": 4}
        }),
        json!({
            "variables": {
                "w": {"type": "unknown", "shape": ["faces"], "default": 0.0},
                "q": {"type": "unknown", "shape": ["faces"], "default": 0.0}
            },
            "equations": [
                {"lhs": d_lhs("w", &["f"], f.clone()),
                 "rhs": faq(&["f"], f.clone(), op("*", vec![json!(-0.5), ix("w", vec![json!("f")])]))},
                {"lhs": d_lhs("q", &["f"], f),
                 "rhs": faq(&["g"], json!({"g": {"from": "faces"}}),
                            op("-", vec![inner, ix("q", vec![json!("g")])]))}
            ]
        }),
    )
}

/// A nested `faq` over a sub-range of the output box is not read at the
/// cell: the per-cell oracle latches `E_TREEWALK_NESTED_BOX_MISMATCH` naming
/// the equation and leaves those cells NaN, rather than reading the element of
/// another cell, and the tape refuses the rule. Over the same `[1, 4]` by
/// another index set it is the same box, and every evaluator agrees.
#[test]
fn nested_faq_over_another_box_is_not_read_at_the_cell() {
    use crate::simulate_array::take_const_array_oob;
    for nested in [json!([2, 4]), json!([1, 3])] {
        let doc = mismatched_nested_box_doc(nested.clone());
        let compiled = compile(doc.clone());
        let names = compiled.state_variable_names();
        let state = seeded_state(names.len(), 1, 0.25, 2.5);
        take_const_array_oob();
        let (dy, _) = compiled.debug_eval_rhs(&state, 0.0, &HashMap::new());
        let fault = take_const_array_oob().expect("the oracle latches a fault");
        assert!(
            fault.starts_with("E_TREEWALK_NESTED_BOX_MISMATCH")
                && fault.contains("the equation for 'M.q'"),
            "{nested}: {fault}"
        );
        for (name, v) in names.iter().zip(&dy) {
            assert_eq!(v.is_nan(), name.contains("q["), "{nested}: {name} = {v}");
        }
        let (_, report) = compiled.build_tape_opts(&HashSet::new(), None);
        assert!(
            report.fallbacks.iter().any(|(rule, _)| rule == "D(M.q)"),
            "{nested}: the tape refuses the rule: {:?}",
            report.fallbacks
        );
    }
    oracle_ab(mismatched_nested_box_doc(json!({"from": "cells"})));
}

/// One scalar observed `r = rhs` over two const rings (`src`, `tgt`) and a
/// scalar state `u` that relaxes toward it.
fn scalar_branch_doc(rhs: Value) -> Value {
    let src = cells(&[10.0, 11.0], &[40.0, 41.0]);
    let tgt = cells(&[10.25, 10.75, 11.5], &[40.5, 41.5]);
    let mut model = json!({
        "variables": {
            "src": {"type": "unknown", "shape": ["sc", "cv", "co"]},
            "tgt": {"type": "unknown", "shape": ["tc", "cv", "co"]},
            "u": {"type": "unknown", "default": 0.5},
            "r": {"type": "unknown"}
        },
        "equations": [
            {"lhs": "src", "rhs": {"op": "const", "args": [], "value": src}},
            {"lhs": "tgt", "rhs": {"op": "const", "args": [], "value": tgt}},
            {"lhs": "r", "rhs": rhs},
            {"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
             "rhs": op("-", vec![op("*", vec![json!(1.0e-3), json!("r")]), json!("u")])}
        ]
    });
    model["operators"] = library("geometry.esm");
    document(
        "scalar_branch_block",
        json!({"sc": {"kind": "interval", "size": 1}, "tc": {"kind": "interval", "size": 2},
               "cv": {"kind": "interval", "size": 4}, "co": {"kind": "interval", "size": 2}}),
        model,
    )
}

/// The sections the `JmpIfZero`s of `prog` sit in.
fn branch_sections(prog: &super::ir::TapeProgram) -> Vec<super::ir::Cadence> {
    (0..prog.instrs.len())
        .filter(|&pc| matches!(prog.instrs[pc], Instr::JmpIfZero { .. }))
        .map(|pc| prog.section_of(pc))
        .collect()
}

fn planar_area(cell_b: i64) -> Value {
    apply(
        "overlap_area_planar",
        json!({"ring_a": "src", "cell_a": 1, "nv_a": 4, "ring_b": "tgt", "cell_b": cell_b, "nv_b": 4}),
    )
}

/// The instructions of `prog`'s per-call section.
fn per_call(prog: &super::ir::TapeProgram) -> Vec<&Instr> {
    (0..prog.instrs.len())
        .filter(|&pc| prog.section_of(pc) == super::ir::Cadence::Continuous)
        .map(|pc| &prog.instrs[pc])
        .collect()
}

/// A scalar `ifelse` whose condition, arms and every instruction are
/// build-time data and pure runs once, in the CONST section, even inside an
/// expression that reads the state (the planar overlap template as a plain
/// scalar observed, its nested branches included), and so does a pure
/// build-time instruction inside a branch taken at run time (the template in
/// the arm of a condition on `t`): nothing of the template is left in the
/// per-call section. The oracle's bits.
#[test]
fn build_time_branch_block_runs_once() {
    let scale = op("+", vec![json!(1), json!("u")]);
    let sum = op(
        "+",
        vec![
            op("*", vec![planar_area(1), scale.clone()]),
            op("*", vec![planar_area(2), scale]),
        ],
    );
    let on_t = op(
        "ifelse",
        vec![
            op(">", vec![json!("t"), json!(0.5)]),
            planar_area(1),
            json!(0),
        ],
    );
    for rhs in [sum, on_t] {
        let (prog, _) = oracle_ab(scalar_branch_doc(rhs.clone()));
        let work: Vec<_> = per_call(&prog)
            .into_iter()
            .filter(|i| {
                matches!(
                    i,
                    Instr::JmpIfZero { .. }
                        | Instr::Reduce { .. }
                        | Instr::Gather { .. }
                        | Instr::DataGather { .. }
                        | Instr::Fused { .. }
                )
            })
            .collect();
        assert!(work.is_empty(), "{rhs}: per-call template work {work:?}");
    }
}

/// Near misses keep the block on every call: a condition on `t` and on
/// build-time data, each with an arm that reads the state and is too large
/// to compute unconditionally.
#[test]
fn branch_block_reading_time_or_state_stays_per_call() {
    let kc = json!({"op": "faq", "args": [], "output_idx": [], "ranges": {"k": [1, 4]},
                    "expr": ix("src", vec![json!(1), json!("k"), json!(1)])});
    let big = op(
        "sin",
        vec![op(
            "cos",
            vec![op("exp", vec![op("*", vec![json!(2), json!("u")])])],
        )],
    );
    for cond in [
        op(">", vec![json!("t"), json!(0.5)]),
        op(">", vec![kc, json!(0)]),
    ] {
        let rhs = op("ifelse", vec![cond, big.clone(), json!(1)]);
        let (prog, _) = oracle_ab(scalar_branch_doc(rhs.clone()));
        let secs = branch_sections(&prog);
        assert_eq!(secs, vec![super::ir::Cadence::Continuous], "{rhs}");
    }
}

/// A scalar observed `r = rhs` over a const axis `ax` of 8 entries and a
/// scalar state `u`, with `x = 3 u + 1` (the seeded states move it across
/// the axis and past both ends).
fn scalar_select_doc(rhs: Value) -> Value {
    let ax = json!([0.5, 1.0, 1.5, 2.25, 3.0, 4.5, 6.0, 7.5]);
    let model = json!({
        "variables": {
            "ax": {"type": "unknown", "shape": ["k"]},
            "u": {"type": "unknown", "default": 0.5},
            "x": {"type": "unknown"},
            "r": {"type": "unknown"}
        },
        "equations": [
            {"lhs": "ax", "rhs": {"op": "const", "args": [], "value": ax}},
            {"lhs": "x", "rhs": op("+", vec![op("*", vec![json!(3), json!("u")]), json!(1)])},
            {"lhs": "r", "rhs": rhs},
            {"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
             "rhs": op("-", vec![op("*", vec![json!(0.1), json!("r")]), json!("u")])}
        ]
    });
    document(
        "scalar_select",
        json!({"k": {"kind": "interval", "size": 8}}),
        model,
    )
}

/// A scalar `ifelse` whose arms are values already computed, or at most two
/// pure instructions, lowers to `Instr::Select` instead of a jump and two
/// copies: the flat clamp `ifelse(x <= ax[1], ax[1], ifelse(x >= ax[8],
/// ax[8], x))` the interpolation templates spell, with a NaN `x` among the
/// queries; the oracle's bits, and no jump left.
#[test]
fn small_pure_scalar_branches_become_selects() {
    let lo = ix("ax", vec![json!(1)]);
    let hi = ix("ax", vec![json!(8)]);
    let clamp = op(
        "ifelse",
        vec![
            op("<=", vec![json!("x"), lo.clone()]),
            lo,
            op(
                "ifelse",
                vec![op(">=", vec![json!("x"), hi.clone()]), hi, json!("x")],
            ),
        ],
    );
    let nan_x = op(
        "ifelse",
        vec![
            op(">", vec![json!("u"), json!(1.0)]),
            op("/", vec![json!(0.0), json!(0.0)]),
            json!("x"),
        ],
    );
    for rhs in [clamp.clone(), op("*", vec![clamp, nan_x])] {
        let (prog, _) = oracle_ab(scalar_select_doc(rhs.clone()));
        assert_eq!(
            count_where(&prog, |i| matches!(i, Instr::JmpIfZero { .. })),
            0,
            "{rhs}"
        );
        let selects = count_where(&prog, |i| matches!(i, Instr::Select { .. }))
            + prog
                .lanes
                .iter()
                .flat_map(|l| l.micro.iter())
                .filter(|m| format!("{m:?}").starts_with("Select"))
                .count();
        assert!(selects >= 2, "{rhs}: {selects} selects");
    }
}

/// Near misses keep the jump: an arm of more than two instructions, and an
/// arm holding a const read that may fault (its subscript reads the state).
#[test]
fn large_or_faulting_scalar_branches_keep_the_jump() {
    let big = op(
        "sin",
        vec![op(
            "cos",
            vec![op("exp", vec![op("*", vec![json!("x"), json!("u")])])],
        )],
    );
    let faulting = ix(
        "ax",
        vec![op("floor", vec![op("*", vec![json!(4), json!("u")])])],
    );
    for arm in [big, faulting] {
        let rhs = op(
            "ifelse",
            vec![op(">", vec![json!("x"), json!(2.0)]), arm, json!(1.0)],
        );
        let compiled = compile(scalar_select_doc(rhs.clone()));
        let (prog, _) = compiled.tape(&HashSet::new());
        let prog = prog.as_ref().expect("taped");
        assert_eq!(
            count_where(prog, |i| matches!(i, Instr::JmpIfZero { .. })),
            1,
            "{rhs}"
        );
        let _ = taped_dy(&scalar_select_doc(rhs));
    }
}

/// The repeated build-time work of the overlap template (its fan areas and
/// ramps, lowered once per box they are read at) is computed once: no two
/// pure CONST instructions of the program are the same computation.
fn assert_unique_build_time_instructions(prog: &super::ir::TapeProgram) {
    let canon: Vec<u32> = (0..prog.tables.slots.len() as u32).collect();
    let guarded = prog.guarded_positions();
    let mut seen = HashSet::new();
    for pc in 0..prog.n_const as usize {
        if guarded[pc] {
            continue;
        }
        if let Some(k) = super::dedup::key(prog, pc, &prog.instrs[pc], &canon) {
            assert!(seen.insert(k.clone()), "repeated: {:?}", prog.instrs[pc]);
        }
    }
}

/// Near misses are different computations: another literal (even `-0.0`
/// against `+0.0`, or another NaN payload), another operation, another
/// operand.
#[test]
fn different_build_time_instructions_stay_apart() {
    let (prog, _) = oracle_ab(scalar_select_doc(op("+", vec![json!("x"), json!(1)])));
    let canon: Vec<u32> = (0..prog.tables.slots.len() as u32).collect();
    let out = (0..prog.tables.slots.len() as u32)
        .find(|&s| prog.tables.slots[s as usize].scalar)
        .expect("a scalar slot");
    let other = (out + 1..prog.tables.slots.len() as u32)
        .find(|&s| prog.tables.slots[s as usize].scalar)
        .expect("another scalar slot");
    use super::ir::Operand;
    use crate::simulate_array::BinCode;
    let bin = |op: BinCode, a: Operand, b: Operand| Instr::Bin { op, a, b, out };
    let key = |i: &Instr| super::dedup::key(&prog, 0, i, &canon).expect("keyed");
    let x = Operand::Slot(other);
    let base = key(&bin(BinCode::Add, x, Operand::Lit(0.0)));
    for near in [
        bin(BinCode::Add, x, Operand::Lit(-0.0)),
        bin(BinCode::Sub, x, Operand::Lit(0.0)),
        bin(BinCode::Add, Operand::Slot(out), Operand::Lit(0.0)),
        bin(BinCode::Add, x, Operand::Time),
    ] {
        assert_ne!(key(&near), base, "{near:?}");
    }
    let nan_a = key(&bin(BinCode::Add, x, Operand::Lit(f64::NAN)));
    let nan_b = key(&bin(
        BinCode::Add,
        x,
        Operand::Lit(f64::from_bits(f64::NAN.to_bits() ^ 1)),
    ));
    assert_ne!(nan_a, nan_b);
    assert_eq!(base, key(&bin(BinCode::Add, x, Operand::Lit(0.0))));
}

/// Several scalar lookup sites (the `linear` and `bilinear` templates at a
/// scalar query each, the query moving past both ends of the axes and NaN at
/// some states) run their straight scalar runs as one block each, inside the
/// arms of the templates' branches too: the oracle's bits in every arm.
#[test]
fn scalar_lookup_blocks_match_the_oracle() {
    let ax = json!([0.5, 1.0, 1.5, 2.25, 3.0, 4.5, 6.0, 7.5]);
    let ay = json!([-1.0, 0.0, 2.0, 3.0]);
    let tx = json!([4.0, -1.5, 2.0, 0.25, 3.5, -2.0, 1.0, 6.0]);
    let tbl: Vec<Value> = (0..8)
        .map(|i| json!([i as f64, 0.5 * i as f64, -(i as f64), 2.0 + i as f64]))
        .collect();
    let mut eqs = vec![
        json!({"lhs": "x", "rhs": op("-", vec![op("*", vec![json!(4), json!("u")]), json!(2)])}),
        json!({"lhs": "y", "rhs": op("-", vec![op("*", vec![json!(2), json!("u")]), json!(1.5)])}),
    ];
    let mut vars = json!({
        "u": {"type": "unknown", "default": 0.5},
        "x": {"type": "unknown"},
        "y": {"type": "unknown"}
    });
    let mut sum = Vec::new();
    for s in 0..3 {
        let xq = if s == 2 {
            op(
                "ifelse",
                vec![
                    op(">", vec![json!("u"), json!(2.0)]),
                    op("/", vec![json!(0.0), json!(0.0)]),
                    json!("x"),
                ],
            )
        } else {
            op("+", vec![json!("x"), json!(0.25 * s as f64)])
        };
        let lin = format!("l{s}");
        let bil = format!("b{s}");
        vars[&lin] = json!({"type": "unknown"});
        vars[&bil] = json!({"type": "unknown"});
        eqs.push(json!({"lhs": lin, "rhs": apply("linear", json!({
            "table": {"op": "const", "args": [], "value": tx},
            "axis": {"op": "const", "args": [], "value": ax}, "x": xq, "n": 8}))}));
        eqs.push(json!({"lhs": bil, "rhs": apply("bilinear", json!({
            "table": {"op": "const", "args": [], "value": tbl},
            "axis_x": {"op": "const", "args": [], "value": ax},
            "axis_y": {"op": "const", "args": [], "value": ay},
            "x": xq, "y": "y", "nx": 8, "ny": 4}))}));
        sum.push(json!(lin));
        sum.push(json!(bil));
    }
    eqs.push(json!({"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
        "rhs": op("-", vec![op("*", vec![json!(0.01), op("+", sum)]), json!("u")])}));
    let mut model = json!({"variables": vars, "equations": eqs});
    model["operators"] = library("interp.esm");
    oracle_ab(document("scalar_lookup_blocks", json!({}), model));
}

/// A reference inside a rank-0 reduction at a recurrence cell, which is
/// lowered one contraction tuple at a time with the tuple bound as
/// constants: each binding that reads the bound index is passed its value at
/// that term, and the calls agree with the oracle bit for bit.
#[test]
fn a_call_inside_an_unrolled_contraction_matches_the_oracle() {
    let term = apply(
        "scaled",
        json!({"x": ix("u", vec![json!("j")]), "w": op("+", vec![json!("j"), json!(0.5)])}),
    );
    let inner = json!({"op": "faq", "args": [], "output_idx": [], "reduce": "+",
                       "ranges": {"j": [1, 3]}, "expr": term});
    let s = json!({"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": {"from": "steps"}},
        "expr": op("ifelse", vec![
            op("<=", vec![json!("k"), json!(1)]),
            ix("u", vec![json!(1)]),
            op("+", vec![
                op("*", vec![json!(0.3), ix("s", vec![op("-", vec![json!("k"), json!(1)])])]),
                inner])])});
    let steps = json!({"k": [1, 5]});
    let model = json!({
        "variables": {
            "u": {"type": "unknown", "shape": ["steps"], "default": 0.0},
            "s": {"type": "unknown", "shape": ["steps"]}
        },
        "operators": {"scaled": {"params": ["x", "w"],
            "body": op("+", vec![op("*", vec![json!("x"), json!("w")]), json!(0.125)])}},
        "equations": [
            {"lhs": "s", "rhs": s},
            {"lhs": d_lhs("u", &["k"], steps.clone()),
             "rhs": faq(&["k"], steps, op("-", vec![ix("s", vec![json!("k")]), ix("u", vec![json!("k")])]))}
        ]
    });
    let (prog, _) = oracle_ab(document(
        "unrolled_call",
        json!({"steps": {"kind": "interval", "size": 5}}),
        model,
    ));
    assert!(count_where(&prog, |x| matches!(x, Instr::Call { .. })) > 0);
}

/// A reference at a recurrence cell whose body reads an array argument at a
/// subscript the reference binds to the cell's position (`index(u, j)` with
/// `j = k - 1`): the subscript reaches the function as a scalar, so the
/// function's gather is a scalar of the cell body. A condition using the
/// gather must also skip a faulting const-array read in the untaken arm.
/// The shape of WRF's gravity-wave drag sweep, where Shutts's minimum
/// Richardson number reads the column at the level below.
#[test]
fn a_call_reading_an_array_at_a_cell_subscript_matches_the_oracle() {
    let km1 = op("-", vec![json!("k"), json!(1)]);
    let term = apply("relax", json!({"tp": ix("s", vec![km1.clone()]), "j": km1}));
    let s = json!({"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": {"from": "steps"}},
        "expr": op("ifelse", vec![
            op("<=", vec![json!("k"), json!(1)]),
            ix("u", vec![json!(1)]),
            term])});
    let steps = json!({"k": [1, 5]});
    let model = json!({
        "variables": {
            "u": {"type": "unknown", "shape": ["steps"], "default": 1.0},
            "s": {"type": "unknown", "shape": ["steps"]}
        },
        "operators": {"relax": {"params": ["tp", "j"],
            "body": op("ifelse", vec![
                op(">", vec![ix("u", vec![json!("j")]), json!(0.0)]),
                op("+", vec![op("*", vec![json!(0.5), json!("tp")]), ix("u", vec![json!("j")])]),
                op("index", vec![
                    json!({"op": "const", "args": [], "value": [1.0]}),
                    op("+", vec![json!("j"), json!(1)])])])}},
        "equations": [
            {"lhs": "s", "rhs": s},
            {"lhs": d_lhs("u", &["k"], steps.clone()),
             "rhs": faq(&["k"], steps, op("-", vec![ix("s", vec![json!("k")]), ix("u", vec![json!("k")])]))}
        ]
    });
    let doc = document(
        "cell_subscript_call",
        json!({"steps": {"kind": "interval", "size": 5}}),
        model,
    );
    let (prog, _) = oracle_ab(doc.clone());
    assert!(count_where(&prog, |x| matches!(x, Instr::Call { .. })) > 0);
    compare_tape_at(&compile(doc), &HashMap::new(), &[1.0; 5], 0.0);
}

fn referenced_sweep(outer: &str, previous: Value) -> Value {
    let sweep_body = faq(
        &["k"],
        json!({"k": {"from": "steps"}}),
        op(
            "ifelse",
            vec![
                op("<=", vec![json!("k"), json!(1)]),
                ix("uu", vec![json!(1)]),
                apply(
                    "relax",
                    json!({"tp": ix("prev", vec![previous]),
                                  "up": ix("uu", vec![json!("k")])}),
                ),
            ],
        ),
    );
    let steps = json!({"k": [1, 5]});
    let model = json!({
        "variables": {
            "u": {"type": "unknown", "shape": ["steps"], "default": 1.0},
            "s": {"type": "unknown", "shape": ["steps"]}
        },
        "operators": {
            "relax": {"params": ["tp", "up"],
                "body": op("+", vec![op("*", vec![json!(0.5), json!("tp")]), json!("up")])},
            "sweep": {"params": ["uu", "prev"], "body": sweep_body},
            "forward_sweep": {"params": ["uu", "prev"],
                "body": apply("sweep", json!({"uu": "uu", "prev": "prev"}))}
        },
        "equations": [
            {"lhs": "s", "rhs": apply(outer, json!({"uu": "u", "prev": "s"}))},
            {"lhs": d_lhs("u", &["k"], steps.clone()),
             "rhs": faq(&["k"], steps, op("-", vec![ix("s", vec![json!("k")]), ix("u", vec![json!("k")])]))}
        ]
    });
    document(
        "reference_carrying_the_sweep",
        json!({"steps": {"kind": "interval", "size": 5}}),
        model,
    )
}

/// A reference can carry the frame directly or forward to the definition
/// that declares it. Only the cell's step remains a call in the tape.
#[test]
fn a_reference_carrying_the_sweep_lowers_to_a_sweep() {
    for outer in ["sweep", "forward_sweep"] {
        let doc = referenced_sweep(outer, op("-", vec![json!("k"), json!(1)]));
        let (prog, _) = oracle_ab(doc.clone());
        assert_eq!(count_where(&prog, |x| matches!(x, Instr::Sweep { .. })), 1);
        assert!(count_where(&prog, |x| matches!(x, Instr::Call { .. })) > 0);
        compare_tape_at(&compile(doc), &HashMap::new(), &[1.0; 5], 0.0);
    }
}

#[test]
fn referenced_sweep_validation_checks_the_causal_read() {
    let doc = referenced_sweep("forward_sweep", json!("k"));
    let validation = crate::validate(&super::test_support::typed(doc));
    assert!(
        validation.structural_errors.iter().any(|error| {
            error.code.as_str() == crate::diagnostic::codes::RECURRENCE_NOT_WELLFOUNDED
        }),
        "{:?}",
        validation.structural_errors
    );
}

#[test]
fn referenced_sweep_must_match_the_declared_extent() {
    let mut doc = referenced_sweep("forward_sweep", op("-", vec![json!("k"), json!(1)]));
    doc["models"]["M"]["operators"]["sweep"]["body"]["ranges"]["k"] = json!([1, 4]);
    let error = super::super::ArrayCompiled::from_file(&super::test_support::typed(doc))
        .err()
        .expect("the sweep only defines four of the five declared cells");
    assert_eq!(
        error.code(),
        Some(crate::diagnostic::codes::ARRAY_SHAPE_MISMATCH)
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn build_time_referenced_sweeps_use_the_same_checks() {
    use crate::problem::{Compiler, ProblemOptions, esm_problem, observed_field};

    let mut doc = referenced_sweep("forward_sweep", op("-", vec![json!("k"), json!(1)]));
    let model = &mut doc["models"]["M"];
    model["variables"]["u"]["type"] = json!("parameter");
    model["equations"].as_array_mut().unwrap().truncate(1);
    let mut bad_extent = doc.clone();
    bad_extent["models"]["M"]["operators"]["sweep"]["body"]["ranges"]["k"] = json!([1, 4]);
    let mut unlowered = doc.clone();
    unlowered["models"]["M"]["operators"]["relax"]["body"]["op"] = json!("pending_step");

    for compiler in [Compiler::Native, Compiler::Interpreter] {
        let build = |doc: &Value| {
            esm_problem(
                doc,
                (0.0, 1.0),
                ProblemOptions {
                    compiler: Some(compiler),
                    build_pipeline: true,
                    ..Default::default()
                },
            )
        };
        let problem = build(&doc).expect("the build-time sweep succeeds");
        let field = observed_field(&problem, "s").expect("the sweep publishes s");
        assert_eq!(field.as_slice().unwrap(), &[1.0, 1.5, 1.75, 1.875, 1.9375]);

        let error = build(&bad_extent).expect_err("the frame mismatches the declared shape");
        assert_eq!(
            error.code(),
            Some(crate::diagnostic::codes::ARRAY_SHAPE_MISMATCH)
        );
        let error = build(&unlowered).expect_err("the rewrite target reaches the sweep");
        assert_eq!(
            error.code(),
            Some(crate::diagnostic::codes::UNLOWERED_OPERATOR)
        );
    }
}

/// A gather at a run-time scalar subscript (`u[kz] * 2`) is passed as a
/// scalar argument of the inner function. The callee's fault scan must
/// check that argument on each call in the sweep. This is the shape of
/// New Tiedtke's evaporation chain, where `qs_at` hands `T[kz] - ...` to
/// `foeewm`.
#[test]
fn a_rank0_value_passed_to_a_nested_call_matches_the_oracle() {
    let km1 = op("-", vec![json!("k"), json!(1)]);
    let s = json!({"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": {"from": "steps"}},
        "expr": op("ifelse", vec![
            op("<=", vec![json!("k"), json!(1)]),
            ix("u", vec![json!(1)]),
            apply("outer", json!({"kz": km1.clone(), "tp": ix("s", vec![km1])}))])});
    let steps = json!({"k": [1, 5]});
    let oob = op(
        "index",
        vec![json!({"op": "const", "args": [], "value": [1.0]}), json!(2)],
    );
    let model = json!({
        "variables": {
            "u": {"type": "unknown", "shape": ["steps"], "default": 1.0},
            "s": {"type": "unknown", "shape": ["steps"]}
        },
        "operators": {
            "inner": {"params": ["tt"],
                "body": op("ifelse", vec![
                    json!("tt"),
                    op("+", vec![op("*", vec![json!("tt"), json!(0.5)]), json!(0.125)]),
                    op("ifelse", vec![op(">", vec![oob, json!(0.0)]), json!(2.0), json!(0.0)])])},
            "outer": {"params": ["kz", "tp"],
                "body": op("+", vec![json!("tp"), apply("inner", json!({
                    "tt": op("*", vec![ix("u", vec![json!("kz")]), json!(2.0)])}))])}
        },
        "equations": [
            {"lhs": "s", "rhs": s},
            {"lhs": d_lhs("u", &["k"], steps.clone()),
             "rhs": faq(&["k"], steps, op("-", vec![ix("s", vec![json!("k")]), ix("u", vec![json!("k")])]))}
        ]
    });
    let doc = document(
        "rank0_argument",
        json!({"steps": {"kind": "interval", "size": 5}}),
        model,
    );
    let (prog, _) = oracle_ab(doc.clone());
    assert!(count_where(&prog, |x| matches!(x, Instr::Call { .. })) > 0);

    // The first call skips the bad read. The next call must report the fault
    // even though the comparison turns its NaN into a finite result.
    let compiled = compile(doc);
    let params = HashMap::new();
    let state = [1.0, 0.0, 1.0, 1.0, 1.0];
    crate::simulate_array::take_const_array_oob();
    let _ = compiled.debug_eval_rhs(&state, 0.0, &params);
    assert!(
        crate::simulate_array::take_const_array_oob()
            .is_some_and(|msg| msg.starts_with("E_TREEWALK_CONSTARRAY_OOB:"))
    );
    compare_tape_at(&compiled, &params, &state, 0.0);
}

/// An axis and table passed to `linear` by reference to an operator whose
/// body is the array literal (`axis = ax()`) are the literal (esm-spec §9.6.4
/// rule 2): the call takes them as it takes the literal written inline, so
/// the sorted axis is still searched by a sorted count, and `dy` is the
/// inline version's bit for bit (and the oracle's).
#[test]
fn a_sorted_axis_passed_by_reference_matches_the_inline_axis() {
    let ax = json!([0.5, 1.0, 1.5, 2.25, 3.0, 4.5, 6.0, 7.5]);
    let tx = json!([4.0, -1.5, 2.0, 0.25, 3.5, -2.0, 1.0, 6.0]);
    let lit = |v: &Value| json!({"op": "const", "args": [], "value": v});
    let doc_with = |table: Value, axis: Value| {
        let mut ops = library("interp.esm");
        ops["ax"] = json!({"params": [], "body": lit(&ax)});
        ops["tx"] = json!({"params": [], "body": lit(&tx)});
        ops["ax2"] = json!({"params": [], "body": apply("ax", json!({}))});
        let model = json!({
            "operators": ops,
            "variables": {
                "u": {"type": "unknown", "default": 0.5},
                "x": {"type": "unknown"},
                "l": {"type": "unknown"}
            },
            "equations": [
                {"lhs": "x", "rhs": op("-", vec![op("*", vec![json!(4), json!("u")]), json!(2)])},
                {"lhs": "l", "rhs": apply("linear", json!({
                    "table": table, "axis": axis, "x": "x", "n": 8}))},
                {"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                 "rhs": op("-", vec![op("*", vec![json!(0.01), json!("l")]), json!("u")])}
            ]
        });
        document("sorted_axis_by_reference", json!({}), model)
    };
    let sorted_counts = |prog: &super::ir::TapeProgram| {
        std::iter::once(prog)
            .chain(prog.funcs.iter().map(|f| &**f))
            .flat_map(|p| p.instrs.iter())
            .filter(|i| matches!(i, Instr::Count { sorted: true, .. }))
            .count()
    };
    let inline = doc_with(lit(&tx), lit(&ax));
    let (inline_prog, _) = oracle_ab(inline.clone());
    assert!(sorted_counts(&inline_prog) > 0);
    for axis in ["ax", "ax2"] {
        let by_ref = doc_with(apply("tx", json!({})), apply(axis, json!({})));
        let (ref_prog, _) = oracle_ab(by_ref.clone());
        assert_eq!(
            sorted_counts(&ref_prog),
            sorted_counts(&inline_prog),
            "axis {axis}"
        );
        assert_eq!(taped_dy(&by_ref), taped_dy(&inline), "axis {axis}");
    }
}

/// The regrid of [`template_regrid`] with its apply `F_rg` written as an
/// operator the model calls, as `conservative_overlap_apply_gated` is: an
/// overlap-gated sum over the source cells, filtered by `A_ij > atol`, whose
/// weights `A_ij` and `A_j` are build-time data passed by the call. With
/// `nested`, the filter and the summand are operators of their own that read
/// the enclosing loop symbols (`conservative_overlap_survives_ij`,
/// `conservative_overlap_weighted_ij`).
fn called_apply_regrid(src_n: usize, targets: &[usize], nested: bool) -> Value {
    let mut doc = template_regrid(src_n, targets, 2.0);
    let m = &mut doc["models"]["Regrid"];
    let a_ij = ix("A_ij", vec![json!("i"), json!("j")]);
    let (filter, term) = if nested {
        (
            apply("survives_ij", json!({"A_ij": "A_ij", "atol": "atol"})),
            apply(
                "weighted_ij",
                json!({"A_ij": "A_ij", "A_j": "A_j", "F_i": ix("F_src", vec![json!("i")])}),
            ),
        )
    } else {
        (
            op(">", vec![a_ij.clone(), json!("atol")]),
            op(
                "/",
                vec![
                    op("*", vec![a_ij.clone(), ix("F_src", vec![json!("i")])]),
                    ix("A_j", vec![json!("j")]),
                ],
            ),
        )
    };
    let body = json!({"op": "faq", "semiring": "sum_product", "output_idx": ["j"], "args": [],
        "ranges": {"i": {"from": "src_cells"}, "j": {"from": "tgt_cells"}},
        "join": [{"overlap": {"src_env": ["src_poly"], "tgt_env": ["tgt_poly"], "eps": 1e-9}}],
        "filter": filter, "expr": term});
    let ops = m["operators"].as_object_mut().expect("operators");
    ops.insert(
        "apply_gated".into(),
        json!({"params": ["A_ij", "A_j", "F_src", "src_poly", "tgt_poly", "atol"], "body": body}),
    );
    if nested {
        ops.insert(
            "survives_ij".into(),
            json!({"params": ["A_ij", "atol"], "body": op(">", vec![a_ij.clone(), json!("atol")])}),
        );
        ops.insert(
            "weighted_ij".into(),
            json!({"params": ["A_ij", "A_j", "F_i"], "body": op("/", vec![
                op("*", vec![a_ij, json!("F_i")]), ix("A_j", vec![json!("j")])])}),
        );
    }
    for eq in m["equations"].as_array_mut().expect("equations") {
        if eq["lhs"].as_str() == Some("F_rg") {
            eq["rhs"] = apply(
                "apply_gated",
                json!({"A_ij": "A_ij", "A_j": "A_j", "F_src": "F_src", "src_poly": "src_poly",
                       "tgt_poly": "tgt_poly", "atol": "atol"}),
            );
        }
    }
    doc
}

/// A function the build passes a payload it knows (the overlap areas
/// `A_ij`, the polygon rings) defines only the parts of it an instruction
/// reads: the apply reads `A_ij` at the candidate pairs the overlap gate
/// lists, which are build-time positions, so the function holds those
/// values and no slot over the source x target box, and the rings the gate
/// reads while the program is built are not defined at all. Every executor
/// writes the oracle's `dy`, in the spelling with the filter and the summand
/// inline and in the one with them as nested operators.
#[test]
fn a_called_apply_holds_only_the_weights_it_reads() {
    let src_n = 8;
    let targets = [0, 1, 20, 21, 22, 23, 24, 25, 26];
    let n_box = src_n * targets.len();
    for nested in [false, true] {
        let doc = called_apply_regrid(src_n, &targets, nested);
        let (prog, _) = oracle_ab(doc.clone());
        ab_check_at_times(doc, 0.5, 2.0, &[0.37]);
        assert!(
            count_where(&prog, |x| matches!(x, Instr::Call { .. })) > 0,
            "the apply is a call (nested {nested})"
        );
        let applies: Vec<_> = prog
            .funcs
            .iter()
            .filter(|f| f.rules.iter().any(|r| r.name == "operator apply_gated"))
            .collect();
        assert_eq!(applies.len(), 1, "one apply function (nested {nested})");
        // The apply and the operators it calls.
        let called = prog.funcs.iter().filter(|f| {
            f.rules.iter().any(|r| {
                ["apply_gated", "survives_ij", "weighted_ij"]
                    .iter()
                    .any(|n| r.name == format!("operator {n}"))
            })
        });
        for f in called {
            // What the function stores: the slots its instructions define
            // and the payloads it holds.
            for ins in &f.instrs {
                if let Some(o) = ins.out() {
                    let d = &f.tables.slots[o as usize];
                    assert_ne!(
                        d.shape.iter().product::<usize>(),
                        n_box,
                        "{ins:?} defines a slot over the source x target box (nested {nested})"
                    );
                }
            }
            for d in &f.tables.const_data {
                assert!(
                    d.values.len() < n_box && d.shape.len() < 3,
                    "a payload of shape {:?}: the weights or the rings whole (nested {nested})",
                    d.shape
                );
            }
        }
    }
}

#[test]
fn a_called_apply_holds_only_its_fixed_weight() {
    let n = 16;
    let weights: Vec<Vec<_>> = (0..n)
        .map(|i| (0..n).map(|j| i * n + j + 1).collect())
        .collect();
    let doc = document(
        "fixed_weight",
        json!({"rows": {"kind": "interval", "size": n},
               "cols": {"kind": "interval", "size": n}}),
        json!({
            "variables": {
                "w": {"type": "unknown", "shape": ["rows", "cols"]},
                "u": {"type": "unknown"}
            },
            "operators": {
                "weighted": {"params": ["weights", "x"],
                    "body": op("*", vec![ix("weights", vec![json!(2), json!(3)]), json!("x")])}
            },
            "equations": [
                {"lhs": "w", "rhs": {"op": "const", "args": [], "value": weights}},
                {"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                 "rhs": apply("weighted", json!({"weights": "w", "x": "u"}))}
            ]
        }),
    );
    let (prog, _) = oracle_ab(doc);
    let f = prog
        .funcs
        .iter()
        .find(|f| f.rules.iter().any(|r| r.name == "operator weighted"))
        .expect("weighted is a compiled call");
    assert!(f.tables.const_data.iter().all(|d| d.values.len() < n * n));
    assert!(f.slab.total_elems < n * n);
}
