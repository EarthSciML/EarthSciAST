//! Function bodies split like a call's own instructions: a compiled
//! function's body, run on the calling thread outside any fork, splits its
//! large instructions and its fused groups over the frames of a batched
//! execution, and the result is the serial call's bit for bit, through the
//! instruction loop (a call that publishes its observeds) and through a call
//! plan, at every forced width.

use super::par::{force_split, take_body_splits};
use super::pool::with_test_pool;
use super::{CallInputs, ForcingView, TapeCtx, ZeroDy, run_tape_inputs};
use crate::simulate_array::ArrayCompiled;
use crate::simulate_array::tape::batch_tests::{faulting_batch, many_lookups};
use crate::simulate_array::tape::taped;
use crate::simulate_array::tape::template_fixtures::{
    Lookup, calendar_doc, lookup_model, relational_doc,
};
use crate::simulate_array::tape::test_support::{
    apply, assert_bits_eq, d_eq, doc, faq, ix, op, seeded_state, superop_cfg, typed,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Documents whose right-hand sides call compiled functions: batched calls
/// (with a nested call when `bilinear`), lookups per cell and once, and
/// standard-library templates per cell.
fn docs() -> Vec<(String, Value)> {
    let mut out = Vec::new();
    for bilinear in [false, true] {
        for cells in [true, false] {
            out.push((
                format!("many_lookups cells {cells} bilinear {bilinear}"),
                many_lookups(4, cells, bilinear),
            ));
        }
    }
    for which in [Lookup::Searchsorted, Lookup::Linear, Lookup::Bilinear] {
        out.push((
            "lookup per cell".to_string(),
            lookup_model(which, Some(17), false),
        ));
    }
    out.push(("calendar".to_string(), calendar_doc(1.0e9)));
    out.push(("relational".to_string(), relational_doc()));
    out
}

/// `dy` of `doc` at seeded states, with every call of `ctx` forced `ways`
/// wide (1: serial), the observeds published when `exports`.
fn calls(compiled: &ArrayCompiled, ctx: &mut TapeCtx, ways: usize, exports: bool) -> Vec<f64> {
    let n = compiled.state_variable_names().len();
    let params = compiled.debug_resolve_params(&HashMap::new());
    let forcing = compiled.forcing.borrow();
    let mut out = Vec::new();
    ctx.set_exports_active(exports);
    for seed in 0..3 {
        let state = seeded_state(n, seed, 0.25, 2.5);
        let input = CallInputs {
            state: &state,
            params: &params,
            forcing: ForcingView::Map(&forcing),
            forcing_epoch: None,
            t: 0.37 * seed as f64,
            declared: &compiled.declared_names,
        };
        // Twice: the second call is a steady one.
        for _ in 0..2 {
            let mut dy = vec![f64::NAN; n];
            force_split(Some(ways));
            run_tape_inputs(ctx, &input, &mut dy, ZeroDy::Unwritten);
            force_split(None);
            out.extend(dy);
        }
    }
    out
}

#[test]
fn split_function_bodies_are_bit_identical_to_serial() {
    let (mut bodies, mut frames) = (0usize, 0usize);
    for (what, doc) in docs() {
        let file = typed(doc);
        let env = crate::precision_infer::env_of_file(&file).expect("precision environment");
        let file = crate::precision_infer::annotated(&file)
            .expect("precision inference")
            .unwrap_or(file);
        let _env = env.enter();
        let compiled = ArrayCompiled::from_file(&file).expect("fixture compiles");
        let (prog, _) = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg())));
        assert!(
            !prog.funcs.is_empty(),
            "{what}: the program calls a function"
        );
        let prog = Arc::new(prog);
        for exports in [true, false] {
            let mut serial = TapeCtx::new(Arc::clone(&prog));
            serial.set_serial();
            let want = calls(&compiled, &mut serial, 1, exports);
            take_body_splits();
            for ways in [2, 3, 4, 7] {
                let mut ctx = TapeCtx::new(Arc::clone(&prog));
                let got = with_test_pool(|| calls(&compiled, &mut ctx, ways, exports));
                let (b, f) = take_body_splits();
                bodies += b;
                frames += f;
                if exports {
                    // The instruction loop runs every call on the calling
                    // thread, outside any fork: its body splits.
                    assert!(b > 0, "{what}: no function body split {ways} wide");
                }
                assert_bits_eq(
                    &got,
                    &want,
                    &format!("{what}: split {ways} wide, exports {exports}"),
                );
            }
        }
    }
    assert!(bodies > 0, "no function body split");
    assert!(frames > 0, "no fused group over a body's frames split");
}

#[test]
fn a_planned_dependent_call_splits_its_body() {
    let n = 4096;
    let arg = faq(
        &["j"],
        json!({"j": [1, n]}),
        op("sin", vec![ix("u", vec![json!("j")])]),
    );
    let call = apply("transform", json!({"x": arg, "k": "i"}));
    let rhs = op("sin", vec![call]);
    let mut model = doc(
        json!({"u": {"type": "unknown", "shape": ["i"]}}),
        vec![d_eq("u", n, rhs)],
    );
    model["models"]["M"]["operators"] = json!({
        "transform": {"params": ["x", "k"], "body": op("cos", vec![ix("x", vec![json!("k")])])}
    });
    let compiled = ArrayCompiled::from_file(&typed(model)).expect("fixture compiles");
    let (prog, _) = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg())));
    let prog = Arc::new(prog);
    let mut serial = TapeCtx::new(Arc::clone(&prog));
    serial.set_serial();
    let want = calls(&compiled, &mut serial, 1, false);

    take_body_splits();
    let mut ctx = TapeCtx::new(prog);
    with_test_pool(|| {
        let before = super::pool::dispatches();
        let got = calls(&compiled, &mut ctx, 4, false);
        assert!(
            ctx.exec.plan.is_some(),
            "the exports-disabled call needs a plan"
        );
        let (bodies, _) = take_body_splits();
        assert!(bodies > 0, "the planned call's body did not split");
        assert!(
            super::pool::dispatches() - before >= 3 * 6,
            "each execution dispatches the producer, the call body and the consumer"
        );
        assert_bits_eq(&got, &want, "dependent planned call");
    });
}

/// A program's serial workspace never splits; under a forced width a
/// context capped at one thread stays serial too.
#[test]
fn a_serial_context_splits_no_body() {
    let file = typed(many_lookups(4, true, true));
    let compiled = ArrayCompiled::from_file(&file).expect("fixture compiles");
    let (prog, _) = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg())));
    let mut ctx = TapeCtx::new(Arc::new(prog));
    ctx.set_serial();
    take_body_splits();
    let before = super::pool::dispatches();
    with_test_pool(|| calls(&compiled, &mut ctx, 4, true));
    assert_eq!(take_body_splits(), (0, 0));
    assert_eq!(
        super::pool::dispatches(),
        before,
        "a serial context dispatched"
    );
}

#[test]
fn a_threaded_rhs_workspace_reports_faults_in_later_calls_of_a_batch() {
    use crate::{Compiler, ProblemOptions, RhsError, esm_problem, rhs_program};
    use std::num::NonZeroUsize;

    let mut doc = faulting_batch(4, false, false);
    for k in 1..=4 {
        doc["models"]["M"]["variables"][format!("u{k}")]["default"] = json!(0.5);
    }
    let prob = esm_problem(
        &doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        },
    )
    .expect("problem");
    let prog = rhs_program(&prob).expect("program");
    let params = prog.parameter_vector(&Default::default()).expect("params");
    let forcing = prog.default_forcing();
    let mut serial = prog.new_workspace();
    let mut threaded = prog.new_workspace_threaded(NonZeroUsize::new(2).unwrap());
    let u = vec![0.5; prog.n_states()];
    let mut dy = vec![0.0; u.len()];
    let eval = |u: &[f64], dy: &mut [f64], ws: &mut crate::RhsWorkspace| {
        prog.eval_into(u, &[], &params, 0.0, &forcing, dy, ws)
    };

    with_test_pool(|| {
        force_split(Some(2));
        eval(&u, &mut dy, &mut threaded).expect("valid state");
        // Try one invalid cell at a time. The later calls would run on the
        // worker if the planner divided the batch into two tasks.
        for block in prog.state_layout() {
            let mut invalid = u.clone();
            invalid[block.flat_offset] = 1.5;
            let Err(RhsError::Fault { code, message }) = eval(&invalid, &mut dy, &mut serial)
            else {
                panic!("serial workspace missed a fault in {}", block.name);
            };
            let Err(RhsError::Fault {
                code: threaded_code,
                message: threaded_message,
            }) = eval(&invalid, &mut dy, &mut threaded)
            else {
                panic!("threaded workspace missed a fault in {}", block.name);
            };
            assert_eq!((threaded_code, threaded_message), (code, message));
        }
        force_split(None);
    });
}
