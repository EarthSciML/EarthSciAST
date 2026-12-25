use super::*;

// ===========================================================================
// `expand` — the public full-expansion function (esm-spec §9.6.4 rule 2)
// ===========================================================================

/// Fully expand every surviving `apply_expression_template` reference in a
/// document `value` loaded by [`lower_expression_templates`] (Option B),
/// producing the Option-A image: every reference replaced by its expansion
/// (pure substitution to the acyclic fixpoint, §9.6.4 rule 2) and every
/// per-component `expression_templates` block stripped. Deterministic — the DAG
/// is acyclic and substitution confluent, so `expand(load_string(f))` is structurally
/// equal to the pre-0.9.0 expanded form. Mutates `value` in place. Mirrors the
/// Julia reference `expand_document` / `Expand`.
/// What [`expand`] does to a document with no template machinery (no
/// non-empty `expression_templates` block, no `apply_expression_template` op
/// anywhere): there is nothing to expand, so it only drops each component's
/// `expression_templates` key.
pub(crate) fn strip_component_template_blocks(value: &mut Value) {
    let Some(root) = value.as_object_mut() else {
        return;
    };
    for compkind in ["models", "reaction_systems"] {
        let Some(Value::Object(comps)) = root.get_mut(compkind) else {
            continue;
        };
        for (_, comp_value) in comps.iter_mut() {
            if let Value::Object(comp) = comp_value {
                comp.remove("operators");
            }
        }
    }
}

/// Capture every component's `expression_templates` registry BEFORE
/// [`expand`] strips the blocks from the document, each as emit materializes
/// it ([`materialize_component_block`], esm-spec §9.6.4 rule 5): the entries
/// authored in-file (`authored`, keyed `"<compkind>.<cname>"`, read off the
/// source before template resolution) first, in authored order, then the
/// closure of the component's surviving references, sorted by UTF-8 bytes.
///
/// Keyed `"models.<name>"` / `"reaction_systems.<name>"` in document order.
/// The typed `EsmFile` deliberately never sees an `expression_templates` block
/// — the build path is Expand-at-build (RFC out-of-line-expression-templates
/// §7.7) — so this is the only place the per-component registries survive to
/// reach `crate::flatten_refs::prepare`, which needs them to
/// build the step-4 merged registry. Components whose materialized block is
/// empty are omitted; returns `None` when none remains, so a document without
/// templates costs nothing.
///
/// Also answers whether the document takes the §9.6.4 rule-8 version stamp:
/// a component holds a surviving reference or a non-empty materialized block
/// ([`stamp_rule8_floor`]), as emit decides it.
pub(crate) fn capture_component_templates_stamped(
    value: &Value,
    authored: &std::collections::HashMap<String, Vec<String>>,
) -> (Option<indexmap::IndexMap<String, Value>>, bool) {
    let mut bump = false;
    let Some(root) = value.as_object() else {
        return (None, false);
    };
    let mut out: indexmap::IndexMap<String, Value> = indexmap::IndexMap::new();
    let mut received = super::emit::received_transform_refs(root);
    for compkind in ["models", "reaction_systems"] {
        let Some(comps) = root.get(compkind).and_then(|v| v.as_object()) else {
            continue;
        };
        for (cname, comp) in comps {
            let Some(comp) = comp.as_object() else {
                continue;
            };
            let here_refs = received.remove(cname.as_str()).unwrap_or_default();
            if comp
                .get("operators")
                .is_none_or(|t| t.as_object().is_none_or(|t| t.is_empty()))
            {
                continue;
            }
            let key = format!("{compkind}.{cname}");
            let here = authored.get(&key).map(Vec::as_slice).unwrap_or(&[]);
            let (block, refs, carried) = materialize_component_block(comp, here, &here_refs);
            bump |= refs || carried || !block.is_empty();
            if !block.is_empty() {
                out.insert(key, Value::Object(block));
            }
        }
    }
    ((!out.is_empty()).then_some(out), bump)
}

/// The private JSON key on which a load marks the root of each template
/// expansion with its template's name ([`crate::types::ExpressionNode::template_origin`]).
/// Its value starts with [`template_origin_nonce`], so a key an author wrote
/// is never taken for one: the schema refuses it.
pub(crate) const TEMPLATE_ORIGIN_KEY: &str = "__esm_template_origin";

/// This process's prefix of every [`TEMPLATE_ORIGIN_KEY`] value.
fn template_origin_nonce() -> &'static str {
    static NONCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NONCE.get_or_init(|| {
        use std::hash::BuildHasher;
        // The random keys of `RandomState` are the entropy; the hashed value
        // is irrelevant. (`std::process::id` would panic on wasm32.)
        let n = std::collections::hash_map::RandomState::new().hash_one(());
        format!("{n:016x}:")
    })
}

thread_local! {
    /// Whether the load in progress marks expansions (see [`MarkTemplateOrigins`]).
    static LOAD_MARKS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether [`expand_all`] marks the expansions it makes right now.
    static MARKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// How many marks this thread has placed, so a load can tell whether a
    /// mount it resolved placed any before the schema check.
    static MARKS_PLACED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// While alive, [`expand`] marks the root of each expansion it makes in a
/// component with its template's name (esm-spec §9.6.11: the elementwise lift
/// applies only to an application, and this binding expands applications at
/// load). Held by the typed load around ref resolution and its own expansion;
/// the public expansion seams, whose output is a document, never mark.
pub(crate) struct MarkTemplateOrigins(bool);

impl MarkTemplateOrigins {
    pub(crate) fn on() -> Self {
        MarkTemplateOrigins(LOAD_MARKS.with(|f| f.replace(true)))
    }
}

impl Drop for MarkTemplateOrigins {
    fn drop(&mut self) {
        LOAD_MARKS.with(|f| f.set(self.0));
    }
}

/// How many template-origin marks (and [`FIXED_UNITS_KEY`] and [`MOUNTED_KEY`] fields) this
/// thread has placed so far.
pub(crate) fn template_origins_placed() -> u64 {
    MARKS_PLACED.with(std::cell::Cell::get)
}

/// `expansion` marked as the root of an expansion of `name`, when marking is
/// on and it is an object; otherwise unchanged.
pub(super) fn mark_template_origin(expansion: Sv, name: &str) -> Sv {
    if !MARKING.with(std::cell::Cell::get) {
        return expansion;
    }
    let SNode::Obj(fields) = &*expansion else {
        return expansion;
    };
    let mut out: Vec<(String, Sv)> = fields
        .iter()
        .filter(|(k, _)| k != TEMPLATE_ORIGIN_KEY)
        .cloned()
        .collect();
    out.push((
        TEMPLATE_ORIGIN_KEY.to_string(),
        Rc::new(SNode::Str(format!("{}{name}", template_origin_nonce()))),
    ));
    MARKS_PLACED.with(|c| c.set(c.get() + 1));
    Rc::new(SNode::Obj(out))
}

/// The private JSON key on which a materialized `partial` / `integral` rule
/// (a `match` rule a firing referenced, kept without its `match`) keeps the
/// fixed unit expression its `match` gave (esm-spec §4.2, §9.6.12 "Units"),
/// so the references the firing wrote are still held to it. Its value is
/// `[<`template_origin_nonce`>, <expression>]`, so a key an author wrote is
/// never taken for one; no writer emits it ([`strip_fixed_units`]).
pub(crate) const FIXED_UNITS_KEY: &str = "__esm_fixed_units";

/// The fixed unit expression of `partial` / `integral` a definition's `match`
/// gives (esm-spec §4.2): the pattern's operand over (`partial`) or times
/// (`integral`) its axis field. `None` for any other definition.
pub(super) fn match_fixed_units(fields: &[(String, Sv)]) -> Option<Sv> {
    let SNode::Obj(m) = &**obj_get(fields, "match")? else {
        return None;
    };
    let (axis, op) = match obj_op(m)? {
        "partial" => ("wrt", "/"),
        "integral" => ("var", "*"),
        _ => return None,
    };
    let SNode::Arr(args) = &**obj_get(m, "args")? else {
        return None;
    };
    let first = args.first()?.clone();
    let ax = obj_get(m, axis)?.clone();
    Some(Rc::new(SNode::Obj(vec![
        ("op".to_string(), Rc::new(SNode::Str(op.to_string()))),
        ("args".to_string(), Rc::new(SNode::Arr(vec![first, ax]))),
    ])))
}

/// The [`FIXED_UNITS_KEY`] field recording `fixed` on a materialized rule.
/// Counts as a mark ([`template_origins_placed`]): a mounted leaf's registry
/// carries it into the document the schema check reads.
pub(super) fn fixed_units_field(fixed: Sv) -> (String, Sv) {
    MARKS_PLACED.with(|c| c.set(c.get() + 1));
    let nonce = Rc::new(SNode::Str(template_origin_nonce().to_string()));
    (
        FIXED_UNITS_KEY.to_string(),
        Rc::new(SNode::Arr(vec![nonce, fixed])),
    )
}

/// Whether `v` is a [`FIXED_UNITS_KEY`] value this process wrote.
fn is_kept_fixed_units(v: &Value) -> bool {
    v.as_array()
        .and_then(|a| a.first())
        .and_then(Value::as_str)
        .is_some_and(|s| s == template_origin_nonce())
}

/// The private JSON key a component mounted from a file carries, beside the
/// `operators` block its registry left there, until the component that mounts it
/// is lowered. Its value is [`template_origin_nonce`], as for the other marks.
pub(super) const MOUNTED_KEY: &str = "__esm_mounted";

/// The value of [`MOUNTED_KEY`]. Counts as a mark ([`template_origins_placed`]).
pub(super) fn mounted_mark() -> Value {
    MARKS_PLACED.with(|c| c.set(c.get() + 1));
    Value::String(template_origin_nonce().to_string())
}

/// Whether `v` is a [`MOUNTED_KEY`] value this process wrote.
pub(super) fn is_mounted_mark(v: &Value) -> bool {
    v.as_str() == Some(template_origin_nonce())
}

/// `value` with every [`MOUNTED_KEY`] this process wrote removed.
pub(crate) fn strip_mounted_marks(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map.get(MOUNTED_KEY).is_some_and(is_mounted_mark) {
                map.shift_remove(MOUNTED_KEY);
            }
            map.values_mut().for_each(strip_mounted_marks);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_mounted_marks),
        _ => {}
    }
}

/// The fixed unit expression a materialized rule kept ([`FIXED_UNITS_KEY`]),
/// read off a registry entry in its wire form: what
/// [`crate::operator_refs::Definition::fixed_units`] reads for a rule a firing
/// materialized without its `match`.
pub(crate) fn kept_fixed_units_json(decl: &Value) -> Option<&Value> {
    let v = decl.get(FIXED_UNITS_KEY)?;
    if !is_kept_fixed_units(v) {
        return None;
    }
    v.as_array()?.get(1)
}

/// `value` with every [`FIXED_UNITS_KEY`] field this process wrote removed:
/// a registry, or a whole document, as a writer emits it.
pub(crate) fn strip_fixed_units(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map.get(FIXED_UNITS_KEY).is_some_and(is_kept_fixed_units) {
                map.shift_remove(FIXED_UNITS_KEY);
            }
            map.values_mut().for_each(strip_fixed_units);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_fixed_units),
        _ => {}
    }
}

/// `value` with every template-origin mark this process placed removed: the
/// document as authored and expanded, for the schema check, which a mark (a
/// private key) would fail. A key an author wrote stays, and fails it.
pub(crate) fn strip_template_origins(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map
                .get(TEMPLATE_ORIGIN_KEY)
                .and_then(Value::as_str)
                .is_some_and(|s| s.starts_with(template_origin_nonce()))
            {
                map.remove(TEMPLATE_ORIGIN_KEY);
            }
            if map.get(FIXED_UNITS_KEY).is_some_and(is_kept_fixed_units) {
                map.shift_remove(FIXED_UNITS_KEY);
            }
            if map.get(MOUNTED_KEY).is_some_and(is_mounted_mark) {
                map.shift_remove(MOUNTED_KEY);
            }
            map.values_mut().for_each(strip_template_origins);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_template_origins),
        _ => {}
    }
}

/// Restores [`MARKING`] when dropped.
struct MarkingScope(bool);

impl MarkingScope {
    fn set(on: bool) -> Self {
        MarkingScope(MARKING.with(|f| f.replace(on)))
    }
}

impl Drop for MarkingScope {
    fn drop(&mut self) {
        MARKING.with(|f| f.set(self.0));
    }
}

pub fn expand(value: &mut Value) -> Result<(), ExpressionTemplateError> {
    let Some(root) = value.as_object_mut() else {
        return Ok(());
    };

    // Capture each component's named registry BEFORE stripping the blocks.
    let mut comp_named: std::collections::HashMap<(String, String), Named> =
        std::collections::HashMap::new();
    for compkind in ["models", "reaction_systems"] {
        if let Some(comps) = root.get(compkind).and_then(|v| v.as_object()) {
            for (cname, comp) in comps {
                let named = comp
                    .get("operators")
                    .and_then(|v| v.as_object())
                    .map(build_named)
                    .unwrap_or_default();
                comp_named.insert((compkind.to_string(), cname.clone()), named);
            }
        }
    }

    // A reference inside a subsystem expands against its component's registry
    // like any other: a body's free names are read in the scope of the
    // subsystem that owns the reference (esm-spec §9.6.4 rule 1), which plain
    // substitution gives.
    for compkind in ["models", "reaction_systems"] {
        let Some(Value::Object(comps)) = root.get_mut(compkind) else {
            continue;
        };
        for (cname, comp_value) in comps.iter_mut() {
            let Value::Object(comp) = comp_value else {
                continue;
            };
            let named = comp_named
                .get(&(compkind.to_string(), cname.clone()))
                .cloned()
                .unwrap_or_default();
            let scope = format!("{compkind}.{cname}");
            let keys: Vec<String> = comp.keys().cloned().collect();
            for k in keys {
                if k == "operators" || k == "operator_imports" {
                    continue;
                }
                let Some(child) = comp.get_mut(&k) else {
                    continue;
                };
                let parked = park_plain(child, false);
                let shared = to_shared(child);
                let mut memo = PtrMemo::default();
                let _marking = MarkingScope::set(LOAD_MARKS.with(std::cell::Cell::get));
                let expanded = expand_all(&shared, &named, &format!("{scope}.{k}"), &mut memo);
                let expanded = match expanded {
                    Ok(x) => x,
                    Err(e) => {
                        if let Some(child) = comp.get_mut(&k) {
                            unpark_plain(child, parked);
                        }
                        return Err(e);
                    }
                };
                if !Rc::ptr_eq(&expanded, &shared) {
                    comp.insert(k.clone(), to_value(&expanded));
                }
                if let Some(child) = comp.get_mut(&k) {
                    unpark_plain(child, parked);
                }
            }
            comp.remove("operators");
        }
    }

    if let Some(Value::Array(entries)) = root.get_mut("coupling") {
        for (idx, entry) in entries.iter_mut().enumerate() {
            let Some(obj) = entry.as_object_mut() else {
                continue;
            };
            if obj.get("type").and_then(|v| v.as_str()) != Some("variable_map") {
                continue;
            }
            let Some(transform) = obj.get("transform").filter(|t| t.is_object()).cloned() else {
                continue;
            };
            let Some(comp_name) = obj
                .get("to")
                .and_then(|v| v.as_str())
                .map(|t| t.split('.').next().unwrap_or("").to_string())
            else {
                continue;
            };
            let named = comp_named
                .get(&("models".to_string(), comp_name.clone()))
                .or_else(|| comp_named.get(&("reaction_systems".to_string(), comp_name.clone())));
            let Some(named) = named else { continue };
            let shared = to_shared(&transform);
            let mut memo = PtrMemo::default();
            let expanded = expand_all(
                &shared,
                named,
                &format!("coupling[{idx}].transform"),
                &mut memo,
            )?;
            if !Rc::ptr_eq(&expanded, &shared) {
                obj.insert("transform".to_string(), to_value(&expanded));
            }
        }
    }

    Ok(())
}
