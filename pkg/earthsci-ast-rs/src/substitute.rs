//! Expression substitution utilities.
//!
//! All entry points funnel through one generic core, [`substitute_expr`],
//! which resolves variable leaves via a caller-supplied closure and rebuilds
//! operator nodes with [`crate::types::ExpressionNode::map_children`] — so
//! sidecar expressions (`expr`, `filter`, `lower`, `upper`, `values`, `axes`)
//! are traversed and every non-expression field (`regions`, `ranges`,
//! `output_idx`, …) is preserved. The `*_with_context` family differs only in
//! its leaf resolver (scoped-reference fallback per esm-spec §2.3.3).

use crate::binders::left_hand_loop_symbols;
use crate::types::{
    AffectEquation, ContinuousEvent, DiscreteEvent, DiscreteEventTrigger, Equation, ExpressionNode,
    RangeSpec, Reaction,
};
use crate::{EsmFile, Expr, Model, ReactionSystem};
use std::collections::HashMap;

// ============================================================================
// Generic core
// ============================================================================

/// Recursively rewrite `expr`, replacing each variable leaf with
/// `resolve(name)` when it returns `Some` (leaving the variable untouched
/// otherwise).
///
/// A bare name a node binds as a loop symbol (`output_idx`, `ranges` keys,
/// `int_var`) is that loop index everywhere inside the node, so it is not
/// resolved there (CONFORMANCE_SPEC §2.2.3 rule 8, esm-spec §4.3
/// "Shadowing"). A dotted name is never a loop symbol.
fn substitute_expr(expr: &Expr, resolve: &mut dyn FnMut(&str) -> Option<Expr>) -> Expr {
    substitute_scoped(expr, resolve, &mut Vec::new())
}

fn substitute_scoped(
    expr: &Expr,
    resolve: &mut dyn FnMut(&str) -> Option<Expr>,
    bound: &mut Vec<String>,
) -> Expr {
    match expr {
        Expr::Number(n) => Expr::Number(*n),
        Expr::Integer(n) => Expr::Integer(*n),
        Expr::Variable(name) if bound.contains(name) => Expr::Variable(name.clone()),
        Expr::Variable(name) => resolve(name).unwrap_or_else(|| Expr::Variable(name.clone())),
        Expr::Operator(node) => {
            let depth = bound.len();
            node.for_each_binder(crate::binders::Binders::SCOPE, |n| {
                bound.push(n.to_string())
            });
            let out = Expr::operator(
                node.map_children(&mut |child| substitute_scoped(child, resolve, bound)),
            );
            bound.truncate(depth);
            out
        }
    }
}

/// [`substitute`], a shared subtree rewritten once and one that nothing changes
/// kept as it is. A nested range whose parent (`of`) is a substituted name takes
/// the new one; `None` when that is not a name.
pub(crate) fn substitute_shared(expr: &Expr, by: &HashMap<String, Expr>) -> Option<Expr> {
    type Memo = HashMap<(*const ExpressionNode, Vec<String>), Expr>;
    fn go(
        expr: &Expr,
        by: &HashMap<String, Expr>,
        bound: &mut Vec<String>,
        memo: &mut Memo,
    ) -> Option<Expr> {
        let node = match expr {
            Expr::Variable(name) if !bound.contains(name) => {
                return Some(by.get(name).unwrap_or(expr).clone());
            }
            Expr::Operator(node) => node,
            _ => return Some(expr.clone()),
        };
        let depth = bound.len();
        node.for_each_binder(crate::binders::Binders::SCOPE, |n| {
            if by.contains_key(n) && !bound.iter().any(|b| b == n) {
                bound.push(n.to_string());
            }
        });
        let key = (std::sync::Arc::as_ptr(node), bound.clone());
        if let Some(done) = memo.get(&key) {
            bound.truncate(depth);
            return Some(done.clone());
        }
        let mut changed = false;
        let mut whole = true;
        let mut out = node.map_children(&mut |child| {
            let new = go(child, by, bound, memo).unwrap_or_else(|| {
                whole = false;
                child.clone()
            });
            changed |= match (child, &new) {
                (Expr::Operator(a), Expr::Operator(b)) => !std::sync::Arc::ptr_eq(a, b),
                (Expr::Variable(a), Expr::Variable(b)) => a != b,
                (Expr::Variable(_), _) => true,
                _ => false,
            };
            new
        });
        for range in out.ranges.iter_mut().flat_map(|r| r.values_mut()) {
            let (RangeSpec::IndexSetRef { of: Some(of), .. } | RangeSpec::RaggedDyn { of, .. }) =
                range
            else {
                continue;
            };
            for parent in of.iter_mut().filter(|p| !bound.contains(p)) {
                match by.get(parent) {
                    Some(Expr::Variable(to)) => parent.clone_from(to),
                    Some(_) => whole = false,
                    None => continue,
                }
                changed = true;
            }
        }
        bound.truncate(depth);
        if !whole {
            return None;
        }
        let out = if changed {
            Expr::operator(out)
        } else {
            expr.clone()
        };
        memo.insert(key, out.clone());
        Some(out)
    }
    go(expr, by, &mut Vec::new(), &mut Memo::new())
}

// Structure-preserving expression maps over the container types. Each applies
// `m` to every expression position and clones everything else, so the plain
// and `_with_context` substitution families share one traversal.

fn map_exprs_in_trigger(
    trigger: &DiscreteEventTrigger,
    m: &mut dyn FnMut(&Expr) -> Expr,
) -> DiscreteEventTrigger {
    match trigger {
        DiscreteEventTrigger::Condition { expression } => DiscreteEventTrigger::Condition {
            expression: m(expression),
        },
        // Periodic and preset-time triggers carry no expressions to substitute.
        other => other.clone(),
    }
}

fn map_exprs_in_affect(
    affect: &AffectEquation,
    m: &mut dyn FnMut(&Expr) -> Expr,
) -> AffectEquation {
    AffectEquation {
        lhs: affect.lhs.clone(), // LHS is a variable name string, not an expression
        rhs: m(&affect.rhs),
    }
}

/// `pub(crate)`, like [`map_exprs_in_continuous_event`], for the passes that
/// rewrite a flattened system's events.
pub(crate) fn map_exprs_in_discrete_event(
    event: &DiscreteEvent,
    m: &mut dyn FnMut(&Expr) -> Expr,
) -> DiscreteEvent {
    DiscreteEvent {
        name: event.name.clone(),
        trigger: map_exprs_in_trigger(&event.trigger, m),
        affects: event.affects.as_ref().map(|affects| {
            affects
                .iter()
                .map(|affect| map_exprs_in_affect(affect, m))
                .collect()
        }),
        reinitialize: event.reinitialize,
        description: event.description.clone(),
    }
}

pub(crate) fn map_exprs_in_continuous_event(
    event: &ContinuousEvent,
    m: &mut dyn FnMut(&Expr) -> Expr,
) -> ContinuousEvent {
    ContinuousEvent {
        name: event.name.clone(),
        conditions: event.conditions.iter().map(&mut *m).collect(),
        affects: event
            .affects
            .iter()
            .map(|affect| map_exprs_in_affect(affect, m))
            .collect(),
        affect_neg: event.affect_neg.as_ref().map(|affects| {
            affects
                .iter()
                .map(|affect| map_exprs_in_affect(affect, m))
                .collect()
        }),
        root_find: event.root_find.clone(),
        reinitialize: event.reinitialize,
        description: event.description.clone(),
    }
}

/// Substitute what `resolve` gives in every expression position of `model`
/// (equations plus discrete/continuous events), cloning everything else. The
/// loop symbols of a `faq` on an equation's left-hand side are bound on its
/// right-hand side too ([`left_hand_loop_symbols`]).
fn substitute_model(model: &Model, resolve: &mut dyn FnMut(&str) -> Option<Expr>) -> Model {
    Model {
        equations: model
            .equations
            .iter()
            .map(|eq| Equation {
                lhs: substitute_expr(&eq.lhs, resolve),
                rhs: {
                    let loops = left_hand_loop_symbols(&eq.lhs);
                    let mut bound = loops.into_iter().map(str::to_string).collect();
                    substitute_scoped(&eq.rhs, resolve, &mut bound)
                },
                comment: eq.comment.clone(),
            })
            .collect(),
        discrete_events: model.discrete_events.as_ref().map(|events| {
            events
                .iter()
                .map(|event| {
                    map_exprs_in_discrete_event(event, &mut |e| substitute_expr(e, resolve))
                })
                .collect()
        }),
        continuous_events: model.continuous_events.as_ref().map(|events| {
            events
                .iter()
                .map(|event| {
                    map_exprs_in_continuous_event(event, &mut |e| substitute_expr(e, resolve))
                })
                .collect()
        }),
        ..model.clone()
    }
}

/// Apply `m` to every reaction-rate expression of `reaction_system`, cloning
/// everything else. `pub(crate)` for the same reason as
/// [`map_exprs_in_continuous_event`].
pub(crate) fn map_exprs_in_reaction_system(
    reaction_system: &ReactionSystem,
    m: &mut dyn FnMut(&Expr) -> Expr,
) -> ReactionSystem {
    ReactionSystem {
        reactions: reaction_system
            .reactions
            .iter()
            .map(|rxn| Reaction {
                id: rxn.id.clone(),
                name: rxn.name.clone(),
                substrates: rxn.substrates.clone(),
                products: rxn.products.clone(),
                rate: m(&rxn.rate),
                reference: rxn.reference.clone(),
            })
            .collect(),
        ..reaction_system.clone()
    }
}

// ============================================================================
// Plain substitution (exact-name lookup)
// ============================================================================

/// Substitute variables in an expression, returning a new expression.
///
/// Traverses the full expression tree — including aggregate/faq bodies,
/// `filter` predicates, integral bounds and makearray `values` — and preserves
/// all operator-node metadata.
pub fn substitute(expr: &Expr, substitutions: &HashMap<String, Expr>) -> Expr {
    substitute_expr(expr, &mut |name| substitutions.get(name).cloned())
}

/// Substitute variables in a discrete event trigger.
pub fn substitute_in_discrete_event_trigger(
    trigger: &DiscreteEventTrigger,
    substitutions: &HashMap<String, Expr>,
) -> DiscreteEventTrigger {
    map_exprs_in_trigger(trigger, &mut |e| substitute(e, substitutions))
}

/// Substitute variables in an affect equation (RHS only; the LHS is a
/// variable name string, not an expression).
pub fn substitute_in_affect_equation(
    affect: &AffectEquation,
    substitutions: &HashMap<String, Expr>,
) -> AffectEquation {
    map_exprs_in_affect(affect, &mut |e| substitute(e, substitutions))
}

/// Substitute variables in every expression of a discrete event.
pub fn substitute_in_discrete_event(
    event: &DiscreteEvent,
    substitutions: &HashMap<String, Expr>,
) -> DiscreteEvent {
    map_exprs_in_discrete_event(event, &mut |e| substitute(e, substitutions))
}

/// Substitute variables in every expression of a continuous event.
pub fn substitute_in_continuous_event(
    event: &ContinuousEvent,
    substitutions: &HashMap<String, Expr>,
) -> ContinuousEvent {
    map_exprs_in_continuous_event(event, &mut |e| substitute(e, substitutions))
}

/// Substitute variables in all expressions within a model (equations plus
/// discrete/continuous events; other model fields are cloned unchanged).
pub fn substitute_in_model(model: &Model, substitutions: &HashMap<String, Expr>) -> Model {
    substitute_model(model, &mut |name| substitutions.get(name).cloned())
}

/// Substitute variables in all reaction-rate expressions within a reaction
/// system.
pub fn substitute_in_reaction_system(
    reaction_system: &ReactionSystem,
    substitutions: &HashMap<String, Expr>,
) -> ReactionSystem {
    map_exprs_in_reaction_system(reaction_system, &mut |e| substitute(e, substitutions))
}

/// Context for hierarchical scoped reference resolution
#[derive(Debug, Clone)]
pub struct ScopedContext {
    /// Available models in the ESM file
    pub models: indexmap::IndexMap<String, Model>,
    /// Available reaction systems in the ESM file
    pub reaction_systems: indexmap::IndexMap<String, ReactionSystem>,
    /// Current scope path (e.g., ["Model", "Subsystem"])
    pub current_scope: Vec<String>,
}

impl ScopedContext {
    /// Create a new scoped context from an ESM file
    pub fn from_esm_file(esm_file: &EsmFile) -> Self {
        let models = esm_file.models.clone().unwrap_or_default();
        let reaction_systems = esm_file.reaction_systems.clone().unwrap_or_default();

        ScopedContext {
            models,
            reaction_systems,
            current_scope: vec![],
        }
    }

    /// Create a scoped context with specific current scope
    pub fn with_scope(mut self, scope: Vec<String>) -> Self {
        self.current_scope = scope;
        self
    }

    /// Resolve a scoped reference to its full path
    /// Handles hierarchical resolution according to ESM Spec Section 2.3.3
    pub fn resolve_scoped_reference(&self, scoped_ref: &str) -> Option<String> {
        let components: Vec<&str> = scoped_ref.split('.').collect();

        // If it's already a fully qualified name with at least 2 components, try direct lookup
        if components.len() >= 2 && self.can_resolve_full_path(&components) {
            return Some(scoped_ref.to_string());
        }

        // Try resolving relative to current scope
        if !self.current_scope.is_empty() {
            let mut full_path = self.current_scope.clone();
            full_path.extend(components.iter().map(|s| s.to_string()));
            let full_path_str = full_path.join(".");

            if self.can_resolve_full_path(&full_path.iter().map(|s| s.as_str()).collect::<Vec<_>>())
            {
                return Some(full_path_str);
            }
        }

        // If direct resolution fails, try to find it in any available model/system
        self.search_in_available_contexts(&components)
    }

    /// Check if a full path can be resolved in the current context
    fn can_resolve_full_path(&self, components: &[&str]) -> bool {
        if components.is_empty() {
            return false;
        }

        // Check if it starts with a known model
        if let Some(model) = self.models.get(components[0]) {
            return self.resolve_in_model(model, &components[1..]);
        }

        // Check if it starts with a known reaction system
        if let Some(rs) = self.reaction_systems.get(components[0]) {
            return self.resolve_in_reaction_system(rs, &components[1..]);
        }

        false
    }

    /// Resolve remaining components within a model
    fn resolve_in_model(&self, model: &Model, remaining: &[&str]) -> bool {
        if remaining.is_empty() {
            return false; // Need at least a variable name
        }

        if remaining.len() == 1 {
            // Direct variable lookup
            return model.variables.contains_key(remaining[0]);
        }

        // For nested subsystems, we'd need more complex resolution logic
        // For now, we treat the full remaining path as a single variable name
        // This is a simplification but covers the main use cases
        let full_var_name = remaining.join(".");
        model.variables.contains_key(&full_var_name)
    }

    /// Resolve remaining components within a reaction system
    fn resolve_in_reaction_system(&self, rs: &ReactionSystem, remaining: &[&str]) -> bool {
        if remaining.is_empty() {
            return false;
        }

        if remaining.len() == 1 {
            // Check species (species name is the HashMap key)
            if rs.species.contains_key(remaining[0]) {
                return true;
            }
            // Check parameters
            if rs.parameters.contains_key(remaining[0]) {
                return true;
            }
        }

        // For nested paths in reaction systems
        let full_name = remaining.join(".");
        rs.parameters.contains_key(&full_name)
    }

    /// Search for the reference in all available contexts.
    ///
    /// Candidate systems are visited in a deterministic order — models before
    /// reaction systems, and within each category by system name sorted
    /// lexicographically — rather than in `HashMap` iteration order. This
    /// upholds the cross-binding determinism contract: a bare
    /// (single-component) name declared in more than one system always resolves
    /// to the same, stable qualified name across runs (first by sorted system
    /// name). Ambiguity is resolved by that stable choice rather than raised as
    /// an error, matching the sibling Go/TypeScript bindings, which do not
    /// report cross-system bare-name collisions.
    fn search_in_available_contexts(&self, components: &[&str]) -> Option<String> {
        // Search in models (deterministic: sorted by model name).
        let mut model_names: Vec<&String> = self.models.keys().collect();
        model_names.sort();
        for model_name in model_names {
            let model = &self.models[model_name];
            if components.len() == 1 && model.variables.contains_key(components[0]) {
                return Some(format!("{}.{}", model_name, components[0]));
            }

            // Check for nested variable names
            let nested_name = components.join(".");
            if model.variables.contains_key(&nested_name) {
                return Some(format!("{model_name}.{nested_name}"));
            }
        }

        // Search in reaction systems (deterministic: sorted by system name).
        let mut rs_names: Vec<&String> = self.reaction_systems.keys().collect();
        rs_names.sort();
        for rs_name in rs_names {
            let rs = &self.reaction_systems[rs_name];
            if components.len() == 1 {
                if rs.species.contains_key(components[0]) {
                    return Some(format!("{}.{}", rs_name, components[0]));
                }
                if rs.parameters.contains_key(components[0]) {
                    return Some(format!("{}.{}", rs_name, components[0]));
                }
            }
        }

        None
    }
}

/// Substitute variables in an expression with scoped reference resolution
/// (esm-spec §2.3.3).
///
/// Resolution order per variable leaf: exact-name substitution, then scoped
/// resolution of the name via `context` (substituting the resolved name if it
/// has a binding, else rewriting the leaf to the resolved name), else the
/// leaf is left unchanged. Traversal and metadata preservation are identical
/// to [`substitute`].
pub fn substitute_with_context(
    expr: &Expr,
    substitutions: &HashMap<String, Expr>,
    context: &ScopedContext,
) -> Expr {
    substitute_expr(expr, &mut in_context(substitutions, context))
}

/// What [`substitute_with_context`] puts for a name.
fn in_context<'a>(
    substitutions: &'a HashMap<String, Expr>,
    context: &'a ScopedContext,
) -> impl FnMut(&str) -> Option<Expr> + 'a {
    |name| {
        if let Some(replacement) = substitutions.get(name) {
            return Some(replacement.clone());
        }
        if let Some(resolved_name) = context.resolve_scoped_reference(name) {
            if let Some(replacement) = substitutions.get(&resolved_name) {
                return Some(replacement.clone());
            }
            // No binding for the resolved name: rewrite the leaf to it.
            return Some(Expr::Variable(resolved_name));
        }
        None
    }
}

/// [`substitute_in_model`] with scoped reference resolution.
pub fn substitute_in_model_with_context(
    model: &Model,
    substitutions: &HashMap<String, Expr>,
    context: &ScopedContext,
) -> Model {
    substitute_model(model, &mut in_context(substitutions, context))
}

/// [`substitute_in_discrete_event_trigger`] with scoped reference resolution.
pub fn substitute_in_discrete_event_trigger_with_context(
    trigger: &DiscreteEventTrigger,
    substitutions: &HashMap<String, Expr>,
    context: &ScopedContext,
) -> DiscreteEventTrigger {
    map_exprs_in_trigger(trigger, &mut |e| {
        substitute_with_context(e, substitutions, context)
    })
}

/// [`substitute_in_affect_equation`] with scoped reference resolution.
pub fn substitute_in_affect_equation_with_context(
    affect: &AffectEquation,
    substitutions: &HashMap<String, Expr>,
    context: &ScopedContext,
) -> AffectEquation {
    map_exprs_in_affect(affect, &mut |e| {
        substitute_with_context(e, substitutions, context)
    })
}

/// [`substitute_in_discrete_event`] with scoped reference resolution.
pub fn substitute_in_discrete_event_with_context(
    event: &DiscreteEvent,
    substitutions: &HashMap<String, Expr>,
    context: &ScopedContext,
) -> DiscreteEvent {
    map_exprs_in_discrete_event(event, &mut |e| {
        substitute_with_context(e, substitutions, context)
    })
}

/// [`substitute_in_continuous_event`] with scoped reference resolution.
pub fn substitute_in_continuous_event_with_context(
    event: &ContinuousEvent,
    substitutions: &HashMap<String, Expr>,
    context: &ScopedContext,
) -> ContinuousEvent {
    map_exprs_in_continuous_event(event, &mut |e| {
        substitute_with_context(e, substitutions, context)
    })
}

/// [`substitute_in_reaction_system`] with scoped reference resolution.
pub fn substitute_in_reaction_system_with_context(
    reaction_system: &ReactionSystem,
    substitutions: &HashMap<String, Expr>,
    context: &ScopedContext,
) -> ReactionSystem {
    map_exprs_in_reaction_system(reaction_system, &mut |e| {
        substitute_with_context(e, substitutions, context)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModelVariable;
    use crate::test_support::{test_file, var};
    use crate::types::ExpressionNode;
    use indexmap::IndexMap;
    use std::collections::HashMap;

    #[test]
    fn test_substitute_variable() {
        let mut subs = HashMap::new();
        subs.insert("x".to_string(), Expr::Number(42.0));

        let expr = Expr::Variable("x".to_string());
        let result = substitute(&expr, &subs);

        match result {
            Expr::Number(n) => assert_eq!(n, 42.0),
            _ => panic!("Expected number"),
        }
    }

    #[test]
    fn test_substitute_no_match() {
        let subs = HashMap::new();
        let expr = Expr::Variable("y".to_string());
        let result = substitute(&expr, &subs);

        match result {
            Expr::Variable(name) => assert_eq!(name, "y"),
            _ => panic!("Expected variable"),
        }
    }

    #[test]
    fn test_substitute_in_operator() {
        let mut subs = HashMap::new();
        subs.insert("x".to_string(), Expr::Number(2.0));
        subs.insert("y".to_string(), Expr::Number(3.0));

        let expr = Expr::operator(ExpressionNode {
            op: "+".to_string(),
            args: vec![
                Expr::Variable("x".to_string()),
                Expr::Variable("y".to_string()),
            ],
            wrt: None,
            dim: None,
            ..Default::default()
        });

        let result = substitute(&expr, &subs);

        match result {
            Expr::Operator(op_node) => {
                assert_eq!(op_node.op, "+");
                assert_eq!(op_node.args.len(), 2);
                match &op_node.args[0] {
                    Expr::Number(n) => assert_eq!(*n, 2.0),
                    _ => panic!("Expected number"),
                }
                match &op_node.args[1] {
                    Expr::Number(n) => assert_eq!(*n, 3.0),
                    _ => panic!("Expected number"),
                }
            }
            _ => panic!("Expected operator"),
        }
    }

    #[test]
    fn test_scoped_context_creation() {
        use crate::{EsmFile, VariableType};

        let mut models = IndexMap::new();
        let mut model_variables = IndexMap::new();
        model_variables.insert(
            "temperature".to_string(),
            ModelVariable {
                default: Some(298.15.into()),
                ..var(VariableType::Unknown, Some("K"))
            },
        );

        models.insert(
            "Atmosphere".to_string(),
            Model {
                name: Some("Atmosphere".to_string()),
                variables: model_variables,
                ..Default::default()
            },
        );

        let esm_file = EsmFile {
            models: Some(models),
            ..test_file()
        };

        let context = ScopedContext::from_esm_file(&esm_file);
        assert!(context.models.contains_key("Atmosphere"));
        assert!(
            context
                .models
                .get("Atmosphere")
                .unwrap()
                .variables
                .contains_key("temperature")
        );
    }

    #[test]
    fn test_scoped_reference_resolution() {
        use crate::{EsmFile, VariableType};

        let mut models = IndexMap::new();
        let mut model_variables = IndexMap::new();
        model_variables.insert(
            "temperature".to_string(),
            ModelVariable {
                default: Some(298.15.into()),
                ..var(VariableType::Unknown, Some("K"))
            },
        );

        models.insert(
            "Atmosphere".to_string(),
            Model {
                name: Some("Atmosphere".to_string()),
                variables: model_variables,
                ..Default::default()
            },
        );

        let esm_file = EsmFile {
            models: Some(models),
            ..test_file()
        };

        let context = ScopedContext::from_esm_file(&esm_file);

        // Test fully qualified reference
        let resolved = context.resolve_scoped_reference("Atmosphere.temperature");
        assert_eq!(resolved, Some("Atmosphere.temperature".to_string()));

        // Test partial reference - should find it in available models
        let resolved_partial = context.resolve_scoped_reference("temperature");
        assert_eq!(resolved_partial, Some("Atmosphere.temperature".to_string()));

        // Test non-existent reference
        let resolved_none = context.resolve_scoped_reference("NonExistent.var");
        assert_eq!(resolved_none, None);
    }

    #[test]
    fn test_substitute_with_scoped_context() {
        use crate::{EsmFile, VariableType};

        let mut models = IndexMap::new();
        let mut model_variables = IndexMap::new();
        model_variables.insert(
            "temperature".to_string(),
            ModelVariable {
                default: Some(298.15.into()),
                ..var(VariableType::Unknown, Some("K"))
            },
        );

        models.insert(
            "Atmosphere".to_string(),
            Model {
                name: Some("Atmosphere".to_string()),
                variables: model_variables,
                ..Default::default()
            },
        );

        let esm_file = EsmFile {
            models: Some(models),
            ..test_file()
        };

        let context = ScopedContext::from_esm_file(&esm_file);

        // Test substitution with scoped reference
        let expr = Expr::Variable("Atmosphere.temperature".to_string());
        let mut substitutions = HashMap::new();
        substitutions.insert("Atmosphere.temperature".to_string(), Expr::Number(273.15));

        let result = substitute_with_context(&expr, &substitutions, &context);
        match result {
            Expr::Number(n) => assert_eq!(n, 273.15),
            _ => panic!("Expected number after substitution"),
        }
    }

    #[test]
    fn test_hierarchical_scoped_substitution() {
        use crate::{EsmFile, VariableType};

        // Create a more complex model with hierarchical scoped references
        let mut models = IndexMap::new();
        let mut model_variables = IndexMap::new();
        model_variables.insert(
            "Chemistry.FastChem.O3".to_string(),
            ModelVariable {
                default: Some(40e-9.into()),
                ..var(VariableType::Unknown, Some("mol/L"))
            },
        );
        model_variables.insert(
            "Chemistry.FastChem.k_rate".to_string(),
            ModelVariable {
                default: Some(1.8e-12.into()),
                ..var(VariableType::Parameter, Some("s-1"))
            },
        );

        models.insert(
            "Atmosphere".to_string(),
            Model {
                name: Some("Atmosphere".to_string()),
                variables: model_variables,
                ..Default::default()
            },
        );

        let esm_file = EsmFile {
            models: Some(models),
            ..test_file()
        };

        let context = ScopedContext::from_esm_file(&esm_file);

        // Test complex expression with multiple scoped references
        let complex_expr = Expr::operator(ExpressionNode {
            op: "*".to_string(),
            args: vec![
                Expr::Variable("Atmosphere.Chemistry.FastChem.k_rate".to_string()),
                Expr::Variable("Atmosphere.Chemistry.FastChem.O3".to_string()),
            ],
            wrt: None,
            dim: None,
            ..Default::default()
        });

        let mut substitutions = HashMap::new();
        substitutions.insert(
            "Atmosphere.Chemistry.FastChem.k_rate".to_string(),
            Expr::Number(2.0e-12),
        );
        substitutions.insert(
            "Atmosphere.Chemistry.FastChem.O3".to_string(),
            Expr::Variable("local_O3".to_string()),
        );

        let result = substitute_with_context(&complex_expr, &substitutions, &context);

        // Verify the result structure
        match result {
            Expr::Operator(op_node) => {
                assert_eq!(op_node.op, "*");
                assert_eq!(op_node.args.len(), 2);
                // First arg should be substituted with number
                match &op_node.args[0] {
                    Expr::Number(n) => assert_eq!(*n, 2.0e-12),
                    _ => panic!("Expected number for first arg"),
                }
                // Second arg should be substituted with variable
                match &op_node.args[1] {
                    Expr::Variable(name) => assert_eq!(name, "local_O3"),
                    _ => panic!("Expected variable for second arg"),
                }
            }
            _ => panic!("Expected operator expression"),
        }
    }

    #[test]
    fn test_substitute_in_discrete_event() {
        let mut substitutions = HashMap::new();
        substitutions.insert("x".to_string(), Expr::Number(10.0));
        substitutions.insert("y".to_string(), Expr::Variable("z".to_string()));

        // Create a discrete event with condition trigger and affects
        let event = DiscreteEvent {
            name: Some("test_event".to_string()),
            trigger: DiscreteEventTrigger::Condition {
                expression: Expr::Variable("x".to_string()),
            },
            affects: Some(vec![AffectEquation {
                lhs: "target".to_string(),
                rhs: Expr::Variable("y".to_string()),
            }]),
            reinitialize: None,
            description: None,
        };

        let result = substitute_in_discrete_event(&event, &substitutions);

        // Verify trigger expression was substituted
        match &result.trigger {
            DiscreteEventTrigger::Condition { expression } => match expression {
                Expr::Number(n) => assert_eq!(*n, 10.0),
                _ => panic!("Expected number after substitution"),
            },
            _ => panic!("Expected condition trigger"),
        }

        // Verify affects expressions were substituted
        let affects = result.affects.unwrap();
        assert_eq!(affects.len(), 1);
        assert_eq!(affects[0].lhs, "target");
        match &affects[0].rhs {
            Expr::Variable(name) => assert_eq!(name, "z"),
            _ => panic!("Expected variable after substitution"),
        }
    }

    #[test]
    fn test_substitute_in_continuous_event() {
        let mut substitutions = HashMap::new();
        substitutions.insert("threshold".to_string(), Expr::Number(5.0));
        substitutions.insert("action_value".to_string(), Expr::Number(100.0));

        // Create a continuous event with conditions and affects
        let event = ContinuousEvent {
            name: Some("continuous_test".to_string()),
            conditions: vec![Expr::Variable("threshold".to_string())],
            affects: vec![AffectEquation {
                lhs: "output".to_string(),
                rhs: Expr::Variable("action_value".to_string()),
            }],
            affect_neg: None,
            root_find: None,
            reinitialize: None,
            description: None,
        };

        let result = substitute_in_continuous_event(&event, &substitutions);

        // Verify conditions were substituted
        assert_eq!(result.conditions.len(), 1);
        match &result.conditions[0] {
            Expr::Number(n) => assert_eq!(*n, 5.0),
            _ => panic!("Expected number after substitution"),
        }

        // Verify affects were substituted
        assert_eq!(result.affects.len(), 1);
        assert_eq!(result.affects[0].lhs, "output");
        match &result.affects[0].rhs {
            Expr::Number(n) => assert_eq!(*n, 100.0),
            _ => panic!("Expected number after substitution"),
        }
    }

    #[test]
    fn test_substitute_in_model_with_events() {
        use crate::{ModelVariable, VariableType};

        let mut substitutions = HashMap::new();
        substitutions.insert("param".to_string(), Expr::Number(42.0));

        // Create a model with discrete and continuous events
        let model = Model {
            name: Some("TestModel".to_string()),
            variables: {
                let mut vars = IndexMap::new();
                vars.insert(
                    "state_var".to_string(),
                    ModelVariable {
                        default: Some(0.0.into()),
                        ..var(VariableType::Unknown, Some("m"))
                    },
                );
                vars
            },
            equations: vec![],
            discrete_events: Some(vec![DiscreteEvent {
                name: Some("discrete_test".to_string()),
                trigger: DiscreteEventTrigger::Condition {
                    expression: Expr::Variable("param".to_string()),
                },
                affects: Some(vec![AffectEquation {
                    lhs: "state_var".to_string(),
                    rhs: Expr::Variable("param".to_string()),
                }]),
                reinitialize: None,
                description: None,
            }]),
            continuous_events: Some(vec![ContinuousEvent {
                name: Some("continuous_test".to_string()),
                conditions: vec![Expr::Variable("param".to_string())],
                affects: vec![AffectEquation {
                    lhs: "state_var".to_string(),
                    rhs: Expr::Variable("param".to_string()),
                }],
                affect_neg: None,
                root_find: None,
                reinitialize: None,
                description: None,
            }]),
            ..Default::default()
        };

        let result = substitute_in_model(&model, &substitutions);

        // Verify discrete events were substituted
        let discrete_events = result.discrete_events.unwrap();
        assert_eq!(discrete_events.len(), 1);
        match &discrete_events[0].trigger {
            DiscreteEventTrigger::Condition { expression } => match expression {
                Expr::Number(n) => assert_eq!(*n, 42.0),
                _ => panic!("Expected number after substitution in discrete event trigger"),
            },
            _ => panic!("Expected condition trigger"),
        }

        let discrete_affects = discrete_events[0].affects.as_ref().unwrap();
        match &discrete_affects[0].rhs {
            Expr::Number(n) => assert_eq!(*n, 42.0),
            _ => panic!("Expected number after substitution in discrete event affect"),
        }

        // Verify continuous events were substituted
        let continuous_events = result.continuous_events.unwrap();
        assert_eq!(continuous_events.len(), 1);
        match &continuous_events[0].conditions[0] {
            Expr::Number(n) => assert_eq!(*n, 42.0),
            _ => panic!("Expected number after substitution in continuous event condition"),
        }

        match &continuous_events[0].affects[0].rhs {
            Expr::Number(n) => assert_eq!(*n, 42.0),
            _ => panic!("Expected number after substitution in continuous event affect"),
        }
    }
}
