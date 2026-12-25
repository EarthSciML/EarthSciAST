//! The free names of definition bodies that a loop around a call captures
//! (esm-spec §9.6.3 constraint 5, "Captured names").
//!
//! A name a body spells that is neither a parameter nor a loop symbol the body
//! binds is read in the component where the call stands. When that component
//! declares it, and a node around the call binds it as a loop symbol, the
//! expansion would read the loop index where the body names the variable. Such
//! a document is refused with `operator_free_name_captured`. A free name that
//! is not declared is the loop index of the caller, which a body may read.

use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};

/// What the calls in a tree read, each name with the definition whose body
/// spells it.
#[derive(Default)]
struct CalledReads {
    /// The names that no loop of the tree binds.
    free: BTreeMap<String, String>,
    /// The names that a loop of the tree binds, under `(loop, name)`. The loop
    /// is `None` when it has that name, else the parameter of the enclosing
    /// definition that names it.
    captured: BTreeMap<(Option<String>, String), String>,
}

/// Checks the calls that `named`, one component's registry, resolves.
pub(super) struct CapturedNames<'a> {
    named: &'a Named,
    /// What each definition's body reads, computed once.
    bodies: HashMap<&'a str, Rc<CalledReads>>,
}

impl<'a> CapturedNames<'a> {
    pub(super) fn new(named: &'a Named) -> Self {
        Self {
            named,
            bodies: HashMap::new(),
        }
    }

    /// Refuse `tree`, an expression or a field of a component that declares
    /// `declared`, when a loop captures a declared name.
    pub(super) fn check(
        &mut self,
        tree: &Sv,
        declared: &HashSet<String>,
        scope: &str,
    ) -> Result<(), ExpressionTemplateError> {
        let reads = self.scan(tree, None);
        let hit = reads
            .captured
            .iter()
            .find(|((loop_param, name), _)| loop_param.is_none() && declared.contains(name));
        let Some(((_, name), definition)) = hit else {
            return Ok(());
        };
        Err(err(
            codes::OPERATOR_FREE_NAME_CAPTURED,
            format!(
                "{scope}: the body of definition '{definition}' reads the variable '{name}', and \
                 a loop over '{name}' is around the call, so the body would read the loop index. \
                 Rename the loop, or pass the variable as a parameter (esm-spec §9.6.3 \
                 constraint 5)"
            ),
        ))
    }

    /// [`Self::check`] over `tree`, the field `key` of the component at the
    /// subsystem path `path`. A `subsystems` field holds the fields of other
    /// components, each checked with its own declarations.
    pub(super) fn check_field(
        &mut self,
        tree: &Sv,
        key: &str,
        path: &str,
        declared: &DeclaredNames,
        scope: &str,
    ) -> Result<(), ExpressionTemplateError> {
        if key != "subsystems" {
            return self.check(tree, &declared[path], scope);
        }
        let SNode::Obj(entries) = &**tree else {
            return Ok(());
        };
        for (name, sub) in entries {
            let SNode::Obj(fields) = &**sub else { continue };
            let (path, scope) = (join_path(path, name), format!("{scope}.{name}"));
            for (key, field) in fields {
                self.check_field(field, key, &path, declared, &format!("{scope}.{key}"))?;
            }
        }
        Ok(())
    }

    /// What the body of the definition `name` reads; `None` for a name the
    /// registry does not hold.
    fn body(&mut self, name: &str) -> Option<Rc<CalledReads>> {
        if let Some(reads) = self.bodies.get(name) {
            return Some(reads.clone());
        }
        let (name, decl) = self.named.get_key_value(name)?;
        let SNode::Obj(decl) = &**decl else {
            return None;
        };
        let params: HashSet<String> = match obj_get(decl, "params").map(|v| &**v) {
            Some(SNode::Arr(params)) => params.iter().filter_map(as_name).cloned().collect(),
            _ => HashSet::new(),
        };
        let view = BodyView {
            params,
            lit: HashMap::new(),
            kinds: HashMap::new(),
        };
        let mut reads = CalledReads::default();
        if let Some(body) = obj_get(decl, "body") {
            reads = self.scan(body, Some(&view));
            let mut spelled = HashSet::new();
            free_leaves(body, &HashSet::new(), &mut spelled);
            for n in spelled {
                if !view.params.contains(&n) && !n.contains('.') {
                    reads.free.insert(n, name.clone());
                }
            }
        }
        let reads = Rc::new(reads);
        self.bodies.insert(name, reads.clone());
        Some(reads)
    }

    /// What the references in `tree` read through the definitions they name.
    /// `bv` views `tree` as a body with its parameters, and is `None` for a
    /// component's field.
    fn scan(&mut self, tree: &Sv, bv: Option<&BodyView>) -> CalledReads {
        let mut out = CalledReads::default();
        let is_param = |name: &str| bv.is_some_and(|view| view.params.contains(name));
        visit_in_loops(tree, bv, &mut |fields, bound| {
            if obj_op(fields) != Some(APPLY_OP) {
                return;
            }
            let Some(inner) = obj_get(fields, "name")
                .and_then(as_name)
                .and_then(|name| self.body(name))
            else {
                return;
            };
            let mut capture = |by: Option<&String>, name: &String, definition: &String| {
                out.captured
                    .entry((by.cloned(), name.clone()))
                    .or_insert_with(|| definition.clone());
            };
            for (name, definition) in &inner.free {
                if bound.contains(name) && !is_param(name) {
                    capture(None, name, definition);
                } else if !out.free.contains_key(name) {
                    out.free.insert(name.clone(), definition.clone());
                }
                for symbol in bound.iter().filter(|s| is_param(s)) {
                    capture(Some(symbol), name, definition);
                }
            }
            for ((loop_param, name), definition) in &inner.captured {
                let Some(param) = loop_param else {
                    capture(None, name, definition);
                    continue;
                };
                let given = match obj_get(fields, "bindings").map(|b| &**b) {
                    Some(SNode::Obj(bindings)) => obj_get(bindings, param).and_then(as_name),
                    _ => None,
                };
                match given {
                    Some(symbol) if is_param(symbol) => capture(Some(symbol), name, definition),
                    Some(symbol) if symbol == name => capture(None, name, definition),
                    _ => {}
                }
            }
        });
        out
    }
}

fn as_name(node: &Sv) -> Option<&String> {
    match &**node {
        SNode::Str(s) => Some(s),
        _ => None,
    }
}

/// Add to `out` the names a raw expression reads and does not bind itself: its
/// variable leaves, and the `join` key columns and overlap envelope factors,
/// which name variables as a leaf does. A binding value of a nested reference is
/// a read.
fn free_leaves(node: &Sv, bound: &HashSet<String>, out: &mut HashSet<String>) {
    let fields = match &**node {
        SNode::Str(name) => {
            if !bound.contains(name) {
                out.insert(name.clone());
            }
            return;
        }
        SNode::Obj(fields) if obj_op(fields).is_some() => fields,
        _ => return,
    };
    let own = names_bound_in(fields, &LoopSymbols::default(), None);
    let extended: HashSet<String>;
    let inner = if own.is_empty() {
        bound
    } else {
        extended = bound.union(&own).cloned().collect();
        &extended
    };
    let children = |v: &Sv, out: &mut HashSet<String>| match &**v {
        SNode::Arr(items) => items.iter().for_each(|c| free_leaves(c, inner, out)),
        SNode::Obj(_) | SNode::Str(_) => free_leaves(v, inner, out),
        _ => {}
    };
    for (key, v) in fields {
        match (key.as_str(), &**v) {
            ("args" | "values" | "lower" | "upper" | "expr" | "filter" | "key", _) => {
                children(v, out);
            }
            ("bindings", SNode::Obj(entries)) => {
                entries.iter().for_each(|(_, c)| free_leaves(c, inner, out));
            }
            // An entry is an index-set reference (no reads) or a list of bounds.
            ("ranges", SNode::Obj(entries)) => entries
                .iter()
                .filter(|(_, r)| matches!(&**r, SNode::Arr(_)))
                .for_each(|(_, r)| children(r, out)),
            ("join", SNode::Arr(clauses)) => {
                clauses.iter().for_each(|c| join_names(c, inner, out));
            }
            _ => {}
        }
    }
}

/// Add to `out` the names one `join` clause reads: the key columns of its `on`
/// and the envelope factors of its `overlap`. Its `syms` are binders.
fn join_names(clause: &Sv, bound: &HashSet<String>, out: &mut HashSet<String>) {
    let SNode::Obj(clause) = &**clause else {
        return;
    };
    let mut lists: Vec<&Sv> = Vec::new();
    if let Some(SNode::Arr(pairs)) = obj_get(clause, "on").map(|v| &**v) {
        lists.extend(pairs);
    }
    if let Some(SNode::Obj(overlap)) = obj_get(clause, "overlap").map(|v| &**v) {
        lists.extend(obj_get(overlap, "src_env"));
        lists.extend(obj_get(overlap, "tgt_env"));
    }
    for list in lists {
        if let SNode::Arr(names) = &**list {
            let names = names.iter().filter_map(as_name);
            out.extend(names.filter(|n| !bound.contains(*n)).cloned());
        }
    }
}

/// The names a component and each of its subsystems declare, by the dotted path
/// of the subsystem (`""`: the component itself).
pub(super) type DeclaredNames = HashMap<String, HashSet<String>>;

/// The [`DeclaredNames`] of `comp`.
pub(super) fn declared_names(comp: &Map<String, Value>) -> DeclaredNames {
    fn add(comp: &Map<String, Value>, path: String, out: &mut DeclaredNames) {
        let objects = |key: &str| comp.get(key).and_then(Value::as_object).into_iter();
        for (name, sub) in objects("subsystems").flatten() {
            if let Value::Object(sub) = sub {
                add(sub, join_path(&path, name), out);
            }
        }
        let names = ["variables", "species", "parameters"]
            .into_iter()
            .flat_map(objects)
            .flat_map(Map::keys)
            .cloned()
            .collect();
        out.insert(path, names);
    }
    let mut out = DeclaredNames::new();
    add(comp, String::new(), &mut out);
    out
}
