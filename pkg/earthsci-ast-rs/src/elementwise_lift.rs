//! Elementwise application of an operator definition over array arguments
//! (esm-spec §9.6.11), carried out as a per-cell lift, reading references
//! without expanding them.
//!
//! A definition written for scalar inputs — the `lib/interp.esm` lookups are
//! the motivating case — reads a scalar-role parameter inside a reduction body
//! (`faq` with no output index) or an `index` subscript. Bound to an array, by
//! the author or by a coupling that feeds an array into a parameter the
//! component declared scalar, the expansion would read a whole array where the
//! body needs one value. §9.6.11 gives the application its elementwise
//! meaning: it is evaluated once per element of the array argument.
//!
//! The rule applies to references (`apply_operator`) only: an equation whose
//! right-hand side holds, in elementwise position, a reference whose
//! expansion reads a shaped variable in a value position is rewritten into a
//! `faq` over the result's index sets. Its body is the right-hand side read at
//! the cell: each bare shaped read in elementwise position gathered at the
//! cell, aligned by index-set name (§4.3.4), and each reference kept a
//! reference, its bindings read at the cell by their parameters' ROLES.
//!
//! A parameter's role is decided once per definition, from the body alone
//! ([`EwContext::roles`]): one the body reads only in value positions, or never
//! names at all, has its binding read at the cell; one it reads only whole (an
//! `index` base, a reduction's operand, a `D` operand), or names only in a
//! scalar field (`wrt`, `dim`, a range), keeps its binding whole; one it reads
//! both ways (mixed), bound to an array, takes the definition's cellwise
//! variant `<name>.cellwise<k>`, whose fresh parameter `p_cell` stands at
//! `p`'s value positions ([`EwContext::cellwise`]). The variants are named
//! once every lift of a flatten is done ([`name_cellwise_variants`]). Nothing
//! is expanded.
//!
//! Where flattening had to write a reference as its expansion, the expansion's
//! root carries [`ExpressionNode::template_origin`] and each argument in it
//! [`ExpressionNode::template_argument`], and whether it is elementwise is
//! decided as on the reference.
//!
//! An equation with no such reference is left exactly as it was: a shaped
//! read an author wrote by hand in a reduction body or a subscript is never
//! given this meaning.
//!
//! Mirrors the Julia reference `elementwise_lift.jl` and `elementwise_refs.jl`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use indexmap::IndexMap;
use serde_json::Value;

use crate::binders::Binders;
use crate::operator_refs::APPLY_OP;
use crate::types::{Expr, ExpressionNode, Model, RangeSpec};

/// A parameter's role in its definition's body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Read only in value positions.
    Value,
    /// Read only whole.
    Array,
    /// Read both ways.
    Mixed,
    /// Not read as an expression, but named in a scalar field (`wrt`, `dim`,
    /// a range's `from` or `of`, a nested reference's unread binding): its
    /// binding is substituted there verbatim, so it is kept as it is.
    None,
    /// Named nowhere in the body (`operator_param_unread`). Scalar-role
    /// (esm-spec §9.6.11): it never makes an application elementwise, but its
    /// binding is read at the cell when one is lifted.
    Unread,
}

/// Each parameter's role, and the free names the body reads in a value
/// position (through the references it makes), sorted.
#[derive(Debug)]
struct EwRoles {
    role: HashMap<String, Role>,
    free_value: Vec<String>,
}

impl EwRoles {
    fn of(&self, p: &str) -> Role {
        self.role.get(p).copied().unwrap_or(Role::None)
    }
}

/// The parameters a cellwise variant adds to its definition's.
#[derive(Debug, Default)]
struct CellMap {
    /// A name read at the cell to the parameter that stands for its value
    /// there.
    names: HashMap<String, String>,
    /// An axis of the arrays the body computes, as the body names it
    /// ([`EwContext::body_axes`]), to the parameter that stands for the cell's
    /// position along it. Empty when the body computes none.
    axes: IndexMap<String, String>,
    /// The parameters that stand for the cell's position along the leading axes,
    /// where the arrays without named axes that the body computes are read
    /// ([`EwContext::body_extents`]).
    positions: Vec<String>,
}

impl CellMap {
    /// The same names, where no array is read at the cell: in a subscript, or
    /// in the body of a reduction.
    fn names_only(&self) -> CellMap {
        CellMap {
            names: self.names.clone(),
            axes: IndexMap::new(),
            positions: Vec::new(),
        }
    }
}

type CellwiseMap = Rc<CellMap>;

/// What identifies a cellwise variant: the arguments of [`EwContext::cellwise`].
type Variant = (String, Vec<String>, bool, usize);

/// The index sets of each array an expression computes, in the order the
/// array has them.
type Spans = indexmap::IndexSet<Vec<String>>;

/// What a definition's body reads in value positions, each once: a name it does not
/// bind (a parameter included), or the index sets of an array-valued `faq` it
/// computes, as the body names them. They are in the order the body reads them: a
/// result that declares no shape takes its axes in order of first appearance
/// (esm-spec §4.3.4). The flag is [`walk`]'s: whether the read makes an
/// application elementwise by itself.
type BodyReads = indexmap::IndexSet<(ValueOperand, bool)>;

/// A definition's parameters and typed body.
type ParamsBody = Rc<(Vec<String>, Expr)>;

/// The definitions the lift reads references through, each analysed once,
/// and the registry the cellwise variants it makes are added to.
pub(crate) struct EwContext<'r> {
    registry: &'r mut IndexMap<String, Value>,
    set_size: SetSize<'r>,
    bodies: HashMap<String, Option<ParamsBody>>,
    roles: HashMap<String, Rc<EwRoles>>,
    names: HashMap<String, Rc<HashSet<String>>>,
    cellwise: HashMap<Variant, (String, CellwiseMap)>,
    body_axes: HashMap<(String, bool), Rc<Spans>>,
    body_extents: HashMap<String, Rc<Extents>>,
    /// The anonymous array each body binds to a parameter read as a value, and,
    /// with `true`, any on its value path ([`anonymous_argument`]).
    body_anonymous: HashMap<(String, bool), Option<String>>,
    body_reads: HashMap<String, Rc<BodyReads>>,
}

/// Whether `node` is a `faq` with no output index (a reduction to a scalar).
fn is_reduction(node: &ExpressionNode) -> bool {
    node.op == "faq" && node.output_idx.as_ref().is_none_or(|o| o.is_empty())
}

/// Whether `node` produces an array or reduces one: `faq` or `makearray`.
fn is_array_producer_op(node: &ExpressionNode) -> bool {
    matches!(node.op.as_str(), "faq" | "makearray")
}

/// `bound` plus the loop symbols a reduction `faq` binds.
fn reduction_bound(node: &ExpressionNode, bound: &BTreeSet<String>) -> BTreeSet<String> {
    let mut inner = bound.clone();
    node.for_each_binder(Binders::RANGES, |n| {
        inner.insert(n.to_string());
    });
    inner
}

/// The `output_idx` entry of an axis of one element that no symbol names.
const SINGLETON: &str = "1";

/// An array with no index sets, or not one for each axis: a `const` array
/// literal, a `reshape` result, or an array-valued `faq` with an output index
/// over an inline interval (dense or stepped, whatever part of an index set it
/// covers) or a singleton `1` (esm-spec §4.3.4 rule 2).
fn is_anonymous_array(node: &ExpressionNode) -> bool {
    node.op == "reshape"
        || (node.op == "const" && node.value.as_ref().is_some_and(crate::ConstValue::is_array))
        || (crate::faq::is_faq_op(&node.op)
            && node.output_idx.iter().flatten().any(|symbol| {
                symbol == SINGLETON
                    || matches!(
                        node.ranges.as_ref().and_then(|r| r.get(symbol)),
                        Some(RangeSpec::Interval(_) | RangeSpec::Strided(_))
                    )
            }))
}

/// Per leading axis, the extents other than 1 that the arrays without named axes
/// of an expression have there.
type Extents = Vec<BTreeSet<i64>>;

/// The one array of extents `extents` as [`Extents`].
fn spread(extents: &[Option<i64>]) -> Extents {
    let known = |n: &Option<i64>| n.filter(|n| *n != 1).into_iter().collect();
    extents.iter().map(known).collect()
}

/// `extents` for a message: `[4, 1]`.
fn written(extents: &Extents) -> String {
    let axis = |seen: &BTreeSet<i64>| match seen.is_empty() {
        true => "1".to_string(),
        false => seen
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join("/"),
    };
    format!(
        "[{}]",
        extents.iter().map(axis).collect::<Vec<_>>().join(", ")
    )
}

fn node_key(node: &std::sync::Arc<ExpressionNode>) -> usize {
    std::sync::Arc::as_ptr(node) as usize
}

impl<'r> EwContext<'r> {
    /// A context over `registry` (a flattened registry, or a component's).
    pub(crate) fn new(registry: &'r mut IndexMap<String, Value>) -> Self {
        Self::with_sizes(registry, &|_| None)
    }

    pub(crate) fn with_sizes(
        registry: &'r mut IndexMap<String, Value>,
        set_size: SetSize<'r>,
    ) -> Self {
        EwContext {
            registry,
            set_size,
            bodies: HashMap::new(),
            roles: HashMap::new(),
            names: HashMap::new(),
            cellwise: HashMap::new(),
            body_axes: HashMap::new(),
            body_extents: HashMap::new(),
            body_anonymous: HashMap::new(),
            body_reads: HashMap::new(),
        }
    }

    /// The arrays `e` combines elementwise, or is: the index sets of each with
    /// named axes, a variable's from `shapes` unless `bound` holds it, and
    /// whether there is one without.
    pub(crate) fn arrays_combined(
        &mut self,
        e: &Expr,
        bound: &BTreeSet<String>,
        shapes: &HashMap<String, Vec<String>>,
    ) -> (Vec<Vec<String>>, bool) {
        let mut named = Spans::new();
        self.computed_axes(e, &mut named, false);
        walk(
            self,
            e,
            bound,
            Position::default(),
            &mut HashSet::new(),
            &mut |operand, _| named.extend(operand.axes(shapes).map(<[String]>::to_vec)),
        );
        named.retain(|axes| !axes.is_empty());
        let mut unnamed = Extents::new();
        self.unnamed_from(e, shapes, &mut unnamed, &mut HashSet::new());
        (named.into_iter().collect(), !unnamed.is_empty())
    }

    /// The index sets of an array-valued `faq` over named ones, or of a reference
    /// whose definition computes one, as the call names them. A reference to a
    /// definition that is a parameter (`id(p) = p`) computes none: what it is
    /// given is read as any other argument.
    fn faq_axes(&mut self, node: &ExpressionNode) -> Option<Vec<String>> {
        if node.op == APPLY_OP {
            let t = self.template(node.name.as_deref()?)?;
            let Expr::Operator(body) = &t.1 else {
                return None;
            };
            let axes = self.faq_axes(body)?;
            return Some(axes.iter().map(|a| axis_at_call(node, a)).collect());
        }
        if !crate::faq::is_faq_op(&node.op) || is_reduction(node) {
            return None;
        }
        crate::structural::producer_index_sets(node)
    }

    /// What `name`'s body reads in value positions ([`BodyReads`]), through the
    /// references it makes (memoized per definition).
    fn body_reads(&mut self, name: &str) -> Rc<BodyReads> {
        if let Some(hit) = self.body_reads.get(name) {
            return Rc::clone(hit);
        }
        let mut out = BodyReads::new();
        if let Some(t) = self.template(name) {
            walk(
                self,
                &t.1,
                &BTreeSet::new(),
                Position::INSIDE,
                &mut HashSet::new(),
                &mut |operand, applied| {
                    out.insert((operand, applied));
                },
            );
        }
        let out = Rc::new(out);
        self.body_reads.insert(name.to_string(), Rc::clone(&out));
        out
    }

    /// The index sets of every `faq` over named index sets that `name`'s body
    /// computes in elementwise position, through the references it makes, each
    /// as the body names it: a parameter that names an index set stays a
    /// parameter. A repeated axis rules out named placement when deciding
    /// whether to lift. Once lifting, collect every axis for cell_subst so
    /// an unread binding cannot cancel placement of the live arrays.
    fn body_axes(&mut self, name: &str, include_unread: bool) -> Rc<Spans> {
        let key = (name.to_string(), include_unread);
        if let Some(hit) = self.body_axes.get(&key) {
            return Rc::clone(hit);
        }
        let mut out = Spans::new();
        if let Some(t) = self.template(name) {
            self.computed_axes(&t.1, &mut out, include_unread);
        }
        if !include_unread
            && out
                .iter()
                .any(|s| (1..s.len()).any(|d| s[..d].contains(&s[d])))
        {
            out.clear();
        }
        let out = Rc::new(out);
        self.body_axes.insert(key, Rc::clone(&out));
        out
    }

    /// The index sets of every `faq` over named index sets that `e` computes
    /// in elementwise position, through references and their bindings.
    /// Each shared node is visited once.
    fn computed_axes(&mut self, e: &Expr, out: &mut Spans, include_unread: bool) {
        self.computed_axes_within(e, out, include_unread, &mut HashSet::new());
    }

    fn computed_axes_within(
        &mut self,
        e: &Expr,
        out: &mut Spans,
        include_unread: bool,
        seen: &mut HashSet<usize>,
    ) {
        let Expr::Operator(node) = e else { return };
        if !seen.insert(node_key(node)) {
            return;
        }
        if let Some(axes) = self.faq_axes(node) {
            out.insert(axes);
        } else if node.op == APPLY_OP {
            let Some(name) = node.name.as_deref() else {
                return;
            };
            let Some(roles) = self.roles(Some(name)) else {
                return;
            };
            for axes in self.body_axes(name, include_unread).iter() {
                out.insert(axes.iter().map(|a| axis_at_call(node, a)).collect());
            }
            self.bound_axes(node, &roles, out, include_unread, seen);
        } else if crate::op_registry::is_elementwise_node(node) {
            for a in &node.args {
                self.computed_axes_within(a, out, include_unread, seen);
            }
        }
    }

    /// [`Self::computed_axes`] of each binding of the reference `node` whose
    /// parameter the definition, of roles `roles`, reads per element.
    fn bound_axes(
        &mut self,
        node: &ExpressionNode,
        roles: &EwRoles,
        out: &mut Spans,
        include_unread: bool,
        seen: &mut HashSet<usize>,
    ) {
        let mut bindings: Vec<_> = node.bindings.iter().flatten().collect();
        bindings.sort_by_key(|(k, _)| *k);
        for (k, v) in bindings {
            // Unread bindings cannot trigger a lift, but cell_subst gathers
            // them once a variant is needed.
            let role = roles.of(k);
            if matches!(role, Role::Value | Role::Mixed) || (include_unread && role == Role::Unread)
            {
                self.computed_axes_within(v, out, include_unread, seen);
            }
        }
    }

    /// The extents of the arrays without named axes that `name`'s body computes
    /// in elementwise position, through the references it makes: a literal, a
    /// `makearray`, or an aggregation over intervals.
    fn body_extents(&mut self, name: &str) -> Rc<Extents> {
        if let Some(known) = self.body_extents.get(name) {
            return Rc::clone(known);
        }
        let mut out = Extents::new();
        if let Some(t) = self.template(name) {
            self.unnamed_from(&t.1, &HashMap::new(), &mut out, &mut HashSet::new());
        }
        let out = Rc::new(out);
        self.body_extents.insert(name.to_string(), Rc::clone(&out));
        out
    }

    /// Adds to `out` the extents of the arrays without named axes that `e` combines.
    /// Each shared node, one in `seen`, is visited once.
    fn unnamed_from(
        &mut self,
        e: &Expr,
        shapes: &HashMap<String, Vec<String>>,
        out: &mut Extents,
        seen: &mut HashSet<usize>,
    ) {
        let mut add = |extents: &Extents| {
            for (d, seen) in extents.iter().enumerate() {
                if d == out.len() {
                    out.push(BTreeSet::new());
                }
                out[d].extend(seen);
            }
        };
        let Expr::Operator(node) = e else { return };
        if !seen.insert(node_key(node)) {
            return;
        }
        if let Some(extents) = crate::shape_cover::unnamed_extents(node, &[], self.set_size, shapes)
        {
            add(&spread(&extents));
        } else if node.op == APPLY_OP {
            let name = node.name.as_deref().unwrap_or_default();
            let Some(roles) = self.roles(Some(name)) else {
                return;
            };
            add(&self.body_extents(name));
            for (p, v) in node.bindings.iter().flatten() {
                if matches!(roles.of(p), Role::Value | Role::Mixed | Role::Unread) {
                    self.unnamed_from(v, shapes, out, seen);
                }
            }
        } else if crate::op_registry::is_elementwise_node(node) {
            for a in &node.args {
                self.unnamed_from(a, shapes, out, seen);
            }
        }
    }

    /// The parameters and typed body of `name`.
    fn template(&mut self, name: &str) -> Option<ParamsBody> {
        if let Some(t) = self.bodies.get(name) {
            return t.clone();
        }
        let t = self.registry.get(name).and_then(|decl| {
            let d = crate::operator_refs::Definition::from_json(name, decl);
            d.body.map(|b| Rc::new((d.params, b)))
        });
        self.bodies.insert(name.to_string(), t.clone());
        t
    }

    /// Each parameter's role in `name`'s body, and the free names it reads
    /// in a value position (memoized per definition).
    fn roles(&mut self, name: Option<&str>) -> Option<Rc<EwRoles>> {
        let name = name?;
        if let Some(r) = self.roles.get(name) {
            return Some(Rc::clone(r));
        }
        let t = self.template(name)?;
        let (params, body) = &*t;
        let pset: HashSet<String> = params.iter().cloned().collect();
        let mut acc = ClassifyAcc::default();
        self.classify(body, true, &BTreeSet::new(), &pset, &mut acc);
        let named = match self.registry.get(name).cloned() {
            Some(decl) => self.named_in_decl(&decl),
            None => HashSet::new(),
        };
        let role = params
            .iter()
            .map(|p| {
                let v = acc.vals.contains(p);
                let a = acc.arrs.contains(p);
                let r = match (v, a) {
                    (true, true) => Role::Mixed,
                    (true, false) => Role::Value,
                    (false, true) => Role::Array,
                    (false, false) if named.contains(p) => Role::None,
                    (false, false) => Role::Unread,
                };
                (p.clone(), r)
            })
            .collect();
        let r = Rc::new(EwRoles {
            role,
            free_value: acc.free.into_iter().collect(),
        });
        self.roles.insert(name.to_string(), Rc::clone(&r));
        Some(r)
    }

    /// Every string anywhere in the definition `decl`'s `body`, and each key
    /// of its `where`, as `operator_param_unread` reads them (esm-spec
    /// §9.6.1), less the bindings of the nested references' unread
    /// parameters: a parameter passed only there is unread too.
    fn named_in_decl(&mut self, decl: &Value) -> HashSet<String> {
        let mut out = HashSet::new();
        if let Some(b) = decl.get("body") {
            self.named_in(b, &mut out);
        }
        if let Some(w) = decl.get("where").and_then(Value::as_object) {
            out.extend(w.keys().cloned());
        }
        out
    }

    fn named_in(&mut self, v: &Value, out: &mut HashSet<String>) {
        match v {
            Value::String(s) => {
                out.insert(s.clone());
            }
            Value::Array(a) => a.iter().for_each(|x| self.named_in(x, out)),
            Value::Object(o) => {
                let nested = (o.get("op").and_then(Value::as_str) == Some(APPLY_OP))
                    .then(|| o.get("name").and_then(Value::as_str))
                    .flatten()
                    .and_then(|n| self.roles(Some(n)));
                for (k, x) in o {
                    match (&nested, k.as_str(), x) {
                        (Some(r), "bindings", Value::Object(b)) => {
                            for (p, bv) in b {
                                if r.of(p) != Role::Unread {
                                    self.named_in(bv, out);
                                }
                            }
                        }
                        _ => self.named_in(x, out),
                    }
                }
            }
            _ => {}
        }
    }

    fn classify(
        &mut self,
        e: &Expr,
        val: bool,
        bound: &BTreeSet<String>,
        pset: &HashSet<String>,
        acc: &mut ClassifyAcc,
    ) {
        let node = match e {
            Expr::Variable(n) => {
                if bound.contains(n) {
                    return;
                }
                if pset.contains(n) {
                    if val {
                        acc.vals.insert(n.clone());
                    } else {
                        acc.arrs.insert(n.clone());
                    }
                } else if val {
                    acc.free.insert(n.clone());
                }
                return;
            }
            Expr::Operator(node) => node,
            _ => return,
        };
        if node.op == APPLY_OP {
            let r = self.roles(node.name.as_deref());
            let Some(b) = node.bindings.as_ref() else {
                if let Some(r) = r
                    && val
                {
                    for n in &r.free_value {
                        if !bound.contains(n) && !pset.contains(n) {
                            acc.free.insert(n.clone());
                        }
                    }
                }
                return;
            };
            let Some(r) = r else {
                for v in b.values() {
                    self.classify(v, false, bound, pset, acc);
                }
                return;
            };
            for (k, v) in b {
                let rk = r.of(k);
                if matches!(rk, Role::Value | Role::Mixed) {
                    self.classify(v, val, bound, pset, acc);
                }
                if matches!(rk, Role::Array | Role::Mixed) {
                    self.classify(v, false, bound, pset, acc);
                }
            }
            if val {
                for n in &r.free_value {
                    if !bound.contains(n) && !pset.contains(n) {
                        acc.free.insert(n.clone());
                    }
                }
            }
        } else if node.op == "index" {
            if let Some(a) = node.args.first() {
                self.classify(a, false, bound, pset, acc);
            }
            for a in node.args.iter().skip(1) {
                self.classify(a, val, bound, pset, acc);
            }
        } else if node.op == "const" || node.op == "reshape" {
            node.for_each_child(&mut |c| self.classify(c, false, bound, pset, acc));
        } else if is_array_producer_op(node) {
            if is_reduction(node) {
                let inner = reduction_bound(node, bound);
                if let Some(b) = &node.expr {
                    self.classify(b, val, &inner, pset, acc);
                }
                if let Some(f) = &node.filter {
                    self.classify(f, val, &inner, pset, acc);
                }
                for a in &node.args {
                    self.classify(a, false, &inner, pset, acc);
                }
            } else {
                node.for_each_child(&mut |c| self.classify(c, false, bound, pset, acc));
            }
        } else if crate::op_registry::is_elementwise_node(node) {
            for a in &node.args {
                self.classify(a, val, bound, pset, acc);
            }
        } else {
            node.for_each_child(&mut |c| self.classify(c, false, bound, pset, acc));
        }
    }

    /// Every name `name`'s expansion reads or binds that is not one of its
    /// parameters (memoized per definition).
    fn template_names(&mut self, name: &str) -> Rc<HashSet<String>> {
        if let Some(n) = self.names.get(name) {
            return Rc::clone(n);
        }
        let Some(t) = self.template(name) else {
            return Rc::new(HashSet::new());
        };
        let mut out = HashSet::new();
        self.used_names(&t.1, &mut out, &mut HashSet::new());
        for p in &t.0 {
            out.remove(p);
        }
        let out = Rc::new(out);
        self.names.insert(name.to_string(), Rc::clone(&out));
        out
    }

    /// Every name `e` reads or binds: variable references and, on every
    /// node, the symbols it binds, a range's `of` parents, `wrt` and `dim`,
    /// through every expression-bearing field; a reference contributes its
    /// expansion's names ([`Self::template_names`]) and its bindings'.
    fn used_names(&mut self, e: &Expr, out: &mut HashSet<String>, seen: &mut HashSet<usize>) {
        let node = match e {
            Expr::Variable(n) => {
                out.insert(n.clone());
                return;
            }
            Expr::Operator(node) => node,
            _ => return,
        };
        if !seen.insert(node_key(node)) {
            return;
        }
        if node.op == APPLY_OP
            && let Some(name) = node.name.as_deref()
            && self.template(name).is_some()
        {
            out.extend(self.template_names(name).iter().cloned());
            for v in node.bindings.iter().flat_map(|b| b.values()) {
                self.used_names(v, out, seen);
            }
            return;
        }
        node.for_each_binder(Binders::SCOPE, |n| {
            out.insert(n.to_string());
        });
        for spec in node.ranges.iter().flat_map(|r| r.values()) {
            if let RangeSpec::IndexSetRef { of: Some(of), .. } = spec {
                out.extend(of.iter().cloned());
            }
        }
        for name in [&node.wrt, &node.dim].into_iter().flatten() {
            out.insert(name.clone());
        }
        node.for_each_child(&mut |c| self.used_names(c, out, seen));
    }

    /// The cellwise variant of `name` for the names `split` (mixed
    /// parameters bound to arrays, and shaped free names the body reads in a
    /// value position): `name`'s parameters plus a fresh `x_cell` per split
    /// name, which replaces `x` in each of its value positions, through the
    /// references the body makes. Registered once per `(name, split)` under a
    /// placeholder name ([`cw_placeholder`]); [`name_cellwise_variants`] names
    /// it `<name>.cellwise<k>` once every lift is done.
    ///
    /// With `at_axes`, a body that computes arrays ([`Self::body_axes`]) has
    /// each read at the cell too: a fresh `a_at` per axis `a`, in name order, is
    /// the cell's position along it, and each array is gathered at the positions of its
    /// own axes, so arrays in different orders align by name (§4.3.4).
    ///
    /// With `rank` above 0 it also gets the cell's position along that many
    /// leading axes, and reads there the arrays without named axes that the body
    /// computes ([`Self::body_extents`]; §4.3.4 rule 2).
    fn cellwise(
        &mut self,
        name: &str,
        split: &[String],
        at_axes: bool,
        rank: usize,
    ) -> (String, CellwiseMap) {
        let key = (name.to_string(), split.to_vec(), at_axes, rank);
        if let Some(hit) = self.cellwise.get(&key) {
            return hit.clone();
        }
        let t = self
            .template(name)
            .expect("a cellwise variant of a known definition");
        let (params, body) = &*t;
        let mut taken: HashSet<String> = params.iter().cloned().collect();
        taken.extend(self.template_names(name).iter().cloned());
        let mut fresh = |x: &str, suffix: &str| {
            let mut c = format!("{x}{suffix}");
            while taken.contains(&c) {
                c.push('_');
            }
            taken.insert(c.clone());
            c
        };
        let mut m = CellMap::default();
        for x in split {
            m.names.insert(x.clone(), fresh(x, "_cell"));
        }
        if at_axes {
            let axes: BTreeSet<String> = self
                .body_axes(name, true)
                .iter()
                .flatten()
                .cloned()
                .collect();
            for a in axes {
                let at = fresh(&a, "_at");
                m.axes.insert(a, at);
            }
        }
        m.positions = (1..=rank).map(|d| fresh(&format!("p{d}"), "_at")).collect();
        let nbody = self.cell_subst(body, true, &BTreeSet::new(), &m);
        let mut decl = self.registry[name].as_object().cloned().unwrap_or_default();
        for f in ["match", "where", "priority"] {
            decl.shift_remove(f);
        }
        // reached by its references only (esm-spec §9.6.1)
        decl.insert("reference_only".to_string(), Value::Bool(true));
        let mut ps: Vec<Value> = params.iter().cloned().map(Value::String).collect();
        ps.extend(split.iter().map(|x| Value::String(m.names[x].clone())));
        ps.extend(m.axes.values().cloned().map(Value::String));
        ps.extend(m.positions.iter().cloned().map(Value::String));
        decl.insert("params".to_string(), Value::Array(ps));
        decl.insert(
            "body".to_string(),
            serde_json::to_value(&nbody).unwrap_or(Value::Null),
        );
        let decl = Value::Object(decl);
        let canon = crate::lower_expression_templates::canonical_compact_value(&decl);
        let mut n = 0;
        let mut vn = cw_placeholder(name, split, n);
        while let Some(existing) = self.registry.get(&vn) {
            if crate::lower_expression_templates::canonical_compact_value(existing) == canon {
                break;
            }
            n += 1;
            vn = cw_placeholder(name, split, n);
        }
        if !self.registry.contains_key(&vn) {
            self.registry.insert(vn.clone(), decl);
        }
        let res = (vn, Rc::new(m));
        self.cellwise.insert(key, res.clone());
        res
    }

    /// `e` with each name of `m` replaced by its cellwise parameter in its
    /// value positions (`val`), through nested references by their roles.
    fn cell_subst(&mut self, e: &Expr, val: bool, bound: &BTreeSet<String>, m: &CellMap) -> Expr {
        let node = match e {
            Expr::Variable(n) => {
                if val
                    && !bound.contains(n)
                    && let Some(c) = m.names.get(n)
                {
                    return Expr::Variable(c.clone());
                }
                return e.clone();
            }
            Expr::Operator(node) => node,
            _ => return e.clone(),
        };
        if !val {
            return e.clone();
        }
        if !m.axes.is_empty()
            && let Some(axes) = self.faq_axes(node)
        {
            return index_at(e, axes.iter().map(|a| m.axes[a].clone()));
        }
        if !m.positions.is_empty()
            && let Some(extents) =
                crate::shape_cover::unnamed_extents(node, &[], self.set_size, &HashMap::new())
        {
            return crate::shape_cover::read_by_position(e, &extents, &m.positions);
        }
        if node.op == APPLY_OP {
            let Some(r) = self.roles(node.name.as_deref()) else {
                return e.clone();
            };
            let empty = HashMap::new();
            let b = node.bindings.as_ref().unwrap_or(&empty);
            let mut nb: HashMap<String, Expr> = HashMap::new();
            let mut split: Vec<String> = Vec::new();
            let mut cellb: HashMap<String, Expr> = HashMap::new();
            let mut keys: Vec<&String> = b.keys().collect();
            keys.sort();
            for k in keys {
                let v = &b[k];
                match r.of(k) {
                    Role::Value | Role::Unread => {
                        nb.insert(k.clone(), self.cell_subst(v, true, bound, m));
                    }
                    Role::Mixed => {
                        nb.insert(k.clone(), v.clone());
                        let c = self.cell_subst(v, true, bound, m);
                        if c != *v {
                            split.push(k.clone());
                            cellb.insert(k.clone(), c);
                        }
                    }
                    _ => {
                        nb.insert(k.clone(), v.clone());
                    }
                }
            }
            for n in &r.free_value {
                if bound.contains(n) {
                    continue;
                }
                let Some(c) = m.names.get(n) else {
                    continue;
                };
                split.push(n.clone());
                cellb.insert(n.clone(), Expr::Variable(c.clone()));
            }
            let name = node.name.clone().unwrap_or_default();
            let at_axes = !m.axes.is_empty() && !self.body_axes(&name, false).is_empty();
            let rank = match m.positions.len() {
                0 => 0,
                _ => self.body_extents(&name).len(),
            };
            if split.is_empty() && !at_axes && rank == 0 {
                if nb == *b {
                    return e.clone();
                }
                let mut out = ExpressionNode::clone(node);
                out.bindings = Some(nb);
                return Expr::operator(out);
            }
            split.sort();
            let (vn, im) = self.cellwise(&name, &split, at_axes, rank);
            for x in &split {
                nb.insert(
                    im.names[x].clone(),
                    cellb.remove(x).expect("a cell binding"),
                );
            }
            for (a, at) in &im.axes {
                let here = m.axes[&axis_at_call(node, a)].clone();
                nb.insert(at.clone(), Expr::Variable(here));
            }
            for (at, here) in im.positions.iter().zip(&m.positions) {
                nb.insert(at.clone(), Expr::Variable(here.clone()));
            }
            let mut out = ExpressionNode::clone(node);
            out.name = Some(vn);
            out.bindings = Some(nb);
            return Expr::operator(out);
        }
        let mut out = ExpressionNode::clone(node);
        let mut changed = false;
        if node.op == "index" {
            let m = &m.names_only();
            for a in out.args.iter_mut().skip(1) {
                let r = self.cell_subst(a, true, bound, m);
                changed |= r != *a;
                *a = r;
            }
        } else if is_array_producer_op(node) {
            if !is_reduction(node) {
                return e.clone();
            }
            let inner = reduction_bound(node, bound);
            let m = &m.names_only();
            if let Some(b) = &node.expr {
                let r = self.cell_subst(b, true, &inner, m);
                changed |= r != **b;
                out.expr = Some(Box::new(r));
            }
            if let Some(f) = &node.filter {
                let r = self.cell_subst(f, true, &inner, m);
                changed |= r != **f;
                out.filter = Some(Box::new(r));
            }
        } else if crate::op_registry::is_elementwise_node(node) {
            for a in out.args.iter_mut() {
                let r = self.cell_subst(a, true, bound, m);
                changed |= r != *a;
                *a = r;
            }
        }
        if changed {
            Expr::operator(out)
        } else {
            e.clone()
        }
    }
}

/// What [`EwContext::classify`] collects of a body.
#[derive(Default)]
struct ClassifyAcc {
    /// Parameters read in a value position.
    vals: HashSet<String>,
    /// Parameters read whole.
    arrs: HashSet<String>,
    /// Free names read in a value position.
    free: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ValueOperand {
    Variable(String),
    /// A FAQ in a value position supplies its output axes as a whole.
    NamedAxes(Vec<String>),
}

impl ValueOperand {
    fn axes<'a>(&'a self, shapes: &'a HashMap<String, Vec<String>>) -> Option<&'a [String]> {
        match self {
            Self::Variable(name) => shapes.get(name).map(Vec::as_slice),
            Self::NamedAxes(axes) => Some(axes),
        }
    }
}

/// The extent of an index set, where it is known.
type SetSize<'a> = &'a dyn Fn(&str) -> Option<i64>;

type WalkSeen = HashSet<(usize, Position, Vec<String>)>;

/// Where [`walk`] stands with respect to the applications around it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Position {
    /// Inside an application.
    inside: bool,
    /// Inside a binding of one: a definition reads whole an array its own body
    /// computes, but is applied per element to an array it is given (esm-spec
    /// §9.6.11).
    argument: bool,
}

impl Position {
    const INSIDE: Position = Position {
        inside: true,
        argument: false,
    };
    const ARGUMENT: Position = Position {
        inside: true,
        argument: true,
    };

    fn at(self, node: &ExpressionNode) -> Position {
        Position {
            inside: self.inside || node.template_origin.is_some(),
            argument: self.argument || node.template_argument.is_some(),
        }
    }
}

/// Give `f` every array read in a value position of `expr` (esm-spec §9.6.11),
/// and whether it makes an application elementwise: a name read inside one, and
/// an array-valued `faq` a reference is given. Whether a variable is an array is
/// the caller's to decide. Outside a reference the value positions are the
/// operands of elementwise operators, the positions the per-cell reading
/// commutes with. Inside one they are also the body and filter of a reduction
/// `faq` and the subscripts of an `index`, where a definition reads its
/// scalar-role parameters: a reference is read through its body's reads
/// ([`EwContext::body_reads`]), a parameter where it is bound, never expanded.
/// The root of an expansion ([`ExpressionNode::template_origin`]) is inside too.
/// A name a reduction binds as a loop symbol is not a read. An `index` base
/// and every operand an op consumes whole are array positions, not visited.
/// Each node is visited once per `(bound, at)`.
fn walk(
    ctx: &mut EwContext<'_>,
    expr: &Expr,
    bound: &BTreeSet<String>,
    at: Position,
    seen: &mut WalkSeen,
    f: &mut dyn FnMut(ValueOperand, bool),
) {
    let node = match expr {
        Expr::Variable(n) => {
            if !bound.contains(n) {
                f(ValueOperand::Variable(n.clone()), at.inside);
            }
            return;
        }
        Expr::Operator(node) => node,
        _ => return,
    };
    if !seen.insert((node_key(node), at, bound.iter().cloned().collect())) {
        return;
    }
    let at = at.at(node);
    let inside = at.inside;
    if node.op == APPLY_OP {
        let Some(name) = node.name.as_deref() else {
            return;
        };
        for (operand, applied) in ctx.body_reads(name).iter() {
            match operand {
                ValueOperand::Variable(n) => match node.bindings.as_ref().and_then(|b| b.get(n)) {
                    Some(v) => walk(ctx, v, bound, Position::ARGUMENT, seen, f),
                    None if !bound.contains(n) => f(operand.clone(), true),
                    None => {}
                },
                ValueOperand::NamedAxes(axes) => {
                    let axes = axes.iter().map(|a| axis_at_call(node, a)).collect();
                    f(ValueOperand::NamedAxes(axes), *applied || at.argument);
                }
            }
        }
        return;
    }
    if let Some(axes) = ctx.faq_axes(node) {
        f(ValueOperand::NamedAxes(axes), at.argument);
        return;
    }
    match node.op.as_str() {
        "index" if inside => {
            for a in node.args.iter().skip(1) {
                walk(ctx, a, bound, at, seen, f);
            }
        }
        "index" | "const" | "reshape" => {}
        _ if is_array_producer_op(node) && inside && is_reduction(node) => {
            let inner = reduction_bound(node, bound);
            if let Some(b) = &node.expr {
                walk(ctx, b, &inner, at, seen, f);
            }
            if let Some(b) = &node.filter {
                walk(ctx, b, &inner, at, seen, f);
            }
        }
        _ if is_array_producer_op(node) => {}
        _ if crate::op_registry::is_elementwise_node(node) => {
            for a in &node.args {
                walk(ctx, a, bound, at, seen, f);
            }
        }
        _ => {}
    }
}

/// Whether `e` holds an application of a definition: a reference, or the root
/// of an expansion.
pub(crate) fn holds_application(e: &Expr) -> bool {
    match e {
        Expr::Operator(node) => {
            node.op == APPLY_OP
                || node.template_origin.is_some()
                || node.any_child(&mut holds_application)
        }
        _ => false,
    }
}

/// Shaped operand candidates in the order [`walk`] visits `expr`.
fn reads_of(ctx: &mut EwContext<'_>, expr: &Expr) -> Vec<(ValueOperand, bool)> {
    let mut out = Vec::new();
    walk(
        ctx,
        expr,
        &BTreeSet::new(),
        Position::default(),
        &mut HashSet::new(),
        &mut |operand, inside| out.push((operand, inside)),
    );
    out
}

/// The operator of an anonymous array ([`is_anonymous_array`]) that `e` binds,
/// itself or in a definition it references, to a parameter read as a value. With
/// `argument`, `e` is such a binding, and an anonymous array on its value path
/// counts too, also one a definition computes.
/// `applied` where `e` is in a definition's body or a binding, whose value
/// positions are those [`walk`] visits `inside`. Each body is read once.
fn anonymous_argument(
    ctx: &mut EwContext<'_>,
    e: &Expr,
    applied: bool,
    argument: bool,
    seen: &mut HashSet<(usize, bool, bool)>,
) -> Option<String> {
    let Expr::Operator(node) = e else { return None };
    // A written-out call reads its definition's text and its arguments where
    // they stand.
    let argument = argument || node.template_argument.is_some();
    let applied = applied || node.template_origin.is_some();
    if !seen.insert((node_key(node), applied, argument)) || ctx.faq_axes(node).is_some() {
        return None;
    }
    if node.op == APPLY_OP {
        let name = node.name.as_deref()?;
        let roles = ctx.roles(Some(name))?;
        let mut bindings: Vec<_> = node.bindings.iter().flatten().collect();
        bindings.sort_by_key(|(p, _)| *p);
        for (p, v) in bindings {
            if matches!(roles.of(p), Role::Value | Role::Mixed)
                && let Some(op) = anonymous_argument(ctx, v, true, true, seen)
            {
                return Some(op);
            }
        }
        let key = (name.to_string(), argument);
        if let Some(known) = ctx.body_anonymous.get(&key) {
            return known.clone();
        }
        let body = ctx.template(name)?;
        let found = anonymous_argument(ctx, &body.1, true, argument, &mut HashSet::new());
        ctx.body_anonymous.insert(key, found.clone());
        return found;
    }
    if is_anonymous_array(node) {
        return argument.then(|| node.op.clone());
    }
    let read: Vec<&Expr> = if node.op == "index" {
        node.args.iter().skip(1).filter(|_| applied).collect()
    } else if is_array_producer_op(node) {
        let inner = [node.expr.as_deref(), node.filter.as_deref()];
        let reduces = applied && is_reduction(node);
        inner.into_iter().flatten().filter(|_| reduces).collect()
    } else if crate::op_registry::is_elementwise_node(node) {
        node.args.iter().collect()
    } else {
        Vec::new()
    };
    (read.into_iter()).find_map(|e| anonymous_argument(ctx, e, applied, argument, seen))
}

/// `array_shape_mismatch` when a reference in `rhs` reads an anonymous array
/// in a value position: it has no index sets, so nothing says which element
/// each cell reads (esm-spec §9.6.11). An anonymous array of the definition's own
/// body is not an argument.
fn refuse_anonymous_arrays(ctx: &mut EwContext<'_>, rhs: &Expr, lhs: &Expr) -> Result<(), String> {
    let found = anonymous_argument(ctx, rhs, false, false, &mut HashSet::new());
    let Some(op) = found else {
        return Ok(());
    };
    let lhs = match lhs {
        Expr::Variable(n) => n.clone(),
        other => other.to_string(),
    };
    let (array, instead) = match op.as_str() {
        "faq" => (
            "a `faq` with an output index over an inline interval or a singleton axis",
            "; range each output index of the `faq` over a declared index set \
             ({\"from\": <index set>})",
        ),
        op => (&*format!("a `{op}` node"), ""),
    };
    Err(format!(
        "array_shape_mismatch: '{lhs}': a template application reads an anonymous array \
         ({array}) where its body reads a scalar; an array argument of an elementwise \
         application must be declared over index sets, so each cell knows which element it \
         reads (esm-spec §9.6.11){instead}"
    ))
}

/// Lift every equation of `model` that applies a definition of `registry`
/// elementwise (see the module docs), and give each lifted variable that was
/// declared without a `shape` the index sets it was lifted over. Returns those
/// shapes, by variable name. A variable declared `shape: []` is a scalar and
/// is never lifted. A field initial condition `ic(x) = rhs` is lifted over
/// `x`'s declared shape. The cellwise variants the lift makes are added to
/// `registry` under placeholder names; [`name_cellwise_variants`] names them.
/// `set_size` is the extent of an index set, where it is known.
///
/// The shapes come from [`plan_elementwise_lift`], which decides them all
/// before anything is rewritten, so what a lifted body gathers does not
/// depend on the order of the equations.
///
/// # Errors
///
/// As [`plan_elementwise_lift`], and `array_shape_mismatch` when an array
/// read names an index set the lifted result is not shaped over, or one without
/// named axes does not have the result's extents or one element. On an error
/// no equation is changed (cellwise variants already registered stay).
pub(crate) fn lift_elementwise_applications_with(
    model: &mut Model,
    set_size: SetSize<'_>,
    registry: &mut IndexMap<String, Value>,
) -> Result<HashMap<String, Vec<String>>, String> {
    if !model.equations.iter().any(|e| holds_application(&e.rhs)) {
        return Ok(HashMap::new());
    }
    let mut ctx = EwContext::with_sizes(registry, set_size);
    let LiftPlan {
        shapes,
        lifts,
        lifted,
    } = plan_elementwise_lift(model, &mut ctx)?;
    let shapes = crate::shape_cover::operand_shapes(model, set_size, shapes);
    let mut rewritten: Vec<(usize, Expr)> = Vec::new();
    for (k, lift) in lifts.into_iter().enumerate() {
        let Some((lhs, axes)) = lift else { continue };
        let rhs = &model.equations[k].rhs;
        let loops = fresh_loops(&mut ctx, rhs, axes.len());
        let mut l = Lift::new(&mut ctx, &axes, &loops, &shapes, &lhs);
        let body = intern_tree(&l.at_cell(rhs, &BTreeSet::new(), false)?);
        rewritten.push((k, faq_over(body, &axes, loops)));
    }
    for (k, rhs) in rewritten {
        model.equations[k].rhs = rhs;
    }
    for (name, axes) in &lifted {
        if let Some(var) = model.variables.get_mut(name) {
            var.shape = Some(axes.clone());
        }
    }
    Ok(lifted)
}

/// What [`plan_elementwise_lift`] decides about a model, before anything is
/// rewritten.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct LiftPlan {
    /// Every array variable, by name, as the lift reads it: the declared
    /// non-empty shapes, and the elementwise shape (§4.3.4) of each variable
    /// declared without a `shape` whose bare `x = …` definition is elementwise
    /// over shaped operands, lifted or not.
    pub(crate) shapes: HashMap<String, Vec<String>>,
    /// Per equation, in `model.equations` order: the name it defines (a
    /// derivative's or an initial condition's state) and the index sets its right-hand side is
    /// lifted over, or `None` when it is not lifted.
    pub(crate) lifts: Vec<Option<(String, Vec<String>)>>,
    /// The variables declared without a `shape` that a lift defines, with the
    /// index sets it defines them over.
    pub(crate) lifted: HashMap<String, Vec<String>>,
}

/// Decide, without rewriting anything, which equations of `model` the
/// elementwise lift rewrites and every shape it reads ([`LiftPlan`]).
///
/// The shape of a variable declared without one follows from the shapes of
/// the names its definition reads, so the definitions are resolved in
/// dependency order ([`crate::structural::dependency_first_order`]): each
/// after every definition it reads, whatever the order of the equations. Each
/// right-hand side is walked once. Errors are reported only against those
/// final shapes. A variable on a cycle of definitions (an algebraic loop,
/// which the build refuses on its own) is resolved with the definition that
/// closes the cycle read as unshaped.
///
/// # Errors
///
/// `array_shape_mismatch` (esm-spec §9.6.11, §4.3.4) when a lifted variable
/// declared without a `shape` has no one shape (its definition reads itself
/// through a cycle of definitions, or another equation also defines it), when
/// the index sets a right-hand side is lifted over name one index set twice,
/// and when a reference of any equation reads an anonymous array
/// ([`is_anonymous_array`]) in a value position, which has no index sets to
/// align by.
fn plan_elementwise_lift(model: &Model, ctx: &mut EwContext<'_>) -> Result<LiftPlan, String> {
    let mut shapes: HashMap<String, Vec<String>> = model
        .variables
        .iter()
        .filter_map(|(n, v)| match &v.shape {
            Some(s) if !s.is_empty() => Some((n.clone(), s.clone())),
            _ => None,
        })
        .collect();
    for eq in &model.equations {
        refuse_anonymous_arrays(ctx, &eq.rhs, &eq.lhs)?;
    }
    let targets: Vec<Option<(String, bool)>> = model
        .equations
        .iter()
        .map(|eq| match &eq.lhs {
            Expr::Variable(n) => Some((n.clone(), false)),
            other => crate::flatten::extract_ddt_dependent(other)
                .or_else(|| crate::flatten::extract_ic_target(other))
                .map(|t| (t, true)),
        })
        .collect();
    let reads: Vec<Vec<(ValueOperand, bool)>> = model
        .equations
        .iter()
        .map(|eq| reads_of(ctx, &eq.rhs))
        .collect();
    let mut def_of: HashMap<&str, usize> = HashMap::new();
    let mut defs: Vec<usize> = Vec::new();
    for (k, target) in targets.iter().enumerate() {
        let Some((name, false)) = target else {
            continue;
        };
        let undeclared = model.variables.get(name).is_none_or(|v| v.shape.is_none());
        if undeclared && !def_of.contains_key(name.as_str()) {
            def_of.insert(name.as_str(), defs.len());
            defs.push(k);
        }
    }
    let deps: Vec<Vec<usize>> = defs
        .iter()
        .map(|&k| {
            reads[k]
                .iter()
                .filter_map(|(operand, _)| match operand {
                    ValueOperand::Variable(name) => def_of.get(name.as_str()).copied(),
                    ValueOperand::NamedAxes(_) => None,
                })
                .collect()
        })
        .collect();
    for d in crate::structural::dependency_first_order(&deps) {
        let k = defs[d];
        if let Some(axes) = union_axes(reads[k].iter().filter_map(|(o, _)| o.axes(&shapes))) {
            let (name, _) = targets[k].as_ref().expect("a definition has a target");
            shapes.insert(name.clone(), axes);
        }
    }
    let mut lifts: Vec<Option<(String, Vec<String>)>> = vec![None; model.equations.len()];
    let mut lifted: HashMap<String, Vec<String>> = HashMap::new();
    for (k, target) in targets.iter().enumerate() {
        let Some((lhs, is_state)) = target else {
            continue;
        };
        if !reads[k]
            .iter()
            .any(|(operand, inside)| *inside && operand.axes(&shapes).is_some())
        {
            continue;
        }
        let declared = model.variables.get(lhs).and_then(|v| v.shape.as_ref());
        let axes = match declared {
            // `shape: []` declares a scalar (esm-spec §4.3.1): never lifted.
            Some(s) if s.is_empty() => continue,
            Some(s) => s.clone(),
            // A derivative or an initial condition takes its state's declared
            // shape only.
            None if *is_state => continue,
            None => {
                let axes = union_axes(reads[k].iter().filter_map(|(o, _)| o.axes(&shapes)))
                    .ok_or_else(|| format!("array_shape_mismatch: '{lhs}': no array operand"))?;
                if shapes.get(lhs) != Some(&axes) {
                    return Err(format!(
                        "array_shape_mismatch: '{lhs}': its elementwise application is over \
                         {axes:?}, but its definition reads itself through a cycle of \
                         definitions, or another equation also defines it, so it has no one \
                         shape (esm-spec §9.6.11)"
                    ));
                }
                axes
            }
        };
        if (1..axes.len()).any(|d| axes[..d].contains(&axes[d])) {
            return Err(format!(
                "array_shape_mismatch: '{lhs}': the elementwise application is over \
                 {axes:?}, which names one index set twice, so a read has no single \
                 axis to align to (esm-spec §9.6.11)"
            ));
        }
        if declared.is_none() {
            lifted.insert(lhs.clone(), axes.clone());
        }
        lifts[k] = Some((lhs.clone(), axes));
    }
    Ok(LiftPlan {
        shapes,
        lifts,
        lifted,
    })
}

/// `expr` with every structurally identical subtree one shared node, as load
/// interns a document ([`crate::intern`]): the native tape's value numbering
/// keys a node by its address, so the lifted body shares what it repeats.
fn intern_tree(expr: &Expr) -> Expr {
    fn go(e: &Expr, memo: &mut HashMap<*const ExpressionNode, Expr>) -> Expr {
        let Expr::Operator(node) = e else {
            return e.clone();
        };
        let key = std::sync::Arc::as_ptr(node);
        if let Some(hit) = memo.get(&key) {
            return hit.clone();
        }
        let out = Expr::operator(node.map_children(&mut |c| go(c, memo)));
        memo.insert(key, out.clone());
        out
    }
    let _intern = crate::intern::InternScope::new();
    go(expr, &mut HashMap::new())
}

/// The index sets an elementwise application over shaped operands runs
/// over: the union of their index sets, in order of first appearance
/// (§4.3.4). `None` when no read is shaped.
fn union_axes<'a>(shapes: impl IntoIterator<Item = &'a [String]>) -> Option<Vec<String>> {
    let mut out: Option<Vec<String>> = None;
    for s in shapes {
        let acc = out.get_or_insert_with(Vec::new);
        for axis in s {
            if !acc.contains(axis) {
                acc.push(axis.clone());
            }
        }
    }
    out
}

/// `n` loop names that no name `expr` reads or binds uses (a reference's
/// expansion's names included, [`EwContext::used_names`]).
pub(crate) fn fresh_loops(ctx: &mut EwContext<'_>, expr: &Expr, n: usize) -> Vec<String> {
    let mut used: HashSet<String> = HashSet::new();
    ctx.used_names(expr, &mut used, &mut HashSet::new());
    let mut prefix = "_p".to_string();
    loop {
        let loops: Vec<String> = (0..n).map(|d| format!("{prefix}{d}")).collect();
        if loops.iter().all(|l| !used.contains(l)) {
            return loops;
        }
        prefix.insert(0, '_');
    }
}

/// One lift: the result's index sets and the loop symbol over each.
pub(crate) struct Lift<'c, 'r, 'a> {
    ctx: &'c mut EwContext<'r>,
    axes: &'a [String],
    loops: &'a [String],
    shapes: &'a HashMap<String, Vec<String>>,
    lhs: &'a str,
    /// Where an array without named axes is read, when not at `loops`.
    positions: Option<&'a [CellPosition]>,
    memo: HashMap<(usize, bool, Vec<String>), Expr>,
}

/// One axis along which arrays without named axes are read by position.
pub(crate) struct CellPosition {
    /// The loop that numbers its elements from 1.
    pub(crate) symbol: String,
    /// How many there are, where known.
    pub(crate) extent: Option<i64>,
}

impl<'c, 'r, 'a> Lift<'c, 'r, 'a> {
    /// A lift over `axes`, its loop symbols `loops`.
    pub(crate) fn new(
        ctx: &'c mut EwContext<'r>,
        axes: &'a [String],
        loops: &'a [String],
        shapes: &'a HashMap<String, Vec<String>>,
        lhs: &'a str,
    ) -> Self {
        Lift {
            ctx,
            axes,
            loops,
            shapes,
            lhs,
            positions: None,
            memo: HashMap::new(),
        }
    }

    /// The same lift for an equation that writes some of the cells: `positions`
    /// are the axes of those, along which it reads arrays without named axes.
    pub(crate) fn over_cells(mut self, positions: &'a [CellPosition]) -> Self {
        self.positions = Some(positions);
        self
    }

    /// The loops an array without named axes is read at.
    fn position_loops(&self) -> Vec<String> {
        match self.positions {
            Some(positions) => positions.iter().map(|p| p.symbol.clone()).collect(),
            None => self.loops.to_vec(),
        }
    }

    /// `expr` read at the current cell: every shaped read [`walk`] visits
    /// gathered at the loops its index sets name; a reference stays a
    /// reference, its bindings read at the cell by role. `inside` as for
    /// [`walk`].
    pub(crate) fn at_cell(
        &mut self,
        expr: &Expr,
        bound: &BTreeSet<String>,
        inside: bool,
    ) -> Result<Expr, String> {
        let node = match expr {
            Expr::Variable(n) if !bound.contains(n) => {
                return match self.shapes.get(n) {
                    Some(shape) if !shape.is_empty() => self.gather(expr, shape),
                    _ => Ok(expr.clone()),
                };
            }
            Expr::Operator(node) => node,
            _ => return Ok(expr.clone()),
        };
        let key = (
            node_key(node),
            inside,
            bound.iter().cloned().collect::<Vec<_>>(),
        );
        if let Some(hit) = self.memo.get(&key) {
            return Ok(hit.clone());
        }
        let out = self.at_cell_op(expr, node, bound, inside)?;
        self.memo.insert(key, out.clone());
        Ok(out)
    }

    fn at_cell_op(
        &mut self,
        expr: &Expr,
        node: &ExpressionNode,
        bound: &BTreeSet<String>,
        inside: bool,
    ) -> Result<Expr, String> {
        // The outer lift needs one cell of a FAQ in a value position. Its
        // output index names are local, so align by the index sets they range over.
        if let Some(axes) = self.ctx.faq_axes(node) {
            if !self.has_unnamed_axis() || axes.iter().all(|a| self.loop_over(a).is_some()) {
                return self.gather(expr, &axes);
            }
            let extents: Vec<_> = axes.iter().map(|a| (self.ctx.set_size)(a)).collect();
            return self.gather_by_position(expr, &extents);
        }
        let axes = if self.positions.is_some() {
            &[]
        } else {
            self.axes
        };
        if let Some(extents) =
            crate::shape_cover::unnamed_extents(node, axes, self.ctx.set_size, self.shapes)
        {
            return self.gather_by_position(expr, &extents);
        }
        if node.op == APPLY_OP {
            return self.reference(expr, node, bound);
        }
        let inside = inside || node.template_origin.is_some();
        let mut out = ExpressionNode::clone(node);
        match node.op.as_str() {
            "index" => {
                if !inside {
                    return Ok(expr.clone());
                }
                for a in out.args.iter_mut().skip(1) {
                    *a = self.at_cell(a, bound, true)?;
                }
            }
            _ if is_array_producer_op(node) => {
                if !(inside && is_reduction(node)) {
                    return Ok(expr.clone());
                }
                let inner = reduction_bound(node, bound);
                if let Some(b) = &node.expr {
                    out.expr = Some(Box::new(self.at_cell(b, &inner, true)?));
                }
                if let Some(b) = &node.filter {
                    out.filter = Some(Box::new(self.at_cell(b, &inner, true)?));
                }
            }
            _ if crate::op_registry::is_elementwise_node(node) => {
                for a in out.args.iter_mut() {
                    *a = self.at_cell(a, bound, inside)?;
                }
            }
            _ => return Ok(expr.clone()),
        }
        Ok(Expr::operator(out))
    }

    /// Whether `v`, read at a call site in a value position, reads an array in
    /// one.
    fn reads_shaped(&mut self, v: &Expr, bound: &BTreeSet<String>) -> bool {
        let mut found = false;
        let shapes = self.shapes;
        walk(
            self.ctx,
            v,
            bound,
            Position::INSIDE,
            &mut HashSet::new(),
            &mut |operand, _| {
                found |= operand.axes(shapes).is_some_and(|axes| !axes.is_empty());
            },
        );
        found
    }

    /// The reference `expr` read at the cell: each binding by its
    /// parameter's role; a mixed parameter bound to an array, a shaped free name
    /// and the arrays the body computes through the cellwise variant.
    fn reference(
        &mut self,
        expr: &Expr,
        node: &ExpressionNode,
        bound: &BTreeSet<String>,
    ) -> Result<Expr, String> {
        let Some(r) = self.ctx.roles(node.name.as_deref()) else {
            return Ok(expr.clone());
        };
        let empty = HashMap::new();
        let b = node.bindings.as_ref().unwrap_or(&empty);
        let mut nb: HashMap<String, Expr> = HashMap::new();
        let mut split: Vec<String> = Vec::new();
        let mut cellb: HashMap<String, Expr> = HashMap::new();
        let mut keys: Vec<&String> = b.keys().collect();
        keys.sort();
        for k in keys {
            let v = &b[k];
            match r.of(k) {
                // An unread parameter's binding is dead, but it is read at the
                // cell like a scalar-role one, so the lifted body holds no
                // whole array (esm-spec §9.6.11, §4.3.1). One named only in a
                // scalar field (a range's `from`, `wrt`) keeps its binding.
                Role::Value | Role::Unread => {
                    let c = self.at_cell(v, bound, true)?;
                    nb.insert(k.clone(), c);
                }
                Role::Mixed if self.reads_shaped(v, bound) => {
                    nb.insert(k.clone(), v.clone());
                    split.push(k.clone());
                    let c = self.at_cell(v, bound, true)?;
                    cellb.insert(k.clone(), c);
                }
                _ => {
                    nb.insert(k.clone(), v.clone());
                }
            }
        }
        for n in &r.free_value {
            if bound.contains(n) || self.shapes.get(n).is_none_or(|s| s.is_empty()) {
                continue;
            }
            split.push(n.clone());
            let c = self.at_cell(&Expr::Variable(n.clone()), bound, true)?;
            cellb.insert(n.clone(), c);
        }
        let mut out = ExpressionNode::clone(node);
        let name = node.name.clone().unwrap_or_default();
        let at_axes = !self.ctx.body_axes(&name, false).is_empty();
        let extents = self.ctx.body_extents(&name);
        if !split.is_empty() || at_axes || !extents.is_empty() {
            self.fits(expr, &extents)?;
            split.sort();
            let (vn, m) = self.ctx.cellwise(&name, &split, at_axes, extents.len());
            for x in &split {
                nb.insert(m.names[x].clone(), cellb.remove(x).expect("a cell binding"));
            }
            for (a, at) in &m.axes {
                let axis = axis_at_call(node, a);
                let l = self
                    .loop_over(&axis)
                    .ok_or_else(|| self.misaligned(expr, std::slice::from_ref(&axis), &axis))?;
                nb.insert(at.clone(), Expr::Variable(l));
            }
            for (at, l) in m.positions.iter().zip(self.position_loops()) {
                nb.insert(at.clone(), Expr::Variable(l));
            }
            out.name = Some(vn);
        }
        out.bindings = Some(nb);
        Ok(Expr::operator(out))
    }

    /// `array_shape_mismatch` when an array without named axes that `expr`
    /// computes, with `extents` other than 1, does not have the result's.
    fn fits(&self, expr: &Expr, extents: &Extents) -> Result<(), String> {
        let sizes: Vec<Option<i64>> = match self.positions {
            Some(positions) => positions.iter().map(|p| p.extent).collect(),
            None => self.axes.iter().map(|a| (self.ctx.set_size)(a)).collect(),
        };
        let differs = |(size, seen): (&Option<i64>, &BTreeSet<i64>)| {
            size.is_some_and(|n| seen.iter().any(|m| *m != n))
        };
        if extents.len() <= sizes.len() && !sizes.iter().zip(extents).any(differs) {
            return Ok(());
        }
        Err(format!(
            "array_shape_mismatch: '{}': '{expr}' computes an array of extents {}, an operand of a \
             result over {:?} (esm-spec §4.3.4)",
            self.lhs,
            written(extents),
            self.axes
        ))
    }

    /// `index(expr, …)` with each of `expr`'s index sets read at the loop over
    /// the same index set of the result, so a read over a subset of the
    /// result's index sets replicates along the rest (§4.3.4). A shape that
    /// repeats an index set, or the result's own shape, is read positionally.
    fn gather(&self, expr: &Expr, shape: &[String]) -> Result<Expr, String> {
        let repeats = (1..shape.len()).any(|d| shape[..d].contains(&shape[d]));
        if repeats || shape == self.axes {
            return Ok(index_at(expr, self.loops.iter().cloned()));
        }
        let at: Vec<String> = shape
            .iter()
            .map(|axis| {
                self.loop_over(axis)
                    .ok_or_else(|| self.misaligned(expr, shape, axis))
            })
            .collect::<Result<_, _>>()?;
        Ok(index_at(expr, at))
    }

    /// `expr`, of the extents `extents`, read by position.
    fn gather_by_position(&self, expr: &Expr, extents: &[Option<i64>]) -> Result<Expr, String> {
        self.fits(expr, &spread(extents))?;
        let at = self.position_loops();
        Ok(crate::shape_cover::read_by_position(expr, extents, &at))
    }

    /// Whether an axis of the result has no index set, so that the names of an array
    /// it lacks decide nothing.
    fn has_unnamed_axis(&self) -> bool {
        self.axes.iter().any(String::is_empty)
    }

    /// The loop over the index set `axis`, when the result has exactly one.
    fn loop_over(&self, axis: &str) -> Option<String> {
        let mut at = (0..self.axes.len()).filter(|&d| self.axes[d] == axis);
        let d = at.next()?;
        at.next().is_none().then(|| self.loops[d].clone())
    }

    /// The refusal of `expr`, over `shape`, whose index set `axis` the result
    /// is not shaped over exactly once.
    fn misaligned(&self, expr: &Expr, shape: &[String], axis: &str) -> String {
        format!(
            "array_shape_mismatch: '{}': '{expr}' (shape {shape:?}) is an array argument of an \
             elementwise application over {:?}, which is not shaped over its index set '{axis}' \
             exactly once (esm-spec §9.6.11, §4.3.4)",
            self.lhs, self.axes
        )
    }
}

/// `index(expr, at…)`.
fn index_at(expr: &Expr, at: impl IntoIterator<Item = String>) -> Expr {
    let mut args = vec![expr.clone()];
    args.extend(at.into_iter().map(Expr::Variable));
    Expr::operator(ExpressionNode {
        op: "index".to_string(),
        args,
        ..Default::default()
    })
}

/// The axis `a` of an array the body of `call`'s definition computes, as the
/// call's own scope names it: a parameter is the name bound to it.
fn axis_at_call(call: &ExpressionNode, a: &str) -> String {
    match call.bindings.as_ref().and_then(|b| b.get(a)) {
        Some(Expr::Variable(n)) => n.clone(),
        _ => a.to_string(),
    }
}

/// `body`, read at the cell, as a `faq` over the index sets `axes`, one loop of
/// `loops` over each.
fn faq_over(body: Expr, axes: &[String], loops: Vec<String>) -> Expr {
    let ranges: HashMap<String, RangeSpec> = loops
        .iter()
        .zip(axes)
        .map(|(l, a)| {
            (
                l.clone(),
                RangeSpec::IndexSetRef {
                    from: a.clone(),
                    of: None,
                },
            )
        })
        .collect();
    Expr::operator(ExpressionNode {
        op: "faq".to_string(),
        args: Vec::new(),
        output_idx: Some(loops),
        ranges: Some(ranges),
        expr: Some(Box::new(body)),
        ..Default::default()
    })
}

// ============================================================================
// References whose arrays name the target's axes in another order (§4.3.4)
// ============================================================================

/// Read each array that a reference in an equation of `model` computes by the
/// array's own index sets, where the reference is in elementwise position of the
/// right-hand side or of the body of a `faq` that is the right-hand side.
///
/// In the body of a `faq`, which is evaluated once per index tuple, the
/// reference is read at the cell of the `faq`'s output indices. On a right-hand
/// side it is put in the frame of the equation's target, when an array it
/// computes or reads per element does not have the target's index sets in the
/// target's order, or when it binds an array it computes to a parameter its
/// definition reads per element.
///
/// A reference is computed whole and then read by position, so its arrays must
/// already be in the target's order. One that is not becomes a `faq` over the
/// target's index sets whose body reads the reference at the cell by those
/// arrays' own index sets: transposed where the order differs, replicated along
/// a set an array lacks (§4.3.4). The reference stays a reference. One whose
/// arrays all have the target's index sets in order is left exactly as it is,
/// as is one with an array over an axis that is no index set of `index_sets`,
/// which has no name to align by.
///
/// # Errors
///
/// `array_shape_mismatch` when an array is over an index set the target, or the
/// `faq`'s output, is not shaped over.
pub(crate) fn place_misaligned_references(
    model: &mut Model,
    index_sets: &HashMap<String, crate::types::IndexSet>,
    registry: &mut IndexMap<String, Value>,
) -> Result<(), String> {
    place_references_from(0, model, index_sets, registry)
}

/// `array_shape_mismatch` when `rhs`, the value of `ic(u)`, applies a
/// definition to an anonymous array that its body reads as a value (esm-spec
/// §9.6.11), as [`plan_elementwise_lift`] refuses it in the equations the
/// build lifts. The build sees no initialization equation.
pub(crate) fn refuse_anonymous_arrays_in_initial(
    u: &str,
    rhs: &Expr,
    registry: &mut IndexMap<String, Value>,
) -> Result<(), String> {
    let mut ctx = EwContext::new(registry);
    refuse_anonymous_arrays(&mut ctx, rhs, &Expr::Variable(format!("ic({u})")))
}

/// [`place_misaligned_references`] for the equations of `model` from the
/// `first` on; the ones before it only give the variables their shapes.
pub(crate) fn place_references_from(
    first: usize,
    model: &mut Model,
    index_sets: &HashMap<String, crate::types::IndexSet>,
    registry: &mut IndexMap<String, Value>,
) -> Result<(), String> {
    if !model.equations[first..]
        .iter()
        .any(|e| crate::operator_refs::has_reference(&e.rhs))
    {
        return Ok(());
    }
    let shapes = crate::structural::promoted_var_shapes(model);
    let size = |set: &str| {
        let extent = crate::initialization::index_set_size(index_sets.get(set)?)?;
        i64::try_from(extent).ok()
    };
    let mut ctx = EwContext::with_sizes(registry, &size);
    for eq in &mut model.equations[first..] {
        let target = match &eq.lhs {
            Expr::Variable(name) => name.clone(),
            Expr::Operator(d) if d.op == "D" && d.args.len() == 1 => match &d.args[0] {
                Expr::Variable(name) => name.clone(),
                _ => continue,
            },
            other => match crate::flatten::extract_ic_target(other) {
                Some(name) => name,
                None => continue,
            },
        };
        if !crate::operator_refs::has_reference(&eq.rhs) {
            continue;
        }
        let body_of = match &eq.rhs {
            Expr::Operator(node) => named_output(node).map(|axes| (node, axes)),
            _ => None,
        };
        let axes = match &body_of {
            Some((_, axes)) => axes,
            None => match shapes.get(&target) {
                Some(axes) => axes,
                None => continue,
            },
        };
        if axes.is_empty() || (1..axes.len()).any(|d| axes[..d].contains(&axes[d])) {
            continue;
        }
        let mut place = Place {
            ctx: &mut ctx,
            target: &target,
            axes,
            loops: body_of
                .as_ref()
                .and_then(|(node, _)| node.output_idx.as_deref()),
            shapes: &shapes,
            index_sets,
        };
        let placed = match &body_of {
            Some((node, _)) => place.body_placed(node)?,
            None => place.placed(&eq.rhs)?,
        };
        if let Some(rhs) = placed {
            eq.rhs = rhs;
        }
    }
    Ok(())
}

/// The index sets the output indices of the `faq` `node` range over, or `None`
/// when one ranges over anything else, or a contracted index over one of them,
/// which leaves two loops an array over that set could be read at.
fn named_output(node: &ExpressionNode) -> Option<Vec<String>> {
    if !crate::faq::is_faq_op(&node.op) || is_reduction(node) {
        return None;
    }
    let axes = crate::structural::producer_index_sets(node)?;
    let loops = node.output_idx.as_ref()?;
    let ambiguous = node.ranges.iter().flatten().any(|(l, r)| {
        !loops.contains(l)
            && matches!(r, RangeSpec::IndexSetRef { from, .. } if axes.contains(from))
    });
    (!ambiguous).then_some(axes)
}

/// The equation [`place_misaligned_references`] is at.
struct Place<'c, 'r, 'a> {
    ctx: &'c mut EwContext<'r>,
    target: &'a str,
    axes: &'a [String],
    /// The loops over `axes`, inside the body of a `faq` that has them.
    loops: Option<&'a [String]>,
    shapes: &'a HashMap<String, Vec<String>>,
    index_sets: &'a HashMap<String, crate::types::IndexSet>,
}

impl Place<'_, '_, '_> {
    /// The `faq` `node` with the references in its body and filter that compute
    /// arrays read at the cell, or `None` when it has none.
    fn body_placed(&mut self, node: &ExpressionNode) -> Result<Option<Expr>, String> {
        let mut at_cell = |e: &Option<Box<Expr>>| match e {
            Some(e) => self.placed(e),
            None => Ok(None),
        };
        let (expr, filter) = (at_cell(&node.expr)?, at_cell(&node.filter)?);
        if expr.is_none() && filter.is_none() {
            return Ok(None);
        }
        let mut out = node.clone();
        if let Some(e) = expr {
            out.expr = Some(Box::new(e));
        }
        if let Some(f) = filter {
            out.filter = Some(Box::new(f));
        }
        Ok(Some(Expr::operator(out)))
    }

    /// `e` with its misaligned references placed, or `None` when it has none.
    fn placed(&mut self, e: &Expr) -> Result<Option<Expr>, String> {
        let Expr::Operator(node) = e else {
            return Ok(None);
        };
        if node.op == APPLY_OP {
            if !self.misaligned(e) {
                return Ok(None);
            }
            if let Some(loops) = self.loops {
                return Lift::new(self.ctx, self.axes, loops, self.shapes, self.target)
                    .at_cell(e, &loops.iter().cloned().collect(), false)
                    .map(Some);
            }
            let loops = fresh_loops(self.ctx, e, self.axes.len());
            let body = Lift::new(self.ctx, self.axes, &loops, self.shapes, self.target).at_cell(
                e,
                &BTreeSet::new(),
                false,
            )?;
            return Ok(Some(faq_over(body, self.axes, loops)));
        }
        if !crate::op_registry::is_elementwise_node(node) {
            return Ok(None);
        }
        let mut args: Option<Vec<Expr>> = None;
        for (k, a) in node.args.iter().enumerate() {
            if let Some(p) = self.placed(a)? {
                args.get_or_insert_with(|| node.args.clone())[k] = p;
            }
        }
        Ok(args.map(|args| {
            let mut out = ExpressionNode::clone(node);
            out.args = args;
            Expr::operator(out)
        }))
    }

    /// Whether the reference `e` has an array to place: every one over named
    /// index sets, each once, and, outside a `faq`'s body, one not over the
    /// target's in order, one it computes and binds, or one without named axes
    /// beside it, which is read by position.
    fn misaligned(&mut self, e: &Expr) -> bool {
        if self.loops.is_some() {
            let mut spans = Spans::new();
            self.ctx.computed_axes(e, &mut spans, false);
            return !spans.is_empty() && spans.iter().all(|s| self.named(s));
        }
        let (spans, unnamed) = self.ctx.arrays_combined(e, &BTreeSet::new(), self.shapes);
        if spans.is_empty() || !spans.iter().all(|s| self.named(s)) {
            return false;
        }
        unnamed || spans.iter().any(|s| s != self.axes) || self.binds_computed(e)
    }

    /// Whether the reference `e` binds an array it computes to a parameter its
    /// definition reads per element.
    fn binds_computed(&mut self, e: &Expr) -> bool {
        let mut spans = Spans::new();
        if let Expr::Operator(node) = e
            && let Some(roles) = self.ctx.roles(node.name.as_deref())
        {
            let seen = &mut HashSet::new();
            self.ctx.bound_axes(node, &roles, &mut spans, false, seen);
        }
        !spans.is_empty()
    }

    /// Whether every axis of an array over `axes` is an index set, each once.
    fn named(&self, axes: &[String]) -> bool {
        axes.iter()
            .enumerate()
            .all(|(d, a)| self.index_sets.contains_key(a) && !axes[..d].contains(a))
    }
}

// ============================================================================
// Naming the cellwise variants (esm-spec §9.6.11; §9.6.4 rule 3, "Where the
// result lives")
// ============================================================================
//
// The lifts discover cellwise variants one equation at a time, so a variant's
// final name `<name>.cellwise<k>`, with `k` in the order of the canonical
// bytes of the bodies of all of `<name>`'s cellwise variants, is known only
// once every lift of a flatten is done. Until then a variant is registered
// under a placeholder that depends only on the variant (its definition, its
// split names, and a counter that separates distinct declarations for one
// split), so the placeholder, and hence the result, does not depend on
// discovery order. The placeholder's separators are control characters no
// document name contains.

const CW_OPEN: &str = "\x1fcellwise\x1f";
const CW_SEP: &str = "\x1f";
const CW_CLOSE: &str = "\x1e";

/// The placeholder name of `name`'s cellwise variant for `split`.
fn cw_placeholder(name: &str, split: &[String], n: usize) -> String {
    format!("{name}{CW_OPEN}{}{CW_SEP}{n}{CW_CLOSE}", split.join(CW_SEP))
}

/// `k`'s base when it is a final cellwise name `<base>.cellwise<digits>_*`.
fn final_cellwise_base(k: &str) -> Option<&str> {
    let t = k.trim_end_matches('_');
    let digits = t.len() - t.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 {
        return None;
    }
    let base = t[..t.len() - digits].strip_suffix(".cellwise")?;
    (!base.is_empty()).then_some(base)
}

/// Every reference name a raw JSON value holds.
fn raw_refs(x: &Value, acc: &mut BTreeSet<String>) {
    match x {
        Value::Object(o) => {
            if o.get("op").and_then(Value::as_str) == Some(APPLY_OP)
                && let Some(Value::String(n)) = o.get("name")
            {
                acc.insert(n.clone());
            }
            o.values().for_each(|v| raw_refs(v, acc));
        }
        Value::Array(a) => a.iter().for_each(|v| raw_refs(v, acc)),
        _ => {}
    }
}

/// A raw JSON value with each reference renamed through `ren`.
fn raw_rename(x: &Value, ren: &HashMap<String, String>) -> Value {
    let mut out = x.clone();
    if !ren.is_empty() {
        crate::lower_expression_templates::rename_apply_refs(&mut out, ren);
    }
    out
}

/// The final name of entry `n` while variants are being named (`None`: not
/// assigned yet).
fn final_of(
    n: &str,
    member_base: &HashMap<String, String>,
    derived: &HashMap<String, (String, String)>,
    assigned: &HashMap<String, String>,
) -> Option<String> {
    if member_base.contains_key(n) {
        assigned.get(n).cloned()
    } else if let Some((pre, rest)) = derived.get(n) {
        final_of(pre, member_base, derived, assigned).map(|f| f + rest)
    } else {
        Some(n.to_string())
    }
}

/// Give every cellwise variant in the flattened registry `reg` its final name
/// and return the renames (old to new) the expression sites still need. The
/// variants of definition `T` (placeholders, and entries an earlier pass
/// already named `T.cellwise<k>`) are named `<T'>.cellwise<k>`, `T'` being
/// `T`'s own final name, with `k = 1, 2, …` in the order of the variants'
/// bodies' canonical bytes (each body with its references already renamed;
/// ties by the whole declaration's bytes) and `_` appended until the name
/// names no other entry (esm-spec §9.6.11, §9.6.4 rule 3). Two variants with
/// the same declaration are one entry. The variants of a definition are named
/// after every variant their bodies reference, so the bytes compared hold
/// final names. An entry derived from a variant (`<variant>.ddt`,
/// `<variant>.variant<j>`) follows its variant's name. Renamed entries move to
/// the end of `reg`, in name order, each followed by the entries derived from
/// it; every body in `reg` is renamed. Mirrors the Julia reference
/// `_name_cellwise_variants!`.
pub(crate) fn name_cellwise_variants(reg: &mut IndexMap<String, Value>) -> HashMap<String, String> {
    let names: Vec<String> = reg.keys().cloned().collect();
    let mut member_base: HashMap<String, String> = HashMap::new();
    for k in &names {
        if k.ends_with(CW_CLOSE)
            && let Some(i) = k.rfind(CW_OPEN)
        {
            member_base.insert(k.clone(), k[..i].to_string());
        }
    }
    if member_base.is_empty() {
        return HashMap::new();
    }
    for k in &names {
        if member_base.contains_key(k) {
            continue;
        }
        if let Some(b) = final_cellwise_base(k)
            && reg.contains_key(b)
        {
            member_base.insert(k.clone(), b.to_string());
        }
    }
    // An entry derived from a variant: `<variant>.<rest>`, the longest variant.
    let mut derived: HashMap<String, (String, String)> = HashMap::new();
    for k in &names {
        if member_base.contains_key(k) {
            continue;
        }
        for (i, _) in k.rmatch_indices('.') {
            let pre = &k[..i];
            if member_base.contains_key(pre) {
                derived.insert(k.clone(), (pre.to_string(), k[i..].to_string()));
                break;
            }
        }
    }
    let mut assigned: HashMap<String, String> = HashMap::new();
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for k in &names {
        if let Some(b) = member_base.get(k) {
            groups.entry(b.clone()).or_default().push(k.clone());
        }
    }
    let mut taken: HashSet<String> = names
        .iter()
        .filter(|k| !member_base.contains_key(*k) && !derived.contains_key(*k))
        .cloned()
        .collect();
    let refs: HashMap<String, BTreeSet<String>> = member_base
        .keys()
        .map(|k| {
            let mut acc = BTreeSet::new();
            if let Some(b) = reg[k].get("body") {
                raw_refs(b, &mut acc);
            }
            (k.clone(), acc)
        })
        .collect();
    let mut pending: Vec<String> = groups.keys().cloned().collect();
    while !pending.is_empty() {
        let mut progressed = false;
        for b in pending.clone() {
            let Some(nb) = final_of(&b, &member_base, &derived, &assigned) else {
                continue;
            };
            let ms = &groups[&b];
            if !ms.iter().all(|m| {
                refs[m]
                    .iter()
                    .all(|r| final_of(r, &member_base, &derived, &assigned).is_some())
            }) {
                continue;
            }
            let mut ren: HashMap<String, String> = HashMap::new();
            for m in ms {
                for r in &refs[m] {
                    let f = final_of(r, &member_base, &derived, &assigned).expect("final");
                    if f != *r {
                        ren.insert(r.clone(), f);
                    }
                }
            }
            let mut keyed: HashMap<String, (String, String)> = HashMap::new();
            for m in ms {
                let d = &reg[m];
                let body = raw_rename(d.get("body").unwrap_or(&Value::Null), &ren);
                let mut nd = d.as_object().cloned().unwrap_or_default();
                nd.insert("body".to_string(), body.clone());
                keyed.insert(
                    m.clone(),
                    (
                        crate::lower_expression_templates::canonical_compact_value(&body),
                        crate::lower_expression_templates::canonical_compact_value(&Value::Object(
                            nd,
                        )),
                    ),
                );
            }
            let mut distinct: Vec<(String, String)> = keyed.values().cloned().collect();
            distinct.sort();
            distinct.dedup();
            let mut fin: HashMap<(String, String), String> = HashMap::new();
            for (k, c) in distinct.into_iter().enumerate() {
                let mut vn = format!("{nb}.cellwise{}", k + 1);
                while taken.contains(&vn) {
                    vn.push('_');
                }
                taken.insert(vn.clone());
                fin.insert(c, vn);
            }
            for m in ms {
                assigned.insert(m.clone(), fin[&keyed[m]].clone());
            }
            pending.retain(|x| *x != b);
            progressed = true;
        }
        assert!(
            progressed,
            "cellwise variants reference each other in a cycle: {pending:?}"
        );
    }
    let mut renames: HashMap<String, String> = HashMap::new();
    for k in &names {
        if !(member_base.contains_key(k) || derived.contains_key(k)) {
            continue;
        }
        let f = final_of(k, &member_base, &derived, &assigned).expect("final");
        if f != *k {
            renames.insert(k.clone(), f);
        }
    }
    let old: IndexMap<String, Value> = std::mem::take(reg);
    let ren_decl = |d: &Value| -> Value {
        match d.get("body") {
            Some(b) => {
                let nb = raw_rename(b, &renames);
                if nb == *b {
                    return d.clone();
                }
                let mut nd = d.clone();
                nd["body"] = nb;
                nd
            }
            None => d.clone(),
        }
    };
    for (k, d) in &old {
        if member_base.contains_key(k) || derived.contains_key(k) {
            continue;
        }
        reg.insert(k.clone(), ren_decl(d));
    }
    let mut after: HashMap<String, Vec<String>> = HashMap::new();
    for k in &names {
        let Some((root, _)) = derived.get(k) else {
            continue;
        };
        let f = final_of(root, &member_base, &derived, &assigned).expect("final");
        after.entry(f).or_default().push(k.clone());
    }
    let mut firsts: BTreeMap<String, String> = BTreeMap::new();
    for k in &names {
        if member_base.contains_key(k) {
            firsts
                .entry(assigned[k].clone())
                .or_insert_with(|| k.clone());
        }
    }
    for (f, k) in &firsts {
        reg.insert(f.clone(), ren_decl(&old[k]));
        for d in after.get(f).into_iter().flatten() {
            let fk = final_of(d, &member_base, &derived, &assigned).expect("final");
            if !reg.contains_key(&fk) {
                reg.insert(fk, ren_decl(&old[d]));
            }
        }
    }
    renames
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(json: &str) -> Expr {
        serde_json::from_str(json).expect("expr")
    }

    fn registry(v: Value) -> IndexMap<String, Value> {
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// The bracket count `linear` holds: `lev` read in a reduction body.
    fn count_registry() -> IndexMap<String, Value> {
        registry(json!({"count": {"params": ["lev"], "body": {
            "op": "faq", "args": [], "output_idx": [], "ranges": {"k": [1, 3]},
            "expr": {"op": "<=", "args": [{"op": "index", "args": ["ax", "k"]}, "lev"]}}}}))
    }

    #[test]
    fn only_a_reference_reads_inside_a_reduction() {
        let mut reg = count_registry();
        let mut ctx = EwContext::new(&mut reg);
        let shaped = |v: Vec<(ValueOperand, bool)>| -> Vec<(String, bool)> {
            v.into_iter()
                .filter_map(|(operand, inside)| match operand {
                    ValueOperand::Variable(name) if name == "lev" => Some((name, inside)),
                    _ => None,
                })
                .collect()
        };
        // A reference reads `lev` where its body reads a scalar: the
        // application is elementwise.
        let r =
            parse(r#"{"op":"apply_operator","args":[],"name":"count","bindings":{"lev":"lev"}}"#);
        assert_eq!(
            shaped(reads_of(&mut ctx, &r)),
            vec![("lev".to_string(), true)]
        );
        // The same reduction written by hand is not an application.
        let by_hand = parse(
            r#"{"op":"faq","args":[],"output_idx":[],"ranges":{"k":[1,3]},
                "expr":{"op":"<=","args":[{"op":"index","args":["ax","k"]},"lev"]}}"#,
        );
        assert!(shaped(reads_of(&mut ctx, &by_hand)).is_empty());
        // An elementwise read outside an application is ordinary broadcasting.
        assert_eq!(
            shaped(reads_of(&mut ctx, &parse(r#"{"op":"*","args":[2,"lev"]}"#))),
            vec![("lev".to_string(), false)]
        );
    }

    /// `rhs` in a model whose `x`, `[lev, sp]`, it defines, after
    /// [`place_misaligned_references`], and the registry with it.
    fn placed_in_x(rhs: &Value, ops: Value) -> (Result<Expr, String>, IndexMap<String, Value>) {
        let mut model: Model = serde_json::from_value(json!({
            "variables": {"x": {"type": "unknown", "shape": ["lev", "sp"]},
                "w": {"type": "parameter", "shape": ["sp", "lev"]}},
            "equations": [{"lhs": "x", "rhs": rhs}]}))
        .unwrap();
        let sets = serde_json::from_value(json!({"lev": {"kind": "interval", "size": 3},
            "sp": {"kind": "interval", "size": 2}, "other": {"kind": "interval", "size": 2}}))
        .unwrap();
        let mut reg = registry(ops);
        let r = place_misaligned_references(&mut model, &sets, &mut reg);
        (r.map(|()| model.equations[0].rhs.clone()), reg)
    }

    /// `faq` over the index sets `sets`, with the symbols `syms`.
    fn faq_of(syms: &[&str], sets: &[&str]) -> Value {
        let ranges: serde_json::Map<_, _> = syms
            .iter()
            .zip(sets)
            .map(|(s, f)| (s.to_string(), json!({"from": f})))
            .collect();
        json!({"op": "faq", "args": [], "output_idx": syms, "ranges": ranges, "expr": syms[0]})
    }

    fn call(name: &str, bindings: Value) -> Value {
        json!({"op": "apply_operator", "args": [], "name": name, "bindings": bindings})
    }

    #[test]
    fn a_reference_in_another_order_is_read_at_the_cell() {
        let ops = json!({"across": {"params": [], "body": faq_of(&["s", "k"], &["sp", "lev"])}});
        let (rhs, reg) = placed_in_x(&call("across", json!({})), ops.clone());
        let want = json!({"op": "faq", "args": [], "output_idx": ["_p0", "_p1"],
            "ranges": {"_p0": {"from": "lev"}, "_p1": {"from": "sp"}},
            "expr": {"op": "index", "args": [call("across", json!({})), "_p1", "_p0"]}});
        assert_eq!(rhs.unwrap(), parse(&want.to_string()));
        // The reference stands as written: no definition is added or changed.
        assert_eq!(json!(reg), ops);
    }

    #[test]
    fn a_reference_in_the_order_of_its_target_is_left_as_it_is() {
        let ops = json!({"along": {"params": [], "body": faq_of(&["k", "s"], &["lev", "sp"])},
            "minus": {"params": [], "body": {"op": "-", "args": [call("along", json!({}))]}}});
        for name in ["along", "minus"] {
            let rhs = call(name, json!({}));
            let (got, reg) = placed_in_x(&rhs, ops.clone());
            assert_eq!(got.unwrap(), parse(&rhs.to_string()));
            assert_eq!(json!(reg), ops);
        }
    }

    #[test]
    fn an_unread_nested_array_gets_its_own_cell_axis() {
        let pick = call("pick", json!({"a": 1, "b": faq_of(&["k"], &["lev"])}));
        let ops = json!({
            "pick": {"params": ["a", "b"], "body": "a"},
            "outer": {"params": [], "body": {"op": "+", "args": [
                faq_of(&["s"], &["sp"]), pick]}}
        });
        let (unchanged, _) = placed_in_x(&pick, ops.clone());
        assert_eq!(unchanged.unwrap(), parse(&pick.to_string()));

        let (rhs, reg) = placed_in_x(&call("outer", json!({})), ops);
        let at = &json!(rhs.unwrap())["expr"];
        assert_eq!(at["bindings"], json!({"sp_at": "_p1", "lev_at": "_p0"}));
        let pick = &reg[at["name"].as_str().unwrap()]["body"]["args"][1];
        assert_eq!(pick["bindings"]["b"]["args"][1], "lev_at");
    }

    #[test]
    fn an_unread_repeated_axis_preserves_the_live_gather() {
        let pick = call(
            "pick",
            json!({"a": 1, "b": faq_of(&["i", "j"], &["sp", "sp"])}),
        );
        let live = faq_of(&["s"], &["sp"]);
        let ops = json!({
            "pick": {"params": ["a", "b"], "body": "a"},
            "outer": {"params": [], "body": {"op": "+", "args": [live, pick]}}
        });
        let (rhs, reg) = placed_in_x(&call("outer", json!({})), ops);
        let at = &json!(rhs.unwrap())["expr"];
        assert_eq!(at["bindings"]["sp_at"], "_p1");
        let body = &reg[at["name"].as_str().unwrap()]["body"];
        assert_eq!(
            body["args"][0],
            json!({"op": "index", "args": [live, "sp_at"]})
        );
    }

    #[test]
    fn shared_definitions_cache_each_axis_order_once() {
        let mut reg = registry(json!({"f0": {"params": [], "body": faq_of(&["s"], &["sp"])}}));
        for i in 1..=8 {
            let prev = call(&format!("f{}", i - 1), json!({}));
            reg.insert(
                format!("f{i}"),
                json!({"params": [], "body": {"op": "+", "args": [prev, prev]}}),
            );
        }
        let mut ctx = EwContext::new(&mut reg);
        assert_eq!(ctx.body_axes("f8", false).len(), 1);
    }

    #[test]
    fn arrays_in_two_orders_in_one_body_are_each_read_by_their_own_axes() {
        let ops = json!({"both": {"params": ["v"], "body": {"op": "+", "args": ["v",
            faq_of(&["s", "k"], &["sp", "lev"]), faq_of(&["k"], &["lev"])]}}});
        let (rhs, reg) = placed_in_x(&call("both", json!({"v": "w"})), ops);
        let Expr::Operator(node) = rhs.unwrap() else {
            panic!("a faq")
        };
        let Some(Expr::Operator(at)) = node.expr.as_deref() else {
            panic!("a reference")
        };
        assert_eq!(at.op, APPLY_OP);
        let want = json!({"v": {"op": "index", "args": ["w", "_p1", "_p0"]},
            "sp_at": "_p1", "lev_at": "_p0"});
        assert_eq!(serde_json::to_value(&at.bindings).unwrap(), want);
        let body = &reg[at.name.as_deref().unwrap()]["body"]["args"];
        let at = |k: usize| body[k]["args"].as_array().unwrap()[1..].to_vec();
        assert_eq!(at(1), [json!("sp_at"), json!("lev_at")]);
        assert_eq!(at(2), [json!("lev_at")]);
    }

    #[test]
    fn a_reference_in_the_body_of_a_reduction_is_read_at_its_cell() {
        let ops = json!({"across": {"params": [], "body": faq_of(&["s", "k"], &["sp", "lev"])}});
        let mut rhs = faq_of(&["i", "j"], &["lev", "sp"]);
        rhs["expr"] = json!({"op": "+", "args": [call("across", json!({})), "i"]});
        let mut want = rhs.clone();
        want["expr"]["args"][0] =
            json!({"op": "index", "args": [call("across", json!({})), "j", "i"]});
        let (got, _) = placed_in_x(&rhs, ops);
        assert_eq!(got.unwrap(), parse(&want.to_string()));
    }

    #[test]
    fn a_reference_over_a_set_its_target_lacks_is_refused() {
        let ops = json!({"off": {"params": [], "body": faq_of(&["o"], &["other"])}});
        let (got, _) = placed_in_x(&call("off", json!({})), ops);
        let e = got.unwrap_err();
        assert!(
            e.starts_with("array_shape_mismatch") && e.contains("off") && e.contains("'other'"),
            "{e}"
        );
    }

    #[test]
    fn roles_are_read_from_the_body() {
        let mut reg = registry(json!({
            "mix": {"params": ["p"], "body": {"op": "/", "args": ["p",
                {"op": "faq", "args": [], "output_idx": [], "ranges": {"k": {"from": "c"}},
                 "reduce": "+", "expr": {"op": "index", "args": ["p", "k"]}}]}},
            "outer": {"params": ["a"], "body": {"op": "*", "args": [2,
                {"op": "apply_operator", "args": [], "name": "mix", "bindings": {"p": "a"}}]}}
        }));
        let mut ctx = EwContext::new(&mut reg);
        assert_eq!(ctx.roles(Some("mix")).unwrap().of("p"), Role::Mixed);
        assert_eq!(ctx.roles(Some("outer")).unwrap().of("a"), Role::Mixed);
    }

    #[test]
    fn an_anonymous_array_argument_is_refused() {
        let mut reg = count_registry();
        let mut ctx = EwContext::new(&mut reg);
        let rhs = parse(
            r#"{"op":"apply_operator","args":[],"name":"count",
                "bindings":{"lev":{"op":"const","args":[],"value":[1.0,2.0]}}}"#,
        );
        let err = refuse_anonymous_arrays(&mut ctx, &rhs, &Expr::Variable("y".into())).unwrap_err();
        assert!(err.starts_with("array_shape_mismatch: 'y'"), "{err}");
    }

    #[test]
    fn the_lifted_body_shares_its_repeated_subtrees() {
        let count = r#"{"op":"*","args":[{"op":"+","args":[1,"lev"]},"lev"]}"#;
        let e = parse(&format!(r#"{{"op":"+","args":[{count},{count}]}}"#));
        let Expr::Operator(n) = &e else { panic!() };
        let (Expr::Operator(a), Expr::Operator(b)) = (&n.args[0], &n.args[1]) else {
            panic!()
        };
        assert!(!std::sync::Arc::ptr_eq(a, b));
        let shapes: HashMap<String, Vec<String>> =
            [("lev".to_string(), vec!["c".to_string()])].into();
        let (axes, loops) = (vec!["c".to_string()], vec!["_p0".to_string()]);
        let mut reg = IndexMap::new();
        let mut ctx = EwContext::new(&mut reg);
        let mut l = Lift::new(&mut ctx, &axes, &loops, &shapes, "x");
        let body = intern_tree(&l.at_cell(&e, &BTreeSet::new(), true).expect("lift"));
        let Expr::Operator(n) = &body else { panic!() };
        let (Expr::Operator(a), Expr::Operator(b)) = (&n.args[0], &n.args[1]) else {
            panic!()
        };
        assert!(std::sync::Arc::ptr_eq(a, b));
    }

    #[test]
    fn loop_symbols_avoid_a_name_bound_in_any_field() {
        let rhs = parse(
            r#"{"op":"*","args":["rho",{"op":"integral","args":[1.0],"var":"_p0",
                "lower":0.0,"upper":1.0}]}"#,
        );
        let mut reg = IndexMap::new();
        let mut ctx = EwContext::new(&mut reg);
        assert_eq!(fresh_loops(&mut ctx, &rhs, 2), vec!["__p0", "__p1"]);
        assert_eq!(fresh_loops(&mut ctx, &parse(r#""rho""#), 1), vec!["_p0"]);
    }

    #[test]
    fn cellwise_variants_are_numbered_by_canonical_bytes_not_discovery_order() {
        let r = |n: &str, b: Value| json!({"op": "apply_operator", "args": [], "name": n, "bindings": b});
        let ph = |n: &str, split: &[&str]| {
            cw_placeholder(
                n,
                &split.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                0,
            )
        };
        let t = json!({"params": ["p", "q"], "body": {"op": "+", "args": ["p", "q"]}});
        let u = json!({"params": ["a"], "body": r("T", json!({"p": "a", "q": "a"}))});
        let vq =
            json!({"params": ["p", "q", "q_cell"], "body": {"op": "+", "args": ["p", "q_cell"]}});
        let vp =
            json!({"params": ["p", "q", "p_cell"], "body": {"op": "+", "args": ["p_cell", "q"]}});
        let vu = json!({"params": ["a", "a_cell"],
            "body": r(&ph("T", &["p"]), json!({"p": "a", "q": "a", "p_cell": "a_cell"}))});
        let variants = vec![
            (ph("U", &["a"]), vu),
            (ph("T", &["p"]), vp),
            (ph("T", &["q"]), vq),
            (
                format!("{}.ddt", ph("T", &["q"])),
                json!({"params": ["p", "q", "q_cell"], "body": 0}),
            ),
        ];
        let mut results = Vec::new();
        for vs in [variants.clone(), variants.into_iter().rev().collect()] {
            let mut reg: IndexMap<String, Value> = IndexMap::new();
            reg.insert("T".into(), t.clone());
            reg.insert("U".into(), u.clone());
            for (k, v) in vs {
                reg.insert(k, v);
            }
            let ren = name_cellwise_variants(&mut reg);
            results.push((reg, ren));
        }
        let ((reg1, ren1), (reg2, ren2)) = (&results[0], &results[1]);
        assert_eq!(ren1, ren2);
        assert_eq!(
            reg1.keys().collect::<Vec<_>>(),
            reg2.keys().collect::<Vec<_>>()
        );
        assert_eq!(reg1, reg2);
        assert_eq!(ren1[&ph("T", &["q"])], "T.cellwise1");
        assert_eq!(ren1[&ph("T", &["p"])], "T.cellwise2");
        assert_eq!(ren1[&ph("U", &["a"])], "U.cellwise1");
        assert_eq!(ren1[&format!("{}.ddt", ph("T", &["q"]))], "T.cellwise1.ddt");
        assert_eq!(reg1["U.cellwise1"]["body"]["name"], "T.cellwise2");
        assert!(reg1.contains_key("T.cellwise1.ddt"));
        assert!(!reg1.keys().any(|k| k.contains('\x1f')));
    }

    /// `doc`'s one model flattened: `lhs`'s right-hand side.
    fn flat_rhs(doc: &Value, lhs: &str) -> Expr {
        let file = crate::parse::load_string(&doc.to_string()).expect("loads");
        let flat = crate::flatten::flatten(&file).expect("flattens");
        flat.equations
            .iter()
            .find(|e| matches!(&e.lhs, Expr::Variable(n) if n == lhs))
            .expect("defined")
            .rhs
            .clone()
    }

    fn probe_doc(variables: Value, rhs: Value, model: Value) -> Value {
        let mut m = json!({
            "variables": variables,
            "equations": [
                {"lhs": "y", "rhs": rhs},
                {"lhs": {"op": "D", "args": ["s"], "wrt": "t"}, "rhs": "y"}
            ]
        });
        if let (Some(m), Some(extra)) = (m.as_object_mut(), model.as_object()) {
            m.extend(extra.clone());
        }
        json!({
            "esm": "2.0.0", "metadata": {"name": "taa_probe"},
            "index_sets": {"c": {"kind": "interval", "size": 3},
                           "verts": {"kind": "interval", "size": 4},
                           "coord": {"kind": "interval", "size": 2}},
            "models": {"M": m}
        })
    }

    #[test]
    fn a_shaped_read_written_by_hand_is_not_lifted() {
        let doc = probe_doc(
            json!({
                "u": {"type": "parameter", "shape": ["c"], "default": [1.0, 2.0, 3.0]},
                "y": {"type": "unknown"}, "s": {"type": "unknown", "default": 0.0}}),
            json!({"op": "faq", "args": [], "output_idx": [],
                "ranges": {"k": {"from": "c"}}, "expr": "u"}),
            json!({}),
        );
        let after = flat_rhs(&doc, "M.y");
        let Expr::Operator(n) = &after else { panic!() };
        assert!(n.output_idx.as_ref().is_some_and(|o| o.is_empty()));
    }

    #[test]
    fn a_variable_declared_scalar_is_not_lifted() {
        // `shape: []` declares a scalar (esm-spec §4.3.1): its elementwise
        // application is left as written.
        let doc = probe_doc(
            json!({
                "u": {"type": "parameter", "shape": ["c"], "default": [1.0, 2.0, 3.0]},
                "y": {"type": "unknown", "shape": []},
                "s": {"type": "unknown", "default": 0.0}}),
            json!({"op": "apply_operator", "args": [], "name": "twice",
                "bindings": {"x": "u"}}),
            json!({"operators": {"twice": {"params": ["x"],
                "body": {"op": "*", "args": [2, "x"]}}}}),
        );
        let after = flat_rhs(&doc, "M.y");
        let Expr::Operator(n) = &after else {
            panic!("{after:?}")
        };
        assert_eq!(n.op, APPLY_OP, "flatten left the application as written");
    }

    #[test]
    fn an_operand_defined_after_its_reader_is_gathered() {
        // Issue #714: `y` applies a definition and also reads `k`, an unshaped
        // observed that is elementwise over `u` and is DEFINED AFTER `y`. The
        // lifted body must gather `k` at the cell, whatever the equation order.
        let doc = json!({
            "esm": "2.0.0", "metadata": {"name": "order_probe"},
            "index_sets": {"c": {"kind": "interval", "size": 3}},
            "models": {"M": {
                "variables": {
                    "u": {"type": "parameter", "shape": ["c"], "default": [1.0, 2.0, 3.0]},
                    "y": {"type": "unknown", "shape": ["c"]},
                    "k": {"type": "unknown"},
                    "s": {"type": "unknown", "default": 0.0}},
                "equations": [
                    {"lhs": "y", "rhs": {"op": "+", "args": [
                        {"op": "apply_operator", "args": [], "name": "twice",
                         "bindings": {"x": "u"}},
                        "k"]}},
                    {"lhs": "k", "rhs": {"op": "*", "args": [2, "u"]}},
                    {"lhs": {"op": "D", "args": ["s"], "wrt": "t"}, "rhs": 0.0}
                ],
                "operators": {"twice": {"params": ["x"],
                    "body": {"op": "*", "args": [2, "x"]}}}
            }}
        });
        let after = flat_rhs(&doc, "M.y");
        let Expr::Operator(n) = &after else {
            panic!("{after:?}")
        };
        assert_eq!(n.op, "faq");
        let body = serde_json::to_string(n.expr.as_deref().expect("body")).unwrap();
        assert!(
            body.contains(r#"{"op":"index","args":["M.k","#),
            "M.k is not gathered at the cell: {body}"
        );
    }

    /// `double_b(a, b) = 2 b` applied with arrays bound to both over an index
    /// set of `n` cells, its result declared over it.
    fn unread_doc(n: usize, b: Value) -> Value {
        json!({
            "esm": "2.0.0", "metadata": {"name": "unread_probe"},
            "index_sets": {"lev": {"kind": "interval", "size": n}},
            "models": {"M": {
                "variables": {
                    "x": {"type": "unknown", "shape": ["lev"], "default": 1.0},
                    "y": {"type": "parameter", "shape": ["lev"], "default": 5.0},
                    "z": {"type": "unknown", "shape": ["lev"]}},
                "equations": [
                    {"lhs": "z", "rhs": {"op": "apply_operator", "args": [],
                        "name": "double_b", "bindings": {"a": "y", "b": b}}},
                    {"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "z"}
                ],
                "operators": {"double_b": {"params": ["a", "b"],
                    "body": {"op": "*", "args": [2, "b"]}}}
            }}
        })
    }

    #[test]
    fn an_unread_parameters_array_binding_is_read_at_the_cell() {
        // Issue #844: `a` is never read, so it is scalar-role; once the
        // application is lifted for `b`, `a`'s binding is read at the cell too,
        // never left a whole array inside the `faq` body (esm-spec §4.3.1).
        for n in [1, 3] {
            let body = lifted_body(&flat_rhs(&unread_doc(n, json!("x")), "M.z"));
            assert!(
                body.contains(r#""a":{"op":"index","args":["M.y","_p0"]}"#),
                "size {n}: {body}"
            );
            assert!(
                body.contains(r#""b":{"op":"index","args":["M.x","_p0"]}"#),
                "size {n}: {body}"
            );
        }
    }

    #[test]
    fn an_array_bound_only_to_an_unread_parameter_does_not_lift() {
        // Nothing reads `a`, so binding an array to it does not make the
        // application elementwise (esm-spec §9.6.11).
        let after = flat_rhs(&unread_doc(3, json!(1.5)), "M.z");
        let Expr::Operator(n) = &after else {
            panic!("{after:?}")
        };
        assert_eq!(n.op, APPLY_OP, "{after:?}");
    }

    /// `f(x, S) = x * Σ_{k ∈ S} 1`, applied with `S` bound to the axis name
    /// `"lev"`, which also names a shaped coordinate variable of `M`.
    fn range_param_doc() -> Value {
        json!({
            "esm": "2.0.0", "metadata": {"name": "range_param_probe"},
            "index_sets": {"lev": {"kind": "interval", "size": 3}},
            "models": {"M": {
                "variables": {
                    "lev": {"type": "parameter", "shape": ["lev"], "default": 1.0},
                    "x": {"type": "unknown", "shape": ["lev"], "default": 1.0},
                    "z": {"type": "unknown", "shape": ["lev"]}},
                "equations": [
                    {"lhs": "z", "rhs": {"op": "apply_operator", "args": [],
                        "name": "f", "bindings": {"x": "x", "S": "lev"}}},
                    {"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "z"}
                ],
                "operators": {"f": {"params": ["x", "S"],
                    "body": {"op": "*", "args": ["x", {"op": "faq", "args": [],
                        "output_idx": [], "ranges": {"k": {"from": "S"}}, "expr": 1}]}}}
            }}
        })
    }

    #[test]
    fn a_parameter_named_only_in_a_range_keeps_its_binding() {
        // `S` is no expression operand, but the body names it in a range's
        // `from`: its binding is substituted there verbatim, so the lift keeps
        // it as it is, never reading it at the cell.
        let body = lifted_body(&flat_rhs(&range_param_doc(), "M.z"));
        assert!(
            body.contains(r#""x":{"op":"index","args":["M.x","_p0"]}"#),
            "{body}"
        );
        assert!(!body.contains(r#""S":{"op":"index""#), "{body}");
    }

    /// `doc`'s model `M` as a single-model build sees it (its references
    /// kept, nothing flattened or lifted yet), the lift run on it against its
    /// own registry: what it lifted, and `<lhs>`'s right-hand side after.
    fn lift_model(doc: &Value, lhs: &str) -> (HashMap<String, Vec<String>>, Expr) {
        let file = crate::parse::load_string(&doc.to_string()).expect("loads");
        let mut model = file.models.as_ref().expect("models")["M"].clone();
        let mut reg = file.component_operators("models.M").to_json();
        let lifted =
            lift_elementwise_applications_with(&mut model, &|_| None, &mut reg).expect("lift");
        let rhs = model
            .equations
            .iter()
            .find(|e| matches!(&e.lhs, Expr::Variable(n) if n == lhs))
            .expect("defined")
            .rhs
            .clone();
        (lifted, rhs)
    }

    /// A one-model document over `c` (3) and `l` (2) with `variables`,
    /// `equations` (plus a trivial ODE) and the `twice` definition.
    fn order_doc(variables: Value, equations: &[Value]) -> Value {
        let mut variables = variables;
        variables["s"] = json!({"type": "unknown", "default": 0.0});
        let mut eqs = equations.to_vec();
        eqs.push(json!({"lhs": {"op": "D", "args": ["s"], "wrt": "t"}, "rhs": 0.0}));
        json!({
            "esm": "2.0.0", "metadata": {"name": "order_probe"},
            "index_sets": {"c": {"kind": "interval", "size": 3},
                           "l": {"kind": "interval", "size": 2}},
            "models": {"M": {
                "variables": variables,
                "equations": eqs,
                "operators": {"twice": {"params": ["x"],
                    "body": {"op": "*", "args": [2, "x"]}}}
            }}
        })
    }

    fn twice(x: &str) -> Value {
        json!({"op": "apply_operator", "args": [],
            "name": "twice", "bindings": {"x": x}})
    }

    /// A lifted right-hand side's `faq` body, serialized.
    fn lifted_body(after: &Expr) -> String {
        let Expr::Operator(n) = after else {
            panic!("{after:?}")
        };
        assert_eq!(n.op, "faq", "not lifted: {after:?}");
        serde_json::to_string(n.expr.as_deref().expect("body")).unwrap()
    }

    #[test]
    fn an_unlifted_operand_takes_the_shape_of_operands_defined_after_it() {
        let vars = json!({
            "u": {"type": "parameter", "shape": ["c"], "default": [1.0, 2.0, 3.0]},
            "v": {"type": "parameter", "shape": ["c", "l"], "default": 1.0},
            "y": {"type": "unknown", "shape": ["c", "l"]},
            "k": {"type": "unknown"},
            "w": {"type": "unknown"}});
        let eqs = [
            json!({"lhs": "y", "rhs": {"op": "+", "args": [twice("u"), "k"]}}),
            json!({"lhs": "k", "rhs": {"op": "*", "args": ["u", "w"]}}),
            json!({"lhs": "w", "rhs": {"op": "*", "args": [2, "v"]}}),
        ];
        let orders = [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ];
        let mut bodies = Vec::new();
        for order in orders {
            let ordered: Vec<Value> = order.iter().map(|&i| eqs[i].clone()).collect();
            let (_, after) = lift_model(&order_doc(vars.clone(), &ordered), "y");
            let body = lifted_body(&after);
            assert!(
                body.contains(r#"{"op":"index","args":["k","_p0","_p1"]}"#),
                "order {order:?}: k is not gathered over [c, l]: {body}"
            );
            bodies.push(body);
        }
        assert!(bodies.windows(2).all(|w| w[0] == w[1]), "{bodies:?}");
    }

    #[test]
    fn provisional_shapes_do_not_refuse_a_valid_document() {
        let vars = json!({
            "Z": {"type": "parameter", "shape": ["l"], "default": [1.0, 2.0]},
            "u": {"type": "parameter", "shape": ["c"], "default": [1.0, 2.0, 3.0]},
            "v": {"type": "parameter", "shape": ["c", "l"], "default": 1.0},
            "Y": {"type": "unknown"},
            "X": {"type": "unknown"},
            "w": {"type": "unknown"}});
        let eqs = [
            json!({"lhs": "Y", "rhs": {"op": "+", "args": [twice("X"), "Z"]}}),
            json!({"lhs": "X", "rhs": {"op": "+", "args": [twice("u"), "w"]}}),
            json!({"lhs": "w", "rhs": {"op": "*", "args": [2, "v"]}}),
        ];
        let (lifted, after) = lift_model(&order_doc(vars, &eqs), "Y");
        let cl = vec!["c".to_string(), "l".to_string()];
        assert_eq!(lifted.get("Y"), Some(&cl), "{lifted:?}");
        assert_eq!(lifted.get("X"), Some(&cl), "{lifted:?}");
        let body = lifted_body(&after);
        assert!(
            body.contains(r#"{"op":"index","args":["X","_p0","_p1"]}"#),
            "{body}"
        );
        assert!(
            body.contains(r#"{"op":"index","args":["Z","_p1"]}"#),
            "{body}"
        );
    }

    #[test]
    fn a_lifted_chain_in_reverse_order_is_lifted_link_by_link() {
        let vars = json!({
            "u": {"type": "parameter", "shape": ["c"], "default": [1.0, 2.0, 3.0]},
            "a1": {"type": "unknown"}, "a2": {"type": "unknown"}, "a3": {"type": "unknown"}});
        let eqs = [
            json!({"lhs": "a3", "rhs": twice("a2")}),
            json!({"lhs": "a2", "rhs": twice("a1")}),
            json!({"lhs": "a1", "rhs": twice("u")}),
        ];
        let (lifted, after) = lift_model(&order_doc(vars, &eqs), "a3");
        let c = vec!["c".to_string()];
        for name in ["a1", "a2", "a3"] {
            assert_eq!(lifted.get(name), Some(&c), "{name}: {lifted:?}");
        }
        let body = lifted_body(&after);
        assert!(
            body.contains(r#"{"op":"index","args":["a2","_p0"]}"#),
            "{body}"
        );
    }

    #[test]
    fn disjoint_array_arguments_span_their_union_in_order_of_first_appearance() {
        let shapes: HashMap<String, Vec<String>> = [
            ("a".to_string(), vec!["x".to_string()]),
            ("b".to_string(), vec!["y".to_string()]),
            ("s".to_string(), vec!["z".to_string()]),
            (
                "w".to_string(),
                vec!["x".to_string(), "y".to_string(), "z".to_string()],
            ),
        ]
        .into();
        let axes = |v: &[&str]| Some(v.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        let union = |names: &[&str]| {
            union_axes(
                names
                    .iter()
                    .filter_map(|n| shapes.get(*n).map(Vec::as_slice)),
            )
        };
        assert_eq!(union(&["a", "b"]), axes(&["x", "y"]));
        assert_eq!(union(&["b", "a"]), axes(&["y", "x"]));
        assert_eq!(union(&["s", "w"]), axes(&["z", "x", "y"]));
        assert_eq!(union(&["w", "s"]), axes(&["x", "y", "z"]));
        assert_eq!(union(&["k"]), None);
    }
}
