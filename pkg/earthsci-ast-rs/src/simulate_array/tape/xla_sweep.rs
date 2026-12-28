//! Recurrence sweeps ([`Instr::Sweep`]) lowered as XLA `While` loops.
//!
//! The tape runs a sweep's body once per cell of its frame, the recurrence
//! axis outermost and ascending and the other axes inside it in `output_idx`
//! order, publishing each cell before the next one runs (`interp::run_range`
//! is the reference). The emitter keeps that order where it matters and
//! batches cells where it cannot matter:
//!
//! * **Lanes.** Cells that differ only along a *lane axis* run side by side:
//!   every scalar the body defines becomes an array over the lane box, and
//!   each body instruction is emitted once over it. An axis is a lane axis
//!   unless some causal self-read could name a cell of the same recurrence
//!   step at a different position along it (a recurrence group's member
//!   axis, whose members read peers at the same cell, esm-spec §4.3.1.2).
//!   That is decided from the read's subscripts at build time: a subscript
//!   of the recurrence axis of the form `k - c` (`c >= 1`) always names an
//!   earlier step, and a subscript of another axis that is that axis's own
//!   coordinate keeps the read on its lane. Anything else makes the axis
//!   serial.
//! * **Serial axes.** The recurrence axis and every serial axis are walked in
//!   sweep order. The recurrence axis (and, when they are many, the other
//!   serial axes) is the `While` loop's counter; a few other serial
//!   positions (at most [`UNROLL_MAX`]) are unrolled inside one iteration,
//!   each with its coordinate a literal, so that a branch on it keeps only
//!   its taken arm. A recurrence group's member axis is always unrolled:
//!   each position emits its member's body alone, so the program holds every
//!   body once per position of the other unrolled axes.
//! * **Branches** run both arms over the lanes, each arm's faults masked by
//!   the lanes that take it, and the values they define are selected lane by
//!   lane, as the stand-alone branch lowering does. A branch whose condition
//!   is known when the body is emitted (a literal, an unrolled coordinate)
//!   emits only its taken arm.
//!
//! **Equality with the tape.** A cell's value depends only on its inputs, so
//! the order in which independent cells run does not change it; what has to
//! hold is that every read sees what the scalar sweep's read sees. A causal
//! self-read is checked per lane exactly as the tape checks it (outside the
//! frame, or at or after the lane's own cell in sweep order, is the
//! fail-closed `E_TREEWALK_RECUR_UNAVAILABLE`), and in addition the walk
//! checks that the cell it names has already been computed by this walk.
//! The build-time lane choice makes that hold for every read it can analyse;
//! a read it cannot is made serial. Should a read ever name a valid cell the
//! walk has not computed, the evaluation fails with a runtime error rather
//! than return a number (CONFORMANCE_SPEC §5.19.3b): the guard is the
//! contract, the analysis only its cost.
//!
//! **Faults.** The loop carries the first fault in sweep order and the first
//! hit at ordered sites that can replace a previously latched fault.
//! Each hit records the cell ordinal, the site and the read's subscripts.
//! Every site's predicate is masked by the lanes that reach it. After the
//! call the host rebuilds the tape's own message from them ([`SweepCheck`])
//! and latches it as the tape latches it.

use super::*;
use crate::simulate_array::DimU;
use crate::simulate_array::eval::{binary_kernel_of, unary_kernel_of};
use smallvec::SmallVec;
use std::io::{self, Write};

/// Serial positions unrolled inside one loop iteration, at most.
const UNROLL_MAX: usize = 128;

/// Body instructions times unrolled positions, at most.
const UNROLL_BUDGET: usize = 1 << 18;

#[cfg(test)]
thread_local! {
    static NO_UNROLL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Walk every serial axis in the loop counter rather than unrolling any, on
/// this thread, returning the previous setting. Tests only.
#[cfg(test)]
pub(crate) fn force_no_unroll(on: bool) -> bool {
    NO_UNROLL.with(|c| c.replace(on))
}

/// `EARTHSCI_XLA_SWEEP_TRACE` set (and not `0`): print each sweep's plan
/// to stderr as it is emitted.
fn trace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("EARTHSCI_XLA_SWEEP_TRACE")
            .is_ok_and(|v| !v.trim().is_empty() && v.trim() != "0")
    })
}

#[cfg(test)]
fn unroll_allowed() -> bool {
    !NO_UNROLL.with(|c| c.get())
}

#[cfg(not(test))]
fn unroll_allowed() -> bool {
    true
}

/// A subscript as an affine map of the frame coordinates, when it is one.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Sub {
    /// Frame axis `d`'s 1-based coordinate plus an offset.
    Aff(usize, f64),
    Const(f64),
    Unknown,
}

/// How one sweep's frame is walked.
#[derive(Clone, Debug)]
struct Plan {
    /// The frame axes in sweep order: the recurrence axis, then the others in
    /// `output_idx` order.
    order: Vec<usize>,
    /// Lane axes, in frame order.
    lanes: Vec<usize>,
    /// The loop counter's axes, in sweep order (the recurrence axis first).
    loops: Vec<usize>,
    /// Serial axes unrolled inside one iteration, in sweep order.
    unrolled: Vec<usize>,
}

impl Plan {
    /// The serial axes in walk order.
    fn serial(&self) -> Vec<usize> {
        self.loops.iter().chain(&self.unrolled).copied().collect()
    }
}

/// A place in a sweep's body that may raise a fail-closed fault.
#[derive(Clone, Debug)]
pub(super) enum SiteKind {
    /// An [`Instr::ScalarRead`] (a causal self-read or a const-array read).
    Read {
        spec: ScalarReadSpec,
        src_shape: DimU,
    },
    /// A faulting scalar [`Instr::DataGather`].
    Gather(Box<DataGatherSpec>),
    /// An [`Instr::Fault`].
    Fault {
        rule: u32,
        key: FaultOrderKey,
        msg: String,
    },
    /// A scalar fault scan candidate with computed or fixed subscripts.
    Scan {
        rule: u32,
        key: FaultOrderKey,
        name: String,
        dims: Vec<OobDim>,
    },
}

/// A local instruction's place in the sweep-wide fault channel. Each call
/// site has its own map even when several calls share a function program.
#[derive(Clone)]
enum LaneSite {
    Fault(usize),
    Scan(usize),
    Call(Rc<SiteMap>),
}

type SiteMap = HashMap<usize, LaneSite>;

/// What a sweep's body holds, found before anything is emitted.
struct Survey {
    /// Per slot: defined by a body instruction.
    body: Rc<[bool]>,
    /// Slots the body reads from outside it, in first-read order.
    free: Vec<SlotId>,
    /// State variables the body reads, in first-read order.
    states: Vec<usize>,
    /// Loads served by the packed forcing input, captured before the loop.
    forcings: Vec<(u32, SlotId)>,
    /// The fault sites, in body order, and each one's position.
    sites: Vec<SiteKind>,
    site_at: Rc<SiteMap>,
    /// The most subscripts a site records.
    n_subs: usize,
}

/// One fault site reached by the lanes `pred` holds for.
struct Hit {
    site: usize,
    pred: XlaOp,
    /// The read's subscripts (unrounded), over the lanes or rank 0.
    subs: Vec<XlaOp>,
}

/// Index the first hit of each site in one pass when ordered sites need it.
fn index_first_hits<'a>(
    ordered_sites: &HashMap<usize, usize>,
    hits: &'a [Hit],
) -> Option<HashMap<usize, &'a Hit>> {
    if ordered_sites.is_empty() {
        return None;
    }
    let mut hit_of = HashMap::with_capacity(hits.len());
    for hit in hits {
        if let Some(&index) = ordered_sites.get(&hit.site) {
            hit_of.entry(index).or_insert(hit);
        }
    }
    Some(hit_of)
}

#[cfg(test)]
#[test]
fn skips_hit_index_with_only_unordered_hits() {
    let builder = XlaBuilder::new("unordered_hit");
    let hits = [Hit {
        site: 0,
        pred: builder
            .c0(1i32)
            .unwrap()
            .convert(PrimitiveType::Pred)
            .unwrap(),
        subs: Vec::new(),
    }];

    assert!(index_first_hits(&HashMap::new(), &hits).is_none());
}

#[cfg(test)]
#[test]
fn indexes_only_the_members_ordered_hits() {
    let builder = XlaBuilder::new("member_hits");
    let hit = |site| Hit {
        site,
        pred: builder
            .c0(1i32)
            .unwrap()
            .convert(PrimitiveType::Pred)
            .unwrap(),
        subs: Vec::new(),
    };
    let hits = [hit(3), hit(5), hit(5)];
    let ordered = HashMap::from([(2, 0), (5, 1)]);
    let indexed = index_first_hits(&ordered, &hits).unwrap();
    assert_eq!(indexed.len(), 1);
    assert!(std::ptr::eq(indexed[&1], &hits[1]));
}

/// The emitter's view of the body while it is emitted over a row of lanes
/// ([`Emitter::lane`]).
pub(super) struct LaneCtx {
    /// The lane box: the lane axes' extents in frame order (empty when every
    /// axis is serial).
    dims: Vec<usize>,
    /// Per slot: defined in the body, so lane-valued when scalar.
    body: Rc<[bool]>,
    /// The lanes the instruction being emitted runs for (`PRED`), `None` for
    /// all of them.
    mask: Option<XlaOp>,
    /// Body values known when the body is emitted.
    known: HashMap<SlotId, f64>,
    hits: Vec<Hit>,
    site_at: Rc<SiteMap>,
    shape: Vec<usize>,
    order: Vec<usize>,
    /// The serial axes in walk order.
    serial: Vec<usize>,
    /// The current cell's ordinal in sweep order (`s64`, over the lanes or
    /// rank 0) and its position in the walk (rank 0).
    cur_ord: XlaOp,
    cur_sidx: XlaOp,
    /// A lane read a valid cell the walk had not computed (`PRED`).
    bad: Option<XlaOp>,
}

/// The host side of a sweep's fault channel: the program returns, after
/// `du`, the first fault and any competing hits (ordinal, site, subscripts),
/// followed by the walk's guard flag. This rebuilds the tape's fault.
#[derive(Clone, Debug)]
pub(crate) struct SweepCheck {
    var: String,
    shape: Vec<usize>,
    order: Vec<usize>,
    sweeps: Vec<SweepSpec>,
    sites: Vec<SiteKind>,
    n_subs: usize,
}

/// What a [`SweepCheck`] found.
pub(crate) enum SweepFault {
    /// Latched at a position in its rule (`latch_ordered_fault`).
    Ordered(u32, FaultOrderKey, String),
    /// Latched without a position (`latch_gather_fault`).
    Plain(String),
    /// The compiled walk itself failed; no number it returned can be used.
    Runtime(String),
}

impl SweepCheck {
    fn cell(&self, mut ord: usize) -> SmallVec<[usize; 4]> {
        let mut c: SmallVec<[usize; 4]> = SmallVec::from_elem(0, self.shape.len());
        for &d in self.order.iter().rev() {
            let n = self.shape[d].max(1);
            c[d] = ord % n;
            ord /= n;
        }
        c
    }

    /// The fault to offer to the host latch, from the program's returned values.
    pub(crate) fn first(
        &self,
        v: &[f64],
        latched_rule: impl FnOnce() -> Option<u32>,
    ) -> Option<SweepFault> {
        let (&bad, records) = v.split_last()?;
        if bad != 0.0 {
            return Some(SweepFault::Runtime(format!(
                "the XLA lowering of the recurrence sweep of '{}' read a cell its walk had \
                 not computed yet; its result cannot be used (CONFORMANCE_SPEC §5.19.3b)",
                self.var
            )));
        }
        let mut hits = records.chunks_exact(2 + self.n_subs);
        let first = hits.next()?;
        // An earlier ordered fault already owns the latch. Otherwise the
        // first sweep hit establishes its owner. Only that rule's minimum
        // key can survive, with sweep order breaking ties.
        let (rule, mut best) = match self.fault_at(first)? {
            SweepFault::Runtime(msg) => return Some(SweepFault::Runtime(msg)),
            SweepFault::Ordered(r, key, msg) => {
                let rule = latched_rule().unwrap_or(r);
                let best = (r == rule).then_some((key, first[0], first[1], msg));
                (rule, best)
            }
            SweepFault::Plain(msg) => match latched_rule() {
                Some(rule) => (rule, None),
                None => return Some(SweepFault::Plain(msg)),
            },
        };
        for hit in hits {
            if let Some(SweepFault::Ordered(r, key, msg)) = self.fault_at(hit)
                && r == rule
                && best
                    .as_ref()
                    .is_none_or(|(k, ord, site, _)| (&key, hit[0], hit[1]) < (k, *ord, *site))
            {
                best = Some((key, hit[0], hit[1], msg));
            }
        }
        best.map(|(key, _, _, msg)| SweepFault::Ordered(rule, key, msg))
    }

    fn fault_at(&self, hit: &[f64]) -> Option<SweepFault> {
        let (ord, site, subs) = (hit[0], hit[1], &hit[2..]);
        if ord < 0.0 {
            return None;
        }
        let cell = self.cell(ord as usize);
        let lost = |what: &str| {
            SweepFault::Runtime(format!(
                "the XLA lowering of the recurrence sweep of '{}' reported a fault at cell \
                 {cell:?} that the tape does not raise ({what})",
                self.var
            ))
        };
        let Some(kind) = self.sites.get(site as usize) else {
            return Some(lost("no such site"));
        };
        Some(match kind {
            SiteKind::Read { spec, src_shape } => {
                let raw: SmallVec<[i64; 4]> = subs[..spec.subs.len()]
                    .iter()
                    .map(|&x| subscript_of(x))
                    .collect();
                match spec.resolve(&raw, src_shape, &self.sweeps, &cell) {
                    ScalarReadAt::Fault(msg) => SweepFault::Plain(msg),
                    _ => lost("a read"),
                }
            }
            SiteKind::Gather(spec) => match spec.first_fault(|d, _| subs[d]) {
                Some((key, msg)) => match &spec.order {
                    Some(o) => SweepFault::Ordered(o.rule, key, msg),
                    None => SweepFault::Plain(msg),
                },
                None => lost("a gather"),
            },
            SiteKind::Fault { rule, key, msg } => {
                SweepFault::Ordered(*rule, key.clone(), msg.clone())
            }
            SiteKind::Scan {
                rule,
                key,
                name,
                dims,
            } => {
                let msg = dims.iter().enumerate().find_map(|(d, dim)| {
                    let raw = match dim.sub {
                        OobSub::Fixed(raw) => raw,
                        _ => subscript_of(subs[d]),
                    };
                    dim.faults(raw).then(|| {
                        crate::simulate_array::eval::const_oob_message(name, raw, dim.n, d)
                    })
                });
                match msg {
                    Some(msg) => SweepFault::Ordered(*rule, key.clone(), msg),
                    None => lost("a fault scan candidate"),
                }
            }
        })
    }

    /// Whether the values raise a fault, on the device: the first value
    /// (the ordinal) is not `-1`, or the guard flag is set.
    pub(crate) fn device_fault(&self, vals: &[XlaOp]) -> Result<XlaOp, xla::Error> {
        let ord = &vals[0];
        let bad = &vals[vals.len() - 1];
        let b = ord.builder().clone();
        let z = b.c0(0.0f64)?.reshape(&[1])?;
        ord.ge(&z)?.or(&bad.ne(&z)?)?.reshape(&[])
    }
}

impl Emitter<'_> {
    // -- build-time analysis -----------------------------------------------

    fn survey(&self, sw: &SweepSpec, spec_ix: u32, b0: usize, b1: usize) -> R<Survey> {
        let prog = self.prog;
        let tables = prog.slot_tables();
        let n = prog.tables.slots.len();
        let mut body = vec![false; n];
        let mut forcings = Vec::new();
        for pc in b0..b1 {
            let ins = &prog.instrs[pc];
            match ins {
                Instr::Bin { .. }
                | Instr::Un { .. }
                | Instr::Neg { .. }
                | Instr::Select { .. }
                | Instr::Copy { .. }
                | Instr::Fill { .. }
                | Instr::LoadElem { .. }
                | Instr::DataGather { .. }
                | Instr::Count { .. }
                | Instr::ScalarRead { .. }
                | Instr::Fault { .. }
                | Instr::CheckForcing { .. }
                | Instr::JmpIfZero { .. } => {}
                Instr::LoadForcing { forcing, out, .. } => {
                    forcings.push((*forcing, *out));
                    continue;
                }
                Instr::Call { call, .. } => {
                    let spec = &prog.tables.calls[*call as usize];
                    if spec.arrays.contains(&SrcRef::Slot(sw.out)) {
                        return Err(self.err(format!(
                            "the body of the recurrence sweep of '{}' passes the sweep's own \
                             array to a call",
                            sw.var
                        )));
                    }
                }
                Instr::Sweep { .. } => {
                    return Err(self.err("a recurrence sweep nested in another sweep's body"));
                }
                other => {
                    return Err(self.err(format!(
                        "instruction `{}` inside the body of the recurrence sweep of '{}' has \
                         no lowering in the XLA sweep",
                        other.opcode(),
                        sw.var
                    )));
                }
            }
            ins.for_each_def(&tables, |s| body[s as usize] = true);
        }
        for (s, &defined) in body.iter().enumerate() {
            if defined && !self.hoisted[s] && !prog.tables.slots[s].scalar {
                return Err(self.err(format!(
                    "the body of the recurrence sweep of '{}' defines an array value (slot \
                     {s}); the XLA sweep lowers scalar bodies only",
                    sw.var
                )));
            }
        }
        let mut free: Vec<SlotId> = Vec::new();
        let mut seen = vec![false; n];
        for &(_, out) in &forcings {
            seen[out as usize] = true;
        }
        let mut note = |s: SlotId, free: &mut Vec<SlotId>| {
            let u = s as usize;
            if s != sw.out && !sw.coords.contains(&s) && (!body[u] || self.hoisted[u]) && !seen[u] {
                seen[u] = true;
                free.push(s);
            }
        };
        for pc in b0..b1 {
            let ins = &prog.instrs[pc];
            if ins.out().is_some_and(|o| self.hoisted[o as usize]) {
                continue;
            }
            let mut reads = Vec::new();
            ins.for_each_read(&tables, |s| reads.push(s));
            for s in reads {
                note(s, &mut free);
            }
        }
        for b in &sw.bodies {
            if let Operand::Slot(s) = b.result {
                note(s, &mut free);
            }
        }
        let mut states: Vec<usize> = Vec::new();
        let mut state = |o: &Operand| {
            if let Operand::State(ix) = o {
                if !states.contains(&(*ix as usize)) {
                    states.push(*ix as usize);
                }
            }
        };
        let mut sites = Vec::new();
        let mut site_at = HashMap::new();
        sw.bodies.iter().for_each(|b| state(&b.result));
        for pc in b0..b1 {
            let src_state = |s: &SrcRef| match s {
                SrcRef::State(ix) => Some(Operand::State(*ix)),
                SrcRef::Slot(_) | SrcRef::Const(_) => None,
            };
            match &prog.instrs[pc] {
                Instr::Bin { a, b, .. } => {
                    state(a);
                    state(b);
                }
                Instr::Un { a, .. }
                | Instr::Neg { a, .. }
                | Instr::Copy { a, .. }
                | Instr::Fill { v: a, .. }
                | Instr::JmpIfZero { cond: a, .. } => state(a),
                Instr::Select { cond, a, b, .. } => {
                    state(cond);
                    state(a);
                    state(b);
                }
                Instr::LoadElem { src, .. } => {
                    if let Some(o) = src_state(src) {
                        state(&o);
                    }
                }
                Instr::Count { axis, x, .. } => {
                    if let Some(o) = src_state(axis) {
                        state(&o);
                    }
                    state(x);
                }
                Instr::Call { call, .. } => {
                    let spec = &prog.tables.calls[*call as usize];
                    spec.scalars.iter().for_each(&mut state);
                    for a in &spec.arrays {
                        if let Some(o) = src_state(a) {
                            state(&o);
                        }
                    }
                    let callee = self.survey_lane_callee(
                        &prog.funcs[spec.func as usize],
                        &sw.var,
                        &mut sites,
                    )?;
                    if !callee.is_empty() {
                        site_at.insert(pc, LaneSite::Call(Rc::new(callee)));
                    }
                }
                Instr::DataGather {
                    src, spec, faults, ..
                } => {
                    if let Some(o) = src_state(src) {
                        state(&o);
                    }
                    let gs = &prog.tables.data_gathers[*spec as usize];
                    gs.subs.iter().for_each(&mut state);
                    if *faults {
                        site_at.insert(pc, LaneSite::Fault(sites.len()));
                        sites.push(SiteKind::Gather(Box::new(gs.clone())));
                    }
                }
                Instr::ScalarRead { src, spec, .. } => {
                    if let Some(o) = src_state(src) {
                        state(&o);
                    }
                    let sp = &prog.tables.scalar_reads[*spec as usize];
                    sp.subs.iter().for_each(&mut state);
                    let src_shape: DimU = match src {
                        SrcRef::Slot(s) => prog.tables.slots[*s as usize].shape.clone(),
                        SrcRef::State(ix) => prog.state_vars[*ix as usize].shape.clone(),
                        SrcRef::Const(d) => prog.tables.const_data[*d as usize].shape.clone(),
                    };
                    match &sp.kind {
                        ScalarReadKind::SelfRead { sweep } => {
                            if *sweep != spec_ix || *src != SrcRef::Slot(sw.out) {
                                return Err(self.err(format!(
                                    "the body of the recurrence sweep of '{}' reads another \
                                     sweep's array causally",
                                    sw.var
                                )));
                            }
                        }
                        ScalarReadKind::ZeroGhost => continue,
                        ScalarReadKind::ConstArray { .. } => {}
                    }
                    site_at.insert(pc, LaneSite::Fault(sites.len()));
                    sites.push(SiteKind::Read {
                        spec: sp.clone(),
                        src_shape,
                    });
                }
                Instr::Fault { fault } => {
                    let (rule, key) = prog.tables.fault_order[*fault as usize].clone();
                    site_at.insert(pc, LaneSite::Fault(sites.len()));
                    sites.push(SiteKind::Fault {
                        rule,
                        key,
                        msg: prog.tables.faults[*fault as usize].clone(),
                    });
                }
                _ => {}
            }
        }
        let n_subs = sites
            .iter()
            .map(|site| match site {
                SiteKind::Gather(spec) => spec.subs.len(),
                SiteKind::Read { spec, .. } => spec.subs.len(),
                SiteKind::Fault { .. } => 0,
                SiteKind::Scan { dims, .. } => dims.len(),
            })
            .max()
            .unwrap_or(0);
        Ok(Survey {
            body: body.into(),
            free,
            states,
            forcings,
            sites,
            site_at: Rc::new(site_at),
            n_subs,
        })
    }

    /// A body operand as an affine map of the frame coordinates.
    fn sub_of(
        &self,
        o: &Operand,
        sw: &SweepSpec,
        defs: &HashMap<SlotId, Option<usize>>,
        depth: usize,
    ) -> Sub {
        if depth > 16 {
            return Sub::Unknown;
        }
        let s = match o {
            Operand::Lit(v) => return Sub::Const(*v),
            Operand::Slot(s) => *s,
            _ => return Sub::Unknown,
        };
        if let Some(d) = sw.coords.iter().position(|&c| c == s) {
            return Sub::Aff(d, 0.0);
        }
        let Some(def) = defs.get(&s) else {
            return self.uniform_value(s).map_or(Sub::Unknown, Sub::Const);
        };
        let Some(pc) = *def else {
            return Sub::Unknown;
        };
        let rec = |o: &Operand| self.sub_of(o, sw, defs, depth + 1);
        match &self.prog.instrs[pc] {
            Instr::Copy { a, .. } | Instr::Fill { v: a, .. } => rec(a),
            Instr::Bin {
                op: BinCode::Add,
                a,
                b,
                ..
            } => match (rec(a), rec(b)) {
                (Sub::Aff(d, x), Sub::Const(c)) | (Sub::Const(c), Sub::Aff(d, x)) => {
                    Sub::Aff(d, x + c)
                }
                (Sub::Const(x), Sub::Const(y)) => Sub::Const(x + y),
                _ => Sub::Unknown,
            },
            Instr::Bin {
                op: BinCode::Sub,
                a,
                b,
                ..
            } => match (rec(a), rec(b)) {
                (Sub::Aff(d, x), Sub::Const(c)) => Sub::Aff(d, x - c),
                (Sub::Const(x), Sub::Const(y)) => Sub::Const(x - y),
                _ => Sub::Unknown,
            },
            _ => Sub::Unknown,
        }
    }

    /// Choose the lane, loop and unrolled axes of a sweep (module docs).
    fn plan(&self, sw: &SweepSpec, b0: usize, b1: usize) -> Plan {
        let rank = sw.shape.len();
        let axis = sw.axis as usize;
        let order: Vec<usize> = std::iter::once(axis)
            .chain((0..rank).filter(|&d| d != axis))
            .collect();
        let tables = self.prog.slot_tables();
        let mut defs: HashMap<SlotId, Option<usize>> = HashMap::new();
        for pc in b0..b1 {
            self.prog.instrs[pc].for_each_def(&tables, |s| {
                defs.entry(s).and_modify(|d| *d = None).or_insert(Some(pc));
            });
        }
        let mut serial = vec![false; rank];
        serial[axis] = true;
        // A recurrence group's members have bodies of their own, so its last
        // axis is always unrolled: the program holds each body once.
        let member = sw.by_member().then_some(rank - 1);
        if let Some(m) = member {
            serial[m] = true;
        }
        for pc in b0..b1 {
            let Instr::ScalarRead { spec, .. } = &self.prog.instrs[pc] else {
                continue;
            };
            let sp = &self.prog.tables.scalar_reads[*spec as usize];
            if !matches!(sp.kind, ScalarReadKind::SelfRead { .. }) || sp.subs.len() != rank {
                continue;
            }
            let earlier = matches!(
                self.sub_of(&sp.subs[axis], sw, &defs, 0),
                Sub::Aff(d, c) if d == axis && c <= -1.0 && c.fract() == 0.0
            );
            if earlier {
                continue;
            }
            for d in (0..rank).filter(|&d| d != axis) {
                if self.sub_of(&sp.subs[d], sw, &defs, 0) != Sub::Aff(d, 0.0) {
                    serial[d] = true;
                }
            }
        }
        let lanes: Vec<usize> = (0..rank).filter(|&d| !serial[d]).collect();
        let others: Vec<usize> = order[1..].iter().copied().filter(|&d| serial[d]).collect();
        let n_others: usize = others.iter().map(|&d| sw.shape[d]).product();
        let body = ((b1 - b0) / sw.bodies.len()).max(1);
        let (loops, unrolled) = if !others.is_empty()
            && unroll_allowed()
            && n_others <= UNROLL_MAX
            && n_others.saturating_mul(body) <= UNROLL_BUDGET
        {
            (vec![axis], others)
        } else {
            let (unrolled, loops): (Vec<_>, Vec<_>) = std::iter::once(axis)
                .chain(others)
                .partition(|&d| Some(d) == member);
            (loops, unrolled)
        };
        Plan {
            order,
            lanes,
            loops,
            unrolled,
        }
    }

    // -- the loop -----------------------------------------------------------

    /// Lower the [`Instr::Sweep`] at `pc` and its body (module docs).
    pub(super) fn emit_sweep(&mut self, pc: usize) -> R<()> {
        if self.lane.is_some() {
            return Err(self.err("a recurrence sweep nested in another sweep's body"));
        }
        let Instr::Sweep { spec } = &self.prog.instrs[pc] else {
            unreachable!("emit_sweep at a Sweep")
        };
        let spec_ix = *spec;
        let sw = self.prog.tables.sweeps[spec_ix as usize].clone();
        let (b0, b1) = (pc + 1, pc + 1 + sw.body_len as usize);
        if b1 > self.prog.instrs.len() {
            return Err(self.err("a recurrence body runs past the program's end"));
        }
        if self.branch_depth > 0 {
            return Err(self.err(format!(
                "the recurrence sweep of '{}' sits inside a branch; both arms of a branch \
                 are evaluated, so its faults could fire for the arm the tape never takes",
                sw.var
            )));
        }
        let shape: Vec<usize> = sw.shape.to_vec();
        let survey = self.survey(&sw, spec_ix, b0, b1)?;
        if sw.n_cells() == 0 {
            let z = self.zeros(&shape)?;
            self.define(sw.out, z);
            return Ok(());
        }
        if !survey.sites.is_empty() && self.fault_checks.is_none() {
            return Err(self.err(format!(
                "the recurrence sweep of '{}' may raise a fail-closed fault (a causal \
                 self-read, a const-array read), and this program has no host check channel \
                 to report it through",
                sw.var
            )));
        }
        let plan = self.plan(&sw, b0, b1);
        let rank = shape.len();
        let n_loop: i64 = plan.loops.iter().map(|&d| shape[d] as i64).product();
        let n_unroll: usize = plan.unrolled.iter().map(|&d| shape[d]).product();
        let lane_dims: Vec<usize> = plan.lanes.iter().map(|&d| shape[d]).collect();
        let n_subs = survey.n_subs;
        // An ordered site can replace a fault latched before the sweep,
        // even when it is the only site of its rule. A lone site in the
        // whole sweep is already covered by the first-hit record.
        let ordered_sites: HashMap<_, _> = survey
            .sites
            .iter()
            .enumerate()
            .filter(|_| survey.sites.len() > 1)
            .filter_map(|(i, site)| match site {
                SiteKind::Gather(spec) => spec.order.as_ref().map(|_| i),
                SiteKind::Fault { .. } | SiteKind::Scan { .. } => Some(i),
                SiteKind::Read { .. } => None,
            })
            .enumerate()
            .map(|(index, site)| (site, index))
            .collect();
        if trace_enabled() {
            let _ = writeln!(
                io::stderr().lock(),
                "xla sweep '{}' ({}): shape {shape:?}, lanes {:?}, loop {:?} ({n_loop} \
                 iterations), unrolled {:?} ({n_unroll}), body {} instructions, {} fault \
                 sites, {} free inputs",
                sw.var,
                self.cur_rule,
                plan.lanes,
                plan.loops,
                plan.unrolled,
                b1 - b0,
                survey.sites.len(),
                survey.free.len()
            );
        }

        // The carry: counter, frame, first fault (ordinal, site, subscripts),
        // guard, every input the body reads, then the ordered sites' hits.
        let b = self.b;
        let rule = self.cur_rule.clone();
        let err =
            move |e: xla::Error| XlaEmitError::new(rule.clone(), format!("recurrence sweep: {e}"));
        let mut init: Vec<XlaOp> = vec![
            b.c0(0i64).map_err(&err)?,
            self.zeros(&shape)?,
            b.c0(i64::MAX).map_err(&err)?,
            b.c0(-1i64).map_err(&err)?,
            self.zeros(&[n_subs.max(1)])?,
            b.c0(0i64).map_err(&err)?,
            self.p.clone(),
            self.t.clone(),
        ];
        const FIXED: usize = 8;
        for &ix in &survey.states {
            init.push(self.state_at(ix)?);
        }
        for &s in &survey.free {
            init.push(self.slots[s as usize].clone().ok_or_else(|| {
                self.err(format!(
                    "the recurrence body reads slot {s}, which nothing before the sweep defines"
                ))
            })?);
        }
        for &(forcing, out) in &survey.forcings {
            init.push(self.forcing_at(forcing, out)?);
        }
        let ordered_start = init.len();
        for _ in &ordered_sites {
            init.extend_from_within(2..5);
        }
        let init_t = b.tuple(&init).map_err(&err)?;
        let carry_shape = init_t.shape().map_err(&err)?;

        let cond = {
            let cb = XlaBuilder::new("sweep_cond");
            let cp = cb.parameter_s(0, &carry_shape, "carry").map_err(&err)?;
            cp.get_tuple_element(0)
                .and_then(|i| i.lt(&cb.c0(n_loop)?))
                .and_then(|p| p.build())
                .map_err(&err)?
        };

        let bb = XlaBuilder::new("sweep_body");
        let bp = bb.parameter_s(0, &carry_shape, "carry").map_err(&err)?;
        let el = |k: usize| bp.get_tuple_element(k as i64).map_err(&err);
        let i = el(0)?;
        let mut out = el(1)?;
        let mut best_ord = el(2)?;
        let mut best_site = el(3)?;
        let mut best_subs = el(4)?;
        let mut bad = el(5)?;
        let mut site_hits = (ordered_start..init.len())
            .step_by(3)
            .map(|k| Ok((el(k)?, el(k + 1)?, el(k + 2)?)))
            .collect::<R<Vec<_>>>()?;
        let placeholder = bb.c0(0.0f64).map_err(&err)?;
        let mut views = vec![placeholder; self.prog.state_vars.len()];
        for (j, &ix) in survey.states.iter().enumerate() {
            views[ix] = el(FIXED + j)?;
        }
        let mut sub = Emitter {
            b: &bb,
            prog: self.prog,
            source: StateSource::Views(views),
            p: el(6)?,
            t: el(7)?,
            slots: vec![None; self.prog.tables.slots.len()],
            blocks: Vec::new(),
            var_order: Vec::new(),
            var_ix: HashMap::new(),
            cur_rule: self.cur_rule.clone(),
            forcing_param: None,
            forcing_offsets: vec![None; self.prog.forcings.len()],
            forcing_layout: Vec::new(),
            forcing_len: 0,
            hoisted: self.hoisted.clone(),
            model: self.model,
            func_hoists: Rc::clone(&self.func_hoists),
            fault_checks: None,
            branch_depth: 0,
            guard: None,
            written_only: false,
            outputs: Vec::new(),
            uniform_hoisted: self.uniform_hoisted.clone(),
            defs_by_slot: OnceCell::new(),
            lane: None,
        };
        let n_fixed_states = FIXED + survey.states.len();
        for (j, &s) in survey.free.iter().enumerate() {
            sub.slots[s as usize] = Some(el(n_fixed_states + j)?);
        }
        for (j, &(_, s)) in survey.forcings.iter().enumerate() {
            sub.slots[s as usize] = Some(el(n_fixed_states + survey.free.len() + j)?);
        }
        let serr = err.clone();
        // The loop axes' coordinates, decoded from the counter.
        let mut loop_c: HashMap<usize, XlaOp> = HashMap::new();
        let mut rem = i.clone();
        for &d in plan.loops.iter().rev() {
            let n = bb.c0(shape[d] as i64).map_err(&serr)?;
            loop_c.insert(d, rem.rem_(&n).map_err(&serr)?);
            rem = rem.div_(&n).map_err(&serr)?;
        }
        let ldi: Vec<i64> = lane_dims.iter().map(|&x| x as i64).collect();
        let mut lane_c: HashMap<usize, XlaOp> = HashMap::new();
        for (k, &d) in plan.lanes.iter().enumerate() {
            lane_c.insert(d, bb.iota(ElementType::S64, &ldi, k as i64).map_err(&serr)?);
        }
        let serial = plan.serial();
        let mut pub_dims: Vec<i64> = shape.iter().map(|&x| x as i64).collect();
        for &d in &serial {
            pub_dims[d] = 1;
        }
        let tables = self.prog.slot_tables();
        for u in 0..n_unroll {
            let mut uc: HashMap<usize, i64> = HashMap::new();
            let mut r = u;
            for &d in plan.unrolled.iter().rev() {
                uc.insert(d, (r % shape[d]) as i64);
                r /= shape[d];
            }
            let mut cur: Vec<XlaOp> = Vec::with_capacity(rank);
            for d in 0..rank {
                cur.push(if let Some(c) = loop_c.get(&d) {
                    c.clone()
                } else if let Some(&c) = uc.get(&d) {
                    bb.c0(c).map_err(&serr)?
                } else {
                    lane_c[&d].clone()
                });
            }
            // Every lane-valued coordinate is over the whole lane box, so
            // the ordinal is too once a lane axis is folded in.
            let mut cur_ord = bb.c0(0i64).map_err(&serr)?;
            for &d in &plan.order {
                let (da, dc) = (sub.dims(&cur_ord)?, sub.dims(&cur[d])?);
                let wide = if da.len() >= dc.len() { da } else { dc };
                let n = sub.to_shape(&bb.c0(shape[d] as i64).map_err(&serr)?, &wide)?;
                let c = sub.to_shape(&cur[d], &wide)?;
                let acc = sub.to_shape(&cur_ord, &wide)?;
                cur_ord = acc.mul_(&n).and_then(|x| x.add_(&c)).map_err(&serr)?;
            }
            let cur_sidx = i
                .mul_(&bb.c0(n_unroll as i64).map_err(&serr)?)
                .and_then(|x| x.add_(&bb.c0(u as i64)?))
                .map_err(&serr)?;
            let mut known = HashMap::new();
            for (&d, &c) in &uc {
                known.insert(sw.coords[d], (c + 1) as f64);
            }
            for d in 0..rank {
                let one = sub.to_shape(&bb.c0(1i64).map_err(&serr)?, &sub.dims(&cur[d])?)?;
                let v = cur[d]
                    .add_(&one)
                    .and_then(|x| x.convert(PrimitiveType::F64))
                    .map_err(&serr)?;
                sub.slots[sw.coords[d] as usize] = Some(v);
            }
            sub.slots[sw.out as usize] = Some(out.clone());
            sub.lane = Some(Box::new(LaneCtx {
                dims: lane_dims.clone(),
                body: survey.body.clone(),
                mask: None,
                known,
                hits: Vec::new(),
                site_at: survey.site_at.clone(),
                shape: shape.clone(),
                order: plan.order.clone(),
                serial: serial.clone(),
                cur_ord,
                cur_sidx,
                bad: None,
            }));
            // A group's member axis is unrolled: this position's member alone.
            let (at, result) = sw.body(match uc.get(&(rank - 1)) {
                Some(&m) if sw.by_member() => m as usize,
                _ => 0,
            });
            sub.emit_range(b0 + at.start, b0 + at.end)?;
            let r = sub.operand(result)?;
            let r = sub.to_shape(&r, &lane_dims)?;
            let upd = r.reshape(&pub_dims).map_err(&serr)?;
            let zero = bb.c0(0i64).map_err(&serr)?;
            let starts: Vec<XlaOp> = (0..rank)
                .map(|d| {
                    if serial.contains(&d) {
                        cur[d].clone()
                    } else {
                        zero.clone()
                    }
                })
                .collect();
            out = out.dynamic_update_slice(&upd, &starts).map_err(&serr)?;
            let ctx = sub.lane.take().expect("set above");
            (best_ord, best_site, best_subs) =
                sub.first_hit(&ctx, &ctx.hits, n_subs, (best_ord, best_site, best_subs))?;
            if let Some(hit_of) = index_first_hits(&ordered_sites, &ctx.hits) {
                for (index, hit) in hit_of {
                    let best = &mut site_hits[index];
                    *best = sub.first_hit(&ctx, std::slice::from_ref(hit), n_subs, best.clone())?;
                }
            }
            if let Some(g) = &ctx.bad {
                let g = sub.reduce_any_s64(g)?;
                bad = bad.max(&g).map_err(&serr)?;
            }
            for ins in &self.prog.instrs[b0 + at.start..b0 + at.end] {
                ins.for_each_def(&tables, |s| {
                    if !sub.hoisted[s as usize] {
                        sub.slots[s as usize] = None;
                    }
                });
            }
        }
        let mut root: Vec<XlaOp> = vec![
            i.add_(&bb.c0(1i64).map_err(&serr)?).map_err(&serr)?,
            out,
            best_ord,
            best_site,
            best_subs,
            bad,
        ];
        for k in 6..ordered_start {
            root.push(el(k)?);
        }
        for (ord, site, subs) in site_hits {
            root.extend([ord, site, subs]);
        }
        let body = bb.tuple(&root).and_then(|t| t.build()).map_err(&serr)?;
        drop(sub);

        let w = XlaOp::while_(cond, body, init_t).map_err(&err)?;
        let out = w.get_tuple_element(1).map_err(&err)?;
        self.define(sw.out, out);
        if survey.sites.is_empty() {
            return Ok(());
        }
        let mut vals = Vec::new();
        for k in std::iter::once(2).chain((ordered_start..init.len()).step_by(3)) {
            let ord = w.get_tuple_element(k as i64).map_err(&err)?;
            let none = ord.eq(&b.c0(i64::MAX).map_err(&err)?).map_err(&err)?;
            vals.push(
                none.select(&b.c0(-1i64).map_err(&err)?, &ord)
                    .and_then(|x| x.convert(PrimitiveType::F64))
                    .and_then(|x| x.reshape(&[1]))
                    .map_err(&err)?,
            );
            vals.push(
                w.get_tuple_element(k as i64 + 1)
                    .and_then(|x| x.convert(PrimitiveType::F64))
                    .and_then(|x| x.reshape(&[1]))
                    .map_err(&err)?,
            );
            if n_subs > 0 {
                vals.push(w.get_tuple_element(k as i64 + 2).map_err(&err)?);
            }
        }
        vals.push(
            w.get_tuple_element(5)
                .and_then(|x| x.convert(PrimitiveType::F64))
                .and_then(|x| x.reshape(&[1]))
                .map_err(&err)?,
        );
        let check = SweepCheck {
            var: sw.var.clone(),
            shape,
            order: plan.order,
            sweeps: self.prog.tables.sweeps.clone(),
            sites: survey.sites,
            n_subs,
        };
        let checks = self.fault_checks.as_ref().expect("checked above");
        checks.borrow_mut().push(FaultCheck {
            rule: self.cur_rule.clone(),
            what: FaultCheckKind::Sweep(Box::new(check)),
            vals,
            // A sweep inside a branch is refused above.
            guard: None,
        });
        Ok(())
    }

    /// Any element of a `PRED` value, as an `s64` 0 or 1 scalar.
    fn reduce_any_s64(&self, p: &XlaOp) -> R<XlaOp> {
        let rank = self.dims(p)?.len() as i64;
        let dims: Vec<i64> = (0..rank).collect();
        let x = self.wrap(p.convert(PrimitiveType::S64), "any: convert")?;
        if rank == 0 {
            return Ok(x);
        }
        self.wrap(x.reduce_max(&dims, false), "any: reduce")
    }

    /// Fold one position's fault hits into the carried first fault: the hit
    /// with the smallest cell ordinal, and at one cell the first site.
    fn first_hit(
        &self,
        ctx: &LaneCtx,
        hits: &[Hit],
        n_subs: usize,
        (best_ord, best_site, best_subs): (XlaOp, XlaOp, XlaOp),
    ) -> R<(XlaOp, XlaOp, XlaOp)> {
        if hits.is_empty() {
            return Ok((best_ord, best_site, best_subs));
        }
        let b = self.b;
        let e = |r: Result<XlaOp, xla::Error>| self.wrap(r, "recurrence sweep: fault");
        let ld = &ctx.dims;
        let all: Vec<i64> = (0..ld.len() as i64).collect();
        let reduce = |x: XlaOp, f: fn(&XlaOp, &[i64], bool) -> Result<XlaOp, xla::Error>| {
            if all.is_empty() {
                Ok(x)
            } else {
                e(f(&x, &all, false))
            }
        };
        let big = self.to_shape(&e(b.c0(i64::MAX))?, ld)?;
        let mut site_lane = big.clone();
        for h in hits {
            let f = self.to_shape(&h.pred, ld)?;
            let unset = e(site_lane.eq(&big))?;
            let s = self.to_shape(&e(b.c0(h.site as i64))?, ld)?;
            site_lane = e(e(f.and(&unset))?.select(&s, &site_lane))?;
        }
        let faulted = e(site_lane.ne(&big))?;
        let cur_ord = self.to_shape(&ctx.cur_ord, ld)?;
        let cand = e(faulted.select(&cur_ord, &big))?;
        let m = reduce(cand.clone(), XlaOp::reduce_min)?;
        let eq = e(e(cand.eq(&self.to_shape(&m, ld)?))?.and(&faulted))?;
        let neg = self.to_shape(&e(b.c0(-1i64))?, ld)?;
        let site_at = reduce(e(eq.select(&site_lane, &neg))?, XlaOp::reduce_max)?;
        let zero = self.zeros(ld)?;
        let mut subs = Vec::with_capacity(n_subs);
        for j in 0..n_subs {
            let mut lane_j = zero.clone();
            for h in hits {
                if let Some(v) = h.subs.get(j) {
                    let is = e(site_lane.eq(&self.to_shape(&e(b.c0(h.site as i64))?, ld)?))?;
                    lane_j = e(is.select(&self.to_shape(v, ld)?, &lane_j))?;
                }
            }
            let v = reduce(e(eq.select(&lane_j, &zero))?, XlaOp::reduce_sum)?;
            subs.push(e(v.reshape(&[1]))?);
        }
        let better = e(m.lt(&best_ord))?;
        let ord = e(better.select(&m, &best_ord))?;
        let site = e(better.select(&site_at, &best_site))?;
        let subs = if n_subs == 0 {
            best_subs
        } else {
            let v = match subs.split_first() {
                Some((h, [])) => h.clone(),
                Some((h, rest)) => e(h.concat_in_dim(rest, 0))?,
                None => unreachable!("n_subs > 0"),
            };
            let bp = e(better.broadcast(&[n_subs as i64]))?;
            e(bp.select(&v, &best_subs))?
        };
        Ok((ord, site, subs))
    }

    // -- the body over a row of lanes --------------------------------------

    /// The lane box, when emitting a recurrence body.
    pub(super) fn lane_dims_of(&self, slot: SlotId) -> Option<Vec<usize>> {
        let l = self.lane.as_ref()?;
        (l.body[slot as usize] && self.prog.tables.slots[slot as usize].scalar)
            .then(|| l.dims.clone())
    }

    fn known_operand(&self, o: &Operand) -> Option<f64> {
        match o {
            Operand::Lit(v) => Some(*v),
            Operand::Slot(s) => self.lane.as_ref()?.known.get(s).copied(),
            _ => None,
        }
    }

    /// Record what an instruction computes when its operands are known.
    fn fold_known(&mut self, pc: usize) {
        let k = |o: &Operand| self.known_operand(o);
        let v = match &self.prog.instrs[pc] {
            Instr::Bin { op, a, b, out } => k(a)
                .zip(k(b))
                .map(|(x, y)| (*out, binary_kernel_of(*op)(x, y))),
            Instr::Un { op, a, out } => k(a).map(|x| (*out, unary_kernel_of(*op)(x))),
            Instr::Neg { a, out } => k(a).map(|x| (*out, -x)),
            Instr::Copy { a, out } | Instr::Fill { v: a, out } => k(a).map(|x| (*out, x)),
            Instr::Select { cond, a, b, out } => {
                k(cond).and_then(|c| if c != 0.0 { k(a) } else { k(b) }.map(|x| (*out, x)))
            }
            _ => None,
        };
        if let (Some((out, x)), Some(l)) = (v, self.lane.as_mut()) {
            l.known.insert(out, x);
        }
    }

    /// `a & b` over the lanes, either one possibly rank 0.
    fn lane_and(&self, a: Option<&XlaOp>, b: &XlaOp) -> R<XlaOp> {
        let Some(a) = a else {
            return Ok(b.clone());
        };
        let (da, db) = (self.dims(a)?, self.dims(b)?);
        let d = if da.len() >= db.len() { da } else { db };
        let (a, b) = (self.to_shape(a, &d)?, self.to_shape(b, &d)?);
        self.wrap(a.and(&b), "recurrence sweep: mask")
    }

    fn masked(&self, pred: &XlaOp) -> R<XlaOp> {
        let mask = self.lane.as_ref().and_then(|l| l.mask.clone());
        self.lane_and(mask.as_ref(), pred)
    }

    fn hit(&mut self, pc: usize, pred: XlaOp, subs: Vec<XlaOp>) -> R<()> {
        let l = self.lane.as_ref().expect("in a recurrence body");
        let Some(&LaneSite::Fault(site)) = l.site_at.get(&pc) else {
            unreachable!("every fault site was surveyed");
        };
        self.record_hit(site, pred, subs)
    }

    fn record_hit(&mut self, site: usize, pred: XlaOp, subs: Vec<XlaOp>) -> R<()> {
        let pred = self.masked(&pred)?;
        self.lane
            .as_mut()
            .expect("in a recurrence body")
            .hits
            .push(Hit { site, pred, subs });
        Ok(())
    }

    /// Validate a scalar callee and register its fault sites in the caller's
    /// sweep fault channel.
    fn survey_lane_callee(
        &self,
        f: &TapeProgram,
        var: &str,
        sites: &mut Vec<SiteKind>,
    ) -> R<SiteMap> {
        let tables = f.slot_tables();
        let mut site_at = SiteMap::new();
        for (pc, ins) in f.instrs.iter().enumerate() {
            match ins {
                Instr::Bin { .. }
                | Instr::Un { .. }
                | Instr::Neg { .. }
                | Instr::Select { .. }
                | Instr::Copy { .. }
                | Instr::Fill { .. }
                | Instr::LoadElem { .. }
                | Instr::IndexGather { .. }
                | Instr::Count { .. }
                | Instr::JmpIfZero { .. }
                | Instr::Export { .. } => {}
                // Captured constant tables keep their own shape across lanes.
                Instr::ConstArray { .. } => continue,
                Instr::DataGather { spec, faults, .. } => {
                    if *faults {
                        let gs = &f.tables.data_gathers[*spec as usize];
                        site_at.insert(pc, LaneSite::Fault(sites.len()));
                        sites.push(SiteKind::Gather(Box::new(gs.clone())));
                    }
                }
                Instr::FaultScan { spec } => {
                    let scan = &f.tables.fault_scans[*spec as usize];
                    site_at.insert(pc, LaneSite::Scan(sites.len()));
                    for cand in &scan.cands {
                        let array_subs = match &cand.what {
                            FaultWhat::Every(_) => false,
                            FaultWhat::ConstOob { dims, .. } => dims.iter().any(|d| {
                                matches!(
                                    d.sub,
                                    OobSub::Axis { .. } | OobSub::Data { array: true, .. }
                                )
                            }),
                        };
                        if cand.cells
                            || !cand.parents.is_empty()
                            || cand.path.iter().any(|c| c.array)
                            || array_subs
                        {
                            return Err(self.err(format!(
                                "a function the recurrence sweep of '{var}' calls has an array fault scan; \
                                 the XLA sweep lowers scalar scans only"
                            )));
                        }
                        let rule = scan.rule;
                        let key = cand.key(cand.prefix.clone(), None);
                        sites.push(match &cand.what {
                            FaultWhat::Every(m) => SiteKind::Fault {
                                rule,
                                key,
                                msg: f.tables.faults[*m as usize].clone(),
                            },
                            FaultWhat::ConstOob { name, dims } => SiteKind::Scan {
                                rule,
                                key,
                                name: name.clone(),
                                dims: dims.clone(),
                            },
                        });
                    }
                }
                Instr::Call { call, .. } => {
                    let spec = &f.tables.calls[*call as usize];
                    let callee =
                        self.survey_lane_callee(&f.funcs[spec.func as usize], var, sites)?;
                    if !callee.is_empty() {
                        site_at.insert(pc, LaneSite::Call(Rc::new(callee)));
                    }
                }
                other => {
                    return Err(self.err(format!(
                        "instruction `{}` inside a function the recurrence sweep of '{var}' \
                         calls has no lowering in the XLA sweep",
                        other.opcode()
                    )));
                }
            }
            let mut array = false;
            ins.for_each_def(&tables, |s| array |= !f.tables.slots[s as usize].scalar);
            if array {
                return Err(self.err(format!(
                    "a function the recurrence sweep of '{var}' calls defines an array value; \
                     the XLA sweep lowers scalar bodies only"
                )));
            }
        }
        Ok(site_at)
    }

    fn lane_scan(&mut self, spec: u32, start: usize) -> R<()> {
        let scan = &self.prog.tables.fault_scans[spec as usize];
        let ld = self
            .lane
            .as_ref()
            .expect("in a recurrence body")
            .dims
            .clone();
        for (i, cand) in scan.cands.iter().enumerate() {
            let e = |r| self.wrap(r, "recurrence sweep: fault scan");
            let pred = |v| {
                e(self
                    .b
                    .c0(i32::from(v))
                    .and_then(|x| x.convert(PrimitiveType::Pred)))
            };
            let mut subs = Vec::new();
            let mut fires = pred(true)?;
            if let FaultWhat::ConstOob { dims, .. } = &cand.what {
                fires = self.to_shape(&pred(false)?, &ld)?;
                for dim in dims {
                    let (raw, fault) = match dim.sub {
                        OobSub::Fixed(raw) => (e(self.b.c0(0.0f64))?, pred(dim.faults(raw))?),
                        OobSub::Data { op, .. } => {
                            let raw = self.to_shape(&self.operand(&op)?, &ld)?;
                            let fault = if dim.error {
                                let r = self.subscript_s64(&raw, &ld)?;
                                let lo = self.to_shape(&e(self.b.c0(1i64))?, &ld)?;
                                let hi = self.to_shape(&e(self.b.c0(dim.n))?, &ld)?;
                                e(r.lt(&lo).and_then(|l| r.gt(&hi).and_then(|h| l.or(&h))))?
                            } else {
                                pred(false)?
                            };
                            (raw, fault)
                        }
                        OobSub::Axis { .. } => unreachable!("surveyed a scalar scan"),
                    };
                    fires = e(fires.or(&self.to_shape(&fault, &ld)?))?;
                    subs.push(raw);
                }
            }
            for cond in &cand.path {
                let v = self.operand(&cond.op)?;
                let zero = self.splat_like(&v, 0.0)?;
                let reached = if cond.want {
                    e(v.ne(&zero))?
                } else {
                    e(v.eq(&zero))?
                };
                fires = self.lane_and(Some(&fires), &reached)?;
            }
            self.record_hit(start + i, fires, subs)?;
        }
        Ok(())
    }

    /// Emit a call over the caller's lanes and under its mask, with scalar
    /// arguments in a `[n, lanes...]` parameter block.
    fn lane_call(&mut self, pc: usize, call: u32) -> R<XlaOp> {
        let spec = &self.prog.tables.calls[call as usize];
        let f: &TapeProgram = &self.prog.funcs[spec.func as usize];
        if f.state_vars.len() != spec.arrays.len() {
            return Err(self.err(format!(
                "a call passes {} array arguments to a function with {} state variables",
                spec.arrays.len(),
                f.state_vars.len()
            )));
        }
        let state = spec
            .arrays
            .iter()
            .map(|a| self.src(a))
            .collect::<R<Vec<XlaOp>>>()?;
        let l = self
            .lane
            .as_ref()
            .expect("a lane call runs in a sweep body");
        let dims = l.dims.clone();
        let mut lead = vec![1i64];
        lead.extend(dims.iter().map(|&d| d as i64));
        let mut scalars = Vec::with_capacity(spec.scalars.len().max(1));
        for sc in &spec.scalars {
            let v = self.operand(sc)?;
            let v = self.to_shape(&v, &dims)?;
            scalars.push(self.wrap(v.reshape(&lead), "sweep call: scalar argument")?);
        }
        let p = match scalars.split_first() {
            None => {
                let mut d = vec![1usize];
                d.extend(&dims);
                self.zeros(&d)?
            }
            Some((head, [])) => head.clone(),
            Some((head, rest)) => {
                self.wrap(head.concat_in_dim(rest, 0), "sweep call: parameters")?
            }
        };
        let lane = LaneCtx {
            dims,
            body: vec![true; f.tables.slots.len()].into(),
            mask: l.mask.clone(),
            known: HashMap::new(),
            hits: Vec::new(),
            site_at: match l.site_at.get(&pc) {
                Some(LaneSite::Call(sites)) => sites.clone(),
                _ => Rc::default(),
            },
            shape: l.shape.clone(),
            order: l.order.clone(),
            serial: l.serial.clone(),
            cur_ord: l.cur_ord.clone(),
            cur_sidx: l.cur_sidx.clone(),
            bad: None,
        };
        let mut sub = Emitter {
            b: self.b,
            prog: f,
            source: StateSource::Views(state),
            p,
            t: self.t.clone(),
            slots: vec![None; f.tables.slots.len()],
            blocks: Vec::new(),
            var_order: Vec::new(),
            var_ix: HashMap::new(),
            cur_rule: self.cur_rule.clone(),
            forcing_param: None,
            forcing_offsets: vec![None; f.forcings.len()],
            forcing_layout: Vec::new(),
            forcing_len: 0,
            // Nothing is hoisted: a hoisted literal has the function's own
            // (scalar) shape, not the lanes'.
            hoisted: vec![false; f.tables.slots.len()],
            model: self.model,
            func_hoists: Rc::clone(&self.func_hoists),
            fault_checks: None,
            branch_depth: self.branch_depth,
            guard: None,
            written_only: false,
            outputs: Vec::new(),
            uniform_hoisted: HashMap::new(),
            defs_by_slot: OnceCell::new(),
            lane: Some(Box::new(lane)),
        };
        sub.emit_range(0, f.instrs.len())?;
        let callee = sub.lane.take().expect("callee runs over lanes");
        self.lane.as_mut().expect("lane").hits.extend(callee.hits);
        let (_, result) = f
            .exports
            .first()
            .ok_or_else(|| self.err("a called function exports no result"))?;
        sub.slots[*result as usize]
            .clone()
            .ok_or_else(|| self.err("a called function never defines its result"))
    }

    pub(super) fn lane_step(&mut self, pc: usize, end: usize) -> R<usize> {
        let ins = &self.prog.instrs[pc];
        if let Instr::JmpIfZero {
            cond,
            n_true,
            n_false,
        } = ins
        {
            let cond = *cond;
            let t0 = pc + 1;
            let f0 = t0 + *n_true as usize;
            let f1 = f0 + *n_false as usize;
            if f1 > end {
                return Err(self.err(format!(
                    "JmpIfZero at {pc} spans past the end of its recurrence body ({f1} > {end})"
                )));
            }
            self.lane_branch(&cond, t0, f0, f1)?;
            return Ok(f1);
        }
        if ins.out().is_some_and(|o| self.hoisted[o as usize]) {
            return Ok(pc + 1);
        }
        match ins {
            Instr::ScalarRead { .. } => self.lane_read(pc)?,
            // Already captured from the packed input, and checked as it was packed.
            Instr::LoadForcing { .. } | Instr::CheckForcing { .. } => {}
            Instr::Call { call, out } => {
                let (call, out) = (*call, *out);
                let v = self.lane_call(pc, call)?;
                self.slots[out as usize] = Some(v);
            }
            Instr::Fault { .. } => {
                let t = self.wrap(
                    self.b.c0(1i32).and_then(|x| x.convert(PrimitiveType::Pred)),
                    "recurrence sweep: fault",
                )?;
                self.hit(pc, t, Vec::new())?;
            }
            Instr::FaultScan { spec } => {
                let lane = self.lane.as_ref().expect("in a recurrence body");
                match lane.site_at.get(&pc) {
                    Some(&LaneSite::Scan(start)) => self.lane_scan(*spec, start)?,
                    _ => self.emit_one(pc)?,
                }
            }
            Instr::DataGather {
                src,
                spec,
                out,
                faults: true,
            } => {
                let (src, spec, out) = (*src, *spec, *out);
                let gs = self.prog.tables.data_gathers[spec as usize].clone();
                let dims = self.out_dims(out);
                let subs = gs
                    .subs
                    .iter()
                    .map(|o| self.operand(o).and_then(|v| self.to_shape(&v, &dims)))
                    .collect::<R<Vec<XlaOp>>>()?;
                let s = self.src(&src)?;
                let (v, fault) = self.runtime_gather(&s, &gs.src_shape, &subs, &gs.kind, &dims)?;
                if let Some(f) = fault {
                    self.hit(pc, f, subs)?;
                }
                self.define(out, v);
            }
            _ => {
                self.emit_one(pc)?;
                self.fold_known(pc);
            }
        }
        Ok(pc + 1)
    }

    /// A branch inside a recurrence body: both arms over the lanes, each
    /// masked, then a lane-by-lane select of what they define; a condition
    /// known at emission emits only its taken arm.
    fn lane_branch(&mut self, cond: &Operand, t0: usize, f0: usize, f1: usize) -> R<()> {
        if let Some(c) = self.known_operand(cond) {
            // The tape's `c != 0.0`: NaN takes the true arm.
            return if c != 0.0 {
                self.emit_range(t0, f0)
            } else {
                self.emit_range(f0, f1)
            };
        }
        let c = self.operand(cond)?;
        let z = self.splat_like(&c, 0.0)?;
        let pred = self.wrap(c.ne(&z), "recurrence sweep: cond != 0")?;
        let not_pred = self.wrap(pred.not(), "recurrence sweep: !cond")?;
        let tables = self.prog.slot_tables();
        let lane = self.lane.as_ref().expect("in a recurrence body");
        let mut defined: Vec<SlotId> = Vec::new();
        for pc in t0..f1 {
            self.prog.instrs[pc].for_each_def(&tables, |s| {
                if lane.body[s as usize] && !defined.contains(&s) {
                    defined.push(s);
                }
            });
        }
        let (mask0, known0) = (lane.mask.clone(), lane.known.clone());
        let before: Vec<Option<XlaOp>> = defined
            .iter()
            .map(|&s| self.slots[s as usize].clone())
            .collect();
        let mt = self.lane_and(mask0.as_ref(), &pred)?;
        self.lane.as_mut().expect("lane").mask = Some(mt);
        self.emit_range(t0, f0)?;
        let after_t: Vec<Option<XlaOp>> = defined
            .iter()
            .map(|&s| self.slots[s as usize].clone())
            .collect();
        for (&s, v) in defined.iter().zip(&before) {
            self.slots[s as usize] = v.clone();
        }
        let mf = self.lane_and(mask0.as_ref(), &not_pred)?;
        {
            let l = self.lane.as_mut().expect("lane");
            l.mask = Some(mf);
            l.known = known0.clone();
        }
        self.emit_range(f0, f1)?;
        {
            let l = self.lane.as_mut().expect("lane");
            l.mask = mask0;
            l.known = known0;
        }
        for (k, &s) in defined.iter().enumerate() {
            let fv = self.slots[s as usize].clone();
            let v = match (&after_t[k], &fv) {
                (Some(tv), Some(fv)) => {
                    let (td, fd, pd) = (self.dims(tv)?, self.dims(fv)?, self.dims(&pred)?);
                    let target = [td, fd, pd]
                        .into_iter()
                        .max_by_key(|d| d.len())
                        .expect("three shapes");
                    let tv = self.to_shape(tv, &target)?;
                    let fv = self.to_shape(fv, &target)?;
                    let p = self.to_shape(&pred, &target)?;
                    Some(self.wrap(p.select(&tv, &fv), "recurrence sweep: select")?)
                }
                (Some(v), None) | (None, Some(v)) => Some(v.clone()),
                (None, None) => None,
            };
            self.slots[s as usize] = v;
        }
        Ok(())
    }

    /// An [`Instr::ScalarRead`] over the lanes.
    fn lane_read(&mut self, pc: usize) -> R<()> {
        let Instr::ScalarRead { src, spec, out } = &self.prog.instrs[pc] else {
            unreachable!("lane_read at a ScalarRead")
        };
        let (src, spec, out) = (*src, *spec, *out);
        let sp = self.prog.tables.scalar_reads[spec as usize].clone();
        let dims = self.out_dims(out);
        let subs = sp
            .subs
            .iter()
            .map(|o| self.operand(o).and_then(|v| self.to_shape(&v, &dims)))
            .collect::<R<Vec<XlaOp>>>()?;
        let s = self.src(&src)?;
        if !matches!(sp.kind, ScalarReadKind::SelfRead { .. }) {
            let shape: Vec<usize> = self.dims(&s)?;
            let (v, fault) = self.runtime_gather(&s, &shape, &subs, &sp.kind, &dims)?;
            if let Some(f) = fault {
                self.hit(pc, f, subs)?;
            }
            self.define(out, v);
            return Ok(());
        }
        let e = |r: Result<XlaOp, xla::Error>| self.wrap(r, "causal self-read");
        let lane = self.lane.as_ref().expect("in a recurrence body");
        let (shape, order, serial) = (lane.shape.clone(), lane.order.clone(), lane.serial.clone());
        let (cur_ord, cur_sidx) = (lane.cur_ord.clone(), lane.cur_sidx.clone());
        if subs.len() != shape.len() {
            return Err(self.err("a causal self-read's subscripts do not match its frame"));
        }
        let si = |v: i64| -> R<XlaOp> { self.to_shape(&e(self.b.c0(v))?, &dims) };
        let mut inside: Option<XlaOp> = None;
        let mut pos = Vec::with_capacity(shape.len());
        for (d, v) in subs.iter().enumerate() {
            let n = shape[d] as i64;
            let r = self.subscript_s64(v, &dims)?;
            let (one, nn) = (si(1)?, si(n)?);
            let ok = e(r
                .ge(&one)
                .and_then(|lo| r.le(&nn).and_then(|hi| lo.and(&hi))))?;
            inside = Some(match inside {
                None => ok,
                Some(a) => e(a.and(&ok))?,
            });
            let (zero, last) = (si(0)?, si((n - 1).max(0))?);
            pos.push(e(r
                .sub_(&one)
                .and_then(|p| p.max(&zero))
                .and_then(|p| p.min(&last)))?);
        }
        let inside = inside.expect("a frame has at least one axis");
        let fold = |axes: &[usize]| -> R<XlaOp> {
            let mut acc = si(0)?;
            for &d in axes {
                let n = si(shape[d] as i64)?;
                acc = e(acc.mul_(&n).and_then(|x| x.add_(&pos[d])))?;
            }
            Ok(acc)
        };
        let before = e(fold(&order)?.lt(&self.to_shape(&cur_ord, &dims)?))?;
        let valid = e(inside.and(&before))?;
        let computed = e(fold(&serial)?.lt(&self.to_shape(&cur_sidx, &dims)?))?;
        let strides = rm_strides(&shape);
        let mut flat = si(0)?;
        for (d, p) in pos.iter().enumerate() {
            let st = si(strides[d])?;
            flat = e(p.mul_(&st).and_then(|t| flat.add_(&t)))?;
        }
        let total: i64 = shape.iter().product::<usize>() as i64;
        let src1 = e(s.reshape(&[total]))?;
        let g = if dims.is_empty() {
            e(src1
                .take(&e(flat.reshape(&[1]))?, 0)
                .and_then(|x| x.reshape(&[])))?
        } else {
            e(src1.take(&flat, 0))?
        };
        let nan = self.splat(f64::NAN, &dims)?;
        let v = e(valid.select(&g, &nan))?;
        // The walk's guard: a valid read of a cell not yet computed. It
        // accumulates with OR over the body's reads.
        let unc = e(computed.not())?;
        let now = self.masked(&e(valid.and(&unc))?)?;
        let bad = match self.lane.as_ref().and_then(|l| l.bad.clone()) {
            None => now,
            Some(prev) => {
                let (dp, dn) = (self.dims(&prev)?, self.dims(&now)?);
                let d = if dp.len() >= dn.len() { dp } else { dn };
                e(self.to_shape(&prev, &d)?.or(&self.to_shape(&now, &d)?))?
            }
        };
        let nv = e(valid.not())?;
        self.lane.as_mut().expect("lane").bad = Some(bad);
        self.hit(pc, nv, subs)?;
        self.define(out, v);
        Ok(())
    }
}
