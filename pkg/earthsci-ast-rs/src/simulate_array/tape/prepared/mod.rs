//! The analyses of a finished program that its executor needs, computed
//! once per program ([`TapeProgram::prepared`]) rather than once per
//! execution context.
//!
//! Each depends on the program alone: the folded form of every lane program
//! with its strip registers allocated (`lane_fold`), the segmented-reduction
//! chains that split in one dispatch (`chains`), where the derivative goes
//! (`dy`), and which gathers and assemblies cover their whole box. Every
//! context that runs the program (one per RHS scratch, range tile or lane
//! workspace) reads the same value. Nothing here touches the slab: the
//! executor's unsafe code consumes these as plain data.

#[cfg(not(target_arch = "wasm32"))]
pub(super) mod chains;
pub(super) mod dy;
pub(super) mod lane_fold;

use super::super::{DimI, DimU};
use super::ir::*;
use super::layout::rm_strides;
use super::positions::Positions;
use smallvec::SmallVec;

pub(in crate::simulate_array::tape) use dy::UNSTORED;

/// A program's executor-side analyses (see the module docs).
pub(in crate::simulate_array::tape) struct Prepared {
    /// Per slot, its offset into the slab in the program's own layout
    /// (`usize::MAX` for a slot no storage holds, which no reachable
    /// instruction references).
    pub(in crate::simulate_array::tape) slot_off: Vec<usize>,
    /// Per lane program, its folded form (`None` for a one-lane block or a
    /// program too large to decode).
    pub(in crate::simulate_array::tape) lane_codes: Vec<Option<lane_fold::LaneCode>>,
    /// The continuous section's segmented reductions that split together
    /// with the work around them, in program order.
    #[cfg(not(target_arch = "wasm32"))]
    pub(in crate::simulate_array::tape) seg_chains: Vec<chains::SegChain>,
    /// Where the derivative goes.
    pub(in crate::simulate_array::tape) dy: dy::DyPlacement,
    /// Per gather plan: `true` when its per-axis segments tile the whole
    /// output box, so the ghost zero-fill can be skipped (every element is
    /// overwritten by a segment copy).
    pub(in crate::simulate_array::tape) plan_full: Vec<bool>,
    /// Per gather plan onto a box of at most [`SMALL_GATHER`] elements: the
    /// row-major source position of each output element (`None` for a larger
    /// box, or one with elements outside the source). Walking a plan has a
    /// fixed cost that a few elements do not earn back.
    pub(in crate::simulate_array::tape) plan_positions: Vec<Option<Positions>>,
    /// Per gather table: its positions (`None` for a table with elements
    /// outside the source, which read zero).
    pub(in crate::simulate_array::tape) table_positions: Vec<Option<Positions>>,
    /// Per derivative write: the positions of a scattered one.
    pub(in crate::simulate_array::tape) dy_scatter: Vec<Option<Positions>>,
    /// Per `makearray` assembly: `true` when its regions cover the whole
    /// output box of every `Assemble` that uses it, so its zero fill can be
    /// skipped (every element is overwritten by a part).
    pub(in crate::simulate_array::tape) asm_covered: Vec<bool>,
    /// Per instruction position (and one past the last), whether a straight
    /// run of decoded instructions may not continue through it: the start of
    /// a section, the end of the part a call without exports runs
    /// ([`TapeProgram::n_rhs`]), the start of a conditional region, of its
    /// false arm or past its end (a jump or a pending skip lands there), the
    /// start or end of a recurrence body (the instruction loop publishes a
    /// cell there), or the start of a segmented-reduction chain (which runs
    /// through its own path).
    pub(in crate::simulate_array::tape) block_cuts: Vec<bool>,
    /// Per fused group, [`node_elems`] of its schedule: what lets a worker
    /// step straight to the start of its share of the group.
    pub(in crate::simulate_array::tape) node_elems: Vec<Vec<usize>>,
    /// Per fused group, the scratch space needed for whole-read gathers.
    pub(in crate::simulate_array::tape) whole_reads: Vec<WholeReads>,
    /// Logical source shape and strides by ScalarRead spec for reversed programs.
    /// In row-major programs resolve_src already borrows both.
    pub(super) reversed_reads: Vec<(DimU, DimI)>,
    /// Per slot, the row-major strides of its box: what an operand's view
    /// over its own box walks, looked up instead of computed again at every
    /// execution of every instruction that reads or writes the slot.
    pub(in crate::simulate_array::tape) slot_rm: Vec<super::super::DimI>,
    /// Per state variable, the row-major strides of its box (the layout the
    /// program reads it in, [`super::exec`]'s `state_ptr`).
    pub(in crate::simulate_array::tape) state_rm: Vec<super::super::DimI>,
    /// Per constant payload ([`TapeProgram`]'s `const_data`), the row-major
    /// strides of its box, for a read of it in place ([`SrcRef::Const`]).
    pub(in crate::simulate_array::tape) const_rm: Vec<super::super::DimI>,
    /// Per state variable, the column-major strides of its box: its block
    /// in the flat state vector and in `dy`.
    pub(in crate::simulate_array::tape) state_cm: Vec<super::super::DimI>,
    /// Whether running the program can latch a fault
    /// ([`TapeProgram::can_fault`]): read by every execution context of a
    /// function, of which a call tree makes one per call site and thread.
    pub(in crate::simulate_array::tape) can_fault: bool,
    /// The estimated element-operations of one call's continuous section
    /// (`exec::program_work`), which sets how wide a call or a function's
    /// body splits.
    #[cfg(not(target_arch = "wasm32"))]
    pub(in crate::simulate_array::tape) work: usize,
}

pub(in crate::simulate_array::tape) struct WholeReads {
    pub(in crate::simulate_array::tape) count: usize,
    pub(in crate::simulate_array::tape) len: usize,
    pub(in crate::simulate_array::tape) kept_len: usize,
}

impl Prepared {
    /// The strides of state variable `ix`'s block in `dy`
    /// ([`super::layout::dy_strides`]).
    pub(in crate::simulate_array::tape) fn dy_strides(
        &self,
        prog: &TapeProgram,
        ix: usize,
    ) -> &super::super::DimI {
        if prog.col_major {
            &self.state_rm[ix]
        } else {
            &self.state_cm[ix]
        }
    }

    pub(super) fn of(prog: &TapeProgram) -> Self {
        let slot_off: Vec<usize> = prog
            .tables
            .slots
            .iter()
            .map(|s| {
                if s.storage == u32::MAX {
                    usize::MAX
                } else {
                    prog.slab.storages[s.storage as usize].offset
                }
            })
            .collect();
        let guarded = prog.guarded_positions();
        let lane_codes = prog
            .lanes
            .iter()
            .map(|ls| {
                (ls.lanes > 1 || !ls.inputs.is_empty())
                    .then(|| lane_fold::decode(ls))
                    .flatten()
            })
            .collect();
        #[cfg(not(target_arch = "wasm32"))]
        let seg_chains = chains::seg_chains(prog, &slot_off, &guarded);
        let mut block_cuts = vec![false; prog.instrs.len() + 1];
        let n = prog.instrs.len();
        for c in [Cadence::Const, Cadence::Segment, Cadence::Continuous] {
            block_cuts[prog.section_range(c).start.min(n)] = true;
        }
        // A call that publishes no observeds ends here.
        let end = prog.section_range(Cadence::Continuous).start + prog.n_rhs as usize;
        block_cuts[end.min(n)] = true;
        let plan_full = plans_full(prog);
        let plan_positions = plan_positions(prog, &plan_full);
        let tables = prog.slot_tables();
        let mut reversed_reads = if prog.col_major {
            vec![(DimU::new(), DimI::new()); prog.tables.scalar_reads.len()]
        } else {
            Vec::new()
        };
        for (pc, ins) in prog.instrs.iter().enumerate() {
            if prog.col_major
                && let Instr::ScalarRead { src, spec, .. } = ins
            {
                reversed_reads[*spec as usize] =
                    super::layout::logical_view(super::layout::src_shape(prog, src), true);
            }
            if let Instr::Gather { src, plan, .. } = ins {
                let i = *plan as usize;
                if plan_positions[i].is_some() {
                    assert_eq!(
                        super::layout::src_shape(prog, src),
                        &prog.tables.plans[i].src_shape[..],
                        "gather source shape mismatch"
                    );
                }
            }
            if let Instr::JmpIfZero {
                n_true, n_false, ..
            } = ins
            {
                let t = pc + 1 + *n_true as usize;
                for b in [pc + 1, t, t + *n_false as usize] {
                    block_cuts[b.min(n)] = true;
                }
            }
            let len = ins.region_len(&tables);
            if len > 0 {
                block_cuts[pc + 1] = true;
                block_cuts[(pc + 1 + len).min(n)] = true;
            }
            // A cell of a recurrence group runs its member's body alone.
            if let Instr::Sweep { spec } = ins {
                for b in &prog.tables.sweeps[*spec as usize].bodies {
                    block_cuts[(pc + 1 + b.end as usize).min(n)] = true;
                }
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        for ch in &seg_chains {
            block_cuts[ch.start] = true;
        }
        Prepared {
            #[cfg(not(target_arch = "wasm32"))]
            seg_chains,
            can_fault: prog.can_fault(),
            #[cfg(not(target_arch = "wasm32"))]
            work: super::exec::program_work(prog),
            block_cuts,
            dy: dy::DyPlacement::of(prog, &guarded),
            plan_positions,
            table_positions: (prog.tables.gather_tables.iter())
                .map(|t| (!t.pos.contains(&GATHER_GHOST)).then(|| Positions::of(t.pos.clone())))
                .collect(),
            dy_scatter: (prog.tables.dy_writes.iter())
                .map(|w| {
                    let at = w.scatter.as_ref()?.iter();
                    let at: Option<Vec<u32>> = at.map(|&p| u32::try_from(p).ok()).collect();
                    at.map(Positions::of)
                })
                .collect(),
            plan_full,
            asm_covered: assemblies_covered(prog),
            node_elems: prog
                .fused
                .iter()
                .map(|f| node_elems(&f.schedule.nodes))
                .collect(),
            whole_reads: prog
                .fused
                .iter()
                .map(|f| {
                    let mut count = 0;
                    let mut kept = 0;
                    for g in f.inputs.iter().filter_map(|i| i.gather.as_deref()) {
                        count += usize::from(g.whole);
                        kept += usize::from(g.invariant);
                    }
                    let n = f.n_elems();
                    WholeReads {
                        count,
                        len: count * n,
                        kept_len: kept * n,
                    }
                })
                .collect(),
            lane_codes,
            slot_off,
            reversed_reads,
            slot_rm: prog
                .tables
                .slots
                .iter()
                .map(|d| rm_strides(&d.shape))
                .collect(),
            state_rm: prog
                .state_vars
                .iter()
                .map(|v| rm_strides(&v.shape))
                .collect(),
            const_rm: prog
                .tables
                .const_data
                .iter()
                .map(|d| rm_strides(&d.shape))
                .collect(),
            state_cm: prog
                .state_vars
                .iter()
                .map(|v| super::layout::cm_strides(&v.shape))
                .collect(),
        }
    }
}

/// Per gather plan of `prog`, whether its per-axis segments tile the whole
/// output box.
fn plans_full(prog: &TapeProgram) -> Vec<bool> {
    prog.tables
        .plans
        .iter()
        .map(|plan| {
            plan.shape.iter().enumerate().all(|(d, &extent)| {
                let mut segs: Vec<(usize, usize)> =
                    plan.segs[d].iter().map(|&(o, l, _)| (o, l)).collect();
                segs.sort_unstable();
                let mut next = 0usize;
                for (o, l) in segs {
                    if o != next {
                        return false;
                    }
                    next = o + l;
                }
                next == extent
            })
        })
        .collect()
}

/// The largest box of [`Prepared::plan_positions`].
const SMALL_GATHER: usize = 128;

/// See [`Prepared::plan_positions`].
fn plan_positions(prog: &TapeProgram, full: &[bool]) -> Vec<Option<Positions>> {
    let positions = |(plan, full): (&GatherPlan, bool)| {
        let n: usize = plan.shape.iter().product();
        if !full || n == 0 || n > SMALL_GATHER {
            return None;
        }
        let (base, strides) = super::exec::gather_strides(plan, &rm_strides(&plan.src_shape));
        // Each axis's source index, by output index.
        let along: Vec<Vec<i64>> = (plan.segs.iter().zip(&plan.shape))
            .map(|(segs, &extent)| {
                let mut at = vec![0; extent];
                for &(o, l, s) in segs {
                    for k in 0..l {
                        at[o + k] = (s + k) as i64;
                    }
                }
                at
            })
            .collect();
        (0..n)
            .map(|flat| {
                let (mut rest, mut p) = (flat, base);
                for d in (0..plan.shape.len()).rev() {
                    p += strides[d] * along[d][rest % plan.shape[d]];
                    rest /= plan.shape[d];
                }
                u32::try_from(p).ok()
            })
            .collect::<Option<Vec<u32>>>()
            .map(Positions::of)
    };
    (prog.tables.plans.iter().zip(full.iter().copied()))
        .map(positions)
        .collect()
}

/// Per assembly of `prog`, whether its regions cover every element of the box
/// it assembles (for every `Assemble` that uses it).
fn assemblies_covered(prog: &TapeProgram) -> Vec<bool> {
    let mut covered = vec![true; prog.tables.assemblies.len()];
    for ins in &prog.instrs {
        let Instr::Assemble { table, out } = ins else {
            continue;
        };
        let shape = &prog.tables.slots[*out as usize].shape;
        let rm = rm_strides(shape);
        let mut hit = vec![false; shape.iter().product::<usize>()];
        for (_, region) in &prog.tables.assemblies[*table as usize].parts {
            let spec = &prog.tables.regions[*region as usize];
            let n: usize = spec.shape.iter().product();
            let mut idx: SmallVec<[usize; 4]> = SmallVec::from_elem(0, spec.shape.len());
            for _ in 0..n {
                let flat: i64 = (0..idx.len())
                    .map(|d| rm[d] * (spec.dest_lo[d] + idx[d]) as i64)
                    .sum();
                hit[flat as usize] = true;
                for d in (0..idx.len()).rev() {
                    idx[d] += 1;
                    if idx[d] < spec.shape[d] {
                        break;
                    }
                    idx[d] = 0;
                }
            }
        }
        covered[*table as usize] &= hit.iter().all(|&h| h);
    }
    covered
}

/// The elements one execution of each schedule node covers: a run's length,
/// or ONE repetition of a `Repeat`'s body (its whole span is that times its
/// count). Pre-order, like the nodes.
pub(in crate::simulate_array::tape) fn node_elems(nodes: &[RunNode]) -> Vec<usize> {
    fn span(nodes: &[RunNode], out: &mut [usize], i: usize) -> (usize, usize) {
        match &nodes[i] {
            RunNode::Run(r) => {
                out[i] = r.len as usize;
                (out[i], i + 1)
            }
            RunNode::Repeat { count, body, .. } => {
                let end = i + 1 + *body as usize;
                let (mut rep, mut j) = (0usize, i + 1);
                while j < end {
                    let (t, next) = span(nodes, out, j);
                    rep += t;
                    j = next;
                }
                out[i] = rep;
                (rep * *count as usize, end)
            }
        }
    }
    let mut out = vec![0usize; nodes.len()];
    let mut j = 0usize;
    while j < nodes.len() {
        j = span(nodes, &mut out, j).1;
    }
    out
}
