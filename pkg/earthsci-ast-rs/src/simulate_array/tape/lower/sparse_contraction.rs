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
//! - a product's term `x ^ e` with `e` known to be zero is exactly one, NaN
//!   `x` included (the power kernel's `pow(x, 0) = 1`).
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
//! call the guard is first summed once over each distinct value of the
//! indices it reads, across all cells; only when that sum is NaN (a jump, as
//! a scalar `ifelse` takes) is it summed per output cell, once per distinct
//! value of the contracted indices it reads, and the result is
//! `kept + guard`. A result that is NaN stays NaN; which NaN it is (its sign
//! and payload) is not kept.
//!
//! A minimum or maximum is not listed (a NaN term decides it), nor a fold
//! from the top of its window, nor a box larger than the analysis evaluates.

use super::known::{KNOWN_MAX_ELEMS, KnownBox};
use super::tuples::{TupleList, TupleSpec};
use super::*;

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

impl SparseLimits {
    pub(super) fn get() -> SparseLimits {
        static LIMITS: std::sync::OnceLock<SparseLimits> = std::sync::OnceLock::new();
        *LIMITS.get_or_init(|| {
            let num = |k: &str, d: usize| {
                std::env::var(k)
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(d)
            };
            SparseLimits {
                max_kept_permille: num("ESS_SPARSE_CONTRACTION_MAX_KEPT_PERMILLE", 500),
                max_guards: num("ESS_SPARSE_CONTRACTION_MAX_GUARDS", 4),
            }
        })
    }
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
/// tuple's fate over the box (output cells by tuples, row-major).
struct Analysis<'e> {
    term: &'e Expr,
    /// The filter the kept tuples still test (one the build does not know).
    filter: Option<&'e Expr>,
    fates: Vec<Fate>,
    factors: Vec<Factor<'e>>,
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

/// The free names `e` reads (variables, and index subscripts).
fn free_names(e: &Expr, out: &mut Vec<String>) {
    match e {
        Expr::Variable(v) => {
            if !out.contains(v) {
                out.push(v.clone());
            }
        }
        Expr::Operator(n) => {
            for a in &n.args {
                free_names(a, out);
            }
            if let Some(b) = &n.expr {
                free_names(b, out);
            }
        }
        _ => {}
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
        if n_win == 0 || n_out.checked_mul(n_win)? > KNOWN_MAX_ELEMS {
            return None;
        }
        let mut syms: Vec<String> = out_names.to_vec();
        syms.extend(window.names.iter().cloned());
        let mut blo: DimI = lo.clone();
        blo.extend(window.lo.iter().copied());
        let mut bshape: DimU = shape.clone();
        bshape.extend(win.iter().copied());
        let ebx = LBox::new(&syms, blo, bshape);
        let an = self.analyse_terms(body, filter, reduce, &ebx)?;
        let n = n_out * n_win;
        let kept = an.fates.iter().filter(|f| **f == Fate::Keep).count();
        let limits = SparseLimits::get();
        if kept == n || kept * 1000 > n * limits.max_kept_permille {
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
        let r = self.attempt(|b| {
            let ranges: Vec<(i64, i64)> = lo
                .iter()
                .zip(shape)
                .map(|(&l, &s)| (l, l + s as i64 - 1))
                .collect();
            let n_o = shape.len();
            let list = listed(&ebx, n_o, n_out, n_win, |k| an.fates[k] == Fate::Keep, None);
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
            let mut acc = b.lower_tuple_list(&spec, list, lo, shape, combine_op)?;
            for &p in &positions {
                let guard = guard_expr(&an.factors, p as usize);
                let mut reads = Vec::new();
                free_names(&guard, &mut reads);
                let guarded = |k: usize| an.fates[k] == Fate::Guarded(p);
                // First, once per call, whether any of these dropped terms is
                // NaN: the guard summed once over each distinct value of the
                // indices it reads, across every cell.
                let all_read: Vec<bool> = syms.iter().map(|c| reads.contains(c)).collect();
                let any_list = listed_once(&ebx, guarded, &all_read);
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
                let any_nan =
                    b.lower_tuple_list(&any_spec, any_list, &no_empty, &DimU::new(), BinCode::Add)?;
                // Only then, cell by cell: `+0` where none of a cell's dropped
                // terms is NaN, NaN where one is.
                let read: Vec<bool> = window.names.iter().map(|c| reads.contains(c)).collect();
                let g = b.lower_branchy(any_nan, true, |s, some_nan| {
                    if !some_nan {
                        return Ok(LV::Lit(0.0));
                    }
                    let list = listed(&ebx, n_o, n_out, n_win, guarded, Some(&read));
                    s.tuples_held = s.tuples_held.saturating_add(list.cols[0].len() as u64);
                    let spec = TupleSpec {
                        body: &guard,
                        filter: None,
                        ..spec
                    };
                    s.lower_tuple_list(&spec, list, lo, shape, BinCode::Add)
                })?;
                acc = b.emit_bin(BinCode::Add, acc, g)?;
            }
            Ok(acc)
        });
        let v = r.ok()?;
        self.sparse_contractions += 1;
        Some(v)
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
        let n: usize = ebx.shape.iter().product();
        let mut fates = vec![Fate::Keep; n];
        let mut any = false;
        let mut filter = filter;
        if let Some(f) = filter
            && let Some(mask) = self.known_over_box(f, ebx)
        {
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
        while let Expr::Operator(nd) = term
            && nd.op == "ifelse"
            && nd.args.len() == 3
            && nd.expr.is_none()
        {
            let (keep_when, rest) = if is_literal(&nd.args[2], identity) {
                (true, &nd.args[1])
            } else if is_literal(&nd.args[1], identity) {
                (false, &nd.args[2])
            } else {
                break;
            };
            let Some(c) = self.known_over_box(&nd.args[0], ebx) else {
                break;
            };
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
                        known: self.known_over_box(expr, ebx),
                    })
                    .collect();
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
                if let Expr::Operator(nd) = term
                    && matches!(nd.op.as_str(), "^" | "pow")
                    && nd.args.len() == 2
                    && nd.expr.is_none()
                    && let Some(e) = self.known_over_box(&nd.args[1], ebx)
                {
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
        any.then_some(Analysis {
            term,
            filter,
            fates,
            factors,
        })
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

/// The tuple list of the tuples `keep` admits over `ebx` (output cells by
/// tuples, row-major; its first `n_o` axes the output's), per output cell in
/// the box's order. With `read`, a cell lists a tuple only once per distinct
/// value of the contracted symbols `read` marks.
fn listed(
    ebx: &LBox,
    n_o: usize,
    n_out: usize,
    n_win: usize,
    keep: impl Fn(usize) -> bool,
    read: Option<&[bool]>,
) -> TupleList {
    let nd = ebx.shape.len();
    let mut rows = Vec::with_capacity(n_out + 1);
    rows.push(0u32);
    let mut cols: Vec<Vec<f64>> = vec![Vec::new(); nd];
    let mut seen: std::collections::HashSet<Vec<i64>> = Default::default();
    let mut idx = vec![0i64; nd];
    for o in 0..n_out {
        seen.clear();
        for t in 0..n_win {
            let k = o * n_win + t;
            if !keep(k) {
                continue;
            }
            // The box position of `k`, row-major.
            let mut r = k;
            for d in (0..nd).rev() {
                idx[d] = ebx.lo[d] + (r % ebx.shape[d]) as i64;
                r /= ebx.shape[d];
            }
            if let Some(read) = read {
                let key: Vec<i64> = (0..nd - n_o)
                    .filter(|&c| read[c])
                    .map(|c| idx[n_o + c])
                    .collect();
                if !seen.insert(key) {
                    continue;
                }
            }
            for d in 0..nd {
                cols[d].push(idx[d] as f64);
            }
        }
        rows.push(cols[0].len() as u32);
    }
    TupleList { rows, cols }
}

/// One run of the tuples `keep` admits over `ebx`, each distinct value of the
/// symbols `read` marks once, in the box's order: a rank-0 tuple list whose
/// columns are every symbol of `ebx`.
fn listed_once(ebx: &LBox, keep: impl Fn(usize) -> bool, read: &[bool]) -> TupleList {
    let nd = ebx.shape.len();
    let n: usize = ebx.shape.iter().product();
    let mut cols: Vec<Vec<f64>> = vec![Vec::new(); nd];
    let mut seen: std::collections::HashSet<Vec<i64>> = Default::default();
    let mut idx = vec![0i64; nd];
    for k in (0..n).filter(|&k| keep(k)) {
        let mut r = k;
        for d in (0..nd).rev() {
            idx[d] = ebx.lo[d] + (r % ebx.shape[d]) as i64;
            r /= ebx.shape[d];
        }
        let key: Vec<i64> = (0..nd).filter(|&d| read[d]).map(|d| idx[d]).collect();
        if seen.insert(key) {
            for d in 0..nd {
                cols[d].push(idx[d] as f64);
            }
        }
    }
    let m = cols[0].len() as u32;
    TupleList {
        rows: vec![0, m],
        cols,
    }
}
