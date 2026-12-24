//! How `flatten` carries operator references through collection (esm-spec
//! §9.6.4 rule 7, §10.7; esm-libraries-spec §4.7.5 steps 2 and 4).
//!
//! A loaded document keeps every reference, each resolving against its
//! component's materialized registry ([`crate::EsmFile::component_operators`]).
//! Flatten carries them into the flattened system, which holds ONE merged
//! registry:
//!
//! * every component's registry is closed first: a body's free names (the
//!   names it reads in the scope of each reference's site) become explicit
//!   parameters, appended sorted ([`crate::flatten::close_template_bodies`]);
//! * the closed registries merge into one, deep-equal entries kept once and a
//!   name whose definitions differ renamed `<component>.<name>` per owner
//!   ([`crate::lower_expression_templates::merge_flat_registry`]);
//! * at every reference site of a component, as it is namespaced, the
//!   reference binds each added parameter to the same name (which the
//!   namespacing then scopes to the site's subsystem) and follows its
//!   component's rename ([`ComponentRefs`], used by the namespacer);
//! * a `variable_map` expression transform's references are owned by the
//!   receiving component ([`own_transform_refs`]).
//!
//! Nothing is expanded. Mirrors the Julia reference `_collect_components`,
//! `_collect_model!`, `_own_transform_refs` and `template_captures`.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::operator_refs::APPLY_OP;
use crate::types::{CouplingEntry, EsmFile, Expr, ExpressionNode, VariableMapTransform};

/// What a component's reference sites need from the registry preparation.
#[derive(Debug, Clone, Default)]
pub(crate) struct ComponentRefs {
    /// Per definition, the free names closing its body appended to its
    /// parameters (each reference binds them to the same names).
    pub(crate) added: HashMap<String, Vec<String>>,
    /// The component's slice of the merged registry's collision rename.
    pub(crate) rename: HashMap<String, String>,
    /// Per definition, the loop symbols its body binds: a name a reference
    /// binds that the body binds as a loop symbol is that loop symbol where
    /// the body reads it, not a variable of the site's component.
    pub(crate) captures: HashMap<String, HashSet<String>>,
    /// Per definition, the parameters its expansion never reads as an
    /// operand (spelled only in a scalar field such as `wrt`, `dim` or a
    /// `ranges` bound, or not read at all), through the references its body
    /// makes ([`field_params`]), each with whether every field that spells it
    /// keeps a name as written (all but `wrt`, which prefixes a local): a bare
    /// name bound to one is scoped as its fields scope it, as the expansion
    /// would have it.
    pub(crate) literal: HashMap<String, HashMap<String, bool>>,
    /// Per definition, the names its body reads where only an index set or a
    /// loop symbol can stand undeclared ([`symbol_positions`]): a name of
    /// the site bound to one, and not declared there, is that symbol.
    pub(crate) symbols: HashMap<String, HashSet<String>>,
    /// The component's definitions, which its references name.
    pub(crate) operators: std::sync::Arc<crate::operator_refs::Instances>,
}

impl ComponentRefs {
    /// Whether this component's sites need nothing rewritten.
    pub(crate) fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.rename.is_empty()
            && self.captures.is_empty()
            && self.literal.is_empty()
            && self.symbols.is_empty()
            && self.operators.registry().is_empty()
    }

    /// `node`, a reference, binding each parameter its definition gained to
    /// the same name; a binding the reference already has is kept. `None`
    /// when nothing is added.
    pub(crate) fn bind_added(&self, node: &ExpressionNode) -> Option<ExpressionNode> {
        if node.op != APPLY_OP {
            return None;
        }
        let names = self.added.get(node.name.as_deref()?)?;
        let b = node.bindings.as_ref();
        if names.iter().all(|n| b.is_some_and(|b| b.contains_key(n))) {
            return None;
        }
        let mut out = node.clone();
        let b = out.bindings.get_or_insert_with(Default::default);
        for n in names {
            b.entry(n.clone())
                .or_insert_with(|| Expr::Variable(n.clone()));
        }
        Some(out)
    }
}

/// The merged registry and what each component's sites need.
#[derive(Debug, Clone, Default)]
pub(crate) struct FlatRegistry {
    /// The merged registry, closed (esm-spec §9.6.4 rule 7), in document
    /// order.
    pub(crate) registry: IndexMap<String, Value>,
    /// By component path key (`"models.<M>"`, `"reaction_systems.<R>"`).
    pub(crate) components: HashMap<String, ComponentRefs>,
}

impl FlatRegistry {
    /// What the sites of component `compkey` need, if anything.
    pub(crate) fn component(&self, compkey: &str) -> Option<&ComponentRefs> {
        self.components.get(compkey).filter(|c| !c.is_empty())
    }
}

/// `block` without the load-private keys a writer never emits.
fn without_private_keys(block: &Map<String, Value>) -> Map<String, Value> {
    let key = crate::lower_expression_templates::FIXED_UNITS_KEY;
    block
        .iter()
        .map(|(n, d)| {
            let d = match d.as_object() {
                Some(o) if o.contains_key(key) => {
                    let mut o = o.clone();
                    o.shift_remove(key);
                    Value::Object(o)
                }
                _ => d.clone(),
            };
            (n.clone(), d)
        })
        .collect()
}

/// The merged, closed registry of `file` and each component's site rewrites
/// (see the module docs). Components in the order `file.component_templates`
/// holds them, which is the document's (models, then reaction systems).
/// Mirrors the Julia reference's registry preparation in `_collect_components`.
pub(crate) fn prepare(file: &EsmFile) -> FlatRegistry {
    let Some(ct) = &file.component_templates else {
        return FlatRegistry::default();
    };
    let mut blocks: Vec<(String, Map<String, Value>)> = Vec::new();
    let mut components: HashMap<String, ComponentRefs> = HashMap::new();
    let mut paths: Vec<(String, String)> = Vec::new();
    for (compkey, block) in ct {
        let Some((_, cname)) = compkey.split_once('.') else {
            continue;
        };
        let Some(obj) = block.as_object() else {
            continue;
        };
        let (closed, added) = crate::flatten::close_template_bodies(&without_private_keys(obj));
        // From the closed bodies: a body passes a callee's free names on as
        // bindings only once it is closed.
        let symbols = symbol_positions(&crate::operator_refs::OperatorRegistry::from_json(&closed));
        blocks.push((cname.to_string(), closed));
        let typed = crate::operator_refs::OperatorRegistry::from_json(obj);
        let captures = transitive_captures(&typed);
        let literal = field_params(&typed);
        components.insert(
            compkey.clone(),
            ComponentRefs {
                added,
                rename: HashMap::new(),
                captures,
                literal,
                symbols,
                operators: std::sync::Arc::new(crate::operator_refs::Instances::new(typed)),
            },
        );
        paths.push((compkey.clone(), cname.to_string()));
    }
    let (merged, mut rename) = crate::lower_expression_templates::merge_flat_registry(&blocks);
    for (compkey, cname) in paths {
        if let (Some(c), Some(rn)) = (components.get_mut(&compkey), rename.remove(&cname)) {
            c.rename = rn;
        }
    }
    FlatRegistry {
        registry: merged.into_iter().collect(),
        components,
    }
}

/// Per definition of `reg`, the loop symbols its expansion binds: those its
/// body binds and, through the references the body makes, those the bodies
/// it reaches bind. A name a reference binds that one of them binds is that
/// loop symbol where the expansion reads it (a closed body's free name the
/// body passes into a callee's loop is one), not a variable of the site.
fn transitive_captures(
    reg: &crate::operator_refs::OperatorRegistry,
) -> HashMap<String, HashSet<String>> {
    fn of(
        reg: &crate::operator_refs::OperatorRegistry,
        name: &str,
        memo: &mut HashMap<String, HashSet<String>>,
        busy: &mut HashSet<String>,
    ) -> HashSet<String> {
        if let Some(m) = memo.get(name) {
            return m.clone();
        }
        let Some(def) = reg.get(name) else {
            return HashSet::new();
        };
        if def.body.is_none() || !busy.insert(name.to_string()) {
            return HashSet::new();
        }
        let mut out = def.body_binders().clone();
        for c in def.callees() {
            out.extend(of(reg, c, memo, busy));
        }
        memo.insert(name.to_string(), out.clone());
        out
    }
    let mut memo = HashMap::new();
    let mut busy = HashSet::new();
    let names: Vec<String> = reg.iter().map(|(n, _)| n.clone()).collect();
    names
        .into_iter()
        .filter_map(|n| {
            let c = of(reg, &n, &mut memo, &mut busy);
            (!c.is_empty()).then_some((n, c))
        })
        .collect()
}

/// Per definition of `reg`, its parameters that its expansion neither reads as
/// an operand nor binds as a loop symbol, and passes on to nested references
/// only as their such parameters. A parameter maps to whether some
/// field spells it and none of those is a `wrt`.
fn field_params(
    reg: &crate::operator_refs::OperatorRegistry,
) -> HashMap<String, HashMap<String, bool>> {
    fn of(
        reg: &crate::operator_refs::OperatorRegistry,
        name: &str,
        memo: &mut HashMap<String, HashMap<String, bool>>,
        busy: &mut HashSet<String>,
    ) -> HashMap<String, bool> {
        if let Some(m) = memo.get(name) {
            return m.clone();
        }
        let Some(def) = reg.get(name) else {
            return HashMap::new();
        };
        let Some(body) = &def.body else {
            return HashMap::new();
        };
        if !busy.insert(name.to_string()) {
            return HashMap::new();
        }
        let role = |p: &String| def.param_roles().get(p).copied().unwrap_or_default();
        let mut out: HashMap<String, bool> = def
            .params
            .iter()
            .filter(|p| !role(p).operand && !role(p).loop_symbol)
            .map(|p| (p.clone(), role(p).literal && !role(p).wrt))
            .collect();
        // A parameter passed on as a binding must be a field parameter of
        // every callee it is passed to.
        let mut refs = Vec::new();
        crate::operator_refs::for_each_reference(body, &mut |r| {
            refs.push((r.name.to_string(), r.bindings.clone()))
        });
        for (callee, bindings) in refs {
            let inner = of(reg, &callee, memo, busy);
            for (q, b) in &bindings {
                let Expr::Variable(v) = b else { continue };
                match inner.get(q) {
                    Some(as_written) => {
                        if let Some(o) = out.get_mut(v) {
                            *o = !role(v).wrt && (*o || *as_written);
                        }
                    }
                    None => {
                        out.remove(v);
                    }
                }
            }
        }
        busy.remove(name);
        memo.insert(name.to_string(), out.clone());
        out
    }
    let mut memo = HashMap::new();
    let mut busy = HashSet::new();
    reg.iter()
        .filter_map(|(n, _)| {
            let ps = of(reg, n, &mut memo, &mut busy);
            (!ps.is_empty()).then(|| (n.clone(), ps))
        })
        .collect()
}

/// Call `f` on every bare name `e` reads.
pub(crate) fn for_each_bare_name<'a>(e: &'a Expr, f: &mut impl FnMut(&'a str)) {
    match e {
        Expr::Variable(name) if !name.contains('.') => f(name),
        Expr::Operator(node) => node.for_each_child(&mut |c| for_each_bare_name(c, f)),
        _ => {}
    }
}

/// Call `f` on every name `node` itself reads where only an index set or a
/// loop symbol can stand undeclared (esm-libraries-spec §4.7.5 step 2): the
/// subscripts of an `index`, the names in a `faq`'s `args`, and what a
/// reference binds to a name its definition's body reads there (`symbols`).
pub(crate) fn for_each_symbol_position<'a>(
    node: &'a ExpressionNode,
    symbols: &HashMap<String, HashSet<String>>,
    f: &mut impl FnMut(&'a str),
) {
    if node.op == "index" {
        for subscript in node.args.iter().skip(1) {
            for_each_bare_name(subscript, f);
        }
    } else if crate::faq::is_faq_op(&node.op) {
        for arg in &node.args {
            if let Expr::Variable(name) = arg {
                f(name);
            }
        }
    } else if node.op == APPLY_OP
        && let Some(positions) = node.name.as_ref().and_then(|n| symbols.get(n))
        && let Some(bindings) = &node.bindings
    {
        for value in positions.iter().filter_map(|p| bindings.get(p)) {
            for_each_bare_name(value, f);
        }
    }
}

/// Per definition of `reg`, the names its body reads at a symbol position
/// ([`for_each_symbol_position`]) or in a `join` key, through the references
/// the body makes.
fn symbol_positions(
    reg: &crate::operator_refs::OperatorRegistry,
) -> HashMap<String, HashSet<String>> {
    fn collect(e: &Expr, symbols: &HashMap<String, HashSet<String>>, out: &mut HashSet<String>) {
        if let Expr::Operator(node) = e {
            for_each_symbol_position(node, symbols, &mut |n| {
                out.insert(n.to_string());
            });
            // A `join` key may name an index set too (CONFORMANCE_SPEC §5.5.6).
            for clause in node.join.iter().flatten() {
                out.extend(clause.on.iter().flatten().cloned());
            }
            node.for_each_child(&mut |c| collect(c, symbols, out));
        }
    }
    // A body's positions depend on those of the definitions it references, so
    // repeat until none grows. References form no cycle, and nest shallowly.
    let mut symbols: HashMap<String, HashSet<String>> = HashMap::new();
    loop {
        let mut grew = false;
        for (name, def) in reg.iter() {
            let Some(body) = &def.body else { continue };
            let mut out = HashSet::new();
            collect(body, &symbols, &mut out);
            if out.len() > symbols.get(name).map_or(0, HashSet::len) {
                symbols.insert(name.clone(), out);
                grew = true;
            }
        }
        if !grew {
            return symbols;
        }
    }
}

/// `e` with every reference renamed through `rename` (old name to new),
/// bindings included. `None` when nothing is renamed.
pub(crate) fn rename_refs(e: &Expr, rename: &HashMap<String, String>) -> Option<Expr> {
    if rename.is_empty() || !crate::operator_refs::has_reference(e) {
        return None;
    }
    fn go(e: &Expr, rename: &HashMap<String, String>) -> Expr {
        let Expr::Operator(node) = e else {
            return e.clone();
        };
        if !crate::operator_refs::has_reference(e) {
            return e.clone();
        }
        let mut out = node.map_children(&mut |c| go(c, rename));
        if out.op == APPLY_OP
            && let Some(n) = out.name.as_ref().and_then(|n| rename.get(n))
        {
            out.name = Some(n.clone());
        }
        Expr::operator(out)
    }
    let out = go(e, rename);
    (out != *e).then_some(out)
}

/// `e`'s references bound to their definitions' added parameters, each such
/// binding (a name bound to itself) scoped `owner.name`, and renamed through
/// `refs.rename`. `None` when nothing changes.
fn own_expr(e: &Expr, refs: &ComponentRefs, owner: &str) -> Option<Expr> {
    fn go(e: &Expr, refs: &ComponentRefs, owner: &str) -> Expr {
        let Expr::Operator(node) = e else {
            return e.clone();
        };
        if !crate::operator_refs::has_reference(e) {
            return e.clone();
        }
        let mut out = node.map_children(&mut |c| go(c, refs, owner));
        if out.op == APPLY_OP {
            if let Some(names) = out.name.as_ref().and_then(|n| refs.added.get(n)) {
                let b = out.bindings.get_or_insert_with(Default::default);
                for n in names {
                    let scope = match b.get(n) {
                        Some(Expr::Variable(v)) => v == n,
                        Some(_) => false,
                        None => true,
                    };
                    if scope {
                        b.insert(n.clone(), Expr::Variable(format!("{owner}.{n}")));
                    }
                }
            }
            if let Some(n) = out.name.as_ref().and_then(|n| refs.rename.get(n)) {
                out.name = Some(n.clone());
            }
        }
        Expr::operator(out)
    }
    if !crate::operator_refs::has_reference(e) {
        return None;
    }
    let out = go(e, refs, owner);
    (out != *e).then_some(out)
}

/// `file` with the references of every `variable_map` expression transform
/// owned by the receiving component (the first segment of `to`, esm-spec
/// §10.4): they bind its definitions' added parameters to its scoped names
/// and follow its slice of the registry rename. `None` when nothing changes.
/// Mirrors the Julia reference `_own_transform_refs`.
pub(crate) fn own_transform_refs(file: &EsmFile, reg: &FlatRegistry) -> Option<EsmFile> {
    let entries = file.coupling.as_ref()?;
    let mut changed = false;
    let mut out = entries.clone();
    for entry in &mut out {
        let CouplingEntry::VariableMap {
            to,
            transform: VariableMapTransform::Expression(node),
            ..
        } = entry
        else {
            continue;
        };
        let owner = to.split('.').next().unwrap_or("").to_string();
        let refs = ["models", "reaction_systems"]
            .iter()
            .find_map(|k| reg.component(&format!("{k}.{owner}")));
        let Some(refs) = refs else { continue };
        let e = Expr::operator(node.clone());
        if let Some(Expr::Operator(n)) = own_expr(&e, refs, &owner) {
            *node = ExpressionNode::clone(&n);
            changed = true;
        }
    }
    changed.then(|| {
        let mut f = file.clone();
        f.coupling = Some(out);
        f
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A parameter a body only forwards to a callee's field parameter (a
    /// `wrt`) is a field parameter of the body too, scoped as a `wrt` is.
    #[test]
    fn a_forwarded_field_parameter_is_a_field_parameter() {
        let reg = crate::operator_refs::OperatorRegistry::from_json(
            json!({
                "D1": {"params": ["u", "d"], "body": {"op": "D", "args": ["u"], "wrt": "d"}},
                "grad2": {"params": ["f", "dim"], "body": {"op": "apply_operator", "args": [],
                    "name": "D1", "bindings": {"u": "f", "d": "dim"}}}
            })
            .as_object()
            .unwrap(),
        );
        let fp = field_params(&reg);
        assert_eq!(fp["D1"], HashMap::from([("d".to_string(), false)]));
        assert_eq!(fp["grad2"], HashMap::from([("dim".to_string(), false)]));
    }
}
