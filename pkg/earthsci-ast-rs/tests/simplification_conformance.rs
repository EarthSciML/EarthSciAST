//! Simplification golden conformance (tests/conformance/simplification).
//!
//! The adapter contract from the corpus README, against the Rust
//! `simplify_expressions`: for each manifest fixture, the rewritten input
//! equals the golden by value and the count equals `fired`; simplifying the
//! golden again changes nothing; the input is not mutated. A fixture with
//! `"fires": false` comes back unchanged. Each fixture also builds with the
//! pass on (its default) and off, and the build reports it. Every rewrite is
//! exact: the rewritten expression evaluates to the bits of the original at
//! signed zeros, infinities, NaN and subnormal inputs (a NaN may differ in
//! sign and payload).

use std::collections::HashMap;

use serde_json::{Value, json};

use earthsci_ast::{Expr, evaluate, simplify_expressions};

use crate::common;

/// Equality on parsed JSON with numbers compared by value (`1 == 1.0`).
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(v, w)| same(v, w))
        }
        (x, y) => x == y,
    }
}

fn fixtures(include_json_only: bool) -> (std::path::PathBuf, Vec<Value>) {
    let dir = common::category_dir("simplification");
    let manifest = common::read_json(dir.join("manifest.json"));
    assert_eq!(manifest["category"], "simplification");
    let mut fixtures = manifest["fixtures"].as_array().unwrap().clone();
    if include_json_only {
        fixtures.extend_from_slice(manifest["json_only_fixtures"].as_array().unwrap());
    }
    assert!(!fixtures.is_empty(), "manifest has no fixtures");
    (dir, fixtures)
}

#[test]
fn simplification_goldens_match_and_rewrite_is_idempotent_and_pure() {
    let (dir, fixtures) = fixtures(true);
    for fx in &fixtures {
        let id = fx["id"].as_str().unwrap();
        let input = common::read_json(dir.join("../..").join(fx["input"].as_str().unwrap()));
        let snapshot = input.clone();
        let (out, fired) = simplify_expressions(&input);
        assert_eq!(
            input, snapshot,
            "{id}: simplify_expressions mutated its input"
        );
        if fx.get("fires").and_then(Value::as_bool) == Some(false) {
            assert_eq!(fired, 0, "{id}");
            assert!(
                same(&out, &input),
                "{id}: a document with nothing to rewrite changed"
            );
            continue;
        }
        let golden = common::read_json(dir.join("../..").join(fx["golden"].as_str().unwrap()));
        assert_eq!(
            fired as u64,
            fx["fired"].as_u64().unwrap(),
            "{id}: rule applications"
        );
        assert!(
            same(&out, &golden),
            "{id}: rewritten document differs from the golden:\n{}",
            serde_json::to_string_pretty(&out).unwrap()
        );
        let (again, refired) = simplify_expressions(&golden);
        assert_eq!(
            refired, 0,
            "{id}: the golden still has something to rewrite"
        );
        assert!(
            same(&again, &golden),
            "{id}: simplifying the golden changed it"
        );
    }
}

const SPECIAL: [f64; 14] = [
    0.0,
    -0.0,
    1.0,
    -1.0,
    2.5,
    -3.0,
    0.1,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::NAN,
    5e-324,
    -5e-324,
    1e308,
    -1e308,
];

/// The pass's promise: the same bits, except a NaN's sign and payload.
fn same_bits(x: f64, y: f64) -> bool {
    if x.is_nan() || y.is_nan() {
        x.is_nan() && y.is_nan()
    } else {
        x.to_bits() == y.to_bits()
    }
}

fn evaluable(e: &Value) -> bool {
    match e {
        Value::Object(m) => {
            !matches!(
                m.get("op").and_then(Value::as_str),
                Some("faq" | "index" | "apply_operator" | "true" | "false")
            ) && m
                .get("args")
                .and_then(Value::as_array)
                .is_none_or(|a| a.iter().all(evaluable))
        }
        _ => true,
    }
}

fn assert_exact(expr: &Value, values: &[f64]) {
    let (simplified, _) = simplify_expressions(expr);
    let original: Expr = serde_json::from_value(expr.clone()).unwrap();
    let rewritten: Expr = serde_json::from_value(simplified.clone()).unwrap();
    for &a in values {
        for &b in values {
            for &c in values {
                let bindings: HashMap<String, f64> =
                    [("a".into(), a), ("b".into(), b), ("c".into(), c)].into();
                let want = evaluate(&original, &bindings).unwrap();
                let got = evaluate(&rewritten, &bindings).unwrap();
                assert!(
                    same_bits(want, got),
                    "{expr} -> {simplified} at a={a:e} b={b:e} c={c:e}: {want:e} vs {got:e}"
                );
            }
        }
    }
}

#[test]
fn fixture_rewrites_are_exact() {
    let (dir, _) = fixtures(false);
    let doc = common::read_json(dir.join("fixtures/forms.esm"));
    let mut checked = 0;
    for eq in doc["models"]["M"]["equations"].as_array().unwrap() {
        if evaluable(&eq["rhs"]) {
            assert_exact(&eq["rhs"], &SPECIAL);
            checked += 1;
        }
    }
    assert!(checked > 30, "{checked}");
}

/// A small deterministic generator (xorshift).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn random_expr(rng: &mut Rng, depth: usize) -> Value {
    let leaves = [
        json!("a"),
        json!("b"),
        json!("c"),
        json!(0),
        json!(-0.0),
        json!(1),
        json!(-1),
        json!(2),
        json!(0.5),
        json!(3.0),
    ];
    if depth == 0 || rng.below(4) == 0 {
        return leaves[rng.below(leaves.len())].clone();
    }
    let sub = |rng: &mut Rng| random_expr(rng, depth - 1);
    let cmp_ops = ["==", "!=", "<", "<=", ">", ">="];
    match rng.below(11) {
        0 | 1 => json!({"op": "-", "args": [sub(rng)]}),
        k @ (2..=6) => {
            let op = ["+", "-", "*", "*", "+"][k - 2];
            let n = if op == "-" {
                2 + rng.below(3)
            } else {
                1 + rng.below(4)
            };
            json!({"op": op, "args": (0..n).map(|_| sub(rng)).collect::<Vec<_>>()})
        }
        7 => json!({"op": "/", "args": [sub(rng), sub(rng)]}),
        8 => json!({"op": "abs", "args": [sub(rng)]}),
        k => {
            let cmp = json!({"op": cmp_ops[rng.below(6)], "args": [sub(rng), sub(rng)]});
            let cond = if k == 9 {
                json!({"op": "not", "args": [cmp]})
            } else {
                cmp
            };
            json!({"op": "ifelse", "args": [cond, sub(rng), sub(rng)]})
        }
    }
}

#[test]
fn random_rewrites_are_exact() {
    let mut rng = Rng(0x2026_1222_9e37_79b9);
    let values = [
        0.0,
        -0.0,
        1.0,
        -2.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        5e-324,
    ];
    let mut fired = 0;
    for _ in 0..400 {
        let expr = random_expr(&mut rng, 4);
        fired += simplify_expressions(&expr).1;
        assert_exact(&expr, &values);
    }
    assert!(fired > 400, "{fired}");
}

#[test]
fn the_value_path_keeps_a_shaped_branch() {
    let expr = json!({"op": "ifelse", "args": [1, "a", "field"]});
    assert_eq!(simplify_expressions(&expr), (expr.clone(), 0));
    let inside = json!({"op": "faq", "args": [], "expr": expr, "output_idx": [],
                        "ranges": {"i": [1, 1]}});
    assert_eq!(simplify_expressions(&inside).0["expr"], json!("a"));
}

#[cfg(all(feature = "solve", not(target_arch = "wasm32")))]
#[test]
fn simplification_is_reported_by_every_build() {
    use earthsci_ast::{PassSwitches, ProblemOptions, esm_problem};
    let (dir, fixtures) = fixtures(false);
    for fx in &fixtures {
        let id = fx["id"].as_str().unwrap();
        let path = dir.join("../..").join(fx["input"].as_str().unwrap());
        let fires = fx.get("fires").and_then(Value::as_bool) != Some(false);
        for on in [true, false] {
            let passes = PassSwitches::new().with("simplification", on).unwrap();
            let opts = ProblemOptions {
                passes,
                ..Default::default()
            };
            let prob = esm_problem(path.as_path(), (0.0, 1.0), opts)
                .unwrap_or_else(|e| panic!("{id}: {e}"));
            let names: Vec<_> = prob
                .compiler_report()
                .passes()
                .iter()
                .map(|r| r.name)
                .collect();
            let at = |n: &str| names.iter().position(|x| *x == n).unwrap();
            assert!(at("power_lowering") < at("simplification"), "{id}");
            let record = prob
                .compiler_report()
                .pass("simplification")
                .expect("reported");
            assert_eq!(record.ran, on, "{id}");
            assert_eq!(
                record.fired > 0,
                on && fires,
                "{id}: fired {}",
                record.fired
            );
            // A system handed in already flattened is rewritten too.
            let flat = earthsci_ast::flatten(&earthsci_ast::load_path(&path).unwrap()).unwrap();
            let before = format!("{flat:?}");
            let opts = ProblemOptions {
                passes,
                ..Default::default()
            };
            let from_flat =
                esm_problem(&flat, (0.0, 1.0), opts).unwrap_or_else(|e| panic!("{id}: {e}"));
            let flat_record = from_flat
                .compiler_report()
                .pass("simplification")
                .expect("reported");
            assert_eq!(flat_record.ran, on, "{id}");
            assert_eq!(flat_record.fired > 0, on && fires, "{id}");
            assert_eq!(
                format!("{flat:?}"),
                before,
                "{id}: the caller's system changed"
            );
        }
    }
}

#[cfg(all(feature = "solve", not(target_arch = "wasm32")))]
#[test]
fn a_build_agrees_bit_for_bit_with_the_pass_off() {
    use earthsci_ast::{Compiler, PassSwitches, ProblemOptions, esm_problem, rhs_program};
    let neg = |x: Value| json!({"op": "-", "args": [x]});
    let rhs = json!({"op": "+", "args": [
        {"op": "*", "args": [neg(json!("x")), neg(json!("k"))]},
        neg(neg(json!({"op": "/", "args": ["x", 1]}))),
        neg(json!("x")),
        {"op": "ifelse", "args": [{"op": "==", "args": [neg(json!("x")), 0]},
                                  neg(json!("k")), neg(json!("x"))]}
    ]});
    let doc = json!({
        "esm": "2.6.0",
        "metadata": {"name": "Simplified"},
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown", "units": "1", "default": 1.0},
                "k": {"type": "parameter", "units": "1", "default": 2.0}
            },
            "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": rhs}]
        }}
    });
    for compiler in [Compiler::Native, Compiler::Interpreter] {
        let eval = |on: bool| {
            let prob = esm_problem(
                &doc,
                (0.0, 1.0),
                ProblemOptions {
                    compiler: Some(compiler),
                    passes: PassSwitches::new().with("simplification", on).unwrap(),
                    ..Default::default()
                },
            )
            .unwrap();
            let fired = prob.compiler_report().pass("simplification").unwrap().fired;
            let prog = rhs_program(&prob).unwrap();
            let p = prog.parameter_vector(&Default::default()).unwrap();
            let forcing = prog.default_forcing();
            let out: Vec<f64> = SPECIAL
                .iter()
                .map(|&x| {
                    let mut du = vec![f64::NAN; 1];
                    prog.eval_into(
                        &[x],
                        &[],
                        &p,
                        0.0,
                        &forcing,
                        &mut du,
                        &mut prog.new_workspace(),
                    )
                    .unwrap();
                    du[0]
                })
                .collect();
            (fired, out)
        };
        let (fired, on) = eval(true);
        let (_, off) = eval(false);
        assert!(fired >= 4, "{fired}");
        for ((x, a), b) in SPECIAL.iter().zip(&on).zip(&off) {
            assert!(
                same_bits(*a, *b),
                "{compiler:?} at x = {x:e}: {a:e} vs {b:e}"
            );
        }
    }
}

#[cfg(all(feature = "solve", not(target_arch = "wasm32")))]
#[test]
fn scalar_faq_keeps_precision_and_signed_zero() {
    use earthsci_ast::{Compiler, PassSwitches, ProblemOptions, esm_problem, rhs_program};
    let conditional = json!({"op": "ifelse", "args": [
        {"op": "==", "args": [16_777_216, 16_777_217]}, 1, 2
    ]});
    let sign = json!({"op": "ifelse", "args": [
        {"op": "<", "args": [
            {"op": "/", "args": [1, {"op": "ifelse", "args": [
                {"op": ">", "args": ["t", 0]},
                {"op": "sin", "args": [0.0]},
                {"op": "sin", "args": [-0.0]}
            ]}]}, 0
        ]}, 3, 4
    ]});
    for (expr, precision, expected) in [
        (conditional.clone(), "Float32", 1.0),
        (conditional, "Float64", 2.0),
        (sign, "Float64", 3.0),
    ] {
        let doc = json!({
            "esm": "2.6.0",
            "metadata": {"name": "ScalarFaqSimplification"},
            "domain": {"element_type": precision},
            "models": {"M": {
                "variables": {"x": {"type": "unknown", "units": "1", "default": 1.0}},
                "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": {
                    "op": "faq", "args": [], "expr": expr, "output_idx": [], "ranges": {"i": [1, 1]}
                }}]
            }}
        });
        for on in [false, true] {
            let prob = esm_problem(
                &doc,
                (0.0, 1.0),
                ProblemOptions {
                    compiler: Some(Compiler::Interpreter),
                    passes: PassSwitches::new().with("simplification", on).unwrap(),
                    ..Default::default()
                },
            )
            .unwrap();
            let prog = rhs_program(&prob).unwrap();
            let mut du = [f64::NAN];
            prog.eval_into(
                &[1.0],
                &[],
                &prog.parameter_vector(&Default::default()).unwrap(),
                0.0,
                &prog.default_forcing(),
                &mut du,
                &mut prog.new_workspace(),
            )
            .unwrap();
            assert_eq!(du, [expected], "{precision}, simplification={on}");
        }
    }
}

#[cfg(all(feature = "solve", not(target_arch = "wasm32")))]
#[test]
fn build_passes_inspect_shared_operands_once() {
    use earthsci_ast::{Compiler, ProblemOptions, esm_problem, initial_state};
    let mut power = json!("p");
    for _ in 0..40 {
        power = json!({"op": "^", "args": [power, 2]});
    }
    // Power lowering gives each product two references to the same child.
    // Compare equal scalar branches in a shape-sensitive region value.
    // The two bases are written differently and simplify to the same tree.
    let mut left = json!({"op": "sin", "args": [1]});
    let mut right = json!({"op": "sin", "args": [{"op": "+", "args": [1]}]});
    for _ in 0..40 {
        left = json!({"op": "^", "args": [left, 2]});
        right = json!({"op": "^", "args": [right, 2]});
    }
    let read = json!({"op": "index", "args": [
        {"op": "makearray", "args": [], "regions": [[[1, 1]]], "values": [
            {"op": "ifelse", "args": [{"op": "sin", "args": [1]}, left, right]}
        ]},
        1
    ]});
    // Exercise rule 9's discarded branch and rule 11's discarded predicate.
    for expr in [
        json!({"op": "ifelse", "args": [1, 7, power]}),
        json!({"op": "ifelse", "args": [power, 7, 7]}),
        json!({"op": "ifelse", "args": [1, 7, read]}),
    ] {
        let doc = json!({
            "esm": "2.6.0",
            "metadata": {"name": "SharedFaqSimplification"},
            "models": {"M": {
                "variables": {
                    "x": {"type": "unknown", "units": "1", "default": 1},
                    "p": {"type": "parameter", "units": "1", "default": 1}
                },
                "equations": [
                    {"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": 0},
                    {"lhs": {"op": "ic", "args": ["x"]}, "rhs": {
                        "op": "faq", "args": [], "expr": expr, "output_idx": [], "ranges": {"i": [1, 1]}
                    }}
                ]
            }}
        });
        let prob = esm_problem(
            &doc,
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(Compiler::Interpreter),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(prob.compiler_report().pass("simplification").unwrap().fired > 0);
        assert_eq!(initial_state(&prob).unwrap(), [7.0]);
    }
}

/// A per-cell `makearray` read through `index(makearray(…), ifelse(true, i,
/// 1))` in a `faq` over `k, i`: the subscript's condition and branches are a
/// loop symbol and literals, so the pass decides it (`i`) even though the
/// subscript is not a scalar FAQ position, and the native tape lowers the read
/// as an affine one.
#[cfg(all(feature = "solve", not(target_arch = "wasm32")))]
#[test]
fn a_scalar_subscript_conditional_is_decided_for_the_native_tape() {
    use earthsci_ast::{Compiler, PassSwitches, ProblemOptions, esm_problem, rhs_program};
    let cell = |c: i64| json!({"op": "index", "args": ["u", "k", c]});
    let read = |subscript: Value| {
        json!({"op": "index", "args": [
            {"op": "makearray", "args": [], "regions": [[[1, 1]], [[2, 2]]],
             "values": [cell(1), cell(2)]},
            subscript
        ]})
    };
    let faq = |expr: Value| {
        json!({"op": "faq", "args": [], "output_idx": ["k", "i"],
        "ranges": {"k": {"from": "lev"}, "i": {"from": "comp"}}, "expr": expr})
    };
    let doc = json!({
        "esm": "2.6.0",
        "metadata": {"name": "ScalarSubscript"},
        "index_sets": {"lev": {"kind": "interval", "size": 3},
                       "comp": {"kind": "interval", "size": 2}},
        "models": {"P": {
            "variables": {"u": {"type": "unknown", "shape": ["lev", "comp"], "default": 1.0}},
            "equations": [{
                "lhs": faq(json!({"op": "D", "args": [{"op": "index", "args": ["u", "k", "i"]}], "wrt": "t"})),
                "rhs": faq(json!({"op": "*", "args": [-0.5, read(json!(
                    {"op": "ifelse", "args": [{"op": "true", "args": []}, "i", 1]}
                ))]}))
            }]
        }}
    });
    let prob = esm_problem(
        &doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            passes: PassSwitches::new().with("simplification", true).unwrap(),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(prob.compiler_report().pass("simplification").unwrap().fired > 0);
    let prog = rhs_program(&prob).expect("the native tape lowers the read");
    let u: Vec<f64> = (0..prog.n_states()).map(|i| 1.0 + i as f64).collect();
    let mut du = vec![f64::NAN; u.len()];
    prog.eval_into(
        &u,
        &[],
        &prog.parameter_vector(&Default::default()).unwrap(),
        0.0,
        &prog.default_forcing(),
        &mut du,
        &mut prog.new_workspace(),
    )
    .unwrap();
    let expected: Vec<f64> = u.iter().map(|x| -0.5 * x).collect();
    assert_eq!(du, expected);
}
