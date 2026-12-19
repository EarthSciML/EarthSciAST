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
//! The pass records, when the program is built, which inputs each part of
//! the kept sections depends on, through the parts before it: the
//! parameters it reads and whether it reads the forcing. A part is one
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
    /// Per part, the inputs it depends on: `words` words of a bit set.
    deps: Vec<u64>,
    words: usize,
}

#[derive(Clone, Debug)]
struct Part {
    /// Its instructions.
    instrs: Range<u32>,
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
        let words = (params.len() + 1).div_ceil(64);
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
        let mut deps = vec![0u64; parts.len() * words];
        for (k, part) in parts.iter_mut().enumerate() {
            let mut own = vec![0u64; words];
            let mut with: Vec<u32> = Vec::new();
            for pc in part.instrs.start as usize..part.instrs.end as usize {
                let ins = &prog.instrs[pc];
                ins.for_each_param(&tables, |p| {
                    let i = input_of(p);
                    own[i / 64] |= 1 << (i % 64);
                });
                // A forcing load of the SEGMENT section: one of the CONST
                // section is loaded once per context, as without the pass.
                if pc >= prog.n_const as usize && matches!(ins, Instr::LoadForcing { .. }) {
                    let i = params.len();
                    own[i / 64] |= 1 << (i % 64);
                }
                ins.for_each_read(&tables, |s| {
                    let others = defs[s as usize].iter().filter(|&&d| d as usize != k);
                    for &d in others {
                        // Earlier parts carry their inputs into this one; a
                        // later definition of the slot (a branch's other
                        // region) runs again with this one through `with`.
                        if (d as usize) < k {
                            for w in 0..words {
                                own[w] |= deps[d as usize * words + w];
                            }
                        }
                        if recycled(s) {
                            with.push(d);
                        }
                    }
                });
                ins.for_each_def(&tables, |s| {
                    let others = defs[s as usize].iter().filter(|&&d| d as usize != k);
                    with.extend(others.copied());
                });
            }
            deps[k * words..(k + 1) * words].copy_from_slice(&own);
            with.sort_unstable();
            with.dedup();
            part.with = with;
        }
        Some(KeptReach {
            params,
            parts,
            deps,
            words,
        })
    }

    /// How many words a set of changed inputs takes.
    pub(crate) fn words(&self) -> usize {
        self.words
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
        let n = self.parts.len();
        let mut on = vec![false; n];
        let mut work: Vec<usize> = Vec::new();
        for (k, o) in on.iter_mut().enumerate() {
            let d = &self.deps[k * self.words..(k + 1) * self.words];
            if d.iter().zip(changed).any(|(a, b)| a & b != 0) {
                *o = true;
                work.push(k);
            }
        }
        while let Some(k) = work.pop() {
            for &d in &self.parts[k].with {
                if !on[d as usize] {
                    on[d as usize] = true;
                    work.push(d as usize);
                }
            }
        }
        let mut out: Vec<Range<usize>> = Vec::new();
        for (k, part) in self.parts.iter().enumerate() {
            if !on[k] {
                continue;
            }
            let r = part.instrs.start as usize..part.instrs.end as usize;
            match out.last_mut() {
                Some(last) if last.end == r.start => last.end = r.end,
                _ => out.push(r),
            }
        }
        out
    }
}

/// The instruction ranges an executor ran again, by set of changed inputs:
/// the choice is made once per set ([`KeptReach::ranges`]). A program whose
/// changed inputs vary from call to call keeps the most recent few.
#[derive(Default)]
pub(crate) struct ReachCache {
    /// `(changed inputs, ranges)`, least recently used first.
    sets: Vec<(Vec<u64>, Vec<Range<usize>>)>,
}

/// How many sets of changed inputs a [`ReachCache`] keeps.
const CACHED_SETS: usize = 8;

impl ReachCache {
    /// The ranges to run again for `changed`.
    pub(crate) fn ranges(&mut self, reach: &KeptReach, changed: &[u64]) -> &[Range<usize>] {
        match self.sets.iter().position(|(c, _)| c[..] == changed[..]) {
            Some(i) => {
                let e = self.sets.remove(i);
                self.sets.push(e);
            }
            None => {
                if self.sets.len() >= CACHED_SETS {
                    self.sets.remove(0);
                }
                self.sets.push((changed.to_vec(), reach.ranges(changed)));
            }
        }
        &self.sets.last().expect("just pushed").1
    }
}
