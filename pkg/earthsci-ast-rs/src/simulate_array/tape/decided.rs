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
//! **Where it applies.** To the groups the lists make cheaper by estimate
//! ([`cost`]), which [`ShortCode`] then runs: a group over rows of a few lanes
//! may be read in one go, which splitting it into rows would end, and a large
//! box otherwise runs in loops that cost less per element ([`cost_in_chunks`]).
//!
//! [`ShortCode`]: super::exec::ShortCode

use super::fuse::{
    allocate_registers, direct_stores, for_each_operand, for_each_operand_mut, micro_out, prec_at,
    set_micro_out,
};
use super::ir::*;
use crate::precision::Precision;
use crate::simulate_array::{DimU, binary_kernel_of, unary_kernel_of};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::ops::Range;

/// A value over a box, held once along each axis over which it repeats.
#[derive(Clone)]
struct Known {
    shape: DimU,
    /// Per axis the box's extent, or 1 where the value repeats.
    held: DimU,
    values: Vec<f64>,
}

impl Known {
    /// Where element `flat` of a box of extents `shape` is held.
    fn offset(held: &[usize], shape: &[usize], flat: usize) -> usize {
        let (mut rest, mut off, mut stride) = (flat, 0, 1);
        for a in (0..shape.len()).rev() {
            if held[a] > 1 {
                off += rest % shape[a] * stride;
            }
            rest /= shape[a];
            stride *= held[a];
        }
        off
    }

    /// The value of element `flat` of the box.
    fn at(&self, flat: usize) -> Option<f64> {
        let k = if self.held == self.shape {
            flat
        } else {
            Self::offset(&self.held, &self.shape, flat)
        };
        self.values.get(k).copied()
    }

    /// `f` of the operands' values, over `shape`.
    fn map(shape: &DimU, of: &[Known], f: impl Fn(&[f64]) -> f64) -> Known {
        let held: DimU = (0..shape.len())
            .map(|a| of.iter().map(|k| k.held[a]).max().unwrap_or(1))
            .collect();
        let mut args: SmallVec<[f64; 3]> = SmallVec::from_elem(0.0, of.len());
        let values = (0..held.iter().product())
            .map(|flat| {
                for (v, k) in args.iter_mut().zip(of) {
                    *v = k.values[Self::offset(&k.held, &held, flat)];
                }
                f(&args)
            })
            .collect();
        Known {
            shape: shape.clone(),
            held,
            values,
        }
    }

    /// Every element of the box.
    fn all(&self) -> Vec<f64> {
        if self.held == self.shape {
            return self.values.clone();
        }
        (0..self.shape.iter().product())
            .map(|flat| self.values[Self::offset(&self.held, &self.shape, flat)])
            .collect()
    }
}

/// The values, by slot, that the build-time section computes from constants
/// alone, of those a select's condition is made of.
pub(super) struct BuildTime(Vec<Option<Known>>);

impl BuildTime {
    /// To be taken before fusion, which drops instructions it absorbs.
    pub(super) fn of(prog: &TapeProgram) -> BuildTime {
        let mut known: Vec<Option<Known>> = vec![None; prog.tables.slots.len()];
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

    fn source(&self, prog: &TapeProgram, src: &SrcRef) -> Option<Known> {
        match *src {
            SrcRef::Const(d) => Some(constant(prog, d)),
            SrcRef::Slot(s) => self.0[s as usize].clone(),
            SrcRef::State(_) => None,
        }
    }

    fn scalar(&self, o: &Operand) -> Option<f64> {
        match *o {
            Operand::Lit(v) => Some(v),
            Operand::Slot(s) => match self.0[s as usize].as_ref()?.values[..] {
                [v] => Some(v),
                _ => None,
            },
            _ => None,
        }
    }
}

fn constant(prog: &TapeProgram, d: u32) -> Known {
    let c = &prog.tables.const_data[d as usize];
    Known {
        shape: c.shape.iter().copied().collect(),
        held: c.shape.iter().copied().collect(),
        values: c.values.to_vec(),
    }
}

/// `v` read through `plan`. An axis the plan repeats `v` along, or maps from an
/// axis `v` repeats along, stays held once.
fn gathered(plan: &GatherPlan, mut v: Known) -> Known {
    let mut once = plan.clone();
    let fixed = |a: usize| plan.fixed_desc.iter().any(|f| f.0 == a);
    let rest: Vec<usize> = (0..v.shape.len()).filter(|&a| !fixed(a)).collect();
    let mut mapped = plan.perm.iter().map(|&p| rest[p]);
    let mut kept = vec![false; v.shape.len()];
    for a in 0..plan.shape.len() {
        let from = plan.mapped[a].then(|| mapped.next().unwrap());
        let covered: usize = plan.segs[a].iter().map(|s| s.1).sum();
        let repeats = from.is_none_or(|s| v.held[s] == 1);
        if repeats && covered == plan.shape[a] && covered > 0 {
            once.shape[a] = 1;
            once.segs[a] = std::iter::once((0, 1, 0)).collect();
        } else if let Some(s) = from {
            kept[s] = true;
        }
    }
    // An axis read at one position, or held once, is an axis of extent 1.
    for f in &mut once.fixed_desc {
        if v.held[f.0] == 1 {
            f.1 = 0;
        }
    }
    if (0..kept.len()).any(|a| kept[a] && v.held[a] != v.shape[a]) {
        // Ghosts beside a value that repeats: read it written out.
        v.values = v.all();
        return Known {
            values: super::exec::gather_values(&[plan], &v.values),
            shape: plan.shape.clone(),
            held: plan.shape.clone(),
        };
    }
    once.src_shape = v.held.clone();
    Known {
        values: super::exec::gather_values(&[&once], &v.values),
        shape: plan.shape.clone(),
        held: once.shape,
    }
}

/// The value of an instruction of the build-time section, when its operands
/// are known and it is one of the forms a condition is made of.
fn value_of(prog: &TapeProgram, known: &[Option<Known>], ins: &Instr) -> Option<Known> {
    let shape = |s: SlotId| &prog.tables.slots[s as usize].shape;
    // An operand over the box of `out`, an axis of extent 1 repeated.
    let over = |o: &Operand, out: SlotId| -> Option<Known> {
        let to = shape(out);
        let one = |v: f64| Known {
            shape: to.clone(),
            held: SmallVec::from_elem(1, to.len()),
            values: vec![v],
        };
        let v = match o {
            Operand::Lit(v) => return Some(one(*v)),
            Operand::Slot(s) => known[*s as usize].clone()?,
            Operand::Const(d) => constant(prog, *d),
            _ => return None,
        };
        if v.shape.is_empty() {
            return Some(one(*v.values.first()?));
        }
        let fits = |(&a, &b): (&usize, &usize)| a == b || a == 1;
        if v.shape.len() != to.len() || !v.shape.iter().zip(to).all(fits) {
            return None;
        }
        Some(Known {
            shape: to.clone(),
            ..v
        })
    };
    let map = |of: &[Known], out: SlotId, f: &dyn Fn(&[f64]) -> f64| Known::map(shape(out), of, f);
    match ins {
        Instr::ConstArray { data, .. } => Some(constant(prog, *data)),
        Instr::Ramp { axis, lo, out } => {
            let (shape, axis) = (shape(*out).clone(), *axis as usize);
            let mut held: DimU = SmallVec::from_elem(1, shape.len());
            held[axis] = shape[axis];
            let values = (0..shape[axis]).map(|k| (*lo + k as i64) as f64);
            Some(Known {
                values: values.collect(),
                shape,
                held,
            })
        }
        Instr::Fill { v: a, out } | Instr::Copy { a, out } => over(a, *out),
        Instr::Neg { a, out } => Some(map(&[over(a, *out)?], *out, &|v| -v[0])),
        Instr::Un { op, a, out } => {
            let f = unary_kernel_of(*op);
            Some(map(&[over(a, *out)?], *out, &|v| f(v[0])))
        }
        Instr::Bin { op, a, b, out } => {
            let f = binary_kernel_of(*op);
            Some(map(&[over(a, *out)?, over(b, *out)?], *out, &|v| {
                f(v[0], v[1])
            }))
        }
        Instr::Select { cond, a, b, out } => {
            let of = [over(cond, *out)?, over(a, *out)?, over(b, *out)?];
            Some(map(&of, *out, &|v| if v[0] != 0.0 { v[1] } else { v[2] }))
        }
        Instr::Gather { src, plan, out } => {
            let v = match src {
                SrcRef::Const(d) => constant(prog, *d),
                SrcRef::Slot(s) => known[*s as usize].clone()?,
                SrcRef::State(_) => return None,
            };
            let plan = &prog.tables.plans[*plan as usize];
            if plan.shape != *shape(*out) || plan.src_shape != v.shape {
                return None;
            }
            Some(gathered(plan, v))
        }
        _ => None,
    }
}

/// Give each group [`FusedSpec::by_row`] where a select is decided along some
/// row and the lists cost less. Returns how many groups have lists.
pub(super) fn decide_selects(prog: &mut TapeProgram, known: &BuildTime) -> usize {
    let primed = super::fuse::primed_slots(prog);
    let lists: Vec<_> = (prog.fused.iter())
        .map(|fs| lists_of(prog, fs, known, &primed))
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
fn along(v: &Known, inp: &FusedInput, run: &FusedRun, at: Range<usize>) -> Option<f64> {
    let value = |k: usize| -> Option<f64> {
        let flat = run.out_off as usize + k;
        if let Some(g) = &inp.gather {
            return match g.src_offset(flat) {
                Some(o) => v.at(o as usize),
                None => Some(0.0),
            };
        }
        match inp.shifted_ix.map(|s| run.in_off[s as usize]) {
            None => v.at(flat),
            Some(GHOST_OFF) => Some(0.0),
            Some(o) => v.at((o + k as i64 * inp.elem_stride) as usize),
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

fn lists_of(
    prog: &TapeProgram,
    fs: &FusedSpec,
    known: &BuildTime,
    primed: &[bool],
) -> Option<RowLists> {
    let select = |m: &MicroOp| matches!(m, MicroOp::Select { .. });
    if !fs.micro.iter().any(select) || crate::precision::is_f32() {
        return None;
    }
    // A larger box read at positions the group is given stays with the loops
    // that read them chunk by chunk.
    let short = super::exec::runs_short(fs);
    if !short && fs.inputs.iter().any(|i| i.index.is_some()) {
        return None;
    }
    let all = Renamed::of(fs)?;
    let inputs: Vec<Option<Known>> = (fs.inputs.iter())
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
                    along(v.as_ref().filter(|_| asked)?, inp, run, from..from + len)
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
    // What a list costs over a row is counted from its own micro-ops and reads.
    let reads = |micro: &[MicroOp]| {
        let mut read = vec![false; fs.inputs.len()];
        for m in micro {
            for_each_operand(m, |r| {
                if let MRef::In(i) = *r {
                    read[i as usize] = true;
                }
            });
        }
        let gathered = |(inp, read): (&FusedInput, bool)| read && inp.gather.is_some();
        fs.inputs.iter().zip(read).filter(|x| gathered(*x)).count()
    };
    let lists: Vec<_> = (out.lists.iter())
        .map(|l| (l.micro.len(), reads(&l.micro)))
        .collect();
    let all = (fs.micro.len(), reads(&fs.micro));
    let n_in = fs.inputs.len();
    let with = |s: &Stretch| cost(lists[s.list as usize], n_in, s.len as usize);
    let without = |r: &FusedRun| match short {
        true => cost(all, n_in, r.len as usize),
        false => cost_in_chunks(all, r.len as usize),
    };
    let split: usize = out.stretches.iter().map(with).sum();
    let kept = fs.inputs.iter().any(|i| {
        let ready = super::fuse::ready_before_steps(primed, &i.src);
        ready && i.gather.as_deref().is_some_and(|g| g.whole)
    });
    let whole = runs.iter().map(without).sum::<usize>() + if kept { KEPT } else { 0 };
    #[cfg(test)]
    let (split, whole) = forced::weigh(split, whole);
    (split < whole).then_some(out)
}

/// The most stretches of a group: each has a piece laid out, and a list may be
/// its own.
const MAX_STRETCHES: usize = 1024;

/// About how many instructions a list of `ops` micro-ops and `reads` inputs
/// read through a plan takes over `len` elements of a group of `n_in` inputs
/// in the loops for short runs. Over a short row setting up costs the most, so
/// that a box of short rows run in one go may cost less than its rows one by
/// one.
///
/// **The numbers** are instructions, fitted to counts over the groups of the
/// chemistry column's equilibrium documents at 4 to 320 lanes, in a release
/// build on an Intel Xeon Gold 6248 with the AVX2 loops. Another processor
/// runs the same loops and so about the same instructions. The loops without
/// AVX2 and in WebAssembly take more per block; the numbers were not fitted to
/// them.
///
/// **When they are wrong** a program takes more instructions than with the pass
/// off. Its results are the same, whichever form is chosen.
///
/// **To fit them again** after a change of the loops, run
///
/// ```text
/// cargo test --release --lib the_cheaper_form_is_chosen -- --ignored --nocapture
/// ```
///
/// which prints the estimated and the counted instructions of both forms and
/// fails where the chosen one is dearer by more than its margin.
fn cost((ops, reads): (usize, usize), n_in: usize, len: usize) -> usize {
    /// To take up a piece of at most `SHORT` elements.
    const PIECE: usize = 60;
    /// To find one input of the group for a piece, read by the list or not.
    const INPUT: usize = 16;
    /// To copy one input where a piece does not end with a block.
    const PADDED: usize = 40;
    /// To start the loop of one micro-op over a piece.
    const LOOP: usize = 45;
    /// One micro-op over one block of `BLOCK` elements.
    const PER_BLOCK: usize = 10;
    let (pieces, blocks) = (
        len.div_ceil(super::exec::SHORT),
        len.div_ceil(super::exec::BLOCK),
    );
    let input = match len.is_multiple_of(super::exec::BLOCK) {
        true => INPUT,
        false => INPUT + PADDED,
    };
    pieces * (PIECE + n_in * input + ops * LOOP) + blocks * ops * PER_BLOCK + len * reads * PER_READ
}

/// One element read through a plan.
const PER_READ: usize = 3;

/// To run a group that keeps reads from call to call (`mark_invariant_reads`),
/// which is run apart from the instructions around it. A group with lists
/// keeps none.
const KEPT: usize = 2000;

/// As [`cost`], in the chunked loops, which run a larger box: they take longer
/// to set up and less per element.
fn cost_in_chunks((ops, reads): (usize, usize), len: usize) -> usize {
    /// To take up a chunk of a run.
    const CHUNK: usize = 400;
    /// To start the loop of one micro-op over a chunk.
    const LOOP: usize = 250;
    /// One micro-op over one block of `BLOCK` elements.
    const PER_BLOCK: usize = 3;
    let (chunks, blocks) = (
        len.div_ceil(super::exec::FCHUNK),
        len.div_ceil(super::exec::BLOCK),
    );
    chunks * (CHUNK + ops * LOOP) + blocks * ops * PER_BLOCK + len * reads * PER_READ
}

/// For the test that holds the estimate against counts: what was estimated on
/// this thread, and a choice made in its place.
#[cfg(test)]
pub(super) mod forced {
    use std::cell::{Cell, RefCell};
    thread_local! {
        static SPLIT: Cell<Option<bool>> = const { Cell::new(None) };
        static SEEN: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
    }

    /// Split every group that has something to decide, or none (`None`: as
    /// estimated), in the builds of `f`; with the estimates of both forms.
    pub(in super::super) fn with<R>(
        split: Option<bool>,
        f: impl FnOnce() -> R,
    ) -> (R, Vec<(usize, usize)>) {
        SEEN.take();
        SPLIT.set(split);
        let r = f();
        SPLIT.set(None);
        (r, SEEN.take())
    }

    pub(super) fn weigh(split: usize, whole: usize) -> (usize, usize) {
        SEEN.with_borrow_mut(|s| s.push((split, whole)));
        match SPLIT.get() {
            None => (split, whole),
            Some(true) => (0, 1),
            Some(false) => (1, 0),
        }
    }
}
