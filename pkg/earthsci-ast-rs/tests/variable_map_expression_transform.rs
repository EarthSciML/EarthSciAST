//! Integration tests for the `variable_map.transform` expression widening
//! (esm-spec §10.4, v0.8.0): a coupling `variable_map`'s `transform` may be an
//! Expression operator node instead of one of the legacy named strings. The
//! flattener then removes the target parameter and re-declares it as an
//! observed defined by the transform expression VERBATIM — identical to the
//! author having declared the target as an observed.
//!
//! Mirrors the Julia / Python reference semantics: serde round-trip, the
//! factor+expression rejection, the `from`-reference contract, load-time
//! template expansion against the RECEIVING component's registry, and the
//! end-to-end simulate path.

use earthsci_ast::{
    CouplingEntry, Equation, EsmFile, Expr, ExpressionNode, Metadata, Model, ModelVariable,
    VariableMapTransform, VariableType,
};
use earthsci_ast::{FlattenError, flatten, validate};
use indexmap::IndexMap;
use serde_json::json;
use std::collections::HashMap;

// ============================================================================
// Test helpers
// ============================================================================

fn empty_metadata() -> Metadata {
    Metadata {
        name: None,
        description: None,
        authors: None,
        license: None,
        created: None,
        modified: None,
        tags: None,
        references: None,
        system_class: None,
        dae_info: None,
        discretized_from: None,
        x_esd: None,
    }
}

fn empty_file() -> EsmFile {
    EsmFile {
        esm: "0.8.0".to_string(),
        metadata: empty_metadata(),
        ..Default::default()
    }
}

fn model_variable(var_type: VariableType, default: Option<f64>) -> ModelVariable {
    ModelVariable {
        lb: None,
        ub: None,
        element_type: None,
        default_units: None,
        var_type,
        units: None,
        default: default.map(Into::into),
        description: None,
        shape: None,
        location: None,
        distribution: None,
        update: None,
    }
}

fn make_model(variables: IndexMap<String, ModelVariable>, equations: Vec<Equation>) -> Model {
    Model {
        placeholder: None,
        analyses: None,
        subsystems: None,
        name: None,
        reference: None,
        variables,
        equations,
        discrete_events: None,
        continuous_events: None,
        description: None,
        tolerance: None,
        tests: None,
        initialization_equations: None,
        guesses: None,
        system_kind: None,
    }
}

fn ddt(var: &str) -> Expr {
    Expr::operator(ExpressionNode {
        op: "D".to_string(),
        args: vec![Expr::Variable(var.to_string())],
        wrt: Some("t".to_string()),
        ..Default::default()
    })
}

/// The canonical expression transform used throughout:
/// `2.0 * Src.F + Sink.offset`.
fn transform_node() -> ExpressionNode {
    ExpressionNode {
        op: "+".to_string(),
        args: vec![
            Expr::operator(ExpressionNode {
                op: "*".to_string(),
                args: vec![Expr::Number(2.0), Expr::Variable("Src.F".to_string())],
                ..Default::default()
            }),
            Expr::Variable("Sink.offset".to_string()),
        ],
        ..Default::default()
    }
}

/// The tiny scalar fixture: `Src` has observed `F = 4.0`; `Sink` has
/// parameters `offset` (default 1.5) and `F_in` (with units / description
/// metadata to verify carry-over), and state `u` with `d(u)/dt = F_in`;
/// coupling maps `Src.F -> Sink.F_in` via the given transform.
fn expression_transform_fixture(transform: VariableMapTransform, factor: Option<f64>) -> EsmFile {
    let mut vars_src = IndexMap::new();
    // An OBSERVED unknown: declared `unknown`, made observed by the
    // bare-variable-LHS equation `F ~ 4.0` on `Src` below (esm-spec 6.3.1).
    vars_src.insert("F".to_string(), model_variable(VariableType::Unknown, None));

    let mut vars_sink = IndexMap::new();
    vars_sink.insert(
        "offset".to_string(),
        model_variable(VariableType::Parameter, Some(1.5)),
    );
    let mut f_in = model_variable(VariableType::Parameter, None);
    f_in.units = Some("kg/s".to_string());
    f_in.description = Some("coupled inflow".to_string());
    vars_sink.insert("F_in".to_string(), f_in);
    vars_sink.insert(
        "u".to_string(),
        model_variable(VariableType::Unknown, Some(0.0)),
    );

    let mut models = IndexMap::new();
    models.insert(
        "Src".to_string(),
        make_model(
            vars_src,
            vec![Equation {
                comment: None,
                lhs: Expr::Variable("F".to_string()),
                rhs: Expr::Number(4.0),
            }],
        ),
    );
    models.insert(
        "Sink".to_string(),
        make_model(
            vars_sink,
            vec![Equation {
                comment: None,
                lhs: ddt("u"),
                rhs: Expr::Variable("F_in".to_string()),
            }],
        ),
    );

    EsmFile {
        component_templates: None,
        coordinates: None,
        solver: None,
        coupling_roles: None,
        models: Some(models),
        coupling: Some(vec![CouplingEntry::VariableMap {
            from: "Src.F".to_string(),
            to: "Sink.F_in".to_string(),
            transform,
            factor,
            lifting: None,
            description: None,
        }]),
        ..empty_file()
    }
}

/// Recursively collect every variable name in an expression tree.
fn collect_vars(expr: &Expr, out: &mut Vec<String>) {
    match expr {
        Expr::Variable(n) => out.push(n.clone()),
        Expr::Number(_) | Expr::Integer(_) => {}
        Expr::Operator(node) => {
            for a in &node.args {
                collect_vars(a, out);
            }
        }
    }
}

// ============================================================================
// (1) Serde: string -> Named, object -> Expression, lossless round-trip
// ============================================================================

#[test]
fn variable_map_expression_transform_serde_round_trip() {
    let entry_json = json!({
        "type": "variable_map",
        "from": "Src.F",
        "to": "Sink.F_in",
        "transform": {"op": "+", "args": [{"op": "*", "args": [2.0, "Src.F"]}, "Sink.offset"]}
    });

    let entry: CouplingEntry = serde_json::from_value(entry_json.clone()).unwrap();
    match &entry {
        CouplingEntry::VariableMap { transform, .. } => {
            let node = transform
                .as_expression()
                .expect("object transform must deserialize to the Expression arm");
            assert_eq!(node.op, "+");
            assert!(transform.is_expression());
            assert_eq!(transform.as_named(), None);
        }
        _ => panic!("Expected VariableMap variant"),
    }

    // Canonical round-trip: the transform structure round-trips, and the
    // integral float coefficient `2.0` canonicalizes to the integer `2`
    // (§5.5.3.1), matching the JS/Julia/Python bindings. Compare against the
    // canonical expected value rather than the raw `2.0` input.
    let expected_canonical = json!({
        "type": "variable_map",
        "from": "Src.F",
        "to": "Sink.F_in",
        "transform": {"op": "+", "args": [{"op": "*", "args": [2, "Src.F"]}, "Sink.offset"]}
    });
    let back = serde_json::to_value(&entry).unwrap();
    assert_eq!(back, expected_canonical);
}

#[test]
fn variable_map_named_transform_serde_round_trip() {
    let entry_json = json!({
        "type": "variable_map",
        "from": "Src.F",
        "to": "Sink.F_in",
        "transform": "param_to_var"
    });
    let entry: CouplingEntry = serde_json::from_value(entry_json.clone()).unwrap();
    match &entry {
        CouplingEntry::VariableMap { transform, .. } => {
            assert_eq!(transform.as_named(), Some("param_to_var"));
        }
        _ => panic!("Expected VariableMap variant"),
    }
    let back = serde_json::to_value(&entry).unwrap();
    assert_eq!(back, entry_json);
}

#[test]
fn variable_map_transform_rejects_bare_number() {
    // Expression transforms are always operator-node OBJECTS; a bare number
    // is neither a named transform nor an admissible Expression spelling.
    let entry_json = json!({
        "type": "variable_map",
        "from": "Src.F",
        "to": "Sink.F_in",
        "transform": 2.0
    });
    assert!(serde_json::from_value::<CouplingEntry>(entry_json).is_err());
}

// ============================================================================
// (2) factor + expression transform is rejected
// ============================================================================

#[test]
fn factor_with_expression_transform_rejected_by_validate() {
    let file = expression_transform_fixture(
        VariableMapTransform::Expression(transform_node()),
        Some(3.0),
    );
    let result = validate(&file);
    assert!(!result.is_valid);
    let err = result
        .structural_errors
        .iter()
        .find(|e| e.code.to_string() == "factor_with_expression_transform")
        .expect("expected a factor_with_expression_transform structural error");
    assert!(err.message.contains("takes no `factor`"), "{}", err.message);
    assert_eq!(err.path, "/coupling/0");
}

#[test]
fn factor_with_expression_transform_rejected_by_flatten() {
    let file = expression_transform_fixture(
        VariableMapTransform::Expression(transform_node()),
        Some(3.0),
    );
    let err = flatten(&file).expect_err("flatten must reject factor + expression transform");
    match err {
        FlattenError::VariableMapFactorWithExpression { from, to } => {
            assert_eq!(from, "Src.F");
            assert_eq!(to, "Sink.F_in");
        }
        other => panic!("expected VariableMapFactorWithExpression, got {other:?}"),
    }
}

#[test]
fn factor_with_expression_transform_rejected_by_load() {
    // The embedded schema's allOf guard restricts `factor` to the scaling
    // NAMED transforms, so an object-valued transform alongside `factor`
    // fails schema validation inside `load`.
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "factor_expr_reject", "authors": ["t"]},
        "models": {
            "Src": {"variables": {"F": {"type": "unknown"}}, "equations": [
                {"lhs": "F", "rhs": 4.0}]},
            "Sink": {
                "variables": {
                    "offset": {"type": "parameter", "default": 1.5},
                    "F_in": {"type": "parameter"},
                    "u": {"type": "unknown", "default": 0.0}
                },
                "equations": [
                    {"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": "F_in"}
                ]
            }
        },
        "coupling": [{
            "type": "variable_map",
            "from": "Src.F",
            "to": "Sink.F_in",
            "transform": {"op": "+", "args": [{"op": "*", "args": [2.0, "Src.F"]}, "Sink.offset"]},
            "factor": 3.0
        }]
    });
    let err = earthsci_ast::load_string(&doc.to_string())
        .expect_err("load must reject factor + expression transform");
    let msg = format!("{err}");
    assert!(
        msg.to_lowercase().contains("schema") || msg.contains("transform"),
        "unexpected error: {msg}"
    );
}

// ============================================================================
// (3) Flatten: expression transform -> observed, parameter removed
// ============================================================================

#[test]
fn flatten_expression_transform_creates_observed_and_removes_parameter() {
    let node = transform_node();
    let file = expression_transform_fixture(VariableMapTransform::Expression(node.clone()), None);
    let flat = flatten(&file).unwrap();

    // The target parameter is promoted out of the flattened parameters.
    assert!(!flat.parameters.contains_key("Sink.F_in"));
    // `Sink.offset` is untouched.
    assert!(flat.parameters.contains_key("Sink.offset"));

    // An observed named exactly `Sink.F_in` exists, defined by the transform
    // expression VERBATIM (fully-scoped references, no namespacing). From esm
    // 1.0.0 the DEFINITION is an equation with a bare-variable LHS, not a field
    // on the variable.
    let obs = flat
        .observed_variables
        .get("Sink.F_in")
        .expect("expected observed Sink.F_in");
    assert_eq!(obs.var_type, VariableType::Unknown);
    let defining = flat
        .equations
        .iter()
        .find(|eq| matches!(&eq.lhs, Expr::Variable(v) if v == "Sink.F_in"))
        .expect("expected a bare-LHS equation defining Sink.F_in");
    assert_eq!(defining.rhs, Expr::operator(node));
    // Units / description metadata carry over from the removed parameter.
    assert_eq!(obs.units.as_deref(), Some("kg/s"));
    assert_eq!(obs.description.as_deref(), Some("coupled inflow"));

    // The state equation still references Sink.F_in — NOT substituted; it now
    // resolves to the observed.
    let u_eq = flat
        .equations
        .iter()
        .find(|eq| {
            matches!(&eq.lhs,
                Expr::Operator(n) if n.op == "D"
                    && matches!(&n.args[0], Expr::Variable(v) if v == "Sink.u"))
        })
        .expect("expected equation for Sink.u");
    let mut vs = Vec::new();
    collect_vars(&u_eq.rhs, &mut vs);
    assert_eq!(vs, vec!["Sink.F_in".to_string()]);

    // Provenance names the expression transform.
    assert!(
        flat.metadata
            .coupling_rules_applied
            .iter()
            .any(|r| r.contains("variable_map(Src.F -> Sink.F_in, expression)")),
        "rules applied: {:?}",
        flat.metadata.coupling_rules_applied
    );
}

#[test]
fn flatten_expression_transform_missing_from_reference_errors() {
    // The transform references only Sink.offset — never the entry's `from`
    // variable Src.F — so flattening must fail.
    let node = ExpressionNode {
        op: "*".to_string(),
        args: vec![Expr::Number(2.0), Expr::Variable("Sink.offset".to_string())],
        ..Default::default()
    };
    let file = expression_transform_fixture(VariableMapTransform::Expression(node), None);
    let err = flatten(&file).expect_err("flatten must reject a transform that ignores `from`");
    assert_eq!(err.code(), Some("variable_map_transform_missing_from"));
    let msg = err.to_string();
    assert!(
        msg.contains("/coupling/0/transform") && msg.contains("Src.F") && msg.contains("Sink.F_in"),
        "{msg}"
    );
    match err {
        FlattenError::VariableMapExpressionMissingFrom { from, to, pointer } => {
            assert_eq!(from, "Src.F");
            assert_eq!(to, "Sink.F_in");
            assert_eq!(pointer, "/coupling/0/transform");
        }
        other => panic!("expected VariableMapExpressionMissingFrom, got {other:?}"),
    }
}

#[test]
fn flatten_expression_transform_unscoped_reference_is_undefined_variable() {
    // `offset` is bare where it means `Sink.offset`: every name a transform
    // reads, other than its own loop symbols and the independent variable,
    // must be fully scoped (esm-spec §10.4).
    let node = ExpressionNode {
        op: "*".to_string(),
        args: vec![
            Expr::Variable("Src.F".to_string()),
            Expr::Variable("offset".to_string()),
        ],
        ..Default::default()
    };
    let file = expression_transform_fixture(VariableMapTransform::Expression(node), None);
    let err = flatten(&file).expect_err("flatten must reject a bare name in a transform");
    assert_eq!(err.code(), Some("undefined_variable"));
    match err {
        FlattenError::VariableMapTransformUnscopedReference { name, pointer, .. } => {
            assert_eq!(name, "offset");
            assert_eq!(pointer, "/coupling/0/transform");
        }
        other => panic!("expected VariableMapTransformUnscopedReference, got {other:?}"),
    }
}

#[test]
fn flatten_expression_transform_admits_the_independent_variable() {
    // `t` is the independent variable; it is never namespaced.
    let node = ExpressionNode {
        op: "*".to_string(),
        args: vec![
            Expr::Variable("Src.F".to_string()),
            Expr::operator(ExpressionNode {
                op: "sin".to_string(),
                args: vec![Expr::Variable("t".to_string())],
                ..Default::default()
            }),
        ],
        ..Default::default()
    };
    let file = expression_transform_fixture(VariableMapTransform::Expression(node), None);
    flatten(&file).expect("a transform may read the independent variable bare");
}

// ============================================================================
// (4) Load-time template expansion in coupling transforms
// ============================================================================

#[test]
fn lower_templates_expands_coupling_transform_against_receiving_component() {
    let mut doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "coupling_transform_templates", "authors": ["t"]},
        "models": {
            "Src": {
                "variables": {"F": {"type": "unknown"}},
                "equations": [
                {"lhs": "F", "rhs": 4.0}]
            },
            "Sink": {
                "variables": {
                    "offset": {"type": "parameter", "default": 1.5},
                    "F_in": {"type": "parameter"},
                    "u": {"type": "unknown", "default": 0.0}
                },
                "operators": {
                    "double_plus": {
                        "params": ["x", "off"],
                        "body": {"op": "+", "args": [{"op": "*", "args": [2.0, "x"]}, "off"]}
                    }
                },
                "equations": [
                    {"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": "F_in"}
                ]
            }
        },
        "coupling": [{
            "type": "variable_map",
            "from": "Src.F",
            "to": "Sink.F_in",
            "transform": {
                "op": "apply_operator",
                "name": "double_plus",
                "args": [],
                "bindings": {"x": "Src.F", "off": "Sink.offset"}
            }
        }]
    });

    earthsci_ast::extension::lower_expression_templates::lower_expression_templates(&mut doc)
        .expect("template expansion");
    // Option B: `double_plus`'s body is pure evaluable-core, so the transform
    // reference SURVIVES load; `expand` produces the Option-A image the build
    // path sees (RFC out-of-line-expression-templates §7.7).
    earthsci_ast::extension::lower_expression_templates::expand(&mut doc).expect("expand");

    // The transform is rewritten against the RECEIVING component (`Sink`, the
    // first dot-segment of `to`) to the expanded AST.
    assert_eq!(
        doc["coupling"][0]["transform"],
        json!({"op": "+", "args": [{"op": "*", "args": [2.0, "Src.F"]}, "Sink.offset"]})
    );
    // The receiving component's templates block is stripped by `expand`.
    assert!(doc["models"]["Sink"].get("operators").is_none());
}

#[test]
fn lower_templates_leaves_apply_free_coupling_transform_untouched() {
    // The receiving component has no expression_templates block and the
    // transform contains no apply nodes: the pass must leave it unrewritten
    // and must NOT raise a "component lacking expression_templates" error.
    let transform =
        json!({"op": "+", "args": [{"op": "*", "args": [2.0, "Src.F"]}, "Sink.offset"]});
    let mut doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "no_templates_coupling", "authors": ["t"]},
        "models": {
            "Src": {
                "variables": {"F": {"type": "unknown"}},
                // Give Src a template so the pass has machinery to run — the
                // RECEIVING component (Sink) still has none.
                "operators": {
                    "quadruple": {"params": ["x"], "body": {"op": "*", "args": [4.0, "x"]}}
                },
                "equations": [
                {"lhs": "F", "rhs": 4.0}]
            },
            "Sink": {
                "variables": {
                    "offset": {"type": "parameter", "default": 1.5},
                    "F_in": {"type": "parameter"},
                    "u": {"type": "unknown", "default": 0.0}
                },
                "equations": [
                    {"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": "F_in"}
                ]
            }
        },
        "coupling": [{
            "type": "variable_map",
            "from": "Src.F",
            "to": "Sink.F_in",
            "transform": transform.clone()
        }]
    });

    earthsci_ast::extension::lower_expression_templates::lower_expression_templates(&mut doc)
        .expect("apply-free transform must not error");
    assert_eq!(doc["coupling"][0]["transform"], transform);
}

// ============================================================================
// (5) End-to-end: flatten -> compile -> simulate
// ============================================================================

/// `d(u)/dt = Sink.F_in` where `Sink.F_in` is the flattened observed
/// `2 * Src.F + Sink.offset = 2 * 4.0 + 1.5 = 9.5`, so `u(1) = 9.5`.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn simulate_variable_map_expression_transform_end_to_end() {
    use earthsci_ast::SolveOptions;

    let file =
        expression_transform_fixture(VariableMapTransform::Expression(transform_node()), None);

    let opts = SolveOptions {
        saveat: Some(vec![0.0, 1.0]),
        ..Default::default()
    };
    let sol = earthsci_ast::esm_problem(
        &file,
        (0.0, 1.0),
        earthsci_ast::ProblemOptions {
            p: HashMap::new().clone(),
            u0: HashMap::new().clone(),
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    )
    .and_then(|prob| earthsci_ast::solve(&prob, &opts))
    .expect("simulate failed");

    assert!(
        sol.state_variable_names.contains(&"Sink.u".to_string()),
        "the coupled state must be reported: {:?}",
        sol.state_variable_names
    );
    let last = sol.time.len() - 1;
    let u_final = sol.state[sol.index_of("Sink.u").expect("Sink.u")][last];
    let expected = 9.5;
    let rel_err = (u_final - expected).abs() / expected;
    assert!(
        rel_err < 1e-6,
        "u(1) = {u_final}, expected {expected} (rel err {rel_err})"
    );
}
