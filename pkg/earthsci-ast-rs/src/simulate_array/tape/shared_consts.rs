//! Constant tables read where the program holds them.
//!
//! An inline array literal or a payload the build knows is held once, on the
//! program ([`ProgramTables::const_data`], shared between programs by the
//! constant pool). Written by an [`Instr::ConstArray`], it was also copied
//! into the slab of every execution context that ran the program's CONST
//! section: each thread, each caller and each batched frame of a function
//! held its own copy, and each priming of a context copied it again. A
//! function called N times in a row with an N-entry table copied N² values;
//! N such functions alive at once held N² values.
//!
//! This pass gives such a slot no storage. Every read of it becomes
//! [`Operand::Const`] or [`SrcRef::Const`], which the executor resolves to
//! the payload itself, as it resolves a state variable to the state vector:
//! one pointer per operand per run, then the same loops as before. The
//! `ConstArray` is dropped. Every value read is the payload's, so nothing a
//! program computes changes.
//!
//! A gather of such a table whose value is no larger than the table (a
//! slice, a reshape or a permutation; [`super::narrow`]'s narrow copy of a
//! broadcast table, read again by a repeating fused read) is evaluated at
//! build time into a payload of its own and read in place the same way.
//! A gather that broadcasts a table into a larger box stays, for fusion to
//! read with stride 0 (or lay out one period per window, in the worker's own
//! chunk registers).
//!
//! A slot keeps its storage, and its `ConstArray`, where it is not a plain
//! immutable table read through an operand or a source: when something else
//! also writes it, when it is scalar or does not start at 1 on every axis,
//! when the program exports it, when an instruction reads it only by its
//! slot (a lane program's per-lane slot, a segmented reduction, a region's
//! base, a `dy` write), or when its instruction sits inside a conditional
//! region or a recurrence body.

use super::ir::*;

/// Read every eligible constant table in place (module docs). Returns how
/// many instructions it dropped: `ConstArray`s, gathers folded into
/// payloads and the gathers only those read.
pub(super) fn share_constants(prog: &mut TapeProgram) -> usize {
    let mut n = share_const_arrays(prog);
    if n == 0 {
        return 0;
    }
    loop {
        let folded = fold_const_gathers(prog);
        if folded == 0 {
            break;
        }
        n += folded;
    }
    n
}

/// Whether slot `s` (defined once, outside a conditional) can be read as a
/// payload: an array whose box starts at 1, not exported, and read only
/// through operands and sources.
fn payload_slot(prog: &TapeProgram, du: &DefUse, s: SlotId, tables: &SlotTables) -> bool {
    let d = &prog.tables.slots[s as usize];
    if d.scalar
        || d.shape.is_empty()
        || d.origin.iter().any(|&o| o != 1)
        || prog.exports.iter().any(|&(_, e)| e == s)
    {
        return false;
    }
    du.readers[s as usize].iter().all(|&r| {
        let mut ok = true;
        raw_reads(&prog.instrs[r as usize], tables, |x| ok &= x != s);
        ok
    })
}

/// Rewrite every read of a slot `to_const` maps into a read of that
/// payload.
fn rewrite_reads(prog: &mut TapeProgram, to_const: &[Option<u32>]) {
    let (instrs, mut tables) = prog.instrs_and_tables_mut();
    for ins in instrs.iter_mut() {
        ins.for_each_read_ref_mut(&mut tables, |r| match r {
            ReadRef::Op(o) => {
                if let Operand::Slot(s) = *o
                    && let Some(d) = to_const[s as usize]
                {
                    *o = Operand::Const(d);
                }
            }
            ReadRef::Src(src) => {
                if let SrcRef::Slot(s) = *src
                    && let Some(d) = to_const[s as usize]
                {
                    *src = SrcRef::Const(d);
                }
            }
            ReadRef::Raw(s) => debug_assert!(to_const[s as usize].is_none()),
        });
    }
    // Every read was rewritten: no instruction still reads such a slot.
    let tables = prog.slot_tables();
    for ins in &prog.instrs {
        ins.for_each_read(&tables, |s| {
            assert!(
                to_const[s as usize].is_none(),
                "a read of constant slot {s} that names no operand or source"
            );
        });
    }
}

/// One sweep of folding gathers of constant tables into payloads of their
/// own. A gather (once, outside a conditional) of a payload, or of a slot
/// such a gather defines, has a value the build knows. Where that value is
/// no larger than the table it comes from (a slice, a reshape, a
/// permutation: a narrow copy of `super::narrow`, say) and its slot can be
/// read as a payload, it becomes one, held once on the program, and the
/// gather is dropped; a gather only such folds read is dropped too. A
/// gather that broadcasts a table into a larger box stays, for fusion to
/// read with stride 0. Returns how many instructions it dropped.
fn fold_const_gathers(prog: &mut TapeProgram) -> usize {
    use std::sync::Arc;

    let du = DefUse::of(prog);
    let guarded = prog.guarded_positions();
    let tables = prog.slot_tables();
    // Per slot: its build-time value and the size of the table it comes
    // from, for slots a constant gather defines.
    let mut known: Vec<Option<(Arc<Vec<f64>>, usize)>> = vec![None; prog.tables.slots.len()];
    let mut folds: Vec<(usize, SlotId, Arc<Vec<f64>>)> = Vec::new();
    for (pc, ins) in prog.instrs.iter().enumerate() {
        let Instr::Gather { src, plan, out } = ins else {
            continue;
        };
        if guarded[pc] || du.n_defs[*out as usize] != 1 {
            continue;
        }
        let (vals, shape, root): (Arc<Vec<f64>>, &[usize], usize) = match *src {
            SrcRef::Const(d) => {
                let cd = &prog.tables.const_data[d as usize];
                (Arc::clone(&cd.values), &cd.shape, cd.values.len())
            }
            SrcRef::Slot(s) => match &known[s as usize] {
                Some((v, root)) => (Arc::clone(v), &prog.tables.slots[s as usize].shape, *root),
                None => continue,
            },
            SrcRef::State(_) => continue,
        };
        let plan = &prog.tables.plans[*plan as usize];
        if plan.src_shape[..] != *shape || plan.shape != prog.tables.slots[*out as usize].shape {
            continue;
        }
        let v = Arc::new(super::exec::gather_values(plan, &vals, shape));
        if v.len() <= root && payload_slot(prog, &du, *out, &tables) {
            folds.push((pc, *out, Arc::clone(&v)));
        }
        known[*out as usize] = Some((v, root));
    }
    if folds.is_empty() {
        return 0;
    }
    let mut to_const: Vec<Option<u32>> = vec![None; prog.tables.slots.len()];
    for (_, out, v) in &folds {
        let shape = &prog.tables.slots[*out as usize].shape;
        // A value the program already holds (an identity gather, say) is
        // that payload, or shares its elements.
        let same = prog
            .tables
            .const_data
            .iter()
            .position(|c| Arc::ptr_eq(&c.values, v) || c.values[..] == v[..]);
        let d = match same {
            Some(d) if prog.tables.const_data[d].shape == *shape => d,
            _ => {
                let values = same.map_or_else(
                    || Arc::clone(v),
                    |d| Arc::clone(&prog.tables.const_data[d].values),
                );
                let shape = shape.clone();
                prog.tables
                    .const_data
                    .push(ConstArrayData { shape, values });
                prog.tables.const_data.len() - 1
            }
        };
        to_const[*out as usize] = Some(d as u32);
    }
    rewrite_reads(prog, &to_const);
    let mut drop: Vec<usize> = folds.iter().map(|&(pc, _, _)| pc).collect();
    // The gathers of known values nothing reads any more, last first so
    // that a gather read only by a dropped one goes too.
    let du = DefUse::of(prog);
    let mut gone = vec![false; prog.instrs.len()];
    for &pc in &drop {
        gone[pc] = true;
    }
    for pc in (0..prog.instrs.len()).rev() {
        let Instr::Gather { out, .. } = &prog.instrs[pc] else {
            continue;
        };
        if gone[pc]
            || known[*out as usize].is_none()
            || prog.exports.iter().any(|&(_, e)| e == *out)
        {
            continue;
        }
        if du.readers[*out as usize].iter().all(|&r| gone[r as usize]) {
            gone[pc] = true;
            drop.push(pc);
        }
    }
    drop.sort_unstable();
    let n = drop.len();
    prog.splice(drop.into_iter().map(|pc| (pc..pc + 1, Vec::new())));
    n
}

/// Rewrite every eligible `ConstArray`'s reads into reads of its payload
/// and drop it. Returns how many it dropped.
fn share_const_arrays(prog: &mut TapeProgram) -> usize {
    let du = DefUse::of(prog);
    let guarded = prog.guarded_positions();
    let exported: Vec<SlotId> = prog.exports.iter().map(|&(_, s)| s).collect();
    let mut drops: Vec<(usize, SlotId, u32)> = Vec::new();
    for (pc, ins) in prog.instrs.iter().enumerate() {
        let Instr::ConstArray { data, out } = *ins else {
            continue;
        };
        let d = &prog.tables.slots[out as usize];
        let cd = &prog.tables.const_data[data as usize];
        if guarded[pc]
            || du.n_defs[out as usize] != 1
            || d.scalar
            || d.shape.is_empty()
            || d.origin.iter().any(|&o| o != 1)
            || d.shape[..] != cd.shape[..]
            || exported.contains(&out)
        {
            continue;
        }
        let readers = &du.readers[out as usize];
        let tables = prog.slot_tables();
        let in_place = readers.iter().all(|&r| {
            let mut ok = true;
            // A read held only as a slot cannot name the payload.
            raw_reads(&prog.instrs[r as usize], &tables, |s| ok &= s != out);
            ok
        });
        if in_place {
            drops.push((pc, out, data));
        }
    }
    if drops.is_empty() {
        return 0;
    }
    let mut to_const: Vec<Option<u32>> = vec![None; prog.tables.slots.len()];
    for &(_, out, data) in &drops {
        to_const[out as usize] = Some(data);
    }
    rewrite_reads(prog, &to_const);
    let n = drops.len();
    prog.splice(drops.into_iter().map(|(pc, _, _)| (pc..pc + 1, Vec::new())));
    n
}

/// Every slot `ins` reads only as a slot id ([`ReadRef::Raw`]).
fn raw_reads(ins: &Instr, t: &SlotTables, mut f: impl FnMut(SlotId)) {
    match ins {
        Instr::SegReduce { src, mask, .. } => {
            f(*src);
            if let Some(m) = mask {
                f(*m);
            }
        }
        Instr::Region { base, .. } => f(*base),
        Instr::Export { slot, .. } => f(*slot),
        Instr::DyWrite { write } => f(t.dy_writes[*write as usize].slot),
        Instr::Lanes { spec } => {
            let ls = &t.lanes[*spec as usize];
            for inp in ls.inputs.iter().filter(|i| i.kind == LaneKind::Slot) {
                for l in 0..ls.lanes as usize {
                    f(inp.ix.at(l));
                }
            }
        }
        Instr::ScalarRead { spec, .. } => {
            if let ScalarReadKind::SelfRead { sweep } = t.scalar_reads[*spec as usize].kind {
                for &c in &t.sweeps[sweep as usize].coords {
                    f(c);
                }
            }
        }
        _ => {}
    }
}
