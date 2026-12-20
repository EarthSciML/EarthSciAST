//! `esm test --backend integrator`: a document's inline tests planned and run
//! by EarthSciIntegrator, each test's overrides given to the run rather than
//! written into the document, unless the document gives the parameter no
//! value.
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

/// `c[i]' = k r[i]` over three cells, where neither the array parameter `r`
/// nor the array state `c` has a `default`: each test gives them. The
/// planner cannot build the model without them, so each test is planned
/// from a copy of the document with its values written in. `same_r` gives
/// them as `first` does, with another `k`, which reaches the run as an
/// override.
fn unset_rates() -> Value {
    let c0 = [0.5, -1.0, 2.0];
    let test = |id: &str, r: [f64; 3], k: f64| {
        let mut assertions = Vec::new();
        for t in [0.5, 1.0] {
            for (i, ri) in r.iter().enumerate() {
                let expected = c0[i] + k * ri * t;
                assertions.push(
                    json!({"variable": format!("c[{}]", i + 1), "time": t, "expected": expected}),
                );
            }
        }
        json!({
            "id": id,
            "initial_conditions": {"c": c0},
            "parameter_overrides": {"r": r, "k": k},
            "time_span": {"start": 0.0, "end": 1.0},
            "assertions": assertions,
        })
    };
    let cell = |e: Value| json!({"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": [1, 3]}, "expr": e});
    json!({
        "esm": earthsci_ast::SCHEMA_VERSION,
        "metadata": {"name": "integrator_unset_rates"},
        "index_sets": {"x": {"kind": "interval", "size": 3}},
        "models": {"R": {
            "variables": {
                "c": {"type": "unknown", "units": "1", "shape": ["x"]},
                "r": {"type": "parameter", "units": "1/s", "shape": ["x"]},
                "k": {"type": "parameter", "units": "1", "default": 1.0},
            },
            "equations": [{
                "lhs": cell(json!({"op": "D", "args": [{"op": "index", "args": ["c", "i"]}], "wrt": "t"})),
                "rhs": cell(json!({"op": "*", "args": ["k", {"op": "index", "args": ["r", "i"]}]})),
            }],
            "tolerance": {"rel": 1e-8},
            "tests": [
                test("first", [1.0, 2.0, 3.0], 1.0),
                test("second", [4.0, -5.0, 6.0], 1.0),
                test("same_r", [1.0, 2.0, 3.0], 2.0),
            ],
        }},
    })
}

/// A shaped parameter and an array state the document gives no value and
/// the test does are written into a copy of the document the test is planned from, and every copy is
/// removed after the run. With the document's own run configuration, a copy
/// of that names the copy of the document.
#[test]
fn values_only_the_test_gives_are_written_into_a_copy_to_plan() {
    let dir = tempfile::tempdir().unwrap();
    let doc = write(dir.path(), "rates.esm", &unset_rates());
    let (ok, text) = esm_test(&[doc.to_str().unwrap(), "--backend", "integrator"]);
    assert!(ok, "{text}");
    assert_eq!(total(&text), (18, 0, 0), "{text}");
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert_eq!(left.len(), 1, "{left:?}");

    let mut own = unset_rates();
    own["solver"] = json!({"external": "rates.run.json"});
    let doc = write(dir.path(), "rates.esm", &own);
    let rc = json!({
        "esm_integrator": "0.1.0",
        "model": "rates.esm",
        "step": {"dt": 0.25},
        "operators": {"all": {"select": {"locality": ["pointwise"]}}},
        "schedule": {"leaf": "all", "alg": "auto",
                     "control": {"reltol": 1e-10, "abstol": 1e-12}},
    });
    write(dir.path(), "rates.run.json", &rc);
    let (ok, text) = esm_test(&[doc.to_str().unwrap(), "--backend", "integrator"]);
    assert!(ok, "{text}");
    assert_eq!(total(&text), (18, 0, 0), "{text}");
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert_eq!(left.len(), 2, "{left:?}");
}

#[test]
fn a_defaulted_array_override_reaches_its_named_slot() {
    let dir = tempfile::tempdir().unwrap();
    // c[i]' = r[i] + offset[i]. The test sets r while offset uses its default.
    let cell = |e: Value| json!({"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": [1, 2]}, "expr": e});
    let doc = json!({
        "esm": earthsci_ast::SCHEMA_VERSION,
        "metadata": {"name": "integrator_named_array_override"},
        "index_sets": {"x": {"kind": "interval", "size": 2}},
        "models": {"R": {
            "variables": {
                "c": {"type": "unknown", "units": "1", "shape": ["x"], "default": [0.5, -1.0]},
                "r": {"type": "parameter", "units": "1/s", "shape": ["x"], "default": [1.0, 2.0]},
                "offset": {"type": "parameter", "units": "1/s", "shape": ["x"], "default": [3.0, 5.0]},
            },
            "equations": [{
                "lhs": cell(json!({"op": "D", "args": [{"op": "index", "args": ["c", "i"]}], "wrt": "t"})),
                "rhs": cell(json!({"op": "+", "args": [
                    {"op": "index", "args": ["r", "i"]},
                    {"op": "index", "args": ["offset", "i"]},
                ]})),
            }],
            "tolerance": {"rel": 1e-8},
            "tests": [{
                "id": "override_r",
                "parameter_overrides": {"r": [4.0, -2.0]},
                "time_span": {"start": 0.0, "end": 1.0},
                "assertions": [
                    {"variable": "c[1]", "time": 1.0, "expected": 7.5},
                    {"variable": "c[2]", "time": 1.0, "expected": 2.0},
                ],
            }],
        }},
    });
    let path = write(dir.path(), "rates.esm", &doc);
    let (ok, text) = esm_test(&[path.to_str().unwrap(), "--backend", "integrator"]);
    assert!(ok, "{text}");
    assert_eq!(total(&text), (2, 0, 0), "{text}");
}

#[test]
fn named_array_overrides_do_not_change_the_default_run() {
    let mut doc = unset_rates();
    let model = &mut doc["models"]["R"];
    model["variables"]["c"]["default"] = json!([0.5, -1.0, 2.0]);
    model["variables"]["r"]["default"] = json!([1.0, 2.0, 3.0]);

    // The final case already expects the default rates with a scalar override.
    let last = &mut model["tests"][2];
    last["id"] = json!("default_rates");
    last["parameter_overrides"]
        .as_object_mut()
        .unwrap()
        .remove("r");

    let dir = tempfile::tempdir().unwrap();
    let doc = write(dir.path(), "named_rates.esm", &doc);
    let (ok, text) = esm_test(&[doc.to_str().unwrap(), "--backend", "integrator"]);
    assert!(ok, "{text}");
    assert_eq!(total(&text), (18, 0, 0), "{text}");
}

#[test]
fn a_parameter_map_allows_state_values_but_refuses_observeds() {
    let dir = tempfile::tempdir().unwrap();
    let model = json!({
        "esm": earthsci_ast::SCHEMA_VERSION,
        "metadata": {"name": "integrator_parameter_map"},
        "solver": {"external": "map.run.json"},
        "models": {"Box": {
            "variables": {
                "x": {"type": "unknown", "units": "1", "default": 1.0},
                "k": {"type": "parameter", "units": "1/s", "default": 1.0},
                "rate": {"type": "unknown", "units": "1/s"}
            },
            "equations": [
                {"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                 "rhs": {"op": "-", "args": ["rate"]}},
                {"lhs": "rate", "rhs": {"op": "*", "args": ["k", "x"]}}
            ],
            "tests": [{
                "id": "mapped_rate",
                "time_span": {"start": 0.0, "end": 0.5},
                "assertions": [
                    {"variable": "rate", "time": 0.25, "expected": 0.75}
                ]
            }, {
                "id": "direct_state",
                "time_span": {"start": 0.0, "end": 0.5},
                "assertions": [
                    {"variable": "x", "time": 0.25, "expected": 0.75}
                ]
            }]
        }}
    });
    let rc = json!({
        "esm_integrator": "0.1.0",
        "model": "map.esm",
        "operators": {
            "decay": {"select": {"components": "Box"}},
            "lag": {"map": {"Box.k": "Box.rate"}}
        },
        "step": {"dt": 0.25},
        "schedule": {"sequence": [
            {"leaf": "decay", "alg": "ForwardEuler", "dt": "step"},
            {"map": "lag"}
        ]}
    });
    let path = write(dir.path(), "map.esm", &model);
    write(dir.path(), "map.run.json", &rc);

    // After the first step x = 0.75 and the map sets k = 0.75, so
    // rate = 0.5625. An observed readout with stale k would falsely pass.
    let (ok, text) = esm_test(&[path.to_str().unwrap(), "--backend", "integrator"]);
    assert!(!ok, "{text}");
    assert_eq!(total(&text), (1, 0, 1), "{text}");
    assert!(
        text.contains("updates parameter") && text.contains("Box.k"),
        "{text}"
    );
}

#[test]
fn an_external_run_configuration_must_name_the_document_under_test() {
    let dir = tempfile::tempdir().unwrap();
    let mut doc = decay();
    doc["solver"] = json!({"external": "wrong.run.json"});
    let path = write(dir.path(), "decay.esm", &doc);
    let mut other = decay();
    other["models"]["D"]["equations"][0]["rhs"] = json!(0);
    write(dir.path(), "other.esm", &other);
    let rc = json!({
        "esm_integrator": "0.1.0",
        "model": "other.esm",
        "step": {"dt": 0.5},
        "schedule": "auto"
    });
    write(dir.path(), "wrong.run.json", &rc);

    let (ok, text) = esm_test(&[path.to_str().unwrap(), "--backend", "integrator"]);
    assert!(!ok, "{text}");
    assert_eq!(total(&text), (0, 0, 18), "{text}");
    assert!(
        text.contains("integrates") && text.contains("other.esm"),
        "{text}"
    );
}

#[test]
fn an_external_output_and_restart_do_not_change_the_test_samples() {
    let dir = tempfile::tempdir().unwrap();
    let mut doc = decay();
    doc["solver"] = json!({"external": "decay.run.json"});
    doc["models"]["D"]["tests"]
        .as_array_mut()
        .unwrap()
        .truncate(2);
    let path = write(dir.path(), "decay.esm", &doc);
    let rc = json!({
        "esm_integrator": "0.1.0",
        "model": "decay.esm",
        "step": {"dt": 0.5, "hit": ["output", "restart"]},
        "operators": {"all": {"select": {"locality": ["pointwise"]}}},
        "schedule": {"leaf": "all", "alg": "auto",
                     "control": {"reltol": 1e-10, "abstol": 1e-12}},
        "output": {"stream_only": true, "sinks": [
            {"path": "out.zarr", "variables": ["D.x"], "saveat": 0.5}
        ]},
        "restart": {"path": "checkpoints", "every": 0.5}
    });
    write(dir.path(), "decay.run.json", &rc);

    let (ok, text) = esm_test(&[path.to_str().unwrap(), "--backend", "integrator"]);
    assert!(ok, "{text}");
    assert_eq!(total(&text), (12, 0, 0), "{text}");
    assert!(!dir.path().join("out.zarr").exists());
    assert!(!dir.path().join("checkpoints").exists());
}

#[test]
fn an_initial_cell_override_wins_over_the_array_profile() {
    let dir = tempfile::tempdir().unwrap();
    let mut doc = unset_rates();
    let tests = doc["models"]["R"]["tests"].as_array_mut().unwrap();
    tests.truncate(1);
    let test = &mut tests[0];
    test["initial_conditions"]["c[2]"] = json!(12);
    test["assertions"] = json!([
        {"variable": "c[1]", "time": 0.0, "expected": 0.5},
        {"variable": "c[2]", "time": 0.0, "expected": 12.0},
        {"variable": "c[2]", "time": 0.5, "expected": 13.0}
    ]);
    let path = write(dir.path(), "rates.esm", &doc);

    let (ok, text) = esm_test(&[path.to_str().unwrap(), "--backend", "integrator"]);
    assert!(ok, "{text}");
    assert_eq!(total(&text), (3, 0, 0), "{text}");
}

#[test]
fn a_local_initial_condition_and_assertion_follow_the_merge_rename() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tests/conformance/merged_rename_reach/fixtures/inline_test_names_the_merged_away_state.esm"
    );
    let (ok, text) = esm_test(&[fixture, "--backend", "integrator"]);
    assert!(ok, "{text}");
    assert_eq!(total(&text), (1, 0, 0), "{text}");
}
