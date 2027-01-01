//! Programs whose loops are compiled apart for each kind of processor, on
//! small documents: each target's own form against its own interpreter.

use super::check_native_rhs_doc;
use serde_json::{Value, json};

fn at(name: &str, subs: &[&str]) -> Value {
    let args: Vec<&str> = std::iter::once(name).chain(subs.iter().copied()).collect();
    json!({"op": "index", "args": args})
}

fn over(out: &[&str], expr: Value) -> Value {
    let ranges: serde_json::Map<_, _> = (out.iter())
        .map(|a| (a.to_string(), json!({"from": a})))
        .collect();
    json!({"op": "faq", "args": [], "output_idx": out, "ranges": ranges, "expr": expr})
}

/// `D(name[out]) = expr` over the axes `out`.
fn rate(name: &str, out: &[&str], expr: Value) -> Value {
    let d = json!({"op": "D", "args": [at(name, out)], "wrt": "t"});
    json!({"lhs": over(out, d), "rhs": over(out, expr)})
}

fn document(lanes: usize, variables: Value, equations: Vec<Value>) -> String {
    let set = |n: usize| json!({"kind": "interval", "size": n});
    json!({
        "esm": "2.4.0",
        "metadata": {"name": "rows"},
        "index_sets": {"l": set(lanes), "e": set(6), "f": set(5)},
        "models": {"M": {"variables": variables, "equations": equations}}
    })
    .to_string()
}

fn state(axes: &[&str]) -> Value {
    json!({"type": "unknown", "shape": axes})
}

/// Lanes that end with a block of four and lanes that do not.
const LANES: [usize; 4] = [2, 7, 8, 131];

/// `Σ_f x[l, f] table[f, e, level[l]]`, whose table is read inside the sum.
pub fn check_a_sum_over_a_table() {
    for lanes in LANES {
        let level = json!({"op": "floor", "args": [
            {"op": "*", "args": [3, at("level", &["l"])]}]});
        let read = json!({"op": "index", "args": ["table", "f", "e", level]});
        let term = json!({"op": "*", "args": [at("x", &["l", "f"]), read]});
        let sum = json!({"op": "faq", "args": [], "output_idx": [],
            "ranges": {"f": {"from": "f"}}, "expr": term});
        let text = document(
            lanes,
            json!({"x": state(&["l", "f"]), "y": state(&["l", "e"]), "level": state(&["l"]),
                   "table": state(&["f", "e", "f"])}),
            vec![
                rate("y", &["l", "e"], sum),
                rate("x", &["l", "f"], json!(0.0)),
                rate("level", &["l"], json!(0.0)),
                json!({"lhs": {"op": "D", "args": ["table"], "wrt": "t"}, "rhs": 0.0}),
            ],
        );
        check_native_rhs_doc(&format!("a sum over a table, {lanes} lanes"), &text);
    }
}
