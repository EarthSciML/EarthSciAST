//! Mount-edge lift of a shaped component over extra index sets
//! (`lift_over`, esm-spec §4.7 "Lifting a mounted component over index sets";
//! EarthSciAST issue #865).
//!
//! A column component written over `lev` (a PBL scheme, a microphysics
//! scheme) is mounted into a 3-D model whose fields run over `[x, y, lev]`.
//! The edge says `"lift_over": ["x", "y"]`, and the mounted component is
//! rewritten, once, at the edge, into the component that evaluates the column
//! independently in every `(x, y)` cell:
//!
//! * every variable of the component and of its subsystems gets the shape
//!   `H ++ shape(v)` (a scalar becomes `H`-shaped);
//! * every equation becomes a `faq` whose output runs over `H` (loop symbols
//!   `q`) followed by the variable's own axes (loop symbols `L`). Inside it,
//!   every read of a component variable is read at the cell: an `index(v, s…)`
//!   becomes `index(v, q…, s…)`, a bare scalar `v` becomes `index(v, q…)`, and
//!   a bare shaped `v` is gathered by index-set name at `(q…, L…)` (§4.3.4).
//!   Reductions, gathers and recurrences over the component's own axes keep
//!   their loops, so they stay inside one column.
//!
//! Nothing downstream changes: what leaves the edge is an ordinary component
//! over `H ++ S`, which flatten, both compilers and the integrator already
//! handle. The edge is consumed here and does not survive `parse → emit`.
//!
//! The component is lifted with its references EXPANDED (esm-spec §9.6.4 rule
//! 2: a reference denotes its expansion). A definition body reads its
//! array-role parameters through `index`, and after the lift a column array is
//! a slice of a larger one, which only the rewritten `index` can address.
//! An application the leaf relied on §9.6.11 to make elementwise expands to a
//! bare shaped read in a value position, and the lift gathers exactly that
//! read at the cell, which is the elementwise meaning.
//!
//! The equations of an operator model read for one state (esm-spec §6.4, "Axes
//! of `_var`") go through the same rewrite and keep their references:
//! `references` lifts each definition once.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Map, Value, json};

use crate::diagnostic::{DiagnosticError, codes, err};

mod references;
pub(crate) use references::LiftedDefinitions;

/// The mount-edge field.
pub(crate) const LIFT_OVER_KEY: &str = "lift_over";

/// Everything the rewrite needs to know about the mounting document.
pub(crate) struct LiftHost<'a> {
    /// The mounting document's own `index_sets`, as declared.
    pub index_sets: &'a Map<String, Value>,
    /// The mounting document's closed metaparameter environment.
    pub env: &'a BTreeMap<String, i64>,
}

/// Read and validate an edge's `lift_over`. `None` when absent.
pub(crate) fn read_axes(
    edge: &Map<String, Value>,
    noun: &str,
) -> Result<Option<Vec<String>>, DiagnosticError> {
    let Some(raw) = edge.get(LIFT_OVER_KEY) else {
        return Ok(None);
    };
    let bad = |why: &str| {
        err(
            codes::LIFT_OVER_INVALID,
            format!(
                "{noun}: `lift_over` {why} (esm-spec §4.7 \"Lifting a mounted component over index sets\")"
            ),
        )
    };
    let arr = raw
        .as_array()
        .ok_or_else(|| bad("must be an array of index-set names"))?;
    if arr.is_empty() {
        return Err(bad("must name at least one index set"));
    }
    let mut out: Vec<String> = Vec::with_capacity(arr.len());
    for a in arr {
        let s = a
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| bad("must hold only non-empty index-set names"))?;
        if out.iter().any(|o| o == s) {
            return Err(bad(&format!("names index set '{s}' twice")));
        }
        out.push(s.to_string());
    }
    Ok(Some(out))
}

/// One variable of the component, keyed by its path from the component root
/// (`v`, `sub.v`, `sub.inner.v`).
#[derive(Debug, Clone)]
struct VarInfo {
    /// The declared shape; `None` when the declaration has no `shape` key.
    declared: Option<Vec<String>>,
}

/// The variable table and the effective (declared or inferred) shapes.
pub(crate) struct Table<'a> {
    vars: HashMap<String, VarInfo>,
    shapes: HashMap<String, Vec<String>>,
    index_sets: &'a Map<String, Value>,
    /// Each lift axis with its size as a `makearray` bound, in `lift_over`
    /// order; `None` where an axis has none.
    lift_sizes: Option<Vec<(String, Value)>>,
    /// Where each name's array has the lift axes, for an operator model's
    /// equations read for one state (esm-spec §6.4, "Axes of `_var`"); `None`
    /// in a mounted component, where every variable has them in front.
    placement: Option<Placement<'a>>,
    /// The definitions that the equations reference, for equations that keep
    /// their references.
    definitions: Option<&'a LiftedDefinitions>,
}

/// Where the arrays that an operator model's equations read have the lift axes.
#[derive(Clone, Copy)]
pub(crate) struct Placement<'a> {
    /// The lift axes.
    pub axes: &'a [String],
    /// The axes of each name that has some of them, in the order its array has
    /// them. Every other name is read on its own axes.
    pub stored: &'a HashMap<String, Vec<String>>,
    /// Those of `stored` that another component declares. The component's shape
    /// leaves these axes out, so a gather, which has a subscript for every axis,
    /// stands as authored.
    pub foreign: &'a HashSet<String>,
    pub placeholder_rank: Option<usize>,
}

impl Table<'_> {
    /// Resolve `name`, read in the system at `path`, to a component variable
    /// key: the current system first, then each enclosing one.
    fn resolve(&self, path: &[String], name: &str) -> Option<String> {
        for i in (0..=path.len()).rev() {
            let key = if i == 0 {
                name.to_string()
            } else {
                format!("{}.{name}", path[..i].join("."))
            };
            if self.vars.contains_key(&key) {
                return Some(key);
            }
        }
        None
    }

    /// The axes of `key`'s array, when some are lift axes.
    fn stored(&self, key: &str) -> Option<&Vec<String>> {
        self.placement?.stored.get(key)
    }

    /// Whether `key` is an array of another component that has a lift axis.
    fn is_foreign(&self, key: &str) -> bool {
        self.placement.is_some_and(|p| p.foreign.contains(key))
    }

    /// One item for each axis of `key`'s lifted array, in its order, from one
    /// for each lift axis and one for each axis `key` has in the component.
    fn place<T>(
        &self,
        key: &str,
        lifted: impl IntoIterator<Item = T>,
        own: Vec<T>,
    ) -> Result<Vec<T>, String> {
        let Some(placement) = self.placement else {
            return Ok(lifted.into_iter().chain(own).collect());
        };
        let Some(stored) = placement.stored.get(key) else {
            return Ok(own);
        };
        let shape = self.shapes.get(key).map_or(&[][..], Vec::as_slice);
        if shape.len() != own.len() {
            return Err(format!(
                "'{key}' has the axes {shape:?} here, and is read with {}",
                own.len()
            ));
        }
        let mut left: Vec<(&String, T)> = (placement.axes.iter().zip(lifted))
            .chain(shape.iter().zip(own))
            .collect();
        stored
            .iter()
            .map(|axis| {
                let at = left.iter().position(|(a, _)| *a == axis);
                at.map(|at| left.remove(at).1)
                    .ok_or_else(|| format!("'{key}' has no axis '{axis}' here"))
            })
            .collect()
    }
}

/// The shape a raw model's `placeholder` declares for `_var`.
pub(crate) fn placeholder_shape(model: &Value) -> Option<Vec<&str>> {
    let shape = model.get("placeholder")?.get("shape")?.as_array()?;
    Some(shape.iter().filter_map(Value::as_str).collect())
}

fn collect_vars(sys: &Value, path: &mut Vec<String>, out: &mut HashMap<String, VarInfo>) {
    let Some(o) = sys.as_object() else { return };
    // `_var` has a declared shape here (esm-spec §6.4, "Axes of `_var`").
    if let Some(shape) = placeholder_shape(sys) {
        let mut key = path.clone();
        key.push("_var".to_string());
        let declared = Some(shape.iter().map(|a| a.to_string()).collect());
        out.insert(key.join("."), VarInfo { declared });
    }
    if let Some(vars) = o.get("variables").and_then(Value::as_object) {
        for (name, decl) in vars {
            let key = if path.is_empty() {
                name.clone()
            } else {
                format!("{}.{name}", path.join("."))
            };
            let declared = decl.get("shape").and_then(Value::as_array).map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(str::to_string))
                    .collect()
            });
            out.insert(key, VarInfo { declared });
        }
    }
    if let Some(species) = o.get("species").and_then(Value::as_object) {
        for name in species.keys() {
            let key = if path.is_empty() {
                name.clone()
            } else {
                format!("{}.{name}", path.join("."))
            };
            out.insert(key, VarInfo { declared: None });
        }
    }
    if let Some(subs) = o.get("subsystems").and_then(Value::as_object) {
        for (k, sub) in subs {
            path.push(k.clone());
            collect_vars(sub, path, out);
            path.pop();
        }
    }
}

/// The variable an equation's left-hand side defines, and how it is written.
#[derive(Clone, Copy, PartialEq)]
enum LhsKind {
    Name,
    IndexedName,
    Deriv,
    Ic,
}

fn lhs_target(lhs: &Value, rhs: &Value) -> Option<(String, LhsKind)> {
    match lhs {
        Value::String(s) => Some((s.clone(), LhsKind::Name)),
        Value::Object(o) => {
            let op = o.get("op")?.as_str()?;
            let args = o.get("args")?.as_array()?;
            let first = args.first()?.as_str()?;
            match op {
                "index" if args.len() > 1 && op_of(rhs) == Some("faq") => {
                    let outputs = rhs.get("output_idx")?.as_array()?;
                    (outputs.as_slice() == &args[1..] && outputs.iter().all(Value::is_string))
                        .then(|| (first.to_string(), LhsKind::IndexedName))
                }
                "D" if args.len() == 1
                    && o.get("wrt")
                        .and_then(Value::as_str)
                        .is_none_or(|w| w == "t") =>
                {
                    Some((first.to_string(), LhsKind::Deriv))
                }
                "ic" if args.len() == 1 => Some((first.to_string(), LhsKind::Ic)),
                _ => None,
            }
        }
        _ => None,
    }
}

fn op_of(v: &Value) -> Option<&str> {
    v.as_object()?.get("op")?.as_str()
}

/// A faq's output loop symbols (empty for a reduction).
pub(crate) fn output_idx(o: &Map<String, Value>) -> Vec<String> {
    o.get("output_idx")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The output rank of a FAQ, including literal singleton dimensions.
fn faq_rank(o: &Map<String, Value>) -> usize {
    if o.get("op").and_then(Value::as_str) != Some("faq") {
        return 0;
    }
    o.get("output_idx")
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

/// A `faq` region value of a `makearray` region `dims` (one bound pair per
/// axis of the variable), with one named output loop per axis. Which of the
/// region's axes the value covers is §4.3.2's rule, shared with the
/// evaluators ([`crate::types::region_value_cover`]): every axis in order
/// for a value of the region's rank (a literal output index counts), the
/// non-singleton axes in order for one of lower rank. An axis a named output
/// loop covers keeps it; any other axis — a literal output index, or a
/// singleton axis the value leaves out — gets a fresh loop over the region's
/// one position there, so the value is read at the cell on every axis
/// (§4.7, item 2) and its box is the region's.
fn cover_region(
    faq: &Map<String, Value>,
    dims: &[Value],
    fresh: &[String],
) -> Result<Map<String, Value>, String> {
    let entries: Vec<Value> = faq
        .get("output_idx")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let pair = |d: &Value| -> Option<(i64, i64)> {
        let b = d.as_array()?;
        Some((b.first()?.as_i64()?, b.get(1)?.as_i64()?))
    };
    let singleton: Vec<bool> = dims
        .iter()
        .map(|d| pair(d).is_some_and(|(lo, hi)| lo == hi))
        .collect();
    let covered = crate::types::region_value_cover(entries.len(), &singleton)?;
    let mut entry = entries.iter();
    let mut ranges = faq
        .get("ranges")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut out_idx = Vec::with_capacity(dims.len());
    for (d, dim) in dims.iter().enumerate() {
        let named = if covered[d] {
            entry.next().and_then(Value::as_str)
        } else {
            None
        };
        match named {
            Some(sym) => out_idx.push(json!(sym)),
            None => {
                if !singleton[d] {
                    return Err(format!(
                        "a literal output index fills axis {} of a region of more than one \
                         element there (§4.3.2)",
                        d + 1
                    ));
                }
                ranges.insert(fresh[d].clone(), dim.clone());
                out_idx.push(json!(fresh[d]));
            }
        }
    }
    let mut out = faq.clone();
    out.insert("output_idx".to_string(), Value::Array(out_idx));
    out.insert("ranges".to_string(), Value::Object(ranges));
    Ok(out)
}

/// The index set a `ranges` entry iterates, when it is `{"from": <set>}`.
fn range_from(o: &Map<String, Value>, sym: &str) -> Option<String> {
    o.get("ranges")?
        .get(sym)?
        .get("from")?
        .as_str()
        .map(str::to_string)
}

/// Every string and every `ranges` key in `v`: the names a fresh loop symbol
/// must avoid.
pub(crate) fn names_in(v: &Value, out: &mut HashSet<String>) {
    match v {
        Value::String(s) => {
            out.insert(s.clone());
        }
        Value::Array(a) => a.iter().for_each(|x| names_in(x, out)),
        Value::Object(o) => {
            for (k, x) in o {
                if k == "ranges"
                    && let Some(r) = x.as_object()
                {
                    out.extend(r.keys().cloned());
                }
                names_in(x, out);
            }
        }
        _ => {}
    }
}

/// `n` fresh loop symbols `_p0, _p1, …` (one more leading `_` until none is
/// a name the equation already uses), as esm-spec §9.6.11 names them.
fn fresh_loops(used: &HashSet<String>, n: usize) -> Vec<String> {
    let mut prefix = "_p".to_string();
    loop {
        let loops: Vec<String> = (0..n).map(|d| format!("{prefix}{d}")).collect();
        if loops.iter().all(|l| !used.contains(l)) {
            return loops;
        }
        prefix.insert(0, '_');
    }
}

fn index_of(base: Value, subs: impl IntoIterator<Item = Value>) -> Value {
    let mut args = vec![base];
    args.extend(subs);
    if args.len() == 1 {
        return args.remove(0);
    }
    json!({"op": "index", "args": args})
}

fn from_range(set: &str) -> Value {
    json!({"from": set})
}

fn add_offset(coordinate: Value, offset: i64) -> Value {
    if offset == 0 {
        coordinate
    } else {
        json!({"op": "+", "args": [coordinate, offset]})
    }
}

/// Is `e` a `const` whose value is an array?
fn is_const_array(e: &Value) -> bool {
    op_of(e) == Some("const") && e.get("value").is_some_and(Value::is_array)
}

/// An array-valued expression read at the cell ([`Cell::read_array`]).
enum ArrayRead {
    /// A component variable, read at the cell's lift coordinates.
    Variable(String),
    /// Any other array: the expression with the cell's inputs.
    Expr(Value),
}

/// The rewrite of one equation's right-hand side at the cell.
struct Cell<'a> {
    table: &'a Table<'a>,
    path: &'a [String],
    /// The loop symbols over the lift axes, in `lift_over` order.
    q: &'a [String],
    /// The loop symbol each of the result's own axes is read at.
    at: &'a HashMap<String, String>,
    /// The result's own axes' loop symbols, in shape order (for the positional
    /// reads of an anonymous `makearray`).
    own: &'a [String],
    output_faq: Option<&'a Map<String, Value>>,
    /// Equation target and LHS kind, for explicit gathers in the ordinary equation FAQ.
    /// Region fills do not use the bounds proof for masked scalar gathers.
    equation: Option<(&'a str, LhsKind)>,
    /// The variable the equation defines, whose axes the result has.
    target: &'a str,
    what: &'a str,
}

#[derive(Default)]
struct PointwiseProjection<'a> {
    frame: Option<&'a [String]>,
    has_gather: bool,
    may_change_rank: bool,
    may_fault_gather: bool,
}

impl Cell<'_> {
    fn fail(&self, why: String) -> DiagnosticError {
        err(
            codes::LIFT_OVER_UNSUPPORTED,
            format!("lift_over: {}: {why}", self.what),
        )
    }

    fn qs(&self) -> impl Iterator<Item = Value> + '_ {
        self.q.iter().map(|l| Value::String(l.clone()))
    }

    /// The subscripts that read `key` at the cell and at `own`.
    fn at_cell(&self, key: &str, own: Vec<Value>) -> Result<Vec<Value>, DiagnosticError> {
        self.table
            .place(key, self.qs(), own)
            .map_err(|why| self.fail(format!("cannot place a subscript: {why}")))
    }

    /// The output loops of a `faq` over the whole result, `own` its own ones.
    fn result_loops(&self, own: &[String]) -> Result<Vec<Value>, DiagnosticError> {
        self.at_cell(self.target, own.iter().map(|l| json!(l)).collect())
    }

    /// Whether the `index` arguments `args` read a lifted variable at the cell.
    fn reads_lifted(&self, args: &[Value]) -> bool {
        let at = |axis: &Value, sym: &String| axis.as_str() == Some(sym);
        let Some(placement) = self.table.placement else {
            return args
                .get(1..1 + self.q.len())
                .is_some_and(|axes| axes.iter().zip(self.q).all(|(a, sym)| at(a, sym)));
        };
        let key = args.first().and_then(Value::as_str);
        !self.q.is_empty()
            && key
                .and_then(|name| self.table.resolve(self.path, name))
                .is_some_and(|key| placement.stored.contains_key(&key))
            && (self.q.iter()).all(|sym| args[1..].iter().any(|a| at(a, sym)))
    }

    /// A component variable read bare, at the cell.
    fn gather(&self, written: &str, key: &str) -> Result<Value, DiagnosticError> {
        let shape = self.table.shapes.get(key).ok_or_else(|| {
            self.fail(format!("the shape of '{written}' could not be determined"))
        })?;
        let mut subs: Vec<Value> = Vec::with_capacity(shape.len());
        for axis in shape {
            let l = self.at.get(axis).ok_or_else(|| {
                self.fail(format!(
                    "'{written}' (shape {shape:?}) is read in a value position of an \
                     equation whose result is not shaped over index set '{axis}', so no \
                     cell of it is the one to read"
                ))
            })?;
            subs.push(Value::String(l.clone()));
        }
        let subs = self.at_cell(key, subs)?;
        Ok(index_of(Value::String(written.to_string()), subs))
    }

    fn rewrite(&self, e: &Value, bound: &HashSet<String>) -> Result<Value, DiagnosticError> {
        match e {
            Value::String(n) => {
                if bound.contains(n) {
                    return Ok(e.clone());
                }
                match self.table.resolve(self.path, n) {
                    Some(key) => self.gather(n, &key),
                    None => Ok(e.clone()),
                }
            }
            Value::Array(a) => Ok(Value::Array(
                a.iter()
                    .map(|x| self.rewrite(x, bound))
                    .collect::<Result<_, _>>()?,
            )),
            Value::Object(o) => match o.get("op").and_then(Value::as_str) {
                Some("index") => self.rewrite_index(o, bound),
                Some("faq") => self.rewrite_nested_faq(o, bound),
                Some("makearray") => self.rewrite_nested_makearray(o, bound),
                Some("const") if is_const_array(e) => Err(self.fail(
                    "an array constant is read in a value position, where the lifted equation \
                     computes one element and nothing says which"
                        .to_string(),
                )),
                Some("apply_operator") => self.reference_value(o, bound),
                Some(op @ ("reshape" | "transpose" | "concat")) => {
                    if self.reads_component(e, bound) {
                        Err(self.whole_array_op(op))
                    } else {
                        Ok(e.clone())
                    }
                }
                Some(op) => {
                    // An elementwise operator reads its operand at the cell;
                    // any other operator says itself how it reads an array.
                    let takes_whole =
                        op != "broadcast" && !crate::op_registry::is_scalar_operator(op);
                    let mut out = o.clone();
                    let mut inner;
                    let bound = if let Some(name) = integral_binder(o) {
                        inner = bound.clone();
                        inner.insert(name.to_string());
                        &inner
                    } else {
                        bound
                    };
                    for k in ["args", "expr", "filter", "key", "lower", "upper"] {
                        let Some(x) = o.get(k) else { continue };
                        let read = match x.as_array().filter(|_| takes_whole) {
                            Some(args) => Value::Array(
                                args.iter()
                                    .map(|a| {
                                        if is_const_array(a) {
                                            Ok(a.clone())
                                        } else {
                                            self.rewrite(a, bound)
                                        }
                                    })
                                    .collect::<Result<_, _>>()?,
                            ),
                            None => self.rewrite(x, bound)?,
                        };
                        out.insert(k.to_string(), read);
                    }
                    Ok(Value::Object(out))
                }
                None => Ok(e.clone()),
            },
            _ => Ok(e.clone()),
        }
    }

    /// Does `e` read a component variable outside a bound loop symbol?
    fn reads_component(&self, e: &Value, bound: &HashSet<String>) -> bool {
        match e {
            Value::String(n) => !bound.contains(n) && self.table.resolve(self.path, n).is_some(),
            Value::Array(a) => a.iter().any(|x| self.reads_component(x, bound)),
            Value::Object(o) if op_of(e) == Some("apply_operator") => {
                self.reference_reads(o, bound)
            }
            Value::Object(o) => o
                .iter()
                .filter(|(k, _)| !matches!(k.as_str(), "ranges" | "output_idx" | "op" | "wrt"))
                .any(|(_, x)| self.reads_component(x, bound)),
            _ => false,
        }
    }

    /// A `reshape`, `transpose` or `concat` of an array that reads the
    /// component. Read at the cell, its operand would read the enclosing lift
    /// loop, which a shape operation's operand may not; read over every column
    /// instead, its `shape`, `perm` or `axis` would have to be renumbered past
    /// the lift axes. Neither is this rule's.
    fn whole_array_op(&self, op: &str) -> DiagnosticError {
        self.fail(format!(
            "'{op}' consumes a whole array of the component, which has no per-column reading"
        ))
    }

    /// The rank of an array-valued expression over its own axes, when the
    /// expression is array-valued and its rank can be read (`None` for a
    /// scalar). A component variable's is its own shape's; an elementwise
    /// operation's is its operands' largest (§4.3.4 rule 2 pads the others).
    fn array_rank(&self, e: &Value, bound: &HashSet<String>) -> Option<usize> {
        match e {
            Value::String(n) if !bound.contains(n) => {
                let key = self.table.resolve(self.path, n)?;
                let shape = self.table.shapes.get(&key)?;
                (!shape.is_empty()).then_some(shape.len())
            }
            Value::Object(o) => {
                let args: &[Value] = o
                    .get("args")
                    .and_then(Value::as_array)
                    .map_or(&[], Vec::as_slice);
                match o.get("op").and_then(Value::as_str)? {
                    "faq" => (faq_rank(o) > 0).then(|| faq_rank(o)),
                    "makearray" => o
                        .get("regions")
                        .and_then(Value::as_array)
                        .and_then(|r| r.first())
                        .and_then(Value::as_array)
                        .map(Vec::len),
                    "index" => {
                        let rank = self.array_rank(args.first()?, bound)?;
                        rank.checked_sub(args.len() - 1).filter(|&r| r > 0)
                    }
                    "transpose" | "concat" => self.array_rank(args.first()?, bound),
                    "reshape" => o.get("shape").and_then(Value::as_array).map(Vec::len),
                    "const" => {
                        let mut value = o.get("value")?;
                        let mut rank = 0;
                        while let Some(items) = value.as_array() {
                            rank += 1;
                            value = items.first()?;
                        }
                        (rank > 0).then_some(rank)
                    }
                    "D" | "ic" | "Pre" => None,
                    "apply_operator" => self.reference_rank(o, bound),
                    _ => args.iter().filter_map(|a| self.array_rank(a, bound)).max(),
                }
            }
            _ => None,
        }
    }

    /// An array-valued expression that reads the component, read as an
    /// array at the cell (§4.7 item 2): the expression with this cell's
    /// inputs, over its own axes. A component variable is the variable
    /// itself, read by [`Cell::read_array`]'s caller at the cell's lift
    /// coordinates; an array-valued `faq` keeps its output loops with its
    /// body read at the cell; a `makearray` keeps its regions with each value
    /// read at the cell; any other operation keeps its op with each array
    /// operand read the same way and each scalar one read at the cell. A
    /// `reshape`, `transpose` or `concat` stays refused
    /// ([`Cell::whole_array_op`]).
    fn read_array(&self, e: &Value, bound: &HashSet<String>) -> Result<ArrayRead, DiagnosticError> {
        match e {
            Value::String(n)
                if !bound.contains(n) && self.table.resolve(self.path, n).is_some() =>
            {
                Ok(ArrayRead::Variable(n.clone()))
            }
            Value::Object(o) if self.reads_component(e, bound) => {
                match o.get("op").and_then(Value::as_str) {
                    Some("faq") if faq_rank(o) > 0 => Ok(ArrayRead::Expr(Value::Object(
                        self.rewrite_indexed_faq(o, bound)?,
                    ))),
                    Some("faq") => Ok(ArrayRead::Expr(self.rewrite(e, bound)?)),
                    Some("index") => Ok(ArrayRead::Expr(self.rewrite_index(o, bound)?)),
                    Some("apply_operator") => Ok(ArrayRead::Expr(self.reference_array(o, bound)?)),
                    Some(op @ ("reshape" | "transpose" | "concat")) => Err(self.whole_array_op(op)),
                    Some("makearray") => {
                        let mut out = o.clone();
                        let values = o
                            .get("values")
                            .and_then(Value::as_array)
                            .map(|vs| {
                                vs.iter()
                                    .map(|v| self.array_operand(v, bound))
                                    .collect::<Result<Vec<_>, _>>()
                            })
                            .transpose()?;
                        if let Some(values) = values {
                            out.insert("values".to_string(), Value::Array(values));
                        }
                        Ok(ArrayRead::Expr(Value::Object(out)))
                    }
                    Some(_) => {
                        let mut out = o.clone();
                        if let Some(args) = o.get("args").and_then(Value::as_array) {
                            let args = args
                                .iter()
                                .map(|a| self.array_operand(a, bound))
                                .collect::<Result<Vec<_>, _>>()?;
                            out.insert("args".to_string(), Value::Array(args));
                        }
                        Ok(ArrayRead::Expr(Value::Object(out)))
                    }
                    None => Ok(ArrayRead::Expr(e.clone())),
                }
            }
            _ => Ok(ArrayRead::Expr(e.clone())),
        }
    }

    /// [`Cell::read_array`] as a value: a component variable becomes the
    /// array over its own axes at the cell, a `faq` over its own index sets.
    fn array_value(&self, e: &Value, bound: &HashSet<String>) -> Result<Value, DiagnosticError> {
        match self.read_array(e, bound)? {
            ArrayRead::Expr(v) => Ok(v),
            ArrayRead::Variable(n) => {
                let key = self
                    .table
                    .resolve(self.path, &n)
                    .expect("a component variable");
                let shape = self.table.shapes.get(&key).ok_or_else(|| {
                    self.fail(format!("the shape of '{n}' could not be determined"))
                })?;
                let mut used = bound.clone();
                used.extend(self.q.iter().cloned());
                used.extend(self.own.iter().cloned());
                used.insert(n.clone());
                let loops = fresh_loops(&used, shape.len());
                let ranges: Map<String, Value> = loops
                    .iter()
                    .zip(shape)
                    .map(|(l, axis)| (l.clone(), from_range(axis)))
                    .collect();
                let subs = self.at_cell(&key, loops.iter().map(|l| json!(l)).collect())?;
                Ok(
                    json!({"op": "faq", "args": [], "output_idx": loops, "ranges": ranges,
                          "expr": index_of(json!(n), subs)}),
                )
            }
        }
    }

    /// An operand of an array read at the cell: an array one read as an
    /// array, a scalar one read at the cell.
    fn array_operand(&self, e: &Value, bound: &HashSet<String>) -> Result<Value, DiagnosticError> {
        if is_const_array(e) {
            Ok(e.clone())
        } else if self.array_rank(e, bound).is_some() {
            self.array_value(e, bound)
        } else {
            self.rewrite(e, bound)
        }
    }

    /// `index(E, s…)` at the cell is `E` with this cell's inputs, indexed by
    /// `s…` on `E`'s own axes (§4.7 item 2): `E` read by
    /// [`Cell::read_array`]. A component variable keeps the direct form
    /// `index(v, q…, s…)`.
    fn rewrite_index(
        &self,
        o: &Map<String, Value>,
        bound: &HashSet<String>,
    ) -> Result<Value, DiagnosticError> {
        let args = o
            .get("args")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let Some(base) = args.first() else {
            return Ok(Value::Object(o.clone()));
        };
        if let Some(distributed) = self.distribute_index(base, &args[1..], bound) {
            return self.rewrite(&distributed, bound);
        }
        if let Some(base) = self.place_region_values(base, &args[1..], bound)? {
            let mut out = o.clone();
            let mut new_args = vec![base];
            for s in &args[1..] {
                new_args.push(self.rewrite(s, bound)?);
            }
            out.insert("args".to_string(), Value::Array(new_args));
            return Ok(Value::Object(out));
        }
        let subs: Vec<Value> = args[1..]
            .iter()
            .map(|s| self.rewrite(s, bound))
            .collect::<Result<_, _>>()?;
        if let Some(o) = (base.as_object()).filter(|_| op_of(base) == Some("apply_operator")) {
            return self.reference_element(o, subs, bound);
        }
        let new_args = match self.read_array(base, bound)? {
            ArrayRead::Variable(n) => {
                let key = (self.table.resolve(self.path, &n)).expect("a component variable");
                let subs = if self.table.is_foreign(&key) {
                    subs
                } else {
                    let mut subs = subs;
                    if key == crate::flatten::VAR_PLACEHOLDER
                        && self.table.placement.and_then(|p| p.placeholder_rank) == Some(subs.len())
                    {
                        for axis in &self.table.shapes[&key][subs.len()..] {
                            let coord = self.at.get(axis).ok_or_else(|| {
                                self.fail(format!(
                                    "cannot read '_var' without a result loop over '{axis}'"
                                ))
                            })?;
                            subs.push(Value::String(coord.clone()));
                        }
                    }
                    self.at_cell(&key, subs)?
                };
                [Value::String(n)].into_iter().chain(subs).collect()
            }
            ArrayRead::Expr(v) => [v].into_iter().chain(subs).collect::<Vec<_>>(),
        };
        let mut out = o.clone();
        out.insert("args".to_string(), Value::Array(new_args));
        Ok(Value::Object(out))
    }

    /// Distribute a full gather over a common named axis frame, keeping the
    /// computed array's zero ghost when the subscripts may leave that frame.
    fn distribute_index(
        &self,
        base: &Value,
        subs: &[Value],
        bound: &HashSet<String>,
    ) -> Option<Value> {
        if subs.is_empty()
            || !op_of(base)
                .is_some_and(|op| op == "broadcast" || crate::op_registry::is_scalar_operator(op))
            || !self.reads_component(base, bound)
        {
            return None;
        }
        let mut projection = PointwiseProjection::default();
        let projected = self.project_pointwise(base, subs, bound, &mut projection, false)?;
        let axes = projection.frame?;
        // A scalar condition can choose a branch with a different rank.
        if projection.has_gather && projection.may_change_rank {
            return None;
        }
        if self.subscripts_in_bounds(axes, subs) {
            return Some(projected);
        }
        // A mask could skip a scalar operand's gather and suppress its fault.
        if projection.may_fault_gather {
            return None;
        }
        let regions: Vec<_> = axes
            .iter()
            .map(|axis| {
                let size = self.table.index_sets.get(axis)?.get("size")?.as_i64()?;
                Some([1, size])
            })
            .collect::<Option<_>>()?;
        // An index into this computed mask uses the original gather's rounding
        // and zero-ghost rules, without applying an operand's boundary policy.
        let mask = json!({"op": "makearray", "args": [], "regions": [regions], "values": [1]});
        let inside = index_of(mask, subs.iter().cloned());
        Some(json!({"op": "ifelse", "args": [inside, projected, 0]}))
    }

    fn subscripts_in_bounds(&self, axes: &[String], subs: &[Value]) -> bool {
        axes.iter().zip(subs).all(|(axis, sub)| {
            let Some(decl) = self.table.index_sets.get(axis) else {
                return false;
            };
            if decl.get("kind").and_then(Value::as_str) != Some("interval") {
                return false;
            }
            if let Some(index) = sub.as_i64() {
                return decl
                    .get("size")
                    .and_then(Value::as_i64)
                    .is_some_and(|size| (1..=size).contains(&index));
            }
            self.output_faq.is_some_and(|faq| {
                sub.as_str().is_some_and(|sym| {
                    self.own.iter().any(|own| own == sym)
                        && range_from(faq, sym).as_ref() == Some(axis)
                })
            })
        })
    }

    fn project_pointwise<'a>(
        &'a self,
        expr: &Value,
        subs: &[Value],
        bound: &HashSet<String>,
        projection: &mut PointwiseProjection<'a>,
        in_branch: bool,
    ) -> Option<Value> {
        match expr {
            Value::String(name) if !bound.contains(name) => {
                let key = self.table.resolve(self.path, name)?;
                let shape = self.table.shapes.get(&key)?.as_slice();
                if self.table.is_foreign(&key) {
                    return None;
                }
                if shape.is_empty() {
                    return Some(expr.clone());
                }
                if shape.len() != subs.len()
                    || projection.frame.is_some_and(|axes| axes != shape)
                    || !shape.iter().all(|axis| {
                        self.table
                            .index_sets
                            .get(axis)
                            .and_then(|decl| decl.get("kind"))
                            .and_then(Value::as_str)
                            == Some("interval")
                    })
                {
                    return None;
                }
                projection.frame = Some(shape);
                Some(index_of(expr.clone(), subs.iter().cloned()))
            }
            Value::String(_) | Value::Number(_) => Some(expr.clone()),
            Value::Object(node) => {
                let op = op_of(expr)?;
                let args = node.get("args")?.as_array()?;
                if op == "index" {
                    // Projection can skip a gather in an untaken arm.
                    if in_branch {
                        return None;
                    }
                    let (base, indices) = args.split_first()?;
                    // A full gather of a named array with scalar indices stays scalar.
                    let name = base.as_str().filter(|name| !bound.contains(*name))?;
                    let key = self.table.resolve(self.path, name)?;
                    let shape = self.table.shapes.get(&key)?;
                    if shape.is_empty() || shape.len() != indices.len() {
                        return None;
                    }
                    for index in indices {
                        self.project_pointwise(index, &[], bound, projection, false)?;
                    }
                    projection.has_gather = true;
                    // A derivative reads its target from the current state. A
                    // recurrence can fault even in bounds, before its cell exists.
                    projection.may_fault_gather |= !self.equation.is_some_and(|(target, kind)| {
                        (kind == LhsKind::Deriv || target != key)
                            && self.subscripts_in_bounds(shape, indices)
                    });
                    return Some(expr.clone());
                }
                let op = if op == "broadcast" {
                    node.get("fn")?.as_str()?
                } else {
                    op
                };
                if !crate::op_registry::is_scalar_operator(op) {
                    return None;
                }
                let conditional = !subs.is_empty() && op == "ifelse";
                if conditional && let [cond, yes, no] = args.as_slice() {
                    projection.may_change_rank |= self.array_rank(cond, bound).is_none()
                        && self.array_rank(yes, bound) != self.array_rank(no, bound);
                }
                let args = args
                    .iter()
                    .enumerate()
                    .map(|(i, arg)| {
                        self.project_pointwise(
                            arg,
                            subs,
                            bound,
                            projection,
                            in_branch || (conditional && i > 0),
                        )
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(json!({"op": op, "args": args}))
            }
            _ => None,
        }
    }

    /// `index(makearray(R, V), s…)` reading the component, with a region
    /// value that is an array: the same `makearray` with each array value
    /// replaced by its element at `s…`, placed in its region by §4.3.2's rule
    /// ([`Cell::gather_region_faq`]), and each other value read at the cell.
    /// Every value is then one number per cell, which is how the column
    /// alone evaluates it; an array value read at the cell over its own axes
    /// would read the enclosing lift loop inside a nested `faq`. Empty
    /// regions keep an inert fill. Projection requires integer bounds and a
    /// subscript for every region axis.
    fn place_region_values(
        &self,
        base: &Value,
        subs: &[Value],
        bound: &HashSet<String>,
    ) -> Result<Option<Value>, DiagnosticError> {
        let Some(o) = base.as_object() else {
            return Ok(None);
        };
        if op_of(base) != Some("makearray") || !self.reads_component(base, bound) {
            return Ok(None);
        }
        self.place_values(o, subs, bound, false)
    }

    /// [`Cell::place_region_values`] of a `makearray`. Without `always`,
    /// `None` where every value is one number per cell as it stands.
    fn place_values(
        &self,
        o: &Map<String, Value>,
        subs: &[Value],
        bound: &HashSet<String>,
        always: bool,
    ) -> Result<Option<Value>, DiagnosticError> {
        let regions = o.get("regions").and_then(Value::as_array);
        let values = o.get("values").and_then(Value::as_array);
        let (Some(regions), Some(values)) = (regions, values) else {
            return Ok(None);
        };
        if regions.len() != values.len() {
            return Ok(None);
        }
        let mut placed = Vec::with_capacity(values.len());
        let mut project = false;
        for (region, value) in regions.iter().zip(values) {
            let dims = region.as_array().map(Vec::as_slice).unwrap_or_default();
            if dims.len() != subs.len() {
                return Ok(None);
            }
            let mut bounds = Vec::with_capacity(dims.len());
            for d in dims {
                match d.as_array().map(Vec::as_slice) {
                    Some([lo, hi]) if lo.is_i64() && hi.is_i64() => {
                        bounds.push((lo.as_i64().unwrap(), hi.as_i64().unwrap()));
                    }
                    _ => return Ok(None),
                }
            }
            if crate::types::region_is_empty(bounds.iter().map(|&(lo, hi)| [lo, hi])) {
                placed.push((bounds, None));
            } else {
                project |= self.array_rank(value, bound).is_some();
                placed.push((bounds, Some(value)));
            }
        }
        if !always && !project && placed.iter().all(|(_, value)| value.is_some()) {
            return Ok(None);
        }
        let mut values = Vec::with_capacity(placed.len());
        for (bounds, value) in placed {
            let Some(value) = value else {
                values.push(json!(0.0));
                continue;
            };
            let rewritten = if let Some(rank) = self.array_rank(value, bound) {
                // Region values can be evaluated even when the gather selects
                // another region. Use a valid coordinate in every live region.
                let coordinates: Vec<_> = subs
                    .iter()
                    .zip(&bounds)
                    .map(|(sub, &(lo, hi))| {
                        if lo == hi {
                            return json!(lo);
                        }
                        let extent = sub
                            .as_str()
                            .filter(|sym| self.own.iter().any(|own| own == sym))
                            .and_then(|sym| range_from(self.output_faq?, sym))
                            .and_then(|axis| self.table.index_sets.get(&axis))
                            .and_then(|axis| axis.get("size"))
                            .and_then(Value::as_i64);
                        if lo == 1 && extent.is_some_and(|n| n <= hi) {
                            return sub.clone();
                        }
                        json!({"op": "max", "args": [lo, {"op": "min", "args": [hi, sub]}]})
                    })
                    .collect();
                if op_of(value) == Some("faq") {
                    self.gather_region_faq(
                        value.as_object().unwrap(),
                        &coordinates,
                        &bounds,
                        bound,
                    )?
                } else {
                    let relative = self.relative_coordinates(rank, coordinates, &bounds)?;
                    self.rewrite(&index_of(value.clone(), relative), bound)?
                }
            } else {
                self.rewrite(value, bound)?
            };
            values.push(rewritten);
        }
        let mut out = o.clone();
        out.insert("values".to_string(), Value::Array(values));
        Ok(Some(Value::Object(out)))
    }

    /// The loop symbols a faq binds, plus `bound`.
    fn with_ranges(o: &Map<String, Value>, bound: &HashSet<String>) -> HashSet<String> {
        let mut inner = bound.clone();
        if let Some(r) = o.get("ranges").and_then(Value::as_object) {
            inner.extend(r.keys().cloned());
        }
        inner.extend(output_idx(o));
        if let Some(name) = integral_binder(o) {
            inner.insert(name.to_string());
        }
        inner
    }

    /// Rewrite a faq's body fields under its own loop symbols.
    fn rewrite_faq_fields(
        &self,
        o: &Map<String, Value>,
        bound: &HashSet<String>,
    ) -> Result<Map<String, Value>, DiagnosticError> {
        let inner = Self::with_ranges(o, bound);
        let mut out = o.clone();
        // An input FAQ in the operand list denotes the same whole array as
        // the base of its `index` in the body. Keep its output loops and
        // rewrite its contents at this column. Named input arrays keep their
        // names: their indices, including the new host axes, live in `expr`.
        if let Some(inputs) = out.get_mut("args").and_then(Value::as_array_mut) {
            for input in inputs {
                if let Some(faq) = input.as_object().filter(|f| faq_rank(f) > 0) {
                    *input = Value::Object(self.rewrite_indexed_faq(faq, &inner)?);
                } else if op_of(input) == Some("apply_operator") {
                    *input = self.array_value(input, &inner)?;
                }
            }
        }
        for k in ["expr", "filter", "key"] {
            if let Some(x) = o.get(k) {
                out.insert(k.to_string(), self.rewrite(x, &inner)?);
            }
        }
        Ok(out)
    }

    fn rewrite_indexed_faq(
        &self,
        faq: &Map<String, Value>,
        bound: &HashSet<String>,
    ) -> Result<Map<String, Value>, DiagnosticError> {
        fn collect(value: &Value, cell: &Cell<'_>, inputs: &mut Vec<Value>) {
            match value {
                Value::Array(items) => {
                    for item in items {
                        collect(item, cell, inputs);
                    }
                }
                Value::Object(node) if op_of(value) != Some("faq") => {
                    if op_of(value) == Some("index")
                        && let Some(args) = node.get("args").and_then(Value::as_array)
                        && let Some(name @ Value::String(_)) = args.first()
                        && cell.reads_lifted(args)
                        && !inputs.contains(name)
                    {
                        inputs.push(name.clone());
                    }
                    for field in VALUE_FIELDS {
                        if let Some(child) = node.get(*field) {
                            collect(child, cell, inputs);
                        }
                    }
                }
                _ => {}
            }
        }

        let mut out = self.rewrite_faq_fields(faq, bound)?;
        let mut inputs = out
            .remove("args")
            .and_then(|value| match value {
                Value::Array(args) => Some(args),
                _ => None,
            })
            .unwrap_or_default();
        for field in ["expr", "filter", "key"] {
            if let Some(value) = out.get(field) {
                collect(value, self, &mut inputs);
            }
        }
        out.insert("args".into(), Value::Array(inputs));
        Ok(out)
    }

    /// A faq nested in the right-hand side. A reduction stays one, its body
    /// read at the cell. An array-valued faq (non-empty `output_idx`) in a
    /// value position is gathered at the cell: each output loop is renamed to
    /// the loop the result reads its axis at, and dropped.
    fn rewrite_nested_faq(
        &self,
        o: &Map<String, Value>,
        bound: &HashSet<String>,
    ) -> Result<Value, DiagnosticError> {
        let outs = output_idx(o);
        if outs.is_empty() {
            return Ok(Value::Object(self.rewrite_faq_fields(o, bound)?));
        }
        // A literal output index is a dimension too: positions count it.
        let rank = faq_rank(o);
        let positions = o
            .get("output_idx")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(d, e)| e.as_str().map(|_| d));
        let mut substitutions = HashMap::new();
        for (d, sym) in positions.zip(&outs) {
            let target = match range_from(o, sym) {
                Some(axis) => self.at.get(&axis).cloned(),
                None => self.own.get(d).cloned().filter(|_| rank == self.own.len()),
            };
            let target = target.ok_or_else(|| {
                self.fail(format!(
                    "an array-valued `faq` (output {outs:?}) in a value position has no \
                     axis the result is read at"
                ))
            })?;
            let mut coordinate = json!(target);
            if range_from(o, sym).is_none() {
                coordinate = self.inline_coordinate(o, sym, self.position(&target), 1)?;
            }
            substitutions.insert(sym.clone(), coordinate);
        }
        self.gather_faq(o, &substitutions, bound)
    }

    /// Anonymous operands use array positions even when the result's own
    /// loop is written as an interval starting away from one.
    fn position(&self, symbol: &str) -> Value {
        let coordinate = json!(symbol);
        let Some(bounds) = self
            .output_faq
            .and_then(|faq| faq.get("ranges"))
            .and_then(|ranges| ranges.get(symbol))
            .and_then(Value::as_array)
        else {
            return coordinate;
        };
        let Some(start) = bounds.first().and_then(Value::as_i64) else {
            return coordinate;
        };
        if bounds.len() == 3
            && let Some(step) = bounds[1].as_i64()
            && step != 1
        {
            return add_offset(
                json!({"op": "/", "args": [add_offset(coordinate, -start), step]}),
                1,
            );
        }
        add_offset(coordinate, 1 - start)
    }

    /// How many positions one of the result's own loops runs over, where the
    /// document says.
    fn extent(&self, symbol: &str) -> Option<i64> {
        let size = |axis: &str| self.table.index_sets.get(axis)?.get("size")?.as_i64();
        let range = (self.output_faq)
            .and_then(|faq| faq.get("ranges"))
            .and_then(|ranges| ranges.get(symbol));
        match range.and_then(Value::as_array).map(Vec::as_slice) {
            Some([lo, hi]) => Some(hi.as_i64()? - lo.as_i64()? + 1),
            Some([lo, step, hi]) => {
                let step = step.as_i64().filter(|&s| s != 0)?;
                Some((hi.as_i64()? - lo.as_i64()?) / step + 1)
            }
            _ => match range.and_then(|r| r.get("from")).and_then(Value::as_str) {
                Some(axis) => size(axis),
                None => size(self.at.iter().find(|(_, read)| *read == symbol)?.0),
            },
        }
    }

    fn inline_coordinate(
        &self,
        faq: &Map<String, Value>,
        symbol: &str,
        coordinate: Value,
        origin: i64,
    ) -> Result<Value, DiagnosticError> {
        let Some(range) = faq.get("ranges").and_then(|r| r.get(symbol)) else {
            return Ok(add_offset(coordinate, 1 - origin));
        };
        if range.get("from").is_some() {
            return Ok(add_offset(coordinate, 1 - origin));
        }
        let (start, step) = match range.as_array().map(Vec::as_slice) {
            Some([start, _]) => (start.as_i64(), Some(1)),
            Some([start, step, _]) => (start.as_i64(), step.as_i64()),
            _ => (None, None),
        };
        match (start, step) {
            (Some(start), Some(1)) => Ok(add_offset(coordinate, start - origin)),
            (Some(start), Some(step)) => Ok(add_offset(
                json!({"op": "*", "args": [add_offset(coordinate, -origin), step]}),
                start,
            )),
            _ => Err(self.fail(format!("unreadable range for FAQ output loop '{symbol}'"))),
        }
    }

    /// A `makearray` nested inside an expression, read at the cell. It is
    /// anonymous, so it is read positionally at the result's own loops (its
    /// rank must be the result's rank), and it stays one array: the cell's
    /// element is `index(makearray(R, V), s…)`, so neither the document nor
    /// the work at a cell grows with the number of regions a cell is not in.
    /// The array itself is lifted: each region gains the lift axes in front
    /// and each value its loops over them ([`Cell::lift_region_value`]). It
    /// then reads no enclosing loop, and is evaluated once, region by region.
    ///
    /// * One that reads nothing of the component is the same array in every
    ///   lifted cell and is read as it stands.
    /// * A value that reads an enclosing loop, or a lift axis without a size,
    ///   leaves no array to evaluate ahead of the cell. The `makearray` then
    ///   keeps its own regions, each value being its element at the cell
    ///   ([`Cell::place_region_values`]).
    fn rewrite_nested_makearray(
        &self,
        o: &Map<String, Value>,
        bound: &HashSet<String>,
    ) -> Result<Value, DiagnosticError> {
        let list = |k: &str| o.get(k).and_then(Value::as_array).map_or(&[][..], |a| a);
        let rank = self.own.len();
        let mut filled = Vec::with_capacity(list("regions").len());
        for (region, value) in list("regions").iter().zip(list("values")) {
            let dims = region.as_array().map(Vec::as_slice).unwrap_or_default();
            if dims.len() != rank {
                return Err(self.fail(format!(
                    "a nested `makearray` region of rank {} read where the result has rank {rank}",
                    dims.len()
                )));
            }
            let mut bounds = Vec::with_capacity(rank);
            for b in dims {
                let (lo, hi) = match b.as_array().map(Vec::as_slice) {
                    Some([lo, hi]) if lo.is_i64() && hi.is_i64() => {
                        (lo.as_i64().unwrap(), hi.as_i64().unwrap())
                    }
                    _ => {
                        return Err(self.fail(
                            "a nested `makearray` region bound is not an integer after the \
                             metaparameter fold"
                                .to_string(),
                        ));
                    }
                };
                bounds.push((lo, hi));
            }
            // An empty region holds no element and its value is never read
            // (§4.3.2).
            if !crate::types::region_is_empty(bounds.iter().map(|&(lo, hi)| [lo, hi])) {
                filled.push((bounds, value));
            }
        }
        let Some((_, last)) = filled.last() else {
            return Ok(json!(0.0));
        };
        if rank == 0 {
            return self.rewrite(last, bound);
        }
        // An element no region covers is 0. An array that ends before the
        // result does gets a first region of zeros over all of it, so that no
        // cell reads past its end.
        let zero = json!(0.0);
        let whole: Option<Vec<(i64, i64)>> = (self.own.iter())
            .map(|l| Some((1, self.extent(l)?)))
            .collect();
        if let Some(whole) = whole
            && (whole.iter().enumerate())
                .any(|(d, &(_, n))| filled.iter().all(|(bounds, _)| bounds[d].1 < n))
        {
            filled.insert(0, (whole, &zero));
        }
        // Positions are absolute (§4.3.2): the cell's position is its
        // coordinate.
        let coordinates: Vec<Value> = self
            .own
            .iter()
            .map(|loop_name| self.position(loop_name))
            .collect();
        let regions = |lift: &[Value]| -> Vec<Value> {
            let pair = |&(lo, hi): &(i64, i64)| json!([lo, hi]);
            (filled.iter())
                .map(|(b, _)| lift.iter().cloned().chain(b.iter().map(pair)).collect())
                .collect()
        };
        let mut out = o.clone();
        out.insert("regions".to_string(), Value::Array(regions(&[])));
        out.insert(
            "values".to_string(),
            filled.iter().map(|(_, v)| (*v).clone()).collect(),
        );
        let enclosing: HashMap<String, Value> = (bound.iter().chain(self.own))
            .map(|s| (s.clone(), Value::Null))
            .collect();
        let closed = (filled.iter()).all(|(_, v)| subst_syms(v, &enclosing) == **v);
        if closed && !(filled.iter()).any(|(_, v)| self.reads_component(v, &HashSet::new())) {
            return Ok(index_of(Value::Object(out), coordinates));
        }
        let Some(sizes) = self.table.lift_sizes.as_ref().filter(|_| closed) else {
            let placed = (self.place_values(&out, &coordinates, bound, true)?)
                .expect("folded regions of the result's rank");
            return Ok(index_of(placed, coordinates));
        };
        let lift: Vec<Value> = sizes.iter().map(|(_, n)| json!([1, n])).collect();
        out.insert("regions".to_string(), Value::Array(regions(&lift)));
        let mut used = bound.clone();
        for (_, v) in &filled {
            names_in(v, &mut used);
        }
        used.extend(self.own.iter().chain(self.q).cloned());
        let loops = fresh_loops(&used, rank);
        let values = (filled.iter())
            .map(|(bounds, v)| self.lift_region_value(v, bounds, sizes, &loops))
            .collect::<Result<_, _>>()?;
        out.insert("values".to_string(), Value::Array(values));
        Ok(index_of(
            Value::Object(out),
            self.qs().chain(coordinates).collect::<Vec<_>>(),
        ))
    }

    /// The value `v` of a region `bounds`, which reads no enclosing loop, over
    /// the lift axes and the region: a number as is; otherwise a `faq` over
    /// both whose body is `v` read at the cell. An array value is read at its
    /// element there, placed by §4.3.2's rule, and any other value is one
    /// number per lifted cell, the same across the region. The `faq` binds the
    /// lift loops' own names again, which hides the enclosing ones (§9.6.10).
    fn lift_region_value(
        &self,
        v: &Value,
        bounds: &[(i64, i64)],
        sizes: &[(String, Value)],
        loops: &[String],
    ) -> Result<Value, DiagnosticError> {
        if v.is_number() {
            return Ok(v.clone());
        }
        let mut at = HashMap::new();
        // The loops that stay within an axis of the component, which spares a
        // read there its bounds test.
        let mut within = Map::new();
        for ((l, own), &(lo, hi)) in loops.iter().zip(self.own).zip(bounds) {
            for (axis, _) in self.at.iter().filter(|(_, read)| *read == own) {
                at.insert(axis.clone(), l.clone());
                let size = self.table.index_sets.get(axis).and_then(|d| d.get("size"));
                if lo == 1 && size.and_then(Value::as_i64).is_some_and(|n| hi <= n) {
                    within.insert(l.clone(), from_range(axis));
                }
            }
        }
        let within = Map::from_iter([("ranges".to_string(), Value::Object(within))]);
        let cell = Cell {
            at: &at,
            own: loops,
            output_faq: Some(&within),
            equation: None,
            ..*self
        };
        let bound: HashSet<String> = loops.iter().cloned().collect();
        let coordinates: Vec<Value> = loops.iter().map(|l| json!(l)).collect();
        let body = match (v.as_object(), cell.array_rank(v, &bound)) {
            (Some(faq), Some(_)) if faq_rank(faq) > 0 => {
                cell.gather_region_faq(faq, &coordinates, bounds, &bound)?
            }
            (_, Some(rank)) => {
                let relative = cell.relative_coordinates(rank, coordinates, bounds)?;
                cell.rewrite(&index_of(v.clone(), relative), &bound)?
            }
            _ => cell.rewrite(v, &bound)?,
        };
        let mut ranges = Map::new();
        for (l, (axis, _)) in self.q.iter().zip(sizes) {
            ranges.insert(l.clone(), from_range(axis));
        }
        for (l, &(lo, hi)) in loops.iter().zip(bounds) {
            ranges.insert(l.clone(), json!([lo, hi]));
        }
        let outputs: Vec<&String> = self.q.iter().chain(loops).collect();
        Ok(json!({"op": "faq", "args": [], "output_idx": outputs, "ranges": ranges, "expr": body}))
    }

    /// The subscripts of an array value of rank `rank` at `coordinates` in the
    /// region `bounds` it fills: 1-based from the region's start, on the axes
    /// it covers (§4.3.2).
    fn relative_coordinates(
        &self,
        rank: usize,
        coordinates: Vec<Value>,
        bounds: &[(i64, i64)],
    ) -> Result<Vec<Value>, DiagnosticError> {
        let singleton: Vec<_> = bounds.iter().map(|(lo, hi)| lo == hi).collect();
        let covered =
            crate::types::region_value_cover(rank, &singleton).map_err(|why| self.fail(why))?;
        Ok(coordinates
            .into_iter()
            .zip(bounds)
            .zip(covered)
            .filter(|(_, covered)| *covered)
            .map(|((coordinate, &(lo, _)), _)| add_offset(coordinate, 1 - lo))
            .collect())
    }

    /// An array-valued `faq` filling a nested `makearray` region whose first
    /// element is at `starts`, read at the cell: output loop `d` is the cell's
    /// own loop shifted by the faq range's start minus the region's.
    fn gather_region_faq(
        &self,
        o: &Map<String, Value>,
        coordinates: &[Value],
        bounds: &[(i64, i64)],
        bound: &HashSet<String>,
    ) -> Result<Value, DiagnosticError> {
        let dims: Vec<Value> = bounds.iter().map(|&(lo, hi)| json!([lo, hi])).collect();
        let mut used = bound.clone();
        names_in(&Value::Object(o.clone()), &mut used);
        used.extend(self.own.iter().cloned());
        used.extend(self.q.iter().cloned());
        let fresh = fresh_loops(&used, dims.len());
        let o = &cover_region(o, &dims, &fresh).map_err(|why| self.fail(why))?;
        let outs = output_idx(o);
        let mut subst: HashMap<String, Value> = HashMap::new();
        for ((sym, coordinate), &(start, _)) in outs.iter().zip(coordinates).zip(bounds) {
            subst.insert(
                sym.clone(),
                self.inline_coordinate(o, sym, coordinate.clone(), start)?,
            );
        }
        self.gather_faq(o, &subst, bound)
    }

    fn gather_faq(
        &self,
        o: &Map<String, Value>,
        subst: &HashMap<String, Value>,
        bound: &HashSet<String>,
    ) -> Result<Value, DiagnosticError> {
        let mut stripped = o.clone();
        stripped.insert("output_idx".to_string(), Value::Array(vec![]));
        if let Some(Value::Object(r)) = stripped.get_mut("ranges") {
            r.retain(|sym, _| !subst.contains_key(sym));
        }
        // Keep the caller's coordinates free under the remaining reductions.
        let mut free = HashSet::new();
        for coordinate in subst.values() {
            names_in(coordinate, &mut free);
        }
        let mut stripped = Value::Object(stripped);
        let mut nested = HashSet::new();
        collect_nested_binders(&stripped, &mut nested);
        let mut collisions: Vec<_> = nested.intersection(&free).collect();
        if !collisions.is_empty() {
            collisions.sort_unstable();
            let mut used = bound.clone();
            names_in(&stripped, &mut used);
            used.extend(free.iter().cloned());
            used.extend(subst.keys().cloned());
            used.extend(self.own.iter().chain(self.q).cloned());
            let fresh = fresh_loops(&used, collisions.len());
            let rename = collisions
                .into_iter()
                .zip(fresh)
                .map(|(symbol, fresh)| (symbol.clone(), json!(fresh)))
                .collect();
            rename_colliding_binders(&mut stripped, &rename, self.table.index_sets);
        }
        let Value::Object(mut stripped) = stripped else {
            unreachable!();
        };
        if let Some(Value::Object(r)) = stripped.get_mut("ranges") {
            for range in r.values_mut() {
                *range = substitute_range(range, subst, self.table.index_sets)
                    .map_err(|reason| self.fail(reason))?;
            }
        }
        for k in ["args", "expr", "filter", "key"] {
            if let Some(x) = stripped.get(k).cloned() {
                stripped.insert(k.to_string(), subst_syms(&x, subst));
            }
        }
        let no_ranges = stripped
            .get("ranges")
            .and_then(Value::as_object)
            .is_none_or(Map::is_empty);
        let mut bound = bound.clone();
        bound.extend(self.own.iter().cloned());
        if no_ranges && !stripped.contains_key("filter") {
            let body = stripped.get("expr").cloned().unwrap_or(Value::Null);
            return self.rewrite(&body, &bound);
        }
        Ok(Value::Object(self.rewrite_faq_fields(&stripped, &bound)?))
    }
}

const VALUE_FIELDS: &[&str] = &["args", "expr", "filter", "key", "lower", "upper", "values"];

fn integral_binder(node: &Map<String, Value>) -> Option<&str> {
    if node.get("op").and_then(Value::as_str) == Some("integral") {
        node.get("var").and_then(Value::as_str)
    } else {
        None
    }
}

/// Substitute expression operands without crossing a loop binder.
fn subst_syms(e: &Value, sub: &HashMap<String, Value>) -> Value {
    match e {
        Value::String(s) => sub.get(s).cloned().unwrap_or_else(|| e.clone()),
        Value::Array(a) => Value::Array(a.iter().map(|x| subst_syms(x, sub)).collect()),
        Value::Object(o) => {
            let mut sub = sub.clone();
            crate::binders::for_each_json_loop_binder(e, |_, name| {
                sub.remove(name);
            });
            if let Some(name) = integral_binder(o) {
                sub.remove(name);
            }
            let mut out = o.clone();
            for &field in VALUE_FIELDS {
                if let Some(value) = out.get_mut(field) {
                    *value = subst_syms(value, &sub);
                }
            }
            if let Some(Value::Object(ranges)) = out.get_mut("ranges") {
                for range in ranges.values_mut() {
                    if let Ok(rewritten) = substitute_range(range, &sub, &Map::new()) {
                        *range = rewritten;
                    }
                }
            }
            if let Some(bindings) = bindings_of(&mut out) {
                for value in bindings.values_mut() {
                    *value = subst_syms(value, &sub);
                }
            }
            Value::Object(out)
        }
        _ => e.clone(),
    }
}

/// What a reference binds.
fn bindings_of(node: &mut Map<String, Value>) -> Option<&mut Map<String, Value>> {
    if node.get("op").and_then(Value::as_str) != Some("apply_operator") {
        return None;
    }
    node.get_mut("bindings")?.as_object_mut()
}

fn substitute_range(
    range: &Value,
    substitutions: &HashMap<String, Value>,
    index_sets: &Map<String, Value>,
) -> Result<Value, String> {
    if range.is_array() {
        return Ok(subst_syms(range, substitutions));
    }
    let declaration = range
        .get("from")
        .and_then(Value::as_str)
        .and_then(|axis| index_sets.get(axis))
        .filter(|decl| decl.get("kind").and_then(Value::as_str) == Some("ragged"));
    let parents = range
        .get("of")
        .or_else(|| declaration.and_then(|decl| decl.get("of")));
    let Some(parents) = parents else {
        return Ok(range.clone());
    };
    let updated = subst_syms(parents, substitutions);
    if !updated
        .as_array()
        .is_some_and(|values| values.iter().all(Value::is_string))
    {
        return Err("a dependent range parent must resolve to a loop name".to_string());
    }
    let mut out = range.clone();
    if updated != *parents {
        out["of"] = updated;
    }
    Ok(out)
}

fn collect_nested_binders(expr: &Value, binders: &mut HashSet<String>) {
    crate::binders::for_each_json_loop_binder(expr, |_, name| {
        binders.insert(name.to_string());
    });
    if let Some(node) = expr.as_object() {
        if let Some(name) = integral_binder(node) {
            binders.insert(name.to_string());
        }
        for field in VALUE_FIELDS {
            if let Some(value) = node.get(*field) {
                collect_nested_binders(value, binders);
            }
        }
        for (_, value) in references::bindings(node) {
            collect_nested_binders(value, binders);
        }
    } else if let Some(values) = expr.as_array() {
        for value in values {
            collect_nested_binders(value, binders);
        }
    }
}

fn freshen_faq_outputs(
    faq: &mut Map<String, Value>,
    fresh: &[String],
    index_sets: &Map<String, Value>,
) {
    let mut nested = HashSet::new();
    for field in ["args", "expr", "filter", "key"] {
        if let Some(value) = faq.get(field) {
            collect_nested_binders(value, &mut nested);
        }
    }
    let rename: HashMap<String, Value> = output_idx(faq)
        .into_iter()
        .zip(fresh)
        .filter(|(symbol, _)| nested.contains(symbol))
        .map(|(symbol, fresh)| (symbol, json!(fresh)))
        .collect();
    rename_node_binders(faq, &rename, index_sets);
}

fn rename_colliding_binders(
    expr: &mut Value,
    rename: &HashMap<String, Value>,
    index_sets: &Map<String, Value>,
) {
    let mut local = HashMap::new();
    let mut record = |name: &str| {
        if let Some(fresh) = rename.get(name) {
            local.insert(name.to_string(), fresh.clone());
        }
    };
    crate::binders::for_each_json_loop_binder(expr, |_, name| record(name));
    match expr {
        Value::Object(node) => {
            if let Some(name) = integral_binder(node) {
                record(name);
            }
            rename_node_binders(node, &local, index_sets);
            for field in VALUE_FIELDS {
                if let Some(value) = node.get_mut(*field) {
                    rename_colliding_binders(value, rename, index_sets);
                }
            }
            for value in bindings_of(node).into_iter().flat_map(Map::values_mut) {
                rename_colliding_binders(value, rename, index_sets);
            }
        }
        Value::Array(values) => {
            for value in values {
                rename_colliding_binders(value, rename, index_sets);
            }
        }
        _ => {}
    }
}

fn rename_node_binders(
    faq: &mut Map<String, Value>,
    rename: &HashMap<String, Value>,
    index_sets: &Map<String, Value>,
) {
    if rename.is_empty() {
        return;
    }
    if let Some(fresh) = integral_binder(faq).and_then(|name| rename.get(name)) {
        faq.insert("var".to_string(), fresh.clone());
    }
    for field in VALUE_FIELDS.iter().copied().chain(["output_idx"]) {
        if let Some(value) = faq.get_mut(field) {
            *value = subst_syms(value, rename);
        }
    }
    if let Some(Value::Object(ranges)) = faq.get_mut("ranges") {
        *ranges = std::mem::take(ranges)
            .into_iter()
            .map(|(symbol, range)| {
                let name = rename
                    .get(&symbol)
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or(symbol);
                let range = substitute_range(&range, rename, index_sets).unwrap_or(range);
                (name, range)
            })
            .collect();
    }
    if let Some(Value::Array(clauses)) = faq.get_mut("join") {
        for clause in clauses.iter_mut().filter_map(Value::as_object_mut) {
            for field in ["on", "syms"] {
                if let Some(value) = clause.get_mut(field) {
                    *value = subst_syms(value, rename);
                }
            }
            if let Some(Value::Object(overlap)) = clause.get_mut("overlap") {
                for field in ["src_env", "tgt_env"] {
                    if let Some(value) = overlap.get_mut(field) {
                        *value = subst_syms(value, rename);
                    }
                }
            }
        }
    }
}

/// The size of a lift axis as a `makearray` region bound: the folded integer
/// when the mounting document's environment folds it, else as declared.
fn axis_size(host: &LiftHost<'_>, axis: &str) -> Option<Value> {
    let decl = host.index_sets.get(axis)?;
    crate::template_imports::fold_mount_contribution(decl, host.env)
        .get("size")
        .cloned()
}

/// The last position along a lift axis: its size, or its count of members.
fn positions(host: &LiftHost<'_>, axis: &str) -> Option<Value> {
    axis_size(host, axis).or_else(|| {
        let members = host.index_sets.get(axis)?.get("members")?.as_array()?;
        Some(json!(members.len()))
    })
}

fn axis_size_int(host: &LiftHost<'_>, axis: &str) -> Option<i64> {
    axis_size(host, axis)?.as_i64()
}

/// Lift the component mounted at `edge`, in place, when the edge carries
/// `lift_over`. `leaf_index_sets` are the index sets the resolved (renamed) leaf
/// declares.
pub(crate) fn apply_mount_lift_over(
    component: &mut Value,
    edge: &Map<String, Value>,
    leaf_index_sets: &Map<String, Value>,
    host: &LiftHost<'_>,
    noun: &str,
    received_operators: &[String],
) -> Result<(), DiagnosticError> {
    let Some(axes) = read_axes(edge, noun)? else {
        return Ok(());
    };
    if component
        .get("reactions")
        .and_then(Value::as_array)
        .is_some_and(|r| !r.is_empty())
    {
        return Err(err(
            codes::LIFT_OVER_UNSUPPORTED,
            format!("{noun}: `lift_over` does not lift a reaction system's `reactions`"),
        ));
    }
    for a in &axes {
        if leaf_index_sets.contains_key(a) {
            return Err(own_axis(noun, a));
        }
    }

    // Expand every reference (esm-spec §9.6.4 rule 2) so that every read of a
    // component variable is visible to the rewrite.
    let operators = crate::lower_expression_templates::transform_operator_block(
        &component["operators"],
        received_operators,
    );
    let mut doc = json!({ "models": { "__lift_over": std::mem::take(component) } });
    crate::lower_expression_templates::expand(&mut doc)?;
    crate::lower_expression_templates::strip_template_origins(&mut doc);
    *component = doc["models"]["__lift_over"].take();
    if !operators.is_empty() {
        component["operators"] = Value::Object(operators);
    }

    let mut vars = HashMap::new();
    collect_vars(component, &mut Vec::new(), &mut vars);
    let mut table = Table {
        shapes: vars
            .iter()
            .filter_map(|(k, v)| v.declared.clone().map(|s| (k.clone(), s)))
            .collect(),
        vars,
        index_sets: leaf_index_sets,
        lift_sizes: axes
            .iter()
            .map(|a| Some((a.clone(), positions(host, a)?)))
            .collect(),
        placement: None,
        definitions: None,
    };
    infer_shapes(component, &mut table);
    // A variable with no declared shape and no array-valued definition is a
    // scalar.
    let keys: Vec<String> = table.vars.keys().cloned().collect();
    for k in keys {
        table.shapes.entry(k).or_default();
    }

    let mut path = Vec::new();
    refuse_events(component, &mut path, noun)?;
    lift_system(component, &mut path, &table, &axes, host, noun)?;
    Ok(())
}

/// What the lift refuses whatever form it takes, for a component kept as its
/// author wrote it ([`crate::lift_record`]): a lift axis the component runs
/// over, an event, and a `makearray` whose regions or region values fit no
/// placement of §4.3.2. Its `examples` do not cross the edge.
pub(crate) fn check_kept_component(
    component: &mut Value,
    axes: &[String],
    noun: &str,
) -> Result<(), DiagnosticError> {
    fn runs_over(v: &Value, axis: &str) -> bool {
        match v {
            Value::Array(a) => a.iter().any(|x| runs_over(x, axis)),
            Value::Object(o) => {
                o.get("from").and_then(Value::as_str) == Some(axis)
                    || o.get("shape")
                        .and_then(Value::as_array)
                        .is_some_and(|s| s.iter().any(|a| a.as_str() == Some(axis)))
                    || o.values().any(|x| runs_over(x, axis))
            }
            _ => false,
        }
    }
    for a in axes {
        if runs_over(component, a) {
            return Err(own_axis(noun, a));
        }
    }
    refuse_events(component, &mut Vec::new(), noun)?;
    check_regions(component, noun)
}

/// Refuse, in a system and its subsystems, a `makearray` region value of a
/// rank that covers its region neither way (§4.3.2), and a `makearray` read
/// elementwise whose regions have another rank than the result.
fn check_regions(sys: &Value, noun: &str) -> Result<(), DiagnosticError> {
    /// The first region value anywhere in `v` that does not fit its region.
    fn misfit(v: &Value) -> Option<String> {
        match v {
            Value::Array(a) => a.iter().find_map(misfit),
            Value::Object(o) => {
                if o.get("op").and_then(Value::as_str) == Some("makearray") {
                    let list = |k: &str| o.get(k).and_then(Value::as_array).into_iter().flatten();
                    for (region, value) in list("regions").zip(list("values")) {
                        let rank = value.as_object().map_or(0, faq_rank);
                        let Some(dims) = region.as_array().filter(|_| rank > 0) else {
                            continue;
                        };
                        let fold = |v: &Value| {
                            crate::template_imports::fold_mount_contribution(v, &BTreeMap::new())
                        };
                        let singleton: Vec<bool> = dims
                            .iter()
                            .map(|d| {
                                let bound = |i: usize| d.get(i).map(fold).and_then(|b| b.as_i64());
                                bound(0).is_some() && bound(0) == bound(1)
                            })
                            .collect();
                        if let Err(why) = crate::types::region_value_cover(rank, &singleton) {
                            return Some(why);
                        }
                    }
                }
                o.values().find_map(misfit)
            }
            _ => None,
        }
    }
    /// The first `makearray` that `e`, a value of rank `rank`, reads
    /// elementwise and that has another rank.
    fn other_rank(e: &Value, rank: usize) -> Option<usize> {
        let o = e.as_object()?;
        match o.get("op")?.as_str()? {
            "makearray" => o
                .get("regions")?
                .as_array()?
                .iter()
                .filter_map(|r| r.as_array().map(Vec::len))
                .find(|&r| r != rank),
            op if crate::op_registry::is_scalar_operator(op) => o
                .get("args")?
                .as_array()?
                .iter()
                .find_map(|a| other_rank(a, rank)),
            _ => None,
        }
    }
    let Some(o) = sys.as_object() else {
        return Ok(());
    };
    let list = |key: &str| o.get(key).and_then(Value::as_array).into_iter().flatten();
    for (i, reaction) in list("reactions").enumerate() {
        if let Some(why) = misfit(&reaction["rate"]) {
            return Err(err(
                codes::LIFT_OVER_UNSUPPORTED,
                format!("lift_over: {noun}, reaction {i} rate: {why}"),
            ));
        }
    }
    for eq in list("equations").chain(list("constraint_equations")) {
        let (lhs, rhs) = (&eq["lhs"], &eq["rhs"]);
        let refuse = |why: String| {
            err(
                codes::LIFT_OVER_UNSUPPORTED,
                format!(
                    "lift_over: {noun}, equation for {}: {why}",
                    serde_json::to_string(lhs).unwrap_or_default()
                ),
            )
        };
        if let Some(why) = misfit(lhs).or_else(|| misfit(rhs)) {
            return Err(refuse(why));
        }
        let faq = rhs.as_object().filter(|r| faq_rank(r) > 0);
        let declared = lhs_target(lhs, rhs)
            .and_then(|(name, _)| o.get("variables")?.get(&name)?.get("shape")?.as_array())
            .map(Vec::len);
        let result = match faq {
            Some(f) => Some((&rhs["expr"], faq_rank(f))),
            None => declared.map(|rank| (rhs, rank)),
        };
        if let Some((value, rank)) = result
            && let Some(found) = other_rank(value, rank)
        {
            return Err(refuse(format!(
                "a nested `makearray` region of rank {found} read where the result has rank {rank}"
            )));
        }
    }
    if let Some(why) = o.get("operators").and_then(misfit) {
        return Err(err(
            codes::LIFT_OVER_UNSUPPORTED,
            format!("lift_over: {noun}, a definition: {why}"),
        ));
    }
    for sub in o
        .get("subsystems")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        check_regions(sub.1, noun)?;
    }
    Ok(())
}

fn own_axis(noun: &str, axis: &str) -> DiagnosticError {
    err(
        codes::LIFT_OVER_INVALID,
        format!(
            "{noun}: `lift_over` names index set '{axis}', which the mounted component \
             already runs over; rename the component's axis at the edge \
             (`index_set_rename`) or lift over a different one"
        ),
    )
}

/// Refuse a system's events, and drop the blocks that do not cross a lifting
/// edge, in the system and its subsystems.
fn refuse_events(
    sys: &mut Value,
    path: &mut Vec<String>,
    noun: &str,
) -> Result<(), DiagnosticError> {
    let Some(o) = sys.as_object_mut() else {
        return Ok(());
    };
    // The leaf's own inline tests and examples assert column shapes; they do
    // not cross a lifting edge.
    o.remove("tests");
    o.remove("examples");
    for k in ["discrete_events", "continuous_events", "events"] {
        if o.get(k).is_some_and(|v| !v.is_null()) {
            return Err(err(
                codes::LIFT_OVER_UNSUPPORTED,
                format!(
                    "{noun}: `lift_over` does not lift `{k}` (system '{}')",
                    path.join(".")
                ),
            ));
        }
    }
    for (k, sub) in o
        .get_mut("subsystems")
        .and_then(Value::as_object_mut)
        .into_iter()
        .flatten()
    {
        path.push(k.clone());
        refuse_events(sub, path, noun)?;
        path.pop();
    }
    Ok(())
}

/// The shape of every model variable of a document, by scoped name, where
/// `known` gives the ones already decided: the declared shape, or the axes its
/// definition spans ([`infer_shapes`]).
pub(crate) fn document_shapes(
    document: &Value,
    known: &HashMap<String, Vec<String>>,
) -> HashMap<String, Vec<String>> {
    let root = json!({"subsystems": document.get("models")});
    let mut vars = HashMap::new();
    collect_vars(&root, &mut Vec::new(), &mut vars);
    let mut shapes: HashMap<String, Vec<String>> = vars
        .iter()
        .filter_map(|(k, v)| v.declared.clone().map(|s| (k.clone(), s)))
        .collect();
    shapes.extend(known.iter().map(|(k, v)| (k.clone(), v.clone())));
    let mut table = Table {
        shapes,
        vars,
        index_sets: &Map::new(),
        lift_sizes: None,
        placement: None,
        definitions: None,
    };
    infer_shapes(&root, &mut table);
    let names: Vec<String> = table.vars.keys().cloned().collect();
    for k in names {
        table.shapes.entry(k).or_default();
    }
    table.shapes
}

/// Infer the shape of each variable declared without one from its defining
/// equation (§4.3.4 "An undeclared result takes the union"), to a fixpoint.
fn infer_shapes(component: &Value, table: &mut Table<'_>) {
    fn eqs<'v>(sys: &'v Value, path: &mut Vec<String>, out: &mut Vec<(Vec<String>, &'v Value)>) {
        let Some(o) = sys.as_object() else { return };
        if let Some(es) = o.get("equations").and_then(Value::as_array) {
            for e in es {
                out.push((path.clone(), e));
            }
        }
        if let Some(subs) = o.get("subsystems").and_then(Value::as_object) {
            for (k, s) in subs {
                path.push(k.clone());
                eqs(s, path, out);
                path.pop();
            }
        }
    }
    let mut all = Vec::new();
    eqs(component, &mut Vec::new(), &mut all);
    let mut name_params = HashMap::new();
    for (path, _) in &all {
        if let Some(top) = path.first()
            && let Some(registry) = component["subsystems"][top]["operators"].as_object()
        {
            name_params.entry(top).or_insert_with(|| {
                crate::operator_refs::OperatorRegistry::from_json(registry).shape_name_params()
            });
        }
    }
    let sites: Vec<_> = all
        .iter()
        .filter_map(|(path, eq)| {
            let lhs = eq.get("lhs")?;
            let rhs = eq.get("rhs")?;
            let registry = path.first().and_then(|top| {
                Some((
                    component["subsystems"][top]["operators"].as_object()?,
                    &name_params[top],
                ))
            });
            // An indexed LHS defines a field when its indices are exactly
            // the RHS FAQ's outputs, including through a reference.
            let target = lhs_target(lhs, rhs).map(|(target, _)| target).or_else(|| {
                if op_of(lhs) != Some("index") || op_of(rhs) != Some("apply_operator") {
                    return None;
                }
                let args = lhs["args"].as_array()?;
                let result = ShapeQuery {
                    path,
                    table,
                    registry,
                    memo: Default::default(),
                }
                .read(rhs, &HashMap::new(), false);
                let outputs = result.outputs?;
                (args.len() > 1
                    && args[1..]
                        .iter()
                        .map(Value::as_str)
                        .eq(outputs.iter().map(|s| Some(s.as_str()))))
                .then(|| args[0].as_str().map(str::to_string))
                .flatten()
            })?;
            Some((path, rhs, registry, table.resolve(path, &target)?))
        })
        .collect();
    let defined: HashSet<_> = sites.iter().map(|(_, _, _, key)| key).collect();
    for name in table.vars.keys().filter(|name| !defined.contains(name)) {
        table.shapes.entry(name.clone()).or_default();
    }
    loop {
        let mut changed = false;
        for (path, rhs, registry, key) in &sites {
            if table.shapes.contains_key(key) {
                continue;
            }
            let query = ShapeQuery {
                path,
                table,
                registry: *registry,
                memo: Default::default(),
            };
            if let Some(axes) = query.read(rhs, &HashMap::new(), false).axes {
                table.shapes.insert(key.clone(), axes);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

/// What shape inference needs from a substituted binding. The name is also
/// needed when a definition uses that parameter as a FAQ index or range axis.
#[derive(Clone, PartialEq, Eq, Hash)]
struct ShapeValue {
    axes: Option<Vec<String>>,
    name: Option<String>,
    outputs: Option<Vec<String>>,
}

/// The definitions a component's references name, and the parameters of each
/// that stand in a literal position.
type ShapeRegistry<'a> = (&'a Map<String, Value>, &'a HashMap<String, Vec<String>>);

struct ShapeQuery<'a> {
    path: &'a [String],
    table: &'a Table<'a>,
    registry: Option<ShapeRegistry<'a>>,
    memo: crate::operator_refs::InstanceMemo<ShapeKey, ShapeValue>,
}

type ShapeKey = (bool, Vec<(String, ShapeValue)>);

impl ShapeQuery<'_> {
    fn read(
        &self,
        expr: &Value,
        params: &HashMap<String, ShapeValue>,
        want_name: bool,
    ) -> ShapeValue {
        let mut value = ShapeValue {
            axes: Some(Vec::new()),
            name: None,
            outputs: None,
        };
        if let Some(name) = expr.as_str() {
            if let Some(arg) = params.get(name) {
                value = arg.clone();
                if !want_name {
                    value.name = None;
                }
                return value;
            }
            if let Some(key) = self.table.resolve(self.path, name) {
                value.axes = self.table.shapes.get(&key).cloned();
            }
            value.name = want_name.then(|| name.to_string());
            return value;
        }
        let op = op_of(expr).and_then(|name| match params.get(name) {
            Some(arg) => arg.name.as_deref(),
            None => Some(name),
        });
        match op {
            Some("apply_operator") => {
                if let Some((registry, name_params)) = self.registry
                    && let Some(name) = expr["name"].as_str()
                    && let Some(def) = registry.get(name)
                {
                    let literal_params = &name_params[name];
                    let bindings: Vec<_> = expr["bindings"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(param, arg)| {
                            // A name matters in a literal position, or if the
                            // caller needs the bare name returned by an alias.
                            let keep_name = want_name || literal_params.contains(param);
                            (param.clone(), self.read(arg, params, keep_name))
                        })
                        .collect();
                    let key = (want_name, bindings);
                    return (*self.memo.get_or_compute(name, &key, || {
                        self.read(&def["body"], &key.1.iter().cloned().collect(), want_name)
                    }))
                    .clone();
                }
            }
            Some("faq") => {
                let obj = expr.as_object().expect("operator object");
                let outputs: Vec<_> = output_idx(obj)
                    .into_iter()
                    .filter_map(|sym| match params.get(&sym) {
                        Some(arg) => arg.name.clone(),
                        None => Some(sym),
                    })
                    .collect();
                value.axes = union_shape_axes(outputs.iter().map(|sym| {
                    let axis = range_from(obj, sym)?;
                    let axis = match params.get(&axis) {
                        Some(arg) => arg.name.clone()?,
                        None => axis,
                    };
                    Some(vec![axis])
                }));
                value.outputs = Some(outputs);
            }
            Some(op) if crate::op_registry::is_scalar_operator(op) || op == "broadcast" => {
                value.axes = union_shape_axes(
                    expr["args"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|arg| self.read(arg, params, false).axes),
                );
            }
            _ => {}
        }
        value
    }
}

fn union_shape_axes(shapes: impl IntoIterator<Item = Option<Vec<String>>>) -> Option<Vec<String>> {
    let mut axes = Vec::new();
    for shape in shapes {
        for axis in shape? {
            if !axes.contains(&axis) {
                axes.push(axis);
            }
        }
    }
    Some(axes)
}

/// `declared`, and the index sets that each name of `definitions` spans
/// (esm-spec §4.3.4).
pub(crate) fn spanned_shapes(
    declared: HashMap<String, Vec<String>>,
    definitions: &[(String, Value)],
) -> HashMap<String, Vec<String>> {
    let names = declared.keys().chain(definitions.iter().map(|(n, _)| n));
    let vars = names
        .map(|n| {
            let declared = declared.get(n).cloned();
            (n.clone(), VarInfo { declared })
        })
        .collect();
    let mut table = Table {
        vars,
        shapes: declared,
        index_sets: &Map::new(),
        lift_sizes: None,
        placement: None,
        definitions: None,
    };
    let equations: Vec<Value> = definitions
        .iter()
        .map(|(name, rhs)| json!({"lhs": name, "rhs": rhs}))
        .collect();
    infer_shapes(&json!({"equations": equations}), &mut table);
    table.shapes
}

/// The table of an operator model's equations read for one state (esm-spec
/// §6.4, "Axes of `_var`"): `shapes` are the axes of every name they read, less
/// the added ones.
pub(crate) fn state_table<'a>(
    shapes: HashMap<String, Vec<String>>,
    index_sets: &'a Map<String, Value>,
    placement: Placement<'a>,
    definitions: &'a LiftedDefinitions,
) -> Table<'a> {
    let env = BTreeMap::new();
    let host = LiftHost {
        index_sets,
        env: &env,
    };
    Table {
        vars: declared_vars(&shapes),
        shapes,
        index_sets,
        lift_sizes: (placement.axes.iter())
            .map(|a| Some((a.clone(), positions(&host, a)?)))
            .collect(),
        placement: Some(placement),
        definitions: Some(definitions),
    }
}

fn declared_vars(shapes: &HashMap<String, Vec<String>>) -> HashMap<String, VarInfo> {
    let declared = |(n, s): (&String, &Vec<String>)| {
        let declared = Some(s.clone());
        (n.clone(), VarInfo { declared })
    };
    shapes.iter().map(declared).collect()
}

/// The equation `eq` of an operator model, as [`LiftedDefinitions::resolve`]
/// gives it, read for the state of `table`. A derivative on the left side stays one of the whole array.
pub(crate) fn lift_for_state(
    eq: &mut Value,
    table: &Table<'_>,
    noun: &str,
) -> Result<(), DiagnosticError> {
    let env = BTreeMap::new();
    let host = LiftHost {
        index_sets: table.index_sets,
        env: &env,
    };
    let lhs = eq["lhs"].take();
    let derivative = |x: &Value| json!({"op": "D", "args": [x], "wrt": "t"});
    let cell = derivative_at_cell(&lhs);
    eq["lhs"] = if let Some((loops, name)) = cell {
        // One side per cell: the other gets the same loops.
        let ranges = |side: &Value, symbols: &[Value]| -> Vec<Value> {
            let range = |s: &Value| s.as_str().map(|s| side["ranges"][s].clone());
            symbols.iter().filter_map(range).collect()
        };
        let rhs = &mut eq["rhs"];
        match rhs.as_object().filter(|o| faq_rank(o) > 0) {
            None => {
                let body = rhs.take();
                *rhs = lhs.clone();
                rhs["expr"] = body;
            }
            Some(o) => {
                let outputs = o["output_idx"].as_array().map_or(&[][..], Vec::as_slice);
                if ranges(rhs, outputs) != ranges(&lhs, loops) {
                    return Err(err(
                        codes::LIFT_OVER_UNSUPPORTED,
                        format!(
                            "lift_over: {noun}, equation for {lhs}: requires the loops of the \
                             left side on the right side"
                        ),
                    ));
                }
            }
        }
        derivative(name)
    } else if op_of(&lhs) == Some("D") {
        // Whatever the document calls time.
        derivative(&lhs["args"][0])
    } else {
        lhs.clone()
    };
    lift_equation(eq, &[], table, axes_of(table), &host, noun)?;
    if op_of(&lhs) == Some("D") {
        eq["lhs"] = lhs;
    } else if cell.is_some()
        && let Some(wrt) = lhs["expr"].get("wrt")
    {
        eq["lhs"]["expr"]["wrt"] = wrt.clone();
    }
    if let Some(definitions) = table.definitions {
        *eq = definitions.restore(eq);
    }
    Ok(())
}

fn axes_of<'a>(table: &Table<'a>) -> &'a [String] {
    table.placement.map_or(&[], |p| p.axes)
}

/// The output loops and the name `x` of the left side `faq(D(index(x, i…)); i…)`.
fn derivative_at_cell(lhs: &Value) -> Option<(&[Value], &Value)> {
    let body = (op_of(lhs) == Some("faq")).then(|| &lhs["expr"])?;
    let read = (op_of(body) == Some("D")).then(|| &body["args"][0])?;
    let (name, subscripts) = (op_of(read) == Some("index"))
        .then(|| read["args"].as_array()?.split_first())
        .flatten()?;
    (lhs["output_idx"].as_array()?.as_slice() == subscripts).then_some((subscripts, name))
}

/// The array default `value` of a variable with `own` axes, with a copy for each
/// cell of `axes`, which come after them. `Err` names an axis without a folded
/// size.
pub(crate) fn replicate_default<'x>(
    value: crate::types::InlineValue,
    own: usize,
    axes: &'x [String],
    index_sets: &Map<String, Value>,
) -> Result<crate::types::InlineValue, &'x str> {
    use crate::types::InlineValue;
    fn each(value: InlineValue, depth: usize, n: usize) -> InlineValue {
        match value {
            InlineValue::Array(items) if depth > 0 => {
                InlineValue::Array(items.into_iter().map(|v| each(v, depth - 1, n)).collect())
            }
            value => InlineValue::Array(vec![value; n]),
        }
    }
    if matches!(value, InlineValue::Scalar(_)) {
        return Ok(value);
    }
    let env = BTreeMap::new();
    let host = LiftHost {
        index_sets,
        env: &env,
    };
    axes.iter().rev().try_fold(value, |value, axis| {
        let n = axis_size_int(&host, axis).and_then(|n| usize::try_from(n).ok());
        Ok(each(value, own, n.ok_or(axis.as_str())?))
    })
}

fn lift_system(
    sys: &mut Value,
    path: &mut Vec<String>,
    table: &Table<'_>,
    axes: &[String],
    host: &LiftHost<'_>,
    noun: &str,
) -> Result<(), DiagnosticError> {
    let Some(o) = sys.as_object_mut() else {
        return Ok(());
    };
    if let Some(Value::Object(vars)) = o.get_mut("variables") {
        for (name, decl) in vars.iter_mut() {
            let key = if path.is_empty() {
                name.clone()
            } else {
                format!("{}.{name}", path.join("."))
            };
            let own = table.shapes.get(&key).cloned().unwrap_or_default();
            let Some(d) = decl.as_object_mut() else {
                continue;
            };
            let mut shape: Vec<Value> = axes.iter().map(|a| json!(a)).collect();
            shape.extend(own.iter().map(|a| json!(a)));
            d.insert("shape".to_string(), Value::Array(shape));
            if let Some(def) = d.get("default").filter(|v| v.is_array()).cloned() {
                let mut v = def;
                for a in axes.iter().rev() {
                    let n = axis_size_int(host, a).ok_or_else(|| {
                        err(
                            codes::LIFT_OVER_UNSUPPORTED,
                            format!(
                                "{noun}: `lift_over` cannot replicate the array default of \
                                 '{key}' over index set '{a}', whose size the mounting \
                                 document does not declare as a folded integer"
                            ),
                        )
                    })?;
                    v = Value::Array(vec![v; usize::try_from(n).unwrap_or(0)]);
                }
                d.insert("default".to_string(), v);
            }
        }
    }
    if let Some(Value::Array(shape)) = (o.get_mut("placeholder")).and_then(|p| p.get_mut("shape")) {
        shape.splice(0..0, axes.iter().map(|a| json!(a)));
    }
    if let Some(Value::Array(eqs)) = o.get_mut("equations") {
        for eq in eqs.iter_mut() {
            lift_equation(eq, path, table, axes, host, noun)?;
        }
    }
    if let Some(Value::Object(subs)) = o.get_mut("subsystems") {
        for (k, sub) in subs.iter_mut() {
            path.push(k.clone());
            lift_system(sub, path, table, axes, host, noun)?;
            path.pop();
        }
    }
    Ok(())
}

fn lift_equation(
    eq: &mut Value,
    path: &[String],
    table: &Table<'_>,
    axes: &[String],
    host: &LiftHost<'_>,
    noun: &str,
) -> Result<(), DiagnosticError> {
    let Some(eo) = eq.as_object_mut() else {
        return Ok(());
    };
    let lhs = eo.get("lhs").cloned().unwrap_or(Value::Null);
    let rhs = eo.get("rhs").cloned().unwrap_or(Value::Null);
    let what = format!(
        "{noun}, equation for {}",
        serde_json::to_string(&lhs).unwrap_or_default()
    );
    // The array that a reference on the right side stands for.
    let array = (op_of(&rhs) == Some("apply_operator"))
        .then(|| table.definitions?.array_body(&rhs))
        .flatten();
    let unsupported = |why: String| {
        err(
            codes::LIFT_OVER_UNSUPPORTED,
            format!("lift_over: {what}: {why}"),
        )
    };
    let read_as = array.map_or_else(|| rhs.clone(), |array| Value::Object(array.clone()));
    let (target, kind) = lhs_target(&lhs, &read_as).ok_or_else(|| {
        unsupported(
            "requires a variable, an identity indexed definition, `D(x)`, or `ic(x)`".to_string(),
        )
    })?;
    let key = table
        .resolve(path, &target)
        .ok_or_else(|| unsupported(format!("'{target}' is not a variable of the component")))?;
    let own_shape = table.shapes.get(&key).cloned().unwrap_or_default();

    let mut used = HashSet::new();
    names_in(&lhs, &mut used);
    names_in(&rhs, &mut used);
    let q = fresh_loops(&used, axes.len() + own_shape.len());
    let (q, fresh_own) = q.split_at(axes.len());

    let mut ranges = Map::new();
    for (l, a) in q.iter().zip(axes) {
        ranges.insert(l.clone(), from_range(a));
    }

    let top_out = rhs
        .as_object()
        .filter(|o| o.get("op").and_then(Value::as_str) == Some("faq"))
        .map(output_idx)
        .filter(|o| !o.is_empty());

    let (own_loops, new_rhs): (Vec<String>, Value) = if array.is_some() {
        let reference = rhs.as_object().expect("checked reference");
        let stored = table.stored(&key).unwrap_or(&own_shape);
        let value = references::whole_reference(reference, &own_shape, stored, table, &what)?;
        (Vec::new(), value)
    } else if let Some(outs) = top_out {
        // The right-hand side is already a faq over the variable's own axes:
        // its output gains the lift loops in front.
        let mut o = rhs.as_object().expect("checked faq").clone();
        if outs.len() != own_shape.len() {
            return Err(unsupported(format!(
                "the right-hand side `faq` has {} output indices for a variable of shape {own_shape:?}",
                outs.len()
            )));
        }
        freshen_faq_outputs(&mut o, fresh_own, table.index_sets);
        let outs = output_idx(&o);
        let mut at: HashMap<String, String> = HashMap::new();
        for (d, sym) in outs.iter().enumerate() {
            let axis = range_from(&o, sym).unwrap_or_else(|| own_shape[d].clone());
            at.insert(axis, sym.clone());
        }
        let cell = Cell {
            table,
            path,
            q,
            at: &at,
            own: &outs,
            output_faq: Some(&o),
            equation: Some((&key, kind)),
            target: &key,
            what: &what,
        };
        let mut out = cell.rewrite_faq_fields(&o, &HashSet::new())?;
        out.insert(
            "output_idx".to_string(),
            Value::Array(cell.result_loops(&outs)?),
        );
        let mut r = ranges.clone();
        if let Some(orig) = o.get("ranges").and_then(Value::as_object) {
            for (k, v) in orig {
                r.insert(k.clone(), v.clone());
            }
        }
        out.insert("ranges".to_string(), Value::Object(r));
        (outs, Value::Object(out))
    } else if op_of(&rhs) == Some("makearray") {
        (
            Vec::new(),
            lift_makearray(
                &rhs, path, table, axes, q, &key, &own_shape, fresh_own, host, &what,
            )?,
        )
    } else {
        let own: Vec<String> = fresh_own.to_vec();
        let mut at: HashMap<String, String> = HashMap::new();
        for (a, l) in own_shape.iter().zip(&own) {
            if at.insert(a.clone(), l.clone()).is_some() {
                return Err(unsupported(format!(
                    "index set '{a}' appears twice in the shape of '{target}'"
                )));
            }
        }
        let cell = Cell {
            table,
            path,
            q,
            at: &at,
            own: &own,
            output_faq: None,
            equation: None,
            target: &key,
            what: &what,
        };
        let body = cell.rewrite(&rhs, &HashSet::new())?;
        let mut r = ranges.clone();
        for (l, a) in own.iter().zip(&own_shape) {
            r.insert(l.clone(), from_range(a));
        }
        let idx = cell.result_loops(&own)?;
        (
            own.clone(),
            json!({"op": "faq", "args": [], "output_idx": idx, "ranges": Value::Object(r), "expr": body}),
        )
    };

    if kind == LhsKind::IndexedName {
        eo.insert("lhs".to_string(), json!(target));
    }
    // A whole makearray already supplies the entire derivative array. The
    // compiler's whole-array derivative path reads it at each state cell.
    if kind == LhsKind::Deriv && op_of(&rhs) != Some("makearray") && array.is_none() {
        // The pointwise lift's form (esm-libraries-spec §4.7.5): the derivative
        // of the cell, wrapped in the same faq.
        let rhs_ranges = new_rhs
            .get("ranges")
            .cloned()
            .unwrap_or_else(|| Value::Object(ranges.clone()));
        let own = own_loops.iter().map(|l| json!(l)).collect();
        let idx = (table.place(&key, q.iter().map(|l| json!(l)), own)).map_err(&unsupported)?;
        let cell = index_of(json!(target), idx.clone());
        let new_lhs = json!({
            "op": "faq", "args": [], "output_idx": idx, "ranges": rhs_ranges,
            "expr": {"op": "D", "args": [cell], "wrt": "t"}
        });
        eo.insert("lhs".to_string(), new_lhs);
    }
    eo.insert("rhs".to_string(), new_rhs);
    Ok(())
}

/// A `makearray` that is a whole right-hand side: each region gains the lift
/// axes in front, `[1, size]`, and each region value is read at the cell.
#[allow(clippy::too_many_arguments)]
fn lift_makearray(
    rhs: &Value,
    path: &[String],
    table: &Table<'_>,
    axes: &[String],
    q: &[String],
    target: &str,
    own_shape: &[String],
    fresh_own: &[String],
    host: &LiftHost<'_>,
    what: &str,
) -> Result<Value, DiagnosticError> {
    let fail = |why: String| {
        err(
            codes::LIFT_OVER_UNSUPPORTED,
            format!("lift_over: {what}: {why}"),
        )
    };
    let o = rhs.as_object().expect("makearray object");
    let mut lift_bounds: Vec<Value> = Vec::with_capacity(axes.len());
    for a in axes {
        let n = axis_size(host, a).ok_or_else(|| {
            fail(format!(
                "a `makearray` right-hand side needs the size of lift axis '{a}', which the \
                 mounting document does not declare"
            ))
        })?;
        lift_bounds.push(json!([1, n]));
    }
    let regions = o
        .get("regions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let values = o
        .get("values")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut new_regions = Vec::with_capacity(regions.len());
    for r in &regions {
        let dims = r.as_array().cloned().unwrap_or_default();
        if dims.len() != own_shape.len() {
            return Err(fail(format!(
                "a `makearray` region of rank {} for a variable of shape {own_shape:?}",
                dims.len()
            )));
        }
        let nr = table.place(target, lift_bounds.iter().cloned(), dims);
        new_regions.push(Value::Array(nr.map_err(fail)?));
    }
    let none: HashMap<String, String> = HashMap::new();
    // One number per column and element of the region `dims`, whose own loops are
    // `fresh_own`. The value's box is the region's exactly (a strict compiler
    // matches boxes).
    let over_region = |body: Value, dims: &[Value]| -> Result<Value, DiagnosticError> {
        let mut r = Map::new();
        for (l, a) in q.iter().zip(axes) {
            r.insert(l.clone(), from_range(a));
        }
        for (l, d) in fresh_own.iter().zip(dims) {
            r.insert(l.clone(), d.clone());
        }
        let own = fresh_own.iter().map(|l| json!(l)).collect();
        let lifted = q.iter().map(|l| json!(l));
        let idx = table.place(target, lifted, own).map_err(fail)?;
        Ok(json!({"op": "faq", "args": [], "output_idx": idx, "ranges": r, "expr": body}))
    };
    // Sibling region values are separate scopes and reuse the equation's fresh own loops.
    let column = Cell {
        table,
        path,
        q,
        at: &none,
        own: &[],
        output_faq: None,
        equation: None,
        target,
        what,
    };
    let mut new_values = Vec::with_capacity(values.len());
    for (ri, v) in values.iter().enumerate() {
        if regions
            .get(ri)
            .and_then(Value::as_array)
            .is_some_and(|dims| {
                crate::types::region_is_empty(dims.iter().filter_map(|dim| {
                    let pair = dim.as_array()?;
                    Some([pair.first()?.as_i64()?, pair.get(1)?.as_i64()?])
                }))
            })
        {
            new_values.push(json!(0));
            continue;
        }
        let nv = match v {
            Value::Number(_) => v.clone(),
            Value::Object(vo) if faq_rank(vo) > 0 => {
                let dims = regions[ri].as_array().cloned().unwrap_or_default();
                let covered = cover_region(vo, &dims, fresh_own).map_err(fail)?;
                let vo = &covered;
                let outs = output_idx(vo);
                let mut at: HashMap<String, String> = HashMap::new();
                for (d, sym) in outs.iter().enumerate() {
                    at.insert(own_shape[d].clone(), sym.clone());
                }
                let cell = Cell {
                    table,
                    path,
                    q,
                    at: &at,
                    own: &outs,
                    output_faq: Some(vo),
                    equation: None,
                    target,
                    what,
                };
                let mut out = cell.rewrite_faq_fields(vo, &HashSet::new())?;
                out.insert(
                    "output_idx".to_string(),
                    Value::Array(cell.result_loops(&outs)?),
                );
                let mut r = Map::new();
                for (l, a) in q.iter().zip(axes) {
                    r.insert(l.clone(), from_range(a));
                }
                if let Some(orig) = vo.get("ranges").and_then(Value::as_object) {
                    for (k, x) in orig {
                        r.insert(k.clone(), x.clone());
                    }
                }
                out.insert("ranges".to_string(), Value::Object(r));
                Value::Object(out)
            }
            // An array that a reference gives, read at each element of the region.
            Value::Object(vo)
                if op_of(v) == Some("apply_operator")
                    && column.reference_rank(vo, &HashSet::new()).is_some() =>
            {
                let dims = regions[ri].as_array().cloned().unwrap_or_default();
                let bounds: Vec<(i64, i64)> = (dims.iter())
                    .map(|d| Some((d.get(0)?.as_i64()?, d.get(1)?.as_i64()?)))
                    .collect::<Option<_>>()
                    .ok_or_else(|| fail("a region bound is not an integer".to_string()))?;
                let at = (own_shape.iter().cloned())
                    .zip(fresh_own.iter().cloned())
                    .collect();
                let cell = Cell {
                    at: &at,
                    own: fresh_own,
                    ..column
                };
                let rank = (cell.reference_rank(vo, &HashSet::new())).expect("an array");
                let loops = fresh_own.iter().map(|l| json!(l)).collect();
                let relative = cell.relative_coordinates(rank, loops, &bounds)?;
                let body = cell.rewrite(&index_of(v.clone(), relative), &HashSet::new())?;
                over_region(body, &dims)?
            }
            // A scalar-valued region value (a reduction `faq`, an `index`, any
            // scalar expression) is one number per column: read it at the cell,
            // over the lift axes only. That matches the lifted region when the
            // region is a single cell on every one of the variable's own axes
            // (§4.3.2: singleton dimensions are excluded from the shape match);
            // a scalar broadcast across a wider own-axis block is refused.
            _ => {
                let single = regions
                    .get(ri)
                    .and_then(Value::as_array)
                    .map(|dims| {
                        dims.iter().all(|d| {
                            let b = d.as_array();
                            matches!(b, Some(b) if b.len() == 2 && b[0].is_i64() && b[0] == b[1])
                        })
                    })
                    .unwrap_or(false);
                if !single {
                    return Err(fail(
                        "a scalar `makearray` region value is lifted only over a region that is \
                         a single cell on each of the variable's own axes"
                            .to_string(),
                    ));
                }
                let body = column.rewrite(v, &HashSet::new())?;
                // The body does not read the region's own loops.
                let dims = regions[ri].as_array().cloned().unwrap_or_default();
                over_region(body, &dims)?
            }
        };
        new_values.push(nv);
    }
    let mut out = o.clone();
    out.insert("regions".to_string(), Value::Array(new_regions));
    out.insert("values".to_string(), Value::Array(new_values));
    Ok(Value::Object(out))
}
