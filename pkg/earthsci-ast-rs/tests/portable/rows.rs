//! Programs whose loops are compiled apart for each kind of processor, on
//! small documents: each target's own form against its own interpreter.

use super::{check_native_rhs_doc, supply_state_defaults};
use earthsci_ast::{Compiler, LaneKind, PassSwitches, ProblemOptions, esm_problem, rhs_program};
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

/// Cases by the row's number, whose condition each row knows, around one that
/// the state decides, and a sum over the rows that leaves one out.
pub fn check_cases_by_row() {
    let op = |o: &str, args: Value| json!({"op": o, "args": args});
    for lanes in LANES.into_iter().chain([64]) {
        let (a, c) = (at("a", &["l"]), at("c", &["l", "e"]));
        let by_state = op(
            "ifelse",
            json!([op(">", json!([c, 1.0])), op("log", json!([c])), a]),
        );
        let fourth = op("==", json!(["e", 4]));
        let y = op(
            "ifelse",
            json!([
                op("==", json!(["e", 1])),
                op("sqrt", json!([a])),
                op(
                    "ifelse",
                    json!([
                        fourth,
                        op("*", json!([by_state, c])),
                        op("/", json!([a, c]))
                    ])
                )
            ]),
        );
        let kept = op("*", json!([c, at("y", &["l", "e"])]));
        let sum = json!({"op": "faq", "args": [], "output_idx": [],
            "ranges": {"e": {"from": "e"}},
            "expr": op("ifelse", json!([op("==", json!(["e", 3])), 0.0, kept]))});
        let text = document(
            lanes,
            json!({"a": state(&["l"]), "c": state(&["l", "e"]), "y": state(&["l", "e"])}),
            vec![
                rate("y", &["l", "e"], y),
                rate("a", &["l"], sum),
                rate("c", &["l", "e"], json!(0.0)),
            ],
        );
        check_native_rhs_doc(&format!("cases by row, {lanes} lanes"), &text);
    }
}

/// Two rows of `y` read `far`, one row further on; its other rows are a
/// not-a-number or an infinity for some lanes, and nothing reads them. A lane
/// program leaves them out with the `unread_rows` pass on, for the same bytes.
pub fn check_rows_nothing_reads() {
    let op = |o: &str, args: Value| json!({"op": o, "args": args});
    for lanes in LANES.into_iter().chain([64]) {
        let (a, c) = (at("a", &["l"]), at("c", &["l", "e"]));
        let power = op("^", json!([op("log", json!([c])), a]));
        let far = op(
            "/",
            json!([op("exp", json!([power])), op("-", json!([c, 1.0]))]),
        );
        let next = op("index", json!(["far", "l", op("+", json!(["e", 1]))]));
        let taken = op(
            "or",
            json!([op("==", json!(["e", 2])), op("==", json!(["e", 5]))]),
        );
        let y = op("ifelse", json!([taken, op("*", json!([next, next])), c]));
        let text = document(
            lanes,
            json!({"a": state(&["l"]), "c": state(&["l", "e"]), "y": state(&["l", "e"]),
                   "far": state(&["l", "e"])}),
            vec![
                json!({"lhs": "far", "rhs": over(&["l", "e"], far)}),
                rate("y", &["l", "e"], y),
                rate("a", &["l"], json!(0.0)),
                rate("c", &["l", "e"], json!(0.0)),
            ],
        );
        check_native_rhs_doc(&format!("rows nothing reads, {lanes} lanes"), &text);
        let mut doc: Value = serde_json::from_str(&text).unwrap();
        supply_state_defaults(&mut doc);
        let run = |on: bool| {
            let options = ProblemOptions {
                compiler: Some(Compiler::Native),
                passes: PassSwitches::new().with("unread_rows", on).unwrap(),
                ..Default::default()
            };
            let prob = esm_problem(&doc, (0.0, 1.0), options).expect("builds");
            let prog = rhs_program(&prob).expect("program");
            let sets = vec!["l".to_string()];
            let lane = prog
                .lanes(LaneKind::Columns { sets }, lanes)
                .expect("lanes");
            let record = lane.passes().iter().find(|r| r.name == "unread_rows");
            let fired = record.map_or(0, |r| r.fired);
            let n = lane.layout().u_len;
            let u: Vec<f64> = (0..n).map(|i| (i % 7) as f64 - 2.0).collect();
            let (mut du, mut ws) = (vec![0.0; n], lane.new_workspace());
            let cells: Vec<i32> = (1..=lanes as i32).collect();
            let p = prog.parameter_vector(&Default::default()).unwrap();
            let fs = prog.default_forcing();
            lane.eval_into(&u, &[], &p, 0.0, &fs, &cells, lanes, &mut du, &mut ws)
                .expect("eval");
            (fired, du.iter().map(|x| x.to_bits()).collect::<Vec<_>>())
        };
        let (on, off) = (run(true), run(false));
        assert_eq!(on.1, off.1, "{lanes} lanes");
        assert_eq!(off.0, 0);
        assert!(on.0 > 0 || lanes < 64, "{lanes} lanes");
    }
}
