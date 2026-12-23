//! Graph structure tests for the Rust binding.
//!
//! Cross-binding agreement is asserted by `graph_conformance.rs`, which drives
//! the shared corpus at `tests/conformance/graph/cases.json`. This file keeps
//! the Rust-local unit tests: hand-built ESM files exercising component-graph
//! generation, the two expression-graph builders, the exporters, and component
//! lookup.

use earthsci_ast::*;
use indexmap::IndexMap;

/// Test component graph generation
#[test]
fn test_component_graph_generation() {
    // Create ESM file with models and reaction systems
    let metadata = Metadata {
        name: Some("Test Component Graph".to_string()),
        description: None,
        authors: None,
        created: None,
        modified: None,
        license: None,
        tags: None,
        references: None,
        system_class: None,
        dae_info: None,
        discretized_from: None,
        x_esd: None,
    };

    let mut variables = IndexMap::new();
    variables.insert(
        "x".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Unknown,
            units: None,
            default: Some(1.0.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    );

    let model = Model {
        analyses: None,
        subsystems: None,
        reference: None,
        name: Some("TestModel".to_string()),
        variables,
        equations: vec![],
        discrete_events: None,
        continuous_events: None,
        description: None,
        tolerance: None,
        tests: None,
        initialization_equations: None,
        guesses: None,
        system_kind: None,
    };

    let mut models = IndexMap::new();
    models.insert("model1".to_string(), model);

    let species = {
        let mut m = indexmap::IndexMap::new();
        m.insert(
            "A".to_string(),
            Species {
                default_units: None,
                units: Some("mol/L".to_string()),
                default: Some(1.0),
                description: None,
                constant: None,
            },
        );
        m
    };

    let rs = ReactionSystem {
        tolerance: None,
        tests: None,
        analyses: None,
        subsystems: None,
        reference: None,
        species,
        parameters: IndexMap::new(),
        reactions: vec![],
        constraint_equations: None,
        discrete_events: None,
        continuous_events: None,
    };

    let mut reaction_systems = IndexMap::new();
    reaction_systems.insert("rs1".to_string(), rs);

    let esm_file = EsmFile {
        esm: "0.1.0".to_string(),
        metadata,
        models: Some(models),
        reaction_systems: Some(reaction_systems),
        ..Default::default()
    };

    // Generate component graph
    let comp_graph = component_graph(&esm_file);

    assert_eq!(
        comp_graph.nodes.len(),
        2,
        "Expected 2 nodes (1 model + 1 reaction system)"
    );

    // Check node types
    let model_nodes: Vec<_> = comp_graph
        .nodes
        .iter()
        .filter(|node| matches!(node.component_type, ComponentType::Model))
        .collect();
    assert_eq!(model_nodes.len(), 1, "Expected 1 model node");

    let rs_nodes: Vec<_> = comp_graph
        .nodes
        .iter()
        .filter(|node| matches!(node.component_type, ComponentType::ReactionSystem))
        .collect();
    assert_eq!(rs_nodes.len(), 1, "Expected 1 reaction system node");
}

/// Test component graph exports
#[test]
fn test_component_graph_exports() {
    // Create simple ESM file
    let metadata = Metadata {
        name: Some("Export Test".to_string()),
        description: None,
        authors: None,
        created: None,
        modified: None,
        license: None,
        tags: None,
        references: None,
        system_class: None,
        dae_info: None,
        discretized_from: None,
        x_esd: None,
    };

    let model = Model {
        analyses: None,
        subsystems: None,
        reference: None,
        name: Some("SimpleModel".to_string()),
        variables: IndexMap::new(),
        equations: vec![],
        discrete_events: None,
        continuous_events: None,
        description: None,
        tolerance: None,
        tests: None,
        initialization_equations: None,
        guesses: None,
        system_kind: None,
    };

    let mut models = IndexMap::new();
    models.insert("simple".to_string(), model);

    let esm_file = EsmFile {
        esm: "0.1.0".to_string(),
        metadata,
        models: Some(models),
        ..Default::default()
    };

    let comp_graph = component_graph(&esm_file);

    // Test DOT export
    let dot_output = comp_graph.to_dot();
    assert!(!dot_output.is_empty(), "DOT output should not be empty");
    assert!(
        dot_output.contains("digraph ComponentGraph"),
        "DOT should contain digraph declaration"
    );

    // Test Mermaid export
    let mermaid_output = comp_graph.to_mermaid();
    assert!(
        !mermaid_output.is_empty(),
        "Mermaid output should not be empty"
    );
    assert!(
        mermaid_output.contains("graph"),
        "Mermaid should contain graph declaration"
    );

    // Test JSON export
    let json_output = comp_graph.to_json_graph();
    assert!(!json_output.is_empty(), "JSON output should not be empty");

    // Verify JSON is valid
    let _parsed: serde_json::Value =
        serde_json::from_str(&json_output).expect("JSON output should be valid JSON");
}

/// Test expression graph generation for models
#[test]
fn test_model_expression_graph() {
    // Create model with equations
    let mut variables = IndexMap::new();
    variables.insert(
        "x".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Unknown,
            units: None,
            default: Some(1.0.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    );
    variables.insert(
        "k".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Parameter,
            units: None,
            default: Some(0.1.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    );

    let model = Model {
        analyses: None,
        subsystems: None,
        reference: None,
        name: Some("ExprTest".to_string()),
        variables,
        equations: vec![Equation {
            comment: None,
            lhs: Expr::operator(ExpressionNode {
                op: "D".to_string(),
                args: vec![Expr::Variable("x".to_string())],
                wrt: Some("t".to_string()),
                dim: None,
                ..Default::default()
            }),
            rhs: Expr::operator(ExpressionNode {
                op: "*".to_string(),
                args: vec![
                    Expr::Variable("k".to_string()),
                    Expr::Variable("x".to_string()),
                ],
                wrt: None,
                dim: None,
                ..Default::default()
            }),
        }],
        discrete_events: None,
        continuous_events: None,
        description: None,
        tolerance: None,
        tests: None,
        initialization_equations: None,
        guesses: None,
        system_kind: None,
    };

    // Generate expression graph
    let expr_graph = expression_graph(&model);

    assert!(
        !expr_graph.nodes.is_empty(),
        "Expression graph should have nodes"
    );

    // Test exports
    let dot_export = expr_graph.to_dot();
    assert!(
        !dot_export.is_empty(),
        "Expression graph DOT export should not be empty"
    );
    assert!(
        dot_export.contains("digraph ExpressionGraph"),
        "Should contain expression graph declaration"
    );

    let mermaid_export = expr_graph.to_mermaid();
    assert!(
        !mermaid_export.is_empty(),
        "Expression graph Mermaid export should not be empty"
    );
}

/// Test expression graph generation for reaction systems
#[test]
fn test_reaction_system_expression_graph() {
    // Create reaction system
    let species = {
        let mut m = indexmap::IndexMap::new();
        m.insert(
            "A".to_string(),
            Species {
                default_units: None,
                units: Some("mol/L".to_string()),
                default: Some(1.0),
                description: None,
                constant: None,
            },
        );
        m.insert(
            "B".to_string(),
            Species {
                default_units: None,
                units: Some("mol/L".to_string()),
                default: Some(0.0),
                description: None,
                constant: None,
            },
        );
        m
    };

    let reactions = vec![Reaction {
        id: None,
        name: None,
        substrates: Some(vec![StoichiometricEntry {
            species: "A".to_string(),
            coefficient: 1.0,
        }]),
        products: Some(vec![StoichiometricEntry {
            species: "B".to_string(),
            coefficient: 1.0,
        }]),
        rate: Expr::operator(ExpressionNode {
            op: "*".to_string(),
            args: vec![
                Expr::Variable("k".to_string()),
                Expr::Variable("A".to_string()),
            ],
            wrt: None,
            dim: None,
            ..Default::default()
        }),
        reference: None,
    }];

    let rs = ReactionSystem {
        tolerance: None,
        tests: None,
        analyses: None,
        subsystems: None,
        reference: None,
        species,
        parameters: IndexMap::new(),
        reactions,
        constraint_equations: None,
        discrete_events: None,
        continuous_events: None,
    };

    // Generate expression graph
    let expr_graph = expression_graph(&rs);

    assert!(
        !expr_graph.nodes.is_empty(),
        "Reaction system expression graph should have nodes"
    );

    // Test that graph contains rate expression nodes
    // In the new variable dependency graph format, we only have variable nodes (no operator nodes)
    let has_variable_nodes = !expr_graph.nodes.is_empty();
    assert!(
        has_variable_nodes,
        "Should have variable nodes representing species and rate constants"
    );
}

/// Test component existence checks
#[test]
fn test_component_existence() {
    // Create ESM file
    let metadata = Metadata {
        name: Some("Existence Test".to_string()),
        description: None,
        authors: None,
        created: None,
        modified: None,
        license: None,
        tags: None,
        references: None,
        system_class: None,
        dae_info: None,
        discretized_from: None,
        x_esd: None,
    };

    let model = Model {
        analyses: None,
        subsystems: None,
        reference: None,
        name: Some("TestModel".to_string()),
        variables: IndexMap::new(),
        equations: vec![],
        discrete_events: None,
        continuous_events: None,
        description: None,
        tolerance: None,
        tests: None,
        initialization_equations: None,
        guesses: None,
        system_kind: None,
    };

    let mut models = IndexMap::new();
    models.insert("test_model".to_string(), model);

    let esm_file = EsmFile {
        esm: "0.1.0".to_string(),
        metadata,
        models: Some(models),
        ..Default::default()
    };

    // Test component existence
    assert!(
        component_exists(&esm_file, "test_model"),
        "test_model should exist"
    );
    assert!(
        !component_exists(&esm_file, "nonexistent"),
        "nonexistent should not exist"
    );

    // Test component type detection
    let comp_type = get_component_type(&esm_file, "test_model");
    assert!(
        matches!(comp_type, Some(ComponentType::Model)),
        "test_model should be a Model"
    );

    let nonexistent_type = get_component_type(&esm_file, "nonexistent");
    assert!(
        nonexistent_type.is_none(),
        "nonexistent should have no type"
    );
}

/// The loop of a left-hand `faq` hides a declared `k` on the right-hand side
/// (esm-spec §4.3): no dependency, no unit and no substitution reaches it.
#[test]
fn left_hand_loop_symbol_is_not_the_declared_variable() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/conformance/array_expression_forms/fixtures/left_hand_loop_symbols.esm");
    let file = load_path(&path).unwrap();
    let graph = expression_graph(&file);
    let targets: Vec<&str> = graph
        .edges
        .iter()
        .filter(|e| e.source == "M.k")
        .map(|e| e.target.as_str())
        .collect();
    assert_eq!(targets, ["M.outside"]);
    let result = validate(&file);
    assert!(result.is_valid, "{:?}", result.structural_errors);
    assert!(
        result.unit_warnings.is_empty(),
        "{:?}",
        result.unit_warnings
    );

    let model = &file.models.as_ref().unwrap()["M"];
    let after = substitute_in_model(model, &[("k".to_string(), Expr::Integer(5))].into());
    let last = model.equations.len() - 1;
    for (a, b) in after.equations[..last].iter().zip(&model.equations) {
        assert_eq!(a.rhs, b.rhs);
    }
    assert_ne!(after.equations[last].rhs, model.equations[last].rhs);
}
