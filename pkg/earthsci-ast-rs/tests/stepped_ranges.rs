//! Stepped `faq` ranges, `[start, step, stop]` (esm-spec §4.3.1): the positions
//! this crate refuses, and the values the shared tier cannot hold.
//!
//! The values themselves are pinned across bindings by
//! `tests/conformance/faq_stepped_ranges`. What is here is what that tier does
//! not reach: a refusal's own code, binary32, the standalone evaluator, and the
//! authored spelling on a round trip.

use earthsci_ast::simulate_array::{Value as EvalValue, eval_expression};
use earthsci_ast::{
    Compiler, InlineTestOptions, load_string, run_inline_tests_with_options, to_json,
};
use serde_json::{Value, json};
use std::collections::HashMap;

/// A one-model document over index sets `n3` and `n5`, asserting `expected` for
/// each `(variable, coords)`.
fn doc(variables: Value, equations: Value, assertions: &[(&str, Value, f64)]) -> Value {
    let assertions: Vec<Value> = assertions
        .iter()
        .map(|(variable, coords, expected)| {
            let mut a = json!({"variable": variable, "time": 0, "expected": expected});
            if !coords.is_null() {
                a["coords"] = coords.clone();
            }
            a
        })
        .collect();
    json!({
        "esm": "2.6.0",
        "metadata": {"name": "SteppedRanges"},
        "index_sets": {
            "n3": {"kind": "interval", "size": 3},
            "n5": {"kind": "interval", "size": 5}
        },
        "models": {"M": {
            "variables": variables,
            "equations": equations,
            "tests": [{"id": "t", "time_span": {"start": 0, "end": 0}, "assertions": assertions}]
        }}
    })
}

fn over(range: Value, body: Value) -> Value {
    json!({"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": range}, "expr": body})
}

fn total(range: Value, reduce: &str) -> Value {
    json!({"op": "faq", "args": [], "output_idx": [], "ranges": {"k": range}, "expr": "k",
           "reduce": reduce})
}

/// Run `doc` under both compilers. Every row either passes or carries no value
/// and a message holding `refusal`.
fn check(doc: &Value, refusal: Option<&str>) {
    let file = load_string(&doc.to_string()).unwrap();
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let options = InlineTestOptions {
            compiler: Some(compiler),
            ..Default::default()
        };
        let rows = run_inline_tests_with_options(&file, &options);
        assert!(!rows.is_empty(), "the document asserts nothing");
        for r in rows {
            match refusal {
                None => assert!(r.passed, "{compiler:?} {}: {}", r.variable, r.message),
                Some(code) => assert!(
                    r.actual.is_none() && r.message.contains(code),
                    "{compiler:?} {}: expected `{code}`, got {:?} {}",
                    r.variable,
                    r.actual,
                    r.message
                ),
            }
        }
    }
}

fn array(set: &str) -> Value {
    json!({"w": {"type": "unknown", "units": "1", "shape": [set]}})
}

fn state(set: &str) -> Value {
    json!({"w": {"type": "unknown", "units": "1", "shape": [set], "default": 0}})
}

fn w(subscript: Value) -> Value {
    json!({"op": "index", "args": ["w", subscript]})
}

fn first(set: &str) -> [(&'static str, Value, f64); 1] {
    [("w", json!({ set: 1 }), 1.0)]
}

#[test]
fn a_step_of_zero_is_refused() {
    let scalar = json!({"s": {"type": "unknown", "units": "1"}});
    check(
        &doc(
            scalar,
            json!([{"lhs": "s", "rhs": total(json!([1, 0, 5]), "+")}]),
            &[("s", Value::Null, 0.0)],
        ),
        Some("unsupported_construct"),
    );
}

/// A recurrence folds along a unit-step axis (esm-spec §4.3.1.1). A step
/// spelled 1 is one; any other step is refused, not swept over positions.
#[test]
fn a_recurrence_axis_must_step_by_one() {
    let doubling = |range: Value| {
        over(
            range,
            json!({"op": "ifelse", "args": [
                {"op": "==", "args": ["k", 1]}, 1,
                {"op": "*", "args": [2, w(json!({"op": "-", "args": ["k", 1]}))]}]}),
        )
    };
    let cell = |k: i64, v: f64| ("w", json!({"n5": k}), v);
    check(
        &doc(
            array("n5"),
            json!([{"lhs": "w", "rhs": doubling(json!([1, 1, 5]))}]),
            &[cell(1, 1.0), cell(2, 2.0), cell(5, 16.0)],
        ),
        None,
    );
    check(
        &doc(
            array("n3"),
            json!([{"lhs": "w", "rhs": doubling(json!([1, 2, 5]))}]),
            &first("n3"),
        ),
        Some("recurrence_not_wellfounded"),
    );
}

/// An unknown defined through an indexed left-hand side over a stepped range
/// has cells nothing defines, whether one equation is written or two.
#[test]
fn an_indexed_definition_over_a_stepped_range_is_refused() {
    let definition = |range: Value| json!({"lhs": over(range.clone(), w(json!("k"))), "rhs": over(range, json!("k"))});
    let (odd, even) = (definition(json!([1, 2, 5])), definition(json!([2, 2, 4])));
    for equations in [json!([odd]), json!([odd, even])] {
        check(
            &doc(array("n5"), equations, &first("n5")),
            Some("unsupported_construct"),
        );
    }
}

/// The two sides of a derivative equation number the same cells only when they
/// range over the same axis.
#[test]
fn a_derivative_over_mismatched_stepped_axes_is_refused() {
    let d = |range: Value| {
        over(
            range,
            json!({"op": "D", "args": [w(json!("k"))], "wrt": "t"}),
        )
    };
    for (lhs, rhs) in [
        (json!([1, 2, 5]), json!([1, 3])),
        (json!([1, 3]), json!([1, 2, 5])),
    ] {
        check(
            &doc(
                state("n5"),
                json!([
                    {"lhs": d(lhs), "rhs": over(rhs, json!("k"))},
                    {"lhs": d(json!([2, 2, 4])), "rhs": 0}
                ]),
                &first("n5"),
            ),
            Some("unsupported_construct"),
        );
    }
}

#[test]
fn a_derivative_accepts_equivalent_stepped_axes() {
    let d = |range: Value| {
        over(
            range,
            json!({"op": "D", "args": [w(json!("k"))], "wrt": "t"}),
        )
    };
    let mut model = doc(
        state("n5"),
        json!([
            {"lhs": d(json!([1, 2, 5])), "rhs": over(json!([1, 2, 6]), json!("k"))},
            {"lhs": d(json!([2, 2, 4])), "rhs": 0}
        ]),
        &[("w", json!({"n5": 1}), 1.0), ("w", json!({"n5": 5}), 5.0)],
    );
    model["models"]["M"]["tests"][0]["time_span"]["end"] = json!(1);
    for assertion in model["models"]["M"]["tests"][0]["assertions"]
        .as_array_mut()
        .unwrap()
    {
        assertion["time"] = json!(1);
    }
    check(&model, None);
}

/// A whole-array left-hand side takes one value per element: three stepped
/// values do not define five.
#[test]
fn a_stepped_axis_of_another_extent_is_refused() {
    let rhs = over(json!([1, 2, 5]), json!("k"));
    check(
        &doc(array("n5"), json!([{"lhs": "w", "rhs": rhs}]), &first("n5")),
        Some("array_shape_mismatch"),
    );
    check(
        &doc(
            state("n5"),
            json!([{"lhs": {"op": "D", "args": ["w"], "wrt": "t"}, "rhs": rhs}]),
            &first("n5"),
        ),
        Some("array_shape_mismatch"),
    );
}

/// An initial condition's `faq` assigns the cells its ranges name, so a stepped
/// one is neither positions nor an interval of cells.
#[test]
fn a_stepped_initial_condition_is_refused() {
    check(
        &doc(
            state("n5"),
            json!([
                {"lhs": {"op": "D", "args": ["w"], "wrt": "t"}, "rhs": over(json!([1, 5]), json!(0))},
                {"lhs": {"op": "ic", "args": ["w"]}, "rhs": over(json!([1, 2, 5]), json!("k"))}
            ]),
            &first("n5"),
        ),
        Some("unsupported_construct"),
    );
}

/// The same through a reference to a definition that computes the `faq`.
#[test]
fn a_referenced_stepped_initial_condition_is_refused() {
    let reference = json!({"op": "apply_operator", "args": [], "name": "f", "bindings": {}});
    let initialized = doc(
        state("n5"),
        json!([
            {"lhs": {"op": "D", "args": ["w"], "wrt": "t"}, "rhs": over(json!([1, 5]), json!(0))},
            {"lhs": {"op": "ic", "args": ["w"]}, "rhs": reference}
        ]),
        &first("n5"),
    );
    check(
        &with_operator(initialized, json!([]), over(json!([1, 2, 3]), json!("k"))),
        Some("unsupported_construct"),
    );
}

/// In binary32 the symbol's value is its integer rounded once. Spelled as
/// arithmetic, `16777217 * 2 - 16777216` would round the step first and give
/// 16777216.
#[test]
fn a_large_step_is_exact_in_binary32() {
    let mut d = doc(
        json!({"s": {"type": "unknown", "units": "1"}}),
        json!([{"lhs": "s", "rhs": total(json!([1, 16_777_217, 16_777_218]), "max")}]),
        &[("s", Value::Null, 16_777_218.0)],
    );
    d["domain"] = json!({"element_type": "Float32"});
    d["models"]["M"]["tests"][0]["assertions"][0]["tolerance"] = json!({"rel": 0, "abs": 0});
    check(&d, None);
}

/// The standalone evaluator has no registry to resolve ranges against, and
/// still honours the step.
#[test]
fn the_standalone_evaluator_steps() {
    let expr = serde_json::from_value(total(json!([1, 2, 6]), "+")).unwrap();
    let value = eval_expression(&expr, &HashMap::new(), &[], &[], 0.0).unwrap();
    assert!(
        matches!(value, EvalValue::Scalar(v) if v == 9.0),
        "{value:?}"
    );
    let refused = serde_json::from_value(total(json!([1, 0, 6]), "+")).unwrap();
    let error = eval_expression(&refused, &HashMap::new(), &[], &[], 0.0).unwrap_err();
    assert_eq!(error.code(), Some("unsupported_construct"));
}

/// Lowering works on the build's own copy: the document keeps the authored
/// three integers, a step of 1 included.
#[test]
fn the_authored_range_is_written_back() {
    for range in [json!([1, 2, 6]), json!([2, 1, 4]), json!([7, -2, 2])] {
        let d = doc(
            json!({"s": {"type": "unknown", "units": "1"}}),
            json!([{"lhs": "s", "rhs": total(range.clone(), "+")}]),
            &[("s", Value::Null, 0.0)],
        );
        let file = load_string(&d.to_string()).unwrap();
        let written: Value = serde_json::from_str(&to_json(&file).unwrap()).unwrap();
        assert_eq!(
            written["models"]["M"]["equations"][0]["rhs"]["ranges"]["k"],
            range
        );
    }
}

fn with_operator(mut doc: Value, params: Value, body: Value) -> Value {
    doc["models"]["M"]["operators"] = json!({"f": {"params": params, "body": body}});
    doc
}

/// A binding is substituted into the body as it is written (esm-spec §9.6.3
/// constraint 5), so one that reads `k` where the body binds `k` reads the
/// body's. With either `k` stepped the lowering would give it a position.
#[test]
fn a_stepped_symbol_captured_by_a_definition_body_is_refused() {
    let call = json!({"op": "apply_operator", "args": [], "name": "f", "bindings": {"x": "k"}});
    let sum = |range: Value, body: Value| json!({"op": "faq", "args": [], "output_idx": [], "ranges": {"k": range}, "expr": body});
    let plus = json!({"op": "+", "args": ["k", "x"]});
    for (outer, inner, refusal) in [
        (
            json!([1, 2, 5]),
            json!([1, 2]),
            Some("unsupported_construct"),
        ),
        (
            json!([1, 2]),
            json!([2, 5, 7]),
            Some("unsupported_construct"),
        ),
        // Unit steps: 2 * (1 + 1 + 2 + 2).
        (json!([1, 2]), json!([1, 1, 2]), None),
    ] {
        let base = doc(
            json!({
                "s": {"type": "unknown", "units": "1"},
                "other": {"type": "unknown", "units": "1"}
            }),
            json!([
                {"lhs": "s", "rhs": sum(outer, call.clone())},
                {"lhs": "other", "rhs": total(json!([1, 2, 5]), "+")}
            ]),
            &[("s", Value::Null, 12.0), ("other", Value::Null, 9.0)],
        );
        check(
            &with_operator(base, json!(["x"]), sum(inner, plus.clone())),
            refusal,
        );
    }
}

/// A loop symbol below 1 is joined on its value too, over an interval as over
/// a stepped range.
#[test]
fn a_join_key_below_one_matches() {
    let join = |i: Value, j: Value| {
        json!({"op": "faq", "args": [], "output_idx": [], "ranges": {"i": i, "j": j},
               "join": [{"on": [["i", "j"]]}], "expr": 1})
    };
    for (i, j, matches) in [
        (json!([-3, 3]), json!([-1, 4]), 5.0),
        (json!([-3, 2, 3]), json!([-1, 1, 4]), 3.0),
    ] {
        check(
            &doc(
                json!({"s": {"type": "unknown", "units": "1"}}),
                json!([{"lhs": "s", "rhs": join(i, j)}]),
                &[("s", Value::Null, matches)],
            ),
            None,
        );
    }
}

/// The gate of a stepped key admits its value per output element, and an
/// element with no match is the additive identity. (Not in the shared tier:
/// Julia's `native` refuses a joined `faq` with an output axis, whatever its
/// ranges.)
#[test]
fn a_stepped_join_key_gates_each_output_element() {
    let rhs = json!({"op": "faq", "args": [], "output_idx": ["i"],
        "ranges": {"i": [2, 1, 4], "j": [3, 3, 9]}, "join": [{"on": [["i", "j"]]}],
        "expr": {"op": "*", "args": [10, "j"]}});
    let cell = |k: i64, v: f64| ("w", json!({"n3": k}), v);
    check(
        &doc(
            array("n3"),
            json!([{"lhs": "w", "rhs": rhs}]),
            &[cell(1, 0.0), cell(2, 30.0), cell(3, 0.0)],
        ),
        None,
    );
}

/// A derivative writes elements of its variable, and a stepped axis can name
/// one past the end that the flatten's cover check does not read (esm-spec
/// §4.9.4 "Unanalysable regions").
#[test]
fn a_stepped_derivative_past_the_end_is_refused() {
    let zero_rate = |range: Value| {
        let d = json!({"op": "D", "args": [w(json!("k"))], "wrt": "t"});
        json!({"lhs": over(range, d), "rhs": 0})
    };
    for (odd, refusal) in [
        (json!([1, 2, 5]), None),
        (json!([1, 2, 7]), Some("unsupported_construct")),
    ] {
        let equations = json!([zero_rate(odd), zero_rate(json!([2, 2, 4]))]);
        check(
            &doc(state("n5"), equations, &[("w", json!({"n5": 1}), 0.0)]),
            refusal,
        );
    }
}
