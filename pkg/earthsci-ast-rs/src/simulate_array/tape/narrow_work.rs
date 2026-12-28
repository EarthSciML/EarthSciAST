//! Arithmetic is computed over only the axes it reads.
//!
//! The rule, for any executor: *an elementwise value of a call that does not
//! vary along some axes of its box is computed once along them, and its
//! readers over the whole box read it with stride 0 there.* A mixing sum
//! `out[a] = sum_e (nu[e] * x[e] / total) * m[a, e]` is lowered over the
//! `[a, e]` box; its first factor does not read `a`, so it is computed over
//! `[e]` and only the product with `m` over the box.
//!
//! [`super::narrow`] does this for the storage of build-time values; this
//! pass does it for the work of the CONTINUOUS section. It uses the same
//! exact dependence analysis ([`super::narrow::variation_masks`]). A value is
//! moved when
//!
//! - it is unguarded elementwise arithmetic (`Bin`, `Un`, `Neg`, `Select`)
//!   with one definition, not exported;
//! - its box is at least [`super::sink::MIN_BROADCAST_RATIO`] times what it
//!   varies over, and the difference is at least the pass's setting
//!   ([`crate::passes::PassSwitches::read_axes_min_saved`]): a moved value
//!   costs an instruction of its own in every call;
//! - every reader is itself moved, or is arithmetic over the box that can
//!   fold a broadcast into a fused group ([`super::fuse::arith_reader_fuses`]).
//!   Without fusion the readers share one materialized broadcast;
//! - it does not read, through values over its box, a reduction of that same
//!   box: fusion folds such a reduction and its readers in one walk
//!   (`FusedSpec::pre`), which a separate walk would end.
//!
//! Reading a value broadcast costs about what an operation does, so values
//! connected by their operands move together, and only where the readers over
//! the box do not end up with more inputs than before: at most as many moved
//! values are read over the box as inputs are no longer read there, plus the
//! moved divisions, powers and elementary functions, each worth a read
//! ([`drop_unprofitable`]). The five powers `x, x * x, ...` a select over the
//! box picks from stay where they are: moved, one input would become five.
//!
//! Each moved instruction computes the same operation on the same operands,
//! once instead of once per repeated element, so every value is unchanged
//! bit for bit. The boxes stay fixed at build time.

use super::super::{BinCode, DimU};
use super::fuse;
use super::ir::*;
use super::narrow::{push_plan, push_slot, variation_masks};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

fn operands(ins: &Instr) -> SmallVec<[Operand; 3]> {
    match ins {
        Instr::Bin { a, b, .. } => [*a, *b].into_iter().collect(),
        Instr::Un { a, .. } | Instr::Neg { a, .. } => [*a].into_iter().collect(),
        Instr::Select { cond, a, b, .. } => [*cond, *a, *b].into_iter().collect(),
        _ => SmallVec::new(),
    }
}

fn set_operands(ins: &mut Instr, to: &[Operand]) {
    match ins {
        Instr::Bin { a, b, .. } => (*a, *b) = (to[0], to[1]),
        Instr::Un { a, .. } | Instr::Neg { a, .. } => *a = to[0],
        Instr::Select { cond, a, b, .. } => (*cond, *a, *b) = (to[0], to[1], to[2]),
        _ => unreachable!("only elementwise instructions move"),
    }
}

/// The box `shape` cut to extent 1 along every axis not in `mask`.
fn cut(shape: &[usize], mask: u32) -> DimU {
    let kept = |a: usize| mask & (1 << a) != 0;
    (0..shape.len())
        .map(|a| if kept(a) { shape[a] } else { 1 })
        .collect()
}

/// `plan` over its output box cut to `mask`, along whose other axes the
/// gathered value does not vary.
fn cut_plan(plan: &GatherPlan, mask: u32) -> GatherPlan {
    let mut p = plan.clone();
    for a in (0..p.shape.len()).filter(|&a| mask & (1 << a) == 0) {
        let at = p.segs[a].iter().find(|s| s.0 == 0).map_or(0, |s| s.2);
        p.segs[a] = SmallVec::from_elem((0, 1, at), 1);
    }
    p.shape = cut(&plan.shape, mask);
    p
}

/// The identity read of a whole box.
fn identity(shape: &[usize], origin: &[i64]) -> GatherPlan {
    GatherPlan {
        fixed_desc: SmallVec::new(),
        perm: (0..shape.len()).collect(),
        mapped: SmallVec::from_elem(true, shape.len()),
        segs: shape
            .iter()
            .map(|&n| SmallVec::from_elem((0, n, 0), 1))
            .collect(),
        shape: shape.iter().copied().collect(),
        origin: origin.iter().copied().collect(),
        src_shape: shape.iter().copied().collect(),
        src_origin: origin.iter().copied().collect(),
    }
}

/// The broadcast of a value over the box `from`, whose extents are 1 or
/// those of `to`, over the box `to`.
fn broadcast(from: &[usize], to: &[usize], origin: &[i64]) -> GatherPlan {
    let r = to.len();
    let bcast = |a: usize| from[a] != to[a];
    GatherPlan {
        fixed_desc: (0..r).rev().filter(|&a| bcast(a)).map(|a| (a, 0)).collect(),
        perm: (0..(0..r).filter(|&a| !bcast(a)).count()).collect(),
        mapped: (0..r).map(|a| !bcast(a)).collect(),
        segs: to
            .iter()
            .map(|&n| SmallVec::from_elem((0, n, 0), 1))
            .collect(),
        shape: to.iter().copied().collect(),
        origin: origin.iter().copied().collect(),
        src_shape: from.iter().copied().collect(),
        src_origin: origin.iter().copied().collect(),
    }
}

/// Per slot, whether the value reads a reduction of its own box through
/// values over that box (module docs).
fn reads_own_reduction(prog: &TapeProgram) -> Vec<bool> {
    let n = prog.tables.slots.len();
    let shape = |s: SlotId| &prog.tables.slots[s as usize].shape;
    let mut folded: Vec<Option<&DimU>> = vec![None; n];
    let mut own = vec![false; n];
    for pc in prog.section_range(Cadence::Continuous) {
        match &prog.instrs[pc] {
            Instr::Reduce { src_shape, out, .. } => folded[*out as usize] = Some(src_shape),
            Instr::Gather {
                src: SrcRef::Slot(s),
                out,
                ..
            } => own[*out as usize] = folded[*s as usize].is_some_and(|b| b == shape(*out)),
            ins => {
                let ops = operands(ins);
                if let Some(out) = ins.out().filter(|_| !ops.is_empty()) {
                    own[out as usize] = ops
                        .iter()
                        .any(|o| matches!(o, Operand::Slot(s) if own[*s as usize]));
                }
            }
        }
    }
    own
}

/// Per slot the axes mask of the values that move (module docs).
fn movable(prog: &TapeProgram, masks: &[u32], du: &DefUse, min_saved: usize) -> Vec<Option<u32>> {
    let mut moves: Vec<Option<u32>> = vec![None; prog.tables.slots.len()];
    let guarded = prog.guarded_positions();
    let chained = fuse::chained_tuple_instrs(prog);
    let own = reads_own_reduction(prog);
    let cont = prog.section_range(Cadence::Continuous);
    let elementwise = |i: &Instr| {
        matches!(
            i,
            Instr::Bin { .. } | Instr::Un { .. } | Instr::Neg { .. } | Instr::Select { .. }
        )
    };
    // Readers first.
    for pc in cont.clone().rev() {
        let ins = &prog.instrs[pc];
        if !elementwise(ins) || guarded[pc] || chained[pc] {
            continue;
        }
        let Some(out) = ins.out() else { continue };
        let d = &prog.tables.slots[out as usize];
        let (r, m) = (d.shape.len(), masks[out as usize]);
        if d.scalar
            || r == 0
            || r >= 32
            || m == u32::MAX
            || own[out as usize]
            || du.n_defs[out as usize] != 1
        {
            continue;
        }
        let (full, narrow) = (d.elems(), cut(&d.shape, m).iter().product::<usize>());
        let prec = fuse::prec_at(prog, pc);
        let readers = &du.readers[out as usize];
        if full < super::sink::MIN_BROADCAST_RATIO * narrow
            || full - narrow < min_saved
            || readers.is_empty()
            || prog.exports.iter().any(|(_, e)| *e == out)
            || operands(ins).iter().any(|o| matches!(o, Operand::State(_)))
            || !readers.iter().all(|&rd| {
                let rd = rd as usize;
                cont.contains(&rd)
                    && !guarded[rd]
                    && fuse::arith_reader_fuses(prog, &chained, rd, &d.shape, prec)
            })
        {
            continue;
        }
        moves[out as usize] = Some(m);
    }
    moves
}

/// Leave where they are the connected values whose move would give the
/// readers over the box more inputs (module docs).
fn drop_unprofitable(prog: &TapeProgram, moves: &mut [Option<u32>], du: &DefUse) {
    fn root(up: &mut [u32], mut s: u32) -> u32 {
        while up[s as usize] != s {
            up[s as usize] = up[up[s as usize] as usize];
            s = up[s as usize];
        }
        s
    }
    let mut up: Vec<u32> = (0..moves.len() as u32).collect();
    let moved_defs: Vec<(usize, SlotId)> = prog
        .section_range(Cadence::Continuous)
        .filter_map(|pc| Some((pc, prog.instrs[pc].out()?)))
        .filter(|&(_, s)| moves[s as usize].is_some())
        .collect();
    let slots = |pc: usize| {
        operands(&prog.instrs[pc])
            .into_iter()
            .filter_map(|o| match o {
                Operand::Slot(s) => Some(s),
                _ => None,
            })
            .collect::<SmallVec<[SlotId; 3]>>()
    };
    for &(pc, out) in &moved_defs {
        for s in slots(pc) {
            if moves[s as usize].is_some() {
                let (a, b) = (root(&mut up, s), root(&mut up, out));
                up[a as usize] = b;
            }
        }
    }
    let is_moved = |pc: u32| {
        prog.instrs[pc as usize]
            .out()
            .is_some_and(|s| moves[s as usize].is_some())
    };
    // Per component: inputs no longer read over the box and moved costly
    // operations, less moved values read over the box.
    let mut gain: FxHashMap<u32, i64> = FxHashMap::default();
    let mut counted: FxHashSet<SlotId> = FxHashSet::default();
    for &(pc, out) in &moved_defs {
        let c = root(&mut up, out);
        let g = gain.entry(c).or_default();
        *g += i64::from(matches!(
            prog.instrs[pc],
            Instr::Un { .. }
                | Instr::Bin {
                    op: BinCode::Div | BinCode::Pow | BinCode::Atan2,
                    ..
                }
        ));
        *g -= i64::from(!du.readers[out as usize].iter().all(|&rd| is_moved(rd)));
        for s in slots(pc) {
            if moves[s as usize].is_none()
                && !prog.tables.slots[s as usize].scalar
                && counted.insert(s)
                && du.readers[s as usize].iter().all(|&rd| is_moved(rd))
            {
                *g += 1;
            }
        }
    }
    let stay: Vec<SlotId> = moved_defs
        .iter()
        .map(|&(_, s)| s)
        .filter(|&s| gain[&root(&mut up, s)] < 0)
        .collect();
    for s in stay {
        moves[s as usize] = None;
    }
}

/// Move every value the module docs name. Runs on the unfused program after
/// [`super::narrow`]. Returns how many instructions it moved.
pub(super) fn compute_over_read_axes(
    prog: &mut TapeProgram,
    min_saved: usize,
    fuse: bool,
) -> usize {
    let masks = variation_masks(prog, prog.instrs.len());
    let du = DefUse::of(prog);
    let mut moves = movable(prog, &masks, &du, min_saved);
    drop_unprofitable(prog, &mut moves, &du);
    let moved = moves.iter().flatten().count();
    if moved == 0 {
        return 0;
    }
    let guarded = prog.guarded_positions();
    let cont = prog.section_range(Cadence::Continuous);
    // Each moved value's slot over its cut box.
    let mut to: FxHashMap<SlotId, SlotId> = FxHashMap::default();
    for s in 0..moves.len() {
        if let Some(m) = moves[s] {
            let d = prog.tables.slots[s].clone();
            let n = push_slot(prog, &cut(&d.shape, m), &d.origin, d.cadence);
            to.insert(s as SlotId, n);
        }
    }
    let mut edits: Vec<(std::ops::Range<usize>, Vec<(Instr, usize)>)> = Vec::new();
    // Full-box readers are unguarded and agree on shape and precision
    // (movable). Fusion needs a separate gather to fold into each reader.
    let mut broadcasts = FxHashMap::default();
    for pc in cont.clone() {
        let ins = prog.instrs[pc].clone();
        let Some(out) = ins.out() else { continue };
        let ops = operands(&ins);
        let mask = moves.get(out as usize).copied().flatten();
        let reads_moved = ops
            .iter()
            .any(|o| matches!(o, Operand::Slot(s) if to.contains_key(s)));
        if mask.is_none() && !reads_moved {
            continue;
        }
        let d = prog.tables.slots[out as usize].clone();
        let want = mask.map_or_else(|| d.shape.clone(), |m| cut(&d.shape, m));
        let mut body: Vec<(Instr, usize)> = Vec::new();
        let mut done: SmallVec<[(Operand, Operand); 3]> = SmallVec::new();
        let new: SmallVec<[Operand; 3]> = ops
            .iter()
            .map(|&o| {
                if let Some(&(_, n)) = done.iter().find(|(k, _)| *k == o) {
                    return n;
                }
                let (src, plan, tag) = match o {
                    Operand::Slot(s) if to.contains_key(&s) => {
                        if !fuse && mask.is_none() {
                            if let Some(&g) = broadcasts.get(&s) {
                                return Operand::Slot(g);
                            }
                        }
                        let n = to[&s];
                        let from = prog.tables.slots[n as usize].shape.clone();
                        if from == want {
                            return Operand::Slot(n);
                        }
                        (SrcRef::Slot(n), broadcast(&from, &want, &d.origin), pc)
                    }
                    Operand::Slot(s) if mask.is_some() && !prog.tables.slots[s as usize].scalar => {
                        let m = mask.expect("checked");
                        // A gather of the call is cut itself; any other
                        // value is read where it is.
                        match du.single_def(s).map(|p| (p, prog.instrs[p].clone())) {
                            Some((p, Instr::Gather { src, plan, .. }))
                                if cont.contains(&p)
                                    && !guarded[p]
                                    && !matches!(src, SrcRef::Slot(x) if du.n_defs[x as usize] != 1) =>
                            {
                                (src, cut_plan(&prog.tables.plans[plan as usize], m), p)
                            }
                            _ => (
                                SrcRef::Slot(s),
                                cut_plan(&identity(&d.shape, &d.origin), m),
                                pc,
                            ),
                        }
                    }
                    Operand::Const(c) if mask.is_some() => (
                        SrcRef::Const(c),
                        cut_plan(&identity(&d.shape, &d.origin), mask.expect("checked")),
                        pc,
                    ),
                    _ => return o,
                };
                let g = push_slot(prog, &want, &d.origin, d.cadence);
                let plan = push_plan(prog, plan);
                body.push((Instr::Gather { src, plan, out: g }, tag));
                if !fuse && mask.is_none() {
                    if let Operand::Slot(s) = o {
                        broadcasts.insert(s, g);
                    }
                }
                done.push((o, Operand::Slot(g)));
                Operand::Slot(g)
            })
            .collect();
        let mut ins = ins;
        set_operands(&mut ins, &new);
        if mask.is_some() {
            let n = to[&out];
            match &mut ins {
                Instr::Bin { out, .. }
                | Instr::Un { out, .. }
                | Instr::Neg { out, .. }
                | Instr::Select { out, .. } => *out = n,
                _ => unreachable!("only elementwise instructions move"),
            }
        }
        body.push((ins, pc));
        edits.push((pc..pc + 1, body));
    }
    prog.splice(edits);
    drop_unread_gathers(prog, &moves, &du);
    moved
}

/// Delete the call's gathers that only moved instructions read.
fn drop_unread_gathers(prog: &mut TapeProgram, moves: &[Option<u32>], before: &DefUse) {
    let after = DefUse::of(prog);
    let guarded = prog.guarded_positions();
    let dead: Vec<_> = prog
        .section_range(Cadence::Continuous)
        .filter(|&pc| match prog.instrs[pc] {
            Instr::Gather { out, .. } => {
                let s = out as usize;
                s < moves.len()
                    && !guarded[pc]
                    && !before.readers[s].is_empty()
                    && after.readers[s].is_empty()
                    && !prog.exports.iter().any(|(_, e)| *e == out)
            }
            _ => false,
        })
        .map(|pc| (pc..pc + 1, Vec::new()))
        .collect();
    prog.splice(dead);
}
