//! `index(e, s…)` where `e` reads a loop symbol, under both compilers.
//!
//! The tape holds a loop symbol, and any number computed from one, as an array
//! over the box. Such a number has no axes, and an array that combines one is a
//! different array at each cell, so neither may be read by position (esm-spec
//! §4.3.1, §4.3.3). The interpreter evaluates one cell at a time and is the
//! oracle.

#![cfg(all(not(target_arch = "wasm32"), feature = "solve"))]

use earthsci_ast::{Compiler, ProblemOptions, esm_problem, initial_state, rhs_program};
use serde_json::{Value, json};
use std::collections::HashMap;

fn op(name: &str, args: &[&Value]) -> Value {
    json!({"op": name, "args": args})
}

fn index(base: &Value, subscript: &Value) -> Value {
    op("index", &[base, subscript])
}

fn over(symbol: &str, expr: &Value) -> Value {
    json!({"op": "faq", "args": [], "output_idx": [symbol],
           "ranges": {symbol: {"from": "lev"}}, "expr": expr})
}

fn document(rhs: &Value) -> Value {
    let derivative = |v: &str| json!({"op": "D", "args": [v], "wrt": "t"});
    json!({
        "esm": "2.4.0",
        "metadata": {"name": "index_of_cell_value", "authors": ["test"]},
        "index_sets": {"lev": {"kind": "interval", "size": 3}},
        "models": {"M": {
            "variables": {
                "x": {"type": "parameter", "shape": ["lev"], "default": [1.5, 2.5, 3.5]},
                "nb": {"type": "parameter", "shape": ["lev"], "default": [2.0, 3.0, 1.0]},
                "u": {"type": "unknown", "shape": ["lev"], "default": 2.0},
                "y": {"type": "unknown", "shape": ["lev"], "default": 0.0}
            },
            "equations": [
                {"lhs": derivative("u"), "rhs": 0.0},
                {"lhs": op("ic", &[&json!("u")]),
                 "rhs": over("k", &json!({"op": "+", "args": [3.0, {"op": "*", "args": ["k", "k"]}]}))},
                {"lhs": derivative("y"), "rhs": over("i", rhs)}
            ]
        }}
    })
}

/// The derivative of `y`, or the message of the refusal.
fn outcome(rhs: &Value, compiler: Compiler) -> Result<Vec<f64>, String> {
    let options = ProblemOptions {
        compiler: Some(compiler),
        ..Default::default()
    };
    let problem = esm_problem(&document(rhs), (0.0, 1.0), options).map_err(|e| e.to_string())?;
    let program = rhs_program(&problem).map_err(|e| e.to_string())?;
    let u = initial_state(&problem).map_err(|e| e.to_string())?;
    let p = program
        .parameter_vector(&HashMap::new())
        .map_err(|e| e.to_string())?;
    let mut du = vec![0.0; program.n_states()];
    let mut workspace = program.new_workspace();
    let forcing = program.default_forcing();
    program
        .eval_into(&u, &[], &p, 0.0, &forcing, &mut du, &mut workspace)
        .map_err(|e| e.to_string())?;
    let layout = program.state_layout();
    let y = layout.iter().find(|b| b.name == "M.y").unwrap();
    Ok(du[y.flat_offset..y.flat_offset + 3].to_vec())
}

/// Every subscript, the last two of which leave the array at one cell.
fn subscripts() -> [Value; 6] {
    let i = json!("i");
    [
        i.clone(),
        index(&json!("nb"), &i),
        json!(2),
        op("-", &[&json!(4), &i]),
        op("+", &[&i, &json!(1)]),
        op("-", &[&i, &json!(1)]),
    ]
}

/// Numbers that change from cell to cell.
fn numbers() -> [Value; 3] {
    let i = json!("i");
    [i.clone(), index(&json!("x"), &i), index(&json!("u"), &i)]
}

/// The combinations of the array `a` and the number `n`.
fn combinations(a: &Value, n: &Value) -> [Value; 5] {
    let first = op(">", &[&json!("i"), &json!(1)]);
    let shifted = op("*", &[a, &op("+", &[n, &json!(1)])]);
    let element = match a {
        Value::String(_) => index(a, &json!("k")),
        _ => index(&a["expr"]["args"][0], &json!("k")),
    };
    [
        op("*", &[a, n]),
        op("-", &[n, a]),
        op("+", &[&op("exp", &[&op("-", &[n])]), &shifted]),
        op("ifelse", &[&first, &op("*", &[a, n]), a]),
        over("k", &op("*", &[&element, n])),
    ]
}

#[test]
fn both_compilers_read_the_reading_cells_own_array() {
    let whole = |v: &str| over("k", &index(&json!(v), &json!("k")));
    for a in [whole("x"), whole("u"), json!("x")] {
        for base in numbers().iter().flat_map(|n| combinations(&a, n)) {
            for s in subscripts() {
                let rhs = index(&base, &s);
                let expected = outcome(&rhs, Compiler::Interpreter);
                assert!(expected.is_ok(), "{rhs}: {expected:?}");
                assert_eq!(outcome(&rhs, Compiler::Native), expected, "{rhs}");
            }
        }
    }
}

#[test]
fn stepped_faq_has_one_element_per_coordinate() {
    let mut values = over("k", &json!("k"));
    values["ranges"]["k"] = json!([1, 2, 5]);
    let i = json!("i");
    let rhs = index(&op("*", &[&values, &i]), &index(&json!("nb"), &i));
    let expected = outcome(&rhs, Compiler::Interpreter).unwrap();
    assert_eq!(expected, vec![3.0, 10.0, 3.0]);
    assert_eq!(outcome(&rhs, Compiler::Native).unwrap(), expected);
}

#[test]
fn a_number_has_no_axes_to_subscript() {
    let i = json!("i");
    let sum = json!({"op": "faq", "args": [], "output_idx": [], "ranges": {"j": {"from": "lev"}},
                     "expr": {"op": "*", "args": ["i", index(&json!("x"), &json!("j"))]}});
    let mut bases = numbers().to_vec();
    bases.extend([
        op("+", &[&i, &index(&json!("x"), &i)]),
        op("ifelse", &[&op(">", &[&i, &json!(1)]), &i, &json!(0.0)]),
        index(&json!("x"), &index(&json!("nb"), &i)),
        sum,
    ]);
    for base in bases {
        for s in &subscripts()[..3] {
            for compiler in [Compiler::Interpreter, Compiler::Native] {
                let rhs = index(&base, s);
                let refusal = outcome(&rhs, compiler).expect_err(&rhs.to_string());
                assert!(
                    refusal.contains("E_TREEWALK_INDEX_ON_SCALAR"),
                    "{}: {rhs}: {refusal}",
                    compiler.as_str()
                );
            }
        }
    }
}

#[test]
fn the_written_values() {
    let i = json!("i");
    let base = op("*", &[&over("k", &index(&json!("x"), &json!("k"))), &i]);
    let [_, neighbour, fixed, _, above, _] = subscripts();
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        for (s, expected) in [
            (&neighbour, [2.5, 7.0, 4.5]),
            (&fixed, [2.5, 5.0, 7.5]),
            (&above, [2.5, 7.0, 0.0]),
        ] {
            let got = outcome(&index(&base, s), compiler).unwrap();
            assert_eq!(got, expected, "{}: {s}", compiler.as_str());
        }
    }
}
