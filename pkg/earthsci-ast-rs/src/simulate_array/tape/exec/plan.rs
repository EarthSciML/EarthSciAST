//! Shared worker teams for the planned phases of a threaded call (native only).
//!
//! A steady threaded call that ran its instructions one by one entered the
//! pool once for every instruction large enough to split, and ran every
//! smaller instruction on the calling thread while the workers waited. A
//! call plan groups the call's instructions into phases instead: the
//! instructions of one phase depend on nothing another instruction of the
//! same phase writes. Each thread takes its share of every instruction
//! that splits and a whole instruction of those that do not. A run of planned
//! phases can keep one worker team with a barrier between phases.
//!
//! An instruction's phase is one more than the latest phase of an earlier
//! instruction it conflicts with: one that writes storage it reads or
//! writes, or reads storage it writes (the slab's storages are recycled
//! between slots, so a write can also be the end of another slot's life).
//! Moving an instruction to an earlier phase than its program position
//! changes no value: it reads exactly what it read in program order, and
//! each element is still computed by the same kernels in the same order
//! (each share of a split instruction is the window the pool's worker
//! computes on the existing path). So a planned call is bit-identical to the
//! serial one.
//!
//! What the plan cannot place, it runs as before, on the calling thread
//! through the instruction loop, between phases: control flow (a branch, a
//! recurrence sweep), a segmented-reduction chain (which already splits in
//! one dispatch), a lane program, and any instruction that would split but
//! cannot run share by share. Straight-line tasks carry their own working
//! precision across the worker boundary. Explicitly typed function calls
//! and calls that can latch a thread-local fault run in the instruction loop.
//!
//! A call that is one task of a fork runs its function's body whole on its
//! thread. A phase of one call alone runs on the calling thread, and when
//! the body has the work to split, outside any worker team, so the body's
//! own instructions can split across the pool (see `par`).

use super::interp::{Cx, exec_calls, exec_share, exec_straight, shares};
use super::resolve::Slab;
use super::*;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Estimated element-operations a phase must have before it forks: below
/// it, the phase's instructions run on the calling thread, which costs less
/// than waking the workers and waiting for the slowest.
const PHASE_MIN_WORK: usize = 1 << 12;

/// [`PHASE_MIN_WORK`], or 0 while a test forces splits.
fn phase_min_work() -> usize {
    if super::par::forced() {
        0
    } else {
        PHASE_MIN_WORK
    }
}

/// The largest slot (in elements) the plan moves to a storage it adds. A
/// recycled storage is still in cache when the next slot takes it; a slot
/// moved out of it is not, and past this size the cache misses cost more
/// than the fork-joins the move saves.
const MOVE_MAX_ELEMS: usize = 1 << 15;

/// The most instructions a plan places; a longer section runs as before.
const MAX_PLANNED: usize = 1 << 13;

/// One instruction of a phase.
#[derive(Clone, Copy, Debug)]
struct Task {
    pc: u32,
    precision: Option<crate::precision::Precision>,
    /// The width it splits across (every thread below it runs one share),
    /// or 0 when one thread runs it whole.
    ways: u16,
    /// The thread that runs it whole.
    thread: u16,
    /// For a call: how many calls from `pc` it runs as one execution (a
    /// batch, [`TapeProgram::call_batches`]); 1 otherwise.
    calls: u16,
}

#[derive(Debug)]
enum Step {
    /// Instructions the calling thread runs through the instruction loop.
    Loop(std::ops::Range<usize>),
    /// Independent instructions `tasks[range]`, run in one fork-join across
    /// `threads` threads (1: on the calling thread alone).
    Fork {
        tasks: std::ops::Range<usize>,
        threads: usize,
        /// A one-thread phase holding a call whose body has the work to
        /// split: it runs on the calling thread outside any worker team, so
        /// the body can split across the pool (see `par`).
        alone: bool,
    },
}

/// The phases of one call's continuous instructions at one split width.
pub(in crate::simulate_array::tape) struct CallPlan {
    /// The split width it was built for.
    ways: usize,
    /// The instruction range it covers.
    range: std::ops::Range<usize>,
    steps: Vec<Step>,
    tasks: Vec<Task>,
    /// Per slot, its slab offset under this plan: the program's, except
    /// for the slots the plan moved to storages it adds (see
    /// [`AddedStorages`]).
    pub(super) slot_off: Vec<usize>,
    /// The slab length that layout needs.
    pub(super) slab_len: usize,
}

/// The storages a plan adds past the program's own, which it hands to slots
/// that would otherwise wait for a recycled one (see [`CallPlan::build`]).
/// A storage serves one slot after another, of any size, as the program's
/// own do; together they stay within `budget` elements.
struct AddedStorages {
    storages: Vec<AddedStorage>,
    /// (Last touch, storage), released in program order.
    busy: BinaryHeap<Reverse<(usize, usize)>>,
    /// By capacity, then (ready phase, storage). Once released, a storage
    /// has no more users until reassigned, so its readiness stays fixed.
    free: BTreeMap<usize, BTreeSet<(usize, usize)>>,
    /// The elements all of them hold, at most `budget`.
    elems: usize,
    budget: usize,
}

#[derive(Clone, Copy)]
struct AddedStorage {
    /// The size of the largest slot it holds at any time.
    elems: usize,
}

impl AddedStorages {
    fn new(budget: usize) -> Self {
        AddedStorages {
            storages: Vec::new(),
            busy: BinaryHeap::new(),
            free: BTreeMap::new(),
            elems: 0,
            budget,
        }
    }

    /// A storage for a slot of `elems` elements that the instructions
    /// `task` define and that is last touched at `last`: its index, or `None`
    /// when the slot is as well off waiting for its own until phase `wait`.
    /// The task's phase is otherwise `phase`, and `ready(i)` is the phase
    /// storage `i` can next be written in.
    ///
    /// It is one that is ready by then, else a new one while the budget
    /// lasts, else the one ready soonest. So past the budget the tasks still
    /// spread over every added storage, where waiting for the program's own
    /// would run them one after another.
    fn take(
        &mut self,
        elems: usize,
        task: std::ops::RangeInclusive<usize>,
        last: usize,
        phase: usize,
        wait: usize,
        ready: impl Fn(usize) -> usize,
    ) -> Option<usize> {
        let room = self.budget - self.elems;
        while let Some(&Reverse((last, i))) = self.busy.peek() {
            if last >= *task.start() {
                break;
            }
            self.busy.pop();
            self.free
                .entry(self.storages[i].elems)
                .or_default()
                .insert((ready(i), i));
        }
        // Within a size prefer the latest phase already ready (for cache
        // locality), otherwise the earliest future phase. Break ties by id.
        let soonest = self
            .free
            .range(elems.saturating_sub(room)..)
            .map(|(&size, slots)| {
                let at = slots
                    .range(..=(phase, usize::MAX))
                    .next_back()
                    .or_else(|| slots.first())
                    .unwrap()
                    .0;
                let &(_, i) = slots.range((at, 0)..).next().unwrap();
                (at, size, i)
            })
            .min_by_key(|&(at, size, _)| {
                (
                    at.max(phase),
                    elems.saturating_sub(size),
                    size.saturating_sub(elems),
                    Reverse(at),
                )
            });
        let i = match soonest {
            Some((at, size, i)) if at <= phase || (elems > room && at < wait) => {
                let slots = self.free.get_mut(&size).unwrap();
                slots.remove(&(at, i));
                if slots.is_empty() {
                    self.free.remove(&size);
                }
                i
            }
            _ if elems <= room => {
                self.storages.push(AddedStorage { elems: 0 });
                self.storages.len() - 1
            }
            _ => return None,
        };
        let a = &mut self.storages[i];
        self.elems += elems.saturating_sub(a.elems);
        a.elems = a.elems.max(elems);
        self.busy.push(Reverse((last.max(*task.end()), i)));
        Some(i)
    }

    /// The slab offset of each storage, laid out from `from`, and the end.
    fn offsets(&self, from: usize) -> (Vec<usize>, usize) {
        let mut end = from;
        let offsets = self.storages.iter().map(|a| {
            // Cache-line aligned, as a split cuts its box.
            let at = end.div_ceil(8) * 8;
            end = at + a.elems;
            at
        });
        (offsets.collect(), end)
    }
}

/// What an instruction does to `dy`: the `[lo, hi)` positions it may write.
fn dy_written(prog: &TapeProgram, ins: &Instr, dy_home: &[usize]) -> Option<(usize, usize)> {
    match ins {
        Instr::DyWrite { write } => {
            let w = &prog.tables.dy_writes[*write as usize];
            if dy_home[w.slot as usize] != usize::MAX {
                return None;
            }
            if let Some(pos) = &w.scatter {
                let lo = pos.iter().copied().min()?;
                let hi = pos.iter().copied().max()? + 1;
                return Some((lo, hi));
            }
            if let Some(flat) = w.scalar_flat {
                return Some((flat, flat + 1));
            }
            let sv = &prog.state_vars[w.var as usize];
            Some((
                sv.flat_offset,
                sv.flat_offset + sv.shape.iter().product::<usize>(),
            ))
        }
        _ => None,
    }
}

/// Whether fused group output `s` is written to the slab (not homed in
/// `dy` or unstored), and the `dy` range it is written to when homed.
fn fused_out(prog: &TapeProgram, s: SlotId, dy_home: &[usize]) -> (bool, Option<(usize, usize)>) {
    match dy_home.get(s as usize) {
        Some(&UNSTORED) => (false, None),
        Some(&off) if off != usize::MAX => (
            false,
            Some((off, off + prog.tables.slots[s as usize].elems())),
        ),
        _ => (true, None),
    }
}

/// How the plan places one instruction at split width `ways`.
enum Place {
    /// A task, split this wide (0: whole).
    Task(u16),
    /// Run by the instruction loop, `n` instructions from here.
    Loop(usize),
}

fn place(
    prog: &TapeProgram,
    pc: usize,
    end: usize,
    ways: usize,
    chains: &[super::chain::SegChain],
) -> Place {
    let at = chains.partition_point(|c| c.start < pc);
    if let Some(ch) = chains.get(at).filter(|c| c.start == pc && c.end <= end) {
        return Place::Loop(ch.end - pc);
    }
    let ins = &prog.instrs[pc];
    let region = ins.region_len(&prog.slot_tables());
    if region > 0 {
        return Place::Loop(1 + region);
    }
    if !ins.may_run_on_worker() {
        return Place::Loop(1);
    }
    if let Instr::Call { call, .. } = ins {
        let callee = &prog.funcs[prog.tables.calls[*call as usize].func as usize];
        if prog.precision.get(pc).is_some() || callee.prepared().can_fault {
            // The instruction loop retains batch execution and latches faults
            // in the caller's scope.
            return Place::Loop(super::interp::calls_at(prog, pc));
        }
    }
    // A copy's split is fixed here, on the calling thread: a worker must
    // not choose it again (a test's forced width is the calling thread's
    // alone).
    let split = super::par::split_width(prog, ins, ways);
    if split <= 1 {
        Place::Task(0)
    } else if shares(prog, ins) {
        Place::Task(split as u16)
    } else {
        Place::Loop(1)
    }
}

/// The estimated cost of one task, for balancing whole tasks.
fn task_cost(prog: &TapeProgram, ins: &Instr) -> usize {
    let elems = ins
        .out()
        .map_or(1, |o| prog.tables.slots[o as usize].elems());
    super::par::instr_work(prog, ins).max(elems).max(1)
}

impl CallPlan {
    /// The plan of `range` at split width `ways`, or `None` when the range
    /// is too long to place or reads observeds published at run time.
    pub(super) fn build(
        prog: &TapeProgram,
        prep: &Prepared,
        range: std::ops::Range<usize>,
        ways: usize,
    ) -> Option<CallPlan> {
        let (chains, dy_home) = (&prep.seg_chains[..], &prep.dy.home_quiet[..]);
        if ways < 2 || range.len() > MAX_PLANNED {
            return None;
        }
        let tables = prog.slot_tables();
        let n_store = prog.slab.storages.len();
        // Slots defined exactly once, inside the range: the ones the plan
        // may move to a storage it adds. And per slot, the last instruction
        // that touches it.
        let mut defs = vec![0u32; prog.tables.slots.len()];
        let mut def_in = vec![false; prog.tables.slots.len()];
        let mut last_touch = vec![0usize; prog.tables.slots.len()];
        for (pc, ins) in prog.instrs.iter().enumerate() {
            ins.for_each_def(&tables, |s| {
                defs[s as usize] += 1;
                def_in[s as usize] = range.contains(&pc);
                last_touch[s as usize] = pc;
            });
            ins.for_each_read(&tables, |s| last_touch[s as usize] = pc);
        }
        let movable = |s: SlotId| defs[s as usize] == 1 && def_in[s as usize];
        // Per slot, the storage the plan gives it (`u32::MAX`: the
        // program's); a moved slot's storage is numbered past the program's.
        let mut moved = vec![u32::MAX; prog.tables.slots.len()];
        let mut slot_off = prep.slot_off.clone();
        let mut added = AddedStorages::new(prog.slab.total_elems);
        let store_of = |moved: &[u32], s: SlotId| -> Option<u32> {
            match moved[s as usize] {
                u32::MAX => {
                    let st = prog.tables.slots[s as usize].storage;
                    (st != u32::MAX).then_some(st)
                }
                m => Some(m),
            }
        };
        let mut steps: Vec<Step> = Vec::new();
        let mut tasks: Vec<Task> = Vec::new();
        // The tasks since the last loop step, with their phases.
        let mut seg: Vec<(Task, usize, usize)> = Vec::new();
        // Per storage: the phase of its last writer and the latest phase
        // that read it since, both offset by one (0 = none in this segment).
        let mut last_write = vec![0usize; n_store];
        let mut last_read = vec![0usize; n_store];
        let mut wslots: Vec<SlotId> = Vec::new();
        let mut dy_writes: Vec<(usize, usize, usize)> = Vec::new();
        let mut reads: Vec<u32> = Vec::new();
        let mut writes: Vec<u32> = Vec::new();
        let mut dys: Vec<(usize, usize)> = Vec::new();
        let flush =
            |seg: &mut Vec<(Task, usize, usize)>, steps: &mut Vec<Step>, tasks: &mut Vec<Task>| {
                let phases = seg.iter().map(|t| t.1).max().map_or(0, |m| m + 1);
                for ph in 0..phases {
                    let start = tasks.len();
                    let mut work = 0usize;
                    let mut call_work = 0usize;
                    let mut wholes: Vec<(usize, usize)> = Vec::new();
                    let mut load = vec![0usize; ways];
                    let mut used = 1usize;
                    for &(t, p, cost) in seg.iter() {
                        if p != ph {
                            continue;
                        }
                        work = work.saturating_add(cost);
                        if matches!(prog.instrs[t.pc as usize], Instr::Call { .. }) {
                            call_work = call_work.max(cost);
                        }
                        let width = t.ways as usize;
                        if width == 0 {
                            wholes.push((tasks.len(), cost));
                        } else {
                            let share_cost = cost.div_ceil(width);
                            for l in &mut load[..width] {
                                *l = l.saturating_add(share_cost);
                            }
                            used = used.max(width);
                        }
                        tasks.push(t);
                    }
                    // Whole tasks to the least loaded thread, largest first,
                    // accounting for the shares already assigned.
                    wholes.sort_by_key(|&(i, c)| (std::cmp::Reverse(c), i));
                    for (i, c) in wholes {
                        let t = (0..ways).min_by_key(|&t| (load[t], t)).unwrap_or(0);
                        load[t] = load[t].saturating_add(c);
                        tasks[i].thread = t as u16;
                        used = used.max(t + 1);
                    }
                    let threads = if work < phase_min_work() { 1 } else { used };
                    if threads == 1 {
                        for t in &mut tasks[start..] {
                            t.thread = 0;
                        }
                    }
                    steps.push(Step::Fork {
                        tasks: start..tasks.len(),
                        threads,
                        alone: threads == 1 && super::par::body_ways(call_work, 1, ways) > 1,
                    });
                }
                seg.clear();
            };
        let mut pc = range.start;
        // The calls of the batch being placed that are not placed yet, and
        // how many a task takes: a batch with enough work is split into
        // consecutive parts, one task each, so its calls still spread across
        // the threads.
        let mut batch_left = 0usize;
        let mut batch_part = 1usize;
        while pc < range.end {
            let split = match place(prog, pc, range.end, ways, chains) {
                Place::Loop(n) => {
                    // The loop runs what is left of a batch call by call.
                    batch_left = 0;
                    let hi = (pc + n).min(range.end);
                    flush(&mut seg, &mut steps, &mut tasks);
                    last_write.fill(0);
                    last_read.fill(0);
                    for slots in added.free.values_mut() {
                        *slots = slots.iter().map(|&(_, i)| (0, i)).collect();
                    }
                    dy_writes.clear();
                    match steps.last_mut() {
                        Some(Step::Loop(r)) if r.end == pc => r.end = hi,
                        _ => steps.push(Step::Loop(pc..hi)),
                    }
                    pc = hi;
                    continue;
                }
                Place::Task(w) => w,
            };
            let ins = &prog.instrs[pc];
            // A batch of calls is one task, or a few when it has the work
            // to keep several threads busy.
            let calls = if matches!(ins, Instr::Call { .. }) {
                if batch_left == 0 {
                    let n = super::interp::calls_at(prog, pc).min(range.end - pc);
                    let work = task_cost(prog, ins).saturating_mul(n);
                    let parts = n.min(ways).min((work / phase_min_work().max(1)).max(1));
                    batch_left = n;
                    batch_part = n.div_ceil(parts);
                }
                let c = batch_part.min(batch_left);
                batch_left -= c;
                c
            } else {
                1
            };
            // A `DyWrite` whose group stored the slot into `dy` does nothing.
            if matches!(ins, Instr::DyWrite { write }
                if dy_home[prog.tables.dy_writes[*write as usize].slot as usize] != usize::MAX)
            {
                pc += 1;
                continue;
            }
            reads.clear();
            writes.clear();
            wslots.clear();
            dys.clear();
            for member in &prog.instrs[pc..pc + calls] {
                member.for_each_read(&tables, |s| reads.extend(store_of(&moved, s)));
            }
            match ins {
                Instr::Fused { spec } => {
                    let fs = &prog.fused[*spec as usize];
                    let outs = fs.outputs.iter().map(|&(_, s)| s);
                    for s in outs.chain(fs.reduce.as_ref().map(|r| r.out)) {
                        let (slab, dy) = fused_out(prog, s, dy_home);
                        if slab {
                            wslots.push(s);
                        }
                        dys.extend(dy);
                    }
                }
                _ => {
                    for member in &prog.instrs[pc..pc + calls] {
                        member.for_each_def(&tables, |s| wslots.push(s));
                    }
                }
            }
            dys.extend(dy_written(prog, ins, dy_home));
            let mut phase = 0usize;
            for &b in &reads {
                phase = phase.max(last_write[b as usize]);
            }
            for &(lo, hi) in &dys {
                for &(a, b, p) in &dy_writes {
                    if lo < b && a < hi {
                        phase = phase.max(p);
                    }
                }
            }
            // A slot whose storage an earlier task of this segment still
            // reads or writes would wait for it, though it needs nothing
            // that task computes (the storage is recycled between slots): it
            // takes a storage the plan adds instead, if that is sooner.
            for &s in &wslots {
                let Some(b) = store_of(&moved, s) else {
                    continue;
                };
                let ready = |b: usize| last_write[b].max(last_read[b]);
                let wait = ready(b as usize);
                let elems = prog.tables.slots[s as usize].elems();
                if wait > phase
                    && movable(s)
                    && elems <= MOVE_MAX_ELEMS
                    && let Some(i) = added.take(
                        elems,
                        pc..=pc + calls - 1,
                        last_touch[s as usize],
                        phase,
                        wait,
                        |i| ready(n_store + i),
                    )
                {
                    moved[s as usize] = (n_store + i) as u32;
                    last_write.resize(last_write.len().max(n_store + i + 1), 0);
                    last_read.resize(last_write.len(), 0);
                }
                writes.extend(store_of(&moved, s));
            }
            for &b in &writes {
                phase = phase.max(last_write[b as usize]).max(last_read[b as usize]);
            }
            // `phase` is the latest conflicting phase plus one: this task's
            // own (0-based) phase.
            for &b in &reads {
                let r = &mut last_read[b as usize];
                *r = (*r).max(phase + 1);
            }
            for &b in &writes {
                last_write[b as usize] = phase + 1;
                last_read[b as usize] = 0;
            }
            for &(lo, hi) in &dys {
                dy_writes.push((lo, hi, phase + 1));
            }
            seg.push((
                Task {
                    pc: pc as u32,
                    precision: prog.precision.get(pc).copied(),
                    ways: split,
                    thread: 0,
                    calls: calls as u16,
                },
                phase,
                task_cost(prog, ins) * calls,
            ));
            pc += calls;
        }
        flush(&mut seg, &mut steps, &mut tasks);
        let (offsets, slab_len) = added.offsets(prog.slab.total_elems);
        for (off, &m) in slot_off.iter_mut().zip(&moved) {
            if m != u32::MAX {
                *off = offsets[m as usize - n_store];
            }
        }
        Some(CallPlan {
            ways,
            range,
            steps,
            tasks,
            slot_off,
            slab_len,
        })
    }

    /// Test hook: the number of phases the plan forks, and the elements its
    /// layout holds past the program's own slab.
    #[cfg(test)]
    pub(super) fn phases_and_added(&self, prog: &TapeProgram) -> (usize, usize) {
        let forks = self.steps.iter().filter(|s| matches!(s, Step::Fork { .. }));
        (forks.count(), self.slab_len - prog.slab.total_elems)
    }

    /// Whether this plan is the one for `range` at width `ways`.
    pub(super) fn fits(&self, range: &std::ops::Range<usize>, ways: usize) -> bool {
        self.ways == ways && self.range == *range
    }
}

/// The calling thread's view of a phase, shared with the pool's workers.
struct PhaseJob<'a> {
    cx: Cx<'a>,
    prog: &'a TapeProgram,
    main: *mut Scratch,
    peers: *mut Scratch,
    precision: crate::precision::Precision,
}

// SAFETY: the workers read the call's environment only through the
// straight-line instructions, which touch neither its forcing buffer nor its
// ring registry (the parts that are not `Sync`); each thread uses its own
// scratch (`main` for share 0, `peers[w - 1]` for share `w`), and the plan
// gives no two tasks of a phase storage one writes and the other touches.
unsafe impl Sync for PhaseJob<'_> {}

impl PhaseJob<'_> {
    /// Thread `w`'s part of the phase.
    unsafe fn run(&self, tasks: &[Task], active: usize, w: usize) {
        let _p = crate::precision::enter(self.precision);
        let scratch = unsafe {
            if w == 0 {
                &mut *self.main
            } else {
                &mut *self.peers.add(w - 1)
            }
        };
        for t in tasks {
            let ins = &self.prog.instrs[t.pc as usize];
            if active == 1 {
                unsafe { run_task(&self.cx, t, scratch, 1) };
            } else if t.ways > 0 {
                if w < t.ways as usize {
                    let _precision = t.precision.map(crate::precision::enter);
                    unsafe { exec_share(&self.cx, ins, scratch, w, t.ways as usize) };
                }
            } else if t.thread as usize == w {
                unsafe { run_task(&self.cx, t, scratch, 1) };
            }
        }
    }
}

/// All writes from each phase are visible before any worker enters the next.
/// Every share participates, including shares with no tasks in this phase.
struct PhaseBarrier {
    arrived: AtomicUsize,
    phase: AtomicUsize,
}

impl PhaseBarrier {
    fn wait(&self, phase: usize, threads: usize) {
        if self.arrived.fetch_add(1, Ordering::AcqRel) == threads - 1 {
            self.arrived.store(0, Ordering::Relaxed);
            self.phase.store(phase + 1, Ordering::Release);
            return;
        }
        let mut spins = 0;
        while self.phase.load(Ordering::Acquire) == phase {
            if spins < 256 {
                std::hint::spin_loop();
                spins += 1;
            } else {
                std::thread::yield_now();
            }
        }
    }
}

/// If a phase unwinds, its share stays at the barrier until its peers can
/// leave the dispatch, then propagates the panic to the pool.
fn run_team(job: &PhaseJob<'_>, steps: &[Step], tasks: &[Task], threads: usize) -> bool {
    let barrier = PhaseBarrier {
        arrived: AtomicUsize::new(0),
        phase: AtomicUsize::new(0),
    };
    let failed_phase = AtomicUsize::new(usize::MAX);
    super::pool::try_run_team(threads, &|w| {
        for (phase, step) in steps.iter().enumerate() {
            let result = catch_unwind(AssertUnwindSafe(|| {
                let Step::Fork {
                    tasks: range,
                    threads: active,
                    ..
                } = step
                else {
                    unreachable!("team steps are selected from consecutive forks");
                };
                if w < *active {
                    unsafe { job.run(&tasks[range.clone()], *active, w) };
                }
            }));
            if result.is_err() {
                failed_phase.store(phase, Ordering::Relaxed);
            }
            if phase + 1 < steps.len() {
                barrier.wait(phase, threads);
            }
            if let Err(panic) = result {
                resume_unwind(panic);
            }
            if failed_phase.load(Ordering::Relaxed) == phase {
                break;
            }
        }
    })
}

/// Run whole task `t` on this thread: a call or batch of calls through
/// [`exec_calls`], any other instruction through [`exec_straight`].
///
/// # Safety
/// As for [`exec_straight`].
unsafe fn run_task(cx: &Cx, t: &Task, scratch: &mut Scratch, call_split: usize) {
    let _precision = t.precision.map(crate::precision::enter);
    let pc = t.pc as usize;
    let ins = &cx.env.prog.instrs[pc];
    if matches!(ins, Instr::Call { .. }) {
        let funcs = &mut scratch.funcs;
        let keep = super::interp::keeps_frames(cx.env.prog, pc);
        unsafe {
            exec_calls(
                cx.env,
                cx.slab,
                pc,
                t.calls as usize,
                funcs,
                call_split,
                keep,
            )
        };
    } else {
        unsafe { exec_straight(cx, ins, scratch, call_split) };
    }
}

/// Run the plan, retaining the worker team between planned parallel phases.
pub(super) fn run_plan(plan: &CallPlan, env: &Env, exec: &mut TapeExec, dy: &mut [f64]) {
    let prog = env.prog;
    while exec.peers.len() + 1 < plan.ways {
        exec.peers.push(Scratch {
            fscratch: super::fused::FusedScratch::for_peer(prog),
            asm_parts: Vec::new(),
            funcs: super::FuncContexts::default(),
        });
    }
    let mut steps = plan.steps.as_slice();
    let mut fallback_phases = 0usize;
    while let Some((step, rest)) = steps.split_first() {
        let try_team = fallback_phases == 0;
        fallback_phases = fallback_phases.saturating_sub(1);
        let (tasks, threads) = match step {
            Step::Loop(r) => {
                super::interp::run_range(env, r.clone(), exec, dy);
                steps = rest;
                continue;
            }
            Step::Fork { tasks, threads, .. } => (&plan.tasks[tasks.clone()], *threads),
        };
        let TapeExec {
            slab,
            slot_off,
            idx_tables,
            simd,
            layout,
            scratch,
            peers,
            ..
        } = exec;
        let cx = Cx {
            env,
            slab: Slab::new(slab, slot_off, &prog.tables.slots),
            idx_tables,
            simd: *simd,
            dy_home: &env.prep.dy.home_quiet,
            dy: dy.as_mut_ptr(),
            dy_len: dy.len(),
            layout: *layout,
        };
        if threads <= 1 {
            // Below the fork floor: in program order on this thread, as the
            // instruction loop would run them.
            let call = scratch.fscratch.workers.call_ways;
            for t in tasks {
                unsafe { run_task(&cx, t, scratch, call) };
            }
            steps = rest;
            continue;
        }
        let job = PhaseJob {
            cx,
            prog,
            main: scratch,
            peers: peers.as_mut_ptr(),
            precision: crate::precision::active(),
        };
        if try_team {
            let mut team_width = threads;
            let mut phase_count = 1;
            for (index, step) in rest.iter().enumerate() {
                // A phase whose call splits its own body runs outside the
                // team, which would hold the pool's workers.
                let Step::Fork {
                    threads,
                    alone: false,
                    ..
                } = step
                else {
                    break;
                };
                // Terminal serial work stays with the caller. Serial phases
                // between parallel phases share the same phase barriers.
                if *threads > 1 {
                    team_width = team_width.max(*threads);
                    phase_count = index + 2;
                }
            }
            if phase_count > 1 {
                if run_team(&job, &steps[..phase_count], &plan.tasks, team_width) {
                    steps = &steps[phase_count..];
                    continue;
                }
                // Run the rest of this group as individual phases without
                // rescanning its boundaries or retrying the unavailable team.
                fallback_phases = phase_count - 1;
            }
        }
        super::pool::run(threads, &|w| unsafe { job.run(tasks, threads, w) });
        steps = rest;
    }
}

#[cfg(test)]
#[test]
fn graded_phases_use_only_assigned_shares() {
    use crate::simulate_array::tape::taped;
    use crate::simulate_array::tape::test_support::{compile, d_eq, doc, ix, op, superop_cfg};
    use serde_json::json;

    let eq = d_eq("u", 2048, op("sin", vec![ix("u", vec![json!("i")])]));
    let compiled = compile(doc(
        json!({"u": {"type": "unknown", "shape": ["i"]}}),
        vec![eq],
    ));
    let (prog, _) = taped(compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg())));
    let range = prog.section_range(Cadence::Continuous);
    let plan = CallPlan::build(&prog, prog.prepared(), range, 16).expect("planned");
    let mut split = false;
    for step in &plan.steps {
        if let Step::Fork { tasks, threads, .. } = step
            && plan.tasks[tasks.clone()].iter().any(|t| t.ways > 0)
        {
            split = true;
            assert_eq!(*threads, 2, "the phase only has two shares to run");
        }
    }
    assert!(split, "the fixture needs a graded split");
}

#[cfg(test)]
mod tests {
    use super::AddedStorages;

    /// Slots a, b, ... of `sizes`, each defined at an instruction of its own
    /// and dead by the next, all ready to run in phase 0 with their own
    /// storage free in phase 100: which added storage each takes, where a
    /// storage is ready the phase after its last slot's.
    fn placed(budget: usize, sizes: &[usize], alive: bool) -> (Vec<Option<usize>>, usize) {
        let mut added = AddedStorages::new(budget);
        let mut at = Vec::new();
        let out = sizes
            .iter()
            .enumerate()
            .map(|(k, &n)| {
                let pc = 2 * k;
                let last = if alive { usize::MAX } else { pc + 1 };
                let i = added.take(n, pc..=pc, last, 0, 100, |i| at[i])?;
                at.resize(at.len().max(i + 1), 0);
                at[i] += 1;
                Some(i)
            })
            .collect();
        assert!(added.elems <= budget);
        let (offsets, end) = added.offsets(3);
        assert!(offsets.iter().all(|o| o % 8 == 0 && *o >= 3));
        assert!(
            offsets
                .windows(2)
                .zip(&added.storages)
                .all(|(w, a)| w[0] + a.elems <= w[1])
        );
        (out, end)
    }

    #[test]
    fn independent_slots_enter_the_free_index_only_after_last_touch() {
        let mut added = AddedStorages::new(1024);
        for pc in 0..1024 {
            assert_eq!(
                added.take(1, pc..=pc, 1024, 0, 2, |_| unreachable!()),
                Some(pc)
            );
            assert!(added.free.is_empty());
        }
        assert_eq!(added.busy.len(), 1024);
        assert_eq!(added.take(1, 1025..=1025, 1025, 0, 2, |_| 1), Some(0));
        assert_eq!(added.free[&1].len(), 1023);
    }

    #[test]
    fn added_storages_go_round_once_the_budget_is_spent() {
        // Four fit; the later ones take them in turn, not the program's own.
        let turns = |k: usize| Some(k % 4);
        let (got, _) = placed(40, &[10; 12], false);
        let mut per = [0; 4];
        for g in &got {
            per[g.expect("a storage")] += 1;
        }
        assert_eq!(per, [3; 4], "{got:?}");
        assert_eq!(got[..4], [0, 1, 2, 3].map(turns));
    }

    #[test]
    fn an_added_storage_serves_one_live_slot_at_a_time() {
        let (got, _) = placed(40, &[10; 6], true);
        assert_eq!(got, [Some(0), Some(1), Some(2), Some(3), None, None]);
    }

    #[test]
    fn an_added_storage_serves_slots_of_other_sizes() {
        // The third slot grows a storage by what is left of the budget; the
        // fourth is too big for that.
        let (got, end) = placed(22, &[10, 10, 11, 14, 4], false);
        assert_eq!(got[..2], [Some(0), Some(1)]);
        assert!(
            got[2].is_some() && got[3].is_none() && got[4].is_some(),
            "{got:?}"
        );
        assert!(end >= 8 + 21);
    }
}
