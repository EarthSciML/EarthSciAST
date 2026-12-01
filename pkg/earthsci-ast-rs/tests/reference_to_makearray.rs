//! An operator reference whose value is a rank-1 `makearray` (a flux-form
//! operator with its two boundary faces, reached through a second
//! reference), read inside `faq`s over rank-2 boxes: the form of a
//! boundary-layer Jacobian block (EqWeFiC's `Pbl._du_dqcdt_105`), where the
//! reference is read through `index` in the region value of a rank-2
//! makearray, in a plain rank-2 `faq`, and bound to another operator's array
//! parameter. The intermediates are declared without a shape. `native`
//! builds it, and its right-hand side equals the interpreter's bit for bit,
//! at three sizes, with and without the build pipeline.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{Compiler, ProblemOptions, esm_problem, rhs_program};
use serde_json::{Value, json};
use std::collections::HashMap;

fn op(o: &str, args: Vec<Value>) -> Value {
    json!({"op": o, "args": args})
}

fn idx(base: Value, subs: &[Value]) -> Value {
    let mut args = vec![base];
    args.extend(subs.iter().cloned());
    json!({"op": "index", "args": args})
}

fn faq(out: &[&str], ranges: Value, expr: Value) -> Value {
    json!({"op": "faq", "args": [], "output_idx": out, "ranges": ranges, "expr": expr})
}

fn apply(name: &str, bindings: Value) -> Value {
    json!({"op": "apply_operator", "args": [], "name": name, "bindings": bindings})
}

fn doc(n: i64) -> Value {
    let ix = |v: &str, subs: &[Value]| idx(json!(v), subs);
    let flux = || {
        apply(
            "flux_bc",
            json!({"u": "q", "gb": "a", "gt": op("*", vec![json!(2.0), json!("a")])}),
        )
    };
    let r2 = |a: &str, b: &str| json!({a: [1, n], b: [1, n]});
    let inner_block = faq(
        &["r", "j"],
        json!({"r": [1, n - 1], "j": [1, n]}),
        op(
            "ifelse",
            vec![
                op(">=", vec![json!("j"), op("+", vec![json!("r"), json!(1)])]),
                op(
                    "*",
                    vec![
                        op(
                            "-",
                            vec![op(
                                "/",
                                vec![
                                    idx(flux(), &[json!("r")]),
                                    op("^", vec![ix("q", &[json!("r")]), json!(2)]),
                                ],
                            )],
                        ),
                        ix("Y", &[json!("r"), json!("j")]),
                    ],
                ),
                json!(0),
            ],
        ),
    );
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "ReferenceToMakearray"},
        "index_sets": {"nodes": {"kind": "interval", "size": n}},
        "models": {"Pbl": {
            "operators": {
                "interior": {"params": ["u"], "body": faq(&["k"], json!({"k": [2, n - 1]}),
                    op("-", vec![
                        ix("u", &[op("+", vec![json!("k"), json!(1)])]),
                        ix("u", &[json!("k")])]))},
                "frame": {"params": ["u", "gb", "gt"], "body": {"op": "makearray", "args": [],
                    "regions": [[[2, n - 1]], [[1, 1]], [[n, n]]],
                    "values": [
                        apply("interior", json!({"u": "u"})),
                        op("-", vec![ix("u", &[json!(1)]), json!("gb")]),
                        op("*", vec![json!("gt"), ix("u", &[json!(n)])])]}},
                "flux_bc": {"params": ["u", "gb", "gt"],
                    "body": apply("frame", json!({"u": "u", "gb": "gb", "gt": "gt"}))},
                "pick": {"params": ["tab", "j"], "body": idx(json!("tab"), &[json!("j")])}
            },
            "variables": {
                "a": {"type": "parameter", "default": 0.5},
                "q": {"type": "unknown", "shape": ["nodes"], "default": 1.0},
                "Y": {"type": "unknown"},
                "X": {"type": "unknown"},
                "W": {"type": "unknown"},
                "Z": {"type": "unknown"}
            },
            "equations": [
                {"lhs": "Y", "rhs": faq(&["y1", "y2"], r2("y1", "y2"),
                    op("*", vec![ix("q", &[json!("y1")]), json!("y2")]))},
                {"lhs": "X", "rhs": faq(&["m1", "m2"], r2("m1", "m2"), idx(
                    json!({"op": "makearray", "args": [],
                           "regions": [[[1, n], [1, n]], [[1, n - 1], [1, n]]],
                           "values": [0, inner_block]}),
                    &[json!("m1"), json!("m2")]))},
                {"lhs": "W", "rhs": faq(&["w1", "w2"], r2("w1", "w2"),
                    op("*", vec![idx(flux(), &[json!("w1")]), json!("w2")]))},
                {"lhs": "Z", "rhs": faq(&["z1", "z2"], r2("z1", "z2"),
                    op("+", vec![apply("pick", json!({"tab": flux(), "j": "z2"})), json!("z1")]))},
                {"lhs": faq(&["i"], json!({"i": [1, n]}),
                            json!({"op": "D", "args": [ix("q", &[json!("i")])], "wrt": "t"})),
                 "rhs": faq(&["i"], json!({"i": [1, n]}), op("*", vec![
                    op("-", vec![json!("a")]),
                    op("+", vec![
                        ix("X", &[json!("i"), json!("i")]),
                        ix("X", &[json!("i"), json!(n)]),
                        ix("W", &[json!("i"), json!(1)]),
                        ix("Z", &[json!(1), json!("i")])])]))}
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

/// The right-hand side computed by hand from the document's definitions.
fn expected(n: usize, u: &[f64]) -> Vec<f64> {
    let a = 0.5;
    let mut f = vec![0.0; n];
    for k in 1..n.saturating_sub(1) {
        f[k] = u[k + 1] - u[k];
    }
    if n > 1 {
        f[n - 1] = 2.0 * a * u[n - 1];
    }
    f[0] = u[0] - a;
    if n == 1 {
        f[0] = 2.0 * a * u[0];
    }
    let y = |r: usize, j: usize| u[r] * (j + 1) as f64;
    let x = |m1: usize, m2: usize| {
        if m1 < n - 1 && m2 > m1 {
            -(f[m1] / u[m1].powi(2)) * y(m1, m2)
        } else {
            0.0
        }
    };
    (0..n)
        .map(|i| {
            let w = f[i];
            let z = f[i] + 1.0;
            -a * (x(i, i) + x(i, n - 1) + w + z)
        })
        .collect()
}

#[test]
fn native_builds_and_matches_the_interpreter() {
    for n in [2usize, 3, 6] {
        let d = doc(n as i64);
        for build_pipeline in [false, true] {
            let native = run(&d, Compiler::Native, build_pipeline);
            let interp = run(&d, Compiler::Interpreter, build_pipeline);
            for ((a, b), u) in native.iter().zip(&interp).zip(states(n)) {
                assert_eq!(
                    bits(a),
                    bits(b),
                    "n = {n}, pipeline {build_pipeline}: {a:?} vs {b:?}"
                );
                let want = expected(n, &u);
                for k in 0..n {
                    assert!(
                        (a[k] - want[k]).abs() <= 1e-12 * want[k].abs().max(1.0),
                        "n = {n}, pipeline {build_pipeline}, node {k}: {} vs {}",
                        a[k],
                        want[k]
                    );
                }
            }
        }
    }
}
