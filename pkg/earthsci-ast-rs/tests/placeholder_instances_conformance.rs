//! Conformance harness adapter: the intermediate equations of an operator
//! model (Rust binding).
//!
//! Drives `tests/conformance/placeholder_instances/manifest.json` (esm-spec
//! §6.4 "Intermediate equations"; esm-libraries-spec §4.7.1 step 3;
//! CONFORMANCE_SPEC §5.63), whose `comparison` block says how each field is
//! read.

use crate::common::{self, canon};
use earthsci_ast::extension::lower_expression_templates::expand;
use earthsci_ast::{
    EsmFile, FlattenError, FlattenedSystem, capture_coupling_diagnostics, flatten, load_path,
    validate,
};
use serde_json::{Value, json};

const CATEGORY: &str = "placeholder_instances";

fn list<'m>(m: &'m Value, key: &str) -> &'m Vec<Value> {
    m[key]
        .as_array()
        .unwrap_or_else(|| panic!("`{key}` is an array"))
}

fn text<'m>(m: &'m Value, key: &str) -> &'m str {
    m[key]
        .as_str()
        .unwrap_or_else(|| panic!("`{key}` is a string"))
}

fn load(entry: &Value) -> EsmFile {
    let path = common::category_dir(CATEGORY).join(text(entry, "path"));
    load_path(path.to_str().expect("fixture path is UTF-8"))
        .unwrap_or_else(|e| panic!("{} does not load: {e}", text(entry, "id")))
}

/// Flatten, with the `operator_compose` warnings it reports.
fn flatten_capturing(file: &EsmFile) -> (Result<FlattenedSystem, FlattenError>, Vec<String>) {
    let (out, warnings) = capture_coupling_diagnostics(|| flatten(file));
    let warnings = warnings
        .into_iter()
        .filter(|w| w.starts_with("operator_compose_"))
        .collect();
    (out, warnings)
}

/// Both sides of every equation in order, references expanded.
fn equations(flat: &FlattenedSystem) -> Value {
    let equations: Vec<Value> = flat
        .equations
        .iter()
        .map(|eq| json!({"lhs": eq.lhs, "rhs": eq.rhs}))
        .collect();
    let mut document = json!({"models": {"M": {
        "operators": flat.template_registry,
        "equations": equations,
    }}});
    expand(&mut document).expect("the references expand");
    canon(&document["models"]["M"]["equations"])
}

#[test]
fn every_case_flattens_to_its_hand_written_system() {
    let m = common::tier_manifest(CATEGORY);
    assert!(list(&m, "bindings_required").contains(&json!("rust")));
    assert!(!list(&m, "cases").is_empty());
    for case in list(&m, "cases") {
        let id = text(case, "id");
        let file = load(case);
        let report = validate(&file);
        assert!(
            report.structural_errors.is_empty(),
            "{id}: validate reports {:?}",
            report.structural_errors
        );
        let (flat, warnings) = flatten_capturing(&file);
        let flat = flat.unwrap_or_else(|e| panic!("{id}: {e}"));

        let observed: Vec<&String> = flat.observed_variables.keys().collect();
        let states: Vec<&String> = flat
            .state_variables
            .keys()
            .filter(|name| !flat.observed_variables.contains_key(*name))
            .collect();
        assert_eq!(json!(states), case["state_variables"], "{id}: states");
        assert_eq!(
            json!(observed),
            case["observed_variables"],
            "{id}: observeds"
        );
        let (got, want) = (equations(&flat), canon(&case["equations"]));
        assert_eq!(got, want, "{id}: equations");

        assert_eq!(
            json!(flat.metadata.merged_variable_renames),
            case["merged_variable_renames"],
            "{id}: renames"
        );
        assert_eq!(
            json!(flat.metadata.placeholder_instances),
            case["placeholder_instances"],
            "{id}: instances"
        );

        match case["warning"].as_str() {
            None => assert!(warnings.is_empty(), "{id}: {warnings:?}"),
            Some(code) => {
                assert_eq!(warnings.len(), 1, "{id}: {warnings:?}");
                assert!(warnings[0].starts_with(code), "{id}: {}", warnings[0]);
                let names: Vec<&str> = list(case, "warning_names")
                    .iter()
                    .map(|n| n.as_str().expect("a name"))
                    .collect();
                let reported = format!("unmatched dependent variable(s): {}. ", names.join(", "));
                assert!(warnings[0].contains(&reported), "{id}: {}", warnings[0]);
            }
        }
        for (name, fields) in case["declarations"].as_object().into_iter().flatten() {
            let declared = serde_json::to_value(&flat.observed_variables[name.as_str()])
                .expect("a variable serializes");
            for (field, value) in fields.as_object().expect("declared fields") {
                assert_eq!(&declared[field], value, "{id}: {name}.{field}");
            }
        }
    }
}

#[test]
fn every_refusal_carries_its_code_and_names() {
    let m = common::tier_manifest(CATEGORY);
    assert!(!list(&m, "refusals").is_empty());
    for refusal in list(&m, "refusals") {
        let id = text(refusal, "id");
        let (flat, _) = flatten_capturing(&load(refusal));
        let error = flat.err().unwrap_or_else(|| panic!("{id}: flattened"));
        assert_eq!(error.code(), Some(text(refusal, "code")), "{id}: {error}");
        let message = error.to_string();
        let mut from = 0;
        for name in list(refusal, "message_names") {
            let name = name.as_str().expect("a name");
            let at = message[from..].find(name);
            from += at
                .unwrap_or_else(|| panic!("{id}: '{name}' missing or out of order in: {message}"));
        }
    }
}

/// A fixture's document, to vary.
fn document(name: &str) -> Value {
    common::read_json(
        common::category_dir(CATEGORY)
            .join("fixtures")
            .join(format!("{name}.esm")),
    )
}

fn load_value(document: &Value) -> EsmFile {
    earthsci_ast::load_string(&document.to_string()).expect("the document loads")
}

/// Two states merged into one have one scope: their instances are then the same
/// definition, and one stands for both.
#[test]
fn two_states_merged_into_one_have_one_scope() {
    let mut doc = document("state_merged_away_after");
    doc["models"]
        .as_object_mut()
        .expect("models")
        .remove("Diag");
    let coupling = doc["coupling"].as_array_mut().expect("coupling");
    let mut second = coupling[1].clone();
    second["translate"] = json!({"Other.y": "Chem.b"});
    coupling.push(second);
    let flat = flatten(&load_value(&doc)).expect("the document flattens");
    let mut observed: Vec<&String> = flat.observed_variables.keys().collect();
    observed.sort();
    assert_eq!(
        json!(observed),
        json!(["Adv.Other.y.flux", "Adv.Other.y.slope", "Adv.twice"])
    );
    assert_eq!(flat.equations.len(), 4);
    let renames = &flat.metadata.merged_variable_renames;
    for name in ["Adv.Chem.a.flux", "Adv.Chem.b.flux", "Adv.flux"] {
        assert_eq!(renames[name], "Adv.Other.y.flux");
    }
    assert_eq!(
        json!(flat.metadata.placeholder_instances),
        json!({"Adv.flux": ["Adv.Other.y.flux"], "Adv.slope": ["Adv.Other.y.slope"]})
    );
}

/// `_var` stands for the target's ODE states, never for an observed or
/// algebraic unknown (esm-spec §6.4), with intermediates and without.
#[test]
fn the_placeholder_is_not_expanded_over_other_unknowns() {
    let per_element = |e: Value| {
        json!({"op": "faq", "args": [], "output_idx": ["i"],
               "ranges": {"i": {"from": "x"}}, "expr": e})
    };
    for intermediates in [true, false] {
        let mut doc = document("several_states");
        doc["index_sets"] = json!({"x": {"kind": "interval", "size": 3}});
        let chem = &mut doc["models"]["Chem"];
        chem["variables"]["root"] = json!({"type": "unknown", "units": "1", "default": 1.0});
        chem["variables"]["held"] = json!({"type": "unknown", "units": "1", "shape": ["x"]});
        let equations = chem["equations"].as_array_mut().expect("equations");
        equations.push(json!({"lhs": 0, "rhs": {"op": "-", "args": [
            {"op": "*", "args": ["root", "root"]}, "a"]}}));
        equations.push(json!({
            "lhs": per_element(json!({"op": "index", "args": ["held", "i"]})),
            "rhs": per_element(json!({"op": "*", "args": ["a", "i"]})),
        }));
        if !intermediates {
            let adv = &mut doc["models"]["Adv"];
            adv["variables"] = json!({"u": adv["variables"]["u"]});
            adv["equations"] = json!([{
                "lhs": {"op": "D", "args": ["_var"], "wrt": "t"},
                "rhs": {"op": "*", "args": ["u", "_var"]},
            }]);
        }
        let flat = flatten(&load_value(&doc)).unwrap_or_else(|e| panic!("{intermediates}: {e}"));
        let tendencies: Vec<Value> = flat
            .equations
            .iter()
            .map(|eq| json!(eq.lhs))
            .filter(|lhs| lhs["op"] == "D")
            .map(|lhs| lhs["args"][0].clone())
            .collect();
        assert_eq!(json!(tendencies), json!(["Chem.a", "Chem.b"]));
        assert!(flat.observed_variables.contains_key("Chem.held"));
        assert!(flat.algebraic_variables.contains_key("Chem.root"));
        assert!(!flat.observed_variables.contains_key("Adv.Chem.held.flux"));
        assert!(!flat.observed_variables.contains_key("Adv.Chem.root.flux"));
    }
}

/// An `identity` map compares the units of the instance it names, by any of
/// its names (esm-spec §10.4).
#[test]
fn an_identity_map_reads_the_units_of_an_instance() {
    for from in ["Adv.Chem.a.flux", "Adv.flux"] {
        for (units, agrees) in [("1/s", true), ("1", false)] {
            let mut doc = document("one_state");
            doc["models"]["Diag"] = json!({
                "variables": {
                    "given": {"type": "parameter", "units": units, "default": 0.0},
                    "seen": {"type": "unknown", "units": units},
                },
                "equations": [{"lhs": "seen", "rhs": {"op": "*", "args": [2, "given"]}}],
            });
            doc["coupling"]
                .as_array_mut()
                .expect("coupling")
                .push(json!(
                    {"type": "variable_map", "from": from, "to": "Diag.given",
                     "transform": "identity"}
                ));
            let flat = flatten(&load_value(&doc));
            let code = flat.as_ref().err().and_then(FlattenError::code);
            assert_eq!(
                code,
                (!agrees).then_some("domain_unit_mismatch"),
                "{from} {units}"
            );
        }
    }
}

/// The trial run that finds the names reports no warning of its own: a caller
/// capturing them sees the entry's one.
#[test]
fn the_warnings_are_reported_once() {
    let (flat, warnings) = flatten_capturing(&load_value(&document("several_states")));
    flat.expect("flattens");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
}

/// An inline test reads an instance by name: the authored name
/// of the one instance, and the full name of one of several (esm-spec §6.4).
#[test]
#[cfg(feature = "solve")]
fn an_inline_test_reads_an_instance() {
    // a = exp(-(k + 3 * 2u) t): the flux starts at 2u * 3a = 3.
    let test = |variable: &str| {
        json!([{"id": "flux", "time_span": {"start": 0.0, "end": 1.0},
                "tolerance": {"rel": 1e-3},
                "assertions": [{"variable": variable, "time": 0.0, "expected": 3.0}]}])
    };
    for (fixture, variable) in [
        ("one_state", "flux"),
        ("one_state", "Adv.flux"),
        ("one_state", "Adv.Chem.a.flux"),
        ("several_states", "Adv.Chem.a.flux"),
    ] {
        let mut doc = document(fixture);
        doc["models"]["Adv"]["tests"] = test(variable);
        let results = earthsci_ast::run_inline_tests(&load_value(&doc), None, &Default::default());
        assert!(!results.is_empty(), "{fixture} {variable}: no result");
        for result in results {
            assert!(result.passed, "{fixture} {variable}: {}", result.message);
        }
    }
}
