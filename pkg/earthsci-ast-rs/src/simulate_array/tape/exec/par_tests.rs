//! Serial and split calls are bit-identical: every scaling-tier fixture,
//! evaluated with its calls split 2, 3, 4 and 7 wide (forced, whatever the
//! size), must reproduce the serial call's `dy` to the bit.

use super::super::taped;
use super::chain::{CHAIN_BLOCK, take_fold_tuples};
use super::par::force_split;
use super::pool::{dispatches, with_test_pool};
use crate::simulate_array::ArrayCompiled;
use crate::simulate_array::tape::ir::Instr;
use crate::{Compiler, ProblemOptions, Rhs, esm_problem};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

fn fixtures() -> Vec<PathBuf> {
    let root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance/scaling/fixtures");
    let mut out = Vec::new();
    for fam in std::fs::read_dir(&root).expect("the scaling fixtures") {
        let fam = fam.unwrap().path();
        if fam.is_dir() {
            for doc in std::fs::read_dir(&fam).unwrap() {
                let doc = doc.unwrap().path();
                if doc.extension().is_some_and(|e| e == "esm") {
                    out.push(doc);
                }
            }
        }
    }
    out.sort();
    assert!(
        out.len() >= 20,
        "expected the scaling fixtures, found {out:?}"
    );
    out
}

/// `dy` at a non-trivial state, through the production (taped) scratch,
/// twice (the second call is a steady one: primed sections, warm workers).
fn rhs(c: &ArrayCompiled, path: &Path, ways: usize) -> Vec<f64> {
    let n = c.state_variable_names().len();
    let state: Vec<f64> = (0..n)
        .map(|k| 1.0 + 0.1 * ((k as f64) * 0.37).sin())
        .collect();
    let params = c.debug_resolve_params(&HashMap::new());
    let mut scratch = c
        .debug_new_scratch_taped()
        .expect("the tape lowers every rule");
    let mut stats = crate::simulate_array::RhsStats::default();
    let mut dy = vec![0.0; n];
    force_split(Some(ways));
    c.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut scratch, &mut stats);
    let first = dy.clone();
    c.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut scratch, &mut stats);
    force_split(None);
    assert!(
        first
            .iter()
            .zip(&dy)
            .all(|(a, b)| a.to_bits() == b.to_bits()),
        "{}: steady call differs from the first",
        path.display()
    );
    dy
}

#[test]
fn split_calls_are_bit_identical_to_serial() {
    for path in fixtures() {
        let prob = esm_problem(
            path.as_path(),
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(Compiler::Native),
                rhs: Rhs::Always,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let compiled = prob.debug_array_compiled().expect("a right-hand side");
        let serial = rhs(&compiled, &path, 1);
        for ways in [2, 3, 4, 7] {
            let split = with_test_pool(|| {
                let before = dispatches();
                let split = rhs(&compiled, &path, ways);
                assert!(
                    dispatches() > before,
                    "{}: nothing split {ways} wide",
                    path.display()
                );
                split
            });
            for (k, (a, b)) in serial.iter().zip(&split).enumerate() {
                assert_eq!(
                    a.to_bits(),
                    b.to_bits(),
                    "{}: dy[{k}] split {ways} wide is {b:?}, serial {a:?}",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn a_concat_of_scalar_regions_stays_whole() {
    use super::super::ir::{Cadence, Instr};
    use super::super::test_support::{compile, d_eq, doc, idx};
    use serde_json::json;

    let n = 4096;
    let compiled = compile(doc(
        json!({"u": {"type": "unknown", "shape": ["i"]}, "s": {"type": "unknown"}}),
        vec![
            d_eq(
                "u",
                n,
                idx(
                    json!({"op": "concat", "args": vec!["s"; n as usize], "axis": 0}),
                    &[json!("i")],
                ),
            ),
            json!({"lhs": {"op": "D", "args": ["s"], "wrt": "t"}, "rhs": 0}),
        ],
    ));
    let (prog, _) = taped(compiled.build_tape(&HashSet::new()));
    let ins = prog.instrs[prog.section_range(Cadence::Continuous)]
        .iter()
        .find(|ins| {
            matches!(ins, Instr::Assemble { table, .. }
            if prog.tables.assemblies[*table as usize].parts.len() == n as usize)
        })
        .expect("one assembly with a region for each scalar");
    assert_eq!(super::par::split_width(&prog, ins, 4), 1);
}

#[test]
fn a_multidimensional_concat_visits_only_window_rows() {
    use super::super::test_support::{assert_bits_eq, compile, d_eq_over, idx};
    use super::par::take_assembly_rows;
    use super::pool::run;
    use crate::simulate_array::RhsStats;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let m = 1025;
    let input = |name| {
        d_eq_over(
            name,
            &["i", "j", "k"],
            json!({"i": [1, 2], "j": [1, m], "k": [1, 2]}),
            json!(0),
        )
    };
    let concat = d_eq_over(
        "u",
        &["i", "j", "l"],
        json!({"i": [1, 2], "j": [1, m], "l": [1, 4]}),
        idx(
            json!({"op": "concat", "args": ["a", "b"], "axis": 2}),
            &[json!("i"), json!("j"), json!("l")],
        ),
    );
    let compiled = compile(json!({
        "esm": "2.0.0",
        "metadata": {"name": "multidimensional_concat"},
        "index_sets": {
            "i": {"kind": "interval", "size": 2},
            "j": {"kind": "interval", "size": m},
            "k": {"kind": "interval", "size": 2},
            "l": {"kind": "interval", "size": 4}
        },
        "models": {"M": {
            "variables": {
                "a": {"type": "unknown", "shape": ["i", "j", "k"]},
                "b": {"type": "unknown", "shape": ["i", "j", "k"]},
                "u": {"type": "unknown", "shape": ["i", "j", "l"]}
            },
            "equations": [input("a"), input("b"), concat]
        }}
    }));
    let n = compiled.state_variable_names().len();
    let state: Vec<_> = (1..=n).map(|k| k as f64).collect();
    let params = compiled.debug_resolve_params(&HashMap::new());
    let eval = |ways| {
        let mut scratch = compiled.debug_new_scratch_taped().expect("a tape");
        let mut stats = RhsStats::default();
        let mut dy = vec![f64::NAN; n];
        force_split(Some(ways));
        compiled.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut scratch, &mut stats);
        run(ways, &|_| {
            take_assembly_rows();
        });
        dy.fill(f64::NAN);
        compiled.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut scratch, &mut stats);
        force_split(None);
        dy
    };
    let serial = eval(1);
    let ways = 3;
    let split = with_test_pool(|| {
        let split = eval(ways);
        let rows = AtomicUsize::new(0);
        run(ways, &|_| {
            rows.fetch_add(take_assembly_rows(), Ordering::Relaxed);
        });
        let rows = rows.into_inner();
        // Each row start belongs to one window. Each cut can add one row
        // check on either side in each of the two regions.
        assert!(
            (4 * m..=4 * m + 4 * (ways - 1)).contains(&rows),
            "visited {rows} rows"
        );
        split
    });
    assert_bits_eq(&split, &serial, "split multidimensional concat");
}

/// The scaling regrid's apply — the gather of the source field at each
/// admitted pair, the product with its weight, the segmented sum and the
/// fused group over the target cells — is one chain, so a threaded steady
/// call splits it in one dispatch.
#[test]
fn the_regrid_apply_is_one_split_chain() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/conformance/scaling/fixtures/regrid/regrid_N100.esm");
    let text = std::fs::read_to_string(&path).expect("scaling fixture reads");
    let doc: serde_json::Value = serde_json::from_str(&text).expect("scaling fixture parses");
    let compiled = crate::simulate_array::tape::test_support::compile(doc);
    let (prog, _) = taped(compiled.build_tape(&std::collections::HashSet::new()));
    let chains = &prog.prepared().seg_chains;
    assert_eq!(chains.len(), 1, "one chain");
    let ch = &chains[0];
    assert!(ch.fused.is_some(), "the target cells' fused group joins it");
    assert!(ch.start < ch.seg, "the pair gather and product join it");

    assert_eq!(
        steady_dispatches(&path, 4),
        1,
        "one dispatch per steady call"
    );
}

#[test]
fn fused_operands_follow_a_replan_in_the_same_slab() {
    use super::{CallInputs, ForcingView, TapeCtx, ZeroDy, plan::CallPlan, run_tape_inputs};
    use crate::simulate_array::tape::ir::{Cadence, Instr};
    use crate::simulate_array::tape::test_support::{
        assert_bits_eq, compile, d_eq_over, ix, op, seeded_state, superop_cfg,
    };
    use serde_json::json;
    use std::{collections::HashSet, sync::Arc};

    let u = ix("u", vec![json!("i"), json!("j")]);
    let eq = d_eq_over(
        "u",
        &["i", "j"],
        json!({"i": [1, 8], "j": [1, 12]}),
        op("*", vec![op("sin", vec![u.clone()]), u]),
    );
    let compiled = compile(json!({
        "esm": "2.0.0",
        "metadata": {"name": "fused_replan"},
        "index_sets": {
            "i": {"kind": "interval", "size": 8},
            "j": {"kind": "interval", "size": 12}
        },
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["i", "j"]}},
            "equations": [eq]
        }}
    }));
    // Row-major fused stores need a slab box before the column-major dy copy.
    let (prog, _) = taped(compiled.build_tape_layout(&HashSet::new(), Some(superop_cfg()), false));
    let prog = Arc::new(prog);
    let prep = prog.prepared();
    let range = prog.section_range(Cadence::Continuous);
    let rhs = range.start..range.start + prog.n_rhs as usize;
    let tables = prog.slot_tables();
    let mut read_outside_fusion = HashSet::new();
    for ins in &prog.instrs[rhs.clone()] {
        if !matches!(ins, Instr::Fused { .. }) {
            ins.for_each_read(&tables, |slot| {
                read_outside_fusion.insert(slot as usize);
            });
        }
    }
    let slot = prog.instrs[rhs.clone()]
        .iter()
        .filter_map(|ins| match ins {
            Instr::Fused { spec } => Some(&prog.fused[*spec as usize]),
            _ => None,
        })
        .flat_map(|fs| &fs.outputs)
        .map(|&(_, slot)| slot as usize)
        .find(|&slot| prep.dy.home_quiet[slot] == usize::MAX && read_outside_fusion.contains(&slot))
        .expect("a fused output stored in the slab and read by another instruction");

    let mut ctx = TapeCtx::new(Arc::clone(&prog));
    force_split(Some(2));
    let mut initial = CallPlan::build(&prog, prep, rhs.clone(), 2).unwrap();
    force_split(Some(3));
    let next = CallPlan::build(&prog, prep, rhs, 3).unwrap();
    force_split(None);
    // Give the initial plan a private box for this output, as the planner
    // can do for a slot sharing storage across tasks.
    initial.slot_off[slot] = initial.slab_len.max(next.slab_len);
    initial.slab_len = initial.slot_off[slot] + prog.tables.slots[slot].elems();
    ctx.exec.slab.resize(initial.slab_len, 0.0);
    ctx.exec.slot_off.clone_from(&initial.slot_off);
    ctx.exec.plan = Some(initial);
    let slab = ctx.exec.slab.as_ptr();
    let slab_len = ctx.exec.slab.len();
    let offsets = ctx.exec.slot_off.as_ptr();
    let state = seeded_state(compiled.state_variable_names().len(), 7, 0.9, 1.1);
    let params = compiled.debug_resolve_params(&HashMap::new());
    let forcing = compiled.forcing.borrow();
    let input = CallInputs {
        state: &state,
        params: &params,
        forcing: ForcingView::Map(&forcing),
        forcing_epoch: None,
        t: 0.0,
        declared: &compiled.declared_names,
    };
    let mut expected = vec![f64::NAN; state.len()];
    let mut dy = expected.clone();
    let mut serial = TapeCtx::new(Arc::clone(&prog));
    serial.set_serial();
    run_tape_inputs(&mut serial, &input, &mut expected, ZeroDy::Unwritten);

    // Populate the calling thread's cache in the old layout and exercise
    // a hit across fresh slab and output borrows.
    ctx.set_serial();
    for _ in 0..2 {
        dy.fill(f64::NAN);
        run_tape_inputs(&mut ctx, &input, &mut dy, ZeroDy::Unwritten);
        assert_bits_eq(&dy, &expected, "initial slab layout");
    }
    ctx.exec.max_threads = None;
    with_test_pool(|| {
        for ways in [2, 3] {
            force_split(Some(ways));
            dy.fill(f64::NAN);
            run_tape_inputs(&mut ctx, &input, &mut dy, ZeroDy::Unwritten);
            force_split(None);
            assert_bits_eq(&dy, &expected, "planned call");
        }
    });
    assert_eq!(ctx.exec.layout, 1);
    assert_eq!(ctx.exec.slab.as_ptr(), slab);
    assert_eq!(ctx.exec.slab.len(), slab_len);
    assert_eq!(ctx.exec.slot_off.as_ptr(), offsets);
    assert_eq!(ctx.exec.slot_off[slot], next.slot_off[slot]);

    // A serial call must also use the planner's new layout.
    ctx.set_serial();
    dy.fill(f64::NAN);
    run_tape_inputs(&mut ctx, &input, &mut dy, ZeroDy::Unwritten);
    assert_bits_eq(&dy, &expected, "serial after replanning");
}

/// The regrid's mask (`A_ij > atol`) and weights come from the CONST
/// section, so its chain folds only the admitted pairs, from a table rebuilt
/// at each prime. A parameter change that admits fewer pairs re-primes the
/// same scratch and rebuilds it: serial and split, every call matches the
/// per-cell oracle to the bit.
#[test]
fn the_regrid_chain_folds_only_admitted_pairs() {
    // Keep both full and half overlaps, with enough rows for three
    // nonempty shares after rounding the cuts to cache lines.
    let text = include_str!("../../../../tests/portable/regrid_N32.esm");
    let doc: serde_json::Value = serde_json::from_str(text).expect("regrid fixture parses");

    let opts = ProblemOptions {
        compiler: Some(Compiler::Native),
        rhs: Rhs::Always,
        ..Default::default()
    };
    let prob = esm_problem(&doc, (0.0, 1.0), opts).expect("regrid builds");
    let c = prob.debug_array_compiled().expect("a right-hand side");
    let prog = c.strict_tape(&HashSet::new()).expect("the native tape");
    assert!(
        prog.prepared().seg_chains[0]
            .compact
            .is_some_and(|p| p.w.is_some()),
        "the regrid chain compacts its pairs and weights"
    );
    let n = c.state_variable_names().len();
    let state: Vec<f64> = (0..n).map(|k| 1.0 + 0.1 * (k as f64).sin()).collect();
    let atol = c
        .parameter_names()
        .iter()
        .find(|p| p.ends_with("atol"))
        .expect("an atol parameter")
        .clone();
    // Each pair of target strips has one full overlap and two half overlaps.
    // A cutoff of 0.6 drops the half overlaps. Both widths reuse the same two
    // oracle evaluations as the cutoff drops and then restores those overlaps.
    let references = [(1e-12, 48), (0.6, 16)].map(|(a, pairs)| {
        let p = HashMap::from([(atol.clone(), a)]);
        let (oracle, _) = c.debug_eval_rhs(&state, 0.0, &p);
        (a, pairs, c.debug_resolve_params(&p), oracle)
    });
    assert_ne!(
        references[0].3, references[1].3,
        "the cutoff changes the RHS"
    );
    with_test_pool(|| {
        for ways in [1, 3] {
            let mut scratch = c
                .debug_new_scratch_taped()
                .expect("the tape lowers every rule");
            let mut stats = crate::simulate_array::RhsStats::default();
            let mut dy = vec![0.0; n];
            for (a, pairs, params, oracle) in [&references[0], &references[1], &references[0]] {
                force_split(Some(ways));
                for _ in 0..2 {
                    let before = dispatches();
                    take_fold_tuples();
                    c.debug_eval_rhs_into(&state, 0.0, params, &mut dy, &mut scratch, &mut stats);
                    assert_eq!(dispatches() > before, ways > 1, "atol {a}, {ways} wide");
                    assert_eq!(
                        take_fold_tuples(),
                        *pairs,
                        "atol {a}, {ways} wide: pairs visited by the fold"
                    );
                    for (k, (x, y)) in oracle.iter().zip(&dy).enumerate() {
                        assert_eq!(
                            x.to_bits(),
                            y.to_bits(),
                            "atol {a}, {ways} wide: dy[{k}] is {y:?}, the oracle {x:?}"
                        );
                    }
                }
                force_split(None);
            }
        }
    });
}

/// The scaling ragged contraction's neighbour sum (`kappa * (u[i] - u[nbr])`
/// over 5 to 7 tuples a cell) is one private chain whose tuples run block by
/// block through per-worker buffers: serial and split, every steady call
/// matches the per-cell oracle to the bit.
#[test]
fn the_ragged_chain_runs_its_tuples_through_block_buffers() {
    let text = include_str!("../../../../tests/portable/ragged_contraction_N225.esm");
    let doc: serde_json::Value = serde_json::from_str(text).expect("ragged fixture parses");
    let opts = ProblemOptions {
        compiler: Some(Compiler::Native),
        rhs: Rhs::Always,
        ..Default::default()
    };
    let prob = esm_problem(&doc, (0.0, 1.0), opts).expect("the fixture builds");
    let c = prob.debug_array_compiled().expect("a right-hand side");
    let prog = c.strict_tape(&HashSet::new()).expect("the native tape");
    let chains = &prog.prepared().seg_chains;
    assert_eq!(chains.len(), 1, "one chain");
    let ch = &chains[0];
    assert!(ch.private, "nothing else reads the chain's tuples");
    assert!(
        ch.seg - ch.start >= 3,
        "the gathers and the arithmetic join the chain"
    );
    let Instr::SegReduce { table, .. } = &prog.instrs[ch.seg] else {
        panic!("the chain ends its tuple instructions with a segmented reduction");
    };
    let rows = &prog.tables.seg_tables[*table as usize].rows;
    // At width two the caller's lead is at most n_out / (4 * 2 + 1).
    // Cache-line alignment can only move the split earlier.
    let max_lead = ch.n_out / 9;
    let latest_cut = max_lead + (ch.n_out - max_lead) / 2;
    assert!(
        (rows[ch.n_out] - rows[latest_cut]) as usize > CHAIN_BLOCK.max(ch.max_row),
        "the second worker must process multiple tuple blocks"
    );

    let n = c.state_variable_names().len();
    let state: Vec<f64> = (0..n).map(|k| 1.0 + 0.1 * (k as f64).sin()).collect();
    let (oracle, _) = c.debug_eval_rhs(&state, 0.0, &HashMap::new());
    let params = c.debug_resolve_params(&HashMap::new());
    with_test_pool(|| {
        for ways in [1, 2, 3, 4, 7] {
            let mut scratch = c
                .debug_new_scratch_taped()
                .expect("the tape lowers every rule");
            let mut stats = crate::simulate_array::RhsStats::default();
            let mut dy = vec![0.0; n];
            force_split(Some(ways));
            for _ in 0..2 {
                let before = dispatches();
                c.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut scratch, &mut stats);
                assert_eq!(dispatches() > before, ways > 1, "{ways} wide");
                for (k, (x, y)) in oracle.iter().zip(&dy).enumerate() {
                    assert_eq!(
                        x.to_bits(),
                        y.to_bits(),
                        "{ways} wide: dy[{k}] is {y:?}, the oracle {x:?}"
                    );
                }
            }
            force_split(None);
        }
    });
}

/// Successful dispatches in one steady call, with its own worker pool.
fn steady_dispatches(path: &Path, ways: usize) -> usize {
    let opts = ProblemOptions {
        compiler: Some(Compiler::Native),
        rhs: Rhs::Always,
        ..Default::default()
    };
    let prob = esm_problem(path, (0.0, 1.0), opts).expect("the fixture builds");
    let c = prob.debug_array_compiled().expect("a right-hand side");
    let n = c.state_variable_names().len();
    let state: Vec<f64> = (0..n).map(|k| 1.0 + 0.1 * (k as f64).sin()).collect();
    let params = c.debug_resolve_params(&HashMap::new());
    let mut scratch = c
        .debug_new_scratch_taped()
        .expect("the tape lowers every rule");
    let mut stats = crate::simulate_array::RhsStats::default();
    let mut dy = vec![0.0; n];
    with_test_pool(|| {
        force_split(Some(ways));
        c.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut scratch, &mut stats);
        let before = dispatches();
        c.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut scratch, &mut stats);
        force_split(None);
        dispatches() - before
    })
}

/// A chemistry grid's call is twenty species' advection (a face group, the
/// assembled box and the interior group each) and the mechanism: split one
/// instruction at a time it entered the pool about forty times. Its planned
/// parallel phases can share a worker team for the duration of the call.
#[test]
fn a_chemistry_call_reuses_its_worker_team_between_phases() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/conformance/scaling/fixtures/chemistry_grid/chemistry_grid_N1000.esm");
    let forks = steady_dispatches(&path, 4);
    assert!(
        forks == 1,
        "a steady chemistry call made {forks} fork-joins"
    );
}

#[test]
fn a_mixed_precision_call_reuses_one_worker_team() {
    let equation = |name| {
        serde_json::json!({
            "lhs": {"op": "D", "args": [name], "wrt": "t"},
            "rhs": {"op": "-", "args": [
                {"op": "+", "args": [name, 100_000_000.0]}, 100_000_000.0
            ]}
        })
    };
    let doc = serde_json::json!({
        "esm": "2.0.0",
        "metadata": {"name": "Mixed precision worker team"},
        "index_sets": {"i": {"kind": "interval", "size": 512}},
        "models": {"M": {
            "variables": {
                "a": {"type": "unknown", "shape": ["i"], "element_type": "Float32", "default": 1.0},
                "b": {"type": "unknown", "shape": ["i"], "element_type": "Float64", "default": 1.0}
            },
            "equations": [equation("a"), equation("b")]
        }}
    });
    let opts = ProblemOptions {
        compiler: Some(Compiler::Native),
        rhs: Rhs::Always,
        ..Default::default()
    };
    let prob = esm_problem(&doc, (0.0, 1.0), opts).expect("mixed precision arrays build");
    let c = prob.debug_array_compiled().expect("a right-hand side");
    let state = vec![1.0; c.state_variable_names().len()];
    let params = c.debug_resolve_params(&HashMap::new());
    let eval = |ways| {
        let mut scratch = c.debug_new_scratch_taped().expect("a tape");
        let mut stats = crate::simulate_array::RhsStats::default();
        let mut dy = vec![f64::NAN; state.len()];
        force_split(Some(ways));
        c.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut scratch, &mut stats);
        let before = dispatches();
        c.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut scratch, &mut stats);
        force_split(None);
        (dy, dispatches() - before)
    };
    let (serial, _) = eval(1);
    assert_eq!(serial.iter().filter(|&&v| v == 0.0).count(), 512);
    assert_eq!(serial.iter().filter(|&&v| v == 1.0).count(), 512);
    let (parallel, forks) = with_test_pool(|| eval(4));
    assert_eq!(forks, 1);
    assert!(
        serial
            .iter()
            .zip(&parallel)
            .all(|(a, b)| a.to_bits() == b.to_bits())
    );
}

/// `dy` of `path` through the production scratch, its calls forced `ways`
/// wide, or `None` when the document does not build a native right-hand side
/// (that is another tier's concern).
fn try_rhs(path: &Path, ways: usize) -> Option<Vec<f64>> {
    let opts = ProblemOptions {
        compiler: Some(Compiler::Native),
        rhs: Rhs::Always,
        ..Default::default()
    };
    let run = || {
        let prob = esm_problem(path, (0.0, 1.0), opts).ok()?;
        let c = prob.debug_array_compiled()?;
        let n = c.state_variable_names().len();
        let state: Vec<f64> = (0..n)
            .map(|k| 1.0 + 0.1 * ((k as f64) * 0.37).sin())
            .collect();
        let params = c.debug_resolve_params(&HashMap::new());
        let mut scratch = c
            .debug_new_scratch_taped()
            .expect("the tape lowers every rule");
        let mut stats = crate::simulate_array::RhsStats::default();
        let mut dy = vec![0.0; n];
        force_split(Some(ways));
        c.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut scratch, &mut stats);
        c.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut scratch, &mut stats);
        force_split(None);
        Some(dy)
    };
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
        .ok()
        .flatten();
    force_split(None);
    out
}

/// Every conformance and valid document that builds a native right-hand side
/// gives the serial call's `dy` to the bit when its calls are forced to split
/// (planned in phases, see `plan`), so the plan's reordering and storage
/// moves are checked well beyond the scaling families.
#[test]
fn split_calls_match_serial_across_the_corpus() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests");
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
        let Some(serial) = try_rhs(path, 1) else {
            continue;
        };
        let split =
            try_rhs(path, 3).unwrap_or_else(|| panic!("{}: split call failed", path.display()));
        for (k, (a, b)) in serial.iter().zip(&split).enumerate() {
            assert!(
                a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
                "{}: dy[{k}] split 3 wide is {b:?}, serial {a:?}",
                path.display()
            );
        }
        checked += 1;
    }
    assert!(checked >= 50, "only {checked} documents built");
}

/// `n` tracers over `cells` cells, each `D(u_k) = [0 everywhere, body on the
/// interior]` with the body a reference to one definition, and one tracer over
/// `big` cells. Every tracer is a chain of its own (call, assembly, write).
/// With `same`, the references call one function, as one batch; else each
/// gives the definition a literal of its own, so calls a function of its own,
/// and the chains' results take the same few recycled storages in turn.
fn independent_chains(n: usize, cells: usize, big: usize, same: bool) -> serde_json::Value {
    use crate::simulate_array::tape::test_support::{apply, d_lhs, document, faq, ix, op};
    use serde_json::json;
    let mut vars = serde_json::Map::new();
    let mut eqs = Vec::new();
    let mut add = |u: String, axis: &str, len: usize| {
        let at = |i: serde_json::Value| ix(&u, vec![i]);
        let body = apply(
            "mix",
            json!({"a": at(json!("i")), "b": at(op("-", vec![json!("i"), json!(1)])),
                   "rate": if same { 0.5 } else { 0.5 + 0.01 * vars.len() as f64 }}),
        );
        let part = |lo: usize, e| faq(&["i"], json!({"i": [lo, len]}), e);
        eqs.push(json!({
            "lhs": d_lhs(&u, &["i"], json!({"i": [1, len]})),
            "rhs": {"op": "index", "args": [
                {"op": "makearray", "args": [],
                 "regions": [[[1, len]], [[2, len]]],
                 "values": [0.0, part(2, body)]},
                "i"]}
        }));
        // The left side's ranges give the equation's box.
        let rhs = eqs.last_mut().unwrap()["rhs"].take();
        eqs.last_mut().unwrap()["rhs"] = faq(&["i"], json!({"i": [1, len]}), rhs);
        vars.insert(
            u,
            json!({"type": "unknown", "shape": [axis], "default": 1.0}),
        );
    };
    add("w".into(), "wide", big);
    for k in 0..n {
        add(format!("u{k}"), "cell", cells);
    }
    document(
        "independent_chains",
        json!({"cell": {"kind": "interval", "size": cells},
               "wide": {"kind": "interval", "size": big}}),
        json!({
            "variables": vars,
            "equations": eqs,
            "operators": {"mix": {"params": ["a", "b", "rate"], "body":
                op("+", vec![op("exp", vec![op("*", vec![json!("rate"), json!("a")])]),
                             op("*", vec![json!("a"), json!("b")])])}}
        }),
    )
}

/// Tasks that depend on nothing of each other run together though their
/// results recycle storage from chain to chain, and though they need more in
/// all than the plan may add.
#[test]
fn independent_chains_share_the_storage_a_plan_adds() {
    use super::plan::CallPlan;
    use crate::simulate_array::tape::ir::Cadence;
    use crate::simulate_array::tape::test_support::{compile, superop_cfg};
    let (n, cells) = (96usize, 64usize);
    let compiled = compile(independent_chains(n, cells, 32, false));
    let (prog, _) = taped(compiled.build_tape_layout(&HashSet::new(), Some(superop_cfg()), true));
    let range = prog.section_range(Cadence::Continuous);
    let rhs = range.start..range.start + prog.n_rhs as usize;
    force_split(Some(4));
    let plan = CallPlan::build(&prog, prog.prepared(), rhs.clone(), 4).unwrap();
    force_split(None);
    let (phases, added) = plan.phases_and_added(&prog);
    // Padding to a cache line aside, the plan adds at most the program's own.
    assert!(
        added <= prog.slab.total_elems + 8 * prog.tables.slots.len(),
        "{added} elements added to a slab of {}",
        prog.slab.total_elems
    );
    // Every tracer is a call, an assembly, a read of it and a write, and
    // depends on no other: no more phases than that, whatever their number.
    assert!(
        phases <= 6,
        "{phases} phases for {n} independent chains of four"
    );

    // Planned calls, and a serial call in the plan's layout, give the serial
    // call's bits.
    let state: Vec<f64> = (0..compiled.state_variable_names().len())
        .map(|k| 1.0 + 0.1 * ((k as f64) * 0.37).sin())
        .collect();
    let params = compiled.debug_resolve_params(&HashMap::new());
    let mut stats = crate::simulate_array::RhsStats::default();
    let mut scratch = compiled.debug_new_scratch_taped().expect("a tape");
    let mut call = |ways: usize| {
        let mut dy = vec![f64::NAN; state.len()];
        force_split(Some(ways));
        compiled.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut scratch, &mut stats);
        force_split(None);
        dy.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
    };
    let serial = call(1);
    with_test_pool(|| {
        for ways in [4, 1, 3, 4, 1] {
            assert_eq!(call(ways), serial, "{ways} ways");
        }
    });
}

/// A batched group's kernels run over whole chunks of each frame when the
/// frames are long, and over many frames' short parts at one dispatch when
/// they are not.
#[test]
fn a_batch_of_long_frames_runs_whole_chunks() {
    use super::fused::{FCHUNK, frame_counts};
    use crate::simulate_array::tape::test_support::compile;
    let counts = |n: usize, cells: usize| {
        let c = compile(independent_chains(n, cells, 8, true));
        let state = vec![1.1; c.state_variable_names().len()];
        let params = c.debug_resolve_params(&HashMap::new());
        let mut scratch = c.debug_new_scratch_taped().expect("a tape");
        let mut stats = crate::simulate_array::RhsStats::default();
        let mut dy = vec![0.0; state.len()];
        force_split(Some(1));
        c.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut scratch, &mut stats);
        let before = frame_counts();
        c.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut scratch, &mut stats);
        force_split(None);
        let after = frame_counts();
        (after.0 - before.0, after.1 - before.1)
    };
    let n = 12;
    let cells = 3 * FCHUNK;
    let (long, _) = counts(n, cells);
    assert!(long > 0, "the tracers' references run as one batch");
    // One group in the body; the wide tracer may be a frame of its own.
    assert!(
        long <= n * cells.div_ceil(FCHUNK) + 1,
        "{long} pieces for {n} frames of {cells} elements"
    );
    // A short frame is one piece.
    let (short, dispatches) = counts(n, 6);
    assert!(short <= n + 1);
    assert!(
        dispatches > 0 && dispatches < short,
        "{short} pieces in {dispatches} dispatches"
    );
}

/// A split fused group's shares borrow their registers from the thread that
/// runs them: a worker that ran a share for one context runs the same
/// groups of a second live context in the file it already has, with no new
/// allocation, through the ordinary split path (`run_split`, `fused_share`).
#[test]
fn split_fused_workers_reuse_their_registers_across_contexts() {
    use super::regfile::take_worker_shares;
    let me = std::thread::current().id();
    for path in fixtures() {
        let opts = ProblemOptions {
            compiler: Some(Compiler::Native),
            rhs: Rhs::Always,
            ..Default::default()
        };
        let prob = esm_problem(path.as_path(), (0.0, 1.0), opts).expect("the fixture builds");
        let c = prob.debug_array_compiled().expect("a right-hand side");
        let n = c.state_variable_names().len();
        let state: Vec<f64> = (0..n).map(|k| 1.0 + 0.1 * (k as f64).sin()).collect();
        let params = c.debug_resolve_params(&HashMap::new());
        let mut first = c.debug_new_scratch_taped().expect("the tape lowers");
        let mut second = c.debug_new_scratch_taped().expect("the tape lowers");
        let mut stats = crate::simulate_array::RhsStats::default();
        let mut dy = vec![0.0; n];
        let shares = with_test_pool(|| {
            force_split(Some(2));
            take_worker_shares();
            c.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut first, &mut stats);
            c.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut first, &mut stats);
            let warm = take_worker_shares();
            // The first context stays alive while the second runs.
            c.debug_eval_rhs_into(&state, 0.0, &params, &mut dy, &mut second, &mut stats);
            force_split(None);
            (warm, take_worker_shares())
        });
        let (warm, shares) = shares;
        if warm.is_empty() {
            continue;
        }
        assert!(
            !shares.is_empty(),
            "{}: no split fused share ran on a worker for the second context",
            path.display()
        );
        assert!(shares.iter().all(|&(t, _, _)| t != me));
        assert!(
            shares.iter().all(|&(_, _, grew)| !grew),
            "{}: a worker allocated registers again for the second context",
            path.display()
        );
        let warm_files: HashSet<usize> = warm.iter().map(|&(_, p, _)| p).collect();
        assert!(
            shares.iter().all(|(_, p, _)| warm_files.contains(p)),
            "{}: the second context's shares ran in files the first did not use",
            path.display()
        );
        drop(first);
        return;
    }
    panic!("no scaling fixture splits a fused group onto a worker");
}
