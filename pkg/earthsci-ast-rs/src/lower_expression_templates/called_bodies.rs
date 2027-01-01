//! What the body of a called definition does with the call (esm-spec §9.6.3
//! constraint 5): the three uses that are refused.
//!
//! "Captured names". A name a body spells that is neither a parameter nor a
//! loop symbol the body binds is read in the component where the call stands.
//! When that component declares it, and a node around the call binds it as a
//! loop symbol, the expansion would read the loop index where the body names
//! the variable. Such a document is refused with `operator_free_name_captured`.
//! A free name that is not declared is the loop index of the caller, which a
//! body may read.
//!
//! "Captured arguments". The reverse: a call passes a variable of its component
//! for a parameter that the body reads inside a loop of that name, so the
//! expansion would read the loop index where the call names the variable. Such a
//! document is refused with `operator_argument_captured`. A name that a loop
//! around the call binds is that loop's index, which a call may pass.
//!
//! "Calls in scalar fields". A parameter fills a scalar field when the body
//! spells it there, or passes it on to a parameter that does. A call or any other
//! expression node bound to it is refused with `operator_field_bound_to_call`:
//! the field takes a literal, and a node is none, whatever its value.

use super::captured_arguments::{Captured, CapturedArguments};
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
    /// The parameters of the body the tree is that fill a scalar field.
    fields: HashSet<String>,
    /// The first call bound to such a parameter, in the tree or below it.
    refused: Option<ExpressionTemplateError>,
    /// The references of the tree, each with the loop symbols around it.
    calls: Vec<(Sv, LoopSymbols)>,
}

/// Checks the calls that `named`, the registry of the component `owner`,
/// resolves.
pub(super) struct CalledBodies<'a> {
    named: &'a Named,
    fields_only: bool,
    owner: &'a str,
    /// What each definition's body reads, computed once.
    bodies: HashMap<&'a str, Rc<CalledReads>>,
    arguments: CapturedArguments<'a>,
    pub(super) lowering: Option<&'a Lowering>,
}

impl<'a> CalledBodies<'a> {
    pub(super) fn new(named: &'a Named, owner: &'a str) -> Self {
        Self {
            named,
            owner,
            bodies: HashMap::new(),
            fields_only: false,
            arguments: CapturedArguments::new(named),
            lowering: None,
        }
    }

    /// Refuse a call in the body of any definition, called or not, that is
    /// bound to a parameter which fills a scalar field.
    pub(super) fn check_definitions(&mut self) -> Result<(), ExpressionTemplateError> {
        let mut fields = Self::new(self.named, self.owner);
        fields.fields_only = true;
        fields.lowering = self.lowering;
        for name in self.named.keys() {
            if let Some(refused) = fields.body(name).and_then(|reads| reads.refused.clone()) {
                return Err(refused);
            }
        }
        Ok(())
    }

    /// Refuse `tree`, an expression or a field of a component that declares
    /// `declared`, when a loop captures a declared name, whether the body or the
    /// call spells it, or when a call is bound to a parameter which fills a scalar
    /// field.
    pub(super) fn check(
        &mut self,
        tree: &Sv,
        declared: &HashSet<String>,
        scope: &str,
    ) -> Result<(), ExpressionTemplateError> {
        let reads = self.scan(tree, None, scope);
        if let Some(refused) = reads.refused {
            return Err(refused);
        }
        let hit = reads
            .captured
            .iter()
            .find(|((loop_param, name), _)| loop_param.is_none() && declared.contains(name));
        if let Some(((_, name), definition)) = hit {
            return Err(err(
                codes::OPERATOR_FREE_NAME_CAPTURED,
                format!(
                    "{scope}: the body of definition '{definition}' reads the variable '{name}', \
                     and a loop over '{name}' is around the call, so the body would read the loop \
                     index. Rename the loop, or pass the variable as a parameter (esm-spec §9.6.3 \
                     constraint 5)"
                ),
            ));
        }
        for (call, bound) in &reads.calls {
            let Some(hit) = self.arguments.find(call, bound, declared) else {
                continue;
            };
            let Captured {
                name,
                definition,
                param,
            } = hit;
            return Err(err(
                codes::OPERATOR_ARGUMENT_CAPTURED,
                format!(
                    "{scope}: the variable '{name}' is passed for the parameter '{param}' of \
                     definition '{definition}', whose body reads '{param}' inside a loop over \
                     '{name}', so the body would read the loop index. Rename the loop or the \
                     variable (esm-spec §9.6.3 constraint 5)"
                ),
            ));
        }
        Ok(())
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
        let view = BodyView {
            params: params_of(decl),
            lit: HashMap::new(),
            kinds: HashMap::new(),
        };
        let mut reads = CalledReads::default();
        if let Some(body) = obj_get(decl, "body") {
            let scope = format!("{}.operators.{name}", self.owner);
            reads = self.scan(body, Some(&view), &scope);
            structural_walk(&mut reads.fields, body, &view.params, true, false);
            if !self.fields_only {
                let mut spelled = HashSet::new();
                free_leaves(body, &HashSet::new(), &mut spelled);
                for n in spelled {
                    if !view.params.contains(&n) && !n.contains('.') {
                        reads.free.insert(n, name.clone());
                    }
                }
            }
        }
        let reads = Rc::new(reads);
        self.bodies.insert(name, reads.clone());
        Some(reads)
    }

    /// What the references in `tree` read through the definitions they name.
    /// `bv` views `tree` as a body with its parameters, and is `None` for a
    /// component's field. `scope` names the tree in a refusal.
    fn scan(&mut self, tree: &Sv, bv: Option<&BodyView>, scope: &str) -> CalledReads {
        let mut out = CalledReads::default();
        let is_param = |name: &str| bv.is_some_and(|view| view.params.contains(name));
        visit_in_loops(tree, bv, &mut |node, fields, bound| {
            if obj_op(fields) != Some(APPLY_OP) {
                return;
            }
            let Some(callee) = obj_get(fields, "name").and_then(as_name) else {
                return;
            };
            let Some(inner) = self.body(callee) else {
                return;
            };
            out.calls.push((node.clone(), bound.clone()));
            let bindings = bindings_of(fields);
            if out.refused.is_none() {
                out.refused.clone_from(&inner.refused);
            }
            for (param, given) in bindings.iter().filter(|(p, _)| inner.fields.contains(p)) {
                let rewritten;
                let given = match (&**given, self.lowering) {
                    // Judged where the definition is used.
                    (SNode::Obj(node), Some(l)) if self.fields_only && l.may_become_leaf(node) => {
                        continue;
                    }
                    (SNode::Obj(node), Some(l))
                        if !self.fields_only && obj_op(node) != Some(APPLY_OP) =>
                    {
                        match rewrite_to_fixpoint(given, l, scope, bv) {
                            Ok((value, _)) => {
                                rewritten = value;
                                &rewritten
                            }
                            Err(error) => {
                                out.refused.get_or_insert(error);
                                continue;
                            }
                        }
                    }
                    _ => given,
                };
                match &**given {
                    SNode::Str(s) if is_param(s) => {
                        out.fields.insert(s.clone());
                    }
                    SNode::Obj(node) => {
                        out.refused.get_or_insert_with(|| {
                            let op = obj_op(node).unwrap_or_default();
                            let what = if op == APPLY_OP {
                                let called = obj_get(node, "name").and_then(as_name);
                                format!("a call of '{}'", called.map_or("", String::as_str))
                            } else {
                                format!("an expression ('{op}')")
                            };
                            err(
                                codes::OPERATOR_FIELD_BOUND_TO_CALL,
                                format!(
                                    "{scope}: {what} is bound to the parameter '{param}' \
                                     of definition '{callee}', which fills a scalar field, where \
                                     only a literal may stand. Write the literal in its place \
                                     (esm-spec §9.6.3 constraint 5)"
                                ),
                            )
                        });
                    }
                    _ => {}
                }
            }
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
                match obj_get(bindings, param).and_then(as_name) {
                    Some(symbol) if is_param(symbol) => capture(Some(symbol), name, definition),
                    Some(symbol) if symbol == name => capture(None, name, definition),
                    _ => {}
                }
            }
        });
        out
    }
}

/// The `bindings` entries of a reference.
pub(super) fn bindings_of(call: &[(String, Sv)]) -> &[(String, Sv)] {
    match obj_get(call, "bindings").map(|b| &**b) {
        Some(SNode::Obj(bindings)) => bindings,
        _ => &[],
    }
}

/// The `params` of a definition.
pub(super) fn params_of(decl: &[(String, Sv)]) -> HashSet<String> {
    match obj_get(decl, "params").map(|v| &**v) {
        Some(SNode::Arr(params)) => params.iter().filter_map(as_name).cloned().collect(),
        _ => HashSet::new(),
    }
}

pub(super) fn as_name(node: &Sv) -> Option<&String> {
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
    for name in join_names(fields) {
        if !inner.contains(name) {
            out.insert(name.clone());
        }
    }
    each_child(fields, &mut |child| free_leaves(child, inner, out));
}

/// Call `f` on each expression the raw operator node `fields` holds.
pub(super) fn each_child(fields: &[(String, Sv)], f: &mut impl FnMut(&Sv)) {
    for (key, v) in fields {
        match (key.as_str(), &**v) {
            (
                "args" | "values" | "lower" | "upper" | "expr" | "filter" | "key",
                SNode::Arr(items),
            ) => items.iter().for_each(&mut *f),
            ("args" | "values" | "lower" | "upper" | "expr" | "filter" | "key", _) => f(v),
            ("bindings", SNode::Obj(entries)) => entries.iter().for_each(|(_, c)| f(c)),
            // An entry is an index-set reference (no reads) or a list of bounds.
            ("ranges", SNode::Obj(entries)) => {
                for (_, range) in entries {
                    if let SNode::Arr(bounds) = &**range {
                        bounds.iter().for_each(&mut *f);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The names the `join` clauses of a raw operator node read: the key columns of
/// each `on` and the envelope factors of each `overlap`. A clause's `syms` are
/// binders.
pub(super) fn join_names(fields: &[(String, Sv)]) -> Vec<&String> {
    let Some(SNode::Arr(clauses)) = obj_get(fields, "join").map(|v| &**v) else {
        return Vec::new();
    };
    let mut lists: Vec<&Sv> = Vec::new();
    for clause in clauses {
        let SNode::Obj(clause) = &**clause else {
            continue;
        };
        if let Some(SNode::Arr(pairs)) = obj_get(clause, "on").map(|v| &**v) {
            lists.extend(pairs);
        }
        if let Some(SNode::Obj(overlap)) = obj_get(clause, "overlap").map(|v| &**v) {
            lists.extend(obj_get(overlap, "src_env"));
            lists.extend(obj_get(overlap, "tgt_env"));
        }
    }
    let names = lists.into_iter().filter_map(|list| match &**list {
        SNode::Arr(names) => Some(names),
        _ => None,
    });
    names.flatten().filter_map(as_name).collect()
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
