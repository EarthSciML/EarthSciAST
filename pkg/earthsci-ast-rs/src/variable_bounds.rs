//! Variable bounds, `lb` and `ub` on a model variable (esm-spec §6.3.2): the
//! load-time version gate and the four `validate` rules.
//!
//! A bound is a number, a reference to another variable, or (Q-151) any
//! expression. What it means to a solver is the consumer's decision; this
//! module only checks that a bound is well-formed. Flattening rewrites every
//! reference a bound carries with the renaming it applies to equations
//! ([`crate::flatten`], esm-libraries-spec §4.7.5).

use crate::EsmFile;
use crate::inline_test_checks::pointer_token;
use crate::structural::{
    ObservedScope, document_observeds, for_each_model_node, implicitly_declared_symbols,
    referenced_names, resolve_observed_ref, resolve_scoped_ref, scoped_reading,
};
use crate::types::{HasSubsystems, VariableBound};
use crate::validate::{StructuralError, StructuralErrorCode, SystemInfo};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// The JSON pointer of the first `lb` or `ub` on a model variable in `doc`,
/// in document order: models, each model's variables before its subsystems,
/// subsystems depth-first, and within one variable whichever of the two keys
/// is written first.
///
/// Reads the document as authored, so it must run before subsystem refs are
/// inlined: a mounted file is held to its own declared version (esm-spec §4.7),
/// and its bounds are judged when that file is loaded.
pub(crate) fn first_bound_pointer(doc: &Value) -> Option<String> {
    first_bound_pointer_where(doc, |_| true)
}

/// [`first_bound_pointer`] restricted to bounds in the expression form, a
/// JSON object, which arrives at esm 2.7.0 (esm-spec §6.3.2 "Version gate");
/// a number or a single name needs only 2.1.0.
pub(crate) fn first_expression_bound_pointer(doc: &Value) -> Option<String> {
    first_bound_pointer_where(doc, Value::is_object)
}

/// The pointer of the first `lb` / `ub`, in [`first_bound_pointer`]'s order,
/// whose value satisfies `wanted`.
fn first_bound_pointer_where(doc: &Value, wanted: fn(&Value) -> bool) -> Option<String> {
    fn in_component(
        component: &Value,
        pointer: &str,
        wanted: fn(&Value) -> bool,
    ) -> Option<String> {
        if let Some(vars) = component.get("variables").and_then(Value::as_object) {
            for (name, var) in vars {
                let Some(fields) = var.as_object() else {
                    continue;
                };
                if let Some(key) = fields
                    .iter()
                    .find(|(k, v)| (*k == "lb" || *k == "ub") && wanted(v))
                    .map(|(k, _)| k)
                {
                    return Some(format!("{pointer}/variables/{}/{key}", pointer_token(name)));
                }
            }
        }
        let subs = component.get("subsystems").and_then(Value::as_object)?;
        subs.iter().find_map(|(name, sub)| {
            in_component(
                sub,
                &format!("{pointer}/subsystems/{}", pointer_token(name)),
                wanted,
            )
        })
    }
    let models = doc.get("models").and_then(Value::as_object)?;
    models.iter().find_map(|(name, model)| {
        in_component(model, &format!("/models/{}", pointer_token(name)), wanted)
    })
}

/// A bounded variable's declared shape, for comparison: `None` is scalar
/// (`shape` omitted, `null` or empty).
fn declared_shape(shape: Option<&Vec<String>>) -> Option<&[String]> {
    shape.filter(|s| !s.is_empty()).map(Vec::as_slice)
}

fn shape_label(shape: Option<&[String]>) -> String {
    match shape {
        None => "(scalar)".to_string(),
        Some(s) => format!("[{}]", s.join(", ")),
    }
}

/// The declared shape of the parameter `member` of the reaction system at the
/// full scoped path `system`: a top-level reaction system or one nested as a
/// subsystem of another, at any depth. `None` for a species, an unshaped
/// parameter, or a path through a `{"ref"}` mount not yet inlined.
fn reaction_parameter_shape(file: &EsmFile, system: &str, member: &str) -> Option<Vec<String>> {
    let mut segments = system.split('.');
    let head = segments.next()?;
    let rest: Vec<&str> = segments.collect();
    file.reaction_systems
        .as_ref()?
        .get(head)?
        .inline_subsystem_at(&rest)?
        .parameters
        .get(member)?
        .shape
        .clone()
}

/// What a bound reference resolved to.
enum Target {
    /// A variable of a model node, by full scoped name, with its declared
    /// shape.
    Variable {
        full: String,
        shape: Option<Vec<String>>,
    },
    /// A reaction-system species or parameter, at any nesting depth. Species
    /// are scalar; `shape` is the parameter's declared shape, `None` where it
    /// is scalar.
    ReactionSystemMember { shape: Option<Vec<String>> },
}

/// The model-node data the bound checks read, keyed by full scoped name.
struct Node {
    pointer: String,
    /// The keys of the node's own `subsystems` map (esm-spec §4.6).
    heads: HashSet<String>,
    shapes: HashMap<String, Option<Vec<String>>>,
    bounds: Vec<(String, Option<Vec<String>>, BoundPair)>,
}

type BoundPair = (Option<VariableBound>, Option<VariableBound>);

/// Report every malformed variable bound in the document's models and their
/// subsystems at every depth (esm-spec §6.3.2 "Validity", rules 1–4).
///
/// A reference, and every free reference of an expression bound, is read in
/// the scope of the node that declares the bounded variable by its first
/// segment (esm-spec §4.6 "References inside a component", Q-150), through
/// [`resolve_observed_ref`], the resolver the `circular_dependency` check
/// uses. A dotted reference no model node declares may still name a
/// reaction-system species or parameter, read the same way and resolved
/// against `system_refs` by [`resolve_scoped_ref`]. The independent variable,
/// the index-set coordinates and the other implicitly declared symbols of
/// esm-spec §4.9.1 resolve in an expression bound as in an equation. The circularity walk
/// follows observed definitions only ([`document_observeds`]), so it stops at
/// a state, a parameter, an algebraic unknown and a species.
pub(crate) fn validate_variable_bounds(
    esm_file: &EsmFile,
    system_refs: &HashMap<String, SystemInfo>,
    resolution_only: bool,
    errors: &mut Vec<StructuralError>,
) {
    let Some(models) = &esm_file.models else {
        return;
    };
    let mut scopes: Vec<ObservedScope> = Vec::new();
    let mut nodes: Vec<(String, Node)> = Vec::new();
    let mut any_bound = false;
    for_each_model_node(models, &mut |path, pointer, model| {
        let variables = &model.variables;
        let bounds: Vec<_> = variables
            .iter()
            .filter(|(_, v)| v.lb.is_some() || v.ub.is_some())
            .map(|(name, v)| (name.clone(), v.shape.clone(), (v.lb.clone(), v.ub.clone())))
            .collect();
        any_bound |= !bounds.is_empty();
        if !resolution_only {
            scopes.push(ObservedScope::in_file(esm_file, path.to_string(), model));
        }
        nodes.push((
            path.to_string(),
            Node {
                pointer: pointer.to_string(),
                heads: model
                    .subsystems
                    .iter()
                    .flatten()
                    .map(|(k, _)| k.clone())
                    .collect(),
                shapes: variables
                    .iter()
                    .map(|(name, v)| (name.clone(), v.shape.clone()))
                    .collect(),
                bounds,
            },
        ));
    });
    if !any_bound {
        return;
    }
    let by_path: HashMap<&str, &ObservedScope> =
        scopes.iter().map(|s| (s.path.as_str(), s)).collect();
    let node_by_path: HashMap<&str, &Node> = nodes.iter().map(|(p, n)| (p.as_str(), n)).collect();
    let observed = (!resolution_only).then(|| document_observeds(&scopes, &by_path));
    let ctx = Ctx {
        esm_file,
        system_refs,
        by_path: &by_path,
        nodes: &node_by_path,
        observed: observed.as_ref(),
    };
    let implicit = implicitly_declared_symbols(esm_file);

    for (path, node) in &nodes {
        let mut registry = None;
        for (name, shape, (lb, ub)) in &node.bounds {
            let var_pointer = format!("{}/variables/{name}", node.pointer);
            for (which, bound) in [("lb", lb), ("ub", ub)] {
                let references: Vec<String> = match bound {
                    Some(VariableBound::Reference(reference)) => vec![reference.clone()],
                    Some(VariableBound::Expression(expr)) => {
                        let operators = if let Some(scope) = ctx.by_path.get(path.as_str()) {
                            &scope.operators
                        } else {
                            registry.get_or_insert_with(|| {
                                let top = path.split('.').next().unwrap_or(path);
                                esm_file.component_operators(&format!("models.{top}"))
                            })
                        };
                        let mut names: Vec<String> = referenced_names(expr, operators)
                            .into_iter()
                            .filter(|n| !implicit.contains(n))
                            .collect();
                        names.sort();
                        names
                    }
                    Some(VariableBound::Number(_)) | None => Vec::new(),
                };
                for reference in &references {
                    ctx.check_reference(
                        path,
                        name,
                        shape.as_ref(),
                        which,
                        reference,
                        &format!("{var_pointer}/{which}"),
                        errors,
                    );
                }
            }
            if !resolution_only
                && let (Some(VariableBound::Number(l)), Some(VariableBound::Number(u))) = (lb, ub)
                && let (Some(lo), Some(hi)) = (l.as_f64(), u.as_f64())
                && lo > hi
            {
                errors.push(StructuralError {
                    path: var_pointer,
                    code: StructuralErrorCode::VariableBoundsInverted,
                    message: format!("'{name}' has lb {l} greater than ub {u}"),
                    details: serde_json::json!({ "variable": name, "lb": l, "ub": u }),
                });
            }
        }
    }
}

struct Ctx<'a> {
    esm_file: &'a EsmFile,
    system_refs: &'a HashMap<String, SystemInfo>,
    by_path: &'a HashMap<&'a str, &'a ObservedScope>,
    nodes: &'a HashMap<&'a str, &'a Node>,
    observed: Option<&'a HashSet<String>>,
}

impl Ctx<'_> {
    /// Rules 1–3 for one reference of a bound of the variable `name` declared
    /// in the model node `from`: the bound itself in the reference form, one
    /// free reference of it in the expression form.
    #[allow(clippy::too_many_arguments)]
    fn check_reference(
        &self,
        from: &str,
        name: &str,
        shape: Option<&Vec<String>>,
        which: &str,
        reference: &str,
        pointer: &str,
        errors: &mut Vec<StructuralError>,
    ) {
        // Rule 1: the reference resolves.
        let Some(target) = self.resolve(from, reference) else {
            errors.push(StructuralError {
                path: pointer.to_string(),
                code: StructuralErrorCode::UndefinedVariable,
                message: format!(
                    "Variable \"{reference}\" referenced as the {which} of '{name}' but not \
                     declared"
                ),
                details: serde_json::json!({ "variable": reference, "bound": which }),
            });
            return;
        };
        let Some(observed) = self.observed else {
            return;
        };
        let details = serde_json::json!({
            "variable": name,
            "bound": which,
            "reference": reference,
        });

        // Rule 2: the referenced shape is scalar or the bounded variable's.
        let target_shape = match &target {
            Target::Variable { shape, .. } | Target::ReactionSystemMember { shape } => {
                declared_shape(shape.as_ref())
            }
        };
        let own_shape = declared_shape(shape);
        if target_shape.is_some() && target_shape != own_shape {
            errors.push(StructuralError {
                path: pointer.to_string(),
                code: StructuralErrorCode::VariableBoundShapeMismatch,
                message: format!(
                    "The {which} of '{name}' references '{reference}', shaped {}; a bound must \
                     be scalar or the bounded variable's shape {}",
                    shape_label(target_shape),
                    shape_label(own_shape)
                ),
                details: details.clone(),
            });
        }

        // Rule 3: the reference is not the variable itself, nor an observed
        // whose definition reaches it.
        let Target::Variable { full, .. } = &target else {
            return;
        };
        let bounded = format!("{from}.{name}");
        if *full == bounded {
            errors.push(StructuralError {
                path: pointer.to_string(),
                code: StructuralErrorCode::VariableBoundCircular,
                message: format!("The {which} of '{name}' refers to '{reference}' itself"),
                details,
            });
            return;
        }
        if let Some(chain) = self.observed_chain_to(observed, full, &bounded) {
            let local = |n: &String| {
                n.strip_prefix(from)
                    .and_then(|r| r.strip_prefix('.'))
                    .unwrap_or(n)
                    .to_string()
            };
            let rendered: Vec<String> = chain.iter().map(local).collect();
            errors.push(StructuralError {
                path: pointer.to_string(),
                code: StructuralErrorCode::VariableBoundCircular,
                message: format!(
                    "The {which} of '{name}' refers to '{reference}', whose definition depends \
                     on '{name}' ({})",
                    rendered.join(" -> ")
                ),
                details,
            });
        }
    }

    /// Resolve `reference`, read in the model node `from`, as a free variable
    /// reference in that node's expressions resolves (esm-spec §4.6).
    fn resolve(&self, from: &str, reference: &str) -> Option<Target> {
        let full = scoped_reading(self.nodes.get(from).map(|n| &n.heads), from, reference);
        let (system, member) = full.rsplit_once('.')?;
        if let Some(shape) = self.nodes.get(system).and_then(|n| n.shapes.get(member)) {
            return Some(Target::Variable {
                shape: shape.clone(),
                full,
            });
        }
        if !reference.contains('.') {
            return None;
        }
        resolve_scoped_ref(&full, self.system_refs).ok()?;
        let shape = self
            .observed
            .and_then(|_| reaction_parameter_shape(self.esm_file, system, member));
        Some(Target::ReactionSystemMember { shape })
    }

    /// The chain of full scoped names from the observed `start` to `goal`
    /// through observed definitions (`start`, …, `goal`), or `None` when no
    /// observed definition reached from `start` reads `goal`. Depth-first with
    /// each definition's references in lexicographic order, so the chain
    /// reported is deterministic; iterative, as the chain depth is bounded
    /// only by the document.
    fn observed_chain_to(
        &self,
        observed: &HashSet<String>,
        start: &str,
        goal: &str,
    ) -> Option<Vec<String>> {
        if !observed.contains(start) {
            return None;
        }
        let successors = |node: &str| -> Vec<String> {
            let Some((scope_path, local)) = node.rsplit_once('.') else {
                return Vec::new();
            };
            let Some(scope) = self.by_path.get(scope_path) else {
                return Vec::new();
            };
            let Some(rhs) = scope.class.observed_definitions.get(local) else {
                return Vec::new();
            };
            let mut names: Vec<String> = referenced_names(rhs, &scope.operators)
                .into_iter()
                .collect();
            names.sort();
            names
                .iter()
                .filter_map(|r| resolve_observed_ref(self.by_path, scope_path, r))
                .collect()
        };
        let mut visited: HashSet<String> = HashSet::from([start.to_string()]);
        let mut chain: Vec<String> = vec![start.to_string()];
        let mut cursors: Vec<std::vec::IntoIter<String>> = vec![successors(start).into_iter()];
        while let Some(cursor) = cursors.last_mut() {
            let Some(next) = cursor.next() else {
                cursors.pop();
                chain.pop();
                continue;
            };
            if next == goal {
                chain.push(next);
                return Some(chain);
            }
            if observed.contains(&next) && visited.insert(next.clone()) {
                cursors.push(successors(&next).into_iter());
                chain.push(next);
            }
        }
        None
    }
}
