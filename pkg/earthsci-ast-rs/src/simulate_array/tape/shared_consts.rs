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
//! A slot keeps its storage, and its `ConstArray`, where it is not a plain
//! immutable table read through an operand or a source: when something else
//! also writes it, when it is scalar or does not start at 1 on every axis,
//! when the program exports it, when an instruction reads it only by its
//! slot (a lane program's per-lane slot, a segmented reduction, a region's
//! base, a `dy` write), or when its instruction sits inside a conditional
//! region or a recurrence body.

use super::ir::*;

/// Read every eligible constant table in place (module docs). Returns how
/// many `ConstArray` instructions it dropped.
pub(super) fn share_constants(prog: &mut TapeProgram) -> usize {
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
    // Every read was rewritten: no instruction still reads a dropped slot.
    let tables = prog.slot_tables();
    for ins in &prog.instrs {
        ins.for_each_read(&tables, |s| {
            assert!(
                to_const[s as usize].is_none(),
                "a read of constant slot {s} that names no operand or source"
            );
        });
    }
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
