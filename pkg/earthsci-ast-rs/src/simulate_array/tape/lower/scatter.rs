//! One-pass scatter for a `faq` whose filter pins an output index by
//! equality (esm-spec §4.3.1, EarthSciAST#613).
//!
//! A filter that is a conjunction holding, for an output index `j`, a
//! conjunct `j == e` (or `e == j`) where `e` reads no output index admits,
//! at each point of the contracted box, at most one value of `j`: the value
//! of `e` there. The naive evaluation walks the output box and, in every
//! cell, the whole contracted box, testing the filter at each pair, so a
//! transposed band product `out[j] = Σ_{i : i + 1 = j} a[i]·u[i]` costs
//! `|j| × |i|`. Here the contracted box is walked ONCE, in the order the
//! interpreter's per-cell walk visits it (the odometer over the contracted
//! names, the last one fastest); `e` and every other conjunct the build can
//! evaluate are evaluated at each point, and the point is appended to the run
//! of output cell `e`. A stable bucketing by cell keeps each cell's run in
//! that visit order, so each cell receives exactly the terms the naive walk
//! admits, in the same order: the tuple-list form ([`TupleList`],
//! [`Instr::SegReduce`]) then folds each run left to right from the
//! semiring's identity, bit for bit the interpreter's fold for every ⊕.
//! Output indices no conjunct pins are outer loops over the same points: a
//! point's pinned cell reads no output index, so it is computed once, and
//! each free cell re-tests only the conjuncts that read a free index. Only
//! a ragged bound that reads a free index makes each free cell walk a box of
//! its own.
//!
//! The map from points to cells is computed here, at build time, so `e` must
//! be build-time data: index names, literals, baked parameters, build-time
//! scalars and gathers of build-time arrays, combined by any scalar operator,
//! `ifelse` and operator references ([`IxNode`]), each evaluated with the
//! interpreter's own scalar kernels. A reference is evaluated as the
//! interpreter's call: its definition's body with the parameters standing for
//! the bindings, nothing of it expanded. An `e` that reads a run-time value (a
//! state, a tunable parameter, the time) is declined, and the contraction
//! keeps its dense lowering. A
//! remaining conjunct the build cannot evaluate stays in the filter the tuple
//! list lowers as a run-time mask, which skips a term exactly as the
//! interpreter's `continue` does.
//!
//! A `faq` with a join walks its gates' candidate tuples instead of the
//! contracted box (CONFORMANCE_SPEC §5.5.6 / §5.5.8): the scatter of a
//! transposed regrid product `out[r] = Σ_{c, s : s == r} g(c, s)·λ[c]`
//! under an `overlap` join over `(s, c)` visits the join's candidate pairs
//! once, not once per output cell. The candidates are the interpreter's gated
//! walk, in its order, so each cell's run is again the terms the per-cell
//! walk admits, in the same order. That needs a walk that is the same in
//! every cell: no gate symbol may be an output index and the contracted
//! bounds must be static, else the join's own tuple-list form
//! ([`super::tuples`]) serves.

use super::tuples::{
    BuiltGate, DimBound, Parent, TupleList, TupleSpec, cell_free_gate_plan, parent_first_order,
    walk_nest,
};
use super::*;
use crate::op_registry::{CoreOp, OtherOp};
use crate::operator_refs::{APPLY_OP, CallInstance};
use crate::precision::{self, Precision};
use crate::simulate_array::eval::{apply_binary, apply_unary, fold_scalar};
use crate::simulate_array::gate_walk::TupleSink;
use std::cell::{OnceCell, RefCell};

/// The most points one scatter's build-time walk visits: a bound on build
/// time only (the dense lowering's own box limit is
/// [`MAX_PROMOTED_ELEMS`] terms).
const MAX_SCATTER_VISITS: u64 = 1 << 34;

/// A build-time integer-index expression over one point's loop symbols.
enum IxNode {
    Lit(f64),
    /// A loop symbol: its position in the point's value vector.
    Sym(usize),
    Neg(Box<IxNode>),
    /// A unary operator: `eval_unary`'s kernel.
    Un(&'static str, Box<IxNode>),
    /// An n-ary operator, folded as `eval_arith` folds it.
    Fold(&'static str, Vec<IxNode>),
    /// A two-operand comparison or `atan2`, `eval_binary`'s kernel.
    Bin(&'static str, Box<IxNode>, Box<IxNode>),
    /// `ifelse`: only the operand the condition takes is evaluated.
    If(Box<[IxNode; 3]>),
    /// The operand evaluated at the element type a precision marker names.
    At(Precision, Box<IxNode>),
    /// A call or argument, evaluated once on first use at each point.
    Slot(usize),
    /// `index(a, subs…)` of an array the build knows, row-major.
    Index {
        vals: Arc<Vec<f64>>,
        shape: DimU,
        subs: Vec<IxNode>,
    },
}

/// Why an [`IxNode`] produced no value at a point: a gather the build cannot
/// place (a subscript outside its array). The interpreter would read a
/// ghost or fault there; the scatter declines instead of guessing which.
#[derive(Clone, Copy)]
struct NotStatic;

/// Slots are compiled in the scope where their names are bound. Every
/// slot is reachable from the root, so dependency checks visit each once.
struct IxProgram {
    root: IxNode,
    slots: Vec<IxNode>,
}

impl IxProgram {
    fn reads(&self, reads: &impl Fn(usize) -> bool) -> bool {
        self.root.reads(reads) || self.slots.iter().any(|n| n.reads(reads))
    }

    fn eval(&self, pt: &[f64]) -> Result<f64, NotStatic> {
        let mut values = SmallVec::<[OnceCell<Result<f64, NotStatic>>; 8]>::new();
        values.resize_with(self.slots.len(), OnceCell::new);
        self.root.eval_in(
            pt,
            &IxValues {
                slots: &self.slots,
                values: &values,
            },
        )
    }
}

struct IxValues<'a> {
    slots: &'a [IxNode],
    values: &'a [OnceCell<Result<f64, NotStatic>>],
}

// Identical syntax can bind different names in different callers.
type IxCalls = RefCell<Vec<(Precision, Expr, usize)>>;

struct IxBuild<'a> {
    syms: &'a [String],
    slots: Vec<IxNode>,
    calls: IxCalls,
}

/// The call whose instance body is being compiled ([`TapeBuilder::ix_call`]).
struct IxFrame<'a> {
    node: &'a ExpressionNode,
    instance: &'a CallInstance,
    /// The call around it, whose names its bindings read.
    caller: Option<&'a IxFrame<'a>>,
    precision: Precision,
    /// The bindings the body reads, each compiled once, by parameter.
    args: RefCell<Vec<(String, usize)>>,
    calls: IxCalls,
}

impl<'a> IxFrame<'a> {
    /// What the call binds to `name` when it is a parameter (which shadows a
    /// loop symbol, esm-spec §9.6.3 constraint 5).
    fn binding(&self, name: &str) -> Option<&'a Expr> {
        if !self.instance.is_param(name) {
            return None;
        }
        self.node.bindings.as_ref()?.get(name)
    }
}

impl IxNode {
    /// Whether the expression reads a loop symbol `reads(k)` holds for.
    fn reads(&self, reads: &impl Fn(usize) -> bool) -> bool {
        match self {
            IxNode::Lit(_) => false,
            IxNode::Sym(k) => reads(*k),
            IxNode::Neg(a) | IxNode::Un(_, a) | IxNode::At(_, a) => a.reads(reads),
            IxNode::Fold(_, args) => args.iter().any(|a| a.reads(reads)),
            IxNode::Bin(_, a, b) => a.reads(reads) || b.reads(reads),
            IxNode::If(args) => args.iter().any(|a| a.reads(reads)),
            IxNode::Slot(_) => false,
            IxNode::Index { subs, .. } => subs.iter().any(|a| a.reads(reads)),
        }
    }

    fn eval_in(&self, pt: &[f64], call: &IxValues<'_>) -> Result<f64, NotStatic> {
        Ok(match self {
            IxNode::Lit(x) => *x,
            IxNode::Sym(k) => pt[*k],
            IxNode::Slot(k) => {
                (*call.values[*k].get_or_init(|| {
                    #[cfg(test)]
                    super::super::scatter_tests::EVALS.with(|n| n.set(n.get() + 1));
                    call.slots[*k].eval_in(pt, call)
                }))?
            }
            IxNode::Neg(a) => -a.eval_in(pt, call)?,
            IxNode::Un(op, a) => apply_unary(op, a.eval_in(pt, call)?),
            IxNode::Fold(op, args) => {
                let mut vs: SmallVec<[f64; 4]> = SmallVec::with_capacity(args.len());
                for a in args {
                    vs.push(a.eval_in(pt, call)?);
                }
                fold_scalar(op, &vs)
            }
            IxNode::Bin(op, a, b) => apply_binary(op, a.eval_in(pt, call)?, b.eval_in(pt, call)?),
            IxNode::If(args) => {
                let [c, a, b] = &**args;
                let taken = if c.eval_in(pt, call)? != 0.0 { a } else { b };
                taken.eval_in(pt, call)?
            }
            IxNode::At(p, a) => {
                let _guard = precision::enter(*p);
                a.eval_in(pt, call)?
            }
            IxNode::Index { vals, shape, subs } => {
                let mut flat = 0usize;
                for (d, s) in subs.iter().enumerate() {
                    // `eval_index_args`: the subscript rounded.
                    let raw = s.eval_in(pt, call)?.round();
                    if !(raw >= 1.0 && raw <= shape[d] as f64) {
                        return Err(NotStatic);
                    }
                    flat = flat * shape[d] + (raw as usize - 1);
                }
                // A read of a bound array rounds on entry, as a literal does.
                crate::precision::active().round(vals[flat])
            }
        })
    }
}

/// The conjuncts of a filter, left to right, nested `and`s flattened (as
/// Julia's `_scatter_conjuncts!` flattens them), and whether the filter is
/// an `and` at all. Flattening keeps the filter's value: an inner `and` is
/// a strict flag that is nonzero exactly when each of its operands is
/// nonzero at the working precision, the test the outer `and` applies to
/// every operand.
fn conjuncts(filter: &Expr) -> (Vec<&Expr>, bool) {
    fn push<'e>(e: &'e Expr, out: &mut Vec<&'e Expr>) {
        match e {
            Expr::Operator(n) if is_and(n) => n.args.iter().for_each(|a| push(a, out)),
            _ => out.push(e),
        }
    }
    let mut out = Vec::new();
    push(filter, &mut out);
    let top_and = matches!(filter, Expr::Operator(n) if is_and(n));
    (out, top_and)
}

fn is_and(n: &ExpressionNode) -> bool {
    n.op == "and" && is_plain(n) && !n.args.is_empty()
}

/// An operator node with no sidecar body, filter or ranges: a plain call.
fn is_plain(n: &ExpressionNode) -> bool {
    n.expr.is_none()
        && n.filter.is_none()
        && n.ranges.is_none()
        && n.join.is_none()
        && n.key.is_none()
        && n.values.is_none()
}

/// Whether `e` mentions any of `names` as a variable (sidecars included).
fn reads_any(e: &Expr, names: &[String]) -> bool {
    let mut seen: HashSet<String> = HashSet::new();
    standalone::collect_variable_names(e, &mut seen);
    names.iter().any(|n| seen.contains(n))
}

/// The output index a conjunct pins, and the expression it pins it to:
/// `j == e` or `e == j` with `j` an output index and `e` reading none.
fn pin_of<'e>(c: &'e Expr, idx_names: &[String]) -> Option<(usize, &'e Expr)> {
    let Expr::Operator(n) = c else {
        return None;
    };
    if n.op != "==" || n.args.len() != 2 || !is_plain(n) {
        return None;
    }
    for (a, b) in [(&n.args[0], &n.args[1]), (&n.args[1], &n.args[0])] {
        if let Expr::Variable(v) = a
            && let Some(d) = idx_names.iter().position(|s| s == v)
            && !reads_any(b, idx_names)
        {
            return Some((d, b));
        }
    }
    None
}

/// Places one point of the contracted box: the pins and the build-time
/// conjuncts, evaluated as the interpreter's filter evaluates them.
struct Place<'a> {
    pins: &'a [Option<IxProgram>],
    lo: &'a DimI,
    shape: &'a DimU,
    strides: &'a [usize],
    top_and: bool,
    prec: crate::precision::Precision,
}

impl Place<'_> {
    /// The pinned part of the point's cell (each pinned value written into
    /// `pt`), or `None` when a pinned value is not a cell of the box or a
    /// conjunct of `rest` is false.
    fn cell(&self, pt: &mut [f64], rest: &[&IxProgram]) -> Result<Option<usize>, NotStatic> {
        let mut cell = 0usize;
        for (d, pin) in self.pins.iter().enumerate() {
            let Some(node) = pin else {
                continue;
            };
            let v = node.eval(pt)?;
            let off = v - self.lo[d] as f64;
            if !(v.fract() == 0.0 && off >= 0.0 && off < self.shape[d] as f64) {
                return Ok(None);
            }
            pt[d] = v;
            cell += off as usize * self.strides[d];
        }
        Ok(self.holds(pt, rest)?.then_some(cell))
    }

    /// Whether every conjunct of `rest` holds at `pt`. Each is evaluated,
    /// as the interpreter's `and` evaluates every operand, so a gather the
    /// build cannot place declines the scatter whatever the others say.
    fn holds(&self, pt: &[f64], rest: &[&IxProgram]) -> Result<bool, NotStatic> {
        let mut all = true;
        for n in rest {
            let v = n.eval(pt)?;
            // `fold_scalar`'s `and`: nonzero at the working precision; a
            // bare conjunct, the filter's own `== 0.0` test.
            all &= if self.top_and {
                self.prec.round(v) != 0.0
            } else {
                v != 0.0
            };
        }
        Ok(all)
    }

    /// Write the pinned values of `cell` (a cell whose free part is zero)
    /// back into `pt`.
    fn restore_pinned(&self, pt: &mut [f64], cell: usize) {
        for (d, pin) in self.pins.iter().enumerate() {
            if pin.is_some() {
                let k = (cell / self.strides[d]) % self.shape[d];
                pt[d] = (self.lo[d] + k as i64) as f64;
            }
        }
    }
}

impl TapeBuilder<'_> {
    /// Compile `e` as a build-time expression over the loop symbols `syms`;
    /// `None` when it reads anything the build does not know. Every leaf
    /// but a loop symbol is rounded to the working precision, as the
    /// interpreter rounds literals and bindings on entry (`precision`
    /// module docs); the operators' kernels already round per operation.
    fn ix_compile(&self, e: &Expr, syms: &[String]) -> Option<IxProgram> {
        #[cfg(test)]
        super::super::scatter_tests::COMPILES.with(|n| n.set(n.get() + 1));
        let mut build = IxBuild {
            syms,
            slots: Vec::new(),
            calls: RefCell::default(),
        };
        let root = self.ix_compile_in(e, &mut build, None)?;
        Some(IxProgram {
            root,
            slots: build.slots,
        })
    }

    /// [`Self::ix_compile`] of an expression in the body of `call`.
    fn ix_compile_in(
        &self,
        e: &Expr,
        build: &mut IxBuild<'_>,
        call: Option<&IxFrame<'_>>,
    ) -> Option<IxNode> {
        let lit = |x: f64| IxNode::Lit(precision::round(x));
        Some(match e {
            Expr::Integer(n) => lit(*n as f64),
            Expr::Number(x) => lit(*x),
            Expr::Variable(v) => {
                if let Some(f) = call
                    && let Some(b) = f.binding(v)
                {
                    return self.ix_argument(f, v, b, build);
                }
                if let Some(k) = build.syms.iter().position(|s| s == v) {
                    IxNode::Sym(k)
                } else if let Some(&x) = self.baked_params.get(v.as_str()) {
                    lit(x)
                } else {
                    match self.known_named(v)? {
                        (shape, vals) if shape.is_empty() && vals.len() == 1 => lit(vals[0]),
                        _ => return None,
                    }
                }
            }
            Expr::Operator(n) if n.op == APPLY_OP => return self.ix_call(n, build, call),
            Expr::Operator(n) if is_plain(n) => {
                return self.ix_operator(n.core_op()?, n, build, call);
            }
            _ => return None,
        })
    }

    /// The parameter `p` that the body of `f` reads, bound to `b`: one of the
    /// call's arguments, compiled in the caller's scope at its first read.
    /// The interpreter evaluates it at the element type the body reads it at,
    /// so a read at another one than the call's is declined.
    fn ix_argument(
        &self,
        f: &IxFrame<'_>,
        p: &str,
        b: &Expr,
        build: &mut IxBuild<'_>,
    ) -> Option<IxNode> {
        if precision::active() != f.precision {
            return None;
        }
        if let Some((_, k)) = f.args.borrow().iter().find(|(q, _)| q == p) {
            return Some(IxNode::Slot(*k));
        }
        let node = self.ix_compile_in(b, build, f.caller)?;
        let k = build.slots.len();
        build.slots.push(node);
        f.args.borrow_mut().push((p.to_string(), k));
        Some(IxNode::Slot(k))
    }

    /// An operator reference, as the interpreter's call evaluates it
    /// (`eval_call`): the body of the instance it names, each parameter
    /// standing for its binding.
    fn ix_call(
        &self,
        n: &Arc<ExpressionNode>,
        build: &mut IxBuild<'_>,
        caller: Option<&IxFrame<'_>>,
    ) -> Option<IxNode> {
        let precision = precision::active();
        let expr = Expr::Operator(n.clone());
        let calls = caller.map_or(&build.calls, |f| &f.calls);
        if let Some((_, _, k)) = calls
            .borrow()
            .iter()
            .find(|(p, e, _)| *p == precision && crate::intern::exact_expr_eq(e, &expr))
        {
            return Some(IxNode::Slot(*k));
        }
        #[cfg(test)]
        super::super::scatter_tests::CALLS.with(|n| n.set(n.get() + 1));
        let instance = self.ops?.instance_of_node(n).ok()?;
        let frame = IxFrame {
            node: n,
            instance: &instance,
            caller,
            precision,
            args: RefCell::default(),
            calls: RefCell::default(),
        };
        let body = self.ix_compile_in(&instance.body, build, Some(&frame))?;
        let k = build.slots.len();
        build.slots.push(body);
        let calls = caller.map_or(&build.calls, |f| &f.calls);
        calls.borrow_mut().push((precision, expr, k));
        Some(IxNode::Slot(k))
    }

    /// The scalar operator `core` over the operands of `n`, at the arities
    /// the registry allows; `None` for an operator with no scalar value.
    fn ix_operator(
        &self,
        core: CoreOp,
        n: &ExpressionNode,
        build: &mut IxBuild<'_>,
        call: Option<&IxFrame<'_>>,
    ) -> Option<IxNode> {
        use OtherOp as O;
        match core {
            CoreOp::Other(O::Index) => return self.ix_compile_index(n, build, call),
            CoreOp::Other(O::Const) => {
                let v = n.value.as_ref().filter(|v| v.is_number())?;
                return Some(IxNode::Lit(precision::round(v.as_f64()?)));
            }
            CoreOp::Other(O::True) => return Some(IxNode::Lit(1.0)),
            CoreOp::Other(O::False) => return Some(IxNode::Lit(0.0)),
            CoreOp::Other(O::Precision) => {
                let [a] = &n.args[..] else {
                    return None;
                };
                let p = crate::precision_infer::marker_precision(n)?;
                let _guard = precision::enter(p);
                let a = self.ix_compile_in(a, build, call)?;
                return Some(IxNode::At(p, Box::new(a)));
            }
            _ => {}
        }
        let mut args = n
            .args
            .iter()
            .map(|a| self.ix_compile_in(a, build, call))
            .collect::<Option<Vec<_>>>()?;
        let op = core.name();
        Some(match core {
            CoreOp::Unary(_) | CoreOp::Other(O::Not) if args.len() == 1 => {
                IxNode::Un(op, Box::new(args.pop()?))
            }
            CoreOp::Other(O::Sub | O::Neg) if args.len() == 1 => IxNode::Neg(Box::new(args.pop()?)),
            CoreOp::Compare(_) | CoreOp::Other(O::Atan2) => {
                let [a, b]: [IxNode; 2] = args.try_into().ok()?;
                IxNode::Bin(op, Box::new(a), Box::new(b))
            }
            CoreOp::Other(O::Ifelse) => IxNode::If(Box::new(args.try_into().ok()?)),
            CoreOp::Other(O::Div | O::Pow) if args.len() == 2 => IxNode::Fold(op, args),
            CoreOp::Other(O::PowWord) if args.len() == 2 => IxNode::Fold("^", args),
            CoreOp::Other(O::Min | O::Max) if args.len() >= 2 => IxNode::Fold(op, args),
            // A `-` of two or more operands is a left fold, as `+`.
            CoreOp::Other(O::Add | O::Sub | O::Mul | O::And | O::Or) if !args.is_empty() => {
                IxNode::Fold(op, args)
            }
            _ => return None,
        })
    }

    fn ix_compile_index(
        &self,
        n: &ExpressionNode,
        build: &mut IxBuild<'_>,
        call: Option<&IxFrame<'_>>,
    ) -> Option<IxNode> {
        let (base, subs) = n.args.split_first()?;
        let (shape, vals) = self.ix_array(base, build.syms, call)?;
        if shape.is_empty() || shape.len() != subs.len() || shape.contains(&0) {
            return None;
        }
        let subs = subs
            .iter()
            .map(|s| self.ix_compile_in(s, build, call))
            .collect::<Option<Vec<_>>>()?;
        Some(IxNode::Index { vals, shape, subs })
    }

    /// The array the build knows that `e`, in the body of `call`, denotes: a
    /// name, or an array written in place or as the body of a definition.
    fn ix_array(
        &self,
        e: &Expr,
        syms: &[String],
        call: Option<&IxFrame<'_>>,
    ) -> Option<(DimU, Arc<Vec<f64>>)> {
        match e {
            Expr::Variable(v) => match call.and_then(|f| Some((f, f.binding(v)?))) {
                Some((f, b)) => self.ix_array(b, syms, f.caller),
                None if syms.contains(v) => None,
                None => self.known_named(v),
            },
            Expr::Operator(n) => {
                let lit = self.const_operand(n)?;
                let a = lit.value.as_ref()?.array()?;
                let shape = a.shape().iter().copied().collect();
                Some((shape, Arc::new(a.iter().copied().collect())))
            }
            _ => None,
        }
    }

    /// The one-pass equality scatter (module docs), or `None` when the
    /// contraction is not one it serves (no conjunct pins an output index, a
    /// pinned value is not build-time data, a ragged bound reads a pinned
    /// index), a point's value cannot be placed, or its list would pass
    /// [`MAX_PROMOTED_ELEMS`] tuples. The list is charged to
    /// [`TapeBuilder::tuples_held`], so every later tuple list in the
    /// program sees what is left of [`super::tuples::tuple_list_budget`], but
    /// the scatter itself is not held to that budget: its list holds only
    /// the admitted terms, and the dense lowering it would otherwise take
    /// costs at least as much. Nothing is emitted before the tuple list is
    /// lowered, so a `None` needs no rollback; an `Err` comes from that
    /// lowering, after the charge, and the caller's rollback undoes both.
    pub(super) fn lower_equality_scatter(
        &mut self,
        c: &Contraction,
        lo: &DimI,
        shape: &DimU,
        gates: &[BuiltGate],
    ) -> LResult<Option<LV>> {
        // A remaining conjunct that reads outside an array at some point has
        // no build-time value there: the conjuncts then all stay in the
        // run-time mask.
        match self.scatter_by_pins(c, lo, shape, gates, true)? {
            Err(NotStatic) => Ok(self
                .scatter_by_pins(c, lo, shape, gates, false)?
                .unwrap_or(None)),
            Ok(v) => Ok(v),
        }
    }

    /// [`Self::lower_equality_scatter`], the remaining conjuncts decided at
    /// build time where they can be (`fold_rest`) or all kept for the
    /// run-time mask; `Err(NotStatic)` when an expression evaluated here has
    /// no value at a point.
    fn scatter_by_pins(
        &mut self,
        c: &Contraction,
        lo: &DimI,
        shape: &DimU,
        gates: &[BuiltGate],
        fold_rest: bool,
    ) -> LResult<Result<Option<LV>, NotStatic>> {
        let Contraction {
            idx_names,
            body,
            contract_names,
            contract_dims,
            reduce,
            filter,
        } = *c;
        let Some(filter) = filter else {
            return Ok(Ok(None));
        };
        let nr = idx_names.len();
        let nc = contract_names.len();
        if nr == 0 || nc == 0 {
            return Ok(Ok(None));
        }
        let (parts, top_and) = conjuncts(filter);
        // The first conjunct to pin an index pins it; a later one that pins
        // the same index is an ordinary remaining conjunct.
        let mut pins: Vec<Option<&Expr>> = vec![None; nr];
        let mut pinned_by: Vec<bool> = vec![false; parts.len()];
        for (k, c) in parts.iter().enumerate() {
            if let Some((d, e)) = pin_of(c, idx_names)
                && pins[d].is_none()
            {
                pins[d] = Some(e);
                pinned_by[k] = true;
            }
        }
        if pins.iter().all(Option::is_none) {
            return Ok(Ok(None));
        }
        // The contracted ranges. A ragged bound may read a free output index
        // or a contracted one, never a pinned output index: a pinned cell is
        // not known until its point is.
        for d in contract_dims {
            match d {
                ContractDim::Ragged { of, .. } => {
                    for p in of {
                        match idx_names.iter().position(|n| n == p) {
                            Some(k) if pins[k].is_some() => return Ok(Ok(None)),
                            Some(_) => {}
                            None if contract_names.contains(p) => {}
                            None => return Ok(Ok(None)),
                        }
                    }
                }
                ContractDim::Derived { .. } => {
                    return Ok(Ok(None));
                }
                _ => {}
            }
        }
        let Ok(bounds) = self.tuple_dim_bounds(idx_names, contract_names, contract_dims) else {
            return Ok(Ok(None));
        };
        let Ok(combine_op) = self.array_combine_op(reduce, "contracted") else {
            return Ok(Ok(None));
        };
        // A join's gates (CONFORMANCE_SPEC §5.5.6 / §5.5.8) narrow the walk
        // to their candidate tuples, the interpreter's gated walk: possible
        // here only when they bind no output index (the walk is then the same
        // for every cell) and the contracted bounds are static.
        let gate_plan = if gates.is_empty() {
            None
        } else {
            if bounds.iter().any(|b| !matches!(b, DimBound::Static(..))) {
                return Ok(Ok(None));
            }
            match cell_free_gate_plan(gates, idx_names, contract_names) {
                Some(p) => Some(p),
                None => return Ok(Ok(None)),
            }
        };
        if gate_plan.is_none()
            && let Some(v) = self.lower_shift_scatter(c, lo, shape, &bounds, &parts, &pins)?
        {
            return Ok(Ok(Some(v)));
        }
        // A point's values: the output indices, then the contracted names
        // (the tuple list's column order).
        let mut syms: Vec<String> = idx_names.to_vec();
        syms.extend(contract_names.iter().cloned());
        let mut pin_nodes: Vec<Option<IxProgram>> = Vec::with_capacity(nr);
        for p in &pins {
            pin_nodes.push(match p {
                // A pin reads no output index, in a definition's body either.
                Some(e) => match self.ix_compile(e, &syms) {
                    Some(n) if !n.reads(&|k| k < nr) => Some(n),
                    // A run-time pin: no build-time map (module docs).
                    _ => return Ok(Ok(None)),
                },
                None => None,
            });
        }
        // The remaining conjuncts: evaluated here when the build can, else
        // kept for the run-time mask.
        let mut static_rest: Vec<IxProgram> = Vec::new();
        let mut runtime_rest: Vec<Expr> = Vec::new();
        for (k, c) in parts.iter().enumerate() {
            if pinned_by[k] {
                continue;
            }
            if fold_rest && let Some(n) = self.ix_compile(c, &syms) {
                static_rest.push(n);
            } else {
                runtime_rest.push((*c).clone());
            }
        }

        let free: Vec<usize> = (0..nr).filter(|&d| pins[d].is_none()).collect();
        let n_free: usize = free.iter().map(|&d| shape[d]).product();
        let n_out: usize = shape.iter().product();
        if n_out >= u32::MAX as usize {
            return Ok(Ok(None));
        }
        let mut strides = vec![1usize; nr];
        for d in (0..nr.saturating_sub(1)).rev() {
            strides[d] = strides[d + 1] * shape[d + 1];
        }
        let place = Place {
            pins: &pin_nodes,
            lo,
            shape,
            strides: &strides,
            top_and,
            prec: crate::precision::active(),
        };
        // The walk: the free cells row-major, and in each one the contracted
        // names in the interpreter's order — an odometer, the last name
        // fastest, or, when a ragged bound reads a contracted index, the
        // nest that binds each parent before the ranges it bounds
        // (`reduce_contraction`, [`walk_nest`]). Each admitted point is
        // recorded as its cell and contracted values.
        let order: Vec<usize> = if bounds.iter().any(DimBound::reads_contracted) {
            parent_first_order(&bounds)
        } else {
            (0..nc).collect()
        };
        // The pins read no output index, so a point's pinned cell is the same
        // in every free cell; only a bound or a conjunct that reads a free
        // index differs between them. With no such bound the contracted box
        // is walked once and its points placed once, and each free cell
        // re-tests only the conjuncts that read a free index, over the same
        // points in the same order.
        let reads_free = |k: usize| k < nr && pins[k].is_none();
        let (per_cell, shared): (Vec<&IxProgram>, Vec<&IxProgram>) =
            static_rest.iter().partition(|n| n.reads(&reads_free));
        let bound_reads_free = bounds.iter().any(|b| {
            matches!(b, DimBound::Ragged { parents, .. }
                if parents.iter().any(|p| matches!(p, Parent::Output(_))))
        });
        let mut cell_of: Vec<u32> = Vec::new();
        let mut at: Vec<i64> = Vec::new();
        let mut pt: Vec<f64> = vec![0.0; nr + nc];
        let mut cell_ix: Vec<i64> = lo.to_vec();
        let mut cur: Vec<i64> = vec![0; nc];
        let mut fdig: SmallVec<[usize; 4]> = SmallVec::from_elem(0, free.len());
        // The free cells in row-major order: sets `cell_ix` and `pt` at the
        // free indices and returns the cell's offset, then advances.
        let mut next_free = |cell_ix: &mut Vec<i64>, pt: &mut Vec<f64>| -> usize {
            let mut off = 0usize;
            for (k, &d) in free.iter().enumerate() {
                cell_ix[d] = lo[d] + fdig[k] as i64;
                pt[d] = cell_ix[d] as f64;
                off += fdig[k] * strides[d];
            }
            for k in (0..free.len()).rev() {
                fdig[k] += 1;
                if fdig[k] < shape[free[k]] {
                    break;
                }
                fdig[k] = 0;
            }
            off
        };
        let mut declined = false;
        let mut misplaced = false;
        let mut visits: u64 = 0;
        let mut walked_once = false;
        if !bound_reads_free {
            // The shared pass: each admitted point's pinned cell and
            // contracted values, in visit order.
            let mut base: Vec<u32> = Vec::new();
            let mut base_at: Vec<i64> = Vec::new();
            let mut point = |c: &[i64]| -> bool {
                visits += 1;
                if visits > MAX_SCATTER_VISITS {
                    declined = true;
                    return false;
                }
                for k in 0..nc {
                    pt[nr + k] = c[k] as f64;
                }
                match place.cell(&mut pt, &shared) {
                    Err(NotStatic) => {
                        misplaced = true;
                        declined = true;
                        false
                    }
                    Ok(None) => true,
                    // Past this many points the pass holds more than any
                    // list may; only the per-cell walk, whose conjuncts on
                    // a free index may admit fewer, can still serve.
                    Ok(Some(_)) if base.len() >= MAX_PROMOTED_ELEMS => false,
                    Ok(Some(cell)) => {
                        base.push(cell as u32);
                        base_at.extend_from_slice(c);
                        true
                    }
                }
            };
            let done = match &gate_plan {
                None => walk_nest(&bounds, &order, 0, &cell_ix, &mut cur, &mut point),
                // The gated walk: the candidate tuples in the order the
                // interpreter's gated walk visits them, a superset of the
                // admitted ones that the filter still decides.
                Some(plan) => {
                    let ranges: Vec<(i64, i64)> =
                        bounds.iter().map(|b| b.at(&cell_ix, &cur)).collect();
                    let mut bufs = plan.bufs();
                    !plan.restrict_cell(&ranges, |_, _| None, &mut bufs)
                        || plan.walk_cell(&ranges, false, &mut bufs, &mut LeafSink(&mut point))
                }
            };
            if declined {
                return Ok(if misplaced { Err(NotStatic) } else { Ok(None) });
            }
            // Cut short with every point kept in every free cell: the list
            // is past its limit already.
            if !done && per_cell.is_empty() {
                return Ok(Ok(None));
            }
            if done {
                walked_once = true;
                let nb = base.len();
                let total = (nb as u64).saturating_mul(n_free as u64);
                if visits.saturating_add(total) > MAX_SCATTER_VISITS {
                    return Ok(Ok(None));
                }
                if per_cell.is_empty() && total > MAX_PROMOTED_ELEMS as u64 {
                    return Ok(Ok(None));
                }
                for _ in 0..n_free {
                    let off = next_free(&mut cell_ix, &mut pt);
                    for k in 0..nb {
                        let c = &base_at[k * nc..(k + 1) * nc];
                        if !per_cell.is_empty() {
                            for (j, &v) in c.iter().enumerate() {
                                pt[nr + j] = v as f64;
                            }
                            place.restore_pinned(&mut pt, base[k] as usize);
                            match place.holds(&pt, &per_cell) {
                                Err(NotStatic) => return Ok(Err(NotStatic)),
                                Ok(false) => continue,
                                Ok(true) => {}
                            }
                        }
                        if cell_of.len() >= MAX_PROMOTED_ELEMS {
                            return Ok(Ok(None));
                        }
                        cell_of.push(base[k] + off as u32);
                        at.extend_from_slice(c);
                    }
                }
            }
        }
        if !walked_once && gate_plan.is_some() {
            return Ok(Ok(None));
        }
        if !walked_once {
            // The per-cell walk: a bound reads a free index, so each free
            // cell walks its own contracted box.
            let all: Vec<&IxProgram> = static_rest.iter().collect();
            visits = 0;
            for _ in 0..n_free {
                let off = next_free(&mut cell_ix, &mut pt);
                let mut point = |c: &[i64]| -> bool {
                    visits += 1;
                    if visits > MAX_SCATTER_VISITS {
                        declined = true;
                        return false;
                    }
                    for k in 0..nc {
                        pt[nr + k] = c[k] as f64;
                    }
                    match place.cell(&mut pt, &all) {
                        Err(NotStatic) => {
                            misplaced = true;
                            declined = true;
                            false
                        }
                        Ok(None) => true,
                        Ok(Some(_)) if cell_of.len() >= MAX_PROMOTED_ELEMS => {
                            declined = true;
                            false
                        }
                        Ok(Some(cell)) => {
                            cell_of.push((cell + off) as u32);
                            at.extend_from_slice(c);
                            true
                        }
                    }
                };
                let done = walk_nest(&bounds, &order, 0, &cell_ix, &mut cur, &mut point);
                if declined {
                    return Ok(if misplaced { Err(NotStatic) } else { Ok(None) });
                }
                debug_assert!(done);
            }
        }

        // Stable bucketing by cell: each cell's run in visit order.
        let m = cell_of.len();
        let mut rows: Vec<u32> = vec![0; n_out + 1];
        for &c in &cell_of {
            rows[c as usize + 1] += 1;
        }
        for c in 0..n_out {
            rows[c + 1] += rows[c];
        }
        let mut next: Vec<u32> = rows[..n_out].to_vec();
        let mut order: Vec<u32> = vec![0; m];
        for (k, &c) in cell_of.iter().enumerate() {
            order[next[c as usize] as usize] = k as u32;
            next[c as usize] += 1;
        }
        drop(next);
        let mut cols: Vec<Vec<f64>> = (0..nr + nc).map(|_| Vec::with_capacity(m)).collect();
        for &k in &order {
            let k = k as usize;
            let mut cell = cell_of[k] as usize;
            for d in 0..nr {
                cols[d].push((lo[d] + (cell / strides[d]) as i64) as f64);
                cell %= strides[d];
            }
            for c in 0..nc {
                cols[nr + c].push(at[k * nc + c] as f64);
            }
        }
        drop(order);
        drop(cell_of);
        drop(at);

        // The filter left for run-time: the conjuncts the build could not
        // evaluate, still under `and` so a kept term is the same flag test.
        let residual: Option<Expr> = match runtime_rest.len() {
            0 => None,
            _ if !top_and => runtime_rest.pop(),
            1 => {
                runtime_rest.push(Expr::Integer(1));
                Some(and_of(runtime_rest))
            }
            _ => Some(and_of(runtime_rest)),
        };
        let ranges: Vec<(i64, i64)> = lo
            .iter()
            .zip(shape)
            .map(|(&l, &n)| (l, l + n as i64 - 1))
            .collect();
        let spec = TupleSpec {
            idx_names,
            ranges: &ranges,
            body,
            contract_names,
            bounds: &[],
            gates: &[],
            reduce,
            filter: residual.as_ref(),
            init: reduce.identity(),
        };
        self.tuples_held = self.tuples_held.saturating_add(m as u64);
        let list = TupleList { rows, cols };
        let v = self.lower_tuple_list(&spec, list, lo, shape, combine_op);
        self.held_exprs.extend(residual);
        v.map(|v| Ok(Some(v)))
    }
}

impl TapeBuilder<'_> {
    /// Outside the input interval, a term made only of aligned zero-ghost
    /// gathers and arithmetic that combines zeros evaluates to the additive
    /// identity. A const-array gather can fault there, and a gather whose
    /// source extends beyond the input interval can read a real value.
    fn shift_scatter_zero_ghosts(
        &self,
        term: &Expr,
        index: &str,
        output_indices: &[String],
        lo: i64,
        hi: i64,
    ) -> bool {
        let Expr::Operator(op) = term else {
            return false;
        };
        if matches!(op.op.as_str(), "+" | "-" | "*") {
            return !op.args.is_empty()
                && op
                    .args
                    .iter()
                    .all(|arg| self.shift_scatter_zero_ghosts(arg, index, output_indices, lo, hi));
        }
        let [Expr::Variable(name), Expr::Variable(subscript)] = op.args.as_slice() else {
            return false;
        };
        if op.op != "index"
            || subscript != index
            || name == index
            || output_indices.contains(name)
            || name == "t"
            || self.const_arrays.is_const(name)
        {
            return false;
        }
        let value = match self.obs_defined.get(name) {
            Some(ObsVal::Taped(value)) => value.clone(),
            Some(ObsVal::Declined) => return false,
            None => {
                let Some(slot) = self.state_read_ix(name.as_str()) else {
                    return false;
                };
                let Ok(slot) = u32::try_from(slot) else {
                    return false;
                };
                LV::State(slot)
            }
        };
        self.lv_box(&value).is_some_and(|(shape, origin)| {
            shape.len() == 1
                && shape[0] > 0
                && origin[0] == lo
                && i64::try_from(shape[0] - 1)
                    .ok()
                    .and_then(|extent| lo.checked_add(extent))
                    == Some(hi)
        })
    }

    /// The scatter whose one pin is a unit shift of the one contracted index,
    /// `j == i + k` (or `i - k`, `i`, mirrored), with nothing else in the
    /// filter: each cell `j` of the shifted range receives exactly one term,
    /// the body at `i = j - k`, and every other cell none. That is a stencil
    /// read, not a scatter: the body is lowered over the output box with `i`
    /// replaced by `j - k`, filtered to the cells that receive a term, and
    /// combined once into the identity, `identity ⊕ term` — the fold of a
    /// one-term run. No point is walked at build time.
    ///
    /// Only for `+` and `*`, whose one-term fold is the elementwise kernel
    /// itself; `max` / `min` keep the tuple list, whose fold step is the
    /// reduction's own.
    fn lower_shift_scatter(
        &mut self,
        c: &Contraction,
        lo: &DimI,
        shape: &DimU,
        bounds: &[DimBound],
        parts: &[&Expr],
        pins: &[Option<&Expr>],
    ) -> LResult<Option<LV>> {
        let Contraction {
            idx_names,
            body,
            contract_names,
            reduce,
            ..
        } = *c;
        if !matches!(reduce, ReduceKind::Sum | ReduceKind::Product) || parts.len() != 1 {
            return Ok(None);
        }
        let ([i_name], [DimBound::Static(ilo, ihi)]) = (contract_names, bounds) else {
            return Ok(None);
        };
        let Some(d) = pins.iter().position(Option::is_some) else {
            return Ok(None);
        };
        let Some(k) = pins[d].and_then(|e| unit_shift(e, i_name)) else {
            return Ok(None);
        };
        if !is_plain_tree(body) {
            return Ok(None);
        }
        let Some(jlo) = ilo.checked_add(k) else {
            return Ok(None);
        };
        let Some(jhi) = ihi.checked_add(k) else {
            return Ok(None);
        };
        // The cells that receive a term.
        let out_hi = lo[d] + shape[d] as i64 - 1;
        let (a, b) = (jlo.max(lo[d]), jhi.min(out_hi));
        let identity = reduce.identity();
        if a > b {
            return Ok(Some(self.emit_fill(
                &LV::Lit(identity),
                shape,
                lo,
                Cadence::Const,
            )));
        }
        // `i` read as `j - k`: the same integer, so every value the body
        // computes from it is the same.
        let j = Expr::Variable(idx_names[d].clone());
        let i_as = match k {
            0 => j,
            k if k > 0 => Expr::operator(ExpressionNode {
                op: "-".to_string(),
                args: vec![j, Expr::Integer(k)],
                ..Default::default()
            }),
            k => Expr::operator(ExpressionNode {
                op: "+".to_string(),
                args: vec![j, Expr::Integer(-k)],
                ..Default::default()
            }),
        };
        // Whole-range, zero-ghost reads give the sum's identity in excluded
        // cells. Skip the mask so the shifted gathers can fuse directly with
        // the consumer. Keep the guard for any source that could read a
        // different value, fault, or use a tile-local origin.
        let needs_guard = reduce != ReduceKind::Sum
            || self.tile.is_some()
            || self.is_function
            || self.rule.sweep.is_some()
            || lo[d].checked_sub(k).is_none()
            || out_hi.checked_sub(k).is_none()
            || !self.shift_scatter_zero_ghosts(body, i_name, idx_names, *ilo, *ihi);
        let body = substitute(body, i_name, &i_as);
        // The cells outside the shifted range receive no term: a filter on
        // `j` alone, under which the body is a lazily evaluated position
        // there, as it is at every excluded point of the naive walk.
        let mut keep: Vec<Expr> = Vec::new();
        let jv = || Expr::Variable(idx_names[d].clone());
        let cmp = |op: &str, x: Expr, y: Expr| {
            Expr::operator(ExpressionNode {
                op: op.to_string(),
                args: vec![x, y],
                ..Default::default()
            })
        };
        if needs_guard && a > lo[d] {
            keep.push(cmp(">=", jv(), Expr::Integer(a)));
        }
        if needs_guard && b < out_hi {
            keep.push(cmp("<=", jv(), Expr::Integer(b)));
        }
        let keep = match keep.len() {
            0 => None,
            1 => keep.pop(),
            _ => Some(and_of(keep)),
        };
        self.push_scope();
        let bx = LBox::new(idx_names, lo.clone(), shape.clone());
        let term = self.lower_filtered(&body, keep.as_ref(), &bx, LV::Lit(identity));
        self.pop_scope();
        self.held_exprs.push(body);
        self.held_exprs.extend(keep);
        let Some(term) = term? else {
            return Ok(Some(self.emit_fill(
                &LV::Lit(identity),
                shape,
                lo,
                Cadence::Const,
            )));
        };
        let term = self.fit_term(term, shape, lo, "scatter: term", "the output box")?;
        let combine_op = self.array_combine_op(reduce, "contracted")?;
        self.emit_bin(combine_op, LV::Lit(identity), term).map(Some)
    }
}

/// A [`TupleSink`] handing each admitted contracted tuple to `f`; `false`
/// from `f` stops the walk.
struct LeafSink<F>(F);

impl<F: FnMut(&[i64]) -> bool> TupleSink for LeafSink<F> {
    #[inline]
    fn bind(&mut self, _d: usize, _v: i64) {}

    #[inline]
    fn leaf(&mut self, cur: &[i64]) -> bool {
        (self.0)(cur)
    }
}

/// `k` when `e` is `i + k`, `k + i`, `i - k` (as `-k`) or `i` (`0`), with
/// `k` an integer literal.
fn unit_shift(e: &Expr, i_name: &str) -> Option<i64> {
    let int = |e: &Expr| match e {
        Expr::Integer(n) => Some(*n),
        Expr::Number(x) if x.fract() == 0.0 && x.abs() < 1e15 => Some(*x as i64),
        _ => None,
    };
    let is_i = |e: &Expr| matches!(e, Expr::Variable(v) if v == i_name);
    match e {
        Expr::Variable(v) if v == i_name => Some(0),
        Expr::Operator(n) if is_plain(n) && n.args.len() == 2 => match n.op.as_str() {
            "+" if is_i(&n.args[0]) => int(&n.args[1]),
            "+" if is_i(&n.args[1]) => int(&n.args[0]),
            "-" if is_i(&n.args[0]) => int(&n.args[1]).and_then(i64::checked_neg),
            _ => None,
        },
        _ => None,
    }
}

/// Whether every node of `e` is a plain call (no node binds a name of its
/// own, so a substitution reaches every read).
fn is_plain_tree(e: &Expr) -> bool {
    match e {
        Expr::Operator(n) => {
            is_plain(n)
                && n.lower.is_none()
                && n.upper.is_none()
                && n.int_var.is_none()
                && n.output_idx.is_none()
                && n.regions.is_none()
                && n.args.iter().all(is_plain_tree)
        }
        _ => true,
    }
}

/// `e` with every read of `name` replaced by `with`.
fn substitute(e: &Expr, name: &str, with: &Expr) -> Expr {
    match e {
        Expr::Variable(v) if v == name => with.clone(),
        Expr::Operator(n) => {
            let mut node = (**n).clone();
            node.args = n.args.iter().map(|a| substitute(a, name, with)).collect();
            Expr::operator(node)
        }
        other => other.clone(),
    }
}

fn and_of(args: Vec<Expr>) -> Expr {
    Expr::operator(ExpressionNode {
        op: "and".to_string(),
        args,
        ..Default::default()
    })
}
