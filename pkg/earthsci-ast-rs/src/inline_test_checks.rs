//! Static checks on every inline test (esm-spec §6.6), decidable from the
//! document alone and so owed by every binding, executing or not:
//!
//! - an assertion `variable` that is a bare name (element suffix removed) the
//!   asserting component does not declare is `undefined_variable` (§6.6.3); a
//!   dotted target names a declaration elsewhere and is resolved by the runtime;
//! - an `initial_conditions` / `parameter_overrides` key that matches no declared
//!   name under the §6.6.2 rules is `unknown_override_key`; skipped when the
//!   document still holds an unresolved `{ref}` mount a key could name into;
//! - an assertion whose form does not match the declared rank of its target is
//!   `assertion_rank_mismatch` (§6.6.5);
//! - an override value that is inline array data not filling its target's
//!   declared shape is `inline_array_shape_mismatch` (§6.6.2), and an
//!   assertion's `coords` that do not name exactly one cell of its target is
//!   `assertion_coords_invalid` (§6.6.5 convention 1), each decided where the
//!   axes it depends on are sized at load ([`LoadTimeExtents`]).

use std::collections::{HashMap, HashSet};

use crate::structural::{LoadTimeExtents, independent_variable, message_name};
use crate::types::HasSubsystems;
use crate::validate::{StructuralError, StructuralErrorCode};
use crate::{EsmFile, Expr, Model, ModelTest};

/// Whether `name` occurs FREE in `expr`: as a variable reference not bound by
/// an enclosing `faq` / `makearray` loop symbol (`output_idx`,
/// a `ranges` key) or an `integral`'s integration variable. A node that binds
/// `name` shadows it for its whole subtree.
pub(crate) fn mentions_free(expr: &Expr, name: &str) -> bool {
    match expr {
        Expr::Variable(v) => v == name,
        Expr::Operator(node) => {
            let binds = node
                .output_idx
                .as_ref()
                .is_some_and(|ix| ix.iter().any(|s| s == name))
                || node.ranges.as_ref().is_some_and(|r| r.contains_key(name))
                || node.int_var.as_deref() == Some(name);
            !binds && node.any_child(&mut |c| mentions_free(c, name))
        }
        Expr::Number(_) | Expr::Integer(_) => false,
    }
}

/// The refusal for a §6.6.5 analytic `reference` that mentions `t`.
///
/// esm-spec §6.6.5 says what a reference may read: the asserted field's
/// DIMENSION NAMES, free, plus the model's PARAMETERS. The independent variable
/// is neither. It is not rejected by the evaluator either, because a reference
/// is evaluated by the BUILD-TIME cellwise evaluator, whose time slot is
/// `0.0` — so a reference of `t` used to answer with the expression at the
/// start of the span and report a plausible wrong number, in all three
/// executing bindings at once. Refusing names the mistake instead.
///
/// The text is BYTE-IDENTICAL in Julia (`_REFERENCE_MENTIONS_TIME`) and Python
/// (`REFERENCE_MENTIONS_TIME`); the three bindings must reject the same
/// document with the same sentence.
pub(crate) const REFERENCE_MENTIONS_TIME: &str = "inline `reference` mentions `t`, which esm-spec §6.6.5 does not admit: a reference's free variables are the field's dimension names, and its other names are the model's parameters. A reference is evaluated at build time, where the independent variable has no value, so `t` would silently read 0 rather than the asserted time.";

/// How the component at `owner` declares `variable`: `None` when it declares
/// no such variable (or `owner` names no component), `Some(None)` when it
/// declares it WITHOUT a `shape`, and `Some(Some(shape))` with the declared
/// shape (`[]` for a declared scalar). A reaction-system species has no
/// `shape` member, so it is always declared without one; a reaction-system
/// parameter carries its own.
pub(crate) fn declared_shape(
    file: &EsmFile,
    owner: &str,
    variable: &str,
) -> Option<Option<Vec<String>>> {
    match component_at(file, owner)? {
        ComponentAt::Model(m) => m.variables.get(variable).map(|v| v.shape.clone()),
        ComponentAt::ReactionSystem(r) => {
            if r.species.contains_key(variable) {
                Some(None)
            } else {
                r.parameters.get(variable).map(|p| p.shape.clone())
            }
        }
    }
}

/// A component a dotted component path names (esm-spec §4.6).
pub(crate) enum ComponentAt<'a> {
    Model(&'a Model),
    ReactionSystem(&'a crate::types::ReactionSystem),
}

/// The component a dotted component PATH names, or `None` (esm-spec §4.6): the
/// first segment is a top-level `models` / `reaction_systems` key and each later
/// one a key of its parent's `subsystems`. An unresolved `{"ref": …}` ends the
/// walk. Identical to the Julia and Python `_component_at`.
pub(crate) fn component_at<'a>(file: &'a EsmFile, path: &str) -> Option<ComponentAt<'a>> {
    let (head, rest) = path
        .split_once('.')
        .map_or((path, None), |(h, r)| (h, Some(r)));
    let rest: Vec<&str> = rest.map(|r| r.split('.').collect()).unwrap_or_default();
    match file.models.as_ref().and_then(|ms| ms.get(head)) {
        Some(m) => Some(ComponentAt::Model(m.inline_subsystem_at(&rest)?)),
        None => Some(ComponentAt::ReactionSystem(
            file.reaction_systems
                .as_ref()?
                .get(head)?
                .inline_subsystem_at(&rest)?,
        )),
    }
}

/// `u[1]` -> `("u", true)`; a name without an element suffix is unchanged.
fn strip_element_suffix(name: &str) -> (&str, bool) {
    if let Some(inner) = name.strip_suffix(']')
        && let Some(open) = inner.rfind('[')
        && !inner[open + 1..].contains(']')
    {
        return (&name[..open], true);
    }
    (name, false)
}

/// Escape one JSON Pointer reference token (RFC 6901).
pub(crate) fn pointer_token(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// The document's declared names qualified as a flatten qualifies them
/// (`<component>.<name>`, `<component>.<subsystem>.<name>` at any depth), the
/// component and subsystem names §6.6.2 rule 2 validates a key's leading
/// segments against, and whether every mount is resolved.
struct DeclaredNames {
    names: HashSet<String>,
    namespaces: HashSet<String>,
    complete: bool,
}

impl DeclaredNames {
    fn collect(esm_file: &EsmFile) -> Self {
        let mut out = DeclaredNames {
            names: HashSet::new(),
            namespaces: HashSet::new(),
            complete: true,
        };
        for (name, model) in esm_file.models.iter().flatten() {
            out.namespaces.insert(name.clone());
            out.names
                .extend(model.variables.keys().map(|v| format!("{name}.{v}")));
            out.add_subsystems(name, model);
        }
        for (name, rs) in esm_file.reaction_systems.iter().flatten() {
            out.namespaces.insert(name.clone());
            out.names
                .extend(rs.species.keys().map(|s| format!("{name}.{s}")));
            out.names
                .extend(rs.parameters.keys().map(|p| format!("{name}.{p}")));
            out.add_subsystems(name, rs);
        }
        out
    }

    /// Every subsystem below `component` (at dotted path `prefix`), at any
    /// depth: its key is a namespace and its members are names. An unresolved
    /// `{ref}` leaves the set incomplete.
    fn add_subsystems<C: crate::structural::MemberUnits>(&mut self, prefix: &str, component: &C) {
        for (sub_name, sub) in component.subsystems().into_iter().flatten() {
            let Some(sub) = sub.as_inline() else {
                self.complete = false;
                continue;
            };
            let path = format!("{prefix}.{sub_name}");
            self.namespaces.insert(sub_name.clone());
            self.names.extend(
                sub.member_units()
                    .into_iter()
                    .map(|(n, _)| format!("{path}.{n}")),
            );
            self.add_subsystems(&path, sub);
        }
    }

    /// Whether `key` reaches a declared name under §6.6.2 rules 1-3: an exact
    /// hit; a dotted suffix of the key that is a name, every dropped leading
    /// segment naming a component or subsystem; or the key a dotted suffix of
    /// some name. Ambiguity is a runtime diagnostic, so one match suffices.
    // The same precedence as the override resolver, with the test owner's
    // relative spelling expanded before globally unique suffix lookup.
    fn unique_target(&self, owner: &str, key: &str) -> Option<&str> {
        for exact in [format!("{owner}.{key}"), key.to_owned()] {
            if let Some(name) = self.names.get(&exact) {
                return Some(name);
            }
        }
        for (dot, _) in key.match_indices('.') {
            if key[..dot]
                .split('.')
                .all(|part| self.namespaces.contains(part))
                && let Some(name) = self.names.get(&key[dot + 1..])
            {
                return Some(name);
            }
        }
        let tail = format!(".{key}");
        let mut candidates = self.names.iter().filter(|name| name.ends_with(&tail));
        let first = candidates.next()?;
        candidates.next().is_none().then_some(first.as_str())
    }

    fn matches(&self, key: &str) -> bool {
        if self.names.contains(key) {
            return true;
        }
        let parts: Vec<&str> = key.split('.').collect();
        for i in 1..parts.len() {
            if self.names.contains(&parts[i..].join("."))
                && parts[..i].iter().all(|p| self.namespaces.contains(*p))
            {
                return true;
            }
        }
        let tail = format!(".{key}");
        self.names.iter().any(|n| n.ends_with(&tail))
    }
}

/// Run the static inline-test checks over every top-level component, in sorted
/// order so the findings do not depend on map iteration.
pub(crate) fn validate_inline_tests(esm_file: &EsmFile, errors: &mut Vec<StructuralError>) {
    let declared = DeclaredNames::collect(esm_file);
    if let Some(models) = &esm_file.models {
        let mut names: Vec<&String> = models.keys().collect();
        names.sort();
        for name in names {
            let model = &models[name];
            let shapes: HashMap<&str, &[String]> = model
                .variables
                .iter()
                .map(|(v, decl)| (v.as_str(), decl.shape.as_deref().unwrap_or(&[])))
                .collect();
            let tests = model.tests.as_deref().unwrap_or(&[]);
            check_tests(
                tests,
                &format!("/models/{name}"),
                esm_file,
                name,
                &shapes,
                &declared,
                errors,
            );
        }
    }
    if let Some(systems) = &esm_file.reaction_systems {
        let mut names: Vec<&String> = systems.keys().collect();
        names.sort();
        for name in names {
            let rs = &systems[name];
            let mut shapes: HashMap<&str, &[String]> =
                rs.species.keys().map(|s| (s.as_str(), &[][..])).collect();
            for (p, decl) in &rs.parameters {
                shapes.insert(p.as_str(), decl.shape.as_deref().unwrap_or(&[]));
            }
            let tests = rs.tests.as_deref().unwrap_or(&[]);
            check_tests(
                tests,
                &format!("/reaction_systems/{name}"),
                esm_file,
                name,
                &shapes,
                &declared,
                errors,
            );
        }
    }
}

fn check_tests(
    tests: &[ModelTest],
    component_path: &str,
    file: &EsmFile,
    owner: &str,
    shapes: &HashMap<&str, &[String]>,
    declared: &DeclaredNames,
    errors: &mut Vec<StructuralError>,
) {
    let independent = independent_variable(file);
    let extents = LoadTimeExtents::of(file);
    for (ti, test) in tests.iter().enumerate() {
        let base = format!("{component_path}/tests/{ti}");
        if declared.complete {
            for (field, label, keys) in [
                (
                    "initial_conditions",
                    "Initial condition",
                    &test.initial_conditions,
                ),
                ("parameter_overrides", "Override", &test.parameter_overrides),
            ] {
                let mut entries: Vec<_> = keys.iter().flatten().collect();
                entries.sort_unstable_by_key(|(key, _)| *key);
                for (key, value) in entries {
                    let (bare_key, _) = strip_element_suffix(key);
                    let path = format!("{base}/{field}/{}", pointer_token(key));
                    if !declared.matches(bare_key) {
                        errors.push(StructuralError {
                            path,
                            code: StructuralErrorCode::UnknownOverrideKey,
                            message: format!(
                                "Override key \"{key}\" in {field} matches no declared name"
                            ),
                            details: serde_json::json!({ "key": key, "field": field }),
                        });
                    } else if value.is_array()
                        && let Some(target) = declared.unique_target(owner, bare_key)
                        && (key != bare_key
                            || key == target
                            || !keys.as_ref().is_some_and(|map| map.contains_key(target)))
                        && let Some((component, variable)) = target.rsplit_once('.')
                        && let Some(shape) = declared_shape(file, component, variable)
                    {
                        let shape = shape.unwrap_or_default();
                        if shape.is_empty() {
                            errors.push(StructuralError {
                                path,
                                code: StructuralErrorCode::ArrayOverrideWithoutShape,
                                message: format!("Inline array override \"{key}\" in {field} requires a non-empty shape"),
                                details: serde_json::json!({ "key": key, "field": field }),
                            });
                        } else if key == bare_key
                            && let Some(finding) = extents.shape_mismatch(
                                value,
                                variable,
                                &shape,
                                path,
                                &format!("{label} '{key}' for variable '{target}'"),
                                "§6.6.2",
                            )
                        {
                            errors.push(finding);
                        }
                    }
                }
            }
        }
        for (ai, assertion) in test.assertions.iter().enumerate() {
            if assertion.expression.is_some() {
                continue;
            }
            let (bare, is_element) = strip_element_suffix(&assertion.variable);
            let pointer = format!("{base}/assertions/{ai}");
            if let Some(crate::types::AssertionReference::Expression(reference)) =
                &assertion.reference
                && mentions_free(reference, &independent)
            {
                let shape = if let Some((head, local)) = bare.rsplit_once('.') {
                    declared_shape(file, &format!("{owner}.{head}"), local)
                        .or_else(|| declared_shape(file, head, local))
                        .map(Option::unwrap_or_default)
                } else {
                    shapes.get(bare).map(|s| s.to_vec())
                };
                if shape.is_some_and(|axes| !axes.contains(&independent)) {
                    errors.push(StructuralError {
                        path: format!("{pointer}/reference"),
                        code: StructuralErrorCode::ReferenceMentionsTime,
                        message: REFERENCE_MENTIONS_TIME
                            .replace("`t`", &format!("`{independent}`")),
                        details: serde_json::json!({ "variable": independent }),
                    });
                }
            }
            if bare.contains('.') {
                continue;
            }
            let named = message_name(file, owner, bare);
            let Some(shape) = shapes.get(bare) else {
                errors.push(StructuralError {
                    path: format!("{pointer}/variable"),
                    code: StructuralErrorCode::UndefinedVariable,
                    message: format!(
                        "Variable \"{named}\" referenced in assertion variable but not declared"
                    ),
                    details: serde_json::json!({ "variable": bare }),
                });
                continue;
            };
            if is_element {
                continue;
            }
            let selects = assertion.coords.is_some() || assertion.reduce.is_some();
            if !shape.is_empty() && !selects {
                errors.push(StructuralError {
                    path: pointer,
                    code: StructuralErrorCode::AssertionRankMismatch,
                    message: format!(
                        "Assertion on shaped variable \"{named}\" selects no scalar (give coords, reduce, or an element name)"
                    ),
                    details: serde_json::json!({ "variable": bare, "shape": shape }),
                });
            } else if shape.is_empty() && selects {
                errors.push(StructuralError {
                    path: pointer,
                    code: StructuralErrorCode::AssertionRankMismatch,
                    message: format!(
                        "Assertion on scalar variable \"{named}\" carries coords or reduce"
                    ),
                    details: serde_json::json!({ "variable": bare, "shape": [] }),
                });
            } else if let Some(coords) = &assertion.coords
                && let Some((axis, fault)) = coords_fault(coords, shape, &extents)
            {
                errors.push(StructuralError {
                    path: pointer,
                    code: StructuralErrorCode::AssertionCoordsInvalid,
                    message: format!("Assertion on \"{named}\": {fault} (esm-spec §6.6.5)"),
                    details: serde_json::json!({ "variable": bare, "shape": shape, "axis": axis }),
                });
            }
        }
    }
}

/// The first way `coords` fails to name exactly one cell of a field over
/// `shape` (esm-spec §6.6.5 convention 1), as `(axis, reason)`: a key that is
/// not an index set of `shape` (always decided), a position whose resolved
/// index `ceil(c - 1/2)` lies outside `1..size`, or an unpinned axis of
/// extent > 1 (each decided only for an axis with a load-time extent). The
/// inline-test runner refuses the same three at build, under the same code.
fn coords_fault(
    coords: &HashMap<String, f64>,
    shape: &[String],
    extents: &LoadTimeExtents<'_>,
) -> Option<(String, String)> {
    let mut keys: Vec<&String> = coords.keys().collect();
    keys.sort();
    if let Some(key) = keys.into_iter().find(|k| !shape.contains(*k)) {
        return Some((
            key.clone(),
            format!(
                "coords key '{key}' is not an index set of its shape [{}]",
                shape.join(", ")
            ),
        ));
    }
    shape.iter().find_map(|axis| {
        let size = extents.extent(axis)?;
        let fault = match coords.get(axis) {
            Some(&c) => {
                let idx = (c - 0.5).ceil() as i64;
                (idx < 1 || idx as usize > size).then(|| {
                    format!("coords {axis} = {c} resolves to index {idx}, outside 1..{size}")
                })
            }
            None => {
                (size > 1).then(|| format!("coords leave axis '{axis}' (extent {size}) unpinned"))
            }
        }?;
        Some((axis.clone(), fault))
    })
}

#[cfg(test)]
mod tests {
    use super::strip_element_suffix;

    #[test]
    fn element_suffix_is_stripped_only_at_the_end() {
        assert_eq!(strip_element_suffix("u[1]"), ("u", true));
        assert_eq!(strip_element_suffix("u[2,3]"), ("u", true));
        assert_eq!(strip_element_suffix("u[1][2]"), ("u[1]", true));
        assert_eq!(strip_element_suffix("u"), ("u", false));
        assert_eq!(strip_element_suffix("u[1]x"), ("u[1]x", false));
    }
}
