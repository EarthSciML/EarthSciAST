//! An operator reference whose body is an array literal, read through
//! `index` inside a `faq` over a box (`o3[k] = index(tbl(), k)`, the form of a
//! column model's climatology table), or bound to another operator's array
//! parameter (`planck_fraction(tab = fracref(), …)`). `native` builds it, and
//! its right-hand side, which reads every such observed, equals the
//! interpreter's bit for bit and the expected values, at one node and at
//! several, with and without the build pipeline.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{Compiler, ProblemOptions, esm_problem, rhs_program};
use serde_json::{Value, json};
use std::collections::HashMap;

fn table(n: usize) -> Vec<f64> {
    (0..n)
        .map(|i| 5.297e-08 * (1.0 + 0.75 * i as f64))
        .collect()
}

fn doc(n: usize) -> Value {
    let over = |body: Value| {
        json!({"op": "faq", "args": [], "output_idx": ["k"],
               "ranges": {"k": {"from": "nodes"}}, "expr": body})
    };
    let at = |name: &str, sub: Value| {
        json!({"op": "index", "args": [
            {"op": "apply_operator", "args": [], "name": name, "bindings": {}}, sub]})
    };
    let ix = |v: &str| json!({"op": "index", "args": [v, "k"]});
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "ReferenceToConstArray"},
        "index_sets": {"nodes": {"kind": "interval", "size": n}},
        "models": {"Col": {
            "operators": {
                "tbl": {"params": [], "body": {"op": "const", "args": [], "value": table(n)}},
                "tbl2": {"params": [], "body":
                    {"op": "apply_operator", "args": [], "name": "tbl", "bindings": {}}},
                "lerp": {"params": ["tab", "j", "f"], "body": {"op": "+", "args": [
                    {"op": "index", "args": ["tab", "j"]},
                    {"op": "*", "args": ["f", {"op": "-", "args": [
                        {"op": "index", "args": ["tab", {"op": "+", "args": ["j", 1]}]},
                        {"op": "index", "args": ["tab", "j"]}]}]}]}}
            },
            "variables": {
                "a": {"type": "parameter", "default": 2.0},
                "o3_sum": {"type": "unknown", "shape": ["nodes"]},
                "o3_nested": {"type": "unknown", "shape": ["nodes"]},
                "o3_next": {"type": "unknown", "shape": ["nodes"]},
                "o3_lerp": {"type": "unknown", "shape": ["nodes"]},
                "u": {"type": "unknown", "shape": ["nodes"], "default": 1.0}
            },
            "equations": [
                {"lhs": "o3_sum", "rhs": over(at("tbl", json!("k")))},
                {"lhs": "o3_nested", "rhs": {"op": "*", "args": ["a", over(at("tbl2", json!("k")))]}},
                {"lhs": "o3_next", "rhs": over(at("tbl", json!({"op": "+", "args": ["k", 1]})))},
                {"lhs": "o3_lerp", "rhs": over(json!({"op": "apply_operator", "args": [],
                    "name": "lerp", "bindings": {
                        "tab": {"op": "apply_operator", "args": [], "name": "tbl2", "bindings": {}},
                        "j": {"op": "max", "args": [{"op": "-", "args": ["k", 1]}, 1]},
                        "f": {"op": "*", "args": [0.25, "a"]}}}))},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["k"],
                         "ranges": {"k": {"from": "nodes"}},
                         "expr": {"op": "D", "args": [ix("u")], "wrt": "t"}},
                 "rhs": over(json!({"op": "*", "args": [
                     {"op": "-", "args": [{"op": "+", "args": [
                         ix("o3_sum"), ix("o3_nested"), ix("o3_next"), ix("o3_lerp"),
                         at("tbl", json!("k"))]}]},
                     ix("u")]}))}
            ]
        }}
    })
}

fn bits(v: &[f64]) -> Vec<u64> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// The states the right-hand side is evaluated at.
fn states(n: usize) -> Vec<Vec<f64>> {
    (0..3)
        .map(|s| (0..n).map(|i| 0.5 + 0.25 * (i + s) as f64).collect())
        .collect()
}

/// The right-hand side at [`states`], under `compiler`.
fn run(d: &Value, compiler: Compiler, build_pipeline: bool) -> Vec<Vec<f64>> {
    let opts = ProblemOptions {
        compiler: Some(compiler),
        build_pipeline,
        ..Default::default()
    };
    let p = esm_problem(d, (0.0, 1.0), opts)
        .unwrap_or_else(|e| panic!("{compiler:?} builds the document: {e}"));
    let prog = rhs_program(&p).expect("program");
    let par = prog.parameter_vector(&HashMap::new()).expect("defaults");
    let fs = prog.default_forcing();
    let mut ws = prog.new_workspace();
    states(prog.n_states())
        .iter()
        .enumerate()
        .map(|(s, u)| {
            let mut du = vec![f64::NAN; u.len()];
            prog.eval_into(u, &[], &par, 0.25 * s as f64, &fs, &mut du, &mut ws)
                .expect("eval");
            du
        })
        .collect()
}

#[test]
fn native_builds_and_matches_the_interpreter() {
    for n in [1usize, 5] {
        let d = doc(n);
        let tbl = table(n);
        // o3_sum + o3_nested + o3_next + o3_lerp + tbl at each node.
        let sum: Vec<f64> = (0..n)
            .map(|k| {
                let next = if k + 1 < n { tbl[k + 1] } else { 0.0 };
                let j = k.saturating_sub(1);
                let hi = if j + 1 < n { tbl[j + 1] } else { 0.0 };
                let lerp = tbl[j] + 0.5 * (hi - tbl[j]);
                tbl[k] + 2.0 * tbl[k] + next + lerp + tbl[k]
            })
            .collect();
        for build_pipeline in [false, true] {
            let native = run(&d, Compiler::Native, build_pipeline);
            let interp = run(&d, Compiler::Interpreter, build_pipeline);
            for ((a, b), u) in native.iter().zip(&interp).zip(states(n)) {
                assert_eq!(
                    bits(a),
                    bits(b),
                    "n = {n}, pipeline {build_pipeline}: {a:?} vs {b:?}"
                );
                for k in 0..n {
                    let want = -sum[k] * u[k];
                    assert!(
                        (a[k] - want).abs() <= 1e-12 * want.abs(),
                        "n = {n}, pipeline {build_pipeline}, node {k}: {} vs {want}",
                        a[k]
                    );
                }
            }
        }
    }
}
