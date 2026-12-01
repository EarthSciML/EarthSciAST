//! An operator reference whose body is an array literal, read through
//! `index` inside a `faq` over a box (`o3[k] = index(tbl(), k)`, the form of a
//! column model's climatology table), or bound to another operator's array
//! parameter (`planck_fraction(tab = fracref(), …)`). `native` builds it, and
//! its observeds and its right-hand side equal the interpreter's bit for bit,
//! at one node and at several, with and without the build pipeline.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{Compiler, ProblemOptions, esm_problem, observed_field, rhs_program};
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

/// The observeds and the right-hand side at a few states, under `compiler`.
fn run(d: &Value, compiler: Compiler, build_pipeline: bool) -> (Vec<Vec<f64>>, Vec<Vec<f64>>) {
    let opts = ProblemOptions {
        compiler: Some(compiler),
        build_pipeline,
        ..Default::default()
    };
    let p = esm_problem(d, (0.0, 1.0), opts)
        .unwrap_or_else(|e| panic!("{compiler:?} builds the document: {e}"));
    let fields = ["Col.o3_sum", "Col.o3_nested", "Col.o3_next", "Col.o3_lerp"]
        .iter()
        .map(|f| {
            observed_field(&p, f)
                .unwrap_or_else(|e| panic!("{f}: {e}"))
                .iter()
                .copied()
                .collect()
        })
        .collect();
    let prog = rhs_program(&p).expect("program");
    let par = prog.parameter_vector(&HashMap::new()).expect("defaults");
    let fs = prog.default_forcing();
    let mut ws = prog.new_workspace();
    let n = prog.n_states();
    let rhs = (0..3)
        .map(|s| {
            let u: Vec<f64> = (0..n).map(|i| 0.5 + 0.25 * (i + s) as f64).collect();
            let mut du = vec![f64::NAN; n];
            prog.eval_into(&u, &[], &par, 0.25 * s as f64, &fs, &mut du, &mut ws)
                .expect("eval");
            du
        })
        .collect();
    (fields, rhs)
}

#[test]
fn native_builds_and_matches_the_interpreter() {
    for n in [1usize, 5] {
        let d = doc(n);
        let want = table(n);
        for build_pipeline in [false, true] {
            let (nf, nr) = run(&d, Compiler::Native, build_pipeline);
            let (jf, jr) = run(&d, Compiler::Interpreter, build_pipeline);
            for (a, b) in nf.iter().zip(&jf).chain(nr.iter().zip(&jr)) {
                assert_eq!(
                    bits(a),
                    bits(b),
                    "n = {n}, pipeline {build_pipeline}: {a:?} vs {b:?}"
                );
            }
            assert_eq!(nf[0], want, "o3_sum is the table");
            let doubled: Vec<f64> = want.iter().map(|x| 2.0 * x).collect();
            assert_eq!(nf[1], doubled, "o3_nested is twice the table");
            let mut next: Vec<f64> = want[1..].to_vec();
            next.push(0.0);
            assert_eq!(nf[2], next, "o3_next reads the zero ghost past the end");
            let lerp: Vec<f64> = (0..n)
                .map(|k| {
                    let j = k.saturating_sub(1);
                    let hi = if j + 1 < n { want[j + 1] } else { 0.0 };
                    want[j] + 0.5 * (hi - want[j])
                })
                .collect();
            assert_eq!(nf[3], lerp, "o3_lerp reads the table through a parameter");
        }
    }
}
