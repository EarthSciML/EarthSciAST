//! Arrays in the body of a `faq` (esm-spec §4.3.1).
//!
//! The `expr` and `filter` of a `faq` have one value per index tuple. Where one
//! combines a computed or literal array elementwise, the array stands for its
//! element at the cell the output indices name: by index set when it names its
//! axes, otherwise by position (§4.3.4). A contracted index names no cell, so a
//! `faq` without output indices has no such element and is refused.
//!
//! [`read_body_arrays`] writes each such read as an explicit `index`, so no
//! evaluator meets the array itself. A reference to a definition stays one: a
//! `faq` inside the definition's body, or a parameter bound to an array that such
//! a `faq` reads, is rewritten in a variant of the definition. A shaped variable
//! read by bare name is `faq_bare_array_operand`, reported before.
//!
//! Mirrors `cell_read.jl` and `faq_body_arrays.py`.

use super::{EwContext, Lift, cw_placeholder};
use crate::operator_refs::APPLY_OP;
use crate::types::{Expr, ExpressionNode, IndexSet, RangeBound, RangeSpec};
use indexmap::IndexMap;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

/// Read each array in the `expr` or `filter` of a `faq` of `model`, or of the
/// initial conditions `field_ics`, at the cell. `shapes` gives the index sets of
/// the arrayed variables; the variants made are added to `registry`.
///
/// # Errors
///
/// `faq_array_body` for an array in a `faq` with no output index, and
/// `array_shape_mismatch` for one whose element the output indices do not
/// identify.
pub(crate) fn read_body_arrays(
    model: &mut crate::types::Model,
    field_ics: &mut [(String, Expr)],
    index_sets: &HashMap<String, IndexSet>,
    shapes: HashMap<String, Vec<String>>,
    registry: &mut IndexMap<String, Value>,
) -> Result<(), String> {
    let size = |set: &str| {
        let extent = crate::initialization::index_set_size(index_sets.get(set)?)?;
        i64::try_from(extent).ok()
    };
    let mut ctx = EwContext::with_sizes(registry, &size);
    let mut reader = Reader {
        ctx: &mut ctx,
        index_sets,
        shapes,
        variants: HashMap::new(),
        values: HashMap::new(),
        bounds: HashMap::new(),
    };
    let mut scope = Scope::default();
    let equations = model
        .equations
        .iter_mut()
        .chain(model.initialization_equations.iter_mut().flatten())
        .flat_map(|eq| [&mut eq.lhs, &mut eq.rhs]);
    // The scope knows a node by its address, so every tree is read before one is
    // replaced.
    let mut trees: Vec<&mut Expr> = equations
        .chain(field_ics.iter_mut().map(|(_, rhs)| rhs))
        .collect();
    let mut read = Vec::new();
    for (k, tree) in trees.iter().enumerate() {
        if let Some(new) = reader.walk(tree, &mut scope)? {
            read.push((k, new));
        }
    }
    for (k, new) in read {
        *trees[k] = new;
    }
    Ok(())
}

/// The value of an expression that is an array.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Array {
    /// Over whole index sets, one per axis.
    Over(Vec<String>),
    /// Without named axes: the extent of each, where it is known.
    Sized(Vec<Option<i64>>),
    /// Any other: arrays over different axes combined, or extents not known.
    Other,
}

/// What a reference says of the parameters of its definition: the arrays bound
/// to them, the index sets they name, and the numbers that bound a range.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
struct Params {
    arrays: BTreeMap<String, Array>,
    sets: BTreeMap<String, String>,
    bounds: BTreeMap<String, i64>,
}

impl Params {
    /// `range` with the parameters that bound it replaced by their numbers.
    fn resolved<'e>(&self, range: Option<&'e RangeSpec>) -> Option<Cow<'e, RangeSpec>> {
        let range = range?;
        let RangeSpec::Symbolic(bounds) = range else {
            return Some(Cow::Borrowed(range));
        };
        let at = |b: &RangeBound| match b {
            RangeBound::Int(n) => Some(*n),
            RangeBound::Name(p) => self.bounds.get(p).copied(),
        };
        Some(match (at(&bounds[0]), at(&bounds[1])) {
            (Some(lo), Some(hi)) => Cow::Owned(RangeSpec::Interval([lo, hi])),
            _ => Cow::Borrowed(range),
        })
    }
}

/// One tree, or one definition's body under one [`Params`].
#[derive(Default)]
struct Scope {
    params: Params,
    /// What each node was rewritten to, by address.
    done: HashMap<usize, Option<Expr>>,
}

struct Reader<'c, 'r> {
    ctx: &'c mut EwContext<'r>,
    index_sets: &'c HashMap<String, IndexSet>,
    shapes: HashMap<String, Vec<String>>,
    /// The variant of each definition under each binding, if its body changes.
    variants: HashMap<(String, Params), Option<String>>,
    /// The value of each definition under each binding, if it is an array.
    values: HashMap<(String, Params), Option<Array>>,
    /// The parameters of each definition that bound a range in its body, through
    /// the references it makes.
    bounds: HashMap<String, Rc<BTreeSet<String>>>,
}

/// One output axis of a `faq`: the whole index set it ranges over, if it does, its
/// number of cells, and the 1-based position of the current one.
struct Axis {
    set: Option<String>,
    count: Option<i64>,
    position: Expr,
}

impl Reader<'_, '_> {
    /// `e` with every body array in it read at the cell, or `None` when it has
    /// none.
    fn walk(&mut self, e: &Expr, scope: &mut Scope) -> Result<Option<Expr>, String> {
        let Expr::Operator(node) = e else {
            return Ok(None);
        };
        let key = super::node_key(node);
        if let Some(done) = scope.done.get(&key) {
            return Ok(done.clone());
        }
        let is_faq = crate::faq::is_faq_op(&node.op);
        let is_body = |c: &Expr| {
            is_faq
                && [&node.expr, &node.filter]
                    .into_iter()
                    .flatten()
                    .any(|part| std::ptr::eq(&**part, c))
        };
        let mut new = Vec::new();
        let mut k = 0;
        node.try_for_each_child(&mut |c| {
            let read = match is_body(c) {
                true => self.body(c, node, scope, &mut HashMap::new())?,
                false => self.walk(c, scope)?,
            };
            new.extend(read.map(|read| (k, read)));
            k += 1;
            Ok::<(), String>(())
        })?;
        let variant = match node.op.as_str() {
            APPLY_OP => self.variant(node, scope)?,
            _ => None,
        };
        let out = (!new.is_empty() || variant.is_some()).then(|| {
            let mut new = new.into_iter().peekable();
            let mut k = 0;
            let mut out = node.map_children(&mut |c| {
                k += 1;
                match new.next_if(|(at, _)| *at == k - 1) {
                    Some((_, read)) => read,
                    None => c.clone(),
                }
            });
            if variant.is_some() {
                out.name = variant;
            }
            Expr::operator(out)
        });
        scope.done.insert(key, out.clone());
        Ok(out)
    }

    /// `e`, on the value path of the `expr` or `filter` of `faq`, at the cell.
    fn body(
        &mut self,
        e: &Expr,
        faq: &ExpressionNode,
        scope: &mut Scope,
        done: &mut HashMap<usize, Option<Expr>>,
    ) -> Result<Option<Expr>, String> {
        let node = match e {
            Expr::Operator(node) => node,
            Expr::Variable(name) => {
                return match scope.params.arrays.get(name) {
                    Some(array) if !binds(faq, name) => {
                        let array = array.clone();
                        self.element(e, &array, faq, scope).map(Some)
                    }
                    _ => Ok(None),
                };
            }
            _ => return Ok(None),
        };
        let key = super::node_key(node);
        if let Some(done) = done.get(&key) {
            return Ok(done.clone());
        }
        let out = if node.op != APPLY_OP && crate::op_registry::is_elementwise_node(node) {
            let mut args: Option<Vec<Expr>> = None;
            for (k, a) in node.args.iter().enumerate() {
                if let Some(read) = self.body(a, faq, scope, done)? {
                    args.get_or_insert_with(|| node.args.clone())[k] = read;
                }
            }
            args.map(|args| {
                let mut out = ExpressionNode::clone(node);
                out.args = args;
                Expr::operator(out)
            })
        } else {
            let array = self.value(e, &scope.params);
            let read = self.walk(e, scope)?;
            match array {
                Some(array) => {
                    Some(self.element(read.as_ref().unwrap_or(e), &array, faq, scope)?)
                }
                None => read,
            }
        };
        done.insert(key, out.clone());
        Ok(out)
    }

    /// The element of `e`, whose value is `array`, at the cell of `faq`.
    fn element(
        &mut self,
        e: &Expr,
        array: &Array,
        faq: &ExpressionNode,
        scope: &Scope,
    ) -> Result<Expr, String> {
        let loops: &[String] = faq.output_idx.as_deref().unwrap_or_default();
        let what = match e {
            Expr::Operator(node) if node.op == APPLY_OP => {
                format!("'{}'", node.name.as_deref().unwrap_or_default())
            }
            Expr::Operator(node) => format!("a `{}`", node.op),
            e => format!("'{e}'"),
        };
        if loops.is_empty() {
            return Err(format!(
                "[faq_array_body] a faq with no output index has an array ({what}) in its \
                 `expr` or `filter`. The body has one value per index tuple, and with no output \
                 index nothing says which element of the array that is. Read the element \
                 through `index(array, i, …)`, for an array passed to an operator in the \
                 argument itself (esm-spec §4.3.1)"
            ));
        }
        let axes: Vec<Axis> = loops
            .iter()
            .map(|l| self.axis(faq, l, &scope.params))
            .collect();
        let sets: Option<Vec<String>> = axes.iter().map(|a| a.set.clone()).collect();
        let at = match array {
            Array::Over(names)
                if sets.is_none()
                    && names
                        .iter()
                        .any(|s| !axes.iter().any(|a| a.set.as_ref() == Some(s))) =>
            {
                let sizes = names.iter().map(|s| (self.ctx.set_size)(s)).collect();
                place(&Array::Sized(sizes), &axes)
            }
            _ => place(array, &axes),
        };
        if let (Some(sets), Expr::Operator(node)) = (&sets, e)
            && (matches!(array, Array::Other) || at.is_ok())
            && self.is_combined(node)
        {
            // The arrays a definition combines are each read at the cell.
            let bound: BTreeSet<String> = faq
                .ranges
                .iter()
                .flatten()
                .map(|(l, _)| l.clone())
                .collect();
            // Overlay only named parameters for the duration of this lift.
            let mut saved = Vec::new();
            for (p, a) in &scope.params.arrays {
                if let Array::Over(sets) = a {
                    saved.push((p, self.shapes.insert(p.clone(), sets.clone())));
                }
            }
            let result =
                Lift::new(self.ctx, sets, loops, &self.shapes, "a faq").at_cell(e, &bound, false);
            for (p, previous) in saved {
                if let Some(shape) = previous {
                    self.shapes.insert(p.clone(), shape);
                } else {
                    self.shapes.remove(p);
                }
            }
            return result;
        }
        let at = at.map_err(|why| {
            format!(
                "array_shape_mismatch: a faq over the output indices {loops:?} has {what} in its \
                 body, {why} (esm-spec §4.3.1, §4.3.4)"
            )
        })?;
        let mut args = vec![e.clone()];
        args.extend(at);
        Ok(Expr::operator(ExpressionNode {
            op: "index".to_string(),
            args,
            ..Default::default()
        }))
    }

    /// Whether `node` is a reference to a definition that combines arrays
    /// elementwise, rather than one that makes an array itself.
    fn is_combined(&mut self, node: &ExpressionNode) -> bool {
        let (APPLY_OP, Some(name)) = (node.op.as_str(), &node.name) else {
            return false;
        };
        let Some(t) = self.ctx.template(name) else {
            return false;
        };
        match &t.1 {
            Expr::Operator(body) if body.op == APPLY_OP => self.is_combined(body),
            Expr::Operator(body) => crate::op_registry::is_elementwise_node(body),
            _ => true,
        }
    }

    /// The output axis `symbol` of `faq`.
    fn axis(&self, faq: &ExpressionNode, symbol: &str, params: &Params) -> Axis {
        let range = params.resolved(faq.ranges.as_ref().and_then(|r| r.get(symbol)));
        let range = range.as_deref();
        let set = whole_set(range, params);
        let count = match (&set, range) {
            (Some(set), _) => (self.ctx.set_size)(set),
            (None, None) if symbol == "1" => Some(1),
            (None, range) => range.and_then(RangeSpec::count),
        };
        let at = Expr::Variable(symbol.to_string());
        let position = match range {
            Some(RangeSpec::Interval([lo, _])) if *lo != 1 => op("-", at, Expr::Integer(lo - 1)),
            Some(RangeSpec::Strided([start, step, _])) => {
                let steps = op(
                    "/",
                    op("-", at, Expr::Integer(*start)),
                    Expr::Integer(*step),
                );
                op("+", steps, Expr::Integer(1))
            }
            _ => at,
        };
        Axis {
            set,
            count,
            position,
        }
    }

    /// The array `e` is, or `None` when it is a scalar.
    fn value(&mut self, e: &Expr, params: &Params) -> Option<Array> {
        let node = match e {
            Expr::Operator(node) => node,
            Expr::Variable(name) => {
                return params.arrays.get(name).cloned().or_else(|| {
                    let sets = self.shapes.get(name).filter(|s| !s.is_empty())?;
                    Some(Array::Over(sets.clone()))
                });
            }
            _ => return None,
        };
        if node.op == APPLY_OP {
            let name = node.name.clone()?;
            let key = (name, self.bound(node, params));
            if let Some(known) = self.values.get(&key) {
                return known.clone();
            }
            let t = self.ctx.template(&key.0)?;
            let array = self.value(&t.1, &key.1);
            self.values.insert(key, array.clone());
            return array;
        }
        if crate::faq::is_faq_op(&node.op) {
            let loops = node.output_idx.as_ref().filter(|o| !o.is_empty())?;
            let axes: Vec<Axis> = loops.iter().map(|l| self.axis(node, l, params)).collect();
            let sets: Option<Vec<String>> = axes.iter().map(|a| a.set.clone()).collect();
            return Some(match sets {
                Some(sets) => Array::Over(sets),
                None => Array::Sized(axes.iter().map(|a| a.count).collect()),
            });
        }
        match node.op.as_str() {
            "const" if !node.value.as_ref().is_some_and(crate::ConstValue::is_array) => None,
            "const" | "makearray" | "reshape" => Some(
                crate::shape_cover::unnamed_extents(node, &[], self.ctx.set_size, &self.shapes)
                    .map_or(Array::Other, Array::Sized),
            ),
            "transpose" => {
                let own = self.extents(node.args.first()?, params);
                Some(
                    own.and_then(|own| transposed(&own, node.perm.as_deref()))
                        .map_or(Array::Other, Array::Sized),
                )
            }
            "concat" => {
                let parts = node.args.iter().map(|a| self.extents(a, params));
                let parts: Option<Vec<_>> = parts.collect();
                Some(
                    parts
                        .and_then(|parts| joined(&parts, node.axis.unwrap_or(0)))
                        .map_or(Array::Other, Array::Sized),
                )
            }
            _ if crate::op_registry::is_elementwise_node(node) => {
                let mut arrays = Vec::new();
                for a in &node.args {
                    arrays.extend(self.value(a, params));
                }
                combined(arrays)
            }
            _ => None,
        }
    }

    /// The extents of the array `e`, by position.
    fn extents(&mut self, e: &Expr, params: &Params) -> Option<Vec<Option<i64>>> {
        match self.value(e, params)? {
            Array::Over(sets) => Some(sets.iter().map(|s| (self.ctx.set_size)(s)).collect()),
            Array::Sized(extents) => Some(extents),
            Array::Other => None,
        }
    }

    /// The parameters of the definition `name` that bound a range.
    fn bounding(&mut self, name: &str) -> Rc<BTreeSet<String>> {
        if let Some(known) = self.bounds.get(name) {
            return Rc::clone(known);
        }
        let mut found = BTreeSet::new();
        if let Some(t) = self.ctx.template(name) {
            let mut stack = vec![&t.1];
            while let Some(e) = stack.pop() {
                let Expr::Operator(node) = e else { continue };
                for (_, range) in node.ranges.iter().flatten() {
                    if let RangeSpec::Symbolic(bounds) = range {
                        found.extend(bounds.iter().filter_map(|b| match b {
                            RangeBound::Name(p) => Some(p.clone()),
                            RangeBound::Int(_) => None,
                        }));
                    }
                }
                if let (APPLY_OP, Some(inner)) = (node.op.as_str(), &node.name) {
                    let passed = self.bounding(inner);
                    for (p, v) in node.bindings.iter().flatten() {
                        if let (true, Expr::Variable(q)) = (passed.contains(p), v) {
                            found.insert(q.clone());
                        }
                    }
                }
                node.for_each_child(&mut |c| stack.push(c));
            }
        }
        let found = Rc::new(found);
        self.bounds.insert(name.to_string(), Rc::clone(&found));
        found
    }

    /// What the reference `call`, in a scope with `params`, binds.
    fn bound(&mut self, call: &ExpressionNode, params: &Params) -> Params {
        let mut out = Params::default();
        let bounding = self.bounding(call.name.as_deref().unwrap_or_default());
        for (p, v) in call.bindings.iter().flatten() {
            if bounding.contains(p) {
                let n = match v {
                    Expr::Integer(n) => Some(*n),
                    Expr::Variable(q) => params.bounds.get(q).copied(),
                    _ => None,
                };
                out.bounds.extend(n.map(|n| (p.clone(), n)));
            }
            if let Expr::Variable(name) = v
                && let Some(set) = params
                    .sets
                    .get(name)
                    .or_else(|| (self.index_sets.get_key_value(name)).map(|(set, _)| set))
            {
                out.sets.insert(p.clone(), set.clone());
            }
            if let Some(array) = self.value(v, params) {
                out.arrays.insert(p.clone(), array);
            }
        }
        out
    }

    /// The variant of the definition `call` references whose own body arrays are
    /// read at the cell, or `None` when it has none.
    fn variant(&mut self, call: &ExpressionNode, scope: &Scope) -> Result<Option<String>, String> {
        let Some(name) = call.name.clone() else {
            return Ok(None);
        };
        let key = (name, self.bound(call, &scope.params));
        if let Some(known) = self.variants.get(&key) {
            return Ok(known.clone());
        }
        let Some(t) = self.ctx.template(&key.0) else {
            return Ok(None);
        };
        let mut inner = Scope {
            params: key.1.clone(),
            done: HashMap::new(),
        };
        let variant = self.walk(&t.1, &mut inner)?.map(|body| {
            let mut decl = (self.ctx.registry[&key.0].as_object().cloned()).unwrap_or_default();
            for field in ["match", "where", "priority"] {
                decl.shift_remove(field);
            }
            decl.insert("reference_only".to_string(), Value::Bool(true));
            let body = serde_json::to_value(&body).unwrap_or(Value::Null);
            decl.insert("body".to_string(), body);
            let decl = Value::Object(decl);
            let split: Vec<String> = key.1.arrays.keys().cloned().collect();
            let mut n = 0;
            let mut name = cw_placeholder(&key.0, &split, n);
            while self.ctx.registry.get(&name).is_some_and(|d| *d != decl) {
                n += 1;
                name = cw_placeholder(&key.0, &split, n);
            }
            self.ctx.registry.insert(name.clone(), decl);
            name
        });
        self.variants.insert(key, variant.clone());
        Ok(variant)
    }
}

/// The subscripts of the element of `array` at the cell of the output axes `axes`
/// (esm-spec §4.3.4), or why there is none.
fn place(array: &Array, axes: &[Axis]) -> Result<Vec<Expr>, String> {
    let extents = match array {
        Array::Over(sets) => {
            let own = |a: &Axis, s: &String| a.set.as_ref() == Some(s);
            if sets.len() == axes.len() && axes.iter().zip(sets).all(|(a, s)| own(a, s)) {
                return Ok(axes.iter().map(|a| a.position.clone()).collect());
            }
            let along = |s: &String| {
                let mut at = axes.iter().filter(|a| own(a, s));
                let axis = at.next()?;
                let once = at.next().is_none() && sets.iter().filter(|o| *o == s).count() == 1;
                once.then(|| axis.position.clone())
            };
            return sets
                .iter()
                .map(along)
                .collect::<Option<_>>()
                .ok_or_else(|| {
                    format!("an array over {sets:?}, whose element those indices do not identify")
                });
        }
        Array::Sized(extents) => extents,
        Array::Other => return Err("whose axes do not say which element that is".to_string()),
    };
    let fits = |(n, a): (&Option<i64>, &Axis)| *n == Some(1) || (n.is_some() && *n == a.count);
    if extents.len() > axes.len() || !extents.iter().zip(axes).all(fits) {
        let show = |n: Option<i64>| n.map_or("?".to_string(), |n| n.to_string());
        let own: Vec<String> = extents.iter().map(|n| show(*n)).collect();
        let cells: Vec<String> = axes.iter().map(|a| show(a.count)).collect();
        return Err(format!(
            "an array of extents [{}], over cells of extents [{}]",
            own.join(", "),
            cells.join(", ")
        ));
    }
    let at = extents.iter().zip(axes).map(|(n, a)| match n {
        Some(1) => Expr::Integer(1),
        _ => a.position.clone(),
    });
    Ok(at.collect())
}

fn op(op: &str, a: Expr, b: Expr) -> Expr {
    Expr::operator(ExpressionNode {
        op: op.to_string(),
        args: vec![a, b],
        ..Default::default()
    })
}

/// Whether `faq` has a loop called `name`.
fn binds(faq: &ExpressionNode, name: &str) -> bool {
    faq.ranges.as_ref().is_some_and(|r| r.contains_key(name))
}

/// The whole index set `range` goes over, a parameter that names one read as it.
fn whole_set(range: Option<&RangeSpec>, params: &Params) -> Option<String> {
    match range {
        Some(RangeSpec::IndexSetRef { from, of: None }) => {
            Some(params.sets.get(from).unwrap_or(from).clone())
        }
        _ => None,
    }
}

/// The array an elementwise operator makes of `arrays`, its array operands.
fn combined(arrays: Vec<Array>) -> Option<Array> {
    let mut arrays = arrays.into_iter();
    let mut out = arrays.next()?;
    for array in arrays {
        out = match (out, array) {
            (a, b) if a == b => a,
            // A missing trailing axis and an axis of one element repeat.
            (Array::Sized(mut a), Array::Sized(b)) => {
                for (d, n) in b.into_iter().enumerate() {
                    match a.get(d) {
                        None => a.push(n),
                        Some(Some(1)) => a[d] = n,
                        Some(_) => {}
                    }
                }
                Array::Sized(a)
            }
            _ => Array::Other,
        };
    }
    Some(out)
}

fn transposed(own: &[Option<i64>], perm: Option<&[i64]>) -> Option<Vec<Option<i64>>> {
    match perm {
        None => Some(own.iter().rev().copied().collect()),
        Some(perm) => (perm.iter())
            .map(|d| own.get(usize::try_from(*d).ok()?).copied())
            .collect(),
    }
}

/// The extents of `parts` joined along `axis`.
fn joined(parts: &[Vec<Option<i64>>], axis: i64) -> Option<Vec<Option<i64>>> {
    let axis = usize::try_from(axis).ok()?;
    let mut out = parts.first()?.clone();
    let along: Option<i64> = parts.iter().map(|p| p.get(axis).copied().flatten()).sum();
    *out.get_mut(axis)? = Some(along?);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn faq(output: &[&str], ranges: Value, expr: Value) -> Value {
        json!({"op": "faq", "args": [], "output_idx": output, "ranges": ranges, "expr": expr})
    }

    /// The right-hand side `rhs` of `x` after [`read_body_arrays`]. `across` is a
    /// definition of an array over `sp` and `lev`.
    fn read(rhs: &Value) -> Result<Value, String> {
        let mut model: crate::types::Model = serde_json::from_value(json!({
            "variables": {"x": {"type": "unknown", "shape": ["lev", "sp"]}},
            "equations": [{"lhs": "x", "rhs": rhs}]}))
        .unwrap();
        let sets = serde_json::from_value(json!({"lev": {"kind": "interval", "size": 3},
            "sp": {"kind": "interval", "size": 2}}))
        .unwrap();
        let across = faq(
            &["s", "k"],
            json!({"s": {"from": "sp"}, "k": {"from": "lev"}}),
            json!("s"),
        );
        let mut registry =
            IndexMap::from([("across".to_string(), json!({"params": [], "body": across}))]);
        read_body_arrays(&mut model, &mut [], &sets, HashMap::new(), &mut registry)?;
        Ok(serde_json::to_value(&model.equations[0].rhs).unwrap())
    }

    #[test]
    fn a_reference_in_a_body_is_read_at_the_cell_by_name() {
        let call = json!({"op": "apply_operator", "args": [], "name": "across", "bindings": {}});
        let ranges = json!({"i": {"from": "lev"}, "j": {"from": "sp"}, "k": {"from": "lev"}});
        let body = |array: Value| {
            faq(
                &["i", "j"],
                ranges.clone(),
                json!({"op": "+", "args": [array, "k"]}),
            )
        };
        let want = body(json!({"op": "index", "args": [call, "j", "i"]}));
        assert_eq!(read(&body(call.clone())).unwrap(), want);
    }

    #[test]
    fn an_array_in_a_reduction_is_refused() {
        let one = json!({"op": "const", "args": [], "value": [2.0]});
        let inner = faq(
            &[],
            json!({"k": {"from": "lev"}}),
            json!({"op": "*", "args": [one, "k"]}),
        );
        let refusal = read(&faq(&["i"], json!({"i": {"from": "lev"}}), inner)).unwrap_err();
        assert!(refusal.starts_with("[faq_array_body]"), "{refusal}");
    }
}
