//! A build-time value that varies along only some axes of its box is kept
//! at its natural size and read with stride 0 along the rest.
//!
//! A column program lifted over a horizontal grid computes its build-time
//! bookkeeping (a g-point's band, a layer's reference pressure, a ramp of
//! coordinates) once per solve, in the CONST section, over the whole
//! `[x, y, ...]` box its readers iterate: the lowering broadcasts the small
//! source into the box first and does the arithmetic there. Each such value
//! the CONTINUOUS section reads then owns a dedicated slab storage of the
//! full box, although it holds `product(varying extents)` distinct numbers.
//! In RRTM over 125x85 columns those boxes were 26 of the 28 GB of the
//! CONST section (EarthSciAST #900).
//!
//! This pass finds them by an exact dependence analysis (which axes each
//! CONST or SEGMENT slot can vary along, from what defines it) and gives each
//! one the CONTINUOUS section reads a NARROW copy: the same rank, extent 1
//! along every axis it does not vary along, taken from the full value once
//! per solve right after it is computed. Its readers then read the narrow
//! copy instead:
//!
//! - an elementwise reader (`Bin`, `Un`, `Neg`, `Select`) reads a broadcast
//!   `Gather` of it, placed in the CONST section, which
//!   [`super::sink::sink_const_broadcasts`] moves next to the reader where
//!   fusion folds it as a stride-0 input (no box is written at all) — when
//!   fusion would fold it ([`super::fuse::sunk_gather_fuses`]: not a tuple
//!   instruction of a segmented-reduction chain, the same precision);
//! - the subscript of an `IndexGather` or a `DataGather` reads the narrow copy
//!   itself, with stride 0 along its extent-1 axes ([`super::exec`]'s
//!   operand resolution broadcasts a same-rank operand whose extents are 1
//!   or the box's) — unless fusion folds that `IndexGather` into its box's
//!   group as an aligned input, which a stride-0 subscript is not;
//! - any other reader (a `DyWrite`, an export, a reduction, a guarded
//!   instruction, an elementwise reader or subscript just excluded) keeps
//!   reading the full value, as before.
//!
//! A second rule covers the subscripts a CALL computes
//! ([`narrow_call_subscripts`]): a lane program reads a table at its lane's
//! own level, `t[level[lane], a, e]`, and the lowering broadcasts the one
//! subscript per lane over the whole `[lane, a, e]` box. The rule, for any
//! executor: *a data subscript that does not vary along the innermost axes of
//! its box is resolved once per run of those axes, and the run is copied.*
//!
//! When every reader reads a narrow copy, the full value is read only inside
//! its own section, so the slab coloring recycles its storage like any other
//! temporary. The values every
//! instruction computes are unchanged: a narrow copy holds exactly the
//! elements the full value repeats, and every read returns the element it
//! returned before.

use super::super::DimU;
use super::fuse;
use super::ir::*;
use smallvec::SmallVec;

/// Per-axis variation masks are `u32` bit sets; deeper boxes are left alone.
const MAX_RANK: usize = 16;

fn all_bits(rank: usize) -> u32 {
    (1u32 << rank) - 1
}

/// Per slot, the set of its own axes along which its value can vary (bit
/// `a` set: may vary along axis `a`), over instructions in program order.
/// Exact for the instructions it knows, the full set otherwise; a slot
/// defined more than once, or inside a conditional region or a recurrence
/// body, varies along every axis.
pub(super) fn variation_masks(prog: &TapeProgram, upto: usize) -> Vec<u32> {
    let ns = prog.tables.slots.len();
    let full = |s: SlotId| {
        let r = prog.tables.slots[s as usize].shape.len();
        if r > MAX_RANK { u32::MAX } else { all_bits(r) }
    };
    let mut mask: Vec<u32> = (0..ns as SlotId).map(full).collect();
    let du = DefUse::of(prog);
    let guarded = prog.guarded_positions();
    let tables = prog.slot_tables();
    // Shared payloads are scanned once.
    let cmask: std::cell::RefCell<Vec<Option<u32>>> =
        std::cell::RefCell::new(vec![None; prog.tables.const_data.len()]);
    let payload_mask = |d: u32| -> u32 {
        *cmask.borrow_mut()[d as usize]
            .get_or_insert_with(|| const_mask(&prog.tables.const_data[d as usize]))
    };
    let opm = |o: &Operand, mask: &[u32], out: SlotId| -> u32 {
        match o {
            Operand::Slot(s) => {
                let d = &prog.tables.slots[*s as usize];
                if d.scalar {
                    0
                } else if d.shape == prog.tables.slots[out as usize].shape {
                    mask[*s as usize]
                } else {
                    full(out)
                }
            }
            Operand::State(_) => full(out),
            Operand::Const(d) => {
                if prog.tables.const_data[*d as usize].shape
                    == prog.tables.slots[out as usize].shape
                {
                    payload_mask(*d)
                } else {
                    full(out)
                }
            }
            Operand::Lit(_) | Operand::Param(_) | Operand::Time => 0,
        }
    };
    for (pc, ins) in prog.instrs.iter().enumerate().take(upto) {
        let mut defs: SmallVec<[SlotId; 2]> = SmallVec::new();
        ins.for_each_def(&tables, |s| defs.push(s));
        let m: Option<u32> = if guarded[pc] {
            None
        } else {
            match ins {
                Instr::Bin { a, b, out, .. } => Some(opm(a, &mask, *out) | opm(b, &mask, *out)),
                Instr::Un { a, out, .. } | Instr::Neg { a, out } | Instr::Copy { a, out } => {
                    Some(opm(a, &mask, *out))
                }
                Instr::Fill { v, out } => Some(opm(v, &mask, *out)),
                Instr::Select { cond, a, b, out } => {
                    Some(opm(cond, &mask, *out) | opm(a, &mask, *out) | opm(b, &mask, *out))
                }
                Instr::Ramp { axis, .. } => Some(1u32 << *axis),
                Instr::ConstArray { data, .. } => Some(payload_mask(*data)),
                Instr::Gather { src, plan, .. } => {
                    let srcm = match src {
                        SrcRef::Slot(s) => mask[*s as usize],
                        SrcRef::State(_) => u32::MAX,
                        SrcRef::Const(d) => payload_mask(*d),
                    };
                    Some(gather_mask(&prog.tables.plans[*plan as usize], srcm))
                }
                _ => None,
            }
        };
        for s in defs {
            if prog.tables.slots[s as usize].scalar {
                continue;
            }
            mask[s as usize] = match m {
                Some(x) if du.n_defs[s as usize] == 1 => x & full(s),
                _ => full(s),
            };
        }
    }
    mask
}

/// The axes along which an inline array's elements differ (bitwise).
pub(super) fn const_mask(cd: &ConstArrayData) -> u32 {
    let sh = &cd.shape;
    let r = sh.len();
    if r > MAX_RANK {
        return u32::MAX;
    }
    let v = &cd.values;
    if v.len() != sh.iter().product::<usize>() {
        return all_bits(r);
    }
    // No elements: nothing differs along any axis (and a zero extent past
    // an axis would make its runs empty).
    if v.is_empty() {
        return 0;
    }
    let mut m = 0u32;
    for a in 0..r {
        let n = sh[a];
        if n <= 1 {
            continue;
        }
        // Row-major: `outer` blocks of `n` runs of `inner` contiguous
        // elements; the axis is invariant iff every run equals the one
        // before it, bitwise.
        let inner: usize = sh[a + 1..].iter().product();
        let block = n * inner;
        let same = |x: &[f64], y: &[f64]| x.iter().zip(y).all(|(p, q)| p.to_bits() == q.to_bits());
        let varies = v.chunks_exact(block).any(|b| {
            (1..n).any(|j| {
                !same(
                    &b[j * inner..(j + 1) * inner],
                    &b[(j - 1) * inner..j * inner],
                )
            })
        });
        if varies {
            m |= 1 << a;
        }
    }
    m
}

/// The output axes a gather's value can vary along, given its source's
/// mask: a mapped axis varies where its source axis does, any axis the
/// segments do not cover whole (a ghost zero) varies, and a broadcast axis
/// fully covered does not.
fn gather_mask(p: &GatherPlan, srcm: u32) -> u32 {
    let r = p.shape.len();
    if r > MAX_RANK || p.src_shape.len() > MAX_RANK {
        return u32::MAX;
    }
    let rem: SmallVec<[usize; 4]> = (0..p.src_shape.len())
        .filter(|a| !p.fixed_desc.iter().any(|(f, _)| f == a))
        .collect();
    let mut m = 0u32;
    let mut mi = 0usize;
    for a in 0..r {
        let covered: usize = p.segs.get(a).map_or(0, |v| v.iter().map(|s| s.1).sum());
        let partial = covered != p.shape[a];
        let varies = if p.mapped[a] {
            let sa = p.perm.get(mi).and_then(|&k| rem.get(k).copied());
            mi += 1;
            sa.is_none_or(|sa| srcm & (1 << sa) != 0)
        } else {
            false
        };
        if varies || partial {
            m |= 1 << a;
        }
    }
    m
}

/// A subscript the call itself broadcasts ([`super::narrow`]'s second rule):
/// where an [`Instr::IndexGather`] of the CONTINUOUS section reads its
/// subscript from a broadcast [`Instr::Gather`] that does not vary along the
/// box's innermost axis, or varies along that axis alone, it reads the gather's
/// narrow form instead, extent 1 along every axis the subscript does not vary
/// along. The executor then resolves the subscript once per run and copies the
/// run, or once per position of the innermost axis and reads every row at those
/// positions ([`super::exec`]'s `index_gather`). A broadcast nothing else reads
/// is not written at all.
///
/// Returns how many broadcasts it narrowed.
pub(super) fn narrow_call_subscripts(prog: &mut TapeProgram) -> usize {
    let cont = prog.section_range(Cadence::Continuous);
    let is_index_gather = |i: &Instr| matches!(i, Instr::IndexGather { .. });
    if !prog.instrs[cont.clone()].iter().any(is_index_gather) {
        return 0;
    }
    let du = DefUse::of(prog);
    let guarded = prog.guarded_positions();
    let mut edits: Vec<(usize, Instr, bool)> = Vec::new();
    let mut rewrites: Vec<(usize, SlotId, SlotId)> = Vec::new();
    for def in cont {
        let Instr::Gather { src, plan, out } = prog.instrs[def] else {
            continue;
        };
        let s = out as usize;
        let d = &prog.tables.slots[s];
        let r = d.shape.len();
        if d.scalar || r == 0 || r > MAX_RANK || du.n_defs[s] != 1 || guarded[def] {
            continue;
        }
        let subs: SmallVec<[usize; 4]> = du.readers[s]
            .iter()
            .map(|&rd| rd as usize)
            .filter(|&rd| {
                matches!(&prog.instrs[rd], Instr::IndexGather { src, idx, spec, .. }
                    if *src != SrcRef::Slot(out)
                        && *idx == Operand::Slot(out)
                        && prog.tables.index_gathers[*spec as usize].shape == d.shape)
            })
            .collect();
        if subs.is_empty() {
            continue;
        }
        let m = gather_mask(&prog.tables.plans[plan as usize], u32::MAX);
        let narrow: DimU = (0..r)
            .map(|a| if m & (1 << a) != 0 { d.shape[a] } else { 1 })
            .collect();
        let along = |a: usize| m & (1 << a) != 0 && d.shape[a] > 1;
        if along(r - 1) && (0..r - 1).any(along)
            || d.elems() < super::sink::MIN_BROADCAST_RATIO * narrow.iter().product::<usize>()
        {
            continue;
        }
        let only_subscripts =
            subs.len() == du.readers[s].len() && !prog.exports.iter().any(|(_, e)| *e == out);
        let (origin, cadence) = (d.origin.clone(), d.cadence);
        let mut short = prog.tables.plans[plan as usize].clone();
        for a in (0..r).filter(|&a| m & (1 << a) == 0) {
            short.segs[a] = SmallVec::from_elem((0, 1, 0), 1);
        }
        short.shape = narrow.clone();
        let n_slot = push_slot(prog, &narrow, &origin, cadence);
        let gather = Instr::Gather {
            src,
            plan: push_plan(prog, short),
            out: n_slot,
        };
        edits.push((def, gather, only_subscripts));
        rewrites.extend(subs.iter().map(|&rd| (rd, out, n_slot)));
    }
    for (rd, from, to) in rewrites {
        if let Instr::IndexGather { idx, .. } = &mut prog.instrs[rd] {
            debug_assert_eq!(*idx, Operand::Slot(from));
            *idx = Operand::Slot(to);
        }
    }
    let narrowed = edits.len();
    let edits: Vec<_> = edits
        .into_iter()
        .map(|(def, gather, only_subscripts)| {
            let mut body = Vec::with_capacity(2);
            if !only_subscripts {
                body.push((prog.instrs[def].clone(), def));
            }
            body.push((gather, def));
            (def..def + 1, body)
        })
        .collect();
    if !edits.is_empty() {
        prog.splice(edits);
    }
    narrowed
}

/// The narrow-copy rewrite (module docs). Runs on the unfused program,
/// before [`super::prune::split_output_only`] and the sinking of broadcasts.
///
/// Returns how many values it gave a narrow copy.
pub(super) fn narrow_const_broadcasts(prog: &mut TapeProgram) -> usize {
    let cont = prog.section_range(Cadence::Continuous);
    if cont.is_empty() || cont.start == 0 {
        return 0;
    }
    let masks = variation_masks(prog, cont.start);
    let du = DefUse::of(prog);
    let guarded = prog.guarded_positions();
    let chained = fuse::chained_tuple_instrs(prog);
    // Per defining position: the instructions to insert right after it.
    let mut after: Vec<(usize, Vec<Instr>)> = Vec::new();
    // Reader rewrites: (reader, full slot, replacement, as a subscript).
    let mut rewrites: Vec<(usize, SlotId, SlotId, bool)> = Vec::new();
    for s in 0..prog.tables.slots.len() {
        let d = &prog.tables.slots[s];
        let r = d.shape.len();
        if d.scalar || r == 0 || r > MAX_RANK || du.n_defs[s] != 1 {
            continue;
        }
        let def = du.first_def[s];
        let def_prec = fuse::prec_at(prog, def);
        if def >= cont.start || guarded[def] {
            continue;
        }
        let m = masks[s];
        if m == all_bits(r) {
            continue;
        }
        let narrow: DimU = d
            .shape
            .iter()
            .enumerate()
            .map(|(a, &n)| if m & (1 << a) != 0 { n } else { 1 })
            .collect();
        let n_full = d.elems();
        let n_narrow: usize = narrow.iter().product();
        // The narrow copy must be as much smaller than the full box as a
        // broadcast `super::sink` moves must be larger than its source.
        if n_full < super::sink::MIN_BROADCAST_RATIO * n_narrow.max(1) {
            continue;
        }
        let sid = s as SlotId;
        // The broadcast of the narrow copy over the box an arithmetic
        // reader reads.
        let bcast = {
            let mut fixed_desc: SmallVec<[(usize, usize); 4]> = (0..r)
                .filter(|&a| m & (1 << a) == 0)
                .map(|a| (a, 0usize))
                .collect();
            fixed_desc.sort_by_key(|x| std::cmp::Reverse(x.0));
            let n_mapped = (0..r).filter(|&a| m & (1 << a) != 0).count();
            GatherPlan {
                fixed_desc,
                perm: (0..n_mapped).collect(),
                mapped: (0..r).map(|a| m & (1 << a) != 0).collect(),
                segs: d
                    .shape
                    .iter()
                    .map(|&n| SmallVec::from_elem((0, n, 0), 1))
                    .collect(),
                shape: d.shape.clone(),
                origin: d.origin.clone(),
                src_shape: narrow.clone(),
                src_origin: d.origin.clone(),
            }
        };
        let bcast_folds = fuse::gather_plan_folds(&bcast, &d.shape);
        // Classify the readers past the defining section.
        let mut arith: SmallVec<[usize; 4]> = SmallVec::new();
        let mut subs: SmallVec<[usize; 4]> = SmallVec::new();
        for &rd in &du.readers[s] {
            let rd = rd as usize;
            if rd < cont.start || guarded[rd] {
                continue;
            }
            let ins = &prog.instrs[rd];
            match ins {
                // Only a reader whose broadcast fusion folds as an input
                // (the rule `super::sink` asks of its readers too): any other
                // would materialize the broadcast's full box for itself
                // alone, in place of the shared full value.
                _ if bcast_folds
                    && fuse::arith_reader_fuses(prog, &chained, rd, &d.shape, def_prec) =>
                {
                    arith.push(rd)
                }
                // Not a subscript fusion folds into its box's group as an
                // aligned input (`fuse::folded_index_of`): read with stride
                // 0, the gather would run on its own and write its box on
                // every call.
                Instr::IndexGather { src, idx, spec, .. }
                    if *src != SrcRef::Slot(sid)
                        && *idx == Operand::Slot(sid)
                        && prog.tables.index_gathers[*spec as usize].shape == d.shape
                        && fuse::folded_index_of(&prog.tables.index_gathers[*spec as usize])
                            .is_none() =>
                {
                    subs.push(rd)
                }
                Instr::DataGather { src, spec, .. }
                    if *src != SrcRef::Slot(sid)
                        && prog.tables.data_gathers[*spec as usize].shape == d.shape =>
                {
                    subs.push(rd)
                }
                _ => {}
            }
        }
        arith.dedup();
        subs.dedup();
        if arith.is_empty() && subs.is_empty() {
            continue;
        }
        // A broadcast gather read only by arithmetic of the call is already
        // folded where its readers run (`super::sink`), without a box at all.
        if subs.is_empty()
            && matches!(prog.instrs[def], Instr::Gather { .. })
            && du.readers[s].iter().all(|r| arith.contains(&(*r as usize)))
            && !prog.exports.iter().any(|(_, e)| *e == sid)
        {
            continue;
        }
        let cadence = d.cadence;
        let origin = d.origin.clone();
        let shape = d.shape.clone();
        let mut new_instrs = Vec::new();
        // The narrow copy: element 0 along every axis it does not vary along.
        let n_slot = push_slot(prog, &narrow, &origin, cadence);
        let slice = GatherPlan {
            fixed_desc: SmallVec::new(),
            perm: (0..r).collect(),
            mapped: SmallVec::from_elem(true, r),
            segs: narrow
                .iter()
                .map(|&n| SmallVec::from_elem((0, n, 0), 1))
                .collect(),
            shape: narrow.clone(),
            origin: origin.clone(),
            src_shape: shape.clone(),
            src_origin: origin.clone(),
        };
        new_instrs.push(Instr::Gather {
            src: SrcRef::Slot(sid),
            plan: push_plan(prog, slice),
            out: n_slot,
        });
        for &rd in &subs {
            rewrites.push((rd, sid, n_slot, true));
        }
        if !arith.is_empty() {
            // One broadcast per reader: `super::sink` places each just before
            // its reader, whose fused group folds it. A broadcast shared by
            // readers in different groups would be written whole at the
            // first and kept live to the last.
            let plan = push_plan(prog, bcast);
            for &rd in &arith {
                let g_slot = push_slot(prog, &shape, &origin, cadence);
                new_instrs.push(Instr::Gather {
                    src: SrcRef::Slot(n_slot),
                    plan,
                    out: g_slot,
                });
                rewrites.push((rd, sid, g_slot, false));
            }
        }
        after.push((def, new_instrs));
    }
    if after.is_empty() {
        return 0;
    }
    let narrowed = after.len();
    // Rewrite the readers first: positions are still the old ones.
    for (rd, from, to, as_sub) in rewrites {
        let replace = |o: &mut Operand| {
            if *o == Operand::Slot(from) {
                *o = Operand::Slot(to);
            }
        };
        match &mut prog.instrs[rd] {
            Instr::Bin { a, b, .. } => {
                replace(a);
                replace(b);
            }
            Instr::Un { a, .. } | Instr::Neg { a, .. } => replace(a),
            Instr::Select { cond, a, b, .. } => {
                replace(cond);
                replace(a);
                replace(b);
            }
            Instr::IndexGather { idx, .. } => {
                debug_assert!(as_sub);
                replace(idx);
            }
            Instr::DataGather { spec, .. } => {
                debug_assert!(as_sub);
                // The spec may be shared: rewrite a copy of it.
                let mut sp = prog.tables.data_gathers[*spec as usize].clone();
                sp.subs.iter_mut().for_each(replace);
                *spec = prog.tables.data_gathers.len() as u32;
                prog.tables.data_gathers.push(sp);
            }
            _ => unreachable!("only classified readers are rewritten"),
        }
    }
    after.sort_by_key(|(d, _)| *d);
    let mut merged: Vec<(usize, Vec<Instr>)> = Vec::new();
    for (d, extra) in after {
        match merged.last_mut() {
            Some((ld, v)) if *ld == d => v.extend(extra),
            _ => merged.push((d, extra)),
        }
    }
    let edits = merged.into_iter().map(|(d, extra)| {
        let mut body = Vec::with_capacity(extra.len() + 1);
        body.push((prog.instrs[d].clone(), d));
        body.extend(extra.into_iter().map(|i| (i, d)));
        (d..d + 1, body)
    });
    let edits: Vec<_> = edits.collect();
    prog.splice(edits);
    narrowed
}

pub(super) fn push_slot(
    prog: &mut TapeProgram,
    shape: &[usize],
    origin: &[i64],
    cadence: Cadence,
) -> SlotId {
    let id = prog.tables.slots.len() as SlotId;
    prog.tables.slots.push(SlotDesc {
        shape: shape.iter().copied().collect(),
        origin: origin.iter().copied().collect(),
        scalar: false,
        cadence,
        storage: u32::MAX,
    });
    id
}

pub(super) fn push_plan(prog: &mut TapeProgram, plan: GatherPlan) -> u32 {
    let ix = prog.tables.plans.len() as u32;
    prog.tables.plans.push(plan);
    ix
}
