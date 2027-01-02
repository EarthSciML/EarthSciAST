//! State-layout alignment: store a program's boxes axis-reversed.
//!
//! The flat state vector holds each array variable column-major (axis 0
//! fastest), while every tape slot is row-major (last axis fastest). Run as
//! lowered, each call must transpose the state into a row-major mirror before
//! the first read and transpose every derivative back on its way into `dy`:
//! two strided passes over the whole state that cost more than the stencil
//! arithmetic between them.
//!
//! A column-major array over `[n0, n1, …, nk]` is, element for element, the
//! row-major array over `[nk, …, n1, n0]`. This pass rewrites a program into
//! those reversed coordinates — every slot box, state box, gather plan,
//! region, axis field and table position — so the slab and the state vector
//! agree: a state block is read in place and a whole-box derivative is one
//! contiguous copy into `dy`. Only where values cross to a logical array (a
//! forcing load, an export) does the executor transpose, and those run once
//! per segment or only for an explicit reader.
//!
//! Nothing about any element's arithmetic changes. Elementwise instructions
//! are order-free; a gather, region or table read moves the same element to
//! the same logical cell; a single-axis reduction or scan folds each output
//! cell along its own axis in ascending order whichever way the other axes
//! are stored. A reduction over several axes lists them in their logical order
//! and folds in it, and a compressed-row reduction's list is regrouped by lanes
//! ([`super::lane_lists`]): both then fold whole rows, one term after another,
//! which pays only where a row is long ([`rows_pay`]), so a program that holds
//! one is reversed only from a row length on. The other constructs whose ORDER
//! is a logical row-major walk — a reshape, a scatter that writes one position
//! twice — keep the program as lowered, as does an observed read through the
//! runtime map.
//!
//! A recurrence sweep stays in logical coordinates: its frame, the order of its
//! cells, the subscripts it reads at and the check that a cell it reads is done
//! are the document's. Only the address of a cell follows the stored box
//! ([`logical_view`]).

use super::super::{DimI, DimU};
use super::const_pool::{self, PayloadHashes};
use super::ir::*;
use super::lane_lists;
use smallvec::SmallVec;

/// Rewrite `prog` axis-reversed and set [`TapeProgram::col_major`], when the
/// state layout gains from it and every instruction keeps its meaning;
/// otherwise leave it untouched. Runs before fusion and slab coloring, which
/// then see an ordinary program. `sum_min_row` is the shortest row at which a
/// program with folds in logical order is rewritten ([`rows_pay`]), `None`
/// when the `sum_layout` pass is off and none is. `sweeps` says whether a
/// program with a recurrence may be rewritten (the `sweep_layout` pass). Returns
/// whether a program with such folds was rewritten.
pub(super) fn align_state_layout(
    prog: &mut TapeProgram,
    sum_min_row: Option<usize>,
    sweeps: bool,
    payloads: &mut PayloadHashes,
) -> bool {
    if !prog.state_vars.iter().any(|sv| !order_free(&sv.shape)) || !each_reversible(prog, sweeps) {
        return false;
    }
    let sums = prog.instrs.iter().any(|i| walks_in_order(prog, i));
    if sums {
        if !sum_min_row.is_some_and(|min_row| rows_pay(prog, min_row)) {
            return false;
        }
        let Some(lists) = lane_lists::plan(prog) else {
            return false;
        };
        lane_lists::apply(prog, lists);
    }
    reverse(prog, payloads);
    prog.col_major = true;
    sums
}

/// Lay `prog` out axis-reversed whatever its state needs (a function
/// program, laid out like the column-major program that calls it). `false`
/// when some instruction has no reversed meaning.
pub(super) fn reverse_forced(
    prog: &mut TapeProgram,
    sweeps: bool,
    payloads: &mut PayloadHashes,
) -> bool {
    if !reversible(prog, sweeps) {
        return false;
    }
    reverse(prog, payloads);
    prog.col_major = true;
    true
}

/// Whether a box's row-major order is the same walk as its reversed box's:
/// true when at most one axis has more than one element.
pub(crate) fn order_free(shape: &[usize]) -> bool {
    shape.iter().filter(|&&n| n > 1).count() <= 1
}

/// Row-major strides (elements) of `shape`: a slab slot's layout.
pub(crate) fn rm_strides(shape: &[usize]) -> DimI {
    let n = shape.len();
    let mut st = DimI::from_elem(0, n);
    let mut acc = 1i64;
    for d in (0..n).rev() {
        st[d] = acc;
        acc *= shape[d] as i64;
    }
    st
}

/// Column-major strides (elements) of `shape`: the flat state vector's
/// layout of each variable block.
pub(crate) fn cm_strides(shape: &[usize]) -> DimI {
    let n = shape.len();
    let mut st = DimI::from_elem(0, n);
    let mut acc = 1i64;
    for d in 0..n {
        st[d] = acc;
        acc *= shape[d] as i64;
    }
    st
}

/// The strides of a state variable's `dy` (and state) block over `shape`,
/// the box `prog` stores it as: row-major over a column-major program's
/// reversed box, column-major over a row-major program's.
pub(crate) fn dy_strides(prog: &TapeProgram, shape: &[usize]) -> DimI {
    if prog.col_major {
        rm_strides(shape)
    } else {
        cm_strides(shape)
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static LOGICAL_VIEWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The logical box of an array stored over `stored`, and the stride in storage
/// of each of its axes.
pub(crate) fn logical_view(stored: &[usize], col_major: bool) -> (DimU, DimI) {
    #[cfg(test)]
    LOGICAL_VIEWS.set(LOGICAL_VIEWS.get() + 1);
    if col_major {
        let logical: DimU = stored.iter().rev().copied().collect();
        let strides = cm_strides(&logical);
        (logical, strides)
    } else {
        (stored.iter().copied().collect(), rm_strides(stored))
    }
}

fn rev<T: Copy, A: smallvec::Array<Item = T>>(v: &SmallVec<A>) -> SmallVec<A> {
    v.iter().rev().copied().collect()
}

/// The row-major flat offset, in the REVERSED box, of the element at
/// row-major flat offset `k` of `shape` (its column-major offset).
fn reversed_flat(mut k: usize, shape: &[usize]) -> usize {
    let mut out = 0usize;
    let mut stride = 1usize;
    // Peel row-major digits last-axis first; they weigh in column-major.
    let mut st: SmallVec<[usize; 4]> = SmallVec::from_elem(0, shape.len());
    for d in 0..shape.len() {
        st[d] = stride;
        stride *= shape[d];
    }
    for d in (0..shape.len()).rev() {
        let n = shape[d].max(1);
        out += (k % n) * st[d];
        k /= n;
    }
    out
}

/// Column-major offsets in row-major visitation order. Advance the
/// coordinates and offset together, without dividing for each element.
fn reversed_offsets(shape: &[usize]) -> impl Iterator<Item = usize> + '_ {
    let strides = cm_strides(shape);
    let mut cell: SmallVec<[usize; 4]> = SmallVec::from_elem(0, shape.len());
    let mut offset = 0;
    std::iter::from_fn(move || {
        let current = offset;
        for d in (0..shape.len()).rev() {
            let stride = strides[d] as usize;
            if cell[d] + 1 < shape[d] {
                cell[d] += 1;
                offset += stride;
                break;
            }
            offset -= cell[d] * stride;
            cell[d] = 0;
        }
        Some(current)
    })
}

pub(super) fn src_shape<'a>(prog: &'a TapeProgram, src: &SrcRef) -> &'a [usize] {
    match src {
        SrcRef::Slot(s) => &prog.tables.slots[*s as usize].shape,
        SrcRef::State(ix) => &prog.state_vars[*ix as usize].shape,
        SrcRef::Const(d) => &prog.tables.const_data[*d as usize].shape,
    }
}

/// Whether `ins` folds more than one axis, or cells of more than one axis, in
/// the logical row-major order.
fn walks_in_order(prog: &TapeProgram, ins: &Instr) -> bool {
    match ins {
        Instr::Reduce { axes, .. } => axes.len() > 1,
        Instr::SegReduce { out, .. } => !order_free(&prog.tables.slots[*out as usize].shape),
        _ => false,
    }
}

/// Whether the rows of `prog` are long enough for its folds in logical order
/// ([`walks_in_order`]) to be made row by row. The fold with the most terms at
/// each call decides: it runs once per term over a row of its result's first
/// logical axis, the lanes of a lane program, at a fixed cost per row.
/// A program whose every such fold runs outside the calls pays nothing for them
/// there, and is reversed at any row length, as a program without one is.
fn rows_pay(prog: &TapeProgram, min_row: usize) -> bool {
    let slots = &prog.tables.slots;
    prog.instrs[prog.section_range(Cadence::Continuous)]
        .iter()
        .filter(|i| walks_in_order(prog, i))
        .filter_map(|i| match i {
            Instr::Reduce { src_shape, out, .. } => {
                Some((src_shape.iter().product::<usize>(), *out))
            }
            Instr::SegReduce { src, out, .. } => Some((slots[*src as usize].elems(), *out)),
            _ => None,
        })
        .max_by_key(|&(terms, _)| terms)
        .is_none_or(|(_, out)| {
            let row = slots[out as usize].shape.first();
            row.is_some_and(|&row| row >= min_row)
        })
}

/// Whether every instruction means the same thing in reversed coordinates
/// and none folds in the logical order ([`walks_in_order`]).
pub(super) fn reversible(prog: &TapeProgram, sweeps: bool) -> bool {
    each_reversible(prog, sweeps) && !prog.instrs.iter().any(|i| walks_in_order(prog, i))
}

/// Whether every instruction has a form in reversed coordinates (see the
/// module docs for what declines).
fn each_reversible(prog: &TapeProgram, sweeps: bool) -> bool {
    let slot_free = |s: SlotId| order_free(&prog.tables.slots[s as usize].shape);
    prog.instrs.iter().all(|i| match i {
        Instr::Bin { .. }
        | Instr::Un { .. }
        | Instr::Neg { .. }
        | Instr::Copy { .. }
        | Instr::Fill { .. }
        | Instr::Select { .. }
        | Instr::Region { .. }
        | Instr::Assemble { .. }
        | Instr::Gather { .. }
        | Instr::LoadElem { .. }
        | Instr::TableGather { .. }
        | Instr::IndexGather { .. }
        | Instr::DataGather { .. }
        | Instr::Scan { .. }
        | Instr::Ramp { .. }
        | Instr::ConstArray { .. }
        | Instr::LoadForcing { .. }
        | Instr::CheckForcing { .. }
        | Instr::Fault { .. }
        | Instr::FaultScan { .. }
        | Instr::JmpIfZero { .. }
        | Instr::Export { .. } => true,
        // The function is laid out in the caller's coordinates when it is
        // finished, and refused there if it cannot be.
        Instr::Call { .. } => true,
        // Folded in its logical order (`walks_in_order`).
        Instr::Reduce { .. } | Instr::SegReduce { .. } => true,
        // Elementwise in the query; the axis is rank 1, the same either way.
        Instr::Count { .. } => true,
        Instr::Reshape { src, out } => order_free(src_shape(prog, src)) && slot_free(*out),
        // In logical coordinates (`logical_view`).
        Instr::Sweep { .. } => sweeps,
        Instr::ScalarRead { src, .. } => sweeps || order_free(src_shape(prog, src)),
        Instr::DyWrite { write } => match &prog.tables.dy_writes[*write as usize].scatter {
            Some(pos) => {
                let mut seen = pos.clone();
                seen.sort_unstable();
                seen.windows(2).all(|w| w[0] != w[1])
            }
            None => true,
        },
        // The pass runs ahead of those that make them.
        Instr::TableSum { .. } | Instr::Fused { .. } | Instr::Lanes { .. } => false,
    })
}

/// Rewrite every axis-bearing part of `prog` into reversed coordinates.
/// Reads only ORIGINAL shapes until the slot and state tables are reversed
/// last. Every instruction and every table is named, so a new one has to
/// say whether it carries axes.
fn reverse(prog: &mut TapeProgram, payloads: &mut PayloadHashes) {
    let TapeProgram {
        baked_params: _,
        instrs,
        precision: _,
        n_const: _,
        n_segment: _,
        n_rhs: _,
        tables:
            ProgramTables {
                slots,
                plans,
                regions,
                assemblies: _,
                const_data,
                index_gathers,
                // The pass runs after this one.
                table_sums: _,
                gather_tables,
                seg_tables: _,
                faults: _,
                fault_order: _,
                data_gathers,
                // In LOGICAL coordinates (`FaultCand`), which the reversal leaves.
                fault_scans: _,
                // In logical coordinates, as the subscripts of a run-time
                // read are (`logical_view`).
                sweeps: _,
                scalar_reads: _,
                dy_writes,
                // Sources and operands only; the out slot is a slot.
                calls: _,
            },
        state_vars,
        // The forcing load transposes at the boundary (module docs).
        forcings: _,
        exports: _,
        rules: _,
        slab: _,
        provenance: _,
        params_len: _,
        params_read: _,
        // The pass runs ahead of fusion and rerolling.
        fused: _,
        lanes: _,
        fuse_stats: _,
        col_major: _,
        // Built from the finished program, after every pass.
        prepared: _,
        // Each function is laid out like its caller when it is finished
        // (`TapeBuilder::finish_functions`).
        funcs: _,
        is_function: _,
        // Positions of instructions, which the layout does not move.
        call_batches: _,
        // A record of the build, with no axes.
        pass_counts: _,
        // Built after every pass that moves instructions.
        kept_reach: _,
    } = prog;

    // Instructions: the axis fields that live inline.
    for instr in instrs.iter_mut() {
        match instr {
            Instr::Ramp { axis, out, .. } => {
                let n = slots[*out as usize].shape.len() as u8;
                *axis = n - 1 - *axis;
            }
            Instr::LoadElem { idx, .. } => *idx = rev(idx),
            Instr::Reduce {
                axes, src_shape, ..
            } => {
                let n = src_shape.len() as u8;
                // Still in the logical visiting order.
                *axes = axes.iter().map(|&a| n - 1 - a).collect();
                *src_shape = rev(src_shape);
            }
            Instr::Scan {
                axis, src_shape, ..
            } => {
                let n = src_shape.len() as u8;
                *axis = n - 1 - *axis;
                *src_shape = rev(src_shape);
            }
            // Elementwise, or every axis lives in a table reversed below.
            Instr::Bin { .. }
            | Instr::Un { .. }
            | Instr::Neg { .. }
            | Instr::Select { .. }
            | Instr::Fill { .. }
            | Instr::Copy { .. }
            | Instr::Gather { .. }
            | Instr::Region { .. }
            | Instr::Assemble { .. }
            | Instr::ConstArray { .. }
            | Instr::LoadForcing { .. }
            | Instr::IndexGather { .. }
            | Instr::TableGather { .. }
            | Instr::DataGather { .. }
            | Instr::DyWrite { .. } => {}
            // A rank-1 axis, the same either way.
            Instr::Count { .. } => {}
            // An order-free output or source (`each_reversible`), or a list
            // regrouped for the reversed box (`lane_lists`).
            Instr::SegReduce { .. } | Instr::Reshape { .. } => {}
            // In logical coordinates; only an address follows the box.
            Instr::Sweep { .. } | Instr::ScalarRead { .. } => {}
            // No axes.
            Instr::Fault { .. }
            | Instr::FaultScan { .. }
            | Instr::CheckForcing { .. }
            | Instr::JmpIfZero { .. }
            | Instr::Export { .. } => {}
            // Sources, operands and a slot.
            Instr::Call { .. } => {}
            Instr::TableSum { .. } | Instr::Fused { .. } | Instr::Lanes { .. } => {
                unreachable!("`reversible` declines a program holding one")
            }
        }
    }

    for plan in plans.iter_mut() {
        reverse_plan(plan);
    }
    for r in regions.iter_mut() {
        r.dest_lo = rev(&r.dest_lo);
        r.shape = rev(&r.shape);
    }
    for d in const_data.iter_mut() {
        if !order_free(&d.shape) {
            d.values = const_pool::transposed(&d.values, &d.shape, payloads, || {
                reversed_offsets(&d.shape)
            });
        }
        d.shape = rev(&d.shape);
    }
    for g in index_gathers.iter_mut() {
        let n_out = g.shape.len() as u8;
        g.axes = g
            .axes
            .iter()
            .rev()
            .map(|a| match *a {
                GatherAxis::Affine { axis, off } => GatherAxis::Affine {
                    axis: n_out - 1 - axis,
                    off,
                },
                other => other,
            })
            .collect();
        g.src_shape = rev(&g.src_shape);
        g.shape = rev(&g.shape);
    }
    for g in data_gathers.iter_mut() {
        let n_out = g.shape.len() as u8;
        g.subs = rev(&g.subs);
        if let ScalarReadKind::ConstArray { policy, .. } = &mut g.kind {
            *policy = rev(policy);
        }
        g.src_shape = rev(&g.src_shape);
        g.shape = rev(&g.shape);
        g.reversed = !g.reversed;
        if let Some(o) = &mut g.order {
            o.axes = o.axes.iter().map(|&a| n_out - 1 - a).collect();
            o.lo = rev(&o.lo);
        }
    }
    for t in gather_tables.iter_mut() {
        if !order_free(&t.src_shape) {
            for p in t.pos.iter_mut().filter(|p| **p != GATHER_GHOST) {
                *p = reversed_flat(*p as usize, &t.src_shape) as u32;
            }
        }
        t.src_shape = rev(&t.src_shape);
        t.run = consecutive_run(&t.pos);
    }
    for w in dy_writes.iter_mut() {
        w.dest_lo = rev(&w.dest_lo);
        if let Some(pos) = &mut w.scatter {
            let shape = &slots[w.slot as usize].shape;
            if !order_free(shape) {
                let mut out = vec![0usize; pos.len()];
                for (k, &p) in pos.iter().enumerate() {
                    out[reversed_flat(k, shape)] = p;
                }
                *pos = out;
            }
        }
    }

    for s in slots.iter_mut() {
        s.shape = rev(&s.shape);
        s.origin = rev(&s.origin);
    }
    for sv in state_vars.iter_mut() {
        sv.shape = rev(&sv.shape);
        sv.origin = rev(&sv.origin);
    }
}

/// The length of the runs of consecutive positions `pos` consists of, or 1
/// when they are not all as long as the first, or too short to be worth a copy
/// each.
fn consecutive_run(pos: &[u32]) -> u32 {
    const SHORTEST: usize = 8;
    let follows = |w: &[u32]| w[0] != GATHER_GHOST && w[0].checked_add(1) == Some(w[1]);
    let run = 1 + pos.windows(2).take_while(|w| follows(w)).count();
    let whole = run >= SHORTEST
        && run < GATHER_GHOST as usize
        && pos.len().is_multiple_of(run)
        && pos
            .chunks_exact(run)
            .all(|r| r[run - 1] != GATHER_GHOST && r.windows(2).all(follows));
    if whole { run as u32 } else { 1 }
}

/// A gather plan in reversed coordinates: source axis `d` of `m` becomes
/// `m - 1 - d`, output axis `a` of `n` becomes `n - 1 - a`, and the mapped
/// axes keep pairing with the same source axes.
fn reverse_plan(plan: &mut GatherPlan) {
    let m = plan.src_shape.len();
    let mut fixed: SmallVec<[(usize, usize); 4]> = plan
        .fixed_desc
        .iter()
        .map(|&(d, i)| (m - 1 - d, i))
        .collect();
    fixed.sort_unstable_by_key(|&(d, _)| std::cmp::Reverse(d));
    let r = plan.perm.len();
    debug_assert_eq!(r, plan.mapped.iter().filter(|&&b| b).count());
    let perm: SmallVec<[usize; 4]> = (0..r).map(|q| r - 1 - plan.perm[r - 1 - q]).collect();
    plan.fixed_desc = fixed;
    plan.perm = perm;
    plan.mapped = rev(&plan.mapped);
    plan.segs = plan.segs.iter().rev().cloned().collect();
    plan.shape = rev(&plan.shape);
    plan.origin = rev(&plan.origin);
    plan.src_shape = rev(&plan.src_shape);
    plan.src_origin = rev(&plan.src_origin);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversed_flat_is_the_column_major_offset() {
        let shape = [2usize, 3, 4];
        let mut offsets = reversed_offsets(&shape);
        // Row-major offset of (i, j, k) is 12i + 4j + k; column-major is
        // i + 2j + 6k.
        for i in 0..2 {
            for j in 0..3 {
                for k in 0..4 {
                    assert_eq!(reversed_flat(12 * i + 4 * j + k, &shape), i + 2 * j + 6 * k);
                    assert_eq!(offsets.next(), Some(i + 2 * j + 6 * k));
                }
            }
        }
    }

    #[test]
    fn order_free_boxes() {
        assert!(order_free(&[]));
        assert!(order_free(&[7]));
        assert!(order_free(&[1, 7, 1]));
        assert!(!order_free(&[2, 7]));
    }
}
