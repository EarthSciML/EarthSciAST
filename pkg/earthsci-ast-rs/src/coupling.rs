//! Validation for `coupling` entries: scoped references between systems and
//! operator-application well-formedness.
//!
//! Schema validation, the public `ValidationResult` types, and the top-level
//! orchestrator live in [`crate::validate`]; structural validation
//! (equation balance, models, reactions, events) lives in
//! [`crate::structural`].

use crate::EsmFile;
use crate::structural::{MissingScopedComponent, resolve_scoped_ref};
use crate::validate::{StructuralError, StructuralErrorCode, SystemInfo};
use std::collections::{HashMap, HashSet};

pub(crate) fn validate_coupling(
    coupling: &[crate::CouplingEntry],
    system_refs: &HashMap<String, SystemInfo>,
    esm_file: &EsmFile,
    errors: &mut Vec<StructuralError>,
) {
    let independent = crate::structural::independent_variable(esm_file);
    for (idx, entry) in coupling.iter().enumerate() {
        let coupling_path = format!("/coupling/{idx}");

        match entry {
            crate::CouplingEntry::VariableMap {
                from,
                to,
                transform,
                factor,
                ..
            } => {
                // The carrying field (§7.1.2) is the `from` / `to` endpoint that
                // holds the unresolvable reference, not the whole coupling entry.
                validate_scoped_reference(
                    from,
                    "reference",
                    system_refs,
                    &format!("{coupling_path}/from"),
                    "variable_map",
                    errors,
                );
                validate_scoped_reference(
                    to,
                    "reference",
                    system_refs,
                    &format!("{coupling_path}/to"),
                    "variable_map",
                    errors,
                );
                // esm-spec §4.7.6: an `identity` variable_map asserts the two
                // ends are the SAME quantity, so declared, non-empty, DIFFERING
                // units on `from` vs `to` are a modeling error. This is the same
                // check `crate::flatten::check_variable_map_units` runs at
                // flatten time (raising `FlattenError::DomainUnitMismatch`),
                // mirrored into `validate()` as a static structural finding at
                // the coupling-entry pointer. `param_to_var` / `conversion_factor`
                // / expression transforms are exempt (the conversion is declared,
                // or the mapping does not imply unit equivalence at the site), and
                // a missing/empty unit on either side is the valid unchecked case.
                if transform.as_named() == Some("identity")
                    && let (Some(source_units), Some(target_units)) = (
                        crate::flatten::lookup_variable_units(esm_file, from),
                        crate::flatten::lookup_variable_units(esm_file, to),
                    )
                    && !source_units.is_empty()
                    && !target_units.is_empty()
                    && source_units != target_units
                {
                    errors.push(StructuralError {
                        path: coupling_path.clone(),
                        code: StructuralErrorCode::DomainUnitMismatch,
                        message: format!(
                            "variable_map({from} -> {to}, identity): declared units '{source_units}' and '{target_units}' differ; an identity map requires matching units"
                        ),
                        details: serde_json::json!({
                            "coupling_type": "variable_map",
                            "from": from,
                            "to": to,
                            "source_units": source_units,
                            "target_units": target_units,
                        }),
                    });
                }

                // An expression transform spells its own arithmetic, so a
                // separate `factor` slot is a modeling error (esm-spec §10.4)
                // — rejected rather than silently ignored, mirroring the
                // schema's `allOf` guard and the Julia / Python
                // construction-time rejection.
                if factor.is_some() && transform.is_expression() {
                    errors.push(StructuralError {
                        path: coupling_path.clone(),
                        code: StructuralErrorCode::FactorWithExpressionTransform,
                        message: format!(
                            "variable_map({from} -> {to}): an expression `transform` takes no `factor` (fold the scaling into the expression)"
                        ),
                        details: serde_json::json!({
                            "coupling_type": "variable_map",
                            "from": from,
                            "to": to,
                            "factor": factor,
                        }),
                    });
                }

                // The Expression form of a `transform` does real arithmetic over
                // scoped references, and nothing checked its symbols (§4.9.5).
                if let Some(node) = transform.as_expression() {
                    let transform_path = format!("{coupling_path}/transform");
                    let transform = crate::Expr::operator(node.clone());
                    validate_coupling_expression(
                        &transform,
                        &HashSet::new(),
                        system_refs,
                        &transform_path,
                        "variable_map",
                        errors,
                    );
                    // esm-spec §10.4: a bare name the transform does not bind,
                    // other than the independent variable, is undefined; flatten
                    // refuses it with the same code.
                    for name in crate::flatten::unscoped_coupling_names(&transform, &independent) {
                        errors.push(StructuralError {
                            path: transform_path.clone(),
                            code: StructuralErrorCode::UndefinedVariable,
                            message: format!(
                                "variable_map({from} -> {to}): '{name}' in the transform is not fully scoped (`System.var`), not a loop symbol the transform binds, and not the independent variable '{independent}' (esm-spec §10.4)"
                            ),
                            details: serde_json::json!({ "variable": name }),
                        });
                    }
                }
            }
            crate::CouplingEntry::OperatorApply { operator, .. } => {
                // The format declares no runtime operators: a document's
                // `operators` block holds definitions of defined operators
                // (esm 2.4.0, esm-spec §9.6.12), which an `operator_apply`
                // coupling cannot name, so the operator is never declared.
                errors.push(StructuralError {
                    path: coupling_path,
                    code: StructuralErrorCode::UndefinedOperator,
                    message: format!(
                        "Operator '{operator}' referenced but no operators are declared"
                    ),
                    details: serde_json::json!({
                        "operator": operator,
                        "coupling_type": "operator_apply",
                        "expected_in": "operators"
                    }),
                });
            }
            crate::CouplingEntry::Couple {
                systems, connector, ..
            } => {
                validate_pairwise_systems(
                    systems,
                    "Couple",
                    "couple",
                    &coupling_path,
                    system_refs,
                    errors,
                );

                // A connector equation's `expression` is the arithmetic the
                // coupling performs; its symbols are scoped references and
                // nothing checked them (§4.9.5). `connector` is raw JSON, so the
                // expression is parsed out here.
                for (eq_idx, eq) in connector
                    .get("equations")
                    .and_then(|e| e.as_array())
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    let Some(raw) = eq.get("expression") else {
                        continue;
                    };
                    let Ok(expr) = serde_json::from_value::<crate::Expr>(raw.clone()) else {
                        continue;
                    };
                    let expr_path =
                        format!("{coupling_path}/connector/equations/{eq_idx}/expression");
                    validate_coupling_expression(
                        &expr,
                        &HashSet::new(),
                        system_refs,
                        &expr_path,
                        "couple",
                        errors,
                    );
                    // esm-spec §10.3: the §10.4 transform rule — a bare name the
                    // expression does not bind, other than the independent
                    // variable, is undefined; flatten refuses it with the same
                    // code.
                    for name in crate::flatten::unscoped_coupling_names(&expr, &independent) {
                        errors.push(StructuralError {
                            path: expr_path.clone(),
                            code: StructuralErrorCode::UndefinedVariable,
                            message: format!(
                                "couple({}): '{name}' in the connector expression is not fully scoped (`System.var`), not a loop symbol the expression binds, and not the independent variable '{independent}' (esm-spec §10.3)",
                                systems.join(", ")
                            ),
                            details: serde_json::json!({ "variable": name }),
                        });
                    }
                }
            }
            crate::CouplingEntry::OperatorCompose {
                systems, translate, ..
            } => {
                validate_pairwise_systems(
                    systems,
                    "OperatorCompose",
                    "operator_compose",
                    &coupling_path,
                    system_refs,
                    errors,
                );
                for reference in
                    unresolved_translate_endpoints(systems, translate.as_ref(), system_refs)
                {
                    errors.push(StructuralError {
                        path: coupling_path.clone(),
                        code: StructuralErrorCode::UnresolvedScopedRef,
                        message: format!(
                            "operator_compose({}): translate endpoint '{reference}' names no \
                             variable (esm-spec §10.2)",
                            systems.join(" + ")
                        ),
                        details: serde_json::json!({
                            "reference": reference,
                            "coupling_type": "operator_compose",
                            "location": "translate",
                        }),
                    });
                }
            }
            // Exhaustive on purpose: a future CouplingEntry variant must
            // decide its validation story here rather than silently skipping.
            crate::CouplingEntry::Callback { .. } => {
                // Callback couplings reference platform handlers; nothing to
                // validate against the document's system tables.
            }
            crate::CouplingEntry::Event { .. } => {
                // Cross-system event affects are validated by the JSON-level
                // event checks in `parse` (mirroring Python).
            }
            crate::CouplingEntry::CouplingImport { .. } => {
                // A `coupling_import` is resolved and its bindings checked at
                // flatten (esm-spec §10.10.3 / §10.11), where the library `ref`
                // is loaded and every role→component bind is verified; the
                // structural validator has no library document to check against.
            }
        }
    }
}

/// The `unresolved_scoped_ref` findings of every `variable_map` entry's `from`
/// endpoint, at `/coupling/<i>/from`: the part of [`validate_coupling`] a load
/// refuses on ([`crate::structural::load_reference_errors`]).
pub(crate) fn variable_map_from_errors(
    coupling: &[crate::CouplingEntry],
    system_refs: &HashMap<String, SystemInfo>,
    errors: &mut Vec<StructuralError>,
) {
    for (idx, entry) in coupling.iter().enumerate() {
        if let crate::CouplingEntry::VariableMap { from, .. } = entry {
            validate_scoped_reference(
                from,
                "reference",
                system_refs,
                &format!("/coupling/{idx}/from"),
                "variable_map",
                errors,
            );
        }
    }
}

/// The qualified `translate` endpoints of an `operator_compose` entry over
/// `systems` that name no variable (esm-spec §10.2, "Every endpoint names a
/// variable"), in document order, keys before their values.
///
/// Each key and value is qualified as the matcher qualifies it
/// ([`crate::flatten::qualify_translate_endpoint`]: a dotless key against
/// `systems[0]`, a dotless value against `systems[1]`, a dotted one as
/// written) and must then resolve through the shared scoped-reference
/// resolver to a variable, species or parameter at any subsystem depth. The
/// one exemption is a value spelled as the `_var` placeholder, `_var` or
/// `B._var`. An endpoint that names an unknown depending on `_var`, or an
/// instance of one, is reported too: neither is matched (§6.4). An entry
/// without two systems is the arity error's alone.
pub(crate) fn unresolved_translate_endpoints(
    systems: &[String],
    translate: Option<&serde_json::Value>,
    system_refs: &HashMap<String, SystemInfo>,
) -> Vec<String> {
    use crate::flatten::{VAR_PLACEHOLDER, qualify_translate_endpoint};
    let (Some(a), Some(b), Some(map)) = (
        systems.first(),
        systems.get(1),
        translate.and_then(|t| t.as_object()),
    ) else {
        return Vec::new();
    };
    let names = |q: &str| q.contains('.') && resolve_scoped_ref(q, system_refs).is_ok();
    let dependent = |q: &str| {
        q.rsplit_once('.').is_some_and(|(system, name)| {
            system_refs
                .get(system)
                .is_some_and(|s| s.placeholder_dependent.contains(name))
        })
    };
    let placeholder = format!("{b}.{VAR_PLACEHOLDER}");
    let mut unresolved = Vec::new();
    for (key, value) in map {
        let key = qualify_translate_endpoint(key, a);
        if !names(&key) || dependent(&key) {
            unresolved.push(key);
        }
        let value = match value {
            serde_json::Value::String(v) => v.as_str(),
            serde_json::Value::Object(spec) => match spec.get("var").and_then(|v| v.as_str()) {
                Some(v) => v,
                None => continue,
            },
            _ => continue,
        };
        if value == VAR_PLACEHOLDER || value == placeholder {
            continue;
        }
        let value = qualify_translate_endpoint(value, b);
        if !names(&value) || dependent(&value) {
            unresolved.push(value);
        }
    }
    unresolved
}

/// The component a `bind` points a role at for `reference`, and the role(s) that
/// point there. A bind value may be a dotted subsystem path (`Parent.Child`,
/// esm-spec §10.10.1), so the LONGEST bound component that prefixes the
/// reference wins; a reference no bind covers falls back to its own head segment.
fn bound_component_for<'a>(
    roles_by_component: &'a mut HashMap<&str, (Vec<&str>, Option<String>)>,
    reference: &'a str,
) -> (&'a str, &'a str) {
    let mut component = reference;
    while !component.is_empty() {
        if roles_by_component.contains_key(component) {
            break;
        }
        let Some((parent, _)) = component.rsplit_once('.') else {
            break;
        };
        component = parent;
    }
    let role = roles_by_component
        .get_mut(component)
        .map_or("", |(roles, label)| {
            label.get_or_insert_with(|| {
                let mut roles = std::mem::take(roles);
                roles.sort_unstable();
                roles.join(", ")
            })
        });
    (component, role)
}

/// Validate the edges each `coupling_import` expands to (esm-spec §10.10.3).
///
/// [`validate_coupling`] walks the SOURCE `coupling` array, where an import is
/// still `{ type, ref, bind }` and its edges do not exist, so a mis-bind — a
/// structurally complete `bind` that points a role at a component lacking a
/// variable the library references — used to pass `validate` and surface only
/// at flatten. Here each import is expanded on its own (against the base the
/// loader recorded for it) and its edges go through the same scoped-reference
/// checks as a hand-authored edge. A finding is re-pointed at the import entry
/// and names the library, the role, the bound component and the missing
/// variable. An import that cannot be expanded at all (a missing library, an
/// unbound role, ...) is left to flatten, which owns those §10.11 diagnostics.
pub(crate) fn validate_imported_coupling(
    esm_file: &EsmFile,
    system_refs: &HashMap<String, SystemInfo>,
    errors: &mut Vec<StructuralError>,
) {
    let Some(coupling) = esm_file.coupling.as_ref() else {
        return;
    };
    // Expanding reads the library from disk; without the base the loader
    // recorded on the document, the ref would resolve against the working
    // directory, so a document with no known location is left to flatten.
    if esm_file.coupling_import_base.is_none() {
        return;
    }
    for (idx, entry) in coupling.iter().enumerate() {
        let crate::CouplingEntry::CouplingImport {
            reference, bind, ..
        } = entry
        else {
            continue;
        };
        let mut single = esm_file.clone();
        single.coupling = Some(vec![entry.clone()]);
        let Ok(Some(edges)) = crate::coupling_imports::expand_coupling_imports(
            &single,
            &crate::coupling_imports::CouplingImportOptions::default(),
        ) else {
            continue;
        };
        let mut found = Vec::new();
        validate_coupling(&edges, system_refs, esm_file, &mut found);
        if found.is_empty() {
            continue;
        }
        let mut roles_by_component: HashMap<&str, (Vec<&str>, Option<String>)> = HashMap::new();
        for (role, component) in bind.iter().flatten() {
            roles_by_component
                .entry(component)
                .or_default()
                .0
                .push(role);
        }
        for mut e in found {
            if !matches!(e.code, StructuralErrorCode::UnresolvedScopedRef) {
                continue;
            }
            let scoped = e
                .details
                .get("reference")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let (component, role) = bound_component_for(&mut roles_by_component, &scoped);
            e.message = format!(
                "coupling_import '{reference}' binds role '{role}' to '{component}', which does \
                 not provide '{scoped}' referenced by the library: {}",
                e.message
            );
            if let Some(obj) = e.details.as_object_mut() {
                obj.insert("coupling_import".to_string(), serde_json::json!(reference));
                obj.insert("role".to_string(), serde_json::json!(role));
                obj.insert("bound_component".to_string(), serde_json::json!(component));
            }
            e.path = format!("/coupling/{idx}");
            errors.push(e);
        }
    }
}

/// Validate a `couple` / `operator_compose` entry: the first two systems must
/// exist, and exactly 2 systems are required. `label` is the human-readable
/// coupling name in the arity error; `coupling_type` is the snake-case tag
/// echoed into the error details.
fn validate_pairwise_systems(
    systems: &[String],
    label: &str,
    coupling_type: &str,
    coupling_path: &str,
    system_refs: &HashMap<String, SystemInfo>,
    errors: &mut Vec<StructuralError>,
) {
    // The carrying field (§7.1.2) is the entry's `systems` array, not the whole
    // coupling entry.
    let systems_path = format!("{coupling_path}/systems");
    if systems.len() >= 2 {
        for system in systems.iter().take(2) {
            if system_refs.get(system).is_none_or(|s| s.instance_scope) {
                errors.push(StructuralError {
                    path: systems_path.clone(),
                    code: StructuralErrorCode::UndefinedSystem,
                    message: format!("Coupling entry references nonexistent system '{system}'"),
                    details: serde_json::json!({
                        "system": system,
                        "coupling_type": coupling_type,
                        "expected_in": "models, reaction_systems, data_sources, operators"
                    }),
                });
            }
        }
    } else {
        errors.push(StructuralError {
            path: systems_path,
            code: StructuralErrorCode::UndefinedSystem,
            message: format!("{label} coupling requires exactly 2 systems"),
            details: serde_json::json!({
                "coupling_type": coupling_type,
                "systems_count": systems.len(),
                "expected_count": 2
            }),
        });
    }
}

/// Reference-check every symbol in a coupling Expression (esm-spec §4.9.5).
///
/// Coupling expressions live in the FLATTENED coupled system's scope, so their
/// variable references are fully qualified §4.6 scoped references — an
/// unresolvable one is an `unresolved_scoped_ref`. Descends via
/// `for_each_child`, so a reference buried in a sidecar (an aggregate body, a
/// filter predicate) is reached too, and credits the index symbols a node BINDS.
///
/// Nothing walked these fields at all: a `variable_map` `transform` and a
/// connector equation's `expression` are the two places a coupling does real
/// arithmetic, and a typo in either silently produced a wrong coupled system.
fn validate_coupling_expression(
    expr: &crate::Expr,
    bound: &std::collections::HashSet<String>,
    system_refs: &HashMap<String, SystemInfo>,
    path: &str,
    coupling_type: &str,
    errors: &mut Vec<StructuralError>,
) {
    match expr {
        crate::Expr::Variable(name) => {
            // A bound index symbol is a loop position, not a reference.
            if bound.contains(name) {
                return;
            }
            // Only a SCOPED reference is resolvable here; a bare name in a
            // coupling expression names nothing in the flattened scope, and
            // `validate_scoped_reference` returns early on it rather than
            // inventing a diagnostic the corpus does not pin.
            validate_scoped_reference(name, "variable", system_refs, path, coupling_type, errors);
        }
        crate::Expr::Operator(node) => {
            let mut scope = bound.clone();
            if let Some(idx) = &node.output_idx {
                scope.extend(idx.iter().cloned());
            }
            if let Some(ranges) = &node.ranges {
                scope.extend(ranges.keys().cloned());
            }
            node.for_each_child(&mut |child| {
                validate_coupling_expression(
                    child,
                    &scope,
                    system_refs,
                    path,
                    coupling_type,
                    errors,
                );
            });
        }
        crate::Expr::Number(_) | crate::Expr::Integer(_) => {}
    }
}

/// `key` is the `details` key that carries the name (CONFORMANCE_SPEC §7.1.3 row
/// i): `variable` for a name in an expression, `reference` for an endpoint.
fn validate_scoped_reference(
    reference: &str,
    key: &str,
    system_refs: &HashMap<String, SystemInfo>,
    coupling_path: &str,
    coupling_type: &str,
    errors: &mut Vec<StructuralError>,
) {
    // Resolve the scoped reference (arbitrary depth, §4.9.2) against the shared
    // resolver. On failure it reports which half is missing — the system prefix
    // or the final component — which is exactly this site's `missing_component`.
    if let Err(missing) = resolve_scoped_ref(reference, system_refs) {
        let missing_component = match missing {
            MissingScopedComponent::System(s) => s,
            MissingScopedComponent::Component(c) => c,
        };
        errors.push(StructuralError {
            path: coupling_path.to_string(),
            code: StructuralErrorCode::UnresolvedScopedRef,
            message: format!("Scoped reference '{reference}' cannot be resolved"),
            details: serde_json::json!({
                key: reference,
                "coupling_type": coupling_type,
                "missing_component": missing_component
            }),
        });
    }
}
