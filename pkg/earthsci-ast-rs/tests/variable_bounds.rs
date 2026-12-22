//! Variable bounds, `lb` / `ub` on a model variable (esm-spec §6.3.2):
//! round-trip, the four `validate` rules, the esm 2.1.0 and 2.7.0 version
//! gates, and
//! flattening's renaming of a reference bound (esm-libraries-spec §4.7.5).

use earthsci_ast::{
    EsmFile, StructuralError, VariableBound, flatten, load_path, load_string, to_json, validate,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

use crate::common;

fn tests_dir() -> PathBuf {
    common::repo_tests_dir()
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(tests_dir().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

fn errors_of(file: &EsmFile) -> Vec<StructuralError> {
    validate(file).structural_errors
}

/// The `lb` / `ub` of every variable of every model and subsystem, keyed by
/// the variable's JSON pointer.
fn bounds_in(doc: &Value) -> Vec<(String, Value)> {
    fn walk(component: &Value, pointer: &str, out: &mut Vec<(String, Value)>) {
        if let Some(vars) = component.get("variables").and_then(Value::as_object) {
            for (name, var) in vars {
                for key in ["lb", "ub"] {
                    if let Some(b) = var.get(key) {
                        out.push((format!("{pointer}/variables/{name}/{key}"), b.clone()));
                    }
                }
            }
        }
        if let Some(subs) = component.get("subsystems").and_then(Value::as_object) {
            for (name, sub) in subs {
                walk(sub, &format!("{pointer}/subsystems/{name}"), out);
            }
        }
    }
    let mut out = Vec::new();
    for (name, model) in doc["models"].as_object().unwrap() {
        walk(model, &format!("/models/{name}"), &mut out);
    }
    out
}

#[test]
fn valid_fixtures_round_trip_bounds_as_authored_and_validate() {
    for rel in [
        "valid/variable_bounds.esm",
        "valid/variable_bounds_shaped.esm",
        "valid/variable_bounds_coupled.esm",
        "version_compatibility/version_2_1_0_variable_bounds.esm",
    ] {
        let text = read(rel);
        let authored: Value = serde_json::from_str(&text).unwrap();
        let file = load_string(&text).unwrap_or_else(|e| panic!("{rel} must load: {e}"));
        let errs = errors_of(&file);
        assert!(errs.is_empty(), "{rel}: {errs:?}");
        let emitted: Value = serde_json::from_str(&to_json(&file).unwrap()).unwrap();
        let want = bounds_in(&authored);
        assert!(!want.is_empty(), "{rel} carries bounds");
        // Compared as serialized TEXT, so `0` must not come back as `0.0`.
        assert_eq!(
            format!("{:?}", bounds_in(&emitted)),
            format!("{want:?}"),
            "{rel}"
        );
    }
}

#[test]
fn a_number_bound_keeps_its_spelling_and_an_absent_bound_is_not_written() {
    let text = read("valid/variable_bounds.esm");
    let file = load_string(&text).unwrap();
    let emitted = to_json(&file).unwrap();
    assert!(emitted.contains("\"lb\": 0,") || emitted.contains("\"lb\":0,"));
    let doc: Value = serde_json::from_str(&emitted).unwrap();
    for (_, var) in doc["models"]["Salts"]["variables"].as_object().unwrap() {
        if let Some(lb) = var.get("lb") {
            assert!(!lb.is_null());
        }
        if let Some(ub) = var.get("ub") {
            assert!(!ub.is_null());
        }
    }
}

/// Every shared invalid fixture reports exactly the error pinned in
/// `tests/invalid/expected_errors.json`: code, pointer and details.
#[test]
fn shared_invalid_fixtures_match_expected_errors() {
    let expected: Value = serde_json::from_str(&read("invalid/expected_errors.json")).unwrap();
    for name in [
        "variable_bound_unresolved.esm",
        "variable_bound_shape_mismatch.esm",
        "variable_bound_shape_mismatch_axes.esm",
        "variable_bound_shape_mismatch_nested_reaction.esm",
        "variable_bound_circular_self.esm",
        "variable_bound_circular_observed.esm",
        "variable_bounds_inverted.esm",
    ] {
        let entry = &expected[name];
        let file = load_path(tests_dir().join("invalid").join(name))
            .unwrap_or_else(|e| panic!("{name} must load (schema_errors: []): {e}"));
        let got = errors_of(&file);
        let want = entry["structural_errors"].as_array().unwrap();
        assert_eq!(got.len(), want.len(), "{name}: {got:?}");
        for (g, w) in got.iter().zip(want) {
            assert_eq!(g.code.to_string(), w["code"].as_str().unwrap(), "{name}");
            assert_eq!(g.path, w["path"].as_str().unwrap(), "{name}");
            assert_eq!(g.details, w["details"], "{name}");
            assert_eq!(g.message, w["message"].as_str().unwrap(), "{name}");
        }
    }
}

#[test]
fn version_gate_rejects_bounds_below_2_1_0() {
    let err = load_path(tests_dir().join("invalid/variable_bounds_version_too_old.esm"))
        .expect_err("a 2.0.0 document with bounds is refused");
    let msg = err.to_string();
    assert!(msg.contains("[variable_bounds_version_too_old]"), "{msg}");
    assert!(msg.contains("/models/M/variables/x/lb"), "{msg}");
}

fn doc(esm: &str, models: Value) -> String {
    json!({"esm": esm, "metadata": {"name": "B"}, "models": models}).to_string()
}

fn decay(var: &str) -> Value {
    json!({"lhs": {"op": "D", "args": [var], "wrt": "t"}, "rhs": {"op": "-", "args": [var]}})
}

#[test]
fn version_gate_points_at_a_subsystem_and_spares_bound_free_documents() {
    let models = json!({"M": {
        "variables": {"x": {"type": "unknown", "default": 1.0}},
        "equations": [decay("x")],
        "subsystems": {"S": {
            "variables": {"y": {"type": "unknown", "default": 1.0, "ub": 2}},
            "equations": [decay("y")]
        }}
    }});
    let err = load_string(&doc("1.3.0", models.clone())).expect_err("1.3.0 refused");
    let msg = err.to_string();
    assert!(msg.contains("[variable_bounds_version_too_old]"), "{msg}");
    assert!(
        msg.contains("/models/M/subsystems/S/variables/y/ub"),
        "{msg}"
    );
    load_string(&doc("2.1.0", models)).expect("2.1.0 loads");

    let bare = json!({"M": {"variables": {"x": {"type": "unknown", "default": 1.0}},
        "equations": [decay("x")]}});
    load_string(&doc("2.0.0", bare)).expect("2.0.0 without bounds loads");
}

/// A 2.0.0 document may mount a 2.1.0 file that carries bounds: each file is
/// held to its own declared version (esm-spec §4.7).
#[test]
fn version_gate_reads_each_files_own_version() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("variable_bounds_mount");
    std::fs::create_dir_all(&dir).unwrap();
    let leaf = doc(
        "2.1.0",
        json!({"Leaf": {"variables": {"y": {"type": "unknown", "default": 1.0, "lb": 0}},
            "equations": [decay("y")]}}),
    );
    std::fs::write(dir.join("leaf.esm"), &leaf).unwrap();
    let root = doc(
        "2.0.0",
        json!({"M": {"variables": {"x": {"type": "unknown", "default": 1.0}},
            "equations": [decay("x")],
            "subsystems": {"L": {"ref": "./leaf.esm"}}}}),
    );
    std::fs::write(dir.join("root.esm"), &root).unwrap();
    let loaded =
        load_path(dir.join("root.esm")).expect("a 2.0.0 root mounts a 2.1.0 leaf with bounds");
    // The resolved document now holds the leaf's bounds, so emit raises its
    // declared version to 2.1.0 and the emitted bytes load again.
    let emitted = to_json(&loaded).unwrap();
    let reloaded = load_string(&emitted).expect("the emitted resolved document reloads");
    assert_eq!(reloaded.esm, "2.1.0");
    assert_eq!(loaded.esm, "2.0.0", "emit does not change the loaded file");

    let old_leaf = leaf.replace("\"2.1.0\"", "\"2.0.0\"");
    std::fs::write(dir.join("leaf.esm"), &old_leaf).unwrap();
    let root_new = root.replace("\"2.0.0\"", "\"2.1.0\"");
    std::fs::write(dir.join("root.esm"), &root_new).unwrap();
    let err = load_path(dir.join("root.esm")).expect_err("a 2.0.0 leaf with bounds is refused");
    assert!(
        err.to_string().contains("variable_bounds_version_too_old"),
        "{err}"
    );
}

/// A bound in the expression form arrives at esm 2.7.0 (esm-spec §6.3.2
/// "Version gate"): the shared fixture is refused at the expression's own
/// pointer, while numbers and single names still need only 2.1.0.
#[test]
fn version_gate_rejects_expression_bounds_below_2_7_0() {
    let err = load_path(tests_dir().join("invalid/variable_bound_expression_version_too_old.esm"))
        .expect_err("a 2.6.0 document with an expression bound is refused");
    let msg = err.to_string();
    assert!(msg.contains("[variable_bounds_version_too_old]"), "{msg}");
    assert!(msg.contains("/models/M/variables/x/ub"), "{msg}");
    assert!(msg.contains("2.7.0"), "{msg}");

    let escaped = doc(
        "2.6.0",
        json!({"M/~":{"subsystems":{"S/~":{"variables":{
            "NO/NO2":{"ub":{"op":"+","args":[1,2]}}
        }}}}}),
    );
    let err = load_string(&escaped).expect_err("old version with escaped variable path");
    assert!(
        err.to_string()
            .contains("/models/M~1~0/subsystems/S~1~0/variables/NO~1NO2/ub"),
        "{err}"
    );

    let models = |ub: Value| {
        json!({"M": {
            "variables": {
                "x": {"type": "unknown", "default": 1.0, "ub": ub, "lb": 0},
                "x_max": {"type": "parameter", "default": 2.0}
            },
            "equations": [decay("x")]
        }})
    };
    load_string(&doc("2.6.0", models(json!("x_max"))))
        .expect("a 2.6.0 document with number and name bounds loads");
    let expr = json!({"op": "*", "args": [2, "x_max"]});
    let err = load_string(&doc("2.6.0", models(expr.clone())))
        .expect_err("2.6.0 expression bound refused");
    assert!(
        err.to_string().contains("/models/M/variables/x/ub"),
        "{err}"
    );
    load_string(&doc("2.7.0", models(expr))).expect("2.7.0 loads an expression bound");
}

/// Each file is judged by its own version for the expression form too, and a
/// resolved document that came to hold an expression bound through a mount
/// is saved as 2.7.0 (esm-spec §4.7 "Save-time version floors").
#[test]
fn expression_bound_gate_reads_each_files_own_version_and_floors_the_save() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("variable_bound_expression_mount");
    std::fs::create_dir_all(&dir).unwrap();
    let leaf = doc(
        "2.7.0",
        json!({"Leaf": {"variables": {
                "y": {"type": "unknown", "default": 1.0,
                      "ub": {"op": "*", "args": [2, "y_max"]}},
                "y_max": {"type": "parameter", "default": 2.0}
            },
            "equations": [decay("y")]}}),
    );
    std::fs::write(dir.join("leaf.esm"), &leaf).unwrap();
    let root = doc(
        "2.1.0",
        json!({"M": {"variables": {"x": {"type": "unknown", "default": 1.0, "lb": 0}},
            "equations": [decay("x")],
            "subsystems": {"L": {"ref": "./leaf.esm"}}}}),
    );
    std::fs::write(dir.join("root.esm"), &root).unwrap();
    let loaded = load_path(dir.join("root.esm"))
        .expect("a 2.1.0 root mounts a 2.7.0 leaf with an expression bound");
    let emitted = to_json(&loaded).unwrap();
    let reloaded = load_string(&emitted).expect("the emitted resolved document reloads");
    assert_eq!(reloaded.esm, "2.7.0");
    assert_eq!(loaded.esm, "2.1.0", "emit does not change the loaded file");

    let mut raw = serde_json::from_str(&root.replace("\"2.1.0\"", "\"2.6.0\"")).unwrap();
    earthsci_ast::resolve_subsystem_refs_raw(&mut raw, &dir).unwrap();
    assert_eq!(raw["esm"], "2.6.0");
    let emitted =
        earthsci_ast::extension::lower_expression_templates::emit_document(&raw, &dir).unwrap();
    let reloaded = load_string(
        &earthsci_ast::extension::lower_expression_templates::emit_esm_string(&emitted),
    )
    .expect("the reference-preserving emission reloads");
    assert_eq!(reloaded.esm, "2.7.0");

    std::fs::write(dir.join("leaf.esm"), leaf.replace("\"2.7.0\"", "\"2.6.0\"")).unwrap();
    let root_new = root.replace("\"2.1.0\"", "\"2.7.0\"");
    std::fs::write(dir.join("root.esm"), &root_new).unwrap();
    let err = load_path(dir.join("root.esm"))
        .expect_err("a 2.6.0 leaf with an expression bound is refused");
    let msg = err.to_string();
    assert!(msg.contains("variable_bounds_version_too_old"), "{msg}");
    assert!(msg.contains("2.7.0"), "{msg}");
}

/// Validate `models` in a document at the current version, so every bound
/// form loads (the expression form needs esm 2.7.0).
fn validate_models(models: Value) -> Vec<StructuralError> {
    let file = load_string(&doc(earthsci_ast::SCHEMA_VERSION, models)).expect("loads");
    errors_of(&file)
}

#[test]
fn rules_apply_inside_a_subsystem_with_its_pointer() {
    let errs = validate_models(json!({"M": {
        "variables": {"x": {"type": "unknown", "default": 1.0}},
        "equations": [decay("x")],
        "subsystems": {"S": {
            "variables": {
                "y": {"type": "unknown", "default": 1.0, "lb": "nope"},
                "z": {"type": "unknown", "default": 1.0, "lb": 3, "ub": 2},
                "w": {"type": "unknown", "default": 1.0, "ub": "w"}
            },
            "equations": [decay("y"), decay("z"), decay("w")]
        }}
    }}));
    let got: Vec<(String, String)> = errs
        .iter()
        .map(|e| (e.code.to_string(), e.path.clone()))
        .collect();
    assert_eq!(
        got,
        vec![
            (
                "undefined_variable".into(),
                "/models/M/subsystems/S/variables/y/lb".into()
            ),
            (
                "variable_bounds_inverted".into(),
                "/models/M/subsystems/S/variables/z".into()
            ),
            (
                "variable_bound_circular".into(),
                "/models/M/subsystems/S/variables/w/ub".into()
            ),
        ]
    );
    assert_eq!(errs[0].details, json!({"variable": "nope", "bound": "lb"}));
    assert_eq!(errs[1].details, json!({"variable": "z", "lb": 3, "ub": 2}));
}

#[test]
fn dotted_references_resolve_by_their_first_segment() {
    // `Sub.cap` is relative to M's own subsystem; `N.cap` is a top-level
    // path; a subsystem reaches its parent's sibling model by top-level path.
    let errs = validate_models(json!({
        "M": {
            "variables": {
                "x": {"type": "unknown", "default": 1.0, "lb": "Sub.cap", "ub": "N.cap"}
            },
            "equations": [decay("x")],
            "subsystems": {"Sub": {
                "variables": {
                    "cap": {"type": "parameter", "default": 2.0},
                    "y": {"type": "unknown", "default": 1.0, "ub": "N.cap"}
                },
                "equations": [decay("y")]
            }}
        },
        "N": {"variables": {"cap": {"type": "parameter", "default": 3.0}}, "equations": []}
    }));
    assert!(errs.is_empty(), "{errs:?}");

    let errs = validate_models(json!({
        "M": {
            "variables": {"x": {"type": "unknown", "default": 1.0, "ub": "Sub.missing"}},
            "equations": [decay("x")],
            "subsystems": {"Sub": {"variables": {}, "equations": []}}
        }
    }));
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(errs[0].code.to_string(), "undefined_variable");
    assert_eq!(errs[0].path, "/models/M/variables/x/ub");
    assert_eq!(
        errs[0].message,
        "Variable \"M.Sub.missing\" referenced as the ub of 'M.x' but not declared"
    );
}

#[test]
fn a_dotted_reference_into_a_shaped_variable_checks_its_shape() {
    let file = load_string(
        &json!({
            "esm": "2.1.0",
            "metadata": {"name": "B"},
            "index_sets": {"salt": {"kind": "interval", "size": 2}},
            "models": {
                "M": {
                    "variables": {"x": {"type": "unknown", "default": 1.0, "ub": "N.cap"}},
                    "equations": [decay("x")]
                },
                "N": {"variables": {"cap": {"type": "parameter", "shape": ["salt"],
                    "default": [1.0, 2.0]}}, "equations": []}
            }
        })
        .to_string(),
    )
    .expect("loads");
    let errs: Vec<_> = errors_of(&file)
        .into_iter()
        .filter(|e| e.path.contains("/ub"))
        .collect();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(errs[0].code.to_string(), "variable_bound_shape_mismatch");
    assert_eq!(
        errs[0].details,
        json!({"variable": "x", "bound": "ub", "reference": "N.cap"})
    );
}

/// An observed bound is legal when its definition reaches some OTHER state,
/// and the walk stops at a state rather than following its equation.
#[test]
fn an_observed_bound_depending_on_another_state_is_legal() {
    let errs = validate_models(json!({"M": {
        "variables": {
            "x": {"type": "unknown", "default": 1.0, "ub": "a"},
            "y": {"type": "unknown", "default": 1.0},
            "a": {"type": "unknown"},
            "b": {"type": "unknown"}
        },
        "equations": [
            decay("x"),
            // y's derivative reads x; the walk does not follow a state.
            {"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": {"op": "-", "args": ["x"]}},
            {"lhs": "a", "rhs": {"op": "*", "args": [2, "b"]}},
            {"lhs": "b", "rhs": {"op": "+", "args": ["y", 1]}}
        ]
    }}));
    assert!(errs.is_empty(), "{errs:?}");
}

#[test]
fn equal_numeric_bounds_are_legal() {
    let errs = validate_models(json!({"M": {
        "variables": {"x": {"type": "unknown", "default": 1.0, "lb": 1, "ub": 1.0}},
        "equations": [decay("x")]
    }}));
    assert!(errs.is_empty(), "{errs:?}");
}

#[test]
fn flatten_renames_reference_bounds() {
    let file = load_path(tests_dir().join("valid/variable_bounds_coupled.esm")).expect("loads");
    let flat = flatten(&file).expect("flattens");
    let var = |name: &str| {
        flat.state_variables
            .get(name)
            .or_else(|| flat.parameters.get(name))
            .or_else(|| flat.observed_variables.get(name))
            .unwrap_or_else(|| panic!("{name} in the flattened system"))
            .clone()
    };
    let r = |s: &str| Some(VariableBound::Reference(s.to_string()));
    let n = |v: u64| Some(VariableBound::Number(v.into()));
    let x = var("Chem.x");
    assert_eq!((x.lb, x.ub), (r("Chem.x_min"), r("Met.cap_src")));
    let z = var("Chem.z");
    assert_eq!((z.lb, z.ub), (n(0), r("Chem.Sub.y")));
    let y = var("Chem.Sub.y");
    assert_eq!((y.lb, y.ub), (n(0), r("Chem.Sub.y_cap")));
    let cap = var("Met.cap_src");
    assert_eq!((cap.lb, cap.ub), (n(0), None));
    assert!(
        flat.parameters.get("Chem.x_cap").is_none(),
        "the variable_map target leaves the flattened system"
    );
}

/// A scaled `variable_map` leaves the replacement expression as the bound.
#[test]
fn a_scaled_replacement_leaves_an_expression_bound() {
    let file = load_string(
        &json!({
            "esm": "2.1.0",
            "metadata": {"name": "B"},
            "models": {
                "A": {"variables": {
                        "x": {"type": "unknown", "default": 1.0, "ub": "cap"},
                        "cap": {"type": "parameter", "default": 1.0}
                    },
                    "equations": [decay("x")]},
                "Src": {"variables": {"c": {"type": "parameter", "default": 2.0}},
                    "equations": []}
            },
            "coupling": [{"type": "variable_map", "from": "Src.c", "to": "A.cap",
                "transform": "multiplicative", "factor": 2.0}]
        })
        .to_string(),
    )
    .expect("loads");
    let flat = flatten(&file).expect("flattens");
    let ub = flat.state_variables["A.x"].ub.clone().expect("ub carried");
    match ub {
        VariableBound::Expression(e) => {
            assert_eq!(
                crate::common::canon(&e),
                serde_json::json!({"op": "*", "args": [2, "Src.c"]})
            )
        }
        other => panic!("expected an expression bound, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// esm-spec §6.3.2 expression form (Q-151): a bound may be any expression,
// its free references read in the declaring component's scope (Q-150).
// ---------------------------------------------------------------------------

#[test]
fn an_expression_bound_loads_validates_flattens_and_round_trips() {
    let rel = "valid/variable_bound_expression.esm";
    let text = read(rel);
    let authored: Value = serde_json::from_str(&text).unwrap();
    let file = load_string(&text).unwrap_or_else(|e| panic!("{rel} must load: {e}"));
    let errs = errors_of(&file);
    assert!(errs.is_empty(), "{errs:?}");
    let emitted: Value = serde_json::from_str(&to_json(&file).unwrap()).unwrap();
    assert_eq!(bounds_in(&emitted), bounds_in(&authored));

    let flat = flatten(&file).expect("flattens");
    let ub = flat.state_variables["MESA.E_NaCl"].ub.clone();
    let Some(VariableBound::Expression(e)) = ub else {
        panic!("the expression bound stays an expression: {ub:?}");
    };
    assert_eq!(
        crate::common::canon(&e),
        json!({"op": "*", "args": [0.9, "MESA.E_NaCl_max"]})
    );
    let theta = &flat.parameters["MESA.theta"];
    assert_eq!(
        theta.ub,
        Some(VariableBound::Reference("MESA.theta_hi".into()))
    );
    let Some(VariableBound::Expression(lb)) = &theta.lb else {
        panic!("{:?}", theta.lb);
    };
    assert_eq!(
        crate::common::canon(lb),
        json!({"op": "-", "args": ["MESA.theta_hi", {"op": "*", "args": [0.5, "MESA.theta_hi"]}]})
    );
}

#[test]
fn every_free_reference_of_an_expression_bound_is_checked() {
    let errs = validate_models(json!({"M": {
        "variables": {
            "x": {"type": "unknown", "default": 1.0,
                  "lb": {"op": "-", "args": ["cap", "nope"]},
                  "ub": {"op": "*", "args": [2, "x"]}},
            "y": {"type": "unknown", "default": 1.0,
                  "ub": {"op": "+", "args": ["cap", "t"]}},
            "cap": {"type": "parameter", "default": 1.0}
        },
        "equations": [decay("x"), decay("y")]
    }}));
    let got: Vec<(String, String, Value)> = errs
        .iter()
        .map(|e| (e.code.to_string(), e.path.clone(), e.details.clone()))
        .collect();
    assert_eq!(
        got,
        vec![
            (
                "undefined_variable".into(),
                "/models/M/variables/x/lb".into(),
                json!({"variable": "nope", "bound": "lb"})
            ),
            (
                "variable_bound_circular".into(),
                "/models/M/variables/x/ub".into(),
                json!({"variable": "x", "bound": "ub", "reference": "x"})
            ),
        ],
        "the independent variable `t` resolves in a bound as in an equation"
    );
}

#[test]
fn an_expression_bound_into_a_shaped_variable_checks_its_shape() {
    let file = load_string(
        &json!({
            "esm": "2.7.0",
            "metadata": {"name": "B"},
            "index_sets": {"salt": {"kind": "interval", "size": 2}},
            "models": {"M": {
                "variables": {
                    "x": {"type": "unknown", "default": 1.0,
                          "ub": {"op": "*", "args": [0.5, "cap"]}},
                    "cap": {"type": "parameter", "shape": ["salt"], "default": [1.0, 2.0]}
                },
                "equations": [decay("x")]
            }}
        })
        .to_string(),
    )
    .expect("loads");
    let errs: Vec<_> = errors_of(&file)
        .into_iter()
        .filter(|e| e.path.contains("/ub"))
        .collect();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(errs[0].code.to_string(), "variable_bound_shape_mismatch");
    assert_eq!(
        errs[0].details,
        json!({"variable": "x", "bound": "ub", "reference": "cap"})
    );
}

/// A dotted reference whose first segment is a subsystem key of the declaring
/// component is read below it only (esm-spec §4.6), even when the same path
/// read from the top level would resolve.
#[test]
fn a_bound_headed_by_a_local_subsystem_never_falls_back_to_the_top_level() {
    let errs = validate_models(json!({
        "M": {
            "variables": {"x": {"type": "unknown", "default": 1.0, "ub": "S.cap"}},
            "equations": [decay("x")],
            "subsystems": {"S": {"variables": {}, "equations": []}}
        },
        "S": {"variables": {"cap": {"type": "parameter", "default": 3.0}}, "equations": []}
    }));
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(errs[0].code.to_string(), "undefined_variable");
    assert_eq!(errs[0].path, "/models/M/variables/x/ub");
}

/// A bound's message names both variables by their qualified names
/// (CONFORMANCE_SPEC §7.2): a reference that starts at one of the component's
/// own subsystems is prefixed, and any other dotted one is quoted as written,
/// whether or not it resolves.
#[test]
fn a_bound_message_names_each_variable_once_by_its_full_path() {
    let shaped = json!({"type": "parameter", "shape": ["salt"]});
    let message = |ub: &str| {
        let text = json!({
            "esm": "2.1.0",
            "metadata": {"name": "B"},
            "index_sets": {"salt": {"kind": "categorical", "members": ["a", "b"]}},
            "models": {
                "A": {
                    "variables": {"x": {"type": "unknown", "ub": ub}, "k": shaped.clone()},
                    "equations": [{"lhs": "x", "rhs": 1}],
                    "subsystems": {"B": {"variables": {"k": shaped.clone()}, "equations": []}}
                },
                "C": {"variables": {"k": shaped.clone()}, "equations": []}
            }
        })
        .to_string();
        let errs = errors_of(&load_string(&text).unwrap());
        assert_eq!(errs.len(), 1, "{ub}: {errs:?}");
        errs[0].message.clone()
    };
    for (ub, named) in [
        ("k", "'A.k'"),
        ("B.k", "'A.B.k'"),
        ("A.k", "'A.k'"),
        ("C.k", "'C.k'"),
        ("C.nope", "\"C.nope\""),
        ("Nowhere.k", "\"Nowhere.k\""),
    ] {
        let got = message(ub);
        assert!(got.contains(named) && got.contains("'A.x'"), "{ub}: {got}");
    }
}
