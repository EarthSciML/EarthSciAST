//! The short fixed pattern: a contraction whose terms that count are a few
//! per output cell, at positions known when the program is built.
//!
//! The rule, for any executor: *where the build knows that at most
//! [`MAX_TERMS`] terms per output cell of a sum (or product) can differ from
//! the reduction's identity, and which ones depends on one output axis
//! alone, the fold becomes that many elementwise terms, each reading its
//! contracted position from a table over that axis.* An ion-pairing sum
//! `sum_i cation[e, i] * x[k, i]` with one nonzero per row of `cation`
//! becomes `0 + cation[e, p[e]] * x[k, p[e]]`.
//!
//! It is the same decision as [`super::sparse_contraction`]'s (which terms
//! count, and the guard for a dropped `0 * u` that is NaN), with another
//! form of the kept terms. The tuple list names every kept term's source
//! element and pays one table read per operand and term; here the position
//! table is an axis's rearrangement, part of an ordinary gather over the
//! whole box, so the other axes (the cells) stay contiguous and the shapes
//! stay fixed.
//!
//! Where every output cell keeps the same terms, any number of them up to
//! half the window, the fold stays a fold: its window becomes the kept
//! positions, and a contracted index is read from a table over them
//! (`sum_e nu[e] * x[k, e] * m[a, e]` with ten nonzero `nu`).
//!
//! An output cell with fewer terms than the longest is filled up with terms
//! the analysis dropped for it: each folds to exactly nothing, or is a NaN
//! the guard sees anyway. Terms keep the oracle's order, so every finite and
//! infinite result keeps its bits.

use super::sparse_contraction::{Analysis, Fate};
use super::*;

/// The most terms per output cell the form is used for.
pub(super) const MAX_TERMS: usize = 4;

/// The window positions (flat, row-major) each output position along `axis`
/// folds, `terms` of them.
pub(super) struct Pattern {
    /// The output axis the choice reads, or none (the same terms everywhere).
    pub(super) axis: Option<usize>,
    terms: usize,
    /// Whether some position folds a dropped term to fill up.
    pub(super) filled: bool,
    /// Whether the terms, too many to write out, are folded over a window
    /// that holds them alone ([`TapeBuilder::lower_short_window`]).
    pub(super) shortens: bool,
    /// `terms` positions per position along `axis`, in the oracle's order.
    at: Vec<usize>,
}

/// The name a position table is known by in the lowered term: no document
/// name starts with it.
const TABLE: &str = "\u{1}pattern";

impl Pattern {
    /// The pattern of an analysis over an output box of `n_out_axes` axes and
    /// a window of `n_win` positions, or `None` when it is not a short one.
    pub(super) fn of(an: &Analysis<'_>, n_out_axes: usize, n_win: usize) -> Option<Pattern> {
        if an.filter.is_some() || an.filtered {
            return None;
        }
        // Rows that all keep the same terms are one, whatever axes the
        // known factors read.
        let first = an.fates.get(..n_win)?;
        let fates = if an.fates.chunks_exact(n_win).all(|row| row == first) {
            first
        } else {
            &an.fates[..]
        };
        let mut read = (0..n_out_axes).filter(|&d| fates.len() > n_win && an.shape[d] != 1);
        let axis = read.next();
        if read.next().is_some() {
            return None;
        }
        let kept = |row: &[Fate]| row.iter().filter(|f| **f == Fate::Keep).count();
        let terms = fates.chunks_exact(n_win).map(kept).max()?;
        let shortens = terms > MAX_TERMS;
        if terms == 0 || 2 * terms > n_win || (shortens && axis.is_some()) {
            return None;
        }
        let mut at = Vec::with_capacity(terms * fates.len() / n_win);
        let mut filled = false;
        for row in fates.chunks_exact(n_win) {
            let mut fill = terms - kept(row);
            filled |= fill > 0;
            let from = at.len();
            for (w, f) in row.iter().enumerate() {
                if *f == Fate::Keep {
                    at.push(w);
                } else if fill > 0 {
                    fill -= 1;
                    at.push(w);
                }
            }
            debug_assert_eq!(at.len() - from, terms);
        }
        Some(Pattern {
            axis,
            terms,
            filled,
            shortens,
            at,
        })
    }
}

impl TapeBuilder<'_> {
    /// The contraction of `body` over the output box (`syms`, `lo`, `shape`)
    /// and `window`, folded over `pattern`'s terms.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lower_pattern(
        &mut self,
        pattern: &Pattern,
        syms: &[String],
        lo: &DimI,
        shape: &DimU,
        window: &ContractWindow,
        body: &Expr,
        identity: f64,
        combine_op: BinCode,
    ) -> LResult<LV> {
        let notes = self.fault.notes;
        let nc = window.names.len();
        let bx = LBox::new(syms, lo.clone(), shape.clone());
        let mut acc = self.emit_fill(&LV::Lit(identity), shape, lo, Cadence::Const);
        for j in 0..pattern.terms {
            // The window index of every contracted name, along the axis.
            let mut cols: Vec<Vec<i64>> = vec![Vec::new(); nc];
            for at in pattern.at.iter().skip(j).step_by(pattern.terms) {
                let mut r = *at;
                for d in (0..nc).rev() {
                    let n = (window.hi[d] - window.lo[d] + 1) as usize;
                    cols[d].push(window.lo[d] + (r % n) as i64);
                    r /= n;
                }
            }
            let mut fixed: HashMap<String, Expr> = HashMap::new();
            for (name, col) in window.names.iter().zip(cols) {
                let e = match pattern.axis {
                    Some(a) if col.iter().any(|&c| c != col[0]) => {
                        self.position_table(col, &syms[a], lo[a])?
                    }
                    _ => Expr::Integer(col[0]),
                };
                fixed.insert(name.clone(), e);
            }
            let term = crate::operator_refs::substitute_params(body, &fixed);
            // Fresh nodes: their addresses key this scope's value numbering.
            self.held_exprs.push(term.clone());
            self.push_scope();
            let t = self.lower_expr(&term, &bx);
            self.pop_scope();
            let t = self.fit_term(t?, shape, lo, "a short pattern's term", "its box")?;
            acc = self.emit_bin(combine_op, acc, t)?;
        }
        if self.fault.notes != notes {
            bail_tape!("fault: a fail-closed fault inside a short pattern's term");
        }
        Ok(acc)
    }

    /// The contraction of `body` over the window of `pattern`'s kept terms,
    /// lowered by `dense` as any window is.
    pub(super) fn lower_short_window(
        &mut self,
        pattern: &Pattern,
        window: &ContractWindow,
        body: &Expr,
        dense: &mut dyn FnMut(&mut Self, &ContractWindow, &Expr) -> LResult<LV>,
    ) -> LResult<LV> {
        let notes = self.fault.notes;
        let nc = window.names.len();
        let term = self.at_window_positions(body, &pattern.at, window)?;
        // Fresh nodes: their addresses key the fold's value numbering.
        self.held_exprs.push(term.clone());
        let kept = ContractWindow {
            names: &window.names[nc - 1..],
            lo: &[1],
            hi: &[pattern.terms as i64],
        };
        let v = dense(self, &kept, &term)?;
        if self.fault.notes != notes {
            bail_tape!("fault: a fail-closed fault inside a shortened window's term");
        }
        Ok(v)
    }

    /// `body` with every contracted name read from a table over the window
    /// positions `at`, which the last name now counts from 1.
    fn at_window_positions(
        &mut self,
        body: &Expr,
        at: &[usize],
        window: &ContractWindow,
    ) -> LResult<Expr> {
        let last = &window.names[window.names.len() - 1];
        let mut fixed: HashMap<String, Expr> = HashMap::new();
        let mut stride = 1;
        for d in (0..window.names.len()).rev() {
            let n = (window.hi[d] - window.lo[d] + 1) as usize;
            let col: Vec<i64> = (at.iter())
                .map(|&w| window.lo[d] + (w / stride % n) as i64)
                .collect();
            stride *= n;
            let e = self.position_table(col, last, 1)?;
            fixed.insert(window.names[d].clone(), e);
        }
        Ok(crate::operator_refs::substitute_params(body, &fixed))
    }

    /// The sum of `guards`, each over the window positions beside it, per
    /// output cell: `+0`, or NaN where one of them is. Computed over the output
    /// axes the guards read and repeated along the others.
    pub(super) fn zero_or_nan_per_cell(
        &mut self,
        guards: Vec<(Expr, Vec<usize>)>,
        syms: &[String],
        lo: &DimI,
        shape: &DimU,
        window: &ContractWindow,
    ) -> LResult<LV> {
        let notes = self.fault.notes;
        let free = |e: &Expr| crate::binders::free_names(e, crate::binders::Binders::LOOP);
        let mut total: Option<Expr> = None;
        for (guard, at) in guards {
            let names = free(&guard);
            let e = if window.names.iter().any(|n| names.contains(n)) {
                let last = window.names[window.names.len() - 1].clone();
                let expr = self.at_window_positions(&guard, &at, window)?;
                Expr::Operator(Arc::new(ExpressionNode {
                    op: "faq".to_string(),
                    output_idx: Some(Vec::new()),
                    ranges: Some(HashMap::from([(
                        last,
                        crate::types::RangeSpec::Interval([1, at.len() as i64]),
                    )])),
                    reduce: Some("+".to_string()),
                    expr: Some(Box::new(expr)),
                    ..Default::default()
                }))
            } else {
                guard
            };
            total = Some(match total {
                None => e,
                Some(t) => node("+", vec![t, e]),
            });
        }
        let total = total.unwrap_or(Expr::Number(0.0));
        let names = free(&total);
        let keep: Vec<usize> = (0..syms.len())
            .filter(|&a| names.contains(&syms[a]))
            .collect();
        let sub_syms: Vec<String> = keep.iter().map(|&a| syms[a].clone()).collect();
        let sub_lo: DimI = keep.iter().map(|&a| lo[a]).collect();
        let sub_shape: DimU = keep.iter().map(|&a| shape[a]).collect();
        let bx = LBox::new(&sub_syms, sub_lo.clone(), sub_shape.clone());
        // Fresh nodes: their addresses key this scope's value numbering.
        self.held_exprs.push(total.clone());
        // The guards' own zeros are not terms to drop.
        let passes = self.passes;
        self.passes = (passes.with("sparse_contraction", false)).expect("a pass's name");
        self.push_scope();
        let v = self.lower_expr(&total, &bx);
        self.pop_scope();
        self.passes = passes;
        let v = v?;
        if self.fault.notes != notes {
            bail_tape!("fault: a fail-closed fault inside a dropped term's guard");
        }
        if keep.is_empty() {
            return Ok(v);
        }
        let v = self.fit_term(v, &sub_shape, &sub_lo, "a dropped term's guard", "its box")?;
        if keep.len() == syms.len() {
            return Ok(v);
        }
        let mapped = (0..syms.len()).map(|a| keep.contains(&a)).collect();
        let segs = shape
            .iter()
            .map(|&n| SmallVec::from_elem((0, n, 0), 1))
            .collect();
        let src: Vec<usize> = (0..keep.len()).collect();
        Ok(self.emit_gather(&v, SmallVec::new(), &src, mapped, segs, shape, lo))
    }

    /// `values[sym - lo]` as an expression: a read of a build-time table.
    fn position_table(&mut self, values: Vec<i64>, sym: &str, lo: i64) -> LResult<Expr> {
        let shape: DimU = DimU::from_elem(values.len(), 1);
        let vals = Arc::new(values.iter().map(|&v| v as f64).collect::<Vec<_>>());
        let slot = self.emit_const_data(&shape, &DimI::from_elem(1, 1), vals, true)?;
        let name = format!("{TABLE}{slot}");
        self.obs_defined
            .insert(name.clone(), ObsVal::Taped(LV::Arr(slot)));
        let at = if lo == 1 {
            Expr::Variable(sym.to_string())
        } else {
            node(
                "+",
                vec![Expr::Variable(sym.to_string()), Expr::Integer(1 - lo)],
            )
        };
        Ok(node("index", vec![Expr::Variable(name), at]))
    }

    /// Whether `e` reads a position table.
    fn reads_position_table(e: &Expr) -> bool {
        match e {
            Expr::Variable(v) => v.starts_with(TABLE),
            Expr::Operator(n) => {
                let mut any = false;
                n.for_each_child(&mut |c| any = any || Self::reads_position_table(c));
                any
            }
            _ => false,
        }
    }

    /// The subscript `e` as a position table over one axis of `bx`: the axis
    /// and the subscript at each of its positions.
    pub(super) fn table_subscript(&self, e: &Expr, bx: &LBox) -> Option<(usize, Vec<i64>)> {
        let Expr::Operator(n) = e else { return None };
        let table = matches!(n.args.first(), Some(Expr::Variable(v)) if v.starts_with(TABLE));
        if n.op != "index" || !table {
            return None;
        }
        let names = crate::binders::free_names(e, crate::binders::Binders::LOOP);
        let axis = (0..bx.syms.len()).find(|&a| names.contains(&bx.syms[a]))?;
        let mut one = bx.shape.clone();
        for (d, n) in one.iter_mut().enumerate() {
            if d != axis {
                *n = 1;
            }
        }
        let line = LBox::new(bx.syms, bx.lo.clone(), one);
        let v = self.known_over_box(e, &line)?;
        Some((axis, (0..bx.shape[axis]).map(|k| v.at(k) as i64).collect()))
    }

    /// The read `node` of a build-time array at a position table, as the
    /// array of its values over the axes it reads, broadcast over `bx`.
    pub(super) fn lower_known_table_read(
        &mut self,
        node: &Arc<ExpressionNode>,
        bx: &LBox,
    ) -> LResult<Option<LV>> {
        if bx.shape.is_empty() || !node.args[1..].iter().any(Self::reads_position_table) {
            return Ok(None);
        }
        let e = Expr::Operator(node.clone());
        let names = crate::binders::free_names(&e, crate::binders::Binders::LOOP);
        let rank = bx.shape.len();
        let reads: Vec<bool> = (0..rank).map(|d| names.contains(&bx.syms[d])).collect();
        let cut: DimU = (0..rank)
            .map(|d| if reads[d] { bx.shape[d] } else { 1 })
            .collect();
        let cbx = LBox {
            syms: bx.syms,
            lo: bx.lo.clone(),
            shape: cut.clone(),
            cnames: bx.cnames,
            cvals: bx.cvals.clone(),
            tuple: 0,
            visit: SmallVec::new(),
        };
        let n: usize = cut.iter().product();
        let Some(v) = self.known_over_box(&e, &cbx) else {
            return Ok(None);
        };
        let vals: Vec<f64> = (0..n).map(|k| v.at(k)).collect();
        if vals.iter().all(|x| x.to_bits() == vals[0].to_bits()) {
            return Ok(Some(LV::Lit(vals[0])));
        }
        let src = LV::Arr(self.emit_const_data(&cut, &bx.lo, Arc::new(vals), true)?);
        if cut == bx.shape {
            return Ok(Some(src));
        }
        let fixed = (0..rank).filter(|&d| !reads[d]).map(|d| (d, 0)).collect();
        let mapped: SmallVec<[usize; 4]> = (0..rank).filter(|&d| reads[d]).collect();
        let segs = bx
            .shape
            .iter()
            .map(|&n| SmallVec::from_elem((0, n, 0), 1))
            .collect();
        let flags = reads.iter().copied().collect();
        Ok(Some(self.emit_gather(
            &src, fixed, &mapped, flags, segs, &bx.shape, &bx.lo,
        )))
    }
}

/// The copy segments of an axis read at the subscripts `at` of a source axis
/// of `n` elements from `origin`: one per run of consecutive positions, none
/// where a subscript leaves the source (the zero ghost).
pub(crate) fn table_segs(
    at: &[i64],
    origin: i64,
    n: usize,
) -> SmallVec<[(usize, usize, usize); 2]> {
    let mut segs: SmallVec<[(usize, usize, usize); 2]> = SmallVec::new();
    for (k, &s) in at.iter().enumerate() {
        let p = s - origin;
        if p < 0 || p >= n as i64 {
            continue;
        }
        let p = p as usize;
        match segs.last_mut() {
            Some((o, len, from)) if *o + *len == k && *from + *len == p => *len += 1,
            _ => segs.push((k, 1, p)),
        }
    }
    segs
}

fn node(op: &str, args: Vec<Expr>) -> Expr {
    Expr::Operator(Arc::new(ExpressionNode {
        op: op.to_string(),
        args,
        ..Default::default()
    }))
}
