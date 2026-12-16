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
    use earthsci_ast::provider::{DataProvider, ProviderError};
    use earthsci_ast::{Compiler, ProblemOptions, Rhs, esm_problem};
    use ndarray::{ArrayD, IxDyn};
    use serde_json::{Value, json};

    struct FixedKeys;
    impl DataProvider for FixedKeys {
        fn sample(&mut self) -> Result<ArrayD<f64>, ProviderError> {
            Ok(ArrayD::from_shape_vec(IxDyn(&[3]), vec![1.0, 2.5, 3.0]).unwrap())
        }
    }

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

    for fixed_provider in [false, true] {
        let mut doc = doc.clone();
        if fixed_provider {
            doc["data_sources"] = json!({
                "Keys": {"kind": "static", "source": {"url_template": "file:///unused"}}
            });
            let key = doc["models"]["DeclaredFloatKey"]["variables"]["tbl_key"]
                .as_object_mut()
                .unwrap();
            key.remove("default");
            key.insert(
                "update".into(),
                json!({"kind": "data", "source": "Keys", "from": {"file_variable": "tbl_key"}}),
            );
        }
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            let mut opts = ProblemOptions {
                build_pipeline: !fixed_provider,
                rhs: if fixed_provider {
                    Rhs::Always
                } else {
                    Rhs::Auto
                },
                compiler: Some(compiler),
                ..Default::default()
            };
            if fixed_provider {
                opts.providers.insert("tbl_key".into(), Box::new(FixedKeys));
            }
            let error = esm_problem(&doc, (0.0, 0.0), opts)
                .err()
                .expect("same-row key containing 2.5 must be refused");
            if fixed_provider {
                assert_eq!(error.code(), Some("float_join_key"));
            }
            let message = error.to_string();
            assert!(
                message.contains("float_join_key") && message.contains("tbl_key"),
                "{compiler:?}, fixed_provider={fixed_provider}: {message}"
            );
        }
    }
}

#[test]
fn same_row_join_can_reduce_inside_an_enclosing_grid() {
    use earthsci_ast::{Compiler, ProblemOptions, esm_problem, observed_field};
    use serde_json::json;

    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "NestedSameRowJoin"},
        "index_sets": {
            "cells": {"kind": "interval", "size": 2},
            "rows": {"kind": "interval", "size": 3}
        },
        "models": {"M": {
            "variables": {
                "start_id": {"type": "parameter", "shape": ["rows"], "default": [1, 2, 3]},
                "end_id": {"type": "parameter", "shape": ["rows"], "default": [1, 1, 3]},
                "total": {"type": "unknown", "shape": ["cells"]}
            },
            "equations": [{
                "lhs": "total",
                "rhs": {
                    "op": "faq", "args": [], "output_idx": ["i"],
                    "ranges": {"i": {"from": "cells"}},
                    "expr": {
                        "op": "faq", "args": [], "output_idx": [],
                        "ranges": {"r": {"from": "rows"}},
                        "join": [{"on": [["start_id", "end_id"]]}],
                        "expr": {"op": "*", "args": ["i", "r"]}
                    }
                }
            }]
        }}
    });
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let prob = esm_problem(
            &doc,
            (0.0, 0.0),
            ProblemOptions {
                build_pipeline: true,
                compiler: Some(compiler),
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("{compiler:?}: {e}"));
        let total = observed_field(&prob, "M.total").unwrap();
        assert_eq!(total.as_slice().unwrap(), [4.0, 8.0], "{compiler:?}");
    }
}
