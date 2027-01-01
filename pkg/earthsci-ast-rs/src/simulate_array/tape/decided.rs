//! Selects whose condition the build knows along each row of a group: the
//! `decided_select` backend pass of the tape executor.
//!
//! One equation often states several cases by position,
//!
//! ```text
//! y[e, lane] = ifelse(e == 1, a[lane], ifelse(e == 2, b[lane], c[e, lane]))
//! ```
//!
//! and lowers to a fused group that computes every case for every element and
//! then picks one. The `static_select` pass lowers only the picked operand
//! where a condition has one value over the whole box. Here it has several:
//! one along each row, the elements of the innermost axis.
//!
//! This pass works the conditions out when the program is built and gives each
//! row the list of micro-ops that row needs ([`FusedSpec::by_row`]): a select
//! whose condition is known reads as the operand it takes, and micro-ops
//! nothing reads any more are left out. Rows with equal lists share one, so a
//! group holds at most one list per row, and neighbours that share one run
//! together where the group ran them together. The group, its box, its inputs and
//! its storage stay as they are, and an executor that ignores the lists
//! computes every micro-op, with the same bits.
//!
//! **What is known.** Arithmetic on the document's constants alone: indices,
//! literals and constant tables. A parameter, a supplied array or a state is
//! not, whatever its value, because a later call may give it another.
//!
//! **Same bits.** The micro-ops left are the same kernels on the same operands
//! in the same order.
//!
//! **Same faults.** Only arithmetic is left out. What can raise a fault (a
//! checked read, a call) is an instruction of its own outside every group, or
//! the read of a position the group is given, which every row still makes. So
//! an observed is still evaluated over its whole range, and its faults are
//! raised whichever element a consumer picks.
//!
//! **Where it applies.** To the groups [`ShortCode`] runs, and of those to the
//! ones the lists make cheaper ([`cost`]): a group over rows of a few lanes may
//! be read in one go, which splitting it into rows would end.
//!
//! [`ShortCode`]: super::exec::ShortCode

use super::fuse::{
    allocate_registers, direct_stores, for_each_operand, for_each_operand_mut, micro_out, prec_at,
    set_micro_out,
};
use super::ir::*;
use crate::precision::Precision;
use crate::simulate_array::{binary_kernel_of, unary_kernel_of};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::ops::Range;

/// The values, by slot, that the build-time section computes from constants
/// alone, of those a select's condition is made of.
pub(super) struct BuildTime(Vec<Option<Vec<f64>>>);

impl BuildTime {
    /// To be taken before fusion, which drops instructions it absorbs.
    pub(super) fn of(prog: &TapeProgram) -> BuildTime {
        let mut known: Vec<Option<Vec<f64>>> = vec![None; prog.tables.slots.len()];
        let consts = prog.section_range(Cadence::Const);
        let tables = prog.slot_tables();
        // The slots the conditions of later sections are made of.
        let mut asked = vec![false; known.len()];
        for (pc, ins) in prog.instrs.iter().enumerate().rev() {
            if let Instr::Select {
                cond: Operand::Slot(s),
                ..
            } = ins
                && !consts.contains(&pc)
            {
                asked[*s as usize] = true;
            }
            let mut wanted = false;
            ins.for_each_def(&tables, |s| wanted |= asked[s as usize]);
            if wanted {
                ins.for_each_read(&tables, |s| asked[s as usize] = true);
            }
        }
        if !asked.contains(&true) || crate::precision::is_f32() {
            return BuildTime(known);
        }
        let du = DefUse::of(prog);
        let guarded = prog.guarded_positions();
        for pc in consts {
            let mut out = None;
            prog.instrs[pc].for_each_def(&tables, |s| out = Some(s));
            if let Some(s) = out
                && asked[s as usize]
                && du.n_defs[s as usize] == 1
                && !guarded[pc]
                && prec_at(prog, pc) != Some(Precision::Float32)
            {
                known[s as usize] = value_of(prog, &known, &prog.instrs[pc]);
            }
        }
        BuildTime(known)
    }

    fn source<'a>(&'a self, prog: &'a TapeProgram, src: &SrcRef) -> Option<&'a [f64]> {
        match *src {
            SrcRef::Const(d) => Some(&prog.tables.const_data[d as usize].values),
            SrcRef::Slot(s) => self.0[s as usize].as_deref(),
            SrcRef::State(_) => None,
        }
    }

    fn scalar(&self, o: &Operand) -> Option<f64> {
        match *o {
            Operand::Lit(v) => Some(v),
            Operand::Slot(s) => match self.0[s as usize].as_deref() {
                Some(&[v]) => Some(v),
                _ => None,
            },
            _ => None,
        }
    }
}

/// The value of an instruction of the build-time section, when its operands
/// are known and it is one of the forms a condition is made of.
fn value_of(prog: &TapeProgram, known: &[Option<Vec<f64>>], ins: &Instr) -> Option<Vec<f64>> {
    let shape = |s: SlotId| &prog.tables.slots[s as usize].shape;
    // An operand over the box of `out`, an axis of extent 1 repeated.
    let over = |o: &Operand, out: SlotId| -> Option<Vec<f64>> {
        let to = shape(out);
        let n = to.iter().product();
        let (v, from) = match o {
            Operand::Lit(v) => return Some(vec![*v; n]),
            Operand::Slot(s) => (known[*s as usize].as_deref()?, shape(*s)),
            Operand::Const(d) => {
                let c = &prog.tables.const_data[*d as usize];
                (c.values.as_slice(), &c.shape)
            }
            _ => return None,
        };
        if from.is_empty() {
            return Some(vec![*v.first()?; n]);
        }
        let fits = |(&a, &b): (&usize, &usize)| a == b || a == 1;
        if from.len() != to.len() || !from.iter().zip(to).all(fits) {
            return None;
        }
        let at = |flat: usize| {
            let (mut rest, mut off, mut stride) = (flat, 0, 1);
            for a in (0..to.len()).rev() {
                if from[a] > 1 {
                    off += rest % to[a] * stride;
                }
                rest /= to[a];
                stride *= from[a];
            }
            v[off]
        };
        Some((0..n).map(at).collect())
    };
    match ins {
        Instr::ConstArray { data, .. } => {
            Some(prog.tables.const_data[*data as usize].values.to_vec())
        }
        Instr::Ramp { axis, lo, out } => {
            let (sh, axis) = (shape(*out), *axis as usize);
            let inner: usize = sh[axis + 1..].iter().product();
            let at = |flat: usize| (*lo + (flat / inner % sh[axis]) as i64) as f64;
            Some((0..sh.iter().product()).map(at).collect())
        }
        Instr::Fill { v: a, out } | Instr::Copy { a, out } => over(a, *out),
        Instr::Neg { a, out } => Some(over(a, *out)?.iter().map(|x| -x).collect()),
        Instr::Un { op, a, out } => {
            let f = unary_kernel_of(*op);
            Some(over(a, *out)?.iter().map(|&x| f(x)).collect())
        }
        Instr::Bin { op, a, b, out } => {
            let (f, a, b) = (binary_kernel_of(*op), over(a, *out)?, over(b, *out)?);
            Some(a.iter().zip(&b).map(|(&x, &y)| f(x, y)).collect())
        }
        Instr::Select { cond, a, b, out } => {
            let (c, a, b) = (over(cond, *out)?, over(a, *out)?, over(b, *out)?);
            let pick = |k: usize| if c[k] != 0.0 { a[k] } else { b[k] };
            Some((0..c.len()).map(pick).collect())
        }
        Instr::Gather { src, plan, out } => {
            let v = match src {
                SrcRef::Const(d) => prog.tables.const_data[*d as usize].values.as_slice(),
                SrcRef::Slot(s) => known[*s as usize].as_deref()?,
                SrcRef::State(_) => return None,
            };
            let plan = &prog.tables.plans[*plan as usize];
            (plan.shape == *shape(*out) && plan.src_shape.iter().product::<usize>() == v.len())
                .then(|| super::exec::gather_values(&[plan], v))
        }
        _ => None,
    }
}

/// Give each group [`FusedSpec::by_row`] where a select is decided along some
/// row and the lists cost less. Returns how many groups have lists.
pub(super) fn decide_selects(prog: &mut TapeProgram, known: &BuildTime) -> usize {
    let lists: Vec<_> = (prog.fused.iter())
        .map(|fs| lists_of(prog, fs, known))
        .collect();
    let mut n = 0;
    for (fs, by_row) in prog.fused.iter_mut().zip(lists) {
        n += usize::from(by_row.is_some());
        fs.by_row = by_row.map(Box::new);
    }
    n
}

/// A group's micro-ops, each defining the register of its own number.
struct Renamed {
    micro: Vec<MicroOp>,
    /// What defines each output, then the value a reduction folds.
    outs: Vec<GroupIx>,
}

impl Renamed {
    fn of(fs: &FusedSpec) -> Option<Renamed> {
        if fs.micro.len() >= GroupIx::MAX as usize {
            return None;
        }
        let mut by = vec![0; fs.n_regs as usize];
        let mut micro = fs.micro.clone();
        for (i, op) in micro.iter_mut().enumerate() {
            for_each_operand_mut(op, |m| {
                if let MRef::Reg(r) = m {
                    *r = by[*r as usize];
                }
            });
            by[micro_out(op) as usize] = i as GroupIx;
            set_micro_out(op, i as GroupIx);
        }
        let regs = fs.outputs.iter().map(|o| o.0);
        let regs = regs.chain(fs.reduce.as_ref().map(|r| r.reg));
        let outs = regs.map(|r| by[r as usize]).collect();
        Some(Renamed { micro, outs })
    }

    /// The micro-ops left when select `i` takes the side `taken[i]` says, or
    /// `None` when they need more registers than the group has.
    fn list(&self, fs: &FusedSpec, taken: &[Option<bool>]) -> Option<MicroList> {
        let mut is_out = vec![false; self.micro.len()];
        for &o in &self.outs {
            is_out[o as usize] = true;
        }
        // What a read of each register reads instead.
        let mut reads: Vec<MRef> = (0..self.micro.len())
            .map(|i| MRef::Reg(i as GroupIx))
            .collect();
        let mut ops = self.micro.clone();
        for (i, op) in ops.iter_mut().enumerate() {
            for_each_operand_mut(op, |m| {
                if let MRef::Reg(r) = m {
                    *m = reads[*r as usize];
                }
            });
            let (Some(side), MicroOp::Select { a, b, out, .. }) = (taken[i], &*op) else {
                continue;
            };
            let side = if side { *a } else { *b };
            if is_out[i] && !matches!(side, MRef::Reg(_)) {
                // An output or a folded value is read from a register.
                *op = MicroOp::Mov { a: side, out: *out };
            } else {
                reads[i] = side;
            }
        }
        let out_of = |o: GroupIx| match reads[o as usize] {
            MRef::Reg(r) => r,
            _ => o,
        };
        let outs: SmallVec<[GroupIx; 4]> = self.outs.iter().map(|&o| out_of(o)).collect();
        // Leave out what nothing reads.
        let mut live = vec![false; ops.len()];
        for &o in &outs {
            live[o as usize] = true;
        }
        for i in (0..ops.len()).rev() {
            if live[i] {
                for_each_operand(&ops[i], |m| {
                    if let MRef::Reg(r) = m {
                        live[*r as usize] = true;
                    }
                });
            }
        }
        let mut number = vec![0; ops.len()];
        let mut micro = Vec::new();
        for (i, mut op) in ops.into_iter().enumerate().filter(|(i, _)| live[*i]) {
            for_each_operand_mut(&mut op, |m| {
                if let MRef::Reg(r) = m {
                    *r = number[*r as usize];
                }
            });
            number[i] = micro.len() as GroupIx;
            set_micro_out(&mut op, number[i]);
            micro.push(op);
        }
        let slots = fs.outputs.iter().map(|o| o.1);
        let slots = slots.chain(fs.reduce.as_ref().map(|r| r.out));
        let mut outputs: SmallVec<[(GroupIx, SlotId); 2]> = (outs.iter())
            .map(|&o| number[o as usize])
            .zip(slots)
            .collect();
        if allocate_registers(&mut micro, &mut outputs) > fs.n_regs {
            return None;
        }
        let reduce = fs.reduce.as_ref().and_then(|_| outputs.pop()).map(|o| o.0);
        Some(MicroList {
            direct: direct_stores(&micro, &outputs, reduce),
            outputs: outputs.iter().map(|o| o.0).collect(),
            reduce,
            micro,
        })
    }
}

/// The value input `inp` has at each of the elements `at` of `run`, if it is
/// one.
fn along(v: &[f64], inp: &FusedInput, run: &FusedRun, at: Range<usize>) -> Option<f64> {
    let value = |k: usize| -> Option<f64> {
        let flat = run.out_off as usize + k;
        if let Some(g) = &inp.gather {
            return match g.src_offset(flat) {
                Some(o) => v.get(o as usize).copied(),
                None => Some(0.0),
            };
        }
        match inp.shifted_ix.map(|s| run.in_off[s as usize]) {
            None => v.get(flat).copied(),
            Some(GHOST_OFF) => Some(0.0),
            Some(o) => v.get((o + k as i64 * inp.elem_stride) as usize).copied(),
        }
    };
    let first = value(at.start)?;
    at.skip(1)
        .all(|k| value(k).is_some_and(|x| x.to_bits() == first.to_bits()))
        .then_some(first)
}

/// The value of a micro-op over one value per operand.
fn micro_value(op: &MicroOp, get: impl Fn(&MRef) -> Option<f64>) -> Option<f64> {
    Some(match op {
        MicroOp::Bin { op, a, b, .. } => binary_kernel_of(*op)(get(a)?, get(b)?),
        MicroOp::Un { op, a, .. } => unary_kernel_of(*op)(get(a)?),
        MicroOp::Neg { a, .. } => -get(a)?,
        MicroOp::Mov { a, .. } => get(a)?,
        MicroOp::Select { cond, a, b, .. } => get(if get(cond)? != 0.0 { a } else { b })?,
        MicroOp::Bin2 {
            op1,
            a,
            b,
            op2,
            c,
            swap,
            ..
        } => {
            let (t, c) = (binary_kernel_of(*op1)(get(a)?, get(b)?), get(c)?);
            let f = binary_kernel_of(*op2);
            if *swap { f(c, t) } else { f(t, c) }
        }
        MicroOp::Scan { .. } | MicroOp::Load { .. } => return None,
    })
}

fn lists_of(prog: &TapeProgram, fs: &FusedSpec, known: &BuildTime) -> Option<RowLists> {
    let select = |m: &MicroOp| matches!(m, MicroOp::Select { .. });
    if !fs.micro.iter().any(select) || !super::exec::runs_short(fs) || crate::precision::is_f32() {
        return None;
    }
    let all = Renamed::of(fs)?;
    let inputs: Vec<Option<&[f64]>> = (fs.inputs.iter())
        .map(|i| known.source(prog, &i.src).filter(|_| i.index.is_none()))
        .collect();
    let scalars: Vec<Option<f64>> = fs.scalars.iter().map(|o| known.scalar(o)).collect();
    // The micro-ops that may have a value, and of those the ones a condition
    // is made of.
    let mut may = vec![false; all.micro.len()];
    for (i, op) in all.micro.iter().enumerate() {
        let mut ok = !matches!(op, MicroOp::Scan { .. } | MicroOp::Load { .. });
        for_each_operand(op, |m| {
            ok &= match *m {
                MRef::Reg(r) => may[r as usize],
                MRef::In(k) => inputs[k as usize].is_some(),
                MRef::Scal(k) => scalars[k as usize].is_some(),
            }
        });
        may[i] = ok;
    }
    let mut asked = vec![false; may.len()];
    let mut asked_in = vec![false; inputs.len()];
    let mut any = false;
    for (i, op) in all.micro.iter().enumerate().rev() {
        let mut ask = |m: &MRef| match *m {
            MRef::Reg(r) => asked[r as usize] |= may[r as usize],
            MRef::In(k) => asked_in[k as usize] |= inputs[k as usize].is_some(),
            MRef::Scal(_) => {}
        };
        if let MicroOp::Select { cond, .. } = op {
            ask(cond);
            any |= match *cond {
                MRef::Reg(r) => may[r as usize],
                MRef::In(k) => inputs[k as usize].is_some(),
                MRef::Scal(k) => scalars[k as usize].is_some(),
            };
        }
        if asked[i] {
            for_each_operand(op, |m| match *m {
                MRef::Reg(r) => asked[r as usize] = true,
                MRef::In(k) => asked_in[k as usize] = true,
                MRef::Scal(_) => {}
            });
        }
    }
    if !any {
        return None;
    }
    let row = *fs.shape.last()?;
    let runs = fs.schedule.expanded();
    // Every row of a run that holds several is a stretch of its own, until the
    // next one takes the same list.
    if fs.n_elems() / row > MAX_STRETCHES {
        return None;
    }
    let mut out = RowLists {
        lists: Vec::new(),
        stretches: Vec::new(),
    };
    // The list for each way the selects are decided.
    let mut by: FxHashMap<Vec<Option<bool>>, u16> = FxHashMap::default();
    for (k, run) in runs.iter().enumerate() {
        let (first, n) = (run.out_off as usize, run.len as usize);
        let mut from = 0;
        while from < n {
            let len = (row - (first + from) % row).min(n - from);
            let ins: SmallVec<[Option<f64>; 8]> = (inputs.iter().zip(&fs.inputs).zip(&asked_in))
                .map(|((v, inp), &asked)| {
                    along((*v).filter(|_| asked)?, inp, run, from..from + len)
                })
                .collect();
            let mut vals: Vec<Option<f64>> = vec![None; all.micro.len()];
            let mut taken: Vec<Option<bool>> = vec![None; all.micro.len()];
            for (i, op) in all.micro.iter().enumerate() {
                let get = |m: &MRef| match *m {
                    MRef::Reg(r) => vals[r as usize],
                    MRef::In(k) => ins[k as usize],
                    MRef::Scal(k) => scalars[k as usize],
                };
                if let MicroOp::Select { cond, .. } = op {
                    taken[i] = get(cond).map(|c| c != 0.0);
                }
                if asked[i] {
                    let v = micro_value(op, get);
                    vals[i] = v;
                }
            }
            let list = match by.get(&taken) {
                Some(&l) => l,
                None => {
                    let list = all.list(fs, &taken)?;
                    let at = match out.lists.iter().position(|l| *l == list) {
                        Some(at) => at,
                        None => {
                            out.lists.push(list);
                            out.lists.len() - 1
                        }
                    };
                    by.insert(taken, at as u16);
                    at as u16
                }
            };
            match out.stretches.last_mut() {
                Some(s) if s.run as usize == k && s.list == list => s.len += len as u32,
                _ => out.stretches.push(Stretch {
                    run: k as u32,
                    from: from as u32,
                    len: len as u32,
                    list,
                }),
            }
            from += len;
        }
    }
    let with = |s: &Stretch| cost(out.lists[s.list as usize].micro.len(), s.len as usize);
    let without = |r: &FusedRun| cost(fs.micro.len(), r.len as usize);
    (out.stretches.iter().map(with).sum::<usize>() < runs.iter().map(without).sum()).then_some(out)
}

/// The most stretches of a group: each has a piece laid out, and a list may be
/// its own.
const MAX_STRETCHES: usize = 1024;

/// About how many instructions `ops` micro-ops take over `len` elements: to set
/// a piece up, to start a loop and for a block of it. A short row costs mostly
/// the first two, so that a box of short rows read in one go may cost less than
/// its rows one by one.
fn cost(ops: usize, len: usize) -> usize {
    const PIECE: usize = 40;
    const LOOP: usize = 15;
    const PER_BLOCK: usize = 4;
    let (pieces, blocks) = (
        len.div_ceil(super::exec::SHORT),
        len.div_ceil(super::exec::BLOCK),
    );
    pieces * (PIECE + ops * LOOP) + blocks * ops * PER_BLOCK
}
