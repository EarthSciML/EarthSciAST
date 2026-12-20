//! The `static_select` pass: a select whose condition the build knows.
//!
//! An `ifelse` over a box whose condition reads only what is fixed when the
//! program is built ([`TapeBuilder::known_over_box`]: indices, literals,
//! arrays the build knows) and is the same for every element of the box
//! lowers only the operand it takes, with the instructions the select would
//! have run there, so every value keeps its bits. The operand no element
//! takes is not computed, which is also what the oracle does: a fault it
//! would raise is not raised, as the select's lazily evaluated operands
//! already ensure. A condition that differs across the box leaves the select
//! to the general lowering.

use super::*;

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
        if bx.shape.contains(&0) {
            return Ok(None);
        }
        // The condition over the axes it reads, the others at their first
        // index: it is the same along an axis it does not read.
        let cond = &node.args[0];
        let mut reads = Vec::new();
        referenced_names(cond, &mut reads);
        let cbx = LBox {
            syms: bx.syms,
            lo: bx.lo.clone(),
            shape: (0..bx.shape.len())
                .map(|d| {
                    if reads.contains(&bx.syms[d]) {
                        bx.shape[d]
                    } else {
                        1
                    }
                })
                .collect(),
            cnames: bx.cnames,
            cvals: bx.cvals.clone(),
            tuple: 0,
            visit: bx.visit.clone(),
        };
        let n: usize = cbx.shape.iter().product();
        if n > super::known::KNOWN_MAX_ELEMS {
            return Ok(None);
        }
        // Bounds first: a condition they decide for every element needs no
        // element evaluated.
        let mut taken = self
            .known_range(cond, &cbx)
            .and_then(super::known::range_truth);
        if taken.is_none() {
            // Then a few elements (the corners and the middle): a condition
            // that differs among them is not uniform.
            let mut first = None;
            for at in samples(&cbx.lo, &cbx.shape) {
                let Some(c) = self.known_at(cond, &cbx, &at) else {
                    return Ok(None);
                };
                if *first.get_or_insert(c != 0.0) != (c != 0.0) {
                    return Ok(None);
                }
            }
            // Then every element.
            let Some(c) = self.known_over_box(cond, &cbx) else {
                return Ok(None);
            };
            let first = c.at(0) != 0.0;
            if (1..n).all(|k| (c.at(k) != 0.0) == first) {
                taken = Some(first);
            }
        }
        if let Some(t) = taken {
            // Only the operand every element takes.
            self.static_selects += 1;
            let arm = &node.args[if t { 1 } else { 2 }];
            return self.lower_expr(arm, bx).map(Some);
        }
        Ok(None)
    }
}

/// The variable references in `e`, including index subscripts.
fn referenced_names(e: &Expr, out: &mut Vec<String>) {
    match e {
        Expr::Variable(v) => {
            if !out.contains(v) {
                out.push(v.clone());
            }
        }
        Expr::Operator(n) => n.for_each_child(&mut |a| referenced_names(a, out)),
        _ => {}
    }
}

/// The elements a condition is first looked at: the corners of the box
/// (along at most its first six axes of more than one element; the others at
/// their lower bound) and its middle.
fn samples(lo: &[i64], shape: &[usize]) -> Vec<DimI> {
    let axes: Vec<usize> = (0..shape.len()).filter(|&d| shape[d] > 1).take(6).collect();
    let mut out = Vec::with_capacity((1 << axes.len()) + 1);
    for mask in 0..1usize << axes.len() {
        let mut at: DimI = lo.iter().copied().collect();
        for (b, &d) in axes.iter().enumerate() {
            if mask >> b & 1 == 1 {
                at[d] += shape[d] as i64 - 1;
            }
        }
        out.push(at);
    }
    out.push(
        lo.iter()
            .zip(shape)
            .map(|(&l, &s)| l + (s / 2) as i64)
            .collect(),
    );
    out
}
