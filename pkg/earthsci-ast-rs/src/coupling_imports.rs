//! Coupling-library files and `coupling_import` role binding (esm-spec
//! §10.9–§10.11; RFC docs/content/rfcs/coupling-libraries-role-binding.md).
//!
//! A *coupling-library file* is a document whose payload is a top-level
//! `coupling_roles` map plus a role-scoped `coupling` array. An assembly reuses
//! it with a `{ type: "coupling_import", ref, bind }` coupling entry: at flatten
//! the import expands into concrete `variable_map` / `couple` /
//! `operator_compose` / `event` edges by substituting the bound actual component
//! for every role-named top-level segment (the §10.10.2 occurrence surface).
//!
//! Expansion runs *inside* flatten (esm-spec §10.10.3), after subsystem mounting
//! (which happens at load) and before the coupling-rule step, so every `bind`
//! target resolves against fully-mounted components. The `coupling_import` source
//! entry is preserved for round-trip; only the flattened system carries the
//! expanded edges.
//!
//! This is a faithful port of the TypeScript reference `coupling-imports.ts`.
//! Diagnostics are raised as [`crate::diagnostic::DiagnosticError`] with the
//! stable §10.11 codes so they are machine-checkable across bindings.

use crate::diagnostic::{DiagnosticError, codes, err};
use crate::types::{CouplingEntry, EsmFile, ExpressionNode, HasSubsystems};
use serde_json::Value;
use std::collections::HashSet;

/// Payload keys a coupling-library file MUST NOT declare (esm-spec §10.9).
const LIBRARY_FORBIDDEN_KEYS: [&str; 7] = [
    "models",
    "reaction_systems",
    "data_sources",
    "domain",
    "index_sets",
    "metaparameters",
    "operators",
];

/// Coupling-entry types a library edge MAY carry (esm-spec §10.9).
const ROLE_BEARING_TYPES: [&str; 4] = ["variable_map", "couple", "operator_compose", "event"];

/// A synchronous `ref` -> parsed-document resolver (mirrors the §9.7 template
/// resolver). Given `(ref, base_path)` returns the parsed library document or a
/// `coupling_import_unresolved` diagnostic.
pub type LoadRefFn<'a> = dyn Fn(&str, &str) -> Result<Value, DiagnosticError> + 'a;

/// Options controlling how `coupling_import` refs are resolved at flatten.
pub struct CouplingImportOptions<'a> {
    /// Directory the import `ref`s resolve against. Defaults to `"."`.
    pub base_path: String,
    /// Resolve a `ref` string to a parsed coupling-library document. Defaults to
    /// a synchronous filesystem reader. Tests may supply an in-memory resolver.
    pub load_ref: Option<Box<LoadRefFn<'a>>>,
}

impl Default for CouplingImportOptions<'_> {
    fn default() -> Self {
        Self {
            base_path: ".".to_string(),
            load_ref: None,
        }
    }
}

fn is_object(v: &Value) -> bool {
    v.is_object()
}

/// True when `raw` has the coupling-library-file FORM (top-level
/// `coupling_roles`, esm-spec §10.9). Presence of that key is the sole positive
/// identifier of the file kind; payload purity is checked separately.
pub fn is_coupling_library_doc(raw: &Value) -> bool {
    raw.as_object().is_some_and(is_coupling_library_obj)
}

/// [`is_coupling_library_doc`] for a document that has already been destructured
/// into its top-level map, so callers holding one need not clone it into a
/// [`Value`] to ask.
pub fn is_coupling_library_obj(obj: &serde_json::Map<String, Value>) -> bool {
    obj.contains_key("coupling_roles")
}

/// True when `file` carries at least one `coupling_import` entry in its
/// `coupling` array.
pub fn has_coupling_import(file: &EsmFile) -> bool {
    file.coupling.as_ref().is_some_and(|c| {
        c.iter()
            .any(|e| matches!(e, CouplingEntry::CouplingImport { .. }))
    })
}

// ---------------------------------------------------------------------------
// Reference rewriting — the §10.10.2 occurrence surface
// ---------------------------------------------------------------------------

fn head_segment(r: &str) -> &str {
    match r.find('.') {
        Some(i) => &r[..i],
        None => r,
    }
}

/// Replace the top-level segment of a scoped reference with its bound actual.
/// `"Fuel.w_0"` under `{ Fuel: "FuelModelLookup" }` -> `"FuelModelLookup.w_0"`;
/// a dotted bind value (`{ Fuel: "Parent.Child" }`) -> `"Parent.Child.w_0"`.
/// A segment not in `bind` is returned unchanged (bare `"t"`, literals).
fn rewrite_scoped_ref(r: &str, bind: &std::collections::HashMap<String, String>) -> String {
    match r.find('.') {
        Some(i) => {
            let head = &r[..i];
            let tail = &r[i..];
            match bind.get(head) {
                Some(actual) => format!("{actual}{tail}"),
                None => r.to_string(),
            }
        }
        None => match bind.get(r) {
            Some(actual) => actual.clone(),
            None => r.to_string(),
        },
    }
}

/// Rewrite/visit every scoped reference inside an Expression tree.
fn rewrite_expr(expr: &mut Value, f: &dyn Fn(&str) -> String) {
    match expr {
        // Numeric literals / bools / null: copied unchanged.
        Value::String(s) => {
            *s = f(s);
        }
        Value::Object(node) => {
            ExpressionNode::for_each_raw_child_mut(node, &mut |child| rewrite_expr(child, f));
        }
        _ => {}
    }
}

/// Visit every reference of a coupling entry at the esm-spec §10.10.2 sites,
/// rewriting each in place (callers pass a clone).
///
/// `struct_fn` gets the sites whose WHOLE string always names a component: the
/// `systems[]` elements and the `from` / `to` endpoints. `expr_fn` gets every
/// string that is a role site only when SCOPED (dotted): each Expression
/// operand, each `translate` key and value, and each event affect's `lhs`. There
/// a bare string (`"t"`, a bare translate endpoint resolved against its own
/// system per §10.2, the `_var` placeholder) is not a role occurrence, so a
/// role-aware `expr_fn` must leave it alone; see [`collect_role_segments`] and
/// the expansion in `expand_one`.
pub(crate) fn rewrite_entry_in_place(
    entry: &mut Value,
    struct_fn: &dyn Fn(&str) -> String,
    expr_fn: &dyn Fn(&str) -> String,
) {
    let ty = entry
        .get("type")
        .and_then(|t| t.as_str())
        .map(str::to_string);
    match ty.as_deref() {
        Some("variable_map") => {
            rewrite_string_field(entry, "from", struct_fn);
            rewrite_string_field(entry, "to", struct_fn);
            if let Some(t) = entry.get_mut("transform")
                && t.is_object()
            {
                rewrite_expr(t, expr_fn);
            }
        }
        Some("couple") => {
            rewrite_string_array(entry, "systems", struct_fn);
            if let Some(conn) = entry.get_mut("connector")
                && let Some(Value::Array(eqs)) = conn.get_mut("equations")
            {
                for eq in eqs.iter_mut() {
                    if !eq.is_object() {
                        continue;
                    }
                    rewrite_string_field(eq, "from", struct_fn);
                    rewrite_string_field(eq, "to", struct_fn);
                    if let Some(e) = eq.get_mut("expression") {
                        rewrite_expr(e, expr_fn);
                    }
                }
            }
        }
        Some("operator_compose") => {
            rewrite_string_array(entry, "systems", struct_fn);
            let translate = entry.get("translate").cloned();
            if let Some(Value::Object(tr)) = translate {
                let mut next = serde_json::Map::new();
                for (k, v) in tr {
                    let nk = expr_fn(&k);
                    let nv = match v {
                        Value::String(s) => Value::String(expr_fn(&s)),
                        Value::Object(mut o) => {
                            if let Some(Value::String(var)) = o.get_mut("var") {
                                *var = expr_fn(var);
                            }
                            Value::Object(o)
                        }
                        other => other,
                    };
                    next.insert(nk, nv);
                }
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert("translate".to_string(), Value::Object(next));
                }
            }
        }
        Some("event") => {
            if let Some(Value::Array(conds)) = entry.get_mut("conditions") {
                for c in conds.iter_mut() {
                    rewrite_expr(c, expr_fn);
                }
            }
            for key in ["affects", "affect_neg"] {
                if let Some(Value::Array(affects)) = entry.get_mut(key) {
                    for a in affects.iter_mut() {
                        if !a.is_object() {
                            continue;
                        }
                        rewrite_string_field(a, "lhs", expr_fn);
                        if let Some(rhs) = a.get_mut("rhs") {
                            rewrite_expr(rhs, expr_fn);
                        }
                    }
                }
            }
            if let Some(trigger) = entry.get_mut("trigger")
                && trigger.get("type").and_then(|t| t.as_str()) == Some("condition")
                && let Some(e) = trigger.get_mut("expression")
            {
                rewrite_expr(e, expr_fn);
            }
            // esm 1.0.0: an event carries neither a `functional_affect` handler
            // descriptor nor a `discrete_parameters` list — both moved onto the
            // parameter they write (esm-spec §5.4, §5.5), and the schema's
            // `CouplingEvent` def rejects either key outright. Matches the
            // Julia oracle's note at the same point in
            // `pkg/EarthSciAST.jl/src/coupling_imports.jl`.
        }
        _ => {}
    }
}

/// Rewrite a single string field of `obj` in place, if present and a string.
fn rewrite_string_field(obj: &mut Value, key: &str, f: &dyn Fn(&str) -> String) {
    if let Some(Value::String(s)) = obj.get_mut(key) {
        *s = f(s);
    }
}

/// Rewrite every string element of `obj[key]` (an array) in place.
fn rewrite_string_array(obj: &mut Value, key: &str, f: &dyn Fn(&str) -> String) {
    if let Some(Value::Array(arr)) = obj.get_mut(key) {
        for el in arr.iter_mut() {
            if let Value::String(s) = el {
                *s = f(s);
            }
        }
    }
}

/// Collect the top-level role segments a library edge references. The
/// whole-name sites (`systems[]`, `from` / `to`) always name a role; every other
/// site names one only when it is a scoped reference (contains a dot), so a bare
/// Expression operand like `"t"`, a bare `translate` endpoint or a `_var`
/// affect `lhs` is not a use of a role (esm-spec §10.10.2).
pub(crate) fn collect_role_segments(edge: &Value) -> HashSet<String> {
    use std::cell::RefCell;
    let seen: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    let mut clone = edge.clone();
    let struct_fn = |r: &str| -> String {
        seen.borrow_mut().insert(head_segment(r).to_string());
        r.to_string()
    };
    let expr_fn = |r: &str| -> String {
        if r.contains('.') {
            seen.borrow_mut().insert(head_segment(r).to_string());
        }
        r.to_string()
    };
    rewrite_entry_in_place(&mut clone, &struct_fn, &expr_fn);
    seen.into_inner()
}

// ---------------------------------------------------------------------------
// Ref loading (synchronous, mirrors the §9.7 template resolver)
// ---------------------------------------------------------------------------

fn default_load_ref(ref_str: &str, base_path: &str) -> Result<Value, DiagnosticError> {
    use crate::ref_reader::RefError;
    // esm-spec §10.10: a `coupling_import` ref "resolves by the §4.7 reference
    // formats (relative path, absolute path, URL, `${VAR}`), with the same
    // per-binding capability rules as a template import" — so it is read
    // through the same reader.
    let expanded = crate::ref_reader::expand(ref_str);
    let ref_str: &str = &expanded;
    let read_error = |e: RefError| match e {
        RefError::Bundled(why) => err(
            codes::COUPLING_IMPORT_UNRESOLVED,
            format!("coupling_import ref '{ref_str}' does not resolve: {why}"),
        ),
        RefError::Remote => err(
            codes::COUPLING_IMPORT_UNRESOLVED,
            format!(
                "remote coupling_import ref '{ref_str}' cannot be loaded synchronously; \
                 download the file and import it by local path"
            ),
        ),
        RefError::Missing { path, err: e } | RefError::Read { path, err: e } => err(
            codes::COUPLING_IMPORT_UNRESOLVED,
            format!(
                "coupling-library file not found or unreadable: {} (from ref \
                 '{ref_str}'): {e}",
                path.display()
            ),
        ),
        RefError::Parse { path, err: e } => err(
            codes::COUPLING_IMPORT_UNRESOLVED,
            format!(
                "coupling-library ref '{}' did not parse: {e}",
                path.display()
            ),
        ),
    };
    let located =
        crate::ref_reader::locate(ref_str, std::path::Path::new(base_path)).map_err(read_error)?;
    // A coupling library is a document too — same wire-boundary treatment as
    // the root (docs/content/rfcs/faq-node-rename.md §5.2).
    crate::ref_reader::open(&located, crate::version_gates::DocKind::CouplingLibrary).map_err(|e| {
        if let Some(kept) = e.kept_refusal(&located) {
            return kept;
        }
        match e {
            crate::ref_reader::OpenError::Ref(e) => read_error(e),
            crate::ref_reader::OpenError::Wire(e) => err(
                codes::COUPLING_IMPORT_UNRESOLVED,
                format!("{}: {e}", located.identity.display()),
            ),
            crate::ref_reader::OpenError::Gate(e) => e,
        }
    })
}

// ---------------------------------------------------------------------------
// Library validation + expansion
// ---------------------------------------------------------------------------

pub(crate) fn unknown_coupling_role(index: usize, role: &str) -> crate::validate::StructuralError {
    use crate::validate::{StructuralError, StructuralErrorCode};

    StructuralError {
        path: format!("/coupling/{index}"),
        code: StructuralErrorCode::CouplingEdgeUnknownRole,
        message: format!(
            "edge references '{role}', which is not a declared role \
             (esm-spec §10.9: a coupling library's refs name a role in `coupling_roles`)"
        ),
        details: serde_json::json!({ "role": role, "expected_in": "coupling_roles" }),
    }
}

/// Check the required payload before inspecting any role references (§10.9).
pub(crate) fn empty_coupling_library_payload(
    role_count: usize,
    edge_count: usize,
    ref_str: &str,
) -> Option<crate::validate::StructuralError> {
    use crate::validate::{StructuralError, StructuralErrorCode};

    let (path, message) = if role_count == 0 {
        (
            "/coupling_roles",
            format!(
                "coupling-library '{ref_str}' declares no roles (esm-spec §10.9: `coupling_roles` \
                 is required, non-empty)"
            ),
        )
    } else if edge_count == 0 {
        (
            "/coupling",
            format!(
                "coupling-library '{ref_str}' has an empty `coupling` array (esm-spec §10.9: \
                 required, non-empty)"
            ),
        )
    } else {
        return None;
    };
    Some(StructuralError {
        path: path.to_string(),
        code: StructuralErrorCode::CouplingLibraryIllegalPayload,
        message,
        details: serde_json::Value::Null,
    })
}

/// The role references and declarations of a standalone library (esm-spec §10.9).
pub(crate) fn coupling_library_role_errors(
    file: &EsmFile,
) -> Vec<crate::validate::StructuralError> {
    use crate::validate::{StructuralError, StructuralErrorCode};

    let Some(roles) = &file.coupling_roles else {
        return Vec::new();
    };
    let edges = file.coupling.as_deref().unwrap_or_default();
    if let Some(error) = empty_coupling_library_payload(roles.len(), edges.len(), "<root>") {
        return vec![error];
    }
    let mut errors = Vec::new();
    let mut used = HashSet::new();
    for (i, entry) in edges.iter().enumerate() {
        let Ok(edge) = serde_json::to_value(entry) else {
            continue;
        };
        let mut segments: Vec<_> = collect_role_segments(&edge).into_iter().collect();
        segments.sort_unstable();
        for role in segments {
            if !roles.contains_key(&role) {
                errors.push(unknown_coupling_role(i, &role));
            }
            used.insert(role);
        }
    }
    if !errors.is_empty() {
        return errors;
    }
    let mut unused: Vec<_> = roles.keys().filter(|role| !used.contains(*role)).collect();
    unused.sort_unstable();
    unused
        .into_iter()
        .map(|role| StructuralError {
            path: format!(
                "/coupling_roles/{}",
                crate::inline_test_checks::pointer_token(role)
            ),
            code: StructuralErrorCode::CouplingRoleUnused,
            message: format!(
                "role '{role}' is declared but referenced by no edge (esm-spec §10.9)"
            ),
            details: serde_json::json!({ "role": role }),
        })
        .collect()
}

/// Enforce top-level payload purity both at load and at a coupling_import.
pub(crate) fn reject_impure_coupling_library(
    lib: &Value,
    ref_str: &str,
) -> Result<(), DiagnosticError> {
    let Some(doc) = lib.as_object().filter(|doc| is_coupling_library_obj(doc)) else {
        return Ok(());
    };
    for k in LIBRARY_FORBIDDEN_KEYS {
        if doc.contains_key(k) {
            return Err(err(
                codes::COUPLING_LIBRARY_ILLEGAL_PAYLOAD,
                format!(
                    "coupling-library '{ref_str}' declares `{k}` — a coupling library is nothing \
                     but roles + wiring (esm-spec §10.9)"
                ),
            ));
        }
    }
    Ok(())
}

/// Validate a resolved coupling-library document and expand one
/// `coupling_import` entry into its concrete edges, bound to `bind`. Raises the
/// esm-spec §10.11 diagnostics.
fn expand_one(
    lib: &Value,
    ref_str: &str,
    bind: &std::collections::HashMap<String, String>,
    file: &EsmFile,
) -> Result<Vec<CouplingEntry>, DiagnosticError> {
    if !is_coupling_library_doc(lib) {
        return Err(err(
            codes::COUPLING_IMPORT_NOT_LIBRARY,
            format!(
                "coupling_import ref '{ref_str}' lacks top-level `coupling_roles` — not a \
                 coupling-library file (esm-spec §10.9)"
            ),
        ));
    }
    let doc = lib.as_object().unwrap();

    reject_impure_coupling_library(lib, ref_str)?;

    let roles: Vec<String> = doc
        .get("coupling_roles")
        .and_then(|v| v.as_object())
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    let edges = doc
        .get("coupling")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    if let Some(error) = empty_coupling_library_payload(roles.len(), edges.len(), ref_str) {
        return Err(err(error.code.as_str(), error.message));
    }

    // Edge-type + role-scope checks over the declared roles.
    let role_set: HashSet<&str> = roles.iter().map(String::as_str).collect();
    let mut used_roles: HashSet<String> = HashSet::new();
    for edge in edges {
        if !is_object(edge) {
            continue;
        }
        let ty = edge.get("type").and_then(|t| t.as_str());
        if ty == Some("coupling_import") {
            return Err(err(
                codes::COUPLING_LIBRARY_NESTED_IMPORT,
                format!(
                    "coupling-library '{ref_str}' contains a nested coupling_import (v1 forbids \
                     layering, esm-spec §10.9)"
                ),
            ));
        }
        if ty == Some("callback") || edge.get("operator_imports").is_some() {
            return Err(err(
                codes::COUPLING_LIBRARY_ILLEGAL_PAYLOAD,
                format!(
                    "coupling-library '{ref_str}' edge of type '{}' is not role-substitutable (no \
                     callback entries or edge-level operator_imports, esm-spec §10.9)",
                    ty.unwrap_or("<none>")
                ),
            ));
        }
        if !ty.is_some_and(|t| ROLE_BEARING_TYPES.contains(&t)) {
            return Err(err(
                codes::COUPLING_LIBRARY_ILLEGAL_PAYLOAD,
                format!(
                    "coupling-library '{ref_str}' contains an unsupported edge type '{}' \
                     (esm-spec §10.9)",
                    ty.unwrap_or("<none>")
                ),
            ));
        }
        for seg in collect_role_segments(edge) {
            if !role_set.contains(seg.as_str()) {
                return Err(err(
                    codes::COUPLING_EDGE_UNKNOWN_ROLE,
                    format!(
                        "coupling-library '{ref_str}': edge references '{seg}', which is not a \
                         declared role (esm-spec §10.9)"
                    ),
                ));
            }
            used_roles.insert(seg);
        }
    }
    for role in &roles {
        if !used_roles.contains(role) {
            return Err(err(
                codes::COUPLING_ROLE_UNUSED,
                format!(
                    "coupling-library '{ref_str}': role '{role}' is declared but referenced by no \
                     edge (esm-spec §10.9)"
                ),
            ));
        }
    }

    // Binding — total and checked (esm-spec §10.10.1).
    for key in bind.keys() {
        if !role_set.contains(key.as_str()) {
            return Err(err(
                codes::COUPLING_IMPORT_UNKNOWN_ROLE,
                format!(
                    "coupling_import ref '{ref_str}': bind key '{key}' is not a declared role \
                     (esm-spec §10.10.1)"
                ),
            ));
        }
    }
    for role in &roles {
        match bind.get(role) {
            None => {
                return Err(err(
                    codes::COUPLING_IMPORT_ROLE_UNBOUND,
                    format!(
                        "coupling_import ref '{ref_str}': role '{role}' has no bind entry \
                         (binding is total, esm-spec §10.10.1)"
                    ),
                ));
            }
            Some(actual) => {
                if !resolves_to_component(file, actual) {
                    return Err(err(
                        codes::COUPLING_IMPORT_BIND_NOT_A_COMPONENT,
                        format!(
                            "coupling_import ref '{ref_str}': bind '{role}' -> '{actual}' does not \
                             resolve to a component (esm-spec §10.10.1)"
                        ),
                    ));
                }
            }
        }
    }

    // Expand: substitute bound actuals for role names, one simultaneous rewrite.
    // At a scoped-only site a bare string is not a role occurrence, so it is
    // left as written even when it is spelled like a role (esm-spec §10.10.2);
    // this is the same rule `collect_role_segments` checked above.
    let rw = |r: &str| -> String { rewrite_scoped_ref(r, bind) };
    let rw_scoped = |r: &str| -> String {
        if r.contains('.') {
            rewrite_scoped_ref(r, bind)
        } else {
            r.to_string()
        }
    };
    let mut expanded: Vec<CouplingEntry> = Vec::with_capacity(edges.len());
    for edge in edges {
        let mut clone = edge.clone();
        rewrite_entry_in_place(&mut clone, &rw, &rw_scoped);
        check_transform_definitions(&clone, file)?;
        let entry: CouplingEntry = serde_json::from_value(clone).map_err(|e| {
            err(
                codes::COUPLING_IMPORT_UNRESOLVED,
                format!(
                    "coupling-library '{ref_str}': expanded edge is not a valid coupling entry: {e}"
                ),
            )
        })?;
        expanded.push(entry);
    }
    Ok(expanded)
}

/// Check that every definition the transform of the bound library edge `edge`
/// references is one of the component of `file` that owns its `to` (esm-spec
/// §10.4).
fn check_transform_definitions(edge: &Value, file: &EsmFile) -> Result<(), DiagnosticError> {
    let coupling =
        serde_json::Map::from_iter([("coupling".to_string(), Value::Array(vec![edge.clone()]))]);
    for (_, owner, to, transform) in
        crate::lower_expression_templates::variable_map_transforms(&coupling)
    {
        let section = match &file.models {
            Some(models) if models.contains_key(owner) => "models",
            _ => "reaction_systems",
        };
        let definitions = file
            .component_templates
            .as_ref()
            .and_then(|blocks| blocks.get(&format!("{section}.{owner}")));
        crate::lower_expression_templates::check_definition_references(
            transform,
            definitions,
            &names_declared_beside(file, owner, to),
            &format!("{owner} coupling transform"),
        )?;
    }
    Ok(())
}

/// The names declared by the subsystem of the component `owner` of `file`, or the
/// component itself, that owns the scoped reference `to`.
fn names_declared_beside(file: &EsmFile, owner: &str, to: &str) -> HashSet<String> {
    let subsystem = crate::lower_expression_templates::written_subsystem(to);
    let path: Vec<&str> = subsystem.split('.').filter(|s| !s.is_empty()).collect();
    if let Some(model) = file.models.as_ref().and_then(|m| m.get(owner)) {
        let model = model.inline_subsystem_at(&path);
        return model.map_or_else(HashSet::new, |m| m.variables.keys().cloned().collect());
    }
    let system = file.reaction_systems.as_ref().and_then(|m| m.get(owner));
    let system = system.and_then(|s| s.inline_subsystem_at(&path));
    system.map_or_else(HashSet::new, |s| {
        s.species
            .keys()
            .chain(s.parameters.keys())
            .cloned()
            .collect()
    })
}

/// Resolve a `bind` value as a component path (esm-spec §10.10.1) — a system or
/// loader node, walking `models`/`reaction_systems`/`data_sources` then nested
/// `subsystems`, never terminating on a variable.
fn resolves_to_component(file: &EsmFile, value: &str) -> bool {
    let segs: Vec<&str> = value.split('.').collect();
    let top = segs[0];
    let top_node: Option<Value> = file
        .models
        .as_ref()
        .and_then(|m| m.get(top))
        .and_then(|v| serde_json::to_value(v).ok())
        .or_else(|| {
            file.reaction_systems
                .as_ref()
                .and_then(|m| m.get(top))
                .and_then(|v| serde_json::to_value(v).ok())
        })
        .or_else(|| {
            file.data_sources
                .as_ref()
                .and_then(|m| m.get(top))
                .and_then(|v| serde_json::to_value(v).ok())
        });
    let mut node = match top_node {
        Some(n) if n.is_object() => n,
        _ => return false,
    };
    for seg in &segs[1..] {
        let child = node
            .get("subsystems")
            .filter(|s| s.is_object())
            .and_then(|subs| subs.get(*seg))
            .filter(|c| c.is_object())
            .cloned();
        match child {
            Some(c) => node = c,
            None => return false,
        }
    }
    true
}

/// Expand every `coupling_import` entry in `file.coupling` into concrete edges,
/// splicing them in the position of the import entry (esm-spec §10.10.3).
/// Returns the effective coupling array, or `None` if the file has no `coupling`
/// block. Non-import entries pass through untouched; a file with no
/// `coupling_import` entries returns a clone of `file.coupling` verbatim.
pub fn expand_coupling_imports(
    file: &EsmFile,
    options: &CouplingImportOptions,
) -> Result<Option<Vec<CouplingEntry>>, DiagnosticError> {
    let Some(coupling) = file.coupling.as_ref() else {
        return Ok(None);
    };
    if !has_coupling_import(file) {
        return Ok(Some(coupling.clone()));
    }
    // A document loaded from a known location resolves its relative imports
    // against that location (esm-spec §10.10 -> §4.7); the option is the base
    // for a document that carries none (built in memory, or loaded from a
    // string with no base).
    let base = file
        .coupling_import_base
        .as_deref()
        .unwrap_or(&options.base_path);
    let mut out: Vec<CouplingEntry> = Vec::new();
    for entry in coupling {
        let CouplingEntry::CouplingImport {
            reference, bind, ..
        } = entry
        else {
            out.push(entry.clone());
            continue;
        };
        let bind = bind.clone().unwrap_or_default();
        let lib = match &options.load_ref {
            Some(f) => f(reference, base)?,
            None => default_load_ref(reference, base)?,
        };
        for expanded_edge in expand_one(&lib, reference, &bind, file)? {
            out.push(expanded_edge);
        }
    }
    Ok(Some(out))
}
