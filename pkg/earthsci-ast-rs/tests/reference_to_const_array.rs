//! An operator reference whose body is an array literal is that literal
//! (esm-spec §9.6.4 rule 2), wherever it is read: through `index` inside a
//! `faq` over a box (`o3[k] = index(tbl(), k)`, the form of a column model's
//! climatology table), bound to another operator's array parameter
//! (`planck_fraction(tab = fracref(), …)`), as a whole array, as an
//! elementwise operand, and as an `index` base inside a contraction over a
//! tuple list. `native` builds each, and its right-hand side equals the
//! interpreter's bit for bit and the expected values, with and without the
//! build pipeline. A read past the literal's end faults under the literal's
//! out-of-range policy (CONFORMANCE_SPEC §5.5.5), as the inline literal's
//! does.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{Compiler, ProblemOptions, esm_problem, rhs_program};
use serde_json::{Value, json};
use std::collections::HashMap;

fn table(n: usize) -> Vec<f64> {
    (0..n)
        .map(|i| 5.297e-08 * (1.0 + 0.75 * i as f64))
        .collect()
}

fn reference(name: &str) -> Value {
    json!({"op": "apply_operator", "args": [], "name": name, "bindings": {}})
}

fn over(body: Value) -> Value {
    json!({"op": "faq", "args": [], "output_idx": ["k"],
           "ranges": {"k": {"from": "nodes"}}, "expr": body})
}

fn at(base: Value, sub: Value) -> Value {
    json!({"op": "index", "args": [base, sub]})
}

/// `tbl` (the literal), `tbl2` (a reference to `tbl`) and `lerp` (a linear
/// blend of its array parameter `tab` at `j` and `j + 1`).
fn operators(n: usize) -> Value {
    json!({
        "tbl": {"params": [], "body": {"op": "const", "args": [], "value": table(n)}},
        "tbl2": {"params": [], "body": reference("tbl")},
        "lerp": {"params": ["tab", "j", "f"], "body": {"op": "+", "args": [
            {"op": "index", "args": ["tab", "j"]},
            {"op": "*", "args": ["f", {"op": "-", "args": [
                {"op": "index", "args": ["tab", {"op": "+", "args": ["j", 1]}]},
                {"op": "index", "args": ["tab", "j"]}]}]}]}}
    })
}

/// The observeds of [`doc`], each reading the table in one position.
const OBSERVED: [&str; 8] = [
    "o3_sum",
    "o3_nested",
    "o3_next",
    "o3_lerp",
    "o3_whole",
    "o3_whole_nested",
    "o3_plus",
    "o3_times",
];

/// A column model over `nodes` (n >= 2) whose observeds read the table in
/// every position above, and whose state decays at their sum.
fn doc(n: usize) -> Value {
    let ix = |v: &str| at(json!(v), json!("k"));
    let mut variables = json!({
        "a": {"type": "parameter", "default": 2.0},
        "u": {"type": "unknown", "shape": ["nodes"], "default": 1.0}
    });
    for v in OBSERVED {
        variables[v] = json!({"type": "unknown", "shape": ["nodes"]});
    }
    let sum: Vec<Value> = OBSERVED.iter().map(|v| ix(v)).collect();
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "ReferenceToConstArray"},
        "index_sets": {"nodes": {"kind": "interval", "size": n}},
        "models": {"Col": {
            "operators": operators(n),
            "variables": variables,
            "equations": [
                {"lhs": "o3_sum", "rhs": over(at(reference("tbl"), json!("k")))},
                {"lhs": "o3_nested", "rhs": {"op": "*", "args": ["a", over(at(reference("tbl2"), json!("k")))]}},
                {"lhs": "o3_next", "rhs": over(at(reference("tbl"),
                    json!({"op": "min", "args": [{"op": "+", "args": ["k", 1]}, n]})))},
                {"lhs": "o3_lerp", "rhs": over(json!({"op": "apply_operator", "args": [],
                    "name": "lerp", "bindings": {
                        "tab": reference("tbl2"),
                        "j": {"op": "max", "args": [{"op": "-", "args": ["k", 1]}, 1]},
                        "f": {"op": "*", "args": [0.25, "a"]}}}))},
                {"lhs": "o3_whole", "rhs": reference("tbl")},
                {"lhs": "o3_whole_nested", "rhs": reference("tbl2")},
                {"lhs": "o3_plus", "rhs": {"op": "+", "args": [reference("tbl"), "a"]}},
                {"lhs": "o3_times", "rhs": {"op": "*", "args": [reference("tbl2"), "a"]}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["k"],
                         "ranges": {"k": {"from": "nodes"}},
                         "expr": {"op": "D", "args": [ix("u")], "wrt": "t"}},
                 "rhs": over(json!({"op": "*", "args": [
                     {"op": "-", "args": [{"op": "+", "args": sum}]}, ix("u")]}))}
            ]
        }}
    })
}

/// A per-parent sum over a ragged index set (a contraction over a tuple
/// list) whose body gathers a member payload held by a reference to an array
/// literal: `flat2()[member[i, j]]`. Parent 1 holds member 1, parent 2
/// members 2 and 3, parent 3 members 4, 5 and 6.
fn ragged_doc() -> Value {
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "ReferenceToConstArrayRagged"},
        "index_sets": {
            "parents": {"kind": "interval", "size": 3},
            "slots": {"kind": "interval", "size": 3},
            "members": {"kind": "ragged", "of": ["parents"], "offsets": "count", "values": "member"}
        },
        "models": {"Col": {
            "operators": {
                "flat": {"params": [], "body":
                    {"op": "const", "args": [], "value": [10.0, 20.0, 30.0, 40.0, 50.0, 60.0]}},
                "flat2": {"params": [], "body": reference("flat")}
            },
            "variables": {
                "count": {"type": "unknown", "shape": ["parents"]},
                "member": {"type": "unknown", "shape": ["parents", "slots"]},
                "u": {"type": "unknown", "shape": ["parents"], "default": 1.0}
            },
            "equations": [
                {"lhs": "count", "rhs": {"op": "const", "args": [], "value": [1, 2, 3]}},
                {"lhs": "member", "rhs": {"op": "const", "args": [],
                    "value": [[1, 0, 0], [2, 3, 0], [4, 5, 6]]}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                         "ranges": {"i": {"from": "parents"}},
                         "expr": {"op": "D", "args": [at(json!("u"), json!("i"))], "wrt": "t"}},
                 "rhs": {"op": "-", "args": [{"op": "faq", "args": [], "semiring": "sum_product",
                    "output_idx": ["i"],
                    "ranges": {"i": {"from": "parents"}, "j": {"from": "members", "of": ["i"]}},
                    "expr": {"op": "*", "args": [
                        {"op": "index", "args": [reference("flat2"),
                            {"op": "index", "args": ["member", "i", "j"]}]},
                        {"op": "index", "args": ["u", "i"]}]}}]}}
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

fn options(compiler: Compiler, build_pipeline: bool) -> ProblemOptions {
    ProblemOptions {
        compiler: Some(compiler),
        build_pipeline,
        ..Default::default()
    }
}

/// The right-hand side at [`states`], under `compiler`.
fn run(d: &Value, compiler: Compiler, build_pipeline: bool) -> Vec<Vec<f64>> {
    let p = esm_problem(d, (0.0, 1.0), options(compiler, build_pipeline))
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

/// `native` and the interpreter on `d`, with and without the build
/// pipeline: equal bit for bit, and each `du[k]` equal to `-rate[k] * u[k]`.
fn assert_agrees(d: &Value, rate: &[f64], what: &str) {
    for build_pipeline in [false, true] {
        let native = run(d, Compiler::Native, build_pipeline);
        let interp = run(d, Compiler::Interpreter, build_pipeline);
        for ((a, b), u) in native.iter().zip(&interp).zip(states(rate.len())) {
            assert_eq!(
                bits(a),
                bits(b),
                "{what}, pipeline {build_pipeline}: {a:?} vs {b:?}"
            );
            for k in 0..rate.len() {
                let want = -rate[k] * u[k];
                assert!(
                    (a[k] - want).abs() <= 1e-12 * want.abs(),
                    "{what}, pipeline {build_pipeline}, node {k}: {} vs {want}",
                    a[k]
                );
            }
        }
    }
}

#[test]
fn native_builds_and_matches_the_interpreter() {
    for n in [2usize, 5] {
        let tbl = table(n);
        let rate: Vec<f64> = (0..n)
            .map(|k| {
                let next = tbl[(k + 1).min(n - 1)];
                let j = k.saturating_sub(1);
                let lerp = tbl[j] + 0.5 * (tbl[j + 1] - tbl[j]);
                // o3_sum, o3_nested, o3_next, o3_lerp, o3_whole,
                // o3_whole_nested, o3_plus, o3_times.
                tbl[k]
                    + 2.0 * tbl[k]
                    + next
                    + lerp
                    + tbl[k]
                    + tbl[k]
                    + (tbl[k] + 2.0)
                    + 2.0 * tbl[k]
            })
            .collect();
        assert_agrees(&doc(n), &rate, &format!("n = {n}"));
    }
}

#[test]
fn a_reference_gathered_over_a_tuple_list() {
    assert_agrees(&ragged_doc(), &[10.0, 50.0, 150.0], "ragged");
}

/// A read past the end of a reference to an array literal is the literal's
/// out-of-range read, which faults under every compiler, as the inline
/// literal's does; so does the same read through an array parameter the
/// reference is bound to.
#[test]
fn a_read_past_the_end_faults_as_the_literals_does() {
    let n = 3usize;
    let next = json!({"op": "+", "args": ["k", 1]});
    let lerp = json!({"op": "apply_operator", "args": [], "name": "lerp", "bindings": {
        "tab": reference("tbl"), "j": "k", "f": 0.5}});
    let inline = json!({"op": "const", "args": [], "value": table(n)});
    for (what, body) in [
        ("index", at(reference("tbl2"), next.clone())),
        ("parameter", lerp),
        ("inline", at(inline, next)),
    ] {
        let d = json!({
            "esm": "2.0.0",
            "metadata": {"name": "ReferencePastTheEnd"},
            "index_sets": {"nodes": {"kind": "interval", "size": n}},
            "models": {"Col": {
                "operators": operators(n),
                "variables": {
                    "o": {"type": "unknown", "shape": ["nodes"]},
                    "u": {"type": "unknown", "shape": ["nodes"], "default": 1.0}
                },
                "equations": [
                    {"lhs": "o", "rhs": over(body)},
                    {"lhs": {"op": "faq", "args": [], "output_idx": ["k"],
                             "ranges": {"k": {"from": "nodes"}},
                             "expr": {"op": "D", "args": [at(json!("u"), json!("k"))], "wrt": "t"}},
                     "rhs": over(json!({"op": "-", "args": [at(json!("o"), json!("k"))]}))}
                ]
            }}
        });
        for compiler in [Compiler::Native, Compiler::Interpreter] {
            let fault = match esm_problem(&d, (0.0, 1.0), options(compiler, false)) {
                Err(e) => e.to_string(),
                Ok(p) => {
                    let prog = rhs_program(&p).expect("program");
                    let par = prog.parameter_vector(&HashMap::new()).expect("defaults");
                    let fs = prog.default_forcing();
                    let mut ws = prog.new_workspace();
                    let u = vec![1.0; prog.n_states()];
                    let mut du = vec![0.0; u.len()];
                    match prog.eval_into(&u, &[], &par, 0.0, &fs, &mut du, &mut ws) {
                        Err(e) => e.to_string(),
                        Ok(()) => panic!("{what}, {compiler:?}: no fault, du = {du:?}"),
                    }
                }
            };
            assert!(
                fault.contains("out of range"),
                "{what}, {compiler:?}: {fault}"
            );
        }
    }
}
