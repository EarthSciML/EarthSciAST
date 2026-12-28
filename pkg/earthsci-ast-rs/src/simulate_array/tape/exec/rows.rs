//! Row-at-a-time recurrence sweeps: [`Instr::Sweep`] with each body
//! instruction run once over a whole row of cells.
//!
//! The scalar sweep (`interp::run_range`) runs the body once per cell of the
//! frame, decoding and resolving every body instruction again at every cell.
//! Cells that share the recurrence coordinate do not read one another in most
//! recurrences, so they can run side by side: here the frame is walked one
//! recurrence step at a time, and within a step the body runs ONCE over a row
//! of `w` cells (the lanes), each body instruction an elementwise loop over a
//! register of `w` values. No instruction is fused with another; each keeps
//! the scalar kernel the decoded scalar code ([`Builder::decode`]) chose for
//! it, under its own precision, so each lane computes exactly what the scalar
//! sweep computes at that cell.
//!
//! **What changes and what cannot.** Only the order in which cells are
//! computed changes, and a cell's value depends only on its inputs, so it is
//! bit-identical PROVIDED every read sees what the scalar sweep's read sees:
//!
//! * a branch ([`Instr::JmpIfZero`]) runs both arms over the lanes it selects
//!   (an arm no lane takes is skipped), and every value the arms define is
//!   merged lane by lane under the condition after them. Each arm runs its
//!   instructions only for the selected lanes. When all lanes are selected,
//!   the kernels run a contiguous loop.
//! * a causal self-read is checked per lane exactly as the scalar sweep
//!   checks it (out of the frame, or not before the lane's own cell in sweep
//!   order, is the fail-closed fault), and additionally must name a cell this
//!   walk has already PUBLISHED. A read of a cell of the same row is not
//!   (e.g. a recurrence group's member axis, esm-spec §4.3.1.2, whose members
//!   read peers at the same cell): the row is retried with its innermost lane
//!   axis walked serially instead ("demoted"), until the reads are satisfied
//!   or no lane axis is left, in which case the sweep runs scalar from there
//!   on. The demotion is remembered for later calls;
//! * a fault is never latched here. A row whose active lanes meet one stops,
//!   having published only cells that the scalar sweep would publish with the
//!   same values, and the instruction loop runs that recurrence step cell by
//!   cell, where the fault is latched exactly as before. The following steps
//!   return to rows except after a call fault, when they stay scalar to avoid
//!   rebuilding the discarded function frames at each step.
//!
//! A call ([`Instr::Call`], a compiled operator) runs once per row as one
//! batched function execution with a frame per active lane, the batching
//! the instruction loop already does for consecutive calls; a fault inside
//! it stops the row as any other fault does.
//!
//! **Cost.** What a row costs is its operations times its lanes, so the
//! decoded body is kept small and its data close: a branch merges only the
//! values read after it (in a chain of branches, such as a recurrence
//! group's member dispatch, merging every value of every later arm made each
//! row quadratic in the members); registers are reused once their last
//! reader has run, so the register file holds what is live rather than every
//! value of the body; and a run-time read resolves a subscript that is one
//! value across the row (a serial coordinate, a member constant, `k - 1`)
//! once, takes a lane's own coordinate from a per-layout offset table, and
//! makes a self-read's order checks once for the whole row where every lane
//! agrees. `ESS_TAPE_SWEEP_ROWS_LOG=1` also reports each sweep's rows,
//! operations and selected lanes.
//!
//! **Threads.** The lanes of a row are independent, so a large row is cut
//! into contiguous shares run on the executor's pool ([`super::pool`]), each
//! share running every operation over its own lanes (one fork-join per row,
//! not per operation). Each lane computes exactly what it computes serially,
//! so the result is the same for any thread count; the budget and the floor
//! below which a row stays on one thread follow `par.rs`.
//!
//! A body this module cannot run row-wise (an array value, an array-valued
//! call, a fault scan, a `dy` write, a nested sweep, a value read across
//! passes or after the sweep) is refused once per decoded layout and runs
//! on the scalar sweep unchanged. An oversized row demotes lane axes until
//! it fits the scratch budget or no useful row remains.
//! `ESS_TAPE_SWEEP_ROWS=0` turns the row walk off (A/B measurement), and
//! `ESS_TAPE_SWEEP_ROWS_LOG=1` reports each sweep's decision on stderr.

use super::interp::{
    BlockOp, Builder, ScalarBase, ScalarBin, ScalarSrc, calls_at, func_of, gather_one,
    keeps_frames, run_frames, scalar_src, take_frames,
};
use super::kernels::{count_bisects, count_one};
use super::resolve::{Slab, src_base, state_ptr};
use super::*;
use crate::precision::Precision;
use rustc_hash::{FxHashMap, FxHashSet};
use std::mem::size_of;

#[cfg(test)]
thread_local! {
    static FORCE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Force the row walk on or off on this thread (`None`: the environment's
/// choice), returning the previous setting. Tests only.
#[cfg(test)]
pub(crate) fn force_rows(v: Option<bool>) -> Option<bool> {
    FORCE.with(|f| f.replace(v))
}

/// What the row walk did on this thread, for the tests.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct RowStats {
    /// Runs that published every remaining cell row by row.
    pub done: usize,
    /// Sweeps with no row form.
    pub refused: usize,
    /// Recurrence steps handed back to the scalar sweep.
    pub scalar_steps: usize,
    /// Lane axes demoted to serial.
    pub demotions: usize,
    /// Rows split across threads.
    pub splits: usize,
    /// The most shares used by a row.
    pub max_ways: usize,
    /// Lane evaluations of unary kernels.
    pub unary_lanes: usize,
    /// Branch merges with an active subset of the share.
    pub masked_merges: usize,
    /// Lanes written by masked merges.
    pub masked_merge_lanes: usize,
}

#[cfg(test)]
thread_local! {
    static STATS: std::cell::Cell<RowStats> = const {
        std::cell::Cell::new(RowStats {
            done: 0, refused: 0, scalar_steps: 0, demotions: 0, splits: 0, max_ways: 0,
            unary_lanes: 0, masked_merges: 0, masked_merge_lanes: 0,
        })
    };
}

/// This thread's [`RowStats`] since the last call, reset. Tests only.
#[cfg(test)]
pub(crate) fn take_row_stats() -> RowStats {
    STATS.with(|s| s.take())
}

#[inline(always)]
fn bump(f: impl FnOnce(&mut RowStats)) {
    #[cfg(test)]
    STATS.with(|s| {
        let mut v = s.get();
        f(&mut v);
        s.set(v);
    });
    #[cfg(not(test))]
    let _ = f;
}

/// Whether recurrence sweeps run row by row: on unless
/// `ESS_TAPE_SWEEP_ROWS=0` (read once per process).
pub(super) fn enabled() -> bool {
    #[cfg(test)]
    if let Some(v) = FORCE.with(|f| f.get()) {
        return v;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("ESS_TAPE_SWEEP_ROWS").map_or(true, |v| v.trim() != "0"))
}

fn log_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("ESS_TAPE_SWEEP_ROWS_LOG").is_ok_and(|v| v.trim() != "0" && !v.is_empty())
    })
}

/// What [`RowCodes::run`] did.
pub(super) enum Outcome {
    /// Every cell of the frame from the requested step on is published.
    Done,
    /// Every cell before recurrence step `step` is published; the scalar
    /// sweep runs step `step` (a fault, or a read the rows cannot satisfy).
    /// With `resume`, hand the steps after it back to [`RowCodes::run`].
    Scalar { step: usize, resume: bool },
    /// The body has no row form: the scalar sweep runs the whole frame.
    Refused,
}

/// Why a row stopped.
enum Abort {
    /// An active lane meets a fault the scalar sweep latches.
    Fault,
    /// A call faulted and its context was discarded for scalar replay.
    CallFault,
    /// An active lane reads a cell this walk has not published yet.
    Unavailable,
}

/// One executor's row forms of its program's sweeps, for one slot layout
/// and active precision (as [`super::interp::ScalarCode`]).
#[derive(Default)]
pub(super) struct RowCodes {
    key: Option<(u64, Precision)>,
    sweeps: Vec<Option<Result<Box<RowSweep>, &'static str>>>,
    /// Per slot, the first and last instruction that reads it (a sweep's
    /// read of its result aside), built with the first decode.
    read_span: Vec<(u32, u32)>,
}

/// [`RowCodes::read_span`] of `prog`.
fn read_spans(prog: &TapeProgram) -> Vec<(u32, u32)> {
    let tables = prog.slot_tables();
    let mut span = vec![(u32::MAX, 0u32); prog.tables.slots.len()];
    for (pc, ins) in prog.instrs.iter().enumerate() {
        if matches!(ins, Instr::Sweep { .. }) {
            continue;
        }
        ins.for_each_read(&tables, |s| {
            let e = &mut span[s as usize];
            e.0 = e.0.min(pc as u32);
            e.1 = e.1.max(pc as u32);
        });
    }
    span
}

impl RowCodes {
    /// Run the sweep at `spc` row by row from recurrence step `from`.
    ///
    /// # Safety
    /// As for the instruction loop at the sweep: every instruction before it
    /// has run, `slab` is laid out by `slot_off` (generation `layout`), and
    /// this thread alone touches the slab.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn run(
        &mut self,
        slot_off: &[usize],
        layout: u64,
        spc: usize,
        env: &Env,
        slab: Slab,
        from: usize,
        funcs: &mut Funcs,
        threads: usize,
    ) -> Outcome {
        let prog = env.prog;
        let key = (layout, crate::precision::active());
        if self.key != Some(key) {
            self.key = Some(key);
            self.sweeps.clear();
        }
        let Instr::Sweep { spec } = &prog.instrs[spc] else {
            unreachable!("a row sweep starts at a Sweep")
        };
        let spec = *spec as usize;
        if self.sweeps.len() <= spec {
            self.sweeps
                .resize_with(prog.tables.sweeps.len().max(spec + 1), || None);
        }
        if self.sweeps[spec].is_none() && self.read_span.len() != prog.tables.slots.len() {
            self.read_span = read_spans(prog);
        }
        let read_span = &self.read_span;
        let entry = self.sweeps[spec].get_or_insert_with(|| {
            let r = decode(prog, slot_off, spc, read_span).map(Box::new);
            if log_enabled() {
                let sw = &prog.tables.sweeps[spec];
                match &r {
                    Ok(rs) => eprintln!(
                        "sweep rows: `{}` frame {:?} axis {}: {} body instructions -> {} row ops, {} registers, {} lanes ({} lane axes; call scratch {} B per frame + {} B per share)",
                        sw.var,
                        sw.shape,
                        sw.axis,
                        sw.body_len,
                        rs.ops.len(),
                        rs.n_regs,
                        rs.w,
                        rs.n_lane,
                        rs.call_bytes.per_frame,
                        rs.call_bytes.per_share
                    ),
                    Err(why) => eprintln!(
                        "sweep rows: `{}` frame {:?}: scalar (no row form: {why})",
                        sw.var, sw.shape
                    ),
                }
            }
            r
        });
        let r = match entry {
            Err(_) => Outcome::Refused,
            Ok(rs)
                if !rs
                    .forcings
                    .iter()
                    .all(|&f| env.forcing.holds(&prog.forcings[f as usize])) =>
            {
                Outcome::Refused
            }
            // SAFETY: the caller's contract.
            Ok(rs) => unsafe { rs.run(env, slab, spc, from, funcs, threads) },
        };
        bump(|st| match r {
            Outcome::Done => st.done += 1,
            Outcome::Refused => st.refused += 1,
            Outcome::Scalar { .. } => st.scalar_steps += 1,
        });
        r
    }
}

// An executor moves between threads with its row forms.
const _: () = {
    const fn send<T: Send>() {}
    send::<RowCodes>();
};

/// A thread's function contexts ([`Scratch::funcs`]).
type Funcs = Vec<Option<Box<FuncFrames>>>;

/// What a slab offset holds while the body is decoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Bind {
    /// This register's row.
    Reg(u16),
    /// A value only some arms of a branch defined: reading it is refused.
    Partial,
}

/// A value read from outside the body, filled into a register once per run.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum UKey {
    Slot(usize),
    Lit(u64),
    Param(u32),
    Time,
    State(usize),
}

/// One operation of a row body.
#[derive(Clone, Copy)]
enum RowOp {
    /// A decoded scalar operation, applied lane by lane.
    Op(BlockOp),
    /// [`Instr::ScalarRead`]: `reads[k]`.
    Read(u32),
    /// [`Instr::Call`]: `calls[k]`, one batched execution over the lanes.
    Call(u32),
    /// [`Instr::Fault`]: reached by an active lane, the row stops.
    Fault,
    /// [`Instr::JmpIfZero`]: the next `n_true` operations run over the lanes
    /// whose `cond` is nonzero, the `n_false` after them over the rest.
    If {
        cond: u16,
        n_true: u32,
        n_false: u32,
    },
    /// After a branch: `out = cond != 0 ? t : f`, lane by lane.
    Merge { cond: u16, t: u16, f: u16, out: u16 },
}

/// An [`Instr::ScalarRead`] in row form.
struct RowRead {
    src: SrcRef,
    spec: u32,
    subs: SmallVec<[u16; 4]>,
    out: u16,
    /// The instruction's precision: a self-read rounds to it.
    prec: Precision,
    self_read: bool,
    /// The source's box and row-major strides, as `resolve_src` gives them.
    shape: DimU,
    strides: DimI,
    /// Per subscript: the frame axes its value depends on (bit `d`), or
    /// [`VARYING`] for anything else ([`analyze_reads`]).
    deps: SmallVec<[u32; 4]>,
    /// Per subscript: `1 + d` when it is frame axis `d`'s coordinate itself,
    /// else 0.
    coord: SmallVec<[u8; 4]>,
}

/// A value that may differ between lanes for a reason other than the frame
/// coordinates (a read, a call).
const VARYING: u32 = 1 << 31;

/// An [`Instr::Call`] with a scalar result in row form.
struct RowCall {
    /// The call's position (its function and arguments).
    pc: usize,
    scalars: SmallVec<[u16; 8]>,
    out: u16,
    /// The instruction's precision, armed around the call.
    prec: Precision,
}

/// A sweep's body in row form, with the lane configuration and the scratch
/// one run needs.
pub(super) struct RowSweep {
    ops: Vec<RowOp>,
    reads: Vec<RowRead>,
    calls: Vec<RowCall>,
    uniforms: Vec<(ScalarSrc, u16)>,
    /// The forcing entries the body checks ([`Instr::CheckForcing`]). With
    /// one of them missing the sweep runs scalar, which latches the fault at
    /// the cell that reads it, if any does.
    forcings: Vec<u32>,
    n_regs: usize,
    /// The register of each frame axis's coordinate (1-based, as the scalar
    /// sweep writes its coordinate slots).
    coord_regs: SmallVec<[u16; 4]>,
    /// Per body of the sweep ([`SweepSpec::bodies`]): its operations and the
    /// register of its result. A recurrence group has one per member, and its
    /// member axis, the frame's last, is always walked serially: each row
    /// runs one member's body over the other axes' lanes.
    bodies: Vec<(std::ops::Range<usize>, u16)>,
    /// The sweep's publish rounding.
    publish: Precision,
    /// Branch nesting depth.
    max_depth: usize,
    /// Scratch for the function contexts and their frames and arguments.
    call_bytes: CallBytes,
    /// The scratch budget's limit on shares, at the current row width.
    max_ways: usize,
    /// The frame's extents, recurrence axis and row-major strides.
    shape: DimU,
    axis: usize,
    strides: SmallVec<[usize; 4]>,
    /// The non-recurrence axes in sweep order; the first `n_lane` are walked
    /// as lanes, the rest serially inside the recurrence axis.
    nonrec: SmallVec<[usize; 4]>,
    n_lane: usize,
    /// The serial axes, recurrence axis first.
    serial: SmallVec<[usize; 4]>,
    /// Per frame axis: `(true, i)` for `serial[i]`, `(false, i)` for lane
    /// axis `i`.
    place: SmallVec<[(bool, usize); 4]>,
    /// Lanes per row.
    w: usize,
    /// The lane axes as frame-axis bits.
    lane_bits: u32,
    /// Per lane: its offset in the frame (lane axes only), and its 0-based
    /// coordinate on each lane axis (`lane_cell[l * n_lane + i]`).
    lane_flat: Vec<usize>,
    lane_cell: Vec<usize>,
    /// Once a sweep cannot run row-wise even with every lane axis demoted,
    /// it runs scalar.
    dead: bool,
    /// With `ESS_TAPE_SWEEP_ROWS_LOG`: rows run, operations run, lane
    /// operations run, and of those the lanes selected.
    counts: [std::sync::atomic::AtomicU64; 4],
    regs: Vec<f64>,
    branch_lanes: Vec<usize>,
    /// Read scratch: `(max_subs + 1) * w` positions and `w` lane states.
    max_subs: usize,
    ibuf: Vec<i64>,
    sbuf: Vec<u8>,
    /// Per read: the per-lane offset table of its lane-axis coordinates
    /// (an index into `lane_tabs`), when it has one ([`Self::configure`]).
    read_tab: Vec<Option<u32>>,
    /// Per-lane element offsets, shared by the reads that index the same
    /// lane axes at the same strides.
    lane_tabs: Vec<Vec<i64>>,
    /// The function contexts of row shares 1, 2, ... (share 0 runs on the
    /// calling thread with its own).
    share_funcs: Vec<Funcs>,
}

// ---------------------------------------------------------------------------
// Decoding.
// ---------------------------------------------------------------------------

/// The error says why the sweep has no row form: a reason, or the opcode of the
/// instruction that has none.
type DResult<T> = Result<T, &'static str>;

struct Decoder<'a> {
    prog: &'a TapeProgram,
    slot_off: &'a [usize],
    spec: u32,
    out: SlotId,
    active: Precision,
    regs: usize,
    ops: Vec<RowOp>,
    reads: Vec<RowRead>,
    calls: Vec<RowCall>,
    uniforms: Vec<(ScalarSrc, u16)>,
    forcings: Vec<u32>,
    ukeys: FxHashMap<UKey, u16>,
    bind: FxHashMap<usize, Bind>,
    /// Slab offsets of the slots the body defines.
    body_offs: FxHashSet<usize>,
    /// The slab range of the array being built.
    out_range: std::ops::Range<usize>,
    depth: usize,
    max_depth: usize,
    /// The straight run being decoded.
    seg: Builder,
    /// Per scalar slab offset: the last body instruction that reads it (the
    /// sweep's result counts as read at the body's end).
    last_read: FxHashMap<usize, usize>,
    /// The slab ranges of the arrays the body reads, with the last reading
    /// instruction.
    array_reads: Vec<(std::ops::Range<usize>, usize)>,
}

/// The register-renamed copy of `op`.
fn map_regs(op: BlockOp, f: &impl Fn(u16) -> u16) -> BlockOp {
    match op {
        BlockOp::Add(a, b, o) => BlockOp::Add(f(a), f(b), f(o)),
        BlockOp::Sub(a, b, o) => BlockOp::Sub(f(a), f(b), f(o)),
        BlockOp::Mul(a, b, o) => BlockOp::Mul(f(a), f(b), f(o)),
        BlockOp::Div(a, b, o) => BlockOp::Div(f(a), f(b), f(o)),
        BlockOp::Bin(k, a, b, o) => BlockOp::Bin(k, f(a), f(b), f(o)),
        BlockOp::Un(k, a, o) => BlockOp::Un(k, f(a), f(o)),
        BlockOp::Neg(a, o) => BlockOp::Neg(f(a), f(o)),
        BlockOp::Select(c, a, b, o) => BlockOp::Select(f(c), f(a), f(b), f(o)),
        BlockOp::Load(s, at, o) => BlockOp::Load(s, at, f(o)),
        BlockOp::Gather1 {
            src,
            x,
            n,
            spec,
            out,
        } => BlockOp::Gather1 {
            src,
            x: f(x),
            n,
            spec,
            out: f(out),
        },
        BlockOp::Gather2 {
            src,
            a,
            b,
            n0,
            n1,
            spec,
            out,
        } => BlockOp::Gather2 {
            src,
            a: f(a),
            b: f(b),
            n0,
            n1,
            spec,
            out: f(out),
        },
        BlockOp::Gather {
            src,
            subs,
            n,
            spec,
            out,
        } => {
            let mut s = subs;
            for r in s.iter_mut().take(n as usize) {
                *r = f(*r);
            }
            BlockOp::Gather {
                src,
                subs: s,
                n,
                spec,
                out: f(out),
            }
        }
        BlockOp::Count {
            rel,
            axis,
            lo,
            n,
            sorted,
            x,
            out,
        } => BlockOp::Count {
            rel,
            axis,
            lo,
            n,
            sorted,
            x: f(x),
            out: f(out),
        },
    }
}

/// The array an operation reads, if any.
fn op_base(op: &BlockOp) -> Option<ScalarBase> {
    match *op {
        BlockOp::Load(s, ..) => Some(s),
        BlockOp::Gather1 { src, .. }
        | BlockOp::Gather2 { src, .. }
        | BlockOp::Gather { src, .. } => Some(src),
        BlockOp::Count { axis, .. } => Some(axis),
        _ => None,
    }
}

impl Decoder<'_> {
    /// Whether slab offset `off` may be read at or after instruction `pc`.
    /// A value a branch defines and nothing reads after it needs no merge:
    /// most of a branch's values are its own temporaries, and in a chain of
    /// branches (a recurrence group's member dispatch) merging them all would
    /// cost every row the values of every later arm.
    fn live_at(&self, off: usize, pc: usize) -> bool {
        self.last_read.get(&off).is_some_and(|&p| p >= pc)
            || self
                .array_reads
                .iter()
                .any(|(r, p)| *p >= pc && r.contains(&off))
    }

    fn fresh(&mut self) -> DResult<u16> {
        if self.regs >= u16::MAX as usize {
            return Err("more row registers than a u16 addresses");
        }
        self.regs += 1;
        Ok((self.regs - 1) as u16)
    }

    fn uniform(&mut self, key: UKey, s: ScalarSrc) -> DResult<u16> {
        if let Some(&r) = self.ukeys.get(&key) {
            return Ok(r);
        }
        let r = self.fresh()?;
        self.ukeys.insert(key, r);
        self.uniforms.push((s, r));
        Ok(r)
    }

    /// The register a scalar operand is read from at this point of the body.
    fn src_reg(&mut self, s: ScalarSrc) -> DResult<u16> {
        match s {
            ScalarSrc::Slot(off) => {
                match self.bind.get(&off) {
                    Some(Bind::Reg(r)) => return Ok(*r),
                    Some(Bind::Partial) => {
                        return Err("reads a value only one arm of a branch defines");
                    }
                    None => {}
                }
                if self.body_offs.contains(&off) || self.out_range.contains(&off) {
                    return Err("reads a body value before the pass defines it");
                }
                self.uniform(UKey::Slot(off), s)
            }
            ScalarSrc::Lit(v) => self.uniform(UKey::Lit(v.to_bits()), s),
            ScalarSrc::Param(p) => self.uniform(UKey::Param(p), s),
            ScalarSrc::Time => self.uniform(UKey::Time, s),
            ScalarSrc::State(o) => self.uniform(UKey::State(o), s),
        }
    }

    fn operand(&mut self, o: &Operand) -> DResult<u16> {
        let s = scalar_src(self.prog, o, self.slot_off).ok_or("an array operand")?;
        self.src_reg(s)
    }

    /// The precision instruction `pc` runs under.
    fn prec_at(&self, pc: usize) -> Precision {
        self.prog.precision.get(pc).copied().unwrap_or(self.active)
    }

    /// Append the straight run decoded so far, its registers renamed into
    /// the row register file.
    fn flush(&mut self) -> DResult<()> {
        let b = std::mem::take(&mut self.seg);
        if b.ops.is_empty() && b.written.is_empty() {
            return Ok(());
        }
        if !b.dy.is_empty() {
            return Err("writes dy");
        }
        let mut map = vec![u16::MAX; b.regs];
        for &(s, r) in &b.inputs {
            map[r as usize] = self.src_reg(s)?;
        }
        for r in map.iter_mut() {
            if *r == u16::MAX {
                *r = self.fresh()?;
            }
        }
        for op in &b.ops {
            if let Some(ScalarBase::Slab(off)) = op_base(op)
                && (self.out_range.contains(&off) || self.body_offs.contains(&off))
            {
                return Err("reads an array the sweep builds or the body defines");
            }
            self.ops
                .push(RowOp::Op(map_regs(*op, &|r| map[r as usize])));
        }
        for &off in &b.written {
            self.bind.insert(off, Bind::Reg(map[b.at[&off] as usize]));
        }
        Ok(())
    }

    /// Decode body instructions `lo..hi`.
    fn walk(&mut self, lo: usize, hi: usize) -> DResult<()> {
        let prog = self.prog;
        let mut pc = lo;
        while pc < hi {
            let ins = &prog.instrs[pc];
            match ins {
                Instr::JmpIfZero {
                    cond,
                    n_true,
                    n_false,
                } => {
                    self.flush()?;
                    let c = self.operand(cond)?;
                    let t0 = pc + 1;
                    let f0 = t0 + *n_true as usize;
                    let end = f0 + *n_false as usize;
                    if end > hi {
                        return Err("a branch leaves the body");
                    }
                    let at = self.ops.len();
                    self.ops.push(RowOp::Fault); // placeholder for the `If`
                    let saved = self.bind.clone();
                    self.depth += 1;
                    self.max_depth = self.max_depth.max(self.depth);
                    self.walk(t0, f0)?;
                    self.flush()?;
                    let nt = self.ops.len() - at - 1;
                    let tb = std::mem::replace(&mut self.bind, saved.clone());
                    self.walk(f0, end)?;
                    self.flush()?;
                    let nf = self.ops.len() - at - 1 - nt;
                    self.depth -= 1;
                    let fb = std::mem::replace(&mut self.bind, saved.clone());
                    self.ops[at] = RowOp::If {
                        cond: c,
                        n_true: nt as u32,
                        n_false: nf as u32,
                    };
                    let mut keys: Vec<usize> = tb.keys().chain(fb.keys()).copied().collect();
                    keys.sort_unstable();
                    keys.dedup();
                    for k in keys {
                        let s = saved.get(&k).copied();
                        let (t, f) = (tb.get(&k).copied(), fb.get(&k).copied());
                        if t == s && f == s {
                            continue;
                        }
                        if !self.live_at(k, end) {
                            // Never read again: reading it would be refused.
                            self.bind.insert(k, Bind::Partial);
                            continue;
                        }
                        let m = match (t, f) {
                            (Some(Bind::Reg(a)), Some(Bind::Reg(b))) if a == b => Bind::Reg(a),
                            (Some(Bind::Reg(a)), Some(Bind::Reg(b))) => {
                                let out = self.fresh()?;
                                self.ops.push(RowOp::Merge {
                                    cond: c,
                                    t: a,
                                    f: b,
                                    out,
                                });
                                Bind::Reg(out)
                            }
                            _ => Bind::Partial,
                        };
                        self.bind.insert(k, m);
                    }
                    pc = end;
                    continue;
                }
                Instr::ScalarRead { src, spec, out } => {
                    self.flush()?;
                    let sp = &prog.tables.scalar_reads[*spec as usize];
                    let self_read = match sp.kind {
                        ScalarReadKind::SelfRead { sweep } => {
                            if sweep != self.spec || *src != SrcRef::Slot(self.out) {
                                return Err("reads another sweep's array");
                            }
                            true
                        }
                        _ => {
                            if let SrcRef::Slot(s) = src {
                                let off = self.slot_off[*s as usize];
                                if *s == self.out
                                    || self.body_offs.contains(&off)
                                    || self.bind.contains_key(&off)
                                {
                                    return Err("reads an array the body defines");
                                }
                            }
                            false
                        }
                    };
                    if !prog.tables.slots[*out as usize].scalar {
                        return Err("an array-valued run-time read");
                    }
                    let mut subs = SmallVec::new();
                    for o in &sp.subs {
                        subs.push(self.operand(o)?);
                    }
                    let o = self.fresh()?;
                    self.bind.insert(self.slot_off[*out as usize], Bind::Reg(o));
                    let k = u32::try_from(self.reads.len()).map_err(|_| "too many reads")?;
                    let shape: DimU = match src {
                        SrcRef::Slot(s) => prog.tables.slots[*s as usize].shape.clone(),
                        SrcRef::State(ix) => prog.state_vars[*ix as usize].shape.clone(),
                        SrcRef::Const(d) => prog.tables.const_data[*d as usize].shape.clone(),
                    };
                    self.reads.push(RowRead {
                        strides: super::resolve::rm_strides(&shape),
                        shape,
                        src: *src,
                        spec: *spec,
                        subs,
                        out: o,
                        prec: self.prec_at(pc),
                        self_read,
                        deps: SmallVec::new(),
                        coord: SmallVec::new(),
                    });
                    self.ops.push(RowOp::Read(k));
                }
                // The same at every cell, so the run settles it once.
                Instr::CheckForcing { forcing } => {
                    if !self.forcings.contains(forcing) {
                        self.forcings.push(*forcing);
                    }
                }
                Instr::Fault { .. } => {
                    self.flush()?;
                    self.ops.push(RowOp::Fault);
                }
                Instr::Call { call, out } => {
                    self.flush()?;
                    if !prog.tables.slots[*out as usize].scalar {
                        return Err("an array-valued call");
                    }
                    let cs = &prog.tables.calls[*call as usize];
                    for a in &cs.arrays {
                        if let SrcRef::Slot(s) = a {
                            let off = self.slot_off[*s as usize];
                            if *s == self.out
                                || self.body_offs.contains(&off)
                                || self.bind.contains_key(&off)
                            {
                                return Err("passes an array the body defines to a call");
                            }
                        }
                    }
                    let mut scalars = SmallVec::new();
                    for o in &cs.scalars {
                        scalars.push(self.operand(o)?);
                    }
                    let o = self.fresh()?;
                    self.bind.insert(self.slot_off[*out as usize], Bind::Reg(o));
                    let k = u32::try_from(self.calls.len()).map_err(|_| "too many calls")?;
                    self.calls.push(RowCall {
                        pc,
                        scalars,
                        out: o,
                        prec: self.prec_at(pc),
                    });
                    self.ops.push(RowOp::Call(k));
                }
                Instr::Fill { v, out } if prog.tables.slots[*out as usize].scalar => {
                    // A scalar fill is its operand's value, as a copy is.
                    self.flush()?;
                    let r = self.operand(v)?;
                    self.bind.insert(self.slot_off[*out as usize], Bind::Reg(r));
                }
                _ => {
                    let ok = {
                        let _p = prog
                            .precision
                            .get(pc)
                            .filter(|&&p| p != crate::precision::active())
                            .map(|&p| crate::precision::enter(p));
                        self.seg.decode(prog, ins, self.slot_off)
                    };
                    if !ok {
                        return Err(match ins {
                            Instr::FaultScan { .. } => "a fault scan in the body",
                            Instr::Sweep { .. } => "a nested sweep",
                            Instr::DyWrite { .. } | Instr::Export { .. } => "writes dy or exports",
                            _ => ins.opcode(),
                        });
                    }
                    if self.seg.regs > u16::MAX as usize / 2 {
                        self.flush()?;
                    }
                }
            }
            pc += 1;
        }
        Ok(())
    }
}

/// The row form of the sweep at `spc`, or why it has none.
fn decode(
    prog: &TapeProgram,
    slot_off: &[usize],
    spc: usize,
    read_span: &[(u32, u32)],
) -> DResult<RowSweep> {
    let Instr::Sweep { spec } = &prog.instrs[spc] else {
        unreachable!("a row sweep starts at a Sweep")
    };
    let sw = &prog.tables.sweeps[*spec as usize];
    let body = spc + 1..spc + 1 + sw.body_len as usize;
    if sw.shape.len() < 2 {
        return Err("a one-axis frame");
    }
    let tables = prog.slot_tables();
    // Every slot the body defines, and the coordinates: none may be read
    // outside the body, where the scalar sweep leaves the last cell's
    // values (the row walk leaves none).
    let mut defs: FxHashSet<SlotId> = sw.coords.iter().copied().collect();
    for pc in body.clone() {
        prog.instrs[pc].for_each_def(&tables, |s| {
            defs.insert(s);
        });
    }
    for &s in &defs {
        let (lo, hi) = read_span[s as usize];
        if lo <= hi && ((lo as usize) < body.start || hi as usize >= body.end) {
            return Err("a body value is read outside the body");
        }
    }
    let out_off = slot_off[sw.out as usize];
    let mut body_offs: FxHashSet<usize> = FxHashSet::default();
    for &s in &defs {
        if s != sw.out && !sw.coords.contains(&s) {
            body_offs.insert(slot_off[s as usize]);
        }
    }
    let active = crate::precision::active();
    let mut d = Decoder {
        prog,
        slot_off,
        spec: *spec,
        out: sw.out,
        active,
        regs: 0,
        ops: Vec::new(),
        reads: Vec::new(),
        calls: Vec::new(),
        uniforms: Vec::new(),
        forcings: Vec::new(),
        ukeys: FxHashMap::default(),
        bind: FxHashMap::default(),
        body_offs,
        out_range: out_off..out_off + sw.n_cells(),
        depth: 0,
        max_depth: 0,
        seg: Builder::default(),
        last_read: FxHashMap::default(),
        array_reads: Vec::new(),
    };
    let mut coord_regs = SmallVec::new();
    for &c in &sw.coords {
        let r = d.fresh()?;
        d.bind.insert(slot_off[c as usize], Bind::Reg(r));
        coord_regs.push(r);
    }
    let coord_bind = d.bind.clone();
    let mut bodies = Vec::with_capacity(sw.bodies.len());
    for b in 0..sw.bodies.len() {
        let (at, result) = sw.body(b);
        let (lo, hi) = (body.start + at.start, body.start + at.end);
        d.bind.clone_from(&coord_bind);
        d.last_read.clear();
        d.array_reads.clear();
        for pc in lo..hi {
            prog.instrs[pc].for_each_read(&tables, |s| {
                let slot = &prog.tables.slots[s as usize];
                let off = slot_off[s as usize];
                if slot.scalar {
                    d.last_read.insert(off, pc);
                } else {
                    d.array_reads.push((off..off + slot.elems(), pc));
                }
            });
        }
        if let Operand::Slot(s) = result {
            d.last_read.insert(slot_off[*s as usize], hi);
        }
        let first = d.ops.len();
        d.walk(lo, hi)?;
        d.flush()?;
        let result = d.operand(result)?;
        bodies.push((first..d.ops.len(), result));
    }
    let axis = sw.axis as usize;
    let nd = sw.shape.len();
    let mut strides: SmallVec<[usize; 4]> = SmallVec::from_elem(1, nd);
    for k in (0..nd.saturating_sub(1)).rev() {
        strides[k] = strides[k + 1] * sw.shape[k + 1];
    }
    let nonrec: SmallVec<[usize; 4]> = (0..nd).filter(|&k| k != axis).collect();
    let max_subs = d.reads.iter().map(|r| r.subs.len()).max().unwrap_or(0);
    let mut rs = RowSweep {
        ops: d.ops,
        reads: d.reads,
        call_bytes: row_call_bytes(prog, &d.calls),
        max_ways: 1,
        calls: d.calls,
        uniforms: d.uniforms,
        forcings: d.forcings,
        n_regs: d.regs,
        coord_regs,
        bodies,
        publish: prog.precision.get(spc).copied().unwrap_or(active),
        max_depth: d.max_depth,
        shape: sw.shape.clone(),
        axis,
        strides,
        n_lane: nonrec.len() - usize::from(sw.by_member()),
        nonrec,
        serial: SmallVec::new(),
        place: SmallVec::new(),
        w: 0,
        lane_bits: 0,
        lane_flat: Vec::new(),
        lane_cell: Vec::new(),
        dead: false,
        counts: Default::default(),
        regs: Vec::new(),
        branch_lanes: Vec::new(),
        max_subs,
        ibuf: Vec::new(),
        sbuf: Vec::new(),
        read_tab: Vec::new(),
        lane_tabs: Vec::new(),
        share_funcs: Vec::new(),
    };
    compact_registers(&mut rs);
    analyze_reads(&mut rs);
    if let Err(why) = rs.configure()
        && !rs.demote()
    {
        return Err(why);
    }
    Ok(rs)
}

/// The registers operation `op` reads and the one it defines.
fn op_regs(rs: &RowSweep, op: &RowOp, mut f: impl FnMut(u16, bool)) {
    let mut bop = |b: &BlockOp| match *b {
        BlockOp::Add(a, b, o)
        | BlockOp::Sub(a, b, o)
        | BlockOp::Mul(a, b, o)
        | BlockOp::Div(a, b, o)
        | BlockOp::Bin(_, a, b, o) => {
            f(a, false);
            f(b, false);
            f(o, true);
        }
        BlockOp::Un(_, a, o) | BlockOp::Neg(a, o) => {
            f(a, false);
            f(o, true);
        }
        BlockOp::Select(c, a, b, o) => {
            f(c, false);
            f(a, false);
            f(b, false);
            f(o, true);
        }
        BlockOp::Load(_, _, o) => f(o, true),
        BlockOp::Gather1 { x, out, .. } | BlockOp::Count { x, out, .. } => {
            f(x, false);
            f(out, true);
        }
        BlockOp::Gather2 { a, b, out, .. } => {
            f(a, false);
            f(b, false);
            f(out, true);
        }
        BlockOp::Gather { subs, n, out, .. } => {
            for &r in subs.iter().take(n as usize) {
                f(r, false);
            }
            f(out, true);
        }
    };
    match op {
        RowOp::Op(b) => bop(b),
        RowOp::Read(k) => {
            let rd = &rs.reads[*k as usize];
            for &r in &rd.subs {
                f(r, false);
            }
            f(rd.out, true);
        }
        RowOp::Call(k) => {
            let rc = &rs.calls[*k as usize];
            for &r in &rc.scalars {
                f(r, false);
            }
            f(rc.out, true);
        }
        RowOp::Fault => {}
        RowOp::If { cond, .. } => f(*cond, false),
        RowOp::Merge { cond, t, f: e, out } => {
            f(*cond, false);
            f(*t, false);
            f(*e, false);
            f(*out, true);
        }
    }
}

/// Reuse registers: the decoder gives every value a register of its own, so
/// a long body's register file (registers x lanes) outgrows the caches and
/// every operation streams it from memory. The operations always run in
/// their listed order (a branch only skips some), and each reads its inputs
/// and writes its output lane by lane, so a register is free once the last
/// operation listed that reads it has run: a linear scan over the list
/// renames the registers onto as many as are live at once. The registers
/// filled outside the operations (the values from outside the body, the
/// coordinates) keep registers of their own, and a body's result keeps its
/// register to the body's end. No value moves.
fn compact_registers(rs: &mut RowSweep) {
    let n = rs.n_regs;
    let mut last = vec![usize::MAX; n];
    let mut n_defs = vec![0u32; n];
    for (i, op) in rs.ops.iter().enumerate() {
        op_regs(rs, op, |r, def| {
            if def {
                n_defs[r as usize] += 1;
            } else {
                last[r as usize] = i;
            }
        });
    }
    // A value defined by more than one operation keeps its register (a
    // register freed between two definitions could be another value's by
    // the second).
    for (r, &d) in n_defs.iter().enumerate() {
        if d > 1 {
            last[r] = usize::MAX - 1;
        }
    }
    let mut phys = vec![u16::MAX; n];
    let mut next = 0u16;
    let pinned = rs
        .uniforms
        .iter()
        .map(|&(_, r)| r)
        .chain(rs.coord_regs.iter().copied());
    for r in pinned {
        if phys[r as usize] == u16::MAX {
            phys[r as usize] = next;
            next += 1;
        }
        last[r as usize] = usize::MAX - 1; // never freed
    }
    // A result the operations compute is read after its body's last one.
    let mut results: SmallVec<[(usize, u16); 1]> = SmallVec::new();
    for (ops, r) in &rs.bodies {
        if phys[*r as usize] == u16::MAX {
            last[*r as usize] = usize::MAX - 1;
            results.push((ops.end, *r));
        }
    }
    let mut results = results.into_iter().peekable();
    let mut free: Vec<u16> = Vec::new();
    let mut uses: SmallVec<[u16; 8]> = SmallVec::new();
    let mut defs: SmallVec<[u16; 2]> = SmallVec::new();
    for i in 0..rs.ops.len() {
        uses.clear();
        defs.clear();
        op_regs(rs, &rs.ops[i], |r, def| {
            if def {
                defs.push(r);
            } else {
                uses.push(r);
            }
        });
        let mut alloc = |r: u16, phys: &mut Vec<u16>| {
            if phys[r as usize] == u16::MAX {
                phys[r as usize] = free.pop().unwrap_or_else(|| {
                    next += 1;
                    next - 1
                });
            }
        };
        for &r in &uses {
            // Read before any definition (no lane takes the defining arm
            // on any row): a register of its own, as before.
            alloc(r, &mut phys);
        }
        for &r in &defs {
            alloc(r, &mut phys);
        }
        // Free after the definition, so an operation never writes a register
        // it reads.
        for &r in uses.iter().chain(defs.iter()) {
            let l = last[r as usize];
            if (l == i || l == usize::MAX) && phys[r as usize] != u16::MAX {
                free.push(phys[r as usize]);
                // Released once (an operation may read a register twice).
                last[r as usize] = usize::MAX - 1;
            }
        }
        while let Some((_, r)) = results.next_if(|&(end, _)| end == i + 1) {
            if n_defs[r as usize] == 1 {
                free.push(phys[r as usize]);
            }
        }
    }
    let map = |r: u16| phys[r as usize];
    for op in &mut rs.ops {
        *op = match *op {
            RowOp::Op(b) => RowOp::Op(map_regs(b, &map)),
            RowOp::If {
                cond,
                n_true,
                n_false,
            } => RowOp::If {
                cond: map(cond),
                n_true,
                n_false,
            },
            RowOp::Merge { cond, t, f, out } => RowOp::Merge {
                cond: map(cond),
                t: map(t),
                f: map(f),
                out: map(out),
            },
            other => other,
        };
    }
    for rd in &mut rs.reads {
        for r in rd.subs.iter_mut() {
            *r = map(*r);
        }
        rd.out = map(rd.out);
    }
    for rc in &mut rs.calls {
        for r in rc.scalars.iter_mut() {
            *r = map(*r);
        }
        rc.out = map(rc.out);
    }
    for (_, r) in &mut rs.uniforms {
        *r = map(*r);
    }
    for r in rs.coord_regs.iter_mut() {
        *r = map(*r);
    }
    for (_, r) in &mut rs.bodies {
        *r = map(*r);
    }
    rs.n_regs = next as usize;
}

/// Record, for each read's subscripts, what their values depend on: a
/// subscript that depends on no lane axis is one value across the selected
/// lanes of a row and is decoded once, and a coordinate is never decoded.
/// One pass in operation order (the order they run in; on the lanes an
/// operation selects, a register holds what its last listed definition
/// computed).
fn analyze_reads(rs: &mut RowSweep) {
    if rs.shape.len() > 30 {
        for rd in &mut rs.reads {
            rd.deps = SmallVec::from_elem(VARYING, rd.subs.len());
            rd.coord = SmallVec::from_elem(0, rd.subs.len());
        }
        return;
    }
    let mut deps = vec![VARYING; rs.n_regs];
    for &(_, r) in &rs.uniforms {
        deps[r as usize] = 0;
    }
    for (a, &r) in rs.coord_regs.iter().enumerate() {
        deps[r as usize] = 1 << a;
    }
    let mut reads: Vec<(usize, SmallVec<[u32; 4]>, SmallVec<[u8; 4]>)> = Vec::new();
    for op in &rs.ops {
        match op {
            RowOp::Read(k) => {
                let rd = &rs.reads[*k as usize];
                let d = rd.subs.iter().map(|&r| deps[r as usize]).collect();
                let c = rd
                    .subs
                    .iter()
                    .map(|&r| {
                        rs.coord_regs
                            .iter()
                            .position(|&c| c == r)
                            .map_or(0, |a| a as u8 + 1)
                    })
                    .collect();
                reads.push((*k as usize, d, c));
                deps[rd.out as usize] = VARYING;
            }
            RowOp::Call(k) => deps[rs.calls[*k as usize].out as usize] = VARYING,
            RowOp::Op(BlockOp::Load(_, _, o)) => deps[*o as usize] = 0,
            other => {
                let mut u = 0u32;
                let mut out = None;
                op_regs(rs, other, |r, def| {
                    if def {
                        out = Some(r);
                    } else {
                        u |= deps[r as usize];
                    }
                });
                if let Some(o) = out {
                    deps[o as usize] = u;
                }
            }
        }
    }
    for (k, d, c) in reads {
        rs.reads[k].deps = d;
        rs.reads[k].coord = c;
    }
}

// ---------------------------------------------------------------------------
// Execution.
// ---------------------------------------------------------------------------

/// Per sweep, for row buffers and the storage that grows with batched calls.
const MAX_ROW_SCRATCH_BYTES: usize = 64 << 20;

#[derive(Clone, Copy, Default)]
struct CallBytes {
    per_share: usize,
    per_frame: usize,
}

fn row_call_bytes(prog: &TapeProgram, calls: &[RowCall]) -> CallBytes {
    let direct: FxHashSet<_> = calls.iter().map(|c| func_of(prog, c.pc)).collect();
    let mut costs = FxHashMap::default();
    let mut bytes = CallBytes::default();
    for f in direct {
        let cost = frame_bytes(prog, f, false, &mut costs);
        bytes.per_share = bytes.per_share.saturating_add(cost.per_share);
        bytes.per_frame = bytes.per_frame.saturating_add(cost.per_frame);
    }
    bytes
}

/// Bound scratch for a function context and its children. A context may be
/// reached only in single-frame calls, which can skip the batched body.
/// Function ids are shared by the tapes and decrease along calls.
fn frame_bytes(
    prog: &TapeProgram,
    f: usize,
    single: bool,
    costs: &mut FxHashMap<(usize, bool), CallBytes>,
) -> CallBytes {
    if let Some(&bytes) = costs.get(&(f, single)) {
        return bytes;
    }
    let func = &prog.funcs[f];
    let prime_end = (func.n_const + func.n_segment) as usize;
    let batch_body =
        super::frames_by_instr(func) && (!single || super::direct_result(func).is_some());
    let (fused_context, fused_frame) = if batch_body {
        super::fused::frame_scratch_bytes(func, &func.instrs[prime_end..])
    } else {
        (0, 0)
    };
    let slab = func.slab.total_elems.saturating_mul(size_of::<f64>());
    let args = func
        .params_len
        .saturating_mul(size_of::<f64>())
        .saturating_add((func.state_vars.len() + 1).saturating_mul(size_of::<*const f64>()));
    // A growing slab can double its capacity. The argument Vecs can also
    // start with room for four entries, even for a one-frame share.
    let mut bytes = CallBytes {
        per_share: fused_context,
        per_frame: slab
            .saturating_mul(2)
            .saturating_add(args.saturating_mul(4))
            .saturating_add(fused_frame),
    };
    // Call sites of the same child reuse one context. Remember the largest
    // local batch and the largest batch that scales with the parent frames.
    let mut batches = FxHashMap::default();
    for (pc, ins) in func.instrs.iter().enumerate() {
        if let Instr::Call { call, .. } = ins {
            let child = func.tables.calls[*call as usize].func as usize;
            let n = calls_at(func, pc);
            let (local, scaled): &mut (usize, usize) = batches.entry(child).or_default();
            if pc < prime_end {
                *local = (*local).max(n.min(prime_end - pc));
            } else if batch_body && !single {
                *scaled = (*scaled).max(n);
            } else {
                *local = (*local).max(n);
            }
        }
    }
    for (child, (local, scaled)) in batches {
        let cost = frame_bytes(func, child, scaled == 0 && local == 1, costs);
        // `max(local, scaled * frames)` is bounded by this sum for frames >= 1.
        let extra = local.saturating_sub(scaled);
        bytes.per_share = bytes
            .per_share
            .saturating_add(cost.per_share)
            .saturating_add(extra.saturating_mul(cost.per_frame));
        bytes.per_frame = bytes
            .per_frame
            .saturating_add(scaled.saturating_mul(cost.per_frame));
    }
    costs.insert((f, single), bytes);
    bytes
}

fn reserve_row_buffer<T>(buf: &mut Vec<T>, len: usize) -> DResult<()> {
    buf.try_reserve_exact(len.saturating_sub(buf.len()))
        .map_err(|_| "cannot allocate row scratch")
}

impl RowSweep {
    /// The operations and the result register of the row at serial position
    /// `sig`: a recurrence group's member axis is the last serial one.
    fn body(&self, sig: &[usize]) -> (std::ops::Range<usize>, u16) {
        let (ops, result) = match sig.last() {
            Some(&m) if self.bodies.len() > 1 => &self.bodies[m],
            _ => &self.bodies[0],
        };
        (ops.clone(), *result)
    }

    /// Lay the lanes out for the first `n_lane` non-recurrence axes.
    fn configure(&mut self) -> DResult<()> {
        let lane_axes = &self.nonrec[..self.n_lane];
        let w = lane_axes
            .iter()
            .try_fold(1usize, |w, &k| w.checked_mul(self.shape[k]))
            .ok_or("row width overflows")?;
        if w < 2 {
            return Err("fewer than two cells per row");
        }
        // One flat offset and n_lane coordinates per lane, plus two lane lists per depth.
        let index_cols = (1 + self.n_lane).saturating_add(self.max_depth.saturating_mul(2));
        // The read scratch: a position per subscript and an offset, a state,
        // and (at most) one offset table per read.
        let read_bytes = (self.max_subs + 1 + self.reads.len()) * size_of::<i64>() + 1;
        let bytes_per_lane = (self.n_regs * size_of::<f64>())
            .saturating_add(index_cols.saturating_mul(size_of::<usize>()))
            .saturating_add(self.call_bytes.per_frame)
            .saturating_add(read_bytes);
        let remaining = MAX_ROW_SCRATCH_BYTES
            .checked_sub(w.saturating_mul(bytes_per_lane))
            .filter(|&bytes| bytes >= self.call_bytes.per_share)
            .ok_or("row scratch exceeds the byte budget")?;
        let max_ways = remaining
            .checked_div(self.call_bytes.per_share)
            .unwrap_or(usize::MAX);
        let n_coords = w * self.n_lane;
        let n_values = w * self.n_regs;
        let n_branch = 2 * self.max_depth * w;
        reserve_row_buffer(&mut self.lane_flat, w)?;
        reserve_row_buffer(&mut self.lane_cell, n_coords)?;
        reserve_row_buffer(&mut self.regs, n_values)?;
        reserve_row_buffer(&mut self.branch_lanes, n_branch)?;
        reserve_row_buffer(&mut self.ibuf, (self.max_subs + 1) * w)?;
        reserve_row_buffer(&mut self.sbuf, w)?;

        self.serial.clear();
        self.serial.push(self.axis);
        self.serial
            .extend(self.nonrec[self.n_lane..].iter().copied());
        self.w = w;
        self.max_ways = max_ways;
        self.lane_bits = lane_axes.iter().fold(0, |b, &k| b | 1u32 << k.min(30));
        self.place = SmallVec::from_elem((false, 0), self.shape.len());
        for (i, &k) in self.serial.iter().enumerate() {
            self.place[k] = (true, i);
        }
        for (i, &k) in self.nonrec[..self.n_lane].iter().enumerate() {
            self.place[k] = (false, i);
        }
        self.lane_flat.clear();
        self.lane_cell.clear();
        let mut c: SmallVec<[usize; 4]> = SmallVec::from_elem(0, lane_axes.len());
        for _ in 0..w {
            self.lane_flat.push(
                lane_axes
                    .iter()
                    .zip(&c)
                    .map(|(&k, &x)| x * self.strides[k])
                    .sum(),
            );
            self.lane_cell.extend(c.iter().copied());
            for i in (0..c.len()).rev() {
                c[i] += 1;
                if c[i] < self.shape[lane_axes[i]] {
                    break;
                }
                c[i] = 0;
            }
        }
        self.regs.clear();
        self.regs.resize(n_values, 0.0);
        self.branch_lanes.resize(n_branch, 0);
        self.ibuf.clear();
        self.ibuf.resize((self.max_subs + 1) * w, 0);
        self.sbuf.clear();
        self.sbuf.resize(w, 0);
        self.lane_tables();
        Ok(())
    }

    /// The per-lane offset tables of this lane layout. A read subscripting a
    /// lane axis by that axis's own coordinate (the usual `index(V, i, …)` at
    /// the cell) reads at an offset each lane knows before the row runs; the
    /// table holds the sum of those terms when every lane's coordinate is in
    /// the source's range.
    fn lane_tables(&mut self) {
        let mut keys: FxHashMap<SmallVec<[(usize, i64); 4]>, u32> = FxHashMap::default();
        self.lane_tabs.clear();
        self.read_tab.clear();
        let nl = self.n_lane;
        for rd in &self.reads {
            let mut key: SmallVec<[(usize, i64); 4]> = SmallVec::new();
            let mut ok = true;
            for d in 0..rd.subs.len() {
                let a = rd.coord[d] as usize;
                if a == 0 {
                    continue;
                }
                let (serial, i) = self.place[a - 1];
                if serial {
                    continue;
                }
                let n = if rd.self_read {
                    self.shape[d]
                } else {
                    rd.shape[d]
                };
                if a != d + 1 || self.shape[d] > n {
                    ok = false;
                    break;
                }
                key.push((i, rd.strides[d]));
            }
            if !ok || key.is_empty() {
                self.read_tab.push(None);
                continue;
            }
            let next = self.lane_tabs.len() as u32;
            let t = *keys.entry(key.clone()).or_insert(next);
            if t == next {
                let tab = (0..self.w)
                    .map(|l| {
                        key.iter()
                            .map(|&(i, st)| self.lane_cell[l * nl + i] as i64 * st)
                            .sum()
                    })
                    .collect();
                self.lane_tabs.push(tab);
            }
            self.read_tab.push(Some(t));
        }
    }

    /// Walk the innermost remaining lane axis serially; `false` when no
    /// configuration with two or more lanes is left.
    fn demote(&mut self) -> bool {
        while self.n_lane > 0 {
            self.n_lane -= 1;
            bump(|st| st.demotions += 1);
            if self.configure().is_ok() {
                return true;
            }
        }
        false
    }

    /// Fill the registers that hold one value across a run: the values read
    /// from outside the body, and the lane axes' coordinates.
    ///
    /// # Safety
    /// As for [`RowCodes::run`].
    unsafe fn fill_fixed(&mut self, env: &Env, slab: Slab) {
        let w = self.w;
        for &(s, r) in &self.uniforms {
            // SAFETY: decoded against this slab's layout.
            let v = unsafe { super::interp::scalar_get(&s, env, slab) };
            self.regs[r as usize * w..(r as usize + 1) * w].fill(v);
        }
        let nl = self.n_lane;
        for (i, &k) in self.nonrec[..nl].iter().enumerate() {
            let r = self.coord_regs[k] as usize;
            for l in 0..w {
                self.regs[r * w + l] = (self.lane_cell[l * nl + i] + 1) as f64;
            }
        }
    }

    /// # Safety
    /// As for [`RowCodes::run`].
    unsafe fn run(
        &mut self,
        env: &Env,
        slab: Slab,
        spc: usize,
        from: usize,
        funcs: &mut Funcs,
        threads: usize,
    ) -> Outcome {
        if self.dead {
            return Outcome::Scalar {
                step: from,
                resume: false,
            };
        }
        let Instr::Sweep { spec } = &env.prog.instrs[spc] else {
            unreachable!("a row sweep starts at a Sweep")
        };
        let sw = &env.prog.tables.sweeps[*spec as usize];
        // SAFETY: the caller's contract.
        unsafe { self.fill_fixed(env, slab) };
        let out = slab.slot(sw.out);
        let n_steps = self.shape[self.axis];
        let mut s = from;
        while s < n_steps {
            // SAFETY: the caller's contract; `out` is the frame's array.
            match unsafe { self.step(env, slab, out, s, funcs, threads) } {
                Ok(()) => s += 1,
                Err(abort @ (Abort::Fault | Abort::CallFault)) => {
                    return Outcome::Scalar {
                        step: s,
                        resume: matches!(abort, Abort::Fault),
                    };
                }
                Err(Abort::Unavailable) => {
                    let before = self.n_lane;
                    if !self.demote() {
                        self.dead = true;
                        if log_enabled() {
                            eprintln!("sweep rows: `{}`: scalar (reads within a row)", sw.var);
                        }
                        return Outcome::Scalar {
                            step: s,
                            resume: false,
                        };
                    }
                    if log_enabled() {
                        eprintln!(
                            "sweep rows: `{}`: lane axes {} -> {} ({} lanes)",
                            sw.var, before, self.n_lane, self.w
                        );
                    }
                    // SAFETY: as above.
                    unsafe { self.fill_fixed(env, slab) };
                }
            }
        }
        if log_enabled() {
            let c = |i: usize| self.counts[i].swap(0, std::sync::atomic::Ordering::Relaxed);
            let (rows, ops, lanes, on) = (c(0), c(1), c(2), c(3));
            eprintln!(
                "sweep rows: `{}`: ran {rows} rows, {ops} operations, {lanes} lane-operations, {on} selected ({:.1}%)",
                sw.var,
                100.0 * on as f64 / lanes.max(1) as f64
            );
        }
        Outcome::Done
    }

    /// Publish every cell of recurrence step `s`, one row per position of
    /// the other serial axes.
    ///
    /// # Safety
    /// As for [`RowCodes::run`].
    unsafe fn step(
        &mut self,
        env: &Env,
        slab: Slab,
        out: *mut f64,
        s: usize,
        funcs: &mut Funcs,
        threads: usize,
    ) -> Result<(), Abort> {
        let ways = self.ways(threads);
        // Release the function scratch of shares outside the current split.
        self.share_funcs.truncate(ways - 1);
        let ns = self.serial.len();
        let mut sig: SmallVec<[usize; 4]> = SmallVec::from_elem(0, ns);
        sig[0] = s;
        loop {
            // SAFETY: the caller's contract.
            unsafe { self.row(env, slab, out, &sig, funcs, ways)? };
            let mut k = ns;
            loop {
                if k <= 1 {
                    return Ok(());
                }
                k -= 1;
                sig[k] += 1;
                if sig[k] < self.shape[self.serial[k]] {
                    break;
                }
                sig[k] = 0;
            }
        }
    }

    /// Run the body over the row at serial position `sig` and publish it.
    ///
    /// # Safety
    /// As for [`RowCodes::run`].
    unsafe fn row(
        &mut self,
        env: &Env,
        slab: Slab,
        out: *mut f64,
        sig: &[usize],
        funcs: &mut Funcs,
        ways: usize,
    ) -> Result<(), Abort> {
        let prog = env.prog;
        let w = self.w;
        let (ops, result) = self.body(sig);
        let mut base = 0usize;
        for (i, &k) in self.serial.iter().enumerate() {
            let r = self.coord_regs[k] as usize;
            self.regs[r * w..(r + 1) * w].fill((sig[i] + 1) as f64);
            base += sig[i] * self.strides[k];
        }
        if log_enabled() {
            self.counts[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let r = if ways <= 1 {
            let cx = RowCx {
                prog,
                env,
                slab,
                regs: self.regs.as_mut_ptr(),
                branch_lanes: self.branch_lanes.as_mut_ptr(),
                ibuf: self.ibuf.as_mut_ptr(),
                sbuf: self.sbuf.as_mut_ptr(),
                rs: self,
                sig,
                funcs: std::cell::RefCell::new(funcs),
                lo: 0,
                hi: w,
            };
            // SAFETY: the registers and branch lists are this sweep's own
            // buffers, sized by `configure`; the caller's contract for the rest.
            unsafe { cx.exec(ops.start, ops.end, None, 0) }
        } else {
            bump(|st| {
                st.splits += 1;
                st.max_ways = st.max_ways.max(ways);
            });
            // SAFETY: as above.
            unsafe { self.row_split(prog, env, slab, sig, funcs, ways) }
        };
        r?;
        let res = &self.regs[result as usize * w..(result as usize + 1) * w];
        for (l, &v) in res.iter().enumerate() {
            // SAFETY: a frame cell's offset lies in the frame's array.
            unsafe { *out.add(base + self.lane_flat[l]) = self.publish.round(v) };
        }
        Ok(())
    }
}

impl RowSweep {
    /// The shares a row splits into: one per thread of the executor's budget
    /// when every share gets at least
    /// [`MIN_ROW_LANES`] lanes and [`ROW_WORK_PER_SHARE`] lane-operations,
    /// else one. Lanes are independent, so the split changes no value.
    fn ways(&self, budget: usize) -> usize {
        let budget = budget.min(self.max_ways);
        #[cfg(not(target_arch = "wasm32"))]
        {
            if budget <= 1 {
                return 1;
            }
            if super::par::forced() {
                return budget.min(self.w);
            }
            // A row runs one of the bodies.
            let ops = self.ops.len() / self.bodies.len();
            let work = self.w.saturating_mul(ops.max(1));
            budget
                .min(self.w / MIN_ROW_LANES)
                .min(work / ROW_WORK_PER_SHARE)
                .max(1)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = budget;
            1
        }
    }

    /// Run the row's body split `ways` wide on [`super::pool`]: share `k`
    /// runs every operation over its own contiguous range of lanes, with its
    /// own function contexts. Shares write disjoint lanes of the registers
    /// and branch lists and read nothing another share writes (a row reads no cell
    /// of itself), so each lane computes what it computes serially.
    ///
    /// # Safety
    /// As for [`RowCodes::run`].
    #[cfg(not(target_arch = "wasm32"))]
    unsafe fn row_split(
        &mut self,
        prog: &TapeProgram,
        env: &Env,
        slab: Slab,
        sig: &[usize],
        funcs: &mut Funcs,
        ways: usize,
    ) -> Result<(), Abort> {
        use std::sync::atomic::{AtomicU8, Ordering};
        if self.share_funcs.len() < ways - 1 {
            self.share_funcs.resize_with(ways - 1, Vec::new);
        }
        let mut share_funcs = std::mem::take(&mut self.share_funcs);
        let res: SmallVec<[AtomicU8; 16]> = (0..ways).map(|_| AtomicU8::new(0)).collect();
        let regs = self.regs.as_mut_ptr();
        let branch_lanes = self.branch_lanes.as_mut_ptr();
        let ibuf = self.ibuf.as_mut_ptr();
        let sbuf = self.sbuf.as_mut_ptr();
        let sh = Share {
            prog,
            env,
            slab,
            rs: self,
            regs,
            branch_lanes,
            ibuf,
            sbuf,
            sig,
            funcs0: funcs,
            funcs: share_funcs.as_mut_ptr(),
            res: &res[..],
            precision: crate::precision::active(),
            ways,
        };
        super::pool::run(ways, &|k| {
            let sh = &sh;
            let w = sh.rs.w;
            let (lo, hi) = (w * k / sh.ways, w * (k + 1) / sh.ways);
            if lo >= hi {
                return;
            }
            // The caller's precision is thread-local; carry it over.
            let _p = crate::precision::enter(sh.precision);
            // SAFETY: share `k` runs once per dispatch, so its function
            // contexts have one user.
            let f = unsafe {
                if k == 0 {
                    &mut *sh.funcs0
                } else {
                    &mut *sh.funcs.add(k - 1)
                }
            };
            let cx = RowCx {
                prog: sh.prog,
                env: sh.env,
                slab: sh.slab,
                rs: sh.rs,
                regs: sh.regs,
                branch_lanes: sh.branch_lanes,
                ibuf: sh.ibuf,
                sbuf: sh.sbuf,
                sig: sh.sig,
                funcs: std::cell::RefCell::new(f),
                lo,
                hi,
            };
            // SAFETY: the shares' lanes are disjoint; the caller's contract.
            let ops = sh.rs.body(sh.sig).0;
            let code = match unsafe { cx.exec(ops.start, ops.end, None, 0) } {
                Ok(()) => 0,
                Err(Abort::Unavailable) => 1,
                Err(Abort::Fault) => 2,
                Err(Abort::CallFault) => 3,
            };
            sh.res[k].store(code, Ordering::Relaxed);
        });
        self.share_funcs = share_funcs;
        // Leave the remainder to scalar replay after a call fault. Otherwise
        // prefer demotion, which can keep more steps row-wise.
        let codes: SmallVec<[u8; 16]> = res.iter().map(|a| a.load(Ordering::Relaxed)).collect();
        if codes.contains(&3) {
            Err(Abort::CallFault)
        } else if codes.contains(&1) {
            Err(Abort::Unavailable)
        } else if codes.contains(&2) {
            Err(Abort::Fault)
        } else {
            Ok(())
        }
    }

    #[cfg(target_arch = "wasm32")]
    unsafe fn row_split(
        &mut self,
        _: &TapeProgram,
        _: &Env,
        _: Slab,
        _: &[usize],
        _: &mut Funcs,
        _: usize,
    ) -> Result<(), Abort> {
        unreachable!("rows never split on wasm")
    }
}

/// Lanes each share of a split row must get.
const MIN_ROW_LANES: usize = 4;

/// Lane-operations each share of a split row must get (as
/// `par::MIN_WORK_PER_WORKER`).
const ROW_WORK_PER_SHARE: usize = 1 << 14;

/// What the shares of a split row read.
#[cfg(not(target_arch = "wasm32"))]
struct Share<'a> {
    prog: &'a TapeProgram,
    env: &'a Env<'a>,
    slab: Slab<'a>,
    rs: &'a RowSweep,
    regs: *mut f64,
    branch_lanes: *mut usize,
    ibuf: *mut i64,
    sbuf: *mut u8,
    sig: &'a [usize],
    funcs0: *mut Funcs,
    funcs: *mut Funcs,
    res: &'a [std::sync::atomic::AtomicU8],
    precision: Precision,
    ways: usize,
}

// SAFETY: the shares of one dispatch read the program, environment and slab
// (which nothing writes during the row but the shares' own lanes of the
// registers and branch lists), and each owns one function context.
#[cfg(not(target_arch = "wasm32"))]
unsafe impl Sync for Share<'_> {}

/// One row's execution context.
struct RowCx<'a> {
    prog: &'a TapeProgram,
    env: &'a Env<'a>,
    slab: Slab<'a>,
    rs: &'a RowSweep,
    regs: *mut f64,
    branch_lanes: *mut usize,
    /// Read scratch (see [`RowSweep::ibuf`]), lane-major like the registers.
    ibuf: *mut i64,
    sbuf: *mut u8,
    sig: &'a [usize],
    funcs: std::cell::RefCell<&'a mut Funcs>,
    /// The lanes this context runs: a share of the row.
    lo: usize,
    hi: usize,
}

// Keep a contiguous loop for full shares so kernels can vectorize it.
macro_rules! for_lanes {
    ($cx:expr, $lanes:expr, |$l:ident| $body:block) => {
        match $lanes {
            Some(lanes) => {
                for &$l in lanes $body
            }
            None => {
                for $l in $cx.lo..$cx.hi $body
            }
        }
    };
}

impl RowCx<'_> {
    /// Count one operation over `lanes` (diagnostics).
    #[cold]
    fn count(&self, lanes: Option<&[usize]>) {
        use std::sync::atomic::Ordering::Relaxed;
        let n = (self.hi - self.lo) as u64;
        let on = lanes.map_or(n, |s| s.len() as u64);
        self.rs.counts[1].fetch_add(1, Relaxed);
        self.rs.counts[2].fetch_add(n, Relaxed);
        self.rs.counts[3].fetch_add(on, Relaxed);
    }

    #[inline(always)]
    fn reg(&self, r: u16) -> *mut f64 {
        self.regs.wrapping_add(r as usize * self.rs.w)
    }

    #[inline(always)]
    fn base(&self, b: ScalarBase) -> *const f64 {
        match b {
            ScalarBase::Slab(o) => self.slab.at(o),
            ScalarBase::State(ix) => state_ptr(self.env, ix),
            ScalarBase::Const(d) => self.env.prog.tables.const_data[d as usize].values.as_ptr(),
        }
    }

    /// Run operations `lo..hi` over `lanes` (the full share when `None`),
    /// at branch depth `depth`. An empty arm is skipped by the caller.
    ///
    /// # Safety
    /// As for [`RowCodes::run`]; the registers hold `n_regs * w` values and
    /// the branch lists hold `2 * max_depth * w` indices, with a disjoint
    /// range for each share and branch depth.
    unsafe fn exec(
        &self,
        lo: usize,
        hi: usize,
        lanes: Option<&[usize]>,
        depth: usize,
    ) -> Result<(), Abort> {
        let w = self.rs.w;
        let ops = &self.rs.ops;
        let mut i = lo;
        while i < hi {
            match ops[i] {
                // SAFETY: the caller's contract.
                RowOp::Op(op) => {
                    if log_enabled() {
                        self.count(lanes);
                    }
                    unsafe { self.op(op, lanes)? }
                }
                RowOp::Read(k) => unsafe { self.read(k as usize, lanes)? },
                RowOp::Call(k) => unsafe { self.call(&self.rs.calls[k as usize], lanes)? },
                RowOp::Fault => return Err(Abort::Fault),
                RowOp::If {
                    cond,
                    n_true,
                    n_false,
                } => {
                    let t0 = i + 1;
                    let f0 = t0 + n_true as usize;
                    let end = f0 + n_false as usize;
                    let ts = self.branch_lanes.wrapping_add(2 * depth * w + self.lo);
                    let fs = ts.wrapping_add(w);
                    let c = self.reg(cond);
                    let (mut nt, mut nf) = (0usize, 0usize);
                    // SAFETY: each list has room for this share's lanes.
                    // Nested calls write only to lists at deeper levels.
                    unsafe {
                        for_lanes!(self, lanes, |l| {
                            if *c.add(l) != 0.0 {
                                *ts.add(nt) = l;
                                nt += 1;
                            } else {
                                *fs.add(nf) = l;
                                nf += 1;
                            }
                        });
                        if nt > 0 {
                            let active = if nf == 0 {
                                lanes
                            } else {
                                Some(std::slice::from_raw_parts(ts, nt))
                            };
                            self.exec(t0, f0, active, depth + 1)?;
                        }
                        if nf > 0 {
                            let active = if nt == 0 {
                                lanes
                            } else {
                                Some(std::slice::from_raw_parts(fs, nf))
                            };
                            self.exec(f0, end, active, depth + 1)?;
                        }
                    }
                    i = end;
                    continue;
                }
                RowOp::Merge { cond, t, f, out } => {
                    let (c, t, f, o) = (self.reg(cond), self.reg(t), self.reg(f), self.reg(out));
                    #[cfg(test)]
                    let mut written = 0;
                    for_lanes!(self, lanes, |l| {
                        #[cfg(test)]
                        {
                            written += 1;
                        }
                        // SAFETY: registers hold `w` lanes each.
                        unsafe {
                            *o.add(l) = if *c.add(l) != 0.0 {
                                *t.add(l)
                            } else {
                                *f.add(l)
                            }
                        };
                    });
                    #[cfg(test)]
                    if lanes.is_some() {
                        bump(|st| {
                            st.masked_merges += 1;
                            st.masked_merge_lanes += written;
                        });
                    }
                }
            }
            i += 1;
        }
        Ok(())
    }

    /// One decoded scalar operation over the selected lanes.
    ///
    /// # Safety
    /// As for [`Self::exec`].
    #[inline(never)]
    unsafe fn op(&self, op: BlockOp, lanes: Option<&[usize]>) -> Result<(), Abort> {
        macro_rules! lanes2 {
            ($a:expr, $b:expr, $o:expr, |$x:ident, $y:ident| $e:expr) => {{
                let (a, b, o) = (self.reg($a), self.reg($b), self.reg($o));
                for_lanes!(self, lanes, |l| {
                    // SAFETY: registers hold `w` lanes each.
                    unsafe {
                        let $x = *a.add(l);
                        let $y = *b.add(l);
                        *o.add(l) = $e;
                    }
                });
            }};
        }
        let gathers = &self.prog.tables.data_gathers;
        match op {
            BlockOp::Add(a, b, o) => lanes2!(a, b, o, |x, y| x + y),
            BlockOp::Sub(a, b, o) => lanes2!(a, b, o, |x, y| x - y),
            BlockOp::Mul(a, b, o) => lanes2!(a, b, o, |x, y| x * y),
            BlockOp::Div(a, b, o) => lanes2!(a, b, o, |x, y| x / y),
            BlockOp::Bin(k, a, b, o) => match k {
                ScalarBin::Lt => lanes2!(a, b, o, |x, y| ScalarBin::Lt.apply(x, y)),
                ScalarBin::Le => lanes2!(a, b, o, |x, y| ScalarBin::Le.apply(x, y)),
                ScalarBin::Gt => lanes2!(a, b, o, |x, y| ScalarBin::Gt.apply(x, y)),
                ScalarBin::Ge => lanes2!(a, b, o, |x, y| ScalarBin::Ge.apply(x, y)),
                ScalarBin::Eq => lanes2!(a, b, o, |x, y| ScalarBin::Eq.apply(x, y)),
                ScalarBin::Ne => lanes2!(a, b, o, |x, y| ScalarBin::Ne.apply(x, y)),
                ScalarBin::Min => lanes2!(a, b, o, |x, y| ScalarBin::Min.apply(x, y)),
                ScalarBin::Max => lanes2!(a, b, o, |x, y| ScalarBin::Max.apply(x, y)),
                ScalarBin::Fn(f) => lanes2!(a, b, o, |x, y| f(x, y)),
            },
            BlockOp::Un(f, a, o) => {
                let (a, o) = (self.reg(a), self.reg(o));
                #[cfg(test)]
                let mut evaluated = 0;
                for_lanes!(self, lanes, |l| {
                    #[cfg(test)]
                    {
                        evaluated += 1;
                    }
                    // SAFETY: registers hold `w` lanes each.
                    unsafe { *o.add(l) = f(*a.add(l)) };
                });
                #[cfg(test)]
                bump(|st| st.unary_lanes += evaluated);
            }
            BlockOp::Neg(a, o) => {
                let (a, o) = (self.reg(a), self.reg(o));
                for_lanes!(self, lanes, |l| {
                    // SAFETY: as above.
                    unsafe { *o.add(l) = -*a.add(l) };
                });
            }
            BlockOp::Select(c, a, b, o) => {
                let (c, a, b, o) = (self.reg(c), self.reg(a), self.reg(b), self.reg(o));
                for_lanes!(self, lanes, |l| {
                    // SAFETY: as above.
                    unsafe {
                        let (cv, x, y) = (*c.add(l), *a.add(l), *b.add(l));
                        *o.add(l) = if cv != 0.0 { x } else { y };
                    }
                });
            }
            BlockOp::Load(b, at, o) => {
                // SAFETY: the decoded position lies in its source.
                let v = unsafe { *self.base(b).add(at) };
                let o = self.reg(o);
                for_lanes!(self, lanes, |l| {
                    // SAFETY: as above.
                    unsafe { *o.add(l) = v };
                });
            }
            BlockOp::Gather1 {
                src,
                x,
                n,
                spec,
                out,
            } => {
                let (x, o, base) = (self.reg(x), self.reg(out), self.base(src));
                for_lanes!(self, lanes, |l| {
                    // SAFETY: a position inside `1..=n` lies in the source;
                    // anything else resolves through the spec.
                    unsafe {
                        let v = *x.add(l);
                        let k = subscript_of(v);
                        *o.add(l) = if k >= 1 && k <= n as i64 {
                            *base.add((k - 1) as usize)
                        } else {
                            gather_one(&gathers[spec as usize], base, &[v]).ok_or(Abort::Fault)?
                        };
                    }
                });
            }
            BlockOp::Gather2 {
                src,
                a,
                b,
                n0,
                n1,
                spec,
                out,
            } => {
                let (a, b, o, base) = (self.reg(a), self.reg(b), self.reg(out), self.base(src));
                for_lanes!(self, lanes, |l| {
                    // SAFETY: as for `Gather1`.
                    unsafe {
                        let v = [*a.add(l), *b.add(l)];
                        *o.add(l) =
                            match DataGatherSpec::direct_offset(&[n0 as usize, n1 as usize], &v) {
                                Some(p) => *base.add(p),
                                None => gather_one(&gathers[spec as usize], base, &v)
                                    .ok_or(Abort::Fault)?,
                            };
                    }
                });
            }
            BlockOp::Gather {
                src,
                subs,
                n,
                spec,
                out,
            } => {
                let (o, base) = (self.reg(out), self.base(src));
                let n = n as usize;
                for_lanes!(self, lanes, |l| {
                    let mut v = [0.0f64; 4];
                    for d in 0..n {
                        // SAFETY: as above.
                        v[d] = unsafe { *self.reg(subs[d]).add(l) };
                    }
                    // SAFETY: the spec resolves only positions in its source.
                    unsafe {
                        *o.add(l) = gather_one(&gathers[spec as usize], base, &v[..n])
                            .ok_or(Abort::Fault)?
                    };
                });
            }
            BlockOp::Count {
                rel,
                axis,
                lo,
                n,
                sorted,
                x,
                out,
            } => {
                // SAFETY: the decoded window lies in the axis's box.
                let win = unsafe {
                    std::slice::from_raw_parts(self.base(axis).add(lo as usize), n as usize)
                };
                let bisect = count_bisects(win, sorted);
                let (x, o) = (self.reg(x), self.reg(out));
                for_lanes!(self, lanes, |l| {
                    // SAFETY: as above.
                    unsafe { *o.add(l) = count_one(rel, win, bisect, *x.add(l)) };
                });
            }
        }
        Ok(())
    }

    /// [`Instr::Call`] over the selected lanes: one batched execution of
    /// the function with a frame per lane ([`super::interp::run_frames`]),
    /// each frame computing what the lone call at that cell computes. A
    /// fault the frames latch is not the caller's: it is dropped, and the
    /// row stops, so the scalar sweep latches it as before.
    ///
    /// # Safety
    /// As for [`Self::exec`].
    unsafe fn call(&self, rc: &RowCall, lanes: Option<&[usize]>) -> Result<(), Abort> {
        let prog = self.prog;
        let env = self.env;
        let Instr::Call { call, .. } = &prog.instrs[rc.pc] else {
            unreachable!("a row call is a call")
        };
        let spec = &prog.tables.calls[*call as usize];
        let mut funcs = self.funcs.borrow_mut();
        let mut ff = take_frames(prog, rc.pc, &mut funcs);
        ff.args.clear();
        let o = self.reg(rc.out);
        for_lanes!(self, lanes, |l| {
            for a in &spec.arrays {
                ff.args.arrays.push(src_base(a, env, self.slab).0);
            }
            for &r in &rc.scalars {
                // SAFETY: registers hold `w` lanes each.
                ff.args.scalars.push(unsafe { *self.reg(r).add(l) });
            }
            ff.args.targets.push(o.wrapping_add(l));
            ff.args.n += 1;
        });
        let _p = (rc.prec != crate::precision::active()).then(|| crate::precision::enter(rc.prec));
        let scope = crate::simulate_array::eval::FaultScope::enter();
        // SAFETY: the array arguments are sources the body does not
        // write, and each target is this call's register at its lane. A row
        // splits its lanes across threads itself: the body runs whole.
        let direct = unsafe { run_frames(&mut ff, env.t, env.forcing, env.declared, false, 1) };
        let faulted = scope.take().is_some();
        drop(scope);
        if faulted {
            // Priming can fault before the first frame runs. Drop this
            // context and its nested calls so scalar replay primes them.
            return Err(Abort::CallFault);
        }
        if !direct {
            let mut k = 0;
            for_lanes!(self, lanes, |l| {
                // SAFETY: frame `k`'s result is one value.
                unsafe { *o.add(l) = *ff.result(k) };
                k += 1;
            });
        }
        // As a scalar call: a priming call's context goes as it returns.
        if keeps_frames(prog, rc.pc) {
            funcs[func_of(prog, rc.pc)] = Some(ff);
        }
        Ok(())
    }

    /// [`Instr::ScalarRead`] over the selected lanes. Each subscript is
    /// either ONE value across the selected lanes (a serial axis's
    /// coordinate, or a value that depends on no lane axis; decoded once) or
    /// a value per lane (a lane axis's coordinate, from the lane's own
    /// position or the layout's offset table, or decoded lane by lane into
    /// the read scratch). The element's offset is a row constant plus, when
    /// some subscript is per lane, a per-lane part.
    ///
    /// A self-read makes the scalar sweep's checks: inside the frame,
    /// strictly before the lane's own cell in sweep order (else a fault), and
    /// published by this walk, i.e. at a serial position before the row's
    /// (else unavailable). The row stops at the FIRST selected lane, in lane
    /// order, that fails one, as a lane-by-lane walk would. The comparisons
    /// run axis by axis and stay scalar while every lane agrees (a lane
    /// axis's own coordinate never decides one; a row value against the
    /// row's serial position decides every lane at once), going lane by
    /// lane only from an axis where the lanes can differ.
    ///
    /// # Safety
    /// As for [`Self::exec`]; the read scratch holds `(max_subs + 1) * w`
    /// positions and `w` states.
    unsafe fn read(&self, k: usize, lanes: Option<&[usize]>) -> Result<(), Abort> {
        let rs = self.rs;
        let rd = &rs.reads[k];
        let tab = rs.read_tab[k].map(|t| rs.lane_tabs[t as usize].as_ptr());
        let w = rs.w;
        let ptr: *const f64 = match rd.src {
            SrcRef::Slot(s) => self.slab.slot(s),
            SrcRef::State(ix) => state_ptr(self.env, ix),
            SrcRef::Const(d) => self.env.prog.tables.const_data[d as usize].values.as_ptr(),
        };
        let o = self.reg(rd.out);
        let nd = rd.subs.len();
        let nl = rs.n_lane;
        let cell = |d: usize| self.ibuf.wrapping_add(d * w);
        let off = self.ibuf.wrapping_add(nd * w);
        let st = self.sbuf;
        // Lane states: OUT (a subscript out of range), DONE / BEFORE (the
        // order comparison decided / its answer).
        const OUT: u8 = 1;
        const DONE: u8 = 2;
        const BEFORE: u8 = 4;
        let first = match lanes {
            None => self.lo,
            Some([]) => return Ok(()),
            Some(s) => s[0],
        };
        // SAFETY: the scratch and registers hold `w` lanes each.
        unsafe {
            // Pass 1: each subscript's value(s), range and offset.
            let mut one: SmallVec<[Option<i64>; 8]> = SmallVec::from_elem(None, nd);
            let mut off0 = 0i64;
            let mut all_out = false;
            let mut per_lane = false;
            for (d, &r) in rd.subs.iter().enumerate() {
                let src = self.reg(r);
                // A self-read is checked against the frame.
                let n = if rd.self_read {
                    rs.shape[d]
                } else {
                    rd.shape[d]
                } as i64;
                let stride = rd.strides[d];
                let a = rd.coord[d] as usize;
                let x1 = if a > 0 {
                    match rs.place[a - 1] {
                        (true, i) => Some(self.sig[i] as i64 + 1),
                        (false, _) => None,
                    }
                } else {
                    (rd.deps[d] & (VARYING | rs.lane_bits) == 0)
                        .then(|| subscript_of(*src.add(first)))
                };
                if let Some(x) = x1 {
                    one[d] = Some(x);
                    if x < 1 || x > n {
                        all_out = true;
                    } else {
                        off0 += (x - 1) * stride;
                    }
                    continue;
                }
                if a > 0 && tab.is_some() {
                    // In the lane table (own axis, in range on every lane).
                    continue;
                }
                // The first per-lane subscript sets the scratch, the others
                // add to it.
                let init = !per_lane;
                per_lane = true;
                let c = cell(d);
                macro_rules! pass {
                    ($x:expr) => {
                        for_lanes!(self, lanes, |l| {
                            let x: i64 = $x(l);
                            *c.add(l) = x - 1;
                            let (o_, s_) = if x < 1 || x > n {
                                (0, OUT)
                            } else {
                                ((x - 1) * stride, 0)
                            };
                            if init {
                                *off.add(l) = o_;
                                *st.add(l) = s_;
                            } else {
                                *off.add(l) += o_;
                                *st.add(l) |= s_;
                            }
                        });
                    };
                }
                if a > 0 {
                    // A lane axis's coordinate: the lane's own position.
                    let (_, i) = rs.place[a - 1];
                    pass!(|l: usize| rs.lane_cell[l * nl + i] as i64 + 1);
                } else {
                    pass!(|l: usize| subscript_of(*src.add(l)));
                }
            }
            // The per-lane part of the offset: the scratch, plus or else the
            // lane table.
            let offp: *const i64 = match (tab, per_lane) {
                (Some(t), true) => {
                    for_lanes!(self, lanes, |l| {
                        *off.add(l) += *t.add(l);
                    });
                    off
                }
                (Some(t), false) => t,
                (None, _) => off,
            };
            let lane_out = |l: usize| per_lane && *st.add(l) & OUT != 0;
            let per_lane_off = per_lane || tab.is_some();
            if !rd.self_read {
                if !all_out && !per_lane_off {
                    let v = *ptr.offset(off0 as isize);
                    for_lanes!(self, lanes, |l| {
                        *o.add(l) = v;
                    });
                    return Ok(());
                }
                let sp = &self.prog.tables.scalar_reads[rd.spec as usize];
                let mut raw: SmallVec<[i64; 8]> = SmallVec::from_elem(0, nd);
                for_lanes!(self, lanes, |l| {
                    let v = if !all_out && !lane_out(l) {
                        let lo = if per_lane_off { *offp.add(l) } else { 0 };
                        *ptr.offset((off0 + lo) as isize)
                    } else {
                        for (d, x) in raw.iter_mut().enumerate() {
                            let a = rd.coord[d] as usize;
                            *x = match one[d] {
                                Some(x) => x,
                                None if a > 0 && tab.is_some() => {
                                    let (_, i) = rs.place[a - 1];
                                    rs.lane_cell[l * nl + i] as i64 + 1
                                }
                                None => *cell(d).add(l) + 1,
                            };
                        }
                        match sp.resolve(&raw, &rd.shape, &self.prog.tables.sweeps, &[]) {
                            ScalarReadAt::Elem(ix) => {
                                let at: i64 = ix
                                    .iter()
                                    .zip(&rd.strides)
                                    .map(|(&i, &st)| i as i64 * st)
                                    .sum();
                                *ptr.offset(at as isize)
                            }
                            ScalarReadAt::Ghost => 0.0,
                            ScalarReadAt::Fault(_) => return Err(Abort::Fault),
                        }
                    };
                    *o.add(l) = v;
                });
                return Ok(());
            }
            if all_out {
                // Out of the frame on every lane: the first selected lane
                // faults.
                return Err(Abort::Fault);
            }
            if !per_lane {
                for_lanes!(self, lanes, |l| {
                    *st.add(l) = 0;
                });
            }
            // A lexicographic comparison of the read cell against a target
            // over `axes`: on a serial axis the target is the row's position
            // there (one value), on a lane axis the lane's own coordinate.
            // `Some(Some(b))`: every lane decided, with answer `b`;
            // `Some(None)`: every lane equal so far; `None`: the lanes differ
            // (their states, OUT aside, are in the scratch).
            let compare = |axes: &mut dyn Iterator<Item = usize>| -> Option<Option<bool>> {
                let mut agg: Option<Option<bool>> = Some(None);
                for d in axes {
                    if let Some(Some(_)) = agg {
                        break;
                    }
                    let (serial, i) = rs.place[d];
                    if !serial && rd.coord[d] as usize == d + 1 {
                        // The lane's own coordinate: equal on every lane.
                        continue;
                    }
                    let b1 = serial.then(|| self.sig[i] as i64);
                    if let (Some(None), Some(x), Some(b)) = (agg, one[d], b1) {
                        if x - 1 != b {
                            agg = Some(Some(x - 1 < b));
                        }
                        continue;
                    }
                    if agg.is_some() {
                        for_lanes!(self, lanes, |l| {
                            *st.add(l) &= OUT;
                        });
                        agg = None;
                    }
                    for_lanes!(self, lanes, |l| {
                        let s = *st.add(l);
                        if s & DONE == 0 {
                            let a = match one[d] {
                                Some(x) => x - 1,
                                None => *cell(d).add(l),
                            };
                            let b = match b1 {
                                Some(b) => b,
                                None => rs.lane_cell[l * nl + i] as i64,
                            };
                            if a != b {
                                *st.add(l) = s | DONE | if a < b { BEFORE } else { 0 };
                            }
                        }
                    });
                }
                agg
            };
            // Strictly before the lane's own cell in sweep order.
            let before = compare(&mut std::iter::once(rs.axis).chain(rs.nonrec.iter().copied()));
            let mut fault = usize::MAX;
            match before {
                Some(Some(true)) => {
                    if per_lane {
                        for_lanes!(self, lanes, |l| {
                            if lane_out(l) {
                                fault = l;
                                break;
                            }
                        });
                    }
                }
                // Not before on any lane: the first selected lane faults.
                Some(_) => return Err(Abort::Fault),
                None => {
                    for_lanes!(self, lanes, |l| {
                        let s = *st.add(l);
                        if s & OUT != 0 || s & BEFORE == 0 {
                            fault = l;
                            break;
                        }
                    });
                }
            }
            // Published by this walk: a serial position before the row's.
            match compare(&mut rs.serial.iter().copied()) {
                Some(Some(true)) => {}
                Some(_) => {
                    if first < fault {
                        return Err(Abort::Unavailable);
                    }
                }
                None => {
                    for_lanes!(self, lanes, |l| {
                        if l >= fault {
                            break;
                        }
                        if *st.add(l) & BEFORE == 0 {
                            return Err(Abort::Unavailable);
                        }
                    });
                }
            }
            if fault != usize::MAX {
                return Err(Abort::Fault);
            }
            if per_lane_off {
                for_lanes!(self, lanes, |l| {
                    *o.add(l) = rd.prec.round(*ptr.offset((off0 + *offp.add(l)) as isize));
                });
            } else {
                let v = rd.prec.round(*ptr.offset(off0 as isize));
                for_lanes!(self, lanes, |l| {
                    *o.add(l) = v;
                });
            }
        }
        Ok(())
    }
}
