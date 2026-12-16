//! Cross-language conformance: `join.on` key columns
//! (`tests/conformance/join_keys/`, CONFORMANCE_SPEC §5.5.8).
//!
//! The Julia and Python runners gate the same manifest. A declared data key
//! column holding a value that is not a finite integer is refused at build with
//! `float_join_key`; a computed key column is compared by exact binary64
//! equality whatever its values.

#![cfg(not(target_arch = "wasm32"))]

use crate::common::tier;
use earthsci_ast::provider::{DataProvider, ProviderError};
use earthsci_ast::{Compiler, ProblemOptions, Rhs, esm_problem};
use ndarray::{ArrayD, arr1};
use serde_json::{Value, json};

struct FixedKeys;

impl DataProvider for FixedKeys {
    fn sample(&mut self) -> Result<ArrayD<f64>, ProviderError> {
        Ok(arr1(&[1.0, 2.5, 3.0]).into_dyn())
    }
}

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

fn nested_same_row_join() -> Value {
    json!({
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
    })
}

#[test]
fn same_row_join_can_reduce_inside_an_enclosing_grid() {
    let doc = nested_same_row_join();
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
        let total = earthsci_ast::observed_field(&prob, "M.total").unwrap();
        assert_eq!(total.as_slice().unwrap(), [4.0, 8.0], "{compiler:?}");
    }
}

fn nested_same_row_join_with_provider() -> Value {
    let mut doc = nested_same_row_join();
    doc["data_sources"] = json!({
        "Keys": {"kind": "static", "source": {"url_template": "file:///unused"}}
    });
    doc["models"]["M"]["variables"]["start_id"] = json!({
        "type": "parameter", "shape": ["rows"],
        "update": {"kind": "data", "source": "Keys", "from": {"file_variable": "start_id"}}
    });
    doc
}

#[test]
fn nested_same_row_join_refuses_a_refreshing_provider() {
    struct RefreshingKeys;

    impl DataProvider for RefreshingKeys {
        fn sample(&mut self) -> Result<ArrayD<f64>, ProviderError> {
            Ok(arr1(&[1.0, 2.0, 3.0]).into_dyn())
        }

        fn refresh_times(&self) -> Vec<f64> {
            vec![0.0, 1.0]
        }

        fn refresh(&mut self, _t: f64) -> Result<Option<ArrayD<f64>>, ProviderError> {
            Ok(Some(arr1(&[2.0, 1.0, 2.0]).into_dyn()))
        }
    }

    let mut doc = nested_same_row_join_with_provider();
    doc["models"]["M"]["variables"]["total"]["default"] = json!(0);
    doc["models"]["M"]["equations"][0]["lhs"] = json!({"op": "D", "args": ["total"], "wrt": "t"});

    let mut computed_doc = doc.clone();
    let model = &mut computed_doc["models"]["M"];
    model["variables"]["region_id"] = json!({"type": "unknown", "shape": ["rows"]});
    model["equations"][0]["rhs"]["expr"]["join"][0]["on"] = json!([["region_id", "end_id"]]);
    model["equations"].as_array_mut().unwrap().push(json!({
        "lhs": "region_id", "rhs": {"op": "+", "args": ["start_id", 1]}
    }));

    for (doc, key) in [(&doc, "start_id"), (&computed_doc, "region_id")] {
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            let mut opts = ProblemOptions {
                compiler: Some(compiler),
                ..Default::default()
            };
            opts.providers
                .insert("M.start_id".into(), Box::new(RefreshingKeys));
            let err = esm_problem(doc, (0.0, 2.0), opts)
                .err()
                .unwrap_or_else(|| panic!("{compiler:?}: refreshing key `{key}` was accepted"));
            let message = err.to_string();
            assert!(
                message.contains(key) && message.contains("not build-time data"),
                "{compiler:?}, {key}: {message}"
            );
        }
    }
}

#[test]
fn same_row_join_checks_fixed_provider_keys_inside_operators() {
    let mut doc = nested_same_row_join_with_provider();
    doc["esm"] = json!("2.6.0");
    let model = &mut doc["models"]["M"];
    let mut reduce = model["equations"][0]["rhs"]["expr"].take();
    reduce["join"][0]["on"] = json!([["left", "right"]]);
    reduce["expr"]["args"][0] = json!("cell");
    model["operators"] = json!({
        "reduce": {"params": ["left", "right", "cell"], "body": reduce}
    });
    model["equations"][0]["rhs"]["expr"] = json!({
        "op": "apply_operator", "args": [], "name": "reduce",
        "bindings": {"left": "start_id", "right": "end_id", "cell": "i"}
    });

    let mut ic_doc = doc.clone();
    let equations = ic_doc["models"]["M"]["equations"].as_array_mut().unwrap();
    equations[0]["lhs"] = json!({"op": "ic", "args": ["total"]});
    equations.push(json!({"lhs": {"op": "D", "args": ["total"], "wrt": "t"}, "rhs": 0}));

    for (doc, site) in [(&doc, "observed"), (&ic_doc, "field ic")] {
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            let mut opts = ProblemOptions {
                build_pipeline: false,
                rhs: Rhs::Always,
                compiler: Some(compiler),
                ..Default::default()
            };
            opts.providers
                .insert("M.start_id".into(), Box::new(FixedKeys));
            let err = esm_problem(doc, (0.0, 0.0), opts).err().unwrap_or_else(|| {
                panic!("{compiler:?}, {site}: fixed key containing 2.5 was accepted")
            });
            assert_eq!(
                err.code(),
                Some("float_join_key"),
                "{compiler:?}, {site}: {err}"
            );
            assert!(
                err.to_string().contains("start_id"),
                "{compiler:?}, {site}: {err}"
            );
        }
    }
}
