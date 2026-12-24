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

struct FixedKeys([f64; 3]);

impl DataProvider for FixedKeys {
    fn sample(&mut self) -> Result<ArrayD<f64>, ProviderError> {
        Ok(arr1(&self.0).into_dyn())
    }
}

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

#[test]
fn manifest_requires_rust_and_both_halves() {
    tier::assert_outcome_manifest("join_keys");
}

#[test]
fn join_keys_outcomes_match_the_manifest() {
    tier::check_outcome_manifest("join_keys");
}

#[test]
fn whole_array_derivative_bakes_observed_join_key_parameters() {
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../tests/conformance/join_keys/fixtures/declared_noninteger_key.esm"
    ))
    .unwrap();
    let model = &mut doc["models"]["DeclaredFloatKey"];
    model.as_object_mut().unwrap().remove("tests");
    model["variables"]["tbl_key"]["default"] = json!([1, 2, 3]);
    model["variables"]["offset"] = json!({"type": "parameter", "units": "1", "default": 1});
    model["variables"]["total"]["default"] = json!(0);
    model["equations"][0]["rhs"]["expr"] = json!({"op": "+", "args": ["k", "offset"]});
    model["equations"][1]["lhs"] = json!({"op": "D", "args": ["total"], "wrt": "t"});
    let prob = esm_problem(
        &doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            rhs: Rhs::Always,
            ..Default::default()
        },
    )
    .unwrap();
    let prog = earthsci_ast::rhs_program(&prob).unwrap();
    let p = prog.parameter_vector(&Default::default()).unwrap();
    let mut du = [f64::NAN; 3];
    prog.eval_into(
        &[0.0; 3],
        &[],
        &p,
        0.0,
        &prog.default_forcing(),
        &mut du,
        &mut prog.new_workspace(),
    )
    .unwrap();
    assert_eq!(du, [1.0, 1.0, 0.0]);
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
                opts.providers
                    .insert("tbl_key".into(), Box::new(FixedKeys([1.0, 2.5, 3.0])));
            }
            let error = esm_problem(&doc, (0.0, 0.0), opts)
                .expect_err("same-row key containing 2.5 must be refused");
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

fn same_row_joins_with_refreshing_keys() -> (Value, Value) {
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
    (doc, computed_doc)
}

fn provider_options(compiler: Compiler, provider: impl DataProvider + 'static) -> ProblemOptions {
    let mut opts = ProblemOptions {
        rhs: Rhs::Always,
        compiler: Some(compiler),
        ..Default::default()
    };
    opts.providers
        .insert("M.start_id".into(), Box::new(provider));
    opts
}

fn assert_refreshing_key_refused(doc: &Value, key: &str) {
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let err = esm_problem(doc, (0.0, 2.0), provider_options(compiler, RefreshingKeys))
            .err()
            .unwrap_or_else(|| panic!("{compiler:?}: refreshing key `{key}` was accepted"));
        let message = err.to_string();
        assert!(
            message.contains(key) && message.contains("not build-time data"),
            "{compiler:?}, {key}: {message}"
        );
    }
}

#[test]
fn nested_same_row_join_refuses_a_refreshing_provider() {
    let (direct, computed) = same_row_joins_with_refreshing_keys();
    assert_refreshing_key_refused(&direct, "start_id");
    assert_refreshing_key_refused(&computed, "region_id");
}

fn promote_derivative_join(derivative: &mut Value) {
    derivative["lhs"] = json!({
        "op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "cells"}},
        "expr": {"op": "D", "wrt": "t", "args": [{"op": "index", "args": ["total", "i"]}]}
    });
    let rhs = &mut derivative["rhs"];
    let reduce = rhs["expr"].take();
    rhs["ranges"]["r"] = reduce["ranges"]["r"].clone();
    rhs["join"] = reduce["join"].clone();
    rhs["expr"] = reduce["expr"].clone();
}

#[test]
fn derivative_faq_same_row_join_refuses_a_refreshing_computed_key() {
    let (_, mut doc) = same_row_joins_with_refreshing_keys();
    promote_derivative_join(&mut doc["models"]["M"]["equations"][0]);
    assert_refreshing_key_refused(&doc, "region_id");
}

#[test]
fn same_row_join_refuses_a_computed_key_reading_a_provider_through_an_operator_join() {
    let (_, mut doc) = same_row_joins_with_refreshing_keys();
    doc["esm"] = json!("2.6.0");
    doc["index_sets"]["categories"] = json!({"kind": "interval", "size": 3});
    let model = &mut doc["models"]["M"];
    model["operators"] = json!({
        "region": {"params": ["key"], "body": {
            "op": "faq", "args": [], "output_idx": ["r"],
            "ranges": {"r": {"from": "rows"}, "c": {"from": "categories"}},
            "join": [{"on": [["key", "c"]]}], "expr": "c"
        }}
    });
    model["equations"][1]["rhs"] = json!({
        "op": "apply_operator", "args": [], "name": "region", "bindings": {"key": "start_id"}
    });
    assert_refreshing_key_refused(&doc, "region_id");
}

#[test]
fn same_row_join_accepts_a_computed_key_with_an_unread_refreshing_binding() {
    let (_, mut doc) = same_row_joins_with_refreshing_keys();
    doc["esm"] = json!("2.6.0");
    let model = &mut doc["models"]["M"];
    model["operators"] = json!({
        "label": {"params": ["row", "unused"], "body": {"op": "+", "args": ["row", 1]}}
    });
    model["equations"][1]["rhs"] = json!({
        "op": "faq", "args": [], "output_idx": ["r"], "ranges": {"r": {"from": "rows"}},
        "expr": {
            "op": "apply_operator", "args": [], "name": "label",
            "bindings": {"row": "r", "unused": {"op": "index", "args": ["start_id", "r"]}}
        }
    });
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let prob = esm_problem(&doc, (0.0, 2.0), provider_options(compiler, RefreshingKeys))
            .unwrap_or_else(|e| panic!("{compiler:?}: constant computed key was refused: {e}"));
        let key = prob
            .compiler_report()
            .rules()
            .iter()
            .find(|rule| rule.rule == "M.region_id")
            .unwrap();
        assert_eq!(key.cadence, "const", "{compiler:?}");
    }
}

fn same_row_join_with_reduction_operator() -> Value {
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
    doc
}

fn make_field_ic(doc: &mut Value) {
    let equations = doc["models"]["M"]["equations"].as_array_mut().unwrap();
    equations[0]["lhs"] = json!({"op": "ic", "args": ["total"]});
    equations.push(json!({"lhs": {"op": "D", "args": ["total"], "wrt": "t"}, "rhs": 0}));
}

#[test]
fn derivative_faq_and_field_ic_refuse_fractional_inline_join_keys() {
    let mut ic = nested_same_row_join();
    ic["models"]["M"]["variables"]["start_id"]["default"] = json!([1, 2.5, 3]);
    let mut derivative = ic.clone();
    derivative["models"]["M"]["variables"]["total"]["default"] = json!(0);
    promote_derivative_join(&mut derivative["models"]["M"]["equations"][0]);
    make_field_ic(&mut ic);

    for (site, doc) in [("derivative", derivative), ("field ic", ic)] {
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            let err = esm_problem(
                &doc,
                (0.0, 0.0),
                ProblemOptions {
                    rhs: Rhs::Always,
                    compiler: Some(compiler),
                    ..Default::default()
                },
            )
            .err()
            .unwrap_or_else(|| {
                panic!("{compiler:?}, {site}: inline key containing 2.5 was accepted")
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

#[test]
fn derivative_faq_refuses_a_fractional_broadcast_join_key() {
    let mut doc = nested_same_row_join();
    let model = &mut doc["models"]["M"];
    model["variables"]["start_id"]["default"] = json!(2.5);
    model["variables"]["total"]["default"] = json!(0);
    promote_derivative_join(&mut model["equations"][0]);

    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let err = esm_problem(
            &doc,
            (0.0, 0.0),
            ProblemOptions {
                rhs: Rhs::Always,
                compiler: Some(compiler),
                ..Default::default()
            },
        )
        .err()
        .unwrap_or_else(|| panic!("{compiler:?}: fractional broadcast key was accepted"));
        assert_eq!(err.code(), Some("float_join_key"), "{compiler:?}: {err}");
        assert!(err.to_string().contains("start_id"), "{compiler:?}: {err}");
    }
}

#[test]
fn field_ic_ignores_a_join_in_an_unread_operator_binding() {
    let mut doc = nested_same_row_join();
    doc["esm"] = json!("2.6.0");
    make_field_ic(&mut doc);
    let model = &mut doc["models"]["M"];
    model["variables"]["start_id"]["default"] = json!([1, 2.5, 3]);
    model["operators"] = json!({"seven": {"params": ["unused"], "body": 7}});
    let rhs = &mut model["equations"][0]["rhs"];
    let mut reduce = rhs["expr"].take();
    reduce["expr"] = json!("r");
    rhs["expr"] = json!({
        "op": "apply_operator", "args": [], "name": "seven", "bindings": {"unused": reduce}
    });

    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let prob = esm_problem(
            &doc,
            (0.0, 0.0),
            ProblemOptions {
                rhs: Rhs::Always,
                compiler: Some(compiler),
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("{compiler:?}: {e}"));
        assert_eq!(earthsci_ast::initial_state(&prob).unwrap(), [7.0, 7.0]);
    }
}

#[test]
fn field_ic_checks_a_join_forwarded_past_an_unrelated_loop_binder() {
    let mut doc = nested_same_row_join();
    doc["esm"] = json!("2.6.0");
    make_field_ic(&mut doc);
    let model = &mut doc["models"]["M"];
    model["variables"]["start_id"]["default"] = json!([1, 2.5, 3]);
    model["operators"] = json!({
        "wrapper": {"params": ["row"], "body": {
            "op": "apply_operator", "args": [], "name": "add_baseline", "bindings": {"x": "row"}
        }},
        "add_baseline": {"params": ["x"], "body": {"op": "+", "args": ["x", {
            "op": "faq", "args": [], "output_idx": [], "reduce": "+",
            "ranges": {"row": {"from": "rows"}}, "expr": 1
        }]}}
    });
    let rhs = &mut model["equations"][0]["rhs"];
    let mut joined_sum = rhs["expr"].take();
    joined_sum["expr"] = json!("r");
    rhs["expr"] = json!({
        "op": "apply_operator", "args": [], "name": "wrapper", "bindings": {"row": joined_sum}
    });

    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let err = esm_problem(
            &doc,
            (0.0, 0.0),
            ProblemOptions {
                rhs: Rhs::Always,
                compiler: Some(compiler),
                ..Default::default()
            },
        )
        .err()
        .unwrap_or_else(|| panic!("{compiler:?}: fractional inline key was accepted"));
        assert_eq!(err.code(), Some("float_join_key"), "{compiler:?}: {err}");
    }
}

fn assert_fractional_provider_key_refused(doc: &Value, site: &str) {
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let err = esm_problem(
            doc,
            (0.0, 0.0),
            provider_options(compiler, FixedKeys([1.0, 2.5, 3.0])),
        )
        .err()
        .unwrap_or_else(|| panic!("{compiler:?}, {site}: fixed key containing 2.5 was accepted"));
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

#[test]
fn same_row_join_checks_fixed_provider_keys_inside_operators() {
    let mut doc = same_row_join_with_reduction_operator();
    assert_fractional_provider_key_refused(&doc, "observed");
    make_field_ic(&mut doc);
    assert_fractional_provider_key_refused(&doc, "field ic");
}

#[test]
fn same_row_join_checks_fixed_provider_keys_in_an_inline_field_ic() {
    let mut doc = nested_same_row_join_with_provider();
    make_field_ic(&mut doc);
    assert_fractional_provider_key_refused(&doc, "inline field ic");
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let prob = esm_problem(
            &doc,
            (0.0, 0.0),
            provider_options(compiler, FixedKeys([1.0, 2.0, 3.0])),
        )
        .unwrap_or_else(|e| panic!("{compiler:?}: {e}"));
        assert_eq!(
            earthsci_ast::initial_state(&prob).unwrap(),
            [4.0, 8.0],
            "{compiler:?}"
        );
    }
}

#[test]
fn same_row_join_checks_fixed_provider_keys_in_a_solved_initialization_equation() {
    let mut doc = same_row_join_with_reduction_operator();
    make_field_ic(&mut doc);
    let model = &mut doc["models"]["M"];
    model["variables"]["offset"] = json!({"type": "unknown", "default": 7});
    let equations = model["equations"].as_array_mut().unwrap();
    let reduce = equations[0]["rhs"]["expr"].take();
    equations[0]["rhs"]["expr"] = json!({
        "op": "+", "args": [{"op": "ic", "args": ["offset"]}, reduce]
    });
    equations.push(json!({"lhs": {"op": "D", "args": ["offset"], "wrt": "t"}, "rhs": 0}));
    assert_fractional_provider_key_refused(&doc, "solved initialization equation");
}

/// The member_factor key fixture with its `on` key replaced by `key` (`None`
/// keeps the fixture's own `member_factor` column key). Two states read the
/// keyed sum and the explicit-filter sum, so the build runs value invention and
/// both nodes as part of an ordinary right-hand side.
fn derived_key_document(key: Option<&str>) -> Value {
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../tests/conformance/static_array_semantics/fixtures/member_factor_join_key.esm"
    ))
    .unwrap();
    let model = &mut doc["models"]["Probe"];
    model["variables"]["u"] = json!({"type": "unknown", "default": 0.0, "units": "1"});
    model["variables"]["w"] = json!({"type": "unknown", "default": 0.0, "units": "1"});
    let equations = model["equations"].as_array_mut().unwrap();
    let node = equations.len() - 2;
    if let Some(key) = key {
        equations[node]["rhs"]["join"] = json!([{"on": [[key, "j"]]}]);
    }
    equations.push(json!({"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": "matched"}));
    equations.push(json!({"lhs": {"op": "D", "args": ["w"], "wrt": "t"}, "rhs": "filtered"}));
    doc
}

/// A key naming a range over a DERIVED index set directly — the set's name or
/// the loop symbol — is refused at build with `join_key_kind` (ruling
/// formal/QUESTIONS.md Q-116).
#[test]
fn direct_key_at_derived_range_is_refused_with_join_key_kind() {
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        for key in ["emis_src_cells", "d"] {
            let err = esm_problem(
                &derived_key_document(Some(key)),
                (0.0, 1.0),
                ProblemOptions {
                    compiler: Some(compiler),
                    ..Default::default()
                },
            )
            .err()
            .unwrap_or_else(|| panic!("{compiler:?} {key}: expected a build refusal"));
            assert!(
                err.code() == Some("join_key_kind") || err.to_string().contains("join_key_kind"),
                "{compiler:?} {key}: expected join_key_kind, got {:?}: {err}",
                err.code()
            );
        }
    }
}

/// The derived set's `member_factor` data column, keyed over the derived range,
/// compares its stored values, the members [1, 2, 4, 9]: the matched IDs sum
/// to 16 (positions would give 10), as the explicit filter does.
#[test]
fn member_factor_key_over_derived_range_compares_members() {
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let prob = esm_problem(
            &derived_key_document(None),
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(compiler),
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("{compiler:?}: the member_factor key must build: {e}"));
        // `D(u) = matched` and `D(w) = filtered`.
        let prog = earthsci_ast::rhs_program(&prob).expect("program");
        let p = prog
            .parameter_vector(&Default::default())
            .expect("defaults");
        let mut du = vec![f64::NAN; prog.layout().u_len];
        let mut ws = prog.new_workspace();
        prog.eval_into(
            &[0.0, 0.0],
            &[],
            &p,
            0.0,
            &prog.default_forcing(),
            &mut du,
            &mut ws,
        )
        .expect("evaluates");
        assert_eq!(du, vec![16.0, 16.0], "{compiler:?}");
    }
}
