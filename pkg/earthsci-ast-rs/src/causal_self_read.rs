//! Causal self-reference (recurrence) analysis along one index axis —
//! esm-spec §4.3.1.1 and §4.3.1.2.
//!
//! An equation defining an array-shaped unknown `V` whose RHS reads
//! `index(V, …)` at a strictly earlier position along one of the defining
//! aggregate's output axes is a RECURRENCE DEFINITION of `V`. This module is
//! the one implementation of the analysis that decides whether such a read is
//! well founded. Its two callers differ only in what they can resolve and how
//! they report:
//!
//! * the validator (`structural.rs`) sees ranges before they are resolved
//!   against the index-set registry and reports a structural error code;
//! * the compiler (`simulate_array/compile.rs`) sees resolved ranges and
//!   reports a build error.
//!
//! Each supplies its own range-bounds callback and maps a [`SelfReadDefect`] to
//! its own error. Rationale, alternatives, and the reason the lag is DERIVED
//! rather than declared: `docs/content/rfcs/causal-self-reference-recurrence.md`.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};

use crate::operator_refs::{Instances, reference};
use crate::region_cover::written_axes;
use crate::types::{Expr, ExpressionNode, RangeSpec};

/// Read the frame of a recurrence carried by an operator reference. Follow
/// forwarding calls at the root and bind the frame's parameters, leaving the
/// calls inside its term intact. A self-read already visible at the call site
/// is analysed as written.
pub(crate) fn recurrence_rhs<'a>(rhs: &'a Expr, vars: &[&str], ops: &Instances) -> Cow<'a, Expr> {
    let Some(r) = reference(rhs) else {
        return Cow::Borrowed(rhs);
    };
    let binds_self = r
        .bindings
        .values()
        .any(|b| matches!(b, Expr::Variable(v) if vars.contains(&v.as_str())));
    if !binds_self || !collect_self_reads(rhs, vars, &|_| None).reads.is_empty() {
        return Cow::Borrowed(rhs);
    }

    let view = ops.expanded_root(rhs);
    if collect_self_reads(&view, vars, &|_| None).reads.is_empty() {
        Cow::Borrowed(rhs)
    } else {
        view
    }
}

/// Integer bounds of the index symbols in scope.
pub(crate) type SymbolBounds = HashMap<String, (i64, i64)>;

/// The affine form of an index expression with respect to the frame symbol
/// `sym`: the coefficient of `sym`, plus the integer bounds of the symbol-free
/// part — `None` when those bounds cannot be proved.
///
/// The two halves carry different weight. The **coefficient** must be provable:
/// unless the expression carries `sym` exactly once with coefficient 1 it does
/// not name a position relative to the cell being written, and there is nothing
/// to interpret. The **constant part** need not be: an unprovable offset is a
/// lag whose sign is unknown, which esm-spec §4.3.1.1 admits and leaves to the
/// runtime's fail-closed read — a cell the sweep has not published cannot be
/// read, so an unprovable lag cannot produce a wrong number, only a fault.
///
/// The validator proves LESS than the compiler (it sees ranges before they are
/// resolved against the registry), so treating an unresolvable symbol as fatal
/// would make the validator reject documents the evaluator accepts — the one
/// disagreement between the two that is never defensible.
#[derive(Clone)]
pub(crate) struct Affine {
    pub(crate) coef: i64,
    pub(crate) konst: Option<(i64, i64)>,
}

/// The coefficient walk of esm-spec §4.3.1.1, over the canonical form of `e`
/// (`crate::canonicalize`). An index argument the canonical form refuses is not
/// affine, and neither is one whose walk leaves the signed 64-bit range, at a
/// partial sum or product of a node as at its result.
pub(crate) fn affine_in_sym(e: &Expr, sym: &str, env: &SymbolBounds) -> Option<Affine> {
    let canonical = crate::canonicalize::canonicalize(e).ok()?;
    walk_affine(&canonical, sym, env)
}

/// One node of the walk, on an expression already in canonical form.
fn walk_affine(e: &Expr, sym: &str, env: &SymbolBounds) -> Option<Affine> {
    let pinned = |n: i64| {
        Some(Affine {
            coef: 0,
            konst: Some((n, n)),
        })
    };
    let node = match e {
        Expr::Integer(n) => return pinned(*n),
        // `i64::MIN as f64` is exactly -2^63; `2^63` itself is out of range.
        Expr::Number(f) if f.fract() == 0.0 && *f >= i64::MIN as f64 && *f < -(i64::MIN as f64) => {
            return pinned(*f as i64);
        }
        Expr::Variable(v) if v == sym => {
            return Some(Affine {
                coef: 1,
                konst: Some((0, 0)),
            });
        }
        Expr::Variable(v) => {
            return Some(Affine {
                coef: 0,
                konst: env.get(v).copied(),
            });
        }
        Expr::Operator(node) => node,
        _ => return None,
    };
    let args = node
        .args
        .iter()
        .map(|a| walk_affine(a, sym, env))
        .collect::<Option<Vec<_>>>()?;
    match (node.op.as_str(), args.as_slice()) {
        ("+", [_, ..]) => args[1..]
            .iter()
            .try_fold(args[0].clone(), |acc, a| acc.add(a)),
        ("-", [a]) => a.neg(),
        ("-", [first, rest @ ..]) => rest.iter().try_fold(first.clone(), |acc, b| acc.sub(b)),
        // Every operand but at most one must be pinned; the remaining one
        // (or `1`) is scaled by the product of the pinned values.
        ("*", [_, ..]) => {
            let mut scale: i64 = 1;
            let mut free: Option<&Affine> = None;
            for a in &args {
                match a.pinned_value() {
                    Some(v) => scale = scale.checked_mul(v)?,
                    None if free.is_none() => free = Some(a),
                    None => return None,
                }
            }
            match free {
                Some(a) => a.scale(scale),
                None => pinned(scale),
            }
        }
        _ => None,
    }
}

impl Affine {
    fn pinned_value(&self) -> Option<i64> {
        match (self.coef, self.konst) {
            (0, Some((lo, hi))) if lo == hi => Some(lo),
            _ => None,
        }
    }

    fn add(self, b: &Affine) -> Option<Affine> {
        let konst = match self.konst.zip(b.konst) {
            Some(((la, ha), (lb, hb))) => Some((la.checked_add(lb)?, ha.checked_add(hb)?)),
            None => None,
        };
        Some(Affine {
            coef: self.coef.checked_add(b.coef)?,
            konst,
        })
    }

    fn sub(self, b: &Affine) -> Option<Affine> {
        let konst = match self.konst.zip(b.konst) {
            Some(((la, ha), (lb, hb))) => Some((la.checked_sub(hb)?, ha.checked_sub(lb)?)),
            None => None,
        };
        Some(Affine {
            coef: self.coef.checked_sub(b.coef)?,
            konst,
        })
    }

    fn neg(&self) -> Option<Affine> {
        let konst = match self.konst {
            Some((lo, hi)) => Some((hi.checked_neg()?, lo.checked_neg()?)),
            None => None,
        };
        Some(Affine {
            coef: self.coef.checked_neg()?,
            konst,
        })
    }

    fn scale(&self, k: i64) -> Option<Affine> {
        let konst = match self.konst {
            Some((lo, hi)) => {
                let (p, q) = (lo.checked_mul(k)?, hi.checked_mul(k)?);
                Some((p.min(q), p.max(q)))
            }
            None => None,
        };
        Some(Affine {
            coef: self.coef.checked_mul(k)?,
            konst,
        })
    }
}

/// One causal read found in a variable's defining RHS.
pub(crate) struct SelfRead<'a> {
    /// The variable read: the equation's own variable, or (esm-spec §4.3.1.2)
    /// a peer in its recurrence group.
    pub(crate) target: &'a str,
    /// The read's index arguments (`args[1..]` of the `index` node).
    pub(crate) args: &'a [Expr],
    /// Bounds of every index symbol bound by an enclosing `faq` at the point
    /// the read was found — the scope a symbol-valued lag is proved in.
    /// Innermost binding wins, matching the evaluator's `loop_binds` shadowing.
    pub(crate) env: SymbolBounds,
    /// Reached only through a construct that evaluates its operand whole (a
    /// `makearray` region value, or an operand of an op in
    /// [`op_blocks_cell_restriction`]), so no cell-by-cell sweep can supply it.
    pub(crate) unsequenceable: bool,
}

/// Every causal read of `vars` in one RHS, and the first of `vars` read BARE
/// (which is never a causal read — esm-spec §4.3.1.1 rejection 4 — because the
/// whole array does not exist during the sweep).
pub(crate) struct SelfReads<'a> {
    pub(crate) reads: Vec<SelfRead<'a>>,
    pub(crate) bare: Option<&'a str>,
}

/// Ops whose operands are consumed WHOLE — a self-read underneath one of these
/// names a cell of an array that has to exist in full before the op can run, so
/// no cell-by-cell sweep can supply it (esm-spec §4.3.1.1 `recurrence_unsupported_form`).
fn op_blocks_cell_restriction(op: &str) -> bool {
    // `apply_operator` is not here: a reference's bindings are read where its
    // body reads them, cell by cell, and the walk visits them as the
    // reference's expansion holds them.
    matches!(op, "reshape" | "transpose" | "concat" | "broadcast")
}

/// Walk `e` collecting every `index(v, …)` read of a name in `vars`. `bounds`
/// resolves a `faq` range to the integer bounds its symbol takes; a range it
/// cannot resolve leaves the symbol unbounded.
pub(crate) fn collect_self_reads<'a>(
    e: &'a Expr,
    vars: &[&str],
    bounds: &dyn Fn(&RangeSpec) -> Option<(i64, i64)>,
) -> SelfReads<'a> {
    let mut out = SelfReads {
        reads: Vec::new(),
        bare: None,
    };
    let mut env: Vec<(String, (i64, i64))> = Vec::new();
    walk_self_reads(e, vars, bounds, &mut env, false, &mut out);
    out
}

fn walk_self_reads<'a>(
    e: &'a Expr,
    vars: &[&str],
    bounds: &dyn Fn(&RangeSpec) -> Option<(i64, i64)>,
    env: &mut Vec<(String, (i64, i64))>,
    blocked: bool,
    out: &mut SelfReads<'a>,
) {
    let Expr::Operator(node) = e else {
        if let Expr::Variable(v) = e
            && vars.contains(&v.as_str())
            && out.bare.is_none()
        {
            out.bare = Some(v.as_str());
        }
        return;
    };
    let pushed = if crate::faq::is_faq_op(&node.op) {
        let before = env.len();
        if let Some(m) = node.ranges.as_ref() {
            env.extend(
                m.iter()
                    .filter_map(|(k, spec)| bounds(spec).map(|b| (k.clone(), b))),
            );
        }
        env.len() - before
    } else {
        0
    };
    let self_target = match node.args.first() {
        Some(Expr::Variable(v)) if node.op == "index" && vars.contains(&v.as_str()) => {
            Some(v.as_str())
        }
        _ => None,
    };
    if let Some(target) = self_target {
        // Innermost binding wins: later entries overwrite earlier ones.
        let snapshot: SymbolBounds = env.iter().cloned().collect();
        out.reads.push(SelfRead {
            target,
            args: &node.args[1..],
            env: snapshot,
            unsequenceable: blocked,
        });
    }
    // A `makearray` REGION VALUE is evaluated once for the whole region, so a
    // self-read inside one cannot be sequenced; the region ORDER decides which
    // write wins, not which cell is evaluated when (esm-spec §4.3.2).
    let blocked_children = blocked || op_blocks_cell_restriction(&node.op);
    // `args[0]` of a self-read is the name itself, not a bare read of the
    // array; every other operand is walked normally (an index expression may
    // itself contain a self-read).
    let skip = usize::from(self_target.is_some());
    for a in node.args.iter().skip(skip) {
        walk_self_reads(a, vars, bounds, env, blocked_children, out);
    }
    for side in [
        node.expr.as_deref(),
        node.filter.as_deref(),
        node.key.as_deref(),
        node.lower.as_deref(),
        node.upper.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        walk_self_reads(side, vars, bounds, env, blocked_children, out);
    }
    if let Some(vs) = node.values.as_ref() {
        for v in vs {
            walk_self_reads(v, vars, bounds, env, true, out);
        }
    }
    // An operator reference's bindings are read where its definition's body
    // reads each parameter, in this scope (esm-spec §9.6.4): a self-read in a
    // binding is a self-read of the equation, as in the reference's
    // expansion. Visited in sorted parameter-name order, so the reads are
    // collected in a fixed order.
    if let Some(r) = crate::operator_refs::reference_node(node) {
        let mut keys: Vec<&String> = r.bindings.keys().collect();
        keys.sort();
        for k in keys {
            walk_self_reads(&r.bindings[k], vars, bounds, env, blocked_children, out);
        }
    }
    env.truncate(env.len() - pushed);
}

/// The first reason a set of causal reads is not a well-founded recurrence
/// along one axis. `d` is always an axis of the array defined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SelfReadDefect {
    /// A read supplies `supplied` indices against a frame of `axes` axes.
    Arity { supplied: usize, axes: usize },
    /// Index `d` is not affine in its frame symbol.
    NotAffine { d: usize },
    /// Index `d` carries its frame symbol with a coefficient other than 1.
    Coefficient { d: usize, coef: i64 },
    /// Index `d` names the cell being written or a later one on its axis.
    Forward { d: usize },
    /// A read is offset on axis `d` as well as on an earlier axis.
    MultiAxis { d: usize },
    /// A read of the variable itself is at the same cell on every axis.
    SameCell,
    /// A read of peer `target` is not provably strictly earlier on axis `d`.
    PeerUnproven { target: String, d: usize },
    /// Two reads fold along different axes.
    AxisDisagree { prev: usize, d: usize },
    /// A read of a stacked recurrence group does not select a member with a
    /// constant in `1..=hi` on the member axis `d`.
    MemberSelect { d: usize, hi: i64 },
}

/// What a well-founded set of causal reads folds along.
pub(crate) struct Fold {
    /// The recurrence axis; `None` when every read is a same-cell read of a
    /// peer or of an earlier stacked member.
    pub(crate) axis: Option<usize>,
    /// The largest proven lag along the axis (0 for an unprovable lag).
    pub(crate) max_lag: i64,
    /// Whether every lag was shown `>= 1` statically.
    pub(crate) lag_proven: bool,
    /// The peers read at the cell being written (esm-spec §4.3.1.2 rule 1).
    pub(crate) same_cell: Vec<String>,
}

/// What keeps a range from being a recurrence axis: a unit-step ascending
/// interval that starts at 1 (esm-spec §4.3.1.1).
pub(crate) enum AxisDefect {
    Start(i64),
    Step(i64),
    Ragged,
    Derived,
}

impl AxisDefect {
    /// The refusal of recurrence axis `axis` in the definition of `var`.
    pub(crate) fn message(&self, var: &str, axis: &str) -> String {
        let what = match self {
            Self::Start(lo) => format!("starts at {lo}, not 1"),
            Self::Step(step) => format!("has step {step}, not 1"),
            Self::Ragged => "has a ragged range, whose length depends on another index".into(),
            Self::Derived => "has a derived range, whose members come from data".into(),
        };
        format!(
            "the recurrence axis '{axis}' of the definition of '{var}' {what}. A self-read names \
             a position of the array, counted from 1, so a recurrence folds along a range that \
             takes 1, 2, 3, … in order (esm-spec §4.3.1.1)."
        )
    }
}

/// One axis of the array a recurrence defines, in the terms of its right-hand
/// side.
#[derive(Debug, Clone)]
pub(crate) struct CellAxis {
    /// The symbol that moves along it; `None` where one cell is written.
    pub(crate) symbol: Option<String>,
    /// The cell written less the symbol; `None` where it is not known.
    shift: Option<i64>,
    /// Whether that is the same for every cell.
    even: bool,
}

impl CellAxis {
    /// The axis whose cell is `symbol` itself.
    pub(crate) fn own(symbol: &str) -> Self {
        Self {
            symbol: Some(symbol.to_string()),
            shift: Some(0),
            even: true,
        }
    }
}

/// The axes of the array `faq{k…}(w[…]) ~ rhs` defines, in the array's order, or
/// `None` when the left-hand side is not that form over ranges of known size
/// ([`written_axes`]). `shape` is the declared one.
///
/// `faq{k}(w[k + 1]) ~ faq{i}(…)` writes cell `k + 1` from the element of the
/// right-hand side that aligns with it (esm-spec §4.3.4), and a self-read names a
/// cell of `w`: it is measured from the cell written, not from `k` or `i`.
pub(crate) fn cell_axes(
    lhs: &Expr,
    rhs: &Expr,
    shape: &[String],
    set_size: &dyn Fn(&str) -> Option<i64>,
) -> Option<Vec<CellAxis>> {
    let l = faq(lhs)?;
    let written = written_axes(l, set_size)?;
    let mut axes: Vec<CellAxis> = (written.iter())
        .map(|w| CellAxis {
            symbol: w.symbol.as_ref().map(|(s, _)| s.clone()),
            shift: Some(w.symbol.as_ref().map_or(w.first, |(_, by)| *by)),
            even: true,
        })
        .collect();
    let Some(r) = faq(rhs) else {
        return Some(axes);
    };
    let read = r.output_idx.as_deref().unwrap_or_default();
    let on = |s: &String| axes.iter().position(|a| a.symbol.as_ref() == Some(s));
    let frame: Vec<usize> = (l.output_idx.iter().flatten())
        .map(on)
        .collect::<Option<_>>()?;
    if read.len() > frame.len() {
        return Some(axes);
    }
    // The index set each axis is over: its range's, else the declared one.
    let own = |d: usize| {
        let (s, _) = written[d].symbol.as_ref()?;
        set_named(l.ranges.as_ref()?.get(s)?)
    };
    let over = |d: usize| own(d).or_else(|| shape.get(d).map(String::as_str));
    let sets: Vec<Option<&str>> = (0..axes.len()).map(over).collect();
    let range = |s: &String| r.ranges.as_ref()?.get(s);
    let named: Vec<Option<&str>> = read.iter().map(|s| set_named(range(s)?)).collect();
    let once = |set: &Option<&str>, among: &[Option<&str>]| {
        set.is_some() && among.iter().filter(|s| *s == set).count() == 1
    };
    let by_name = named.iter().all(|n| once(n, &named) && once(n, &sets));
    for (p, symbol) in read.iter().enumerate() {
        let Some(range) = range(symbol) else {
            continue; // a singleton `1`
        };
        let d = match by_name {
            true => sets.iter().position(|s| *s == named[p])?,
            false => frame[p],
        };
        let w = &written[d];
        let (shift, even) = if by_name && own(d).is_none() {
            (Some(0), true) // both are the index set's own coordinate
        } else if let Some((first, step)) = range.first_and_step() {
            let steps = w.step == step && range.count() != Some(1);
            (w.first.checked_sub(first), steps || w.axis.lo == w.axis.hi)
        } else {
            (None, true)
        };
        axes[d] = CellAxis {
            symbol: Some(symbol.clone()),
            shift,
            even,
        };
    }
    Some(axes)
}

fn faq(e: &Expr) -> Option<&ExpressionNode> {
    match e {
        Expr::Operator(node) if crate::faq::is_faq_op(&node.op) => Some(node),
        _ => None,
    }
}

/// The index set a `{"from": X}` range names.
fn set_named(range: &RangeSpec) -> Option<&str> {
    match range {
        RangeSpec::IndexSetRef { from, of: None } => Some(from),
        _ => None,
    }
}

/// How one index argument of a causal read relates to its axis, written in terms
/// of the LAG, the cell being written less the index, so a positive lag is an
/// earlier position.
enum SelfIdx {
    /// The lag is exactly zero.
    Identity,
    /// A lag that is not provably zero-or-forward, so this axis IS the
    /// recurrence axis. `proven` records whether every value of the lag was
    /// shown `>= 1` statically; when it is false the read may name the cell
    /// being written or a later one for some values of a contracted symbol, and
    /// the runtime's fail-closed read is what rules those out (esm-spec
    /// §4.3.1.1 point 5).
    Offset {
        proven: bool,
        max_lag: i64,
    },
    /// A lag that is provably `<= 0` for every value.
    Forward,
    NotAffine,
    Coefficient(i64),
}

fn classify_index(arg: &Expr, axis: &CellAxis, env: &SymbolBounds) -> SelfIdx {
    let sym = axis.symbol.as_deref();
    let affine = affine_in_sym(arg, sym.unwrap_or_default(), env).filter(|_| axis.even);
    let Some(Affine { coef, konst }) = affine else {
        return SelfIdx::NotAffine;
    };
    if sym.is_some() && coef != 1 {
        return SelfIdx::Coefficient(coef);
    }
    let lag = |(lo, hi): (i64, i64)| {
        let shift = axis.shift?;
        Some((shift.checked_sub(hi)?, shift.checked_sub(lo)?))
    };
    let Some((lag_lo, lag_hi)) = konst.and_then(lag) else {
        // A lag whose sign could not be proved. Admitted as the recurrence
        // axis: it is not provably wrong, and the cells where it would be
        // ill-founded cannot be read (they are not published).
        return SelfIdx::Offset {
            proven: false,
            max_lag: 0,
        };
    };
    if lag_lo == 0 && lag_hi == 0 {
        return SelfIdx::Identity;
    }
    if lag_hi <= 0 {
        return SelfIdx::Forward;
    }
    SelfIdx::Offset {
        proven: lag_lo >= 1,
        max_lag: lag_hi,
    }
}

/// Classify the causal reads of `var`'s definition against the axes of its cells.
///
/// `frame_env` bounds the frame symbols themselves; each read's own scope is
/// layered over it. `member_axis` names the member axis of a stacked
/// recurrence group (esm-spec §4.3.1.2) and its member count: on that axis a
/// read selects a member with a constant instead of naming an offset, and a
/// read that is same-cell everywhere else reads an earlier member.
pub(crate) fn classify_self_reads(
    reads: &[SelfRead<'_>],
    var: &str,
    axes: &[CellAxis],
    frame_env: &SymbolBounds,
    member_axis: Option<(usize, i64)>,
) -> Result<Fold, SelfReadDefect> {
    let mut fold = Fold {
        axis: None,
        max_lag: 0,
        lag_proven: true,
        same_cell: Vec::new(),
    };
    for read in reads {
        if read.args.len() != axes.len() {
            return Err(SelfReadDefect::Arity {
                supplied: read.args.len(),
                axes: axes.len(),
            });
        }
        let mut env = frame_env.clone();
        env.extend(read.env.iter().map(|(k, v)| (k.clone(), *v)));
        let mut lagged: Option<(usize, i64)> = None;
        let mut proven = true;
        for (d, arg) in read.args.iter().enumerate() {
            if let Some((m, hi)) = member_axis
                && m == d
            {
                if matches!(arg, Expr::Integer(q) if (1..=hi).contains(q)) {
                    continue;
                }
                return Err(SelfReadDefect::MemberSelect { d, hi });
            }
            match classify_index(arg, &axes[d], &env) {
                SelfIdx::Identity => {}
                SelfIdx::Forward => return Err(SelfReadDefect::Forward { d }),
                SelfIdx::NotAffine => return Err(SelfReadDefect::NotAffine { d }),
                SelfIdx::Coefficient(coef) => {
                    return Err(SelfReadDefect::Coefficient { d, coef });
                }
                SelfIdx::Offset {
                    proven: p,
                    max_lag: hi,
                } => {
                    if lagged.is_some() {
                        return Err(SelfReadDefect::MultiAxis { d });
                    }
                    proven &= p;
                    lagged = Some((d, hi));
                }
            }
        }
        let Some((d, hi)) = lagged else {
            // A read of a PEER at the cell being written is an ordering WITHIN
            // the cell (esm-spec §4.3.1.2 rule 1): recorded, and rejected only
            // if such reads form a cycle. A stacked group's same-cell read of
            // an EARLIER member is admitted by the fail-closed read exactly
            // when that member precedes this one.
            if read.target != var {
                fold.same_cell.push(read.target.to_string());
                continue;
            }
            if member_axis.is_some() {
                continue;
            }
            return Err(SelfReadDefect::SameCell);
        };
        // A self-read need not be provably earlier (the runtime's fail-closed
        // read rules out the rest); a PEER read must be, because an
        // unpublished-cell fault is not order-free between two variables.
        if read.target != var && !proven {
            return Err(SelfReadDefect::PeerUnproven {
                target: read.target.to_string(),
                d,
            });
        }
        fold.lag_proven &= proven;
        match fold.axis {
            None => fold.axis = Some(d),
            Some(prev) if prev == d => {}
            Some(prev) => return Err(SelfReadDefect::AxisDisagree { prev, d }),
        }
        fold.max_lag = fold.max_lag.max(hi);
    }
    Ok(fold)
}

/// The names of `vars` that `rhs` reads at the cell being written: every index
/// of the read has lag zero on its axis, as [`classify_self_reads`] judges it.
/// `ranges` are the ranges of the cell frame `idx_names`.
pub(crate) fn peers_read_at_cell<'a>(
    rhs: &'a Expr,
    vars: &[&str],
    idx_names: &[String],
    ranges: &HashMap<String, RangeSpec>,
    bounds: &dyn Fn(&RangeSpec) -> Option<(i64, i64)>,
) -> BTreeSet<&'a str> {
    let frame_env: SymbolBounds = idx_names
        .iter()
        .filter_map(|n| Some((n.clone(), bounds(ranges.get(n)?)?)))
        .collect();
    collect_self_reads(rhs, vars, bounds)
        .reads
        .iter()
        .filter(|read| {
            let mut env = frame_env.clone();
            env.extend(read.env.iter().map(|(k, v)| (k.clone(), *v)));
            read.args.len() == idx_names.len()
                && read.args.iter().zip(idx_names).all(|(arg, sym)| {
                    let axis = CellAxis::own(sym);
                    matches!(classify_index(arg, &axis, &env), SelfIdx::Identity)
                })
        })
        .map(|read| read.target)
        .collect()
}

/// Guidance appended to the not-affine refusal of a causal self-read. The case
/// it names is the one authors reach for: a lag read from DATA
/// (`k - index(lag, k)`), where `lag[k]` is a value rather than a symbol with a
/// range. Shared by the validator and the compile path so the two refusals say
/// the same thing.
pub(crate) fn data_lag_guidance(var: &str, sym: &str) -> String {
    format!(
        "If the offset is read from data (`{sym} - index(lag, {sym})`), it has no direct \
         spelling; contract it instead: either order the axis so the predecessor is the \
         preceding position and the lag is the constant 1, or range a contracted index `a` \
         over the lag's bounds and select the matching term with \
         `ifelse(index(lag, {sym}) == a, <term reading index({var}, {sym} - a)>, 0)`."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coef_of(json: serde_json::Value) -> Option<i64> {
        let e: Expr = serde_json::from_value(json).expect("expression parses");
        affine_in_sym(&e, "k", &SymbolBounds::new()).map(|a| a.coef)
    }

    /// The spellings esm-spec §4.3.1.1 names as carrying `k` with
    /// coefficient 1, read after the canonical form.
    #[test]
    fn canonical_spellings_have_coefficient_one() {
        for j in [
            serde_json::json!({"op": "*", "args": [1, "k"]}),
            serde_json::json!({"op": "-", "args": [{"op": "+", "args": ["k", "k"]}, "k"]}),
            serde_json::json!({"op": "+", "args": ["k", -1, 0]}),
            serde_json::json!({"op": "-", "args": [{"op": "-", "args": ["k"]}]}),
            serde_json::json!({"op": "-", "args": ["k", 1, 0]}),
            serde_json::json!({"op": "*", "args": [{"op": "-", "args": [1]}, {"op": "-", "args": ["k"]}]}),
        ] {
            assert_eq!(coef_of(j.clone()), Some(1), "{j}");
        }
    }

    #[test]
    fn refused_spellings() {
        // A parameter factor has no bounds, so it is not pinned.
        let pk = serde_json::json!({"op": "*", "args": ["p", "k"]});
        assert_eq!(coef_of(pk), None);
        let neg = serde_json::json!({"op": "+", "args": [{"op": "-", "args": ["k"]}, 5]});
        assert_eq!(coef_of(neg), Some(-1));
        let two = serde_json::json!({"op": "*", "args": ["k", 2]});
        assert_eq!(coef_of(two), Some(2));
        // Leaving the signed 64-bit range is not affine.
        let big = serde_json::json!({"op": "*", "args": ["k", i64::MAX, 2]});
        assert_eq!(coef_of(big), None);
    }

    /// Every partial result of a node is bounded, in the canonical form's
    /// operand order; the negated operand of a `-` is not one of them.
    #[test]
    fn partial_results_stay_in_the_signed_64_bit_range() {
        let half = 1i64 << 62;
        let sum = serde_json::json!({"op": "+", "args": ["k", -half, -half, -1, half, half]});
        assert_eq!(coef_of(sum), None);
        let back = serde_json::json!({"op": "-", "args": ["k", 1]});
        let difference = serde_json::json!({"op": "-", "args": [back, i64::MIN, half, half]});
        let e: Expr = serde_json::from_value(difference).expect("expression parses");
        let a = affine_in_sym(&e, "k", &SymbolBounds::new()).expect("affine");
        assert_eq!((a.coef, a.konst), (1, Some((-1, -1))));
    }

    /// The lag bounds of an n-ary `-` are the left fold's.
    #[test]
    fn n_ary_difference_bounds() {
        let e: Expr = serde_json::from_value(serde_json::json!(
            {"op": "-", "args": ["k", "a", 2]}
        ))
        .expect("expression parses");
        let env: SymbolBounds = [("a".to_string(), (0, 3))].into_iter().collect();
        let a = affine_in_sym(&e, "k", &env).expect("affine");
        assert_eq!((a.coef, a.konst), (1, Some((-5, -2))));
    }
}
