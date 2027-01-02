//! Forcing reads on the tape (`Instr::LoadForcing`): a parameter refreshed
//! from outside the model is loaded from the forcing buffer once per section
//! run, in the CONST section, or in the SEGMENT section when a provider
//! refreshes it between segments, and every reader takes the slot.
//!
//! Each program here is checked bit for bit against the per-cell oracle,
//! through the fast executor (fused and unfused) and the reference executor.

use super::super::ArrayCompiled;
use super::ir::*;
use super::refexec::run_reference;
use super::taped;
use super::test_support::{assert_bits_eq, compile, fast_dy, opcount, scratch_with};
use ndarray::{ArrayD, IxDyn};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// `M` over `cells` (size `n`): state `c`, the data-fed forcings `bc` (shaped)
/// and `k` (0-d), the observed `g = 2*bc + k`, and
/// `D(c[i]) = g[i]*ifelse(t > 1, k, -k) - r*c[i] + bc[i-1]`, whose shifted
/// read of `bc` falls on the ghost at `i = 1`.
fn forced_doc(n: i64) -> serde_json::Value {
    let fed = |var: &str| json!({"kind": "data", "source": "met", "from": {"file_variable": var}});
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "Forced"},
        "index_sets": {"cells": {"kind": "interval", "size": n}},
        "data_sources": {"met": {"kind": "grid", "source": {"url_template": "file:///met.nc"}}},
        "models": {"M": {
            "variables": {
                "c": {"type": "unknown", "units": "1", "shape": ["cells"], "default": 0.5},
                "bc": {"type": "parameter", "units": "1", "shape": ["cells"], "update": fed("bc")},
                "k": {"type": "parameter", "units": "1", "shape": [], "update": fed("k")},
                "g": {"type": "unknown", "units": "1", "shape": ["cells"]},
                "r": {"type": "parameter", "units": "1", "default": 0.3}
            },
            "equations": [
                {"lhs": "g", "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "ranges": {"i": [1, n]},
                    "expr": {"op": "+", "args": [
                        {"op": "*", "args": [2.0, {"op": "index", "args": ["bc", "i"]}]},
                        "k"]}}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "expr": {"op": "D", "args": [{"op": "index", "args": ["c", "i"]}], "wrt": "t"},
                    "ranges": {"i": [1, n]}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "ranges": {"i": [1, n]},
                    "expr": {"op": "+", "args": [
                        {"op": "-", "args": [
                            {"op": "*", "args": [
                                {"op": "index", "args": ["g", "i"]},
                                {"op": "ifelse", "args": [
                                    {"op": ">", "args": ["t", 1.0]},
                                    "k",
                                    {"op": "-", "args": ["k"]}]}]},
                            {"op": "*", "args": ["r", {"op": "index", "args": ["c", "i"]}]}]},
                        {"op": "index", "args": ["bc", {"op": "-", "args": ["i", 1]}]}]}}}
            ]
        }}
    })
}

fn bc_values(n: usize, scale: f64) -> ArrayD<f64> {
    ArrayD::from_shape_vec(
        IxDyn(&[n]),
        (0..n).map(|i| scale * (0.1 + i as f64 * 0.37)).collect(),
    )
    .expect("1-D")
}

fn feed(compiled: &ArrayCompiled, n: usize, scale: f64, k: f64) {
    let buf = compiled.forcing_handle();
    let mut buf = buf.borrow_mut();
    buf.insert("M.bc".into(), bc_values(n, scale));
    buf.insert("M.k".into(), ArrayD::from_elem(IxDyn(&[]), k));
}

fn state_of(n: usize, seed: u64) -> Vec<f64> {
    (0..n)
        .map(|i| 0.25 + ((i as u64 * 7 + seed * 13) % 11) as f64 * 0.19)
        .collect()
}

#[test]
fn forcing_reads_tape_bit_identically_through_every_executor() {
    let n = 7usize;
    let compiled = compile(forced_doc(n as i64));
    feed(&compiled, n, 1.0, 0.7);
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let (prog, report) =
        taped(compiled.build_tape_opts(&HashSet::new(), Some(super::fuse::SuperopCfg::from_env())));
    assert!(report.fallbacks.is_empty(), "{report}");
    // One load per forcing, however many rules read it: the ifelse branch
    // reuses the load the observed made.
    assert_eq!(opcount(&prog, "LoadForcing"), 2, "{report}");
    let (prog_uf, _) = taped(compiled.build_tape_opts(&HashSet::new(), None));
    let cfg = Some(super::fuse::SuperopCfg::from_env());
    let mut fused = scratch_with(
        &compiled,
        taped(compiled.build_tape_opts(&HashSet::new(), cfg)).0,
    );
    let mut unfused = scratch_with(
        &compiled,
        taped(compiled.build_tape_opts(&HashSet::new(), None)).0,
    );
    for seed in 0..3u64 {
        let state = state_of(n, seed);
        for &t in &[0.0, 0.5, 2.0] {
            let (oracle, _) = compiled.debug_eval_rhs(&state, t, &params);
            for (label, p) in [("fused", &prog), ("unfused", &prog_uf)] {
                let mut dy = vec![0.0; n];
                run_reference(p, &compiled, &state, &param_vec, t, &mut dy);
                assert_bits_eq(&dy, &oracle, &format!("reference executor, {label}"));
            }
            assert_bits_eq(
                &fast_dy(&compiled, &mut fused, &state, t, &param_vec),
                &oracle,
                "fast executor, fused",
            );
            assert_bits_eq(
                &fast_dy(&compiled, &mut unfused, &state, t, &param_vec),
                &oracle,
                "fast executor, unfused",
            );
        }
    }
    assert!(crate::simulate_array::take_const_array_oob().is_none());
}

#[test]
fn a_forcing_load_runs_in_the_section_its_cadence_allows() {
    let n = 5usize;
    let compiled = compile(forced_doc(n as i64));
    let sections = |discrete: &HashSet<String>| -> Vec<(String, Cadence)> {
        let (prog, _) = taped(compiled.build_tape_opts(discrete, None));
        prog.instrs
            .iter()
            .enumerate()
            .filter_map(|(pc, i)| match i {
                Instr::LoadForcing { forcing, .. } => Some((
                    prog.forcings[*forcing as usize].name.clone(),
                    prog.section_of(pc),
                )),
                _ => None,
            })
            .collect()
    };
    let mut none = sections(&HashSet::new());
    none.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        none,
        [
            ("M.bc".to_string(), Cadence::Const),
            ("M.k".to_string(), Cadence::Const)
        ]
    );
    let discrete: HashSet<String> = ["M.bc".to_string()].into();
    let mut some = sections(&discrete);
    some.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        some,
        [
            ("M.bc".to_string(), Cadence::Segment),
            ("M.k".to_string(), Cadence::Const)
        ]
    );
}

#[test]
fn the_forcing_program_does_not_grow_with_the_grid() {
    let shape = |n: i64| {
        let compiled = compile(forced_doc(n));
        let (prog, report) = taped(compiled.build_tape_opts(&HashSet::new(), None));
        assert!(report.fallbacks.is_empty(), "{report}");
        (prog.instrs.len(), report.opcode_counts)
    };
    assert_eq!(shape(6), shape(600));
}

#[test]
fn a_missing_forcing_entry_faults_as_the_interpreter_does() {
    let n = 4usize;
    let compiled = compile(forced_doc(n as i64));
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let state = state_of(n, 1);
    crate::simulate_array::take_const_array_oob();
    compiled.debug_eval_rhs(&state, 0.0, &params);
    let want = crate::simulate_array::take_const_array_oob().expect("the oracle faults");
    assert!(want.starts_with("E_TREEWALK_UNBOUND_NAME: '"), "{want}");
    let mut scratch = scratch_with(
        &compiled,
        taped(compiled.build_tape_opts(&HashSet::new(), None)).0,
    );
    let dy = fast_dy(&compiled, &mut scratch, &state, 0.0, &param_vec);
    let got = crate::simulate_array::take_const_array_oob().expect("the tape faults");
    assert_eq!(got, want);
    assert!(
        dy.iter().any(|v| v.is_nan()),
        "a missing forcing is never a number"
    );
}

/// The one difference between XLA and the tape: XLA's forcings are checked as
/// they are packed, before the program runs, so a missing one faults there
/// although only a branch not taken reads it. The tape does not fault.
#[cfg(feature = "xla")]
#[test]
fn xla_faults_on_a_missing_forcing_that_only_an_untaken_branch_reads() {
    let n = 4usize;
    let mut doc = forced_doc(n as i64);
    let equations = &mut doc["models"]["M"]["equations"];
    // `g = 2*bc`, so that only the branch `t > 1` reads `k`.
    equations[0]["rhs"]["expr"]["args"][1] = json!(0.0);
    let product = &mut equations[1]["rhs"]["expr"]["args"][0]["args"][0];
    product["args"][1]["args"][2] = json!(1.0);
    let compiled = compile(doc);
    let buf = compiled.forcing_handle();
    buf.borrow_mut().insert("M.bc".into(), bc_values(n, 1.0));
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let state = state_of(n, 1);
    let prog = taped(compiled.build_tape_opts(&HashSet::new(), None)).0;
    assert_eq!(opcount(&prog, "CheckForcing"), 1);
    let mut scratch = scratch_with(&compiled, prog);
    let rhs = crate::xla_runtime::CompiledRhs::compile(&compiled).unwrap();
    let take = crate::simulate_array::take_const_array_oob;

    take();
    let dy = fast_dy(&compiled, &mut scratch, &state, 0.0, &param_vec);
    assert_eq!(take(), None, "the tape does not take the branch");
    assert!(dy.iter().all(|v| v.is_finite()), "{dy:?}");
    let mut out = vec![0.0; state.len()];
    for t in [0.0, 2.0] {
        let err = rhs.eval_into(&state, &param_vec, t, &mut out).unwrap_err();
        assert!(err.to_string().contains("M.k"), "{err}");
    }
    let err = rhs
        .on_device(&state, &param_vec)
        .err()
        .expect("missing M.k");
    assert!(err.to_string().contains("M.k"), "{err}");
    assert_eq!(take(), None);

    buf.borrow_mut()
        .insert("M.k".into(), ArrayD::from_elem(IxDyn(&[]), 0.7));
    rhs.eval_into(&state, &param_vec, 0.0, &mut out).unwrap();
    rhs.on_device(&state, &param_vec).unwrap();
    assert_eq!(take(), None, "every forcing is present");
}

#[test]
fn a_forcing_entry_of_another_shape_faults() {
    let n = 4usize;
    let compiled = compile(forced_doc(n as i64));
    feed(&compiled, n, 1.0, 0.7);
    let param_vec = compiled.debug_resolve_params(&HashMap::new());
    let prog = Arc::new(taped(compiled.build_tape_opts(&HashSet::new(), None)).0);
    let scratch_for = |prog: &std::sync::Arc<TapeProgram>| {
        let mut s = compiled.new_scratch();
        s.install_tape(std::sync::Arc::clone(prog));
        s
    };
    crate::simulate_array::take_const_array_oob();
    fast_dy(
        &compiled,
        &mut scratch_for(&prog),
        &state_of(n, 0),
        0.0,
        &param_vec,
    );
    assert!(crate::simulate_array::take_const_array_oob().is_none());
    // The buffer changes shape under a program built against the old one.
    compiled
        .forcing_handle()
        .borrow_mut()
        .insert("M.bc".into(), bc_values(n + 1, 1.0));
    let dy = fast_dy(
        &compiled,
        &mut scratch_for(&prog),
        &state_of(n, 0),
        0.0,
        &param_vec,
    );
    let msg = crate::simulate_array::take_const_array_oob().expect("the mismatch faults");
    assert!(
        msg.contains("'M.bc' with shape [5]") && msg.contains("reads it as [4]"),
        "{msg}"
    );
    assert!(dy.iter().any(|v| v.is_nan()));
}

#[test]
fn the_forcing_epoch_reruns_the_segment_section_only() {
    let n = 6usize;
    let compiled = compile(forced_doc(n as i64));
    feed(&compiled, n, 1.0, 0.7);
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let discrete: HashSet<String> = ["M.bc".to_string()].into();
    let (prog, report) =
        taped(compiled.build_tape_opts(&discrete, Some(super::fuse::SuperopCfg::from_env())));
    assert!(report.fallbacks.is_empty(), "{report}");
    let mut scratch = scratch_with(&compiled, prog);
    let state = state_of(n, 2);
    let t = 2.0;
    let first = fast_dy(&compiled, &mut scratch, &state, t, &param_vec);
    assert_bits_eq(
        &first,
        &compiled.debug_eval_rhs(&state, t, &params).0,
        "primed",
    );

    // A refresh of the DISCRETE forcing: served stale until the epoch moves,
    // and after it exactly as the interpreter reads the refreshed buffer.
    feed(&compiled, n, 3.0, 0.7);
    assert_bits_eq(
        &fast_dy(&compiled, &mut scratch, &state, t, &param_vec),
        &first,
        "before the epoch moves",
    );
    scratch.bump_forcing_epoch();
    let refreshed = fast_dy(&compiled, &mut scratch, &state, t, &param_vec);
    assert_bits_eq(
        &refreshed,
        &compiled.debug_eval_rhs(&state, t, &params).0,
        "after the epoch moves",
    );
    assert_ne!(refreshed, first, "the refresh is load-bearing");

    // `k` is not DISCRETE, so its load is CONST and the forcing epoch does
    // not re-run it: nothing refreshes a CONST forcing inside a solve.
    feed(&compiled, n, 3.0, -1.5);
    scratch.bump_forcing_epoch();
    assert_bits_eq(
        &fast_dy(&compiled, &mut scratch, &state, t, &param_vec),
        &refreshed,
        "a CONST forcing is loaded once per scratch",
    );
}

/// A segmented solve that refreshes `bc` at each boundary, under `mode`, with
/// the forcing buffer primed at `t0` as the provider executor primes it.
#[cfg(all(feature = "solve", not(target_arch = "wasm32")))]
fn segmented_solve(
    mode: super::super::RuntimeMode,
    boundaries: &[f64],
) -> (crate::simulate::Solution, (u64, u64)) {
    let n = 5usize;
    let mut compiled = compile(forced_doc(n as i64));
    compiled.runtime_mode = mode;
    let buf = compiled.forcing_handle();
    let discrete: HashSet<String> = ["M.bc".to_string()].into();
    let opts = crate::simulate::SolveOptions {
        saveat: Some(vec![0.5, 1.0, 1.5, 2.0, 2.5, 3.0]),
        ..Default::default()
    };
    let before = super::section_primes();
    let none = HashMap::new();
    let sol = compiled
        .solve_run(
            &crate::simulate_array::RunSpec {
                tspan: (0.0, 3.0),
                params: &none,
                initial_conditions: &none,
                discrete_forcing: &discrete,
                boundaries,
                reltol_source: "binding default",
            },
            &opts,
            None,
            &mut |t| {
                let mut b = buf.borrow_mut();
                b.insert("M.bc".into(), bc_values(n, 1.0 + t));
                b.insert("M.k".into(), ArrayD::from_elem(IxDyn(&[]), 0.7));
                Ok(())
            },
        )
        .expect("segmented solve");
    let after = super::section_primes();
    (sol, (after.0 - before.0, after.1 - before.1))
}

/// Under `native` the solve keeps one tape scratch across its segments and
/// re-runs only the SEGMENT section after each refresh, and the trajectory is
/// the interpreter's, bit for bit.
#[cfg(all(feature = "solve", not(target_arch = "wasm32")))]
#[test]
fn a_segmented_native_solve_refreshes_through_the_forcing_epoch() {
    use super::super::RuntimeMode;
    let (want, _) = segmented_solve(RuntimeMode::Interpreter, &[1.0, 2.0]);
    let (got, (full, seg)) = segmented_solve(RuntimeMode::Native, &[1.0, 2.0]);
    assert_eq!(got.time, want.time);
    for (row, (g, w)) in got.state.iter().zip(&want.state).enumerate() {
        assert_bits_eq(g, w, &format!("state row {row}"));
    }
    // Every segment after the first re-runs SEGMENT without CONST, and the
    // number of full primes does not grow with the number of segments.
    assert!(seg >= 2, "SEGMENT-only reruns: {seg}");
    let (_, (full_one, seg_one)) = segmented_solve(RuntimeMode::Native, &[1.5]);
    assert_eq!(full, full_one, "full primes per solve");
    assert!(seg_one >= 1 && seg_one < seg, "{seg_one} vs {seg}");
}

/// A 0-d forcing read by rules of two precisions (esm-spec §11.3.1). The
/// interpreter rounds a 0-d forcing to the precision in force at the read, and
/// precision inference puts every read of a variable at that variable's own
/// precision (inside a binary32 rule, `k > 0.1` is a binary64 subtree), so one
/// load serves every reader. Both orders of the two rules are checked, since
/// the first reader is the one whose load the later reader reuses.
#[test]
fn a_scalar_forcing_is_shared_by_readers_of_two_precisions() {
    let fed = json!({"kind": "data", "source": "met", "from": {"file_variable": "k"}});
    let flagged = json!({"lhs": "a", "rhs": {"op": "*", "args": [
        "x", {"op": ">", "args": ["k", 0.1]}]}});
    let scaled = json!({"lhs": "b", "rhs": {"op": "*", "args": ["y", "k"]}});
    let tendency = |v: &str, rhs: serde_json::Value| {
        json!({
            "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                "ranges": {"i": {"from": "cells"}},
                "expr": {"op": "D", "args": [{"op": "index", "args": [v, "i"]}], "wrt": "t"}},
            "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                "ranges": {"i": {"from": "cells"}}, "expr": rhs}
        })
    };
    let dx = tendency(
        "x",
        json!({"op": "-", "args": [{"op": "index", "args": ["a", "i"]},
            {"op": "*", "args": [0.25, {"op": "index", "args": ["x", "i"]}]}]}),
    );
    let dy = tendency(
        "y",
        json!({"op": "-", "args": [{"op": "index", "args": ["b", "i"]}, "k"]}),
    );
    for a_first in [true, false] {
        let observeds = if a_first {
            [flagged.clone(), scaled.clone()]
        } else {
            [scaled.clone(), flagged.clone()]
        };
        let doc = json!({
            "esm": "2.0.0",
            "metadata": {"name": "ForcedMixedPrecision"},
            "index_sets": {"cells": {"kind": "interval", "size": 3}},
            "data_sources": {"met": {"kind": "grid", "source": {"url_template": "file:///met.nc"}}},
            "models": {"M": {
                "variables": {
                    "x": {"type": "unknown", "units": "1", "shape": ["cells"], "default": 0.3,
                        "element_type": "Float32"},
                    "y": {"type": "unknown", "units": "1", "shape": ["cells"], "default": 1.7},
                    "k": {"type": "parameter", "units": "1", "shape": [], "update": fed},
                    "a": {"type": "unknown", "units": "1", "shape": ["cells"],
                        "element_type": "Float32"},
                    "b": {"type": "unknown", "units": "1", "shape": ["cells"]}
                },
                "equations": [observeds[0], observeds[1], dx, dy]
            }}
        });
        let file = crate::parse::load_string(&doc.to_string()).expect("fixture loads");
        let env = crate::precision_infer::env_of_file(&file).expect("precision environment");
        let annotated = crate::precision_infer::annotated(&file)
            .expect("precision inference")
            .expect("the fixture declares element types");
        let _env = env.enter();
        let compiled = ArrayCompiled::from_file(&annotated).expect("fixture compiles");
        // Not a binary32 value, so a load rounded at the binary32 rule's
        // precision would change `b`.
        let k = 0.1 + 2f64.powi(-40);
        compiled
            .forcing_handle()
            .borrow_mut()
            .insert("M.k".into(), ArrayD::from_elem(IxDyn(&[]), k));
        let params = HashMap::new();
        let param_vec = compiled.debug_resolve_params(&params);
        let cfg = Some(super::fuse::SuperopCfg::from_env());
        let (prog, report) = taped(compiled.build_tape_opts(&HashSet::new(), cfg));
        assert!(report.fallbacks.is_empty(), "{report}");
        assert_eq!(opcount(&prog, "LoadForcing"), 1, "{report}");
        let prog_uf = taped(compiled.build_tape_opts(&HashSet::new(), None)).0;
        let mut fused = scratch_with(
            &compiled,
            taped(compiled.build_tape_opts(&HashSet::new(), cfg)).0,
        );
        let n = compiled.state_variable_names().len();
        let state = state_of(n, 3);
        let (oracle, _) = compiled.debug_eval_rhs(&state, 0.0, &params);
        let label = |s: &str| format!("{s}, a first: {a_first}");
        for (l, p) in [("fused", &prog), ("unfused", &prog_uf)] {
            let mut dy = vec![0.0; n];
            run_reference(p, &compiled, &state, &param_vec, 0.0, &mut dy);
            assert_bits_eq(&dy, &oracle, &label(&format!("reference executor, {l}")));
        }
        assert_bits_eq(
            &fast_dy(&compiled, &mut fused, &state, 0.0, &param_vec),
            &oracle,
            &label("fast executor"),
        );
    }
}

/// Under the pass `kept_reach` a refresh of the DISCRETE forcing runs again
/// only the parts of the kept sections the forcing reaches (none of the
/// CONST section's), and the call is the interpreter's bit for bit, as with
/// the pass off.
#[test]
fn a_forcing_refresh_runs_again_only_what_the_forcing_reaches() {
    let n = 6usize;
    for passes in ["", "kept_reach=off"] {
        let mut compiled = compile(forced_doc(n as i64));
        compiled.passes = passes.parse().unwrap();
        feed(&compiled, n, 1.0, 0.7);
        let params = HashMap::new();
        let param_vec = compiled.debug_resolve_params(&params);
        let discrete: HashSet<String> = ["M.bc".to_string()].into();
        let cfg = Some(super::fuse::SuperopCfg::from_env());
        let (prog, report) = taped(compiled.build_tape_opts(&discrete, cfg));
        assert!(report.fallbacks.is_empty(), "{report}");
        let n_segment = prog.n_segment as u64;
        assert!(n_segment > 0 && prog.n_const > 0);
        let reach = prog.kept_reach.is_some();
        assert_eq!(reach, passes.is_empty());
        let mut scratch = scratch_with(&compiled, prog);
        let state = state_of(n, 2);
        fast_dy(&compiled, &mut scratch, &state, 2.0, &param_vec);
        feed(&compiled, n, 3.0, 0.7);
        scratch.bump_forcing_epoch();
        let (p0, r0) = (super::section_primes(), super::reach_runs());
        let got = fast_dy(&compiled, &mut scratch, &state, 2.0, &param_vec);
        let (p1, r1) = (super::section_primes(), super::reach_runs());
        assert_bits_eq(
            &got,
            &compiled.debug_eval_rhs(&state, 2.0, &params).0,
            &format!("{passes}: after the refresh"),
        );
        assert_eq!((p1.0 - p0.0, p1.1 - p0.1), (0, 1), "{passes}");
        if reach {
            assert_eq!(r1.0 - r0.0, 1);
            let ran = r1.1 - r0.1;
            assert!(ran > 0 && ran <= n_segment, "{ran} of {n_segment}");
        } else {
            assert_eq!(r1, r0);
        }
    }
}

#[test]
fn simultaneous_parameter_and_forcing_changes_replay_both() {
    let n = 6;
    let mut doc = forced_doc(n as i64);
    let model = &mut doc["models"]["M"];
    model["variables"]["loss"] = json!({"type": "unknown", "units": "1"});
    model["equations"][1]["rhs"]["expr"]["args"][0]["args"][1]["args"][0] = json!("loss");
    model["equations"].as_array_mut().unwrap().push(json!({
        "lhs": "loss",
        "rhs": {"op": "sqrt", "args": ["r"]}
    }));
    let compiled = compile(doc);
    let discrete = HashSet::from(["M.bc".to_string()]);
    let (prog, report) =
        taped(compiled.build_tape_opts(&discrete, Some(super::test_support::superop_cfg())));
    assert!(report.fallbacks.is_empty(), "{report}");
    assert!(prog.kept_reach.is_some());
    let mut scratch = scratch_with(&compiled, prog);
    let state = state_of(n, 2);
    let t = 2.0;
    let params = |r| HashMap::from([("M.r".to_string(), r)]);
    let old = params(0.25);
    let new = params(4.0);
    feed(&compiled, n, 1.0, 0.7);
    let first = fast_dy(
        &compiled,
        &mut scratch,
        &state,
        t,
        &compiled.debug_resolve_params(&old),
    );
    assert_bits_eq(
        &first,
        &compiled.debug_eval_rhs(&state, t, &old).0,
        "primed",
    );
    let parameter_only = compiled.debug_eval_rhs(&state, t, &new).0;
    feed(&compiled, n, 3.0, 0.7);
    let forcing_only = compiled.debug_eval_rhs(&state, t, &old).0;
    let expected = compiled.debug_eval_rhs(&state, t, &new).0;
    assert_ne!(expected, parameter_only);
    assert_ne!(expected, forcing_only);
    scratch.bump_forcing_epoch();
    let before = super::reach_runs();
    let got = fast_dy(
        &compiled,
        &mut scratch,
        &state,
        t,
        &compiled.debug_resolve_params(&new),
    );
    assert_eq!(super::reach_runs().0 - before.0, 1);
    assert_bits_eq(&got, &expected, "both inputs changed");
}

#[test]
fn a_folded_gather_refreshes_only_when_its_index_slot_is_written_or_restored() {
    use super::exec::{
        CallInputs, ForcingView, TapeCtx, ZeroDy, index_checks, index_refills, run_tape_inputs,
    };
    use super::test_support::{d_eq_over, faq, ix, op};

    let n = 64;
    let mut doc = forced_doc(n);
    let model = &mut doc["models"]["M"];
    let vars = model["variables"].as_object_mut().unwrap();
    vars.remove("k");
    vars.insert("g".to_string(), json!({"type": "unknown", "units": "1"}));
    let i = json!("i");
    let range = json!({"i": [1, n]});
    model["equations"] = json!([
        {"lhs": "g", "rhs": op("sqrt", vec![json!("r")])},
        d_eq_over("c", &["i"], range.clone(), faq(
            &["i"], range,
            op("*", vec![json!("g"), ix("c", vec![ix("bc", vec![i])])]),
        )),
    ]);
    let compiled = compile(doc);
    let discrete = HashSet::from(["M.bc".to_string()]);
    let (prog, report) =
        taped(compiled.build_tape_opts(&discrete, Some(super::test_support::superop_cfg())));
    assert!(report.fallbacks.is_empty(), "{report}");
    assert!(prog.kept_reach.is_some());
    let mut ctx = TapeCtx::new(Arc::new(prog));
    ctx.keep_segments();
    let state = state_of(n as usize, 2);
    let mut dy = vec![0.0; state.len()];

    let mut call = |r, epoch, sub, refills, replays| {
        let params = HashMap::from([("M.r".to_string(), r)]);
        let pv = compiled.debug_resolve_params(&params);
        let forcing = compiled.forcing_handle();
        forcing
            .borrow_mut()
            .insert("M.bc".into(), ArrayD::from_elem(IxDyn(&[n as usize]), sub));
        let before = (index_refills(), super::reach_runs().0, index_checks());
        run_tape_inputs(
            &mut ctx,
            &CallInputs {
                state: &state,
                params: &pv,
                forcing: ForcingView::Map(&forcing.borrow()),
                forcing_epoch: Some(epoch),
                t: 0.0,
                declared: &discrete,
            },
            &mut dy,
            ZeroDy::Unwritten,
        );
        assert_eq!(index_refills() - before.0, refills, "epoch {epoch}, r {r}");
        assert_eq!(
            super::reach_runs().0 - before.1,
            replays,
            "epoch {epoch}, r {r}"
        );
        assert_eq!(
            index_checks() - before.2,
            usize::from(replays == 0),
            "epoch {epoch}, r {r}"
        );
        assert_bits_eq(
            &dy,
            &compiled.debug_eval_rhs(&state, 0.0, &params).0,
            "gather",
        );
    };
    call(0.25, 1, 1.0, 1, 0);
    call(4.0, 1, 1.0, 0, 1);
    call(4.0, 2, 2.0, 1, 1);
    call(4.0, 1, 1.0, 1, 0);
    // The same parameter-only and forcing-only selections hit the replay
    // cache. The former still leaves the table alone and the latter must
    // refill it from the new epoch's values.
    call(9.0, 1, 1.0, 0, 1);
    call(9.0, 3, 3.0, 1, 1);
    let kept = ctx.kept_segment_storage();
    assert_eq!(kept.len(), 1);
    // Other parameters drop the kept values but not their storage.
    let mut dy = vec![0.0; state.len()];
    for (r, epoch, sub, left) in [(4.0, 3, 3.0, 0), (4.0, 1, 1.0, 1)] {
        let params = HashMap::from([("M.r".to_string(), r)]);
        let forcing = compiled.forcing_handle();
        forcing
            .borrow_mut()
            .insert("M.bc".into(), ArrayD::from_elem(IxDyn(&[n as usize]), sub));
        run_tape_inputs(
            &mut ctx,
            &CallInputs {
                state: &state,
                params: &compiled.debug_resolve_params(&params),
                forcing: ForcingView::Map(&forcing.borrow()),
                forcing_epoch: Some(epoch),
                t: 0.0,
                declared: &discrete,
            },
            &mut dy,
            ZeroDy::Unwritten,
        );
        let want = compiled.debug_eval_rhs(&state, 0.0, &params).0;
        assert_bits_eq(&dy, &want, "after a change of the parameters");
        assert_eq!(ctx.kept_segment_storage(), kept[..left]);
    }
}

/// A forcing a conditional read loads and an unconditional read then shares:
/// one load, and the unconditional read still faults on every path.
#[test]
fn an_unconditional_read_after_a_conditional_one_shares_its_load_and_faults() {
    let n = 4usize;
    let mut doc = forced_doc(n as i64);
    doc["models"]["M"]["equations"][0]["rhs"]["expr"] = json!({"op": "+", "args": [
        {"op": "ifelse", "args": [{"op": ">", "args": ["t", 1.0]},
            {"op": "index", "args": ["bc", "i"]}, 0.25]},
        "k"]});
    let compiled = compile(doc);
    feed(&compiled, n, 1.0, 0.7);
    let params = HashMap::new();
    let param_vec = compiled.debug_resolve_params(&params);
    let build = || taped(compiled.build_tape_opts(&HashSet::new(), None));
    let (prog, report) = build();
    assert!(report.fallbacks.is_empty(), "{report}");
    assert_eq!(opcount(&prog, "LoadForcing"), 2, "{report}");
    let mut scratch = scratch_with(&compiled, prog);
    let state = state_of(n, 1);
    for t in [0.0, 2.0] {
        crate::simulate_array::take_const_array_oob();
        let (oracle, _) = compiled.debug_eval_rhs(&state, t, &params);
        assert_bits_eq(
            &fast_dy(&compiled, &mut scratch, &state, t, &param_vec),
            &oracle,
            &format!("t {t}"),
        );
        assert!(crate::simulate_array::take_const_array_oob().is_none());
    }
    // `bc` is read on every path by the tendency.
    let mut scratch = scratch_with(&compiled, build().0);
    compiled.forcing_handle().borrow_mut().remove("M.bc");
    fast_dy(&compiled, &mut scratch, &state, 0.0, &param_vec);
    assert!(crate::simulate_array::take_const_array_oob().is_some());
}
