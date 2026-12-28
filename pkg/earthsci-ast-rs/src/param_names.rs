//! Parameter names that no loop symbol has.
//!
//! A parameter name shadows a loop symbol of the same name inside its
//! definition's body (esm-spec §9.6.3 constraint 5), and a binding is read
//! where the referenced body reads its parameter. So a name can be a parameter
//! of one definition and, in the same place, a loop symbol of the site, of the
//! body or of a definition the body references. A build compiles a body with
//! its parameters and the loop symbols around it in one scope of names, so it
//! renames the parameters it could mistake first ([`distinct_parameters`]). What a system means
//! does not depend on the spelling of a parameter.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::Expr;
use crate::binders::Binders;
use crate::flatten::FlattenedSystem;
use crate::lower_expression_templates::FIXED_UNITS_KEY;
use crate::operator_refs::{APPLY_OP, specialize_body, wire_binders};
use crate::types::ExpressionNode;

/// The parameters renamed: definition name to parameter name to its new name.
type Renames = HashMap<String, HashMap<String, String>>;

/// `flat` with each parameter that a loop symbol of the same name could be
/// taken for renamed, in the operator registry and at each reference
/// ([`ambiguous_parameters`]).
pub(crate) fn distinct_parameters(flat: &FlattenedSystem) -> Cow<'_, FlattenedSystem> {
    if flat.template_registry.is_empty() {
        return Cow::Borrowed(flat);
    }
    let loops = loop_symbols(flat);
    let ambiguous = ambiguous_parameters(flat, &loops);
    if ambiguous.is_empty() {
        return Cow::Borrowed(flat);
    }
    let mut used = loops;
    for entry in flat.template_registry.values() {
        strings(entry, &mut used);
    }
    let mut fresh: BTreeMap<&str, String> = ambiguous
        .iter()
        .map(|(_, p)| (p.as_str(), String::new()))
        .collect();
    for (p, new) in &mut fresh {
        *new = format!("{p}_arg");
        while !used.insert(new.clone()) {
            new.push('_');
        }
    }
    let mut names = Renames::new();
    for (d, p) in &ambiguous {
        let new = fresh[p.as_str()].clone();
        names.entry(d.clone()).or_default().insert(p.clone(), new);
    }

    let mut out = flat.clone();
    for (name, entry) in &mut out.template_registry {
        rename_entry(name, entry, &names);
    }
    let mut sites = Sites {
        names: &names,
        memo: HashMap::new(),
    };
    out.map_expressions(&mut |e| sites.expr(e));
    for c in out.equation_contributions.iter_mut().flatten() {
        c.expr = sites.expr(&c.expr);
    }
    Cow::Owned(out)
}

/// The parameters, each with its definition, whose name a loop symbol around a
/// read of them could have: `loops` holds it, and the definition's body or one
/// it references binds it, or a reference binds the parameter to anything but
/// that name. A parameter `k` that every reference binds to the `k` around it
/// is that loop symbol, and keeps its name.
fn ambiguous_parameters(
    flat: &FlattenedSystem,
    loops: &HashSet<String>,
) -> HashSet<(String, String)> {
    let candidates: HashMap<&str, HashSet<&str>> = flat
        .template_registry
        .iter()
        .map(|(name, entry)| {
            let params = entry_params(entry).filter(|p| loops.contains(*p));
            (name.as_str(), params.collect::<HashSet<_>>())
        })
        .filter(|(_, params)| !params.is_empty())
        .collect();
    let mut out = HashSet::new();
    if candidates.is_empty() {
        return out;
    }
    let registry = flat.operators();
    for (&d, params) in &candidates {
        let bound = registry.captured_symbols(d);
        for &p in params.iter().filter(|p| bound.contains(**p)) {
            out.insert((d.to_string(), p.to_string()));
        }
    }
    let mut seen = HashSet::new();
    let mut at_site = |e: &Expr| {
        for_each_reference(e, &mut seen, &mut |node| {
            let (Some(name), Some(bindings)) = (&node.name, &node.bindings) else {
                return;
            };
            let Some(params) = candidates.get(name.as_str()) else {
                return;
            };
            for (p, b) in bindings {
                if params.contains(p.as_str()) && !matches!(b, Expr::Variable(n) if n == p) {
                    out.insert((name.clone(), p.clone()));
                }
            }
        });
    };
    for_each_expression(flat, &mut at_site);
    // Each caller parameter points to the definitions it forwards it to by name.
    let mut passed: HashMap<(String, String), Vec<String>> = HashMap::new();
    for (owner, entry) in &flat.template_registry {
        let Some(body) = entry.get("body") else {
            continue;
        };
        for_each_wire_reference(body, &mut |name, bindings| {
            let Some(params) = candidates.get(name) else {
                return;
            };
            for (p, b) in bindings.iter().filter(|(p, _)| params.contains(p.as_str())) {
                if b.as_str() != Some(p) {
                    out.insert((name.to_string(), p.clone()));
                } else if entry_params(entry).any(|q| q == p) {
                    passed
                        .entry((owner.clone(), p.clone()))
                        .or_default()
                        .push(name.to_string());
                }
            }
        });
    }
    if passed.is_empty() {
        return out;
    }
    let mut pending: Vec<_> = out.iter().cloned().collect();
    while let Some(key) = pending.pop() {
        if let Some(callees) = passed.remove(&key) {
            for name in callees {
                let next = (name, key.1.clone());
                if out.insert(next.clone()) {
                    pending.push(next);
                }
            }
        }
    }
    out
}

fn entry_params(entry: &Value) -> impl Iterator<Item = &str> {
    entry
        .get("params")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// Every loop symbol an expression or a definition's body of `flat` binds.
fn loop_symbols(flat: &FlattenedSystem) -> HashSet<String> {
    let mut out = HashSet::new();
    for body in flat
        .template_registry
        .values()
        .filter_map(|entry| entry.get("body"))
    {
        wire_binders(body, &mut out);
    }
    let mut seen = HashSet::new();
    for_each_expression(flat, &mut |e| {
        for_each_node(e, &mut seen, &mut |node| {
            node.for_each_binder(Binders::SCOPE, |n| {
                if !out.contains(n) {
                    out.insert(n.to_string());
                }
            });
        });
    });
    out
}

/// Visit every expression of `flat` that [`FlattenedSystem::map_expressions`]
/// rewrites and a build evaluates.
fn for_each_expression(flat: &FlattenedSystem, mut visit: &mut dyn FnMut(&Expr)) {
    for eq in flat.equations.iter().chain(&flat.initialization_equations) {
        visit(&eq.lhs);
        visit(&eq.rhs);
    }
    for (_, e) in &flat.field_ics {
        visit(e);
    }
    flat.guesses.values().for_each(&mut visit);
    for var in flat
        .state_variables
        .values()
        .chain(flat.parameters.values())
        .chain(flat.observed_variables.values())
    {
        var.for_each_expression(&mut visit);
    }
}

/// Visit the operator nodes of `e`, one that `seen` holds only once.
fn for_each_node(
    e: &Expr,
    seen: &mut HashSet<*const ExpressionNode>,
    visit: &mut dyn FnMut(&ExpressionNode),
) {
    let Expr::Operator(node) = e else { return };
    if !seen.insert(Arc::as_ptr(node)) {
        return;
    }
    visit(node);
    node.for_each_child(&mut |c| for_each_node(c, seen, visit));
}

/// [`for_each_node`], for the references alone.
fn for_each_reference(
    e: &Expr,
    seen: &mut HashSet<*const ExpressionNode>,
    visit: &mut dyn FnMut(&ExpressionNode),
) {
    for_each_node(e, seen, &mut |node| {
        if node.op == APPLY_OP {
            visit(node);
        }
    });
}

/// Visit the name and the bindings of each reference in a body.
fn for_each_wire_reference(v: &Value, visit: &mut dyn FnMut(&str, &Map<String, Value>)) {
    match v {
        Value::Array(a) => a.iter().for_each(|x| for_each_wire_reference(x, visit)),
        Value::Object(m) => {
            if let Some(name) = reference_name(m)
                && let Some(Value::Object(b)) = m.get("bindings")
            {
                visit(name, b);
            }
            m.values().for_each(|x| for_each_wire_reference(x, visit));
        }
        _ => {}
    }
}

/// The definition the node `m` names, when it is a reference.
fn reference_name(m: &Map<String, Value>) -> Option<&str> {
    (m.get("op")?.as_str()? == APPLY_OP).then(|| m.get("name")?.as_str())?
}

/// Add every string and object key of `v`.
fn strings(v: &Value, out: &mut HashSet<String>) {
    match v {
        Value::String(s) => {
            out.insert(s.clone());
        }
        Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
        Value::Object(m) => {
            for (k, x) in m {
                out.insert(k.clone());
                strings(x, out);
            }
        }
        _ => {}
    }
}

/// Rename the parameters of the registry entry `name`, and the ones its body
/// binds.
fn rename_entry(name: &str, entry: &mut Value, names: &Renames) {
    let own: HashMap<String, Value> = names
        .get(name)
        .into_iter()
        .flatten()
        .map(|(p, new)| (p.clone(), Value::String(new.clone())))
        .collect();
    let Some(entry) = entry.as_object_mut() else {
        return;
    };
    for key in ["params", "body", "units", FIXED_UNITS_KEY] {
        if let Some(v) = entry.get_mut(key) {
            if !own.is_empty() {
                *v = specialize_body(v, &own);
            }
            rename_bindings(v, names);
        }
    }
}

/// Rename the parameters that the references in `v` bind.
fn rename_bindings(v: &mut Value, names: &Renames) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(|x| rename_bindings(x, names)),
        Value::Object(m) => {
            if let Some(new) = reference_name(m).and_then(|name| names.get(name))
                && let Some(Value::Object(b)) = m.get_mut("bindings")
            {
                *b = std::mem::take(b)
                    .into_iter()
                    .map(|(k, x)| (new.get(&k).cloned().unwrap_or(k), x))
                    .collect();
            }
            m.values_mut().for_each(|x| rename_bindings(x, names));
        }
        _ => {}
    }
}

/// Renames the parameters that the references of an expression bind, a shared
/// node once.
struct Sites<'a> {
    names: &'a Renames,
    /// Node address to the node, held so that its address is not reused, and
    /// its renamed form.
    memo: HashMap<*const ExpressionNode, (Expr, Expr)>,
}

impl Sites<'_> {
    fn expr(&mut self, e: &Expr) -> Expr {
        let Expr::Operator(node) = e else {
            return e.clone();
        };
        if let Some((_, out)) = self.memo.get(&Arc::as_ptr(node)) {
            return out.clone();
        }
        let mut changed = false;
        let mut new = node.map_children(&mut |c| {
            let out = self.expr(c);
            changed |= match (c, &out) {
                (Expr::Operator(a), Expr::Operator(b)) => !Arc::ptr_eq(a, b),
                _ => false,
            };
            out
        });
        if node.op == APPLY_OP
            && let Some(names) = node.name.as_ref().and_then(|n| self.names.get(n))
            && let Some(bindings) = new.bindings.as_mut()
        {
            changed = true;
            *bindings = std::mem::take(bindings)
                .into_iter()
                .map(|(k, x)| (names.get(&k).cloned().unwrap_or(k), x))
                .collect();
        }
        let out = if changed {
            Expr::operator(new)
        } else {
            e.clone()
        };
        self.memo
            .insert(Arc::as_ptr(node), (e.clone(), out.clone()));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `f(param) = sum(j in 1..3, param * j)`, through a reference, called in a
    /// loop over `i` with the argument `arg`.
    fn flat(param: &str, arg: &str) -> FlattenedSystem {
        let doc = json!({
            "esm": "2.4.0", "metadata": {"name": "M"},
            "index_sets": {"x": {"kind": "interval", "size": 2}},
            "models": {"M": {
                "operators": {
                    "g": {"params": ["q"], "body": {"op": "faq", "args": [], "output_idx": [],
                        "ranges": {"j": [1, 3]}, "expr": {"op": "*", "args": ["q", "j"]}}},
                    "f": {"params": [param], "body": {"op": "apply_operator", "args": [],
                        "name": "g", "bindings": {"q": param}}}
                },
                "variables": {
                    "c": {"type": "parameter", "default": 7.0},
                    "u": {"type": "unknown", "shape": ["x"], "default": 1.0}
                },
                "equations": [{"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                        "ranges": {"i": {"from": "x"}},
                        "expr": {"op": "apply_operator", "args": [], "name": "f",
                            "bindings": {param: arg}}}}]
            }}
        });
        crate::flatten::flatten(&crate::load_string(&doc.to_string()).unwrap()).unwrap()
    }

    #[test]
    fn a_parameter_with_a_loop_symbols_name_is_renamed_at_every_reference() {
        let flat = flat("j", "c");
        let out = distinct_parameters(&flat);
        let f = &out.template_registry["f"];
        assert_eq!(f["params"], json!(["j_arg"]));
        assert_eq!(f["body"]["bindings"], json!({"q": "j_arg"}));
        assert_eq!(out.template_registry["g"], flat.template_registry["g"]);
        let rhs = serde_json::to_value(&out.equations[0].rhs).unwrap();
        assert_eq!(rhs["expr"]["bindings"], json!({"j_arg": "M.c"}));
        // The result has no such parameter.
        assert!(matches!(distinct_parameters(&out), Cow::Borrowed(_)));
    }

    #[test]
    fn a_system_without_such_a_parameter_is_kept() {
        assert!(matches!(
            distinct_parameters(&flat("p", "c")),
            Cow::Borrowed(_)
        ));
    }

    /// A parameter bound to the loop symbol of its own name is that symbol; one
    /// bound to anything else inside that loop is not.
    #[test]
    fn a_parameter_that_is_the_loop_symbol_around_it_keeps_its_name() {
        assert!(matches!(
            distinct_parameters(&flat("i", "i")),
            Cow::Borrowed(_)
        ));
        let other = flat("i", "c");
        let out = distinct_parameters(&other);
        assert_eq!(out.template_registry["f"]["params"], json!(["i_arg"]));
    }
}
