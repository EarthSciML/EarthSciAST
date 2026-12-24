//! The `sparse_contraction` pass: a sum or product over a range that lists,
//! when the program is built, only the terms that can change its result.
//!
//! A contraction over static ranges is lowered over its whole box (output
//! cells by tuples) and folded. Where a term is the reduction's identity for
//! a reason the build knows ([`TapeBuilder::known_over_box`]), computing it
//! is wasted work:
//!
//! - a sum's term `ifelse(c, t, 0)` (or `ifelse(c, 0, t)`) where `c` is known,
//!   and a filter that is known, exclude terms outright: the oracle skips a
//!   filtered tuple and a select's untaken operand;
//! - a sum's term whose product (`a * b / c ...`, folded left as the oracle
//!   folds it) has a factor known to be zero is zero, unless a factor the
//!   build does not know is infinite or NaN, which makes it NaN;
//! - a product's term `x ^ e` with `e` known to be zero and a base that
//!   cannot fault is exactly one, NaN `x` included.
//!
//! The kept terms are listed, per output cell in the oracle's order, and
//! folded with the tuple-list form ([`TapeBuilder::lower_tuple_list`]).
//!
//! # What the results keep
//!
//! Every finite or infinite result keeps its bits. A sum's fold starts from
//! `+0`, and under round-to-nearest adding `±0` to an accumulator leaves it
//! unchanged (a `+0` accumulator stays `+0`), so dropping a zero term changes
//! nothing; multiplying by an exact one changes nothing. A zero term that
//! would have been NaN is not dropped silently. Its guard is the term with
//! its known zero kept (`(p * 0) * u ...`, `p` the product before the zero
//! and `u` the factors after it the build does not know, known factors that
//! cannot make it NaN left out): `+0`, or NaN when the term was NaN. At every
//! call the guard is summed once over each distinct value of the indices it
//! reads, across all cells; only when that sum is NaN (a jump, as a scalar
//! `ifelse` takes) is the contraction folded over its whole box, as without
//! the pass, and that is the result. A result that is NaN stays NaN; which
//! NaN it is (its sign and payload) is not promised.
//!
//! A minimum or maximum is not listed (a NaN term decides it), nor a fold
//! from the top of its window, nor a box larger than the analysis evaluates
//! (the box of one lane in a lane program).

use super::known::{KNOWN_MAX_ELEMS, KnownBox};
use super::tuples::{TupleList, TupleSpec};
use super::*;
use crate::simulate_array::tape::layout::rm_strides;

/// The bounds of the `sparse_contraction` pass (tuning values, not
/// switches).
#[derive(Clone, Copy, Debug)]
pub(super) struct SparseLimits {
    /// The largest share of the terms kept (in thousandths) at which the
    /// contraction is listed rather than folded over its whole box.
    pub(super) max_kept_permille: usize,
    /// The most distinct guards one contraction may need.
    pub(super) max_guards: usize,
}

#[cfg(test)]
thread_local! {
    /// The limits the tests on this thread build with, in place of the
    /// tuned ones (the test documents are a few dozen terms, far from the
    /// boxes the tuning is for).
    static TEST_KEPT_PERMILLE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Run `f` with the kept-share limit `permille` on this thread.
#[cfg(test)]
pub(crate) fn with_kept_permille<T>(permille: usize, f: impl FnOnce() -> T) -> T {
    let before = TEST_KEPT_PERMILLE.with(|c| c.replace(Some(permille)));
    let out = f();
    TEST_KEPT_PERMILLE.with(|c| c.set(before));
    out
}

/// Build with the kept-share limit `permille` on this thread from now on
/// (each test runs on a thread of its own).
#[cfg(test)]
pub(crate) fn set_kept_permille(permille: usize) {
    TEST_KEPT_PERMILLE.with(|c| c.set(Some(permille)));
}

impl SparseLimits {
    pub(super) fn get() -> SparseLimits {
        #[cfg(test)]
        if let Some(p) = TEST_KEPT_PERMILLE.with(|c| c.get()) {
            return SparseLimits {
                max_kept_permille: p,
                max_guards: 4,
            };
        }
        static LIMITS: std::sync::OnceLock<SparseLimits> = std::sync::OnceLock::new();
        *LIMITS.get_or_init(|| {
            let num = |k: &str, d: usize| {
                std::env::var(k)
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(d)
            };
            SparseLimits {
                max_kept_permille: num("ESS_SPARSE_CONTRACTION_MAX_KEPT_PERMILLE", 30),
                max_guards: num("ESS_SPARSE_CONTRACTION_MAX_GUARDS", 4),
            }
        })
    }
}

/// The output cells a contraction is first analysed at, evenly spaced, and
/// how far over the kept-share limit those cells may be before the whole
/// box is not analysed at all (the sample decides only whether the build
/// looks further; the limit is applied to the whole box).
const SCREEN_CELLS: usize = 8;
const SCREEN_MARGIN: usize = 2;

// Lane-expanded term counts fit usize, but their permille products can
// exceed 32 bits on wasm.
fn too_dense(kept: usize, total: usize, limit: usize) -> bool {
    kept as u64 * 1000 > total as u64 * limit as u64
}

/// One step of a product folded left: `first`, then `* f` or `/ f`.
#[derive(Clone, Copy, PartialEq)]
enum Step {
    First,
    Mul,
    Div,
}

/// A factor of a term's product: its step, its expression, and its value
/// over the analysis box when the build knows it.
struct Factor<'e> {
    step: Step,
    expr: &'e Expr,
    known: Option<KnownBox>,
}

/// What becomes of one term of the contraction.
#[derive(Clone, Copy, PartialEq)]
enum Fate {
    Keep,
    /// The reduction's identity, exactly.
    Drop,
    /// Zero, or NaN: dropped under the guard of the factor at this position
    /// (the first known zero of the product).
    Guarded(u16),
}

/// The analysed contraction: the term to lower at the kept tuples, and each
/// tuple's fate over the analysis box (output cells by tuples, row-major).
struct Analysis<'e> {
    term: &'e Expr,
    /// The filter the kept tuples still test (one the build does not know).
    filter: Option<&'e Expr>,
    /// Output axes the known expressions do not read may have length one here.
    shape: DimU,
    fates: Vec<Fate>,
    factors: Vec<Factor<'e>>,
    /// The loop symbols the known expressions that decided a fate read.
    reads: HashSet<String>,
}

fn node(op: &str, args: Vec<Expr>) -> Expr {
    Expr::Operator(Arc::new(ExpressionNode {
        op: op.to_string(),
        args,
        ..Default::default()
    }))
}

/// The product `e` folds left, as its factors: `a * b * c` and `(a / b) * c`
/// flatten; any other expression is one factor.
fn spine<'e>(e: &'e Expr, step: Step, out: &mut Vec<(Step, &'e Expr)>) {
    if let Expr::Operator(n) = e
        && n.expr.is_none()
    {
        match n.op.as_str() {
            "*" if n.args.len() >= 2 => {
                spine(&n.args[0], step, out);
                for a in &n.args[1..] {
                    out.push((Step::Mul, a));
                }
                return;
            }
            "/" if n.args.len() == 2 => {
                spine(&n.args[0], step, out);
                out.push((Step::Div, &n.args[1]));
                return;
            }
            _ => {}
        }
    }
    out.push((step, e));
}

/// Whether `e` is the literal `x` (either sign of zero for `0`).
fn is_literal(e: &Expr, x: f64) -> bool {
    match e {
        Expr::Number(v) => *v == x,
        Expr::Integer(v) => *v as f64 == x,
        _ => false,
    }
}

impl TapeBuilder<'_> {
    /// The `sparse_contraction` lowering of the contraction of `body` over
    /// the output box (`out_names`, `lo`, `shape`) and the static window
    /// (`window`), or `None` when the pass does not apply or does not pay
    /// (module docs). `nested` is a rank-0 reduction nested in the output
    /// box, whose result is over that box all the same.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_sparse_contraction(
        &mut self,
        out_names: &[String],
        lo: &DimI,
        shape: &DimU,
        window: &ContractWindow,
        body: &Expr,
        filter: Option<&Expr>,
        reduce: ReduceKind,
        combine_op: BinCode,
        dense: &mut dyn FnMut(&mut Self) -> LResult<LV>,
    ) -> Option<LV> {
        if !self.passes.on(Pass::SparseContraction)
            || !matches!(reduce, ReduceKind::Sum | ReduceKind::Product)
            || self.rule.sweep.is_some()
            || shape.is_empty()
            || out_names.len() != shape.len()
            || crate::precision::is_f32()
        {
            return None;
        }
        let nc = window.names.len();
        let win: DimU = (0..nc)
            .map(|i| (window.hi[i] - window.lo[i] + 1).max(0) as usize)
            .collect();
        let n_out: usize = shape.iter().product();
        let n_win: usize = win.iter().product();
        // The limit is on the box of one lane: the lanes repeat it, and
        // whether it is listed must not depend on how many run together.
        let lane_axis = out_names.iter().position(|s| self.lane.as_ref() == Some(s));
        let lanes = lane_axis.map_or(1, |d| shape[d].max(1));
        let cells = n_out / lanes;
        if n_win == 0 || n_out.checked_mul(n_win)? / lanes > KNOWN_MAX_ELEMS {
            return None;
        }
        let mut syms: Vec<String> = out_names.to_vec();
        syms.extend(window.names.iter().cloned());
        let mut blo: DimI = lo.clone();
        blo.extend(window.lo.iter().copied());
        let mut bshape: DimU = shape.clone();
        bshape.extend(win.iter().copied());
        let limits = SparseLimits::get();
        // A first look at a few output cells: a sum whose sampled cells keep
        // well over the limit is not analysed over its whole box.
        if cells > 2 * SCREEN_CELLS {
            let (mut kept, mut seen) = (0usize, 0usize);
            for s in 0..SCREEN_CELLS {
                let o = s * cells / SCREEN_CELLS + cells / (2 * SCREEN_CELLS);
                let mut r = o;
                let mut slo = blo.clone();
                let mut sshape = bshape.clone();
                for d in (0..shape.len()).rev() {
                    sshape[d] = 1;
                    if Some(d) == lane_axis {
                        continue;
                    }
                    slo[d] = lo[d] + (r % shape[d]) as i64;
                    r /= shape[d];
                }
                let sbx = LBox::new(&syms, slo, sshape);
                seen += n_win;
                kept += match self.analyse_terms(body, filter, reduce, &sbx) {
                    Some(an) => an.fates.iter().filter(|f| **f == Fate::Keep).count(),
                    None => n_win,
                };
            }
            if too_dense(kept, seen * SCREEN_MARGIN, limits.max_kept_permille) {
                return None;
            }
        }
        let ebx = LBox::new(&syms, blo, bshape);
        let an = self.analyse_over_reads(body, filter, reduce, &ebx, shape.len())?;
        let n = n_out * n_win;
        let broadcast = n / an.fates.len();
        let kept = an.fates.iter().filter(|f| **f == Fate::Keep).count() * broadcast;
        if kept == n || too_dense(kept, n, limits.max_kept_permille) {
            return None;
        }
        // The guards: per first-zero position, the dropped terms' guard
        // expression.
        let mut positions: Vec<u16> = an
            .fates
            .iter()
            .filter_map(|f| match f {
                Fate::Guarded(p) => Some(*p),
                _ => None,
            })
            .collect();
        positions.sort_unstable();
        positions.dedup();
        if positions.len() > limits.max_guards {
            return None;
        }
        // Each guard's once-per-call list (module docs).
        let mut exprs = Vec::with_capacity(positions.len());
        let mut reads_of = Vec::with_capacity(positions.len());
        for &p in &positions {
            let guard = guard_expr(&an.factors, p as usize);
            let reads = crate::binders::free_names(&guard, crate::binders::Binders::LOOP);
            reads_of.push(
                syms.iter()
                    .map(|c| reads.contains(c))
                    .collect::<Vec<bool>>(),
            );
            exprs.push(guard);
        }
        // A guard that nearly repeats the whole fold is already too costly.
        // Allow one unit per output cell for the listed result's overhead.
        let guard_budget = (n - n_out).saturating_sub(1);
        let lists = listed_once(
            &ebx,
            &an.shape,
            &an.fates,
            &positions,
            &reads_of,
            guard_budget,
        )?;
        let mut guards: Vec<(Expr, TupleList)> = exprs.into_iter().zip(lists).collect();
        let r = self.attempt(|b| {
            let ranges: Vec<(i64, i64)> = lo
                .iter()
                .zip(shape)
                .map(|(&l, &s)| (l, l + s as i64 - 1))
                .collect();
            let list = listed(&ebx, &an.shape, &an.fates, n_out, n_win, shape.len());
            let spec = TupleSpec {
                idx_names: out_names,
                ranges: &ranges,
                body: an.term,
                contract_names: window.names,
                bounds: &[],
                gates: &[],
                reduce,
                filter: an.filter,
                init: reduce.identity(),
            };
            b.tuples_held = b.tuples_held.saturating_add(kept as u64);
            let kept_v = b.lower_tuple_list(&spec, list, lo, shape, combine_op)?;
            // Once per call, whether any dropped term is NaN: each guard
            // summed once over each distinct value of the indices it reads,
            // across every cell.
            let mut any_nan: Option<LV> = None;
            for (guard, any_list) in std::mem::take(&mut guards) {
                b.tuples_held = b.tuples_held.saturating_add(any_list.cols[0].len() as u64);
                let any_spec = TupleSpec {
                    idx_names: &[],
                    ranges: &[],
                    body: &guard,
                    contract_names: &syms,
                    bounds: &[],
                    gates: &[],
                    reduce: ReduceKind::Sum,
                    filter: None,
                    init: 0.0,
                };
                let no_empty = DimI::new();
                let g =
                    b.lower_tuple_list(&any_spec, any_list, &no_empty, &DimU::new(), BinCode::Add)?;
                any_nan = Some(match any_nan {
                    None => g,
                    Some(a) => b.emit_bin(BinCode::Add, a, g)?,
                });
            }
            let Some(any_nan) = any_nan else {
                return Ok(kept_v);
            };
            // Only when one is, the whole box folded as without the pass.
            b.lower_branchy(any_nan, true, |s, some_nan| {
                if some_nan {
                    dense(s)
                } else {
                    Ok(kept_v.clone())
                }
            })
        });
        let v = r.ok()?;
        self.sparse_contractions += 1;
        Some(v)
    }

    /// [`Self::analyse_terms`] over `ebx`, done over the output axes the
    /// deciding known expressions read: the fates are the same along an
    /// output axis none of them reads, so they are found with that axis cut
    /// to its first index. The first `n_outax` axes of `ebx` are the output's.
    fn analyse_over_reads<'e>(
        &self,
        body: &'e Expr,
        filter: Option<&'e Expr>,
        reduce: ReduceKind,
        ebx: &LBox,
        n_outax: usize,
    ) -> Option<Analysis<'e>> {
        let rank = ebx.shape.len();
        let cut_box = |cut: &[bool]| -> DimU {
            (0..rank)
                .map(|d| if cut[d] { 1 } else { ebx.shape[d] })
                .collect()
        };
        let reads_cut = |an: &Analysis<'e>, cut: &[bool]| {
            (0..rank).any(|d| cut[d] && an.reads.contains(&ebx.syms[d]))
        };
        // First every output axis cut, to learn which the known parts read;
        // then only those they do not read.
        let mut cut: Vec<bool> = (0..rank).map(|d| d < n_outax && ebx.shape[d] > 1).collect();
        if !cut.contains(&true) {
            return self.analyse_terms(body, filter, reduce, ebx);
        }
        let mut found = self.analyse_box(
            body,
            filter,
            reduce,
            &LBox::new(ebx.syms, ebx.lo.clone(), cut_box(&cut)),
        )?;
        if reads_cut(&found.0, &cut) {
            for d in 0..rank {
                cut[d] = cut[d] && !found.0.reads.contains(&ebx.syms[d]);
            }
            if !cut.contains(&true) {
                return self.analyse_terms(body, filter, reduce, ebx);
            }
            found = self.analyse_box(
                body,
                filter,
                reduce,
                &LBox::new(ebx.syms, ebx.lo.clone(), cut_box(&cut)),
            )?;
            if reads_cut(&found.0, &cut) {
                return self.analyse_terms(body, filter, reduce, ebx);
            }
        }
        let (an, any) = found;
        any.then_some(an)
    }

    /// Each term's fate over `ebx` (module docs), or `None` when the build
    /// knows nothing that drops a term.
    fn analyse_terms<'e>(
        &self,
        body: &'e Expr,
        filter: Option<&'e Expr>,
        reduce: ReduceKind,
        ebx: &LBox,
    ) -> Option<Analysis<'e>> {
        let (an, any) = self.analyse_box(body, filter, reduce, ebx)?;
        any.then_some(an)
    }

    /// The analysis over `ebx`, and whether it drops any term; `None` when a
    /// contraction of its kind is never listed.
    fn analyse_box<'e>(
        &self,
        body: &'e Expr,
        filter: Option<&'e Expr>,
        reduce: ReduceKind,
        ebx: &LBox,
    ) -> Option<(Analysis<'e>, bool)> {
        let n: usize = ebx.shape.iter().product();
        let mut fates = vec![Fate::Keep; n];
        let mut any = false;
        let mut reads = HashSet::new();
        let mut read = |e: &Expr| reads.extend(free_loop_names(e));
        let mut filter = filter;
        if let Some(f) = filter
            && let Some(mask) = self.known_over_box(f, ebx)
        {
            read(f);
            for (k, fate) in fates.iter_mut().enumerate() {
                if mask.at(k) == 0.0 {
                    *fate = Fate::Drop;
                    any = true;
                }
            }
            filter = None;
        }
        let identity = reduce.identity();
        // Selects whose other operand is the identity, peeled while their
        // conditions are known.
        let mut term = body;
        while let Expr::Operator(op) = term
            && op.op == "ifelse"
            && op.args.len() == 3
            && op.expr.is_none()
        {
            let (keep_when, rest) = if is_literal(&op.args[2], identity) {
                (true, &op.args[1])
            } else if is_literal(&op.args[1], identity) {
                (false, &op.args[2])
            } else {
                break;
            };
            let Some(c) = self.known_over_box(&op.args[0], ebx) else {
                break;
            };
            read(&op.args[0]);
            for (k, fate) in fates.iter_mut().enumerate() {
                if *fate == Fate::Keep && (c.at(k) != 0.0) != keep_when {
                    *fate = Fate::Drop;
                    any = true;
                }
            }
            term = rest;
        }
        let mut factors = Vec::new();
        match reduce {
            ReduceKind::Sum => {
                let mut sp = Vec::new();
                spine(term, Step::First, &mut sp);
                if sp.len() > u16::MAX as usize {
                    return None;
                }
                factors = sp
                    .into_iter()
                    .map(|(step, expr)| Factor {
                        step,
                        expr,
                        known: self.known_over_box(expr, ebx).map(|v| v.dense(n)),
                    })
                    .collect();
                for f in factors.iter().filter(|f| f.known.is_some()) {
                    read(f.expr);
                }
                if factors.iter().any(|f| f.known.is_some()) {
                    for (k, fate) in fates.iter_mut().enumerate() {
                        if *fate == Fate::Keep
                            && let Some(f) = zero_fate(&factors, k)
                        {
                            *fate = f;
                            any = true;
                        }
                    }
                }
            }
            ReduceKind::Product => {
                if let Expr::Operator(op) = term
                    && matches!(op.op.as_str(), "^" | "pow")
                    && op.args.len() == 2
                    && op.expr.is_none()
                    && let Some(e) = self.known_over_box(&op.args[1], ebx)
                    && self.power_base_cannot_fault(&op.args[0], ebx)
                {
                    // Whether the base cannot fault was decided over this box.
                    read(&op.args[0]);
                    read(&op.args[1]);
                    for (k, fate) in fates.iter_mut().enumerate() {
                        if *fate == Fate::Keep && e.at(k) == 0.0 {
                            *fate = Fate::Drop;
                            any = true;
                        }
                    }
                }
            }
            _ => return None,
        }
        Some((
            Analysis {
                term,
                filter,
                shape: ebx.shape.clone(),
                fates,
                factors,
                reads,
            },
            any,
        ))
    }

    /// A known value or a direct state read at statically in-bounds indices.
    fn power_base_cannot_fault(&self, base: &Expr, bx: &LBox) -> bool {
        if self.known_over_box(base, bx).is_some() {
            return true;
        }
        match base {
            Expr::Variable(name) => self
                .state_ix
                .get(name.as_str())
                .is_some_and(|&i| self.state_vars[i].shape.is_empty()),
            Expr::Operator(node) if node.op == "index" => {
                let Some((Expr::Variable(name), subs)) = node.args.split_first() else {
                    return false;
                };
                let Some(&i) = self.state_ix.get(name.as_str()) else {
                    return false;
                };
                let state = &self.state_vars[i];
                subs.len() == state.shape.len()
                    && subs.iter().zip(state.origin.iter().zip(&state.shape)).all(
                        |(sub, (&origin, &len))| {
                            self.known_range(sub, bx).is_some_and(|(lo, hi)| {
                                lo >= origin as f64 && hi <= (origin + len as i64 - 1) as f64
                            })
                        },
                    )
            }
            _ => false,
        }
    }
}

/// The fate of the term at `k` under the product `factors`: `None` to keep
/// it.
fn zero_fate(factors: &[Factor<'_>], k: usize) -> Option<Fate> {
    // The first factor known to be zero that multiplies the product.
    let p = factors
        .iter()
        .position(|f| f.step != Step::Div && f.known.as_ref().is_some_and(|v| v.at(k) == 0.0))?;
    let mut needs_guard = false;
    // Before it: the product's value so far is multiplied by zero, which is
    // NaN when it is infinite or NaN. Known factors alone give a known value.
    let mut before = Some(1.0f64);
    for f in &factors[..p] {
        match (&f.known, before) {
            (Some(v), Some(acc)) => {
                let x = v.at(k);
                before = Some(match f.step {
                    Step::Div => acc / x,
                    _ => acc * x,
                });
            }
            _ => before = None,
        }
    }
    match before {
        Some(acc) if !acc.is_finite() => return None,
        Some(_) => {}
        None => needs_guard = true,
    }
    // After it: a zero times a finite factor, or over a nonzero one that is
    // not NaN, stays zero.
    for f in &factors[p + 1..] {
        match &f.known {
            Some(v) => {
                let x = v.at(k);
                let safe = match f.step {
                    Step::Div => x != 0.0 && !x.is_nan(),
                    _ => x.is_finite(),
                };
                if !safe {
                    return None;
                }
            }
            None => needs_guard = true,
        }
    }
    Some(if needs_guard {
        Fate::Guarded(p as u16)
    } else {
        Fate::Drop
    })
}

/// The guard of the terms whose first known zero is factor `p`: the product
/// before it (as the term folds it) times zero, then each later factor the
/// build does not know, by its own step.
/// The loop symbols `e` reads free.
fn free_loop_names(e: &Expr) -> HashSet<String> {
    crate::binders::free_names(e, crate::binders::Binders::LOOP)
}

fn guard_expr(factors: &[Factor<'_>], p: usize) -> Expr {
    let mut acc: Option<Expr> = None;
    if factors[..p].iter().any(|f| f.known.is_none()) {
        for f in &factors[..p] {
            acc = Some(match (acc, f.step) {
                (None, _) => f.expr.clone(),
                (Some(a), Step::Div) => node("/", vec![a, f.expr.clone()]),
                (Some(a), _) => node("*", vec![a, f.expr.clone()]),
            });
        }
    }
    let mut g = match acc {
        Some(a) => node("*", vec![a, Expr::Number(0.0)]),
        None => Expr::Number(0.0),
    };
    for f in &factors[p + 1..] {
        if f.known.is_none() {
            g = node(
                if f.step == Step::Div { "/" } else { "*" },
                vec![g, f.expr.clone()],
            );
        }
    }
    g
}

/// Gather the kept window positions once per analysed output cell, then
/// repeat those runs over the cut axes in the full box's order.
fn listed(
    ebx: &LBox,
    shape: &[usize],
    fates: &[Fate],
    n_out: usize,
    n_win: usize,
    n_outax: usize,
) -> TupleList {
    let mut kept_rows = Vec::with_capacity(fates.len() / n_win + 1);
    let mut kept_windows = Vec::new();
    kept_rows.push(0);
    for row in fates.chunks_exact(n_win) {
        kept_windows.extend(
            row.iter()
                .enumerate()
                .filter_map(|(w, &f)| (f == Fate::Keep).then_some(w)),
        );
        kept_rows.push(kept_windows.len());
    }
    let rank = ebx.shape.len();
    let mut rows = Vec::with_capacity(n_out + 1);
    rows.push(0u32);
    let mut cols: Vec<Vec<f64>> = vec![Vec::new(); rank];
    let mut idx = DimU::from_elem(0, n_outax);
    for o in 0..n_out {
        let mut r = o;
        for d in (0..n_outax).rev() {
            idx[d] = r % ebx.shape[d];
            r /= ebx.shape[d];
        }
        let mut row = 0;
        for d in 0..n_outax {
            row = row * shape[d] + if shape[d] == 1 { 0 } else { idx[d] };
        }
        let windows = &kept_windows[kept_rows[row]..kept_rows[row + 1]];
        for (d, col) in cols[..n_outax].iter_mut().enumerate() {
            col.resize(
                col.len() + windows.len(),
                (ebx.lo[d] + idx[d] as i64) as f64,
            );
        }
        for &w in windows {
            let mut r = w;
            for d in (n_outax..rank).rev() {
                cols[d].push((ebx.lo[d] + (r % ebx.shape[d]) as i64) as f64);
                r /= ebx.shape[d];
            }
        }
        rows.push(cols[0].len() as u32);
    }
    TupleList { rows, cols }
}

/// Per guard position of `positions`, one run of the tuples of `ebx` whose
/// fate is that position's guard, each distinct value of the symbols its
/// `reads` marks once, in the box's order: a rank-0 tuple list whose columns
/// are every symbol of `ebx`. Deduplicate over the analysis box before
/// expanding the cut axes the guard actually reads. Decline if the expanded
/// tuple count exceeds the budget, before building any coordinate columns.
fn listed_once(
    ebx: &LBox,
    shape: &[usize],
    fates: &[Fate],
    positions: &[u16],
    reads: &[Vec<bool>],
    guard_budget: usize,
) -> Option<Vec<TupleList>> {
    if positions.is_empty() {
        return Some(Vec::new());
    }
    let rank = ebx.shape.len();
    let mut seen: Vec<Vec<bool>> = reads
        .iter()
        .map(|read| {
            let n: usize = (0..rank).filter(|&d| read[d]).map(|d| shape[d]).product();
            vec![false; n]
        })
        .collect();
    let strides = rm_strides(&ebx.shape);
    let broadcasts: Vec<Vec<_>> = reads
        .iter()
        .map(|read| {
            (0..rank)
                .filter(|&d| read[d] && shape[d] != ebx.shape[d])
                .map(|d| (strides[d] as usize, ebx.shape[d]))
                .collect()
        })
        .collect();
    let mut bases = vec![Vec::new(); positions.len()];
    let mut idx = vec![0usize; rank];
    for f in fates {
        if let Fate::Guarded(p) = f {
            let g = positions.binary_search(p).expect("a listed position");
            let mut key = 0usize;
            for d in (0..rank).filter(|&d| reads[g][d]) {
                key = key * shape[d] + idx[d];
            }
            if !std::mem::replace(&mut seen[g][key], true) {
                bases[g].push((0..rank).map(|d| idx[d] * strides[d] as usize).sum());
            }
        }
        // The next position of the analysis box, row-major.
        for d in (0..rank).rev() {
            idx[d] += 1;
            if idx[d] < shape[d] {
                break;
            }
            idx[d] = 0;
        }
    }
    let counts: Vec<usize> = bases
        .iter()
        .zip(&broadcasts)
        .map(|(bases, axes)| bases.len() * axes.iter().map(|&(_, len)| len).product::<usize>())
        .collect();
    if counts.iter().sum::<usize>() > guard_budget {
        return None;
    }
    let lists = bases
        .iter()
        .zip(&broadcasts)
        .zip(counts)
        .map(|((bases, axes), count)| {
            let mut cols: Vec<_> = (0..rank).map(|_| Vec::with_capacity(count)).collect();
            broadcast_guard(bases, axes, 0, &mut |mut r| {
                for d in (0..rank).rev() {
                    cols[d].push((ebx.lo[d] + (r % ebx.shape[d]) as i64) as f64);
                    r /= ebx.shape[d];
                }
            });
            TupleList {
                rows: vec![0, count as u32],
                cols,
            }
        })
        .collect();
    Some(lists)
}

/// Expand sorted full-box positions on the guard's cut axes. Group by the
/// prefix before each expanded axis so the first representatives stay in
/// full-box row-major order, even when cut and retained axes interleave.
fn broadcast_guard(
    bases: &[usize],
    axes: &[(usize, usize)],
    offset: usize,
    push: &mut impl FnMut(usize),
) {
    if let Some((&(stride, len), rest)) = axes.split_first() {
        let block = stride * len;
        for group in bases.chunk_by(|a, b| a / block == b / block) {
            for i in 0..len {
                broadcast_guard(group, rest, offset + i * stride, push);
            }
        }
    } else {
        for &base in bases {
            push(base + offset);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expanded_density_products_can_exceed_u32() {
        assert!(!too_dense(432_000, 144_000_000, 30));
        assert!(too_dense(4_320_001, 144_000_000, 30));
    }

    #[test]
    fn sparse_fates_stay_compressed_until_tuple_listing() {
        const N: usize = 512;
        let inputs = ForcingInputs {
            shapes: Default::default(),
            unsized_: Default::default(),
            discrete: &HashSet::new(),
        };
        let vars = IndexMap::from([(
            "u".into(),
            VarShape {
                shape: vec![N],
                origin: vec![1],
                flat_offset: 0,
            },
        )]);
        let consts = ConstArrayScope::default();
        let builder = TapeBuilder::new(&vars, &[], Default::default(), &consts, &inputs);
        let syms = ["i".into(), "j".into()];
        let bx = LBox::new(
            &syms,
            [1, 1].into_iter().collect(),
            [N, N].into_iter().collect(),
        );
        let filter = node("==", vec![Expr::Variable("j".into()), Expr::Integer(2)]);
        let body = node(
            "index",
            vec![Expr::Variable("u".into()), Expr::Variable("i".into())],
        );
        let an = builder
            .analyse_over_reads(&body, Some(&filter), ReduceKind::Sum, &bx, 1)
            .unwrap();
        assert_eq!(an.fates.len(), N);
        let list = listed(&bx, &an.shape, &an.fates, N, N, 1);
        assert_eq!(list.rows, (0..=N as u32).collect::<Vec<_>>());
        assert_eq!(list.cols[0], (1..=N).map(|i| i as f64).collect::<Vec<_>>());
        assert_eq!(list.cols[1], vec![2.0; N]);
    }

    #[test]
    fn guard_budget_counts_broadcasts_after_deduplication() {
        const N: usize = 1024;
        let syms = ["i".into(), "j".into()];
        let bx = LBox::new(
            &syms,
            [1, 1].into_iter().collect(),
            [N, N].into_iter().collect(),
        );
        let fates = vec![Fate::Guarded(0); N];
        // The guard of 0 * (x[i] / y[j]) reads both axes, even though the
        // same fate holds for every i. Its expanded list fills the box.
        assert!(
            listed_once(
                &bx,
                &[1, N],
                &fates,
                &[0],
                &[vec![true, true]],
                N * N - N - 1
            )
            .is_none()
        );
        // A guard reading only i has one base after deduplication, so its
        // broadcast fits a budget of exactly N tuples.
        let lists = listed_once(&bx, &[1, N], &fates, &[0], &[vec![true, false]], N).unwrap();
        assert_eq!(lists[0].rows, [0, N as u32]);
        assert_eq!(
            lists[0].cols[0],
            (1..=N).map(|i| i as f64).collect::<Vec<_>>()
        );
        assert_eq!(lists[0].cols[1], vec![1.0; N]);
    }
}
