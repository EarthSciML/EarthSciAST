//! The backend pass `kept_reach`: a kept section runs again only as far as a
//! changed input reaches.
//!
//! The CONST section (values of the parameters alone) and the SEGMENT
//! section (values of the parameters and the forcing) are computed once and
//! kept across calls. Without this pass the executor runs both again, whole,
//! whenever any parameter the caller passes differs by a bit from the last
//! call's, and runs the SEGMENT section again, whole, when the forcing
//! changes.
//!
//! The pass records direct edges from inputs to the parts that read them,
//! and from each part to the later parts that read its outputs. A part is one
//! instruction, or the instructions that execute as one: a recurrence sweep
//! with its body, a branch with both its regions, a batch of calls. When
//! inputs change, the executor runs again, in program order, the parts that
//! depend on a changed input, and keeps every other part's values: a value
//! the program does not compute again is the value it computed from the same
//! inputs. A program whose kept sections read none of the changed inputs runs
//! nothing again.
//!
//! Two more parts run again with those, because the values they would
//! otherwise leave are not there any more:
//!
//! * the part that defines a value a part that runs again reads, when that
//!   value's storage is recycled ([`super::slab`]: a value whose life lies
//!   inside one section shares storage with others, so after the call it no
//!   longer holds that value);
//! * every other part that defines a slot a part that runs again defines (a
//!   branch's two definitions of one slot), so that the slot ends with the
//!   value the last one in program order gives it, as in a whole run.
//!
//! The parts that run again are a subset of the program's own sequence, run
//! in its order: each reads what it read in the whole run, so every value is
//! the same bit for bit. The tape keeps its instructions and its shape; the
//! choice of the parts is made once per set of changed inputs, outside the
//! kernels, and is kept by the executor ([`ReachCache`]).

use super::ir::*;
use rustc_hash::FxHashSet;
use std::ops::Range;

/// What the pass records for a program ([`TapeProgram::kept_reach`]).
#[derive(Clone, Debug)]
pub(crate) struct KeptReach {
    /// The positions in the parameter vector of the parameters the kept
    /// sections read, ascending. Input `i` of a part's inputs is parameter
    /// `params[i]`; input `params.len()` is the forcing, which the SEGMENT
    /// section's forcing loads read.
    pub params: Vec<u32>,
    /// The kept sections' parts, in program order, covering them.
    parts: Vec<Part>,
    /// The parts that directly read each input.
    readers: Vec<Vec<u32>>,
}

#[derive(Clone, Debug)]
struct Part {
    /// Its instructions.
    instrs: Range<u32>,
    /// Later parts that read its outputs.
    consumers: Vec<u32>,
    /// The parts that run again whenever it does (see the module docs).
    with: Vec<u32>,
}

impl KeptReach {
    /// What the pass records for `prog`, or `None` when the program has no
    /// kept section or is an operator definition's body (whose kept section
    /// reads no argument and runs once).
    pub(crate) fn build(prog: &TapeProgram) -> Option<KeptReach> {
        let kept = (prog.n_const + prog.n_segment) as usize;
        if kept == 0 || prog.is_function {
            return None;
        }
        let tables = prog.slot_tables();
        // The parts.
        let mut parts: Vec<Part> = Vec::new();
        let mut part_of = vec![0u32; kept];
        let mut pc = 0;
        while pc < kept {
            let end = match &prog.instrs[pc] {
                Instr::Sweep { spec } => {
                    pc + 1 + prog.tables.sweeps[*spec as usize].body_len as usize
                }
                Instr::JmpIfZero {
                    n_true, n_false, ..
                } => pc + 1 + *n_true as usize + *n_false as usize,
                Instr::Call { .. } => {
                    pc + prog.call_batches.get(pc).map_or(1, |&n| n.max(1) as usize)
                }
                _ => pc + 1,
            };
            if end > kept {
                // A structure that runs past the kept sections: run them
                // whole, as without the pass.
                return None;
            }
            part_of[pc..end].fill(parts.len() as u32);
            parts.push(Part {
                instrs: pc as u32..end as u32,
                consumers: Vec::new(),
                with: Vec::new(),
            });
            pc = end;
        }
        // The parameters.
        let mut params: Vec<u32> = Vec::new();
        for ins in &prog.instrs[..kept] {
            ins.for_each_param(&tables, |p| params.push(p));
        }
        params.sort_unstable();
        params.dedup();
        let mut readers = vec![Vec::new(); params.len() + 1];
        let input_of = |p: u32| {
            params
                .binary_search(&p)
                .expect("a parameter the sections read")
        };
        // The parts defining each slot.
        let mut defs: Vec<Vec<u32>> = vec![Vec::new(); prog.tables.slots.len()];
        for (pc, ins) in prog.instrs[..kept].iter().enumerate() {
            ins.for_each_def(&tables, |s| {
                let d = &mut defs[s as usize];
                if d.last() != Some(&part_of[pc]) {
                    d.push(part_of[pc]);
                }
            });
        }
        let recycled = |s: SlotId| {
            let st = prog.tables.slots[s as usize].storage as usize;
            !prog.slab.storages.get(st).is_some_and(|st| st.dedicated)
        };
        for k in 0..parts.len() {
            let k = k as u32;
            let mut with: Vec<u32> = Vec::new();
            for pc in parts[k as usize].instrs.clone() {
                let ins = &prog.instrs[pc as usize];
                let mut add_reader = |i: usize| {
                    let r = &mut readers[i];
                    if r.last() != Some(&k) {
                        r.push(k);
                    }
                };
                ins.for_each_param(&tables, |p| add_reader(input_of(p)));
                // A CONST forcing load is loaded once per context, as
                // without the pass.
                if pc >= prog.n_const && matches!(ins, Instr::LoadForcing { .. }) {
                    add_reader(params.len());
                }
                ins.for_each_read(&tables, |s| {
                    for &d in &defs[s as usize] {
                        if d < k {
                            let consumers = &mut parts[d as usize].consumers;
                            if consumers.last() != Some(&k) {
                                consumers.push(k);
                            }
                        }
                        if d != k && recycled(s) {
                            with.push(d);
                        }
                    }
                });
                ins.for_each_def(&tables, |s| {
                    with.extend(defs[s as usize].iter().copied().filter(|&d| d != k));
                });
            }
            with.sort_unstable();
            with.dedup();
            parts[k as usize].with = with;
        }
        Some(KeptReach {
            params,
            parts,
            readers,
        })
    }

    /// How many words a set of changed inputs takes.
    pub(crate) fn words(&self) -> usize {
        self.readers.len().div_ceil(64)
    }

    /// How many parts the kept sections have (what the pass's report counts).
    pub(crate) fn n_parts(&self) -> usize {
        self.parts.len()
    }

    /// Mark input `i` (a position in [`Self::params`], or `params.len()` for
    /// the forcing) changed in `set`.
    pub(crate) fn mark(set: &mut [u64], i: usize) {
        set[i / 64] |= 1 << (i % 64);
    }

    /// The instruction ranges to run again, in program order, when the
    /// inputs in `changed` changed: the parts that depend on one, and the
    /// parts they run again with, adjacent parts merged.
    pub(crate) fn ranges(&self, changed: &[u64]) -> Vec<Range<usize>> {
        let mut on = FxHashSet::default();
        let mut work = Vec::new();
        for (w, &bits) in changed.iter().enumerate() {
            let mut bits = bits;
            while bits != 0 {
                let i = w * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                work.extend(self.readers[i].iter().copied().filter(|&k| on.insert(k)));
            }
        }
        let mut next = 0;
        while next < work.len() {
            let k = work[next];
            next += 1;
            work.extend(
                self.parts[k as usize]
                    .consumers
                    .iter()
                    .copied()
                    .filter(|&d| on.insert(d)),
            );
        }
        // A producer pulled in only to restore recycled storage still
        // computes its old value. Its other consumers do not need replay.
        next = 0;
        while next < work.len() {
            let k = work[next];
            next += 1;
            work.extend(
                self.parts[k as usize]
                    .with
                    .iter()
                    .copied()
                    .filter(|&d| on.insert(d)),
            );
        }
        work.sort_unstable();
        let mut out: Vec<Range<usize>> = Vec::new();
        for k in work {
            let part = &self.parts[k as usize];
            let r = part.instrs.start as usize..part.instrs.end as usize;
            match out.last_mut() {
                Some(last) if last.end == r.start => last.end = r.end,
                _ => out.push(r),
            }
        }
        out
    }
}

/// The instructions selected for a partial replay and the slots they may write.
pub(super) struct Replay {
    pub(super) ranges: Vec<Range<usize>>,
    pub(super) writes: Vec<SlotId>,
}

impl Replay {
    fn new(prog: &TapeProgram, ranges: Vec<Range<usize>>) -> Self {
        let tables = prog.slot_tables();
        let mut writes = Vec::new();
        for r in &ranges {
            for ins in &prog.instrs[r.clone()] {
                ins.for_each_def(&tables, |s| writes.push(s));
            }
        }
        writes.sort_unstable();
        writes.dedup();
        Self { ranges, writes }
    }
}

/// The partial replays an executor ran, by set of changed inputs:
/// the choice is made once per set ([`KeptReach::ranges`]). A program whose
/// changed inputs vary from call to call keeps the most recent few.
#[derive(Default)]
pub(crate) struct ReachCache {
    /// `(changed inputs, replay)`, least recently used first.
    sets: Vec<(Vec<u64>, Replay)>,
}

/// How many sets of changed inputs a [`ReachCache`] keeps.
const CACHED_SETS: usize = 8;

impl ReachCache {
    /// The replay to run for `changed`.
    pub(super) fn replay(
        &mut self,
        prog: &TapeProgram,
        reach: &KeptReach,
        changed: &[u64],
    ) -> &Replay {
        match self.sets.iter().position(|(c, _)| c[..] == changed[..]) {
            Some(i) => {
                let e = self.sets.remove(i);
                self.sets.push(e);
            }
            None => {
                if self.sets.len() >= CACHED_SETS {
                    self.sets.remove(0);
                }
                let replay = Replay::new(prog, reach.ranges(changed));
                self.sets.push((changed.to_vec(), replay));
            }
        }
        &self.sets.last().expect("just pushed").1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulate_array::tape::test_support::{compile, superop_cfg};
    use serde_json::{Map, json};
    use std::collections::HashSet;

    #[test]
    fn independent_scalar_boxes_store_only_direct_dependencies() {
        let n = 128;
        let mut variables = Map::new();
        let mut equations = Vec::new();
        for i in 0..n {
            let (p, g, u) = (format!("p{i}"), format!("g{i}"), format!("u{i}"));
            variables.insert(p.clone(), json!({"type": "parameter", "default": 1.0}));
            variables.insert(g.clone(), json!({"type": "unknown"}));
            variables.insert(u.clone(), json!({"type": "unknown"}));
            equations.push(json!({
                "lhs": g,
                "rhs": {"op": "sqrt", "args": [{"op": "+", "args": [p, 1.0]}]}
            }));
            equations.push(json!({
                "lhs": {"op": "D", "args": [u], "wrt": "t"},
                "rhs": {"op": "*", "args": [g, u]}
            }));
        }
        let mut compiled = compile(json!({
            "esm": "2.0.0",
            "metadata": {"name": "independent_boxes"},
            "models": {"M": {"variables": variables, "equations": equations}}
        }));
        compiled.passes = "fuse=off".parse().unwrap();
        let (prog, report) = compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()));
        assert!(report.fallbacks.is_empty(), "{report}");
        let prog = prog.unwrap();
        let reach = prog.kept_reach.unwrap();
        assert_eq!(reach.params.len(), n);
        assert_eq!(reach.readers.iter().map(Vec::len).sum::<usize>(), n);
        let mut covered = FxHashSet::default();
        for i in 0..n {
            let mut changed = vec![0; reach.words()];
            KeptReach::mark(&mut changed, i);
            let ranges = reach.ranges(&changed);
            assert!(!ranges.is_empty());
            for pc in ranges.into_iter().flatten() {
                assert!(
                    covered.insert(pc),
                    "unrelated boxes replay instruction {pc}"
                );
            }
        }
    }
}
