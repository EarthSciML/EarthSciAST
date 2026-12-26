//! Term lists laid out by lanes: the part of the state layout
//! ([`super::layout`]) that keeps the order of additions.
//!
//! An [`Instr::SegReduce`] folds, per output cell, a run of a one-axis term
//! list, and its cells are the row-major walk of its output box. Stored
//! axis-reversed, a box `[lane, rest..]` becomes `[..tser, lane]`, and a list
//! grouped by cell would be read with a jump per lane. When every lane has the
//! same runs, the list is regrouped instead: term `j` of the cells that differ
//! in the lane alone is one row of the lanes, and the fold adds rows
//! ([`SegTable::lanes`]). Each cell still folds its own terms in list order, so
//! its value keeps its bits. Where the lanes' runs differ, or the box has no
//! lanes (a sum over constants, the same in all of them), the cells' runs are
//! put whole in the order the reversed box stores the cells.
//!
//! **The rule**, for another backend that has a lane axis: list, for one lane,
//! the kept terms of each output cell in the oracle's order; compute each term
//! for all lanes; and fold them into the row of the lanes one term after
//! another, in that order, from the reduction's identity.
//!
//! The values over a list are computed by elementwise instructions from
//! build-time columns and table reads, so regrouping moves the columns and the
//! positions and changes no instruction. A list any other instruction makes or
//! reads is left as it is, and the program keeps its row-major layout.

use super::ir::*;
use super::layout::order_free;
use rustc_hash::FxHashMap;
use std::sync::Arc;

/// The regrouping of one program's lists.
#[derive(Default)]
pub(super) struct LaneLists {
    /// Per regrouped `SegReduce`: its position, its rows and the lanes of one
    /// of its terms.
    folds: Vec<(usize, Vec<u32>, u32)>,
    /// Per slot over a regrouped list: the permutation, as an index into
    /// `orders`.
    order_of: FxHashMap<SlotId, usize>,
    /// Old position of each new one.
    orders: Vec<Vec<u32>>,
}

/// The rows over the output box `shape` in the reversed box's order: the new
/// rows, the old position of each new term, and the lanes of a term (1 when the
/// lanes' runs differ, and each cell keeps its run). `None` when `rows` are not
/// the box's.
fn regroup(rows: &[u32], shape: &[usize]) -> Option<(Vec<u32>, Vec<u32>, u32)> {
    let cells: usize = shape.iter().product();
    if cells == 0 || rows.len() != cells + 1 {
        return None;
    }
    let run = |c: usize| rows[c + 1] - rows[c];
    let n_rest = cells / shape[0];
    let alike = shape[0] > 1 && (n_rest..cells).all(|c| run(c) == run(c % n_rest));
    // The box whose cells have runs of their own.
    let (lanes, rest) = if alike {
        (shape[0], &shape[1..])
    } else {
        (1, shape)
    };
    let n_rest: usize = rest.iter().product();
    let mut new_rows = Vec::with_capacity(n_rest + 1);
    let mut order = Vec::with_capacity(rows[cells] as usize);
    new_rows.push(0u32);
    // The cells in the order the reversed box stores them: the first axis
    // fastest.
    let mut at = vec![0usize; rest.len()];
    for _ in 0..n_rest {
        let r = at.iter().zip(rest).fold(0, |f, (&i, &n)| f * n + i);
        for j in 0..run(r) {
            order.extend((0..lanes).map(|l| rows[l * n_rest + r] + j));
        }
        new_rows.push(new_rows[new_rows.len() - 1] + run(r));
        for (i, &n) in at.iter_mut().zip(rest) {
            *i += 1;
            if *i < n {
                break;
            }
            *i = 0;
        }
    }
    Some((new_rows, order, lanes as u32))
}

/// The regrouping every `SegReduce` of `prog` with an output box of more than
/// one axis needs, or `None` when one of them cannot be regrouped.
pub(super) fn plan(prog: &TapeProgram) -> Option<LaneLists> {
    let slots = &prog.tables.slots;
    let mut plan = LaneLists::default();
    let folds: Vec<usize> = (0..prog.instrs.len())
        .filter(|&i| {
            matches!(&prog.instrs[i], Instr::SegReduce { out, .. }
                if !order_free(&slots[*out as usize].shape))
        })
        .collect();
    if folds.is_empty() {
        return Some(plan);
    }
    let tables = prog.slot_tables();
    let mut defs: FxHashMap<SlotId, Vec<usize>> = FxHashMap::default();
    let mut readers: FxHashMap<SlotId, Vec<usize>> = FxHashMap::default();
    for (i, ins) in prog.instrs.iter().enumerate() {
        if let Some(s) = ins.out() {
            defs.entry(s).or_default().push(i);
        }
        ins.for_each_read(&tables, |s| readers.entry(s).or_default().push(i));
    }
    for (_, s) in &prog.exports {
        // An exported list is read in its own order.
        readers.entry(*s).or_default().push(usize::MAX);
    }
    for i in folds {
        let Instr::SegReduce {
            src,
            mask,
            table,
            out,
            ..
        } = &prog.instrs[i]
        else {
            unreachable!("filtered above")
        };
        let shape = &slots[*out as usize].shape;
        let (rows, order, lanes) = regroup(&prog.tables.seg_tables[*table as usize].rows, shape)?;
        let n = order.len();
        let id = match plan.orders.iter().position(|o| *o == order) {
            Some(id) => id,
            None => {
                plan.orders.push(order);
                plan.orders.len() - 1
            }
        };
        // Every value over the list, from this fold's operands through the
        // instructions that make them and those that read them.
        let mut todo: Vec<SlotId> = std::iter::once(*src).chain(*mask).collect();
        while let Some(s) = todo.pop() {
            match plan.order_of.get(&s) {
                Some(&k) if k == id => continue,
                Some(_) => return None,
                None => {}
            }
            let d = &slots[s as usize];
            if d.scalar || d.shape[..] != [n] {
                return None;
            }
            plan.order_of.insert(s, id);
            for &p in defs.get(&s).into_iter().flatten() {
                match &prog.instrs[p] {
                    Instr::Fill { .. } | Instr::ConstArray { .. } | Instr::TableGather { .. } => {}
                    ins => list_operands(ins, slots, &mut todo)?,
                }
            }
            for &p in readers.get(&s).into_iter().flatten() {
                match prog.instrs.get(p)? {
                    Instr::SegReduce { table, out, .. } => {
                        let (_, o, _) = regroup(
                            &prog.tables.seg_tables[*table as usize].rows,
                            &slots[*out as usize].shape,
                        )
                        .filter(|_| !order_free(&slots[*out as usize].shape))?;
                        if o != plan.orders[id] {
                            return None;
                        }
                    }
                    ins => {
                        list_operands(ins, slots, &mut todo)?;
                        todo.extend(ins.out());
                    }
                }
            }
        }
        plan.folds.push((i, rows, lanes));
    }
    Some(plan)
}

/// Add the array operands of the elementwise instruction `ins` to `todo`;
/// `None` for any other instruction and for an operand that is not a slot.
fn list_operands(ins: &Instr, slots: &[SlotDesc], todo: &mut Vec<SlotId>) -> Option<()> {
    let mut take = |o: &Operand| match o {
        Operand::Slot(s) => {
            if !slots[*s as usize].scalar {
                todo.push(*s);
            }
            Some(())
        }
        Operand::Lit(_) | Operand::Param(_) | Operand::Time => Some(()),
        Operand::State(_) | Operand::Const(_) => None,
    };
    match ins {
        Instr::Bin { a, b, .. } => {
            take(a)?;
            take(b)
        }
        Instr::Un { a, .. } | Instr::Neg { a, .. } => take(a),
        Instr::Select { cond, a, b, .. } => {
            take(cond)?;
            take(a)?;
            take(b)
        }
        _ => None,
    }
}

/// Regroup the lists of `prog` as `plan` says. The caller then stores the
/// program axis-reversed.
pub(super) fn apply(prog: &mut TapeProgram, plan: LaneLists) {
    for ins in &mut prog.instrs {
        let Some(order) = ins.out().and_then(|s| plan.order_of.get(&s)) else {
            continue;
        };
        let order = &plan.orders[*order];
        // A table may be shared with a reader that is not over the list.
        match ins {
            Instr::ConstArray { data, .. } => {
                let mut d = prog.tables.const_data[*data as usize].clone();
                d.values = Arc::new(order.iter().map(|&k| d.values[k as usize]).collect());
                *data = prog.tables.const_data.len() as u32;
                prog.tables.const_data.push(d);
            }
            Instr::TableGather { table, .. } => {
                let mut t = prog.tables.gather_tables[*table as usize].clone();
                t.pos = order.iter().map(|&k| t.pos[k as usize]).collect();
                *table = prog.tables.gather_tables.len() as u32;
                prog.tables.gather_tables.push(t);
            }
            _ => {}
        }
    }
    for (i, rows, lanes) in plan.folds {
        if let Instr::SegReduce { table, .. } = &mut prog.instrs[i] {
            *table = prog.tables.seg_tables.len() as u32;
            prog.tables.seg_tables.push(SegTable { rows, lanes });
        }
    }
}
