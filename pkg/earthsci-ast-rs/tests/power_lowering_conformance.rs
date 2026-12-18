//! Power-lowering golden conformance (tests/conformance/power_lowering).
//!
//! The adapter contract from the corpus README, against the Rust
//! `lower_powers`: for each manifest fixture, the rewritten input equals the
//! golden by value and the count equals `fired`; lowering the golden again
//! changes nothing; the input is not mutated. A fixture with `"fires": false`
//! comes back unchanged. Each fixture also builds with the pass on (its
//! default) and off, and the build reports it.

use serde_json::Value;

use earthsci_ast::lower_powers;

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

#[test]
fn power_lowering_goldens_match_and_rewrite_is_idempotent_and_pure() {
    let dir = common::category_dir("power_lowering");
    let manifest = common::read_json(dir.join("manifest.json"));
    let fixtures = manifest["fixtures"]
        .as_array()
        .expect("manifest lists fixtures");
    assert!(!fixtures.is_empty(), "manifest has no fixtures");
    for fx in fixtures {
        let id = fx["id"].as_str().unwrap();
        let input = common::read_json(dir.join("../..").join(fx["input"].as_str().unwrap()));
        let snapshot = input.clone();
        let (out, fired) = lower_powers(&input);
        assert_eq!(input, snapshot, "{id}: lower_powers mutated its input");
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
            "{id}: powers rewritten"
        );
        assert!(
            same(&out, &golden),
            "{id}: rewritten document differs from the golden"
        );
        let (again, refired) = lower_powers(&golden);
        assert_eq!(refired, 0, "{id}: the golden still has a power to rewrite");
        assert!(
            same(&again, &golden),
            "{id}: lowering the golden changed it"
        );
    }
}

fn power_document(rhs: Value) -> Value {
    serde_json::json!({
        "esm": "2.6.0",
        "metadata": {"name": "Powers"},
        "models": {"M": {
            "variables": {"x": {"type": "unknown", "units": "1", "default": 1.0}},
            "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": rhs}]
        }}
    })
}

#[test]
fn a_tagged_power_base_round_trips() {
    use serde_json::json;
    let base = json!({"op": "+", "args": [{"op": "abs", "args": ["x"], "id": "base"}, 1]});
    let doc = power_document(json!({"op": "^", "args": [base, 2]}));
    assert!(earthsci_ast::validate_text(&doc.to_string(), None).is_valid);
    let (lowered, fired) = lower_powers(&doc);
    assert_eq!(fired, 0);
    assert_eq!(lowered, doc);
    assert!(earthsci_ast::validate_text(&lowered.to_string(), None).is_valid);
}

#[cfg(all(feature = "solve", not(target_arch = "wasm32")))]
#[test]
fn public_flatten_keeps_powers_during_a_build_callback() {
    use std::sync::{Arc, Mutex};

    use earthsci_ast::{Flow, ProblemOptions, esm_problem, flatten, load_string};
    use serde_json::json;

    let doc = power_document(json!({"op": "^", "args": ["x", 4]}));
    let file = load_string(&doc.to_string()).unwrap();
    let rhs = flatten(&file).unwrap().equations[0].rhs.clone();
    let seen = Arc::new(Mutex::new(None));
    let saved = Arc::clone(&seen);
    let prob = esm_problem(
        &doc,
        (0.0, 1.0),
        ProblemOptions {
            build_pipeline: true,
            progress: Some(Arc::new(move |_| {
                let mut saved = saved.lock().unwrap();
                if saved.is_none() {
                    *saved = Some(flatten(&file).unwrap().equations[0].rhs.clone());
                }
                Flow::Continue
            })),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(seen.lock().unwrap().as_ref(), Some(&rhs));
    assert_eq!(
        prob.compiler_report().pass("power_lowering").unwrap().fired,
        1
    );
}

#[cfg(all(feature = "solve", not(target_arch = "wasm32")))]
#[test]
fn stripped_initialization_keeps_authored_powers() {
    use earthsci_ast::{ProblemOptions, StripSet, esm_problem, stripped};
    use serde_json::json;

    let mut doc = power_document(json!({"op": "^", "args": ["x", 2]}));
    doc["models"]["M"]["variables"]["x"] = json!({"type": "unknown", "units": "1"});
    doc["models"]["M"]["guesses"] = json!({"x": 1.0});
    doc["models"]["M"]["equations"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "lhs": {"op": "^", "args": [{"op": "ic", "args": ["x"]}, 2]}, "rhs": 4
        }));
    let prob = esm_problem(
        &doc,
        (0.0, 1.0),
        ProblemOptions {
            strip: StripSet::INITIALIZATION,
            ..Default::default()
        },
    )
    .unwrap();
    let removed = &stripped(&prob).initialization().residuals;
    assert_eq!(removed.len(), 1);
    assert_eq!(
        serde_json::to_value(&removed[0].expr).unwrap(),
        json!({"op": "-", "args": [{"op": "^", "args": [{"op": "ic", "args": ["M.x"]}, 2]}, 4]})
    );
}

#[cfg(all(feature = "solve", not(target_arch = "wasm32")))]
#[test]
fn power_lowering_is_reported_by_every_build() {
    use earthsci_ast::{PassSwitches, ProblemOptions, esm_problem};
    let dir = common::category_dir("power_lowering");
    let manifest = common::read_json(dir.join("manifest.json"));
    for fx in manifest["fixtures"].as_array().unwrap() {
        let id = fx["id"].as_str().unwrap();
        let path = dir.join("../..").join(fx["input"].as_str().unwrap());
        let fires = fx.get("fires").and_then(Value::as_bool) != Some(false);
        for on in [true, false] {
            let passes = PassSwitches::new().with("power_lowering", on).unwrap();
            let opts = ProblemOptions {
                passes,
                ..Default::default()
            };
            let prob = esm_problem(path.as_path(), (0.0, 1.0), opts)
                .unwrap_or_else(|e| panic!("{id}: {e}"));
            let record = prob
                .compiler_report()
                .pass("power_lowering")
                .expect("reported");
            assert_eq!(record.ran, on, "{id}");
            // A system handed in already flattened is rewritten too, and the
            // caller's system is not changed.
            let flat = earthsci_ast::flatten(&earthsci_ast::load_path(&path).unwrap()).unwrap();
            let before = format!("{flat:?}");
            let opts = ProblemOptions {
                passes: PassSwitches::new().with("power_lowering", on).unwrap(),
                ..Default::default()
            };
            let from_flat =
                esm_problem(&flat, (0.0, 1.0), opts).unwrap_or_else(|e| panic!("{id}: {e}"));
            let flat_record = from_flat
                .compiler_report()
                .pass("power_lowering")
                .expect("reported");
            assert_eq!(
                flat_record.fired, record.fired,
                "{id}: from a flattened system"
            );
            assert_eq!(
                format!("{flat:?}"),
                before,
                "{id}: the caller's system changed"
            );
            assert_eq!(
                record.fired > 0,
                on && fires,
                "{id}: fired {}",
                record.fired
            );
        }
    }
}

/// The base of a rewritten power is repeated in the tree, and the tape computes
/// it once (esm-libraries-spec §2.5.14, "The base is repeated as written"): a
/// computed base `exp(x) + 1` raised to 3, 3.5 and -2 leaves one `exp` on the
/// tape with the pass on as with it off, both where the power is evaluated
/// unconditionally and where it sits in an `ifelse` branch.
#[cfg(all(feature = "solve", not(target_arch = "wasm32")))]
#[test]
fn the_tape_computes_a_repeated_base_once() {
    use earthsci_ast::load_string;
    use earthsci_ast::simulate_array::{ArrayCompiled, SolveRhs};
    use serde_json::json;
    let base = json!({"op": "+", "args": [{"op": "exp", "args": ["x"]}, 1]});
    for c in [json!(3), json!(3.5), json!(-2)] {
        let power = json!({"op": "^", "args": [base.clone(), c.clone()]});
        let guarded =
            json!({"op": "ifelse", "args": [{"op": ">", "args": ["x", 0]}, power.clone(), 0]});
        for rhs in [power, guarded] {
            let doc = json!({
                "esm": "2.6.0",
                "metadata": {"name": "RepeatedBase"},
                "models": {"M": {
                    "variables": {"x": {"type": "unknown", "units": "1", "default": 0.5}},
                    "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": rhs}]
                }}
            });
            let exps = |doc: &Value| {
                let file = load_string(&doc.to_string()).expect("loads");
                let compiled = ArrayCompiled::from_file(&file).expect("compiles");
                let listing = SolveRhs::oracle(std::rc::Rc::new(compiled), &Default::default())
                    .tape_listing();
                // The exponential's opcode, not `Export` or `Expm1`: "exp"
                // in either case, followed by no letter.
                let lower = listing.to_lowercase();
                let n = lower
                    .match_indices("exp")
                    .filter(|(i, _)| {
                        !lower[i + 3..].starts_with(|ch: char| ch.is_ascii_alphanumeric())
                    })
                    .count();
                (n, listing)
            };
            let (lowered, fired) = lower_powers(&doc);
            assert_eq!(fired, 1);
            let ((off, off_listing), (on, on_listing)) = (exps(&doc), exps(&lowered));
            assert!(off >= 1, "{c}: the tape has the exp\n{off_listing}");
            assert_eq!(
                on, off,
                "{c}: exp on the tape with the pass on vs off\n{on_listing}"
            );
        }
    }
}
