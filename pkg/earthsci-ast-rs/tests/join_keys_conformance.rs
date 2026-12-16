//! Cross-language conformance: `join.on` key columns
//! (`tests/conformance/join_keys/`, CONFORMANCE_SPEC §5.5.8).
//!
//! The Julia and Python runners gate the same manifest. A declared data key
//! column holding a value that is not a finite integer is refused at build with
//! `float_join_key`; a computed key column is compared by exact binary64
//! equality whatever its values.

#![cfg(not(target_arch = "wasm32"))]

use crate::common::tier;

#[test]
fn manifest_requires_rust_and_both_halves() {
    tier::assert_outcome_manifest("join_keys");
}

#[test]
fn join_keys_outcomes_match_the_manifest() {
    tier::check_outcome_manifest("join_keys");
}

#[test]
fn declared_same_row_join_key_is_checked() {
    use earthsci_ast::{Compiler, ProblemOptions, esm_problem};
    use serde_json::{Value, json};

    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../tests/conformance/join_keys/fixtures/declared_noninteger_key.esm"
    ))
    .unwrap();
    let model = &mut doc["models"]["DeclaredFloatKey"];
    model["variables"]["want"] = json!({
        "type": "parameter", "units": "1", "shape": ["rows"], "default": [1, 2, 3]
    });
    model["variables"]["total"]["shape"] = json!(["rows"]);
    let equations = model["equations"].as_array_mut().unwrap();
    equations.remove(0);
    equations[0]["rhs"]["ranges"] = json!({"k": {"from": "rows"}});
    model.as_object_mut().unwrap().remove("tests");

    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let error = esm_problem(
            &doc,
            (0.0, 0.0),
            ProblemOptions {
                build_pipeline: true,
                compiler: Some(compiler),
                ..Default::default()
            },
        )
        .err()
        .expect("same-row key containing 2.5 must be refused");
        let message = error.to_string();
        assert!(
            message.contains("float_join_key") && message.contains("tbl_key"),
            "{compiler:?}: {message}"
        );
    }
}
