//! A/B verification of the tape: build the tape for fixture models, run BOTH
//! executors — the slow reference executor ([`super::refexec`], which pins the
//! LOWERING) and the production fast executor ([`super::exec`], Step 3b,
//! reached through a taped scratch + `debug_eval_rhs_into`) — and assert
//! **bitwise** equality of `dy` against the interpreter at several
//! random-but-seeded states and times. The fast-executor arm reuses ONE warm
//! scratch across every state/time, so slab recycling, CONST-section
//! retention and the section re-run discipline are all exercised.

use super::super::{ArrayCompiled, BinCode, DimU, RhsStats};
use super::ir::*;
use super::refexec::{RefVal, run_reference};
use super::taped;
use super::test_support::*;
use serde_json::json;
use std::collections::{HashMap, HashSet};

/// A causal self-read of `var` at `pos` that the tape does NOT lower, so the
/// recurrence around it is declined: the read sits inside an
/// array-valued part of the cell body (`(j ↦ var[pos])[1]`, a one-element
/// nested `faq`), and the tape's sweep evaluates a self-read one scalar cell
/// at a time. Its value is the plain self-read's, bit for bit.
fn untaped_self_read(var: &str, pos: serde_json::Value) -> serde_json::Value {
    json!({"op": "index", "args": [
        {"op": "faq", "args": [], "output_idx": ["j"], "ranges": {"j": [1, 1]},
         "expr": ix(var, vec![pos])},
        1]})
}

// ---------------------------------------------------------------------------
// Fixtures.
// ---------------------------------------------------------------------------

/// Multi-rule PDE: a periodic (wrap) Laplacian on `u` and a clamped-ghost
/// Laplacian on `v` — the wraps + ghost-0 gathers of a real stencil.
#[test]
fn ab_multi_rule_stencil_wrap_and_ghost() {
    let n = 8;
    let lap_wrap = json!({"op": "+", "args": [
        ix("u", vec![wrap(json!({"op": "-", "args": ["i", 1]}), 1, n)]),
        {"op": "*", "args": [-2.0, ix("u", vec![json!("i")])]},
        ix("u", vec![wrap(json!({"op": "+", "args": ["i", 1]}), 1, n)])
    ]});
    let lap_ghost = json!({"op": "+", "args": [
        ix("v", vec![json!({"op": "-", "args": ["i", 1]})]),
        {"op": "*", "args": [-2.0, ix("v", vec![json!("i")])]},
        ix("v", vec![json!({"op": "+", "args": ["i", 1]})])
    ]});
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_stencil"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "v": {"type": "unknown", "shape": ["i"]}
            },
            "equations": [
                d_eq("u", n, lap_wrap),
                d_eq("v", n, lap_ghost)
            ]
        }}
    });
    let prog = ab_check(doc, -3.0, 3.0);
    // The wrap must have become a Gather with a two-segment (rolled) axis.
    assert!(
        prog.tables
            .plans
            .iter()
            .any(|p| p.segs.iter().any(|s| s.len() == 2)),
        "expected a rolled (two-segment) gather axis for the periodic wrap"
    );
}

/// Nested aggregate materialized once and indexed (`D(u[i]) = index(agg, i)`).
#[test]
fn ab_nested_aggregate() {
    let n = 8;
    let inner = json!({"op": "faq", "args": [], "output_idx": ["j"],
    "ranges": {"j": [1, n]},
    "expr": {"op": "-", "args": [
        ix("u", vec![json!({"op": "+", "args": ["j", 1]})]),
        ix("u", vec![json!("j")])
    ]}});
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_nested"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [
                d_eq("u", n, json!({"op": "index", "args": [inner, "i"]}))
            ]
        }}
    });
    ab_check(doc, -2.0, 2.0);
}

/// The same nested aggregate, but the inner `output_idx` REBINDS the enclosing
/// symbol — `i` inside `i` rather than `j` inside `i`. That is the shape a
/// discretization template plants whenever a `D(·)` is written inline in an
/// equation body instead of being named as its own observed (issue #98): both
/// aggregates are keyed on the grid's index names, so they collide.
///
/// The collision is a SHADOW, not a dependence — inside the inner body `i` is
/// the inner aggregate's own index — so the hoist is sound and this must tape
/// exactly like the `j` spelling above. Before the admission test learned about
/// shadowing, this single rename was the difference between a 4-instruction
/// tape and a declined rule.
#[test]
fn ab_nested_aggregate_shadowing_enclosing_index() {
    let n = 8;
    let inner = json!({"op": "faq", "args": [], "output_idx": ["i"],
    "ranges": {"i": [1, n]},
    "expr": {"op": "-", "args": [
        ix("u", vec![json!({"op": "+", "args": ["i", 1]})]),
        ix("u", vec![json!("i")])
    ]}});
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_nested_shadow"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [
                d_eq("u", n, json!({"op": "index", "args": [inner, "i"]}))
            ]
        }}
    });
    ab_check(doc, -2.0, 2.0);
}

/// The real `central_D_lon_*` shape: a `makearray` of boundary regions whose
/// region VALUES are aggregates keyed on the same symbol as the enclosing
/// output box. `lower_makearray` hands every region box the enclosing symbols
/// (`bx.syms`), so each region value re-collides with `i` one level further
/// down than [`ab_nested_aggregate_shadowing_enclosing_index`] — the form an
/// expression template produces after `substitute` inlines it at a call site
/// and the operator is lowered on the next fixpoint pass.
#[test]
fn ab_nested_aggregate_makearray_of_shadowed_aggregates() {
    let n = 8;
    let region_agg = |lo: i64, hi: i64, body: serde_json::Value| {
        json!({"op": "faq", "args": [], "output_idx": ["i"],
               "ranges": {"i": [lo, hi]}, "expr": body})
    };
    let interior = region_agg(
        2,
        n - 1,
        json!({"op": "/", "args": [
            {"op": "-", "args": [
                ix("u", vec![json!({"op": "+", "args": ["i", 1]})]),
                ix("u", vec![json!({"op": "-", "args": ["i", 1]})])
            ]},
            2.0
        ]}),
    );
    let left = region_agg(
        1,
        1,
        json!({"op": "-", "args": [ix("u", vec![json!(2)]), ix("u", vec![json!(1)])]}),
    );
    let right = region_agg(
        n,
        n,
        json!({"op": "-", "args": [ix("u", vec![json!(n)]), ix("u", vec![json!(n - 1)])]}),
    );
    let ma = json!({"op": "makearray", "args": [],
        "regions": [[[2, n - 1]], [[1, 1]], [[n, n]]],
        "values": [interior, left, right]});
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_nested_makearray_agg"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [
                d_eq("u", n, json!({"op": "index", "args": [ma, "i"]}))
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    assert_eq!(
        prog.tables.regions.len(),
        3,
        "three makearray regions lowered"
    );
}

/// The inner FAQ reads the enclosing `i` and is gathered at `j = i`.
/// Closing the FAQ over `i` must preserve both coordinates of that gather.
#[test]
fn ab_indexed_nested_aggregate_reads_enclosing_index() {
    let n = 6;
    let inner = json!({"op": "faq", "args": [], "output_idx": ["j"],
    "ranges": {"j": [1, n]},
    "expr": {"op": "*", "args": [ix("u", vec![json!("j")]), "i"]}});
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_nested_capture"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "v": {"type": "unknown", "shape": ["i"]}
            },
            "equations": [
                d_eq("u", n, json!({"op": "index", "args": [inner, "i"]})),
                d_eq("v", n, json!({"op": "*", "args": [-0.5, ix("v", vec![json!("i")])]}))
            ]
        }}
    });
    ab_check(doc, -2.0, 2.0);
}

/// The inner FAQ rebinds its output `i` but reads the outer contraction's `k`. It
/// stands for its element at the cell (esm-spec §4.3.1), so the tape must not
/// hoist the inner box and lose that binding.
#[test]
fn ab_unindexed_nested_aggregate_reading_enclosing_contraction() {
    let n = 6;
    let inner = faq(
        &["i"],
        json!({"i": [1, n]}),
        op("*", vec![ix("u", vec![json!("i")]), json!("k")]),
    );
    let mut eq = d_eq("u", n, inner);
    eq["rhs"]["ranges"]["k"] = json!([1, 2]);
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_unindexed_nested_capture"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [eq]
        }}
    });
    ab_check(doc, -2.0, 2.0);
}

/// Makearray with three regions (Dirichlet rows + interior stencil), the
/// interior repeating a subexpression (exercises scope-local value numbering
/// inside a region scope).
#[test]
fn ab_makearray_regions() {
    let n = 8;
    let d = json!({"op": "-", "args": [ix("u", vec![json!("i")]),
                                       ix("u", vec![json!({"op": "-", "args": ["i", 1]})])]});
    let interior = json!({"op": "+", "args": [
        {"op": "*", "args": [d, d]},
        {"op": "*", "args": ["i", d]}
    ]});
    let ma = json!({"op": "makearray", "args": [],
        "regions": [[[2, n - 1]], [[1, 1]], [[n, n]]],
        "values": [interior, 0.5, {"op": "*", "args": [2.0, ix("u", vec![json!("i")])]}]});
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_makearray"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [
                d_eq("u", n, json!({"op": "index", "args": [ma, "i"]}))
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    assert_eq!(
        prog.tables.regions.len(),
        3,
        "three makearray regions lowered"
    );
}

/// Static einsum contraction with the `ifelse(k==0,…)` weight idiom — the
/// per-tuple fold in the per-cell oracle's tuple order (last name fastest).
#[test]
fn ab_contraction_weights() {
    let n = 8;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_einsum"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [
                d_eq_with_rhs("u", n, json!({"op": "faq", "args": [], "output_idx": ["i"],
                    "reduce": "+",
                    "ranges": {"i": [1, n], "k": [-1, 1]},
                    "expr": {"op": "*", "args": [
                        25,
                        {"op": "ifelse", "args": [{"op": "==", "args": ["k", 0]}, -2, 1]},
                        ix("u", vec![json!({"op": "+", "args": ["i", "k"]})])
                    ]}}))
            ]
        }}
    });
    ab_check(doc, -2.0, 2.0);
}

/// A contraction gated by a §5.3 filter on an output symbol (`j <= i`), which
/// vectorizes as a per-tuple Ramp/compare/Select mask.
#[test]
fn ab_contraction_with_filter_mask() {
    let n = 6;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_filter"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [
                d_eq_with_rhs("u", n, json!({"op": "faq", "args": [], "output_idx": ["i"],
                    "reduce": "+",
                    "ranges": {"i": [1, n], "j": [1, n]},
                    "filter": {"op": "<=", "args": ["j", {"op": "*", "args": [1, "i"]}]},
                    "expr": ix("u", vec![json!("j")])}))
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    let has_select = prog
        .instrs
        .iter()
        .any(|i| matches!(i, Instr::Select { .. }))
        || prog
            .fused
            .iter()
            .any(|fs| fs.micro.iter().any(|m| matches!(m, MicroOp::Select { .. })));
    assert!(
        has_select,
        "the filter mask must lower to Select instructions (plain or fused)"
    );
}

/// Scalar-`ifelse` short circuit: the untaken branch (whose evaluation would
/// produce `inf` from a division by zero) must NEVER execute — its slots stay
/// undefined in the reference run.
#[test]
fn ab_scalar_ifelse_short_circuit_traps_untaken_branch() {
    let n = 6;
    // cond `p > 1000` is false for the default p = 2, so the TRUE branch
    // (the trapping division u[i]/(p-p) → ±inf) must never run.
    let trap = json!({"op": "/", "args": [
        ix("u", vec![json!("i")]),
        {"op": "-", "args": ["p", "p"]}
    ]});
    let safe = json!({"op": "*", "args": [3.0, ix("u", vec![json!("i")])]});
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_shortcircuit"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "p": {"type": "parameter", "default": 2.0}
            },
            "equations": [
                d_eq("u", n, json!({"op": "ifelse", "args": [
                    {"op": ">", "args": ["p", 1000.0]}, trap, safe]}))
            ]
        }}
    });
    let compiled = compile(doc);
    let (prog, report) = taped(compiled.build_tape(&HashSet::new()));
    assert!(report.fallbacks.is_empty(), "{:?}", report.fallbacks);
    // Locate the JmpIfZero and collect the slots its TRUE region defines.
    let (jmp_at, n_true, n_false) = prog
        .instrs
        .iter()
        .enumerate()
        .find_map(|(i, ins)| match ins {
            Instr::JmpIfZero {
                n_true, n_false, ..
            } => Some((i, *n_true as usize, *n_false as usize)),
            _ => None,
        })
        .expect("a JmpIfZero was emitted");
    // Slots defined ONLY in the true region (the phi slot is defined by the
    // trailing Copy of BOTH branches and is legitimately written).
    let false_defs: Vec<SlotId> = prog.instrs[jmp_at + 1 + n_true..jmp_at + 1 + n_true + n_false]
        .iter()
        .filter_map(|i| i.out())
        .collect();
    let true_slots: Vec<SlotId> = prog.instrs[jmp_at + 1..jmp_at + 1 + n_true]
        .iter()
        .filter_map(|i| i.out())
        .filter(|s| !false_defs.contains(s))
        .collect();
    assert!(
        !true_slots.is_empty(),
        "the trapping branch has instructions"
    );

    let nstates = compiled.state_variable_names().len();
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let state = seeded_state(nstates, 7, 0.5, 2.0);
    let (dy_ref, _) = compiled.debug_eval_rhs(&state, 0.0, &params);
    let mut dy = vec![0.0f64; nstates];
    let run = run_reference(&prog, &compiled, &state, &param_vec, 0.0, &mut dy);
    for (a, b) in dy.iter().zip(dy_ref.iter()) {
        assert_eq!(a.to_bits(), b.to_bits());
        assert!(a.is_finite(), "no inf/NaN may leak from the untaken branch");
    }
    for s in true_slots {
        assert!(
            run.slots[s as usize].is_none(),
            "slot {s} of the untaken branch was executed"
        );
    }
    // FAST executor: same short-circuit, same bits, no inf/NaN leakage.
    let mut fast = compiled
        .debug_new_scratch_taped()
        .expect("the tape lowers every rule");
    assert_fast_matches(
        &compiled,
        &mut fast,
        &param_vec,
        &state,
        0.0,
        &dy_ref,
        "short-circuit",
    );
}

/// Array-condition `ifelse` (Select): a NaN in the UNCHOSEN branch (sqrt of a
/// negative) must not contaminate the selected result.
#[test]
fn ab_select_nan_semantics() {
    let n = 8;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_select_nan"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [
                d_eq("u", n, json!({"op": "ifelse", "args": [
                    {"op": ">=", "args": [ix("u", vec![json!("i")]), 0.0]},
                    {"op": "sqrt", "args": [ix("u", vec![json!("i")])]},
                    0.25]}))
            ]
        }}
    });
    // The seeded range straddles zero, so both branches are live per cell and
    // the sqrt branch holds NaN at every negative cell.
    let compiled = compile(doc);
    let (prog, report) = taped(compiled.build_tape(&HashSet::new()));
    assert!(report.fallbacks.is_empty(), "{:?}", report.fallbacks);
    let nstates = compiled.state_variable_names().len();
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let mut fast = compiled
        .debug_new_scratch_taped()
        .expect("the tape lowers every rule");
    for seed in 0..4u64 {
        let state = seeded_state(nstates, seed, -2.0, 2.0);
        assert!(state.iter().any(|&x| x < 0.0), "fixture needs negatives");
        let (dy_ref, _) = compiled.debug_eval_rhs(&state, 0.0, &params);
        let mut dy = vec![0.0f64; nstates];
        run_reference(&prog, &compiled, &state, &param_vec, 0.0, &mut dy);
        for (k, (a, b)) in dy.iter().zip(dy_ref.iter()).enumerate() {
            assert_eq!(a.to_bits(), b.to_bits(), "dy[{k}]");
            assert!(!a.is_nan(), "NaN leaked through the select at cell {k}");
        }
        assert_fast_matches(
            &compiled,
            &mut fast,
            &param_vec,
            &state,
            0.0,
            &dy_ref,
            "select-nan",
        );
    }
}

/// Signed-zero distinctness: literal `-0.0` and `neg(0.0)` must survive
/// constant folding with their sign (bitwise oracle comparison catches a
/// `-0.0` → `0.0` slip).
#[test]
fn ab_signed_zero() {
    let n = 4;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_signed_zero"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [
                d_eq("u", n, json!({"op": "+", "args": [
                    {"op": "*", "args": [-0.0, ix("u", vec![json!("i")])]},
                    {"op": "neg", "args": [0.0]}
                ]}))
            ]
        }}
    });
    // Positive states: -0.0 * u = -0.0; sum with neg(0.0) = -0.0 exactly.
    let prog = ab_check(doc, 0.5, 2.0);
    let _ = prog;
}

/// N-ary left-fold order: `0.1 + 0.2 + 0.3 + u[i]` re-associated differs in
/// the last bit, so bitwise equality against the oracle pins the fold order.
/// A `min` chain is included for the kernel-order-sensitive family.
#[test]
fn ab_nary_fold_order() {
    let n = 6;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_fold_order"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [
                d_eq("u", n, json!({"op": "+", "args": [
                    0.1, 0.2, 0.3,
                    ix("u", vec![json!("i")]),
                    {"op": "min", "args": [
                        ix("u", vec![json!("i")]),
                        {"op": "*", "args": [0.1, ix("u", vec![json!("i")])]},
                        0.7
                    ]}
                ]}))
            ]
        }}
    });
    ab_check(doc, -2.0, 2.0);
}

/// An n-ary `-` is the left fold of subtraction (esm-spec §4.2): the tape's
/// chained `Bin` must reach the oracle's bits, with array and scalar operands
/// mixed and a subtrahend whose order the bits depend on.
#[test]
fn ab_nary_minus_fold_order() {
    let n = 6;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_minus_fold_order"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [
                d_eq("u", n, json!({"op": "-", "args": [
                    0.1,
                    ix("u", vec![json!("i")]),
                    0.2,
                    {"op": "*", "args": [0.3, ix("u", vec![json!("i")])]},
                    0.7
                ]}))
            ]
        }}
    });
    ab_check(doc, -2.0, 2.0);
}

/// Sub-block dy scatter: `D(u[i+1]) = u[i]` writes a shifted sub-block of the
/// variable's flat dy block (`subblock_dest` with shift 1).
#[test]
fn ab_subblock_dy_scatter() {
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_subblock"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [
                {
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "expr": {"op": "D", "args": [
                                {"op": "index", "args": ["u", {"op": "+", "args": ["i", 1]}]}
                            ], "wrt": "t"},
                            "ranges": {"i": [1, 7]}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "ranges": {"i": [1, 7]},
                            "expr": ix("u", vec![json!("i")])}
                },
                // The shifted LHS covers u[2..8]; u[1] needs its own
                // (indexed-scalar) defining equation.
                {"lhs": {"op": "D", "args": [{"op": "index", "args": ["u", 1]}], "wrt": "t"},
                 "rhs": {"op": "*", "args": [0.5, {"op": "index", "args": ["u", 1]}]}}
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    assert!(
        prog.tables
            .dy_writes
            .iter()
            .any(|w| w.dest_lo.iter().any(|&d| d > 0)),
        "expected a shifted sub-block dy write"
    );
}

/// Observed chain: a taped array observed feeding the RHS rule, a scalar
/// observed (exported for the samples cone), and a 2-D broadcast gather of a
/// 1-D observed along the second axis.
#[test]
fn ab_observed_chain_and_broadcast() {
    let ni = 5;
    let nj = 4;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_obs"},
        "models": {"M": {
            "variables": {
                "w": {"type": "unknown", "shape": ["i", "j"]},
                "x": {"type": "unknown"},
                "c": {"type": "unknown", "shape": ["j"]},
                "s": {"type": "unknown"}
            },
            "equations": [
                {"lhs": "c", "rhs": {"op": "faq", "args": [], "output_idx": ["j"],
                          "ranges": {"j": [1, nj]},
                          "expr": {"op": "cos", "args": [{"op": "*", "args": [0.3, "j"]}]}}},
                {"lhs": "s", "rhs": {"op": "*", "args": [2.0, "x"]}},
                {"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                 "rhs": {"op": "*", "args": [{"op": "neg", "args": ["s"]}, "x"]}},
                {
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                            "expr": {"op": "D", "args": [
                                {"op": "index", "args": ["w", "i", "j"]}], "wrt": "t"},
                            "ranges": {"i": [1, ni], "j": [1, nj]}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                            "ranges": {"i": [1, ni], "j": [1, nj]},
                            "expr": {"op": "*", "args": [
                                {"op": "index", "args": ["c", "j"]},
                                {"op": "index", "args": ["w", "i", "j"]}
                            ]}}
                }
            ]
        }}
    });
    let prog = ab_check(doc, 0.2, 2.0);
    // `c` is CONST-tier (state-free, t-free): its instructions live in the
    // CONST section; the gather of `c` along j broadcasts over i.
    assert!(
        prog.n_const > 0,
        "const-tier observed lowered to CONST section"
    );
    assert!(
        prog.tables
            .plans
            .iter()
            .any(|p| p.mapped.iter().any(|m| !m)),
        "expected a broadcast axis in the c[j] gather over the [i,j] box"
    );
    // `s` reads state, so it is CONTINUOUS; it is 0-d ⇒ in the samples cone ⇒
    // exported (along with its dependency cone).
    assert!(
        prog.exports.iter().any(|(n, _)| n == "M.s"),
        "scalar observed `s` must be exported for the samples pass: {:?}",
        prog.exports
    );
}

/// A model with a construct the tape cannot lower (a recurrence whose
/// self-read sits in an array-valued part of its body) has NO program: the
/// instruction set cannot hand a rule to the per-cell oracle, so the build
/// yields the declined rule table instead. The decline names the producer
/// and, at their reads, the observed and derivative downstream of it; a
/// scratch asked for a tape is refused, naming the rule, rather than handed
/// back to run the whole model on the legacy evaluator.
#[test]
fn a_declined_rule_leaves_no_program() {
    let n = 3;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_declined"},
        "index_sets": {"c": {"kind": "interval", "size": n}},
        "models": {"M": {
            "variables": {
                "psi": {"type": "unknown", "shape": ["c"]},
                "k": {"type": "unknown", "shape": ["c"]},
                "a": {"type": "unknown", "shape": ["c"]}
            },
            "equations": [
                // A recurrence the tape does not lower
                // ([`untaped_self_read`]), between rules it does.
                {"lhs": "k", "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "ranges": {"i": [1, n]},
                    "expr": {"op": "ifelse", "args": [
                        {"op": "<=", "args": ["i", 1]},
                        1.0,
                        {"op": "*", "args": [
                            untaped_self_read("k", json!({"op": "-", "args": ["i", 1]})), 2.0]}
                    ]}}},
                {"lhs": "a", "rhs": {"op": "+", "args": ["psi", "k"]}},
                {"lhs": {"op": "ic", "args": ["psi"]}, "rhs": 0.0},
                {"lhs": {"op": "D", "args": ["psi"], "wrt": "t"},
                 "rhs": {"op": "-", "args": ["a"]}}
            ]
        }}
    });
    let compiled = compile(doc);
    let (prog, report) = compiled.build_tape(&HashSet::new());
    let Err(declined) = prog else {
        panic!("a declined rule must leave no program:\n{report}");
    };
    let named: Vec<String> = declined
        .declined_rules()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(named, ["M.k", "M.a", "D(M.psi)"], "{report}");
    assert_eq!(declined.rules.len(), declined.reasons.len());
    assert_eq!(report.n_rules, declined.rules.len());
    assert_eq!(report.n_taped, declined.rules.len() - 3);
    assert_eq!(
        report.n_instr_const + report.n_instr_segment + report.n_instr_continuous,
        0
    );

    assert_refused(&compiled, &declined);
}

/// Scalar RHS rules (0-d states) through the scalar-`eval` mirror, including a
/// runtime scalar `ifelse` over `t`.
#[test]
fn ab_scalar_rules() {
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_scalar"},
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown"},
                "y": {"type": "unknown"},
                "r": {"type": "parameter", "default": 0.5}
            },
            "equations": [
                {"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                 "rhs": {"op": "*", "args": [{"op": "-", "args": ["r"]}, "x"]}},
                {"lhs": {"op": "D", "args": ["y"], "wrt": "t"},
                 "rhs": {"op": "ifelse", "args": [
                     {"op": "<", "args": ["t", 1.0]},
                     {"op": "+", "args": ["x", "y", 0.1]},
                     {"op": "sin", "args": ["y"]}]}}
            ]
        }}
    });
    ab_check(doc, -1.5, 1.5);
}

/// Scalar boxes declared species-major (every `a` before every `c`, the
/// `scalar_chemistry` layout) and more of them than one lane chunk: the lane
/// program reads its state and parameter lanes in place and stores each
/// derivative straight into its `dy` run (`LaneSpec::direct`).
#[test]
fn ab_species_major_lanes_read_and_write_in_place() {
    let boxes = 300;
    let mut vars = serde_json::Map::new();
    let mut eqs: Vec<serde_json::Value> = Vec::new();
    vars.insert("k1".into(), json!({"type": "parameter", "default": 0.7}));
    for sp in ["a", "c"] {
        for b in 0..boxes {
            vars.insert(format!("{sp}_{b}"), json!({"type": "unknown"}));
        }
    }
    for b in 0..boxes {
        vars.insert(
            format!("kb_{b}"),
            json!({"type": "parameter", "default": 0.01 * b as f64}),
        );
    }
    for b in 0..boxes {
        let (a, c, kb) = (format!("a_{b}"), format!("c_{b}"), format!("kb_{b}"));
        let r = json!({"op": "*", "args": ["k1", a, c]});
        eqs.push(json!({"lhs": {"op": "D", "args": [a], "wrt": "t"},
            "rhs": {"op": "+", "args": [{"op": "-", "args": [r]},
                {"op": "*", "args": [kb, {"op": "exp", "args": [{"op": "-", "args": [c]}]}]}]}}));
        eqs.push(json!({"lhs": {"op": "D", "args": [c], "wrt": "t"},
            "rhs": {"op": "-", "args": [r, {"op": "max", "args": [c, 0.5]}]}}));
    }
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_reroll_species_major"},
        "models": {"M": {"variables": vars, "equations": eqs}}
    });
    let prog = ab_check(doc, 0.1, 2.0);
    let ls = prog
        .lanes
        .iter()
        .find(|ls| ls.lanes as usize == boxes)
        .expect("the boxes run as one lane program");
    assert!(
        ls.inputs.iter().all(|i| matches!(
            (i.kind, &i.ix),
            (
                LaneKind::State | LaneKind::Param,
                LaneIx::Affine { step: 1, .. }
            )
        )),
        "{:?}",
        ls.inputs
    );
    assert_eq!(ls.direct.len(), ls.writes.len(), "{:?}", ls.writes);
}

/// Many scalar boxes of one mechanism (the `scalar_chemistry` shape): the
/// rerolling pass shares each rate across the equations that read it and
/// runs the boxes as the lanes of one lane program, bit-identical to the
/// interpreter. Box `k` reads its own `kb_k` (a parameter input) and the
/// shared `k1`, `t` and literals (scalar operands). The off-grid state `a_1x`
/// sits between two boxes' `a` in the state order, so `a`'s lanes are not
/// evenly spaced and go through a position table; an equation written another
/// way runs in a one-lane block.
#[test]
fn ab_rerolled_scalar_boxes() {
    let boxes = [1, 2, 3, 5, 8, 13, 21];
    let mut vars = serde_json::Map::new();
    let mut eqs: Vec<serde_json::Value> = Vec::new();
    vars.insert("k1".into(), json!({"type": "parameter", "default": 0.7}));
    for b in boxes {
        let (a, c, kb) = (format!("a_{b}"), format!("c_{b}"), format!("kb_{b}"));
        vars.insert(a.clone(), json!({"type": "unknown"}));
        vars.insert(c.clone(), json!({"type": "unknown"}));
        vars.insert(
            kb.clone(),
            json!({"type": "parameter", "default": 0.1 * b as f64}),
        );
        // r = k1 * a * c, read by both equations.
        let r = json!({"op": "*", "args": ["k1", a, c]});
        eqs.push(json!({"lhs": {"op": "D", "args": [a], "wrt": "t"},
            "rhs": {"op": "+", "args": [
                {"op": "-", "args": [r]},
                {"op": "*", "args": [kb, {"op": "exp", "args": [{"op": "-", "args": [c]}]}]},
                {"op": "*", "args": [0.25, "t"]}]}}));
        eqs.push(json!({"lhs": {"op": "D", "args": [c], "wrt": "t"},
            "rhs": {"op": "-", "args": [r, {"op": "max", "args": [c, 0.5]}]}}));
    }
    vars.insert("a_1x".into(), json!({"type": "unknown"}));
    eqs.push(json!({"lhs": {"op": "D", "args": ["a_1x"], "wrt": "t"},
        "rhs": {"op": "*", "args": ["a_1x", "a_1x", "k1"]}}));
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_reroll"},
        "models": {"M": {"variables": vars, "equations": eqs}}
    });
    let prog = ab_check(doc, 0.1, 2.0);
    let lanes: Vec<&LaneSpec> = prog
        .instrs
        .iter()
        .filter_map(|i| match i {
            Instr::Lanes { spec } => Some(&prog.lanes[*spec as usize]),
            _ => None,
        })
        .collect();
    // The boxes' lane program, and one one-lane block holding the rest of
    // the run (`0.25 * t` and the off-grid equation).
    assert_eq!(lanes.len(), 2, "{:?}", prog.instrs);
    let (blocks, multi): (Vec<&LaneSpec>, Vec<&LaneSpec>) =
        lanes.into_iter().partition(|ls| ls.lanes == 1);
    assert_eq!((blocks.len(), multi.len()), (1, 1));
    assert!(blocks[0].inputs.is_empty());
    // It writes the off-grid derivative, and `0.25 * t` back to its slot for
    // the lanes to read.
    let dsts: Vec<bool> = blocks[0]
        .writes
        .iter()
        .map(|w| matches!(w.dst, LaneDst::Dy(_)))
        .collect();
    assert_eq!(dsts, vec![true, false], "{:?}", blocks[0].writes);
    let ls = multi[0];
    assert_eq!(ls.lanes as usize, boxes.len());
    assert_eq!(ls.writes.len(), 2);
    // The rate is computed once per lane: two `*` for r, `-r`, `-c`, `exp`,
    // `* kb`, two `+`, `max`, the final `-`. `0.25 * t` reads no box, so it
    // runs once outside and every lane reads it.
    assert_eq!(ls.micro.len(), 10, "{:?}", ls.micro);
    let kinds: Vec<LaneKind> = ls.inputs.iter().map(|i| i.kind).collect();
    assert_eq!(
        kinds,
        vec![LaneKind::State, LaneKind::State, LaneKind::Param],
        "{:?}",
        ls.inputs
    );
    assert!(
        ls.inputs.iter().any(|i| matches!(i.ix, LaneIx::Table(_))),
        "the off-grid state breaks one input's spacing"
    );
    assert!(
        !prog
            .instrs
            .iter()
            .any(|i| matches!(i, Instr::DyWrite { .. })),
        "every derivative is written by a lane program"
    );
}

/// Enough boxes for the folded strip loop (`exec/lane_fold.rs`), and not a
/// whole number of strips, with every kind of chain and operand it handles:
/// products led by a shared scalar, `-` and `/` chains, a negated value read
/// by two folds and a negated fold result, a sum that becomes a unit-step
/// derivative and one whose value is also read elsewhere, micro-ops no fold
/// covers (`exp`, `max`), and inputs read in place, through a table (the
/// off-grid `a_050x` breaks `a`'s spacing) and per lane from parameters.
#[test]
fn ab_folded_lane_strips() {
    let boxes = 101;
    let mut vars = serde_json::Map::new();
    let mut eqs: Vec<serde_json::Value> = Vec::new();
    vars.insert("k1".into(), json!({"type": "parameter", "default": 0.7}));
    vars.insert("k2".into(), json!({"type": "parameter", "default": 1.3}));
    for b in 0..boxes {
        let [a, c, e, f, kb] = ["a", "c", "e", "f", "kb"].map(|v| format!("{v}_{b:03}"));
        for v in [&a, &c, &e, &f] {
            vars.insert(v.clone(), json!({"type": "unknown"}));
        }
        vars.insert(
            kb.clone(),
            json!({"type": "parameter", "default": 0.5 + 0.01 * b as f64}),
        );
        let r1 = json!({"op": "*", "args": ["k1", a, c]});
        let r2 = json!({"op": "/", "args": [kb, c]});
        let nr1 = json!({"op": "-", "args": [r1]});
        eqs.push(json!({"lhs": {"op": "D", "args": [a], "wrt": "t"},
            "rhs": {"op": "+", "args": [nr1, r2, {"op": "exp", "args": [{"op": "-", "args": [c]}]}]}}));
        eqs.push(json!({"lhs": {"op": "D", "args": [c], "wrt": "t"},
            "rhs": {"op": "-", "args": [{"op": "-", "args": [r1, {"op": "max", "args": [c, 0.5]}]}, e]}}));
        eqs.push(json!({"lhs": {"op": "D", "args": [e], "wrt": "t"},
            "rhs": {"op": "/", "args": [{"op": "/", "args": [{"op": "-", "args": [{"op": "*", "args": [a, e]}]}, kb]}, "k2"]}}));
        eqs.push(json!({"lhs": {"op": "D", "args": [f], "wrt": "t"},
            "rhs": {"op": "+", "args": [nr1, {"op": "*", "args": [r2, "k2", f]}]}}));
    }
    vars.insert("a_050x".into(), json!({"type": "unknown"}));
    eqs.push(json!({"lhs": {"op": "D", "args": ["a_050x"], "wrt": "t"},
        "rhs": {"op": "*", "args": ["a_050x", "k1"]}}));
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_folded_lanes"},
        "models": {"M": {"variables": vars, "equations": eqs}}
    });
    let prog = ab_check(doc, 0.1, 2.0);
    let ls = prog
        .lanes
        .iter()
        .find(|ls| ls.lanes as usize == boxes)
        .expect("the boxes run as one lane program");
    assert!(
        ls.inputs.iter().any(|i| matches!(i.ix, LaneIx::Table(_))),
        "{:?}",
        ls.inputs
    );
    assert!(
        ls.inputs
            .iter()
            .any(|i| i.kind == LaneKind::State && matches!(i.ix, LaneIx::Affine { step: 1, .. })),
        "{:?}",
        ls.inputs
    );
    assert!(ls.inputs.iter().any(|i| i.kind == LaneKind::Param));
}

// ---------------------------------------------------------------------------
// Structural invariants.
// ---------------------------------------------------------------------------

/// Slab coloring invariants: dedicated storages are never shared; recycled
/// storages are only shared by slots with disjoint (or def-touching,
/// alias-safe) live intervals; every colored slot has storage.
#[test]
fn coloring_invariants() {
    let n = 8;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_coloring"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [
                d_eq_with_rhs("u", n, json!({"op": "faq", "args": [], "output_idx": ["i"],
                    "reduce": "+",
                    "ranges": {"i": [1, n], "k": [-1, 1]},
                    "expr": {"op": "*", "args": [
                        {"op": "ifelse", "args": [{"op": "==", "args": ["k", 0]}, -2, 1]},
                        {"op": "sin", "args": [ix("u", vec![json!({"op": "+", "args": ["i", "k"]})])]}
                    ]}}))
            ]
        }}
    });
    let compiled = compile(doc);
    // The unfused program: this test pins the (shared) slab-coloring logic,
    // and needs enough surviving intermediates to actually recycle (the fused
    // program of this small fixture collapses to a couple of groups).
    let (prog, report) = taped(compiled.build_tape_opts(&HashSet::new(), None));
    assert!(report.fallbacks.is_empty());

    // def / last-use per slot (linear order, re-defs count as uses).
    let mut def = vec![usize::MAX; prog.tables.slots.len()];
    let mut last = vec![0usize; prog.tables.slots.len()];
    for (i, ins) in prog.instrs.iter().enumerate() {
        ins.for_each_def(&prog.slot_tables(), |o| {
            if def[o as usize] == usize::MAX {
                def[o as usize] = i;
            } else {
                last[o as usize] = last[o as usize].max(i);
            }
        });
        ins.for_each_read(&prog.slot_tables(), |s| {
            last[s as usize] = last[s as usize].max(i);
        });
    }
    // Group slots by storage.
    let mut by_storage: HashMap<u32, Vec<usize>> = HashMap::new();
    for (s, d) in prog.tables.slots.iter().enumerate() {
        if def[s] != usize::MAX {
            assert_ne!(d.storage, u32::MAX, "defined slot {s} must be colored");
            by_storage.entry(d.storage).or_default().push(s);
        }
    }
    let mut recycled_any = false;
    for (st, slots) in by_storage {
        let sd = &prog.slab.storages[st as usize];
        for &s in &slots {
            assert!(prog.tables.slots[s].elems() <= sd.elems);
        }
        if sd.dedicated {
            assert_eq!(slots.len(), 1, "dedicated storage {st} shared");
            continue;
        }
        if slots.len() > 1 {
            recycled_any = true;
        }
        // Pairwise: live intervals may only touch where one dies at the
        // other's def (alias-safe reuse).
        for (ai, &a) in slots.iter().enumerate() {
            for &b in &slots[ai + 1..] {
                let (a0, a1) = (def[a], last[a].max(def[a]));
                let (b0, b1) = (def[b], last[b].max(def[b]));
                let (last, first, end, start) = if a0 <= b0 {
                    (a, b, a1, b0)
                } else {
                    (b, a, b1, a0)
                };
                assert!(end <= start, "storage {st}: slots {a} and {b} overlap");
                if end == start {
                    assert!(prog.instrs[start].may_overwrite_source());
                    assert_eq!(
                        prog.tables.slots[last].elems(),
                        prog.tables.slots[first].elems()
                    );
                }
            }
        }
    }
    assert!(recycled_any, "the coloring must actually recycle something");
    // Slab totals agree with the storage list.
    let sum: usize = prog.slab.storages.iter().map(|s| s.elems).sum();
    assert_eq!(sum, prog.slab.total_elems);
}

/// Successive rules over two vertical grids can share a buffer even though
/// their lifted array shapes differ. Both tapes still agree with the oracle.
#[test]
fn coloring_recycles_different_column_sizes() {
    let nx = 8;
    let ny = 6;
    let rhs = |var: &str, axis: &str, levels: usize| {
        let cell = ix(var, vec![json!("x"), json!("y"), json!(axis)]);
        // Both terms are live at the addition, even when the FAQ supplies
        // the derivative's output loop directly.
        let expr = json!({"op": "+", "args": [
            {"op": "sin", "args": [cell]},
            {"op": "cos", "args": [cell]}
        ]});
        json!({"op": "faq", "args": [], "output_idx": ["x", "y", axis],
            "ranges": {"x": [1, nx], "y": [1, ny], (axis): [1, levels]},
            "expr": expr})
    };
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_column_sizes"},
        "index_sets": {
            "x": {"kind": "interval", "size": nx},
            "y": {"kind": "interval", "size": ny},
            "layer": {"kind": "interval", "size": 4},
            "level": {"kind": "interval", "size": 5}
        },
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["x", "y", "layer"]},
                "v": {"type": "unknown", "shape": ["x", "y", "level"]}
            },
            "equations": [
                {"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": rhs("u", "layer", 4)},
                {"lhs": {"op": "D", "args": ["v"], "wrt": "t"}, "rhs": rhs("v", "level", 5)}
            ]
        }}
    });
    // Inspect the unfused build too: fusion may eliminate a buffer entirely.
    let compiled = compile(doc.clone());
    let (prog, _) = taped(compiled.build_tape_opts(&HashSet::new(), None));
    let mut sizes_by_storage: HashMap<u32, HashSet<usize>> = HashMap::new();
    for slot in &prog.tables.slots {
        if slot.storage != u32::MAX {
            sizes_by_storage
                .entry(slot.storage)
                .or_default()
                .insert(slot.elems());
        }
    }
    assert_eq!(
        sizes_by_storage
            .values()
            .filter(|sizes| sizes.contains(&(nx * ny * 4)) && sizes.contains(&(nx * ny * 5)))
            .count(),
        2
    );
    assert_eq!(prog.slab.recycled_elems, 2 * nx * ny * 5);
    ab_check(doc, -2.0, 2.0);
}

/// Value numbering must collapse a subtree repeated within one scope to ONE
/// instruction sequence, and must NOT collapse across contraction tuples
/// (each tuple is a fresh scope with different bound `k`).
#[test]
fn value_numbering_scope_behaviour() {
    let n = 6;
    // d(u) repeated twice in one map body: lowered once.
    let d = json!({"op": "-", "args": [ix("u", vec![json!("i")]),
                                       ix("u", vec![json!({"op": "-", "args": ["i", 1]})])]});
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_vn"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [
                d_eq("u", n, json!({"op": "*", "args": [d, d]}))
            ]
        }}
    });
    let compiled = compile(doc);
    let (prog, report) = taped(compiled.build_tape(&HashSet::new()));
    assert!(report.fallbacks.is_empty());
    assert!(
        report.vn_scope_hits + report.vn_hoist_hits >= 1,
        "the repeated subtree must hit the value numbering"
    );
    // Exactly one subtraction of the two gathers (plus none duplicated): count
    // Bin(Sub) instructions (plain or fused) — 1 for d (shared), not 2.
    let subs = count_where(
        &prog,
        |i| matches!(i, Instr::Bin { op, .. } if *op == super::super::BinCode::Sub),
    ) + prog
        .fused
        .iter()
        .flat_map(|fs| fs.micro.iter())
        .filter(|m| matches!(m, MicroOp::Bin { op, .. } if *op == super::super::BinCode::Sub))
        .count();
    assert_eq!(subs, 1, "repeated subtree must be lowered once");
}

/// The tape build must not perturb the production path: building a tape and
/// then evaluating the RHS gives the same bits as never building one.
#[test]
fn tape_build_is_side_effect_free() {
    let n = 6;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_pure_build"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [
                d_eq("u", n, json!({"op": "*", "args": [2.0, ix("u", vec![json!("i")])]}))
            ]
        }}
    });
    let compiled = compile(doc);
    let state = seeded_state(n as usize, 3, -1.0, 1.0);
    let (before, _) = compiled.debug_eval_rhs(&state, 0.0, &HashMap::new());
    let _ = compiled.build_tape(&HashSet::new());
    let (after, _) = compiled.debug_eval_rhs(&state, 0.0, &HashMap::new());
    for (a, b) in before.iter().zip(after.iter()) {
        assert_eq!(a.to_bits(), b.to_bits());
    }
}

/// Sanity: the reference executor materializes exports as arrays the
/// interpreter would produce (0-d for scalars).
#[test]
fn exports_materialize_as_observed_arrays() {
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_export_shape"},
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown"},
                "s": {"type": "unknown"}
            },
            "equations": [
                {"lhs": "s", "rhs": {"op": "*", "args": [2.0, "x"]}},
                {"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                 "rhs": {"op": "neg", "args": ["s"]}}
            ]
        }}
    });
    let compiled = compile(doc);
    let (prog, report) = taped(compiled.build_tape(&HashSet::new()));
    assert!(report.fallbacks.is_empty(), "{:?}", report.fallbacks);
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let state = vec![1.5];
    let mut dy = vec![0.0f64];
    let run = run_reference(&prog, &compiled, &state, &param_vec, 0.0, &mut dy);
    assert_eq!(dy[0].to_bits(), (-3.0f64).to_bits());
    let s = run.obs.get("M.s").expect("s exported");
    assert_eq!(s.ndim(), 0);
    assert_eq!(s[ndarray::IxDyn(&[])].to_bits(), 3.0f64.to_bits());
    // The slot value backing the export is the scalar 3.0.
    let (_, slot) = prog
        .exports
        .iter()
        .find(|(n, _)| n == "M.s")
        .expect("export");
    match &run.slots[*slot as usize] {
        Some(RefVal::Scalar(v)) => assert_eq!(v.to_bits(), 3.0f64.to_bits()),
        other => panic!("unexpected export slot value {other:?}"),
    }
}

/// Forward prefix scans (inclusive `<=` and exclusive `<`) and reverse ones
/// (`>=`, `>`, folded from the top), compiled as the whole-plane running fold
/// — bit-identical to the per-cell sweep the production `eval_faq` runs for
/// these.
#[test]
fn ab_prefix_scan_observeds() {
    let (ni, nk) = (4, 5);
    let scan_obs = |cmp: &str| {
        json!({"op": "faq", "args": [], "output_idx": ["i", "k"],
            "reduce": "+",
            "ranges": {"i": [1, ni], "k": [1, nk], "m": [1, nk]},
            "filter": {"op": cmp, "args": ["m", "k"]},
            "expr": {"op": "*", "args": [0.3, {"op": "index", "args": ["u", "i", "m"]}]}})
    };
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_scan"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i", "k"]},
                "P": {"type": "unknown", "shape": ["i", "k"]},
                "Q": {"type": "unknown", "shape": ["i", "k"]},
                "R": {"type": "unknown", "shape": ["i", "k"]},
                "S": {"type": "unknown", "shape": ["i", "k"]}
            },
            "equations": [
                {"lhs": "P", "rhs": scan_obs("<=")},
                {"lhs": "Q", "rhs": scan_obs("<")},
                {"lhs": "R", "rhs": scan_obs(">=")},
                {"lhs": "S", "rhs": scan_obs(">")},
                {
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i", "k"],
                            "expr": {"op": "D", "args": [
                                {"op": "index", "args": ["u", "i", "k"]}], "wrt": "t"},
                            "ranges": {"i": [1, ni], "k": [1, nk]}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i", "k"],
                            "ranges": {"i": [1, ni], "k": [1, nk]},
                            "expr": {"op": "+", "args": [
                                {"op": "*", "args": [-0.1,
                                    {"op": "index", "args": ["P", "i", "k"]}]},
                                {"op": "*", "args": [0.05,
                                    {"op": "index", "args": ["Q", "i", "k"]}]},
                                {"op": "*", "args": [0.07,
                                    {"op": "index", "args": ["R", "i", "k"]}]},
                                {"op": "*", "args": [-0.03,
                                    {"op": "index", "args": ["S", "i", "k"]}]}
                            ]}}
                }
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    // Each scan is ONE `Scan` over its whole box (an instruction, or a
    // micro-op of the fused group that computes its source), with no
    // per-step writes.
    assert_eq!(
        opcount(&prog, "Scan") + scan_micro_ops(&prog),
        4,
        "one Scan per scan observed"
    );
    assert_eq!(opcount(&prog, "Region"), 0, "no per-step region writes");
}

/// A scan whose output index runs over a different interval from the
/// contracted one, as a cumulative integral from the cells onto the
/// interfaces does (`F[k] = Σ_{m < k} f[m]`, `k` over `N + 1` nodes): one
/// running fold over the contracted interval plus a gather that places it,
/// bit-identical to the oracle's filtered per-cell fold, and never the
/// triangular `[k, m]` box.
fn offset_scan_doc(
    (a, cmp, b): (&str, &str, &str),
    reduce: &str,
    (k_lo, k_hi): (i64, i64),
    nk: i64,
    ni: i64,
) -> serde_json::Value {
    let nout = k_hi - k_lo + 1;
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_offset_scan"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i", "m"]},
                "F": {"type": "unknown", "shape": ["i", "kn"]}
            },
            "equations": [
                {"lhs": "F", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "k"],
                    "reduce": reduce,
                    "ranges": {"i": [1, ni], "k": [k_lo, k_hi], "m": [1, nk]},
                    "filter": {"op": cmp, "args": [a, b]},
                    "expr": {"op": "*", "args": [
                        {"op": "+", "args": [0.3, {"op": "*", "args": [0.01, "m"]}]},
                        {"op": "index", "args": ["u", "i", "m"]}]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i", "m"],
                    "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "i", "m"]}],
                        "wrt": "t"},
                    "ranges": {"i": [1, ni], "m": [1, nk]}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["i", "m"],
                    "ranges": {"i": [1, ni], "m": [1, nk]},
                    "expr": {"op": "*", "args": [-0.1, {"op": "-", "args": [
                        {"op": "index", "args": ["F", "i",
                            {"op": "min", "args": [nout, {"op": "+", "args": ["m", 1]}]}]},
                        {"op": "index", "args": ["F", "i", "m"]}]}]}}}
            ]
        }}
    })
}

#[test]
fn ab_offset_prefix_scans() {
    let nk = 6;
    // Each window spelled both ways round: `m < k` and `k > m` alike.
    for cmp in [
        ("m", "<", "k"),
        ("m", "<=", "k"),
        ("m", ">", "k"),
        ("m", ">=", "k"),
        ("k", ">", "m"),
        ("k", ">=", "m"),
        ("k", "<", "m"),
        ("k", "<=", "m"),
    ] {
        // Interfaces (one more output row than terms), a window starting
        // below the terms, and one ending inside them.
        for range in [(1, nk + 1), (-1, nk + 2), (2, nk - 2)] {
            let prog = ab_check(offset_scan_doc(cmp, "+", range, nk, 3), -2.0, 2.0);
            assert_eq!(
                opcount(&prog, "Scan") + scan_micro_ops(&prog),
                1,
                "[{cmp:?} {range:?}] one running fold"
            );
            let widest = prog
                .tables
                .slots
                .iter()
                .map(|s| s.elems())
                .max()
                .unwrap_or(0);
            assert!(
                widest <= 3 * (nk as usize + 4),
                "[{cmp:?} {range:?}] a slot of {widest} cells: lowered as the triangular box"
            );
        }
    }
    // The strict maximum places -inf in the empty first window.
    for cmp in ["<", "<="] {
        let prog = ab_check(
            offset_scan_doc(("m", cmp, "k"), "max", (1, nk + 1), nk, 3),
            -2.0,
            2.0,
        );
        assert_eq!(opcount(&prog, "Scan") + scan_micro_ops(&prog), 1);
    }
}

/// A body that reads the output index is different at each cell, so no fold
/// runs through the cells, whichever field of a node the read is in.
#[test]
fn a_body_that_reads_the_cell_is_no_prefix_scan() {
    let at = |p: serde_json::Value| ix("x", vec![p]);
    let call = |w: serde_json::Value| {
        json!({"op": "apply_operator", "args": [], "name": "f",
               "bindings": {"p": at(json!("j")), "w": w}})
    };
    let inner = |range: serde_json::Value| {
        json!({"op": "faq", "args": [], "output_idx": [], "ranges": {"m": range},
               "expr": at(json!("j"))})
    };
    let names = [["i".to_string()], ["j".to_string()]];
    let filter = serde_json::from_value(json!({"op": "<=", "args": ["j", "i"]})).unwrap();
    for (body, scans) in [
        (call(json!(2)), true),
        (call(json!("i")), false),
        (
            json!({"op": "faq", "args": [], "output_idx": [], "ranges": {"i": [1, 2]},
                   "expr": call(json!("i"))}),
            true,
        ),
        (call(at(json!("i"))), false),
        (call(call(json!("i"))), false),
        (inner(json!({"from": "members", "of": ["j"]})), true),
        (inner(json!({"from": "members", "of": ["i"]})), false),
    ] {
        let expr = serde_json::from_value(body.clone()).unwrap();
        let found = super::super::eval::detect_offset_prefix_scan(
            &names[0],
            &names[1],
            Some(&[(1, 5)]),
            &expr,
            Some(&filter),
        );
        assert_eq!(found.is_some(), scans, "{body}");
    }
}

#[test]
fn clipped_offset_prefix_scan_broadcasts_the_full_suffix() {
    let n = 32;
    let mut doc = offset_scan_doc(("m", ">=", "k"), "+", (1, 2 * n + 1), 2 * n, 3);
    doc["models"]["M"]["equations"][0]["rhs"]["ranges"]["m"] = json!([n + 1, 2 * n]);
    let prog = ab_check(doc, -2.0, 2.0);
    assert_eq!(opcount(&prog, "Scan") + scan_micro_ops(&prog), 1);
    let placement: Vec<_> = prog
        .tables
        .plans
        .iter()
        // The fused tape may reverse the physical axis order.
        .filter_map(|p| {
            p.src_origin
                .iter()
                .position(|&lo| lo == n + 1)
                .map(|ax| (p, ax))
        })
        .collect();
    assert!(
        placement
            .iter()
            .any(|&(p, ax)| !p.mapped[ax] && p.shape[ax] == n as usize)
    );
    assert!(
        placement
            .iter()
            .map(|&(p, ax)| p.segs[ax].len())
            .sum::<usize>()
            <= 2,
        "placement needs at most one segment per run"
    );
}

/// A `makearray` whose region value is a forward prefix scan (issue #533,
/// the column-integral shape: the running sum on the interfaces below the
/// top and the column total, or a zero, on the remaining one; or the reverse
/// scan to the top). The region lowers to the O(N) running fold, never the
/// filtered triangular box.
pub(super) fn makearray_scan_doc(n: i64, ni: i64, variant: &str) -> serde_json::Value {
    // `ni == 0` is the 1-D column; otherwise `ni` columns with the scan on
    // the second (non-leading) axis.
    let two_d = ni > 0;
    let at = |var: &str, k: serde_json::Value| {
        if two_d {
            json!({"op": "index", "args": [var, "i", k]})
        } else {
            json!({"op": "index", "args": [var, k]})
        }
    };
    let term = json!({"op": "*", "args": [at("u", json!("j")), at("dz", json!("j"))]});
    let (out_idx, ranges, total_out, total_ranges) = if two_d {
        (
            json!(["i", "k"]),
            json!({"i": [1, ni], "k": [1, n], "j": [1, n]}),
            json!(["i"]),
            json!({"i": [1, ni], "j": [1, n]}),
        )
    } else {
        (
            json!(["k"]),
            json!({"k": [1, n], "j": [1, n]}),
            json!([]),
            json!({"j": [1, n]}),
        )
    };
    let scan = |cmp: &str| {
        json!({"op": "faq", "args": [], "output_idx": out_idx, "reduce": "+",
            "ranges": ranges, "filter": {"op": cmp, "args": ["j", "k"]}, "expr": term})
    };
    let total = json!({"op": "faq", "args": [], "output_idx": total_out, "reduce": "+",
        "ranges": total_ranges, "expr": term});
    let region = |lo: i64, hi: i64| {
        if two_d {
            json!([[1, ni], [lo, hi]])
        } else {
            json!([[lo, hi]])
        }
    };
    let f = match variant {
        // Interfaces 1..n hold the exclusive scan, n+1 the total.
        "from_bottom" => json!({"op": "makearray", "args": [],
            "regions": [region(1, n), region(n + 1, n + 1)],
            "values": [scan("<"), total]}),
        // Interfaces 1..n hold the reverse (suffix) scan, n+1 zero.
        "to_top" => json!({"op": "makearray", "args": [],
            "regions": [region(1, n), region(n + 1, n + 1)],
            "values": [scan(">="), 0.0]}),
        // Interface 1 holds zero, 2..n+1 the inclusive scan.
        "shifted" => json!({"op": "makearray", "args": [],
            "regions": [region(1, 1), region(2, n + 1)],
            "values": [0.0, scan("<=")]}),
        _ => unreachable!(),
    };
    let shape = |k: &str| if two_d { json!(["i", k]) } else { json!([k]) };
    let d_lhs = if two_d {
        json!({"op": "faq", "args": [], "output_idx": ["i", "k"],
            "expr": {"op": "D", "args": [at("u", json!("k"))], "wrt": "t"},
            "ranges": {"i": [1, ni], "k": [1, n]}})
    } else {
        json!({"op": "faq", "args": [], "output_idx": ["k"],
            "expr": {"op": "D", "args": [at("u", json!("k"))], "wrt": "t"},
            "ranges": {"k": [1, n]}})
    };
    let mut rhs_ranges = json!({"k": [1, n]});
    if two_d {
        rhs_ranges["i"] = json!([1, ni]);
    }
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_makearray_scan"},
        "index_sets": {
            "i": {"kind": "interval", "size": ni.max(1)},
            "k": {"kind": "interval", "size": n},
            "kn": {"kind": "interval", "size": n + 1}
        },
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": shape("k")},
                "dz": {"type": "unknown", "shape": shape("k")},
                "F": {"type": "unknown", "shape": shape("kn")}
            },
            "equations": [
                {"lhs": "dz", "rhs": {"op": "faq", "args": [], "output_idx": out_idx.clone(),
                    "ranges": rhs_ranges.clone(),
                    "expr": {"op": "+", "args": [0.5, {"op": "*", "args": [0.01, "k"]}]}}},
                {"lhs": "F", "rhs": f},
                {"lhs": d_lhs,
                 "rhs": {"op": "faq", "args": [], "output_idx": out_idx, "ranges": rhs_ranges,
                    "expr": {"op": "*", "args": [-0.1, {"op": "-", "args": [
                        at("F", json!({"op": "+", "args": ["k", 1]})),
                        at("F", json!("k"))]}]}}}
            ]
        }}
    })
}

#[test]
fn ab_makearray_prefix_scan_region() {
    for variant in ["from_bottom", "to_top", "shifted"] {
        for ni in [0, 3] {
            let n = 7;
            let prog = ab_check(makearray_scan_doc(n, ni, variant), -2.0, 2.0);
            assert_eq!(
                opcount(&prog, "Scan") + scan_micro_ops(&prog),
                scans_of(variant),
                "[{variant}, ni={ni}] the scan region is one running fold"
            );
            // The consumer reads the scans, so the derivative path never
            // assembles the array (only its export does).
            let cont = prog.section_range(Cadence::Continuous);
            let rhs = &prog.instrs[cont.start..cont.start + prog.n_rhs as usize];
            let assembles = rhs
                .iter()
                .filter(|i| matches!(i, Instr::Assemble { .. }))
                .count();
            assert_eq!(
                assembles,
                usize::from(variant == "shifted"),
                "[{variant}, ni={ni}]"
            );
        }
    }
}

/// Over enough columns, a reverse scan's group visits its rows from the
/// top, and both reverse scans of the to-top shape fold inside the
/// consumer's group.
#[test]
fn ab_reverse_scans_fuse_over_many_columns() {
    for variant in ["to_top", "from_bottom"] {
        let prog = ab_check(makearray_scan_doc(6, 40, variant), -2.0, 2.0);
        assert_eq!(
            opcount(&prog, "Scan"),
            0,
            "[{variant}] every scan is absorbed"
        );
        assert_eq!(scan_micro_ops(&prog), scans_of(variant), "[{variant}]");
        let reversed = prog
            .fused
            .iter()
            .filter(|f| f.rows_reversed().is_some())
            .count();
        assert_eq!(reversed, usize::from(variant == "to_top"), "[{variant}]");
    }
}

/// The region's slab stays O(N): the triangular box would hold N^2 cells.
#[test]
fn makearray_prefix_scan_region_is_linear_in_the_column() {
    let n = 3000;
    for variant in ["from_bottom", "to_top", "shifted"] {
        let compiled = compile(makearray_scan_doc(n, 0, variant));
        let (prog, _) = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg())));
        let widest = prog
            .tables
            .slots
            .iter()
            .map(|s| s.elems())
            .max()
            .unwrap_or(0);
        assert!(
            widest <= n as usize + 1,
            "[{variant}] a slot of {widest} cells: the scan was lowered as a box"
        );
        assert_eq!(
            opcount(&prog, "Scan") + scan_micro_ops(&prog),
            scans_of(variant)
        );
    }
}

/// Running folds in [`makearray_scan_doc`]'s program: the region's scan
/// alone. The consumer's read one row up is that scan combined with the
/// term (`scan_shift`), or for the to-top shape the reverse exclusive scan
/// the region's inclusive one is split into; the shifted shape's starts on
/// its zero row and reads the assembled array.
fn scans_of(_variant: &str) -> usize {
    1
}

/// A column of build-time values `w[k]` read over every column of
/// `u[i, k]`: by a product with the state, or (`"dy"`) as the derivative
/// itself.
fn broadcast_const_doc(reader: &str) -> serde_json::Value {
    let wk = json!({"op": "index", "args": ["w", "k"]});
    let rhs = match reader {
        "product" => json!({"op": "*", "args": [wk, {"op": "index", "args": ["u", "i", "k"]}]}),
        "dy" => wk,
        _ => unreachable!(),
    };
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_broadcast_const"},
        "index_sets": {
            "i": {"kind": "interval", "size": 20},
            "k": {"kind": "interval", "size": 5}
        },
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i", "k"]},
                "w": {"type": "unknown", "shape": ["k"]}
            },
            "equations": [
                {"lhs": "w", "rhs": {"op": "faq", "args": [], "output_idx": ["k"],
                    "ranges": {"k": [1, 5]},
                    "expr": {"op": "+", "args": [0.5, {"op": "*", "args": [0.01, "k"]}]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i", "k"],
                    "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "i", "k"]}],
                        "wrt": "t"},
                    "ranges": {"i": [1, 20], "k": [1, 5]}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["i", "k"],
                    "ranges": {"i": [1, 20], "k": [1, 5]}, "expr": rhs}}
            ]
        }}
    })
}

/// A broadcast of a build-time value moves to the call only where its
/// reader's fused group reads the small source in its place (`sink`): read
/// by arithmetic over its box, it leaves the build-time section and folds
/// into the reader's group; read whole by a `DyWrite`, it would be a gather
/// writing the whole box on every call, so it stays where it runs once.
#[test]
fn ab_const_broadcast_sinks_only_into_a_fusing_reader() {
    for reader in ["product", "dy"] {
        let prog = ab_check(broadcast_const_doc(reader), -2.0, 2.0);
        let gathers = |c: Cadence| {
            prog.instrs[prog.section_range(c)]
                .iter()
                .filter(|i| matches!(i, Instr::Gather { .. }))
                .count()
        };
        let (build, call) = (gathers(Cadence::Const), gathers(Cadence::Continuous));
        if reader == "product" {
            assert_eq!((build, call), (0, 0), "[{reader}] the broadcast folds");
            let folded = prog
                .fused
                .iter()
                .flat_map(|f| &f.inputs)
                .any(|inp| inp.shifted_ix.is_some() || inp.gather.is_some());
            assert!(folded, "[{reader}] read in the reader's group");
        } else {
            assert_eq!((build, call), (1, 0), "[{reader}] the broadcast stays");
        }
    }
}

#[test]
fn broadcast_with_readers_in_separate_groups_keeps_setup_cadence() {
    let mut doc = broadcast_const_doc("product");
    let read_w = json!({"op": "index", "args": ["w", "k"]});
    let read_u = json!({"op": "index", "args": ["u", "i", "k"]});
    let rhs = &mut doc["models"]["M"]["equations"][1]["rhs"]["expr"];
    *rhs = json!({"op": "+", "args": [
        rhs.clone(),
        {"op": "*", "args": [
            {"op": "ifelse", "args": [
                {"op": ">", "args": ["t", 0]},
                read_u.clone(),
                {"op": "-", "args": [read_u]}
            ]},
            read_w
        ]}
    ]});
    let prog = ab_check(doc, -2.0, 2.0);
    let broadcasts = |cadence| {
        prog.instrs[prog.section_range(cadence)]
            .iter()
            .filter(|i| {
                matches!(i, Instr::Gather { plan, .. }
                if prog.tables.plans[*plan as usize].mapped.iter().any(|&m| !m))
            })
            .count()
    };
    assert_eq!(broadcasts(Cadence::Const), 1);
    assert_eq!(broadcasts(Cadence::Continuous), 0);
}

#[test]
fn restoring_broadcast_twins_shares_one_setup_buffer() {
    let mut prog = ab_check(broadcast_const_doc("dy"), -2.0, 2.0);
    let pc = prog
        .section_range(Cadence::Const)
        .find(|&i| matches!(prog.instrs[i], Instr::Gather { .. }))
        .expect("the build materializes a const broadcast");
    let gather = prog.instrs.remove(pc);
    let Instr::Gather { src, plan, out } = gather else {
        unreachable!()
    };
    let provenance = prog.provenance.remove(pc);
    prog.n_const -= 1;
    let start = prog.section_range(Cadence::Continuous).start;
    prog.instrs.insert(start, gather);
    prog.provenance.insert(start, provenance);
    prog.n_rhs += 1;
    prog.tables.slots[out as usize].cadence = Cadence::Continuous;

    // Stand in for a second materialization surviving fusion in the output
    // partition, with one reader that must switch back to the original slot.
    let twin = prog.tables.slots.len() as SlotId;
    let desc = prog.tables.slots[out as usize].clone();
    prog.tables.slots.push(desc.clone());
    let observed = prog.tables.slots.len() as SlotId;
    prog.tables.slots.push(desc);
    prog.instrs.extend([
        Instr::Gather {
            src,
            plan,
            out: twin,
        },
        Instr::Copy {
            a: Operand::Slot(twin),
            out: observed,
        },
    ]);
    prog.provenance.extend([provenance; 2]);
    let origin = super::sink::BroadcastOrigin {
        cadence: Cadence::Const,
        out,
    };
    super::sink::restore_unfused_broadcasts(
        &mut prog,
        &[(out, origin), (twin, origin)].into_iter().collect(),
    );

    let setups = &prog.instrs[prog.section_range(Cadence::Const)];
    assert_eq!(
        setups
            .iter()
            .filter(|i| matches!(i, Instr::Gather { .. }))
            .count(),
        1
    );
    assert!(
        matches!(prog.instrs.last(), Some(Instr::Copy { a: Operand::Slot(s), .. }) if *s == out)
    );
    assert_eq!(prog.tables.slots[out as usize].cadence, Cadence::Const);
    assert_eq!(DefUse::of(&prog).n_defs[twin as usize], 0);
}

#[test]
fn two_rules_share_one_literal_operator_buffer_across_boxes() {
    let table = vec![5.0, 8.0, 13.0];
    let tendency = |state: &str, i: &str| {
        json!({
            "lhs": {"op": "faq", "args": [], "output_idx": [i],
                "ranges": {i: [1, 3]},
                "expr": {"op": "D", "args": [{"op": "index", "args": [state, i]}], "wrt": "t"}},
            "rhs": {"op": "faq", "args": [], "output_idx": [i],
                "ranges": {i: [1, 3]},
                "expr": {"op": "*", "args": [
                    {"op": "index", "args": [
                        {"op": "apply_operator", "args": [], "name": "table", "bindings": {}}, i]},
                    {"op": "index", "args": [state, i]}
                ]}}
        })
    };
    let prog = ab_check(
        json!({
            "esm": "2.6.0",
            "metadata": {"name": "SharedOperatorLiteral"},
            "index_sets": {"x": {"kind": "interval", "size": 3}},
            "models": {"M": {
                "variables": {
                    "u": {"type": "unknown", "shape": ["x"], "default": 1.0},
                    "v": {"type": "unknown", "shape": ["x"], "default": 1.0}
                },
                "operators": {"table": {"params": [], "body":
                    {"op": "const", "args": [], "value": table}}},
                "equations": [tendency("u", "i"), tendency("v", "j")]
            }}
        }),
        -2.0,
        2.0,
    );
    assert_eq!(
        prog.tables
            .const_data
            .iter()
            .filter(|d| d.values.as_slice() == table)
            .count(),
        1
    );
}

/// A reverse window whose body reads the output index is not a scan, but
/// still folds each cell's suffix from the top (esm-spec §4.3.1): a reverse
/// `Reduce` over the promoted box, matching the interpreter's descending
/// per-cell fold bit for bit.
#[test]
fn a_reverse_window_that_is_not_a_scan_folds_from_the_top() {
    let n = 9;
    let body_box = json!({"op": "*", "args": [{"op": "index", "args": ["u", "m"]}, "i"]});
    let body_mixed = json!({"op": "*", "args": [
        {"op": "index", "args": ["u", {"op": "+", "args": [{"op": "-", "args": ["m", "i"]}, 1]}]},
        {"op": "+", "args": ["i", 0.25]}]});
    for (cmp, body) in [(">=", &body_box), (">", &body_box), (">=", &body_mixed)] {
        let doc = json!({
            "esm": "2.0.0",
            "metadata": {"name": "tape_reverse_window"},
            "models": {"M": {
                "variables": {
                    "u": {"type": "unknown", "shape": ["i"]},
                    "R": {"type": "unknown", "shape": ["i"]}
                },
                "equations": [
                    {"lhs": "R", "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                        "reduce": "+", "ranges": {"i": [1, n], "m": [1, n]},
                        "filter": {"op": cmp, "args": ["m", "i"]},
                        "expr": body}},
                    d_eq("u", n, json!({"op": "neg", "args": [
                        {"op": "index", "args": ["R", "i"]}]}))
                ]
            }}
        });
        let prog = ab_check(doc, -3.0, 3.0);
        let reverse_reduces =
            count_where(&prog, |i| matches!(i, Instr::Reduce { reverse: true, .. }));
        assert!(reverse_reduces > 0, "{cmp} {body}");
    }
}

/// Absorbed scans (`MicroOp::Scan`) over every fused group.
pub(super) fn scan_micro_ops(prog: &TapeProgram) -> usize {
    prog.fused
        .iter()
        .flat_map(|f| &f.micro)
        .filter(|m| matches!(m, MicroOp::Scan { .. }))
        .count()
}

/// Adjacent face reads close the same column prefix over the horizontal
/// index. The prefix is evaluated once; both vertical subscripts still
/// select their own value, including the clamped first face.
#[test]
fn two_projections_share_the_closed_column_prefix() {
    let u = ix("u", vec![json!("j"), json!("s")]);
    let column = json!({
        "op": "faq", "args": ["u"], "output_idx": ["k"], "ranges": {"k": [1, 8], "s": [1, 8]},
        "reduce": "+", "filter": op("<=", vec![json!("s"), json!("k")]),
        "expr": op("*", vec![u.clone(), plus(u, json!(1))])
    });
    let previous = op("max", vec![json!(1), minus(json!("i"), json!(1))]);
    let diff = minus(idx(column.clone(), &[json!("i")]), idx(column, &[previous]));
    let doc = document(
        "closed_column_prefix",
        json!({"cols": {"kind": "interval", "size": 3}, "lev": {"kind": "interval", "size": 8}}),
        json!({
            "variables": {"u": {"type": "unknown", "shape": ["cols", "lev"]}},
            "equations": [{"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                "rhs": faq(&["j", "i"], json!({"j": [1, 3], "i": [1, 8]}), diff)}]
        }),
    );
    let prog = ab_check(doc, -3.0, 3.0);
    assert_eq!(opcount(&prog, "Scan") + scan_micro_ops(&prog), 1);
}

#[test]
fn closed_faq_reuse_respects_rule_precision() {
    // The filter captures j. The FAQ's children are all leaves, so rebuilding
    // the parsed operators for precision inference still leaves equal closures.
    // The Float32 rule rounds 16_777_217, while the Float64 rule preserves it.
    let column = json!({
        "op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": [1, 2]},
        "expr": 16_777_217, "filter": "j"
    });
    let rhs = faq(
        &["j", "i"],
        json!({"j": [1, 2], "i": [1, 2]}),
        idx(column, &[json!("i")]),
    );
    let file = typed(document(
        "closed_faq_precision",
        json!({"cols": {"kind": "interval", "size": 2}, "lev": {"kind": "interval", "size": 2}}),
        json!({
            "variables": {
                "u32": {"type": "unknown", "shape": ["cols", "lev"], "element_type": "Float32"},
                "u64": {"type": "unknown", "shape": ["cols", "lev"], "element_type": "Float64"}
            },
            "equations": [
                {"lhs": {"op": "D", "args": ["u32"], "wrt": "t"}, "rhs": rhs.clone()},
                {"lhs": {"op": "D", "args": ["u64"], "wrt": "t"}, "rhs": rhs}
            ]
        }),
    ));
    let env = crate::precision_infer::env_of_file(&file).expect("precision environment");
    let annotated = crate::precision_infer::annotated(&file)
        .expect("precision inference")
        .expect("the fixture declares element types");
    let _env = env.enter();
    let compiled = ArrayCompiled::from_file(&annotated).expect("fixture compiles");
    ab(&compiled, &no_params());
}

/// A scan joins the fused group that computes its source, and the scan's
/// readers join it too (the identity read of the scanned observed and its
/// export no longer split the group). Scans longer than the executor's
/// chunk, with chunks that start mid-scan, exercise the carry from one chunk
/// to the next and the restart at each scan's first step; the program's
/// column-major layout puts the scanned axis first, so each lane of the box
/// carries its own running value.
#[test]
fn ab_scan_absorbed_into_its_group() {
    let (ni, nk) = (3, 1100);
    let scan_obs = |cmp: &str| {
        json!({"op": "faq", "args": [], "output_idx": ["i", "k"],
            "reduce": "+",
            "ranges": {"i": [1, ni], "k": [1, nk], "m": [1, nk]},
            "filter": {"op": cmp, "args": ["m", "k"]},
            "expr": {"op": "*", "args": [
                {"op": "index", "args": ["u", "i", "m"]},
                {"op": "index", "args": ["w", "i", "m"]}]}})
    };
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_scan_fused"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i", "k"]},
                "w": {"type": "unknown", "shape": ["i", "k"]},
                "P": {"type": "unknown", "shape": ["i", "k"]},
                "Q": {"type": "unknown", "shape": ["i", "k"]}
            },
            "equations": [
                {"lhs": "w", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "k"],
                    "ranges": {"i": [1, ni], "k": [1, nk]},
                    "expr": {"op": "+", "args": [1.0, {"op": "*", "args": [0.5,
                        {"op": "sin", "args": [{"op": "*", "args": ["i", "k"]}]}]}]}}},
                {"lhs": "P", "rhs": scan_obs("<=")},
                {"lhs": "Q", "rhs": scan_obs("<")},
                {
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i", "k"],
                            "expr": {"op": "D", "args": [
                                {"op": "index", "args": ["u", "i", "k"]}], "wrt": "t"},
                            "ranges": {"i": [1, ni], "k": [1, nk]}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i", "k"],
                            "ranges": {"i": [1, ni], "k": [1, nk]},
                            "expr": {"op": "+", "args": [
                                {"op": "*", "args": [-0.001,
                                    {"op": "index", "args": ["P", "i", "k"]}]},
                                {"op": "*", "args": [0.002,
                                    {"op": "index", "args": ["Q", "i", "k"]}]}
                            ]}}
                }
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    assert_eq!(opcount(&prog, "Scan"), 0, "both scans are absorbed");
    assert_eq!(scan_micro_ops(&prog), 2);
    let cont = prog.section_range(Cadence::Continuous);
    let fused_cont = prog.instrs[cont]
        .iter()
        .filter(|i| matches!(i, Instr::Fused { .. }))
        .count();
    assert_eq!(fused_cont, 1, "the scans and their reader run as one group");
}

/// Last-axis scans run in one loop with their single-use neighbours
/// (`ScanFuse`), which fusion moves next to them: a weighted running sum
/// (`u * w` in front, a scale behind), an exclusive sum, a running product,
/// and a running sum of a scaled running sum (the `* 0.5` between the two
/// joins one of them only). 2500 cells cross several executor chunks, so the
/// carries run from one chunk to the next. The program a solve builds also
/// publishes the scans' observeds, which a fused loop then stores too.
#[test]
fn ab_scan_fused_with_its_neighbours() {
    let n = 2500;
    let ranges = json!({"k": [1, n], "m": [1, n]});
    let scan = |cmp: &str, red: &str, term: serde_json::Value| {
        json!({"op": "faq", "args": [], "output_idx": ["k"], "reduce": red,
            "ranges": ranges, "filter": {"op": cmp, "args": ["m", "k"]}, "expr": term})
    };
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_scan_neighbours"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["k"]},
                "v": {"type": "unknown", "shape": ["k"]},
                "w": {"type": "unknown", "shape": ["k"]},
                "P": {"type": "unknown", "shape": ["k"]},
                "Q": {"type": "unknown", "shape": ["k"]},
                "R": {"type": "unknown", "shape": ["k"]},
                "z": {"type": "unknown", "shape": ["k"]},
                "Z1": {"type": "unknown", "shape": ["k"]},
                "Z2": {"type": "unknown", "shape": ["k"]}
            },
            "equations": [
                {"lhs": "w", "rhs": {"op": "faq", "args": [], "output_idx": ["k"],
                    "ranges": {"k": [1, n]},
                    "expr": {"op": "+", "args": [1.0, {"op": "*", "args": [0.5,
                        {"op": "sin", "args": ["k"]}]}]}}},
                {"lhs": "P", "rhs": scan("<=", "+", json!({"op": "*", "args": [
                    {"op": "index", "args": ["u", "m"]}, {"op": "index", "args": ["w", "m"]}]}))},
                {"lhs": "Q", "rhs": scan("<", "+", json!({"op": "-", "args": [
                    {"op": "index", "args": ["v", "m"]}, 0.25]}))},
                {"lhs": "R", "rhs": scan("<=", "*", json!({"op": "+", "args": [1.0,
                    {"op": "*", "args": [1e-4, {"op": "index", "args": ["v", "m"]}]}]}))},
                // A scan of a scaled scan: the `* 0.5` between them is
                // absorbed behind the first one only.
                {"lhs": "Z1", "rhs": scan("<=", "+", json!({"op": "*", "args": [
                    {"op": "index", "args": ["z", "m"]}, 2.0]}))},
                {"lhs": "Z2", "rhs": scan("<=", "+", json!({"op": "*", "args": [
                    {"op": "index", "args": ["Z1", "m"]}, 0.5]}))},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["k"],
                    "expr": {"op": "D", "args": [{"op": "index", "args": ["z", "k"]}], "wrt": "t"},
                    "ranges": {"k": [1, n]}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": [1, n]},
                    "expr": {"op": "*", "args": [{"op": "index", "args": ["Z2", "k"]}, 0.01]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["k"],
                    "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "k"]}], "wrt": "t"},
                    "ranges": {"k": [1, n]}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": [1, n]},
                    "expr": {"op": "*", "args": [-0.001, {"op": "index", "args": ["P", "k"]}]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["k"],
                    "expr": {"op": "D", "args": [{"op": "index", "args": ["v", "k"]}], "wrt": "t"},
                    "ranges": {"k": [1, n]}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": [1, n]},
                    "expr": {"op": "+", "args": [
                        {"op": "/", "args": [{"op": "index", "args": ["Q", "k"]}, 3.0]},
                        {"op": "index", "args": ["R", "k"]}]}}}
            ]
        }}
    });
    let prog = ab_check(doc.clone(), -2.0, 2.0);
    let fusions: Vec<ScanFuse> = prog
        .fused
        .iter()
        .flat_map(|f| f.scan_fuse.iter().copied())
        .collect();
    assert!(scan_micro_ops(&prog) >= 4, "{fusions:?}");
    assert!(
        fusions.iter().filter(|f| f.pre && f.post).count() >= 2,
        "the weighted sum and the scan of the scaled scan run with both \
         neighbours: {fusions:?}"
    );

    // The program a solve builds publishes the scanned observeds: a quiet
    // call stores none of them, a publishing call stores them from inside
    // the fused loops (`keep`); both write the interpreter's `dy`.
    let mut compiled = compile(doc);
    compiled.runtime_mode = super::super::RuntimeMode::Native;
    let (prog, _) = taped(compiled.build_tape(&HashSet::new()));
    assert!(
        prog.exports.iter().any(|(e, _)| e == "M.P"),
        "fixture exports P"
    );
    assert!(
        prog.fused.iter().flat_map(|f| &f.scan_fuse).any(|f| f.keep),
        "{:?}",
        prog.fused.iter().map(|f| &f.scan_fuse).collect::<Vec<_>>()
    );
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let state = seeded_state(3 * n, 7, -2.0, 2.0);
    let (dy_ref, _) = compiled.debug_eval_rhs(&state, 0.0, &params);
    let mut ctx = super::exec::TapeCtx::new(std::sync::Arc::new(prog));
    for publish in [false, true, false] {
        ctx.set_exports_active(publish);
        let mut dy = vec![f64::NAN; 3 * n];
        let mut stats = RhsStats::default();
        let call = super::super::RhsCall {
            rhs_rules: &compiled.rhs_rules,
            observed_rules: &compiled.observed_rules,
            var_shapes: &compiled.var_shapes,
            param_names: &compiled.param_names,
            state: &state,
            params: &param_vec,
            forcing: &compiled.forcing,
            t: 0.0,
            declared: &compiled.declared_names,
            ops: &compiled.operators,
        };
        super::exec::run_tape_call(&mut ctx, &call, &mut dy, &mut stats);
        for (k, (a, b)) in dy.iter().zip(&dy_ref).enumerate() {
            assert_eq!(a.to_bits(), b.to_bits(), "publish {publish}: dy[{k}]");
        }
        if publish {
            // P[k] = sum over m <= k of u[m] * w[m], folded from 0.0.
            let p = ctx.exec.obs.get("M.P").expect("P published");
            let mut acc = 0.0f64;
            for k in 0..n {
                let w = 1.0 + 0.5 * ((k + 1) as f64).sin();
                acc += state[k] * w;
                assert_eq!(p[ndarray::IxDyn(&[k])].to_bits(), acc.to_bits(), "P[{k}]");
            }
        }
    }
}

/// A ghost Laplacian along the innermost axis of a 3-D box whose rows are
/// too short to fold as shifted reads: the gathers are read through their
/// plans one chunk at a time inside the consumer's group (chunks start and
/// end mid-row), together with a wrap along the outer axis.
#[test]
fn ab_chunk_gathers_on_short_rows() {
    let build = |ni: i64, nk: i64| {
        let nj = 4i64;
        let ix3 = |i: serde_json::Value, k: serde_json::Value| json!({"op": "index", "args": ["u", i, "j", k]});
        let lap = json!({"op": "+", "args": [
            ix3(json!("i"), json!({"op": "-", "args": ["k", 1]})),
            {"op": "*", "args": [-2.0, ix3(json!("i"), json!("k"))]},
            ix3(json!("i"), json!({"op": "+", "args": ["k", 1]})),
            {"op": "*", "args": [0.5, ix3(wrap(json!({"op": "+", "args": ["i", 1]}), 1, ni), json!("k"))]}
        ]});
        let ranges = json!({"i": [1, ni], "j": [1, nj], "k": [1, nk]});
        let doc = json!({
            "esm": "2.0.0",
            "metadata": {"name": "tape_chunk_gather"},
            "models": {"M": {
                "variables": {"u": {"type": "unknown", "shape": ["i", "j", "k"]}},
                "equations": [{
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i", "j", "k"],
                            "expr": {"op": "D", "args": [
                                {"op": "index", "args": ["u", "i", "j", "k"]}], "wrt": "t"},
                            "ranges": ranges},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j", "k"],
                            "ranges": ranges, "expr": {"op": "*", "args": [0.25, lap]}}
                }]
            }}
        });
        ab_check(doc, -2.0, 2.0)
    };
    // Long rows along both shifted axes (read per chunk), short ones (read
    // whole), and a mix: absorbed either way, so the program is the same.
    let progs: Vec<TapeProgram> = [(40, 40), (8, 6), (40, 6), (8, 40)]
        .into_iter()
        .map(|(ni, nk)| build(ni, nk))
        .collect();
    for prog in &progs {
        assert!(
            prog.fused
                .iter()
                .flat_map(|f| &f.inputs)
                .any(|i| i.gather.is_some()),
            "an innermost-axis shift is read through its plan"
        );
        assert_eq!(opcount(prog, "Gather"), 0, "no gather is materialized");
        assert_eq!(
            prog.instrs.len(),
            progs[0].instrs.len(),
            "the program is flat in the box"
        );
    }
}

/// A column sum `H[c] = sum_r u[r, c]` read by the elementwise group over
/// `u`'s box, three ways: at the cell's own column, one column over, and
/// through a data subscript. A group that absorbs the sum folds and consumes
/// one range of columns at a time (and a split hands each worker its own
/// range), so it may absorb only a sum it reads at each cell's own column:
/// the other two read columns another range folds.
#[test]
fn ab_pre_reduction_absorbed_only_for_own_column_reads() {
    let (nc, nr) = (40i64, 3i64);
    let perm: Vec<f64> = (0..nc).map(|c| ((c * 7 + 3) % nc + 1) as f64).collect();
    let doc = |read: serde_json::Value| {
        json!({
            "esm": "2.0.0",
            "metadata": {"name": "tape_pre_reduce_reads"},
            "models": {"M": {
                "variables": {
                    "u": {"type": "unknown", "shape": ["c", "r"]},
                    "H": {"type": "unknown", "shape": ["c"]},
                    "w": {"type": "unknown", "shape": ["c"]}
                },
                "equations": [
                    {"lhs": "w", "rhs": {"op": "const", "args": [], "value": perm}},
                    {"lhs": "H", "rhs": {"op": "faq", "args": [], "output_idx": ["c"],
                        "ranges": {"c": [1, nc], "l": [1, nr]},
                        "expr": {"op": "index", "args": ["u", "c", "l"]}}},
                    {
                        "lhs": {"op": "faq", "args": [], "output_idx": ["c", "r"],
                                "expr": {"op": "D", "args": [
                                    {"op": "index", "args": ["u", "c", "r"]}], "wrt": "t"},
                                "ranges": {"c": [1, nc], "r": [1, nr]}},
                        "rhs": {"op": "faq", "args": [], "output_idx": ["c", "r"],
                                "ranges": {"c": [1, nc], "r": [1, nr]},
                                "expr": {"op": "+", "args": [
                                    {"op": "*", "args": [-0.1,
                                        {"op": "index", "args": ["u", "c", "r"]}]},
                                    {"op": "*", "args": [0.25, read]}
                                ]}}
                    }
                ]
            }}
        })
    };
    let reads = [
        (
            "own column",
            json!({"op": "index", "args": ["H", "c"]}),
            true,
        ),
        (
            "next column",
            json!({"op": "index", "args": ["H", {"op": "+", "args": ["c", 1]}]}),
            false,
        ),
        (
            "data subscript",
            json!({"op": "index", "args": ["H", {"op": "index", "args": ["w", "c"]}]}),
            false,
        ),
    ];
    for (what, read, absorbs) in reads {
        // Column-major: the sum's axis `l` leads the box.
        let prog = ab_check(doc(read), -2.0, 2.0);
        assert!(prog.col_major);
        assert_eq!(
            prog.fused.iter().any(|f| f.pre.is_some()),
            absorbs,
            "{what}: absorbed"
        );
    }
    // The column_sum scaling family reads its column sums, broadcast along
    // the levels, at the own column.
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/conformance/scaling/fixtures/column_sum/column_sum_N1000.esm");
    let file = crate::parse::load_path(&path).expect("scaling fixture loads");
    let compiled = ArrayCompiled::from_file(&file).expect("fixture compiles");
    let prog = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0;
    assert!(
        prog.fused.iter().any(|f| f.pre.is_some()),
        "column_sum: the column sum is absorbed"
    );
}

fn mesh_gather_doc(n: usize, neighbors: usize) -> serde_json::Value {
    let nbr: Vec<Vec<f64>> = (0..n)
        .map(|i| {
            (0..neighbors)
                .map(|k| ((i * 7 + k * 389 + 1) % n + 1) as f64)
                .collect()
        })
        .collect();
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_mesh_gather"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["cells"]},
                "nbr": {"type": "unknown", "shape": ["cells", "nb"]},
                "kappa": {"type": "parameter", "default": 0.1}
            },
            "equations": [
                {"lhs": "nbr", "rhs": {"op": "const", "args": [], "value": nbr}},
                {
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "expr": {"op": "D", "args": [
                                {"op": "index", "args": ["u", "i"]}], "wrt": "t"},
                            "ranges": {"i": [1, n]}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "ranges": {"i": [1, n], "k": [1, neighbors]},
                            "expr": {"op": "*", "args": ["kappa", {"op": "-", "args": [
                                {"op": "index", "args": ["u",
                                    {"op": "index", "args": ["nbr", "i", "k"]}]},
                                {"op": "index", "args": ["u", "i"]}]}]}}
                }
            ]
        }}
    })
}

#[test]
fn ab_index_gather_short_runs_stay_chunked() {
    // The constant neighbour table primes a folded index over 20 runs of 64.
    super::exec::take_short_groups();
    let prog = ab_check(mesh_gather_doc(64, 20), -2.0, 2.0);
    assert!(
        prog.fused
            .iter()
            .any(|f| f.schedule.n_runs == 20 && f.inputs.iter().any(|i| i.index.is_some()))
    );
    assert_eq!(super::exec::take_short_groups(), 0);
}

/// The unstructured-mesh gather `sum_k kappa * (u[nbr[i, k]] - u[i])` over a
/// constant neighbour table, with more cells than one executor chunk: the
/// folded gather reads positions resolved when the CONST section runs, and
/// the reduction over the four neighbour positions walks its accumulator
/// chunk by chunk.
#[test]
fn ab_index_gather_reduction_interleaved() {
    let doc = mesh_gather_doc(1500, 4);
    let mut ghost_doc = doc.clone();
    ghost_doc["models"]["M"]["equations"][0]["rhs"]["value"][0][0] = json!(0);
    let prog = ab_check(doc, -2.0, 2.0);
    // With an out-of-range neighbour the table needs the ordinary ghost
    // load. Both routes agree with the interpreter, including split execution.
    ab_check(ghost_doc, -2.0, 2.0);
    assert!(
        prog.fused
            .iter()
            .any(|f| f.interleave.is_some() && f.inputs.iter().any(|i| i.index.is_some())),
        "the neighbour reduction runs interleaved over its folded gather"
    );
    assert!(
        prog.fused
            .iter()
            .filter(|f| f.reduce.is_some())
            .all(|f| super::exec::fold_fused_op(f).is_some()),
        "the scaled difference folds straight into the accumulator"
    );
}

#[test]
fn ab_column_search_counts_comparisons_directly() {
    let doc = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/conformance/scaling/fixtures/column_search/column_search_N1000.esm"
    )))
    .expect("scaling fixture parses");
    let prog = ab_check(doc, 0.5, 1.5);
    let count = prog
        .fused
        .iter()
        .find(|group| {
            group.reduce.is_some()
                && group.micro.iter().any(|op| {
                    matches!(
                        op,
                        MicroOp::Bin {
                            op: BinCode::Gt,
                            ..
                        }
                    )
                })
        })
        .expect("column search contains a comparison reduction");
    assert!(
        !count
            .micro
            .iter()
            .any(|op| matches!(op, MicroOp::Select { .. }))
    );
    assert!(super::exec::fold_fused_op(count).is_some());
}

/// A dense source-receptor contraction `dc[i] = sum_j K[i, j] e[j]` over a
/// materialized non-uniform `K`, with more source positions than an
/// interleaved reduction takes: the group folds each product straight into
/// its accumulator.
#[test]
fn ab_dense_contraction_folds_its_product() {
    let n = 40i64;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_source_receptor"},
        "models": {"M": {
            "variables": {
                "c": {"type": "unknown", "shape": ["i"]},
                "e": {"type": "unknown", "shape": ["i"]},
                "K": {"type": "unknown", "shape": ["i", "j"]}
            },
            "equations": [
                {"lhs": "K", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                    "ranges": {"i": [1, n], "j": [1, n]},
                    "expr": {"op": "*", "args": [0.001, {"op": "+", "args": [1,
                        {"op": "sin", "args": [{"op": "*", "args": ["i", "j"]}]}]}]}}},
                d_eq_with_rhs("c", n, json!({"op": "faq", "args": [], "output_idx": ["i"],
                    "reduce": "+",
                    "ranges": {"i": [1, n], "j": [1, n]},
                    "expr": {"op": "*", "args": [
                        {"op": "index", "args": ["K", "i", "j"]}, ix("e", vec![json!("j")])]}})),
                d_eq_with_rhs("e", n, json!({"op": "*", "args": [-0.1, ix("e", vec![json!("i")])]}))
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    let red = prog
        .fused
        .iter()
        .find(|f| f.reduce.is_some())
        .expect("the contraction fuses with its reduction");
    assert!(red.interleave.is_none());
    assert!(
        super::exec::fold_fused_op(red).is_some(),
        "the product folds straight into the accumulator"
    );
}

/// A contraction nested inside an elementwise `faq` — `dc[i, k] = c[i, k] *
/// Σ_{g, h} nu[k, g, h] w[i, g, h]` — folds the TRAILING axes of its
/// promoted box: the group computing the product absorbs that fold too, so
/// the product never materializes, and the result is the interpreter's bit
/// for bit, including when the group splits by output cell.
#[test]
fn ab_nested_contraction_folds_trailing_axes() {
    let (ni, nk, ng, nh) = (33i64, 7i64, 7i64, 3i64);
    let rng = |n: i64| json!([1, n]);
    let lhs = |v: &str| {
        json!({"op": "faq", "args": [], "output_idx": ["i", "k"],
               "expr": {"op": "D", "args": [ix(v, vec![json!("i"), json!("k")])], "wrt": "t"},
               "ranges": {"i": rng(ni), "k": rng(nk)}})
    };
    let inner = json!({"op": "faq", "args": [], "output_idx": [], "reduce": "+",
        "ranges": {"g": rng(ng), "h": rng(nh)},
        "expr": {"op": "*", "args": [
            ix("nu", vec![json!("k"), json!("g"), json!("h")]),
            ix("w", vec![json!("i"), json!("g"), json!("h")])]}});
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_nested_contraction"},
        "models": {"M": {
            "variables": {
                "c": {"type": "unknown", "shape": ["i", "k"]},
                "w": {"type": "unknown", "shape": ["i", "g", "h"]},
                "nu": {"type": "unknown", "shape": ["k", "g", "h"]}
            },
            "equations": [
                {"lhs": "nu", "rhs": {"op": "faq", "args": [], "output_idx": ["k", "g", "h"],
                    "ranges": {"k": rng(nk), "g": rng(ng), "h": rng(nh)},
                    "expr": {"op": "sin", "args": [{"op": "*", "args": ["k", "g", 0.3, "h"]}]}}},
                {"lhs": lhs("c"), "rhs": {"op": "faq", "args": [], "output_idx": ["i", "k"],
                    "ranges": {"i": rng(ni), "k": rng(nk)},
                    "expr": {"op": "*", "args": [
                        ix("c", vec![json!("i"), json!("k")]), inner]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i", "g", "h"],
                         "expr": {"op": "D", "args": [
                             ix("w", vec![json!("i"), json!("g"), json!("h")])], "wrt": "t"},
                         "ranges": {"i": rng(ni), "g": rng(ng), "h": rng(nh)}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["i", "g", "h"],
                         "ranges": {"i": rng(ni), "g": rng(ng), "h": rng(nh)},
                         "expr": {"op": "*", "args": [-0.1,
                             ix("w", vec![json!("i"), json!("g"), json!("h")])]}}}
            ]
        }}
    });
    // Stored as lowered, where the contracted axes are the box's last ones.
    let mut compiled = compile(doc);
    compiled.passes = compiled.passes.with("sum_layout", false).unwrap();
    let prog = ab_check_compiled(&compiled, -2.0, 2.0, &[0.0, 0.37, 2.5]);
    let group = prog
        .fused
        .iter()
        .find(|f| {
            f.reduce
                .as_ref()
                .is_some_and(|r| r.trail == (ng * nh) as usize)
        })
        .expect("the product's group folds the contraction's trailing axes");
    assert_eq!(group.n_elems(), (ni * nk * ng * nh) as usize);
    #[cfg(not(target_arch = "wasm32"))]
    assert_eq!(super::exec::fused_split_ways(group, 3), 3);
}

/// A longer per-cell contraction stays standalone. Compare its
/// order-sensitive sum with the interpreter for a dense source and a
/// permuted source, with a singleton kept axis in both.
#[test]
fn standalone_trailing_reduction_preserves_fold_order() {
    use crate::{Compiler, ProblemOptions, esm_problem, rhs_program};

    for source_axes in [["i", "j", "g", "h"], ["h", "i", "j", "g"]] {
        let doc = document(
            "tape_standalone_trailing_reduction",
            json!({
                "i": {"kind": "interval", "size": 5},
                "j": {"kind": "interval", "size": 1},
                "g": {"kind": "interval", "size": 9},
                "h": {"kind": "interval", "size": 8}
            }),
            json!({
                "variables": {
                    "u": {"type": "unknown", "shape": source_axes, "units": "1", "default": 0.0},
                    "v": {"type": "unknown", "shape": ["i", "j"], "units": "1", "default": 0.0}
                },
                "equations": [
                    d_eq_over("u", &source_axes,
                        json!({"i": [1, 5], "j": [1, 1], "g": [1, 9], "h": [1, 8]}),
                        json!(0.0)),
                    d_eq_over("v", &["i", "j"], json!({"i": [1, 5], "j": [1, 1]}),
                        json!({"op": "faq", "args": [], "output_idx": [], "reduce": "+",
                            "ranges": {"g": [1, 9], "h": [1, 8]},
                            "expr": ix("u", source_axes.iter().map(|s| json!(s)).collect())}))
                ]
            }),
        );
        let file = typed(doc);
        // Stored as lowered, where the contracted axes are the box's last ones.
        let passes = crate::PassSwitches::new();
        let passes = passes.with("sum_layout", false).unwrap();
        let build = |compiler| {
            esm_problem(
                &file,
                (0.0, 1.0),
                ProblemOptions {
                    compiler: Some(compiler),
                    passes,
                    ..Default::default()
                },
            )
            .expect("the model builds")
        };
        let native_problem = build(Compiler::Native);
        let compiled = native_problem.debug_array_compiled().expect("an array RHS");
        let (tape, _) = taped(compiled.build_tape(&HashSet::new()));
        assert!(tape.instrs.iter().any(|ins| matches!(
            ins,
            Instr::Reduce { axes, src_shape, .. }
                if axes[..] == [2, 3] && src_shape[..] == [5, 1, 9, 8]
        )));
        let native = rhs_program(&native_problem).expect("native RHS");
        let interpreter = rhs_program(&build(Compiler::Interpreter)).expect("interpreter RHS");
        for seed in 0..4 {
            let u = seeded_state(native.n_states(), seed, -3.0, 3.0);
            let eval = |prog: &crate::RhsProgram| {
                let mut du = vec![f64::NAN; u.len()];
                let params = prog.parameter_vector(&HashMap::new()).expect("parameters");
                prog.eval_into(
                    &u,
                    &[],
                    &params,
                    0.0,
                    &prog.default_forcing(),
                    &mut du,
                    &mut prog.new_workspace(),
                )
                .expect("RHS evaluates");
                du
            };
            assert_bits_eq(&eval(&native), &eval(&interpreter), "trailing fold order");
        }
    }
}

/// A transposed read `m[k, i]` over an `[i, k]` box folds into the group
/// that consumes it as a chunk gather with the source's strides in output
/// order, instead of materializing the transposed copy.
#[test]
fn ab_transposed_read_folds_as_chunk_gather() {
    let (ni, nk) = (11i64, 6i64);
    let rng = |n: i64| json!([1, n]);
    let ik = || vec![json!("i"), json!("k")];
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_transposed_read"},
        "models": {"M": {
            "variables": {
                "c": {"type": "unknown", "shape": ["i", "k"]},
                "s": {"type": "unknown", "shape": ["k", "i"]},
                "m": {"type": "unknown", "shape": ["k", "i"]}
            },
            "equations": [
                {"lhs": "m", "rhs": {"op": "faq", "args": [], "output_idx": ["k", "i"],
                    "ranges": {"k": rng(nk), "i": rng(ni)},
                    "expr": {"op": "exp", "args": [
                        ix("s", vec![json!("k"), json!("i")])]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i", "k"],
                         "expr": {"op": "D", "args": [ix("c", ik())], "wrt": "t"},
                         "ranges": {"i": rng(ni), "k": rng(nk)}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["i", "k"],
                         "ranges": {"i": rng(ni), "k": rng(nk)},
                         "expr": {"op": "*", "args": [ix("c", ik()),
                             ix("m", vec![json!("k"), json!("i")])]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["k", "i"],
                         "expr": {"op": "D", "args": [
                             ix("s", vec![json!("k"), json!("i")])], "wrt": "t"},
                         "ranges": {"k": rng(nk), "i": rng(ni)}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["k", "i"],
                         "ranges": {"k": rng(nk), "i": rng(ni)},
                         "expr": {"op": "*", "args": [-0.2,
                             ix("s", vec![json!("k"), json!("i")])]}}}
            ]
        }}
    });
    let prog = ab_check(doc, -1.0, 1.0);
    assert!(
        prog.fused.iter().flat_map(|f| &f.inputs).any(|inp| {
            inp.gather.as_deref().is_some_and(|g| {
                let st: Vec<i64> = g.strides.iter().copied().filter(|&s| s != 0).collect();
                st.windows(2).any(|w| w[0] < w[1])
            })
        }),
        "the transposed read is a folded chunk gather"
    );
}

/// A declared observed whose whole body is a `makearray` (the boundary-
/// dispatch stencil shape every discretization template expands to), plus a
/// wholesale ELEMENTWISE observed combining a state array with a taped
/// observed array.
#[test]
fn ab_wholesale_makearray_and_elementwise_observeds() {
    let n = 8;
    let interior = json!({"op": "faq", "args": [], "output_idx": ["i"],
    "ranges": {"i": [2, n - 1]},
    "expr": {"op": "-", "args": [
        ix("u", vec![json!({"op": "+", "args": ["i", 1]})]),
        ix("u", vec![json!({"op": "-", "args": ["i", 1]})])
    ]}});
    let top = json!({"op": "faq", "args": [], "output_idx": ["i"],
        "ranges": {"i": [n, n]},
        "expr": {"op": "*", "args": [2.0, ix("u", vec![json!("i")])]}});
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_wholesale"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "g": {"type": "unknown", "shape": ["i"]},
                "q": {"type": "unknown", "shape": ["i"]},
                "h": {"type": "unknown", "shape": ["i"]}
            },
            "equations": [
                {"lhs": "g", "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                          "ranges": {"i": [1, n]},
                          "expr": {"op": "sin", "args": [{"op": "*", "args": [0.5, "i"]}]}}},
                {"lhs": "q", "rhs": {"op": "makearray", "args": [],
                          "regions": [[[2, n - 1]], [[1, 1]], [[n, n]]],
                          "values": [interior, 1.5, top]}},
                {"lhs": "h", "rhs": {"op": "+", "args": [
                          {"op": "*", "args": [2.0, "u"]}, "g", "q"]}},
                d_eq("u", n, json!({"op": "neg", "args": [
                    {"op": "index", "args": ["h", "i"]}]}))
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    // `g` is state-free — its instructions must land in the CONST section.
    assert!(prog.n_const > 0);
}

/// A FALLBACK observed `m` whose wholesale body is an `ifelse` over an ARRAY
/// test with scalar branches. `eval_ifelse` broadcasts to the test's box, so
/// the shape recorded for `m` must be that box. A scalar claim compiles `m`'s
/// readers against a scalar: `s` below as a scalar kernel (which then panics on
/// the scalar read of the published array), or the literal `index(m, 2)` as
/// the scalar-base NaN. The over-rank read at a parameter subscript is what
/// keeps `m` off the tape (`wholesale: computed subscripts whose count is not
/// the source rank`); the oracle reads it as the zero ghost.
fn fallback_ifelse_array_condition_doc(reader: serde_json::Value) -> serde_json::Value {
    let n = 3;
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_fallback_ifelse"},
        "index_sets": {"c": {"kind": "interval", "size": n}},
        "models": {"M": {
            "variables": {
                "psi": {"type": "unknown", "shape": ["c"]},
                "m": {"type": "unknown", "shape": ["c"]},
                "s": {"type": "unknown"},
                "a": {"type": "unknown", "shape": ["c"]},
                "p": {"type": "parameter", "default": 2.0}
            },
            "equations": [
                {"lhs": "m", "rhs": {"op": "ifelse", "args": [
                    {"op": ">", "args": ["psi", {"op": "index", "args": ["psi", "p", 1]}]},
                    1.0,
                    0.0
                ]}},
                {"lhs": "s", "rhs": reader},
                {"lhs": "a", "rhs": {"op": "+", "args": ["psi", "s"]}},
                {"lhs": {"op": "ic", "args": ["psi"]}, "rhs": 0.0},
                {"lhs": {"op": "D", "args": ["psi"], "wrt": "t"},
                 "rhs": {"op": "-", "args": ["a"]}}
            ]
        }}
    })
}

fn check_fallback_ifelse_array_condition(reader: serde_json::Value) {
    let doc = fallback_ifelse_array_condition_doc(reader);
    let (_prog, report) = compile(doc.clone()).build_tape(&HashSet::new());
    assert!(
        report
            .fallbacks
            .iter()
            .any(|(name, reason)| name == "M.m" && reason.contains("computed subscripts")),
        "`m` must be the declined rule this test is about: {:?}",
        report.fallbacks
    );
    declined_check(doc);
}

#[test]
fn ab_fallback_ifelse_array_condition_elementwise_reader() {
    check_fallback_ifelse_array_condition(json!({"op": "*", "args": ["m", 2.0]}));
}

#[test]
fn ab_fallback_ifelse_array_condition_indexed_reader() {
    check_fallback_ifelse_array_condition(json!({"op": "index", "args": ["m", 2]}));
}

/// End-to-end A/B against a real model file (opt-in): set `TAPE_AB_MODEL` to
/// an .esm path (e.g. simpleclimate.esm) and optionally `TAPE_AB_MP` to
/// `NX=12,NY=7,NZ=7`. Builds the tape, obtains the model's own u0 through a
/// zero-length solve, and asserts bitwise dy equality at u0 and at perturbed
/// states — the `native` tape against the `interpreter` per-cell oracle, the
/// same comparison `CONFORMANCE_SPEC.md` §5.44 runs over the corpus.
///
/// The two variables name an INPUT DOCUMENT and its metaparameters, not an
/// evaluation strategy, so they are not switches `esm-libraries-spec.md`
/// §2.5.10 retires: a model too large to commit is the one thing a fixture
/// cannot be.
#[test]
fn ab_model_file_if_available() {
    let Ok(path) = std::env::var("TAPE_AB_MODEL") else {
        return;
    };
    let mut mp: std::collections::BTreeMap<String, i64> = Default::default();
    if let Ok(spec) = std::env::var("TAPE_AB_MP") {
        for kv in spec.split(',') {
            let (k, v) = kv.split_once('=').expect("KEY=VALUE");
            mp.insert(k.to_string(), v.parse().expect("integer"));
        }
    }
    let file =
        crate::load_path_with_options(std::path::Path::new(&path), &mp).expect("model loads");
    let seed_sol = crate::problem::esm_problem(
        &file,
        (0.0, 1.0),
        crate::problem::ProblemOptions {
            p: HashMap::new().clone(),
            u0: HashMap::new().clone(),
            rhs: crate::problem::Rhs::Always,
            ..Default::default()
        },
    )
    .and_then(|prob| {
        crate::problem::solve(
            &prob,
            &crate::simulate::SolveOptions {
                alg: crate::simulate::Alg::Erk,
                abstol: Some(1e-8),
                reltol: Some(1e-6),
                saveat: Some(vec![0.0]),
                ..Default::default()
            },
        )
    })
    .expect("u0 seed solve");
    let compiled = ArrayCompiled::from_file(&file).expect("model compiles");
    let n = compiled.state_variable_names().len();
    let u0: Vec<f64> = seed_sol.state.iter().take(n).map(|row| row[0]).collect();

    let (prog, report) = taped(compiled.build_tape(&HashSet::new()));
    eprintln!("{report}");
    assert!(report.fallbacks.is_empty(), "{:?}", report.fallbacks);

    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let mut fast = compiled
        .debug_new_scratch_taped()
        .expect("the tape lowers every rule");
    let mut fast_stats = RhsStats::default();
    for seed in 0..3u64 {
        // Multiplicative perturbation keeps positive fields positive.
        let noise = seeded_state(n, seed, -0.01, 0.01);
        let state: Vec<f64> = u0.iter().zip(&noise).map(|(u, e)| u * (1.0 + e)).collect();
        for &t in &[0.0, 1234.5] {
            let (dy_ref, _) = compiled.debug_eval_rhs(&state, t, &params);
            let mut dy = vec![0.0f64; n];
            run_reference(&prog, &compiled, &state, &param_vec, t, &mut dy);
            let mut diverged = 0usize;
            for (k, (a, b)) in dy.iter().zip(dy_ref.iter()).enumerate() {
                if a.to_bits() != b.to_bits() {
                    if diverged < 8 {
                        eprintln!("dy[{k}]: tape {a:e} vs interpreter {b:e}");
                    }
                    diverged += 1;
                }
            }
            assert_eq!(diverged, 0, "seed {seed} t {t}: {diverged} slots diverged");
            let mut dy_fast = vec![0.0f64; n];
            compiled.debug_eval_rhs_into(
                &state,
                t,
                &param_vec,
                &mut dy_fast,
                &mut fast,
                &mut fast_stats,
            );
            let mut diverged = 0usize;
            for (k, (a, b)) in dy_fast.iter().zip(dy_ref.iter()).enumerate() {
                if a.to_bits() != b.to_bits() {
                    if diverged < 8 {
                        eprintln!("dy[{k}] (FAST): tape {a:e} vs interpreter {b:e}");
                    }
                    diverged += 1;
                }
            }
            assert_eq!(
                diverged, 0,
                "seed {seed} t {t}: {diverged} slots diverged (FAST exec)"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Step 4: kernel fusion.
// ---------------------------------------------------------------------------

/// Shifted-read gather folding, all three fold shapes at once on a 2-D box:
/// a periodic WRAP (two-segment roll), a Dirichlet GHOST-edge shift
/// (uncovered edge rows read `+0.0`), and a LINEAR level-slice read
/// (constant element stride from a deeper box). The wrap and the ghost shift
/// run along both axes: only a shift along the axis
/// stored leading folds, which is `i` as lowered and `j` in a column-major
/// program (`layout`). The A/B
/// harness proves byte equality of the fused program (shifted reads) against
/// the unfused program (materialized gathers) and the legacy interpreter.
#[test]
fn ab_shifted_read_folding_wrap_ghost_linear() {
    let (ni, nj) = (80, 72);
    let idx2 = |var: &str, i: serde_json::Value, j: serde_json::Value| json!({"op": "index", "args": [var, i, j]});
    // Wrap Laplacian along i on u[i,j]; ghost Laplacian along i on v[i,j];
    // plus a level-slice coupling w[i,3] broadcast down the j axis via a
    // 1-D observed.
    let lap_wrap = json!({"op": "+", "args": [
        idx2("u", wrap(json!({"op": "-", "args": ["i", 1]}), 1, ni), json!("j")),
        {"op": "*", "args": [-2.0, idx2("u", json!("i"), json!("j"))]},
        idx2("u", wrap(json!({"op": "+", "args": ["i", 1]}), 1, ni), json!("j")),
        idx2("u", json!("i"), wrap(json!({"op": "-", "args": ["j", 1]}), 1, nj)),
        idx2("u", json!("i"), wrap(json!({"op": "+", "args": ["j", 1]}), 1, nj))
    ]});
    let lap_ghost = json!({"op": "+", "args": [
        idx2("v", json!({"op": "-", "args": ["i", 1]}), json!("j")),
        {"op": "*", "args": [-2.0, idx2("v", json!("i"), json!("j"))]},
        idx2("v", json!({"op": "+", "args": ["i", 1]}), json!("j")),
        idx2("v", json!("i"), json!({"op": "-", "args": ["j", 1]})),
        idx2("v", json!("i"), json!({"op": "+", "args": ["j", 1]}))
    ]});
    let d2 = |var: &str, rhs: serde_json::Value| {
        json!({
            "lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                    "expr": {"op": "D", "args": [
                        {"op": "index", "args": [var, "i", "j"]}], "wrt": "t"},
                    "ranges": {"i": [1, ni], "j": [1, nj]}},
            "rhs": rhs
        })
    };
    let agg2 = |body: serde_json::Value| {
        json!({"op": "faq", "args": [], "output_idx": ["i", "j"],
               "ranges": {"i": [1, ni], "j": [1, nj]}, "expr": body})
    };
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_fold"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i", "j"]},
                "v": {"type": "unknown", "shape": ["i", "j"]},
                "w": {"type": "unknown", "shape": ["i", "j"]},
                // s[i] = 0.5 * w[i, 3] and r[j] = 0.5 * w[2, j]: linear slice
                // reads, one of them strided in either storage order.
                "s": {"type": "unknown", "shape": ["i"]},
                "r": {"type": "unknown", "shape": ["j"]}
            },
            "equations": [
                {"lhs": "s", "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                          "ranges": {"i": [1, ni]},
                          "expr": {"op": "*", "args": [0.5,
                              {"op": "index", "args": ["w", "i", 3]}]}}},
                {"lhs": "r", "rhs": {"op": "faq", "args": [], "output_idx": ["j"],
                          "ranges": {"j": [1, nj]},
                          "expr": {"op": "*", "args": [0.5,
                              {"op": "index", "args": ["w", 2, "j"]}]}}},
                d2("u", agg2(json!({"op": "*", "args": [0.25, lap_wrap]}))),
                d2("v", agg2(json!({"op": "*", "args": [0.25, lap_ghost]}))),
                d2("w", agg2(json!({"op": "*", "args": [
                    {"op": "+", "args": [
                        {"op": "index", "args": ["s", "i"]},
                        {"op": "index", "args": ["r", "j"]}]},
                    {"op": "index", "args": ["w", "i", "j"]}
                ]})))
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    // Folding happened: fewer materialized gathers than plans, and at least
    // one group carries a wrap (multi-run), a ghost run, and a strided
    // (linear) input.
    assert!(
        prog.fuse_stats.n_gathers_folded >= 4,
        "expected the stencil gathers to fold: {:?}",
        prog.fuse_stats
    );
    let any_multi_run = prog.fused.iter().any(|f| f.schedule.n_runs > 1);
    let any_ghost = prog
        .fused
        .iter()
        .flat_map(|f| f.schedule.expanded())
        .any(|r| r.in_off.contains(&GHOST_OFF));
    let any_strided = prog
        .fused
        .iter()
        .flat_map(|f| f.inputs.iter())
        .any(|i| i.shifted_ix.is_some() && i.elem_stride > 1);
    assert!(any_multi_run, "wrap fold must produce a multi-run schedule");
    assert!(any_ghost, "ghost-edge fold must produce a ghost run");
    assert!(any_strided, "level-slice fold must produce a strided input");
    let census = super::tape_census(&prog);
    assert_eq!(census.operations["Add"], 9 * (ni * nj) as u64);
    assert_eq!(census.operations["Mul"], (5 * ni * nj + ni + nj) as u64);
}

/// A group over a small box runs in its own executor and one over a large box
/// in the chunked loops, both to the oracle's bits (the harness also runs the
/// small ones in the chunked loops). The small rows are no whole number of
/// blocks, one longer than a register, and the sum folds both ways.
#[test]
fn ab_small_boxes_run_in_their_own_executor() {
    #[cfg(not(target_arch = "wasm32"))]
    let one = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    // `row` is the first subscript of the `exp` operand: a constant leaves a term
    // over `j` alone, which is computed in a box of its own.
    let run = |ni: i64, nj: i64, row: serde_json::Value| {
        let ranges = json!({"i": [1, ni], "j": [1, nj]});
        let u = |i: serde_json::Value| json!({"op": "index", "args": ["u", i, "j"]});
        let term = json!({"op": "ifelse", "args": [
            {"op": ">", "args": [u(json!("i")), 0.1]},
            {"op": "*", "args": [u(json!("i")), {"op": "exp", "args": [u(row)]}]},
            {"op": "-", "args": [u(json!("i")), {"op": "index", "args": ["s", "i"]}]}
        ]});
        let doc = json!({
            "esm": "2.0.0",
            "metadata": {"name": "small_boxes"},
            "models": {"M": {
                "variables": {
                    "u": {"type": "unknown", "shape": ["i", "j"]},
                    "s": {"type": "unknown", "shape": ["i"]},
                    "r": {"type": "unknown", "shape": ["j"]}
                },
                "equations": [
                    {"lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                        "expr": {"op": "D", "args": [u(json!("i"))], "wrt": "t"},
                        "ranges": ranges},
                     "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                        "ranges": ranges, "expr": term}},
                    {"lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                        "expr": {"op": "D", "args": [
                            {"op": "index", "args": ["s", "i"]}], "wrt": "t"},
                        "ranges": {"i": [1, ni]}},
                     "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                        "ranges": ranges, "expr": term}},
                    {"lhs": {"op": "faq", "args": [], "output_idx": ["j"],
                        "expr": {"op": "D", "args": [
                            {"op": "index", "args": ["r", "j"]}], "wrt": "t"},
                        "ranges": {"j": [1, nj]}},
                     "rhs": {"op": "faq", "args": [], "output_idx": ["j"],
                        "ranges": ranges, "expr": term}}
                ]
            }}
        });
        // On one thread: a large box is split over the threads there are, and
        // the count is this thread's.
        let check = || {
            super::exec::take_short_groups();
            ab_check(doc, -1.0, 1.0);
            super::exec::take_short_groups()
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            one.install(check)
        }
        #[cfg(target_arch = "wasm32")]
        check()
    };
    for (ni, nj) in [(3, 1), (3, 5), (2, 141), (7, 131)] {
        // With a varying row, no separate exp group can satisfy the assertion.
        assert!(run(ni, nj, json!("i")) > 0, "[{ni}, {nj}] is a small box");
        assert!(run(ni, nj, json!(2)) > 0, "[{ni}, {nj}] is a small box");
    }
    // A large box runs the same way where its runs are short: one row each.
    assert!(run(70, 80, json!("i")) > 0, "[70, 80] in runs of 80");
    // Shorter runs than 64 are not folded: such a read goes through its plan.
    assert!(
        run(1024, 64, json!("i")) > 0,
        "[1024, 64] has few enough runs"
    );
    assert_eq!(run(1025, 64, json!("i")), 0, "[1025, 64] has too many runs");
    assert!(run(10, 127, json!("i")) > 0);
    assert_eq!(run(10, 128, json!("i")), 0);
    assert_eq!(run(200, 210, json!("i")), 0, "[200, 210] has no short run");
}

/// Step 4 export demotion: with no explicit request, the
/// `Export` publish memcpys are skipped (nothing can read them); forcing
/// them back on (the check-mode/diagnostic path) publishes the same values —
/// and `dy` is bit-identical either way.
/// An observed no derivative reads sits after the part of the section a
/// right-hand-side call runs; a call that publishes runs it too and gets
/// its value, and the derivatives are bit-identical either way.
#[test]
fn output_only_observeds_leave_the_rhs() {
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_output_only"},
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown"},
                "s": {"type": "unknown"},
                "o": {"type": "unknown"}
            },
            "equations": [
                {"lhs": "o", "rhs": {"op": "*", "args": [{"op": "sin", "args": ["x"]}, 3.0]}},
                {"lhs": "s", "rhs": {"op": "*", "args": [2.0, "x"]}},
                {"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                 "rhs": {"op": "neg", "args": ["s"]}}
            ]
        }}
    });
    ab_check(doc.clone(), -1.0, 1.0);
    let compiled = compile(doc);
    let (prog, _) = taped(compiled.build_tape(&HashSet::new()));
    let cont = prog.section_range(Cadence::Continuous).len() as u32;
    assert!(
        prog.n_rhs < cont,
        "o's instructions leave the call: {:?}",
        prog.instrs
    );
    let exported = prog.exports.iter().any(|(n, _)| n == "M.o");
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let state = vec![1.5f64];
    let run_call = |ctx: &mut super::exec::TapeCtx, dy: &mut [f64]| {
        let mut stats = RhsStats::default();
        let call = super::super::RhsCall {
            rhs_rules: &compiled.rhs_rules,
            observed_rules: &compiled.observed_rules,
            var_shapes: &compiled.var_shapes,
            param_names: &compiled.param_names,
            state: &state,
            params: &param_vec,
            forcing: &compiled.forcing,
            t: 0.0,
            declared: &compiled.declared_names,
            ops: &compiled.operators,
        };
        super::exec::run_tape_call(ctx, &call, dy, &mut stats);
    };
    let mut ctx = super::exec::TapeCtx::new(std::sync::Arc::new(prog));
    let mut dy = vec![0.0f64; 1];
    run_call(&mut ctx, &mut dy);
    assert_eq!(dy[0].to_bits(), (-3.0f64).to_bits());
    ctx.set_exports_active(true);
    let mut dy2 = vec![0.0f64; 1];
    run_call(&mut ctx, &mut dy2);
    assert_eq!(dy2[0].to_bits(), dy[0].to_bits());
    if exported {
        let o = ctx.exec.obs.get("M.o").expect("o published");
        assert_eq!(
            o[ndarray::IxDyn(&[])].to_bits(),
            (1.5f64.sin() * 3.0).to_bits()
        );
    }
}

#[test]
fn export_demotion_skips_unread_publishes() {
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_export_demote"},
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown"},
                "s": {"type": "unknown"}
            },
            "equations": [
                {"lhs": "s", "rhs": {"op": "*", "args": [2.0, "x"]}},
                {"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                 "rhs": {"op": "neg", "args": ["s"]}}
            ]
        }}
    });
    let compiled = compile(doc);
    let (prog, report) = taped(compiled.build_tape(&HashSet::new()));
    assert!(report.fallbacks.is_empty(), "{:?}", report.fallbacks);
    assert!(
        prog.exports.iter().any(|(n, _)| n == "M.s"),
        "fixture must export `s`"
    );
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let state = vec![1.5f64];

    let run_call = |ctx: &mut super::exec::TapeCtx, dy: &mut [f64]| {
        let mut stats = RhsStats::default();
        let call = super::super::RhsCall {
            rhs_rules: &compiled.rhs_rules,
            observed_rules: &compiled.observed_rules,
            var_shapes: &compiled.var_shapes,
            param_names: &compiled.param_names,
            state: &state,
            params: &param_vec,
            forcing: &compiled.forcing,
            t: 0.0,
            declared: &compiled.declared_names,
            ops: &compiled.operators,
        };
        super::exec::run_tape_call(ctx, &call, dy, &mut stats);
    };

    // Demoted (the production default): the export is
    // never published into the observed map.
    let mut ctx = super::exec::TapeCtx::new(std::sync::Arc::new(prog));
    let mut dy = vec![0.0f64; 1];
    run_call(&mut ctx, &mut dy);
    assert_eq!(dy[0].to_bits(), (-3.0f64).to_bits());
    assert!(
        !ctx.exec.obs.contains_key("M.s"),
        "demoted export must not publish"
    );
    assert_eq!(
        ctx.export_elems_allocated(),
        0,
        "an export never published allocates nothing"
    );

    // Re-enabled (an explicit request): the same call
    // publishes the computed value, and dy is unchanged.
    ctx.set_exports_active(true);
    let mut dy2 = vec![0.0f64; 1];
    run_call(&mut ctx, &mut dy2);
    assert_eq!(dy2[0].to_bits(), dy[0].to_bits());
    let s = ctx.exec.obs.get("M.s").expect("export array");
    assert_eq!(
        s[ndarray::IxDyn(&[])].to_bits(),
        3.0f64.to_bits(),
        "active export must publish the slot value"
    );
    assert_eq!(ctx.export_elems_allocated(), 1);
}

/// A column-major program's array export: the first publish allocates the
/// logical (un-reversed) array, and a second publish on the same executor
/// overwrites it in place with the new values, allocating nothing more.
#[test]
fn array_export_republishes_in_place_col_major() {
    let (nx, ny) = (3usize, 2usize);
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_export_col_major"},
        "index_sets": {"x": {"kind": "interval", "size": nx},
                       "y": {"kind": "interval", "size": ny}},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["x", "y"]},
                "s": {"type": "unknown", "shape": ["x", "y"]}
            },
            "equations": [
                {"lhs": "s", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                    "ranges": {"i": [1, nx], "j": [1, ny]},
                    "expr": {"op": "+", "args": [
                        {"op": "*", "args": [2.0, {"op": "index", "args": ["u", "i", "j"]}]},
                        {"op": "*", "args": [10.0, "i"]},
                        "j"]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                    "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "i", "j"]}], "wrt": "t"},
                    "ranges": {"i": [1, nx], "j": [1, ny]}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                    "ranges": {"i": [1, nx], "j": [1, ny]},
                    "expr": {"op": "neg", "args": [{"op": "index", "args": ["s", "i", "j"]}]}}}
            ]
        }}
    });
    let compiled = compile(doc);
    let (prog, report) = taped(compiled.build_tape(&HashSet::new()));
    assert!(report.fallbacks.is_empty(), "{:?}", report.fallbacks);
    assert!(
        prog.col_major,
        "a 2-D state lays the program out column-major"
    );
    assert!(
        prog.exports.iter().any(|(n, _)| n == "M.s"),
        "fixture must export `s`"
    );
    let n = nx * ny;
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let mut ctx = super::exec::TapeCtx::new(std::sync::Arc::new(prog));
    ctx.set_exports_active(true);
    let mut allocated = None;
    for seed in [3u64, 11] {
        let state = seeded_state(n, seed, -2.0, 2.0);
        let (dy_ref, _) = compiled.debug_eval_rhs(&state, 0.0, &params);
        let mut dy = vec![f64::NAN; n];
        let mut stats = RhsStats::default();
        let call = super::super::RhsCall {
            rhs_rules: &compiled.rhs_rules,
            observed_rules: &compiled.observed_rules,
            var_shapes: &compiled.var_shapes,
            param_names: &compiled.param_names,
            state: &state,
            params: &param_vec,
            forcing: &compiled.forcing,
            t: 0.0,
            declared: &compiled.declared_names,
            ops: &compiled.operators,
        };
        super::exec::run_tape_call(&mut ctx, &call, &mut dy, &mut stats);
        for (k, (a, b)) in dy.iter().zip(&dy_ref).enumerate() {
            assert_eq!(a.to_bits(), b.to_bits(), "seed {seed}: dy[{k}]");
        }
        let s = ctx.exec.obs.get("M.s").expect("s published");
        assert_eq!(s.shape(), &[nx, ny], "the published array is logical");
        for i in 0..nx {
            for j in 0..ny {
                // The state vector is column-major: u[i, j] at i + nx * j.
                let u = state[i + nx * j];
                let want = 2.0 * u + 10.0 * (i + 1) as f64 + (j + 1) as f64;
                assert_eq!(
                    s[ndarray::IxDyn(&[i, j])].to_bits(),
                    want.to_bits(),
                    "seed {seed}: s[{i}, {j}]"
                );
            }
        }
        let now = ctx.export_elems_allocated();
        assert!(now >= n, "s's array is allocated");
        match allocated {
            None => allocated = Some(now),
            Some(first) => assert_eq!(now, first, "a second publish allocates nothing"),
        }
    }
}

/// Superop composition: arith chains and the extended (mask / clamp) pairs
/// merge into `Bin2`, with bitwise `dy` equality across fused/unfused
/// programs on BOTH executors (the fixture A/B) — a superop applies the
/// identical scalar kernels in the identical order, so no bit may move.
#[test]
fn ab_superop_extended_pairs() {
    let n = 9;
    let u = ix("u", vec![json!("i")]);
    let v = ix("v", vec![json!("i")]);
    // ((u * 2.5 + v) * u - 1.5) / (v + 3.0): a four-op arith chain plus a
    // divisor.
    let chain = json!({"op": "/", "args": [
        {"op": "-", "args": [
            {"op": "*", "args": [
                {"op": "+", "args": [{"op": "*", "args": [u.clone(), 2.5]}, v.clone()]},
                u.clone()
            ]},
            1.5
        ]},
        {"op": "+", "args": [v.clone(), 3.0]}
    ]});
    // ifelse(u*v > 1, max(min(u, v), 0.1), u): the multiply-into-mask
    // (Mul,Gt) and clamp (Min,Max) extended pairs feeding a Select.
    let limiter = json!({"op": "ifelse", "args": [
        {"op": ">", "args": [{"op": "*", "args": [u.clone(), v.clone()]}, 1.0]},
        {"op": "max", "args": [{"op": "min", "args": [u.clone(), v.clone()]}, 0.1]},
        u.clone()
    ]});
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_superops"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "v": {"type": "unknown", "shape": ["i"]}
            },
            "equations": [
                d_eq("u", n, chain),
                d_eq("v", n, limiter)
            ]
        }}
    });
    // Default configuration (ext pairs on) through the standard fixture
    // A/B: fused + unfused × reference + fast executors.
    let prog = ab_check(doc, -3.0, 3.0);
    let has_ext_bin2 = prog.fused.iter().any(|f| {
        f.micro.iter().any(|m| {
            matches!(m, MicroOp::Bin2 { op1, op2, .. }
                if matches!((op1, op2),
                    (crate::simulate_array::BinCode::Mul, crate::simulate_array::BinCode::Gt)
                    | (crate::simulate_array::BinCode::Min, crate::simulate_array::BinCode::Max)))
        })
    });
    assert!(
        has_ext_bin2,
        "expected an extended-pair Bin2 ((Mul,Gt) or (Min,Max)) in the fused program"
    );
}

// ---------------------------------------------------------------------------
// Issue #101 — a ONE-operand `broadcast` must apply its `fn`.
// ---------------------------------------------------------------------------

/// A method-of-lines model whose tendency is `rhs`, over an `[i]`-shaped state
/// and an `[i]`-shaped observed `s = 0.5 * u` for `rhs` to consume. Array-shaped
/// on purpose: a scalar model never exercises the whole-array broadcast path, and the
/// array path is where the evaluators could disagree.
fn bcast_doc(name: &str, n: i64, rhs: serde_json::Value) -> serde_json::Value {
    json!({
        "esm": "2.0.0",
        "metadata": {"name": name},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "s": {"type": "unknown", "shape": ["i"]}
            },
            "equations": [
                {"lhs": "s",
                 "rhs": agg(n, json!({"op": "*", "args": [0.5, ix("u", vec![json!("i")])]}))},
                d_eq("u", n, rhs)
            ]
        }}
    })
}

/// `dy` from both evaluation paths: the interpreter and the tape (reference
/// executor over the FUSED program). Returns them in that order.
fn dy_two_ways(doc: serde_json::Value, state: &[f64]) -> [Vec<f64>; 2] {
    let compiled = compile(doc);
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let (dy_oracle, _) = compiled.debug_eval_rhs(state, 0.0, &params);
    let (prog, report) = taped(compiled.build_tape(&HashSet::new()));
    assert!(
        report.fallbacks.is_empty(),
        "the tape must lower this model with no fallback, else the tape path is untested: {:?}",
        report.fallbacks
    );
    let mut dy_tape = vec![0.0f64; state.len()];
    run_reference(&prog, &compiled, state, &param_vec, 0.0, &mut dy_tape);
    [dy_oracle, dy_tape]
}

/// The regression itself. For each unary scalar operator `F`, the tendency
/// `broadcast(fn = F, [s])` must be BIT-IDENTICAL to the bare `F(s)` — on the
/// interpreter and on the tape.
///
/// Before the fix every path folded `args` through the BINARY kernel table, so a
/// single-element fold degenerated to the identity and every one of these
/// returned `s` unchanged (issue #101).
#[test]
fn unary_broadcast_matches_the_bare_node_on_both_paths() {
    let n = 6i64;
    // `s = 0.5 * u` and `u ∈ [0.25, 3)`, so every operand is inside the domain
    // of `log`/`sqrt` and no NaN can mask a divergence.
    let state = seeded_state(n as usize, 11, 0.25, 3.0);
    // `abs` is deliberately absent: the operands below are all positive, so
    // `abs` would be the identity on them and the vacuity guard would fire.
    for f in [
        "-", "neg", "log", "exp", "sqrt", "sin", "cos", "tanh", "floor", "not",
    ] {
        let operand = ix("s", vec![json!("i")]);
        let bare = json!({"op": f, "args": [operand]});
        let bcast = json!({"op": "broadcast", "fn": f, "args": [operand]});

        let [o_bare, t_bare] = dy_two_ways(bcast_doc("bare", n, bare), &state);
        let [o_bc, t_bc] = dy_two_ways(bcast_doc("bcast", n, bcast), &state);

        // Each path agrees with itself across the two spellings …
        assert_bits_eq(&o_bc, &o_bare, &format!("fn `{f}`: oracle"));
        assert_bits_eq(&t_bc, &t_bare, &format!("fn `{f}`: tape"));
        // … and the two paths agree with each other.
        assert_bits_eq(&t_bc, &o_bc, &format!("fn `{f}`: tape vs oracle"));

        // Guard against a vacuous pass: `F` must actually CHANGE the operand,
        // otherwise "broadcast == bare" would hold even with the bug present.
        let [o_id, _] = dy_two_ways(bcast_doc("id", n, ix("s", vec![json!("i")])), &state);
        assert!(
            o_bare
                .iter()
                .zip(o_id.iter())
                .any(|(a, b)| a.to_bits() != b.to_bits()),
            "fn `{f}` is the identity on this state — the test would pass vacuously"
        );
    }
}

/// The n-ary and binary spellings keep folding exactly as before: a 1-operand
/// `broadcast(fn = "+")` is the identity because `+(x)` IS `x`, and 2- and
/// 3-operand folds are unchanged. This is the arity rule stated in
/// `op_registry::check_broadcast_fn` — legal iff the bare node is legal.
#[test]
fn n_ary_broadcast_folds_are_unchanged() {
    let n = 6i64;
    let state = seeded_state(n as usize, 7, 0.25, 3.0);
    let s = || ix("s", vec![json!("i")]);
    let cases: Vec<(&str, serde_json::Value, serde_json::Value)> = vec![
        // (label, broadcast spelling, equivalent bare spelling)
        (
            "unary +",
            json!({"op": "broadcast", "fn": "+", "args": [s()]}),
            json!({"op": "+", "args": [s()]}),
        ),
        (
            "binary -",
            json!({"op": "broadcast", "fn": "-", "args": [s(), 0.25]}),
            json!({"op": "-", "args": [s(), 0.25]}),
        ),
        (
            "ternary *",
            json!({"op": "broadcast", "fn": "*", "args": [s(), 2.0, s()]}),
            json!({"op": "*", "args": [s(), 2.0, s()]}),
        ),
        (
            "binary min",
            json!({"op": "broadcast", "fn": "min", "args": [s(), 1.0]}),
            json!({"op": "min", "args": [s(), 1.0]}),
        ),
        (
            "binary atan2",
            json!({"op": "broadcast", "fn": "atan2", "args": [s(), 2.0]}),
            json!({"op": "atan2", "args": [s(), 2.0]}),
        ),
        (
            "ternary ifelse",
            json!({"op": "broadcast", "fn": "ifelse",
                   "args": [{"op": ">", "args": [s(), 0.5]}, s(), 0.125]}),
            json!({"op": "ifelse",
                   "args": [{"op": ">", "args": [s(), 0.5]}, s(), 0.125]}),
        ),
    ];
    for (label, bcast, bare) in cases {
        let [o_bare, t_bare] = dy_two_ways(bcast_doc("bare", n, bare), &state);
        let [o_bc, t_bc] = dy_two_ways(bcast_doc("bcast", n, bcast), &state);
        assert_bits_eq(&o_bc, &o_bare, &format!("{label}: oracle"));
        assert_bits_eq(&t_bc, &t_bare, &format!("{label}: tape"));
    }
}

/// The numbers from the issue report, as a closed-form check rather than a
/// cross-spelling one: `s = 0.5 * u`, so `D(u) = broadcast(fn="-", [s])` is
/// `-0.5 * u` — and NOT `+0.5 * u`, which is what the fold-degeneracy produced.
#[test]
fn unary_broadcast_minus_negates() {
    let n = 3i64;
    let state = vec![1.0, 2.0, 4.0];
    let rhs = json!({"op": "broadcast", "fn": "-", "args": [ix("s", vec![json!("i")])]});
    for dy in dy_two_ways(bcast_doc("neg_check", n, rhs), &state) {
        assert_bits_eq(&dy, &[-0.5, -1.0, -2.0], "broadcast(fn=\"-\") must negate");
    }
}

// ---------------------------------------------------------------------------
// Phase 2 tape growth: `Instr::ConstArray`, `Instr::Reduce`, and the observed
// shapes that let a reader of a per-cell-produced observed stay on the tape.
// ---------------------------------------------------------------------------

/// Every fold of the program, as `(source box, folded leading axes, output
/// slot)`: an `Instr::Reduce`, or one a fused group absorbed (which folds its
/// box's leading axes down to `n_inner` elements).
fn reductions(prog: &TapeProgram) -> Vec<(DimU, usize, SlotId)> {
    let mut out = Vec::new();
    for i in &prog.instrs {
        match i {
            Instr::Reduce {
                axes,
                src_shape,
                out: o,
                ..
            } => {
                assert!(
                    axes.iter().enumerate().all(|(k, &a)| a as usize == k),
                    "the tape folds leading axes"
                );
                out.push((src_shape.clone(), axes.len(), *o));
            }
            Instr::Fused { spec } => {
                let fs = &prog.fused[*spec as usize];
                if let Some(r) = &fs.reduce {
                    let mut inner = 1usize;
                    let mut kept = 0usize;
                    while inner < r.n_inner {
                        kept += 1;
                        inner *= fs.shape[fs.shape.len() - kept];
                    }
                    assert_eq!(inner, r.n_inner, "n_inner is a trailing sub-box");
                    out.push((fs.shape.clone(), fs.shape.len() - kept, r.out));
                }
            }
            _ => {}
        }
    }
    out
}

/// An array-valued `const` observed, consumed elementwise and through a
/// gather. Before `Instr::ConstArray` the `const` rule bailed and took every
/// reader with it.
#[test]
fn ab_const_array_observed() {
    let n = 4;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_const_array"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "zc": {"type": "unknown", "shape": ["i"]},
                "f": {"type": "unknown", "shape": ["i"]}
            },
            "equations": [
                {"lhs": "zc", "rhs": {"op": "const", "args": [],
                                      "value": [0.25, -1.5, 2.0, 3.75]}},
                {"lhs": "f", "rhs": {"op": "+", "args": [
                    1, {"op": "cos", "args": [{"op": "*", "args": [3.5, "zc"]}]}]}},
                d_eq("u", n, json!({"op": "*", "args": [
                    ix("f", vec![json!("i")]),
                    ix("zc", vec![wrap(json!({"op": "+", "args": ["i", 1]}), 1, n)])
                ]}))
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    assert_eq!(
        opcount(&prog, "ConstArray"),
        1,
        "the literal is stored once"
    );
    assert_eq!(prog.tables.const_data.len(), 1);
    assert_eq!(&prog.tables.const_data[0].shape[..], &[4]);
    assert_eq!(
        &prog.tables.const_data[0].values[..],
        &[0.25, -1.5, 2.0, 3.75]
    );
    // CONST cadence: the literal is stored once per solve, not per RHS call.
    let store = prog
        .instrs
        .iter()
        .position(|i| matches!(i, Instr::ConstArray { .. }))
        .expect("ConstArray emitted");
    assert_eq!(prog.section_of(store), Cadence::Const);
}

/// A reference whose operator body is an array literal, read through
/// `index` inside a `faq` over the box (the `o3[k] = index(tbl(), k)` form
/// of a column climatology table): it is the literal (esm-spec §9.6.4 rule
/// 2), read as the literal written inline is. Directly, through a second
/// reference, scaled, at a clamped shifted subscript, as the array a
/// reference binds to another operator's parameter, and in a state
/// derivative; at two nodes and at four (the parameter's read at `j + 1`
/// needs two).
#[test]
fn ab_reference_to_const_array() {
    for n in [2i64, 4] {
        let vals: Vec<f64> = (0..n).map(|i| 0.25 + 0.5 * i as f64).collect();
        let over = |body: serde_json::Value| faq(&["k"], json!({"k": {"from": "nodes"}}), body);
        let at = |name: &str, sub: serde_json::Value| idx(apply(name, json!({})), &[sub]);
        let model = json!({
            "operators": {
                "tbl": {"params": [], "body": {"op": "const", "args": [], "value": vals}},
                "tbl2": {"params": [], "body": apply("tbl", json!({}))},
                "lerp": {"params": ["tab", "j", "f"], "body": op("+", vec![
                    idx(json!("tab"), &[json!("j")]),
                    op("*", vec![json!("f"), op("-", vec![
                        idx(json!("tab"), &[op("+", vec![json!("j"), json!(1)])]),
                        idx(json!("tab"), &[json!("j")])])])])}
            },
            "variables": {
                "a": {"type": "parameter", "default": 2.0},
                "o3": {"type": "unknown", "shape": ["nodes"]},
                "o3n": {"type": "unknown", "shape": ["nodes"]},
                "sh": {"type": "unknown", "shape": ["nodes"]},
                "lp": {"type": "unknown", "shape": ["nodes"]},
                "u": {"type": "unknown", "shape": ["nodes"], "default": 1.0}
            },
            "equations": [
                {"lhs": "o3", "rhs": over(at("tbl", json!("k")))},
                {"lhs": "o3n", "rhs": op("*", vec![json!("a"), over(at("tbl2", json!("k")))])},
                {"lhs": "sh", "rhs": over(at("tbl",
                    op("min", vec![op("+", vec![json!("k"), json!(1)]), json!(n)])))},
                {"lhs": "lp", "rhs": over(apply("lerp", json!({
                    "tab": apply("tbl2", json!({})),
                    "j": op("max", vec![op("-", vec![json!("k"), json!(1)]), json!(1)]),
                    "f": op("*", vec![json!(0.25), json!("a")])})))},
                {"lhs": d_lhs("u", &["k"], json!({"k": {"from": "nodes"}})),
                 "rhs": over(op("*", vec![
                     op("-", vec![op("+", vec![
                         ix("o3", vec![json!("k")]), ix("o3n", vec![json!("k")]),
                         ix("sh", vec![json!("k")]), ix("lp", vec![json!("k")]),
                         at("tbl", json!("k"))])]),
                     ix("u", vec![json!("k")])]))}
            ]
        });
        let (prog, _) = oracle_ab(document(
            "reference_to_const_array",
            json!({"nodes": {"kind": "interval", "size": n}}),
            model,
        ));
        assert!(count_where(&prog, |x| matches!(x, Instr::Call { .. })) > 0);
    }
}

/// Rank-0 `faq`s — every index contracted, scalar result — one per reduction
/// kernel, each folded by `Instr::Reduce`. `sum` over a sign-mixed state is
/// the order-sensitive case: a different association would move bits.
#[test]
fn ab_rank0_scalar_reductions() {
    let n = 5;
    let red = |kind: &str| {
        json!({"op": "faq", "args": [], "output_idx": [], "reduce": kind,
               "ranges": {"j": [1, n]},
               "expr": {"op": "*", "args": [ix("u", vec![json!("j")]), 1.5]}})
    };
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_rank0_reduce"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "s": {"type": "unknown", "default": 0.0},
                "tot": {"type": "unknown"},
                "prod": {"type": "unknown"},
                "hi": {"type": "unknown"},
                "lo": {"type": "unknown"}
            },
            "equations": [
                {"lhs": "tot", "rhs": red("+")},
                {"lhs": "prod", "rhs": red("*")},
                {"lhs": "hi", "rhs": red("max")},
                {"lhs": "lo", "rhs": red("min")},
                {"lhs": {"op": "D", "args": ["s"], "wrt": "t"},
                 "rhs": {"op": "+", "args": ["tot", "prod", "hi", "lo"]}},
                d_eq("u", n, json!({"op": "*", "args": ["tot", ix("u", vec![json!("i")])]}))
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    let folds = reductions(&prog);
    assert_eq!(folds.len(), 4, "one fold per reduction rule");
    for (src_shape, n_axes, out) in folds {
        assert_eq!(n_axes, 1, "the single contracted axis");
        assert_eq!(&src_shape[..], &[n as usize]);
        assert!(prog.tables.slots[out as usize].scalar, "rank-0 output");
    }
}

/// A two-axis rank-0 reduction: the fold order is LEXICOGRAPHIC over the
/// contracted names (last fastest), which is `CartesianTuples`' odometer. A
/// body that is not associativity-neutral (mixed magnitudes) would move bits
/// under any other order, so the bitwise A/B is the assertion.
#[test]
fn ab_rank0_reduction_two_contracted_axes() {
    let n = 4;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_rank0_reduce_2d"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "s": {"type": "unknown", "default": 0.0},
                "tot": {"type": "unknown"}
            },
            "equations": [
                {"lhs": "tot", "rhs": {"op": "faq", "args": [], "output_idx": [],
                    "ranges": {"j": [1, n], "k": [1, n]},
                    "expr": {"op": "*", "args": [
                        {"op": "^", "args": [10.0, "k"]},
                        ix("u", vec![json!("j")])]}}},
                {"lhs": {"op": "D", "args": ["s"], "wrt": "t"}, "rhs": "tot"},
                d_eq("u", n, json!({"op": "*", "args": ["tot", ix("u", vec![json!("i")])]}))
            ]
        }}
    });
    let prog = ab_check(doc, -3.0, 3.0);
    let folds = reductions(&prog);
    let (src_shape, n_axes, _) = folds.first().expect("a fold emitted");
    assert_eq!(*n_axes, 2);
    assert_eq!(&src_shape[..], &[n as usize, n as usize]);
}

/// A filtered rank-0 reduction tapes: the excluded tuples are SKIPPED (their
/// term replaced by a value the fold leaves unchanged), so the fold visits
/// the oracle's terms in the oracle's order.
#[test]
fn ab_rank0_reduction_with_a_filter() {
    let n = 4;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_rank0_filter"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "s": {"type": "unknown", "default": 0.0},
                "tot": {"type": "unknown"}
            },
            "equations": [
                {"lhs": "tot", "rhs": {"op": "faq", "args": [], "output_idx": [],
                    "ranges": {"j": [1, n]},
                    "filter": {"op": "<=", "args": ["j", 2]},
                    "expr": ix("u", vec![json!("j")])}},
                {"lhs": {"op": "D", "args": ["s"], "wrt": "t"}, "rhs": "tot"},
                d_eq("u", n, ix("u", vec![json!("i")]))
            ]
        }}
    });
    let prog = ab_check(doc, -2.0, 2.0);
    assert_eq!(reductions(&prog).len(), 1, "one fold");
}

/// A rule that reads an observed the tape DECLINES (a recurrence it does not
/// lower, [`untaped_self_read`]) declines at the read, naming the observed:
/// there is no operand for a value that is not on the tape.
#[test]
fn a_reader_of_a_declined_observed_declines_at_the_read() {
    let n = 6;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_declined_producer_shape"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "r": {"type": "unknown", "shape": ["i"]},
                "g": {"type": "unknown", "shape": ["i"]}
            },
            "equations": [
                // A causal self-reference: `r[i]` reads `r[i-1]`, through a
                // part of the body the tape's sweep does not lower.
                {"lhs": "r", "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "ranges": {"i": [1, n]},
                    // The base case is an `ifelse` guard INSIDE the body: a
                    // self-read of an unpublished cell is a fault, never a
                    // zero (CONFORMANCE_SPEC §5.19.4).
                    "expr": {"op": "ifelse", "args": [
                        {"op": "<=", "args": ["i", 1]},
                        ix("u", vec![json!("i")]),
                        {"op": "+", "args": [
                            ix("u", vec![json!("i")]),
                            {"op": "*", "args": [
                                0.5,
                                untaped_self_read("r", json!({"op": "-", "args": ["i", 1]}))]}
                        ]}
                    ]}}},
                // …read elementwise, and through a shifted gather.
                {"lhs": "g", "rhs": {"op": "*", "args": [2.0, "r"]}},
                d_eq("u", n, json!({"op": "-", "args": [
                    ix("g", vec![json!("i")]),
                    ix("r", vec![wrap(json!({"op": "+", "args": ["i", 1]}), 1, n)])
                ]}))
            ]
        }}
    });
    let declined = declined_check(doc);
    let rules = declined.declined_rules();
    let names: Vec<&str> = rules.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["M.r", "M.g", "D(M.u)"]);
    for (name, reason) in &rules[1..] {
        assert!(
            reason.contains("observed `M.r` is produced by a declined rule")
                || reason.contains("observed `M.g` is produced by a declined rule"),
            "{name}: {reason}"
        );
    }
}

/// The phase-2 spike fixture end to end: all three gaps at once (an
/// array-valued `const`, a reader of it, a prefix-scan aggregate and a rank-0
/// reduction), loaded from the corpus rather than restated here.
#[test]
fn ab_elementwise_observed_gather_fixture() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(
        "../../tests/conformance/elementwise_observed_gather/fixtures/elementwise_gather.esm",
    );
    let file = crate::parse::load_path(&path).expect("corpus fixture loads");
    let compiled = ArrayCompiled::from_file(&file).expect("fixture compiles");
    for (label, fuse) in [("fused", Some(superop_cfg())), ("unfused", None)] {
        let (prog, report) = taped(compiled.build_tape_opts(&HashSet::new(), fuse));
        assert!(
            report.fallbacks.is_empty(),
            "{label}: {:?}",
            report.fallbacks
        );
        // Four observeds, `D(s)`, and `D(u)` as ONE rule over its four cells.
        assert_eq!(report.n_taped, 6, "{label}: all six rules");
        assert_eq!(opcount(&prog, "ConstArray"), 1, "{label}");
        assert_eq!(opcount(&prog, "Reduce"), 1, "{label}");

        let n = compiled.state_variable_names().len();
        let params = HashMap::new();
        let param_vec = compiled.debug_resolve_params(&params);
        for seed in 0..3u64 {
            let state = seeded_state(n, seed, -2.0, 2.0);
            for &t in &[0.0, 1.0] {
                let (dy_ref, _) = compiled.debug_eval_rhs(&state, t, &params);
                let mut dy = vec![0.0f64; n];
                run_reference(&prog, &compiled, &state, &param_vec, t, &mut dy);
                for (k, (a, b)) in dy.iter().zip(dy_ref.iter()).enumerate() {
                    assert_eq!(
                        a.to_bits(),
                        b.to_bits(),
                        "{label} seed {seed} t {t}: dy[{k}] {a:?} vs {b:?}"
                    );
                }
            }
        }
    }
    // …and through the production fast executor on a warm scratch.
    let n = compiled.state_variable_names().len();
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let mut fast = compiled
        .debug_new_scratch_taped()
        .expect("the tape lowers every rule");
    for seed in 0..3u64 {
        let state = seeded_state(n, seed, -2.0, 2.0);
        for &t in &[0.0, 1.0] {
            let (dy_ref, _) = compiled.debug_eval_rhs(&state, t, &params);
            assert_fast_matches(
                &compiled,
                &mut fast,
                &param_vec,
                &state,
                t,
                &dy_ref,
                "elementwise_gather fixture",
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Index widths (#474).
// ---------------------------------------------------------------------------

/// More entries than a 16-bit index can name. Each fixture below puts
/// something past this bound, so a program-table index narrowed to 16 bits,
/// or a fused group allowed to outgrow its 16-bit local indices, reads
/// another entry's value and the bitwise comparison fails.
const PAST_U16: usize = 70_000;

/// Scalar states and parameters straddle the 16-bit boundary. The six
/// equations at the ends of the chain read both neighbours and a parameter
/// from the opposite end of the table. Each equation between them reads its
/// right neighbour only, so those equations form one lane program with more
/// lanes than a 16-bit index can count, whose evenly spaced state reads and
/// `dy` writes cross the boundary inside the program.
#[test]
fn ab_state_and_parameter_indices_past_u16() {
    let max = usize::from(u16::MAX);
    // Six end equations plus more than `max + 1` filler lanes.
    let n = max + 8;
    let state = |k: usize| format!("u{k:05}");
    let param = |k: usize| format!("c{k:05}");
    let mut vars = serde_json::Map::new();
    for k in 0..n {
        vars.insert(state(k), json!({"type": "unknown", "default": 1.0}));
        vars.insert(
            param(k),
            json!({"type": "parameter", "default": 1.0 + k as f64 * 1e-3}),
        );
    }
    let eqs: Vec<serde_json::Value> = (0..n)
        .map(|k| {
            let rhs = if k < 3 || k >= n - 3 {
                let left = k.checked_sub(1).map_or(json!(0), |j| json!(state(j)));
                let right = if k + 1 == n {
                    json!(0)
                } else {
                    json!(state(k + 1))
                };
                json!({"op": "*", "args": [param(n - 1 - k), {"op": "-", "args": [
                    {"op": "+", "args": [left, right]},
                    {"op": "*", "args": [2, state(k)]}
                ]}]})
            } else {
                json!({"op": "*", "args": [-0.125, state(k + 1)]})
            };
            json!({
                "lhs": {"op": "D", "args": [state(k)], "wrt": "t"},
                "rhs": rhs
            })
        })
        .collect();
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_wide_state_indices"},
        "models": {"M": {"variables": vars, "equations": eqs}}
    });
    let prog = ab_check(doc, -1.0, 1.0);
    assert_eq!(prog.state_vars.len(), n);
    assert_eq!(prog.params_len, n);
    assert!(prog.state_vars[max + 1].flat_offset > max);
    // The fused tape can batch the scalar writes into a lane program.
    let wide_dy = prog
        .tables
        .dy_writes
        .iter()
        .any(|w| w.scalar_flat.is_some_and(|i| i > max))
        || prog.lanes.iter().any(|group| {
            group.writes.iter().any(|w| match &w.dst {
                LaneDst::Dy(ix) => (0..group.lanes as usize).any(|l| ix.at(l) as usize > max),
                LaneDst::Slot(_) => false,
            })
        });
    assert!(
        wide_dy,
        "a scalar derivative must write beyond the 16-bit boundary"
    );
    // The filler lane program: more than `max + 1` lanes, reading an evenly
    // spaced run of states that starts below the boundary and ends above it.
    let crosses = |ix: &LaneIx, lanes: usize| {
        matches!(ix, LaneIx::Affine { .. })
            && ix.at(0) as usize <= max
            && ix.at(lanes - 1) as usize > max
    };
    let wide_group = prog.lanes.iter().any(|group| {
        let lanes = group.lanes as usize;
        lanes > max + 1
            && group
                .inputs
                .iter()
                .any(|t| t.kind == LaneKind::State && crosses(&t.ix, lanes))
            && group
                .writes
                .iter()
                .any(|w| matches!(&w.dst, LaneDst::Dy(ix) if crosses(ix, lanes)))
    });
    assert!(
        wide_group,
        "a lane program must span more lanes than 16 bits count, reading and \
         writing an evenly spaced run across the boundary"
    );
}

/// More micro-ops and distinct scalar operands on one box than a fused
/// group's 16-bit local indices can name: `D(u[i]) = Σ_j j·u[i]` over
/// `PAST_U16` terms. The fusion pass has to split the box into several
/// groups, each within [`GroupIx`], and the split program must still match
/// the interpreter bit for bit.
#[test]
fn ab_fused_box_past_u16_splits_into_groups() {
    let n = 8;
    let terms: Vec<serde_json::Value> = (1..=PAST_U16)
        .map(|j| json!({"op": "*", "args": [j as f64 * 0.5, ix("u", vec![json!("i")])]}))
        .collect();
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_wide_fused_box"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i"]}},
            "equations": [d_eq("u", n, json!({"op": "+", "args": terms}))]
        }}
    });
    // Every term depends only on the seeded state, never on time.
    let prog = ab_check_at_times(doc, -1.0, 1.0, &[0.37]);
    assert!(
        prog.fused.len() > 1,
        "the box must be split across groups, got {}",
        prog.fused.len()
    );
    let scalars: usize = prog.fused.iter().map(|f| f.scalars.len()).sum();
    assert!(
        scalars > GroupIx::MAX as usize,
        "the fixture must put more scalar operands on the box than one group can index ({scalars})"
    );
    for f in &prog.fused {
        let regs = f.n_regs as usize + f.n_load_regs as usize;
        assert!(
            f.micro.len() < GroupIx::MAX as usize
                && f.scalars.len() < GroupIx::MAX as usize
                && regs < GroupIx::MAX as usize,
            "a group outgrew its local indices"
        );
    }
}

/// A shaped parameter's inline array default reaches the tape as the numbers
/// it was declared with — one `ConstArray` whose payload is the row-major
/// data — and the taped right-hand side agrees bit for bit with the
/// interpreter, which reads the same default back from the `const` literal.
#[test]
fn a_shaped_parameter_default_is_taped_from_its_data() {
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "shaped_param_data", "authors": ["tape tests"]},
        "index_sets": {"x": {"kind": "interval", "size": 3}, "y": {"kind": "interval", "size": 2}},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "units": "1", "default": 1.0, "shape": ["x", "y"]},
                "w": {"type": "parameter", "units": "1", "shape": ["x", "y"],
                      "default": [[0.5, -1.25], [2.0, 3.5], [-0.75, 1e-3]]}
            },
            "equations": [{
                "lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                        "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "i", "j"]}], "wrt": "t"},
                        "ranges": {"i": [1, 3], "j": [1, 2]}},
                "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                        "ranges": {"i": [1, 3], "j": [1, 2]},
                        "expr": {"op": "*", "args": [
                            {"op": "index", "args": ["w", "i", "j"]},
                            {"op": "index", "args": ["u", "i", "j"]}]}}
            }]
        }}
    });
    let prog = ab_check(doc.clone(), -2.0, 2.0);
    let payloads: Vec<&ConstArrayData> = prog.tables.const_data.iter().collect();
    // A column-major program stores the box axis-reversed (`layout`).
    let (shape, values): ([usize; 2], [f64; 6]) = if prog.col_major {
        ([2, 3], [0.5, 2.0, -0.75, -1.25, 3.5, 1e-3])
    } else {
        ([3, 2], [0.5, -1.25, 2.0, 3.5, -0.75, 1e-3])
    };
    assert!(
        payloads
            .iter()
            .any(|d| d.shape[..] == shape && d.values[..] == values),
        "the default's row-major data is a ConstArray payload: {payloads:?}"
    );
    // And against the per-cell oracle.
    let compiled = compile(doc);
    let n = compiled.state_variable_names().len();
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let state = seeded_state(n, 7, -2.0, 2.0);
    let (dy_oracle, _) = compiled.debug_eval_rhs(&state, 0.0, &params);
    let mut scratch = compiled
        .debug_new_scratch_taped()
        .expect("the tape lowers every rule");
    let mut dy = vec![0.0f64; n];
    compiled.debug_eval_rhs_into(
        &state,
        0.0,
        &param_vec,
        &mut dy,
        &mut scratch,
        &mut RhsStats::default(),
    );
    let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(&dy), bits(&dy_oracle));
}

// ---------------------------------------------------------------------------
// `Instr::IndexGather`.
// ---------------------------------------------------------------------------

/// `D(u[i]) = Σ_k κ (u[nbr[i, k]] - u[i])` on an unstructured neighbour
/// table: one `IndexGather` over the promoted `(k, i)` box, with subscripts
/// that exercise the interpreter's rounding (`2.5` rounds away from zero,
/// `2.49` down) and its zero ghost (0, n + 1, a negative subscript).
#[test]
fn ab_index_gather_unstructured() {
    let n = 6;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_index_gather"},
        "index_sets": {"cells": {"kind": "interval", "size": n},
                       "nb": {"kind": "interval", "size": 3}},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["cells"], "default": 1.0},
                "nbr": {"type": "unknown", "shape": ["cells", "nb"]},
                "kappa": {"type": "parameter", "default": 0.3}
            },
            "equations": [
                {"lhs": "nbr", "rhs": {"op": "const", "args": [], "value": [
                    [2, 6, 3], [1, 3, 0], [2.5, 4, 7], [3, 5, -1], [2.49, 6, 1], [5, 1, 4]]}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                         "expr": {"op": "D", "args": [ix("u", vec![json!("i")])], "wrt": "t"},
                         "ranges": {"i": {"from": "cells"}}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                         "ranges": {"i": {"from": "cells"}, "k": {"from": "nb"}},
                         "expr": {"op": "*", "args": ["kappa", {"op": "-", "args": [
                             {"op": "index", "args": ["u",
                                 {"op": "index", "args": ["nbr", "i", "k"]}]},
                             ix("u", vec![json!("i")])]}]}}}
            ]
        }}
    });
    let prog = ab_check(doc, -1.0, 2.0);
    // Fusion folds the gather into the group that consumes it: a pre-loaded
    // input rather than a materialized [k, i] box.
    assert_eq!(prog.tables.index_gathers.len(), 1);
    assert_eq!(opcount(&prog, "IndexGather"), 0, "folded away");
    assert!(
        prog.fused.iter().any(|f| f
            .inputs
            .iter()
            .any(|i| i.index.is_some_and(|fi| fi.n == n as usize))),
        "a fused group reads the source through the subscript"
    );
    let spec = &prog.tables.index_gathers[0];
    assert_eq!(spec.axes[..], [GatherAxis::Data]);
    assert_eq!(&spec.shape[..], &[3, n as usize], "the promoted (k, i) box");
}

fn broadcast_subscript_doc(cells: usize) -> serde_json::Value {
    // This box makes row[c] a chunk gather with strides [1, 0]:
    // the per-cell indices are broadcast across levels.
    let (levels, rows) = (12, 3);
    let row = ix("row", vec![json!("c")]);
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_broadcast_subscript"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["c", "l"]},
                "row": {"type": "unknown", "shape": ["c"]},
                "table": {"type": "unknown", "shape": ["r", "l"]}
            },
            "equations": [
                d_eq_over("row", &["c"], json!({"c": [1, cells]}), json!(0)),
                d_eq_over("table", &["r", "l"], json!({"r": [1, rows], "l": [1, levels]}), json!(0)),
                d_eq_over("u", &["c", "l"], json!({"c": [1, cells], "l": [1, levels]}),
                    op("*", vec![
                        plus(ix("u", vec![json!("c"), json!("l")]), row.clone()),
                        ix("table", vec![row, json!("l")]),
                    ]))
            ]
        }}
    })
}

#[test]
fn wide_broadcast_subscript_spans_partial_blocks() {
    let prog = ab_check_compiled(&compile(broadcast_subscript_doc(257)), 1.0, 3.0, &[0.0]);
    assert!(prog.col_major);
    assert_eq!(opcount(&prog, "IndexGather"), 1);
}

#[test]
fn index_gather_keeps_broadcast_subscripts_materialized() {
    let doc = broadcast_subscript_doc(10);
    let compiled = compile(doc.clone());
    let (prog, _) = taped(compiled.build_tape_layout(&HashSet::new(), Some(superop_cfg()), false));
    // Check before execution: folding a gather onto the short row input
    // can read past the end of that input.
    assert_eq!(
        opcount(&prog, "IndexGather"),
        1,
        "the broadcast subscript needs a materialized gather"
    );
    ab_check(doc, 1.0, 3.0);
}

/// The rule of [`super::narrow::narrow_call_subscripts`]: a data subscript
/// that does not vary along the innermost axes of its box is resolved once
/// per run of those axes, and the run is copied. `row[c]` picks the leading
/// level of `t[r, a, e]` (a contiguous run), and the middle axis of
/// `s[e, r, a]` (a strided one); it is read past both ends (the zero ghost)
/// and between the levels (rounded).
#[test]
fn a_subscript_constant_along_a_run_is_resolved_once() {
    let (cells, na, rows) = (9, 5, 4);
    let sets = |v: &[(&str, usize)]| -> serde_json::Value {
        v.iter()
            .map(|(k, n)| (k.to_string(), json!([1, n])))
            .collect::<serde_json::Map<_, _>>()
            .into()
    };
    let at = |v: &str, ix_: &[&str]| ix(v, ix_.iter().map(|x| json!(x)).collect());
    let row = at("row", &["c"]);
    let doc = |also: bool, ne: usize| {
        // The table read at a fixed last subscript steps over a stride along `a`.
        let nt = ne.max(2);
        let mut rhs = plus(
            op(
                "*",
                vec![
                    at("u", &["c", "a", "e"]),
                    ix("tb", vec![row.clone(), json!("a"), json!("e")]),
                ],
            ),
            ix("s", vec![json!("e"), row.clone(), json!("a")]),
        );
        rhs = plus(rhs, ix("tb", vec![row.clone(), json!("a"), json!(2)]));
        if also {
            rhs = plus(rhs, row.clone());
        }
        json!({
            "esm": "2.0.0",
            "metadata": {"name": "tape_subscript_run"},
            "models": {"M": {
                "variables": {
                    "u": {"type": "unknown", "shape": ["c", "a", "e"]},
                    "row": {"type": "unknown", "shape": ["c"]},
                    "tb": {"type": "unknown", "shape": ["r", "a", "e"]},
                    "s": {"type": "unknown", "shape": ["e", "r", "a"]}
                },
                "equations": [
                    d_eq_over("row", &["c"], sets(&[("c", cells)]), json!(0)),
                    d_eq_over("tb", &["r", "a", "e"],
                        sets(&[("r", rows), ("a", na), ("e", nt)]), json!(0)),
                    d_eq_over("s", &["e", "r", "a"],
                        sets(&[("e", ne), ("r", rows), ("a", na)]), json!(0)),
                    d_eq_over("u", &["c", "a", "e"],
                        sets(&[("c", cells), ("a", na), ("e", ne)]), rhs)
                ]
            }}
        })
    };
    // One element along `e` ends the box in an axis of extent 1.
    for (also, ne) in [(false, 7), (true, 7), (false, 1), (true, 1)] {
        let compiled = compile(doc(also, ne));
        let prog = taped(compiled.build_tape_layout(&HashSet::new(), Some(superop_cfg()), false)).0;
        let subs: Vec<_> = prog
            .instrs
            .iter()
            .filter_map(|i| match i {
                Instr::IndexGather {
                    idx: Operand::Slot(s),
                    ..
                } => Some(*s),
                _ => None,
            })
            .collect();
        let shape = |s: SlotId| &prog.tables.slots[s as usize].shape[..];
        assert_eq!(subs.len(), 3, "{:?}", prog.instrs);
        assert_eq!(subs[0], subs[1], "both reads share the narrowed subscript");
        assert_eq!(shape(subs[0]), [cells, 1, 1]);
        assert_eq!(shape(subs[2]), [cells, 1]);

        // One resolution per cell for each of the three reads.
        let mut scratch = scratch_with(&compiled, prog);
        let state = seeded_state(compiled.state_variable_names().len(), 7, -1.0, 6.0);
        SUBSCRIPT_RESOLUTIONS.set(0);
        FULL_STRIDED_RUNS.set(0);
        fast_dy(&compiled, &mut scratch, &state, 0.0, &[]);
        assert_eq!(SUBSCRIPT_RESOLUTIONS.get(), 3 * cells);
        if ne == 1 {
            // Both tb reads span all five a elements in one strided row per cell.
            assert_eq!(FULL_STRIDED_RUNS.get(), 2);
        }

        // As many with the cells innermost, where a row of them is read at a
        // time; a position past the ends is resolved again for each read.
        let prog = taped(compiled.build_tape(&HashSet::new())).0;
        assert!(prog.col_major);
        let mut scratch = scratch_with(&compiled, prog);
        let state: Vec<f64> = state.iter().map(|x| x.clamp(1.0, rows as f64)).collect();
        SUBSCRIPT_RESOLUTIONS.set(0);
        fast_dy(&compiled, &mut scratch, &state, 0.0, &[]);
        assert_eq!(SUBSCRIPT_RESOLUTIONS.get(), 3 * cells);
        ab_check(doc(also, ne), -1.0, 6.0);
    }
}

/// A two-axis source with one data subscript and one affine axis
/// (`w[nbr[i], j]`), and a data subscript that is a scalar. Neither is the
/// rank-1 form fusion folds, so both stay instructions.
#[test]
fn ab_index_gather_mixed_axes() {
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_index_gather_mixed"},
        "index_sets": {"cells": {"kind": "interval", "size": 4},
                       "lev": {"kind": "interval", "size": 3}},
        "models": {"M": {
            "variables": {
                "w": {"type": "unknown", "shape": ["cells", "lev"], "default": 1.0},
                "nbr": {"type": "unknown", "shape": ["cells"]},
                "pick": {"type": "parameter", "default": 3.0}
            },
            "equations": [
                {"lhs": "nbr", "rhs": {"op": "const", "args": [], "value": [4, 1, 0, 2]}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                         "expr": {"op": "D", "args": [{"op": "index", "args": ["w", "i", "j"]}],
                                  "wrt": "t"},
                         "ranges": {"i": {"from": "cells"}, "j": {"from": "lev"}}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                         "ranges": {"i": {"from": "cells"}, "j": {"from": "lev"}},
                         "expr": {"op": "+", "args": [
                             {"op": "index", "args": ["w",
                                 {"op": "index", "args": ["nbr", "i"]}, "j"]},
                             {"op": "index", "args": ["w", "pick", "j"]}]}}}
            ]
        }}
    });
    let prog = ab_check(doc, -1.0, 2.0);
    assert_eq!(opcount(&prog, "IndexGather"), 2);
}

/// Per-variable element types (esm-spec §11.3.1) on the tape: a binary32
/// observed beside a binary64 one, each with a predicate at the other
/// precision inside it. Every instruction carries the precision it was
/// lowered at, fusion keeps the two apart, and both executors agree with the
/// interpreter bit for bit, fused and unfused.
#[test]
fn ab_float32_variables_beside_float64_neighbours() {
    use crate::precision::Precision;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/element_type/float32_state_float64_neighbour.esm");
    let text = std::fs::read_to_string(&path).expect("fixture reads");
    let doc: serde_json::Value = serde_json::from_str(&text).expect("fixture is JSON");
    let file = typed(doc);
    let env = crate::precision_infer::env_of_file(&file).expect("precision environment");
    let annotated = crate::precision_infer::annotated(&file)
        .expect("precision inference")
        .expect("the fixture declares element types");
    let _env = env.enter();
    let compiled = ArrayCompiled::from_file(&annotated).expect("fixture compiles");
    let (prog, report) = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg())));
    assert!(report.fallbacks.is_empty(), "{:?}", report.fallbacks);
    assert_eq!(prog.precision.len(), prog.instrs.len());
    assert!(prog.precision.contains(&Precision::Float32));
    assert!(prog.precision.contains(&Precision::Float64));

    let n = compiled.state_variable_names().len();
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let prog_uf = taped(compiled.build_tape_opts(&HashSet::new(), None)).0;
    let mut fast = compiled
        .debug_new_scratch_taped()
        .expect("the tape lowers every rule");
    assert!(fast.has_tape());
    for seed in 0..4u64 {
        let state = seeded_state(n, seed, -1.0, 1.0);
        let (want, _) = compiled.debug_eval_rhs(&state, 0.0, &params);
        let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        for (label, p) in [("fused", &prog), ("unfused", &prog_uf)] {
            let mut dy = vec![0.0f64; n];
            run_reference(p, &compiled, &state, &param_vec, 0.0, &mut dy);
            assert_eq!(
                bits(&dy),
                bits(&want),
                "seed {seed}: {label} reference executor"
            );
        }
        let mut dy = vec![0.0f64; n];
        compiled.debug_eval_rhs_into(
            &state,
            0.0,
            &param_vec,
            &mut dy,
            &mut fast,
            &mut RhsStats::default(),
        );
        assert_eq!(bits(&dy), bits(&want), "seed {seed}: fast executor");
    }
}

/// A state-driven causal self-reference (esm-spec §4.3.1.1) over a 2-D frame
/// whose recurrence axis is the SECOND one (so the sweep's outer loop is not
/// the row-major one), with a banded lag window under a `filter`, an `ifelse`
/// on the contracted symbol, a const-array read by a frame symbol, a state read
/// and a parameter-valued lag — read back by the derivative, so every executor
/// runs the sweep on every call. `n` is the recurrence axis's extent.
fn recurrence_doc(n: i64) -> serde_json::Value {
    let w = json!({"op": "const", "args": [], "value": [0.0, 0.5, -0.25, 0.125]});
    let body = json!({"op": "ifelse", "args": [
        {"op": "==", "args": ["a", 0]},
        {"op": "+", "args": [
            {"op": "index", "args": ["u", "i"]},
            {"op": "*", "args": [0.1, "j"]}
        ]},
        {"op": "*", "args": [
            {"op": "max", "args": [
                {"op": "index", "args": ["r", "i", {"op": "-", "args": ["j", "a"]}]}, -1.0]},
            {"op": "index", "args": [w, {"op": "+", "args": ["a", 1]}]}
        ]}
    ]});
    let lagged = json!({"op": "ifelse", "args": [
        {"op": "<=", "args": ["j", "L"]},
        0.0,
        {"op": "index", "args": ["r", "i", {"op": "-", "args": ["j", "L"]}]}
    ]});
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_recurrence"},
        "models": {"M": {
            "variables": {
                "L": {"type": "parameter", "default": 2},
                "u": {"type": "unknown", "shape": ["i"]},
                "r": {"type": "unknown", "shape": ["i", "j"]},
                "q": {"type": "unknown", "shape": ["i", "j"]}
            },
            "equations": [
                {"lhs": "r", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                    "reduce": "+",
                    "ranges": {"i": [1, 3], "j": [1, n], "a": [0, 3]},
                    "filter": {"op": "<=", "args": ["a", {"op": "-", "args": ["j", 1]}]},
                    "expr": body}},
                {"lhs": "q", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                    "ranges": {"i": [1, 3], "j": [1, n]},
                    "expr": {"op": "+", "args": [
                        {"op": "index", "args": ["r", "i", "j"]}, lagged]}}},
                {
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "expr": {"op": "D", "args": [
                                {"op": "index", "args": ["u", "i"]}], "wrt": "t"},
                            "ranges": {"i": [1, 3]}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "ranges": {"i": [1, 3]},
                            "expr": {"op": "*", "args": [-0.01,
                                {"op": "index", "args": ["q", "i", n]}]}}
                }
            ]
        }}
    })
}

#[test]
fn ab_recurrence_sweep() {
    let prog = ab_check(recurrence_doc(6), -2.0, 2.0);
    // One sweep, and nothing in its body fused.
    assert_eq!(opcount(&prog, "Sweep"), 1);
    assert!(opcount(&prog, "ScalarRead") > 0);
    // The body is lowered once: the program and the sweep's body do not grow
    // with the frame.
    let body_len = |p: &TapeProgram| p.tables.sweeps[0].body_len;
    let small = taped(compile(recurrence_doc(6)).build_tape_opts(&HashSet::new(), None)).0;
    let large = taped(compile(recurrence_doc(600)).build_tape_opts(&HashSet::new(), None)).0;
    assert_eq!(body_len(&small), body_len(&large));
    assert_eq!(small.instrs.len(), large.instrs.len());
}

/// `f(x) = 0.5 x² / (1 + x²) + 0.25 x`, which uses `x` three times.
fn f_of(x: serde_json::Value) -> serde_json::Value {
    json!({"op": "+", "args": [
        {"op": "/", "args": [
            {"op": "*", "args": [0.5, {"op": "*", "args": [x.clone(), x.clone()]}]},
            {"op": "+", "args": [1.0, {"op": "*", "args": [x.clone(), x.clone()]}]}]},
        {"op": "*", "args": [0.25, x]}]})
}

/// A recurrence group whose member `b` applies `f` nested `depth` deep to a
/// same-cell read of member `a`: as a tree that holds `3^depth` copies of the
/// read, while it has only about `depth` distinct subtrees. `inline` writes
/// the expansion out, as a document arrives once its operator imports are
/// expanded; otherwise `b` applies the model's operator `f`.
fn nested_operator_group_doc(depth: usize, inline: bool) -> serde_json::Value {
    let mut b_body = json!({"op": "index", "args": ["a", "i", "j"]});
    for _ in 0..depth {
        b_body = if inline {
            f_of(b_body)
        } else {
            json!({"op": "apply_operator", "args": [], "name": "f", "bindings": {"x": b_body}})
        };
    }
    let cell = |body: serde_json::Value| {
        json!({"op": "faq", "args": [], "output_idx": ["i", "j"],
               "ranges": {"i": [1, 4], "j": [1, 6]}, "expr": body})
    };
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "group_nested_operator"},
        "models": {"M": {
            "operators": {"f": {"params": ["x"], "body": f_of(json!("x"))}},
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "a": {"type": "unknown", "shape": ["i", "j"]},
                "b": {"type": "unknown", "shape": ["i", "j"]}
            },
            "equations": [
                {"lhs": "a", "rhs": cell(json!({"op": "ifelse", "args": [
                    {"op": "<=", "args": ["j", 1]},
                    {"op": "index", "args": ["u", "i"]},
                    {"op": "+", "args": [
                        {"op": "*", "args": [0.5,
                            {"op": "index", "args": ["b", "i", {"op": "-", "args": ["j", 1]}]}]},
                        {"op": "*", "args": [0.1, "i"]}]}]}))},
                {"lhs": "b", "rhs": cell(b_body)},
                {
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "i"]}],
                                     "wrt": "t"},
                            "ranges": {"i": [1, 4]}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "ranges": {"i": [1, 4]},
                            "expr": {"op": "*", "args": [-0.01,
                                {"op": "index", "args": ["b", "i", 6]}]}}
                }
            ]
        }}
    })
}

/// Stacking a recurrence group keeps the subtrees its members share, so
/// value numbering lowers a nested operator expansion once per distinct
/// subtree: one more level adds `f`'s few instructions, not three times the
/// body. Every executor still matches the per-cell oracle.
#[test]
fn recurrence_group_shares_nested_operator_expansions() {
    for inline in [true, false] {
        let body_len = |depth| {
            let doc = nested_operator_group_doc(depth, inline);
            let prog = taped(compile(doc).build_tape_opts(&HashSet::new(), None)).0;
            assert_eq!(opcount(&prog, "Sweep"), 1);
            prog.tables.sweeps[0].body_len
        };
        let (five, six) = (body_len(5), body_len(6));
        assert!(
            six - five <= 12,
            "inline {inline}: one level of f: {five} -> {six}"
        );
        assert!(six < 150, "inline {inline}: depth 6 body: {six}");
        ab_check(nested_operator_group_doc(6, inline), -2.0, 2.0);
    }
}

#[test]
fn recurrence_group_value_numbering_respects_precision() {
    let mut doc = nested_operator_group_doc(0, true);
    doc["models"]["M"]["variables"]["key"] =
        json!({"type": "parameter", "element_type": "Float32", "default": 0.0});
    let a = ix("a", vec![json!("i"), json!("j")]);
    let e = op(
        "-",
        vec![
            plus(json!(16777216), op(">", vec![a, json!(0)])),
            json!(16777216),
        ],
    );
    // For positive a, e is 1 in the Float64 product and 0 in the Float32 comparison.
    doc["models"]["M"]["equations"][1]["rhs"]["expr"] =
        op("*", vec![e.clone(), op("==", vec![json!("key"), e])]);

    let (prog, _) = oracle_ab(doc);
    assert_eq!(opcount(&prog, "Sweep"), 1);
}

// ---------------------------------------------------------------------------
// Nested rank-0 reductions, mixed-box branches, faults behind conditions.
// ---------------------------------------------------------------------------

/// A 2-D document over `x(3) × y(2)` with one state `u` and `D(u) = rhs`.
fn doc_2d(vars: serde_json::Value, rhs_expr: serde_json::Value) -> serde_json::Value {
    let mut variables = json!({"u": {"type": "unknown", "units": "1", "default": 0.5,
                                     "shape": ["x", "y"]}});
    for (k, v) in vars.as_object().expect("variables") {
        variables[k] = v.clone();
    }
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "lazy_shapes", "authors": ["tape tests"]},
        "index_sets": {"x": {"kind": "interval", "size": 3}, "y": {"kind": "interval", "size": 2}},
        "models": {"M": {
            "variables": variables,
            "equations": [{
                "lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                        "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "i", "j"]}],
                                 "wrt": "t"},
                        "ranges": {"i": [1, 3], "j": [1, 2]}},
                "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                        "ranges": {"i": [1, 3], "j": [1, 2]}, "expr": rhs_expr}
            }]
        }}
    })
}

fn u_at(i: serde_json::Value, j: serde_json::Value) -> serde_json::Value {
    json!({"op": "index", "args": ["u", i, j]})
}

#[test]
fn a_rank_0_faq_nested_in_a_box_is_taped_per_cell_and_once() {
    // Per cell: sum_k u[i, k] * w[k] (reads the box's `i`), filtered k != j.
    let per_cell = json!({"op": "faq", "args": [], "output_idx": [],
        "ranges": {"k": [1, 2]},
        "filter": {"op": "!=", "args": ["k", "j"]},
        "expr": {"op": "*", "args": [u_at(json!("i"), json!("k")),
                                     {"op": "index", "args": ["w", "k"]}]}});
    // Per row, broadcast along j: sum_k u[i, k] (reads `i` only).
    let per_row = json!({"op": "faq", "args": [], "output_idx": [],
        "ranges": {"k": [1, 2]}, "expr": u_at(json!("i"), json!("k"))});
    // Once: sum_{a, b} u[a, b] (reads nothing of the box).
    let once = json!({"op": "faq", "args": [], "output_idx": [],
        "ranges": {"a": [1, 3], "b": [1, 2]}, "expr": u_at(json!("a"), json!("b"))});
    let doc = doc_2d(
        json!({"w": {"type": "parameter", "units": "1", "shape": ["y"], "default": [0.25, -3.0]}}),
        json!({"op": "+", "args": [
            {"op": "*", "args": [per_cell, u_at(json!("i"), json!("j"))]},
            {"op": "*", "args": [once, 1e-3]},
            {"op": "*", "args": [per_row, u_at(json!("i"), json!("j")), 0.5]}]}),
    );
    let prog = ab_check(doc, -2.0, 2.0);
    assert!(
        prog.instrs
            .iter()
            .any(|i| matches!(i, Instr::Reduce { .. }))
            || prog.fused.iter().any(|f| f.reduce.is_some()),
        "the reductions are folds, not unrolled terms"
    );
}

#[test]
fn a_scalar_condition_joins_a_scalar_arm_and_an_array_arm() {
    for flag in [0.0, 1.0] {
        let doc = doc_2d(
            json!({"flag": {"type": "parameter", "units": "1", "default": flag}}),
            json!({"op": "ifelse", "args": [
                {"op": ">", "args": ["flag", 0.5]}, -1.5, u_at(json!("i"), json!("j"))]}),
        );
        ab_check(doc, -2.0, 2.0);
    }
}

/// `D(u[i,j]) = ifelse(u[i,j] > 0, c[i, j + 1], 0) + ifelse(u[i,j] < -1, c[i - 1, j], 0)`
/// over a 3×2 inline `c`: the first arm reads past `c` at `j = 2`, the
/// second before it at `i = 1`. Whether — and which — fault the oracle
/// latches depends on the state.
fn guarded_doc() -> serde_json::Value {
    let c = json!({"op": "const", "args": [], "value": [[1.0, 2.0], [3.0, 4.0], [5.0, 6.0]]});
    let read = |di: i64, dj: i64| {
        json!({"op": "index", "args": [c.clone(),
            {"op": "+", "args": ["i", di]}, {"op": "+", "args": ["j", dj]}]})
    };
    doc_2d(
        json!({}),
        json!({"op": "+", "args": [
            {"op": "ifelse", "args": [{"op": ">", "args": [u_at(json!("i"), json!("j")), 0.0]},
                                      read(0, 1), 0.0]},
            {"op": "ifelse", "args": [{"op": "<", "args": [u_at(json!("i"), json!("j")), -1.0]},
                                      read(-1, 0), 0.0]}]}),
    )
}

#[test]
fn a_fault_behind_a_state_condition_fires_where_the_oracle_reaches_it() {
    let compiled = compile(guarded_doc());
    let n = compiled.state_variable_names().len();
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let progs = [
        taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0,
        taped(compiled.build_tape_opts(&HashSet::new(), None)).0,
        taped(compiled.build_tape_layout(&HashSet::new(), Some(superop_cfg()), false)).0,
    ];
    assert!(
        progs[0]
            .instrs
            .iter()
            .any(|i| matches!(i, Instr::FaultScan { .. })),
        "the guarded reads lower to a fault scan"
    );
    // Hand-picked states (column-major `u`): none reached, only the j = 2
    // read, only the i = 1 read, both (the oracle meets (1, 1)'s first),
    // plus seeded ones.
    let mut states: Vec<Vec<f64>> = vec![
        vec![-0.5; n],
        vec![-0.5, -0.5, -0.5, -0.5, 0.5, -0.5],
        vec![-2.0, -0.5, -0.5, -0.5, -0.5, -0.5],
        vec![-2.0, -0.5, -0.5, 0.5, 0.5, 0.5],
        vec![0.5, -0.5, -0.5, 0.5, -0.5, -0.5],
    ];
    states.extend((0..6).map(|s| seeded_state(n, s, -2.0, 2.0)));
    let mut fired = [false; 2];
    for state in &states {
        crate::simulate_array::take_const_array_oob();
        let (dy_ref, _) = compiled.debug_eval_rhs(state, 0.0, &params);
        let want = crate::simulate_array::take_const_array_oob();
        fired[usize::from(want.is_some())] = true;
        for (k, prog) in progs.iter().enumerate() {
            let mut dy = vec![0.0f64; n];
            run_reference(prog, &compiled, state, &param_vec, 0.0, &mut dy);
            assert_eq!(
                crate::simulate_array::take_const_array_oob(),
                want,
                "program {k} ref"
            );
            let mut scratch = super::super::RhsScratch::new(&compiled.var_shapes);
            scratch.install_tape(std::sync::Arc::new(match k {
                0 => taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0,
                1 => taped(compiled.build_tape_opts(&HashSet::new(), None)).0,
                _ => {
                    taped(compiled.build_tape_layout(&HashSet::new(), Some(superop_cfg()), false)).0
                }
            }));
            let mut dy_fast = vec![0.0f64; n];
            compiled.debug_eval_rhs_into(
                state,
                0.0,
                &param_vec,
                &mut dy_fast,
                &mut scratch,
                &mut RhsStats::default(),
            );
            assert_eq!(
                crate::simulate_array::take_const_array_oob(),
                want,
                "program {k} fast"
            );
            let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&dy_fast), bits(&dy_ref), "program {k}: dy");
            assert_eq!(bits(&dy), bits(&dy_ref), "program {k}: reference dy");
        }
    }
    assert_eq!(
        fired,
        [true, true],
        "the states cover both a fault and none"
    );
}

/// Two rules over the 3×2 box, `D(u[i,j]) = rhs_u` then `D(v[i,j]) = rhs_v`,
/// with scalar parameters `p`, `q`, `r` (each `index(·, 1)` of one is an
/// `E_TREEWALK_INDEX_ON_SCALAR` fault naming it).
fn two_rule_doc(rhs_u: serde_json::Value, rhs_v: serde_json::Value) -> serde_json::Value {
    let eq = |var: &str, rhs: serde_json::Value| {
        json!({
            "lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                    "expr": {"op": "D", "args": [{"op": "index", "args": [var, "i", "j"]}],
                             "wrt": "t"},
                    "ranges": {"i": [1, 3], "j": [1, 2]}},
            "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                    "ranges": {"i": [1, 3], "j": [1, 2]}, "expr": rhs}
        })
    };
    let state = json!({"type": "unknown", "units": "1", "default": 0.5, "shape": ["x", "y"]});
    let param = json!({"type": "parameter", "units": "1", "default": 2.0});
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "rule_faults", "authors": ["tape tests"]},
        "index_sets": {"x": {"kind": "interval", "size": 3}, "y": {"kind": "interval", "size": 2}},
        "models": {"M": {
            "variables": {"u": state.clone(), "v": state,
                          "p": param.clone(), "q": param.clone(), "r": param},
            "equations": [eq("u", rhs_u), eq("v", rhs_v)]
        }}
    })
}

/// `index(name, 1)` of a scalar parameter: a fault at every evaluation.
fn on_scalar(name: &str) -> serde_json::Value {
    json!({"op": "index", "args": [name, 1]})
}

/// `ifelse(t > 0.5, arm, 0)`: a runtime-scalar branch the oracle takes only
/// for `t > 0.5`.
fn after_half(arm: serde_json::Value) -> serde_json::Value {
    json!({"op": "ifelse", "args": [{"op": ">", "args": ["t", 0.5]}, arm, 0.0]})
}

/// Run every tape build of `doc` through both executors at each of `times`,
/// asserting the reported fault (message, so rule) is the oracle's, and that
/// the oracle faults at each. Returns the fused program.
fn assert_fault_parity(doc: serde_json::Value, times: &[f64]) -> TapeProgram {
    let compiled = compile(doc);
    let n = compiled.state_variable_names().len();
    let param_vec = compiled.debug_resolve_params(&HashMap::new());
    let build = |k: usize| match k {
        0 => taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0,
        1 => taped(compiled.build_tape_opts(&HashSet::new(), None)).0,
        _ => taped(compiled.build_tape_layout(&HashSet::new(), Some(superop_cfg()), false)).0,
    };
    let state = seeded_state(n, 7, -1.0, 1.0);
    for &t in times {
        crate::simulate_array::take_const_array_oob();
        compiled.debug_eval_rhs(&state, t, &HashMap::new());
        let want = crate::simulate_array::take_const_array_oob();
        assert!(want.is_some(), "the oracle faults at t = {t}");
        for k in 0..3 {
            let mut dy = vec![0.0f64; n];
            run_reference(&build(k), &compiled, &state, &param_vec, t, &mut dy);
            assert_eq!(
                crate::simulate_array::take_const_array_oob(),
                want,
                "program {k} ref, t = {t}"
            );
            let mut scratch = super::super::RhsScratch::new(&compiled.var_shapes);
            scratch.install_tape(std::sync::Arc::new(build(k)));
            compiled.debug_eval_rhs_into(
                &state,
                t,
                &param_vec,
                &mut dy,
                &mut scratch,
                &mut RhsStats::default(),
            );
            assert_eq!(
                crate::simulate_array::take_const_array_oob(),
                want,
                "program {k} fast, t = {t}"
            );
        }
    }
    build(0)
}

/// A fault in a runtime-scalar branch is a fault-scan candidate with its own
/// message; a later rule's certain fault must still name ITS message (the
/// message table and the fault order stay parallel).
#[test]
fn a_branch_fault_keeps_the_fault_tables_parallel() {
    let prog = assert_fault_parity(
        two_rule_doc(
            json!({"op": "+", "args": [after_half(on_scalar("q")), u_at(json!("i"), json!("j"))]}),
            on_scalar("r"),
        ),
        &[0.0],
    );
    assert_eq!(prog.tables.faults.len(), prog.tables.fault_order.len());
    assert!(
        prog.instrs
            .iter()
            .any(|i| matches!(i, Instr::FaultScan { .. }))
    );
}

/// `c[row, j]` of an inline 3×2 const array, `row` a computed subscript.
fn c_row(row: serde_json::Value) -> serde_json::Value {
    let c = json!({"op": "const", "args": [], "value": [[1.0, 2.0], [3.0, 4.0], [5.0, 6.0]]});
    json!({"op": "index", "args": [c, row, "j"]})
}

/// Rule 1's fault scan runs in the CONTINUOUS section (its condition reads
/// `t`); rule 2's certain fault would run in CONST, ahead of it. The oracle
/// walks rule 1 first, so rule 1's fault is the one reported — the lazy one
/// at `t = 1`, the certain one at `t = 0`.
#[test]
fn an_earlier_rules_fault_scan_latches_before_a_later_rules_certain_fault() {
    assert_fault_parity(
        two_rule_doc(
            json!({"op": "+", "args": [after_half(on_scalar("q")), on_scalar("p")]}),
            on_scalar("r"),
        ),
        &[0.0, 1.0],
    );
}

/// The same for an earlier rule's computed-subscript gather that faults at
/// run time (its subscript reads the state), and for a later rule's gather
/// whose subscript reads only a parameter (computed in CONST).
#[test]
fn run_time_gather_faults_keep_the_rule_order() {
    let past_end = json!({"op": "+", "args": [3,
        {"op": ">", "args": [u_at(json!("i"), json!("j")), -5.0]}]});
    assert_fault_parity(two_rule_doc(c_row(past_end), on_scalar("r")), &[0.0]);
    assert_fault_parity(
        two_rule_doc(
            json!({"op": "+", "args": [after_half(on_scalar("q")), u_at(json!("i"), json!("j"))]}),
            c_row(json!({"op": "+", "args": ["p", 2]})),
        ),
        &[0.0, 1.0],
    );
}

/// A column `u[k]` whose right-hand side is a `+` reduction (`variant`)
/// of terms that are all `-0.0`: `-(0 * exp(u[j]))`.
fn neg_zero_sum_doc(variant: &str) -> serde_json::Value {
    let n = 5;
    let u = |k: serde_json::Value| json!({"op": "index", "args": ["u", k]});
    let term = json!({"op": "-", "args": [
        {"op": "*", "args": [0.0, {"op": "exp", "args": [u(json!("j"))]}]}]});
    let sum = |out: serde_json::Value, ranges: serde_json::Value, filter: Option<&str>| {
        let mut f = json!({"op": "faq", "args": [], "output_idx": out, "reduce": "+",
            "ranges": ranges, "expr": term});
        if let Some(cmp) = filter {
            f["filter"] = json!({"op": cmp, "args": ["j", "k"]});
        }
        f
    };
    let column = |filter| sum(json!(["k"]), json!({"k": [1, n], "j": [1, n]}), filter);
    let mut variables = json!({"u": {"type": "unknown", "shape": ["k"]}});
    let mut equations = Vec::new();
    let rhs = match variant {
        "contraction" => column(None),
        "single" => sum(json!(["k"]), json!({"k": [1, n], "j": [2, 2]}), None),
        "weighted" => {
            let mut f = column(None);
            f["expr"] = json!({"op": "*", "args": [f["expr"].clone(), "k"]});
            f
        }
        "inclusive_scan" => column(Some("<=")),
        "reverse_scan" => column(Some(">=")),
        "observed" => {
            variables["s"] = json!({"type": "unknown", "shape": ["k"]});
            equations.push(json!({"lhs": "s", "rhs": column(None)}));
            json!({"op": "index", "args": ["s", "k"]})
        }
        "rank0" => {
            variables["s"] = json!({"type": "unknown"});
            equations.push(json!({"lhs": "s",
                "rhs": sum(json!([]), json!({"j": [1, n]}), None)}));
            json!("s")
        }
        "makearray_scan_total" => {
            variables["F"] = json!({"type": "unknown", "shape": ["kn"]});
            let f = json!({"op": "makearray", "args": [],
                "regions": [[[1, n]], [[n + 1, n + 1]]],
                "values": [column(Some("<")), sum(json!([]), json!({"j": [1, n]}), None)]});
            equations.push(json!({"lhs": "F", "rhs": f}));
            json!({"op": "index", "args": ["F", {"op": "+", "args": ["k", 1]}]})
        }
        _ => unreachable!(),
    };
    let rhs = if rhs["op"] == "faq" {
        rhs
    } else {
        json!({"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": [1, n]},
            "expr": rhs})
    };
    equations.push(json!({
        "lhs": {"op": "faq", "args": [], "output_idx": ["k"],
            "expr": {"op": "D", "args": [u(json!("k"))], "wrt": "t"},
            "ranges": {"k": [1, n]}},
        "rhs": rhs}));
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_neg_zero_sum"},
        "index_sets": {
            "k": {"kind": "interval", "size": n},
            "kn": {"kind": "interval", "size": n + 1}
        },
        "models": {"M": {"variables": variables, "equations": equations}}
    })
}

/// A non-empty `+` reduction is a fold seeded from `0` (esm-spec §4.3.1), so
/// one whose terms are all `-0.0` is `+0.0`: the interpreter and the tape
/// alike, for a contraction (as an equation, of one term, weighted by the
/// output index, as an observed, as a rank-0 total),
/// a forward and a reverse inclusive scan, and the makearray of an
/// exclusive scan and its column total.
#[test]
fn ab_an_all_negative_zero_sum_is_positive_zero() {
    for variant in [
        "contraction",
        "single",
        "weighted",
        "observed",
        "rank0",
        "inclusive_scan",
        "reverse_scan",
        "makearray_scan_total",
    ] {
        let doc = neg_zero_sum_doc(variant);
        ab_check(doc.clone(), -2.0, 2.0);
        let compiled = compile(doc);
        let n = compiled.state_variable_names().len();
        let state = seeded_state(n, 1, -2.0, 2.0);
        let (dy, _) = compiled.debug_eval_rhs(&state, 0.0, &HashMap::new());
        for (k, v) in dy.iter().enumerate() {
            assert_eq!(v.to_bits(), 0, "[{variant}] dy[{k}] = {v:?}, not +0.0");
        }
    }
}

/// A term of a two-axis box that reads only one of its axes, and carries
/// several operations, is evaluated once over that axis and broadcast along
/// the other (`lower_on_sub_box`); a short term stays in the box. Both are
/// bit-identical to the oracle.
#[test]
fn ab_sub_box_term_is_evaluated_once_per_axis_it_reads() {
    let n = 5i64;
    let doc = |term: serde_json::Value| {
        json!({
            "esm": "2.0.0",
            "metadata": {"name": "tape_sub_box_term"},
            "models": {"M": {
                "variables": {
                    "u": {"type": "unknown", "shape": ["i"]},
                    "P": {"type": "unknown", "shape": ["i", "j"]}
                },
                "equations": [
                    {"lhs": "P", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                        "ranges": {"i": [1, n], "j": [1, n]},
                        "expr": {"op": "*", "args": [term, "j"]}}},
                    d_eq_with_rhs("u", n, json!({"op": "faq", "args": [], "output_idx": ["i"],
                        "ranges": {"i": [1, n], "j": [1, n]},
                        "expr": {"op": "+", "args": [
                            {"op": "*", "args": [-0.1, ix("u", vec![json!("i")])]},
                            {"op": "*", "args": [0.01,
                                {"op": "index", "args": ["P", "i", "j"]}]}]}}))
                ]
            }}
        })
    };
    // The elementwise instructions over the one-axis box `[n]`.
    let sub_box_ops = |d: serde_json::Value| {
        let prog = taped(compile(d).build_tape_opts(&HashSet::new(), None)).0;
        prog.instrs
            .iter()
            .filter(|i| match i {
                Instr::Bin { out, .. } | Instr::Un { out, .. } => {
                    prog.tables.slots[*out as usize].shape.as_slice() == [n as usize]
                }
                _ => false,
            })
            .count()
    };
    let long = json!({"op": "-", "args": [
        {"op": "+", "args": [
            {"op": "*", "args": [ix("u", vec![json!("i")]), ix("u", vec![json!("i")])]},
            {"op": "sin", "args": [ix("u", vec![json!("i")])]}]},
        {"op": "*", "args": [0.5, ix("u", vec![json!("i")])]}]});
    let short =
        json!({"op": "+", "args": [{"op": "*", "args": [2.0, ix("u", vec![json!("i")])]}, 1.0]});
    ab_check(doc(long.clone()), -2.0, 2.0);
    ab_check(doc(short.clone()), -2.0, 2.0);
    assert!(sub_box_ops(doc(long)) >= 4, "the long term runs over [n]");
    assert_eq!(
        sub_box_ops(doc(short)),
        0,
        "the short term stays in the box"
    );
}

/// Over every corpus document the tape lowers, fused and unfused: the
/// mutable read visitor visits exactly the slots, in exactly the order, of
/// the read visitor.
#[test]
fn read_visitors_agree_across_the_corpus() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests");
    let mut docs = Vec::new();
    let mut stack = vec![root.join("conformance"), root.join("valid")];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).expect("the test corpus") {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "esm") {
                docs.push(p);
            }
        }
    }
    docs.sort();
    let mut checked = 0usize;
    for path in &docs {
        let build = |fuse: Option<super::fuse::SuperopCfg>| {
            std::panic::catch_unwind(|| {
                let file = crate::parse::load_path(path).ok()?;
                let compiled = ArrayCompiled::from_file(&file).ok()?;
                compiled.build_tape_opts(&HashSet::new(), fuse).0.ok()
            })
            .ok()
            .flatten()
        };
        for fuse in [Some(superop_cfg()), None] {
            let Some(mut prog) = build(fuse) else {
                continue;
            };
            for pc in 0..prog.instrs.len() {
                let mut reads = Vec::new();
                prog.instrs[pc].for_each_read(&prog.slot_tables(), |s| reads.push(s));
                let mut seen = Vec::new();
                let (instrs, mut t) = prog.instrs_and_tables_mut();
                instrs[pc].for_each_read_mut(&mut t, |s| seen.push(*s));
                assert_eq!(
                    reads,
                    seen,
                    "{}: instruction {pc} ({})",
                    path.display(),
                    prog.instrs[pc].opcode()
                );
            }
            checked += 1;
        }
    }
    assert!(checked > 20, "only {checked} programs built");
}
