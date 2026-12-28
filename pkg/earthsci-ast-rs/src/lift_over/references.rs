//! References in an equation read per cell (esm-spec §6.4, "Axes of `_var`").
//!
//! A reference stays one. The definition it names is lifted once for the added
//! axes and the shapes of its arguments, and every equation that needs that
//! reading references the lifted definition, `<name>__lift`. Its parameters are
//! the authored ones and the coordinates of the cell. A definition whose body
//! reads the same at the cell as it stands is not copied: the reference keeps
//! its name, with its arguments read at the cell.

use super::*;
use crate::operator_refs::{OperatorRegistry, specialize_body};
use indexmap::IndexMap;
use std::cell::RefCell;

/// Marks a name of this module that is no name of a document.
const PRIVATE: char = '\u{1}';

/// The definitions that the equations of operator models reference, and those
/// lifted from them.
#[derive(Clone, Default)]
pub(crate) struct LiftedDefinitions {
    /// Every definition referenced, for the index sets and numbers its
    /// references bind to parameters that spell a range or a region: those
    /// decide how the body is read. In the form shape inference reads.
    instances: Map<String, Value>,
    facts: HashMap<String, Facts>,
    /// No parameter of an instance stands where an index set does.
    name_params: HashMap<String, Vec<String>>,
    /// Every name the registry holds.
    taken: HashSet<String>,
    made: RefCell<Made>,
}

/// What the references of an instance need to know of its body, through the
/// definitions it references.
#[derive(Clone, Default)]
struct Facts {
    /// The definition's name, and what the instance binds.
    name: String,
    literals: Map<String, Value>,
    /// Whether an argument is part of the body, because it names a loop of it.
    joined: bool,
    /// The parameters read as arrays when the body gives one number, and when
    /// it gives an array.
    arrays: [HashSet<String>; 2],
    /// The names of other components that the body reads.
    outer: HashSet<String>,
    binders: HashSet<String>,
}

#[derive(Clone, Default)]
struct Made {
    calls: HashMap<Key, Option<Lifted>>,
    /// The definitions written for instances that an argument is part of.
    copies: HashMap<String, String>,
    definitions: IndexMap<String, Value>,
}

/// A lifted definition: its name, and the coordinates it takes.
#[derive(Clone)]
struct Lifted {
    name: String,
    params: HashSet<String>,
    coordinates: Vec<String>,
}

/// What an argument is to the body: an array on `shape`, held on `stored` when
/// it has added axes.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Argument {
    shape: Vec<String>,
    stored: Option<Vec<String>>,
    foreign: bool,
}

type Arguments = Vec<(String, Option<Argument>)>;

/// How a reference is read.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Reading {
    /// One number, at the result's own loops: for each the index set its range
    /// names, and for each axis its loop, when the position there is the loop.
    Value {
        own: Vec<Option<String>>,
        at: Vec<(String, Option<usize>)>,
    },
    /// One element of an array, at this many subscripts.
    Element(usize),
    /// An array over its own axes, at the cell.
    Array,
    /// The whole array, the added axes included.
    Whole {
        own: Vec<String>,
        stored: Vec<String>,
    },
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    instance: String,
    axes: Vec<String>,
    reading: Reading,
    arguments: Arguments,
}

fn is_reference(e: &Value) -> bool {
    op_of(e) == Some("apply_operator")
}

pub(super) fn bindings(o: &Map<String, Value>) -> impl Iterator<Item = (&String, &Value)> {
    o.get("bindings")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
}

/// `e` with `f` applied to every node below it, bindings included.
fn map_children(e: &Value, f: &mut impl FnMut(&Value) -> Value) -> Value {
    match e {
        Value::Array(items) => Value::Array(items.iter().map(f).collect()),
        Value::Object(node) => Value::Object(node.iter().map(|(k, v)| (k.clone(), f(v))).collect()),
        _ => e.clone(),
    }
}

impl LiftedDefinitions {
    /// The definitions made so far.
    pub(crate) fn made(&self) -> IndexMap<String, Value> {
        self.made.borrow().definitions.clone()
    }

    /// `e` with every reference naming its instance.
    pub(crate) fn resolve(
        &mut self,
        e: &Value,
        registry: &OperatorRegistry,
        index_sets: &Map<String, Value>,
    ) -> Value {
        if registry.is_empty() {
            return e.clone();
        }
        if self.taken.len() != registry.len() {
            self.taken = registry.iter().map(|(name, _)| name.clone()).collect();
        }
        self.resolve_in(e, &HashSet::new(), registry, index_sets)
    }

    fn resolve_in(
        &mut self,
        e: &Value,
        bound: &HashSet<String>,
        registry: &OperatorRegistry,
        index_sets: &Map<String, Value>,
    ) -> Value {
        let Value::Object(node) = e else {
            return map_children(e, &mut |x| self.resolve_in(x, bound, registry, index_sets));
        };
        let definition = (node.get("name").and_then(Value::as_str))
            .filter(|_| is_reference(e))
            .and_then(|name| registry.get(name));
        let Some(definition) = definition else {
            let mut inner = bound.clone();
            crate::binders::for_each_json_loop_binder(e, |_, name| {
                inner.insert(name.to_string());
            });
            inner.extend(integral_binder(node).map(str::to_string));
            return map_children(e, &mut |x| self.resolve_in(x, &inner, registry, index_sets));
        };
        let spelled = registry.instance_params(&definition.name);
        let mut literals = Map::new();
        let mut rest = Map::new();
        for (param, value) in bindings(node) {
            let literal = value.is_number()
                || (value.as_str())
                    .is_some_and(|n| index_sets.contains_key(n) && !bound.contains(n));
            if literal && spelled.contains(param) {
                literals.insert(param.clone(), value.clone());
            } else {
                let value = self.resolve_in(value, bound, registry, index_sets);
                rest.insert(param.clone(), value);
            }
        }
        literals.sort_keys();
        let mut instance = definition.name.clone();
        if !literals.is_empty() {
            instance = format!("{instance}{PRIVATE}{}", Value::Object(literals.clone()));
        }
        let written = bindings(node).filter(|(param, _)| rest.contains_key(*param));
        let written: Vec<(String, Value)> = written.map(|(p, v)| (p.clone(), v.clone())).collect();
        let params: Vec<String> = (definition.params.iter())
            .filter(|p| !literals.contains_key(*p))
            .cloned()
            .collect();
        let replaced: HashMap<String, Value> = literals.clone().into_iter().collect();
        if !self.facts.contains_key(&instance) {
            let body = specialize_body(&definition.raw["body"], &replaced);
            let facts = Facts {
                name: definition.name.clone(),
                literals,
                ..Facts::default()
            };
            self.add_instance(&instance, facts, &params, body, registry, index_sets);
        }

        // An argument that names a loop of the body is read inside that loop
        // (esm-spec §9.6.4), so it is part of the body: an instance of its own,
        // whose parameters are the other names of the argument.
        let binders = &self.facts[&instance].binders;
        let mut joined: Vec<(String, Value)> = written
            .into_iter()
            .filter(|(_, value)| !free_names(value).is_disjoint(binders))
            .collect();
        if !joined.is_empty() {
            joined.sort_by(|a, b| a.0.cmp(&b.0));
            let mut names = HashSet::new();
            (joined.iter()).for_each(|(_, value)| names.extend(free_names(value)));
            let mut params = params;
            params.retain(|p| joined.iter().all(|(joined, _)| joined != p));
            let mut used = names.clone();
            names_in(&definition.raw, &mut used);
            let mut replaced = replaced;
            for param in params.iter_mut().filter(|p| names.contains(*p)) {
                let mut fresh = format!("_{param}");
                while !used.insert(fresh.clone()) {
                    fresh.insert(0, '_');
                }
                if let Some(value) = rest.remove(param) {
                    rest.insert(fresh.clone(), value);
                }
                replaced.insert(std::mem::replace(param, fresh.clone()), json!(fresh));
            }
            for (param, value) in &joined {
                rest.remove(param);
                replaced.insert(param.clone(), value.clone());
            }
            let body = specialize_body(&definition.raw["body"], &replaced);
            let mut free: Vec<String> = free_names(&body)
                .into_iter()
                .filter(|n| names.contains(n))
                .collect();
            free.sort_unstable();
            rest.extend(free.iter().map(|n| (n.clone(), json!(n))));
            params.extend(free);
            instance = format!("{instance}{PRIVATE}{}", json!(joined));
            if !self.facts.contains_key(&instance) {
                let facts = Facts {
                    name: definition.name.clone(),
                    joined: true,
                    ..Facts::default()
                };
                self.add_instance(&instance, facts, &params, body, registry, index_sets);
            }
        }
        let mut out = node.clone();
        out.insert("name".to_string(), json!(instance));
        out.insert("bindings".to_string(), Value::Object(rest));
        Value::Object(out)
    }

    fn add_instance(
        &mut self,
        instance: &str,
        mut facts: Facts,
        params: &[String],
        body: Value,
        registry: &OperatorRegistry,
        index_sets: &Map<String, Value>,
    ) {
        let bound: HashSet<String> = params.iter().cloned().collect();
        let mut body = self.resolve_in(&body, &bound, registry, index_sets);
        if facts.joined {
            let mut used = bound.clone();
            names_in(&body, &mut used);
            distinct_loops(&mut body, &used, self.instances.len(), index_sets);
        }
        collect_nested_binders(&body, &mut facts.binders);
        self.note_references(&body, &mut facts);
        let mut names = HashSet::new();
        names_in(&body, &mut names);
        (facts.outer).extend(
            names
                .into_iter()
                .filter(|n| n.contains('.') && !bound.contains(n)),
        );
        for (whole, arrays) in facts.arrays.iter_mut().enumerate() {
            self.arrays(&body, whole == 1, arrays);
            arrays.retain(|name| bound.contains(name));
        }
        let definition = json!({"params": params, "body": body});
        self.name_params.insert(instance.to_string(), Vec::new());
        self.facts.insert(instance.to_string(), facts);
        self.instances.insert(instance.to_string(), definition);
    }

    fn note_references(&self, e: &Value, out: &mut Facts) {
        match e {
            Value::Array(items) => items.iter().for_each(|x| self.note_references(x, out)),
            Value::Object(node) => {
                if let Some(facts) = self.facts_of(node) {
                    out.outer.extend(facts.outer.iter().cloned());
                    out.binders.extend(facts.binders.iter().cloned());
                }
                node.values().for_each(|x| self.note_references(x, out));
            }
            _ => {}
        }
    }

    /// The names that `e` reads as arrays, `whole` when `e` is read as one.
    fn arrays(&self, e: &Value, whole: bool, out: &mut HashSet<String>) {
        let Value::Object(node) = e else {
            if whole && let Some(name) = e.as_str() {
                out.insert(name.to_string());
            }
            return;
        };
        let args = node.get("args").and_then(Value::as_array);
        let args = args.map_or(&[][..], Vec::as_slice);
        match op_of(e) {
            Some("apply_operator") => {
                let facts = self.facts_of(node);
                for (param, value) in bindings(node) {
                    let array = facts.is_some_and(|f| f.arrays[usize::from(whole)].contains(param));
                    self.arrays(value, array, out);
                }
                return;
            }
            Some("index") => {
                for (k, arg) in args.iter().enumerate() {
                    self.arrays(arg, k == 0, out);
                }
            }
            Some("faq" | "makearray" | "reshape" | "transpose" | "concat") => {
                args.iter().for_each(|arg| self.arrays(arg, true, out));
            }
            _ => args.iter().for_each(|arg| self.arrays(arg, whole, out)),
        }
        for field in VALUE_FIELDS.iter().filter(|field| **field != "args") {
            match node.get(*field) {
                Some(Value::Array(items)) => {
                    (items.iter()).for_each(|x| self.arrays(x, *field == "values", out));
                }
                Some(x) => self.arrays(x, false, out),
                None => {}
            }
        }
    }

    fn facts_of(&self, reference: &Map<String, Value>) -> Option<&Facts> {
        self.facts.get(reference.get("name")?.as_str()?)
    }

    /// `e` with every reference that still names an instance naming its
    /// definition again.
    pub(super) fn restore(&self, e: &Value) -> Value {
        let mut out = map_children(e, &mut |x| self.restore(x));
        if is_reference(e)
            && let Some(facts) = e.as_object().and_then(|node| self.facts_of(node))
        {
            let instance = e["name"].as_str().unwrap_or_default();
            if facts.joined {
                out["name"] = json!(self.copy(instance));
                return out;
            }
            out["name"] = json!(facts.name);
            for (param, value) in &facts.literals {
                out["bindings"][param] = value.clone();
            }
        }
        out
    }

    /// The definition of an instance that an argument is part of.
    fn copy(&self, instance: &str) -> String {
        if let Some(name) = self.made.borrow().copies.get(instance) {
            return name.clone();
        }
        let definition = &self.instances[instance];
        let body = self.restore(&definition["body"]);
        let mut made = self.made.borrow_mut();
        let name = self.unused_name(instance, &made);
        let definition = json!({"params": definition["params"], "body": body});
        made.definitions.insert(name.clone(), definition);
        made.copies.insert(instance.to_string(), name.clone());
        name
    }

    /// A name for a definition made from `instance`.
    fn unused_name(&self, instance: &str, made: &Made) -> String {
        let base = format!("{}__lift", self.facts[instance].name);
        let mut name = base.clone();
        let mut n = 1;
        while made.definitions.contains_key(&name) || self.taken.contains(&name) {
            n += 1;
            name = format!("{base}{n}");
        }
        name
    }

    /// Whether the reference `e` gives an array written as one, a `faq` with
    /// outputs or a `makearray`: that array, as authored.
    pub(super) fn array_body(&self, e: &Value) -> Option<&Map<String, Value>> {
        let mut e = &self.instances.get(e.get("name")?.as_str()?)?["body"];
        while is_reference(e) {
            e = &self.instances.get(e.get("name")?.as_str()?)?["body"];
        }
        let array = op_of(e) == Some("makearray") || e.as_object().is_some_and(|o| faq_rank(o) > 0);
        array.then(|| e.as_object()).flatten()
    }

    /// Add the definition lifted for `key`, whose body is `body`.
    fn add(
        &self,
        key: Key,
        params: &[String],
        coordinates: Vec<String>,
        mut body: Value,
        table: &Table<'_>,
    ) -> Lifted {
        let mut made = self.made.borrow_mut();
        let mut names = HashSet::new();
        names_in(&body, &mut names);
        // A binding is read where the parameter stands, so a loop of the body
        // may not have the name of one that a caller passes.
        distinct_loops(&mut body, &names, made.definitions.len(), table.index_sets);
        let name = self.unused_name(&key.instance, &made);
        names.clear();
        names_in(&body, &mut names);
        let params: Vec<&String> = (params.iter().chain(&coordinates))
            .filter(|p| names.contains(*p))
            .collect();
        let lifted = Lifted {
            name: name.clone(),
            params: params.iter().map(|p| (*p).clone()).collect(),
            coordinates: coordinates.clone(),
        };
        let definition = json!({"params": params, "body": body});
        made.definitions.insert(name, definition);
        made.calls.insert(key, Some(lifted.clone()));
        lifted
    }
}

/// Give every loop of `body` a name that no other definition has.
fn distinct_loops(
    body: &mut Value,
    used: &HashSet<String>,
    mut mark: usize,
    index_sets: &Map<String, Value>,
) {
    let mut loops = HashSet::new();
    collect_nested_binders(body, &mut loops);
    let mut loops: Vec<String> = loops.into_iter().collect();
    loops.sort_unstable();
    let fresh = |mark: usize, k: usize| format!("_l{mark}_{k}");
    while (0..loops.len()).any(|k| used.contains(&fresh(mark, k))) {
        mark += 1;
    }
    let rename = (loops.into_iter().enumerate())
        .map(|(k, name)| (name, json!(fresh(mark, k))))
        .collect();
    rename_colliding_binders(body, &rename, index_sets);
}

/// The names `e` reads that no loop of `e` binds.
fn free_names(e: &Value) -> HashSet<String> {
    fn visit(e: &Value, bound: &HashSet<String>, out: &mut HashSet<String>) {
        match e {
            Value::String(name) if !bound.contains(name) => {
                out.insert(name.clone());
            }
            Value::Array(items) => items.iter().for_each(|x| visit(x, bound, out)),
            Value::Object(node) => {
                let mut inner = bound.clone();
                crate::binders::for_each_json_loop_binder(e, |_, name| {
                    inner.insert(name.to_string());
                });
                inner.extend(integral_binder(node).map(str::to_string));
                let fields = VALUE_FIELDS.iter().filter_map(|field| node.get(*field));
                let ranges = node.get("ranges").and_then(Value::as_object);
                let ranges = ranges.into_iter().flat_map(Map::values);
                let ranges = ranges.filter_map(|r| r.get("of").or(r.is_array().then_some(r)));
                (fields.chain(ranges)).for_each(|x| visit(x, &inner, out));
                bindings(node).for_each(|(_, x)| visit(x, &inner, out));
            }
            _ => {}
        }
    }
    let mut out = HashSet::new();
    visit(e, &HashSet::new(), &mut out);
    out
}

impl Lifted {
    /// The reference with `arguments` at `coordinates`.
    fn call(&self, arguments: Map<String, Value>, coordinates: Vec<Value>) -> Value {
        let coordinates = self.coordinates.iter().cloned().zip(coordinates);
        let bindings: Map<String, Value> = arguments
            .into_iter()
            .chain(coordinates)
            .filter(|(param, _)| self.params.contains(param))
            .collect();
        json!({"op": "apply_operator", "args": [], "name": self.name, "bindings": bindings})
    }
}

/// The parameters and the body of the instance that `o` names.
fn instance<'t>(
    table: &Table<'t>,
    o: &Map<String, Value>,
    what: &str,
) -> Result<(&'t LiftedDefinitions, &'t Facts, Vec<String>, &'t Value), DiagnosticError> {
    let name = o.get("name").and_then(Value::as_str).unwrap_or_default();
    table
        .definitions
        .and_then(|all| {
            let definition = all.instances.get(name)?;
            let params = definition["params"].as_array()?.iter();
            let params = params.filter_map(|p| p.as_str().map(str::to_string));
            Some((all, &all.facts[name], params.collect(), &definition["body"]))
        })
        .ok_or_else(|| {
            err(
                codes::LIFT_OVER_UNSUPPORTED,
                format!("lift_over: {what}: no definition '{name}' for a reference read per cell"),
            )
        })
}

/// `f` with the table of a body whose parameters are `arguments`: what an
/// equation of `table` reads by the name of another component, the body does
/// too.
fn in_body<T>(
    table: &Table<'_>,
    facts: &Facts,
    arguments: &Arguments,
    result: Option<(&str, &[String], &[String])>,
    f: impl FnOnce(&Table<'_>) -> T,
) -> T {
    let mut shapes = HashMap::new();
    let mut stored = HashMap::new();
    let mut foreign = HashSet::new();
    let outer = facts.outer.iter().filter_map(|name| {
        let shape = table.shapes.get(name)?.clone();
        let argument = Argument {
            shape,
            stored: table.stored(name).cloned(),
            foreign: table.is_foreign(name),
        };
        Some((name, argument))
    });
    let arguments = (arguments.iter()).filter_map(|(p, a)| Some((p, a.clone()?)));
    for (name, argument) in outer.chain(arguments) {
        if let Some(axes) = argument.stored {
            stored.insert(name.clone(), axes);
        }
        if argument.foreign {
            foreign.insert(name.clone());
        }
        shapes.insert(name.clone(), argument.shape);
    }
    if let Some((name, own, axes)) = result {
        shapes.insert(name.to_string(), own.to_vec());
        stored.insert(name.to_string(), axes.to_vec());
    }
    let placement = Placement {
        axes: axes_of(table),
        stored: &stored,
        foreign: &foreign,
        placeholder_rank: None,
    };
    f(&Table {
        vars: declared_vars(&shapes),
        shapes,
        index_sets: table.index_sets,
        lift_sizes: table.lift_sizes.clone(),
        placement: Some(placement),
        definitions: table.definitions,
    })
}

impl Cell<'_> {
    /// Whether `e` reads a variable with added axes.
    fn varies(&self, e: &Value, bound: &HashSet<String>) -> bool {
        match e {
            Value::String(n) => !bound.contains(n) && self.table.stored(n).is_some(),
            Value::Array(items) => items.iter().any(|x| self.varies(x, bound)),
            Value::Object(node) if is_reference(e) => {
                bindings(node).any(|(_, x)| self.varies(x, bound))
                    || (self.table.definitions)
                        .and_then(|all| all.facts_of(node))
                        .is_some_and(|f| f.outer.iter().any(|n| self.table.stored(n).is_some()))
            }
            Value::Object(node) => VALUE_FIELDS
                .iter()
                .filter_map(|field| node.get(*field))
                .any(|x| self.varies(x, bound)),
            _ => false,
        }
    }

    /// The axes of `e` read as an array; one that no index set names has a
    /// private name. Empty for a number.
    fn shape_of(&self, e: &Value, bound: &HashSet<String>) -> Vec<String> {
        let none = ShapeValue {
            axes: Some(Vec::new()),
            name: None,
            outputs: None,
        };
        let query = ShapeQuery {
            path: self.path,
            table: self.table,
            registry: (self.table.definitions).map(|all| (&all.instances, &all.name_params)),
            memo: Default::default(),
        };
        let params = bound.iter().map(|n| (n.clone(), none.clone())).collect();
        match query.read(e, &params, false).axes {
            Some(axes) if !axes.is_empty() => axes,
            _ => (0..self.array_rank(e, bound).unwrap_or(0))
                .map(|d| format!("{PRIVATE}{d}"))
                .collect(),
        }
    }

    /// The rank of the array a reference gives.
    pub(super) fn reference_rank(
        &self,
        o: &Map<String, Value>,
        bound: &HashSet<String>,
    ) -> Option<usize> {
        let (_, facts, _, body) = instance(self.table, o, self.what).ok()?;
        let arguments = bindings(o)
            .map(|(param, value)| {
                let shape = self.shape_of(value, bound);
                let argument = (!shape.is_empty()).then_some(Argument {
                    shape,
                    stored: None,
                    foreign: false,
                });
                (param.clone(), argument)
            })
            .collect();
        in_body(self.table, facts, &arguments, None, |table| {
            Cell { table, ..*self }.array_rank(body, &HashSet::new())
        })
    }

    /// Whether a reference reads the component.
    pub(super) fn reference_reads(&self, o: &Map<String, Value>, bound: &HashSet<String>) -> bool {
        bindings(o).any(|(_, value)| self.reads_component(value, bound))
            || (self.table.definitions)
                .and_then(|all| all.facts_of(o))
                .is_some_and(|f| f.outer.iter().any(|n| self.table.vars.contains_key(n)))
    }

    /// `value`, bound to a parameter that the body reads as an array, and what
    /// it is there. One that is the same array for a whole equation is passed
    /// for every cell at once; one that depends on a loop is read at the cell.
    fn array_argument(
        &self,
        value: &Value,
        bound: &HashSet<String>,
    ) -> Result<(Value, Option<Argument>), DiagnosticError> {
        if let Some(argument) = named_argument(self.table, value, bound) {
            return Ok((value.clone(), argument));
        }
        let shape = self.shape_of(value, bound);
        if shape.is_empty() {
            return Ok((self.rewrite(value, bound)?, None));
        }
        let mut names = HashSet::new();
        names_in(value, &mut names);
        let here = |name: &String| bound.contains(name) || self.own.contains(name);
        if !names.iter().any(here) {
            return whole_argument(self, value, shape, self.what);
        }
        let argument = Argument {
            shape,
            stored: None,
            foreign: false,
        };
        Ok((self.array_value(value, bound)?, Some(argument)))
    }

    /// A reference read as one number, at the loops of the result.
    pub(super) fn reference_value(
        &self,
        o: &Map<String, Value>,
        bound: &HashSet<String>,
    ) -> Result<Value, DiagnosticError> {
        if let Some(array) =
            (self.table.definitions).and_then(|all| all.array_body(&Value::Object(o.clone())))
            && array.contains_key("regions")
            && self.covered(array)
        {
            let coordinates = self.own.iter().map(|l| self.position(l)).collect();
            if let Some(read) = self.element_of_whole(o, coordinates, bound) {
                return Ok(read);
            }
        }
        let place = |axis: &String| {
            let read = &self.at[axis];
            let d = self.own.iter().position(|own| own == read)?;
            (self.position(read) == json!(read)).then_some(d)
        };
        let mut axes: Vec<&String> = self.at.keys().collect();
        axes.sort_unstable();
        let reading = Reading::Value {
            own: (self.own.iter())
                .map(|l| range_from(self.output_faq?, l))
                .collect(),
            at: axes.iter().map(|a| ((*a).clone(), place(a))).collect(),
        };
        let mut coordinates: Vec<Value> = self.own.iter().map(|l| self.position(l)).collect();
        coordinates.extend(axes.iter().map(|a| json!(self.at[*a])));
        self.read_reference(o, bound, reading, coordinates)
    }

    /// The element of a reference at `subs`.
    pub(super) fn reference_element(
        &self,
        o: &Map<String, Value>,
        subs: Vec<Value>,
        bound: &HashSet<String>,
    ) -> Result<Value, DiagnosticError> {
        if !self.varies(&Value::Object(o.clone()), bound) {
            return Ok(index_of(Value::Object(o.clone()), subs));
        }
        if let Some(read) = self.element_of_whole(o, subs.clone(), bound) {
            return Ok(read);
        }
        self.read_reference(o, bound, Reading::Element(subs.len()), subs)
    }

    /// Whether the regions of `array` reach the end of the result on every axis.
    fn covered(&self, array: &Map<String, Value>) -> bool {
        let regions = array["regions"].as_array().map_or(&[][..], Vec::as_slice);
        self.own.iter().enumerate().all(|(d, own)| {
            let end = regions
                .iter()
                .filter_map(|r| r.get(d)?.get(1)?.as_i64())
                .max();
            self.extent(own).is_some_and(|n| end >= Some(n))
        })
    }

    /// The element at `subs` of the array that a reference gives for every cell
    /// at once. That array reads no loop, so it is evaluated once and not for
    /// each element. `None` when an argument reads a loop, or when the array
    /// cannot be written for every cell.
    fn element_of_whole(
        &self,
        o: &Map<String, Value>,
        subs: Vec<Value>,
        bound: &HashSet<String>,
    ) -> Option<Value> {
        let all = self.table.definitions?;
        let array = all.array_body(&Value::Object(o.clone()))?;
        let mut names = HashSet::new();
        bindings(o).for_each(|(_, value)| names_in(value, &mut names));
        let rank = self.reference_rank(o, bound)?;
        if names
            .iter()
            .any(|n| bound.contains(n) || self.own.contains(n))
            || rank != subs.len()
        {
            return None;
        }
        let outputs = output_idx(array);
        let own: Vec<String> = (0..rank)
            .map(|d| {
                let read = |own: &String| self.at.iter().find(|(_, l)| *l == own);
                let axis = match outputs.get(d).filter(|_| outputs.len() == rank) {
                    Some(symbol) => range_from(array, symbol),
                    None => (self.own.get(d).filter(|_| rank == self.own.len()))
                        .and_then(read)
                        .map(|(axis, _)| axis.clone()),
                };
                axis.unwrap_or_else(|| format!("{PRIVATE}{d}"))
            })
            .collect();
        let stored: Vec<String> = own.iter().chain(axes_of(self.table)).cloned().collect();
        let whole = whole_reference(o, &own, &stored, self.table, self.what).ok()?;
        Some(index_of(whole, subs.into_iter().chain(self.qs())))
    }

    /// The array a reference gives, at the cell.
    pub(super) fn reference_array(
        &self,
        o: &Map<String, Value>,
        bound: &HashSet<String>,
    ) -> Result<Value, DiagnosticError> {
        if !self.varies(&Value::Object(o.clone()), bound) {
            return Ok(Value::Object(o.clone()));
        }
        self.read_reference(o, bound, Reading::Array, Vec::new())
    }

    fn read_reference(
        &self,
        o: &Map<String, Value>,
        bound: &HashSet<String>,
        reading: Reading,
        coordinates: Vec<Value>,
    ) -> Result<Value, DiagnosticError> {
        let (all, facts, params, body) = instance(self.table, o, self.what)?;
        let number = matches!(reading, Reading::Value { .. });
        let mut arguments = Arguments::new();
        let mut values = Map::new();
        for (param, value) in bindings(o) {
            let array = facts.arrays[usize::from(!number)].contains(param);
            let (value, argument) = if is_const_array(value) {
                (value.clone(), None)
            } else if array {
                self.array_argument(value, bound)?
            } else {
                (self.rewrite(value, bound)?, None)
            };
            arguments.push((param.clone(), argument));
            values.insert(param.clone(), value);
        }
        arguments.sort_by(|a, b| a.0.cmp(&b.0));
        let mut known = bound.clone();
        known.extend(
            self.own
                .iter()
                .chain(self.q)
                .chain(self.at.values())
                .cloned(),
        );
        let key = Key {
            instance: o["name"].as_str().unwrap_or_default().to_string(),
            axes: axes_of(self.table).to_vec(),
            reading,
            arguments,
        };
        // An argument read at the cell may name a loop of the equation that is
        // also one of the body.
        let mut names = HashSet::new();
        values
            .values()
            .for_each(|value| names_in(value, &mut names));
        let collides = names
            .intersection(&facts.binders)
            .any(|n| known.contains(n));

        let coordinates: Vec<Value> = self.qs().chain(coordinates).collect();
        let found = all.made.borrow().calls.get(&key).cloned();
        let lifted = match found {
            Some(Some(lifted)) => Some(lifted),
            Some(None) if !collides => None,
            _ => {
                let (formals, read) = self.read_body(facts, &params, body, &key)?;
                let read = all.restore(&read);
                if number && !collides && !facts.joined && read == all.restore(body) {
                    all.made.borrow_mut().calls.insert(key, None);
                    None
                } else {
                    Some(all.add(key, &params, formals, read, self.table))
                }
            }
        };
        Ok(match lifted {
            Some(lifted) => lifted.call(values, coordinates),
            None => {
                let mut out = o.clone();
                out.insert("bindings".to_string(), Value::Object(values));
                Value::Object(out)
            }
        })
    }

    /// The body of a definition read as `key` says, and the names it reads the
    /// coordinates by: those of the cell, then those of the reading.
    fn read_body(
        &self,
        facts: &Facts,
        params: &[String],
        body: &Value,
        key: &Key,
    ) -> Result<(Vec<String>, Value), DiagnosticError> {
        let mut used: HashSet<String> = params.iter().chain(&facts.binders).cloned().collect();
        names_in(body, &mut used);
        let count = match &key.reading {
            Reading::Value { own, at } => own.len() + at.len(),
            Reading::Element(n) => *n,
            Reading::Array | Reading::Whole { .. } => 0,
        };
        let formals = fresh_loops(&used, self.q.len() + count);
        let (q, rest) = formals.split_at(self.q.len());
        let mut at = HashMap::new();
        let mut within = Map::new();
        let mut own_loops: &[String] = &[];
        if let Reading::Value { own, at: axes } = &key.reading {
            let loops;
            (own_loops, loops) = rest.split_at(own.len());
            for ((axis, same), read) in axes.iter().zip(loops) {
                let read = same.map_or(read, |d| &own_loops[d]);
                at.insert(axis.clone(), read.clone());
            }
            for (axis, own) in own.iter().zip(own_loops) {
                if let Some(axis) = axis {
                    within.insert(own.clone(), from_range(axis));
                }
            }
        }
        let within = Map::from_iter([("ranges".to_string(), Value::Object(within))]);
        // What is one number in the body: a parameter that is no array here,
        // and a coordinate.
        let array = |p: &&String| key.arguments.iter().any(|(n, a)| n == *p && a.is_some());
        let bound: HashSet<String> = (params.iter().filter(|p| !array(p)))
            .chain(rest)
            .cloned()
            .collect();
        let read = in_body(self.table, facts, &key.arguments, None, |table| {
            let cell = Cell {
                table,
                path: &[],
                q,
                at: &at,
                own: own_loops,
                output_faq: Some(&within),
                equation: None,
                target: self.target,
                what: self.what,
            };
            match &key.reading {
                Reading::Element(_) => {
                    let subs = rest.iter().map(|l| json!(l));
                    cell.rewrite(&index_of(body.clone(), subs), &bound)
                }
                Reading::Array => cell.array_value(body, &bound),
                _ => cell.rewrite(body, &bound),
            }
        })?;
        Ok((formals, read))
    }
}

/// What `value` is when the body reads it by a parameter: known at once for a
/// name, and for an expression that reads nothing of the component.
fn named_argument(
    table: &Table<'_>,
    value: &Value,
    bound: &HashSet<String>,
) -> Option<Option<Argument>> {
    if is_const_array(value) || !(value.is_string() || value.is_object()) {
        return Some(None);
    }
    let name = value.as_str()?;
    if bound.contains(name) {
        return Some(None);
    }
    Some(table.shapes.get(name).map(|shape| Argument {
        shape: shape.clone(),
        stored: table.stored(name).cloned(),
        foreign: table.is_foreign(name),
    }))
}

/// The expression `value` of axes `shape`, which reads no loop, for every cell
/// at once.
fn whole_argument(
    cell: &Cell<'_>,
    value: &Value,
    shape: Vec<String>,
    what: &str,
) -> Result<(Value, Option<Argument>), DiagnosticError> {
    let table = cell.table;
    if !cell.varies(value, &HashSet::new()) {
        let argument = (!shape.is_empty()).then_some(Argument {
            shape,
            stored: None,
            foreign: false,
        });
        return Ok((value.clone(), argument));
    }
    let stored: Vec<String> = shape.iter().chain(axes_of(table)).cloned().collect();
    // Every name the equation reads, for the arguments of this one.
    let names = (table.shapes.iter()).map(|(name, shape)| {
        let argument = Argument {
            shape: shape.clone(),
            stored: table.stored(name).cloned(),
            foreign: table.is_foreign(name),
        };
        (name.clone(), Some(argument))
    });
    let result = format!("{PRIVATE}argument");
    let read = in_body(
        table,
        &Facts::default(),
        &names.collect(),
        Some((&result, &shape, &stored)),
        |table| whole(value, &result, table, what),
    )?;
    let argument = Argument {
        shape,
        stored: Some(stored),
        foreign: false,
    };
    Ok((read, Some(argument)))
}

/// The value of `target` when it is `e`.
fn whole(e: &Value, target: &str, table: &Table<'_>, what: &str) -> Result<Value, DiagnosticError> {
    let mut eq = json!({"lhs": target, "rhs": e});
    let env = BTreeMap::new();
    let host = LiftHost {
        index_sets: table.index_sets,
        env: &env,
    };
    lift_equation(&mut eq, &[], table, axes_of(table), &host, what)?;
    Ok(eq["rhs"].take())
}

/// The reference `o`, whose body is an array on `own`, as a reference to the
/// array for every cell, on `stored`.
pub(super) fn whole_reference(
    o: &Map<String, Value>,
    own: &[String],
    stored: &[String],
    table: &Table<'_>,
    what: &str,
) -> Result<Value, DiagnosticError> {
    let (all, facts, params, body) = instance(table, o, what)?;
    let (none, no_loops) = (HashMap::new(), HashSet::new());
    let cell = Cell {
        table,
        path: &[],
        q: &[],
        at: &none,
        own: &[],
        output_faq: None,
        equation: None,
        target: "",
        what,
    };
    let mut arguments = Arguments::new();
    let mut values = Map::new();
    for (param, value) in bindings(o) {
        let (value, argument) = match named_argument(table, value, &no_loops) {
            Some(argument) => (value.clone(), argument),
            None => whole_argument(&cell, value, cell.shape_of(value, &no_loops), what)?,
        };
        arguments.push((param.clone(), argument));
        values.insert(param.clone(), value);
    }
    arguments.sort_by(|a, b| a.0.cmp(&b.0));
    let key = Key {
        instance: o["name"].as_str().unwrap_or_default().to_string(),
        axes: axes_of(table).to_vec(),
        reading: Reading::Whole {
            own: own.to_vec(),
            stored: stored.to_vec(),
        },
        arguments,
    };
    let found = all.made.borrow().calls.get(&key).cloned().flatten();
    let lifted = match found {
        Some(lifted) => lifted,
        None => {
            let result = format!("{PRIVATE}result");
            let read = in_body(
                table,
                facts,
                &key.arguments,
                Some((&result, own, stored)),
                |table| whole(body, &result, table, what),
            )?;
            all.add(key, &params, Vec::new(), all.restore(&read), table)
        }
    };
    Ok(lifted.call(values, Vec::new()))
}
