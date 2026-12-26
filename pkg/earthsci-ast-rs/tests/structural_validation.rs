//! Structural validation error code tests
//!
//! Tests the structural validation logic that goes beyond JSON schema validation.

use earthsci_ast::*;

use crate::common;

/// Table-driven guard for invalid fixtures whose rejection is STRUCTURAL:
/// the contract in tests/invalid/expected_errors.json pins `schema_errors: []`
/// for each of them, so `load_string` must succeed and `validate()` must
/// report the pinned error code. A fixture that stops parsing is a hard
/// failure here — never a silent pass.
fn assert_fixture_structurally_rejected(name: &str, fixture: &str, code: StructuralErrorCode) {
    let esm_file = load_string(fixture).unwrap_or_else(|e| {
        panic!(
            "{name} must load (expected_errors.json pins schema_errors: [] for it), \
             but load_string failed: {e}"
        )
    });
    let result = validate(&esm_file);
    assert!(
        result.has_errors(),
        "expected {name} to fail structural validation"
    );
    assert!(
        result
            .structural_errors
            .iter()
            .any(|err| std::mem::discriminant(&err.code) == std::mem::discriminant(&code)),
        "expected {code} for {name}; got {:?}",
        result
            .structural_errors
            .iter()
            .map(|e| (e.code.to_string(), e.path.clone()))
            .collect::<Vec<_>>()
    );
}

/// Guard for fixtures the contract rejects at the SCHEMA layer
/// (`schema_errors` non-empty in tests/invalid/expected_errors.json):
/// `validate_text` must report every pinned (keyword, path), and the
/// document must be invalid.
fn assert_fixture_schema_rejected(name: &str, fixture: &str, pinned: &[(&str, &str)]) {
    let result = validate_text(fixture, None);
    assert!(!result.is_valid, "expected {name} to be invalid");
    for (keyword, path) in pinned {
        assert!(
            result
                .schema_errors
                .iter()
                .any(|e| e.keyword == *keyword && e.path == *path),
            "expected schema error ({keyword} @ {path}) for {name}; got {:?}",
            result
                .schema_errors
                .iter()
                .map(|e| (e.keyword.clone(), e.path.clone()))
                .collect::<Vec<_>>()
        );
    }
}

/// Guard for fixtures this binding rejects at LOAD time. `load_string` runs a
/// load-time structural layer (src/parse.rs, "Post-schema structural /
/// semantic validation") that gates whether a file parses at all, so these
/// fixtures never reach the typed `validate()` pass. The load error must name
/// the offending reference — a fixture that starts loading, or that fails for
/// an unrelated reason, is a hard failure.
fn assert_fixture_load_rejected(name: &str, fixture: &str, expected_fragments: &[&str]) {
    let err = match load_string(fixture) {
        Ok(_) => panic!("{name} must be rejected by load_string's load-time structural layer"),
        Err(e) => e.to_string(),
    };
    for fragment in expected_fragments {
        assert!(
            err.contains(fragment),
            "{name}: load error must mention {fragment:?}, got: {err}"
        );
    }
}

/// Test unknown variable reference error
#[test]
fn test_unknown_variable_reference() {
    assert_fixture_structurally_rejected(
        "unknown_variable_ref",
        include_str!("../../../tests/invalid/unknown_variable_ref.esm"),
        StructuralErrorCode::UndefinedVariable,
    );
}

/// A free name in an explicit initial condition's right-hand side that is not
/// a conventional coordinate (`x`, `y`, `z`, `lon`, `lat`, `lev`) is an
/// undefined variable, in a migrated `initialization_equations` entry too.
#[test]
fn test_undefined_variable_in_initialization_equation() {
    assert_fixture_structurally_rejected(
        "undefined_variable_in_initialization_equation",
        include_str!("../../../tests/invalid/undefined_variable_in_initialization_equation.esm"),
        StructuralErrorCode::UndefinedVariable,
    );
}

/// Test undefined species in reactions
#[test]
fn test_undefined_species() {
    let fixtures = [
        (
            "undefined_species",
            include_str!("../../../tests/invalid/undefined_species.esm"),
        ),
        (
            "undefined_species_in_substrates",
            include_str!("../../../tests/invalid/undefined_species_in_substrates.esm"),
        ),
        (
            "undefined_species_in_products",
            include_str!("../../../tests/invalid/undefined_species_in_products.esm"),
        ),
    ];

    for (name, fixture) in fixtures {
        assert_fixture_structurally_rejected(name, fixture, StructuralErrorCode::UndefinedSpecies);
    }
}

/// Test undefined parameter errors
#[test]
fn test_undefined_parameter() {
    let fixtures = [
        (
            "undefined_parameter",
            include_str!("../../../tests/invalid/undefined_parameter.esm"),
        ),
        (
            "undefined_parameter_simple_rate",
            include_str!("../../../tests/invalid/undefined_parameter_simple_rate.esm"),
        ),
        (
            "undefined_parameter_complex_rate",
            include_str!("../../../tests/invalid/undefined_parameter_complex_rate.esm"),
        ),
    ];

    for (name, fixture) in fixtures {
        assert_fixture_structurally_rejected(
            name,
            fixture,
            StructuralErrorCode::UndefinedParameter,
        );
    }
}

/// Test equation count mismatch
#[test]
fn test_equation_count_mismatch() {
    let fixtures = [
        (
            "equation_count_mismatch",
            include_str!("../../../tests/invalid/equation_count_mismatch.esm"),
        ),
        (
            "equation_count_mismatch_too_many_vars",
            include_str!("../../../tests/invalid/equation_count_mismatch_too_many_vars.esm"),
        ),
        (
            "equation_count_mismatch_too_many_equations",
            include_str!("../../../tests/invalid/equation_count_mismatch_too_many_equations.esm"),
        ),
    ];

    for (name, fixture) in fixtures {
        assert_fixture_structurally_rejected(
            name,
            fixture,
            StructuralErrorCode::EquationCountMismatch,
        );
    }
}

/// Test null reaction validation
#[test]
fn test_null_reaction() {
    let fixtures = [
        (
            "null_reaction",
            include_str!("../../../tests/invalid/null_reaction.esm"),
        ),
        (
            "null_reaction_explicit_nulls",
            include_str!("../../../tests/invalid/null_reaction_explicit_nulls.esm"),
        ),
    ];

    for (name, fixture) in fixtures {
        assert_fixture_structurally_rejected(name, fixture, StructuralErrorCode::NullReaction);
    }
}

/// Test that an `ic`-op equation inside a reaction system's
/// `constraint_equations` (spec §11.4.1) is SCHEMA-VALID but rejected
/// structurally with code `ic_in_reaction_system`. Matches the cross-language
/// contract in tests/invalid/expected_errors.json.
#[test]
fn test_ic_in_reaction_system() {
    let fixture = include_str!("../../../tests/invalid/ic_in_reaction_system.esm");

    // Schema-valid: load_string() must succeed (rejection is structural, not schema).
    let esm_file = load_string(fixture).expect("ic_in_reaction_system fixture should load");
    let validation_result = validate(&esm_file);
    assert!(validation_result.has_errors());

    let ic_errors: Vec<_> = validation_result
        .structural_errors
        .clone()
        .into_iter()
        .filter(|err| matches!(err.code, StructuralErrorCode::IcInReactionSystem))
        .collect();
    assert_eq!(
        ic_errors.len(),
        1,
        "expected one ic_in_reaction_system error, got {:?}",
        validation_result.structural_errors.clone()
    );
    let err = &ic_errors[0];
    assert_eq!(
        err.path,
        "/reaction_systems/Chemistry/constraint_equations/0"
    );
    assert_eq!(err.details["system"], "Chemistry");
    assert_eq!(err.details["species"], "O3");
    assert_eq!(err.details["constraint_equation_index"], 0);
}

/// A reaction system whose constraint_equations carry no `ic` op must not trip
/// the diagnostic (no false positives).
#[test]
fn test_reaction_system_non_ic_constraint_ok() {
    let json = r#"{
        "esm": "2.0.0",
        "metadata": {"name": "ok"},
        "reaction_systems": {
            "Chemistry": {
                "species": {"O3": {"units": "mol/mol", "default": 4.0e-8}},
                "parameters": {"k": {"units": "1/s", "default": 1.0e-3}},
                "reactions": [{
                    "id": "R1", "name": "O3_loss",
                    "substrates": [{"species": "O3", "stoichiometry": 1}],
                    "products": null, "rate": "k"
                }],
                "constraint_equations": [
                    {"lhs": "O3", "rhs": 4.0e-8}
                ]
            }
        }
    }"#;
    let esm_file = load_string(json).expect("fixture should load");
    let validation_result = validate(&esm_file);
    assert!(
        !validation_result
            .structural_errors
            .clone()
            .iter()
            .any(|err| matches!(err.code, StructuralErrorCode::IcInReactionSystem)),
        "unexpected ic_in_reaction_system false positive"
    );
}

/// An unknown that NO equation defines.
///
/// esm 1.0.0 removed the variable `expression` field and with it the
/// `missing_observed_expr` diagnostic: an observed unknown is DEFINED BY AN
/// EQUATION, so one with nothing defining it is not a malformed declaration but
/// an UNBALANCED SYSTEM (esm-spec 4.9.4). The defect these fixtures pin is
/// unchanged; only the reporting layer moved, and `missing_equations_for` keeps
/// their discriminating power by naming the very unknowns the removed code did.
#[test]
fn test_unknown_without_equation() {
    let fixtures = [
        (
            "unknown_without_equation",
            include_str!("../../../tests/invalid/unknown_without_equation.esm"),
        ),
        (
            "unknown_without_equation_single",
            include_str!("../../../tests/invalid/unknown_without_equation_single.esm"),
        ),
        (
            "unknown_without_equation_multiple",
            include_str!("../../../tests/invalid/unknown_without_equation_multiple.esm"),
        ),
    ];

    for (name, fixture) in fixtures {
        let esm_file = load_string(fixture).unwrap_or_else(|e| panic!("{name} must load: {e}"));
        let validation_result = validate(&esm_file);
        let finding = validation_result
            .structural_errors
            .iter()
            .find(|err| matches!(err.code, StructuralErrorCode::EquationCountMismatch))
            .unwrap_or_else(|| {
                panic!(
                    "Expected EquationCountMismatch for {name}: {:?}",
                    validation_result.structural_errors
                )
            });
        assert!(
            finding.details["missing_equations_for"].is_array(),
            "{name}: the finding must NAME the unknowns with no defining equation: {:?}",
            finding.details
        );
    }
}

/// Test unresolved scoped references.
///
/// This binding rejects an unresolvable coupling `from` reference at LOAD time
/// (after typing, with `validate`'s own finding), so `load_string` itself
/// fails and must carry the pinned code at the pinned pointer.
#[test]
fn test_unresolved_scoped_reference() {
    assert_fixture_load_rejected(
        "unresolved_scoped_ref",
        include_str!("../../../tests/invalid/unresolved_scoped_ref.esm"),
        &[
            "[unresolved_scoped_ref] /coupling/0/from",
            "'NonExistentSystem.T'",
        ],
    );
    assert_fixture_load_rejected(
        "unresolved_scoped_ref_missing_system",
        include_str!("../../../tests/invalid/unresolved_scoped_ref_missing_system.esm"),
        &[
            "[unresolved_scoped_ref] /coupling/0/from",
            "'NonExistentModel.MissingSubsystem.temperature'",
        ],
    );
    assert_fixture_load_rejected(
        "unresolved_scoped_ref_missing_variable",
        include_str!("../../../tests/invalid/unresolved_scoped_ref_missing_variable.esm"),
        &[
            "[unresolved_scoped_ref] /coupling/0/from",
            "'ModelB.nonexistent_variable'",
        ],
    );
    // A `data_sources` key is not a coupling endpoint or a scoped-name root
    // (esm-spec §8), so `Met.K` with `Met` a data source names nothing.
    assert_fixture_load_rejected(
        "variable_map_from_data_source",
        include_str!("../../../tests/invalid/variable_map_from_data_source.esm"),
        &["[unresolved_scoped_ref] /coupling/0/from", "'Met.K'"],
    );
    // …and the validator recovers the pinned `(code, path)` record from it.
    let result = validate_text(
        include_str!("../../../tests/invalid/variable_map_from_data_source.esm"),
        None,
    );
    assert!(!result.is_valid);
    assert!(
        result.structural_errors.iter().any(|e| {
            matches!(e.code, StructuralErrorCode::UnresolvedScopedRef)
                && e.path == "/coupling/0/from"
        }),
        "variable_map_from_data_source: expected unresolved_scoped_ref at /coupling/0/from, got {:?}",
        result
            .structural_errors
            .iter()
            .map(|e| (e.code.to_string(), e.path.clone()))
            .collect::<Vec<_>>()
    );
}

/// A coupling-library file's coupling edges name ROLES, not systems (esm-spec
/// §10.9), and the library holds no models by definition. The system-based check
/// therefore rejected every well-formed library — including EarthSciModels' own
/// `fastjx_superfast.esm` and `wildlandfire_behavior.esm` — so `load_string` must
/// accept one whose refs all name a declared role, and must still reject a role
/// that was never declared, at every §10.10.2 occurrence site rather than only
/// on a `variable_map` endpoint.
#[test]
fn test_coupling_library_refs_resolve_against_roles_not_systems() {
    let lib = r#"{
      "esm": "2.0.0",
      "metadata": {"name": "RoleScopedLib"},
      "coupling_roles": {
        "Source": {"description": "provides x"},
        "Sink": {"description": "consumes x"}
      },
      "coupling": [
        {"type": "variable_map", "from": "Source.x", "to": "Sink.x",
         "transform": "param_to_var"},
        {"type": "operator_compose", "systems": ["Source", "Sink"],
         "translate": {"Source.x": "Sink.x"}, "require_match": false}
      ]
    }"#;
    load_string(lib).expect("a coupling library with role-scoped refs must load");

    // A `variable_map` endpoint.
    let typo = lib.replace("\"to\": \"Sink.x\"", "\"to\": \"Snik.x\"");
    let err = load_string(&typo)
        .expect_err("a ref naming an undeclared role must be rejected")
        .to_string();
    for needle in ["coupling[0]", "'Snik'", "not a declared role"] {
        assert!(err.contains(needle), "error must name {needle}, got: {err}");
    }

    // A site the endpoint-only check could not see: `operator_compose.systems`.
    let typo2 = lib.replace(
        r#""systems": ["Source", "Sink"]"#,
        r#""systems": ["Ghost", "Sink"]"#,
    );
    let err2 = load_string(&typo2)
        .expect_err("an undeclared role in `systems` must be rejected too")
        .to_string();
    for needle in ["coupling[1]", "'Ghost'", "not a declared role"] {
        assert!(
            err2.contains(needle),
            "error must name {needle}, got: {err2}"
        );
    }
}

/// The shared corpus pins the standalone verdict too, not just an in-memory
/// document: `tests/coupling_libraries/rothermel_fuel.esm` must load and
/// `lib_unknown_role_edge.esm` must be rejected naming its undeclared role.
#[test]
fn test_coupling_library_corpus_validates_standalone() {
    let corpus = common::repo_fixture("coupling_libraries");
    // `full_surface_lib.esm` exercises every §10.10.2 occurrence site, so it is
    // what proves the shared walk raises no FALSE positive off `variable_map`.
    for name in [
        "rothermel_fuel.esm",
        "full_surface_lib.esm",
        "lib_role_in_faq_body.esm",
    ] {
        let good = std::fs::read_to_string(corpus.join(name)).unwrap();
        load_string(&good).unwrap_or_else(|e| panic!("{name} must load standalone: {e}"));
    }

    let bad = std::fs::read_to_string(corpus.join("lib_unknown_role_edge.esm")).unwrap();
    let err = load_string(&bad)
        .expect_err("lib_unknown_role_edge.esm must be rejected standalone")
        .to_string();
    assert!(
        err.contains("'Ghost'"),
        "error must name the role, got: {err}"
    );
}

#[test]
fn a_reaction_rate_with_incompatible_operands_fails_structural_validation() {
    let source = include_str!("../../../tests/invalid/units_reaction_rate_expression_mismatch.esm");
    let result = validate(&load_string(source).unwrap());
    let [error] = result.structural_errors.as_slice() else {
        panic!(
            "expected one dimensional finding: {:?}",
            result.structural_errors
        );
    };
    assert_eq!(error.path, "/reaction_systems/M/reactions/0");
    assert_eq!(error.code.as_str(), "unit_inconsistency");
}

#[test]
fn a_nested_reaction_rate_reports_its_dimensional_mismatch() {
    use serde_json::{Value, json};

    let source = include_str!("../../../tests/invalid/units_reaction_rate_expression_mismatch.esm");
    let mut doc: Value = serde_json::from_str(source).unwrap();
    let leaf = doc["reaction_systems"]["M"].take();
    let mut parent = leaf.clone();
    parent["reactions"][0]["rate"] = json!("k");
    let mut outer = parent.clone();
    outer["subsystems"] = json!({"Leaf": leaf});
    parent["subsystems"] = json!({"Outer": outer});
    doc["reaction_systems"]["M"] = parent;
    let result = validate(&load_string(&doc.to_string()).unwrap());
    assert!(
        result.structural_errors.iter().any(|error| {
            error.path == "/reaction_systems/M/subsystems/Outer/subsystems/Leaf/reactions/0"
                && error.code.as_str() == "unit_inconsistency"
        }),
        "{:?}",
        result.structural_errors
    );
}

/// Test event variable undeclared errors.
///
/// This binding rejects undeclared event variables at LOAD time (after
/// typing, with `validate`'s own finding), so `load_string` itself fails and
/// must name the undeclared variable at the pinned pointer.
///
/// `event_var_undeclared_condition.esm` is NOT here: expected_errors.json
/// pins it as a SCHEMA-layer rejection (its `continuous_events/0` lacks the
/// required `conditions` property) — see
/// `test_event_var_undeclared_condition_schema_rejected`.
#[test]
fn test_event_variable_undeclared() {
    assert_fixture_load_rejected(
        "event_var_undeclared",
        include_str!("../../../tests/invalid/event_var_undeclared.esm"),
        &[
            "[event_var_undeclared] /models/TestModel/continuous_events/0/affects/0/lhs",
            "'TestModel.undefined_velocity'",
        ],
    );
    assert_fixture_load_rejected(
        "event_var_undeclared_affects",
        include_str!("../../../tests/invalid/event_var_undeclared_affects.esm"),
        &[
            "[event_var_undeclared] /models/TestModel/discrete_events/0/affects/0/lhs",
            "'TestModel.undefined_parameter'",
        ],
    );
}

/// event_var_undeclared_condition.esm is rejected at the SCHEMA layer
/// (expected_errors.json: `must have required property 'conditions'`).
#[test]
fn test_event_var_undeclared_condition_schema_rejected() {
    assert_fixture_schema_rejected(
        "event_var_undeclared_condition",
        include_str!("../../../tests/invalid/event_var_undeclared_condition.esm"),
        &[("required", "/models/BallModel/continuous_events/0")],
    );
}

/// Test invalid discrete parameter.
///
/// esm 1.0.0: events affect UNKNOWNS only, so an event whose `affects` LHS
/// names a parameter is `event_affects_parameter`.
#[test]
fn test_invalid_discrete_parameter() {
    let fixtures = [
        (
            "invalid_discrete_param",
            include_str!("../../../tests/invalid/invalid_discrete_param.esm"),
        ),
        (
            "invalid_discrete_param_not_parameter",
            include_str!("../../../tests/invalid/invalid_discrete_param_not_parameter.esm"),
        ),
    ];

    for (name, fixture) in fixtures {
        assert_fixture_structurally_rejected(
            name,
            fixture,
            StructuralErrorCode::EventAffectsParameter,
        );
    }
}

/// Test undefined variable in various contexts
#[test]
fn test_undefined_variable_contexts() {
    let fixtures = [
        (
            "undefined_variable_in_rhs",
            include_str!("../../../tests/invalid/undefined_variable_in_rhs.esm"),
        ),
        (
            "undefined_variable_in_nested_expr",
            include_str!("../../../tests/invalid/undefined_variable_in_nested_expr.esm"),
        ),
        (
            "undefined_variable_in_reaction_system_continuous_event_condition",
            include_str!(
                "../../../tests/invalid/undefined_variable_in_reaction_system_continuous_event_condition.esm"
            ),
        ),
        (
            "undefined_variable_in_reaction_system_assertion_reference",
            include_str!(
                "../../../tests/invalid/undefined_variable_in_reaction_system_assertion_reference.esm"
            ),
        ),
        (
            "undefined_variable_in_reaction_system_constraint_equation",
            include_str!(
                "../../../tests/invalid/undefined_variable_in_reaction_system_constraint_equation.esm"
            ),
        ),
        (
            "undefined_variable_in_reaction_system_discrete_event_trigger",
            include_str!(
                "../../../tests/invalid/undefined_variable_in_reaction_system_discrete_event_trigger.esm"
            ),
        ),
    ];

    for (name, fixture) in fixtures {
        assert_fixture_structurally_rejected(name, fixture, StructuralErrorCode::UndefinedVariable);
    }
}

#[test]
fn rejects_inline_array_overrides_on_scalar_targets() {
    let source = include_str!("../../../tests/invalid/array_override_without_shape.esm");
    let file = load_string(source).unwrap();
    let result = validate(&file);
    let findings: Vec<_> = result
        .structural_errors
        .iter()
        .map(|e| (e.code.as_str(), e.path.as_str()))
        .collect();
    assert_eq!(
        findings,
        [
            (
                "array_override_without_shape",
                "/models/M/tests/0/initial_conditions/y"
            ),
            (
                "array_override_without_shape",
                "/models/M/tests/0/parameter_overrides/k"
            ),
        ]
    );
}

/// esm-spec §6.6.2, §6.6.3, §6.6.5: an inline test's assertion target, override
/// keys and assertion rank are checked at validation, each fixture reporting its
/// pinned code at its pinned pointer (tests/invalid/expected_errors.json).
#[test]
fn test_inline_test_static_checks() {
    let cases = [
        (
            "undefined_variable_in_assertion_variable",
            include_str!("../../../tests/invalid/undefined_variable_in_assertion_variable.esm"),
            "undefined_variable",
            "/models/TestModel/tests/0/assertions/0/variable",
        ),
        (
            "unknown_override_key_parameter_overrides",
            include_str!("../../../tests/invalid/unknown_override_key_parameter_overrides.esm"),
            "unknown_override_key",
            "/models/TestModel/tests/0/parameter_overrides/kx",
        ),
        (
            "unknown_override_key_initial_conditions",
            include_str!("../../../tests/invalid/unknown_override_key_initial_conditions.esm"),
            "unknown_override_key",
            "/models/TestModel/tests/0/initial_conditions/yy",
        ),
        (
            "unknown_override_key_reaction_system",
            include_str!("../../../tests/invalid/unknown_override_key_reaction_system.esm"),
            "unknown_override_key",
            "/reaction_systems/TestReactions/tests/0/parameter_overrides/kx",
        ),
        (
            "assertion_rank_mismatch_pointwise_on_shaped",
            include_str!("../../../tests/invalid/assertion_rank_mismatch_pointwise_on_shaped.esm"),
            "assertion_rank_mismatch",
            "/models/TestModel/tests/0/assertions/0",
        ),
        (
            "assertion_rank_mismatch_reduce_on_scalar",
            include_str!("../../../tests/invalid/assertion_rank_mismatch_reduce_on_scalar.esm"),
            "assertion_rank_mismatch",
            "/models/TestModel/tests/0/assertions/0",
        ),
        (
            "reference_mentions_time",
            include_str!("../../../tests/invalid/reference_mentions_time.esm"),
            "reference_mentions_time",
            "/models/M/tests/0/assertions/0/reference",
        ),
        (
            "reference_mentions_renamed_time",
            include_str!("../../../tests/invalid/reference_mentions_renamed_time.esm"),
            "reference_mentions_time",
            "/models/M/tests/0/assertions/0/reference",
        ),
    ];
    for (name, fixture, code, path) in cases {
        let esm_file = load_string(fixture)
            .unwrap_or_else(|e| panic!("{name} must load, but load_string failed: {e}"));
        let found: Vec<(String, String)> = validate(&esm_file)
            .structural_errors
            .iter()
            .map(|e| (e.code.to_string(), e.path.clone()))
            .collect();
        assert_eq!(
            found,
            vec![(code.to_string(), path.to_string())],
            "{name} must report exactly its pinned finding"
        );
    }
}

/// A bare name in a subsystem's equation names a variable of that subsystem
/// only (esm-spec §4.6): the parent's `vmax` is not in scope, so validate
/// reports exactly the finding tests/invalid/expected_errors.json pins, and
/// flatten refuses the document with the same code.
#[test]
fn test_undefined_variable_parent_name_in_subsystem() {
    let esm_file = load_string(include_str!(
        "../../../tests/invalid/undefined_variable_parent_name_in_subsystem.esm"
    ))
    .expect("the fixture loads");
    let found: Vec<(String, String)> = validate(&esm_file)
        .structural_errors
        .iter()
        .map(|e| (e.code.to_string(), e.path.clone()))
        .collect();
    assert_eq!(
        found,
        vec![(
            "undefined_variable".to_string(),
            "/models/M/subsystems/Sub/equations/0/rhs".to_string()
        )]
    );
    let refused = earthsci_ast::flatten(&esm_file).expect_err("flatten refuses it");
    assert_eq!(refused.code(), Some("undefined_variable"), "{refused}");
}

/// The load-time halves of four spec rulings, each fixture reporting exactly
/// the (code, pointer) pairs tests/invalid/expected_errors.json pins for it:
/// `inline_array_shape_mismatch` in each value position (esm-spec §6.3,
/// §6.6.2), `assertion_coords_invalid` for each of its three faults (§6.6.5
/// convention 1), and `duplicate_node_id` at every node carrying the id (§4.7).
#[test]
fn test_shape_coords_and_node_id_rulings() {
    let expected =
        common::read_json(common::repo_root().join("tests/invalid/expected_errors.json"));
    for name in [
        "inline_array_shape_mismatch_default",
        "inline_array_shape_mismatch_override",
        "inline_array_shape_mismatch_initial_condition",
        "assertion_coords_invalid_unknown_key",
        "assertion_coords_invalid_out_of_range",
        "assertion_coords_invalid_unpinned_dimension",
        "duplicate_node_id",
        "duplicate_subsystem_node_id",
    ] {
        let path = common::repo_root().join(format!("tests/invalid/{name}.esm"));
        let file = load_path(&path).unwrap_or_else(|e| panic!("{name} must load: {e}"));
        let mut found: Vec<(String, String)> = validate(&file)
            .structural_errors
            .iter()
            .map(|e| (e.code.to_string(), e.path.clone()))
            .collect();
        found.sort();
        let mut want: Vec<(String, String)> = expected[format!("{name}.esm")]["structural_errors"]
            .as_array()
            .unwrap_or_else(|| panic!("{name} is not pinned"))
            .iter()
            .map(|e| {
                (
                    e["code"].as_str().unwrap().to_string(),
                    e["path"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        want.sort();
        assert_eq!(found, want, "{name}");
    }
}

/// esm-spec §6.3 / §8.9.4: an interval sized by a metaparameter a data
/// source's `extent` binds has no load-time extent — its folded size is a
/// placeholder until the build measures the data — so inline data over it is
/// left to the build. The same document without the `extent` binding is
/// decided at load. Only the interval the bound name sizes is deferred.
#[test]
fn an_extent_sized_interval_defers_the_inline_shape_check() {
    let source = include_str!("../../../tests/invalid/inline_array_shape_mismatch_default.esm");
    let mut doc: serde_json::Value = serde_json::from_str(source).unwrap();
    let mismatches = |doc: &serde_json::Value| -> Vec<String> {
        let file = load_string(&doc.to_string()).expect("loads");
        validate(&file)
            .structural_errors
            .iter()
            .filter(|e| e.code.to_string() == "inline_array_shape_mismatch")
            .map(|e| e.path.clone())
            .collect()
    };
    let source_entry = |extent: Option<&str>| {
        let mut src = serde_json::json!({
            "kind": "points",
            "source": {"url_template": "file://./records.csv"}
        });
        if let Some(name) = extent {
            src["extent"] = serde_json::json!({"metaparameter": name});
        }
        src
    };

    doc["data_sources"] = serde_json::json!({"Records": source_entry(None)});
    assert_eq!(
        mismatches(&doc).len(),
        3,
        "no extent binds NX: decided at load"
    );

    doc["data_sources"] = serde_json::json!({"Records": source_entry(Some("NX"))});
    assert!(
        mismatches(&doc).is_empty(),
        "`x` is sized by NX, which an extent binds: the build decides"
    );

    // A one-axis default over a set NO extent sizes is still decided at load.
    doc["index_sets"]["y"] = serde_json::json!({"kind": "interval", "size": 3});
    doc["models"]["TestModel"]["variables"]["short_y"] = serde_json::json!({
        "type": "parameter", "units": "1", "shape": ["y"], "default": [1.0, 2.0]
    });
    assert_eq!(
        mismatches(&doc),
        ["/models/TestModel/variables/short_y/default"],
        "only the extent-sized axis is deferred"
    );
}

#[test]
fn inline_reference_accepts_only_unique_parameter_suffixes() {
    let source =
        include_str!("../../../tests/valid/inline_test_reference_unique_parameter_suffix.esm");
    let file = load_string(source).unwrap();
    let result = validate(&file);
    assert!(result.is_valid, "{:?}", result.structural_errors);

    let mut doc: serde_json::Value = serde_json::from_str(source).unwrap();
    doc["models"]["R"] = doc["models"]["P"]["subsystems"]["sub"].clone();
    let mut mapped = doc.clone();
    mapped["models"]["S"] = serde_json::json!({
        "variables": {"h": {"type": "parameter", "default": 3, "units": "1/s"}},
        "equations": [],
    });
    mapped["coupling"] = serde_json::json!([{
        "type": "variable_map", "from": "S.h", "to": "R.g", "transform": "identity"
    }]);
    for ambiguous in [&doc, &mapped] {
        let file = load_string(&ambiguous.to_string()).unwrap();
        let result = validate(&file);
        let [finding] = result.structural_errors.as_slice() else {
            panic!(
                "expected only the ambiguous reference to fail: {:?}",
                result.structural_errors
            );
        };
        assert_eq!(finding.code.as_str(), "undefined_variable");
        assert_eq!(finding.path, "/models/P/tests/0/assertions/0/reference");
    }

    let g = &mut doc["models"]["R"]["variables"]["g"];
    g["shape"] = serde_json::json!(["x"]);
    g["default"] = serde_json::json!([1, 2, 3]);
    let file = load_string(&doc.to_string()).unwrap();
    let result = validate(&file);
    assert!(result.is_valid, "{:?}", result.structural_errors);
}

/// Every spelling the inline-test static checks must accept validates clean.
#[test]
fn test_inline_test_static_check_spellings_are_accepted() {
    let esm_file = load_string(include_str!(
        "../../../tests/valid/inline_test_static_check_spellings.esm"
    ))
    .expect("the spellings fixture must load");
    let found: Vec<(String, String)> = validate(&esm_file)
        .structural_errors
        .iter()
        .map(|e| (e.code.to_string(), e.path.clone()))
        .collect();
    assert!(found.is_empty(), "unexpected findings: {found:?}");
}

/// Test undefined system reference
#[test]
fn test_undefined_system() {
    assert_fixture_structurally_rejected(
        "undefined_system",
        include_str!("../../../tests/invalid/undefined_system.esm"),
        StructuralErrorCode::UndefinedSystem,
    );
}

/// multiple_errors_combined.esm is rejected at the SCHEMA layer
/// (expected_errors.json: its `continuous_events/0` lacks the required
/// `conditions` property, so the structural findings it was written for are
/// unreachable until the fixture is modernised).
#[test]
fn test_multiple_errors_combined() {
    assert_fixture_schema_rejected(
        "multiple_errors_combined",
        include_str!("../../../tests/invalid/multiple_errors_combined.esm"),
        &[("required", "/models/BadModel/continuous_events/0")],
    );
}

/// event_error_conditions.esm is rejected at the SCHEMA layer with four
/// pinned violations (expected_errors.json).
#[test]
fn test_event_error_conditions() {
    assert_fixture_schema_rejected(
        "event_error_conditions",
        include_str!("../../../tests/invalid/event_error_conditions.esm"),
        &[
            ("oneOf", "/models/ErrorTestModel/discrete_events/1/trigger"),
            (
                "required",
                "/models/ErrorTestModel/discrete_events/2/trigger",
            ),
            (
                "minItems",
                "/models/ErrorTestModel/discrete_events/3/trigger/times",
            ),
            ("required", "/models/ErrorTestModel/discrete_events/4"),
        ],
    );
}

/// The `circular_dependency` records `validate()` reports for a typed document.
fn circular_dependency_errors(esm_file: &EsmFile) -> Vec<StructuralError> {
    validate(esm_file)
        .structural_errors
        .into_iter()
        .filter(|err| matches!(err.code, StructuralErrorCode::CircularDependency))
        .collect()
}

/// The `circular_dependency` graph is over OBSERVEDS, not whole models
/// (esm-spec §4.9.7): reads of another model's states order nothing, and two
/// models whose observeds read each other in both directions are fine when no
/// chain of definitions closes. Each document loads, and `validate()` reports
/// no cycle.
#[test]
fn test_observed_graph_without_a_cycle_is_not_a_circular_dependency() {
    for (name, fixture) in [
        (
            "cross_model_state_reads",
            include_str!("../../../tests/valid/cross_model_state_reads.esm"),
        ),
        (
            "cross_model_mixing_observed_state_cycle",
            include_str!("../../../tests/valid/cross_model_mixing_observed_state_cycle.esm"),
        ),
        (
            "cross_model_observed_reads_no_loop",
            include_str!("../../../tests/valid/cross_model_observed_reads_no_loop.esm"),
        ),
    ] {
        let esm_file = load_string(fixture)
            .unwrap_or_else(|e| panic!("{name} must load (no observed chain closes): {e}"));
        let found = circular_dependency_errors(&esm_file);
        assert!(
            found.is_empty(),
            "{name}: no circular_dependency expected: {found:?}"
        );
    }
}

/// A cycle among observeds that crosses a scope boundary — two top-level
/// models, or a model and its subsystem — is refused at load, and `validate()`
/// on the typed document reports exactly one `circular_dependency` at `/models`
/// whose `details` is the pinned cycle (esm-spec §4.9.7).
#[test]
fn test_circular_dependency_detection() {
    for (name, fixture, cycle) in [
        (
            "circular_coupling",
            include_str!("../../../tests/invalid/circular_coupling.esm"),
            serde_json::json!(["ModelA.a", "ModelB.b", "ModelA.a"]),
        ),
        (
            "circular_coupling_subsystem",
            include_str!("../../../tests/invalid/circular_coupling_subsystem.esm"),
            serde_json::json!(["ModelN.Sub.c", "ModelN.a", "ModelN.Sub.c"]),
        ),
    ] {
        let err = load_string(fixture)
            .err()
            .unwrap_or_else(|| panic!("{name} must be refused at load"));
        let msg = err.to_string();
        assert!(
            msg.contains("[circular_dependency] /models")
                && msg.contains(cycle[0].as_str().unwrap()),
            "{name}: the load refusal must name the cycle, got: {msg}"
        );
        let carried: Vec<_> = err.findings().iter().map(|f| f.details.clone()).collect();
        assert_eq!(
            carried,
            vec![serde_json::json!({ "cycle": cycle })],
            "{name}: the refusal carries the finding"
        );

        // The load gate refuses it, so read the typed document directly.
        let esm_file: EsmFile = serde_json::from_str(fixture).expect("fixture types");
        let found = circular_dependency_errors(&esm_file);
        assert_eq!(found.len(), 1, "{name}: one circular_dependency: {found:?}");
        assert_eq!(found[0].path, "/models", "{name}");
        assert_eq!(
            found[0].details,
            serde_json::json!({ "cycle": cycle }),
            "{name}"
        );
        assert!(
            !validate(&esm_file)
                .structural_errors
                .iter()
                .any(|err| matches!(err.code, StructuralErrorCode::ObservedCycle)),
            "{name}: a cross-scope cycle is not an observed_cycle"
        );
    }
}

/// `D(a + b) ~ …` differentiates an expression, which credits no variable
/// (esm-spec §6.3.1), so it does not make `ModelA.a` or `ModelA.b` a state for
/// this check: the observeds `a` and `ModelB.c` still read each other.
#[test]
fn test_derivative_of_an_expression_does_not_make_states() {
    let json = r#"{
      "esm": "2.0.0",
      "metadata": {"name": "DerivOfSum"},
      "models": {
        "ModelA": {
          "variables": {
            "a": {"type": "unknown", "units": "1"},
            "b": {"type": "unknown", "units": "1"}
          },
          "equations": [
            {"lhs": "a", "rhs": "ModelB.c"},
            {"lhs": {"op": "D", "args": [{"op": "+", "args": ["a", "b"]}], "wrt": "t"}, "rhs": 3.0}
          ]
        },
        "ModelB": {
          "variables": {"c": {"type": "unknown", "units": "1"}},
          "equations": [
            {"lhs": "c", "rhs": "ModelA.a"},
            {"lhs": {"op": "D", "args": [{"op": "+", "args": ["ModelA.a", "ModelA.b"]}], "wrt": "t"}, "rhs": 0.0}
          ]
        }
      }
    }"#;
    let esm_file: EsmFile = serde_json::from_str(json).expect("document types");
    let found = circular_dependency_errors(&esm_file);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        found[0].details,
        serde_json::json!({ "cycle": ["ModelA.a", "ModelB.c", "ModelA.a"] })
    );
}

/// A dotted reference resolves relative to the reading node's own subsystems
/// before it is read as a top-level path (esm-spec §4.9.7, the §4.8.4
/// precedence), on a `D(·, t)` left-hand side too. Inside `N.Sub`, `w ~ Inner.v`
/// reads `N.Sub.Inner.v`, which closes `N.Sub.Inner.v → N.a → N.Sub.w`; adding
/// `D(Inner.v)` to `N.Sub` makes `N.Sub.Inner.v` a state, and the cycle is gone.
#[test]
fn test_dotted_refs_resolve_relative_to_own_subsystems() {
    let doc = |sub_equations: &str| {
        format!(
            r#"{{
      "esm": "2.0.0",
      "metadata": {{"name": "RelativeRefs"}},
      "models": {{
        "N": {{
          "variables": {{"a": {{"type": "unknown", "units": "1"}}}},
          "equations": [{{"lhs": "a", "rhs": "N.Sub.w"}}],
          "subsystems": {{
            "Sub": {{
              "variables": {{"w": {{"type": "unknown", "units": "1"}}}},
              "equations": [{sub_equations}],
              "subsystems": {{
                "Inner": {{
                  "variables": {{"v": {{"type": "unknown", "units": "1"}}}},
                  "equations": [{{"lhs": "v", "rhs": "N.a"}}]
                }}
              }}
            }}
          }}
        }}
      }}
    }}"#
        )
    };
    let read = r#"{"lhs": "w", "rhs": "Inner.v"}"#;
    let cyclic: EsmFile = serde_json::from_str(&doc(read)).expect("document types");
    let found = circular_dependency_errors(&cyclic);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        found[0].details,
        serde_json::json!({ "cycle": ["N.Sub.Inner.v", "N.a", "N.Sub.w", "N.Sub.Inner.v"] })
    );

    let with_state =
        format!(r#"{read}, {{"lhs": {{"op": "D", "args": ["Inner.v"], "wrt": "t"}}, "rhs": 0.0}}"#);
    let acyclic: EsmFile = serde_json::from_str(&doc(&with_state)).expect("document types");
    let found = circular_dependency_errors(&acyclic);
    assert!(
        found.is_empty(),
        "D(Inner.v) makes N.Sub.Inner.v a state: {found:?}"
    );
}

/// Test that valid cross-model references (non-circular) pass validation
#[test]
fn test_valid_cross_model_references() {
    // Test a valid model with cross-references but no circular dependencies
    let json_str = r#"
        {
          "esm": "2.0.0",
          "metadata": {
            "name": "ValidCrossModelTest",
            "description": "Test file with valid cross-model references (no cycles)"
          },
          "models": {
            "SourceModel": {
              "variables": {
                "source_var": {
                  "type": "unknown",
                  "units": "mol/mol",
                  "default": 1.0
                }
              },
              "equations": [
                {
                  "lhs": {
                    "op": "D",
                    "args": [
                      "source_var"
                    ],
                    "wrt": "t"
                  },
                  "rhs": {
                    "op": "*",
                    "args": [
                      -0.1,
                      "source_var"
                    ]
                  }
                }
              ]
            },
            "SinkModel": {
              "variables": {
                "sink_var": {
                  "type": "unknown",
                  "units": "mol/mol",
                  "default": 0.0
                }
              },
              "equations": [
                {
                  "lhs": {
                    "op": "D",
                    "args": [
                      "sink_var"
                    ],
                    "wrt": "t"
                  },
                  "rhs": {
                    "op": "*",
                    "args": [
                      0.1,
                      "SourceModel.source_var"
                    ]
                  }
                }
              ]
            }
          }
        }
        "#;

    let parsed_result = load_string(json_str);

    match parsed_result {
        Ok(esm_file) => {
            let validation_result = validate(&esm_file);

            // Should not have circular dependency errors
            let has_circular_dependency_error = validation_result
                .structural_errors
                .clone()
                .iter()
                .any(|err| matches!(err.code, StructuralErrorCode::CircularDependency));
            assert!(
                !has_circular_dependency_error,
                "Valid cross-model references should not trigger CircularDependency error"
            );

            // Should not have unresolved scoped reference errors for valid references
            let has_unresolved_ref_error = validation_result
                .structural_errors
                .clone()
                .iter()
                .any(|err| matches!(err.code, StructuralErrorCode::UnresolvedScopedRef));
            assert!(
                !has_unresolved_ref_error,
                "Valid scoped references should not trigger UnresolvedScopedRef error"
            );
        }
        Err(e) => {
            panic!(
                "Valid cross-model reference file should parse successfully, but got error: {e}"
            );
        }
    }
}

/// units_reaction_rate_mismatch.esm declares a 2nd-order reaction A + B -> C
/// with species in mol/L and rate parameter k in 1/s (should be L/(mol*s)).
/// Must be rejected as a structural error across all bindings (gt-zs9o).
#[test]
fn test_reaction_rate_units_mismatch_fixture_rejected() {
    let fixture = include_str!("../../../tests/invalid/units_reaction_rate_mismatch.esm");
    let esm_file = load_string(fixture).expect("fixture should parse and schema-validate");
    let result = validate(&esm_file);
    let err = result
        .structural_errors
        .clone()
        .into_iter()
        .find(|e| matches!(e.code, StructuralErrorCode::UnitInconsistency))
        .unwrap_or_else(|| {
            panic!(
                "expected UnitInconsistency error for units_reaction_rate_mismatch.esm, got: {:?}",
                result.structural_errors.clone()
            )
        });
    // Match the contract in tests/invalid/expected_errors.json.
    assert_eq!(
        err.message,
        "Reaction rate expression has incompatible units for reaction stoichiometry"
    );
    assert_eq!(err.details["reaction_id"], "R1");
    assert_eq!(err.details["rate_units"], "1/s");
    assert_eq!(err.details["expected_rate_units"], "L/(mol*s)");
    assert_eq!(err.details["reaction_order"], 2);
}

/// units_dimensional_constant_error.esm declares the ideal gas constant `R`
/// with units `kcal/mol` — missing the temperature dimension (canonical is
/// `J/(mol*K)`). Must be rejected as a structural unit_inconsistency error
/// across all bindings, reported at the usage site `gas_law_calculation`
/// (mirrors Python's `units.UnitValidator._check_physical_constants`, gt-3tgv).
#[test]
fn test_physical_constant_dimensional_error_fixture_rejected() {
    let fixture = include_str!("../../../tests/invalid/units_dimensional_constant_error.esm");
    let esm_file = load_string(fixture).expect("fixture should parse and schema-validate");
    let result = validate(&esm_file);
    let err = result
        .structural_errors.clone()
        .into_iter()
        .find(|e| {
            matches!(e.code, StructuralErrorCode::UnitInconsistency)
                && e.message == "Physical constant used with incorrect dimensional analysis"
        })
        .unwrap_or_else(|| {
            panic!(
                "expected UnitInconsistency (physical constant) for units_dimensional_constant_error.esm, got: {:?}",
                result.structural_errors.clone()
            )
        });
    assert_eq!(
        err.path,
        "/models/ConstantUnitsModel/variables/gas_law_calculation"
    );
    assert_eq!(err.details["constant_name"], "R");
    assert_eq!(err.details["constant_description"], "ideal gas constant");
    assert_eq!(err.details["declared_units"], "kcal/mol");
    assert_eq!(err.details["canonical_units"], "J/(mol*K)");
}

/// (g) A construct's BOUND INDEX is in scope inside that construct — and only
/// there.
///
/// `index(array, i, …)` binds its element positions: the names after the array
/// head are loop positions, not declared variables. Without this, the LHS of
/// every indexed array equation reported its OWN output index as an
/// `undefined_variable` — `index(nearest, i) ~ aggregate(output_idx: ["i"], …)`
/// was rejected for using the very symbol its RHS declares. This was the single
/// dominant cause of valid-corpus rejection (45 of 68 `undefined_variable`).
///
/// Tested three ways: the bound index resolves; a name bound NOWHERE is still
/// reported; and the binder does not leak out of the construct.
#[test]
fn bound_index_symbols_are_in_scope_but_do_not_leak() {
    let doc = |rhs_extra: &str, lhs_idx: &str| {
        format!(
            r#"{{
              "esm": "2.0.0",
              "metadata": {{ "name": "G", "description": "bound index scope" }},
              "index_sets": {{ "points": {{ "kind": "interval", "size": 3 }} }},
              "models": {{ "M": {{
                "variables": {{
                  "nearest": {{ "type": "unknown", "units": "m", "shape": ["points"]}},
                  "src": {{ "type": "parameter", "units": "m", "shape": ["points"], "default": 0.0 }},
                  "probe": {{ "type": "unknown", "units": "m"}}
                }},
                "equations": [
                  {{ "lhs": "nearest",
                     "rhs": {{ "op": "faq", "args": [], "output_idx": ["i"],
                               "ranges": {{ "i": {{ "from": "points" }} }},
                               "expr": {{ "op": "index", "args": ["src", "i"] }} }} }},
                  {{ "lhs": "probe",
                     "rhs": {{ "op": "index", "args": ["src", {lhs_idx}] }} }}{rhs_extra}
                ]
              }} }}
            }}"#
        )
    };

    // (1) The aggregate's `output_idx` symbol `i` is in scope in its body, and an
    //     `index(...)` element position is itself a binder. Both resolve.
    let ok = validate_text(&doc("", "\"i\""), None);
    let undefined: Vec<_> = ok
        .structural_errors
        .iter()
        .filter(|e| matches!(e.code, StructuralErrorCode::UndefinedVariable))
        .collect();
    assert!(
        undefined.is_empty(),
        "a bound index must not be undefined: {undefined:?}"
    );

    // (2) A name that NO enclosing construct binds is STILL undefined — the fix
    //     must not degenerate into allowlisting short names.
    let bad = validate_text(
        &doc("", "{ \"op\": \"+\", \"args\": [\"GHOST\", 1] }"),
        None,
    );
    assert!(
        bad.structural_errors.iter().any(|e| {
            matches!(e.code, StructuralErrorCode::UndefinedVariable) && e.message.contains("GHOST")
        }),
        "an unbound name must still be undefined_variable: {:?}",
        bad.structural_errors
    );
}

/// (h) Reference integrity reaches EVERY expression-bearing block, not just
/// `equations`.
///
/// An undefined name hidden in an `initialization_equations` entry — or in a
/// reaction system's `constraint_equations` — was a silent FALSE NEGATIVE:
/// nothing walked those blocks, so nothing caught it. (Names buried in an
/// expression's SIDECAR fields — `expr`, `filter`, `key`, `lower`/`upper`,
/// `values`, `axes`, `bindings` — are reached by the walker itself, which
/// descends via `for_each_child` rather than `args` alone; that is asserted here
/// too, since it is the same blind spot.)
#[test]
fn reference_integrity_reaches_every_expression_bearing_block() {
    // A ghost inside an `initialization_equations` RHS.
    let init = r#"
        {
          "esm": "2.0.0",
          "metadata": {
            "name": "H",
            "description": "ghost in initialization_equations"
          },
          "models": {
            "M": {
              "variables": {
                "x": {
                  "type": "unknown",
                  "units": "m",
                  "default": 1.0
                }
              },
              "equations": [
                {
                  "lhs": {
                    "op": "D",
                    "args": [
                      "x"
                    ],
                    "wrt": "t"
                  },
                  "rhs": {
                    "op": "-",
                    "args": [
                      "x"
                    ]
                  }
                }
              ],
              "initialization_equations": [
                {
                  "lhs": "x",
                  "rhs": {"op": "*", "args": ["GHOST_INIT", "x"]}
                }
              ]
            }
          }
        }
        "#;
    let r = validate_text(init, None);
    let e = r
        .structural_errors
        .iter()
        .find(|e| e.message.contains("GHOST_INIT"))
        // Migrated, `x ~ GHOST_INIT * x` is `ic(x) ~ GHOST_INIT * ic(x)`, an
        // equation of the initialization system. (In an explicit initial
        // condition `ic(x) ~ GHOST_INIT` the free name would be a coordinate,
        // esm-spec §4.9.1 (iii).)
        .expect("undefined name in a migrated initialization equation must be caught");
    assert!(matches!(e.code, StructuralErrorCode::UndefinedVariable));
    assert!(
        e.path.contains("/equations/1"),
        "the pointer must name the offending block, got {}",
        e.path
    );

    // A ghost buried in an aggregate's `expr` SIDECAR of an observed expression —
    // invisible to any walk that descends only `args`.
    let sidecar = r#"
        {
          "esm": "2.0.0",
          "metadata": {
            "name": "H2",
            "description": "ghost in a sidecar"
          },
          "index_sets": {
            "cells": {
              "kind": "interval",
              "size": 3
            }
          },
          "models": {
            "M": {
              "variables": {
                "x": {
                  "type": "unknown",
                  "units": "m",
                  "default": 1.0
                },
                "obs": {
                  "type": "unknown",
                  "units": "m"
                }
              },
              "equations": [
                {
                  "lhs": {
                    "op": "D",
                    "args": [
                      "x"
                    ],
                    "wrt": "t"
                  },
                  "rhs": {
                    "op": "-",
                    "args": [
                      "x"
                    ]
                  }
                },
                {
                  "lhs": "obs",
                  "rhs": {
                    "op": "faq",
                    "args": [],
                    "output_idx": [],
                    "ranges": {
                      "k": {
                        "from": "cells"
                      }
                    },
                    "expr": {
                      "op": "*",
                      "args": [
                        "x",
                        "GHOST_SIDECAR"
                      ]
                    }
                  }
                }
              ]
            }
          }
        }
        "#;
    let r = validate_text(sidecar, None);
    assert!(
        r.structural_errors
            .iter()
            .any(|e| e.message.contains("GHOST_SIDECAR")),
        "a ghost in an `expr` sidecar must be caught: {:?}",
        r.structural_errors
    );

    // A DEFINED name in that same sidecar still validates — the walk must not
    // manufacture errors.
    let clean = sidecar.replace("GHOST_SIDECAR", "x");
    let r = validate_text(&clean, None);
    assert!(
        !r.structural_errors
            .iter()
            .any(|e| matches!(e.code, StructuralErrorCode::UndefinedVariable)),
        "a defined name in a sidecar must validate: {:?}",
        r.structural_errors
    );
}

/// A COUPLED system skips reference integrity AND equation balance; an
/// UNCOUPLED one does not.
///
/// A coupled model does not own every name it mentions — an operator-style model
/// spells its operand as the §6.4 placeholder `_var` or a bare stand-in, a
/// `variable_map` supplies a value the target never declares, and its equations
/// may drive a state living in its partner, so its own equation/unknown count
/// need not balance. Rust applied both checks unconditionally and so rejected
/// nine valid coupled documents that Go and TS accept. This is the settled
/// contract (Go `coupledSystemNames`, TS `coupledSystems`).
///
/// The negative half is the point: the same document with the coupling REMOVED
/// must still report both defects, so the relaxation is scoped to coupling and
/// has not simply switched the checks off.
#[test]
fn coupled_systems_skip_reference_integrity_and_equation_balance() {
    // `Advection` names `u` (supplied by its partner) and carries one equation
    // for zero of its own unknowns. Coupled ⇒ both checks stand down.
    let coupled = r#"{
      "esm": "2.0.0",
      "metadata": { "name": "C", "description": "coupled" },
      "models": {
        "Advection": {
          "variables": { "c": { "type": "unknown", "units": "kg/m^3" } },
          "equations": [{ "lhs": "c", "rhs": { "op": "*", "args": ["u", 2] } }]
        },
        "Wind": {
          "variables": { "u": { "type": "parameter", "units": "m/s", "default": 1.0 } },
          "equations": []
        }
      },
      "coupling": [{ "type": "couple", "systems": ["Advection", "Wind"] }]
    }"#;
    let r = validate_text(coupled, None);
    assert!(
        r.structural_errors.is_empty(),
        "a coupled model must skip reference integrity and equation balance: {:?}",
        r.structural_errors
    );

    // Same document, coupling REMOVED: `u` is now genuinely undefined.
    let uncoupled = coupled.replace(
        r#""coupling": [{ "type": "couple", "systems": ["Advection", "Wind"] }]"#,
        r#""coupling": []"#,
    );
    assert_ne!(
        uncoupled, coupled,
        "the coupling block must actually be removed"
    );
    let r = validate_text(&uncoupled, None);
    assert!(
        r.structural_errors
            .iter()
            .any(|e| matches!(e.code, StructuralErrorCode::UndefinedVariable)),
        "an UNCOUPLED model must still be reference-checked: {:?}",
        r.structural_errors
    );
}

/// esm 1.0.0 retires the `discrete` variable TYPE: a piecewise-constant
/// quantity is a PARAMETER carrying an `update` (esm-spec 5.4), and its
/// discreteness is DERIVED, never declared.
#[test]
fn discrete_parameter_loads_and_is_derived() {
    // A `discrete` variable is piecewise-constant and array-shaped (the schema
    // requires `shape` for it), refreshed by an event / cadence / loader rather
    // than integrated.
    let doc = r#"{
      "esm": "2.0.0",
      "metadata": { "name": "D", "description": "discrete parameter" },
      "index_sets": { "cells": { "kind": "interval", "size": 3 } },
      "models": { "M": {
        "variables": {
          "x": { "type": "unknown", "units": "m", "default": 0.0 },
          "held": {
            "type": "parameter", "units": "m", "shape": ["cells"],
            "update": {
              "kind": "schedule", "interval": 60.0,
              "handler": { "handler_id": "reload_held" }
            }
          }
        },
        "equations": [{ "lhs": { "op": "D", "args": ["x"], "wrt": "t" }, "rhs": 1 }]
      } }
    }"#;
    let r = validate_text(doc, None);
    assert!(
        r.schema_errors.is_empty(),
        "an updated parameter must parse: {:?}",
        r.schema_errors
    );
    assert!(r.is_valid, "and validate: {:?}", r.structural_errors);

    // DECLARED `parameter`; DERIVED discrete.
    let esm = earthsci_ast::load_string(doc).expect("load");
    let model = &esm.models.as_ref().expect("models")["M"];
    assert_eq!(
        model.variables["held"].var_type,
        earthsci_ast::VariableType::Parameter
    );
    assert_eq!(earthsci_ast::discrete_parameters(model), ["held"]);
    // ...and the unknown `x` is an ODE state, not a "state" declaration.
    assert!(earthsci_ast::is_ode_state(model, "x"));
}

/// A `default_units` naming a unit OTHER than the declared `units` means the
/// `default` NUMBER is in the wrong unit (`units: "K"` + `default: 25.0,
/// default_units: "degC"` stores 25 for a variable that reads 298.15).
///
/// The comparison is on unit IDENTITY, not dimension: `K` and `degC` share a
/// dimension and a multiplicative scale, differing only by an affine OFFSET that
/// the `Unit` model cannot represent — so a dimensional check is structurally
/// incapable of catching this. That is why every binding but Python missed it,
/// and why Rust did not even model the field.
#[test]
fn default_units_must_match_declared_units() {
    let doc = |default_units: &str| {
        format!(
            r#"{{
              "esm": "2.0.0",
              "metadata": {{ "name": "U", "description": "default units" }},
              "models": {{ "M": {{
                "variables": {{
                  "temperature": {{ "type": "parameter", "units": "K",
                                    "default": 25.0, "default_units": "{default_units}" }},
                  "x": {{ "type": "unknown", "units": "m", "default": 0.0 }}
                }},
                "equations": [{{ "lhs": {{ "op": "D", "args": ["x"], "wrt": "t" }}, "rhs": 1 }}]
              }} }}
            }}"#
        )
    };

    let bad = validate_text(&doc("degC"), None);
    let e = bad
        .structural_errors
        .iter()
        .find(|e| matches!(e.code, StructuralErrorCode::UnitInconsistency))
        .expect("K vs degC must be a unit_inconsistency");
    assert_eq!(e.path, "/models/M/variables/temperature");
    assert_eq!(e.details["declared_units"], "K");
    assert_eq!(e.details["inferred_default_units"], "degC");

    // A `default_units` that AGREES is redundant but clean.
    assert!(
        validate_text(&doc("K"), None).structural_errors.is_empty(),
        "matching default_units must not be reported"
    );
}

/// A literal-scaled UNIT CONVERSION whose factor is wrong — and, crucially, the
/// ordinary coefficient that must NOT be reported.
///
/// `converted_pressure [Pa] ~ 50000 * p_atm [atm]` is dimensionally impeccable
/// and numerically nonsense: the factor has to be 101325. The check fires only
/// when the source and declared units share a DIMENSION but differ in SCALE —
/// that is what makes the expression a conversion rather than arithmetic.
///
/// The same-scale case is skipped, and that is what keeps the check sound:
/// `y [m] ~ 2 * x [m]` is a legitimate coefficient, and the naive rule "the
/// literal must reconcile the scales" would reject it. No conversion is implied
/// when the units are already identical, so nothing is asserted about the
/// coefficient.
#[test]
fn wrong_conversion_factor_is_caught_but_a_plain_coefficient_is_not() {
    let doc = |declared: &str, factor: &str, src_units: &str| {
        format!(
            r#"{{
              "esm": "2.0.0",
              "metadata": {{ "name": "F", "description": "conversion factor" }},
              "models": {{ "M": {{
                "variables": {{
                  "src": {{ "type": "parameter", "units": "{src_units}", "default": 1.0 }},
                  "out": {{ "type": "unknown", "units": "{declared}"}},
                  "x": {{ "type": "unknown", "units": "m", "default": 0.0 }}
                }},
                "equations": [
                  {{ "lhs": "out", "rhs": {{ "op": "*", "args": [{factor}, "src"] }} }},
                  {{ "lhs": {{ "op": "D", "args": ["x"], "wrt": "t" }}, "rhs": 1 }}
                ]
              }} }}
            }}"#
        )
    };

    // Wrong conversion factor: Pa from atm needs 101325, not 50000.
    let bad = validate_text(&doc("Pa", "50000", "atm"), None);
    let e = bad
        .structural_errors
        .iter()
        .find(|e| e.message.contains("conversion factor"))
        .expect("a wrong conversion factor must be caught");
    assert!(matches!(e.code, StructuralErrorCode::UnitInconsistency));
    assert_eq!(e.path, "/models/M/variables/out");
    assert_eq!(e.details["declared_factor"], 50000.0);

    // The CORRECT factor validates.
    assert!(
        !validate_text(&doc("Pa", "101325", "atm"), None)
            .structural_errors
            .iter()
            .any(|e| e.message.contains("conversion factor")),
        "the correct conversion factor must not be reported"
    );

    // THE SOUNDNESS GUARD: identical units ⇒ the coefficient is free.
    // `y [m] ~ 2 * x [m]` must not be touched.
    assert!(
        !validate_text(&doc("m", "2", "m"), None)
            .structural_errors
            .iter()
            .any(|e| e.message.contains("conversion factor")),
        "a plain coefficient over identical units must NOT be reported"
    );
}

// ---------------------------------------------------------------------------
// F-6: five statically-decidable checks promoted from resolver_only to
// structural findings. Each fixture is SCHEMA-VALID (it `load`s cleanly) but
// `validate()` must now reject it with the pinned (code, path). The pins live
// in tests/invalid/expected_errors.json.
// ---------------------------------------------------------------------------

/// Assert `validate()` emits exactly the pinned (code, path) somewhere in its
/// structural errors, and the document is invalid.
fn assert_structural(fixture: &str, code: StructuralErrorCode, path: &str) {
    let esm = load_string(fixture).expect("F-6 fixtures are schema-valid and must load");
    let result = validate(&esm);
    assert!(!result.is_valid, "expected rejection, got valid");
    assert!(
        result
            .structural_errors
            .iter()
            .any(
                |e| std::mem::discriminant(&e.code) == std::mem::discriminant(&code)
                    && e.path == path
            ),
        "expected {code} @ {path}; got {:?}",
        result
            .structural_errors
            .iter()
            .map(|e| (e.code.to_string(), e.path.clone()))
            .collect::<Vec<_>>()
    );
}

/// A value-equality join over a categorical index set with FLOAT members is a
/// forbidden join key (equality is not portable across bindings).
#[test]
fn test_f6_float_join_key() {
    assert_structural(
        include_str!("../../../tests/invalid/faq/build_time/float_join_key.esm"),
        StructuralErrorCode::JoinKeyInvalidType,
        "/models/FloatJoinKey/equations/0/rhs",
    );
}

/// A value-equality join over a categorical index set with a NULL member is a
/// forbidden join key (a null is unmatchable and never compares equal).
#[test]
fn test_f6_null_in_key_column() {
    assert_structural(
        include_str!("../../../tests/invalid/faq/build_time/null_in_key_column.esm"),
        StructuralErrorCode::JoinKeyInvalidType,
        "/models/NullInKeyColumn/equations/0/rhs",
    );
}

// The self-join SIDE rejections (CONFORMANCE_SPEC §5.5.8). Each is stated
// about the DOCUMENT — the node's `ranges`, the declared variable shapes and
// the clause are all in the one file — and each is pinned for all five
// bindings in `tests/invalid/expected_errors.json`, which is what the shared
// corpus comparator enforces. These assert the Rust half of that pin directly.

/// Three ranges draw one index set, so a key column over it names three
/// candidate range symbols and the pair says nothing about which two the clause
/// gates. The default side assignment is defined for exactly TWO; at three,
/// taking two would be a guess that reads as the wrong neighbour's value.
#[test]
fn test_self_join_three_ranges_ambiguous() {
    assert_structural(
        include_str!("../../../tests/invalid/faq/build_time/self_join_three_ranges_ambiguous.esm"),
        StructuralErrorCode::JoinSideAmbiguous,
        "/models/ThreeRangesAmbiguous/equations/2/rhs",
    );
}

/// A key NAMING an index set that two ranges draw stays ambiguous, because the
/// author can already say which side is meant by naming the RANGE SYMBOL
/// instead. Were the two-candidate default applied here, the pair would compare
/// a symbol's key with itself and drop as a tautology — an ungated product
/// reported as a number.
#[test]
fn test_self_join_index_set_key_ambiguous() {
    assert_structural(
        include_str!("../../../tests/invalid/faq/build_time/self_join_index_set_key_ambiguous.esm"),
        StructuralErrorCode::JoinSideAmbiguous,
        "/models/IndexSetKeyAmbiguous/equations/2/rhs",
    );
}

/// A `syms` entry naming something the node does not bind. Unchecked, that side
/// resolves to no symbol and §5.3's degenerate-positional rule silently DROPS
/// the pair.
#[test]
fn test_self_join_syms_unknown_symbol() {
    assert_structural(
        include_str!("../../../tests/invalid/faq/build_time/self_join_syms_unknown_symbol.esm"),
        StructuralErrorCode::JoinSymsUnknownSymbol,
        "/models/SymsUnknownSymbol/equations/2/rhs",
    );
}

// The join key KIND refusal (CONFORMANCE_SPEC §5.5.8 `join_key_kind`, ruling
// formal/QUESTIONS.md Q-116): a key naming a range over a ragged or derived
// index set directly, in each of its two spellings. A declared data column over
// such a range is not refused (tests/join_keys_conformance.rs).

/// The name of a derived set that one of the node's ranges draws.
#[test]
fn test_join_key_kind_derived_index_set() {
    assert_structural(
        include_str!("../../../tests/invalid/faq/build_time/join_key_kind_derived_index_set.esm"),
        StructuralErrorCode::JoinKeyKind,
        "/models/JoinKeyKind/equations/7/rhs",
    );
}

/// A drawn set name is still direct when it is also a JavaScript prototype name.
#[test]
fn test_join_key_kind_inherited_set_name() {
    assert_structural(
        include_str!("../../../tests/invalid/faq/build_time/join_key_kind_inherited_set_name.esm"),
        StructuralErrorCode::JoinKeyKind,
        "/models/Probe/equations/1/rhs",
    );
}

/// The loop symbol of a ragged range.
#[test]
fn test_join_key_kind_ragged_symbol() {
    assert_structural(
        include_str!("../../../tests/invalid/faq/build_time/join_key_kind_ragged_symbol.esm"),
        StructuralErrorCode::JoinKeyKind,
        "/models/JoinKeyKind/equations/2/rhs",
    );
}

/// A `distinct` producer whose bare integer key `u[f]` reads a state
/// variable classifies CONTINUOUS and is rejected (no relational engine on the
/// hot path).
#[test]
fn test_f6_continuous_relational_node() {
    assert_structural(
        include_str!("../../../tests/invalid/faq/continuous_relational_node.esm"),
        StructuralErrorCode::RelationalNodeInContinuous,
        "/models/ContinuousRelationalNode/equations/0/rhs",
    );
}

/// An aggregate `ranges` entry `{from: NAME}` naming an index set absent from
/// the document registry is rejected (no implicit interval inference).
#[test]
fn test_f6_undefined_index_set() {
    assert_structural(
        include_str!("../../../tests/invalid/faq/undeclared_from_name.esm"),
        StructuralErrorCode::UndefinedIndexSet,
        "/models/UndeclaredFrom/equations/0/lhs",
    );
}

/// esm-spec §9.6.1: a template parameter standing for a range's `from` bound
/// to a name that is not a declared index set is `undefined_index_set` at the
/// call site, exactly as for a hand-written range.
#[test]
fn test_template_from_param_undeclared() {
    assert_structural(
        include_str!("../../../tests/invalid/faq/template_from_param_undeclared.esm"),
        StructuralErrorCode::UndefinedIndexSet,
        "/models/M/equations/0/rhs",
    );
}

/// Issue #259 (esm-spec §4.3.1 "Ragged ranges"): a range over a `kind: "ragged"`
/// index set binds the POSITION k in 1..offsets[parent], so a body that never
/// reads the set's `values` array reads positions where the author meant
/// members — 10, 30, 60 instead of 10, 50, 150 — and used to validate clean.
#[test]
fn test_ragged_values_not_gathered() {
    assert_structural(
        include_str!("../../../tests/invalid/faq/ragged_values_not_gathered.esm"),
        StructuralErrorCode::RaggedValuesNotGathered,
        "/models/RaggedValuesNotGathered/equations/3/rhs",
    );
}

#[test]
fn test_ragged_qualified_factor_collision() {
    assert_structural(
        include_str!("../../../tests/invalid/faq/ragged_values_qualified_factor_collision.esm"),
        StructuralErrorCode::RaggedValuesNotGathered,
        "/models/RaggedQualifiedFactorCollision/equations/2/rhs",
    );
}

/// Issue #441 (esm-spec §4.3.1 "Shaped variables inside a `faq` are read
/// through `index`"): a `faq` filter that names a shaped variable bare. With
/// two output indices the reference evaluator used to ignore it silently; it is
/// now `faq_bare_array_operand` at the containing field.
#[test]
fn test_faq_bare_array_operand_filter() {
    assert_structural(
        include_str!("../../../tests/invalid/faq/bare_array_operand_filter.esm"),
        StructuralErrorCode::FaqBareArrayOperand,
        "/models/Probe/equations/2/rhs",
    );
}

/// Exactly the pinned findings, for the fixtures whose point is that nothing
/// else is reported.
fn assert_exactly(fixture: &str, want: &[(&str, &str)]) {
    let esm = load_string(fixture).expect("fixture must load");
    let got: Vec<(String, String)> = validate(&esm)
        .structural_errors
        .iter()
        .map(|e| (e.code.to_string(), e.path.clone()))
        .collect();
    let want: Vec<(String, String)> = want
        .iter()
        .map(|(c, p)| (c.to_string(), p.to_string()))
        .collect();
    assert_eq!(got, want);
}

/// `D(y) ~ faq(… y …)`, and the array-equation `faq[i](D(z[i])) ~ faq(… z …)`:
/// the left-hand-side exemption is for an observed or recurrence definition's
/// self-read, which other checks report; a derivative's own state read bare is
/// `faq_bare_array_operand`.
#[test]
fn test_faq_bare_array_operand_derivative() {
    assert_exactly(
        include_str!("../../../tests/invalid/faq/bare_array_operand_derivative.esm"),
        &[
            ("faq_bare_array_operand", "/models/Probe/equations/0/rhs"),
            ("faq_bare_array_operand", "/models/Probe/equations/1/rhs"),
        ],
    );
}

/// The check reaches an inline subsystem's equations, as do the other
/// per-equation `faq` checks (ragged_values_not_gathered pinned alongside).
#[test]
fn test_faq_checks_reach_subsystems() {
    assert_exactly(
        include_str!("../../../tests/invalid/faq/bare_array_operand_subsystem.esm"),
        &[(
            "faq_bare_array_operand",
            "/models/Host/subsystems/Probe/equations/2/rhs",
        )],
    );
    assert_exactly(
        include_str!("../../../tests/invalid/faq/ragged_values_not_gathered_subsystem.esm"),
        &[(
            "ragged_values_not_gathered",
            "/models/Host/subsystems/RaggedValuesNotGathered/equations/3/rhs",
        )],
    );
}

/// A template application is opaque at validation, on the authored form load
/// recorded before it expanded the application: `v`, bound to the argument,
/// is not a bare read; `w` beside it is, and only `w` is reported.
#[test]
fn test_faq_bare_array_operand_template_application_is_opaque() {
    let text = include_str!("../../../tests/invalid/faq/bare_array_operand_beside_template.esm");
    let esm = load_string(text).expect("fixture must load");
    let found: Vec<String> = validate(&esm)
        .structural_errors
        .iter()
        .filter(|e| e.code.to_string() == "faq_bare_array_operand")
        .map(|e| {
            e.details["variable"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    assert_eq!(found, vec!["w".to_string()]);

    let mut doc: serde_json::Value = serde_json::from_str(text).unwrap();
    doc["models"]["Probe"]["equations"][0]["rhs"]["expr"]["args"][1] =
        serde_json::json!({"op": "index", "args": ["w", "i"]});
    let esm = load_string(&doc.to_string()).expect("loads");
    assert!(
        validate(&esm).structural_errors.is_empty(),
        "{:?}",
        validate(&esm).structural_errors
    );
}

/// The positive control for #441: the same filter over two output indices,
/// read through `index(a_val, i)`, validates clean.
#[test]
fn test_faq_indexed_filter_two_outputs_is_valid() {
    let esm_file = load_string(include_str!(
        "../../../tests/conformance/faq_pointwise_filter/fixtures/indexed_filter_two_outputs.esm"
    ))
    .expect("fixture must load");
    let result = validate(&esm_file);
    assert!(
        result.structural_errors.is_empty(),
        "unexpected structural errors: {:?}",
        result.structural_errors
    );
}

/// The positive control: the same sum spelled with the explicit
/// `index(parentMember, i, j)` gather over a padded `values` array is clean.
#[test]
fn test_ragged_member_gather_is_valid() {
    let esm_file = load_string(include_str!(
        "../../../tests/valid/faq/ragged_member_gather.esm"
    ))
    .expect("fixture must load");
    let result = validate(&esm_file);
    assert!(
        result.structural_errors.is_empty(),
        "unexpected structural errors: {:?}",
        result.structural_errors
    );
}

/// A §9.7.10 / §6.6.6 discretization-agnostic PDE leaf declares NO `index_sets`
/// of its own: its registry arrives from the grid library a composing document,
/// a subsystem-ref edge or an inline test injects into this component's scope.
/// A `faq` range naming a set the document does not declare is therefore
/// NOT decidable at standalone load and must NOT be reported as
/// `undefined_index_set` — mirroring esm-spec §9.6.1, where
/// `operator_constraint_unknown_index_set` does not run for a library file
/// validated standalone (issue #185).
#[test]
fn test_f6_undefined_index_set_deferred_for_agnostic_leaf() {
    let fixture = include_str!(
        "../../../tests/conformance/expression_templates/inject_agnostic_faq/fixture.esm"
    );
    let esm = load_string(fixture).expect("agnostic leaf loads");
    let result = validate(&esm);
    assert!(
        result.is_valid,
        "a leaf whose index sets arrive by injection must validate; got {:?}",
        result
            .structural_errors
            .iter()
            .map(|e| (e.code.to_string(), e.path.clone()))
            .collect::<Vec<_>>()
    );
}

/// An `identity` variable_map bridging two variables with declared, non-empty,
/// differing units (K vs degC) is rejected at the coupling entry.
#[test]
fn test_f6_domain_unit_mismatch_identity() {
    assert_structural(
        include_str!("../../../tests/invalid/coupling/domain_unit_mismatch_identity.esm"),
        StructuralErrorCode::DomainUnitMismatch,
        "/coupling/0",
    );
}

/// Positive controls: the two valid fixtures that share these primitives must
/// stay valid — the checks reject only their target, never a well-formed doc.
#[test]
fn test_f6_positive_controls_stay_valid() {
    for fixture in [
        include_str!("../../../tests/valid/coupling_variable_map_identity_units_match.esm"),
        include_str!("../../../tests/valid/cadence/pure_topology.esm"),
    ] {
        let esm = load_string(fixture).expect("positive control loads");
        let result = validate(&esm);
        assert!(
            result.is_valid,
            "positive control must stay valid; got {:?}",
            result.structural_errors
        );
    }
}

// ---------------------------------------------------------------------------
// esm-spec §4.9.1.1 — a DECLARATION may not spell a globally-scoped name.
//
// The independent variable and the §6.4 `_var` placeholder are implicitly
// declared in every component's expression scope (§4.9.1) and are resolved BY
// NAME ahead of the declaration maps — `ModelCtx::new` extends `defined_vars`
// with exactly these two — so a declaration spelled with one of them is
// unreachable: the implicit symbol shadows it, not the other way round.
//
// Issue #200. The reported document VALIDATED; a bare build then reported the
// observed as having no defining expression, and a build with a subsystem
// mounted handed every reader of `t` the simulation clock, so `log(t)` was
// `-inf` at `t = 0` and every number downstream was finite and plausible.
//
// The sibling rule for a `faq` BINDER is `reserved_index_symbol`
// (tests/reserved_index_symbol.rs); both follow the same reserved set.
// ---------------------------------------------------------------------------

/// Every `reserved_variable_name` finding of a document, as `(path, reserved_as)`.
fn reserved_findings(fixture: &str) -> Vec<(String, String)> {
    let esm_file = load_string(fixture).expect("fixture must load: the rule is a TYPED check");
    let mut out: Vec<(String, String)> = validate(&esm_file)
        .structural_errors
        .into_iter()
        .filter(|e| matches!(e.code, StructuralErrorCode::ReservedVariableName))
        .map(|e| {
            (
                e.path,
                e.details["reserved_as"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    out.sort();
    out
}

/// The reported shape: an OBSERVED unknown named `t`.
#[test]
fn an_observed_named_after_the_independent_variable_is_rejected() {
    let fixture = include_str!("../../../tests/invalid/reserved_variable_name_observed.esm");
    assert_eq!(
        reserved_findings(fixture),
        vec![(
            "/models/FuelMoisture/variables/t".to_string(),
            "independent_variable".to_string()
        )]
    );
    assert!(
        !validate(&load_string(fixture).unwrap()).is_valid,
        "a document declaring the independent variable is invalid"
    );
}

/// Both globally-scoped names, in a model's `variables`.
#[test]
fn both_reserved_names_are_rejected_as_declarations() {
    assert_eq!(
        reserved_findings(include_str!(
            "../../../tests/invalid/reserved_variable_name_parameter.esm"
        )),
        vec![
            (
                "/models/Ingest/variables/_var".to_string(),
                "operator_placeholder".to_string()
            ),
            (
                "/models/Ingest/variables/t".to_string(),
                "independent_variable".to_string()
            ),
        ]
    );
}

/// A species and a reaction parameter become symbols of the derived ODE system
/// exactly as a `variables` entry does (§7.4), so both maps are covered.
#[test]
fn the_reaction_declaration_maps_are_covered() {
    assert_eq!(
        reserved_findings(include_str!(
            "../../../tests/invalid/reserved_variable_name_species.esm"
        ))
        .into_iter()
        .map(|(p, _)| p)
        .collect::<Vec<_>>(),
        vec![
            "/reaction_systems/RateConstants/parameters/t".to_string(),
            "/reaction_systems/TracerDecay/species/t".to_string(),
        ]
    );
}

/// The reserved set FOLLOWS `domain.independent_variable`, exactly as
/// `reserved_index_symbol` does. Renaming it moves the rejection onto the new
/// name and FREES `t`, so a binding that hard-codes the literal `"t"` fails one
/// of these two halves.
#[test]
fn the_rule_follows_the_documents_independent_variable() {
    assert_eq!(
        reserved_findings(include_str!(
            "../../../tests/invalid/reserved_variable_name_renamed_independent.esm"
        )),
        vec![(
            "/models/Renamed/variables/s".to_string(),
            "independent_variable".to_string()
        )]
    );

    let freed = include_str!("../../../tests/valid/independent_variable_renamed.esm");
    assert!(reserved_findings(freed).is_empty());
    assert!(
        validate(&load_string(freed).unwrap()).is_valid,
        "renaming the independent variable frees `t` for an ordinary declaration"
    );
}

/// Spatial coordinate names are NOT reserved: `x` is a coordinate only in a
/// coordinate position (§11.4), and this fixture declares it as a position.
#[test]
fn spatial_coordinate_names_are_not_reserved() {
    let fixture = include_str!("../../../tests/valid/units_dimensional_analysis.esm");
    assert!(reserved_findings(fixture).is_empty());
    assert!(validate(&load_string(fixture).unwrap()).is_valid);
}

/// A subsystem is a model, so §4.9.1.1 applies to its `variables` map too — and
/// a MOUNTED subsystem is the exact shape issue #200 was reported in. A binding
/// that walked only top-level `models` accepted this document.
#[test]
fn a_subsystem_declaration_is_covered() {
    let fixture = include_str!("../../../tests/invalid/reserved_variable_name_subsystem.esm");
    assert_eq!(
        reserved_findings(fixture),
        vec![(
            "/models/Column/subsystems/Fuel/variables/t".to_string(),
            "independent_variable".to_string()
        )]
    );
    assert!(!validate(&load_string(fixture).unwrap()).is_valid);
}

// ---------------------------------------------------------------------------
// esm-spec §4.9.1.3 — a declaration key MUST NOT contain `.`.
//
// A scoped reference is split on `.` and walked, so a model keyed `A.B` or a
// variable keyed `x.y` is unreachable, and collides with the nested path
// spelled the same way. The schema's `$defs/ComponentKey` pattern refuses the
// key too, so a loaded document carries the findings on its load refusal; a
// document built in code reaches the typed walk in `validate`.
// ---------------------------------------------------------------------------

/// Every `dotted_declaration_key` finding of a document as text, as
/// `(path, name)`, sorted.
fn dotted_key_findings(source: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = validate_text(source, None)
        .structural_errors
        .into_iter()
        .filter(|e| matches!(e.code, StructuralErrorCode::DottedDeclarationKey))
        .map(|e| (e.path, e.details["name"].as_str().unwrap_or("").to_string()))
        .collect();
    out.sort();
    out
}

#[test]
fn a_dotted_declaration_key_is_rejected_in_the_pinned_fixtures() {
    assert_eq!(
        dotted_key_findings(include_str!(
            "../../../tests/invalid/dotted_declaration_key_model.esm"
        )),
        vec![("/models/A.B".to_string(), "A.B".to_string())]
    );
    assert_eq!(
        dotted_key_findings(include_str!(
            "../../../tests/invalid/dotted_declaration_key_variable.esm"
        )),
        vec![("/models/M/variables/x.y".to_string(), "x.y".to_string())]
    );
}

/// Every declaration map the rule names, inline subsystems at any depth
/// included; index sets and operators keep dotted names legitimately.
#[test]
fn every_declaration_map_is_checked_for_dotted_keys() {
    let doc = serde_json::json!({
        "esm": "2.6.0",
        "metadata": {"name": "dotted"},
        "index_sets": {"coarse.x": {"kind": "interval", "size": 2}},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "units": "1", "default": 0.0}},
            "equations": [{"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": 0.0}],
            "subsystems": {
                "S.T": {"variables": {}, "equations": []},
                "S": {
                    "variables": {},
                    "equations": [],
                    "subsystems": {"Inner": {
                        "variables": {"a.b": {"type": "parameter", "units": "1", "default": 1.0}},
                        "equations": []
                    }}
                }
            }
        }},
        "reaction_systems": {"R.Q": {
            "species": {"x.y": {"units": "mol/mol", "default": 0.0}},
            "parameters": {"k.1": {"units": "1/s", "default": 1.0}},
            "reactions": []
        }}
    });
    assert_eq!(
        dotted_key_findings(&doc.to_string()),
        vec![
            ("/models/M/subsystems/S.T".to_string(), "S.T".to_string()),
            (
                "/models/M/subsystems/S/subsystems/Inner/variables/a.b".to_string(),
                "a.b".to_string()
            ),
            ("/reaction_systems/R.Q".to_string(), "R.Q".to_string()),
            (
                "/reaction_systems/R.Q/parameters/k.1".to_string(),
                "k.1".to_string()
            ),
            (
                "/reaction_systems/R.Q/species/x.y".to_string(),
                "x.y".to_string()
            ),
        ]
    );
}

/// A document built in code never meets the schema, so the typed walk in
/// `validate` reports the key, and a build refuses it with the same code.
#[test]
fn a_dotted_key_in_a_typed_document_is_rejected_by_validate_and_the_build() {
    let source = include_str!("../../../tests/valid/minimal_chemistry.esm");
    let mut file = load_string(source).expect("fixture loads");
    let model = file
        .models
        .as_mut()
        .and_then(|m| m.values_mut().next())
        .expect("fixture has a model");
    let (_, var) = model.variables.first().expect("model declares a variable");
    let var = var.clone();
    model.variables.insert("p.q".to_string(), var);
    let found: Vec<String> = validate(&file)
        .structural_errors
        .into_iter()
        .filter(|e| matches!(e.code, StructuralErrorCode::DottedDeclarationKey))
        .map(|e| e.path)
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].ends_with("/variables/p.q"), "{found:?}");

    let raw = serde_json::from_str::<serde_json::Value>(include_str!(
        "../../../tests/invalid/dotted_declaration_key_model.esm"
    ))
    .unwrap();
    let Err(err) = esm_problem(&raw, (0.0, 1.0), ProblemOptions::default()) else {
        panic!("a dotted declaration key must be refused at build");
    };
    assert!(err.to_string().contains("dotted_declaration_key"), "{err}");
}

// ---------------------------------------------------------------------------
// esm-spec §4.9.1.4 — a model and a reaction system MUST NOT share a key.
//
// The first segment of a scoped reference is looked up in `models` or
// `reaction_systems`, so the two maps share one namespace. The schema cannot
// relate two maps' keys, so the load refuses the document with the finding,
// and a document built in code meets the typed check in `validate` and the
// build.
// ---------------------------------------------------------------------------

#[test]
fn a_model_and_reaction_system_sharing_a_key_is_rejected_at_load() {
    let fixture = include_str!("../../../tests/invalid/duplicate_component_key.esm");
    let result = validate_text(fixture, None);
    assert!(!result.is_valid);
    assert!(
        result.schema_errors.is_empty(),
        "{:?}",
        result.schema_errors
    );
    let found: Vec<(String, String)> = result
        .structural_errors
        .iter()
        .filter(|e| matches!(e.code, StructuralErrorCode::DuplicateComponentKey))
        .map(|e| {
            (
                e.path.clone(),
                e.details["name"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    assert_eq!(
        found,
        vec![("/reaction_systems/X".to_string(), "X".to_string())]
    );
    assert_fixture_load_rejected(
        "duplicate_component_key.esm",
        fixture,
        &["duplicate_component_key", "/reaction_systems/X"],
    );

    let raw = serde_json::from_str::<serde_json::Value>(fixture).unwrap();
    let Err(err) = esm_problem(&raw, (0.0, 1.0), ProblemOptions::default()) else {
        panic!("a model and a reaction system sharing a key must be refused at build");
    };
    assert!(err.to_string().contains("duplicate_component_key"), "{err}");
}

/// A document built in code never meets the load, so the typed check in
/// `validate` reports the collision, and a build refuses it with the same code.
#[test]
fn a_shared_component_key_in_a_typed_document_is_rejected_by_validate_and_the_build() {
    let mut file = load_string(include_str!("../../../tests/valid/minimal_chemistry.esm"))
        .expect("fixture loads");
    let systems = file
        .reaction_systems
        .as_mut()
        .expect("fixture has reaction systems");
    let system = systems
        .values()
        .next()
        .cloned()
        .expect("fixture has a reaction system");
    let name = "a/b".to_string();
    systems.insert(name.clone(), system);
    let models = file.models.as_mut().expect("fixture has a model");
    let model = models
        .values()
        .next()
        .cloned()
        .expect("fixture has a model");
    models.insert(name.clone(), model);
    let found: Vec<String> = validate(&file)
        .structural_errors
        .into_iter()
        .filter(|e| matches!(e.code, StructuralErrorCode::DuplicateComponentKey))
        .map(|e| e.path)
        .collect();
    assert_eq!(found, ["/reaction_systems/a~1b"]);

    let refusal = earthsci_ast::flatten(&file).expect_err("flatten must refuse the collision");
    assert_eq!(refusal.code(), Some("duplicate_component_key"));
    assert!(matches!(
        refusal,
        FlattenError::DuplicateComponentKey { ref path, ref message }
            if path == "/reaction_systems/a~1b" && message.contains("a/b")
    ));
    assert!(refusal.to_string().contains("/reaction_systems/a~1b"));

    let Err(err) = esm_problem(&file, (0.0, 1.0), ProblemOptions::default()) else {
        panic!("a model and a reaction system sharing a key must be refused at build");
    };
    assert!(err.to_string().contains("duplicate_component_key"), "{err}");
}

// ---------------------------------------------------------------------------
// esm-spec §4.9.1.5 / §4.9.1.6 — the independent variable MUST NOT contain
// `.`, and a walked key MUST NOT be empty.
//
// Both ride the `dotted_declaration_key` walk. The schema refuses each too,
// so a loaded document carries the findings on its load refusal; a document
// built in code meets the typed check in `validate`, the flatten and the
// build.
// ---------------------------------------------------------------------------

/// Every finding of `code` in a document as text, as `(path, name)`, sorted.
fn name_findings(source: &str, code: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = validate_text(source, None)
        .structural_errors
        .into_iter()
        .filter(|e| e.code.as_str() == code)
        .map(|e| {
            (
                e.path,
                e.details["name"].as_str().unwrap_or("?").to_string(),
            )
        })
        .collect();
    out.sort();
    out
}

#[test]
fn a_dotted_independent_variable_is_rejected_at_load_validate_flatten_and_build() {
    let fixture = include_str!("../../../tests/invalid/dotted_independent_variable.esm");
    assert_eq!(
        name_findings(fixture, "dotted_independent_variable"),
        vec![(
            "/domain/independent_variable".to_string(),
            "A.x".to_string()
        )]
    );
    assert_fixture_load_rejected(
        "dotted_independent_variable.esm",
        fixture,
        &[
            "dotted_independent_variable",
            "/domain/independent_variable",
        ],
    );

    // A document built in code: the minimal model with time renamed `A.x`.
    let mut file = load_string(include_str!("../../../tests/valid/minimal_chemistry.esm"))
        .expect("fixture loads");
    file.domain
        .get_or_insert_with(Default::default)
        .independent_variable = Some("A.x".to_string());
    let found: Vec<String> = validate(&file)
        .structural_errors
        .into_iter()
        .filter(|e| matches!(e.code, StructuralErrorCode::DottedIndependentVariable))
        .map(|e| e.path)
        .collect();
    assert_eq!(found, vec!["/domain/independent_variable".to_string()]);
    let err = flatten(&file).expect_err("flatten must refuse a dotted independent variable");
    assert_eq!(err.code(), Some("dotted_independent_variable"), "{err}");
    let Err(err) = esm_problem(&file, (0.0, 1.0), ProblemOptions::default()) else {
        panic!("a dotted independent variable must be refused at build");
    };
    assert!(
        err.to_string().contains("dotted_independent_variable"),
        "{err}"
    );
}

#[test]
fn an_empty_declaration_key_is_rejected_at_load_validate_flatten_and_build() {
    let fixture = include_str!("../../../tests/invalid/empty_declaration_key.esm");
    assert_eq!(
        name_findings(fixture, "empty_declaration_key"),
        vec![("/models/".to_string(), String::new())]
    );
    assert_fixture_load_rejected(
        "empty_declaration_key.esm",
        fixture,
        &["empty_declaration_key", "/models/"],
    );

    // Every walked map, inline subsystems at any depth included.
    let doc = serde_json::json!({
        "esm": "2.6.0",
        "metadata": {"name": "empty"},
        "models": {"M": {
            "variables": {"": {"type": "parameter", "units": "1", "default": 1.0}},
            "equations": [],
            "subsystems": {"S": {
                "variables": {},
                "equations": [],
                "subsystems": {"": {"variables": {}, "equations": []}}
            }}
        }},
        "reaction_systems": {"R": {
            "species": {"": {"units": "mol/mol", "default": 0.0}},
            "parameters": {},
            "reactions": []
        }}
    });
    assert_eq!(
        name_findings(&doc.to_string(), "empty_declaration_key"),
        vec![
            (
                "/models/M/subsystems/S/subsystems/".to_string(),
                String::new()
            ),
            ("/models/M/variables/".to_string(), String::new()),
            ("/reaction_systems/R/species/".to_string(), String::new()),
        ]
    );

    // A document built in code.
    let mut file = load_string(include_str!("../../../tests/valid/minimal_chemistry.esm"))
        .expect("fixture loads");
    let models = file.models.as_mut().expect("fixture has a model");
    let model = models
        .values()
        .next()
        .cloned()
        .expect("fixture has a model");
    models.insert(String::new(), model);
    let found: Vec<String> = validate(&file)
        .structural_errors
        .into_iter()
        .filter(|e| matches!(e.code, StructuralErrorCode::EmptyDeclarationKey))
        .map(|e| e.path)
        .collect();
    assert_eq!(found, vec!["/models/".to_string()]);
    let err = flatten(&file).expect_err("flatten must refuse an empty key");
    assert_eq!(err.code(), Some("empty_declaration_key"), "{err}");
    let Err(err) = esm_problem(&file, (0.0, 1.0), ProblemOptions::default()) else {
        panic!("an empty declaration key must be refused at build");
    };
    assert!(err.to_string().contains("empty_declaration_key"), "{err}");
}

// ---------------------------------------------------------------------------
// esm-spec §4.6 "References inside a component" (Q-132) — a dotted reference
// whose first segment is one of the component's own subsystem keys is read
// below the component only, with no fallback to the top level.
// ---------------------------------------------------------------------------

#[test]
fn a_reference_headed_by_a_local_subsystem_never_falls_back_to_the_top_level() {
    let fixture = include_str!("../../../tests/invalid/scoped_ref_local_head_no_fallback.esm");
    let file = load_string(fixture).expect("the fixture loads (schema_errors: [])");
    let found: Vec<(String, String, String)> = validate(&file)
        .structural_errors
        .into_iter()
        .map(|e| (e.code.to_string(), e.path, e.message))
        .collect();
    assert_eq!(
        found,
        vec![(
            "unresolved_scoped_ref".to_string(),
            "/models/A/equations/0/rhs".to_string(),
            "Scoped reference 'B.k' cannot be resolved: 'B' is a subsystem of 'A', which \
             declares no 'k'"
                .to_string()
        )]
    );

    // Namespacing would read it as the undeclared `A.B.k`: the flatten and the
    // build refuse it.
    let err = flatten(&file).expect_err("flatten must refuse the dangling local reference");
    assert_eq!(err.code(), Some("unresolved_scoped_ref"), "{err}");
    assert!(
        err.to_string().contains("/models/A/equations/0/rhs"),
        "{err}"
    );
    let Err(err) = esm_problem(&file, (0.0, 1.0), ProblemOptions::default()) else {
        panic!("the dangling local reference must be refused at build");
    };
    assert!(err.to_string().contains("unresolved_scoped_ref"), "{err}");

    // The local reading resolves, and the top-level one still does from a
    // component with no subsystem of that name.
    let mut doc: serde_json::Value = serde_json::from_str(fixture).unwrap();
    doc["models"]["A"]["equations"][0]["rhs"] = serde_json::json!("B.m");
    doc["models"]["B"]["variables"]["z"] = serde_json::json!(
        {"type": "unknown", "units": "1", "default": 0.0});
    doc["models"]["B"]["equations"] = serde_json::json!(
        [{"lhs": {"op": "D", "args": ["z"], "wrt": "t"}, "rhs": "B.k"}]);
    let file = load_string(&doc.to_string()).expect("loads");
    let errors = validate(&file).structural_errors;
    assert!(errors.is_empty(), "{errors:?}");
    flatten(&file).expect("both readings resolve");
}

#[test]
fn local_reference_preflight_walks_a_shared_dag_without_expanding_it() {
    let mut file = load_string(include_str!(
        "../../../tests/invalid/scoped_ref_local_head_no_fallback.esm"
    ))
    .expect("fixture loads");
    let mut rhs = Expr::Variable("B.k".into());
    for _ in 0..32 {
        rhs = Expr::operator(ExpressionNode {
            op: "+".into(),
            args: vec![rhs.clone(), rhs],
            ..Default::default()
        });
    }
    file.models.as_mut().unwrap()["A"].equations[0].rhs = rhs;
    let err = flatten(&file).expect_err("shared expression still reads a missing member");
    assert_eq!(err.code(), Some("unresolved_scoped_ref"));
    assert!(
        err.to_string().contains("/models/A/equations/0/rhs"),
        "{err}"
    );
}

// ---------------------------------------------------------------------------
// esm-spec §4.9.4 "Where the balance is checked" (Q-134) — validate counts a
// top-level model with its inline subsystems; flatten counts the composed
// system once.
// ---------------------------------------------------------------------------

/// A model whose subsystem's unknown the parent's equation defines balances
/// as one system; neither half is reported on its own.
#[test]
fn a_subsystem_is_balanced_with_its_top_level_model() {
    let doc = |parent_equations: serde_json::Value| {
        serde_json::json!({
            "esm": "2.6.0",
            "metadata": {"name": "balance"},
            "models": {"M": {
                "variables": {"y": {"type": "unknown", "units": "1", "default": 0.0}},
                "equations": parent_equations,
                "subsystems": {"Sub": {
                    "variables": {
                        "x": {"type": "unknown", "units": "1", "default": 1.0},
                        "k": {"type": "parameter", "units": "1", "default": 1.0}
                    },
                    "equations": []
                }}
            }}
        })
    };
    let dy = serde_json::json!({"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": "Sub.x"});
    let dx = serde_json::json!({"lhs": {"op": "D", "args": ["Sub.x"], "wrt": "t"},
                                "rhs": {"op": "-", "args": ["Sub.k"]}});
    let balanced = load_string(&doc(serde_json::json!([dy, dx])).to_string()).expect("loads");
    let errors = validate(&balanced).structural_errors;
    assert!(errors.is_empty(), "{errors:?}");
    flatten(&balanced).expect("the balanced model flattens");

    let short = load_string(&doc(serde_json::json!([dy])).to_string()).expect("loads");
    let findings: Vec<_> = validate(&short)
        .structural_errors
        .into_iter()
        .filter(|e| matches!(e.code, StructuralErrorCode::EquationCountMismatch))
        .collect();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].path, "/models/M");
    assert_eq!(
        findings[0].message,
        "Number of equations (1) does not match number of unknowns (2)"
    );
    assert_eq!(
        findings[0].details,
        serde_json::json!({
            "unknowns": ["Sub.x", "y"],
            "equations": 1,
            "missing_equations_for": ["Sub.x"],
        })
    );
    let err = flatten(&short).expect_err("the flattened system is short one equation");
    assert_eq!(err.code(), Some("equation_count_mismatch"), "{err}");
    assert!(err.to_string().contains("M.Sub.x"), "{err}");
    let Err(err) = esm_problem(&short, (0.0, 1.0), ProblemOptions::default()) else {
        panic!("the build must refuse the unbalanced system");
    };
    assert!(err.to_string().contains("equation_count_mismatch"), "{err}");
}

/// A model a coupling entry names, and an operator model, are skipped at
/// validate; the flatten checks the composed system, where a species no
/// equation targets is not counted.
#[test]
fn coupled_and_operator_models_are_balanced_at_flatten_only() {
    let doc = serde_json::json!({
        "esm": "2.6.0",
        "metadata": {"name": "coupled"},
        "models": {
            "Lone": {
                "variables": {"u": {"type": "unknown", "units": "1", "default": 0.0}},
                "equations": []
            },
            "Op": {
                "variables": {"q": {"type": "unknown", "units": "1", "default": 0.0}},
                "equations": [{"lhs": {"op": "D", "args": ["_var"], "wrt": "t"}, "rhs": 0.0}]
            },
            "Src": {
                "variables": {"s": {"type": "unknown", "units": "1", "default": 0.0}},
                "equations": []
            },
            "Dst": {
                "variables": {"d": {"type": "unknown", "units": "1", "default": 0.0}},
                "equations": [{"lhs": {"op": "D", "args": ["d"], "wrt": "t"}, "rhs": 0.0}]
            }
        },
        "coupling": [{"type": "variable_map", "from": "Src.s", "to": "Dst.d",
                      "transform": "identity"}]
    });
    let file = load_string(&doc.to_string()).expect("loads");
    let mut paths: Vec<String> = validate(&file)
        .structural_errors
        .into_iter()
        .filter(|e| matches!(e.code, StructuralErrorCode::EquationCountMismatch))
        .map(|e| e.path)
        .collect();
    paths.sort();
    assert_eq!(paths, vec!["/models/Lone".to_string()]);

    // Inert species: no reaction touches `C`, so no equation targets it, and
    // it is not counted; the reaction system flattens balanced.
    let rs = serde_json::json!({
        "esm": "2.6.0",
        "metadata": {"name": "inert"},
        "reaction_systems": {"R": {
            "species": {
                "A": {"units": "mol/mol", "default": 1.0},
                "C": {"units": "mol/mol", "default": 1.0}
            },
            "parameters": {"k": {"units": "1/s", "default": 1.0}},
            "reactions": [{"id": "r1", "substrates": [{"species": "A", "stoichiometry": 1}],
                           "products": null, "rate": "k"}]
        }}
    });
    let file = load_string(&rs.to_string()).expect("loads");
    flatten(&file).expect("an inert species is not a balance defect");
}

// ---------------------------------------------------------------------------
// esm-spec §6.3 — inline array data is only a SHAPED variable's value.
//
// On a variable with no `shape` there is nothing for the array to fill and no
// scalar reading of it. The build pipeline used to bind such a parameter to a
// fabricated 0.0 and now keeps it out of scope; `array_default_without_shape`
// rejects the declaration at load instead.
// ---------------------------------------------------------------------------

#[test]
fn an_array_default_on_an_unshaped_variable_is_rejected() {
    let fixture = include_str!("../../../tests/invalid/array_default_without_shape.esm");
    let result =
        validate(&load_string(fixture).expect("fixture must load: the rule is a TYPED check"));
    let mut found: Vec<(String, String)> = result
        .structural_errors
        .iter()
        .filter(|e| matches!(e.code, StructuralErrorCode::ArrayDefaultWithoutShape))
        .map(|e| {
            (
                e.path.clone(),
                e.details["variable_type"]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
            )
        })
        .collect();
    found.sort();
    // The top-level parameter and the subsystem's unknown, and NOT the shaped
    // control `w`, which carries the same data legally.
    assert_eq!(
        found,
        vec![
            (
                "/models/Decay/subsystems/Inner/variables/x/default".to_string(),
                "unknown".to_string()
            ),
            (
                "/models/Decay/variables/k/default".to_string(),
                "parameter".to_string()
            ),
        ]
    );
    assert!(!result.is_valid);
}

// ---------------------------------------------------------------------------
// esm-spec §6.3.1 "What a left-hand side may name" (user rulings 2026-09-29)
// ---------------------------------------------------------------------------

fn lhs_findings(fixture: &str) -> Vec<(String, String)> {
    let file = load_string(fixture).expect("loads");
    validate(&file)
        .structural_errors
        .iter()
        .filter(|e| {
            matches!(
                e.code,
                StructuralErrorCode::EquationDefinesParameter
                    | StructuralErrorCode::UnboundIndexSymbol
            )
        })
        .map(|e| (e.code.to_string(), e.path.clone()))
        .collect()
}

/// An equation defining a parameter — locally or through a scoped reference
/// into a subsystem — is `equation_defines_parameter` at its `lhs`.
#[test]
fn an_equation_defining_a_parameter_is_rejected() {
    let fixture = include_str!("../../../tests/invalid/equation_defines_parameter.esm");
    assert_fixture_structurally_rejected(
        "equation_defines_parameter",
        fixture,
        StructuralErrorCode::EquationDefinesParameter,
    );
    assert_eq!(
        lhs_findings(fixture),
        vec![
            (
                "equation_defines_parameter".to_string(),
                "/models/Top/equations/0/lhs".to_string()
            ),
            (
                "equation_defines_parameter".to_string(),
                "/models/Top/equations/1/lhs".to_string()
            ),
        ]
    );
}

/// A left-hand-side subscript no `faq` binds is `unbound_index_symbol`.
#[test]
fn a_free_index_symbol_on_a_left_hand_side_is_rejected() {
    let fixture = include_str!("../../../tests/invalid/unbound_index_symbol.esm");
    assert_fixture_structurally_rejected(
        "unbound_index_symbol",
        fixture,
        StructuralErrorCode::UnboundIndexSymbol,
    );
    assert_eq!(
        lhs_findings(fixture),
        vec![(
            "unbound_index_symbol".to_string(),
            "/models/M/equations/0/lhs".to_string()
        )]
    );
}

/// The explicit-`faq` spellings, and the bare-index definition whose subscript
/// the right-hand `faq` binds, name nothing wrong.
#[test]
fn bound_left_hand_subscripts_and_defined_unknowns_are_accepted() {
    for (name, fixture) in [
        (
            "pure_pointwise",
            include_str!("../../../tests/valid/cadence/pure_pointwise.esm"),
        ),
        (
            "discrete_variable_refresh",
            include_str!("../../../tests/valid/faq/discrete_variable_refresh.esm"),
        ),
        (
            "observed_bare_index_lhs",
            include_str!(
                "../../../tests/conformance/pde_inline_observed_indexed_lhs/fixtures/observed_bare_index_lhs.esm"
            ),
        ),
    ] {
        assert!(
            lhs_findings(fixture).is_empty(),
            "{name}: {:?}",
            lhs_findings(fixture)
        );
    }
    for (name, fixture) in [
        (
            "pure_pointwise",
            include_str!("../../../tests/valid/cadence/pure_pointwise.esm"),
        ),
        (
            "discrete_variable_refresh",
            include_str!("../../../tests/valid/faq/discrete_variable_refresh.esm"),
        ),
    ] {
        let result = validate(&load_string(fixture).expect("loads"));
        assert!(result.is_valid, "{name}: {:?}", result.structural_errors);
    }
}

/// `esm_problem` refuses a parameter-defining equation by name under every
/// compiler and every `Rhs` mode; it used to drop the equation and answer with
/// the parameter's default.
#[test]
fn esm_problem_refuses_an_equation_defining_a_parameter() {
    let fixture = include_str!("../../../tests/invalid/equation_defines_parameter.esm");
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        for rhs in [Rhs::Auto, Rhs::Always, Rhs::Never] {
            let raw: serde_json::Value = serde_json::from_str(fixture).unwrap();
            let err = match esm_problem(
                &raw,
                (0.0, 1.0),
                ProblemOptions {
                    compiler: Some(compiler),
                    rhs,
                    ..Default::default()
                },
            ) {
                Ok(_) => panic!("{compiler:?}/{rhs:?} built a parameter-defining equation"),
                Err(e) => {
                    assert_eq!(e.code(), Some("equation_defines_parameter"), "{e}");
                    e.to_string()
                }
            };
            assert!(
                err.contains("equation_defines_parameter") && err.contains("Top.sub.L"),
                "{compiler:?}/{rhs:?}: {err}"
            );
        }
    }
}

#[test]
fn esm_problem_recognizes_a_metaparameter_subscript_on_an_implicit_equation() {
    let raw = serde_json::json!({
        "esm": SCHEMA_VERSION,
        "metadata": {"name": "bound_lhs", "authors": ["t"]},
        "metaparameters": {"k": {"type": "integer", "default": 1}},
        "index_sets": {"cells": {"kind": "interval", "size": 4}},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "units": "1", "shape": ["cells"], "default": 1.0}
            },
            "equations": [{
                "lhs": {"op": "index", "args": [{"op": "D", "args": ["u"], "wrt": "t"}, "k"]},
                "rhs": 0.0
            }]
        }}
    });
    let Err(err) = esm_problem(&raw, (0.0, 1.0), ProblemOptions::default()) else {
        panic!("an implicit equation must be refused");
    };
    assert_eq!(err.code(), Some("unsupported_construct"), "{err}");
}

/// `esm_problem` refuses a left-hand-side subscript no `faq` binds with the
/// code `code()` returns, not only in its message.
#[test]
fn esm_problem_refuses_an_unbound_index_symbol_with_its_code() {
    // An observed defined at `index(y, j)` with `j` bound by nothing; the
    // right-hand `faq` binds `i`.
    let raw = serde_json::json!({
        "esm": SCHEMA_VERSION,
        "metadata": {"name": "unbound_lhs", "authors": ["t"]},
        "index_sets": {"cells": {"kind": "interval", "size": 4}},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "units": "1", "shape": ["cells"], "default": 1.0},
                "y": {"type": "unknown", "units": "1", "shape": ["cells"]}
            },
            "equations": [
                {"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                 "rhs": {"op": "*", "args": [-1.0, "u"]}},
                {"lhs": {"op": "index", "args": ["y", "j"]},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                         "ranges": {"i": {"from": "cells"}},
                         "expr": {"op": "index", "args": ["u", "i"]}}}
            ]
        }}
    });
    let Err(err) = esm_problem(&raw, (0.0, 1.0), ProblemOptions::default()) else {
        panic!("an unbound index symbol must be refused");
    };
    assert_eq!(err.code(), Some("unbound_index_symbol"), "{err}");
    assert!(err.to_string().contains("unbound_index_symbol"), "{err}");
}

/// esm-spec §4.9.1 (iii): a free coordinate symbol on either side of an
/// initialization equation — any equation that mentions `ic`, not only an
/// explicit initial condition in either spelling (`ic(u) ~ e`, `e ~ ic(u)`) —
/// is a spatial coordinate, not an undefined variable.
#[test]
fn a_free_coordinate_in_an_explicit_initial_condition_is_not_undefined() {
    for (lhs, rhs) in [
        (
            serde_json::json!({"op": "ic", "args": ["u"]}),
            serde_json::json!({"op": "*", "args": [2, "lat"]}),
        ),
        (
            serde_json::json!({"op": "*", "args": [2, "lat"]}),
            serde_json::json!({"op": "ic", "args": ["u"]}),
        ),
        // Any equation that mentions `ic` is an initialization equation, and
        // its free coordinate symbols are in scope on either side (§11.4.3).
        (
            serde_json::json!({"op": "*", "args": [{"op": "ic", "args": ["u"]}, 2]}),
            serde_json::json!({"op": "*", "args": [2, "lat"]}),
        ),
        (
            serde_json::json!({"op": "+", "args": [{"op": "ic", "args": ["u"]}, "lat"]}),
            serde_json::json!(0.0),
        ),
    ] {
        let doc = serde_json::json!({
            "esm": "2.5.0",
            "metadata": {"name": "coordinate_ic"},
            "models": {"M": {
                "variables": {"u": {"type": "unknown", "units": "1", "default": 0.0}},
                "equations": [
                    {"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": 0.0},
                    {"lhs": lhs, "rhs": rhs}
                ]
            }}
        });
        let r = validate_text(&doc.to_string(), None);
        assert!(
            !r.structural_errors
                .iter()
                .any(|e| matches!(e.code, StructuralErrorCode::UndefinedVariable)),
            "{:?}",
            r.structural_errors
        );
    }
}

/// The coordinate fixture, and the deprecated `initialization_equations`
/// spelling the loader rewrites into `ic(u) ~ 2·lon`: both validate, the
/// latter with only its `deprecated_field` warning.
#[test]
fn a_coordinate_in_any_initialization_equation_validates() {
    let r = validate_text(
        include_str!(
            "../../../tests/valid/initial_conditions/coordinate_in_initialization_equation.esm"
        ),
        None,
    );
    assert!(
        r.is_valid,
        "{:?} {:?}",
        r.schema_errors, r.structural_errors
    );

    let doc = serde_json::json!({
        "esm": "2.6.0",
        "metadata": {"name": "deprecated_init"},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "units": "1"}},
            "equations": [{"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": 0.0}],
            "initialization_equations": [{"lhs": "u", "rhs": {"op": "*", "args": [2, "lon"]}}]
        }}
    });
    let r = validate_text(&doc.to_string(), None);
    assert!(
        r.is_valid,
        "{:?} {:?}",
        r.schema_errors, r.structural_errors
    );
}

#[test]
fn initialization_coordinates_do_not_enter_other_models() {
    let mut doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/valid/initial_conditions/coordinate_in_initialization_equation.esm"
    ))
    .unwrap();
    doc["models"]["Other"] = serde_json::json!({
        "variables": {"v": {"type": "unknown", "units": "1"}},
        "equations": [{"lhs": {"op": "D", "args": ["v"], "wrt": "t"}, "rhs": "lon"}]
    });
    let result = validate_text(&doc.to_string(), None);
    let undefined: Vec<_> = result
        .structural_errors
        .iter()
        .filter(|e| matches!(e.code, StructuralErrorCode::UndefinedVariable))
        .map(|e| e.path.as_str())
        .collect();
    assert_eq!(undefined, ["/models/Other/equations/0/rhs"]);

    doc["index_sets"] = serde_json::json!({"lon": {"kind": "interval", "size": 2}});
    let result = validate_text(&doc.to_string(), None);
    assert!(
        result
            .structural_errors
            .iter()
            .all(|e| e.code.as_str() != "undefined_variable"),
        "{:?}",
        result.structural_errors
    );
}

#[test]
fn warns_when_default_relative_tolerance_can_loosen_an_authored_absolute_bound() {
    let source = r#"{
        "esm": "2.6.0",
        "metadata": {"name": "ToleranceWarning"},
        "models": {"M": {
            "variables": {"y": {"type": "unknown"}},
            "equations": [{"lhs": "y", "rhs": 1}],
            "tolerance": {"abs": 0},
            "tests": [
                {"id": "inherits_abs", "time_span": {"start": 0, "end": 1},
                 "assertions": [
                    {"variable": "y", "time": 1, "expected": 1},
                    {"variable": "y", "time": 1, "expected": 0},
                    {"variable": "y", "time": 1, "expected": 1, "tolerance": {"rel": 0}}
                 ]},
                {"id": "inherits_rel", "time_span": {"start": 0, "end": 1},
                 "tolerance": {"rel": 1e-5},
                 "assertions": [{"variable": "y", "time": 1, "expected": 1}]}
            ]
        }}
    }"#;
    let result = validate(&load_string(source).unwrap());
    assert!(result.is_valid, "{:?}", result.structural_errors);
    let warnings = result
        .warnings
        .iter()
        .filter(|w| w.code == "tolerance_abs_not_binding");
    assert_eq!(
        warnings.map(|w| w.path.as_str()).collect::<Vec<_>>(),
        ["/models/M/tests/0/assertions/0/tolerance"]
    );
}

/// esm-spec §4.9.4 item 1 (Q-149): every equation writing one arrayed unknown
/// counts as one equation at validate, so an interior stencil and its two
/// boundary equations are one equation for `u`, and a dangling scalar is
/// still reported.
#[test]
fn validate_counts_the_region_equations_of_an_arrayed_unknown_as_one() {
    let path =
        common::repo_tests_dir().join("conformance/array_region_cover/fixtures/cover_exact.esm");
    let mut doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    doc["models"]["Rod"]["variables"]["w"] =
        serde_json::json!({"type": "unknown", "units": "1", "default": 0.0});
    let file = load_string(&doc.to_string()).expect("loads");
    let found: Vec<_> = validate(&file)
        .structural_errors
        .into_iter()
        .filter(|e| e.code.to_string() == "equation_count_mismatch")
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        found[0].details,
        serde_json::json!({
            "unknowns": ["u", "w"],
            "equations": 1,
            "missing_equations_for": ["w"],
        })
    );
}

/// esm-spec §4.6 one level down (the Q-150 ruling): validate walks each
/// subsystem's references in its own scope, so a bare name the subsystem does
/// not declare and a dotted one headed by its own subsystem key but not
/// declared below it are reported at the subsystem's pointer, with the
/// details tests/invalid/expected_errors.json pins.
#[test]
fn a_subsystem_reads_its_references_in_its_own_scope() {
    let expected =
        common::read_json(common::repo_root().join("tests/invalid/expected_errors.json"));
    for name in [
        "undefined_variable_in_subsystem.esm",
        "scoped_ref_local_head_no_fallback_nested.esm",
        "scoped_ref_local_head_no_fallback.esm",
    ] {
        let file = load_path(common::repo_root().join("tests/invalid").join(name))
            .unwrap_or_else(|e| panic!("{name} must load: {e}"));
        let found = validate(&file).structural_errors;
        let want = expected[name]["structural_errors"].as_array().unwrap();
        assert_eq!(found.len(), want.len(), "{name}: {found:?}");
        for (got, want) in found.iter().zip(want) {
            assert_eq!(got.code.to_string(), want["code"], "{name}");
            assert_eq!(got.path, want["path"], "{name}");
            for (key, value) in want["details"].as_object().unwrap() {
                assert_eq!(&got.details[key], value, "{name}: details.{key}");
            }
        }
    }
}

#[test]
fn validates_solved_initial_shape() {
    assert_fixture_structurally_rejected(
        "initial_condition_solved_long",
        include_str!(
            "../../../tests/conformance/declared_shape_cover/fixtures/initial_condition_solved_long.esm"
        ),
        StructuralErrorCode::ArrayShapeMismatch,
    );
}
