//! Spec §4.7.5 + §4.7.6 Core tier (broadcast + identity) integration tests
//! for [`earthsci_ast::flatten`].
//!
//! Paralleling the Julia `gt-xnr` and Python `gt-268` test suites so that
//! equivalent scenarios exercise the same algorithmic path in every
//! language. Scope limits (no PDE, no slice/project/regrid) match the bead
//! `gt-v8v` acceptance criteria — those cases raise
//! `FlattenError::UnsupportedMapping`.

use earthsci_ast::extension::types::Parameter;
use earthsci_ast::{
    CouplingEntry, Equation, EsmFile, Expr, ExpressionNode, Metadata, Model, ModelVariable,
    Reaction, ReactionSystem, Species, StoichiometricEntry, VariableType,
};
use earthsci_ast::{FlattenError, flatten, flatten_model};
use indexmap::IndexMap;
use serde_json::json;

use crate::common;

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
        esm: "0.1.0".to_string(),
        metadata: empty_metadata(),
        ..Default::default()
    }
}

fn ddt(var: &str) -> Expr {
    Expr::operator(ExpressionNode {
        op: "D".to_string(),
        args: vec![Expr::Variable(var.to_string())],
        wrt: Some("t".to_string()),
        dim: None,
        ..Default::default()
    })
}

fn var(name: &str) -> Expr {
    Expr::Variable(name.to_string())
}

/// Recursively collect every variable name in an expression tree — test
/// helper so assertions can check "this rhs mentions x.foo" without caring
/// about tree shape.
fn collect_vars(expr: &Expr, out: &mut Vec<String>) {
    match expr {
        Expr::Variable(n) => out.push(n.clone()),
        Expr::Number(_) => {}
        Expr::Integer(_) => {}
        Expr::Operator(node) => {
            for a in &node.args {
                collect_vars(a, out);
            }
        }
    }
}

fn rhs_vars(eq: &Equation) -> Vec<String> {
    let mut out = Vec::new();
    collect_vars(&eq.rhs, &mut out);
    out
}

/// Build a reaction system for quick test fixtures.
fn reaction_system(
    species: Vec<(&str, Option<f64>)>,
    params: Vec<(&str, Option<f64>)>,
    reactions: Vec<Reaction>,
) -> ReactionSystem {
    let species = species
        .into_iter()
        .map(|(n, d)| {
            (
                n.to_string(),
                Species {
                    default_units: None,
                    units: None,
                    default: d,
                    description: None,
                    constant: None,
                },
            )
        })
        .collect::<IndexMap<_, _>>();
    let mut parameters = IndexMap::new();
    for (name, default) in params {
        parameters.insert(
            name.to_string(),
            Parameter {
                default_units: None,
                shape: None,
                distribution: None,
                update: None,
                units: None,
                default,
                description: None,
            },
        );
    }
    ReactionSystem {
        tolerance: None,
        tests: None,
        analyses: None,
        reference: None,
        species,
        parameters,
        reactions,
        constraint_equations: None,
        discrete_events: None,
        continuous_events: None,
        subsystems: None,
    }
}

fn stoich(name: &str, coeff: f64) -> StoichiometricEntry {
    StoichiometricEntry {
        species: name.to_string(),
        coefficient: coeff,
    }
}

// ============================================================================
// (1) flatten a reactions-only Model → mass-action ODEs per species
// ============================================================================
#[test]
fn flatten_reactions_only_file_produces_mass_action_odes() {
    let rs = reaction_system(
        vec![("A", Some(1.0)), ("B", Some(0.0))],
        vec![("k1", Some(0.1))],
        vec![Reaction {
            id: None,
            name: Some("r1".to_string()),
            substrates: Some(vec![stoich("A", 1.0)]),
            products: Some(vec![stoich("B", 1.0)]),
            rate: var("k1"),
            reference: None,
        }],
    );

    let mut reaction_systems = IndexMap::new();
    reaction_systems.insert("chem".to_string(), rs);

    let file = EsmFile {
        component_templates: None,
        coordinates: None,
        solver: None,
        coupling_roles: None,
        reaction_systems: Some(reaction_systems),
        ..empty_file()
    };

    let flat = flatten(&file).unwrap();

    assert!(flat.state_variables.contains_key("chem.A"));
    assert!(flat.state_variables.contains_key("chem.B"));
    assert!(flat.parameters.contains_key("chem.k1"));

    // Two ODE equations — one per species.
    assert_eq!(flat.equations.len(), 2);

    // Every RHS reference must be namespaced.
    for eq in &flat.equations {
        for v in rhs_vars(eq) {
            assert!(v.contains('.'), "RHS variable '{v}' was not namespaced");
        }
    }
    assert_eq!(flat.metadata.source_systems, vec!["chem".to_string()]);
}

#[test]
fn flatten_keeps_reaction_system_constraint_equations() {
    let mut rs = reaction_system(
        vec![("A", Some(1.0)), ("B", Some(2.0))],
        vec![("fixed_rate", Some(0.0))],
        vec![Reaction {
            id: None,
            name: Some("loss".to_string()),
            substrates: Some(vec![stoich("A", 1.0)]),
            products: None,
            rate: Expr::Number(1.0),
            reference: None,
        }],
    );
    rs.constraint_equations = Some(vec![Equation {
        lhs: ddt("B"),
        rhs: var("fixed_rate"),
        comment: None,
    }]);
    let file = EsmFile {
        reaction_systems: Some(IndexMap::from([("chem".to_string(), rs)])),
        ..empty_file()
    };

    let flat = flatten(&file).unwrap();
    assert_eq!(flat.equations.len(), 2);
    let constraint = flat
        .equations
        .iter()
        .find(|eq| eq.lhs == ddt("chem.B"))
        .expect("the nonreactive species still has its authored ODE");
    assert_eq!(constraint.rhs, var("chem.fixed_rate"));
}

#[test]
fn flatten_classifies_species_defined_by_a_bare_constraint_as_observed() {
    let mut rs = reaction_system(
        vec![("A", Some(1.0)), ("B", Some(2.0))],
        vec![],
        vec![Reaction {
            id: None,
            name: Some("loss".to_string()),
            substrates: Some(vec![stoich("A", 1.0)]),
            products: None,
            rate: Expr::Number(1.0),
            reference: None,
        }],
    );
    rs.constraint_equations = Some(vec![Equation {
        lhs: var("B"),
        rhs: var("A"),
        comment: None,
    }]);
    let file = EsmFile {
        reaction_systems: Some(IndexMap::from([("chem".to_string(), rs)])),
        ..empty_file()
    };

    let flat = flatten(&file).unwrap();
    assert!(flat.state_variables.contains_key("chem.A"));
    assert!(!flat.state_variables.contains_key("chem.B"));
    assert!(flat.observed_variables.contains_key("chem.B"));
    assert!(
        flat.equations
            .iter()
            .any(|eq| eq.lhs == var("chem.B") && eq.rhs == var("chem.A"))
    );
}

// ============================================================================
// (2) mixed equations + reactions (disjoint vars) → both contributions
// ============================================================================
#[test]
fn flatten_mixed_model_and_reaction_system() {
    let mut model_vars = IndexMap::new();
    model_vars.insert(
        "y".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Unknown,
            units: None,
            default: Some(0.0.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    );
    let mut models = IndexMap::new();
    models.insert(
        "dyn".to_string(),
        Model {
            analyses: None,
            subsystems: None,
            name: None,
            reference: None,
            variables: model_vars,
            equations: vec![Equation {
                comment: None,
                lhs: ddt("y"),
                rhs: Expr::Number(1.0),
            }],
            discrete_events: None,
            continuous_events: None,
            description: None,
            tolerance: None,
            tests: None,
            initialization_equations: None,
            guesses: None,
            system_kind: None,
        },
    );

    let rs = reaction_system(
        vec![("X", Some(1.0))],
        vec![("k", Some(0.5))],
        vec![Reaction {
            id: None,
            name: None,
            substrates: Some(vec![stoich("X", 1.0)]),
            products: Some(vec![]),
            rate: var("k"),
            reference: None,
        }],
    );
    let mut reaction_systems = IndexMap::new();
    reaction_systems.insert("chem".to_string(), rs);

    let file = EsmFile {
        component_templates: None,
        coordinates: None,
        solver: None,
        coupling_roles: None,
        models: Some(models),
        reaction_systems: Some(reaction_systems),
        ..empty_file()
    };

    let flat = flatten(&file).unwrap();
    // Two equations: dyn.y and chem.X
    assert_eq!(flat.equations.len(), 2);
    assert!(flat.state_variables.contains_key("dyn.y"));
    assert!(flat.state_variables.contains_key("chem.X"));
    assert!(flat.parameters.contains_key("chem.k"));

    let lhses: Vec<String> = flat
        .equations
        .iter()
        .map(|eq| match &eq.lhs {
            Expr::Operator(n) if n.op == "D" => match &n.args[0] {
                Expr::Variable(v) => v.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        })
        .collect();
    assert!(lhses.contains(&"dyn.y".to_string()));
    assert!(lhses.contains(&"chem.X".to_string()));
}

// ============================================================================
// (3) Autocatalytic A + B → 2B → d[B]/dt has net stoichiometry +1
// ============================================================================
#[test]
fn flatten_autocatalytic_reaction_net_stoichiometry() {
    let rs = reaction_system(
        vec![("A", Some(1.0)), ("B", Some(1.0))],
        vec![("k", Some(0.1))],
        vec![Reaction {
            id: None,
            name: None,
            substrates: Some(vec![stoich("A", 1.0), stoich("B", 1.0)]),
            products: Some(vec![stoich("B", 2.0)]),
            rate: var("k"),
            reference: None,
        }],
    );
    let mut reaction_systems = IndexMap::new();
    reaction_systems.insert("auto".to_string(), rs);
    let file = EsmFile {
        component_templates: None,
        coordinates: None,
        solver: None,
        coupling_roles: None,
        reaction_systems: Some(reaction_systems),
        ..empty_file()
    };

    let flat = flatten(&file).unwrap();
    assert_eq!(flat.equations.len(), 2);

    // For species B: net stoich = products(2) - substrates(1) = +1. The
    // direct-contribution branch in lower_reactions_to_equations pushes the
    // enhanced rate expression directly (no leading *-1 or *coeff wrapper).
    let b_eq = flat
        .equations
        .iter()
        .find(|eq| {
            matches!(&eq.lhs,
            Expr::Operator(n) if n.op == "D"
                && matches!(&n.args[0], Expr::Variable(v) if v == "auto.B"))
        })
        .unwrap();

    // RHS must contain auto.A AND auto.B (the reaction rate enhanced with
    // mass-action substrate concentrations).
    let vs = rhs_vars(b_eq);
    assert!(vs.contains(&"auto.A".to_string()));
    assert!(vs.contains(&"auto.B".to_string()));
    assert!(vs.contains(&"auto.k".to_string()));
}

// ============================================================================
// (4) Source and sink reactions (null substrates / null products)
// ============================================================================
#[test]
fn flatten_source_and_sink_reactions() {
    let rs = reaction_system(
        vec![("X", Some(0.0))],
        vec![("k_src", Some(1.0)), ("k_sink", Some(0.1))],
        vec![
            // source: ∅ → X  (rate k_src, no substrates)
            Reaction {
                id: None,
                name: Some("src".to_string()),
                substrates: Some(vec![]),
                products: Some(vec![stoich("X", 1.0)]),
                rate: var("k_src"),
                reference: None,
            },
            // sink: X → ∅  (rate k_sink * X, enhanced with mass action)
            Reaction {
                id: None,
                name: Some("sink".to_string()),
                substrates: Some(vec![stoich("X", 1.0)]),
                products: Some(vec![]),
                rate: var("k_sink"),
                reference: None,
            },
        ],
    );
    let mut reaction_systems = IndexMap::new();
    reaction_systems.insert("box".to_string(), rs);
    let file = EsmFile {
        component_templates: None,
        coordinates: None,
        solver: None,
        coupling_roles: None,
        reaction_systems: Some(reaction_systems),
        ..empty_file()
    };

    let flat = flatten(&file).unwrap();
    assert_eq!(flat.equations.len(), 1);
    let x_eq = &flat.equations[0];
    let vs = rhs_vars(x_eq);
    assert!(vs.contains(&"box.k_src".to_string()));
    assert!(vs.contains(&"box.k_sink".to_string()));
    assert!(vs.contains(&"box.X".to_string()));
}

// ============================================================================
// (5) CONFLICT: Model with explicit D(X, t) + reaction touching X
// ============================================================================
#[test]
fn flatten_conflicting_derivative_raises_error() {
    // The model defines D(sys.X, t) directly and the reaction system also
    // supplies a tendency for sys.X. Without operator_compose the two
    // equations conflict.
    let mut models = IndexMap::new();
    models.insert(
        "tendency".to_string(),
        Model {
            analyses: None,
            subsystems: None,
            name: None,
            reference: None,
            variables: IndexMap::new(),
            equations: vec![Equation {
                comment: None,
                lhs: ddt("sys.X"),
                rhs: Expr::Number(0.0),
            }],
            discrete_events: None,
            continuous_events: None,
            description: None,
            tolerance: None,
            tests: None,
            initialization_equations: None,
            guesses: None,
            system_kind: None,
        },
    );

    let rs = reaction_system(
        vec![("X", Some(1.0))],
        vec![("k", Some(0.5))],
        vec![Reaction {
            id: None,
            name: None,
            substrates: Some(vec![stoich("X", 1.0)]),
            products: Some(vec![]),
            rate: var("k"),
            reference: None,
        }],
    );
    let mut reaction_systems = IndexMap::new();
    reaction_systems.insert("sys".to_string(), rs);

    let file = EsmFile {
        component_templates: None,
        coordinates: None,
        solver: None,
        coupling_roles: None,
        models: Some(models),
        reaction_systems: Some(reaction_systems),
        ..empty_file()
    };

    let err = flatten(&file).unwrap_err();
    match err {
        FlattenError::ConflictingDerivative { species, .. } => {
            assert!(
                species.iter().any(|s| s == "sys.X"),
                "expected conflict for sys.X, got {species:?}"
            );
        }
        other => panic!("expected ConflictingDerivative, got {other:?}"),
    }
}

// ============================================================================
// (6) Coupled 0D EsmFile with operator_compose → summed RHS, dot-namespaced
// ============================================================================
#[test]
fn flatten_operator_compose_sums_matched_rhses() {
    // Model A: d(u)/dt = k_A
    let mut vars_a = IndexMap::new();
    vars_a.insert(
        "u".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Unknown,
            units: None,
            default: Some(0.0.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    );
    vars_a.insert(
        "k".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Parameter,
            units: None,
            default: Some(1.0.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    );
    // Model B: d(A.u)/dt = k_B  (references A's state via a pre-namespaced
    // form, simulating what an operator_compose with matching LHSes looks
    // like after phase-1 namespacing).
    let mut vars_b = IndexMap::new();
    vars_b.insert(
        "k".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Parameter,
            units: None,
            default: Some(2.0.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    );
    let mut models = IndexMap::new();
    models.insert(
        "A".to_string(),
        Model {
            analyses: None,
            subsystems: None,
            name: None,
            reference: None,
            variables: vars_a,
            equations: vec![Equation {
                comment: None,
                lhs: ddt("u"),
                rhs: var("k"),
            }],
            discrete_events: None,
            continuous_events: None,
            description: None,
            tolerance: None,
            tests: None,
            initialization_equations: None,
            guesses: None,
            system_kind: None,
        },
    );
    models.insert(
        "B".to_string(),
        Model {
            analyses: None,
            subsystems: None,
            name: None,
            reference: None,
            variables: vars_b,
            equations: vec![Equation {
                comment: None,
                lhs: Expr::operator(ExpressionNode {
                    op: "D".to_string(),
                    args: vec![Expr::Variable("A.u".to_string())],
                    wrt: Some("t".to_string()),
                    dim: None,
                    ..Default::default()
                }),
                rhs: var("k"),
            }],
            discrete_events: None,
            continuous_events: None,
            description: None,
            tolerance: None,
            tests: None,
            initialization_equations: None,
            guesses: None,
            system_kind: None,
        },
    );

    let coupling = vec![CouplingEntry::OperatorCompose {
        lifting: None,
        systems: vec!["A".to_string(), "B".to_string()],
        translate: None,
        require_match: None,
        description: None,
    }];

    let file = EsmFile {
        component_templates: None,
        coordinates: None,
        solver: None,
        coupling_roles: None,
        models: Some(models),
        coupling: Some(coupling),
        ..empty_file()
    };

    let flat = flatten(&file).unwrap();
    // Exactly one equation survives for A.u — merged.
    let a_u_eqs: Vec<&Equation> = flat
        .equations
        .iter()
        .filter(|eq| {
            matches!(&eq.lhs,
            Expr::Operator(n) if n.op == "D"
                && matches!(&n.args[0], Expr::Variable(v) if v == "A.u"))
        })
        .collect();
    assert_eq!(
        a_u_eqs.len(),
        1,
        "expected 1 merged equation for A.u, got {}",
        a_u_eqs.len()
    );
    // Merged RHS references both A.k and B.k.
    let vs = rhs_vars(a_u_eqs[0]);
    assert!(vs.contains(&"A.k".to_string()));
    assert!(vs.contains(&"B.k".to_string()));
    assert!(
        flat.metadata
            .coupling_rules_applied
            .iter()
            .any(|r| r.contains("operator_compose"))
    );
}

// ============================================================================
// (7) variable_map param_to_var → substituted equations, target removed
// ============================================================================
#[test]
fn flatten_variable_map_param_to_var_substitutes_and_removes_parameter() {
    // Target model "M" has state u, parameter T, equation du/dt = T.
    let mut vars_m = IndexMap::new();
    vars_m.insert(
        "u".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Unknown,
            units: None,
            default: Some(0.0.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    );
    vars_m.insert(
        "T".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Parameter,
            units: None,
            default: Some(298.0.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    );
    // Source model "S" has the state T_out, held constant (the flattened
    // system must balance, esm-spec §4.9.4).
    let mut vars_s = IndexMap::new();
    vars_s.insert(
        "T_out".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Unknown,
            units: None,
            default: None,
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    );
    let mut models = IndexMap::new();
    models.insert(
        "M".to_string(),
        Model {
            analyses: None,
            subsystems: None,
            name: None,
            reference: None,
            variables: vars_m,
            equations: vec![Equation {
                comment: None,
                lhs: ddt("u"),
                rhs: var("T"),
            }],
            discrete_events: None,
            continuous_events: None,
            description: None,
            tolerance: None,
            tests: None,
            initialization_equations: None,
            guesses: None,
            system_kind: None,
        },
    );
    models.insert(
        "S".to_string(),
        Model {
            analyses: None,
            subsystems: None,
            name: None,
            reference: None,
            variables: vars_s,
            equations: vec![Equation {
                comment: None,
                lhs: ddt("T_out"),
                rhs: Expr::Number(0.0),
            }],
            discrete_events: None,
            continuous_events: None,
            description: None,
            tolerance: None,
            tests: None,
            initialization_equations: None,
            guesses: None,
            system_kind: None,
        },
    );

    let coupling = vec![CouplingEntry::VariableMap {
        from: "S.T_out".to_string(),
        to: "M.T".to_string(),
        transform: earthsci_ast::VariableMapTransform::Named("param_to_var".to_string()),
        factor: None,
        lifting: None,
        description: None,
    }];

    let file = EsmFile {
        component_templates: None,
        coordinates: None,
        solver: None,
        coupling_roles: None,
        models: Some(models),
        coupling: Some(coupling),
        ..empty_file()
    };

    let flat = flatten(&file).unwrap();
    // M.T should no longer be in parameters.
    assert!(!flat.parameters.contains_key("M.T"));
    // The equation for M.u must now reference S.T_out on the RHS (replacing M.T).
    let u_eq = flat
        .equations
        .iter()
        .find(|eq| {
            matches!(&eq.lhs,
            Expr::Operator(n) if n.op == "D"
                && matches!(&n.args[0], Expr::Variable(v) if v == "M.u"))
        })
        .unwrap();
    let vs = rhs_vars(u_eq);
    assert!(vs.contains(&"S.T_out".to_string()));
    assert!(!vs.contains(&"M.T".to_string()));
}

// ============================================================================
// (8) couple with connector equations present in output
// ============================================================================
#[test]
fn flatten_couple_includes_connector_equations() {
    let mut vars_a = IndexMap::new();
    vars_a.insert(
        "x".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Unknown,
            units: None,
            default: Some(0.0.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    );
    // `bridge` is the unknown the connector equation defines (the flattened
    // system must balance, esm-spec §4.9.4).
    let bridge = ModelVariable {
        var_type: VariableType::Unknown,
        default: None,
        ..vars_a["x"].clone()
    };
    vars_a.insert("bridge".to_string(), bridge);
    let mut models = IndexMap::new();
    models.insert(
        "A".to_string(),
        Model {
            analyses: None,
            subsystems: None,
            name: None,
            reference: None,
            variables: vars_a,
            equations: vec![Equation {
                comment: None,
                lhs: ddt("x"),
                rhs: Expr::Number(0.0),
            }],
            discrete_events: None,
            continuous_events: None,
            description: None,
            tolerance: None,
            tests: None,
            initialization_equations: None,
            guesses: None,
            system_kind: None,
        },
    );
    // Connector with one equation: lhs Variable "A.bridge", rhs Variable "A.x"
    let connector = serde_json::json!({
        "equations": [
            { "lhs": "A.bridge", "rhs": "A.x" }
        ]
    });
    let coupling = vec![CouplingEntry::Couple {
        systems: vec!["A".to_string()],
        connector,
        lifting: None,
        description: None,
    }];
    let file = EsmFile {
        component_templates: None,
        coordinates: None,
        solver: None,
        coupling_roles: None,
        models: Some(models),
        coupling: Some(coupling),
        ..empty_file()
    };
    let flat = flatten(&file).unwrap();
    // The connector equation must appear in the final equation list.
    let found = flat
        .equations
        .iter()
        .any(|eq| matches!(&eq.lhs, Expr::Variable(v) if v == "A.bridge"));
    assert!(
        found,
        "connector equation not found in flattened equations: {:?}",
        flat.equations
    );
    assert!(
        flat.metadata
            .coupling_rules_applied
            .iter()
            .any(|r| r.contains("couple"))
    );
}

// ============================================================================
// (9) flatten_model convenience wraps a Model and namespaces under its name
// ============================================================================
#[test]
fn flatten_model_wraps_and_namespaces_under_declared_name() {
    let mut vars = IndexMap::new();
    vars.insert(
        "q".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Unknown,
            units: None,
            default: Some(0.0.into()),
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
        name: Some("Nested".to_string()),
        reference: None,
        variables: vars,
        equations: vec![Equation {
            comment: None,
            lhs: ddt("q"),
            rhs: Expr::Number(1.0),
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
    let flat = flatten_model(&model).unwrap();
    assert!(flat.state_variables.contains_key("Nested.q"));
    assert_eq!(flat.equations.len(), 1);
}

// ============================================================================
// (10) PDE: an undiscretized spatial operator names an INDEPENDENT VARIABLE
// ============================================================================
//
// This pair used to assert that `flatten` REFUSED such a document with
// `unlowered_operator`. esm-libraries-spec §4.7.6 rules otherwise: the
// independent variables are DERIVED from exactly these operators, and that
// derivation "is what determines whether the downstream constructor produces an
// ODESystem or a PDESystem" — which a refusal makes unreachable. So flatten now succeeds and records the
// axis, and the refusal moves to the places that genuinely require a discretized
// system: `reject_unlowered_operators`, and the simulators' compile-time gate.
// Both halves are asserted here so neither can be lost.
#[test]
fn flatten_derives_spatial_independent_variable_from_grad() {
    let mut vars = IndexMap::new();
    vars.insert(
        "c".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Unknown,
            units: None,
            default: Some(0.0.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    );
    let mut models = IndexMap::new();
    models.insert(
        "transport".to_string(),
        Model {
            analyses: None,
            subsystems: None,
            name: None,
            reference: None,
            variables: vars,
            equations: vec![Equation {
                comment: None,
                lhs: ddt("c"),
                // RHS contains grad(c, x) — not supported at Rust Core tier.
                rhs: Expr::operator(ExpressionNode {
                    op: "grad".to_string(),
                    args: vec![var("c")],
                    wrt: None,
                    dim: Some("x".to_string()),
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
        },
    );
    let file = EsmFile {
        component_templates: None,
        coordinates: None,
        solver: None,
        coupling_roles: None,
        models: Some(models),
        ..empty_file()
    };
    // §4.7.6: flatten SUCCEEDS, and `grad`'s `dim` axis joins `t`.
    let flat = flatten(&file).expect("a PDE is a legitimate flattened system");
    assert_eq!(
        flat.independent_variables,
        vec!["t".to_string(), "x".to_string()],
        "grad(c, dim=x) must contribute the spatial axis `x`"
    );
    // Spatial operators do not affect esm-spec §6.3.1's `system_kind` (there
    // is no `pde` kind since esm 2.4.0): the system classifies by its time
    // derivative.
    assert_eq!(flat.system_kind().as_str(), "ode");

    // The `unlowered_operator` refusal still exists, for a consumer that
    // requires a DISCRETIZED system and says so.
    let err = earthsci_ast::extension::flatten::reject_unlowered_operators(&flat)
        .expect_err("an undiscretized grad must be rejected on demand");
    let msg = format!("{err}");
    match err {
        FlattenError::UnloweredOperator { op } => assert_eq!(op, "grad"),
        other => panic!("expected UnloweredOperator, got {other:?}"),
    }
    assert!(
        msg.contains("unlowered_operator"),
        "the error must carry the uniform `unlowered_operator` code"
    );
}

// ============================================================================
// (11) PDE: a non-time derivative D(c, x) likewise names its axis
// ============================================================================
#[test]
fn flatten_derives_spatial_independent_variable_from_non_time_derivative() {
    // Non-time derivative path: D with wrt != "t"
    let mut vars = IndexMap::new();
    vars.insert(
        "c".to_string(),
        ModelVariable {
            lb: None,
            ub: None,
            element_type: None,
            default_units: None,
            var_type: VariableType::Unknown,
            units: None,
            default: Some(0.0.into()),
            description: None,
            shape: None,
            location: None,
            distribution: None,
            update: None,
        },
    );
    let mut models = IndexMap::new();
    models.insert(
        "pde".to_string(),
        Model {
            analyses: None,
            subsystems: None,
            name: None,
            reference: None,
            variables: vars,
            equations: vec![Equation {
                comment: None,
                lhs: ddt("c"),
                rhs: Expr::operator(ExpressionNode {
                    op: "D".to_string(),
                    args: vec![var("c")],
                    wrt: Some("x".to_string()),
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
        },
    );
    let file = EsmFile {
        component_templates: None,
        coordinates: None,
        solver: None,
        coupling_roles: None,
        models: Some(models),
        ..empty_file()
    };
    // §4.7.6 step 2 names `D` with `wrt != "t"` alongside grad/div/laplacian, so
    // the axis it differentiates by is an independent variable. `wrt` names a
    // document-scoped AXIS and is NOT namespaced: the axis is `x`, not `pde.x`.
    let flat = flatten(&file).expect("a PDE is a legitimate flattened system");
    assert_eq!(
        flat.independent_variables,
        vec!["t".to_string(), "x".to_string()],
        "D(c, wrt=x) must contribute the spatial axis `x`, un-namespaced"
    );
    // No `pde` kind since esm 2.4.0: a spatial `D` leaves the system `ode`.
    assert_eq!(flat.system_kind().as_str(), "ode");

    // ...and it is still rejected on demand, with the offending op name `"D"`.
    let err = earthsci_ast::extension::flatten::reject_unlowered_operators(&flat)
        .expect_err("an undiscretized spatial D must be rejected on demand");
    let msg = format!("{err}");
    match err {
        FlattenError::UnloweredOperator { op } => {
            assert_eq!(op, "D", "unexpected op '{op}'");
        }
        other => panic!("expected UnloweredOperator, got {other:?}"),
    }
    assert!(
        msg.contains("unlowered_operator"),
        "the error must carry the uniform `unlowered_operator` code"
    );

    // Type-level parity check: the FlattenError::UnsupportedMapping variant
    // is also the channel for slice/project/regrid unsupported mappings.
    // When a future Rust tier gains Interface support it will raise one of
    // these; for now we exercise the Display message so the error name
    // stays part of the library's public surface.
    let err_slice = FlattenError::UnsupportedMapping {
        mapping_type: "slice".to_string(),
        reason: "slice not implemented in Rust Core tier".to_string(),
    };
    let msg = format!("{err_slice}");
    assert!(msg.contains("slice"));
    assert!(msg.contains("Rust Core tier"));
}

// ---------------------------------------------------------------------------
// esm-libraries-spec §4.7.1 / §4.7.2 — the two `operator_compose` mechanisms
// and the `multiplicative` precondition.
//
// These pin the pieces the shared flatten corpus cannot: a `translate` map with
// a CONVERSION FACTOR (no fixture in the tree carries one) and the
// `couple_multiplicative_no_tendency` refusal (the four fixtures that used to
// trip it were migrated to `variable_map` Expression transforms).
// ---------------------------------------------------------------------------

/// The canonical JSON of the one equation defining `target`, for assertions
/// that care about the whole merged RHS rather than its variable set.
fn rendered_rhs(flat: &earthsci_ast::FlattenedSystem, target: &str) -> serde_json::Value {
    let eq = flat
        .equations
        .iter()
        .find(|eq| match &eq.lhs {
            Expr::Operator(n) if n.op == "D" => {
                matches!(&n.args[0], Expr::Variable(v) if v == target)
            }
            _ => false,
        })
        .unwrap_or_else(|| panic!("no D({target}) equation in the flattened system"));
    crate::common::canon(&eq.rhs)
}

/// §4.7.1 step 3, placeholder expansion: ONE `_var` equation in the operator
/// model becomes one merged term per ODE state of the target system.
#[test]
fn operator_compose_expands_the_var_placeholder_over_every_state() {
    let doc = r#"{
      "esm": "2.0.0",
      "metadata": {"name": "T"},
      "models": {
        "Chem": {
          "variables": {
            "O3": {"type": "unknown", "default": 1.0},
            "NO": {"type": "unknown", "default": 2.0},
            "k":  {"type": "parameter", "default": 0.5}
          },
          "equations": [
            {"lhs": {"op": "D", "args": ["O3"], "wrt": "t"}, "rhs": {"op": "-", "args": ["k"]}},
            {"lhs": {"op": "D", "args": ["NO"], "wrt": "t"}, "rhs": "k"}
          ]
        },
        "Adv": {
          "variables": {"u": {"type": "parameter", "default": 3.0}},
          "equations": [
            {"lhs": {"op": "D", "args": ["_var"], "wrt": "t"},
             "rhs": {"op": "*", "args": ["u", "_var"]}}
          ]
        }
      },
      "coupling": [
        {"type": "operator_compose", "systems": ["Chem", "Adv"]}
      ]
    }"#;
    let file = earthsci_ast::load_string(doc).expect("document loads");
    let flat = flatten(&file).expect("flattens");

    // The single placeholder equation was cloned once per state of Chem and
    // merged into each — the operator model contributes no equation of its own.
    assert_eq!(flat.equations.len(), 2, "equations: {:?}", flat.equations);
    assert_eq!(
        rendered_rhs(&flat, "Chem.O3"),
        json!({"op": "+", "args": [{"op": "-", "args": ["Chem.k"]},
            {"op": "*", "args": ["Adv.u", "Chem.O3"]}]})
    );
    assert_eq!(
        rendered_rhs(&flat, "Chem.NO"),
        json!({"op": "+", "args": ["Chem.k", {"op": "*", "args": ["Adv.u", "Chem.NO"]}]})
    );

    // `_var` is a GLOBAL sentinel: it must survive nowhere, neither bare nor
    // namespaced to the operator model that spelled it.
    for eq in &flat.equations {
        let rendered = crate::common::canon(eq).to_string();
        assert!(
            !rendered.contains("_var"),
            "the `_var` sentinel leaked into the flattened system: {rendered}"
        );
    }
}

/// §4.7.1 steps 2–4: the authored `translate` direction is `{A_name: B_name}`,
/// a value may carry a conversion `factor`, and on a translation match B's
/// dependent variable is rewritten to A's target throughout `rhs_B`.
#[test]
fn operator_compose_translate_is_a_keyed_and_carries_the_factor() {
    let doc = r#"{
      "esm": "2.0.0",
      "metadata": {"name": "T"},
      "models": {
        "Chem": {
          "variables": {
            "ozone": {"type": "unknown", "default": 1.0},
            "k": {"type": "parameter", "default": 0.5}
          },
          "equations": [
            {"lhs": {"op": "D", "args": ["ozone"], "wrt": "t"}, "rhs": "k"}
          ]
        },
        "Photo": {
          "variables": {
            "O3": {"type": "unknown", "default": 1.0},
            "j": {"type": "parameter", "default": 2.0}
          },
          "equations": [
            {"lhs": {"op": "D", "args": ["O3"], "wrt": "t"},
             "rhs": {"op": "*", "args": ["j", "O3"]}}
          ]
        }
      },
      "coupling": [
        {"type": "operator_compose", "systems": ["Chem", "Photo"],
         "translate": {"Chem.ozone": {"var": "Photo.O3", "factor": 1e-9}}}
      ]
    }"#;
    let file = earthsci_ast::load_string(doc).expect("document loads");
    let flat = flatten(&file).expect("flattens");

    // The map is keyed by A's name and valued by B's, so the entry MATCHES —
    // indexing it by B's dependent variable would find nothing and silently
    // compose nothing at all.
    assert_eq!(flat.equations.len(), 1, "equations: {:?}", flat.equations);
    // The factor scales `rhs_B`, and `Photo.O3` — the same physical quantity as
    // `Chem.ozone`, whose own defining equation was just consumed — is rewritten
    // to A's spelling. `Photo.j`, a parameter of B, keeps its name.
    assert_eq!(
        rendered_rhs(&flat, "Chem.ozone"),
        json!({"op": "+", "args": ["Chem.k",
            {"op": "*", "args": [1.0e-9, {"op": "*", "args": ["Photo.j", "Chem.ozone"]}]}]})
    );
}

/// §10.2 "Either name form is admitted": a `translate` endpoint authored BARE
/// denotes the same variable as the fully scoped spelling and MUST produce the
/// same flattened system.
///
/// Matching runs against a flattened equation's NAMESPACED dependent variable,
/// so a bare endpoint that is not qualified first can never match. That was a
/// silent no-op, not a loud one: the lookup missed, the bare-name fallback then
/// searched A for B's short name (`ozone_conc`, which A does not have) and
/// missed too, and the whole entry composed nothing.
#[test]
fn operator_compose_translate_endpoints_may_be_authored_bare() {
    let body = r#"
      "models": {
        "Chem": {
          "variables": {
            "ozone": {"type": "unknown", "default": 1.0},
            "k": {"type": "parameter", "default": 0.5}
          },
          "equations": [
            {"lhs": {"op": "D", "args": ["ozone"], "wrt": "t"}, "rhs": "k"}
          ]
        },
        "Diff": {
          "variables": {
            "ozone_conc": {"type": "unknown", "default": 1.0},
            "kh": {"type": "parameter", "default": 2.0}
          },
          "equations": [
            {"lhs": {"op": "D", "args": ["ozone_conc"], "wrt": "t"},
             "rhs": {"op": "*", "args": ["kh", "ozone_conc"]}}
          ]
        }
      },"#;
    let mk = |translate: &str| {
        let doc = format!(
            r#"{{"esm": "2.0.0", "metadata": {{"name": "T"}},{body}
            "coupling": [{{"type": "operator_compose", "systems": ["Chem", "Diff"],
                          "translate": {translate}}}]}}"#
        );
        flatten(&earthsci_ast::load_string(&doc).expect("loads")).expect("flattens")
    };
    let bare = mk(r#"{"ozone": {"var": "ozone_conc", "factor": 1.0}}"#);
    let scoped = mk(r#"{"Chem.ozone": {"var": "Diff.ozone_conc", "factor": 1.0}}"#);

    assert_eq!(
        rendered_rhs(&bare, "Chem.ozone"),
        json!({"op": "+", "args": ["Chem.k", {"op": "*", "args": ["Diff.kh", "Chem.ozone"]}]}),
        "a bare translate endpoint must be qualified before matching"
    );
    assert_eq!(
        rendered_rhs(&bare, "Chem.ozone"),
        rendered_rhs(&scoped, "Chem.ozone"),
        "the two admitted name forms must denote the same variable"
    );
    assert_eq!(bare.equations.len(), scoped.equations.len());
    assert_eq!(
        bare.state_variables
            .iter()
            .map(|(n, _)| n.clone())
            .collect::<Vec<_>>(),
        scoped
            .state_variables
            .iter()
            .map(|(n, _)| n.clone())
            .collect::<Vec<_>>()
    );
}

/// §4.7.1 step 4, "the merged-away name does not survive": a renaming match
/// consumes B's defining equation, so B's declaration is pruned — and every
/// surviving reference to it is retargeted at A's spelling FIRST, DOCUMENT-WIDE.
///
/// `Obs` here is the third system the rule exists for: it references `Diff.c` by
/// scoped name and belongs to neither side of the coupling entry, so a B-local
/// retarget would leave its reference dangling at a name nothing declares.
#[test]
fn operator_compose_prunes_the_merged_away_name_after_a_document_wide_retarget() {
    let doc = r#"{
      "esm": "2.0.0",
      "metadata": {"name": "T"},
      "models": {
        "Chem": {
          "variables": {
            "ozone": {"type": "unknown", "default": 1.0},
            "k": {"type": "parameter", "default": 0.5}
          },
          "equations": [
            {"lhs": {"op": "D", "args": ["ozone"], "wrt": "t"}, "rhs": "k"}
          ]
        },
        "Diff": {
          "variables": {
            "c": {"type": "unknown", "default": 1.0},
            "kh": {"type": "parameter", "default": 2.0}
          },
          "equations": [
            {"lhs": {"op": "D", "args": ["c"], "wrt": "t"},
             "rhs": {"op": "*", "args": ["kh", "c"]}}
          ]
        },
        "Obs": {
          "variables": {"burden": {"type": "unknown", "default": 0.0}},
          "equations": [
            {"lhs": "burden", "rhs": {"op": "*", "args": [2.0, "Diff.c"]}}
          ]
        }
      },
      "coupling": [
        {"type": "operator_compose", "systems": ["Chem", "Diff"],
         "translate": {"ozone": "c"}}
      ]
    }"#;
    let file = earthsci_ast::load_string(doc).expect("document loads");
    let flat = flatten(&file).expect("flattens");

    // The stranded declaration is gone: an unknown with no defining equation
    // classifies as ALGEBRAIC (§6.3.1) and would make the system structurally
    // singular.
    let states: Vec<String> = flat
        .state_variables
        .iter()
        .map(|(n, _)| n.clone())
        .collect();
    assert_eq!(states, vec!["Chem.ozone".to_string()], "states: {states:?}");

    // ...and the THIRD system's scoped reference now points at A's spelling
    // rather than at the pruned name.
    let obs = flat
        .equations
        .iter()
        .find(|eq| matches!(&eq.lhs, Expr::Variable(v) if v == "Obs.burden"))
        .expect("Obs.burden equation survives");
    assert_eq!(
        crate::common::canon(&obs.rhs),
        json!({"op": "*", "args": [2, "Chem.ozone"]}),
        "a document-wide retarget must reach a third system's reference"
    );
}

/// §10.2's redundancy invariant: a `translate` value of `"B._var"` asks for
/// something placeholder expansion already does, so writing it MUST produce the
/// same flattened system as omitting it.
#[test]
fn operator_compose_translate_to_the_placeholder_is_harmless() {
    let body = r#"
      "models": {
        "Chem": {
          "variables": {
            "O3": {"type": "unknown", "default": 1.0},
            "k":  {"type": "parameter", "default": 0.5}
          },
          "equations": [
            {"lhs": {"op": "D", "args": ["O3"], "wrt": "t"}, "rhs": "k"}
          ]
        },
        "Adv": {
          "variables": {"u": {"type": "parameter", "default": 3.0}},
          "equations": [
            {"lhs": {"op": "D", "args": ["_var"], "wrt": "t"},
             "rhs": {"op": "*", "args": ["u", "_var"]}}
          ]
        }
      },"#;
    let without = format!(
        r#"{{"esm": "2.0.0", "metadata": {{"name": "T"}},{body}
        "coupling": [{{"type": "operator_compose", "systems": ["Chem", "Adv"]}}]}}"#
    );
    let with = format!(
        r#"{{"esm": "2.0.0", "metadata": {{"name": "T"}},{body}
        "coupling": [{{"type": "operator_compose", "systems": ["Chem", "Adv"],
                      "translate": {{"Chem.O3": "Adv._var"}}}}]}}"#
    );
    let flat_without =
        flatten(&earthsci_ast::load_string(&without).expect("loads")).expect("flattens");
    let flat_with = flatten(&earthsci_ast::load_string(&with).expect("loads")).expect("flattens");

    assert_eq!(
        rendered_rhs(&flat_without, "Chem.O3"),
        rendered_rhs(&flat_with, "Chem.O3"),
        "a redundant translate-to-placeholder entry changed the composition"
    );
    assert_eq!(flat_with.equations.len(), flat_without.equations.len());
}

/// esm-spec §10.2 "Every endpoint names a variable": a qualified `translate`
/// key or value that names no variable is refused with
/// `unresolved_scoped_ref` by both `validate` and `flatten`, rather than
/// matching nothing. Only a value spelled `_var` or `B._var` is exempt.
#[test]
fn operator_compose_translate_endpoint_naming_no_variable_is_refused() {
    let doc = |translate: &str| {
        format!(
            r#"{{"esm": "2.0.0", "metadata": {{"name": "T"}},
              "models": {{
                "Chem": {{
                  "variables": {{"O3": {{"type": "unknown", "default": 1.0}},
                                 "k": {{"type": "parameter", "default": 0.5}}}},
                  "equations": [{{"lhs": {{"op": "D", "args": ["O3"], "wrt": "t"}}, "rhs": "k"}}]
                }},
                "Adv": {{
                  "variables": {{"c": {{"type": "unknown", "default": 1.0}},
                                 "u": {{"type": "parameter", "default": 3.0}}}},
                  "equations": [{{"lhs": {{"op": "D", "args": ["c"], "wrt": "t"}},
                                  "rhs": {{"op": "*", "args": ["u", "c"]}}}}]
                }}
              }},
              "coupling": [{{"type": "operator_compose", "systems": ["Chem", "Adv"],
                            "translate": {translate}, "require_match": false}}]}}"#
        )
    };
    for (translate, reference) in [
        (r#"{"O3": "nope"}"#, "Adv.nope"),
        (r#"{"ozone": "c"}"#, "Chem.ozone"),
        (
            r#"{"Chem.O3": {"var": "Adv.nope", "factor": 2.0}}"#,
            "Adv.nope",
        ),
        (r#"{"Chem.O3": "Chem._var"}"#, "Chem._var"),
        (r#"{"_var": "c"}"#, "_var"),
        (r#"{"Ghost.O3": "c"}"#, "Ghost.O3"),
    ] {
        let file = earthsci_ast::load_string(&doc(translate)).expect("loads");
        let found: Vec<_> = earthsci_ast::validate(&file)
            .structural_errors
            .into_iter()
            .filter(|e| e.code.to_string() == "unresolved_scoped_ref")
            .collect();
        assert_eq!(found.len(), 1, "{translate}: {found:?}");
        assert_eq!(found[0].path, "/coupling/0");
        assert_eq!(found[0].details["reference"], reference, "{translate}");
        match flatten(&file) {
            Err(err @ FlattenError::UnresolvedTranslateEndpoint { .. }) => {
                assert_eq!(err.code(), Some("unresolved_scoped_ref"));
                assert!(err.to_string().contains(reference), "{err}");
            }
            other => panic!("{translate}: expected UnresolvedTranslateEndpoint, got {other:?}"),
        }
    }
    // The placeholder spellings of a VALUE, and resolvable endpoints, pass.
    for translate in [
        r#"{"O3": "_var"}"#,
        r#"{"Chem.O3": "Adv._var"}"#,
        r#"{"O3": {"var": "c", "factor": 2.0}}"#,
    ] {
        let file = earthsci_ast::load_string(&doc(translate)).expect("loads");
        assert!(
            earthsci_ast::validate(&file)
                .structural_errors
                .iter()
                .all(|e| e.code.to_string() != "unresolved_scoped_ref"),
            "{translate}"
        );
        flatten(&file).unwrap_or_else(|e| panic!("{translate}: {e}"));
    }
}

/// esm-spec §10.3 / §4.7.2: `multiplicative` is defined against an EXISTING
/// tendency, so a `to` with no `D(to)` equation is an error — never a silently
/// dropped connector equation.
#[test]
fn couple_multiplicative_without_a_tendency_is_an_error() {
    let doc = r#"{
      "esm": "2.0.0",
      "metadata": {"name": "T"},
      "models": {
        "Chem": {
          "variables": {
            "O3": {"type": "unknown", "default": 1.0},
            "k":  {"type": "parameter", "default": 0.5}
          },
          "equations": [
            {"lhs": {"op": "D", "args": ["O3"], "wrt": "t"}, "rhs": "k"}
          ]
        },
        "Surface": {
          "variables": {"resistance": {"type": "parameter", "default": 100.0}},
          "equations": []
        }
      },
      "coupling": [
        {"type": "couple", "systems": ["Chem", "Surface"],
         "connector": {"equations": [
           {"from": "Chem.O3", "to": "Surface.resistance",
            "transform": "multiplicative", "expression": "Chem.O3"}
         ]}}
      ]
    }"#;
    let file = earthsci_ast::load_string(doc).expect("document loads");
    match flatten(&file) {
        Err(FlattenError::CoupleMultiplicativeNoTendency { target }) => {
            assert_eq!(target, "Surface.resistance");
        }
        other => panic!("expected CoupleMultiplicativeNoTendency, got {other:?}"),
    }
}

/// esm-spec §10.3: a connector expression follows the §10.4 transform rule —
/// a bare name other than a loop symbol it binds and the independent variable
/// is `undefined_variable`, which `validate` reports at the expression and
/// flatten refuses rather than emit a bare name into the coupled system.
#[test]
fn couple_connector_expression_with_a_bare_name_is_undefined_variable() {
    let source =
        include_str!("../../../tests/invalid/undefined_variable_in_connector_expression.esm");
    let found: Vec<(String, String)> = earthsci_ast::validate_text(source, None)
        .structural_errors
        .into_iter()
        .filter(|e| matches!(e.code, earthsci_ast::StructuralErrorCode::UndefinedVariable))
        .map(|e| {
            (
                e.path,
                e.details["variable"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    assert_eq!(
        found,
        vec![(
            "/coupling/0/connector/equations/0/expression".to_string(),
            "k".to_string()
        )]
    );

    let file = earthsci_ast::load_string(source).expect("document loads");
    let err = flatten(&file).expect_err("flatten must refuse a bare name in a connector");
    assert_eq!(err.code(), Some("undefined_variable"));
    match err {
        FlattenError::ConnectorExpressionUnscopedReference { name, pointer, .. } => {
            assert_eq!(name, "k");
            assert_eq!(pointer, "/coupling/0/connector/equations/0/expression");
        }
        other => panic!("expected ConnectorExpressionUnscopedReference, got {other:?}"),
    }
}

/// The independent variable stays bare in a connector expression (§10.3).
#[test]
fn couple_connector_expression_may_read_the_independent_variable() {
    let source = include_str!("../../../tests/valid/coupling_connector_independent_variable.esm");
    let r = earthsci_ast::validate_text(source, None);
    assert!(
        r.is_valid,
        "{:?} {:?}",
        r.schema_errors, r.structural_errors
    );
    let file = earthsci_ast::load_string(source).expect("document loads");
    flatten(&file).expect("a connector expression may read `t` bare");
}

/// esm-spec §10.3: an `additive` connector term reading the renamed clock is
/// appended to the target's existing tendency, authored by the entry.
#[test]
fn couple_connector_adds_to_tendency_with_renamed_clock() {
    let source = include_str!("../../../tests/valid/coupling_connector_renamed_clock.esm");
    let file = earthsci_ast::load_string(source).expect("document loads");
    let flat = flatten(&file).expect("the connector term joins B.v's tendency");
    assert_eq!(flat.equations.len(), 2);
    // Flatten writes every tendency against its canonical time symbol, so
    // only the target is pinned here, as in the Python test.
    assert_eq!(
        serde_json::to_value(&flat.equations[1].lhs).unwrap()["args"],
        json!(["B.v"])
    );
    let term = flat.equation_contributions[1]
        .last()
        .expect("the tendency has contributions");
    assert_eq!(
        serde_json::to_value(&term.expr).unwrap(),
        json!({"op": "*", "args": ["A.u", {"op": "sin", "args": ["clock"]}]})
    );
    assert_eq!(
        term.origins,
        vec![earthsci_ast::TermOrigin::Coupling { coupling: 0 }]
    );
}

/// esm-libraries-spec §4.7.2 meets esm-spec §4.9.4: a multiplicative factor
/// scales the target's ODE right-hand side — the last `D(to, t)` equation —
/// but a target that also carries a bare `to ~ …` equation is defined twice,
/// so the composed system no longer balances and the flatten refuses it
/// (the Q-134 ruling, which retired the shared
/// `couple_multiplicative_tendency_first` corpus case), naming the
/// doubly-defined unknown rather than the count it unbalances.
#[test]
fn couple_multiplicative_onto_a_doubly_defined_target_is_refused() {
    let doc = r#"{
      "esm": "2.0.0",
      "metadata": {"name": "T"},
      "models": {
        "Chem": {
          "variables": {
            "x": {"type": "unknown", "default": 1.0},
            "f": {"type": "parameter", "default": 0.5},
            "g": {"type": "parameter", "default": 2.0}
          },
          "equations": [
            {"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "f"},
            {"lhs": "x", "rhs": "g"}
          ]
        },
        "Surface": {
          "variables": {"m": {"type": "parameter", "default": 3.0}},
          "equations": []
        }
      },
      "coupling": [
        {"type": "couple", "systems": ["Chem", "Surface"],
         "connector": {"equations": [
           {"from": "Surface.m", "to": "Chem.x", "transform": "multiplicative"}
         ]}}
      ]
    }"#;
    let file = earthsci_ast::load_string(doc).expect("document loads");
    let err = flatten(&file).expect_err("two equations for one unknown");
    assert_eq!(err.code(), Some("equation_count_mismatch"), "{err}");
    assert!(
        err.to_string()
            .contains("unknown 'Chem.x' is defined twice"),
        "{err}"
    );
}

/// Two `Chem`/`Surface` models and one couple connector equation onto `to`
/// with `transform`. `Chem` has an ODE state `O3`, an observed `ratio`, and a
/// parameter `k`. Only connectors targeting `mix` need an undefined unknown.
fn couple_onto(to: &str, transform: &str) -> String {
    let mix_declaration = if to == "Chem.mix" {
        r#""mix": {"type": "unknown"},"#
    } else {
        ""
    };
    format!(
        r#"{{
      "esm": "2.0.0",
      "metadata": {{"name": "T"}},
      "models": {{
        "Chem": {{
          "variables": {{
            "O3": {{"type": "unknown", "default": 1.0}},
            "ratio": {{"type": "unknown"}},
            {mix_declaration}
            "k":  {{"type": "parameter", "default": 0.5}}
          }},
          "equations": [
            {{"lhs": {{"op": "D", "args": ["O3"], "wrt": "t"}}, "rhs": "k"}},
            {{"lhs": "ratio", "rhs": {{"op": "*", "args": ["k", "O3"]}}}}
          ]
        }},
        "Surface": {{
          "variables": {{"resistance": {{"type": "parameter", "default": 100.0}}}},
          "equations": []
        }}
      }},
      "coupling": [
        {{"type": "couple", "systems": ["Chem", "Surface"],
         "connector": {{"equations": [
           {{"from": "Surface.resistance", "to": "{to}",
            "transform": "{transform}", "expression": "Surface.resistance"}}
         ]}}}}
      ]
    }}"#
    )
}

fn flatten_doc(doc: &str) -> Result<earthsci_ast::FlattenedSystem, FlattenError> {
    flatten(&earthsci_ast::load_string(doc).expect("document loads"))
}

/// esm-spec §10.3 / §4.7.2: `additive` is defined against an EXISTING
/// tendency, exactly as `multiplicative` is. A parameter, an observed, an
/// unknown with no equation and an undeclared name are all refused.
#[test]
fn couple_additive_without_a_tendency_is_an_error() {
    for to in [
        "Surface.resistance",
        "Chem.ratio",
        "Chem.mix",
        "Chem.nothing",
    ] {
        match flatten_doc(&couple_onto(to, "additive")) {
            Err(err @ FlattenError::CoupleAdditiveNoTendency { .. }) => {
                assert_eq!(err.code(), Some("couple_additive_no_tendency"));
                let FlattenError::CoupleAdditiveNoTendency { target } = err else {
                    unreachable!()
                };
                assert_eq!(target, to);
            }
            other => panic!("{to}: expected CoupleAdditiveNoTendency, got {other:?}"),
        }
    }
}

/// esm-spec §10.3: an additive term onto a target WITH a tendency is appended
/// to that tendency's contribution list.
#[test]
fn couple_additive_appends_to_the_tendency() {
    let flat = flatten_doc(&couple_onto("Chem.O3", "additive")).expect("flattens");
    assert_eq!(
        rendered_rhs(&flat, "Chem.O3"),
        json!({"op": "+", "args": ["Chem.k", "Surface.resistance"]})
    );
}

#[test]
fn couple_targets_a_wrapped_tendency() {
    let source = include_str!("../../../tests/coupling/couple_wrapped_tendency.esm");
    let flat = flatten_doc(source).expect("additive connector applies");
    assert_eq!(flat.equations.len(), 1);
    assert_eq!(
        crate::common::canon(&flat.equations[0].rhs),
        json!({"op": "+", "args": [1, "B.source"]})
    );
    assert!(matches!(
        flatten_doc(&source.replace("\"additive\"", "\"replacement\"")),
        Err(FlattenError::CoupleReplacementNotAlgebraic { target }) if target == "A.u"
    ));
}

/// esm-spec §10.3: `replacement` replaces an ALGEBRAIC value, so a target with
/// a tendency, a parameter and an undeclared name are refused.
#[test]
fn couple_replacement_of_a_non_algebraic_target_is_an_error() {
    for to in ["Chem.O3", "Chem.k", "Surface.resistance", "Chem.nothing"] {
        match flatten_doc(&couple_onto(to, "replacement")) {
            Err(err @ FlattenError::CoupleReplacementNotAlgebraic { .. }) => {
                assert_eq!(err.code(), Some("couple_replacement_not_algebraic"));
                let FlattenError::CoupleReplacementNotAlgebraic { target } = err else {
                    unreachable!()
                };
                assert_eq!(target, to);
            }
            other => panic!("{to}: expected CoupleReplacementNotAlgebraic, got {other:?}"),
        }
    }
}

/// esm-spec §10.3 (Q-148): an unknown an implicit equation mentions, here
/// `Atm.c` in `0 ~ c - k`, is refused too: the syntax cannot say which
/// unknown that equation determines, so `Atm.c ~ term` could define it twice.
#[test]
fn couple_replacement_of_an_implicitly_determined_target_is_an_error() {
    let source = include_str!("../../../tests/coupling/couple_replacement_implicit.esm");
    match flatten_doc(source) {
        Err(err @ FlattenError::CoupleReplacementNotAlgebraic { .. }) => {
            assert_eq!(err.code(), Some("couple_replacement_not_algebraic"));
            let FlattenError::CoupleReplacementNotAlgebraic { target } = err else {
                unreachable!()
            };
            assert_eq!(target, "Atm.c");
        }
        other => panic!("expected CoupleReplacementNotAlgebraic, got {other:?}"),
    }
}

/// The bare `to ~ …` equation defining `target`, if any.
fn definition<'a>(
    flat: &'a earthsci_ast::FlattenedSystem,
    target: &str,
) -> Option<&'a earthsci_ast::Equation> {
    flat.equations
        .iter()
        .find(|eq| matches!(&eq.lhs, Expr::Variable(v) if v == target))
}

/// esm-spec §10.3: `replacement` onto an observed swaps its definition for the
/// connector term, with the coupling as its one origin.
#[test]
fn couple_replacement_replaces_an_observed_definition() {
    let flat = flatten_doc(&couple_onto("Chem.ratio", "replacement")).expect("flattens");
    let eqs: Vec<_> = flat
        .equations
        .iter()
        .filter(|eq| matches!(&eq.lhs, Expr::Variable(v) if v == "Chem.ratio"))
        .collect();
    assert_eq!(eqs.len(), 1, "the definition is replaced, not duplicated");
    assert_eq!(
        crate::common::canon(&eqs[0].rhs),
        json!("Surface.resistance")
    );
    assert!(flat.observed_variables.contains_key("Chem.ratio"));
}

/// esm-spec §10.3: `replacement` onto an unknown no equation defines adds
/// `to ~ term` to the declaring component, and the unknown becomes an
/// observed (a scalar one leaves the solved-for vector).
#[test]
fn couple_replacement_defines_an_undefined_unknown() {
    let flat = flatten_doc(&couple_onto("Chem.mix", "replacement")).expect("flattens");
    let eq = definition(&flat, "Chem.mix").expect("`Chem.mix ~ term` was added");
    assert_eq!(crate::common::canon(&eq.rhs), json!("Surface.resistance"));
    assert!(flat.observed_variables.contains_key("Chem.mix"));
    assert!(!flat.state_variables.contains_key("Chem.mix"));
}

#[test]
fn couple_replacement_matches_an_authored_shaped_bare_definition() {
    let mut doc: serde_json::Value =
        serde_json::from_str(&couple_onto("Chem.mix", "replacement")).unwrap();
    doc["index_sets"] = json!({"cells": {"kind": "interval", "size": 3}});
    doc["models"]["Chem"]["variables"]["mix"]["shape"] = json!(["cells"]);
    let equations = doc["coupling"][0]["connector"]["equations"]
        .as_array_mut()
        .unwrap();
    // The second replacement should update the definition created by the first.
    let mut last = equations[0].clone();
    last["expression"] = json!(2);
    equations.push(last);
    let coupled = flatten_doc(&doc.to_string()).unwrap();

    doc.as_object_mut().unwrap().remove("coupling");
    doc["models"]["Chem"]["equations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"lhs": "mix", "rhs": 2}));
    let authored = flatten_doc(&doc.to_string()).unwrap();
    assert!(authored.observed_variables.contains_key("Chem.mix"));
    assert!(!authored.state_variables.contains_key("Chem.mix"));
    assert_eq!(
        coupled.state_variables.keys().collect::<Vec<_>>(),
        authored.state_variables.keys().collect::<Vec<_>>()
    );
    assert_eq!(
        coupled.observed_variables.keys().collect::<Vec<_>>(),
        authored.observed_variables.keys().collect::<Vec<_>>()
    );
    assert_eq!(
        coupled
            .equations
            .iter()
            .filter(|eq| eq.lhs == Expr::Variable("Chem.mix".into()))
            .count(),
        1
    );
    assert_eq!(
        crate::common::canon(&definition(&coupled, "Chem.mix").unwrap().rhs),
        json!(2)
    );
}

/// esm-spec §6.2: a nested subsystem is lowered with the compound prefix
/// `<parent>.<key>` and folded into its parent — its variables, parameters and
/// equations all reach the flattened system, and a parent-level reference
/// rooted at the subsystem key resolves to the lowered name.
#[test]
fn nested_subsystems_are_lowered_into_the_parent() {
    let doc = r#"{
      "esm": "2.0.0",
      "metadata": {"name": "T"},
      "models": {
        "Outer": {
          "variables": {"x": {"type": "unknown", "default": 1.0}},
          "equations": [
            {"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "Inner.y"}
          ],
          "subsystems": {
            "Inner": {
              "variables": {
                "y": {"type": "unknown", "default": 2.0},
                "r": {"type": "parameter", "default": 3.0}
              },
              "equations": [
                {"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": "r"}
              ]
            }
          }
        }
      }
    }"#;
    let file = earthsci_ast::load_string(doc).expect("document loads");
    let flat = flatten(&file).expect("flattens");

    assert!(flat.state_variables.contains_key("Outer.Inner.y"));
    assert!(flat.parameters.contains_key("Outer.Inner.r"));
    assert_eq!(rendered_rhs(&flat, "Outer.Inner.y"), json!("Outer.Inner.r"));
    // The parent's bare `Inner.y` is subsystem-LOCAL, not an already-absolute
    // cross-component reference, so it lifts to the lowered name.
    assert_eq!(rendered_rhs(&flat, "Outer.x"), json!("Outer.Inner.y"));
}

// A `param_to_var` map reaches the guesses (esm-spec §6.2): a model with no
// time derivative spells one as an initialization equation (EqWeFiC's MOSAIC
// Kelvin `aw ~ aw0`, `aw0` fed by a `param_to_var` map), which kept reading
// the removed parameter.
#[test]
fn flatten_variable_map_param_to_var_reaches_the_guesses() {
    let doc = json!({
        "esm": "2.5.0", "metadata": {"name": "g"},
        "models": {
            "K": {
                "variables": {
                    "aw": {"type": "unknown"},
                    "aw0": {"type": "parameter", "default": 0.5}
                },
                "equations": [{"lhs": 0.0, "rhs": {"op": "-", "args": ["aw0", "aw"]}}],
                "guesses": {"aw": {"op": "*", "args": [2.0, "aw0"]}}
            },
            "S": {
                "variables": {"src": {"type": "unknown"}},
                "equations": [{"lhs": "src", "rhs": 0.25}]
            }
        },
        "coupling": [{"type": "variable_map", "from": "S.src", "to": "K.aw0", "transform": "param_to_var"}]
    });
    let file = earthsci_ast::load_string(&doc.to_string()).unwrap();
    let flat = flatten(&file).unwrap();
    let g = serde_json::to_value(&flat.guesses["K.aw"]).unwrap();
    assert_eq!(g["args"][1], json!("S.src"), "the guess: {g}");
}

// A renaming `operator_compose` merge reaches the guesses (esm-spec §6.2): a
// guess filed under the merged-away name (`Photo.O3`, merged into
// `Chem.ozone`) moves to the name that survives, and a guess reading it reads
// the survivor. A guess the survivor carries itself outranks the moved one.
#[test]
fn operator_compose_merge_rekeys_the_guesses() {
    fn doc(chem_guess: bool) -> serde_json::Value {
        let mut d = json!({
            "esm": "2.0.0", "metadata": {"name": "T"},
            "models": {
                "Chem": {
                    "variables": {
                        "ozone": {"type": "unknown", "default": 1.0},
                        "k": {"type": "parameter", "default": 0.5}
                    },
                    "equations": [{"lhs": {"op": "D", "args": ["ozone"], "wrt": "t"}, "rhs": "k"}]
                },
                "Photo": {
                    "variables": {
                        "O3": {"type": "unknown", "default": 1.0},
                        "y": {"type": "unknown"},
                        "j": {"type": "parameter", "default": 2.0}
                    },
                    "equations": [
                        {"lhs": {"op": "D", "args": ["O3"], "wrt": "t"},
                         "rhs": {"op": "*", "args": ["j", "O3"]}},
                        {"lhs": 0.0, "rhs": {"op": "-", "args": ["y", "O3"]}}
                    ],
                    "guesses": {
                        "O3": {"op": "*", "args": [2.0, "j"]},
                        "y": {"op": "*", "args": [3.0, "O3"]}
                    }
                }
            },
            "coupling": [
                {"type": "operator_compose", "systems": ["Chem", "Photo"],
                 "translate": {"Chem.ozone": "Photo.O3"}}
            ]
        });
        if chem_guess {
            d["models"]["Chem"]["guesses"] = json!({"ozone": 7.0});
        }
        d
    }
    let flat = flatten(&earthsci_ast::load_string(&doc(false).to_string()).unwrap()).unwrap();
    assert!(
        !flat.guesses.contains_key("Photo.O3"),
        "guesses: {:?}",
        flat.guesses.keys()
    );
    let g = serde_json::to_value(&flat.guesses["Chem.ozone"]).unwrap();
    assert_eq!(g["args"][1], json!("Photo.j"), "the guess: {g}");
    let y = serde_json::to_value(&flat.guesses["Photo.y"]).unwrap();
    assert_eq!(y["args"][1], json!("Chem.ozone"), "the guess: {y}");

    let flat = flatten(&earthsci_ast::load_string(&doc(true).to_string()).unwrap()).unwrap();
    assert!(!flat.guesses.contains_key("Photo.O3"));
    let g = serde_json::to_value(&flat.guesses["Chem.ozone"]).unwrap();
    assert_eq!(g.as_f64(), Some(7.0), "the guess: {g}");
}

/// esm-spec §4.9.1: the document's independent variable is global, so
/// namespacing leaves the renamed one bare and prefixes a variable that
/// happens to be spelled `t`.
#[test]
fn flatten_leaves_a_renamed_independent_variable_global() {
    let doc = json!({
        "esm": "2.6.0",
        "metadata": {"name": "renamed_time"},
        "domain": {"independent_variable": "s"},
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown", "units": "1", "default": 0.0},
                "t": {"type": "parameter", "units": "1", "default": 2.0}
            },
            "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "s"},
                           "rhs": {"op": "+", "args": ["s", "t"]}}]
        }}
    });
    let file = earthsci_ast::load_string(&doc.to_string()).expect("document loads");
    let flat = flatten(&file).expect("flattens");
    let mut names = rhs_vars(&flat.equations[0]);
    names.sort();
    assert_eq!(names, vec!["M.t".to_string(), "s".to_string()]);
}

// ---------------------------------------------------------------------------
// esm-spec §4.9.4 item 2 (Q-149): an arrayed unknown counts as one unknown
// with one equation when its equations' regions cover its index space
// exactly once.
// ---------------------------------------------------------------------------

fn region_cover_fixture(name: &str) -> earthsci_ast::EsmFile {
    let path = common::repo_tests_dir()
        .join("conformance/array_region_cover/fixtures")
        .join(format!("{name}.esm"));
    earthsci_ast::load_path(&path).unwrap_or_else(|e| panic!("{name} loads: {e}"))
}

#[test]
fn an_exact_region_cover_flattens() {
    let file = region_cover_fixture("cover_exact");
    let flat = flatten(&file).expect("the interior and the two ends cover u exactly once");
    assert_eq!(flat.equations.len(), 3);
    assert!(earthsci_ast::validate(&file).structural_errors.is_empty());
}

#[test]
fn a_region_gap_is_refused_naming_the_uncovered_element() {
    let file = region_cover_fixture("cover_gap");
    // At validate the three equations count as one.
    assert!(earthsci_ast::validate(&file).structural_errors.is_empty());
    let err = flatten(&file).expect_err("nothing writes u[9]");
    assert_eq!(err.code(), Some("equation_count_mismatch"), "{err}");
    let msg = err.to_string();
    assert!(
        msg.contains("Rod.u") && msg.contains("no equation writes Rod.u[9]"),
        "{msg}"
    );
}

#[test]
fn an_implicit_constraint_reading_an_index_does_not_hide_a_region_gap() {
    let mut file = region_cover_fixture("cover_gap");
    let rod = &mut file.models.as_mut().unwrap()["Rod"];
    rod.variables.insert(
        "z".into(),
        serde_json::from_value(json!({"type":"unknown","units":"1","default":0})).unwrap(),
    );
    rod.equations.push(
        serde_json::from_value(json!({
            "lhs": {"op":"+","args":["z", {"op":"index","args":["u",1]}]},
            "rhs": 0
        }))
        .unwrap(),
    );
    let err = flatten(&file).expect_err("nothing writes u[9]");
    assert_eq!(err.code(), Some("equation_count_mismatch"), "{err}");
    assert!(
        err.to_string().contains("no equation writes Rod.u[9]"),
        "{err}"
    );
}

#[test]
fn a_region_overlap_is_refused_naming_the_element_written_twice() {
    let file = region_cover_fixture("cover_overlap");
    assert!(earthsci_ast::validate(&file).structural_errors.is_empty());
    let err = flatten(&file).expect_err("u[9] is written twice");
    assert_eq!(err.code(), Some("equation_count_mismatch"), "{err}");
    let msg = err.to_string();
    assert!(
        msg.contains("Rod.u[9] is written twice, by the regions [2..9] and [9..9]"),
        "{msg}"
    );
}

/// The elements of a stepped range are known, so its gaps and overlaps are
/// refused like a unit-step range's.
#[test]
fn a_stepped_cover_is_checked() {
    flatten(&region_cover_fixture("cover_stepped_exact")).expect("an exact cover");
    for (name, says) in [
        ("cover_stepped_gap", "no equation writes Rod.u[2]"),
        ("cover_stepped_overlap", "Rod.u[1] is written twice"),
    ] {
        let err = flatten(&region_cover_fixture(name)).expect_err(name);
        assert_eq!(err.code(), Some("equation_count_mismatch"), "{err}");
        assert!(err.to_string().contains(says), "{err}");
    }
}

/// The subscript `2*i` is a form §4.9.4 does not analyse: the unknown still
/// counts as one, and its cover is not checked even though it leaves a gap.
#[test]
fn an_unanalysable_region_is_not_checked() {
    let mut doc: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            common::repo_tests_dir().join("conformance/array_region_cover/fixtures/cover_gap.esm"),
        )
        .unwrap(),
    )
    .unwrap();
    let lhs = &mut doc["models"]["Rod"]["equations"][0]["lhs"];
    lhs["expr"]["args"][0]["args"][1] = json!({"op": "*", "args": [2, "i"]});
    lhs["ranges"]["i"] = json!([1, 4]);
    doc["models"]["Rod"]["equations"][0]["rhs"]["ranges"]["i"] = json!([1, 4]);
    let file = earthsci_ast::load_string(&doc.to_string()).expect("loads");
    flatten(&file).expect("an unanalysable region is not checked");
}

/// A whole-variable equation covers every element, so an element equation
/// beside it writes that element twice.
#[test]
fn a_whole_variable_equation_beside_an_element_equation_overlaps() {
    let doc = json!({
        "esm": "2.6.0",
        "metadata": {"name": "T"},
        "index_sets": {"x": {"kind": "interval", "size": 4}},
        "models": {"M": {
            "variables": {"u": {"type": "unknown", "shape": ["x"], "default": 0.0}},
            "equations": [
                {"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": 0},
                {"lhs": {"op": "D", "args": [{"op": "index", "args": ["u", 2]}], "wrt": "t"},
                 "rhs": 1}
            ]
        }}
    });
    let file = earthsci_ast::load_string(&doc.to_string()).expect("loads");
    let err = flatten(&file).expect_err("u[2] is written twice");
    assert_eq!(err.code(), Some("equation_count_mismatch"), "{err}");
    assert!(err.to_string().contains("M.u[2] is written twice"), "{err}");
}

/// The region-written stencils of the faq fixtures balance at validate (their
/// region equations count as one) and flatten.
#[test]
fn the_faq_fixtures_balance_at_validate_and_flatten() {
    let dir = common::repo_tests_dir().join("fixtures/faq");
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "esm"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty());
    let mut failures = Vec::new();
    for path in paths {
        let file = earthsci_ast::load_path(&path).expect("loads");
        let counted: Vec<_> = earthsci_ast::validate(&file)
            .structural_errors
            .into_iter()
            .filter(|e| e.code.to_string() == "equation_count_mismatch")
            .collect();
        if !counted.is_empty() {
            failures.push(format!("{}: validate {counted:?}", path.display()));
        }
        if let Err(e) = flatten(&file) {
            failures.push(format!("{}: flatten {e}", path.display()));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The four coupling and scoping examples fixed for the flat count (Q-153)
/// flatten, and so does an array written from an origin other than 1.
#[test]
fn the_fixed_coupling_and_scoping_examples_flatten() {
    for rel in [
        "coupling/couple_examples.esm",
        "scoping/deep_nesting_scoped_references.esm",
        "scoping/nested_subsystems.esm",
        "scoping/scoped_reference_resolution.esm",
        // An undeclared extent written over [3, 6]: the index space starts
        // at the smallest index written, not at 1 (esm-spec §4.9.4).
        "fixtures/native_probes/offset_origin_observed.esm",
    ] {
        let file = earthsci_ast::load_path(common::repo_tests_dir().join(rel))
            .unwrap_or_else(|e| panic!("{rel} loads: {e}"));
        flatten(&file).unwrap_or_else(|e| panic!("{rel} flattens: {e}"));
    }
}

/// esm-spec §4.6 one level down: a subsystem's bare reference names its own
/// variable, and a dotted one headed by its own subsystem key is read below
/// it only. Namespacing would prefix either into an undeclared name, so the
/// flatten refuses both, at the subsystem's pointer.
#[test]
fn a_subsystem_reference_it_does_not_declare_is_refused() {
    for (fixture, code) in [
        ("undefined_variable_in_subsystem.esm", "undefined_variable"),
        (
            "scoped_ref_local_head_no_fallback_nested.esm",
            "unresolved_scoped_ref",
        ),
    ] {
        let file = earthsci_ast::load_path(common::repo_tests_dir().join("invalid").join(fixture))
            .unwrap_or_else(|e| panic!("{fixture} loads: {e}"));
        let err = flatten(&file).expect_err(fixture);
        assert_eq!(err.code(), Some(code), "{fixture}: {err}");
        assert!(
            err.to_string()
                .contains("/models/A/subsystems/S/equations/0/rhs"),
            "{fixture}: {err}"
        );
    }
}

/// A reaction system's references are read as a model's are, at every depth
/// (esm-spec §4.6, §4.9.5): a rate that reads its own subsystem flattens, and
/// a name that resolves nowhere is refused with the code validate gives it.
#[test]
fn a_reaction_system_reference_is_resolved_as_a_models_is() {
    let load = |rel: &str| {
        earthsci_ast::load_path(common::repo_tests_dir().join(rel))
            .unwrap_or_else(|e| panic!("{rel} loads: {e}"))
    };
    let flat = flatten(&load("valid/reaction_rate_reads_subsystem.esm")).expect("flattens");
    assert_eq!(flat.equations.len(), 4);
    for (fixture, code, path) in [
        (
            "undefined_names_in_reaction_subsystem.esm",
            "undefined_parameter",
            "/reaction_systems/Chem/subsystems/Slow/reactions/0/rate",
        ),
        (
            "unresolved_scoped_ref_in_reaction_rate.esm",
            "unresolved_scoped_ref",
            "/reaction_systems/Chem/reactions/0/rate",
        ),
    ] {
        let err = flatten(&load(&format!("invalid/{fixture}"))).expect_err(fixture);
        assert_eq!(err.code(), Some(code), "{fixture}: {err}");
        assert!(err.to_string().contains(path), "{fixture}: {err}");
    }
}

#[test]
fn couple_replacement_refuses_a_target_read_only_by_an_implicit_join() {
    let join = json!({
        "op": "faq", "args": [], "output_idx": [], "semiring": "sum_product",
        "ranges": {"i": {"from": "rows"}, "j": {"from": "rows"}},
        "reduce": "+", "join": [{"on": [["A.key", "A.other"]]}], "expr": 1
    });
    for site in ["model", "connector"] {
        let mut doc = json!({
            "esm": "2.6.0",
            "metadata": {"name": "Replacement of a join key"},
            "index_sets": {"rows": {"kind": "interval", "size": 2}},
            "models": {
                "A": {"variables": {
                    "key": {"type": "unknown", "shape": ["rows"]},
                    "other": {"type": "parameter", "shape": ["rows"]},
                    "x": {"type": "unknown"}
                }, "equations": []},
                "B": {"variables": {"source": {"type": "parameter", "shape": ["rows"]}},
                      "equations": []}
            },
            "coupling": [{"type": "couple", "systems": ["A", "B"], "connector": {
                "equations": [
                    {"from": "B.source", "to": "A.x", "transform": "replacement", "expression": 1},
                    {"from": "B.source", "to": "A.key", "transform": "replacement"}
                ]
            }}]
        });
        let implicit = json!({"lhs": 0, "rhs": join});
        if site == "model" {
            doc["models"]["A"]["equations"] = json!([implicit.clone()]);
        }
        let mut file = earthsci_ast::load_string(&doc.to_string()).expect("document loads");
        if site == "connector" {
            // The in-memory Rust connector API also accepts explicit equations.
            let CouplingEntry::Couple { connector, .. } = &mut file.coupling.as_mut().unwrap()[0]
            else {
                panic!("expected a couple entry");
            };
            connector["equations"]
                .as_array_mut()
                .unwrap()
                .insert(1, implicit);
        }
        let result = flatten(&file);
        assert!(
            matches!(result, Err(FlattenError::CoupleReplacementNotAlgebraic { ref target }) if target == "A.key"),
            "{site}: {result:?}"
        );
    }
}

/// An index set that a `join` key names inside an operator body stays as
/// written, in the key and in the `ranges` that draw it, as it does in an
/// inline `faq` (CONFORMANCE_SPEC §5.5.6). A body that references that
/// operator keeps it too.
#[test]
fn an_index_set_named_by_a_join_key_in_an_operator_body_stays_bare() {
    let flat = flatten_doc(
        r#"{"esm": "2.4.0", "metadata": {"name": "j", "authors": ["a"]},
            "index_sets": {"rows": {"kind": "interval", "size": 2},
                           "cols": {"kind": "interval", "size": 2}},
            "models": {"M": {
              "variables": {"count": {"type": "unknown"}, "again": {"type": "unknown"}},
              "operators": {"matches": {"params": [], "body": {
                "op": "faq", "args": [], "output_idx": [], "semiring": "sum_product",
                "ranges": {"i": {"from": "rows"}, "j": {"from": "cols"}},
                "join": [{"on": [["rows", "cols"]]}], "expr": 1}},
                "nested": {"params": [], "body": {
                "op": "apply_operator", "args": [], "name": "matches", "bindings": {}}}},
              "equations": [
                {"lhs": "count", "rhs": {
                  "op": "apply_operator", "args": [], "name": "matches", "bindings": {}}},
                {"lhs": "again", "rhs": {
                  "op": "apply_operator", "args": [], "name": "nested", "bindings": {}}}]}}}"#,
    )
    .expect("flattens");
    let written = serde_json::to_string(&flat.equations).unwrap();
    assert!(!written.contains("M.rows"), "{written}");
    assert!(!written.contains("M.cols"), "{written}");
}
