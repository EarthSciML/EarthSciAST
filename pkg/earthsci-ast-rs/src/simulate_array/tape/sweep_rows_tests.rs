//! The row walk of recurrence sweeps (`exec::rows`) against the scalar sweep
//! and the per-cell oracle: `dy` bit for bit, and the latched fault.

use super::super::ArrayCompiled;
#[cfg(not(target_arch = "wasm32"))]
use super::exec::force_split;
use super::exec::{RowStats, force_rows, take_row_stats};
use super::taped;
use super::test_support::*;
use crate::simulate_array::take_const_array_oob;
use crate::{Compiler, ProblemOptions, RhsError, RhsProgram, esm_problem, rhs_program};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;

/// The row walk on (as the default) and off on this thread for the guard's
/// life.
struct Rows(Option<bool>);

impl Rows {
    fn set(on: bool) -> Rows {
        Rows(force_rows(Some(on)))
    }
}

impl Drop for Rows {
    fn drop(&mut self) {
        force_rows(self.0);
    }
}

/// Compare the fast executor with the row walk on and off (fresh scratch
/// each, `dy` and the latched fault), and every executor against the oracle
/// with it on, at `seeds` states in `[lo, hi)`. Returns what the row walk
/// did over the on-runs.
fn rows_vs_scalar(compiled: &ArrayCompiled, seeds: u64, lo: f64, hi: f64) -> RowStats {
    {
        let _on = Rows::set(true);
        ab(compiled, &no_params());
    }
    take_row_stats();
    let none = HashSet::new();
    let n = compiled.state_variable_names().len();
    let pv = compiled.debug_resolve_params(&Default::default());
    let mut stats = RowStats::default();
    for fused in [true, false] {
        let cfg = fused.then(superop_cfg);
        let build = || taped(compiled.build_tape_opts(&none, cfg)).0;
        for seed in 0..seeds {
            let state = seeded_state(n, seed, lo, hi);
            for t in [0.0, 0.7] {
                take_const_array_oob();
                let (on, f_on) = {
                    let _r = Rows::set(true);
                    let mut s = scratch_with(compiled, build());
                    let dy = fast_dy(compiled, &mut s, &state, t, &pv);
                    // A warm scratch keeps its row forms: run it again.
                    let again = fast_dy(compiled, &mut s, &state, t, &pv);
                    assert_bits_eq(&again, &dy, "rows, warm scratch");
                    (dy, take_const_array_oob())
                };
                let st = take_row_stats();
                stats.done += st.done;
                stats.refused += st.refused;
                stats.scalar_steps += st.scalar_steps;
                stats.demotions += st.demotions;
                stats.splits += st.splits;
                stats.max_ways = stats.max_ways.max(st.max_ways);
                stats.unary_lanes += st.unary_lanes;
                stats.masked_merges += st.masked_merges;
                stats.masked_merge_lanes += st.masked_merge_lanes;
                let (off, f_off) = {
                    let _r = Rows::set(false);
                    let mut s = scratch_with(compiled, build());
                    let dy = fast_dy(compiled, &mut s, &state, t, &pv);
                    (dy, take_const_array_oob())
                };
                assert_eq!(take_row_stats(), RowStats::default(), "rows off");
                let what = format!("seed {seed} t {t} fused {fused}");
                assert_bits_eq(&on, &off, &format!("{what}: rows vs scalar"));
                assert_eq!(f_on, f_off, "{what}: latched fault");
            }
        }
    }
    stats
}

pub(super) fn c3() -> Value {
    json!({"op": "const", "args": [], "value": [0.5, -1.25, 2.0]})
}

/// `D(u[i]) = -0.01 * r[i, n]` for a recurrence `r` over `i ∈ 1..ni`,
/// `j ∈ 1..n` (the recurrence axis) defined by `body`.
pub(super) fn lane_doc(ni: i64, n: i64, body: Value) -> Value {
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "sweep_rows"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "r": {"type": "unknown", "shape": ["i", "j"]}
            },
            "equations": [
                {"lhs": "r", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                    "ranges": {"i": [1, ni], "j": [1, n]}, "expr": body}},
                {
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "expr": {"op": "D", "args": [ix("u", vec![json!("i")])], "wrt": "t"},
                            "ranges": {"i": [1, ni]}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "ranges": {"i": [1, ni]},
                            "expr": op("*", vec![json!(-0.01), ix("r", vec![json!("i"), json!(n)])])}
                }
            ]
        }}
    })
}

pub(super) fn r_at(i: Value, j: Value) -> Value {
    ix("r", vec![i, j])
}

pub(super) fn prev() -> Value {
    r_at(json!("i"), op("-", vec![json!("j"), json!(1)]))
}

fn native_rhs(mut doc: Value) -> RhsProgram {
    doc["models"]["M"]["variables"]["u"]["default"] = json!(1.0);
    let problem = esm_problem(
        &typed(doc),
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        },
    )
    .expect("the sweep model builds");
    rhs_program(&problem).expect("native RHS")
}

fn eval_fresh(prog: &RhsProgram) -> Result<Vec<f64>, RhsError> {
    let state = vec![1.0; prog.n_states()];
    let mut dy = vec![0.0; state.len()];
    let params = prog
        .parameter_vector(&Default::default())
        .expect("parameters");
    prog.eval_into(
        &state,
        &[],
        &params,
        0.0,
        &prog.default_forcing(),
        &mut dy,
        &mut prog.new_workspace(),
    )?;
    Ok(dy)
}

/// Keep the register-heavy arm in the tape and skip it at t = 0. The arm sums
/// 600 terms and then their squares: the second sum reuses the first sum's
/// (value-numbered) terms, so all 600 are live at once and register
/// compaction cannot shrink the row below them.
fn wide_row_body(seed: Value, previous: Value) -> Value {
    let terms: Vec<Value> = (1..=600)
        .map(|k| op("*", vec![json!(k), previous.clone()]))
        .collect();
    let wide_body = op(
        "+",
        vec![
            op("+", terms.clone()),
            op(
                "+",
                terms
                    .iter()
                    .map(|t| op("*", vec![t.clone(), t.clone()]))
                    .collect(),
            ),
        ],
    );
    op(
        "ifelse",
        vec![
            op("==", vec![json!("j"), json!(1)]),
            seed,
            op(
                "ifelse",
                vec![op(">", vec![json!("t"), json!(1)]), wide_body, previous],
            ),
        ],
    )
}

#[test]
fn oversized_row_scratch_falls_back_to_scalar() {
    let prog = native_rhs(lane_doc(
        16_384,
        2,
        wide_row_body(ix("u", vec![json!("i")]), prev()),
    ));
    let scalar = {
        let _off = Rows::set(false);
        eval_fresh(&prog).expect("scalar sweep fits")
    };
    let _on = Rows::set(true);
    take_row_stats();
    let dy = eval_fresh(&prog).expect("oversized row runs scalar");
    assert_bits_eq(&dy, &scalar, "oversized row vs scalar");
    let st = take_row_stats();
    assert_eq!(st.refused, 1, "{st:?}");
    assert_eq!(st.done, 0, "{st:?}");
}

#[test]
fn oversized_row_scratch_demotes_a_lane_axis() {
    let seed = op("+", vec![ix("u", vec![json!("i")]), json!("k")]);
    let previous = ix(
        "r",
        vec![json!("i"), op("-", vec![json!("j"), json!(1)]), json!("k")],
    );
    let prog = native_rhs(three_axis_doc(128, 2, 128, wide_row_body(seed, previous)));
    let scalar = {
        let _off = Rows::set(false);
        eval_fresh(&prog).expect("scalar sweep fits")
    };
    let _on = Rows::set(true);
    take_row_stats();
    let dy = eval_fresh(&prog).expect("a narrower row fits");
    assert_bits_eq(&dy, &scalar, "narrower row vs scalar");
    let st = take_row_stats();
    assert_eq!(st.demotions, 1, "{st:?}");
    assert_eq!(st.done, 1, "{st:?}");
    assert_eq!(st.scalar_steps, 0, "{st:?}");
}

#[test]
fn nested_branches_run_arithmetic_and_merges_only_on_active_lanes() {
    let branch = |cond, yes, no| op("ifelse", vec![cond, yes, no]);
    let lane_le = |k| op("<=", vec![json!("i"), json!(k)]);
    let formula = |k| op("exp", vec![op("+", vec![prev(), json!(k)])]);
    let body = branch(
        op("==", vec![json!("j"), json!(1)]),
        ix("u", vec![json!("i")]),
        branch(
            lane_le(4),
            branch(lane_le(2), formula(-2), formula(-3)),
            branch(lane_le(6), formula(-4), formula(-5)),
        ),
    );
    let prog = native_rhs(lane_doc(8, 3, body));
    let scalar = {
        let _off = Rows::set(false);
        eval_fresh(&prog).expect("scalar sweep succeeds")
    };
    let _on = Rows::set(true);
    take_row_stats();
    let dy = eval_fresh(&prog).expect("row sweep succeeds");
    assert_bits_eq(&dy, &scalar, "nested branches vs scalar");
    let st = take_row_stats();
    assert_eq!(st.done, 1, "{st:?}");
    assert_eq!(st.unary_lanes, 8 * 2, "one exp per lane after the seed");
    assert!(st.masked_merges > 0, "{st:?}");
    assert_eq!(
        st.masked_merge_lanes,
        4 * st.masked_merges,
        "merges in each inner branch write half the row"
    );
}

/// Lanes along `i`; reads at offsets that vary along the row (a state read
/// at `max(ni + 1 - i - j, 1)`, a const array read at `min(i + j, 3)`, a
/// self-read whose lag depends on the lane); an untaken arm that
/// would fault (a const array read past its end) or divide by zero; and a
/// nested branch.
#[test]
fn rows_lanes_varying_reads_and_untaken_faults() {
    let ni = 5;
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            ix("u", vec![json!("i")]),
            op(
                "+",
                vec![
                    op(
                        "*",
                        vec![
                            json!(0.5),
                            op(
                                "ifelse",
                                vec![
                                    op(">", vec![prev(), json!(0.0)]),
                                    prev(),
                                    op("sin", vec![prev()]),
                                ],
                            ),
                        ],
                    ),
                    op(
                        "+",
                        vec![
                            // A state read whose position varies along the row.
                            op(
                                "*",
                                vec![
                                    json!(0.25),
                                    ix(
                                        "u",
                                        vec![op(
                                            "max",
                                            vec![
                                                op(
                                                    "-",
                                                    vec![
                                                        op("-", vec![json!(ni + 1), json!("i")]),
                                                        json!("j"),
                                                    ],
                                                ),
                                                json!(1),
                                            ],
                                        )],
                                    ),
                                ],
                            ),
                            op(
                                "+",
                                vec![
                                    // A const array read at a lane- and
                                    // step-dependent position, clamped.
                                    op(
                                        "*",
                                        vec![
                                            json!(0.125),
                                            idx(
                                                c3(),
                                                &[op(
                                                    "min",
                                                    vec![
                                                        op("+", vec![json!("i"), json!("j")]),
                                                        json!(3),
                                                    ],
                                                )],
                                            ),
                                        ],
                                    ),
                                    op(
                                        "+",
                                        vec![
                                            // A lag of 1 or 2 by lane.
                                            op(
                                                "ifelse",
                                                vec![
                                                    op(
                                                        "and",
                                                        vec![
                                                            op(">", vec![json!("i"), json!(2)]),
                                                            op(">", vec![json!("j"), json!(2)]),
                                                        ],
                                                    ),
                                                    op(
                                                        "*",
                                                        vec![
                                                            json!(0.0625),
                                                            r_at(
                                                                json!("i"),
                                                                op("-", vec![json!("j"), json!(2)]),
                                                            ),
                                                        ],
                                                    ),
                                                    json!(0.0),
                                                ],
                                            ),
                                            op(
                                                "+",
                                                vec![
                                                    // Faults past the end, but
                                                    // only where not taken.
                                                    op(
                                                        "ifelse",
                                                        vec![
                                                            op("<=", vec![json!("i"), json!(3)]),
                                                            idx(c3(), &[json!("i")]),
                                                            json!(0.25),
                                                        ],
                                                    ),
                                                    // Divides by zero only
                                                    // where not taken.
                                                    op(
                                                        "ifelse",
                                                        vec![
                                                            op("==", vec![json!("i"), json!(3)]),
                                                            json!(0.0),
                                                            op(
                                                                "/",
                                                                vec![
                                                                    json!(1.0),
                                                                    op(
                                                                        "-",
                                                                        vec![json!("i"), json!(3)],
                                                                    ),
                                                                ],
                                                            ),
                                                        ],
                                                    ),
                                                ],
                                            ),
                                        ],
                                    ),
                                ],
                            ),
                        ],
                    ),
                ],
            ),
        ],
    );
    let compiled = compile(lane_doc(ni, 7, body));
    let st = rows_vs_scalar(&compiled, 6, -2.0, 2.0);
    assert!(st.done > 0, "the rows must run: {st:?}");
    assert_eq!(st.refused, 0, "{st:?}");
    assert_eq!(st.scalar_steps, 0, "no fault is taken: {st:?}");
    assert_eq!(st.demotions, 0, "{st:?}");
}

/// A fault that IS taken, on some lanes at some steps depending on the
/// state: the scalar sweep latches it at its first cell, and the row walk
/// must hand that step back so the same fault is latched, with every value
/// the same.
#[test]
fn rows_taken_fault_is_latched_as_the_scalar_sweep_latches_it() {
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            ix("u", vec![json!("i")]),
            op(
                "ifelse",
                vec![
                    op(">", vec![prev(), json!(1.0)]),
                    // Past the end for i >= 2.
                    idx(c3(), &[op("+", vec![json!("i"), json!(1)])]),
                    op("+", vec![op("*", vec![json!(0.9), prev()]), json!(0.3)]),
                ],
            ),
        ],
    );
    let compiled = compile(lane_doc(4, 6, body));
    let st = rows_vs_scalar(&compiled, 8, -2.0, 2.0);
    assert!(st.done > 0, "{st:?}");
    assert!(st.scalar_steps > 0, "some seed must fault: {st:?}");
}

/// A frame of three axes with the recurrence on the middle one: the lanes
/// span the first and the last.
#[test]
fn rows_three_axis_frame() {
    let rv = |a: Value, b: Value, c: Value| ix("r", vec![a, b, c]);
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            op(
                "+",
                vec![
                    ix("u", vec![json!("i")]),
                    op("*", vec![json!(0.1), json!("k")]),
                ],
            ),
            op(
                "+",
                vec![
                    op(
                        "*",
                        vec![
                            json!(0.7),
                            rv(json!("i"), op("-", vec![json!("j"), json!(1)]), json!("k")),
                        ],
                    ),
                    op(
                        "*",
                        vec![
                            json!(0.2),
                            ix("u", vec![op("-", vec![json!(4), json!("k")])]),
                        ],
                    ),
                ],
            ),
        ],
    );
    let st = rows_vs_scalar(&compile(three_axis_doc(3, 5, 3, body)), 4, -2.0, 2.0);
    assert!(st.done > 0, "{st:?}");
    assert_eq!(st.demotions, 0, "{st:?}");
}

pub(super) fn three_axis_doc(ni: usize, nj: usize, nk: usize, body: Value) -> Value {
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "sweep_rows_3d"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "r": {"type": "unknown", "shape": ["i", "j", "k"]}
            },
            "equations": [
                {"lhs": "r", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j", "k"],
                    "ranges": {"i": [1, ni], "j": [1, nj], "k": [1, nk]}, "expr": body}},
                {
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "expr": {"op": "D", "args": [ix("u", vec![json!("i")])], "wrt": "t"},
                            "ranges": {"i": [1, ni]}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "ranges": {"i": [1, ni]},
                            "expr": op("-", vec![ix("r", vec![json!("i"), json!(nj), json!(1)]),
                                                 ix("r", vec![json!("i"), json!(nj), json!(nk)])])}
                }
            ]
        }}
    })
}

/// A recurrence group (esm-spec §4.3.1.2): `b` reads `a` at the same cell,
/// so the stacked frame's member axis is read within a row; the walk demotes
/// it to serial (once, remembered on the warm scratch) and the result is the
/// scalar sweep's.
#[test]
fn rows_recurrence_group_demotes_the_member_axis() {
    let (ni, n) = (4, 6);
    let a_body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            ix("u", vec![json!("i")]),
            op(
                "+",
                vec![
                    op(
                        "*",
                        vec![
                            json!(0.5),
                            ix("b", vec![json!("i"), op("-", vec![json!("j"), json!(1)])]),
                        ],
                    ),
                    op("*", vec![json!(0.1), json!("i")]),
                ],
            ),
        ],
    );
    let b_body = op(
        "+",
        vec![
            op(
                "*",
                vec![json!(0.75), ix("a", vec![json!("i"), json!("j")])],
            ),
            op("*", vec![json!(0.01), json!("j")]),
        ],
    );
    let member = |v: &str, body: Value| {
        json!({"lhs": v, "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
            "ranges": {"i": [1, ni], "j": [1, n]}, "expr": body}})
    };
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "sweep_rows_group"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "a": {"type": "unknown", "shape": ["i", "j"]},
                "b": {"type": "unknown", "shape": ["i", "j"]}
            },
            "equations": [
                member("a", a_body),
                member("b", b_body),
                {
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "expr": {"op": "D", "args": [ix("u", vec![json!("i")])], "wrt": "t"},
                            "ranges": {"i": [1, ni]}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "ranges": {"i": [1, ni]},
                            "expr": op("*", vec![json!(-0.01), ix("b", vec![json!("i"), json!(n)])])}
                }
            ]
        }}
    });
    let st = rows_vs_scalar(&compile(doc), 4, -2.0, 2.0);
    assert!(st.done > 0, "{st:?}");
    assert!(st.demotions > 0, "the member axis must be demoted: {st:?}");
    assert_eq!(st.refused, 0, "{st:?}");
}

/// Under `element_type: "Float32"` the cells are published and self-reads
/// rounded at binary32, as the scalar sweep rounds them.
#[test]
fn rows_float32_recurrence() {
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            ix("u", vec![json!("i")]),
            op(
                "+",
                vec![
                    op("*", vec![json!(1.0 / 3.0), prev()]),
                    op("exp", vec![op("*", vec![json!(0.1), json!("i")])]),
                ],
            ),
        ],
    );
    let mut doc = lane_doc(5, 9, body);
    doc["models"]["M"]["variables"]["r"]["element_type"] = json!("Float32");
    doc["models"]["M"]["variables"]["u"]["element_type"] = json!("Float32");
    take_row_stats();
    let _on = Rows::set(true);
    let _ = oracle_ab(doc);
    let st = take_row_stats();
    assert!(st.done > 0, "{st:?}");
}

/// `lane_doc` with a model-level operator `relax(tp, m)`: a gated
/// `0.5 tp + 0.1 u[m]`, else a const array read at `m + 1` (past the end for
/// `m >= 3`). The call is executed for the lanes whose arm takes it, all of
/// them as frames of one batched function execution.
fn call_doc(ni: i64, n: i64, floor: f64) -> Value {
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            ix("u", vec![json!("i")]),
            op(
                "ifelse",
                vec![
                    op("<", vec![prev(), json!(10.0)]),
                    apply("relax", json!({"tp": prev(), "m": json!("i")})),
                    // Untaken: divides by zero for i = 2.
                    op("/", vec![json!(1.0), op("-", vec![json!("i"), json!(2)])]),
                ],
            ),
        ],
    );
    let mut doc = lane_doc(ni, n, body);
    doc["models"]["M"]["operators"] = json!({"relax": {"params": ["tp", "m"],
        "body": op("ifelse", vec![
            op(">", vec![json!("tp"), json!(floor)]),
            op("+", vec![op("*", vec![json!(0.5), json!("tp")]),
                         op("*", vec![json!(0.1), ix("u", vec![json!("m")])])]),
            idx(c3(), &[op("+", vec![json!("m"), json!(1)])])])}});
    doc
}

fn table_sweep_doc(ni: i64, n: i64, len: usize, after_seed: Value) -> Value {
    let mut doc = lane_doc(
        ni,
        n,
        op(
            "ifelse",
            vec![
                op("==", vec![json!("j"), json!(1)]),
                ix("u", vec![json!("i")]),
                after_seed,
            ],
        ),
    );
    let table = json!({"op": "const", "args": [], "value": (1..=len).collect::<Vec<_>>()});
    doc["models"]["M"]["operators"] = json!({
        "lookup": {"params": ["x"], "body": idx(table, &[json!("x")])},
        "pair": {"params": ["x", "y"], "body": op("+", vec![
            apply("lookup", json!({"x": "x"})), apply("lookup", json!({"x": "y"}))])}
    });
    doc
}

#[test]
fn priming_scalar_sweep_reuses_frames_until_exit() {
    use super::exec::take_frame_creations;
    use super::ir::Instr;

    for n in [32, 128] {
        let mut doc = table_sweep_doc(1, n, n as usize, apply("lookup", json!({"x": prev()})));
        let model = &mut doc["models"]["M"];
        model["variables"]["seed"] = json!({"type": "parameter", "default": 1.0});
        model["equations"][0]["rhs"]["expr"]["args"][1] = json!("seed");
        let compiled = compile(doc);
        let prog = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0;
        let const_instrs = &prog.instrs[..prog.n_const as usize];
        assert!(
            const_instrs
                .iter()
                .any(|ins| matches!(ins, Instr::Sweep { .. }))
        );
        assert!(
            const_instrs
                .iter()
                .any(|ins| matches!(ins, Instr::Call { .. }))
        );
        assert!(prog.funcs.iter().any(|f| f.slab.total_elems >= n as usize));

        let mut scratch = scratch_with(&compiled, prog);
        let mut params = compiled.debug_resolve_params(&Default::default());
        take_frame_creations();
        assert_eq!(
            fast_dy(&compiled, &mut scratch, &[1.0], 0.0, &params),
            [-0.01]
        );
        assert_eq!(take_frame_creations(), 1, "one context for {n} cells");
        params[0] = 2.0;
        assert_eq!(
            fast_dy(&compiled, &mut scratch, &[1.0], 0.0, &params),
            [-0.02]
        );
        assert_eq!(
            take_frame_creations(),
            1,
            "repriming starts with fresh frames"
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn priming_many_specialized_sweeps_uses_a_small_frame_cache() {
    use super::exec::{
        measure_frame_elems, take_frame_cache_capacity, take_frame_creations, with_test_pool,
    };
    use super::ir::Instr;

    let n = 24;
    let mut doc = lane_doc(5, 2, json!(0));
    let model = &mut doc["models"]["M"];
    let mut equations = Vec::new();
    let mut terms = Vec::new();
    model["variables"]["seed"] = json!({"type": "parameter", "default": 1.0});
    for k in 0..n {
        let var = format!("r{k}");
        let lookup = format!("lookup{k}");
        let prev = ix(&var, vec![json!("i"), op("-", vec![json!("j"), json!(1)])]);
        let body = op(
            "ifelse",
            vec![
                op("==", vec![json!("j"), json!(1)]),
                json!("seed"),
                apply(&lookup, json!({"x": prev})),
            ],
        );
        let mut eq = lane_doc(5, 2, body)["models"]["M"]["equations"][0].clone();
        eq["lhs"] = json!(var);
        equations.push(eq);
        model["variables"][&var] = json!({"type": "unknown", "shape": ["i", "j"]});
        model["operators"][&lookup] = json!({"params": ["x"], "body": idx(
            json!({"op": "const", "args": [], "value": [k + 1, k + 2]}), &[json!("x")])});
        terms.push(ix(&var, vec![json!("i"), json!(2)]));
    }
    let mut dy = model["equations"][1].clone();
    dy["rhs"]["expr"] = op("+", terms);
    equations.push(dy);
    model["equations"] = json!(equations);
    model["variables"].as_object_mut().unwrap().remove("r");
    let compiled = compile(doc);
    let prog = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0;
    assert_eq!(prog.funcs.len(), n);
    assert_eq!(
        prog.instrs[..prog.n_const as usize]
            .iter()
            .filter(|ins| matches!(ins, Instr::Sweep { .. }))
            .count(),
        n
    );
    let params = compiled.debug_resolve_params(&Default::default());
    let expected = [(1..=n).sum::<usize>() as f64; 5];
    let prog = Arc::new(prog);
    for rows in [false, true] {
        let _r = Rows::set(rows);
        force_split(Some(3));
        let _split = Split;
        let mut scratch = compiled.new_scratch();
        scratch.install_tape(Arc::clone(&prog));
        take_row_stats();
        take_frame_cache_capacity();
        take_frame_creations();
        let (dy, peak, live) = measure_frame_elems(|| {
            with_test_pool(|| fast_dy(&compiled, &mut scratch, &[1.0; 5], 0.0, &params))
        });
        assert_eq!(dy, expected);
        assert_eq!(
            take_frame_creations(),
            n,
            "one context per sweep on the caller"
        );
        let capacity = take_frame_cache_capacity();
        assert!(
            (1..n).contains(&capacity),
            "frame cache capacity {capacity}"
        );
        let stats = take_row_stats();
        if rows {
            assert_eq!(stats.done, n);
            assert!(stats.splits > 0);
            // Five lanes across the shares, with at least the two table
            // entries per lane. Count the worker slabs as well as the caller's.
            assert!(peak >= 5 * 2, "peak slab elements {peak}");
        }
        assert_eq!(live, 0, "the sweep releases every share's slab");
    }
}

#[test]
fn dependent_priming_calls_share_one_function_context() {
    use super::exec::take_frame_creations;
    use super::ir::Instr;

    let mut doc = table_sweep_doc(1, 2, 128, json!(0));
    let model = &mut doc["models"]["M"];
    model["variables"].as_object_mut().unwrap().remove("r");
    model["variables"]["p"] = json!({"type": "parameter", "default": 3.0});
    model["variables"]["a"] = json!({"type": "unknown"});
    model["variables"]["b"] = json!({"type": "unknown"});
    let mut dy = model["equations"][1].clone();
    dy["rhs"]["expr"] = json!("b");
    model["equations"] = json!([
        {"lhs": "a", "rhs": apply("lookup", json!({"x": "p"}))},
        {"lhs": "b", "rhs": apply("lookup", json!({"x": "a"}))},
        dy
    ]);
    let compiled = compile(doc);
    let prog = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0;
    assert_eq!(prog.funcs.len(), 1);
    assert_eq!(
        prog.instrs[..prog.n_const as usize]
            .iter()
            .filter(|ins| matches!(ins, Instr::Call { .. }))
            .count(),
        2
    );
    let mut scratch = scratch_with(&compiled, prog);
    let mut params = compiled.debug_resolve_params(&Default::default());
    for seed in [3.0, 7.0] {
        params[0] = seed;
        take_frame_creations();
        assert_eq!(
            fast_dy(&compiled, &mut scratch, &[1.0], 0.0, &params),
            [seed]
        );
        assert_eq!(take_frame_creations(), 1);
    }
}

#[test]
fn alternating_dependent_priming_calls_share_two_function_contexts() {
    use super::exec::take_frame_creations;
    use super::ir::Instr;

    let n = 128;
    let mut doc = table_sweep_doc(1, 2, n, json!(0));
    let model = &mut doc["models"]["M"];
    model["variables"].as_object_mut().unwrap().remove("r");
    model["variables"]["p"] = json!({"type": "parameter", "default": 3.0});
    let lookup = model["operators"]["lookup"]["body"].clone();
    model["operators"]["up"] =
        json!({"params": ["x"], "body": op("+", vec![lookup.clone(), json!(2)])});
    model["operators"]["down"] = json!({"params": ["x"], "body": op("-", vec![lookup, json!(1)])});

    let mut equations = Vec::new();
    let mut input = "p".to_owned();
    for k in 0..n {
        let output = format!("a{k}");
        model["variables"][&output] = json!({"type": "unknown"});
        let operator = if k % 2 == 0 { "up" } else { "down" };
        equations.push(json!({"lhs": output, "rhs": apply(operator, json!({"x": input}))}));
        input = output;
    }
    let mut dy = model["equations"][1].clone();
    dy["rhs"]["expr"] = json!(input);
    equations.push(dy);
    model["equations"] = json!(equations);

    let compiled = compile(doc);
    let prog = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0;
    assert_eq!(prog.funcs.len(), 2);
    assert!(prog.funcs.iter().all(|f| f.slab.total_elems >= n));
    assert_eq!(
        prog.instrs[..prog.n_const as usize]
            .iter()
            .filter(|ins| matches!(ins, Instr::Call { .. }))
            .count(),
        n
    );
    let mut scratch = scratch_with(&compiled, prog);
    let mut params = compiled.debug_resolve_params(&Default::default());
    for seed in [3.0, 7.0] {
        params[0] = seed;
        take_frame_creations();
        assert_eq!(
            fast_dy(&compiled, &mut scratch, &[1.0], 0.0, &params),
            [seed + (n / 2) as f64]
        );
        assert_eq!(take_frame_creations(), 2, "one context per operator");
    }
}

/// Two interleaved passes of priming calls, one function per cell, each
/// reading its own copy of an `n`-entry table at a run-time index: every
/// call after the first two evicts the least recently used function before
/// allocating its slab.
#[test]
fn interleaved_priming_calls_bound_live_slab_space() {
    use super::exec::{measure_frame_elems, take_frame_creations};
    use super::ir::Instr;

    let n = 48usize;
    let mut doc = table_sweep_doc(1, 2, n, json!(0));
    let model = &mut doc["models"]["M"];
    model["variables"].as_object_mut().unwrap().remove("r");
    model["variables"]["p"] = json!({"type": "parameter", "default": 1.0});
    let table = json!({"op": "const", "args": [], "value": (1..=n).collect::<Vec<_>>()});
    let mut equations = Vec::new();
    let mut sum_a = Vec::new();
    let mut sum_b = Vec::new();
    for k in 0..n {
        let (f, a, b) = (format!("lookup{k}"), format!("a{k}"), format!("b{k}"));
        // Each body differs (`+ k`), so each is its own function.
        model["operators"][&f] = json!({"params": ["x"], "body":
            op("+", vec![idx(table.clone(), &[json!("x")]), json!(k)])});
        model["variables"][&a] = json!({"type": "unknown"});
        model["variables"][&b] = json!({"type": "unknown"});
        equations.push(json!({"lhs": a, "rhs": apply(&f, json!({"x": "p"}))}));
        sum_a.push(json!(a));
        sum_b.push(json!(b));
    }
    // Every second call reads the sum of all the first calls' results, so
    // the first pass ends before the second starts. With p = 1 the sum is
    // n (n + 1) / 2 and each second call reads entry k + 1.
    let s0 = (n * (n + 1) / 2) as f64;
    for k in 0..n {
        let x = op(
            "+",
            vec![
                op("-", vec![op("+", sum_a.clone()), json!(s0)]),
                json!(k + 1),
            ],
        );
        equations.push(
            json!({"lhs": format!("b{k}"), "rhs": apply(&format!("lookup{k}"), json!({"x": x}))}),
        );
    }
    let mut dy = model["equations"][1].clone();
    dy["rhs"]["expr"] = op("+", sum_b);
    equations.push(dy);
    model["equations"] = json!(equations);
    let compiled = compile(doc);
    let prog = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0;
    assert_eq!(prog.funcs.len(), n);
    let calls: Vec<usize> = prog.instrs[..prog.n_const as usize]
        .iter()
        .enumerate()
        .filter(|(_, ins)| matches!(ins, Instr::Call { .. }))
        .map(|(pc, _)| pc)
        .collect();
    assert_eq!(calls.len(), 2 * n, "both passes prime");
    let table_elems = prog.funcs.iter().map(|f| f.slab.total_elems).max().unwrap();
    assert!(table_elems >= n);

    let mut scratch = scratch_with(&compiled, prog);
    let params = compiled.debug_resolve_params(&Default::default());
    take_frame_creations();
    let (dy, peak, live) =
        measure_frame_elems(|| fast_dy(&compiled, &mut scratch, &[1.0], 0.0, &params));
    // b_k = (k + 1) + k.
    assert_eq!(dy, [(n * n) as f64]);
    assert_eq!(live, 0);
    assert!(
        peak <= 2 * table_elems,
        "peak {peak} slab elements for {n} tables of {table_elems}"
    );
    assert_eq!(take_frame_creations(), 2 * n);
}

#[test]
fn oversized_batched_call_scratch_falls_back_to_scalar() {
    for (name, lanes, len, args) in [
        ("lookup", 4096, 2048, json!({"x": prev()})),
        (
            "pair",
            2048,
            1200,
            json!({"x": prev(), "y": op("+", vec![prev(), json!(1)])}),
        ),
    ] {
        let compiled = compile(table_sweep_doc(lanes, 2, len, apply(name, args)));
        let prog =
            Arc::new(taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0);
        assert!(prog.funcs.iter().any(|f| f.slab.total_elems >= len));
        if name == "pair" {
            assert!(prog.funcs.iter().any(|f| f.call_batches.contains(&2)));
        }
        let scalar = run_call_sweep(&compiled, &prog, false);
        take_row_stats();
        let dy = run_call_sweep(&compiled, &prog, true);
        assert_bits_eq(&dy, &scalar, name);
        let st = take_row_stats();
        assert_eq!(st.refused, 1, "{name}: {st:?}");
        assert_eq!(st.done, 0, "{name}: {st:?}");
    }
}

#[test]
fn rows_budget_nested_calls_in_a_branch_per_parent_frame() {
    let mut doc = table_sweep_doc(2048, 2, 1200, apply("guarded", json!({"x": prev()})));
    doc["models"]["M"]["operators"]["guarded"] = json!({
        "params": ["x"],
        "body": op("ifelse", vec![
            op(">", vec![json!("x"), json!(0)]),
            apply("pair", json!({"x": "x", "y": op("+", vec![json!("x"), json!(1)])})),
            idx(c3(), &[op("+", vec![json!("x"), json!(10)])]),
        ]),
    });
    let compiled = compile(doc);
    let prog = Arc::new(taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0);
    assert!(prog.funcs.iter().any(|f| f.call_batches.contains(&2)));
    assert!(
        prog.funcs
            .iter()
            .any(|f| { count_where(f, |x| matches!(x, super::ir::Instr::JmpIfZero { .. })) > 0 })
    );
    let scalar = run_call_sweep(&compiled, &prog, false);
    take_row_stats();
    let rows = run_call_sweep(&compiled, &prog, true);
    assert_bits_eq(&rows, &scalar, "branch around a nested batch");
    let st = take_row_stats();
    assert_eq!(st.done, 1, "{st:?}");
    assert_eq!(st.refused, 0, "{st:?}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn rows_cap_shares_for_batched_fused_registers() {
    let mut params = vec!["x".to_owned()];
    let mut bindings = json!({"x": prev()});
    let mut inputs = Vec::new();
    for i in 0..128 {
        let name = format!("a{i}");
        bindings[&name] = json!({"op": "const", "args": [], "value": [i, i + 1]});
        inputs.push(json!(&name));
        params.push(name);
    }
    let mut doc = table_sweep_doc(128, 2, 2, apply("fused_pick", bindings));
    doc["models"]["M"]["operators"]["fused_pick"] = json!({
        "params": params,
        "body": idx(op("+", inputs), &[json!("x")]),
    });
    let compiled = compile(doc);
    let prog = Arc::new(taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()))).0);
    assert!(prog.funcs.iter().any(|f| {
        f.fused.iter().any(|fs| fs.inputs.len() == 128)
            && f.instrs.iter().any(|ins| {
                matches!(
                    ins,
                    super::ir::Instr::IndexGather { .. } | super::ir::Instr::DataGather { .. }
                )
            })
    }));
    let scalar = run_call_sweep(&compiled, &prog, false);
    force_split(Some(64));
    let _split = Split;
    take_row_stats();
    let rows = run_call_sweep(&compiled, &prog, true);
    assert_bits_eq(&rows, &scalar, "split fused call");
    let st = take_row_stats();
    assert_eq!(st.done, 1, "{st:?}");
    assert!((2..64).contains(&st.max_ways), "{st:?}");
}

fn run_call_sweep(
    compiled: &ArrayCompiled,
    prog: &Arc<super::ir::TapeProgram>,
    on: bool,
) -> Vec<f64> {
    let _rows = Rows::set(on);
    let mut scratch = compiled.new_scratch();
    scratch.install_tape(Arc::clone(prog));
    let state = vec![1.0; compiled.state_variable_names().len()];
    let pv = compiled.debug_resolve_params(&Default::default());
    let dy = fast_dy(compiled, &mut scratch, &state, 0.0, &pv);
    assert_eq!(take_const_array_oob(), None);
    dy
}

/// A call in the body runs row-wise, and the result is the scalar sweep's.
#[test]
fn rows_call_in_the_body() {
    let compiled = compile(call_doc(5, 7, -1e9));
    let prog = taped(compiled.build_tape_opts(&HashSet::new(), None)).0;
    assert!(count_where(&prog, |x| matches!(x, super::ir::Instr::Call { .. })) > 0);
    let st = rows_vs_scalar(&compiled, 6, -2.0, 2.0);
    assert!(st.done > 0, "{st:?}");
    assert_eq!(st.refused, 0, "{st:?}");
    assert_eq!(st.scalar_steps, 0, "{st:?}");
}

/// A fault inside the called function, on some lanes at some steps: the row
/// stops, and the scalar sweep latches the same fault.
#[test]
fn rows_fault_inside_a_call_is_latched_as_the_scalar_sweep_latches_it() {
    let compiled = compile(call_doc(5, 7, -0.5));
    let st = rows_vs_scalar(&compiled, 8, -2.0, 2.0);
    assert!(st.done > 0, "{st:?}");
    assert!(st.scalar_steps > 0, "some seed must fault: {st:?}");
    assert_eq!(st.refused, 0, "{st:?}");
}

#[test]
fn rows_finish_the_sweep_scalar_after_a_call_fault() {
    let lookup = apply("lookup", json!({"x": op("+", vec![json!("i"), json!(1)])}));
    let doc = table_sweep_doc(1024, 6, 1024, op("+", vec![prev(), lookup]));
    let compiled = compile(doc);
    let prog = Arc::new(taped(compiled.build_tape_opts(&HashSet::new(), None)).0);
    let state = vec![1.0; compiled.state_variable_names().len()];
    let pv = compiled.debug_resolve_params(&Default::default());
    let run = |on| {
        let _rows = Rows::set(on);
        let mut scratch = compiled.new_scratch();
        scratch.install_tape(Arc::clone(&prog));
        let dy = fast_dy(&compiled, &mut scratch, &state, 0.0, &pv);
        (
            dy,
            take_const_array_oob().expect("the last lane's lookup faults"),
        )
    };
    let (scalar, fault) = run(false);
    #[cfg(not(target_arch = "wasm32"))]
    let widths = [1, 3];
    #[cfg(target_arch = "wasm32")]
    let widths = [1];
    for ways in widths {
        #[cfg(not(target_arch = "wasm32"))]
        let _split = {
            force_split(Some(ways));
            Split
        };
        take_row_stats();
        let (rows, row_fault) = run(true);
        assert_bits_eq(&rows, &scalar, "call fault vs scalar");
        assert_eq!(row_fault, fault);
        let st = take_row_stats();
        assert_eq!(st.scalar_steps, 1, "{st:?}");
        assert_eq!(st.done, 0, "{st:?}");
        assert_eq!(st.splits, if ways == 1 { 0 } else { 2 }, "{st:?}");
    }
}

#[test]
fn rows_replay_a_function_priming_fault_on_the_first_evaluation() {
    let body = |name| {
        op(
            "ifelse",
            vec![
                op("==", vec![json!("j"), json!(1)]),
                ix("u", vec![json!("i")]),
                apply(name, json!({"x": prev()})),
            ],
        )
    };
    for name in ["read", "outer"] {
        let mut doc = lane_doc(5, 3, body(name));
        doc["models"]["M"]["operators"] = json!({
            "read": {"params": ["x"], "body": op("+", vec![json!("x"), idx(c3(), &[json!(4)])])},
            "outer": {"params": ["x"], "body": op("exp", vec![apply("read", json!({"x": "x"}))])}
        });
        let prog = native_rhs(doc);
        let scalar = {
            let _off = Rows::set(false);
            eval_fresh(&prog).expect_err("scalar evaluation must report the priming fault")
        };
        assert!(
            matches!(
                scalar,
                RhsError::Fault {
                    code: "E_TREEWALK_CONSTARRAY_OOB",
                    ..
                }
            ),
            "{scalar:?}"
        );

        let _on = Rows::set(true);
        take_row_stats();
        assert_eq!(eval_fresh(&prog), Err(scalar), "{name}");
        let st = take_row_stats();
        assert!(st.scalar_steps > 0, "{st:?}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct Split;

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Split {
    fn drop(&mut self) {
        force_split(None);
    }
}

#[test]
fn rows_in_a_serial_rhs_workspace_do_not_split() {
    #[cfg(not(target_arch = "wasm32"))]
    let _split = {
        force_split(Some(3));
        Split
    };
    let _on = Rows::set(true);
    let prog = native_rhs(call_doc(5, 7, -1e9));
    take_row_stats();
    eval_fresh(&prog).expect("the serial RHS evaluates");
    let st = take_row_stats();
    assert!(st.done > 0, "{st:?}");
    assert_eq!(st.splits, 0, "{st:?}");
}

/// Every row split across threads (a forced width of 3, so shares are
/// uneven and some hold a single lane): the same values and faults as the
/// serial row walk and the scalar sweep, for each of the shapes above.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn rows_split_across_threads() {
    force_split(Some(3));
    let _s = Split;
    let prevs = || r_at(json!("i"), op("-", vec![json!("j"), json!(1)]));
    let docs = [
        call_doc(5, 7, -1e9),
        call_doc(5, 7, -0.5),
        lane_doc(
            7,
            6,
            op(
                "ifelse",
                vec![
                    op("<=", vec![json!("j"), json!(1)]),
                    ix("u", vec![json!("i")]),
                    op(
                        "ifelse",
                        vec![
                            op(">", vec![prevs(), json!(1.0)]),
                            idx(c3(), &[op("+", vec![json!("i"), json!(1)])]),
                            op("+", vec![op("*", vec![json!(0.9), prevs()]), json!(0.3)]),
                        ],
                    ),
                ],
            ),
        ),
    ];
    let mut faulted = false;
    for doc in docs {
        let st = rows_vs_scalar(&compile(doc), 8, -2.0, 2.0);
        assert!(st.done > 0, "{st:?}");
        assert!(st.splits > 0, "rows must split: {st:?}");
        faulted |= st.scalar_steps > 0;
    }
    assert!(faulted, "some split row must fault");
}

/// A five-axis frame (more subscripts than an inline small vector holds),
/// with the recurrence on the second axis and self-reads that vary along the
/// row: lag 1 everywhere, and lag 2 on some lanes.
#[test]
fn rows_five_axis_frame() {
    let ax = ["i", "j", "k", "a", "b"];
    let at = |j: Value| ix("r", vec![json!("i"), j, json!("k"), json!("a"), json!("b")]);
    let jm = |n: i64| op("-", vec![json!("j"), json!(n)]);
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(2)]),
            op(
                "+",
                vec![
                    ix("u", vec![json!("i")]),
                    op(
                        "*",
                        vec![
                            json!(0.1),
                            op("+", vec![json!("k"), op("*", vec![json!("a"), json!("b")])]),
                        ],
                    ),
                ],
            ),
            op(
                "+",
                vec![
                    op("*", vec![json!(0.6), at(jm(1))]),
                    op(
                        "ifelse",
                        vec![
                            op(">", vec![json!("a"), json!("b")]),
                            op("*", vec![json!(0.3), at(jm(2))]),
                            op("cos", vec![at(jm(1))]),
                        ],
                    ),
                ],
            ),
        ],
    );
    let ranges: serde_json::Map<String, Value> = ax
        .iter()
        .zip([3, 6, 2, 2, 3])
        .map(|(a, n)| (a.to_string(), json!([1, n])))
        .collect();
    let at6 = |k: i64, a: i64, b: i64| {
        ix(
            "r",
            vec![json!("i"), json!(6), json!(k), json!(a), json!(b)],
        )
    };
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "sweep_rows_5d"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "r": {"type": "unknown", "shape": ax}
            },
            "equations": [
                {"lhs": "r", "rhs": {"op": "faq", "args": [], "output_idx": ax,
                    "ranges": ranges, "expr": body}},
                {
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "expr": {"op": "D", "args": [ix("u", vec![json!("i")])], "wrt": "t"},
                            "ranges": {"i": [1, 3]}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "ranges": {"i": [1, 3]},
                            "expr": op("-", vec![at6(1, 1, 1), at6(2, 2, 3)])}
                }
            ]
        }}
    });
    let st = rows_vs_scalar(&compile(doc), 4, -2.0, 2.0);
    assert!(st.done > 0, "{st:?}");
    assert_eq!(st.refused, 0, "{st:?}");
    assert_eq!(st.demotions, 0, "{st:?}");
}

/// Subscripts one value across a row (a serial coordinate minus a lag, a
/// state read at a position the recurrence step alone sets) read inside an
/// arm the first lanes do not take, next to a lane coordinate and a
/// lane-varying position: each is resolved as the scalar sweep resolves it.
#[test]
fn rows_row_uniform_subscripts_under_a_mask() {
    let ni = 6;
    let lag = |n: i64| op("-", vec![json!("j"), json!(n)]);
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(2)]),
            ix("u", vec![json!("i")]),
            op(
                "ifelse",
                vec![
                    op(">", vec![json!("i"), json!(3)]),
                    op(
                        "+",
                        vec![
                            op("*", vec![json!(0.5), r_at(json!("i"), lag(1))]),
                            op(
                                "+",
                                vec![
                                    op("*", vec![json!(0.25), r_at(json!("i"), lag(2))]),
                                    op(
                                        "+",
                                        vec![
                                            ix("u", vec![op("-", vec![json!(8), json!("j")])]),
                                            ix("u", vec![op("-", vec![json!(ni + 1), json!("i")])]),
                                        ],
                                    ),
                                ],
                            ),
                        ],
                    ),
                    op("sin", vec![r_at(json!("i"), lag(1))]),
                ],
            ),
        ],
    );
    let st = rows_vs_scalar(&compile(lane_doc(ni, 7, body)), 5, -2.0, 2.0);
    assert!(st.done > 0, "{st:?}");
    assert_eq!(st.refused, 0, "{st:?}");
}
