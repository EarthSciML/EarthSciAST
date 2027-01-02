//! Whether what defines an arrayed unknown covers its declared shape
//! (esm-spec §6.3 `shape`, §4.3.1, §11.4.3), and whether an `output_idx`
//! names each of its symbols once (§4.3.1).
//!
//! [`crate::region_cover`] reads the left-hand sides of the equations writing
//! an unknown and counts a whole-variable one (`u`, `D(u)`) as covering
//! everything. This module reads the right-hand side of such an equation: an
//! array it builds has extents of its own, and they must fit the declared ones.
//! Called at flatten, which every evaluator goes through, and by `validate`.

use crate::Expr;
use crate::operator_refs::{
    CallInstance, Definition, Instances, OperatorRegistry, reference, reference_node,
};
use crate::types::{ExpressionNode, RangeSpec, SteppedRange};
use crate::validate::StructuralErrorCode;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// What a right-hand side gives values to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    /// Every element of the unknown: a definition, or `D(u)`.
    Whole,
    /// The elements an initial condition sets, which may be some of them
    /// (esm-spec §11.4.3).
    Initial,
}

/// An array whose extents are not the declared ones.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Mismatch {
    /// The declared extent of each axis.
    pub(crate) declared: Vec<i64>,
    /// The positions the array covers on each of its axes, inclusive.
    pub(crate) covered: Vec<[i64; 2]>,
}

impl Mismatch {
    /// The refusal's text for the unknown shown as `name` over `shape`.
    pub(crate) fn message(&self, name: &str, shape: &[String], target: Target) -> String {
        let shape = shape.join(", ");
        let covered: Vec<String> = self
            .covered
            .iter()
            .map(|[lo, hi]| format!("{lo}:{hi}"))
            .collect();
        let (what, rule) = match target {
            Target::Whole => (
                "the right-hand side defining it",
                "each axis of a right-hand side has the declared extent or one element \
                 (esm-spec §4.3.4, §6.3)",
            ),
            Target::Initial => (
                "its initial condition",
                "an initial condition sets elements of its declared shape only (esm-spec §11.4.3)",
            ),
        };
        format!(
            "'{name}' declares shape [{shape}] with extents {:?}, but {what} covers [{}]; {rule}",
            self.declared,
            covered.join(", ")
        )
    }
}

/// The first array on the value path of `rhs` whose extents do not fit those of
/// the declared `shape`, `None` when there is none or an extent is unknown.
///
/// The value path is `rhs` itself, the operands of its elementwise operators,
/// and the body of a definition it applies. On it:
///
/// * an aggregation over distinct index sets is placed by name (esm-spec
///   §4.3.4 rule 1), so it covers the shape in any order and repeats along the
///   axes it leaves out, and one the shape lacks is refused where it is placed
///   ([`place_in_frame`]);
/// * any other aggregation, a `makearray` and a literal array are placed by
///   position: on each axis one has the declared extent or one element, and it
///   may leave out trailing axes (§4.3.4 rule 2). As the whole of an initial
///   condition it lies within the declared extents instead (§11.4.3).
pub(crate) fn mismatch(
    rhs: &Expr,
    shape: &[String],
    target: Target,
    set_size: &dyn Fn(&str) -> Option<i64>,
    operators: &Instances,
) -> Option<Mismatch> {
    if shape.is_empty() {
        return None;
    }
    let declared: Vec<Option<i64>> = shape.iter().map(|s| set_size(s)).collect();
    Search {
        shape,
        declared: &declared,
        target,
        set_size,
        operators,
        read: Read::default(),
    }
    .find(rhs, false, &Frame::new())
}

/// The extents of an array written out in place, a `makearray` (esm-spec
/// §4.3.2) or a literal array: it covers `1 ..= n` on each axis. `None` for any
/// other node, a scalar literal, and extents that are not known yet.
fn assembled_extents(node: &ExpressionNode) -> Option<Vec<i64>> {
    let extents = match node.op.as_str() {
        "makearray" => crate::types::makearray_extent(node.regions.as_deref()?).ok()?,
        "const" => {
            let array = node.value.as_ref()?.array()?;
            array.shape().iter().map(|n| *n as i64).collect()
        }
        _ => return None,
    };
    (!extents.is_empty()).then_some(extents)
}

/// `value`, the whole right-hand side of an initial condition, as an
/// aggregation over the cells it covers when it is an array written out in
/// place that is shorter than `axes`: it sets those cells (esm-spec §11.4.3),
/// as an aggregation over inline intervals does. `None` otherwise.
pub(crate) fn cells_set(
    value: &Expr,
    axes: &[String],
    set_size: &dyn Fn(&str) -> Option<i64>,
) -> Option<Expr> {
    let Expr::Operator(node) = value else {
        return None;
    };
    let covered = assembled_extents(node).filter(|c| c.len() == axes.len())?;
    let shorter = |(n, axis): (&i64, &String)| set_size(axis).is_some_and(|size| *n < size);
    if !covered.iter().zip(axes).any(shorter) {
        return None;
    }
    let covered: Vec<(i64, i64)> = covered.iter().map(|n| (1, *n)).collect();
    Some(read_over(value, axes, &covered))
}

/// `value`, an initial condition that is a reference to a definition computing
/// an array placed by position over some of the cells of `axes`, as an
/// aggregation over those cells that reads the reference at each: it sets them
/// (esm-spec §11.4.3). `None` otherwise.
pub(crate) fn cells_set_by_reference(
    value: &Expr,
    axes: &[String],
    set_size: &dyn Fn(&str) -> Option<i64>,
    operators: &Instances,
) -> Option<Expr> {
    let declared: Vec<Option<i64>> = axes.iter().map(|s| set_size(s)).collect();
    let search = Search {
        shape: axes,
        declared: &declared,
        target: Target::Initial,
        set_size,
        operators,
        read: Read::default(),
    };
    let body = referenced_body(value, operators)?;
    let Expr::Operator(node) = &body else {
        return None;
    };
    let covered: Vec<(i64, i64)> = if crate::faq::is_faq_op(&node.op) {
        search
            .spans(&body, node, false)?
            .into_iter()
            .map(|span| match span {
                Span::Known(lo, hi) => Some((lo, hi)),
                Span::Repeats | Span::Unknown => None,
            })
            .collect::<Option<_>>()?
    } else {
        assembled_extents(node)?
            .into_iter()
            .map(|n| (1, n))
            .collect()
    };
    if covered.len() != axes.len() {
        return None;
    }
    let whole = |((lo, hi), n): (&(i64, i64), &Option<i64>)| *lo == 1 && n.is_none_or(|n| *hi >= n);
    if covered.iter().zip(&declared).all(whole) {
        return None;
    }
    Some(read_over(value, axes, &covered))
}

/// What the reference `value` computes: the body of its definition, through a
/// body that is a reference itself. `None` when `value` is no reference.
fn referenced_body(value: &Expr, operators: &Instances) -> Option<Expr> {
    let mut body = operators.instance(&reference(value)?).ok()?.body.clone();
    while let Some(inner) = reference(&body) {
        body = operators.instance(&inner).ok()?.body.clone();
    }
    Some(body)
}

/// The first output symbol of the aggregation `value`, or of the one the
/// reference `value` computes, whose range has a step other than 1.
pub(crate) fn stepped_output(
    value: &Expr,
    operators: &Instances,
) -> Option<(String, SteppedRange)> {
    let body = referenced_body(value, operators);
    let Expr::Operator(node) = body.as_ref().unwrap_or(value) else {
        return None;
    };
    if !crate::faq::is_faq_op(&node.op) {
        return None;
    }
    let ranges = node.ranges.as_ref()?;
    node.output_idx
        .iter()
        .flatten()
        .find_map(|sym| Some((sym.clone(), ranges.get(sym)?.stepped()?)))
}

/// `array` read at each cell of the positions `covered` on `axes`: element `k`
/// of an axis is at the `k`-th of its positions.
fn read_over(array: &Expr, axes: &[String], covered: &[(i64, i64)]) -> Expr {
    let syms: Vec<String> = axes
        .iter()
        .enumerate()
        .map(|(d, axis)| format!("_{}_{axis}", d + 1))
        .collect();
    let mut args = vec![array.clone()];
    args.extend(syms.iter().zip(covered).map(|(sym, (lo, _))| {
        let sym = Expr::Variable(sym.clone());
        if *lo == 1 {
            return sym;
        }
        Expr::operator(ExpressionNode {
            op: "-".into(),
            args: vec![sym, Expr::Integer(lo - 1)],
            ..Default::default()
        })
    }));
    let read = ExpressionNode {
        op: "index".into(),
        args,
        ..Default::default()
    };
    let intervals = covered
        .iter()
        .map(|(lo, hi)| RangeSpec::Interval([*lo, *hi]));
    Expr::operator(ExpressionNode {
        op: "faq".into(),
        ranges: Some(syms.iter().cloned().zip(intervals).collect()),
        output_idx: Some(syms),
        expr: Some(Box::new(Expr::operator(read))),
        ..Default::default()
    })
}

/// What an array covers on one of its axes.
#[derive(Debug, Clone, Copy)]
enum Span {
    /// The positions from the first to the second, inclusive.
    Known(i64, i64),
    /// A singleton output index (`1`), which repeats along the axis.
    Repeats,
    /// A range without an extent at flatten.
    Unknown,
}

fn distinct(names: &[String]) -> bool {
    (1..names.len()).all(|d| !names[..d].contains(&names[d]))
}

/// What an application binds to one parameter, as far as the cover reads it:
/// the mismatch it has as a whole right-hand side and as an operand (`None` for
/// a binding that covers). By value, because a refusal shows the extents.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Bound {
    whole: Option<Mismatch>,
    operand: Option<Mismatch>,
}

/// The parameters of the definition whose body is being read.
type Frame = BTreeMap<String, Bound>;

/// The bodies already read: by instance, as an operand or not, and frame. The
/// value keeps the instance alive, whose address is the key.
///
/// With `p` parameters and `c` distinct contributions in the document an
/// instance has at most `c^p` frames, whatever the depth. An argument that
/// covers contributes `None`, so more than one frame takes arguments that do
/// not cover; a document reaches the bound only by passing several of those on
/// in many orders, and is accepted if no value path reads them (a table that a
/// definition reads through `index`).
type Read = RefCell<HashMap<(usize, bool, Frame), (Arc<CallInstance>, Option<Mismatch>)>>;

struct Search<'a> {
    shape: &'a [String],
    declared: &'a [Option<i64>],
    target: Target,
    set_size: &'a dyn Fn(&str) -> Option<i64>,
    operators: &'a Instances,
    /// A definition is read once for each distinct contribution of its
    /// parameters: a chain of definitions that each apply the next twice has
    /// `2^depth` paths.
    read: Read,
}

impl Search<'_> {
    /// `frame` holds the parameters of the definition whose body holds `e`.
    fn find(&self, e: &Expr, operand: bool, frame: &Frame) -> Option<Mismatch> {
        let node = match e {
            Expr::Operator(node) => node,
            // A parameter of the definition is what the application binds to it.
            Expr::Variable(name) => {
                let bound = frame.get(name)?;
                return if operand {
                    &bound.operand
                } else {
                    &bound.whole
                }
                .clone();
            }
            _ => return None,
        };
        if let Some(of) = reference(e) {
            // An application no definition is found for is refused elsewhere.
            let instance = self.operators.instance(&of).ok()?;
            let bind = |(param, value): (&String, &Expr)| {
                // Below an operand everything is one.
                let whole = (!operand).then(|| self.find(value, false, frame)).flatten();
                let operand = self.find(value, true, frame);
                (param.clone(), Bound { whole, operand })
            };
            let inner: Frame = of.bindings.iter().map(bind).collect();
            let key = (Arc::as_ptr(&instance) as usize, operand, inner);
            if let Some((_, found)) = self.read.borrow().get(&key) {
                return found.clone();
            }
            let found = self.find(&instance.body, operand, &key.2);
            self.read
                .borrow_mut()
                .insert(key, (instance, found.clone()));
            return found;
        }
        if crate::faq::is_faq_op(&node.op) {
            return self.aggregation(e, node, operand);
        }
        if let Some(extents) = assembled_extents(node) {
            let spans: Vec<Span> = extents.iter().map(|n| Span::Known(1, *n)).collect();
            return self.compare(&spans, operand);
        }
        if crate::op_registry::is_elementwise_node(node) {
            return node.args.iter().find_map(|a| self.find(a, true, frame));
        }
        None
    }

    fn aggregation(&self, e: &Expr, node: &ExpressionNode, operand: bool) -> Option<Mismatch> {
        self.compare(&self.spans(e, node, operand)?, operand)
    }

    /// The positions the `faq` `e` covers on each output axis, `None` when it
    /// is not placed by position. A stepped range has one element per value,
    /// numbered `1..n` (esm-spec §4.3.1); as the whole right-hand side of an
    /// initial condition it sets the cells its values name.
    fn spans(&self, e: &Expr, node: &ExpressionNode, operand: bool) -> Option<Vec<Span>> {
        let outputs = node.output_idx.as_ref().filter(|o| !o.is_empty())?;
        // A value-invention node's extent is the count of the values it finds.
        if crate::value_invention::is_value_invention_expr(e) || first_repeated(outputs).is_some() {
            return None;
        }
        if let Some(sets) = crate::structural::producer_index_sets(node)
            && distinct(&sets)
            && (distinct(self.shape) || sets.iter().all(|s| self.shape.contains(s)))
        {
            // Placed by name; an index set the shape lacks is refused there.
            return None;
        }
        let sets_cells = !operand && matches!(self.target, Target::Initial);
        let ranges = node.ranges.as_ref();
        let spans = outputs
            .iter()
            .map(|s| match ranges.and_then(|r| r.get(s)) {
                _ if s == "1" => Span::Repeats,
                Some(RangeSpec::Interval([lo, hi]) | RangeSpec::Strided([lo, 1, hi])) => {
                    Span::Known(*lo, *hi)
                }
                Some(RangeSpec::IndexSetRef { from, of: None }) => {
                    (self.set_size)(from).map_or(Span::Unknown, |n| Span::Known(1, n))
                }
                Some(RangeSpec::Strided(r)) => {
                    let r = SteppedRange::from(*r);
                    match r.count() {
                        Some(n) if n > 0 && sets_cells => r
                            .hull()
                            .map_or(Span::Unknown, |[lo, hi]| Span::Known(lo, hi)),
                        Some(n) => Span::Known(1, n),
                        None => Span::Unknown,
                    }
                }
                _ => Span::Unknown,
            })
            .collect();
        Some(spans)
    }

    /// Compare an array placed by position with the declared extents.
    fn compare(&self, spans: &[Span], operand: bool) -> Option<Mismatch> {
        let sets_cells = !operand && matches!(self.target, Target::Initial);
        let differs = |(span, want): (&Span, &Option<i64>)| {
            let (Span::Known(lo, hi), Some(n)) = (span, want) else {
                return false;
            };
            let extent = (hi - lo + 1).max(0);
            if sets_cells {
                extent > 0 && (*lo < 1 || hi > n)
            } else {
                extent != *n && extent != 1
            }
        };
        let rank_fits =
            spans.len() == self.shape.len() || (!sets_cells && spans.len() < self.shape.len());
        if rank_fits && !spans.iter().zip(self.declared).any(differs) {
            return None;
        }
        Some(Mismatch {
            declared: self.known_extents()?,
            covered: spans
                .iter()
                .map(|span| match span {
                    Span::Known(lo, hi) => Some([*lo, *hi]),
                    Span::Repeats => Some([1, 1]),
                    Span::Unknown => None,
                })
                .collect::<Option<_>>()?,
        })
    }

    fn known_extents(&self) -> Option<Vec<i64>> {
        self.declared.iter().copied().collect()
    }
}

/// The first symbol `outputs` names twice (`1` is a singleton axis, not a
/// symbol).
pub(crate) fn first_repeated(outputs: &[String]) -> Option<&str> {
    let mut seen = HashSet::new();
    outputs
        .iter()
        .map(String::as_str)
        .find(|s| *s != "1" && !seen.insert(*s))
}

/// What is wrong with the `output_idx` of a `faq` (esm-spec §4.3.1).
pub(crate) struct OutputIndexFault {
    pub code: StructuralErrorCode,
    pub message: String,
    pub details: serde_json::Value,
}

/// The output indices of a `faq`, and which symbols it has ranges for.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct OutputIndices {
    symbols: Vec<String>,
    ranged: BTreeSet<String>,
    /// Whether the node is a value invention, whose axis is over what it finds.
    invents: bool,
}

impl OutputIndices {
    pub(crate) fn of(node: &ExpressionNode) -> Self {
        let distinct_body =
            matches!(node.expr.as_deref(), Some(Expr::Operator(b)) if b.op == "distinct");
        OutputIndices {
            symbols: node.output_idx.clone().unwrap_or_default(),
            ranged: node
                .ranges
                .iter()
                .flatten()
                .map(|(s, _)| s.clone())
                .collect(),
            invents: node.key.is_some() || node.distinct == Some(true) || distinct_body,
        }
    }

    /// What is wrong with them: a symbol named twice, and the first one with no
    /// range, which a value invention may have. `env` gives what each parameter of
    /// the body they are in stands for.
    pub(crate) fn faults(&self, env: &[(String, Axis)]) -> Vec<OutputIndexFault> {
        let outputs = &self.symbols;
        let axes: Vec<_> = outputs
            .iter()
            .map(|s| resolve_axis(env, s.clone()))
            .collect();
        if axes.contains(&Axis::Other) {
            return Vec::new();
        }
        let names: Vec<_> = axes
            .iter()
            .zip(outputs)
            .map(|(axis, s)| match axis {
                Axis::Bound(name) => name.as_str(),
                _ => s.as_str(),
            })
            .collect();
        let fault = |code, symbol: &str, problem: &str| OutputIndexFault {
            code,
            message: format!(
                "output_idx [{}] names the symbol '{symbol}'{problem} (esm-spec §4.3.1)",
                names.join(", ")
            ),
            details: serde_json::json!({ "output_idx": names, "symbol": symbol }),
        };
        let mut seen = HashSet::new();
        let repeated = axes
            .iter()
            .position(|axis| !matches!(axis, Axis::Bound(s) if s == "1") && !seen.insert(axis))
            .map(|i| {
                fault(
                    StructuralErrorCode::RepeatedOutputIndex,
                    names[i],
                    " more than once; a symbol names one loop, so each output axis needs its own",
                )
            });
        let missing = axes
            .iter()
            .position(|axis| match axis {
                Axis::Bound(s) if !self.invents && s != "1" => !self.ranged.contains(s),
                _ => false,
            })
            .map(|i| {
                fault(
                    StructuralErrorCode::OutputIndexWithoutRange,
                    names[i],
                    ", which has no `ranges` entry; give the range of every output axis",
                )
            });
        repeated.into_iter().chain(missing).collect()
    }
}

// An unresolved parameter is identified by position, independently of any
// literal symbol in a nested body. Other expressions cannot name an axis.
#[derive(Clone, Hash, PartialEq, Eq)]
pub(crate) enum Axis {
    Open(usize),
    Bound(String),
    Other,
}

type Bindings = Vec<(String, Axis)>;

fn resolve_axis(env: &[(String, Axis)], name: String) -> Axis {
    env.iter()
        .find(|(p, _)| *p == name)
        .map_or(Axis::Bound(name), |(_, v)| v.clone())
}

/// Finds what is wrong with the output indices of the `faq`s in an expression and
/// in the definitions it calls, whose output indices may be parameters.
pub(crate) struct OutputIndexCheck<'a> {
    registry: &'a OperatorRegistry,
    /// Per definition, its parameters that name an output index, there or in a
    /// definition it calls. Only these tell two calls of it apart.
    naming: HashMap<String, Arc<BTreeSet<String>>>,
    checked: HashSet<(String, Bindings)>,
}

impl<'a> OutputIndexCheck<'a> {
    pub(crate) fn new(registry: &'a OperatorRegistry) -> Self {
        Self {
            registry,
            naming: HashMap::new(),
            checked: HashSet::new(),
        }
    }

    fn naming(&mut self, d: &Definition) -> Arc<BTreeSet<String>> {
        if let Some(names) = self.naming.get(&d.name) {
            return Arc::clone(names);
        }
        self.naming.insert(d.name.clone(), Arc::default());
        let mut names = BTreeSet::new();
        if let Some(body) = &d.body {
            self.collect_naming(body, &mut names);
        }
        names.retain(|name| d.params.contains(name));
        let names = Arc::new(names);
        self.naming.insert(d.name.clone(), Arc::clone(&names));
        names
    }

    fn collect_naming(&mut self, e: &Expr, names: &mut BTreeSet<String>) {
        let Expr::Operator(node) = e else { return };
        if node.op == "faq" {
            let outputs = node.output_idx.iter().flatten();
            names.extend(outputs.cloned());
        } else if let Some(call) = reference_node(node)
            && let Some(d) = self.registry.resolve(&call)
        {
            for p in self.naming(d).iter() {
                if let Some(Expr::Variable(name)) = call.binding(p) {
                    names.insert(name.clone());
                }
            }
        }
        node.for_each_child(&mut |c| self.collect_naming(c, names));
    }

    /// The first fault in `e`, the body of a definition with `params` or an
    /// expression outside one.
    pub(crate) fn fault(&mut self, e: &Expr, params: &[String]) -> Option<OutputIndexFault> {
        let env = params
            .iter()
            .enumerate()
            .map(|(i, p)| (p.clone(), Axis::Open(i)))
            .collect();
        self.visit(e, &env)
    }

    fn visit(&mut self, e: &Expr, env: &Bindings) -> Option<OutputIndexFault> {
        let Expr::Operator(node) = e else { return None };
        if node.op == "faq" {
            if let Some(fault) = OutputIndices::of(node).faults(env).into_iter().next() {
                return Some(fault);
            }
        } else if let Some(call) = reference_node(node)
            && let Some(d) = self.registry.resolve(&call)
            && let Some(body) = &d.body
        {
            let bindings: Bindings = self
                .naming(d)
                .iter()
                .map(|p| {
                    let value = match call.binding(p) {
                        Some(Expr::Variable(name)) => resolve_axis(env, name.clone()),
                        Some(Expr::Integer(n)) => Axis::Bound(n.to_string()),
                        _ => Axis::Other,
                    };
                    (p.clone(), value)
                })
                .collect();
            if self.checked.insert((d.name.clone(), bindings.clone()))
                && let Some(fault) = self.visit(body, &bindings)
            {
                return Some(fault);
            }
        }
        let mut fault = None;
        node.for_each_child(&mut |c| {
            if fault.is_none() {
                fault = self.visit(c, env);
            }
        });
        fault
    }
}

/// An index set an aggregation ranges over and the target does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ForeignSet {
    /// The index sets of the aggregation, in `output_idx` order.
    pub(crate) sets: Vec<String>,
    /// The one the target does not have.
    pub(crate) set: String,
}

/// `rhs` with each aggregation on its value path put in the frame of a target
/// over `axes`, or `None` when each already is. `shapes` gives the index sets of
/// the variables, for [`unnamed_extents`].
///
/// * One that ranges over named index sets gets one output index per target
///   axis, in the target's order: its own where it ranges over that index set,
///   a fresh one otherwise, along which it repeats (esm-spec §4.3.4 rule 1).
///   One that names an index set twice keeps its own frame.
/// * One with as many output indices as the target has axes gets a fresh index
///   over the target's axis for each singleton `1`, along which it repeats
///   (§4.3.1).
/// * An operand of an elementwise operator that names no axes repeats along an
///   axis it has one element on and along the trailing ones it leaves out
///   (§4.3.4 rule 2). One whose extents do not fit those `set_size` knows is
///   left for the check to refuse.
pub(crate) fn place_in_frame(
    rhs: &Expr,
    axes: &[String],
    set_size: &dyn Fn(&str) -> Option<i64>,
    shapes: &HashMap<String, Vec<String>>,
    literals: Literals,
) -> Result<Option<Expr>, ForeignSet> {
    let Expr::Operator(node) = rhs else {
        return Ok(None);
    };
    if crate::faq::is_faq_op(&node.op) {
        return Ok(aggregation_in_frame(node, axes)?.map(Expr::operator));
    }
    if !crate::op_registry::is_elementwise_node(node) {
        return Ok(None);
    }
    let mut args: Option<Vec<Expr>> = None;
    for (k, arg) in node.args.iter().enumerate() {
        let placed = match repeated_operand(arg, axes, set_size, shapes, literals) {
            Some(repeated) => Some(repeated),
            None => place_in_frame(arg, axes, set_size, shapes, literals)?,
        };
        if let Some(placed) = placed {
            args.get_or_insert_with(|| node.args.clone())[k] = placed;
        }
    }
    let Some(args) = args else {
        return Ok(None);
    };
    let mut out = ExpressionNode::clone(node);
    out.args = args;
    Ok(Some(Expr::operator(out)))
}

/// `rhs`, the whole right-hand side of a definition or a derivative over `axes`,
/// with the arrays on its value path put in that frame ([`place_in_frame`]). It
/// broadcasts as an operand does: `w ~ X` and `w ~ 1 * X` give the same values
/// (esm-spec §4.3.4 rule 2).
pub(crate) fn place_right_hand_side(
    rhs: &Expr,
    axes: &[String],
    set_size: &dyn Fn(&str) -> Option<i64>,
    shapes: &HashMap<String, Vec<String>>,
    literals: Literals,
) -> Result<Option<Expr>, ForeignSet> {
    let placed = place_in_frame(rhs, axes, set_size, shapes, literals)?;
    let whole = placed.as_ref().unwrap_or(rhs);
    let Expr::Operator(node) = whole else {
        return Ok(placed);
    };
    // A literal that is all of a right-hand side is read as it stands.
    let literals = match node.op.as_str() {
        "const" => Literals::AsWritten,
        _ => literals,
    };
    let sizes = axes.iter().map(|axis| set_size(axis));
    if !literals.through_index(node)
        && unnamed_extents(node, axes, set_size, shapes).is_some_and(|n| n.into_iter().eq(sizes))
    {
        return Ok(placed);
    }
    let repeated = repeated_operand(whole, axes, set_size, shapes, literals);
    Ok(repeated.or(placed))
}

/// How the position a right-hand side stands in evaluates a literal array of
/// the full extents that is an operand of an elementwise operator, and a
/// `reshape`, `transpose` or `concat` of them.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Literals {
    /// As it stands: a definition, which may be build-time data because of it,
    /// and an explicit initial condition, evaluated once as one array.
    AsWritten,
    /// Only through an `index`: a derivative, or an equation of the
    /// initialization system.
    ThroughIndex,
}

impl Literals {
    /// Whether the array `node` computes is read through an `index`.
    fn through_index(self, node: &ExpressionNode) -> bool {
        matches!(self, Self::ThroughIndex)
            && matches!(
                node.op.as_str(),
                "const" | "reshape" | "transpose" | "concat"
            )
    }
}

/// `operand`, a right-hand side or an operand of an elementwise operator that
/// names no axes, as an aggregation over `axes` that reads it by position and
/// repeats it along each axis it has one element on or leaves out (esm-spec
/// §4.3.4 rule 2). `None` for an operand of the full extents, unless `literals`
/// has it read through an `index`.
fn repeated_operand(
    operand: &Expr,
    axes: &[String],
    set_size: &dyn Fn(&str) -> Option<i64>,
    shapes: &HashMap<String, Vec<String>>,
    literals: Literals,
) -> Option<Expr> {
    let Expr::Operator(node) = operand else {
        return None;
    };
    let extents = unnamed_extents(node, axes, set_size, shapes)?;
    let fits = |(n, axis): (&Option<i64>, &String)| {
        n.is_none_or(|n| n == 1 || set_size(axis).is_none_or(|m| m == n))
    };
    if extents.len() > axes.len() || !extents.iter().zip(axes).all(fits) {
        return None;
    }
    let full = extents.len() == axes.len() && !extents.contains(&Some(1));
    (literals.through_index(node) || !full).then(|| repeated(operand, &extents, axes))
}

/// The extents of an array that names no axes and is computed by `node` itself:
/// a literal, a `reshape` or `makearray` result, an aggregation placed by
/// position ([`interval_extents`]), or a `transpose` or `concat` of arrays of
/// known extents, a variable's from the index sets `shapes` gives it
/// ([`operand_shapes`]). `None` for anything else.
pub(crate) fn unnamed_extents(
    node: &ExpressionNode,
    axes: &[String],
    set_size: &dyn Fn(&str) -> Option<i64>,
    shapes: &HashMap<String, Vec<String>>,
) -> Option<Vec<Option<i64>>> {
    if crate::faq::is_faq_op(&node.op) {
        return interval_extents(node, axes, set_size);
    }
    let extents = match node.op.as_str() {
        "reshape" => node.shape.clone().filter(|s| !s.is_empty())?,
        "transpose" | "concat" => {
            let mut operands = Operands {
                set_size,
                shapes,
                read: HashMap::new(),
            };
            operands.of_node(node)?.extents
        }
        _ => assembled_extents(node)?,
    };
    Some(extents.into_iter().map(Some).collect())
}

/// The extents of an operand, and the index sets its axes name, if any.
#[derive(Debug, Clone, Default)]
struct Known {
    extents: Vec<i64>,
    sets: Vec<String>,
}

impl From<Vec<i64>> for Known {
    fn from(extents: Vec<i64>) -> Self {
        Self {
            extents,
            sets: Vec::new(),
        }
    }
}

/// Reads the extents of the operands of a `transpose` or `concat` (esm-spec
/// §4.3.5), `None` where they are not known here or do not fit together.
struct Operands<'a> {
    set_size: &'a dyn Fn(&str) -> Option<i64>,
    shapes: &'a HashMap<String, Vec<String>>,
    /// By node, so that a shared one is read once.
    read: HashMap<*const ExpressionNode, Option<Known>>,
}

impl Operands<'_> {
    fn of(&mut self, e: &Expr) -> Option<Known> {
        let node = match e {
            Expr::Operator(node) => node,
            Expr::Variable(name) => return self.over(self.shapes.get(name)?),
            _ => return Some(Known::default()),
        };
        let key = Arc::as_ptr(node);
        if let Some(read) = self.read.get(&key) {
            return read.clone();
        }
        let known = self.of_node(node);
        self.read.insert(key, known.clone());
        known
    }

    fn over(&self, sets: &[String]) -> Option<Known> {
        let extents = sets.iter().map(|s| (self.set_size)(s));
        let extents: Vec<i64> = extents.collect::<Option<_>>()?;
        Some(Known {
            extents,
            sets: sets.to_vec(),
        })
    }

    fn of_node(&mut self, node: &ExpressionNode) -> Option<Known> {
        if crate::faq::is_faq_op(&node.op) {
            if node.output_idx.as_ref().is_none_or(Vec::is_empty) {
                return Some(Known::default());
            }
            if let Some(sets) = crate::structural::producer_index_sets(node) {
                return self.over(&sets);
            }
            let extents = interval_extents(node, &[], self.set_size)?;
            return Some(Known::from(
                extents.into_iter().collect::<Option<Vec<_>>>()?,
            ));
        }
        match node.op.as_str() {
            "index" => {
                let base = self.of(node.args.first()?)?.extents;
                let read = (node.args.len() - 1).min(base.len());
                return Some(Known::from(base[read..].to_vec()));
            }
            "const" if !node.value.as_ref().is_some_and(crate::ConstValue::is_array) => {
                return Some(Known::default());
            }
            "transpose" | "concat" => {}
            _ if crate::op_registry::is_elementwise_node(node) => {}
            _ => {
                let extents = unnamed_extents(node, &[], self.set_size, self.shapes)?;
                return Some(Known::from(
                    extents.into_iter().collect::<Option<Vec<_>>>()?,
                ));
            }
        }
        let args: Vec<Known> = (node.args.iter())
            .map(|arg| self.of(arg))
            .collect::<Option<_>>()?;
        match node.op.as_str() {
            "transpose" => transposed(&args, node.perm.as_deref()),
            "concat" => concatenated(args, node.axis.unwrap_or(0)),
            _ => broadcast(args),
        }
    }
}

/// `shapes`, the index sets of the shaped variables of `model`, with an empty
/// entry for each variable without a declared shape that is known to be a
/// scalar: time, a parameter that no data source feeds and whose default is no array,
/// an unknown integrated as a whole, and one whose definition gives a scalar. Any
/// other stays out: its extents are not known (esm-spec §4.3.4). None is added
/// when nothing in `model` joins or transposes arrays, which is all these are
/// read for.
pub(crate) fn operand_shapes(
    model: &crate::Model,
    set_size: &dyn Fn(&str) -> Option<i64>,
    mut shapes: HashMap<String, Vec<String>>,
) -> HashMap<String, Vec<String>> {
    fn rearranges(e: &Expr, seen: &mut HashSet<*const ExpressionNode>) -> bool {
        let Expr::Operator(node) = e else {
            return false;
        };
        matches!(node.op.as_str(), "transpose" | "concat")
            || (seen.insert(Arc::as_ptr(node)) && node.any_child(&mut |c| rearranges(c, seen)))
    }
    let mut seen = HashSet::new();
    if !(model.equations.iter()).any(|eq| rearranges(&eq.rhs, &mut seen)) {
        return shapes;
    }
    let scalar = |var: &crate::types::ModelVariable| match &var.shape {
        Some(shape) => shape.is_empty(),
        None => {
            var.var_type == crate::types::VariableType::Parameter
                && !matches!(var.default, Some(crate::types::InlineValue::Array(_)))
                && !crate::simulate_array::is_data_fed_unshaped(var)
        }
    };
    let mut known: Vec<&String> = (model.variables.iter())
        .filter_map(|(name, var)| scalar(var).then_some(name))
        .collect();
    let mut definitions: Vec<(&String, &Expr)> = Vec::new();
    for eq in &model.equations {
        match &eq.lhs {
            Expr::Variable(name) => definitions.push((name, &eq.rhs)),
            Expr::Operator(d) if d.op == "D" => {
                if let Some(Expr::Variable(name)) = d.args.first() {
                    known.push(name);
                }
            }
            _ => {}
        }
    }
    for name in known {
        shapes.entry(name.clone()).or_default();
    }
    shapes.entry("t".to_string()).or_default();
    definitions.retain(|(name, _)| !shapes.contains_key(*name));
    let defined: HashMap<&str, usize> = (definitions.iter().enumerate())
        .map(|(i, (name, _))| (name.as_str(), i))
        .collect();
    let reads: Vec<Vec<usize>> = (definitions.iter())
        .map(|(_, rhs)| {
            (crate::binders::free_names(rhs, crate::binders::Binders::SCOPE).iter())
                .filter_map(|name| defined.get(name.as_str()).copied())
                .collect()
        })
        .collect();
    for i in crate::structural::dependency_first_order(&reads) {
        let (name, rhs) = definitions[i];
        let mut operands = Operands {
            set_size,
            shapes: &shapes,
            read: HashMap::new(),
        };
        if operands
            .of(rhs)
            .is_some_and(|known| known.extents.is_empty())
        {
            shapes.insert(name.clone(), Vec::new());
        }
    }
    shapes
}

fn transposed(args: &[Known], perm: Option<&[i64]>) -> Option<Known> {
    let [Known { extents, .. }] = args else {
        return None;
    };
    let order = match perm {
        Some(perm) => perm.iter().map(|d| usize::try_from(*d).ok()).collect(),
        None => Some((0..extents.len()).rev().collect::<Vec<_>>()),
    }?;
    let mut axes = order.clone();
    axes.sort_unstable();
    if !axes.into_iter().eq(0..extents.len()) {
        return None;
    }
    Some(Known::from(
        order.iter().map(|&d| extents[d]).collect::<Vec<_>>(),
    ))
}

/// Joined along `axis`; a scalar is one element long.
fn concatenated(args: Vec<Known>, axis: i64) -> Option<Known> {
    let axis = usize::try_from(axis).ok()?;
    let mut parts = (args.into_iter()).map(|a| match a.extents.is_empty() {
        true => vec![1],
        false => a.extents,
    });
    let mut joined = parts.next()?;
    joined.get(axis)?;
    for mut part in parts {
        let along = *part.get(axis)?;
        part[axis] = joined[axis];
        if part != joined {
            return None;
        }
        joined[axis] += along;
    }
    Some(Known::from(joined))
}

/// Aligned by position (esm-spec §4.3.4 rule 2); operands over different index
/// sets align by name, which is not read here.
fn broadcast(args: Vec<Known>) -> Option<Known> {
    let mut out = Known::default();
    for Known { extents, sets } in args {
        if !sets.is_empty() {
            if !out.sets.is_empty() && out.sets != sets {
                return None;
            }
            out.sets = sets;
        }
        for (d, n) in extents.into_iter().enumerate() {
            match out.extents.get(d) {
                None => out.extents.push(n),
                Some(1) => out.extents[d] = n,
                Some(&m) if n != 1 && n != m => return None,
                Some(_) => {}
            }
        }
    }
    Some(out)
}

/// `array`, of the extents `extents`, read by position at `at`, the positions
/// along the leading axes: at element 1 on an axis it has one element on, and
/// without a subscript for a trailing axis it leaves out (esm-spec §4.3.4 rule
/// 2).
pub(crate) fn read_by_position(array: &Expr, extents: &[Option<i64>], at: &[String]) -> Expr {
    let mut args = vec![array.clone()];
    args.extend(extents.iter().zip(at).map(|(n, sym)| match n {
        Some(1) => Expr::Integer(1),
        _ => Expr::Variable(sym.clone()),
    }));
    Expr::operator(ExpressionNode {
        op: "index".into(),
        args,
        ..Default::default()
    })
}

/// `array`, of the extents `extents`, as an aggregation over `axes` that reads
/// it by position ([`read_by_position`]).
fn repeated(array: &Expr, extents: &[Option<i64>], axes: &[String]) -> Expr {
    let syms: Vec<String> = (axes.iter().enumerate())
        .map(|(d, axis)| format!("_{}_{axis}", d + 1))
        .collect();
    let read = read_by_position(array, extents, &syms);
    let sets = axes.iter().map(|axis| RangeSpec::IndexSetRef {
        from: axis.clone(),
        of: None,
    });
    Expr::operator(ExpressionNode {
        op: "faq".into(),
        ranges: Some(syms.iter().cloned().zip(sets).collect()),
        output_idx: Some(syms),
        expr: Some(Box::new(read)),
        ..Default::default()
    })
}

/// `rhs`, a right-hand side over `axes`, with each reference on its value path
/// that computes an array without named axes read by position and repeated, as
/// [`place_in_frame`] does with such an operand written in place. `None` when
/// it holds no such reference. One with the extents of `axes` stays as it is,
/// unless `literals` asks for a literal to be read through `index` and the
/// definition holds one. The definition computes its array whole, its own
/// operands aligned by position (§4.3.4 rule 2). `scalar` says whether a
/// variable is one. Extents that do not fit are refused by [`mismatch`].
pub(crate) fn place_unnamed_references(
    rhs: &Expr,
    axes: &[String],
    set_size: &dyn Fn(&str) -> Option<i64>,
    scalar: &dyn Fn(&str) -> bool,
    literals: Literals,
    operators: &Instances,
) -> Option<Expr> {
    if !crate::operator_refs::has_reference(rhs) {
        return None;
    }
    let unnamed = Unnamed {
        axes,
        set_size,
        scalar,
        operators,
        read: RefCell::default(),
    };
    fn place(e: &Expr, unnamed: &Unnamed<'_>, literals: Literals) -> Option<Expr> {
        let Expr::Operator(node) = e else { return None };
        if reference(e).is_some() {
            let extents = unnamed.extents(e, &BTreeMap::new())?;
            let axes = unnamed.axes;
            let full = extents.len() == axes.len() && !extents.contains(&Some(1));
            let through_index = matches!(literals, Literals::ThroughIndex)
                && has_array_literal(e, unnamed.operators);
            let placed =
                !extents.is_empty() && extents.len() <= axes.len() && (!full || through_index);
            return placed.then(|| repeated(e, &extents, axes));
        }
        if !crate::op_registry::is_elementwise_node(node) {
            return None;
        }
        let mut args: Option<Vec<Expr>> = None;
        for (k, arg) in node.args.iter().enumerate() {
            if let Some(placed) = place(arg, unnamed, literals) {
                args.get_or_insert_with(|| node.args.clone())[k] = placed;
            }
        }
        let mut out = ExpressionNode::clone(node);
        out.args = args?;
        Some(Expr::operator(out))
    }
    place(rhs, &unnamed, literals)
}

/// Whether an array literal is on the value path of `e`, in place or in a
/// definition it references. Each definition is read once.
pub(crate) fn has_array_literal(e: &Expr, operators: &Instances) -> bool {
    fn find(e: &Expr, operators: &Instances, seen: &mut HashMap<usize, Arc<CallInstance>>) -> bool {
        let Expr::Operator(node) = e else {
            return false;
        };
        if let Some(of) = reference(e) {
            let Ok(instance) = operators.instance(&of) else {
                return false;
            };
            let first = seen
                .insert(Arc::as_ptr(&instance) as usize, Arc::clone(&instance))
                .is_none();
            return first && find(&instance.body, operators, seen);
        }
        if node.op == "const" {
            return assembled_extents(node).is_some();
        }
        crate::op_registry::is_elementwise_node(node)
            && node.args.iter().any(|a| find(a, operators, seen))
    }
    find(e, operators, &mut HashMap::new())
}

/// The extents of an array without named axes, as [`interval_extents`] gives
/// them; none for a scalar.
type Extents = Vec<Option<i64>>;

/// The extents of what a definition computes.
struct Unnamed<'a> {
    axes: &'a [String],
    set_size: &'a dyn Fn(&str) -> Option<i64>,
    scalar: &'a dyn Fn(&str) -> bool,
    operators: &'a Instances,
    /// The bodies already read, by instance and the extents of its parameters
    /// (see [`Read`]).
    read: RefCell<HashMap<(usize, Params), InstanceExtents>>,
}

type Params = BTreeMap<String, Option<Extents>>;

/// The instance is held so that its address, the key, is not reused.
type InstanceExtents = (Arc<CallInstance>, Option<Extents>);

impl Unnamed<'_> {
    /// The extents of `e`, `None` for an array with named axes and for one
    /// whose extents are not known here.
    fn extents(&self, e: &Expr, params: &Params) -> Option<Extents> {
        let node = match e {
            Expr::Operator(node) => node,
            Expr::Variable(name) => {
                return match params.get(name) {
                    Some(bound) => bound.clone(),
                    None => (self.scalar)(name).then(Vec::new),
                };
            }
            _ => return Some(Vec::new()),
        };
        if let Some(of) = reference(e) {
            let instance = self.operators.instance(&of).ok()?;
            let bind = |(p, value): (&String, &Expr)| (p.clone(), self.extents(value, params));
            let inner: Params = of.bindings.iter().map(bind).collect();
            let key = (Arc::as_ptr(&instance) as usize, inner);
            if let Some((_, known)) = self.read.borrow().get(&key) {
                return known.clone();
            }
            let extents = self.extents(&instance.body, &key.1);
            self.read
                .borrow_mut()
                .insert(key, (instance, extents.clone()));
            return extents;
        }
        if crate::faq::is_faq_op(&node.op) {
            return match &node.output_idx {
                Some(outputs) if !outputs.is_empty() => {
                    interval_extents(node, self.axes, self.set_size)
                }
                _ => Some(Vec::new()),
            };
        }
        if let Some(extents) = assembled_extents(node) {
            return Some(extents.into_iter().map(Some).collect());
        }
        if matches!(node.op.as_str(), "index" | "const") {
            return Some(Vec::new());
        }
        if !crate::op_registry::is_elementwise_node(node) {
            return None;
        }
        let args: Vec<Extents> = (node.args.iter())
            .map(|arg| self.extents(arg, params))
            .collect::<Option<_>>()?;
        // The arms of a conditional have one shape: see [`arms_of_one_shape`].
        Some(common_extents(args))
    }
}

/// The extents operands aligned by position have together: a missing trailing
/// axis and an axis of extent 1 repeat (esm-spec §4.3.4 rule 2).
fn common_extents(operands: impl IntoIterator<Item = Extents>) -> Extents {
    let mut out = Extents::new();
    for extents in operands {
        for (d, n) in extents.into_iter().enumerate() {
            match out.get(d) {
                None => out.push(n),
                Some(Some(1)) => out[d] = n,
                Some(_) => {}
            }
        }
    }
    out
}

/// `body`, what a definition or an initial condition computes, with the arms of each `ifelse` on its
/// value path given one shape, `None` when they have one already. A conditional
/// over a scalar condition is evaluated as the arm it chooses, whose shape would
/// otherwise depend on the condition; its operands align by position like any
/// other operator's (esm-spec §4.3.4 rule 2). An arm that is short of the common
/// extents is multiplied by ones over them, which changes no value. A parameter
/// counts as a scalar here: one bound to an array over index sets keeps its own
/// extents under that product.
pub(crate) fn arms_of_one_shape(body: &Expr, operators: &Instances) -> Option<Expr> {
    fn even(e: &Expr, unnamed: &Unnamed<'_>) -> Option<Expr> {
        let Expr::Operator(node) = e else { return None };
        if reference(e).is_some() || !crate::op_registry::is_elementwise_node(node) {
            return None;
        }
        let mut args: Option<Vec<Expr>> = None;
        for (k, arg) in node.args.iter().enumerate() {
            if let Some(arm) = even(arg, unnamed) {
                args.get_or_insert_with(|| node.args.clone())[k] = arm;
            }
        }
        if node.op == "ifelse" && node.args.len() == 3 {
            let of = |arm: &Expr| unnamed.extents(arm, &BTreeMap::new());
            if let (Some(a), Some(b)) = (of(&node.args[1]), of(&node.args[2]))
                && a != b
                && let common = common_extents([a.clone(), b.clone()])
                && let Some(known) = common.iter().copied().collect::<Option<Vec<i64>>>()
            {
                let args = args.get_or_insert_with(|| node.args.clone());
                for (k, extents) in [(1, a), (2, b)] {
                    if extents != common {
                        args[k] = Expr::operator(ExpressionNode {
                            op: "*".into(),
                            args: vec![args[k].clone(), ones(&known)],
                            ..Default::default()
                        });
                    }
                }
            }
        }
        let mut out = ExpressionNode::clone(node);
        out.args = args?;
        Some(Expr::operator(out))
    }
    let unnamed = Unnamed {
        axes: &[],
        set_size: &|_| None,
        scalar: &|_| true,
        operators,
        read: RefCell::default(),
    };
    even(body, &unnamed)
}

/// An array of ones of the extents `extents`.
fn ones(extents: &[i64]) -> Expr {
    let syms: Vec<String> = (1..=extents.len()).map(|d| format!("_{d}")).collect();
    let ranges = (syms.iter().cloned())
        .zip(extents.iter().map(|n| RangeSpec::Interval([1, *n])))
        .collect();
    Expr::operator(ExpressionNode {
        op: "faq".into(),
        ranges: Some(ranges),
        output_idx: Some(syms),
        expr: Some(Box::new(Expr::Integer(1))),
        ..Default::default()
    })
}

/// The extents of an aggregation placed by position because an output index
/// ranges over an inline interval (esm-spec §4.3.4), `None` for any other. An
/// axis over the index set of `axes` at its position has the extent `None`:
/// that of the target, known or not.
fn interval_extents(
    node: &ExpressionNode,
    axes: &[String],
    set_size: &dyn Fn(&str) -> Option<i64>,
) -> Option<Vec<Option<i64>>> {
    let outputs = node.output_idx.as_ref()?;
    let ranges = node.ranges.as_ref()?;
    let inline = |s: &String| ranges.get(s).is_some_and(|r| r.count().is_some());
    if !outputs.iter().any(inline) {
        return None;
    }
    let extent = |(d, s): (usize, &String)| match ranges.get(s) {
        None if s == "1" => Some(Some(1)),
        Some(RangeSpec::IndexSetRef { from, of: None }) if axes.get(d) == Some(from) => Some(None),
        Some(RangeSpec::IndexSetRef { from, of: None }) => set_size(from).map(Some),
        range => range?.count().map(Some),
    };
    outputs.iter().enumerate().map(extent).collect()
}

fn aggregation_in_frame(
    node: &ExpressionNode,
    axes: &[String],
) -> Result<Option<ExpressionNode>, ForeignSet> {
    let Some(syms) = node.output_idx.as_ref().filter(|o| !o.is_empty()) else {
        return Ok(None);
    };
    let placed: Vec<Option<&String>> = if syms.len() == axes.len() && syms.iter().any(|s| s == "1")
    {
        syms.iter().map(|s| (s != "1").then_some(s)).collect()
    } else {
        let Some(sets) = crate::structural::producer_index_sets(node) else {
            return Ok(None);
        };
        if sets.as_slice() == axes || !distinct(&sets) || !distinct(axes) {
            return Ok(None);
        }
        if let Some(set) = sets.iter().find(|s| !axes.contains(s)) {
            let set = set.clone();
            return Err(ForeignSet { sets, set });
        }
        axes.iter()
            .map(|axis| sets.iter().position(|s| s == axis).map(|d| &syms[d]))
            .collect()
    };
    let mut used: HashSet<String> = HashSet::new();
    names_bound_or_read(node, &mut used);
    let mut out = node.clone();
    let mut ranges = node.ranges.clone().unwrap_or_default();
    let mut output_idx = Vec::with_capacity(axes.len());
    for (axis, own) in axes.iter().zip(placed) {
        if let Some(own) = own {
            output_idx.push(own.clone());
            continue;
        }
        let mut sym = format!("_{axis}");
        while used.contains(&sym) {
            sym.insert(0, '_');
        }
        used.insert(sym.clone());
        ranges.insert(
            sym.clone(),
            RangeSpec::IndexSetRef {
                from: axis.clone(),
                of: None,
            },
        );
        output_idx.push(sym);
    }
    out.output_idx = Some(output_idx);
    out.ranges = Some(ranges);
    Ok(Some(out))
}

/// Every variable name `node` reads and every symbol a node in it binds
/// (`output_idx`, `ranges` keys).
pub(crate) fn names_bound_or_read(node: &ExpressionNode, out: &mut HashSet<String>) {
    out.extend(node.output_idx.iter().flatten().cloned());
    out.extend(node.ranges.iter().flat_map(|r| r.keys().cloned()));
    node.for_each_child(&mut |c| match c {
        Expr::Variable(name) => {
            out.insert(name.clone());
        }
        Expr::Operator(child) => names_bound_or_read(child, out),
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operator_refs::OperatorRegistry;
    use serde_json::{Value, json};

    const DEPTH: usize = 64;

    #[test]
    fn forwarding_outputs_keep_one_binding_per_definition() {
        let mut entries = serde_json::Map::new();
        for k in 1..=DEPTH {
            let faq = json!({"op":"faq","args":[],"output_idx":["x"],
                "ranges":{"q":[1,3],format!("j{k}"):[1,2]},"expr":2});
            let body = if k == DEPTH {
                faq
            } else {
                json!({"op":"+","args":[faq,apply(k+1,&json!("x"),&json!("y"))]})
            };
            entries.insert(format!("s{k}"), json!({"params":["x","y"],"body":body}));
        }
        let registry = OperatorRegistry::from_json(entries.iter());
        let mut check = OutputIndexCheck::new(&registry);
        let call = |x| serde_json::from_value(apply(1, &x, &json!("y"))).unwrap();
        assert!(check.fault(&call(json!("q")), &[]).is_none());
        assert_eq!(check.checked.len(), DEPTH);
        assert!(check.fault(&call(json!(1)), &[]).is_none());
        assert!(check.fault(&call(json!("z")), &[]).is_some());
    }

    /// Each definition calls the next twice and changes another parameter, none of
    /// which names an output index: `2^DEPTH` ways to bind the last one.
    #[test]
    fn a_parameter_that_names_no_output_index_adds_no_check() {
        let params: Vec<_> = (0..DEPTH).map(|i| format!("a{i}")).collect();
        let call = |k: usize, name: &str| {
            let bound =
                |(i, p): (usize, &String)| (p.clone(), json!(if i + 1 == k { name } else { p }));
            let bindings: serde_json::Map<_, _> = params.iter().enumerate().map(bound).collect();
            json!({"op": "apply_operator", "args": [], "name": format!("s{k}"), "bindings": bindings})
        };
        let mut entries = serde_json::Map::new();
        for k in 0..DEPTH {
            let body = if k + 1 == DEPTH {
                json!("a0")
            } else {
                json!({"op": "+", "args": [call(k + 1, "u"), call(k + 1, "v")]})
            };
            entries.insert(format!("s{k}"), json!({"params": params, "body": body}));
        }
        let registry = OperatorRegistry::from_json(entries.iter());
        let mut check = OutputIndexCheck::new(&registry);
        let root = serde_json::from_value(call(0, "u")).unwrap();
        assert!(check.fault(&root, &[]).is_none());
        assert_eq!(check.checked.len(), DEPTH);
    }

    #[test]
    fn nested_literal_output_is_not_a_caller_parameter() {
        let file = crate::load_string(include_str!(
            "../../../tests/valid/faq/nested_literal_output.esm"
        ))
        .unwrap();
        crate::flatten::flatten(&file).unwrap();
    }

    fn literal(n: usize) -> Value {
        json!({"op": "const", "args": [], "value": vec![1.0; n]})
    }

    fn apply(k: usize, x: &Value, y: &Value) -> Value {
        json!({"op": "apply_operator", "args": [], "name": format!("s{k}"), "bindings": {"x": x, "y": y}})
    }

    /// Whether a variable over three elements defined as `s1(x, y)` is
    /// refused, and how many bodies are read. `s_k(x, y)` is the sum of
    /// `s_{k+1}` applied to `uses(k)`, twice, and the last body is `leaf`.
    fn chain(
        (x, y): (Value, Value),
        uses: impl Fn(usize) -> [(Value, Value); 2],
        leaf: Value,
    ) -> (bool, usize) {
        let mut entries = serde_json::Map::new();
        for k in 1..=DEPTH {
            let [a, b] = uses(k);
            let sum =
                json!({"op": "+", "args": [apply(k + 1, &a.0, &a.1), apply(k + 1, &b.0, &b.1)]});
            let body = if k == DEPTH { leaf.clone() } else { sum };
            entries.insert(format!("s{k}"), json!({"params": ["x", "y"], "body": body}));
        }
        let operators = Instances::new(OperatorRegistry::from_json(entries.iter()));
        let shape = ["i".to_string()];
        let search = Search {
            shape: &shape,
            declared: &[Some(3)],
            target: Target::Whole,
            set_size: &|s| (s == "i").then_some(3),
            operators: &operators,
            read: Read::default(),
        };
        let rhs: Expr = serde_json::from_value(apply(1, &x, &y)).expect("an expression");
        let refused = search.find(&rhs, false, &Frame::new()).is_some();
        let read = search.read.borrow().len();
        (refused, read)
    }

    fn sum_of_both() -> Value {
        json!({"op": "+", "args": ["x", "y"]})
    }

    fn swapped(_: usize) -> [(Value, Value); 2] {
        [(json!("x"), json!("y")), (json!("y"), json!("x"))]
    }

    /// The first body is read as the whole right-hand side, the others as
    /// operands, each once.
    #[test]
    fn a_doubling_chain_reads_each_definition_once() {
        let same = |_| [(json!("x"), json!("y")), (json!("x"), json!("y"))];
        let u = || json!("u");
        assert_eq!(chain((u(), u()), same, sum_of_both()), (false, DEPTH));
    }

    /// Two uses with different arguments that all cover: an operand placed by
    /// name, one placed by position and one that repeats contribute the same.
    #[test]
    fn arguments_that_cover_share_one_reading() {
        let named = json!({"op": "faq", "args": [], "output_idx": ["i"],
            "ranges": {"i": {"from": "i"}}, "expr": "i"});
        for y in [named, literal(3), literal(1)] {
            let found = chain((json!("u"), y), swapped, sum_of_both());
            assert_eq!(found, (false, DEPTH));
        }
        let built = |k: usize| {
            let x = |n: usize| json!({"op": "*", "args": ["x", n]});
            [(x(k), json!("y")), (x(k + 1), json!("x"))]
        };
        let found = chain((json!("u"), json!("u")), built, sum_of_both());
        assert_eq!(found, (false, DEPTH));
    }

    /// Two arrays that do not cover and that no value path reads: the uses swap
    /// them, so every body but the first is read in each of the two orders.
    #[test]
    fn swapped_arguments_give_two_readings_of_a_definition() {
        let first = |v: &str| json!({"op": "index", "args": [v, 1]});
        let leaf = json!({"op": "+", "args": [first("x"), first("y")]});
        let found = chain((literal(2), literal(4)), swapped, leaf);
        assert_eq!(found, (false, 2 * DEPTH - 1));
    }

    /// An array of two elements in one of the two uses at one level is found,
    /// in the first and in the second use.
    #[test]
    fn a_mismatch_in_one_use_is_found() {
        for (level, second) in [(1, 0), (1, 1), (40, 0), (40, 1), (63, 1)] {
            let uses = |k: usize| {
                let mut uses = [(json!("x"), json!("y")), (json!("x"), json!("y"))];
                if k == level {
                    uses[second].1 = literal(2);
                }
                uses
            };
            let (refused, read) = chain((json!("u"), json!("u")), uses, sum_of_both());
            assert!(refused, "level {level}, use {second}");
            assert!(read <= 2 * DEPTH, "{read} bodies read");
        }
    }
}
