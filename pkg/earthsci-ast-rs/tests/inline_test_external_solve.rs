//! `InlineTestOptions::external_solve`: the inline-test runner handing each
//! test's integration to a caller-supplied integrator, and
//! `solution_from_states`, which turns that integrator's state trajectory into
//! the `Solution` `solve` would have returned.
//!
//! The fake integrators here are either analytic (so a passing assertion can
//! only have come from the callback) or `solve` itself (so the external path
//! must reproduce the built-in one exactly).

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{
    AssertionResult, EsmFile, EsmProblem, ExternalSolve, ExternalSolveRequest, InlineTestOptions,
    ProblemOptions, Solution, SolveOptions, esm_problem, initial_state, load_string,
    run_inline_tests_with_options, solution_from_states, solve,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

fn tight() -> SolveOptions {
    SolveOptions {
        reltol: Some(1e-10),
        abstol: Some(1e-12),
        ..Default::default()
    }
}

/// `du/dt = -k u`, with the observed `twice = 2u`, so `u(t) = u0 e^{-k t}`.
/// The first test runs on the defaults (`k = 0.5`, `u0 = 1`); the second
/// overrides both (`k = 2`, `u0 = 3`).
fn decay_doc() -> Value {
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "external_decay"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "units": "1", "default": 1.0},
                "k": {"type": "parameter", "units": "1/s", "default": 0.5},
                "twice": {"type": "unknown", "units": "1"},
            },
            "equations": [
                {"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                 "rhs": {"op": "*", "args": [-1.0, {"op": "*", "args": ["k", "u"]}]}},
                {"lhs": "twice", "rhs": {"op": "*", "args": [2.0, "u"]}},
            ],
            "tests": [
                {
                    "id": "defaults",
                    "time_span": {"start": 0.0, "end": 2.0},
                    "assertions": [
                        {"variable": "u", "time": 2.0,
                         "expected": (-1.0f64).exp(), "tolerance": {"rel": 1e-12}},
                        {"variable": "twice", "time": 1.0,
                         "expected": 2.0 * (-0.5f64).exp(), "tolerance": {"rel": 1e-12}},
                    ],
                },
                {
                    "id": "overridden",
                    "time_span": {"start": 0.0, "end": 1.0},
                    "parameter_overrides": {"k": 2.0},
                    "initial_conditions": {"u": 3.0},
                    "assertions": [
                        {"variable": "u", "time": 1.0,
                         "expected": 3.0 * (-2.0f64).exp(), "tolerance": {"rel": 1e-12}},
                        {"variable": "twice", "time": 0.5,
                         "expected": 6.0 * (-1.0f64).exp(), "tolerance": {"rel": 1e-12}},
                    ],
                },
            ],
        }},
    })
}

/// What a fake integrator saw of one request.
#[derive(Debug, PartialEq)]
struct Seen {
    model: String,
    test_id: String,
    k: f64,
    u0: f64,
    tspan: (f64, f64),
    saveat: Vec<f64>,
}

/// The exact solution of [`decay_doc`] at the request's assertion times, read
/// out by `solution_from_states`. Records each request in `log`. `k` is the
/// Problem's binding when the test overrides it, else the document's default.
fn analytic(log: Arc<Mutex<Vec<Seen>>>) -> Arc<ExternalSolve> {
    Arc::new(move |req: &ExternalSolveRequest<'_>| {
        let k = req
            .prob
            .p()
            .iter()
            .find(|(name, _)| name.as_str() == "k" || name.ends_with(".k"))
            .map(|(_, &v)| v)
            .unwrap_or(0.5);
        let u0 = initial_state(req.prob).map_err(|e| e.to_string())?[0];
        let time = req.opts.saveat.clone().unwrap_or_default();
        let u: Vec<f64> = time.iter().map(|t| u0 * (-k * t).exp()).collect();
        log.lock().unwrap().push(Seen {
            model: req.model_name.to_owned(),
            test_id: req.run.id().to_owned(),
            k,
            u0,
            tspan: req.prob.tspan(),
            saveat: time.clone(),
        });
        solution_from_states(req.prob, req.opts, time, vec![u]).map_err(|e| e.to_string().into())
    })
}

/// The built-in integrator behind the hook: `solve`'s state rows, read out
/// again by `solution_from_states`.
fn via_solve(calls: Arc<Mutex<usize>>) -> Arc<ExternalSolve> {
    Arc::new(move |req: &ExternalSolveRequest<'_>| {
        *calls.lock().unwrap() += 1;
        let sol = solve(req.prob, req.opts).map_err(|e| e.to_string())?;
        let n = req.prob.state_variable_names().len();
        solution_from_states(req.prob, req.opts, sol.time, sol.state[..n].to_vec())
            .map_err(|e| e.to_string().into())
    })
}

fn run(file: &EsmFile, external: Option<Arc<ExternalSolve>>) -> Vec<AssertionResult> {
    run_inline_tests_with_options(
        file,
        &InlineTestOptions {
            solve: tight(),
            external_solve: external,
            ..Default::default()
        },
    )
}

fn assert_all_pass(results: &[AssertionResult]) {
    assert!(!results.is_empty());
    for r in results {
        assert!(
            r.passed,
            "{}#{} {}: {}",
            r.test_id, r.assertion_idx, r.variable, r.message
        );
    }
}

#[test]
fn dynamic_tests_integrate_through_the_callback_with_their_overrides() {
    let file = load_string(&decay_doc().to_string()).expect("doc loads");
    let log = Arc::new(Mutex::new(Vec::new()));
    let results = run(&file, Some(analytic(log.clone())));
    assert_all_pass(&results);
    // The analytic trajectory is exact, so the values are the closed form's
    // to rounding.
    assert_eq!(results[0].actual, Some(1.0 * (-1.0f64).exp()));
    assert_eq!(results[2].actual, Some(3.0 * (-2.0f64).exp()));
    assert_eq!(
        *log.lock().unwrap(),
        vec![
            Seen {
                model: "M".into(),
                test_id: "defaults".into(),
                k: 0.5,
                u0: 1.0,
                tspan: (0.0, 2.0),
                saveat: vec![1.0, 2.0],
            },
            Seen {
                model: "M".into(),
                test_id: "overridden".into(),
                k: 2.0,
                u0: 3.0,
                tspan: (0.0, 1.0),
                saveat: vec![0.5, 1.0],
            },
        ]
    );
}

#[test]
fn the_callback_result_is_what_the_assertions_judge() {
    // A trajectory that is wrong on purpose: every assertion must fail with
    // the callback's numbers, not pass with diffsol's.
    let file = load_string(&decay_doc().to_string()).expect("doc loads");
    let frozen: Arc<ExternalSolve> = Arc::new(|req: &ExternalSolveRequest<'_>| {
        let time = req.opts.saveat.clone().unwrap_or_default();
        let u = vec![7.0; time.len()];
        solution_from_states(req.prob, req.opts, time, vec![u]).map_err(|e| e.to_string().into())
    });
    let results = run(&file, Some(frozen));
    assert_eq!(results.len(), 4);
    for r in &results {
        assert!(!r.passed, "{}#{} passed", r.test_id, r.assertion_idx);
        let expected = if r.variable == "twice" { 14.0 } else { 7.0 };
        assert_eq!(r.actual, Some(expected));
    }
}

#[test]
fn assertions_outside_the_span_are_refused_even_with_matching_samples() {
    let mut doc = decay_doc();
    doc["models"]["M"]["tests"] = json!([{
        "id": "time",
        "time_span": {"start": 0.0, "end": 1.0},
        "assertions": [
            {"expression": "t", "time": -1.0, "expected": -1.0},
            {"expression": "t", "time": 0.5, "expected": 0.5},
            {"expression": "t", "time": 2.0, "expected": 2.0}
        ]
    }]);
    let file = load_string(&doc.to_string()).expect("doc loads");
    let extra_samples: Arc<ExternalSolve> = Arc::new(|req: &ExternalSolveRequest<'_>| {
        assert_eq!(req.opts.saveat.as_deref(), Some(&[0.5][..]));
        solution_from_states(req.prob, req.opts, vec![-1.0, 0.5, 2.0], vec![vec![1.0; 3]])
            .map_err(|e| e.to_string().into())
    });

    for external in [None, Some(extra_samples)] {
        let results = run(&file, external);
        assert_eq!(results.len(), 3);
        for r in [&results[0], &results[2]] {
            assert!(!r.passed);
            assert_eq!(r.actual, None);
            assert!(r.message.contains("outside the declared span"), "{r:?}");
        }
        assert!(results[1].passed, "{:?}", results[1]);
        assert_eq!(results[1].actual, Some(0.5));
    }
}

#[test]
fn a_callback_error_fails_every_assertion_of_its_test() {
    let file = load_string(&decay_doc().to_string()).expect("doc loads");
    let failing: Arc<ExternalSolve> = Arc::new(|req: &ExternalSolveRequest<'_>| {
        Err(format!("no integrator for {}", req.run.id()).into())
    });
    let results = run(&file, Some(failing));
    assert_eq!(results.len(), 4);
    for r in &results {
        assert!(!r.passed);
        assert_eq!(r.actual, None);
        assert_eq!(
            r.message,
            format!("simulate failed: no integrator for {}", r.test_id)
        );
    }
}

#[test]
fn static_documents_are_evaluated_without_the_callback() {
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "external_static"},
        "models": {"S": {
            "variables": {
                "input": {"type": "parameter", "units": "1", "default": 21.0},
                "answer": {"type": "unknown", "units": "1"},
            },
            "equations": [
                {"lhs": "answer", "rhs": {"op": "*", "args": [2.0, "input"]}},
            ],
            "tests": [{
                "id": "algebraic",
                "time_span": {"start": 0.0, "end": 1.0},
                "parameter_overrides": {"input": 4.0},
                "assertions": [
                    {"variable": "answer", "time": 0.0, "expected": 8.0,
                     "tolerance": {"rel": 1e-12}},
                    {"variable": "answer", "time": 1.0, "expected": 8.0,
                     "tolerance": {"rel": 1e-12}},
                ],
            }],
        }},
    });
    let file = load_string(&doc.to_string()).expect("doc loads");
    let calls = Arc::new(Mutex::new(0));
    let results = run(&file, Some(via_solve(calls.clone())));
    assert_all_pass(&results);
    assert_eq!(*calls.lock().unwrap(), 0);
}

/// The shared fixture with a state-free array observed (`rate`, a build
/// product) and a state-dependent one (`g`, a requested output row) beside two
/// array states.
fn observed_fixture() -> EsmFile {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/conformance/pde_inline_observed_state_dependent/fixtures/",
        "observed_state_dependent.esm"
    );
    load_string(&std::fs::read_to_string(path).expect("fixture reads")).expect("fixture loads")
}

#[test]
fn routing_solve_through_the_callback_changes_no_answer() {
    for file in [
        load_string(&decay_doc().to_string()).expect("doc loads"),
        observed_fixture(),
    ] {
        let calls = Arc::new(Mutex::new(0));
        let built_in = run(&file, None);
        let external = run(&file, Some(via_solve(calls.clone())));
        assert!(built_in.iter().all(|r| r.actual.is_some()));
        assert!(*calls.lock().unwrap() > 0);
        let rows = |rs: &[AssertionResult]| {
            rs.iter()
                .map(|r| (r.test_id.clone(), r.assertion_idx, r.actual, r.passed))
                .collect::<Vec<_>>()
        };
        assert_eq!(rows(&external), rows(&built_in));
    }
}

fn problem(file: &EsmFile, tspan: (f64, f64)) -> EsmProblem {
    esm_problem(
        file,
        tspan,
        ProblemOptions {
            inspect: true,
            ..Default::default()
        },
    )
    .expect("problem builds")
}

#[test]
fn solution_from_states_appends_the_rows_solve_does() {
    let file = observed_fixture();
    let opts = SolveOptions {
        saveat: Some(vec![0.0, 0.5, 1.0]),
        output_observed: vec!["g".into(), "rate".into()],
        ..tight()
    };
    let prob = problem(&file, (0.0, 1.0));
    let solved: Solution = solve(&prob, &opts).expect("solve");
    let solved_insp = prob.take_inspection();

    let n = prob.state_variable_names().len();
    let rebuilt = solution_from_states(
        &prob,
        &opts,
        solved.time.clone(),
        solved.state[..n].to_vec(),
    )
    .expect("solution_from_states");
    let rebuilt_insp = prob.take_inspection();

    assert!(
        solved.state_variable_names.len() > n,
        "the fixture has observed rows to compare"
    );
    assert_eq!(rebuilt.time, solved.time);
    assert_eq!(rebuilt.state_variable_names, solved.state_variable_names);
    assert_eq!(rebuilt.state, solved.state);
    assert!(rebuilt.retcode.is_success());
    // The build inspection a `solve` records, recorded alike.
    let keys = |i: &earthsci_ast::simulate_array::BuildInspection| {
        let mut k: Vec<String> = i.setup_arrays.keys().cloned().collect();
        k.sort();
        k
    };
    assert!(!keys(&solved_insp).is_empty());
    assert_eq!(keys(&rebuilt_insp), keys(&solved_insp));
    for (name, field) in &solved_insp.setup_arrays {
        assert_eq!(&rebuilt_insp.setup_arrays[name], field, "{name}");
    }
}

#[test]
fn solution_from_states_accepts_a_rounded_float32_output_time() {
    let mut doc = decay_doc();
    doc["domain"] = json!({"element_type": "Float32"});
    let file = load_string(&doc.to_string()).expect("doc loads");
    let start = 0.4999999999;
    let prob = problem(&file, (start, 1.0));
    let opts = SolveOptions {
        saveat: Some(vec![start, 1.0]),
        ..Default::default()
    };
    let solved = solve(&prob, &opts).expect("solve");
    assert!(solved.retcode.is_success());
    // The initial sample is reported on the Float32 clock.
    assert_eq!(solved.time, vec![0.5, 1.0]);

    let n = prob.state_variable_names().len();
    let rebuilt = solution_from_states(
        &prob,
        &opts,
        solved.time.clone(),
        solved.state[..n].to_vec(),
    )
    .expect("solution_from_states");
    assert_eq!(rebuilt.time, solved.time);
    assert_eq!(rebuilt.state, solved.state);
    assert_eq!(rebuilt.state_variable_names, solved.state_variable_names);
}

#[test]
#[should_panic(expected = "state rows")]
fn solution_from_states_refuses_a_trajectory_of_the_wrong_shape() {
    let file = load_string(&decay_doc().to_string()).expect("doc loads");
    let prob = problem(&file, (0.0, 1.0));
    let _ = solution_from_states(&prob, &tight(), vec![0.0, 1.0], vec![]);
}

/// `run_inline_analyses` hands each run of an analysis to the same callback, saved
/// on the 101-point output grid, with the run's sweep values bound; a
/// `Failed` run under a sweep is a hole, a `Refused` one fails the analysis.
#[test]
fn analyses_run_through_the_callback_on_the_output_grid() {
    use earthsci_ast::{
        AnalysisReport, ExternalRun, ExternalSolveError, InlineAnalysisOptions, PlotData,
        run_inline_analyses,
    };
    let mut doc = decay_doc();
    doc["solver"] = json!({"reltol": 1e-8, "abstol": 1e-10});
    let model = &mut doc["models"]["M"];
    model.as_object_mut().unwrap().remove("tests");
    model["analyses"] = json!([{
        "id": "sweep",
        "initial_state": {"u": 2.0},
        "time_span": {"start": 0.0, "end": 1.0},
        "parameter_sweep": {"type": "cartesian", "dimensions": [
            {"parameter": "k", "values": [1.0, 3.0, 2.0]}
        ]},
        "plots": [{"id": "end", "type": "line", "x": {"variable": "k"}, "y": {"variable": "twice"}}]
    }]);
    let file = load_string(&doc.to_string()).expect("doc loads");
    let log = Arc::new(Mutex::new(Vec::new()));
    let inner = analytic(log.clone());
    let hook: Arc<ExternalSolve> = Arc::new(move |req: &ExternalSolveRequest<'_>| {
        assert_eq!(req.opts.reltol, Some(1e-8));
        assert_eq!(req.opts.abstol, Some(1e-10));
        let ExternalRun::Analysis { index, .. } = req.run else {
            panic!("not an analysis run");
        };
        if index == 2 {
            return Err(ExternalSolveError::Failed("diverged".into()));
        }
        inner(req)
    });
    let reports = run_inline_analyses(&file, &*hook, &InlineAnalysisOptions::default());
    let [AnalysisReport::Result(r)] = &reports[..] else {
        panic!("{reports:?}");
    };
    assert_eq!(r.failures, [2]);
    let seen = log.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].saveat, r.times);
    assert_eq!(r.times.len(), 101);
    assert_eq!((seen[0].k, seen[1].k), (1.0, 3.0));
    assert_eq!(seen[0].u0, 2.0);
    let Some(PlotData::Series { series }) = &r.plots[0].data else {
        panic!("{:?}", r.plots[0]);
    };
    assert_eq!(
        series[0].y,
        [
            Some(4.0 * (-1.0f64).exp()),
            Some(4.0 * (-3.0f64).exp()),
            None
        ]
    );

    let tolerances = |req: &ExternalSolveRequest<'_>| {
        assert_eq!(req.opts.reltol, Some(1e-6));
        assert_eq!(req.opts.abstol, Some(1e-10));
        Err(ExternalSolveError::Refused("checked tolerances".into()))
    };
    let caller = InlineAnalysisOptions {
        solve: SolveOptions {
            reltol: Some(1e-6),
            ..Default::default()
        },
        ..Default::default()
    };
    let reports = run_inline_analyses(&file, &tolerances, &caller);
    assert!(matches!(&reports[..], [AnalysisReport::Error(e)] if e.error == "checked tolerances"));

    let refusing: Arc<ExternalSolve> =
        Arc::new(|_: &ExternalSolveRequest<'_>| Err(ExternalSolveError::Refused("no plan".into())));
    let reports = run_inline_analyses(&file, &*refusing, &InlineAnalysisOptions::default());
    let [AnalysisReport::Error(e)] = &reports[..] else {
        panic!("{reports:?}");
    };
    assert!(e.error.contains("no plan"), "{e:?}");
}
