//! `domain.element_type: "Float32"` means the evaluator computes in binary32,
//! rounding once per operation (esm-spec §11.3).
//!
//! The field was accepted, documented and **silently ignored**: a document
//! declaring it evaluated in binary64 anyway. This file pins the contract that
//! replaced that, and it pins it on **exact bit patterns** rather than
//! tolerances — a tolerance test cannot see a one-ulp difference, which is the
//! entire point of the mode.
//!
//! ## The witness
//!
//! `100 * ((100 - 73.5) / 100) / (100 - 73.5)` is exactly `1.0` in binary64 and
//! `0.99999994` (`0x3F7FFFFF`, one ulp below one) in binary32. In the fixtures
//! every operand is a runtime `parameter`, so a build-time constant fold cannot
//! account for the difference: the rounding has to happen per operation, in the
//! evaluator, at run time.
//!
//! Downstream this is not a cosmetic difference. A residual that is `0.0` in
//! binary64 and `5.96e-08` in binary32 propagates through an age-distribution
//! recurrence until a `<= 0` skip changes sides, and a relational model emits
//! 144 rows instead of 140. Per-operation rounding decides which rows exist.
//!
//! ## What is asserted here
//!
//! 1. The witness document answers the binary32 value at ZERO tolerance.
//! 2. The same document with `element_type: "Float64"` answers exactly `1.0` —
//!    the default path, unchanged.
//! 3. Literals round on ingress, and the mode guard restores what it replaced.
//! 4. An unknown `element_type`, and a construct binary32 cannot carry, are
//!    ERRORS naming themselves — never a quiet fall back to binary64.
//! 5. A **per-variable** `element_type` (esm-spec §11.3.1) overrides the
//!    document's for that variable and for the arithmetic over it, and an
//!    operator that mixes two of them is an error naming both variables.
//!
//! The kernel tables and the reduction accumulator are pinned inside the crate,
//! next to their definitions (`simulate_array::eval::kernel_equivalence_tests`,
//! `aggregate::reduce_tests`), where they are reachable.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::precision::{self, Precision};
use earthsci_ast::{AssertionResult, SolveOptions, load_path};

fn fixture(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/precision")
        .join(name)
}

fn run(name: &str) -> Vec<AssertionResult> {
    run_with(name, earthsci_ast::Compiler::Interpreter)
}

fn run_with(name: &str, compiler: earthsci_ast::Compiler) -> Vec<AssertionResult> {
    let file = load_path(fixture(name)).expect("fixture parses");
    earthsci_ast::run_inline_tests_with_options(
        &file,
        &earthsci_ast::InlineTestOptions {
            solve: SolveOptions::default(),
            compiler: Some(compiler),
            ..Default::default()
        },
    )
}

/// The one assertion of the witness document, with its actual value.
fn only_actual(name: &str) -> (bool, f64) {
    let results = run(name);
    assert_eq!(results.len(), 1, "one assertion: {results:?}");
    let r = &results[0];
    let actual = r
        .actual
        .unwrap_or_else(|| panic!("{name}: no actual value — {}", r.message));
    (r.passed, actual)
}

// ---------------------------------------------------------------------------
// 1. The witness: Float32 evaluates in binary32, per operation.
// ---------------------------------------------------------------------------

/// **The regression.** Before the fix this document evaluated in binary64 and
/// reported `actual = 1`, passing nothing and failing the zero-tolerance
/// assertion by one ulp.
///
/// Asserted on BITS: `0.9999999403953552` is `0.99999994_f32` widened, and
/// nothing else must be accepted for it.
#[test]
fn float32_document_rounds_every_operation() {
    let (passed, actual) = only_actual("f32_per_op_rounding.esm");
    assert_eq!(
        actual.to_bits(),
        (0.99999994_f32 as f64).to_bits(),
        "expected the binary32 value {:?} (bits {:#018x}), got {actual:?} (bits {:#018x}); \
         a result of exactly 1.0 means the document evaluated in binary64",
        0.99999994_f32 as f64,
        (0.99999994_f32 as f64).to_bits(),
        actual.to_bits(),
    );
    assert!(passed, "the zero-tolerance assertion must pass");
}

/// The identical document in the default precision still answers exactly
/// `1.0`. This is the other half of the pin: it shows the fixture's arithmetic
/// really does differ between the two precisions, so test 1 cannot pass by
/// accident.
#[test]
fn float64_document_is_unchanged() {
    let (passed, actual) = only_actual("f64_per_op_rounding.esm");
    assert_eq!(
        actual.to_bits(),
        1.0_f64.to_bits(),
        "the Float64 path must be bit-unchanged; got {actual:?}"
    );
    assert!(passed);
}

// ---------------------------------------------------------------------------
// 2. Ingress and the mode guard.
//
// The kernel tables themselves are pinned inside the crate, next to their
// definitions, where `apply_binary` / `apply_unary` / `ReduceKind::combine` are
// reachable: `simulate_array::eval::kernel_equivalence_tests` and
// `aggregate::reduce_tests`.
// ---------------------------------------------------------------------------

/// A literal that is not a binary32 number rounds on ingress, so a value that
/// reaches a result through NO operator is still binary32.
#[test]
fn literals_round_on_ingress() {
    let _g = precision::enter(Precision::Float32);
    assert_eq!(precision::round(0.1).to_bits(), (0.1_f32 as f64).to_bits());
    assert_ne!(precision::round(0.1).to_bits(), 0.1_f64.to_bits());
}

/// The precision guard restores what it replaced, including when nested, so a
/// Float32 build cannot leak into the next evaluation on the same thread.
#[test]
fn the_guard_restores_the_enclosing_precision() {
    assert_eq!(precision::active(), Precision::Float64);
    {
        let _outer = precision::enter(Precision::Float32);
        assert_eq!(precision::active(), Precision::Float32);
        {
            let _inner = precision::enter(Precision::Float64);
            assert_eq!(precision::active(), Precision::Float64);
        }
        assert_eq!(precision::active(), Precision::Float32);
    }
    assert_eq!(precision::active(), Precision::Float64);
}

// ---------------------------------------------------------------------------
// 3. Nothing falls back silently.
// ---------------------------------------------------------------------------

/// An `element_type` this evaluator does not implement is an error naming
/// itself — not a quiet binary64 evaluation, which is the defect class this
/// whole change exists to remove.
#[test]
fn an_unknown_element_type_is_an_error() {
    for bad in ["Float16", "float32", "Double", "f32"] {
        let err = Precision::from_element_type(Some(bad))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("unsupported_element_type") && err.contains(bad),
            "{bad}: {err}"
        );
    }
    assert_eq!(
        Precision::from_element_type(None).unwrap(),
        Precision::Float64,
        "an absent element_type is the schema default"
    );
}

/// An index set larger than binary32's exact-integer range is refused naming
/// itself: index expressions share the value kernels, so a subscript that
/// large would round and a gather would read the wrong cell.
#[test]
fn an_unaddressable_index_set_is_named() {
    assert!(precision::check_index_set_extent("rows", precision::F32_EXACT_INT_LIMIT).is_ok());
    let err = precision::check_index_set_extent("rows", precision::F32_EXACT_INT_LIMIT + 1)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("float32_unsupported") && err.contains("rows"),
        "{err}"
    );
}

// ---------------------------------------------------------------------------
// 3. Per-variable element types (esm-spec §11.3.1).
//
// A document-wide binary32 rounds every value, including a relational model's
// KEYS. Binary32 represents every integer only to 2^24 = 16 777 216, and a
// ten-digit category code is ~2.26e9 — 135x beyond — so under one document-wide
// precision two distinct codes collapse onto one and a `join.on` over them
// merges unrelated rows. The reference implementations these models port are
// `real*4` in their QUANTITIES while their keys stay `INTEGER`; per-variable
// element types are what expresses that split.
//
// Asserted on BITS, and through the inline tests at ZERO tolerance, for the
// reason F18 records: |2260006912 - 2260007005| / 2.26e9 is 4.1e-08, two
// orders INSIDE the default 1e-6 relative tolerance, so a tolerance-based
// assertion cannot see this class of corruption at all.
// ---------------------------------------------------------------------------

/// The messages of every result of `name` under `compiler`, joined.
fn messages(name: &str, compiler: earthsci_ast::Compiler) -> String {
    let results = run_with(name, compiler);
    assert!(
        !results.is_empty(),
        "{name}: the document must report a failure"
    );
    assert!(
        results.iter().all(|r| !r.passed && r.actual.is_none()),
        "{name}: must be refused, not answered: {results:?}"
    );
    results
        .iter()
        .map(|r| r.message.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A binary32 key whose values binary32 cannot represent is refused at build,
/// naming the key (esm-spec §11.3.3 P8). Narrowing it would round 2265007010
/// and 2265007015 to the same 2265007104 and make the `==` over them true.
#[test]
fn a_key_binary32_cannot_represent_is_refused() {
    assert_eq!(2_265_007_010.0_f64 as f32, 2_265_007_015.0_f64 as f32);
    for compiler in [
        earthsci_ast::Compiler::Interpreter,
        earthsci_ast::Compiler::Native,
    ] {
        let msg = messages("f32_key_not_representable.esm", compiler);
        assert!(msg.contains("key_precision_insufficient"), "{msg}");
        assert!(msg.contains("sccA") && msg.contains("2265007010"), "{msg}");
    }
}

#[test]
fn fixed_provider_key_is_checked_before_rounding_without_build_pipeline() {
    use earthsci_ast::provider::{DataProvider, ProviderError};
    use earthsci_ast::{Compiler, ProblemOptions, Rhs, esm_problem};
    use serde_json::{Value, json};

    struct Fixed(f64);
    impl DataProvider for Fixed {
        fn sample(&mut self) -> Result<ndarray::ArrayD<f64>, ProviderError> {
            Ok(ndarray::arr1(&[self.0]).into_dyn())
        }
    }

    let mut doc: Value = serde_json::from_str(
        &std::fs::read_to_string(fixture("f32_key_not_representable.esm")).unwrap(),
    )
    .unwrap();
    let model = &mut doc["models"]["K"];
    for key in ["sccA", "sccB"] {
        model["variables"][key]["shape"] = json!(["one"]);
        model["variables"][key]["default"] = json!(0.0);
    }
    model["equations"][0]["rhs"]["expr"]["args"][0]["args"] = json!([
        {"op": "index", "args": ["sccA", "i"]},
        {"op": "index", "args": ["sccB", "i"]}
    ]);
    let error = esm_problem(
        &doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Interpreter),
            rhs: Rhs::Always,
            providers: [
                (
                    "sccA".into(),
                    Box::new(Fixed(2_265_007_010.0)) as Box<dyn DataProvider>,
                ),
                (
                    "K.sccB".into(),
                    Box::new(Fixed(2_265_007_015.0)) as Box<dyn DataProvider>,
                ),
            ]
            .into(),
            ..Default::default()
        },
    )
    .expect_err("the fixed provider's raw sample should be refused");
    let message = error.to_string();
    assert!(
        message.contains("key_precision_insufficient") && message.contains("sccA"),
        "{message}"
    );
}

/// A flat-offset subscript over small index sets can still reach past 2^24:
/// `layer * 200000 + c` over 1..100 x 1..200000 reaches 20 200 000. It is
/// refused naming the expression (CONFORMANCE_SPEC §5.18.1), though every
/// index set passes the extent check.
#[test]
fn a_subscript_whose_range_passes_two_to_the_24_is_refused() {
    for compiler in [
        earthsci_ast::Compiler::Interpreter,
        earthsci_ast::Compiler::Native,
    ] {
        let msg = messages("f32_flat_offset_subscript.esm", compiler);
        assert!(msg.contains("float32_unsupported"), "{msg}");
        assert!(msg.contains("200000"), "names the expression: {msg}");
    }
}

/// The same flat-offset subscript in a binary64 document, inside the equation
/// of a variable declared `"Float32"`: that equation, its subscripts included,
/// is evaluated in binary32, so the range bound applies there too
/// (CONFORMANCE_SPEC §5.18.1).
#[test]
fn a_binary32_variables_subscript_in_a_binary64_document_is_bounded() {
    for compiler in [
        earthsci_ast::Compiler::Interpreter,
        earthsci_ast::Compiler::Native,
    ] {
        let msg = messages("f32_per_variable_offset_subscript.esm", compiler);
        assert!(msg.contains("float32_unsupported"), "{msg}");
        assert!(msg.contains("200000"), "names the expression: {msg}");
    }
}

fn float32_gather(subscript: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "esm": "2.0.0", "metadata": {"name": "Float32Gather"},
        "domain": {"element_type": "Float64"},
        "index_sets": {
            "cells": {"kind": "interval", "size": 4},
            "samples": {"kind": "interval", "size": 2}
        },
        "models": {"M": {
            "variables": {
                "field": {"type": "parameter", "shape": ["cells"],
                          "element_type": "Float32", "default": [10, 20, 30, 40]},
                "gathered": {"type": "unknown", "shape": ["samples"], "element_type": "Float32"}
            },
            "equations": [{"lhs": "gathered", "rhs": {
                "op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "samples"}},
                "expr": {"op": "index", "args": ["field", subscript]}
            }}]
        }}
    })
}

#[test]
fn a_float32_gather_accepts_large_offsets_inside_a_float64_predicate() {
    use earthsci_ast::{ProblemOptions, Rhs, esm_problem, observed_field};
    use serde_json::json;
    let mut doc = float32_gather(json!({"op": "ifelse", "args": [
        {"op": "<", "args": [{"op": "+", "args": ["i", 16777216]}, "limit"]}, 1, 2
    ]}));
    doc["models"]["M"]["variables"]["limit"] =
        json!({"type": "parameter", "element_type": "Float64", "default": 16777218});

    for build_pipeline in [false, true] {
        let prob = esm_problem(
            &doc,
            (0.0, 0.0),
            ProblemOptions {
                build_pipeline,
                rhs: if build_pipeline {
                    Rhs::Auto
                } else {
                    Rhs::Always
                },
                ..Default::default()
            },
        )
        .unwrap();
        if build_pipeline {
            let gathered = observed_field(&prob, "M.gathered").unwrap();
            assert_eq!(gathered.as_slice().unwrap(), [10.0, 20.0]);
        }
    }
}

#[test]
fn a_float64_gather_checks_float32_subexpressions() {
    use earthsci_ast::{ProblemOptions, esm_problem};
    use serde_json::json;
    let mut doc = float32_gather(json!({"op": "ifelse", "args": [
        {"op": "<=", "args": [{"op": "+", "args": ["i", 16777216]}, "limit"]}, 1, 2
    ]}));
    let vars = &mut doc["models"]["M"]["variables"];
    vars["field"]["element_type"] = json!("Float64");
    vars["gathered"]["element_type"] = json!("Float64");
    vars["limit"] = json!({"type": "parameter", "element_type": "Float32", "default": 16777216});

    let err = esm_problem(
        &doc,
        (0.0, 0.0),
        ProblemOptions {
            build_pipeline: true,
            ..Default::default()
        },
    )
    .expect_err("the Float32 predicate can pick the wrong cell");
    assert_eq!(err.code(), Some("float32_unsupported"), "{err}");
}

#[test]
fn the_static_build_checks_float32_subscripts_before_evaluating_observeds() {
    use earthsci_ast::{ProblemOptions, esm_problem};
    use serde_json::json;
    let doc = float32_gather(json!({"op": "-", "args": [
        {"op": "+", "args": [{"op": "+", "args": ["i", 2]}, 16777216]}, 16777216
    ]}));
    let err = esm_problem(
        &doc,
        (0.0, 0.0),
        ProblemOptions {
            build_pipeline: true,
            ..Default::default()
        },
    )
    .expect_err("a static gather with a rounded index must be refused");
    assert_eq!(err.code(), Some("float32_unsupported"), "{err}");
}

#[test]
fn the_static_build_checks_gathers_where_an_operator_reads_them() {
    use earthsci_ast::{ProblemOptions, esm_problem, observed_field};
    use serde_json::json;
    let bad_subscript = json!({"op": "-", "args": [
        {"op": "+", "args": [{"op": "+", "args": ["i", 2]}, 16777216]}, 16777216
    ]});
    let mut doc = float32_gather(bad_subscript.clone());
    doc["esm"] = json!("2.6.0");
    let model = &mut doc["models"]["M"];
    let gather = &mut model["equations"][0]["rhs"]["expr"];
    *gather = json!({"op": "apply_operator", "args": [], "name": "read", "bindings": {
        "unused": gather.clone(), "f": "field", "i": "i"
    }});
    model["operators"]["read"] = json!({"params": ["unused", "f", "i"], "body": 7});
    let build = |doc: &serde_json::Value, build_pipeline| {
        esm_problem(
            doc,
            (0.0, 0.0),
            ProblemOptions {
                build_pipeline,
                ..Default::default()
            },
        )
    };
    for build_pipeline in [false, true] {
        let prob = build(&doc, build_pipeline).unwrap();
        let field = observed_field(&prob, "M.gathered").unwrap();
        assert_eq!(field.as_slice().unwrap(), [7.0, 7.0]);
    }

    for body in [
        json!("unused"),
        json!({"op": "index", "args": ["f", bad_subscript]}),
    ] {
        doc["models"]["M"]["operators"]["read"]["body"] = body;
        for build_pipeline in [false, true] {
            let err =
                build(&doc, build_pipeline).expect_err("a live gather must be checked at its read");
            assert_eq!(err.code(), Some("float32_unsupported"), "{err}");
        }
    }
}

fn derived_gather_doc() -> serde_json::Value {
    use serde_json::json;
    json!({
        "esm": "2.6.0", "metadata": {"name": "DerivedGather"},
        "domain": {"element_type": "Float32"},
        "index_sets": {
            "cells": {"kind": "interval", "size": 4},
            "rows": {"kind": "interval", "size": 2},
            "members": {"kind": "derived", "from_faq": "member_set"}
        },
        "models": {"M": {
            "variables": {
                "field": {"type": "parameter", "shape": ["cells"], "default": [10, 20, 30, 40]},
                "present": {"type": "unknown", "shape": ["members"]},
                "total": {"type": "unknown"}
            },
            "operators": {"read": {"params": ["f", "i"], "body": {
                "op": "index", "args": ["f", {"op": "+", "args": ["i", 2]}]
            }}},
            "equations": [
                {"lhs": {"op": "index", "args": ["present", "e"]}, "rhs": {
                    "op": "faq", "id": "member_set", "args": [], "distinct": true,
                    "semiring": "bool_and_or", "output_idx": ["e"], "ranges": {"j": {"from": "rows"}},
                    "key": "j", "expr": {"op": "true", "args": []}
                }},
                {"lhs": "total", "rhs": {
                    "op": "faq", "args": [], "output_idx": [], "ranges": {"i": {"from": "members"}},
                    "expr": {"op": "apply_operator", "args": [], "name": "read",
                             "bindings": {"f": "field", "i": "i"}}
                }}
            ]
        }}
    })
}

fn build_derived_gather(
    doc: &serde_json::Value,
) -> Result<earthsci_ast::EsmProblem, earthsci_ast::SimulateError> {
    earthsci_ast::esm_problem(
        doc,
        (0.0, 0.0),
        earthsci_ast::ProblemOptions {
            compiler: Some(earthsci_ast::Compiler::Interpreter),
            ..Default::default()
        },
    )
}

fn rounded_gather_subscript() -> serde_json::Value {
    serde_json::json!({
        "op": "-", "args": [
            {"op": "+", "args": [{"op": "+", "args": ["i", 2]}, 16777216]}, 16777216
        ]
    })
}

#[test]
fn algebraic_faq_preserves_an_empty_contraction() {
    use earthsci_ast::{Compiler, ProblemOptions, esm_problem, observed_field};
    use serde_json::json;
    let mut doc = float32_gather(rounded_gather_subscript());
    let eq = &mut doc["models"]["M"]["equations"][0];
    eq["lhs"] = json!({
        "op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": [1, 2]},
        "expr": {"op": "index", "args": ["gathered", "i"]}
    });
    eq["rhs"]["ranges"] = json!({"i": [1, 2], "j": [1, 0]});

    for lo in [1, 2] {
        let eqs = &mut doc["models"]["M"]["equations"];
        eqs[0]["lhs"]["ranges"]["i"] = json!([lo, 2]);
        eqs[0]["rhs"]["ranges"]["i"] = json!([lo, 2]);
        // The cells below `lo` are written by their own equation, so the
        // equations cover `gathered` exactly once (esm-spec §4.9.4).
        let eqs = eqs.as_array_mut().unwrap();
        eqs.truncate(1);
        if lo > 1 {
            eqs.push(json!({
                "lhs": {"op": "index", "args": ["gathered", 1]}, "rhs": 0.0
            }));
        }
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            let prob = esm_problem(
                &doc,
                (0.0, 0.0),
                ProblemOptions {
                    compiler: Some(compiler),
                    ..Default::default()
                },
            )
            .expect("an empty contraction performs no gather");
            let gathered = observed_field(&prob, "M.gathered").unwrap();
            assert_eq!(gathered.as_slice().unwrap(), [0.0, 0.0]);
        }
    }
}

#[test]
fn operator_gathers_are_checked_over_materialized_derived_ranges() {
    use earthsci_ast::observed_field;
    use serde_json::json;
    let mut doc = derived_gather_doc();
    let prob = build_derived_gather(&doc).expect("the exact gather can read both derived members");
    let total = observed_field(&prob, "M.total").unwrap();
    assert_eq!(total.as_slice().unwrap(), [70.0]);

    doc["models"]["M"]["operators"]["read"]["body"]["args"][1] = rounded_gather_subscript();
    let err = build_derived_gather(&doc).expect_err("binary32 can round cell 3 to cell 4");
    assert_eq!(err.code(), Some("float32_unsupported"), "{err}");

    doc["models"]["M"]["equations"][0]["rhs"]["filter"] = json!({"op": "false", "args": []});
    let prob = build_derived_gather(&doc).expect("an empty derived range performs no gather");
    let total = observed_field(&prob, "M.total").unwrap();
    assert_eq!(total.as_slice().unwrap(), [0.0]);
}

#[test]
fn an_empty_derived_range_makes_the_entire_reduction_unreachable() {
    use earthsci_ast::observed_field;
    use serde_json::json;
    let mut doc = derived_gather_doc();
    doc["index_sets"]["other_members"] = json!({"kind": "derived", "from_faq": "other_set"});
    let model = &mut doc["models"]["M"];
    model["operators"]["read"]["body"]["args"][1] = rounded_gather_subscript();
    model["variables"]["other"] = json!({"type": "unknown", "shape": ["other_members"]});
    let mut producer = model["equations"][0].clone();
    producer["lhs"]["args"][0] = json!("other");
    producer["rhs"]["id"] = json!("other_set");
    producer["rhs"]["filter"] = json!({"op": "false", "args": []});
    model["equations"][1]["rhs"]["ranges"]["k"] = json!({"from": "other_members"});
    model["equations"].as_array_mut().unwrap().push(producer);

    for gather_axis in ["members", "rows"] {
        let mut doc = doc.clone();
        let equations = &mut doc["models"]["M"]["equations"];
        equations[1]["rhs"]["ranges"]["i"]["from"] = json!(gather_axis);
        let prob = build_derived_gather(&doc).expect("the Cartesian product is empty");
        let total = observed_field(&prob, "M.total").unwrap();
        assert_eq!(total.as_slice().unwrap(), [0.0]);

        doc["models"]["M"]["equations"][2]["rhs"]["filter"] = json!({"op": "true", "args": []});
        let err = build_derived_gather(&doc).expect_err("a nonempty product reaches the gather");
        assert_eq!(err.code(), Some("float32_unsupported"), "{err}");
    }
}

#[test]
fn explicit_initial_conditions_check_gathers_over_materialized_derived_ranges() {
    use earthsci_ast::initial_state;
    use serde_json::json;
    let mut doc = derived_gather_doc();
    let model = &mut doc["models"]["M"];
    let mut sum = model["equations"][1]["rhs"].take();
    sum["expr"]["bindings"]["f"] = json!("f");
    model["operators"]["sum_members"] = json!({"params": ["f"], "body": sum});
    model["equations"][1] = json!({
        "lhs": {"op": "ic", "args": ["total"]},
        "rhs": {"op": "apply_operator", "args": [], "name": "sum_members",
                "bindings": {"f": "field"}}
    });
    model["equations"].as_array_mut().unwrap().push(json!({
        "lhs": {"op": "D", "args": ["total"], "wrt": "t"}, "rhs": 0
    }));
    let prob = build_derived_gather(&doc).expect("the exact gather can seed the state");
    assert_eq!(initial_state(&prob).unwrap(), [70.0]);

    doc["models"]["M"]["operators"]["read"]["body"]["args"][1] = rounded_gather_subscript();
    let err = build_derived_gather(&doc).expect_err("the initializer can read the wrong cell");
    assert_eq!(err.code(), Some("float32_unsupported"), "{err}");
}

#[test]
fn explicit_initial_conditions_use_materialized_output_bounds() {
    use earthsci_ast::initial_state;
    use serde_json::json;
    let mut doc = derived_gather_doc();
    let model = &mut doc["models"]["M"];
    model["variables"]["total"] = json!({"type": "unknown", "shape": ["cells"], "default": 0});
    // Cell k takes the element that member k reads, so the sum over the derived
    // range `i` has one term.
    model["equations"][1]["lhs"] = json!({"op": "ic", "args": ["total"]});
    let rhs = &mut model["equations"][1]["rhs"];
    rhs["output_idx"] = json!(["k"]);
    rhs["ranges"]["k"] = json!([1, 2]);
    rhs["filter"] = json!({"op": "==", "args": ["i", "k"]});
    model["equations"].as_array_mut().unwrap().push(json!({
        "lhs": {"op": "D", "args": ["total"], "wrt": "t"}, "rhs": 0
    }));

    let prob = build_derived_gather(&doc).expect("the derived range initializes two cells");
    assert_eq!(initial_state(&prob).unwrap(), [30.0, 40.0, 0.0, 0.0]);
}

/// The derived-gather document with `total` over `cells` initialized on its
/// first two cells by `cell` (an expression of the output index `i`), and a
/// second state `v` it may name.
fn partial_ic_doc(cell: serde_json::Value) -> serde_json::Value {
    use serde_json::json;
    let mut doc = derived_gather_doc();
    let model = &mut doc["models"]["M"];
    model["variables"]["total"] = json!({"type": "unknown", "shape": ["cells"], "default": 0});
    model["variables"]["v"] = json!({"type": "unknown", "shape": ["cells"], "default": 1});
    model["operators"]["seven"] = json!({"params": ["unused"], "body": 7});
    model["equations"][1] = json!({
        "lhs": {"op": "ic", "args": ["total"]},
        "rhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": [1, 2]},
                "expr": cell}
    });
    model["equations"].as_array_mut().unwrap().extend([
        json!({"lhs": {"op": "D", "args": ["total"], "wrt": "t"}, "rhs": 0}),
        json!({"lhs": {"op": "D", "args": ["v"], "wrt": "t"}, "rhs": 0}),
    ]);
    doc
}

fn solve_direct(
    doc: &serde_json::Value,
) -> Result<earthsci_ast::Solution, earthsci_ast::SimulateError> {
    use earthsci_ast::{load_string, simulate_array::ArrayCompiled};
    let file = load_string(&doc.to_string()).unwrap();
    ArrayCompiled::from_file(&file).unwrap().solve(
        (0.0, 0.0),
        &Default::default(),
        &Default::default(),
        &SolveOptions::default(),
    )
}

#[test]
fn partial_initial_conditions_cannot_read_state_in_the_direct_array_solver() {
    use serde_json::json;
    let doc = partial_ic_doc(json!({"op": "index", "args": ["v", "i"]}));
    let err = solve_direct(&doc).expect_err("a partial initial condition cannot read a state");
    assert_eq!(err.code(), Some("ic_reads_state"), "{err}");
}

/// A state named only in a binding the operator's body never reads is no read
/// of it: the call is `7`.
#[test]
fn partial_initial_conditions_may_bind_a_state_to_an_unread_operator_parameter() {
    use earthsci_ast::initial_state;
    use serde_json::json;
    let doc = partial_ic_doc(json!({
        "op": "apply_operator", "args": [], "name": "seven",
        "bindings": {"unused": {"op": "index", "args": ["v", "i"]}}
    }));
    solve_direct(&doc).expect("the call reads no state");
    let prob = build_derived_gather(&doc).expect("the call reads no state");
    let names = prob.state_variable_names();
    let total: Vec<f64> = names
        .iter()
        .zip(initial_state(&prob).unwrap())
        .filter(|(n, _)| n.starts_with("M.total"))
        .map(|(_, x)| x)
        .collect();
    assert_eq!(total, [7.0, 7.0, 0.0, 0.0]);
}

#[test]
fn solved_initialization_checks_gathers_over_materialized_derived_ranges() {
    use earthsci_ast::initial_state;
    use serde_json::json;
    let mut doc = derived_gather_doc();
    let model = &mut doc["models"]["M"];
    model["variables"]["offset"] = json!({"type": "unknown", "default": 0});
    let sum = model["equations"][1]["rhs"].take();
    model["equations"].as_array_mut().unwrap().extend([
        json!({"lhs": {"op": "D", "args": ["total"], "wrt": "t"}, "rhs": 0}),
        json!({"lhs": {"op": "D", "args": ["offset"], "wrt": "t"}, "rhs": 0}),
    ]);
    model["equations"][1] = json!({
        "lhs": {"op": "ic", "args": ["total"]},
        "rhs": {"op": "+", "args": [{"op": "ic", "args": ["offset"]}, sum]}
    });
    let prob = build_derived_gather(&doc).expect("the exact gather can seed the state");
    let slot = prob
        .state_variable_names()
        .iter()
        .position(|name| name == "M.total")
        .unwrap();
    assert_eq!(initial_state(&prob).unwrap()[slot], 70.0);

    doc["models"]["M"]["operators"]["read"]["body"]["args"][1] = rounded_gather_subscript();
    let err = build_derived_gather(&doc).expect_err("the initializer can read the wrong cell");
    assert_eq!(err.code(), Some("float32_unsupported"), "{err}");
}

/// A key that reaches `==` only through arithmetic, `(sccA + 0) == sccB`, is
/// refused as a direct operand is (esm-spec §11.3.3 P8): binary32 rounds
/// 2265007010 to 2265007104, which is `sccB`. `sccB` is representable, so the
/// refusal names `sccA`.
#[test]
fn a_key_reaching_an_equality_through_arithmetic_is_refused() {
    assert_eq!(f64::from(2_265_007_010.0_f64 as f32), 2_265_007_104.0);
    for compiler in [
        earthsci_ast::Compiler::Interpreter,
        earthsci_ast::Compiler::Native,
    ] {
        let msg = messages("f32_key_through_arithmetic.esm", compiler);
        assert!(msg.contains("key_precision_insufficient"), "{msg}");
        assert!(
            msg.contains("K.sccA") && msg.contains("2265007010"),
            "{msg}"
        );
    }
}

fn operator_key_doc() -> serde_json::Value {
    use serde_json::{Value, json};
    let mut doc: Value = serde_json::from_str(include_str!(
        "fixtures/precision/f32_key_through_arithmetic.esm"
    ))
    .unwrap();
    doc["esm"] = json!("2.6.0");
    let model = &mut doc["models"]["K"];
    model["operators"] = json!({"matches_code": {"params": ["a", "b"], "body": {
        "op": "==", "args": [{"op": "+", "args": ["a", 0]}, "b"]
    }}});
    model["equations"][0]["rhs"]["expr"]["args"][0] = json!({
        "op": "apply_operator", "args": [], "name": "matches_code",
        "bindings": {"a": "sccA", "b": "sccB"}
    });
    doc
}

#[test]
fn a_key_reaching_an_equality_inside_an_operator_is_refused() {
    use earthsci_ast::{ProblemOptions, esm_problem};
    let doc = operator_key_doc();
    let err = esm_problem(&doc, (0.0, 0.0), ProblemOptions::default())
        .expect_err("an inexact key bound to an operator comparison must be refused");
    assert_eq!(err.code(), Some("key_precision_insufficient"), "{err}");
    assert!(err.to_string().contains("K.sccA"), "{err}");
}

#[test]
fn operator_keys_are_checked_only_in_the_selected_model() {
    use earthsci_ast::{ProblemOptions, esm_problem, observed_field};
    use serde_json::json;
    let mut doc = operator_key_doc();
    doc["models"]["A"] = json!({
        "variables": {"result": {"type": "unknown"}},
        "equations": [{"lhs": "result", "rhs": 7}]
    });
    let build = |doc: &serde_json::Value, model_name: Option<&str>| {
        esm_problem(
            doc,
            (0.0, 0.0),
            ProblemOptions {
                model_name: model_name.map(str::to_string),
                build_pipeline: true,
                ..Default::default()
            },
        )
    };
    let prob = build(&doc, Some("A")).unwrap();
    let result = observed_field(&prob, "A.result").unwrap();
    assert_eq!(result.as_slice().unwrap(), [7.0]);
    for selected in [Some("K"), None] {
        let err = build(&doc, selected).expect_err("K's key must still be checked when K is built");
        assert_eq!(err.code(), Some("key_precision_insufficient"), "{err}");
    }
    doc["models"]["A"] = json!({
        "variables": {"p": {"type": "parameter", "default": 7}}, "equations": []
    });
    let err = build(&doc, Some("A")).expect_err("the full-document fallback reads K's key");
    assert_eq!(err.code(), Some("key_precision_insufficient"), "{err}");
}

#[test]
fn the_whole_document_fallback_checks_the_raw_parameter_override() {
    use earthsci_ast::{ProblemOptions, esm_problem, observed_field};
    use serde_json::json;
    let doc = json!({
        "esm": "2.0.0", "metadata": {"name": "FallbackKey"},
        "domain": {"element_type": "Float32"},
        "models": {
            "A": {"variables": {"code": {"type": "parameter", "default": 0}}, "equations": []},
            "B": {
                "variables": {"matches": {"type": "unknown"}},
                "equations": [{"lhs": "matches", "rhs": {
                    "op": "ifelse", "args": [{"op": "==", "args": ["A.code", 2265007104_i64]}, 1, 0]
                }}]
            }
        }
    });
    let build = |code| {
        esm_problem(
            &doc,
            (0.0, 0.0),
            ProblemOptions {
                model_name: Some("A".into()),
                build_pipeline: true,
                p: [("A.code".into(), code)].into(),
                ..Default::default()
            },
        )
    };
    let prob = build(2_265_007_104.0).expect("an exactly representable override is valid");
    let matches = observed_field(&prob, "B.matches").unwrap();
    assert_eq!(matches.as_slice().unwrap(), [1.0]);

    let err = build(2_265_007_010.0).expect_err("the fallback reads the inexact override");
    assert_eq!(err.code(), Some("key_precision_insufficient"), "{err}");
    let message = err.to_string();
    assert!(
        message.contains("A.code") && message.contains("2265007010"),
        "{message}"
    );
}

#[test]
fn the_whole_document_fallback_checks_the_raw_array_it_reads() {
    use earthsci_ast::{ProblemOptions, esm_problem, observed_field};
    use ndarray::arr1;
    use serde_json::json;
    let doc = json!({
        "esm": "2.0.0", "metadata": {"name": "FallbackArrayKey"},
        "domain": {"element_type": "Float32"},
        "index_sets": {"rows": {"kind": "interval", "size": 1}},
        "models": {
            "A": {"variables": {"codes": {
                "type": "parameter", "shape": ["rows"], "default": [0]
            }}, "equations": []},
            "B": {
                "variables": {"codes": {"type": "parameter", "shape": ["rows"], "default": [0]},
                              "matches": {"type": "unknown"}},
                "equations": [{"lhs": "matches", "rhs": {
                    "op": "ifelse", "args": [{"op": "==", "args": [
                        {"op": "index", "args": ["A.codes", 1]}, 2265007104_i64
                    ]}, 1, 0]
                }}]
            }
        }
    });
    let build = |doc: &serde_json::Value, key: &str, code| {
        esm_problem(
            doc,
            (0.0, 0.0),
            ProblemOptions {
                model_name: Some("A".into()),
                build_pipeline: true,
                const_arrays: [(key.into(), arr1(&[code]).into_dyn())].into(),
                ..Default::default()
            },
        )
    };
    for key in ["A.codes", "codes"] {
        let prob = build(&doc, key, 2_265_007_104.0).expect("the exact key is valid");
        let matches = observed_field(&prob, "B.matches").unwrap();
        assert_eq!(matches.as_slice().unwrap(), [1.0]);

        let err =
            build(&doc, key, 2_265_007_010.0).expect_err("the bound array holds an inexact key");
        assert_eq!(err.code(), Some("key_precision_insufficient"), "{err}");
        let message = err.to_string();
        assert!(
            message.contains("A.codes") && message.contains("2265007010"),
            "{message}"
        );
    }
    let mut dynamic = doc;
    let model = &mut dynamic["models"]["B"];
    model["variables"]["x"] = json!({"type": "unknown", "default": 0});
    model["equations"].as_array_mut().unwrap().push(json!({
        "lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": 0
    }));
    let prob = build(&dynamic, "A.codes", 2_265_007_010.0)
        .expect("the static fallback cannot evaluate B when it has state");
    assert!(observed_field(&prob, "B.matches").is_err());
}

/// Key columns are matched by fully scoped name (esm-spec §11.3.3 P8). `K.scc`
/// and `K.codes` are keys; `Q.scc` and `Q.codes` share their bare names and
/// are not. Unrepresentable host values for Q's — a scalar parameter, and an
/// array that also reaches the source-data check where it is rounded on
/// ingress — build, whether the whole document is built or Q alone; the same
/// values for K's are refused.
#[test]
fn a_same_named_variable_of_another_model_is_not_a_key() {
    use earthsci_ast::{ProblemOptions, esm_problem};
    use ndarray::{ArrayD, IxDyn};
    let file = load_path(fixture("f32_key_name_in_other_model.esm")).expect("fixture parses");
    let results = run("f32_key_name_in_other_model.esm");
    assert_eq!(results.len(), 2, "{results:?}");
    for r in results {
        assert!(r.passed, "{r:?}");
    }
    let code = 2_265_007_010.0;
    let array = || ArrayD::from_elem(IxDyn(&[1]), code);
    let build = |model: Option<&str>, p: &[(&str, f64)], arrays: &[&str]| {
        esm_problem(
            &file,
            (0.0, 0.0),
            ProblemOptions {
                model_name: model.map(str::to_string),
                p: p.iter().map(|(k, v)| ((*k).to_string(), *v)).collect(),
                const_arrays: arrays.iter().map(|k| ((*k).to_string(), array())).collect(),
                ..Default::default()
            },
        )
        .err()
        .map(|e| e.to_string())
    };
    for (model, p, arrays) in [
        (None, vec![("Q.scc", code)], vec!["Q.codes"]),
        (Some("Q"), vec![("scc", code)], vec!["codes"]),
    ] {
        assert_eq!(
            build(model, &p, &arrays),
            None,
            "{model:?}: Q's variables are not keys"
        );
    }
    for (model, p, arrays, key) in [
        (None, vec![("K.scc", code)], vec![], "K.scc"),
        (None, vec![], vec!["K.codes"], "K.codes"),
        (Some("K"), vec![("scc", code)], vec![], "K.scc"),
    ] {
        let e = build(model, &p, &arrays).expect("an unrepresentable key is refused");
        assert!(
            e.contains("key_precision_insufficient") && e.contains(key),
            "{model:?} {key}: {e}"
        );
    }
}

#[test]
fn the_dynamic_rhs_checks_the_qualified_scalar_override() {
    use earthsci_ast::{ProblemOptions, esm_problem};
    use serde_json::json;

    let doc = json!({
        "esm": "2.0.0", "metadata": {"name": "DynamicKeyOverride"},
        "domain": {"element_type": "Float32"},
        "models": {"M": {
            "variables": {
                "code": {"type": "parameter", "default": 0},
                "x": {"type": "unknown", "default": 0}
            },
            "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": {
                "op": "ifelse", "args": [{"op": "==", "args": ["code", 2265007104_i64]}, 1, 0]
            }}]
        }}
    });
    for model_name in [None, Some("M".into())] {
        let result = esm_problem(
            &doc,
            (0.0, 1.0),
            ProblemOptions {
                model_name,
                build_pipeline: true,
                p: [("code".into(), 0.0), ("M.code".into(), 2_265_007_010.0)].into(),
                ..Default::default()
            },
        );
        let err = result.expect_err("the RHS reads the inexact qualified override");
        assert_eq!(err.code(), Some("key_precision_insufficient"), "{err}");
    }
}

#[test]
fn float32_key_overrides_follow_build_routing() {
    use earthsci_ast::{ProblemOptions, esm_problem, observed_field};
    use serde_json::json;

    let mut doc = json!({
        "esm": "2.0.0", "metadata": {"name": "KeyOverrideRouting"},
        "domain": {"element_type": "Float32"},
        "models": {
            "K": {
                "variables": {
                    "sccA": {"type": "parameter", "default": 0},
                    "matches": {"type": "unknown"}
                },
                "equations": [{"lhs": "matches", "rhs": {
                    "op": "ifelse", "args": [{"op": "==", "args": ["sccA", 2265007104_i64]}, 1, 0]
                }}]
            },
            "Q": {
                "variables": {"sccA": {"type": "unknown"}},
                "equations": [{"lhs": "sccA", "rhs": 0}]
            }
        }
    });
    for build_pipeline in [false, true] {
        let build = |p: &[(&str, f64)]| {
            esm_problem(
                &doc,
                (0.0, 0.0),
                ProblemOptions {
                    p: p.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
                    build_pipeline,
                    ..Default::default()
                },
            )
        };
        let inexact = 2_265_007_010.0;
        let exact = 2_265_007_104.0;
        let err = build(&[("sccA", inexact)]).expect_err("the bare override supplies K.sccA");
        assert_eq!(err.code(), Some("key_precision_insufficient"), "{err}");
        let prob = build(&[("sccA", inexact), ("K.sccA", exact)])
            .expect("the qualified override wins in the whole document");
        assert_eq!(
            observed_field(&prob, "K.matches")
                .unwrap()
                .as_slice()
                .unwrap(),
            [1.0]
        );
    }

    doc["index_sets"] = json!({"rows": {"kind": "interval", "size": 1}});
    let model = &mut doc["models"]["K"];
    model["variables"]["sccA"]["shape"] = json!(["rows"]);
    model["variables"]["x"] = json!({"type": "unknown", "default": 0});
    model["equations"][0]["rhs"]["args"][0]["args"][0] =
        json!({"op": "index", "args": ["sccA", 1]});
    model["equations"].as_array_mut().unwrap().push(json!({
        "lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "matches"
    }));
    let build = |arrays: &[(&str, f64)]| {
        esm_problem(
            &doc,
            (0.0, 1.0),
            ProblemOptions {
                const_arrays: arrays
                    .iter()
                    .map(|(k, v)| (k.to_string(), ndarray::arr1(&[*v]).into_dyn()))
                    .collect(),
                ..Default::default()
            },
        )
    };
    let err = build(&[("sccA", 2_265_007_010.0)]).expect_err("the bare array supplies K.sccA");
    assert_eq!(err.code(), Some("key_precision_insufficient"), "{err}");
    let prob = build(&[("sccA", 2_265_007_010.0), ("K.sccA", 2_265_007_104.0)])
        .expect("the inline array binding uses the qualified override");
    let sol = earthsci_ast::solve(&prob, &SolveOptions::default()).unwrap();
    assert!((sol.get("K.x").unwrap().last().unwrap() - 1.0).abs() < 1e-6);
}

/// A host value is checked at the variable the build routes it to (esm-spec
/// §11.3.3 P8). `K.sccA` is a scalar key and `Q.sccA` an observed of the same
/// bare name: a scalar override reaches only parameters, so bare `sccA` is
/// `K.sccA`'s value and not ambiguous. An exact `K.sccA` beside it wins, and
/// the shadowed bare value is never read.
#[test]
fn a_scalar_key_override_is_checked_where_the_build_routes_it() {
    use earthsci_ast::{ProblemOptions, esm_problem, observed_field};
    use serde_json::json;
    let doc = json!({
        "esm": "2.0.0", "metadata": {"name": "RoutedScalarKey"},
        "domain": {"element_type": "Float32"},
        "models": {
            "K": {
                "variables": {"sccA": {"type": "parameter", "default": 7},
                              "matches": {"type": "unknown"}},
                "equations": [{"lhs": "matches", "rhs": {
                    "op": "ifelse", "args": [{"op": "==", "args": ["sccA", 2265007104_i64]}, 1, 0]
                }}]
            },
            "Q": {
                "variables": {"sccA": {"type": "unknown"}},
                "equations": [{"lhs": "sccA", "rhs": 1}]
            }
        }
    });
    let build = |p: &[(&str, f64)]| {
        esm_problem(
            &doc,
            (0.0, 0.0),
            ProblemOptions {
                p: p.iter().map(|(k, v)| ((*k).to_string(), *v)).collect(),
                ..Default::default()
            },
        )
    };
    let (exact, inexact) = (2_265_007_104.0, 2_265_007_010.0);
    for p in [
        vec![("sccA", exact)],
        vec![("K.sccA", exact), ("sccA", inexact)],
    ] {
        let prob = build(&p).unwrap_or_else(|e| panic!("{p:?} reads an exact key: {e}"));
        let matches = observed_field(&prob, "K.matches").unwrap();
        assert_eq!(matches.as_slice().unwrap(), [1.0], "{p:?}");
    }
    for p in [
        vec![("sccA", inexact)],
        vec![("K.sccA", inexact), ("sccA", exact)],
    ] {
        let err = build(&p).expect_err("the routed override is an inexact key");
        assert_eq!(
            err.code(),
            Some("key_precision_insufficient"),
            "{p:?}: {err}"
        );
        let message = err.to_string();
        assert!(
            message.contains("K.sccA") && message.contains("2265007010"),
            "{p:?}: {message}"
        );
    }
}

/// One document, two element types: the quantities round per operation in
/// binary32 while the keys stay exact through ingress, through
/// `floor(scc/1000)*1000`, and through an equality that binary32 would make two
/// codes ten apart pass.
#[test]
fn a_binary64_variable_in_a_float32_document_stays_exact() {
    let results = run("f32_per_variable_element_type.esm");
    assert_eq!(results.len(), 4, "four assertions: {results:?}");
    for r in &results {
        assert!(r.passed, "{}: {}", r.variable, r.message);
    }
    let by_var = |v: &str| -> f64 {
        results
            .iter()
            .find(|r| r.variable == v)
            .and_then(|r| r.actual)
            .unwrap_or_else(|| panic!("no actual for {v}: {results:?}"))
    };
    // Bits, not tolerances. 2260007005 and 2260007000 are exactly
    // representable in binary64 and in NEITHER case in binary32, whose nearest
    // value to both is 2260006912.
    assert_eq!(by_var("keyEcho").to_bits(), 2_260_007_005.0_f64.to_bits());
    assert_eq!(by_var("keyBucket").to_bits(), 2_260_007_000.0_f64.to_bits());
    // Sanity, so the two assertions above cannot pass by accident: binary32
    // holds NEITHER key, and rounds both to the same value — which is what
    // makes a document-wide Float32 merge them.
    assert_eq!(2_260_007_005.0_f64 as f32 as f64, 2_260_006_912.0);
    assert_eq!(2_260_007_000.0_f64 as f32 as f64, 2_260_006_912.0);
    // The binary32 quantity in the same document is untouched by the presence
    // of binary64 variables beside it.
    assert_eq!(
        by_var("quant").to_bits(),
        (0.99999994_f32 as f64).to_bits(),
        "declaring some variables Float64 must not make the Float32 ones more accurate"
    );
    // The tape runs each instruction at its own precision, so `native` gives
    // the same four values, bit for bit.
    let native = run_with(
        "f32_per_variable_element_type.esm",
        earthsci_ast::Compiler::Native,
    );
    assert_eq!(native.len(), results.len());
    for (n, r) in native.iter().zip(&results) {
        assert_eq!(n.variable, r.variable);
        assert!(n.passed, "native {}: {}", n.variable, n.message);
        assert_eq!(
            n.actual.map(f64::to_bits),
            r.actual.map(f64::to_bits),
            "native {} disagrees with the interpreter",
            n.variable
        );
    }
}

/// The guard. An operator whose operands carry different declared element types
/// is refused, naming BOTH variables — never resolved by a widest-operand rule,
/// because every resolution is a silent answer to a question only the author
/// can settle. (The unit test next to the pass covers the shape of the walk;
/// this one pins that a DOCUMENT carrying the mix does not build.)
#[test]
fn mixing_element_types_under_one_operator_is_refused() {
    let results = run("f32_mixed_element_types.esm");
    assert!(!results.is_empty(), "the document must report a failure");
    let msg = results
        .iter()
        .map(|r| r.message.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(msg.contains("mixed_element_type"), "{msg}");
    assert!(
        msg.contains("quant") && msg.contains("key"),
        "both operands: {msg}"
    );
    assert!(
        msg.contains("Float64") && msg.contains("Float32"),
        "both types: {msg}"
    );
}

/// A document that declares NO per-variable element type is untouched: the
/// inference pass does not run, no boundary marker is inserted, and the
/// per-variable table is empty (which is what every ingress site and the tape
/// gate branch on).
#[test]
fn a_document_without_overrides_is_inert() {
    use earthsci_ast::precision_infer::{annotated, env_of_file};
    for name in ["f32_per_op_rounding.esm", "f64_per_op_rounding.esm"] {
        let file = load_path(fixture(name)).expect("fixture parses");
        let env = env_of_file(&file).expect("env");
        assert!(
            env.variables.is_empty(),
            "{name} declares no per-variable element_type"
        );
        assert!(
            annotated(&file).expect("annotate").is_none(),
            "{name} must not even be cloned, let alone rewritten"
        );
    }
}
