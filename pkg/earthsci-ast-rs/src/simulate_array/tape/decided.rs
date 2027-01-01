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
//! **Where it applies.** To the groups whose lists take at most [`SHARE`] of
//! the work of every micro-op over the whole box ([`work`]); [`ShortCode`] then
//! runs them. Rows of a few lanes one by one may be more work than the box in
//! one go.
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
/// row and the lists are less work. Returns how many groups have lists, and
/// the lists of the others.
pub(super) fn decide_selects(prog: &mut TapeProgram, known: &BuildTime) -> (usize, NotRun) {
    let lists: Vec<_> = (prog.fused.iter())
        .map(|fs| lists_of(prog, fs, known))
        .collect();
    let (mut n, mut not_run) = (0, NotRun::default());
    for (k, (fs, lists)) in prog.fused.iter_mut().zip(lists).enumerate() {
        let Some(lists) = lists else { continue };
        let chosen = takes_lists(fs) && worth(fs, &lists);
        #[cfg(test)]
        let chosen = takes_lists(fs) && forced::choice(chosen);
        if chosen {
            n += 1;
            fs.by_row = Some(Box::new(lists));
        } else {
            not_run.insert(k as u32, lists);
        }
    }
    (n, not_run)
}

/// Per group, the lists of its rows that are more work than its box. The group
/// runs its box, and still no result depends on an operand that its lists do
/// not read: a select gives the other one.
pub(super) type NotRun = FxHashMap<u32, RowLists>;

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
        MicroOp::Select { cond, a, b, .. } => match get(cond) {
            Some(c) => get(if c != 0.0 { a } else { b })?,
            None => get(a).filter(|x| get(b).is_some_and(|y| x.to_bits() == y.to_bits()))?,
        },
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
    if !fs.micro.iter().any(select) || crate::precision::is_f32() {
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
        let has = |m: &MRef| match *m {
            MRef::Reg(r) => may[r as usize],
            MRef::In(k) => inputs[k as usize].is_some(),
            MRef::Scal(k) => scalars[k as usize].is_some(),
        };
        may[i] = match op {
            MicroOp::Scan { .. } | MicroOp::Load { .. } => false,
            // With equal operands it has their value whatever the condition.
            MicroOp::Select { a, b, .. } => has(a) && has(b),
            _ => {
                let mut ok = true;
                for_each_operand(op, |m| ok &= has(m));
                ok
            }
        };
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
    Some(out)
}

/// Whether a group can run rows by lists of their own. A larger box read at
/// positions the group is given stays with the loops that read them chunk by
/// chunk.
pub(super) fn takes_lists(fs: &FusedSpec) -> bool {
    super::exec::runs_short(fs) || fs.inputs.iter().all(|i| i.index.is_none())
}

/// Whether the group is to run `rows` in place of its box: where they start no
/// more loops than the box does, if they are less work at all; where they run
/// rows apart that ran together, if they are at most [`SHARE`] of the work.
pub(super) fn worth(fs: &FusedSpec, rows: &RowLists) -> bool {
    let pieces = |len: u32| (len as usize).div_ceil(super::exec::SHORT);
    let (mut of_rows, mut starts) = (0, 0);
    for s in &rows.stretches {
        of_rows += work(rows.lists[s.list as usize].micro.len(), s.len);
        starts += pieces(s.len);
    }
    let (mut of_box, mut box_starts) = (0, 0);
    fs.schedule.for_each_run(|r| {
        of_box += work(fs.micro.len(), r.len);
        box_starts += pieces(r.len);
    });
    if starts <= box_starts {
        of_rows < of_box
    } else {
        of_rows * SHARE.1 <= of_box * SHARE.0
    }
}

/// The most stretches of a group: each has a piece laid out, and a list may be
/// its own.
const MAX_STRETCHES: usize = 1024;

/// A group whose lists run rows apart that ran together takes them where their
/// [`work`] is at most three fifths of the box's. The choice is between two forms with the same bits, so the number
/// decides speed alone.
///
/// Counted on the groups of an atmospheric chemistry column (Intel Xeon Gold
/// 6248, AVX2 loops), any share from 0.55 to 0.95 saves about as much; a
/// larger one makes more groups of few lanes dearer. The test
/// `lists_are_taken_where_they_save` counts both forms.
const SHARE: (usize, usize) = (3, 5);

/// The work of `ops` micro-ops over `len` elements: the loops started, one for
/// each micro-op over each piece of at most `SHORT` elements, and the blocks
/// of `BLOCK` elements they run over.
fn work(ops: usize, len: u32) -> usize {
    let len = len as usize;
    ops * (len.div_ceil(super::exec::SHORT) + len.div_ceil(super::exec::BLOCK))
}

/// For the test that counts both forms: whether a group had something to
/// decide on this thread, and a choice made in its place.
#[cfg(test)]
pub(super) mod forced {
    use std::cell::Cell;
    thread_local! {
        static LISTS: Cell<Option<bool>> = const { Cell::new(None) };
        static ASKED: Cell<usize> = const { Cell::new(0) };
    }

    /// Lists for every group that has something to decide, or for none (`None`:
    /// as the pass chooses), in the builds of `f`; with how many it had.
    pub(in super::super) fn with<R>(lists: Option<bool>, f: impl FnOnce() -> R) -> (R, usize) {
        ASKED.set(0);
        LISTS.set(lists);
        let r = f();
        LISTS.set(None);
        (r, ASKED.get())
    }

    pub(super) fn choice(chosen: bool) -> bool {
        ASKED.set(ASKED.get() + 1);
        LISTS.get().unwrap_or(chosen)
    }
}
