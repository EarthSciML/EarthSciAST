//! Op names and variable names are distinct namespaces (esm-spec §4.1): an op
//! is named only by an ExprNode's `op` field, and a bare string is always a
//! variable reference — even `"gamma"`, `"erf"` or `"exp"`. A checker that
//! skipped bare op names as "built-in functions" dropped a variable named
//! `gamma` from every free-symbol set, so it was never reported undefined and
//! never contributed an edge to the observed-dependency graph.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{
    Compiler, Expr, ProblemOptions, Rhs, StructuralErrorCode, esm_problem, free_variables,
    load_path, validate,
};

use crate::common;
use crate::common::rhs::ProblemRhs;

/// The structural `(code, path)` pairs `validate` reports for a corpus file.
fn findings(rel: &str) -> Vec<(String, String)> {
    let file = load_path(common::repo_fixture(rel)).expect("the fixture loads");
    validate(&file)
        .structural_errors
        .iter()
        .map(|e| (e.code.to_string(), e.path.clone()))
        .collect()
}

/// A variable named `gamma` and an observed named `erf`, beside calls of the
/// `gamma` and `erf` ops, validate clean.
#[test]
fn op_named_variables_validate() {
    assert_eq!(findings("valid/op_named_variable.esm"), Vec::new());
}

/// A bare `gamma` that nothing declares is an undefined variable: the op of
/// the same name declares nothing.
#[test]
fn an_undeclared_bare_op_name_is_undefined() {
    let got = findings("invalid/undefined_variable_named_like_op.esm");
    assert!(
        got.iter().any(
            |(code, path)| code == &StructuralErrorCode::UndefinedVariable.to_string()
                && path == "/models/TestModel/equations/0/rhs"
        ),
        "{got:?}"
    );
}

/// Observeds named `gamma` and `erf` that read each other close a cycle.
#[test]
fn op_named_observeds_take_part_in_the_dependency_graph() {
    let got = findings("invalid/observed_cycle_op_named_variable.esm");
    assert!(
        got.iter().any(
            |(code, path)| code == &StructuralErrorCode::ObservedCycle.to_string()
                && path == "/models/M"
        ),
        "{got:?}"
    );
}

/// The free variables of `gamma * gamma(x)` are `gamma` and `x`.
#[test]
fn free_variables_include_an_op_named_variable() {
    let expr: Expr = serde_json::from_value(serde_json::json!(
        {"op": "*", "args": ["gamma", {"op": "gamma", "args": ["x"]}]}
    ))
    .unwrap();
    let mut got: Vec<String> = free_variables(&expr).into_iter().collect();
    got.sort();
    assert_eq!(got, ["gamma", "x"]);
}

/// The document builds and evaluates the parameter `gamma` as a number and
/// the op `gamma` as Γ: dc/dt = -(gamma · Γ(x) · erf(x)) · c.
#[test]
fn op_named_variables_evaluate_as_values() {
    let text = std::fs::read_to_string(common::repo_fixture("valid/op_named_variable.esm"))
        .expect("the fixture reads");
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    let x: f64 = 2.5;
    let want = -(0.5 * libm::tgamma(x) * libm::erf(x));
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let prob = esm_problem(
            &doc,
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(compiler),
                rhs: Rhs::Always,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("builds under {compiler}: {e}"));
        let mut rhs = ProblemRhs::new(&prob);
        let dy = rhs.eval(&[1.0], 0.0);
        assert!(
            (dy[0] - want).abs() <= 1e-14 * want.abs(),
            "{compiler}: {} vs {want}",
            dy[0]
        );
    }
}
