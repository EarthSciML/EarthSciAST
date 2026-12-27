//! `index(e, s…)` whose base reads a loop symbol of the box: at each cell the
//! per-cell evaluator gives `e` one value, a number or an array, and
//! subscripts that. A value lowered over the box instead holds each cell's
//! number at that cell's own coordinate, so subscripting it would read
//! another cell's value (a number has no axes; of an array, the element some
//! other cell computed).

use super::*;
use crate::operator_refs::{APPLY_OP, reference_node};
use crate::simulate_array::index_cell::{ElementwiseCell, leaf_shape};

impl TapeBuilder<'_> {
    /// Lower `index(e, s…)` where `e` changes from cell to cell of `bx`:
    ///
    /// * `e` is one number per cell: the fail-closed
    ///   `E_TREEWALK_INDEX_ON_SCALAR`, as the per-cell evaluator raises it;
    /// * `e` is an elementwise combination of whole arrays and per-cell
    ///   numbers, read at the box's own coordinates: `None`, the positional
    ///   lowering reads the right element;
    /// * read anywhere else: the read is moved to the whole arrays, so each
    ///   per-cell number stays the reading cell's own;
    /// * a shape this cannot decide: refused.
    ///
    /// `None` also for a base that is the same at every cell, and for a `faq`
    /// or `makearray` base, which their own routes read.
    pub(super) fn lower_index_of_cell_value(
        &mut self,
        node: &Arc<ExpressionNode>,
        bx: &LBox,
    ) -> LResult<Option<LV>> {
        let Some((base, subs)) = node.args.split_first() else {
            return Ok(None);
        };
        if subs.is_empty() || bx.shape.is_empty() || !Self::reads_box(base, bx) {
            return Ok(None);
        }
        let Some(shape) = self.shape_at_cell(base, bx) else {
            bail_tape!("index: a base that reads a loop symbol and whose shape is not known");
        };
        if shape.is_empty() {
            let msg = crate::simulate_array::eval::index_on_scalar_message(base, subs.len());
            let first: SmallVec<[i64; 4]> = SmallVec::from_elem(0, bx.shape.len());
            self.note_fault(Some((bx, &first)), msg, None)?;
            return Ok(Some(LV::Lit(f64::NAN)));
        }
        if shape.len() != subs.len() {
            bail_tape!(
                "index: arg count != source rank ({} args vs rank {})",
                subs.len(),
                shape.len()
            );
        }
        let at_own_cell = shape == bx.shape
            && bx.lo.iter().all(|&l| l == 1)
            && subs
                .iter()
                .zip(bx.syms)
                .all(|(s, sym)| matches!(s, Expr::Variable(v) if v == sym));
        if at_own_cell
            || matches!(base, Expr::Operator(b) if crate::faq::is_faq_op(&b.op) || b.op == "makearray")
        {
            return Ok(None);
        }
        let opened = self.open_array_references(base, bx);
        if !Self::reads_box(&opened, bx) {
            // The body's own loops bind the symbols its arguments read.
            return Ok(None);
        }
        let read = {
            let Some(plan) =
                ElementwiseCell::with_leaf_shape(&opened, &|e| self.shape_at_cell(e, bx))
            else {
                bail_tape!("index: a base that reads a loop symbol and whose shape is not known");
            };
            plan.project(subs)
        };
        if matches!(&read, Expr::Operator(r) if r.op == "index" && r.args[0] == *base) {
            bail_tape!(
                "index: a base that reads a loop symbol and is not an elementwise operation"
            );
        }
        // A computed array reads zero outside its extent (esm-spec §4.3.3),
        // where the elements it combines are not read at all.
        let read = subs.iter().zip(&shape).fold(read, |read, (s, &n)| {
            if int_range(s, bx, &[]).is_some_and(|(lo, hi)| lo >= 1.0 && hi <= n as f64) {
                return read;
            }
            let op = |op: &str, args: Vec<Expr>| {
                Expr::operator(ExpressionNode {
                    op: op.to_string(),
                    args,
                    ..Default::default()
                })
            };
            // The bounds of a subscript that rounds to 1..=n.
            let above = op(">=", vec![s.clone(), Expr::Number(0.5)]);
            let below = op("<", vec![s.clone(), Expr::Number(n as f64 + 0.5)]);
            let inner = op("ifelse", vec![below, read, Expr::Integer(0)]);
            op("ifelse", vec![above, inner, Expr::Integer(0)])
        });
        self.held_exprs.push(read.clone());
        self.lower_expr(&read, bx).map(Some)
    }

    fn reads_box(e: &Expr, bx: &LBox) -> bool {
        bx.syms.iter().any(|s| mentions_unshadowed(e, s))
    }

    /// The shape of the value `e` has at one cell of `bx`, where that is known
    /// without lowering it.
    fn shape_at_cell(&self, e: &Expr, bx: &LBox) -> Option<DimU> {
        let leaf = |e: &Expr| match e {
            Expr::Operator(n) if crate::faq::is_faq_op(&n.op) => n
                .output_idx
                .iter()
                .flatten()
                .map(|i| {
                    if i == "1" {
                        return Some(1);
                    }
                    let [lo, hi] = n.ranges.as_ref()?.get(i)?.bounds()?;
                    usize::try_from(hi - lo + 1).ok()
                })
                .collect(),
            Expr::Operator(n) if n.op == "makearray" => {
                Some(MakearrayBounds::of(n.regions.as_ref()?).ok()?.extent)
            }
            Expr::Operator(n) if n.op == crate::precision_infer::MARKER_OP => {
                self.shape_at_cell(n.args.first()?, bx)
            }
            Expr::Operator(n) if n.op == APPLY_OP && self.referenced_literal(n).is_none() => {
                self.shape_at_cell(&self.reference_body(n)?, bx)
            }
            _ => leaf_shape(
                e,
                &|name| self.name_shape(name, Some(bx)),
                self.ops.map(|ops| ops.registry()),
                &|e| self.shape_at_cell(e, bx),
            ),
        };
        Some(
            ElementwiseCell::with_leaf_shape(e, &leaf)?
                .extents()
                .iter()
                .copied()
                .collect(),
        )
    }

    /// What the operator reference `node` denotes at its site.
    fn reference_body(&self, node: &Arc<ExpressionNode>) -> Option<Expr> {
        let instance = self.ops?.instance_of_node(node).ok()?;
        Some(instance.bound_body(&reference_node(node)?))
    }

    /// `e` with each reference on its value path that is an array reading a
    /// loop symbol of `bx` replaced by its body, so that the arrays the body
    /// combines can be read directly. Every other reference stays one.
    fn open_array_references(&self, e: &Expr, bx: &LBox) -> Expr {
        let Expr::Operator(n) = e else {
            return e.clone();
        };
        if n.op == APPLY_OP {
            return if Self::reads_box(e, bx)
                && self.shape_at_cell(e, bx).is_some_and(|s| !s.is_empty())
                && let Some(body) = self.reference_body(n)
            {
                self.open_array_references(&body, bx)
            } else {
                e.clone()
            };
        }
        if !crate::op_registry::is_elementwise_node(n) || !Self::reads_box(e, bx) {
            return e.clone();
        }
        Expr::operator(ExpressionNode {
            args: n
                .args
                .iter()
                .map(|a| self.open_array_references(a, bx))
                .collect(),
            ..ExpressionNode::clone(n)
        })
    }
}
