//! Elementwise array observeds over size-1 index sets (EarthSciAST#841's
//! follow-up, the MOSAIC Kelvin document): an observed over shaped parameters
//! (`leg = ifelse(h > 0.5 * h2, 1, 0)`, `h` and `h2` over `[lev, bin]`) read
//! as `leg[k, b]`, directly or through an operator reference's value binding;
//! and an observed that broadcasts (`v = rh * c`, `rh` over `[lev]`, `v` over
//! `[lev, bin]`) passed whole to a reference's array parameter, or gathered
//! (`nxt = aw0 / kel`, `aw0 = rh * c`). Each at sizes 1×1 and 2×3, checked
//! against its exact tendency.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{Compiler, ProblemOptions, Rhs, esm_problem, initial_state};
use serde_json::{Value, json};

use crate::common::rhs::ProblemRhs;

fn ix(v: &str, i: &[&str]) -> Value {
    let mut args = vec![json!(v)];
    args.extend(i.iter().map(|s| json!(s)));
    json!({"op": "index", "args": args})
}

fn faq_kb(e: Value) -> Value {
    json!({"op": "faq", "args": [], "output_idx": ["k", "b"],
           "ranges": {"k": {"from": "lev"}, "b": {"from": "bin"}}, "expr": e})
}

fn sizes(nlev: usize, nbin: usize) -> Value {
    json!({"lev": {"kind": "interval", "size": nlev},
           "bin": {"kind": "interval", "size": nbin},
           "el": {"kind": "interval", "size": 3}})
}

fn tendency(doc: &Value) -> Vec<f64> {
    let prob = esm_problem(
        doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            rhs: Rhs::Always,
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("does not build: {e}"));
    let u0 = initial_state(&prob).unwrap();
    ProblemRhs::new(&prob).eval(&u0, 0.0)
}

fn gather_doc(nlev: usize, nbin: usize, h: f64, call: bool) -> Value {
    let read = if call {
        json!({"op": "apply_operator", "name": "pick", "args": [],
               "bindings": {"x": ix("leg", &["k", "b"]), "y": ix("aw", &["k", "b"])}})
    } else {
        json!({"op": "+", "args": [{"op": "*", "args": [2, ix("leg", &["k", "b"])]}, ix("aw", &["k", "b"])]})
    };
    json!({
        "esm": "2.5.0", "metadata": {"name": "m"}, "index_sets": sizes(nlev, nbin),
        "models": {"P": {
            "operators": {"pick": {"params": ["x", "y"],
                "body": {"op": "+", "args": [{"op": "*", "args": [2, "x"]}, "y"]}}},
            "variables": {
                "aw": {"type": "unknown", "shape": ["lev", "bin"], "default": 0.5},
                "out": {"type": "unknown", "shape": ["lev", "bin"]},
                "leg": {"type": "unknown", "shape": ["lev", "bin"]},
                "h": {"type": "parameter", "shape": ["lev", "bin"], "default": h},
                "h2": {"type": "parameter", "shape": ["lev", "bin"], "default": 0.75}
            },
            "equations": [
                {"lhs": "out", "rhs": faq_kb(read)},
                {"lhs": "leg", "rhs": {"op": "ifelse", "args": [
                    {"op": ">", "args": ["h", {"op": "*", "args": [0.5, "h2"]}]}, 1, 0]}},
                {"lhs": {"op": "D", "args": ["aw"], "wrt": "t"},
                 "rhs": faq_kb(json!({"op": "-", "args": [ix("out", &["k", "b"]), ix("aw", &["k", "b"])]}))}
            ]
        }}
    })
}

fn broadcast_doc(nlev: usize, nbin: usize, nested: bool) -> Value {
    let inner = if nested {
        json!({"op": "apply_operator", "name": "zi", "args": [],
               "bindings": {"a": "a", "e": "e", "tw": "tw"}})
    } else {
        json!("a")
    };
    let body = json!({"op": "+", "args": [
        {"op": "faq", "args": [], "output_idx": [], "ranges": {"e": [1, 3]}, "reduce": "+",
         "expr": {"op": "/", "args": [ix("elec", &["k", "b", "e"]), inner]}},
        {"op": "*", "args": [ix("v", &["k", "b"]), "a"]}]});
    let mut bind =
        json!({"a": ix("aw", &["k", "b"]), "k": "k", "b": "b", "elec": "elec", "v": "v"});
    let mut params = json!(["a", "k", "b", "elec", "v"]);
    if nested {
        bind["tw"] = json!("tw");
        params.as_array_mut().unwrap().push(json!("tw"));
    }
    json!({
        "esm": "2.5.0", "metadata": {"name": "m"}, "index_sets": sizes(nlev, nbin),
        "models": {"P": {
            "operators": {
                "zw": {"params": params, "body": body},
                "zi": {"params": ["a", "e", "tw"],
                       "body": {"op": "+", "args": [{"op": "*", "args": [ix("tw", &["e"]), "a"]}, 1]}}
            },
            "variables": {
                "aw": {"type": "unknown", "shape": ["lev", "bin"], "default": 0.5},
                "water": {"type": "unknown", "shape": ["lev", "bin"]},
                "v": {"type": "unknown", "shape": ["lev", "bin"]},
                "elec": {"type": "parameter", "shape": ["lev", "bin", "el"], "default": 3.0},
                "rh": {"type": "parameter", "shape": ["lev"], "default": 3.0},
                "tw": {"type": "parameter", "shape": ["el"], "default": 1.0},
                "c": {"type": "parameter", "default": 0.5}
            },
            "equations": [
                {"lhs": "water", "rhs": faq_kb(json!({"op": "apply_operator", "name": "zw", "args": [], "bindings": bind}))},
                {"lhs": "v", "rhs": {"op": "*", "args": ["rh", "c"]}},
                {"lhs": {"op": "D", "args": ["aw"], "wrt": "t"},
                 "rhs": faq_kb(json!({"op": "-", "args": [ix("water", &["k", "b"]), ix("aw", &["k", "b"])]}))}
            ]
        }}
    })
}

#[test]
fn a_gather_of_an_elementwise_observed_over_size_1_parameters() {
    for (nlev, nbin) in [(1, 1), (2, 3)] {
        for (h, want) in [(1.0, 2.0), (0.25, 0.0)] {
            for call in [true, false] {
                let du = tendency(&gather_doc(nlev, nbin, h, call));
                assert_eq!(
                    du,
                    vec![want; nlev * nbin],
                    "{nlev}x{nbin} h={h} call={call}"
                );
            }
        }
    }
}

#[test]
fn an_elementwise_observed_that_broadcasts_passed_to_a_reference() {
    for (nlev, nbin) in [(1, 1), (2, 3)] {
        for nested in [false, true] {
            let du = tendency(&broadcast_doc(nlev, nbin, nested));
            let want = if nested { 6.25 } else { 18.25 };
            assert_eq!(du, vec![want; nlev * nbin], "{nlev}x{nbin} nested={nested}");
        }
    }
}

fn broadcast_gather_doc(nlev: usize, nbin: usize) -> Value {
    let rh: Vec<f64> = (1..=nlev).map(|k| k as f64).collect();
    json!({
        "esm": "2.5.0", "metadata": {"name": "m"}, "index_sets": sizes(nlev, nbin),
        "models": {"P": {
            "variables": {
                "aw": {"type": "unknown", "shape": ["lev", "bin"], "default": 0.5},
                "aw0": {"type": "unknown", "shape": ["lev"]},
                "nxt": {"type": "unknown", "shape": ["lev", "bin"]},
                "rh": {"type": "parameter", "shape": ["lev"], "default": rh},
                "kel": {"type": "parameter", "shape": ["lev", "bin"], "default": 2.0},
                "c": {"type": "parameter", "default": 0.5}
            },
            "equations": [
                {"lhs": "aw0", "rhs": {"op": "*", "args": ["rh", "c"]}},
                {"lhs": "nxt", "rhs": {"op": "/", "args": ["aw0", "kel"]}},
                {"lhs": {"op": "D", "args": ["aw"], "wrt": "t"},
                 "rhs": faq_kb(json!({"op": "-", "args": [ix("nxt", &["k", "b"]), ix("aw", &["k", "b"])]}))}
            ]
        }}
    })
}

#[test]
fn a_gather_of_an_elementwise_observed_whose_operand_broadcasts() {
    for (nlev, nbin) in [(1, 1), (2, 3)] {
        let du = tendency(&broadcast_gather_doc(nlev, nbin));
        let want: Vec<f64> = (0..nbin)
            .flat_map(|_| (1..=nlev).map(|k| k as f64 * 0.5 / 2.0 - 0.5))
            .collect();
        assert_eq!(du, want, "{nlev}x{nbin}");
    }
}
