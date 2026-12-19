//! The `static_select` pass: a select whose condition the build knows.
//!
//! An `ifelse` over a box whose condition reads only what is fixed when the
//! program is built ([`TapeBuilder::known_over_box`]: indices, literals,
//! arrays the build knows) is decided here, element by element, instead of at
//! every call. A condition that is the same for every element of the box
//! lowers only the operand it takes. Otherwise the box is cut into a few
//! boxes on which the condition is uniform, a chain of such selects (an
//! operand that is itself an `ifelse` whose condition the build knows) is
//! followed into its own pieces, and each piece's operand is lowered over
//! that piece alone; one [`Instr::Assemble`] writes the pieces into the
//! result.
//!
//! Every element is computed by the operand the select would have taken,
//! with the same instructions, so every value keeps its bits. The operand an
//! element does not take is not computed there, which is also what the
//! oracle does: a fault it would raise there is not raised, as the select's
//! lazily evaluated operands already ensure.
//!
//! A select is cut only when the pieces are few ([`StaticSelectLimits`]); a
//! piece that cannot be lowered on its own box (a whole-array read, a fault
//! behind a condition over a larger box) leaves the select to the general
//! lowering.

use super::known::KnownBox;
use super::*;

/// The bounds of the `static_select` pass (tuning values, not switches).
#[derive(Clone, Copy, Debug)]
pub(super) struct StaticSelectLimits {
    /// The most pieces one select (with the chain it heads) is cut into.
    pub(super) max_pieces: usize,
    /// The fewest elements per piece, on average, worth an instruction of
    /// their own: below it the select keeps its general lowering.
    pub(super) min_elems_per_piece: usize,
}

impl StaticSelectLimits {
    pub(super) fn get() -> StaticSelectLimits {
        static LIMITS: std::sync::OnceLock<StaticSelectLimits> = std::sync::OnceLock::new();
        *LIMITS.get_or_init(|| {
            let num = |k: &str, d: usize| {
                std::env::var(k)
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(d)
            };
            StaticSelectLimits {
                max_pieces: num("ESS_STATIC_SELECT_MAX_PIECES", 32),
                min_elems_per_piece: num("ESS_STATIC_SELECT_MIN_ELEMS", 0),
            }
        })
    }
}

/// One piece: an operand and the box (origin, shape) it is lowered over.
struct Piece<'e> {
    expr: &'e Expr,
    lo: DimI,
    shape: DimU,
}

impl TapeBuilder<'_> {
    /// The `static_select` lowering of the `ifelse` `node` over `bx`, or
    /// `None` when the pass does not apply (module docs).
    pub(super) fn try_static_select(
        &mut self,
        node: &Arc<ExpressionNode>,
        bx: &LBox,
    ) -> LResult<Option<LV>> {
        if !self.passes.on(Pass::StaticSelect)
            || bx.tuple != 0
            || bx.syms.is_empty()
            || bx.shape.len() != bx.syms.len()
            || self.rule.sweep.is_some()
        {
            return Ok(None);
        }
        let Some(cond) = self.known_over_box(&node.args[0], bx) else {
            return Ok(None);
        };
        let n: usize = bx.shape.iter().product();
        if n == 0 {
            return Ok(None);
        }
        // Uniform: only the operand every element takes.
        let first = cond.at(0) != 0.0;
        if (1..n).all(|k| (cond.at(k) != 0.0) == first) {
            self.static_selects += 1;
            let arm = &node.args[if first { 1 } else { 2 }];
            return self.lower_expr(arm, bx).map(Some);
        }
        let limits = StaticSelectLimits::get();
        let mut pieces = Vec::new();
        if !self.collect_pieces(
            node,
            &cond,
            &bx.lo,
            &bx.shape,
            bx,
            &mut pieces,
            limits.max_pieces,
        ) {
            return Ok(None);
        }
        if pieces.len() > limits.max_pieces
            || n < limits.min_elems_per_piece.saturating_mul(pieces.len())
        {
            return Ok(None);
        }
        match self.attempt(|b| b.lower_pieces(&pieces, bx)) {
            Ok(v) => {
                self.static_selects += 1;
                Ok(Some(v))
            }
            Err(_) => Ok(None),
        }
    }

    /// Cut the box `(lo, shape)` (inside `bx`) where the condition `cond`
    /// (known over it, row-major) is uniform, and add each part's operand to
    /// `pieces`, following an operand that is itself an `ifelse` with a
    /// known condition into its own parts. `false` when more than `max`
    /// pieces would be needed.
    #[allow(clippy::too_many_arguments)]
    fn collect_pieces<'e>(
        &self,
        node: &'e ExpressionNode,
        cond: &KnownBox,
        lo: &DimI,
        shape: &DimU,
        bx: &LBox,
        pieces: &mut Vec<Piece<'e>>,
        max: usize,
    ) -> bool {
        let Some(parts) = uniform_boxes(cond, shape, max) else {
            return false;
        };
        for (off, sub_shape, taken) in parts {
            let sub_lo: DimI = lo.iter().zip(&off).map(|(&l, &o)| l + o as i64).collect();
            let arm = &node.args[if taken { 1 } else { 2 }];
            if let Expr::Operator(inner) = arm
                && inner.op == "ifelse"
                && inner.args.len() == 3
                && inner.expr.is_none()
            {
                let sub = LBox {
                    syms: bx.syms,
                    lo: sub_lo.clone(),
                    shape: sub_shape.clone(),
                    cnames: bx.cnames,
                    cvals: bx.cvals.clone(),
                    tuple: 0,
                    visit: SmallVec::new(),
                };
                if let Some(c) = self.known_over_box(&inner.args[0], &sub) {
                    if !self.collect_pieces(inner, &c, &sub_lo, &sub_shape, bx, pieces, max) {
                        return false;
                    }
                    continue;
                }
            }
            pieces.push(Piece {
                expr: arm,
                lo: sub_lo,
                shape: sub_shape,
            });
            if pieces.len() > max {
                return false;
            }
        }
        true
    }

    /// Lower each piece over its own box and assemble them over `bx`.
    fn lower_pieces(&mut self, pieces: &[Piece<'_>], bx: &LBox) -> LResult<LV> {
        let ndim = bx.shape.len();
        let mut parts: Vec<(LV, u32)> = Vec::with_capacity(pieces.len());
        for p in pieces {
            let sub = LBox {
                syms: bx.syms,
                lo: p.lo.clone(),
                shape: p.shape.clone(),
                cnames: bx.cnames,
                cvals: bx.cvals.clone(),
                tuple: 0,
                visit: SmallVec::new(),
            };
            // A piece is its own box and value-numbering scope, as a
            // `makearray` region is.
            self.push_scope();
            let v = self.lower_expr(p.expr, &sub);
            self.pop_scope();
            let v = v?;
            if let Some((s, o)) = self.lv_box(&v)
                && (s != p.shape || o != p.lo)
            {
                bail_tape!("static select: a piece's value is not over its own box");
            }
            let region_ix = tape_index(self.tables.regions.len(), "regions")?;
            self.tables.regions.push(RegionSpec {
                dest_lo: (0..ndim).map(|d| (p.lo[d] - bx.lo[d]) as usize).collect(),
                shape: p.shape.clone(),
            });
            parts.push((v, region_ix));
        }
        if parts.iter().all(|(v, _)| matches!(v, LV::Lit(_))) {
            let n: usize = bx.shape.iter().product();
            let mut values = vec![0.0; n];
            for (v, region_ix) in &parts {
                let LV::Lit(x) = v else { unreachable!() };
                let spec = &self.tables.regions[*region_ix as usize];
                for_each_in_region(&bx.shape, &spec.dest_lo, &spec.shape, |k| values[k] = *x);
            }
            let out = self.emit_const_data(&bx.shape, &bx.lo, Arc::new(values), false)?;
            return Ok(LV::Arr(out));
        }
        let want = parts
            .iter()
            .map(|(v, _)| self.lv_cadence(v))
            .max()
            .unwrap_or(Cadence::Const);
        let sec = self.placement(want);
        let table = tape_index(self.tables.assemblies.len(), "assemblies")?;
        let spec = AssembleSpec {
            parts: parts.iter().map(|(v, r)| (self.op_of(v), *r)).collect(),
        };
        self.tables.assemblies.push(spec);
        let out = self.new_slot(&bx.shape, &bx.lo, false, sec);
        self.emit(Instr::Assemble { table, out }, sec);
        Ok(LV::Arr(out))
    }
}

/// Call `f` with the row-major position in a box of `shape` of every element
/// of the region at `off` of extent `ext`.
fn for_each_in_region(shape: &[usize], off: &[usize], ext: &[usize], mut f: impl FnMut(usize)) {
    let n: usize = ext.iter().product();
    let nd = shape.len();
    let mut idx = vec![0usize; nd];
    for _ in 0..n {
        let mut k = 0usize;
        for d in 0..nd {
            k = k * shape[d] + off[d] + idx[d];
        }
        f(k);
        for d in (0..nd).rev() {
            idx[d] += 1;
            if idx[d] < ext[d] {
                break;
            }
            idx[d] = 0;
        }
    }
}

/// Boxes, each `(offset, extent, taken)`, that together cover a box of
/// `shape` exactly once and on each of which `cond` (row-major over the
/// whole box) is uniformly nonzero (`taken`) or zero. `None` when more than
/// `max` would be needed.
fn uniform_boxes(cond: &KnownBox, shape: &[usize], max: usize) -> Option<Vec<(DimU, DimU, bool)>> {
    let nd = shape.len();
    let mut out = Vec::new();
    let mut todo: Vec<(DimU, DimU)> =
        vec![(DimU::from_elem(0, nd), shape.iter().copied().collect())];
    while let Some((off, ext)) = todo.pop() {
        // The region's values, row-major over it.
        let n: usize = ext.iter().product();
        let mut vals = Vec::with_capacity(n);
        for_each_in_region(shape, &off, &ext, |k| vals.push(cond.at(k) != 0.0));
        if vals.iter().all(|&v| v == vals[0]) {
            out.push((off, ext, vals[0]));
            if out.len() > max {
                return None;
            }
            continue;
        }
        // Along each axis, the runs of consecutive equal slices; cut along
        // the axis with the fewest runs.
        let mut best: Option<(usize, Vec<(usize, usize)>)> = None;
        for d in 0..nd {
            if ext[d] < 2 {
                continue;
            }
            let inner: usize = ext[d + 1..].iter().product();
            let slice_eq = |i: usize, j: usize| -> bool {
                let outer: usize = ext[..d].iter().product();
                (0..outer).all(|o| {
                    (0..inner).all(|q| {
                        let a = (o * ext[d] + i) * inner + q;
                        let b = (o * ext[d] + j) * inner + q;
                        vals[a] == vals[b]
                    })
                })
            };
            let mut runs = Vec::new();
            let mut start = 0;
            for i in 1..ext[d] {
                if !slice_eq(i - 1, i) {
                    runs.push((start, i - start));
                    start = i;
                }
            }
            runs.push((start, ext[d] - start));
            if runs.len() > 1 && best.as_ref().is_none_or(|(_, r)| runs.len() < r.len()) {
                best = Some((d, runs));
            }
        }
        let (d, runs) = best?;
        for (s, len) in runs.into_iter().rev() {
            let mut o = off.clone();
            let mut e = ext.clone();
            o[d] += s;
            e[d] = len;
            todo.push((o, e));
        }
        if out.len() + todo.len() > max {
            return None;
        }
    }
    // Program order: the pieces in the box's row-major order of their
    // origins, which keeps a build deterministic.
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Some(out)
}
