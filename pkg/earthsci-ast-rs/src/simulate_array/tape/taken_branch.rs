//! Evaluating only the taken branch of a select: the `taken_branch` backend
//! pass of the tape executor.
//!
//! A select over an array (`ifelse` in the document) computes both of its
//! operands for every element and then picks one per element; the other is
//! thrown away. This pass finds, at build time, the instructions whose every
//! path to the call's outputs passes through one operand of one select (the
//! operand's exclusive cone, which nests as the selects do), and moves them
//! into a guarded region placed just before the select, after its
//! condition: [`Instr::Guard`] runs the region only when some element of the
//! condition, broadcast over the select's result, takes that operand. A
//! batch in which no element takes a branch skips the branch whole; a batch
//! in which some do computes it over the whole batch, as without the pass.
//!
//! Values are the same bits as without the pass. A skipped region defines
//! only values its select alone reads, and the select reads each of them
//! only at the elements that take that operand, of which there are none: the
//! stale contents of a skipped slot are never picked. A value is never
//! computed from a skipped one, so a NaN or an infinity a thrown branch would
//! produce does not exist and so cannot be seen. Nothing in a region can
//! latch a fault (an instruction that can is kept outside, with everything it
//! reads), writes `dy`, publishes an export or has any other effect, so
//! skipping it changes nothing else a call does.
//!
//! **Which branches.** A branch is guarded when its cone, nested branches
//! included, computes at least [`MIN_WORK_PER_ELEMENT`] units of work per
//! element of its select, a call of `pow`, `exp` or `log` or of an operator
//! definition counting as [`COSTLY`] units. Smaller branches stay where they
//! are and fuse with their neighbours as before: a guard costs a test of the
//! condition, and a guarded region fuses on its own, so its value is written
//! to the slab for the select to read.
//!
//! **Where it runs.** After `prune` (whose split it keeps: only the
//! derivative part is rewritten) and before `fuse`, which fuses inside each
//! guarded region on its own and never across a region's ends; then the
//! second `prune` split, `call_batching` (which batches no call inside a
//! region) and slab coloring, which is sound under skipped regions as it is
//! under [`Instr::JmpIfZero`]'s. Only the CONTINUOUS section's derivative
//! part of a program that is not an operator definition is rewritten. The
//! pass requires nothing of `reroll`, `narrow` and `prune`; each combination
//! of switches gives the same bits.
//!
//! **Backends.** The pass exists for the tape executor alone. The XLA
//! emitter builds without it, so an accelerator program keeps every select
//! as a select and has no control flow that depends on data.

use super::ir::*;
use std::collections::HashMap;

/// Units of work per element of a select a branch must compute to be
/// guarded (see the module documentation).
pub(super) const MIN_WORK_PER_ELEMENT: u64 = 16;

/// The units of work a call of `pow`, `exp` or `log`, or of an operator
/// definition per element of its result, counts for.
pub(super) const COSTLY: u64 = 16;

/// The region of a unit that reaches no output of the call.
const DEAD: u32 = u32::MAX;

/// Which operand of its user a value is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Plain,
    True,
    False,
}

/// The units of work of instruction `ins` (see [`MIN_WORK_PER_ELEMENT`]).
fn work(prog: &TapeProgram, ins: &Instr) -> u64 {
    let elems = |s: SlotId| prog.tables.slots[s as usize].elems().max(1) as u64;
    match ins {
        Instr::Bin { op, out, .. } => {
            let costly = matches!(op, super::super::BinCode::Pow);
            elems(*out) * if costly { COSTLY } else { 1 }
        }
        Instr::Un { op, out, .. } => {
            let costly = matches!(
                op,
                super::super::UnCode::Exp | super::super::UnCode::Ln | super::super::UnCode::Log10
            );
            elems(*out) * if costly { COSTLY } else { 1 }
        }
        Instr::Neg { out, .. } | Instr::Select { out, .. } => elems(*out),
        Instr::Reduce { src_shape, .. } | Instr::Scan { src_shape, .. } => {
            src_shape.iter().product::<usize>().max(1) as u64
        }
        Instr::SegReduce { src, .. } => elems(*src),
        Instr::Call { out, .. } => elems(*out) * COSTLY,
        Instr::Lanes { spec } => {
            let ls = &prog.lanes[*spec as usize];
            u64::from(ls.lanes) * ls.micro.len() as u64
        }
        Instr::Gather { out, .. }
        | Instr::IndexGather { out, .. }
        | Instr::TableGather { out, .. }
        | Instr::DataGather { out, .. }
        | Instr::Count { out, .. } => elems(*out),
        _ => 0,
    }
}

/// Guard the branches worth it in `prog`'s derivative part (module docs);
/// `funcs_fault` says per function the program calls whether it can latch a
/// fault. Returns the number of guarded regions.
pub(super) fn guard_branches(prog: &mut TapeProgram, funcs_fault: &[bool]) -> usize {
    if prog.is_function {
        return 0;
    }
    let cont = prog.section_range(Cadence::Continuous);
    let rhs = cont.start..(cont.start + prog.n_rhs as usize).min(cont.end);
    if rhs.is_empty() {
        return 0;
    }
    let tables = prog.slot_tables();
    let du = DefUse::of(prog);

    // Units: one instruction, or a region header with its body.
    let mut units: Vec<std::ops::Range<usize>> = Vec::new();
    let mut pc = rhs.start;
    while pc < rhs.end {
        let end = (pc + 1 + prog.instrs[pc].region_len(&tables)).min(rhs.end);
        units.push(pc..end);
        pc = end;
    }
    let n = units.len();
    let mut unit_of: HashMap<usize, u32> = HashMap::new();
    for (u, r) in units.iter().enumerate() {
        for p in r.clone() {
            unit_of.insert(p, u as u32);
        }
    }
    // A unit stays where it is, with everything it reads, when it has an
    // effect beyond its slots, can fault, or touches a slot defined more
    // than once (a branch join's phi slot).
    let multi = |s: SlotId| du.n_defs[s as usize] > 1;
    let pinned: Vec<bool> = units
        .iter()
        .map(|r| {
            r.len() > 1
                || prog.instrs[r.clone()].iter().any(|ins| {
                    let mut touches_multi = false;
                    ins.for_each_read(&tables, |s| touches_multi |= multi(s));
                    ins.for_each_def(&tables, |s| touches_multi |= multi(s));
                    ins.effect() != Effect::Pure
                        || ins.can_fault(&prog.tables.calls, funcs_fault)
                        || touches_multi
                })
        })
        .collect();
    // Per unit, its users in the derivative part and which operand of them
    // it is; a value read past the derivative part, or by nothing, keeps
    // its unit where it is.
    let mut uses: Vec<Vec<(u32, Side)>> = vec![Vec::new(); n];
    let mut sink = pinned.clone();
    for (u, r) in units.iter().enumerate() {
        let mut defined = false;
        for p in r.clone() {
            prog.instrs[p].for_each_def(&tables, |s| {
                defined = true;
                let readers = &du.readers[s as usize];
                if readers.is_empty() {
                    sink[u] = true;
                }
                for &rd in readers {
                    let rd = rd as usize;
                    match unit_of.get(&rd) {
                        Some(&v) if v as usize > u => {
                            let side = match &prog.instrs[rd] {
                                Instr::Select { cond, a, b, .. }
                                    if units[v as usize].len() == 1 =>
                                {
                                    let is = |o: &Operand| *o == Operand::Slot(s);
                                    // A slot read as two operands is a plain use.
                                    match (is(cond), is(a), is(b)) {
                                        (false, true, false) => Side::True,
                                        (false, false, true) => Side::False,
                                        _ => Side::Plain,
                                    }
                                }
                                _ => Side::Plain,
                            };
                            uses[u].push((v, side));
                        }
                        Some(&v) if v as usize == u => {}
                        // Read before it is defined (a loop-carried read) or
                        // past the derivative part: kept where it is.
                        _ => sink[u] = true,
                    }
                }
            });
        }
        if !defined {
            sink[u] = true;
        }
    }

    // Repeats: units that compute the same value from the same operands
    // (`dedup::key`, reads of earlier repeats renamed). `fuse` computes such
    // a repeat once when the copies share a group; a guarded region would
    // keep them apart, so every copy lies in the region all of them share.
    let mut class: Vec<u32> = (0..n as u32).collect();
    {
        let mut canon: Vec<SlotId> = (0..prog.tables.slots.len() as SlotId).collect();
        let mut seen: HashMap<String, u32> = HashMap::new();
        for u in 0..n {
            if units[u].len() != 1 || pinned[u] {
                continue;
            }
            let p = units[u].start;
            let ins = &prog.instrs[p];
            let Some(k) = super::dedup::key(prog, p, ins, &canon) else {
                continue;
            };
            match seen.get(&k) {
                Some(&v) => {
                    class[u] = v;
                    if let (Some(o), Some(vo)) =
                        (ins.out(), prog.instrs[units[v as usize].start].out())
                    {
                        canon[o as usize] = canon[vo as usize];
                    }
                }
                None => {
                    seen.insert(k, u as u32);
                }
            }
        }
    }
    let mut members_of: HashMap<u32, Vec<u32>> = HashMap::new();
    for u in 0..n {
        if class[u] != u as u32 {
            members_of
                .entry(class[u])
                .or_insert_with(|| vec![class[u]])
                .push(u as u32);
        }
    }

    // Regions (as `census`): 0 is the root; every other is one operand of
    // one select, inside the region of the select itself. A region's number
    // depends only on its select, so it is the same in every round below.
    let mut parent: Vec<u32> = vec![0];
    let mut depth: Vec<u32> = vec![0];
    let mut opened_by: Vec<(u32, bool)> = vec![(u32::MAX, true)];
    let mut region = vec![DEAD; n];
    let mut branches = vec![(0u32, 0u32); n];
    // The region each repeat is held to (`DEAD`: none).
    let mut forced = vec![DEAD; n];
    let lca = |mut a: u32, mut b: u32, parent: &[u32], depth: &[u32]| {
        while depth[a as usize] > depth[b as usize] {
            a = parent[a as usize];
        }
        while depth[b as usize] > depth[a as usize] {
            b = parent[b as usize];
        }
        while a != b {
            a = parent[a as usize];
            b = parent[b as usize];
        }
        a
    };
    loop {
        parent.truncate(1);
        depth.truncate(1);
        opened_by.truncate(1);
        for u in (0..n).rev() {
            let mut r = if sink[u] { 0 } else { DEAD };
            if forced[u] != DEAD {
                r = if r == DEAD {
                    forced[u]
                } else {
                    lca(r, forced[u], &parent, &depth)
                };
            }
            for &(user, side) in &uses[u] {
                let ru = region[user as usize];
                if ru == DEAD {
                    // A user that reaches no output is not a reason to compute
                    // this value, but it reads it: keep both where they are.
                    r = 0;
                    continue;
                }
                let re = match side {
                    Side::Plain => ru,
                    Side::True => branches[user as usize].0,
                    Side::False => branches[user as usize].1,
                };
                r = if r == DEAD {
                    re
                } else {
                    lca(r, re, &parent, &depth)
                };
            }
            // A unit no output needs stays where it is.
            if r == DEAD {
                r = 0;
            }
            region[u] = r;
            if units[u].len() == 1 && matches!(prog.instrs[units[u].start], Instr::Select { .. }) {
                let d = depth[r as usize] + 1;
                for when in [true, false] {
                    parent.push(r);
                    depth.push(d);
                    opened_by.push((u as u32, when));
                }
                let a = (parent.len() - 2) as u32;
                branches[u] = (a, a + 1);
            }
        }
        // Hold every copy of a repeat to the region all of them share, and
        // again until no copy moves (a region only ever moves out, towards
        // the root, so this ends).
        let mut moved = false;
        for ms in members_of.values() {
            let shared = ms
                .iter()
                .map(|&m| region[m as usize])
                .reduce(|a, b| lca(a, b, &parent, &depth))
                .unwrap_or(0);
            for &m in ms {
                if region[m as usize] != shared && forced[m as usize] != shared {
                    forced[m as usize] = shared;
                    moved = true;
                }
            }
        }
        if !moved {
            break;
        }
    }
    let n_regions = parent.len();
    if n_regions == 1 {
        return 0;
    }
    // Each region's work, its nested regions' included (a nested region has
    // a larger number than the region it lies in).
    let mut weight = vec![0u64; n_regions];
    for u in 0..n {
        weight[region[u] as usize] += units[u]
            .clone()
            .map(|p| work(prog, &prog.instrs[p]))
            .sum::<u64>();
    }
    for r in (1..n_regions).rev() {
        let p = parent[r] as usize;
        weight[p] += weight[r];
    }
    let guarded: Vec<bool> = (0..n_regions)
        .map(|r| {
            r != 0 && {
                let sel = opened_by[r].0 as usize;
                let Instr::Select { out, .. } = &prog.instrs[units[sel].start] else {
                    unreachable!("a region opens at a select")
                };
                let elems = prog.tables.slots[*out as usize].elems().max(1) as u64;
                weight[r] >= MIN_WORK_PER_ELEMENT * elems
            }
        })
        .collect();
    if !guarded.iter().any(|&g| g) {
        return 0;
    }
    // Each unit's nearest guarded region (the root when none).
    let home = |mut r: u32| {
        while r != 0 && !guarded[r as usize] {
            r = parent[r as usize];
        }
        r
    };
    let mut members: Vec<Vec<u32>> = vec![Vec::new(); n_regions];
    for u in 0..n {
        members[home(region[u]) as usize].push(u as u32);
    }

    // Lay out each region: its own units in program order, each select's
    // guarded branches placed just before it.
    struct Layout<'a> {
        prog: &'a TapeProgram,
        units: &'a [std::ops::Range<usize>],
        members: &'a [Vec<u32>],
        branches: &'a [(u32, u32)],
        guarded: &'a [bool],
        out: Vec<(Instr, usize)>,
        guards: Vec<GuardSpec>,
    }
    impl Layout<'_> {
        fn region(&mut self, r: usize) {
            let members = &self.members[r];
            for &u in members {
                let u = u as usize;
                let at = self.units[u].start;
                if let Instr::Select { cond, out, .. } = &self.prog.instrs[at]
                    && self.units[u].len() == 1
                {
                    let (t, f) = self.branches[u];
                    for (b, when) in [(t, true), (f, false)] {
                        let b = b as usize;
                        if !self.guarded[b] || self.members[b].is_empty() {
                            continue;
                        }
                        let desc = &self.prog.tables.slots[*out as usize];
                        let guard = self.guards.len() as u32;
                        self.guards.push(GuardSpec {
                            cond: *cond,
                            shape: if desc.scalar {
                                Vec::new()
                            } else {
                                desc.shape.to_vec()
                            },
                            when,
                        });
                        let header = self.out.len();
                        self.out.push((Instr::Guard { guard, n: 0 }, at));
                        self.region(b);
                        let len = (self.out.len() - header - 1) as u32;
                        self.out[header].0 = Instr::Guard { guard, n: len };
                    }
                }
                for p in self.units[u].clone() {
                    self.out.push((self.prog.instrs[p].clone(), p));
                }
            }
        }
    }
    let mut lay = Layout {
        prog,
        units: &units,
        members: &members,
        branches: &branches,
        guarded: &guarded,
        out: Vec::with_capacity(rhs.len() + 2 * n_regions),
        guards: prog.guards.clone(),
    };
    lay.region(0);
    let Layout { out, guards, .. } = lay;
    let added = guards.len() - prog.guards.len();
    debug_assert_eq!(
        out.len(),
        rhs.len() + added,
        "every instruction placed once"
    );
    prog.guards = guards;
    if added > 0 {
        prog.splice([(rhs, out)]);
    }
    added
}
