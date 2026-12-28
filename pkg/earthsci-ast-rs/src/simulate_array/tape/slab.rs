//! Liveness and greedy interval slab coloring: the pass that gives every
//! slot of a finished program its storage.

use super::ir::*;
use smallvec::SmallVec;
use std::collections::BTreeMap;

/// Assign each slot a storage bucket. Cross-section-live slots (a CONST ramp
/// read by the CONTINUOUS section every call) get dedicated storages; slots
/// whose whole lifetime sits inside one section recycle storage greedily
/// (linear-scan last-use over the straight-line program —
/// conservative and sound under the structured `JmpIfZero` skips, which only
/// ever shorten execution).
///
/// A `Sweep` body is the one region that runs more than once, so its last
/// pass is not the only one that matters: a slot defined AHEAD of the body
/// and read in it (a hoisted value, the coordinates, the array being built)
/// is read again by the next pass, and so stays live to the body's end — as
/// does the result the sweep stores after each pass. A slot the body itself
/// defines is written before it is read in every pass, so its straight-line
/// interval is exact.
pub(super) fn color_slab(prog: &mut TapeProgram) {
    let n_slots = prog.tables.slots.len();
    let du = DefUse::of(prog);
    let def = &du.first_def;
    // A RE-definition (the phi slot's second branch `Copy`) keeps the
    // storage reserved through it, so it counts as a use.
    let mut last_use: Vec<usize> = (0..n_slots)
        .map(|s| {
            let read = du.last_read(s as SlotId).unwrap_or(0);
            if du.n_defs[s] > 1 {
                read.max(du.last_def[s])
            } else {
                read
            }
        })
        .collect();
    let tables = prog.slot_tables();
    for (pc, instr) in prog.instrs.iter().enumerate() {
        let Instr::Sweep { spec } = instr else {
            continue;
        };
        let sw = &prog.tables.sweeps[*spec as usize];
        let body = pc + 1..pc + 1 + sw.body_len as usize;
        let last = body.end - 1;
        let mut keep: SmallVec<[SlotId; 8]> = SmallVec::new();
        keep.push(sw.out);
        keep.extend(sw.coords.iter().copied());
        for b in &sw.bodies {
            if let Operand::Slot(r) = b.result {
                keep.push(r);
            }
        }
        for j in body.clone() {
            prog.instrs[j].for_each_read(&tables, |s| {
                if def[s as usize] < body.start {
                    keep.push(s);
                }
            });
        }
        for s in keep {
            last_use[s as usize] = last_use[s as usize].max(last);
        }
    }

    // A batch of calls runs as one execution (`super::batch`): every
    // call's arguments stay live until the last call of the batch, so no
    // call's result takes the storage of an argument another call of the
    // batch still reads.
    for (pc, &n) in prog.call_batches.iter().enumerate() {
        if n < 2 {
            continue;
        }
        let last = pc + n as usize - 1;
        for j in pc..=last {
            prog.instrs[j].for_each_read(&tables, |s| {
                last_use[s as usize] = last_use[s as usize].max(last);
            });
        }
    }

    // Slots whose storage frees after instruction i: (i → slots).
    let mut dying_at: Vec<Vec<u32>> = vec![Vec::new(); prog.instrs.len() + 1];
    let mut dedicated = vec![false; n_slots];
    for s in 0..n_slots {
        if def[s] == usize::MAX {
            continue; // never defined (unused slot — possible after rollbacks)
        }
        let last = last_use[s].max(def[s]);
        dedicated[s] = prog.section_of(last) > prog.section_of(def[s]);
        if !dedicated[s] {
            dying_at[last].push(s as u32);
        }
    }

    let exact = assign(prog, def, &dedicated, &dying_at, false);
    // A lifted column program can have similarly sized temporaries on
    // distinct vertical axes. Reuse a free storage across those sizes, but
    // keep exact-size recycling when the greedy choice costs more space.
    let mut sizes = exact
        .storages
        .iter()
        .filter(|st| !st.dedicated)
        .map(|st| st.elems);
    let assignment = if sizes.next().is_some_and(|n| sizes.any(|m| m != n)) {
        let flexible = assign(prog, def, &dedicated, &dying_at, true);
        let improves = flexible.total_elems() < exact.total_elems();
        #[cfg(not(target_arch = "wasm32"))]
        let improves = improves && retains_segmented_chains(prog, &exact, &flexible);
        if improves { flexible } else { exact }
    } else {
        exact
    };
    for (slot, storage) in prog.tables.slots.iter_mut().zip(assignment.slot_storage) {
        slot.storage = storage;
    }
    let mut storages = assignment.storages;

    // Flat offsets + summary.
    let mut offset = 0usize;
    let mut const_elems = 0usize;
    let mut segment_elems = 0usize;
    let mut recycled_elems = 0usize;
    for st in &mut storages {
        st.offset = offset;
        offset += st.elems;
        if st.dedicated {
            match st.cadence {
                Cadence::Const => const_elems += st.elems,
                Cadence::Segment => segment_elems += st.elems,
                Cadence::Continuous => recycled_elems += st.elems,
            }
        } else {
            recycled_elems += st.elems;
        }
    }
    prog.slab = SlabLayout {
        storages,
        total_elems: offset,
        const_elems,
        segment_elems,
        recycled_elems,
    };
}

struct Assignment {
    slot_storage: Vec<u32>,
    storages: Vec<StorageDesc>,
}

impl Assignment {
    fn total_elems(&self) -> usize {
        self.storages
            .iter()
            .fold(0usize, |total, st| total.saturating_add(st.elems))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn slot_offsets(&self) -> Vec<usize> {
        let mut offset = 0;
        let offsets: Vec<_> = self
            .storages
            .iter()
            .map(|st| {
                let start = offset;
                offset += st.elems;
                start
            })
            .collect();
        self.slot_storage
            .iter()
            .map(|&s| offsets.get(s as usize).copied().unwrap_or(usize::MAX))
            .collect()
    }
}

/// The worker blocks of a segmented reduction execute several instructions
/// together. Even when their slots' straight-line lifetimes are disjoint,
/// sharing storage can force the chain to run instruction by instruction.
#[cfg(not(target_arch = "wasm32"))]
fn retains_segmented_chains(prog: &TapeProgram, exact: &Assignment, flexible: &Assignment) -> bool {
    use super::prepared::chains::seg_chains;

    if !prog.instrs[prog.section_range(Cadence::Continuous)]
        .iter()
        .any(|instr| matches!(instr, Instr::SegReduce { .. }))
    {
        return true;
    }
    let guarded = prog.guarded_positions();
    let exact_chains = seg_chains(prog, &exact.slot_offsets(), &guarded);
    if exact_chains.is_empty() {
        return true;
    }
    let flexible_chains = seg_chains(prog, &flexible.slot_offsets(), &guarded);
    // An accepted chain's range is determined by the instructions around
    // its reduction. Storage overlap only affects whether it is accepted.
    exact_chains.iter().all(|chain| {
        flexible_chains
            .binary_search_by_key(&chain.seg, |c| c.seg)
            .is_ok()
    })
}

/// Assign storage ids without changing their occupants' shapes. A recycled
/// storage may grow while it is free, before offsets have been assigned.
fn assign(
    prog: &TapeProgram,
    def: &[usize],
    dedicated: &[bool],
    dying_at: &[Vec<u32>],
    flexible: bool,
) -> Assignment {
    let tables = prog.slot_tables();
    let mut slot_storage = vec![u32::MAX; def.len()];
    let mut storages: Vec<StorageDesc> = Vec::new();
    let mut free: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
    for (i, instr) in prog.instrs.iter().enumerate() {
        let mut defs_here: SmallVec<[SlotId; 2]> = SmallVec::new();
        instr.for_each_def(&tables, |o| {
            if def[o as usize] == i {
                defs_here.push(o);
            }
        });
        // An index-aligned instruction may overwrite a source of the same
        // logical size as its output. Keep deaths at this instruction
        // separate from the earlier free storages, where any size can fit.
        let alias_safe = instr.may_overwrite_source();
        let mut dying: SmallVec<[SlotId; 4]> = dying_at[i]
            .iter()
            .copied()
            .filter(|&s| !alias_safe || def[s as usize] != i)
            .collect();
        for &o in &defs_here {
            let o = o as usize;
            let desc = &prog.tables.slots[o];
            let elems = desc.elems();
            let reusable = if dedicated[o] {
                None
            } else {
                let source = if alias_safe {
                    dying
                        .iter()
                        .rposition(|&s| prog.tables.slots[s as usize].elems() == elems)
                        .map(|j| slot_storage[dying.remove(j) as usize])
                } else {
                    None
                };
                source.or_else(|| take_free(&mut free, elems, flexible))
            };
            slot_storage[o] = if let Some(st) = reusable {
                let capacity = &mut storages[st as usize].elems;
                *capacity = (*capacity).max(elems);
                st
            } else {
                let st = storages.len() as u32;
                storages.push(StorageDesc {
                    elems,
                    offset: 0,
                    cadence: desc.cadence,
                    dedicated: dedicated[o],
                });
                st
            };
        }
        for s in dying {
            let st = slot_storage[s as usize];
            free.entry(storages[st as usize].elems)
                .or_default()
                .push(st);
        }
    }
    Assignment {
        slot_storage,
        storages,
    }
}

fn take_free(free: &mut BTreeMap<usize, Vec<u32>>, elems: usize, flexible: bool) -> Option<u32> {
    let size = if flexible {
        // First try the smallest sufficient storage. Otherwise grow the
        // largest free one, paying the least additional capacity.
        *free
            .range(elems..)
            .next()
            .or_else(|| free.last_key_value())?
            .0
    } else {
        elems
    };
    let std::collections::btree_map::Entry::Occupied(mut bucket) = free.entry(size) else {
        return None;
    };
    let storage = bucket.get_mut().pop();
    if flexible && bucket.get().is_empty() {
        bucket.remove();
    }
    storage
}
