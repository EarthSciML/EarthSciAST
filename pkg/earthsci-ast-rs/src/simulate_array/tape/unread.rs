//! Rows of values that nothing reads: the `unread_rows` backend pass of the
//! tape executor.
//!
//! A document states an array once, over its whole range, and its consumers
//! often read a part of it. An activity coefficient is defined for every
//! electrolyte, and the solids' are multiplied by a case that is zero whatever
//! the state. Once the selects are decided ([`super::decided`]), the build can
//! see that no instruction reads those rows, and the instructions that fill
//! them leave them out.
//!
//! **What is left out.** Arithmetic, and sums over a table, for the rows of
//! their box (the elements of the innermost axis) that no instruction reads.
//! The value's box and storage stay as they are; a row left out holds whatever
//! its storage held.
//!
//! **Why nothing can show it.** An arrayed observed is evaluated over its whole
//! range, and a fault at any element is raised whether or not a consumer reads
//! that element (esm-spec §4.3.3). So a row is left out only where nothing it
//! would do can raise ([`quiet`]), and only where no result depends on it.
//! Every instruction that can raise (a checked read, a fault search) runs in
//! full and counts as a read of all its operands.
//!
//! **What counts as a read.** One walk backwards over the finished program
//! notes, for each value, the rows its readers read. An export, a derivative,
//! a branch's condition, anything inside a region, a read at positions the
//! call computes and every form not listed in [`Reads::walk`] read the whole
//! value. A reference reads of its arguments what its function reads of them
//! for the rows the caller reads. Only the program is looked at, never a value
//! of a call.

use super::decided;
use super::ir::*;
use crate::simulate_array::BinCode;
use smallvec::SmallVec;
use std::ops::Range;

/// A value of more rows than this is taken as read whole.
const MAX_ROWS: usize = 1024;
/// A gathered read of more elements than this is taken to read its whole
/// source.
const MAX_GATHERED: usize = 1 << 16;

/// The rows of one value that are read, or all of it.
#[derive(Clone, Debug, PartialEq)]
enum Need {
    Rows(Vec<bool>),
    Whole,
}

/// The rows of a box and the elements of each; `None` for a scalar, an empty
/// box or one of too many rows.
fn rows_of(shape: &[usize]) -> Option<(usize, usize)> {
    let len = *shape.last()?;
    let rows = shape[..shape.len() - 1].iter().product();
    (len > 0 && rows > 0 && rows <= MAX_ROWS).then_some((rows, len))
}

impl Need {
    fn none(shape: &[usize]) -> Need {
        rows_of(shape).map_or(Need::Whole, |(rows, _)| Need::Rows(vec![false; rows]))
    }

    fn any(&self, rows: Range<usize>) -> bool {
        match self {
            Need::Whole => true,
            Need::Rows(r) => r[rows].contains(&true),
        }
    }

    /// The rows, where some are not read.
    fn part(&self) -> Option<&[bool]> {
        match self {
            Need::Rows(r) if r.contains(&false) => Some(r),
            _ => None,
        }
    }
}

/// `plan` as a source offset per element of its box.
fn chunked(plan: &GatherPlan) -> ChunkGather {
    let mut strides = vec![1i64; plan.src_shape.len()];
    for a in (1..strides.len()).rev() {
        strides[a - 1] = strides[a] * plan.src_shape[a] as i64;
    }
    let fixed = |a: usize| plan.fixed_desc.iter().any(|f| f.0 == a);
    let rest: Vec<usize> = (0..strides.len()).filter(|&a| !fixed(a)).collect();
    let mut mapped = plan.perm.iter().map(|&p| strides[rest[p]]);
    ChunkGather {
        segs: plan.segs.clone(),
        strides: (plan.mapped.iter())
            .map(|&m| if m { mapped.next().unwrap() } else { 0 })
            .collect(),
        shape: plan.shape.clone(),
        whole: false,
        base: (plan.fixed_desc.iter())
            .map(|&(a, i)| strides[a] * i as i64)
            .sum(),
        offsets: None,
        repeat: 0,
        invariant: false,
    }
}

/// Whether leaving the micro-op out can show in no fault.
fn quiet(op: &MicroOp) -> bool {
    match op {
        MicroOp::Bin { op, .. } => !op.can_raise(),
        MicroOp::Bin2 { op1, op2, .. } => !op1.can_raise() && !op2.can_raise(),
        MicroOp::Un { op, .. } => !op.can_raise(),
        MicroOp::Neg { .. } | MicroOp::Mov { .. } | MicroOp::Select { .. } => true,
        // Nothing raises here either, but these do not run row by row.
        MicroOp::Scan { .. } | MicroOp::Load { .. } => false,
    }
}

/// What a walk found of one program.
struct Reads {
    slots: Vec<Need>,
    /// Of each state variable; in a function, its array arguments.
    states: Vec<Need>,
    /// Per group that may leave rows out, its stretches some output of which
    /// is read.
    groups: Vec<(u32, Vec<Stretch>)>,
    /// Per sum over a table that may leave rows out, the rows read.
    sums: Vec<(u32, Vec<bool>)>,
}

impl Reads {
    /// Walk `prog` backwards. `result` is what its caller reads of a
    /// function's result.
    fn walk(prog: &TapeProgram, result: Option<&Need>) -> Reads {
        let mut r = Reads {
            slots: (prog.tables.slots.iter())
                .map(|s| {
                    if s.scalar {
                        Need::Whole
                    } else {
                        Need::none(&s.shape)
                    }
                })
                .collect(),
            states: prog
                .state_vars
                .iter()
                .map(|s| Need::none(&s.shape))
                .collect(),
            groups: Vec::new(),
            sums: Vec::new(),
        };
        for (_, s) in &prog.exports {
            r.slots[*s as usize] = result.cloned().unwrap_or(Need::Whole);
        }
        let du = DefUse::of(prog);
        let guarded = prog.guarded_positions();
        let continuous = prog.section_range(Cadence::Continuous);
        for (pc, ins) in prog.instrs.iter().enumerate().rev() {
            // What runs once per set of inputs, or some times or not at all,
            // is left whole.
            let plain = continuous.contains(&pc) && !guarded[pc];
            let single = |s: SlotId| du.n_defs[s as usize] == 1;
            match ins {
                Instr::Fused { spec } if plain => {
                    let fs = &prog.fused[*spec as usize];
                    let may = fs.outputs.iter().all(|o| single(o.1));
                    if let Some(live) = r.group(fs, may) {
                        r.groups.push((*spec, live));
                    }
                }
                Instr::TableSum { spec, out, .. } if plain && single(*out) => {
                    let quiet = !BinCode::Add.can_raise() && !BinCode::Mul.can_raise();
                    if let Some(rows) = r.slots[*out as usize].part().filter(|_| quiet) {
                        r.sums.push((*spec, rows.to_vec()));
                    }
                    r.whole(prog, ins);
                }
                Instr::Gather { src, plan, out } if plain => {
                    let plan = &prog.tables.plans[*plan as usize];
                    let need = r.slots[*out as usize].clone();
                    r.gathered(src, plan, &need);
                }
                Instr::Call { call, out } if plain => {
                    let call = &prog.tables.calls[*call as usize];
                    let need = r.slots[*out as usize].clone();
                    r.call(prog, call, *out, &need);
                }
                // An export is counted above.
                Instr::Export { .. } => {}
                _ => r.whole(prog, ins),
            }
        }
        r
    }

    fn of(&mut self, src: &SrcRef) -> Option<&mut Need> {
        match *src {
            SrcRef::Slot(s) => Some(&mut self.slots[s as usize]),
            SrcRef::State(k) => Some(&mut self.states[k as usize]),
            SrcRef::Const(_) => None,
        }
    }

    fn all_of(&mut self, src: &SrcRef) {
        if let Some(n) = self.of(src) {
            *n = Need::Whole;
        }
    }

    fn operand(&mut self, o: &Operand) {
        match *o {
            Operand::Slot(s) => self.slots[s as usize] = Need::Whole,
            Operand::State(k) => self.states[k as usize] = Need::Whole,
            _ => {}
        }
    }

    /// `ins` reads the whole of whatever it reads.
    fn whole(&mut self, prog: &TapeProgram, ins: &Instr) {
        ins.for_each_read(&prog.slot_tables(), |s| {
            self.slots[s as usize] = Need::Whole;
        });
        if !matches!(ins, Instr::ConstArray { .. } | Instr::Ramp { .. }) {
            self.states.fill(Need::Whole);
        }
    }

    /// Elements `at` of `src`, a box of extents `shape`, are read.
    fn elements(&mut self, src: &SrcRef, shape: &[usize], at: Range<usize>) {
        let Some(need) = self.of(src) else { return };
        let Need::Rows(rows) = need else { return };
        match rows_of(shape) {
            Some((n, len)) if n == rows.len() && at.end <= n * len && at.start < at.end => {
                rows[at.start / len..=(at.end - 1) / len].fill(true);
            }
            _ => *need = Need::Whole,
        }
    }

    /// The source of a gather, read for the rows `need` of its box.
    fn gathered(&mut self, src: &SrcRef, plan: &GatherPlan, need: &Need) {
        let n: usize = plan.shape.iter().product();
        let (Need::Rows(rows), true) = (need, n <= MAX_GATHERED) else {
            return self.all_of(src);
        };
        let Some((_, len)) = rows_of(&plan.shape).filter(|r| r.0 == rows.len()) else {
            return self.all_of(src);
        };
        let at = chunked(plan);
        for row in (0..rows.len()).filter(|&k| rows[k]) {
            for flat in row * len..(row + 1) * len {
                if let Some(o) = at.src_offset(flat) {
                    self.elements(src, &plan.src_shape, o as usize..o as usize + 1);
                }
            }
        }
    }

    /// A reference whose result is read at the rows `need`.
    fn call(&mut self, prog: &TapeProgram, call: &CallSpec, out: SlotId, need: &Need) {
        for o in &call.scalars {
            self.operand(o);
        }
        let func = &prog.funcs[call.func as usize];
        let shape = &prog.tables.slots[out as usize].shape;
        let of_function = (need.part().is_some() && func.exports.len() == 1)
            .then(|| &func.tables.slots[func.exports[0].1 as usize].shape)
            .filter(|s| *s == shape)
            .map(|_| Reads::walk(func, Some(need)).states);
        for (k, src) in call.arrays.iter().enumerate() {
            let read = of_function.as_ref().and_then(|s| s.get(k));
            let Some(Need::Rows(read)) = read else {
                self.all_of(src);
                continue;
            };
            let Some(mine) = self.of(src) else { continue };
            match mine {
                Need::Rows(rows) if rows.len() == read.len() => {
                    (rows.iter_mut().zip(read)).for_each(|(a, b)| *a |= b);
                }
                _ => *mine = Need::Whole,
            }
        }
    }

    /// What a group reads, given what is read of its outputs; the stretches it
    /// has to run where it `may` leave some out.
    fn group(&mut self, fs: &FusedSpec, may: bool) -> Option<Vec<Stretch>> {
        for o in &fs.scalars {
            self.operand(o);
        }
        if let Some(pre) = &fs.pre {
            self.all_of(&pre.src);
        }
        let by_row = fs.pre.is_none()
            && fs.reduce.is_none()
            && fs.interleave.is_none()
            && fs.micro.iter().all(quiet);
        let Some((_, len)) = rows_of(&fs.shape) else {
            fs.inputs.iter().for_each(|i| self.all_of(&i.src));
            return None;
        };
        let runs = fs.schedule.expanded();
        // By the rows of the lists it has, or else of its runs.
        let stretches: Vec<Stretch> = match &fs.by_row {
            Some(b) => b.stretches.clone(),
            None => (runs.iter().enumerate())
                .flat_map(|(k, run)| {
                    let (first, n) = (run.out_off as usize, run.len as usize);
                    let mut from = 0;
                    std::iter::from_fn(move || {
                        (from < n).then(|| {
                            let at = from;
                            from += (len - (first + at) % len).min(n - at);
                            Stretch {
                                run: k as u32,
                                from: at as u32,
                                len: (from - at) as u32,
                                list: 0,
                            }
                        })
                    })
                })
                .collect(),
        };
        let mut live: Vec<Stretch> = Vec::new();
        let mut left_out = false;
        for s in &stretches {
            // A stretch of a list may cover several rows, some of them read.
            let first = runs[s.run as usize].out_off as usize;
            let (mut from, end) = (s.from as usize, (s.from + s.len) as usize);
            while from < end {
                let row = (first + from) / len;
                let n = ((row + 1) * len - (first + from)).min(end - from);
                let read = (fs.outputs.iter()).any(|o| self.slots[o.1 as usize].any(row..row + 1));
                if by_row && !read {
                    left_out = true;
                } else {
                    match live.last_mut() {
                        Some(l)
                            if l.run == s.run
                                && l.list == s.list
                                && (l.from + l.len) as usize == from =>
                        {
                            l.len += n as u32;
                        }
                        _ => live.push(Stretch {
                            from: from as u32,
                            len: n as u32,
                            ..*s
                        }),
                    }
                }
                from += n;
            }
        }
        let lists: Vec<&[MicroOp]> = match &fs.by_row {
            Some(b) => b.lists.iter().map(|l| &l.micro[..]).collect(),
            None => vec![&fs.micro],
        };
        let used: Vec<Vec<bool>> = (lists.iter())
            .map(|ops| {
                let mut used = vec![false; fs.inputs.len()];
                for op in *ops {
                    if matches!(op, MicroOp::Scan { .. } | MicroOp::Load { .. }) {
                        used.fill(true);
                    }
                    super::fuse::for_each_operand(op, |m| {
                        if let MRef::In(i) = *m {
                            used[i as usize] = true;
                        }
                    });
                }
                used
            })
            .collect();
        let n_read: usize = live.iter().map(|s| s.len as usize).sum();
        for (i, inp) in fs.inputs.iter().enumerate() {
            if let Some(ix) = &inp.index {
                // Read wherever the positions say, and so are they.
                self.all_of(&inp.src);
                if ix.preloaded() {
                    self.all_of(&fs.inputs[ix.by as usize].src);
                }
                continue;
            }
            if inp.gather.is_some() && n_read > MAX_GATHERED {
                self.all_of(&inp.src);
                continue;
            }
            for s in live.iter().filter(|s| used[s.list as usize][i]) {
                let run = &runs[s.run as usize];
                let at = run.out_off as usize + s.from as usize;
                let n = s.len as usize;
                if let Some(g) = &inp.gather {
                    for o in (at..at + n).filter_map(|k| g.src_offset(k)) {
                        self.elements(&inp.src, &inp.src_shape, o as usize..o as usize + 1);
                    }
                    continue;
                }
                let from = match inp.shifted_ix.map(|s| run.in_off[s as usize]) {
                    None => {
                        self.elements(&inp.src, &inp.src_shape, at..at + n);
                        continue;
                    }
                    Some(GHOST_OFF) => continue,
                    Some(o) => o + i64::from(s.from) * inp.elem_stride,
                };
                let to = from + (n as i64 - 1) * inp.elem_stride;
                let (lo, hi) = (from.min(to) as usize, from.max(to) as usize);
                self.elements(&inp.src, &inp.src_shape, lo..hi + 1);
            }
        }
        (may && left_out).then_some(live)
    }
}

/// Leave out the rows nothing reads (see the module docs). Returns how many
/// instructions have some.
pub(super) fn leave_out_unread(prog: &mut TapeProgram) -> usize {
    if prog.is_function || crate::precision::is_f32() {
        return 0;
    }
    let Reads { groups, sums, .. } = Reads::walk(prog, None);
    let mut n = 0;
    for (spec, live) in groups {
        let fs = &mut prog.fused[spec as usize];
        if let Some(b) = &mut fs.by_row {
            b.stretches = live;
            n += 1;
            continue;
        }
        if !fs.skips.is_empty() || !decided::takes_lists(fs) {
            continue;
        }
        let outputs: SmallVec<[GroupIx; 2]> = fs.outputs.iter().map(|o| o.0).collect();
        let lists = RowLists {
            lists: vec![MicroList {
                micro: fs.micro.clone(),
                outputs,
                direct: fs.direct.clone(),
                reduce: None,
            }],
            stretches: live,
        };
        if decided::worth(fs, &lists) {
            fs.by_row = Some(Box::new(lists));
            n += 1;
        }
    }
    for (spec, rows) in sums {
        prog.tables.table_sums[spec as usize].rows = rows;
        n += 1;
    }
    n
}

/// The elements of its box a group runs.
#[cfg(test)]
pub(super) fn elements_run(fs: &FusedSpec) -> usize {
    (fs.by_row.as_ref()).map_or(fs.n_elems(), |b| {
        b.stretches.iter().map(|s| s.len as usize).sum()
    })
}
