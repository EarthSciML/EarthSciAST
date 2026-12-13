//! `esm test --backend integrator`: a document's inline tests planned and run
//! by EarthSciIntegrator, each test's overrides given to the run rather than
//! written into the document.
//!
//! Every document is written at run time, in the esm format this workspace
//! writes. The models have closed forms, so a value the integrator gets wrong
//! is a FAIL rather than a number nobody checks.

#![cfg(feature = "integrator")]

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

/// `x' = -k x`, `y' = x` with `y` given no `default` (each test gives it),
/// and the observed `w = 2 x`. Two tests over the same interval with other
/// `k` share one plan; the third test runs over another interval.
fn decay() -> Value {
    let x = |k: f64, t: f64| (-k * t).exp();
    let y = |k: f64, y0: f64, t: f64| y0 + (1.0 - (-k * t).exp()) / k;
    let test = |id: &str, k: f64, y0: f64, end: f64| {
        let mut assertions = Vec::new();
        for t in [end / 2.0, end] {
            assertions.push(json!({"variable": "x", "time": t, "expected": x(k, t)}));
            assertions.push(json!({"variable": "y", "time": t, "expected": y(k, y0, t)}));
            assertions.push(json!({"variable": "w", "time": t, "expected": 2.0 * x(k, t)}));
        }
        json!({
            "id": id,
            "initial_conditions": {"y": y0},
            "parameter_overrides": {"k": k},
            "time_span": {"start": 0.0, "end": end},
            "assertions": assertions,
        })
    };
    json!({
        "esm": earthsci_ast::SCHEMA_VERSION,
        "metadata": {"name": "integrator_decay"},
        "models": {"D": {
            "variables": {
                "x": {"type": "unknown", "units": "1", "default": 1.0},
                "y": {"type": "unknown", "units": "1"},
                "w": {"type": "unknown", "units": "1"},
                "k": {"type": "parameter", "units": "1", "default": 2.0},
            },
            "equations": [
                {"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                 "rhs": {"op": "*", "args": [-1, "k", "x"]}},
                {"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": "x"},
                {"lhs": "w", "rhs": {"op": "*", "args": [2, "x"]}},
            ],
            "tolerance": {"rel": 1e-6},
            "tests": [
                test("slow", 0.5, 3.0, 1.0),
                test("fast", 3.0, -1.0, 1.0),
                test("long", 1.0, 0.0, 2.0),
            ],
        }},
    })
}

fn write(dir: &Path, name: &str, doc: &Value) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, serde_json::to_string_pretty(doc).unwrap()).unwrap();
    path
}

/// `esm test <args>` with `--verbose`: whether it exited 0, and its stdout
/// and stderr together.
fn esm_test(args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_esm"))
        .arg("test")
        .args(args)
        .arg("--verbose")
        .output()
        .expect("run esm");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

/// The `pass | fail | err` triple from the summary's `TOTAL` row.
fn total(text: &str) -> (usize, usize, usize) {
    let line = text
        .lines()
        .find(|l| l.trim_start().starts_with("TOTAL"))
        .unwrap_or_else(|| panic!("no TOTAL row in:\n{text}"));
    let n: Vec<usize> = line
        .split_whitespace()
        .skip(1)
        .map(|t| t.parse().unwrap())
        .collect();
    (n[0], n[1], n[2])
}

#[test]
fn overrides_reach_the_run_and_an_unset_state_takes_the_tests_value() {
    let dir = tempfile::tempdir().unwrap();
    let doc = write(dir.path(), "decay.esm", &decay());
    let (ok, text) = esm_test(&[doc.to_str().unwrap(), "--backend", "integrator"]);
    assert!(ok, "{text}");
    assert_eq!(total(&text), (18, 0, 0), "{text}");
    // Nothing is left beside the document.
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert_eq!(left.len(), 1, "{left:?}");
}

/// The default backend still runs the same document, and its tests agree.
#[cfg(feature = "diffsol")]
#[test]
fn diffsol_stays_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let doc = write(dir.path(), "decay.esm", &decay());
    let (ok, text) = esm_test(&[doc.to_str().unwrap()]);
    assert!(ok, "{text}");
    assert_eq!(total(&text), (18, 0, 0), "{text}");
}

#[test]
fn a_diffsol_method_is_refused_with_the_integrator() {
    let dir = tempfile::tempdir().unwrap();
    let doc = write(dir.path(), "decay.esm", &decay());
    let (ok, text) = esm_test(&[
        doc.to_str().unwrap(),
        "--backend",
        "integrator",
        "--solver",
        "erk",
    ]);
    assert!(!ok);
    assert!(text.contains("--solver picks diffsol's method"), "{text}");
}

/// A document that names its own run configuration is planned with it: its
/// fixed macro step of 0.3 does not land on the assertion time 0.5 inside the
/// span, so the step is shortened to land there, and the test's interval
/// replaces the configuration's.
#[test]
fn the_documents_own_run_configuration_is_planned() {
    let dir = tempfile::tempdir().unwrap();
    let mut doc = decay();
    doc["solver"] = json!({"external": "decay.run.json"});
    let tests = doc["models"]["D"]["tests"].as_array_mut().unwrap();
    tests.truncate(2);
    write(dir.path(), "decay.esm", &doc);
    let rc = json!({
        "esm_integrator": "0.1.0",
        "model": "decay.esm",
        "time": {"start": 0, "end": 7},
        "step": {"dt": 0.3},
        "operators": {"all": {"select": {"locality": ["pointwise"]}}},
        "schedule": {"leaf": "all", "alg": "auto",
                     "control": {"reltol": 1e-10, "abstol": 1e-12}},
    });
    write(dir.path(), "decay.run.json", &rc);
    let path = dir.path().join("decay.esm");
    let (ok, text) = esm_test(&[path.to_str().unwrap(), "--backend", "integrator"]);
    assert!(ok, "{text}");
    assert_eq!(total(&text), (12, 0, 0), "{text}");

    // A run configuration the document names but that is not there is the
    // test's error, naming the file.
    std::fs::remove_file(dir.path().join("decay.run.json")).unwrap();
    let (ok, text) = esm_test(&[path.to_str().unwrap(), "--backend", "integrator"]);
    assert!(!ok);
    assert!(text.contains("decay.run.json"), "{text}");
}

/// A parameter a join's key column reads is baked into the integrator's
/// documents, so an override of it cannot reach the run: the test is an
/// error naming the parameter, never a run with the override dropped.
#[test]
fn an_override_of_a_baked_parameter_is_refused() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tests/conformance/native_model_shapes/fixtures/join_on_parameter_key_dynamic.esm"
    );
    let (ok, text) = esm_test(&[fixture, "--backend", "integrator"]);
    assert!(!ok);
    let (pass, fail, err) = total(&text);
    assert_eq!((pass, fail), (6, 0), "{text}");
    assert!(err > 0, "{text}");
    assert!(text.contains("run_year"), "{text}");
}
