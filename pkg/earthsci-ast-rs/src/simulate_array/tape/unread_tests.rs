//! Rows nothing reads ([`super::unread`]), against the per-cell oracle, in both
//! storage orders and at every executor.

use super::decided_tests::{ROWS, cell, choose, is, lane, model, short_table, with_short_set};
use super::ir::{Instr, TapeProgram};
use super::test_support::{
    AbOptions, Scratches, ab_harness, apply, compile, count_where, d_eq_over, faq, idx, minus,
    no_params, op, plus, superop_cfg,
};
use super::unread::{lane_form, operations_run};
use crate::passes::PassSwitches;
use crate::simulate_array::{ArrayCompiled, BinCode, UnCode, take_const_array_oob};
use crate::simulate_array::{binary_kernel_of, unary_kernel_of};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const LANES: [i64; 6] = [3, 7, 8, 40, 131, 300];

/// From this many lanes on a group that runs a third of its rows, one by one,
/// is less work than its box.
const APART: i64 = 40;

fn switched(on: bool) -> PassSwitches {
    PassSwitches::new().with("unread_rows", on).unwrap()
}

/// The program of `compiled`, its observeds asked for by nobody, and how many
/// instructions leave rows out.
fn build(compiled: &ArrayCompiled) -> (TapeProgram, u64) {
    let all = || compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()));
    let (prog, report) = lane_form::with(all);
    let fired = (report.passes.iter()).find(|r| r.name == "unread_rows");
    (prog.unwrap(), fired.unwrap().fired)
}

/// Every executor gives the oracle's bits with the pass on and off. Returns
/// how many instructions leave rows out with it on.
fn same_bits(doc: &Value) -> u64 {
    let mut compiled = compile(doc.clone());
    let fired = build(&compiled).1;
    for on in [true, false] {
        compiled.passes = switched(on);
        let opts = AbOptions {
            params: &no_params(),
            seeds: 4,
            lo: -2.0,
            hi: 2.0,
            times: &[0.0],
            scratches: Scratches::Warm,
            row_major_and_split: true,
        };
        lane_form::with(|| ab_harness(&compiled, &opts));
    }
    assert_eq!(build(&compiled).1, 0);
    fired
}

fn array() -> Value {
    json!({"type": "unknown", "shape": ["l", "e"]})
}

/// `name[l, e] = rhs`, an observed over the whole box.
fn over(lanes: i64, name: &str, rhs: Value) -> Value {
    let whole = json!({"l": [1, lanes], "e": [1, ROWS]});
    json!({"lhs": name, "rhs": faq(&["l", "e"], whole, rhs)})
}

/// `y` takes `other` but in rows 2 and 5, which alone read `of_rows`.
fn two_rows(of_rows: Value, other: Value) -> Value {
    choose(op("or", vec![is(2), is(5)]), of_rows, other)
}

/// A value whose rows are a not-a-number, an infinity or neither for some lanes,
/// read one row further on where the reader takes it: of its rows 3 and 6 only.
pub(super) fn chain(lanes: i64) -> Value {
    let root = op("/", vec![op("sqrt", vec![cell("c")]), json!(0.0)]);
    let power = op("^", vec![cell("mid"), lane("a")]);
    let eqs = vec![
        over(lanes, "mid", root),
        over(lanes, "far", plus(power, op("log", vec![cell("mid")]))),
    ];
    let next = idx(json!("far"), &[json!("l"), plus(json!("e"), json!(1))]);
    let y = two_rows(op("*", vec![next.clone(), next]), cell("c"));
    let vars = json!({"mid": array(), "far": array()});
    model(lanes, vars, eqs, y, lane("b"))
}

/// An observed a caller can ask for is read whole.
#[test]
fn an_exported_value_keeps_its_rows() {
    let compiled = compile(chain(40));
    let all = || compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()));
    let report = all().1;
    let fired = report.passes.iter().find(|r| r.name == "unread_rows");
    assert_eq!(fired.map(|r| (r.ran, r.fired)), Some((true, 0)));
}

#[test]
fn rows_nothing_reads_are_left_out() {
    for lanes in LANES {
        let doc = chain(lanes);
        let fired = same_bits(&doc);
        let (prog, _) = build(&compile(doc));
        let run: usize = prog.fused.iter().map(operations_run).sum();
        let all: usize = (prog.fused.iter())
            .map(|f| f.n_elems() * f.micro.len())
            .sum();
        assert!(fired > 0 || lanes < APART, "{lanes} lanes");
        assert_eq!(run < all, fired > 0, "{lanes} lanes");
    }
}

/// The value is read by a reference, by a sum over the rows whose terms are
/// zero but for some, and as a whole by another: only the last reads all rows.
#[test]
fn rows_read_through_a_reference() {
    for lanes in LANES {
        for whole in [false, true] {
            let eqs = vec![over(
                lanes,
                "mid",
                op("^", vec![cell("c"), op("exp", vec![lane("a")])]),
            )];
            let call = apply("twice", json!({"x": cell("mid")}));
            let s = if whole {
                faq(&[], json!({"e": [1, ROWS]}), cell("mid"))
            } else {
                lane("b")
            };
            let y = two_rows(call, cell("c"));
            let mut doc = model(lanes, json!({"mid": array()}), eqs, y, s);
            let m = doc["models"].as_object_mut().unwrap();
            let m = m.values_mut().next().unwrap();
            m["operators"] = json!({"twice": {"params": ["x"],
                "body": op("*", vec![op("sqrt", vec![json!("x")]), json!("x")])}});
            let fired = same_bits(&doc);
            let (prog, _) = build(&compile(doc));
            assert!(count_where(&prog, |i| matches!(i, Instr::Call { .. })) > 0);
            assert!(fired > 0 || whole || lanes < APART, "{lanes} lanes");
            assert!(fired == 0 || !whole, "{lanes} lanes");
        }
    }
}

/// A sum over a table leaves out the rows nothing reads.
#[test]
fn a_table_sum_leaves_rows_out() {
    for lanes in LANES {
        let level = op("floor", vec![idx(json!("level"), &[json!("l")])]);
        let x = idx(json!("x"), &[json!("f"), json!("l")]);
        let table = idx(json!("table"), &[json!("f"), json!("e"), level]);
        let sum = faq(&[], json!({"f": [1, 5]}), op("*", vec![x, table]));
        let own = |name: &str, at: &[&str]| {
            let at: Vec<Value> = at.iter().map(|a| json!(a)).collect();
            minus(json!(0.1), idx(json!(name), &at))
        };
        let state =
            |axes: &[&str]| json!({"type": "unknown", "units": "1", "default": 1.0, "shape": axes});
        let eqs = vec![
            over(lanes, "mid", sum),
            d_eq_over(
                "x",
                &["f", "l"],
                json!({"f": [1, 5], "l": [1, lanes]}),
                own("x", &["f", "l"]),
            ),
            d_eq_over(
                "level",
                &["l"],
                json!({"l": [1, lanes]}),
                own("level", &["l"]),
            ),
            d_eq_over(
                "table",
                &["f", "e", "d"],
                json!({"f": [1, 5], "e": [1, ROWS], "d": [1, 4]}),
                own("table", &["f", "e", "d"]),
            ),
        ];
        let vars = json!({
            "mid": array(), "x": state(&["f", "l"]), "level": state(&["l"]),
            "table": state(&["f", "e", "d"])
        });
        let y = two_rows(op("sqrt", vec![cell("mid")]), cell("c"));
        let mut doc = model(lanes, vars, eqs, y, lane("b"));
        doc["index_sets"]["f"] = json!({"kind": "interval", "size": 5});
        doc["index_sets"]["d"] = json!({"kind": "interval", "size": 4});
        same_bits(&doc);
        let (prog, _) = build(&compile(doc));
        for sum in &prog.tables.table_sums {
            let read: Vec<usize> = (0..sum.rows.len()).filter(|&r| sum.rows[r]).collect();
            assert_eq!(read, [1, 4], "{lanes} lanes");
        }
        assert_eq!(prog.tables.table_sums.len(), 1, "{lanes} lanes");
    }
}

/// An observed's out-of-range read faults in a row nothing reads (esm-spec
/// §4.3.3), and the arithmetic beside it is still left out.
#[test]
fn a_fault_in_a_row_nothing_reads_is_raised() {
    let (var, table, read) = short_table();
    for on in [true, false] {
        let eqs = vec![
            table.clone(),
            over(40, "obs", op("*", vec![read.clone(), cell("c")])),
            over(40, "mid", op("sqrt", vec![op("exp", vec![cell("obs")])])),
        ];
        let vars = json!({"tbl": var, "obs": array(), "mid": array()});
        let doc = model(40, vars, eqs, two_rows(cell("mid"), cell("c")), lane("b"));
        let mut compiled = compile(with_short_set(doc));
        compiled.passes = switched(on);
        take_const_array_oob();
        let state = vec![1.0; compiled.state_variable_names().len()];
        let _ = compiled.debug_eval_rhs(&state, 0.0, &HashMap::new());
        let got = take_const_array_oob();
        let code = "E_TREEWALK_CONSTARRAY_OOB";
        assert!(got.as_ref().is_some_and(|m| m.contains(code)), "{got:?}");
    }
}

/// The operations the pass may leave out give a value for every argument and
/// latch no fault, those outside their domain among them (esm-spec §4.2).
#[test]
fn no_operation_left_out_can_raise() {
    use crate::op_registry::UnaryFn;
    let inf = f64::INFINITY;
    let args = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        -2.0,
        0.5,
        -3.5,
        1e308,
        -1e308,
        inf,
        -inf,
        f64::NAN,
    ];
    take_const_array_oob();
    let unary = UnaryFn::ALL.iter().map(|&f| UnCode::from_unary(f));
    let mut n = 0;
    for op in unary.chain([UnCode::Not, UnCode::RoundF32]) {
        assert!(!op.can_raise(), "{op:?}");
        for x in args {
            std::hint::black_box(unary_kernel_of(op)(x));
            n += 1;
        }
    }
    use BinCode::*;
    for op in [
        Add, Sub, Mul, Div, Pow, Atan2, Min, Max, Eq, Ne, Lt, Le, Gt, Ge, And, Or,
    ] {
        assert!(!op.can_raise(), "{op:?}");
        for (x, y) in args.iter().flat_map(|&x| args.map(|y| (x, y))) {
            std::hint::black_box(binary_kernel_of(op)(x, y));
            n += 1;
        }
    }
    assert!(n > 0 && take_const_array_oob().is_none());
    assert!(UnCode::Unknown.can_raise() && BinCode::Unknown.can_raise());
    // The same through a program, in rows that are read and rows that are not.
    for f in ["acosh", "atanh", "asin", "acos", "gamma", "loggamma"] {
        let eqs = vec![over(
            40,
            "mid",
            op(f, vec![op("*", vec![cell("c"), json!(9.0)])]),
        )];
        let y = two_rows(cell("mid"), cell("c"));
        let mut doc = model(40, json!({"mid": array()}), eqs, y, lane("b"));
        doc["esm"] = json!("2.6.0");
        same_bits(&doc);
        assert!(take_const_array_oob().is_none(), "{f}");
    }
}

/// The stretches a gather reads mark the rows that its elements, one by one,
/// do: shifts, a ghost, a swapped axis and a wrap.
#[test]
fn a_gather_reads_the_rows_of_its_elements() {
    use super::unread::gather_rows;
    let (src, out) = ([6usize, 8], [6usize, 8]);
    let whole = |n: usize| vec![(0, n, 0)];
    let cases = [
        (vec![whole(6), whole(8)], vec![8i64, 1], 0i64),
        (vec![vec![(1, 5, 0)], whole(8)], vec![8, 1], 0),
        (vec![whole(6), vec![(0, 3, 5), (3, 5, 0)]], vec![8, 1], 0),
        (
            vec![vec![(0, 2, 4), (2, 4, 0)], vec![(2, 4, 1)]],
            vec![8, 1],
            0,
        ),
        (vec![whole(6), whole(6)], vec![1, 8], 0),
        (vec![whole(6), whole(8)], vec![8, 0], 3),
    ];
    for (segs, strides, base) in cases {
        for at in [0..48, 0..8, 9..13, 15..34, 40..41] {
            let shape = [out[0], segs[1].iter().map(|s| s.0 + s.1).max().unwrap()];
            let at = at.start.min(shape[0] * shape[1])..at.end.min(shape[0] * shape[1]);
            let (got, want) = gather_rows(&segs, &strides, &shape, base, &src, at.clone());
            assert_eq!(got, want, "{segs:?} {strides:?} {at:?}");
        }
    }
}
