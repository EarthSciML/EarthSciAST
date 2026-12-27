//! Conformance harness adapter: the axes of `_var` (Rust binding).
//!
//! Drives `tests/conformance/placeholder_axes/manifest.json` (esm-spec §6.4,
//! "Axes of `_var`" and "Another operator model's intermediate";
//! CONFORMANCE_SPEC §5.64).

use crate::common;
use earthsci_ast::{
    EsmFile, FlattenedSystem, capture_coupling_diagnostics, flatten, load_path, validate,
};
use serde_json::{Value, json};

const CATEGORY: &str = "placeholder_axes";

fn entries<'m>(manifest: &'m Value, key: &str) -> &'m Vec<Value> {
    let entries = manifest[key].as_array().expect("an array");
    assert!(!entries.is_empty(), "`{key}` is empty");
    entries
}

fn text<'m>(entry: &'m Value, key: &str) -> &'m str {
    entry[key].as_str().expect("a string")
}

fn load(entry: &Value) -> Result<EsmFile, String> {
    let path = common::category_dir(CATEGORY).join(text(entry, "path"));
    load_path(path.to_str().expect("fixture path is UTF-8")).map_err(|e| e.to_string())
}

fn flatten_reporting(file: &EsmFile) -> (Result<FlattenedSystem, String>, Vec<String>) {
    let (flat, mut warnings) = capture_coupling_diagnostics(|| flatten(file));
    warnings.retain(|w| w.starts_with("operator_compose_"));
    (flat.map_err(|e| e.to_string()), warnings)
}

#[test]
fn names_shapes_and_warnings() {
    let manifest = common::tier_manifest(CATEGORY);
    assert!(entries(&manifest, "bindings_required").contains(&json!("rust")));
    for case in entries(&manifest, "cases") {
        let id = text(case, "id");
        let file = load(case).unwrap_or_else(|e| panic!("{id}: {e}"));
        let report = validate(&file);
        assert!(report.is_valid, "{id}: {:?}", report.structural_errors);
        let (flat, warnings) = flatten_reporting(&file);
        let flat = flat.unwrap_or_else(|e| panic!("{id}: {e}"));

        let observed: Vec<&String> = flat.observed_variables.keys().collect();
        let mut states: Vec<&String> = flat.state_variables.keys().collect();
        states.retain(|name| !flat.observed_variables.contains_key(*name));
        assert_eq!(json!(states), case["state_variables"], "{id}");
        assert_eq!(json!(observed), case["observed_variables"], "{id}");
        for (name, shape) in case["shapes"].as_object().expect("shapes") {
            let variable = (flat.observed_variables.get(name))
                .or_else(|| flat.state_variables.get(name))
                .unwrap_or_else(|| panic!("{id}: no variable {name}"));
            assert_eq!(&json!(variable.shape), shape, "{id}: {name}");
        }
        let warned: Vec<&str> = warnings
            .iter()
            .filter_map(|w| w.split(':').next())
            .collect();
        assert_eq!(
            warned,
            Vec::from_iter(case["warning"].as_str()),
            "{id}: {warnings:?}"
        );
    }
}

#[test]
#[cfg(feature = "solve")]
fn values() {
    for case in entries(&common::tier_manifest(CATEGORY), "cases") {
        let id = text(case, "id");
        let file = load(case).unwrap_or_else(|e| panic!("{id}: {e}"));
        let results = earthsci_ast::run_inline_tests(&file, None, &Default::default());
        assert!(!results.is_empty(), "{id}: no result");
        if let Some(r) = results.iter().find(|r| !r.passed) {
            let (index, name) = (r.assertion_idx, &r.variable);
            panic!(
                "{id}: assertion {index} on {name}: {:?} {}",
                r.actual, r.message
            );
        }
    }
}

/// An assertion reads the one instance of an intermediate at a cell of an axis
/// that it gained, by its authored name and through a parameter it feeds.
#[test]
#[cfg(feature = "solve")]
fn an_inline_test_reads_an_added_axis() {
    let path = common::category_dir(CATEGORY).join("fixtures/gains_the_axes_of_the_state.esm");
    let text = std::fs::read_to_string(path).expect("a fixture");
    let mut doc: Value = serde_json::from_str(&text).expect("JSON");
    let chem = &mut doc["models"]["Chem"];
    for state in ["g", "p"] {
        let variables = chem["variables"].as_object_mut().expect("variables");
        variables.remove(state);
    }
    let equations = chem["equations"].as_array_mut().expect("equations");
    equations.retain(|eq| eq["lhs"]["args"][0] == "n");
    chem["tests"][0]["assertions"] = ["Adv.flux", "Adv.Chem.n.flux", "Diag.given"]
        .map(|name| {
            json!({"variable": name, "time": 0.0, "expected": 5.0,
                   "coords": {"x": 1, "bin": 2}})
        })
        .into();
    doc["models"]["Diag"] = json!({
        "variables": {
            "given": {"type": "parameter", "units": "1/s", "shape": ["x", "bin"]},
            "seen": {"type": "unknown", "units": "1/s", "shape": ["x", "bin"]},
        },
        "equations": [{"lhs": "seen", "rhs": {"op": "*", "args": [2, "given"]}}],
    });
    let entry = json!({"type": "variable_map", "from": "Adv.flux", "to": "Diag.given",
                       "transform": "identity"});
    (doc["coupling"].as_array_mut().expect("coupling")).push(entry);
    let file = earthsci_ast::load_string(&doc.to_string()).expect("loads");
    let results = earthsci_ast::run_inline_tests(&file, None, &Default::default());
    assert_eq!(results.len(), 3);
    for r in results {
        assert!(r.passed, "{}: {:?} {}", r.variable, r.actual, r.message);
    }
}

#[test]
fn refusals() {
    for refusal in entries(&common::tier_manifest(CATEGORY), "refusals") {
        let (id, code) = (text(refusal, "id"), text(refusal, "code"));
        let message = match load(refusal) {
            Err(message) => message,
            Ok(file) => {
                let found = validate(&file).structural_errors.into_iter();
                let mut found = found.filter(|e| e.code.to_string() == code);
                match found.next() {
                    Some(error) => format!("[{code}] {}", error.message),
                    None => flatten_reporting(&file).0.expect_err(id),
                }
            }
        };
        assert!(message.contains(code), "{id}: {message}");
        for name in entries(refusal, "message_names") {
            let name = name.as_str().expect("a name");
            assert!(message.contains(name), "{id}: {message}");
        }
    }
}
