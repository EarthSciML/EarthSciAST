//! An operator reference whose value is a rank-1 `makearray` (a flux-form
//! operator with its two boundary faces, reached through a second
//! reference), read inside `faq`s over rank-2 boxes: the form of a
//! boundary-layer Jacobian block (EqWeFiC's `Pbl._du_dqcdt_105`), where the
//! reference is read through `index` in the region value of a rank-2
//! makearray, in a plain rank-2 `faq`, and bound to another operator's array
//! parameter. The intermediates are declared without a shape. `native`
//! builds it, and its right-hand side equals the interpreter's bit for bit,
//! at three sizes, with and without the build pipeline. Also: the same
//! reference inside a recurrence, in a box of its own rank that is not its
//! bounding box, and passed inside a tuple list.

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
    for k in 1..n - 1 {
        f[k] = u[k + 1] - u[k];
    }
    f[n - 1] = 2.0 * a * u[n - 1];
    f[0] = u[0] - a;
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

/// `native` and the interpreter on `d`, with and without the build pipeline:
/// equal bit for bit.
fn assert_matches_the_interpreter(d: &Value, what: &str) {
    for build_pipeline in [false, true] {
        let native = run(d, Compiler::Native, build_pipeline);
        let interp = run(d, Compiler::Interpreter, build_pipeline);
        for (a, b) in native.iter().zip(&interp) {
            assert_eq!(
                bits(a),
                bits(b),
                "{what}, pipeline {build_pipeline}: {a:?} vs {b:?}"
            );
        }
    }
}

/// The error `native` refuses `d` with, if it does.
fn native_refusal(d: &Value) -> Option<String> {
    let opts = ProblemOptions {
        compiler: Some(Compiler::Native),
        ..Default::default()
    };
    esm_problem(d, (0.0, 1.0), opts)
        .err()
        .map(|e| e.to_string())
}

/// A one-dimensional recurrence `r[j] = 0.5 r[j - 1] + two(a = …)[2]`, where
/// `two` is a reference to a rank-1 makearray. A binding `a` that reads the
/// sweep's frame symbol `j`, or the swept variable itself, makes the
/// reference a different array at every cell of a sweep the interpreter
/// evaluates one cell at a time: `native` never lowers it once as a whole
/// array, so it refuses the rule. A binding that reads neither (`a = u[1]`)
/// is the same array at every cell: lowered once, whole, it matches the
/// interpreter.
#[test]
fn a_reference_in_a_recurrence_is_whole_only_when_it_reads_nothing_of_the_frame() {
    let n = 4i64;
    let u1 = || idx(json!("u"), &[json!(1)]);
    for (what, a, whole) in [
        ("frame symbol", op("*", vec![json!("j"), u1()]), false),
        (
            "swept variable",
            idx(json!("r"), &[op("-", vec![json!("j"), json!(1)])]),
            false,
        ),
        ("neither", u1(), true),
    ] {
        let d = json!({
            "esm": "2.0.0",
            "metadata": {"name": "ReferenceToMakearrayRecurrence"},
            "index_sets": {"nodes": {"kind": "interval", "size": 3},
                           "steps": {"kind": "interval", "size": n}},
            "models": {"M": {
                "operators": {
                    "two": {"params": ["a"], "body": {"op": "makearray", "args": [],
                        "regions": [[[1, 1]], [[2, 2]]],
                        "values": ["a", op("*", vec![json!(2.0), json!("a")])]}}
                },
                "variables": {
                    "u": {"type": "unknown", "shape": ["nodes"], "default": 1.0},
                    "r": {"type": "unknown", "shape": ["steps"]}
                },
                "equations": [
                    {"lhs": "r", "rhs": faq(&["j"], json!({"j": [1, n]}), op("ifelse", vec![
                        op("<=", vec![json!("j"), json!(1)]),
                        u1(),
                        op("+", vec![
                            op("*", vec![json!(0.5),
                                idx(json!("r"), &[op("-", vec![json!("j"), json!(1)])])]),
                            idx(apply("two", json!({"a": a})), &[json!(2)])])]))},
                    {"lhs": faq(&["i"], json!({"i": [1, 3]}),
                                json!({"op": "D", "args": [idx(json!("u"), &[json!("i")])], "wrt": "t"})),
                     "rhs": faq(&["i"], json!({"i": [1, 3]}), op("*", vec![
                        json!(-0.01), idx(json!("r"), &[json!(n)]), idx(json!("u"), &[json!("i")])]))}
                ]
            }}
        });
        match native_refusal(&d) {
            Some(e) => assert!(!whole, "{what}: native refuses: {e}"),
            None => {
                assert!(whole, "{what}: native builds");
                assert_matches_the_interpreter(&d, what);
            }
        }
    }
}

/// A reference to a makearray read in a box of the makearray's own rank that
/// is not its bounding box from 1: `index(flux_bc(…), k)` and
/// `pick(tab = flux_bc(…), j = k)` over the interior `k ∈ [2, n - 1]`, and a
/// makearray whose bounding box starts at 2 (`interior_only`) read over
/// `[1, n]` and over `[1, n - 2]`. The reference reads nothing of the box, so
/// it is the same array at every cell: lowered once, whole, and read at the
/// subscripts, as the interpreter's call evaluates it. Placed at the box's
/// coordinates instead, the interior box's array does not start at 1 (which
/// a called function does not take), and the shifted bounding box would be
/// read at its own coordinates rather than at its positions.
#[test]
fn a_reference_in_a_box_of_its_rank_that_is_not_its_bounding_box() {
    let n = 5i64;
    let flux = || {
        apply(
            "flux_bc",
            json!({"u": "q", "gb": "a", "gt": op("*", vec![json!(2.0), json!("a")])}),
        )
    };
    let mut d = doc(n);
    let m = &mut d["models"]["Pbl"];
    m["operators"]["interior_only"] = json!({"params": ["u"], "body": {
        "op": "makearray", "args": [],
        "regions": [[[2, n - 1]], [[n, n]]],
        "values": [apply("interior", json!({"u": "u"})), op("*", vec![json!(3.0), idx(json!("u"), &[json!(n)])])]}});
    let over = |lo: i64, hi: i64, body: Value| faq(&["k"], json!({"k": [lo, hi]}), body);
    let at = |base: Value| idx(base, &[json!("k")]);
    for (name, lo, hi, body) in [
        ("Ia", 2, n - 1, at(flux())),
        (
            "Ib",
            2,
            n - 1,
            apply("pick", json!({"tab": flux(), "j": "k"})),
        ),
        (
            "Ic",
            1,
            n - 1,
            at(apply("interior_only", json!({"u": "q"}))),
        ),
        (
            "Id",
            1,
            n - 2,
            apply(
                "pick",
                json!({"tab": apply("interior_only", json!({"u": "q"})), "j": "k"}),
            ),
        ),
    ] {
        m["variables"][name] = json!({"type": "unknown"});
        m["equations"]
            .as_array_mut()
            .unwrap()
            .push(json!({"lhs": name, "rhs": over(lo, hi, body)}));
    }
    // The state derivative reads every new observed.
    let eqs = m["equations"].as_array_mut().unwrap();
    let last = eqs.len() - 5;
    let sum = &mut eqs[last]["rhs"]["expr"]["args"][1]["args"];
    for (name, at) in [("Ia", 2), ("Ib", n - 1), ("Ic", 1), ("Id", n - 2)] {
        sum.as_array_mut()
            .unwrap()
            .push(idx(json!(name), &[json!(at)]));
    }
    assert_matches_the_interpreter(&d, "interior boxes");
}

/// A per-parent sum over a ragged index set (a contraction over a tuple list)
/// whose body calls `pick(tab = flat(), j = member[i, j])`, where `flat` is a
/// reference to a rank-1 makearray. Inside the tuple list the binding `tab`
/// reads none of the list's columns, so it is one array for every tuple,
/// passed whole, as the interpreter's call evaluates it.
#[test]
fn a_reference_passed_inside_a_tuple_list() {
    let d = json!({
        "esm": "2.0.0",
        "metadata": {"name": "ReferenceToMakearrayRagged"},
        "index_sets": {
            "parents": {"kind": "interval", "size": 3},
            "slots": {"kind": "interval", "size": 3},
            "members": {"kind": "ragged", "of": ["parents"], "offsets": "count", "values": "member"}
        },
        "models": {"Col": {
            "operators": {
                "flat": {"params": ["s"], "body": {"op": "makearray", "args": [],
                    "regions": [[[1, 3]], [[4, 6]]],
                    "values": [
                        faq(&["k"], json!({"k": [1, 3]}), op("*", vec![json!(10.0), json!("k"), json!("s")])),
                        faq(&["k"], json!({"k": [4, 6]}), op("+", vec![json!("k"), json!("s")]))]}},
                "pick": {"params": ["tab", "j"], "body": idx(json!("tab"), &[json!("j")])}
            },
            "variables": {
                "s": {"type": "parameter", "default": 0.5},
                "count": {"type": "unknown", "shape": ["parents"]},
                "member": {"type": "unknown", "shape": ["parents", "slots"]},
                "u": {"type": "unknown", "shape": ["parents"], "default": 1.0}
            },
            "equations": [
                {"lhs": "count", "rhs": {"op": "const", "args": [], "value": [1, 2, 3]}},
                {"lhs": "member", "rhs": {"op": "const", "args": [],
                    "value": [[1, 0, 0], [2, 3, 0], [4, 5, 6]]}},
                {"lhs": faq(&["i"], json!({"i": {"from": "parents"}}),
                            json!({"op": "D", "args": [idx(json!("u"), &[json!("i")])], "wrt": "t"})),
                 "rhs": op("-", vec![json!({"op": "faq", "args": [], "semiring": "sum_product",
                    "output_idx": ["i"],
                    "ranges": {"i": {"from": "parents"}, "j": {"from": "members", "of": ["i"]}},
                    "expr": op("*", vec![
                        apply("pick", json!({"tab": apply("flat", json!({"s": "s"})),
                            "j": idx(json!("member"), &[json!("i"), json!("j")])})),
                        idx(json!("u"), &[json!("i")])])})])}
            ]
        }}
    });
    assert_matches_the_interpreter(&d, "ragged");
}
