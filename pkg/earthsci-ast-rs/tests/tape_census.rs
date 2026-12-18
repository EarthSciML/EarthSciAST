//! The tape census (`RhsProgram::tape_census` and its cell and lane
//! counterparts): what one call of a program's tape runs, counted from its
//! instructions. The model computes, per level, `exp(x) * y` where `x > 0.5`
//! and `y ^ exponent` elsewhere, both branches for every level. The default
//! power-lowering pass rewrites the `2.5` exponent and leaves `2.25` intact.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{Compiler, LaneKind, ProblemOptions, RhsProgram, esm_problem, rhs_program};
use serde_json::{Value, json};

const NLEV: usize = 6;

fn doc(exponent: f64) -> Value {
    let k = json!({"k": {"from": "lev"}});
    let at = |v: &str| json!({"op": "index", "args": [v, "k"]});
    let faq = |expr: Value| json!({"op": "faq", "args": [], "output_idx": ["k"], "ranges": k, "expr": expr});
    let d = |v: &str| faq(json!({"op": "D", "args": [at(v)], "wrt": "t"}));
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_census", "authors": ["test"]},
        "index_sets": {"lev": {"kind": "interval", "size": NLEV}},
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown", "units": "1", "shape": ["lev"], "default": 0.3},
                "y": {"type": "unknown", "units": "1", "shape": ["lev"], "default": 2.0}
            },
            "equations": [
                {"lhs": d("x"), "rhs": faq(json!({"op": "ifelse", "args": [
                    {"op": ">", "args": [at("x"), 0.5]},
                    {"op": "*", "args": [{"op": "exp", "args": [at("x")]}, at("y")]},
                    {"op": "^", "args": [at("y"), exponent]}
                ]}))},
                {"lhs": d("y"), "rhs": faq(json!({"op": "-", "args": [at("y")]}))}
            ]
        }}
    })
}

fn program() -> RhsProgram {
    build(&doc(2.25))
}

fn build(doc: &Value) -> RhsProgram {
    let prob = esm_problem(
        doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        },
    )
    .expect("builds");
    rhs_program(&prob).expect("program")
}

#[test]
fn bounds_include_a_shared_true_arm() {
    let mut d = doc(2.25);
    let shared = json!({"op": "exp", "args": [{"op": "index", "args": ["x", "k"]}]});
    let equations = d["models"]["M"]["equations"].as_array_mut().unwrap();
    for (eq, var) in equations.iter_mut().zip(["x", "y"]) {
        eq["rhs"] = json!({
            "op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": {"from": "lev"}},
            "expr": {"op": "ifelse", "args": [
                {"op": ">", "args": [{"op": "index", "args": [var, "k"]}, 0.5]},
                shared, 0.0
            ]}
        });
    }
    let c = build(&d).tape_census().unwrap();
    assert_eq!(c.exp, NLEV as u64, "both selects share the exponential");
    assert_eq!(c.discarded_min, 0);
    assert_eq!(c.discarded_max, c.exp);
    let rhs = &mut d["models"]["M"]["equations"][0]["rhs"]["expr"];
    *rhs = json!({"op": "+", "args": [rhs.take(), shared]});
    let c = build(&d).tape_census().unwrap();
    assert_eq!(
        c.discarded_max, 0,
        "a direct use always needs the exponential"
    );
}

#[test]
fn scalar_jump_outputs_keep_both_arms_live() {
    let d = json!({
        "esm": "2.0.0", "metadata": {"name": "scalar branches", "authors": ["test"]},
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown", "default": 1.0},
                "y": {"type": "unknown", "default": 2.0}
            },
            "equations": [
                {"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": {
                    "op": "ifelse", "args": [
                        {"op": ">", "args": ["x", 0.0]},
                        {"op": "+", "args": [{"op": "*", "args": [{"op": "exp", "args": ["x"]}, "y"]}, "x"]},
                        {"op": "log", "args": ["y"]}
                    ]
                }},
                {"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": 0.0}
            ]
        }}
    });
    let c = build(&d).tape_census().unwrap();
    assert_eq!(c.jumps, 1);
    assert_eq!(c.behind_jumps, 4);
    assert_eq!(c.unused, 0);
}

fn eval(prog: &RhsProgram, u: &[f64]) -> Vec<f64> {
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let mut du = vec![f64::NAN; u.len()];
    let mut ws = prog.new_workspace();
    prog.eval_into(u, &[], &p, 0.0, &prog.default_forcing(), &mut du, &mut ws)
        .expect("eval");
    du
}

#[test]
fn whole_domain_census_counts_both_branches_and_bounds_the_discarded_one() {
    let prog = program();
    let c = prog.tape_census().expect("a native program has a census");
    let n = NLEV as u64;
    assert_eq!(c.selects, n);
    assert_eq!(c.exp, n);
    assert_eq!(c.pow, n);
    assert_eq!(c.log, 0);
    assert!(c.dispatches > 0);
    assert_eq!(
        c.dispatches,
        c.instructions.values().sum::<u64>(),
        "every dispatch has a kind"
    );
    assert_eq!(c.arithmetic, c.operations.values().sum::<u64>());
    // An element discards the `^` (one operation) where `x > 0.5`, and the
    // `exp` and its product (two) elsewhere.
    assert_eq!(c.discarded_min, n);
    assert_eq!(c.discarded_max, 2 * n);
    assert_eq!(c.under_select, 3 * n);
    assert_eq!(c.unused, 0);
    assert_eq!(c.jumps, 0);
}

#[test]
fn cell_and_lane_census_count_their_capacity() {
    let sets = vec!["lev".to_string()];
    for (exponent, powers_per_cell, roots_per_cell) in [(2.25, 1, 0), (2.5, 0, 1)] {
        let prog = build(&doc(exponent));
        for cap in [1usize, 4] {
            let cells = prog.cell_program(&sets, cap).expect("cell program");
            let lanes = prog
                .lanes(LaneKind::Columns { sets: sets.clone() }, cap)
                .expect("lane program");
            for c in [cells.tape_census(), lanes.tape_census()] {
                assert_eq!(c.pow, powers_per_cell * cap as u64);
                assert_eq!(
                    c.operations.get("Sqrt").copied().unwrap_or(0),
                    roots_per_cell * cap as u64
                );
                assert_eq!(c.exp, cap as u64);
                assert_eq!(c.selects, cap as u64);
            }
        }
    }
}

#[test]
fn a_census_changes_no_result() {
    let prog = program();
    let u: Vec<f64> = (0..2 * NLEV).map(|k| 0.2 + 0.13 * k as f64).collect();
    let before = eval(&prog, &u);
    let _ = prog.tape_census();
    let _ = prog
        .cell_program(&["lev".to_string()], 3)
        .expect("cell program")
        .tape_census();
    let after = eval(&prog, &u);
    assert_eq!(
        before.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
        after.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
    );
}
