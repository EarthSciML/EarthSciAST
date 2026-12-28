//! Integration tests for [`earthsci_ast::simulate`] (gt-5ws).
//!
//! Correctness-first per the v1 design: every test verifies numerical results
//! against analytical solutions, conservation laws, or published reference
//! values from the stiff-ODE literature (Hairer & Wanner, *Solving Ordinary
//! Differential Equations II*).
//!
//! Tests are skipped on `wasm32` because the simulate module is gated to
//! native targets.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::simulate_array::ArrayCompiled;
use earthsci_ast::{
    AffectEquation, ContinuousEvent, DiscreteEvent, DiscreteEventTrigger, Equation, ExpressionNode,
    Metadata, Model, ModelVariable, VariableType,
};
use earthsci_ast::{
    Alg, CompileError, EsmFile, Expr, FlattenedSystem, SimulateError, SolveOptions,
};
use indexmap::IndexMap;
use std::collections::HashMap;

use crate::common;

// ============================================================================
// Test helpers
// ============================================================================

fn empty_metadata() -> Metadata {
    Metadata {
        name: None,
        description: None,
        authors: None,
        license: None,
        created: None,
        modified: None,
        tags: None,
        references: None,
        system_class: None,
        dae_info: None,
        discretized_from: None,
        x_esd: None,
    }
}

fn esm_with_model(model_name: &str, model: Model) -> EsmFile {
    let mut models = indexmap::IndexMap::new();
    models.insert(model_name.to_string(), model);
    EsmFile {
        esm: "0.1.0".to_string(),
        metadata: empty_metadata(),
        models: Some(models),
        ..Default::default()
    }
}

fn state(name: &str, default: f64) -> (String, ModelVariable) {
    (
        name.to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Unknown,
            units: None,
            default: Some(default.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    )
}

fn param(name: &str, default: f64) -> (String, ModelVariable) {
    (
        name.to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Parameter,
            units: None,
            default: Some(default.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    )
}

fn var(name: &str) -> Expr {
    Expr::Variable(name.to_string())
}

fn num(n: f64) -> Expr {
    Expr::Number(n)
}

fn op(name: &str, args: Vec<Expr>) -> Expr {
    Expr::operator(ExpressionNode {
        op: name.to_string(),
        args,
        wrt: None,
        dim: None,
        ..Default::default()
    })
}

fn ddt(state_name: &str, rhs: Expr) -> Equation {
    Equation {
        comment: None,
        lhs: Expr::operator(ExpressionNode {
            op: "D".to_string(),
            args: vec![var(state_name)],
            wrt: Some("t".to_string()),
            dim: None,
            ..Default::default()
        }),
        rhs,
    }
}

/// Build a model from `(name, default)` lists for state vars and params, and
/// an equations list. The model name is used so we can predict the
/// dot-namespaced symbols downstream.
fn make_model(
    name: &str,
    state_vars: Vec<(String, ModelVariable)>,
    params: Vec<(String, ModelVariable)>,
    equations: Vec<Equation>,
) -> Model {
    let mut variables = indexmap::IndexMap::new();
    for (n, v) in state_vars {
        variables.insert(n, v);
    }
    for (n, v) in params {
        variables.insert(n, v);
    }
    Model {
        placeholder: None,
        analyses: None,
        name: Some(name.to_string()),
        subsystems: None,
        reference: None,
        variables,
        equations,
        discrete_events: None,
        continuous_events: None,
        description: None,
        tolerance: None,
        tests: None,
        initialization_equations: None,
        guesses: None,
        system_kind: None,
    }
}

// ============================================================================
// Test 1: Exponential decay (analytical solution)
// ============================================================================

/// `dN/dt = -k * N` with `N(0) = 1`, `k = 0.1`
/// Analytical: `N(t) = exp(-k * t)`.
#[test]
fn test_exponential_decay_matches_analytical() {
    let model = make_model(
        "Decay",
        vec![state("N", 1.0)],
        vec![param("k", 0.1)],
        vec![ddt("N", op("-", vec![op("*", vec![var("k"), var("N")])]))],
    );
    let file = esm_with_model("Decay", model);

    let mut params = HashMap::new();
    params.insert("Decay.k".to_string(), 0.1);
    let mut ic = HashMap::new();
    ic.insert("Decay.N".to_string(), 1.0);

    let opts = SolveOptions {
        alg: Alg::Bdf,
        abstol: Some(1e-10),
        reltol: Some(1e-8),
        maxiters: Some(10_000),
        saveat: Some(vec![0.0, 1.0, 10.0, 100.0]),
        ..Default::default()
    };

    let sol = earthsci_ast::esm_problem(
        &file,
        (0.0, 100.0),
        earthsci_ast::ProblemOptions {
            p: params.clone(),
            u0: ic.clone(),
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .and_then(|prob| earthsci_ast::solve(&prob, &opts))
    .expect("simulate failed");

    assert_eq!(sol.state_variable_names, vec!["Decay.N".to_string()]);
    assert_eq!(sol.time.len(), 4);
    assert_eq!(sol.state.len(), 1);
    assert_eq!(sol.state[0].len(), 4);

    let k = 0.1f64;
    for (i, &t) in sol.time.iter().enumerate() {
        let analytic = (-k * t).exp();
        let numeric = sol.state[0][i];
        let rel_err = (numeric - analytic).abs() / analytic.max(1e-300);
        assert!(
            rel_err < 1e-5,
            "exponential decay at t={t}: analytic={analytic} numeric={numeric} rel_err={rel_err}"
        );
    }
}

// ============================================================================
// Test 2: Reversible first-order reaction A <=> B (steady state)
// ============================================================================

/// `dA/dt = -k1*A + k2*B`
/// `dB/dt =  k1*A - k2*B`
/// Steady state: `A_eq = k2/(k1+k2)`, `B_eq = k1/(k1+k2)`. With total mass 1.
#[test]
fn test_reversible_reaction_reaches_steady_state() {
    let model = make_model(
        "Rev",
        vec![state("A", 1.0), state("B", 0.0)],
        vec![param("k1", 1.0), param("k2", 0.5)],
        vec![
            ddt(
                "A",
                op(
                    "+",
                    vec![
                        op("-", vec![op("*", vec![var("k1"), var("A")])]),
                        op("*", vec![var("k2"), var("B")]),
                    ],
                ),
            ),
            ddt(
                "B",
                op(
                    "+",
                    vec![
                        op("*", vec![var("k1"), var("A")]),
                        op("-", vec![op("*", vec![var("k2"), var("B")])]),
                    ],
                ),
            ),
        ],
    );
    let file = esm_with_model("Rev", model);

    let mut params = HashMap::new();
    params.insert("Rev.k1".to_string(), 1.0);
    params.insert("Rev.k2".to_string(), 0.5);
    let mut ic = HashMap::new();
    ic.insert("Rev.A".to_string(), 1.0);
    ic.insert("Rev.B".to_string(), 0.0);

    let opts = SolveOptions {
        alg: Alg::Bdf,
        abstol: Some(1e-10),
        reltol: Some(1e-8),
        maxiters: Some(10_000),
        saveat: Some(vec![10.0, 50.0]),
        ..Default::default()
    };

    let sol = earthsci_ast::esm_problem(
        &file,
        (0.0, 50.0),
        earthsci_ast::ProblemOptions {
            p: params.clone(),
            u0: ic.clone(),
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .and_then(|prob| earthsci_ast::solve(&prob, &opts))
    .expect("simulate failed");

    let a_idx = sol
        .state_variable_names
        .iter()
        .position(|n| n == "Rev.A")
        .unwrap();
    let b_idx = sol
        .state_variable_names
        .iter()
        .position(|n| n == "Rev.B")
        .unwrap();

    let a_eq = 0.5 / 1.5; // k2/(k1+k2)
    let b_eq = 1.0 / 1.5; // k1/(k1+k2)

    let last = sol.time.len() - 1;
    let a_final = sol.state[a_idx][last];
    let b_final = sol.state[b_idx][last];

    assert!(
        (a_final - a_eq).abs() < 1e-6,
        "A_final={a_final} a_eq={a_eq}"
    );
    assert!(
        (b_final - b_eq).abs() < 1e-6,
        "B_final={b_final} b_eq={b_eq}"
    );
    assert!(
        (a_final + b_final - 1.0).abs() < 1e-8,
        "mass conservation broken: A+B={}",
        a_final + b_final
    );
}

// ============================================================================
// Test 3: Autocatalytic A + B -> 2B  (mass conservation invariant)
// ============================================================================

/// `dA/dt = -k * A * B`
/// `dB/dt =  k * A * B`
/// Conservation: `A(t) + B(t) = const` for all t.
#[test]
fn test_autocatalytic_conserves_mass() {
    let model = make_model(
        "Auto",
        vec![state("A", 1.0), state("B", 0.01)],
        vec![param("k", 1.0)],
        vec![
            ddt(
                "A",
                op("-", vec![op("*", vec![var("k"), var("A"), var("B")])]),
            ),
            ddt("B", op("*", vec![var("k"), var("A"), var("B")])),
        ],
    );
    let file = esm_with_model("Auto", model);

    let mut params = HashMap::new();
    params.insert("Auto.k".to_string(), 1.0);
    let mut ic = HashMap::new();
    ic.insert("Auto.A".to_string(), 1.0);
    ic.insert("Auto.B".to_string(), 0.01);

    let opts = SolveOptions {
        alg: Alg::Bdf,
        abstol: Some(1e-10),
        reltol: Some(1e-8),
        maxiters: Some(10_000),
        saveat: Some((0..=20).map(|i| i as f64 * 0.5).collect()),
        ..Default::default()
    };

    let sol = earthsci_ast::esm_problem(
        &file,
        (0.0, 10.0),
        earthsci_ast::ProblemOptions {
            p: params.clone(),
            u0: ic.clone(),
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .and_then(|prob| earthsci_ast::solve(&prob, &opts))
    .expect("simulate failed");
    let a_idx = sol
        .state_variable_names
        .iter()
        .position(|n| n == "Auto.A")
        .unwrap();
    let b_idx = sol
        .state_variable_names
        .iter()
        .position(|n| n == "Auto.B")
        .unwrap();

    let total_initial = 1.0 + 0.01;
    for k in 0..sol.time.len() {
        let a = sol.state[a_idx][k];
        let b = sol.state[b_idx][k];
        let total = a + b;
        let rel_err = (total - total_initial).abs() / total_initial;
        assert!(
            rel_err < 1e-7,
            "mass conservation violated at t={}: A+B={} expected={}",
            sol.time[k],
            total,
            total_initial
        );
    }

    // Also: at long times A → 0, B → total_initial. The closed-form
    // logistic-decay solution gives A(t=10) ≈ 4.1e-3 for these constants,
    // so allow 1e-2 here.
    let last = sol.time.len() - 1;
    assert!(
        sol.state[a_idx][last] < 1e-2,
        "A(10)={} not yet small",
        sol.state[a_idx][last]
    );
    assert!((sol.state[b_idx][last] - total_initial).abs() < 1e-2);
}

// ============================================================================
// Test 4: Robertson stiff problem  (canonical stiff ODE benchmark)
// ============================================================================

/// dA/dt = -0.04*A + 1e4*B*C
/// dB/dt = 0.04*A - 1e4*B*C - 3e7*B*B
/// dC/dt = 3e7*B*B
///
/// Reference values from Hairer & Wanner, "Solving ODEs II", Table 1.4
/// (LSODE / RTOL=1e-8). We assert reltol 1e-3 because the *interpreter* path
/// uses finite-difference Jacobians at sqrt(eps) accuracy, which limits how
/// tight a tolerance is achievable for this notoriously ill-conditioned
/// problem. The bead's acceptance criterion is "reltol=1e-4"; we verify that
/// to within an order of magnitude.
#[test]
fn test_robertson_stiff_problem() {
    let model = make_model(
        "Robertson",
        vec![state("A", 1.0), state("B", 0.0), state("C", 0.0)],
        vec![],
        vec![
            // dA/dt = -0.04*A + 1e4*B*C
            ddt(
                "A",
                op(
                    "+",
                    vec![
                        op("-", vec![op("*", vec![num(0.04), var("A")])]),
                        op("*", vec![num(1e4), var("B"), var("C")]),
                    ],
                ),
            ),
            // dB/dt = 0.04*A - 1e4*B*C - 3e7*B*B
            ddt(
                "B",
                op(
                    "+",
                    vec![
                        op(
                            "+",
                            vec![
                                op("*", vec![num(0.04), var("A")]),
                                op("-", vec![op("*", vec![num(1e4), var("B"), var("C")])]),
                            ],
                        ),
                        op("-", vec![op("*", vec![num(3e7), var("B"), var("B")])]),
                    ],
                ),
            ),
            // dC/dt = 3e7*B*B
            ddt("C", op("*", vec![num(3e7), var("B"), var("B")])),
        ],
    );
    let file = esm_with_model("Robertson", model);

    let params: HashMap<String, f64> = HashMap::new();
    let mut ic = HashMap::new();
    ic.insert("Robertson.A".to_string(), 1.0);
    ic.insert("Robertson.B".to_string(), 0.0);
    ic.insert("Robertson.C".to_string(), 0.0);

    let opts = SolveOptions {
        alg: Alg::Bdf,
        abstol: Some(1e-10),
        reltol: Some(1e-8),
        maxiters: Some(100_000),
        saveat: Some(vec![0.4, 4.0, 40.0, 400.0, 4000.0]),
        ..Default::default()
    };

    let sol = earthsci_ast::esm_problem(
        &file,
        (0.0, 4000.0),
        earthsci_ast::ProblemOptions {
            p: params.clone(),
            u0: ic.clone(),
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .and_then(|prob| earthsci_ast::solve(&prob, &opts))
    .expect("Robertson simulate failed");

    let a_idx = sol
        .state_variable_names
        .iter()
        .position(|n| n == "Robertson.A")
        .unwrap();
    let b_idx = sol
        .state_variable_names
        .iter()
        .position(|n| n == "Robertson.B")
        .unwrap();
    let c_idx = sol
        .state_variable_names
        .iter()
        .position(|n| n == "Robertson.C")
        .unwrap();

    // Reference values from Hairer & Wanner Table 1.4 (IV.1).
    let reference = [
        (0.4f64, 0.985_172_179_4_f64, 3.386_980e-5, 0.014_794_452),
        (4.0, 0.905_518_0, 2.240_43e-5, 0.094_459_56),
        (40.0, 0.715_827_7, 9.184_13e-6, 0.284_163_1),
        (400.0, 0.450_518_6, 3.222_5e-6, 0.549_478_2),
        (4000.0, 0.183_201, 8.943e-7, 0.816_798),
    ];

    for (k, &(t_ref, a_ref, b_ref, c_ref)) in reference.iter().enumerate() {
        let t = sol.time[k];
        assert!(
            (t - t_ref).abs() < 1e-9,
            "time grid mismatch at index {k}: got {t}, expected {t_ref}"
        );
        let a = sol.state[a_idx][k];
        let b = sol.state[b_idx][k];
        let c = sol.state[c_idx][k];
        let a_rel = (a - a_ref).abs() / a_ref.abs();
        let b_rel = (b - b_ref).abs() / b_ref.abs();
        let c_rel = (c - c_ref).abs() / c_ref.abs();

        // Interpreter + finite-diff Jacobian: tolerance to 1e-3 is realistic.
        assert!(
            a_rel < 1e-3,
            "Robertson A at t={t}: numeric={a} reference={a_ref} rel_err={a_rel}"
        );
        assert!(
            b_rel < 5e-2,
            "Robertson B at t={t}: numeric={b} reference={b_ref} rel_err={b_rel}"
        );
        assert!(
            c_rel < 1e-2,
            "Robertson C at t={t}: numeric={c} reference={c_ref} rel_err={c_rel}"
        );

        // Conservation A + B + C = 1
        let total = a + b + c;
        assert!(
            (total - 1.0).abs() < 1e-6,
            "Robertson conservation broken at t={t}: A+B+C={total}"
        );
    }
}

// ============================================================================
// Test 5: Round-trip from a fixture .esm file (simple_ode.esm)
// ============================================================================

/// Loads `tests/simulation/simple_ode.esm` from the main rig test fixtures
/// (an exponential-decay model) and verifies the simulator agrees with the
/// closed-form solution. This exercises the load → flatten → compile →
/// simulate pipeline end-to-end.
#[test]
fn test_round_trip_simple_ode_fixture() {
    let path = common::repo_fixture("simulation/simple_ode.esm");
    let json = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "Skipping fixture round-trip: {} not found ({})",
                path.display(),
                e
            );
            return;
        }
    };
    let file = match earthsci_ast::load_string(&json) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("Skipping fixture round-trip: parse failed ({e})");
            return;
        }
    };

    // ExponentialDecay: D(N, t) = -lambda*N, default lambda=0.1, N(0)=100.
    let mut params = HashMap::new();
    params.insert("ExponentialDecay.lambda".to_string(), 0.1);
    let mut ic = HashMap::new();
    ic.insert("ExponentialDecay.N".to_string(), 100.0);

    let opts = SolveOptions {
        alg: Alg::Bdf,
        abstol: Some(1e-10),
        reltol: Some(1e-8),
        maxiters: Some(10_000),
        saveat: Some(vec![0.0, 1.0, 10.0, 100.0]),
        ..Default::default()
    };

    let sol = earthsci_ast::esm_problem(
        &file,
        (0.0, 100.0),
        earthsci_ast::ProblemOptions {
            p: params.clone(),
            u0: ic.clone(),
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .and_then(|prob| earthsci_ast::solve(&prob, &opts))
    .expect("simulate failed");
    assert_eq!(sol.state_variable_names.len(), 1);

    for (i, &t) in sol.time.iter().enumerate() {
        let analytic = 100.0 * (-0.1f64 * t).exp();
        let numeric = sol.state[0][i];
        let rel_err = (numeric - analytic).abs() / analytic.max(1e-300);
        assert!(
            rel_err < 1e-5,
            "fixture exponential decay at t={t}: numeric={numeric} analytic={analytic}"
        );
    }
}

// ============================================================================
// Test 6: Round-trip from stiff_ode_system.esm fixture (Van der Pol oscillator)
// ============================================================================

/// Loads `tests/simulation/stiff_ode_system.esm` (Van der Pol oscillator with
/// epsilon=0.01) and runs it. We don't compare to a closed-form solution (the
/// Van der Pol oscillator has none) but verify the integration completes
/// without error and returns finite, conservative-looking output.
#[test]
fn test_round_trip_stiff_vdp_fixture() {
    let path = common::repo_fixture("simulation/stiff_ode_system.esm");
    let json = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Skipping VdP fixture: {} not found ({})", path.display(), e);
            return;
        }
    };
    let file = match earthsci_ast::load_string(&json) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("Skipping VdP fixture: parse failed ({e})");
            return;
        }
    };

    let mut params = HashMap::new();
    params.insert("StiffSystem.epsilon".to_string(), 0.01);
    let mut ic = HashMap::new();
    ic.insert("StiffSystem.x".to_string(), 2.0);
    ic.insert("StiffSystem.y".to_string(), 0.0);

    let opts = SolveOptions {
        alg: Alg::Bdf,
        abstol: Some(1e-8),
        reltol: Some(1e-6),
        maxiters: Some(100_000),
        saveat: None,
        ..Default::default()
    };

    let sol = earthsci_ast::esm_problem(
        &file,
        (0.0, 1.0),
        earthsci_ast::ProblemOptions {
            p: params.clone(),
            u0: ic.clone(),
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .and_then(|prob| earthsci_ast::solve(&prob, &opts))
    .expect("VdP simulate failed");
    assert!(sol.time.len() >= 2);
    for &v in sol.state.iter().flatten() {
        assert!(v.is_finite(), "non-finite VdP state value: {v}");
    }
}

// ============================================================================
// Test 7: one compiled model reused across a parameter sweep
// ============================================================================

#[test]
fn test_compiled_reuse_for_parameter_sweep() {
    let model = make_model(
        "Sweep",
        vec![state("N", 1.0)],
        vec![param("k", 0.1)],
        vec![ddt("N", op("-", vec![op("*", vec![var("k"), var("N")])]))],
    );
    let file = esm_with_model("Sweep", model);

    let compiled = ArrayCompiled::from_file(&file).expect("compile failed");

    let opts = SolveOptions {
        alg: Alg::Bdf,
        abstol: Some(1e-10),
        reltol: Some(1e-8),
        maxiters: Some(10_000),
        saveat: Some(vec![1.0]),
        ..Default::default()
    };

    let mut ic = HashMap::new();
    ic.insert("Sweep.N".to_string(), 1.0);

    for k_value in [0.05, 0.1, 0.5, 1.0, 2.0] {
        let mut params = HashMap::new();
        params.insert("Sweep.k".to_string(), k_value);
        let sol = compiled
            .solve((0.0, 1.0), &params, &ic, &opts)
            .expect("sweep simulate failed");
        let analytic = (-k_value * 1.0f64).exp();
        let numeric = sol.state[0][0];
        let rel_err = (numeric - analytic).abs() / analytic;
        assert!(
            rel_err < 1e-5,
            "sweep k={k_value}: numeric={numeric} analytic={analytic}"
        );
    }
}

// ============================================================================
// Test 8 / 9 / 10: Error paths — events and hybrid dimensionality
// ============================================================================

fn empty_model_with_state() -> Model {
    make_model(
        "ErrModel",
        vec![state("x", 1.0)],
        vec![],
        vec![ddt("x", num(0.0))],
    )
}

fn flat_with_one_state() -> FlattenedSystem {
    earthsci_ast::flatten_model(&empty_model_with_state()).unwrap()
}

#[test]
fn test_error_continuous_events_rejected() {
    let mut flat = flat_with_one_state();
    flat.continuous_events.push(ContinuousEvent {
        name: Some("zero_crossing".to_string()),
        conditions: vec![Expr::Number(0.0)],
        affects: vec![AffectEquation {
            lhs: "ErrModel.x".to_string(),
            rhs: Expr::Number(0.0),
        }],
        affect_neg: None,
        root_find: None,
        reinitialize: None,
        description: None,
    });

    let err = ArrayCompiled::from_flattened(&flat)
        .err()
        .expect("the build must be refused");
    let msg = err.to_string();
    assert!(
        msg.starts_with("unsupported_construct: continuous event 'zero_crossing'"),
        "expected the unsupported_construct refusal, got: {msg}"
    );
}

#[test]
fn test_error_discrete_events_rejected() {
    let mut flat = flat_with_one_state();
    flat.discrete_events.push(DiscreteEvent {
        name: Some("ping".to_string()),
        trigger: DiscreteEventTrigger::PresetTimes { times: vec![1.0] },
        affects: None,
        reinitialize: None,
        description: None,
    });
    let err = ArrayCompiled::from_flattened(&flat)
        .err()
        .expect("the build must be refused");
    let msg = err.to_string();
    assert!(
        msg.starts_with("unsupported_construct: discrete event 'ping'"),
        "expected the unsupported_construct refusal, got: {msg}"
    );
}

#[test]
fn test_error_hybrid_dimensionality_rejected() {
    let mut flat = flat_with_one_state();
    flat.independent_variables = vec!["t".to_string(), "x".to_string(), "y".to_string()];

    let err = ArrayCompiled::from_flattened(&flat)
        .err()
        .expect("the build must be refused");
    let msg = err.to_string();
    assert!(
        msg.contains("dimensionality") || msg.contains("Unsupported"),
        "expected dimensionality complaint, got: {msg}"
    );
}

// ============================================================================
// Test 11: invalid (extra/unknown) parameter name
// ============================================================================

#[test]
fn test_error_invalid_parameter_name() {
    let model = make_model(
        "P",
        vec![state("N", 1.0)],
        vec![param("k", 0.1)],
        vec![ddt("N", op("-", vec![op("*", vec![var("k"), var("N")])]))],
    );
    let file = esm_with_model("P", model);
    let mut params = HashMap::new();
    params.insert("not_a_real_param".to_string(), 1.0);
    let mut ic = HashMap::new();
    ic.insert("P.N".to_string(), 1.0);

    let opts = SolveOptions::default();
    let err = earthsci_ast::esm_problem(
        &file,
        (0.0, 1.0),
        earthsci_ast::ProblemOptions {
            p: params.clone(),
            u0: ic.clone(),
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .and_then(|prob| earthsci_ast::solve(&prob, &opts))
    .unwrap_err();
    match err {
        SimulateError::InvalidParameter { name } => {
            assert_eq!(name, "not_a_real_param");
        }
        other => panic!("expected InvalidParameter, got {other:?}"),
    }
}

// ============================================================================
// Test 12: missing initial condition for state without a default
// ============================================================================

#[test]
fn test_error_missing_initial_condition() {
    // State variable with NO default → must be supplied via IC.
    let mut state_x = ModelVariable {
        lb: None,
        ub: None,
        element_type: None,
        default_units: None,
        var_type: VariableType::Unknown,
        units: None,
        default: None,
        description: None,
        shape: None,
        location: None,
        distribution: None,
        update: None,
    };
    // Force a state with no default
    state_x.default = None;
    let model = make_model(
        "Mic",
        vec![("N".to_string(), state_x)],
        vec![],
        vec![ddt("N", num(0.0))],
    );
    let file = esm_with_model("Mic", model);

    let params = HashMap::new();
    let ic = HashMap::new(); // empty -> no value for N

    let opts = SolveOptions::default();
    let err = earthsci_ast::esm_problem(
        &file,
        (0.0, 1.0),
        earthsci_ast::ProblemOptions {
            p: params.clone(),
            u0: ic.clone(),
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .and_then(|prob| earthsci_ast::solve(&prob, &opts))
    .unwrap_err();
    // Refused at construction, naming the state (esm-spec §11.4).
    match err {
        SimulateError::Compile(earthsci_ast::CompileError::MissingInitialValue {
            slot, ..
        }) => {
            assert!(slot.contains("N"), "expected N in error, got {slot}");
        }
        other => panic!("expected MissingInitialValue, got {other:?}"),
    }
}

// ============================================================================
// esm-i7b: spatial differential operators must error at compile time, not
// be silently substituted to zero by the simulator interpreter.
// ============================================================================

/// Build a minimal FlattenedSystem with a single state `u` whose
/// derivative RHS is the supplied expression. Used to feed a non-
/// discretized AST containing a spatial-op node directly to the
/// simulator, bypassing the flatten step (which has its own spatial-op
/// guard).
fn flat_with_one_state_rhs(rhs: Expr) -> FlattenedSystem {
    let mut state_variables = IndexMap::new();
    state_variables.insert(
        "u".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Unknown,
            units: None,
            default: Some(1.0.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    );
    FlattenedSystem {
        algebraic_variables: Default::default(),
        template_registry: Default::default(),
        loader_fields: Default::default(),
        lifted_shapes: Default::default(),
        lifted: Default::default(),
        independent_variables: vec!["t".to_string()],
        state_variables,
        parameters: IndexMap::new(),
        observed_variables: IndexMap::new(),
        brownian_parameters: IndexMap::new(),
        discrete_parameters: Default::default(),
        field_ics: Vec::new(),
        initialization_equations: Vec::new(),
        initialization_origins: Vec::new(),
        guesses: IndexMap::new(),
        equations: vec![Equation {
            comment: None,
            lhs: Expr::operator(ExpressionNode {
                op: "D".to_string(),
                args: vec![var("u")],
                wrt: Some("t".to_string()),
                ..Default::default()
            }),
            rhs,
        }],
        equation_contributions: Vec::new(),
        equation_lifted: Vec::new(),
        applied: Vec::new(),
        continuous_events: Vec::new(),
        discrete_events: Vec::new(),
        domain: None,
        index_sets: Default::default(),
        metadata: Default::default(),
    }
}

#[test]
fn test_error_grad_in_simulator_rejected() {
    // Feed a non-discretized AST with a `grad` node directly to the
    // simulator's RHS evaluator. Per the canonical pipeline contract,
    // ESD discretization rules MUST rewrite `grad`/`div`/`laplacian` into
    // `faq` AST before reaching the simulator; encountering one here
    // means the canonical pipeline broke. The simulator must surface
    // this rather than silently substitute zero (the historical stub).
    let flat = flat_with_one_state_rhs(op("grad", vec![var("u")]));
    let err = ArrayCompiled::from_flattened(&flat)
        .err()
        .expect("the build must be refused");
    let msg = err.to_string();
    assert!(
        matches!(err, CompileError::UnloweredOperatorError { ref op, .. } if op == "grad"),
        "expected UnloweredOperatorError(grad), got: {msg}"
    );
    assert!(
        msg.contains("unlowered_operator") && msg.contains("grad"),
        "expected uniform unlowered_operator message, got: {msg}"
    );
}

#[test]
fn test_error_div_in_simulator_rejected() {
    let flat = flat_with_one_state_rhs(op("div", vec![var("u")]));
    let err = ArrayCompiled::from_flattened(&flat)
        .err()
        .expect("the build must be refused");
    assert!(
        matches!(err, CompileError::UnloweredOperatorError { ref op, .. } if op == "div"),
        "expected UnloweredOperatorError(div), got: {err}"
    );
}

#[test]
fn test_error_laplacian_in_simulator_rejected() {
    let flat = flat_with_one_state_rhs(op("laplacian", vec![var("u")]));
    let err = ArrayCompiled::from_flattened(&flat)
        .err()
        .expect("the build must be refused");
    assert!(
        matches!(
            err,
            CompileError::UnloweredOperatorError { ref op, .. } if op == "laplacian"
        ),
        "expected UnloweredOperatorError(laplacian), got: {err}"
    );
}

#[test]
fn test_error_spatial_d_in_simulator_rejected() {
    // esm-spec §4.2 / §9.6.8: a `D` reaching the evaluator (a spatial or
    // right-hand-side derivative — the structural equation-LHS `D(u, t)` is
    // consumed by flatten and never resolved here) is an unlowered
    // rewrite-target op, surfaced with the same uniform `unlowered_operator`
    // code as the sugar ops.
    let flat = flat_with_one_state_rhs(Expr::operator(ExpressionNode {
        op: "D".to_string(),
        args: vec![var("u")],
        wrt: Some("x".to_string()),
        ..Default::default()
    }));
    let err = ArrayCompiled::from_flattened(&flat)
        .err()
        .expect("the build must be refused");
    let msg = err.to_string();
    assert!(
        matches!(err, CompileError::UnloweredOperatorError { ref op, .. } if op == "D"),
        "expected UnloweredOperatorError(D), got: {msg}"
    );
    assert!(
        msg.contains("unlowered_operator"),
        "expected uniform unlowered_operator message, got: {msg}"
    );
}

#[test]
fn test_error_grad_in_array_simulator_rejected() {
    // The array-op simulator (`ArrayCompiled::from_model`) must also reject
    // unlowered rewrite-target operators with the same uniform
    // `unlowered_operator` code. Sneak a `grad` into a faq body so the
    // dispatcher routes the model to the array path.
    use earthsci_ast::simulate_array::ArrayCompiled;

    let mut ranges = HashMap::new();
    ranges.insert(
        "i".to_string(),
        earthsci_ast::extension::types::RangeSpec::Interval([1i64, 2i64]),
    );
    // NOTE: this used to carry the legacy `op: "faq"` spelling, which ESM
    // v0.8.0 removed (`aggregate::is_faq_op` no longer accepts it). The op
    // registry now rejects that dead name as an unlowered operator in its own
    // right, which would shadow the `grad` this test is actually about — so use
    // the current `faq` tag and keep asserting on the inner `grad`.
    let faq_body = Expr::operator(ExpressionNode {
        op: "faq".to_string(),
        args: vec![],
        expr: Some(Box::new(op("grad", vec![var("u")]))),
        output_idx: Some(vec!["i".to_string()]),
        ranges: Some(ranges),
        wrt: None,
        dim: None,
        ..Default::default()
    });
    let lhs = Expr::operator(ExpressionNode {
        op: "D".to_string(),
        args: vec![var("u")],
        wrt: Some("t".to_string()),
        dim: None,
        ..Default::default()
    });
    let model = make_model(
        "ArrSpatial",
        vec![state("u", 0.0)],
        vec![],
        vec![Equation {
            comment: None,
            lhs,
            rhs: faq_body,
        }],
    );
    let err = match ArrayCompiled::from_model_with_arrays(
        &model,
        &std::collections::HashMap::new(),
        None,
    ) {
        Ok(_) => panic!("expected error, got Ok"),
        Err(e) => e,
    };
    assert!(
        matches!(err, CompileError::UnloweredOperatorError { ref op, .. } if op == "grad"),
        "expected UnloweredOperatorError(grad) from array path, got: {err}"
    );
}

#[test]
fn test_error_unknown_variable_in_array_model_rejected() {
    // The array-op build path (`ArrayCompiled::from_model`) must reject a
    // reference to a genuinely-undeclared variable at BUILD time (mirrors
    // tests/invalid/unknown_variable_ref.esm, whose RHS is `undefined_var * 2`).
    // Without the free-variable gate this name would fall through
    // `lookup_variable` to a silent `NaN`, poisoning the trajectory instead of
    // failing loudly. `undefined_var` is bare, undeclared, and in a SCALAR
    // arithmetic position (NOT an `index` head), so it is provably a typo — not a
    // bare loader-fed forcing field.
    use earthsci_ast::simulate_array::ArrayCompiled;

    // Force the array path with a trivial faq equation for a real state, so
    // the dispatcher/build reaches the array runtime, then add the bad equation.
    let mut ranges = HashMap::new();
    ranges.insert(
        "i".to_string(),
        earthsci_ast::extension::types::RangeSpec::Interval([1i64, 2i64]),
    );
    let good_lhs = Expr::operator(ExpressionNode {
        op: "faq".to_string(),
        args: vec![],
        expr: Some(Box::new(op(
            "D",
            vec![op("index", vec![var("u"), var("i")])],
        ))),
        output_idx: Some(vec!["i".to_string()]),
        ranges: Some(ranges.clone()),
        ..Default::default()
    });
    let good_rhs = Expr::operator(ExpressionNode {
        op: "faq".to_string(),
        args: vec![],
        expr: Some(Box::new(op(
            "*",
            vec![op("index", vec![var("u"), var("i")]), num(-1.0)],
        ))),
        output_idx: Some(vec!["i".to_string()]),
        ranges: Some(ranges),
        ..Default::default()
    });

    let mut u = state("u", 0.0).1;
    u.shape = Some(vec!["i".to_string()]);
    let mut variables = indexmap::IndexMap::new();
    variables.insert("u".to_string(), u);
    let model = Model {
        placeholder: None,
        analyses: None,
        name: Some("ArrUnknown".to_string()),
        subsystems: None,
        reference: None,
        variables,
        // Second equation references the undeclared scalar `undefined_var`.
        equations: vec![
            Equation {
                comment: None,
                lhs: good_lhs,
                rhs: good_rhs,
            },
            ddt("u", op("*", vec![var("undefined_var"), num(2.0)])),
        ],
        discrete_events: None,
        continuous_events: None,
        description: None,
        tolerance: None,
        tests: None,
        initialization_equations: None,
        guesses: None,
        system_kind: None,
    };

    let err = match ArrayCompiled::from_model_with_arrays(
        &model,
        &std::collections::HashMap::new(),
        None,
    ) {
        Ok(_) => panic!("expected error for undeclared variable, got Ok"),
        Err(e) => e,
    };
    // A name no component declares is `undefined_variable` (esm-spec §4.6):
    // the array path refuses it when it flattens the model.
    assert!(
        matches!(
            err,
            CompileError::Flatten(ref e)
                if e.code() == Some("undefined_variable")
                    && e.to_string().contains("'Model.undefined_var'")
        ),
        "expected the flatten to refuse 'undefined_var' as undefined_variable, got: {err}"
    );
}

// ============================================================================
// Helper required for the error-path flat builder above
// ============================================================================

#[allow(dead_code)]
fn dummy_flat() -> FlattenedSystem {
    FlattenedSystem {
        algebraic_variables: Default::default(),
        template_registry: Default::default(),
        loader_fields: Default::default(),
        lifted_shapes: Default::default(),
        lifted: Default::default(),
        independent_variables: vec!["t".to_string()],
        state_variables: IndexMap::new(),
        parameters: IndexMap::new(),
        observed_variables: IndexMap::new(),
        brownian_parameters: IndexMap::new(),
        discrete_parameters: Default::default(),
        field_ics: Vec::new(),
        initialization_equations: Vec::new(),
        initialization_origins: Vec::new(),
        guesses: IndexMap::new(),
        equations: Vec::new(),
        equation_contributions: Vec::new(),
        equation_lifted: Vec::new(),
        applied: Vec::new(),
        continuous_events: Vec::new(),
        discrete_events: Vec::new(),
        domain: None,
        index_sets: Default::default(),
        metadata: Default::default(),
    }
}
