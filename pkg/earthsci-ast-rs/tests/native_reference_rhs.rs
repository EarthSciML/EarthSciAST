//! Whole-array right-hand sides whose value is an operator reference that
//! `native` compiles as a call. The EarthSciDiscretizations grids use these
//! shapes:
//!
//! - a rule whose body is a reference to a shared `makearray` frame
//!   (`varcoeff_face_laplacian_lev_flux_bc` → `varcoeff_face_laplacian_lev_frame`),
//!   whose interior stencil reads the state at its own subscripts: the
//!   reference is gathered per cell whole, not with its bindings gathered at
//!   the cell;
//! - a rule whose body combines such frames elementwise and binds each one's
//!   interior region to a reference to a `faq` over the interior range
//!   (`weno5_eno1_norm_D2_extrapolate_bc`): that binding is passed from 1;
//! - a reference whose body contracts over a ragged index set
//!   (`fv_divergence_cell`): the offsets factor is passed to the function as
//!   build-time data.
//!
//! Each builds under `native` (strict: no demotion to the interpreter), and
//! its right-hand side equals the interpreter's bit for bit and the value
//! computed by hand, with and without the build pipeline.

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

fn bits(v: &[f64]) -> Vec<u64> {
    v.iter().map(|x| x.to_bits()).collect()
}

fn states(n: usize) -> Vec<Vec<f64>> {
    (0..3)
        .map(|s| {
            (0..n)
                .map(|i| 0.5 + 0.25 * ((i * i + s) % 7) as f64)
                .collect()
        })
        .collect()
}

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
        .map(|u| {
            let mut du = vec![f64::NAN; u.len()];
            prog.eval_into(u, &[], &par, 0.0, &fs, &mut du, &mut ws)
                .expect("eval");
            du
        })
        .collect()
}

fn assert_agrees(d: &Value, expected: impl Fn(&[f64]) -> Vec<f64>, what: &str) {
    for build_pipeline in [false, true] {
        let native = run(d, Compiler::Native, build_pipeline);
        let interp = run(d, Compiler::Interpreter, build_pipeline);
        for ((a, b), u) in native.iter().zip(&interp).zip(states(a_len(&native))) {
            assert_eq!(
                bits(a),
                bits(b),
                "{what}, pipeline {build_pipeline}: {a:?} vs {b:?}"
            );
            let want = expected(&u);
            assert_eq!(a.len(), want.len(), "{what}, pipeline {build_pipeline}");
            for (k, (x, w)) in a.iter().zip(&want).enumerate() {
                assert!(
                    (x - w).abs() <= 1e-12 * w.abs().max(1.0),
                    "{what}, pipeline {build_pipeline}, cell {k}: {x} vs {w}"
                );
            }
        }
    }
}

fn a_len(v: &[Vec<f64>]) -> usize {
    v.first().map_or(0, Vec::len)
}

/// `D(q) = flux_bc(q) + 1`, `flux_bc` a reference to `frame`, a makearray
/// whose interior region is a reference to the stencil `q[k+1] - q[k-1]` and
/// whose faces read `q` at fixed cells and a bound expression.
fn frame_chain_doc(n: i64) -> Value {
    let ix = |v: &str, s: Value| idx(json!(v), &[s]);
    let k = |o: i64| op("+", vec![json!("k"), json!(o)]);
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "NativeReferenceFrameChain"},
        "index_sets": {"nodes": {"kind": "interval", "size": n}},
        "models": {"M": {
            "operators": {
                "interior": {"params": ["u"], "body": faq(&["k"], json!({"k": [2, n - 1]}),
                    op("-", vec![ix("u", k(1)), ix("u", k(-1))]))},
                "frame": {"params": ["u", "gb", "m"], "body": {"op": "makearray", "args": [],
                    "regions": [[[2, n - 1]], [[1, 1]], [[n, n]]],
                    "values": [
                        apply("interior", json!({"u": "u"})),
                        op("-", vec![ix("u", json!(2)), json!("gb")]),
                        op("*", vec![json!("m"), ix("u", json!(n))])]}},
                "flux_bc": {"params": ["u"], "body": apply("frame",
                    json!({"u": "u", "gb": "a", "m": ix("w", json!(n))}))}
            },
            "variables": {
                "a": {"type": "parameter", "default": 0.5},
                "w": {"type": "unknown", "shape": ["nodes"]},
                "q": {"type": "unknown", "shape": ["nodes"], "default": 1.0}
            },
            "equations": [
                {"lhs": "w", "rhs": faq(&["i"], json!({"i": [1, n]}),
                    op("*", vec![json!(0.25), json!("i")]))},
                {"lhs": op("D", vec![json!("q")]),
                 "rhs": op("+", vec![apply("flux_bc", json!({"u": "q"})), json!(1.0)])}
            ]
        }}
    })
}

#[test]
fn a_rule_that_is_a_reference_to_a_makearray_frame() {
    for n in [3usize, 5, 8] {
        let expected = |u: &[f64]| {
            let mut f = vec![0.0; n];
            for k in 1..n - 1 {
                f[k] = u[k + 1] - u[k - 1];
            }
            f[0] = u[1] - 0.5;
            f[n - 1] = 0.25 * n as f64 * u[n - 1];
            f.iter().map(|x| x + 1.0).collect()
        };
        assert_agrees(&frame_chain_doc(n as i64), expected, &format!("n = {n}"));
    }
}

/// `D(q) = sqrt(frame(q, interior = inner(q))^2 + 1)`: the frame places the
/// bound interior `faq` (over `[2, n-1]`) in its interior region.
fn frame_interior_doc(n: i64) -> Value {
    let ix = |v: &str, s: Value| idx(json!(v), &[s]);
    let k = |o: i64| op("+", vec![json!("k"), json!(o)]);
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "NativeReferenceFrameInterior"},
        "index_sets": {"nodes": {"kind": "interval", "size": n}},
        "models": {"M": {
            "operators": {
                "inner": {"params": ["u"], "body": faq(&["k"], json!({"k": [2, n - 1]}),
                    op("*", vec![ix("u", k(1)), ix("u", k(-1))]))},
                "frame": {"params": ["u", "interior"], "body": {"op": "makearray", "args": [],
                    "regions": [[[2, n - 1]], [[1, 1]], [[n, n]]],
                    "values": [
                        "interior",
                        ix("u", json!(1)),
                        op("-", vec![ix("u", json!(n))])]}},
                "norm": {"params": ["u"], "body": op("sqrt", vec![op("+", vec![
                    op("^", vec![apply("frame", json!({"u": "u",
                        "interior": apply("inner", json!({"u": "u"}))})), json!(2)]),
                    json!(1.0)])])}
            },
            "variables": {
                "q": {"type": "unknown", "shape": ["nodes"], "default": 1.0}
            },
            "equations": [
                {"lhs": op("D", vec![json!("q")]),
                 "rhs": op("-", vec![apply("norm", json!({"u": "q"}))])}
            ]
        }}
    })
}

#[test]
fn a_frame_whose_interior_is_a_bound_reference() {
    for n in [3usize, 5, 8] {
        let expected = |u: &[f64]| {
            let mut f = vec![0.0; n];
            for k in 1..n - 1 {
                f[k] = u[k + 1] * u[k - 1];
            }
            f[0] = u[0];
            f[n - 1] = -u[n - 1];
            f.iter().map(|x| -(x * x + 1.0).sqrt()).collect()
        };
        assert_agrees(&frame_interior_doc(n as i64), expected, &format!("n = {n}"));
    }
}

fn nullary_rhs_doc(operators: Value) -> Value {
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "NativeNullaryReference"},
        "index_sets": {"cells": {"kind": "interval", "size": 3}},
        "models": {"M": {
            "operators": operators,
            "variables": {
                "u": {"type": "unknown", "shape": ["cells"], "default": 1.0}
            },
            "equations": [{
                "lhs": op("D", vec![json!("u")]),
                "rhs": apply("outer", json!({}))
            }]
        }}
    })
}

#[test]
fn a_forwarded_faq_is_indexed_by_position() {
    let doc = nullary_rhs_doc(json!({
        "inner": {"params": [], "body": faq(&["k"], json!({"k": [2, 4]}), json!("k"))},
        "outer": {"params": [], "body": apply("inner", json!({}))}
    }));
    assert_agrees(&doc, |_| vec![2.0, 3.0, 4.0], "offset FAQ");
}

#[test]
fn a_reference_with_a_scalar_condition_has_the_chosen_arms_shape() {
    let scalar = json!(7);
    let array = faq(&["k"], json!({"k": [1, 3]}), json!("k"));
    for (condition, yes, no, expected) in [
        (json!(1), &scalar, &array, vec![7.0; 3]),
        (json!(0), &scalar, &array, vec![1.0, 2.0, 3.0]),
        (json!(0.25), &array, &scalar, vec![1.0, 2.0, 3.0]),
    ] {
        let what = format!("ifelse({condition}, …)");
        let doc = nullary_rhs_doc(json!({
            "outer": {"params": [], "body": op("ifelse", vec![
                condition, yes.clone(), no.clone()
            ])}
        }));
        assert_agrees(&doc, |_| expected.clone(), &what);
    }
}

/// `D(u) = -div(u)`, `div` a reference whose body sums over a ragged index
/// set whose offsets factor is a constant observed, read through an alias.
fn ragged_doc(callee: &str) -> Value {
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "NativeReferenceRagged"},
        "index_sets": {
            "cells": {"kind": "interval", "size": 3},
            "slots": {"kind": "interval", "size": 3},
            "nbrs": {"kind": "ragged", "of": ["cells"], "offsets": "count", "values": "nbr"}
        },
        "models": {"M": {
            "operators": {
                "forward": {"params": ["F"], "body": apply("div", json!({"F": "F"}))},
                "div": {"params": ["F"], "body": {"op": "faq", "args": [],
                    "semiring": "sum_product", "output_idx": ["i"],
                    "ranges": {"i": {"from": "cells"}, "j": {"from": "nbrs", "of": ["i"]}},
                    "expr": op("*", vec![
                        idx(json!("F"), &[idx(json!("nbr"), &[json!("i"), json!("j")])]),
                        idx(json!("wt"), &[json!("i"), json!("j")])])}}
            },
            "variables": {
                "count0": {"type": "unknown", "shape": ["cells"]},
                "count": {"type": "unknown", "shape": ["cells"]},
                "nbr": {"type": "unknown", "shape": ["cells", "slots"]},
                "wt": {"type": "unknown", "shape": ["cells", "slots"]},
                "u": {"type": "unknown", "shape": ["cells"], "default": 1.0}
            },
            "equations": [
                {"lhs": "count0", "rhs": {"op": "const", "args": [], "value": [1, 2, 3]}},
                {"lhs": "count", "rhs": "count0"},
                {"lhs": "nbr", "rhs": {"op": "const", "args": [],
                    "value": [[2, 0, 0], [1, 3, 0], [1, 2, 3]]}},
                {"lhs": "wt", "rhs": {"op": "const", "args": [],
                    "value": [[1.0, 0.0, 0.0], [0.5, -2.0, 0.0], [1.0, 2.0, 4.0]]}},
                {"lhs": op("D", vec![json!("u")]),
                 "rhs": op("-", vec![apply(callee, json!({"F": "u"}))])}
            ]
        }}
    })
}

#[test]
fn a_reference_contracting_over_a_ragged_index_set() {
    let expected = |u: &[f64]| {
        vec![
            -u[1],
            -(0.5 * u[0] - 2.0 * u[2]),
            -(u[0] + 2.0 * u[1] + 4.0 * u[2]),
        ]
    };
    for callee in ["div", "forward"] {
        assert_agrees(&ragged_doc(callee), expected, callee);
    }
}
