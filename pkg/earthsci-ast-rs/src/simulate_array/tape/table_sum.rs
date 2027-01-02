//! A sum of products in which one factor is read at a position of the lane.
//!
//! An equation that sums over species, with a coefficient looked up in a table
//! at the lane's own position,
//!
//! ```text
//! y[e, lane] = Σ_f x[f, lane] * table[f, e, pos[lane]]
//! ```
//!
//! lowers to a broadcast of `x` over the box `[f, e, lane]`, an
//! [`Instr::IndexGather`] that writes the table's reads over that box, their
//! product and an [`Instr::Reduce`]. Fusion folds the product and the
//! reduction, but not the read: its source moves with axes other than the
//! innermost, so the whole box of reads was written first and read again once.
//!
//! This pass replaces the four by one [`Instr::TableSum`], which takes each
//! lane's position once per call and reads the table inside the sum. The terms
//! of every sum are added in the reduction's own order from its own start, so
//! every value is the one the four instructions gave.
//!
//! It applies, whatever the program computes, where
//!
//! - the position varies along the innermost axis of the box only, which what
//!   defines it shows ([`variation_masks`]), that axis has more than one
//!   element and the sum does not fold it;
//! - the other factor is a broadcast of a smaller array that covers the box, so
//!   that it can be read where it stands;
//! - nothing else reads the table's reads or the product, and the product and
//!   the sum run at one precision.

use super::fuse::prec_at;
use super::ir::*;
use super::narrow::variation_masks;
use crate::simulate_array::BinCode;

/// The most axes of a box: the loops over it keep their counters in lists of
/// this length, so that a call allocates none.
pub(super) const MAX_AXES: usize = 4;

/// Whether the plan gives every element of its box an element of its source.
fn covers(plan: &GatherPlan) -> bool {
    (plan.segs.iter().zip(&plan.shape))
        .all(|(segs, &n)| matches!(segs[..], [(0, len, _)] if len == n))
}

/// Replace each such sum of the CONTINUOUS section. Returns how many.
pub(super) fn sum_table_reads(prog: &mut TapeProgram) -> usize {
    let cont = prog.section_range(Cadence::Continuous);
    let is_index_gather = |i: &Instr| matches!(i, Instr::IndexGather { .. });
    if !prog.instrs[cont.clone()].iter().any(is_index_gather) {
        return 0;
    }
    let du = DefUse::of(prog);
    let guarded = prog.guarded_positions();
    let mut exported = vec![false; prog.tables.slots.len()];
    for &(_, slot) in &prog.exports {
        exported[slot as usize] = true;
    }
    // The one instruction that defines `s`, where every call runs it.
    let def = |s: SlotId| {
        let pc = du.first_def[s as usize];
        (du.n_defs[s as usize] == 1 && !guarded[pc]).then_some(pc)
    };
    // As `def`, for a value of this section that one instruction alone reads.
    let inner = |s: SlotId| {
        def(s).filter(|pc| {
            cont.contains(pc) && du.readers[s as usize].len() == 1 && !exported[s as usize]
        })
    };
    let settled = |r: &SrcRef| !matches!(r, SrcRef::Slot(s) if def(*s).is_none());
    let masks = std::cell::OnceCell::new();
    let mut sums: Vec<TableSumSpec> = Vec::new();
    let mut edits: Vec<(usize, Vec<(Instr, usize)>)> = Vec::new();
    for pc in cont.clone() {
        let Instr::Reduce {
            op: BinCode::Add,
            init,
            src: SrcRef::Slot(product),
            axes,
            reverse: false,
            src_shape,
            out,
        } = &prog.instrs[pc]
        else {
            continue;
        };
        let last = src_shape.len() - 1;
        if guarded[pc]
            || src_shape.len() > MAX_AXES
            || src_shape[last] < 2
            || axes.contains(&(last as u8))
        {
            continue;
        }
        let Some(at_product) = inner(*product) else {
            continue;
        };
        let Instr::Bin {
            op: BinCode::Mul,
            a: Operand::Slot(a),
            b: Operand::Slot(b),
            ..
        } = prog.instrs[at_product]
        else {
            continue;
        };
        if a == b || prec_at(prog, at_product) != prec_at(prog, pc) {
            continue;
        }
        let pair = [(a, b), (b, a)].into_iter().find_map(|(x, read)| {
            let at_read = inner(read)?;
            let Instr::IndexGather { src, idx, spec, .. } = prog.instrs[at_read] else {
                return None;
            };
            let Operand::Slot(pos) = idx else {
                return None;
            };
            let box_of_pos = &prog.tables.slots[pos as usize].shape;
            def(pos)?;
            let at_x = def(x)?;
            let Instr::Gather { src: xs, plan, .. } = prog.instrs[at_x] else {
                return None;
            };
            // Along every other axis the subscript has one element, or the same
            // one throughout.
            let along = masks.get_or_init(|| variation_masks(prog, prog.instrs.len()));
            let varies = |a: usize| box_of_pos[a] > 1 && along[pos as usize] & (1 << a) != 0;
            let per_lane = box_of_pos.len() == last + 1
                && box_of_pos[last] == src_shape[last]
                && !(0..last).any(varies);
            (per_lane
                && prog.tables.index_gathers[spec as usize].shape == *src_shape
                && prog.tables.plans[plan as usize].shape == *src_shape
                && covers(&prog.tables.plans[plan as usize])
                && settled(&src)
                && settled(&xs))
            .then_some((at_read, src, idx, spec, x, at_x, xs, plan))
        });
        let Some((at_read, src, idx, gather, x, at_x, xs, plan)) = pair else {
            continue;
        };
        let spec = sums.len() as u32;
        sums.push(TableSumSpec {
            plan,
            gather,
            axes: axes.clone(),
            init: *init,
            rows: Vec::new(),
        });
        let sum = Instr::TableSum {
            x: xs,
            src,
            idx,
            spec,
            out: *out,
        };
        edits.push((pc, vec![(sum, pc)]));
        edits.push((at_product, Vec::new()));
        edits.push((at_read, Vec::new()));
        if inner(x).is_some() {
            edits.push((at_x, Vec::new()));
        }
    }
    let n = sums.len();
    if n > 0 {
        prog.tables.table_sums = sums;
        edits.sort_by_key(|e| e.0);
        prog.splice(edits.into_iter().map(|(pc, body)| (pc..pc + 1, body)));
    }
    n
}
