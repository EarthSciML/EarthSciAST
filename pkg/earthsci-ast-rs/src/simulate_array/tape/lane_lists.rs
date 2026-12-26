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
use indexmap::IndexSet;
use rustc_hash::{FxBuildHasher, FxHashMap};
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
    orders: IndexSet<Vec<u32>, FxBuildHasher>,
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
    let mut fold_orders = FxHashMap::default();
    for (i, ins) in prog.instrs.iter().enumerate() {
        if let Instr::SegReduce { out, table, .. } = ins {
            let shape = &slots[*out as usize].shape;
            if !order_free(shape) {
                let (rows, order, lanes) =
                    regroup(&prog.tables.seg_tables[*table as usize].rows, shape)?;
                let (id, _) = plan.orders.insert_full(order);
                fold_orders.insert(i, id);
                plan.folds.push((i, rows, lanes));
            }
        }
    }
    if plan.folds.is_empty() {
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
    for &(i, _, _) in &plan.folds {
        let Instr::SegReduce { src, mask, .. } = &prog.instrs[i] else {
            unreachable!("filtered above")
        };
        let id = fold_orders[&i];
        let n = plan.orders[id].len();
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
                    Instr::SegReduce { .. } => {
                        if fold_orders.get(&p) != Some(&id) {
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

/// Reuse the original entry once no other instruction needs its old order.
fn replace_table<T>(tables: &mut Vec<T>, uses: &mut [usize], id: &mut u32, value: T) {
    let i = *id as usize;
    uses[i] -= 1;
    if uses[i] == 0 {
        tables[i] = value;
    } else {
        *id = tables.len() as u32;
        tables.push(value);
    }
}

/// Regroup the lists of `prog` as `plan` says. The caller then stores the
/// program axis-reversed.
pub(super) fn apply(prog: &mut TapeProgram, plan: LaneLists) {
    if plan.folds.is_empty() {
        return;
    }
    // SharedConstants runs after layout, so only ConstArray refers to a payload.
    let mut constants = vec![0; prog.tables.const_data.len()];
    let mut gathers = vec![0; prog.tables.gather_tables.len()];
    let mut segments = vec![0; prog.tables.seg_tables.len()];
    for ins in &prog.instrs {
        match ins {
            Instr::ConstArray { data, .. } => constants[*data as usize] += 1,
            Instr::TableGather { table, .. } => gathers[*table as usize] += 1,
            Instr::SegReduce { table, .. } => segments[*table as usize] += 1,
            _ => {}
        }
    }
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
                replace_table(&mut prog.tables.const_data, &mut constants, data, d);
            }
            Instr::TableGather { table, .. } => {
                let t = &prog.tables.gather_tables[*table as usize];
                let reordered = GatherTable {
                    src_shape: t.src_shape.clone(),
                    pos: order.iter().map(|&k| t.pos[k as usize]).collect(),
                    run: t.run,
                };
                replace_table(
                    &mut prog.tables.gather_tables,
                    &mut gathers,
                    table,
                    reordered,
                );
            }
            _ => {}
        }
    }
    for (i, rows, lanes) in plan.folds {
        if let Instr::SegReduce { table, .. } = &mut prog.instrs[i] {
            replace_table(
                &mut prog.tables.seg_tables,
                &mut segments,
                table,
                SegTable { rows, lanes },
            );
        }
    }
}
