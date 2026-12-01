//! `operator_param_unread` (esm-spec §9.6.1): `validate` warns about each
//! parameter a definition's body never names, on the non-unit `warnings`
//! list, without touching `is_valid`. The shared fixture and its expected
//! `(code, path)` pairs are `tests/conformance/operator_param_unread/`.

use earthsci_ast::{load_path, load_string, validate};
use serde_json::Value;

use crate::common;

const CODE: &str = "operator_param_unread";

fn pairs(result: &earthsci_ast::ValidationResult) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = result
        .warnings
        .iter()
        .filter(|w| w.code == CODE)
        .map(|w| (w.code.clone(), w.path.clone()))
        .collect();
    out.sort();
    out
}

#[test]
fn the_shared_fixture_draws_exactly_the_expected_warnings() {
    let dir = common::category_dir("operator_param_unread");
    let expected: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("expected.json")).unwrap()).unwrap();
    let fixtures = expected["warnings"].as_object().expect("warnings");
    assert!(!fixtures.is_empty());
    for (fixture, want) in fixtures {
        let file = load_path(dir.join(fixture)).unwrap_or_else(|e| panic!("{fixture}: {e}"));
        let result = validate(&file);
        assert!(result.is_valid, "{fixture}: {:?}", result.structural_errors);
        let mut want: Vec<(String, String)> = want
            .as_array()
            .unwrap()
            .iter()
            .map(|w| {
                (
                    w["code"].as_str().unwrap().to_string(),
                    w["path"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        want.sort();
        assert_eq!(pairs(&result), want, "{fixture}");
        assert!(
            result.unit_warnings.iter().all(|w| w.code != CODE),
            "{fixture}: {:?}",
            result.unit_warnings
        );
    }
}

#[test]
fn a_library_files_definitions_are_judged() {
    let doc = r#"{"esm": "2.6.0", "metadata": {"name": "lib"},
      "operators": {"half": {"params": ["u", "unused"],
        "body": {"op": "*", "args": [0.5, "u"]}}}}"#;
    let result = validate(&load_string(doc).expect("load"));
    assert_eq!(
        pairs(&result),
        vec![(CODE.to_string(), "/operators/half/params/1".to_string())]
    );
}

#[test]
fn a_document_whose_parameters_are_all_read_draws_none() {
    let doc = r#"{"esm": "2.6.0", "metadata": {"name": "all_read"},
      "models": {"M": {
        "variables": {"x": {"type": "unknown", "default": 1.0}},
        "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
          "rhs": {"op": "apply_operator", "args": [], "name": "negate", "bindings": {"u": "x"}}}],
        "operators": {"negate": {"params": ["u"], "body": {"op": "-", "args": ["u"]}}}}}}"#;
    assert!(pairs(&validate(&load_string(doc).expect("load"))).is_empty());
}
