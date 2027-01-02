//! Step 3b: the fast tape executor — the production RHS hot path.
//!
//! Executes a [`TapeProgram`] over a preallocated `f64` slab with **zero
//! per-call heap allocation** (after warm-up), **no hashing on the kernel
//! path**, and **zero recursion**. Array kernels are strided loops over raw
//! `(pointer, shape, strides)` triples dispatched through the SAME
//! `BinCode`/`UnCode` kernel fn-pointer tables the per-cell oracle uses,
//! so every element is computed by the same kernel the interpreter would have
//! called — bit identity is structural, not coincidental:
//!
//! * elementwise instructions apply a pure per-element kernel, so iteration
//!   order cannot change any output bit;
//! * gathers execute the precompiled segment-copy plans (pure data movement
//!   over a `+0.0` ghost fill);
//! * contractions were already unrolled by the lowering into the per-cell
//!   oracle's fold order;
//! * `JmpIfZero` short-circuits with the reference executor's pending-skip
//!   discipline, so an untaken branch never executes.
//!
//! **State access**: a state variable's flat block is column-major over its
//! logical shape, i.e. it *is* a strided view with strides
//! `[1, s0, s0·s1, …]`. Instructions read the flat state vector directly
//! through those strides — no per-call refill or copy.
//!
//! **No interpreter**: the executor is handed no rule, no `EvalCtx` and none
//! of the interpreter's per-variable state arrays, and the instruction set
//! has no arm that would want them (a program exists only when every rule
//! lowered; see [`DeclinedTape`]). Per-cell evaluation is unreachable from
//! here by construction.
//!
//! **Scalar slots** live in the slab like array slots (their storages are
//! 1-element buckets assigned by the same coloring); a scalar read is one
//! indexed load either way, and keeping one address space keeps the executor
//! uniform.
//!
//! **Sections/invalidation**: the CONST section runs once per scratch and
//! parameter vector, guarded by a parameter-generation hash: a caller that reuses one scratch across a
//! parameter change (a sweep through `debug_eval_rhs_into`) re-primes instead
//! of being served stale CONST values. The SEGMENT section also re-runs when
//! the forcing epoch moves, which the driver bumps after each forcing refresh
//! on the scratch it keeps for the whole solve.
//!
//! The executor is split along the stages one call passes through. This
//! module owns the environment switches, the per-scratch executor state and
//! the per-call entry; `resolve` turns an operand into a scalar or a strided
//! view; `kernels` holds the strided loops those views feed; `fused` holds
//! the chunked fused-group executor together with the kernel dispatch tables
//! both executors expand; and `interp` is the instruction loop that drives
//! them.

use super::super::*;
use super::ir::*;
use super::prepared::Prepared;
pub(super) use super::prepared::UNSTORED;
use ndarray::ArrayD;
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
mod chain;
mod fused;
mod interp;
mod kernels;
pub(super) use kernels::{COUNT_SCAN_MAX, gather_strides};
#[cfg(all(test, not(target_arch = "wasm32")))]
mod body_split_tests;
mod lane_fold;
mod lanes;
pub(super) mod lent;
#[cfg(not(target_arch = "wasm32"))]
mod par;
#[cfg(not(target_arch = "wasm32"))]
pub(super) use par::program_work;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod par_tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) use par::{force_split, split_ways as fused_split_ways};
#[cfg(not(target_arch = "wasm32"))]
mod plan;
#[cfg(not(target_arch = "wasm32"))]
mod pool;
mod probe;
pub(crate) use probe::SelectProbe;
mod regfile;
mod resolve;
mod rows;
mod short;
mod stream;
mod table_sum;
#[cfg(test)]
pub(super) use rows::{RowStats, force_rows, take_row_stats};
pub(crate) use short::ShortCode;
#[cfg(test)]
pub(super) use short::{take_short_groups, without_short_groups};
#[cfg(test)]
mod simd_tests;

pub(super) use fused::FCHUNK;

// Re-exported at the `exec` boundary for the test-only reference executor
// (`super::refexec`), which shares the micro-op scalar semantics so the two
// executors cannot drift.
#[cfg(test)]
pub(super) use fused::eval_micro_op;
#[cfg(test)]
pub(super) use fused::fold_fused_op;

use super::kept_reach::RefreshTarget;
use interp::run_range;
// A large block copy splits across the pool on native targets.
#[cfg(not(target_arch = "wasm32"))]
use par::copy_strided as copy_strided_maybe_split;

/// The wasm build's block copy: always serial.
///
/// # Safety
/// As for [`kernels::copy_strided`].
#[cfg(target_arch = "wasm32")]
unsafe fn copy_strided_maybe_split(
    _call: usize,
    dst: *mut f64,
    dstr: &[i64],
    src: *const f64,
    sstr: &[i64],
    shape: &[usize],
) {
    unsafe { kernels::copy_strided(dst, dstr, src, sstr, shape) }
}

/// The current call's split width (always 1 on wasm).
fn call_ways(exec: &TapeExec) -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        exec.scratch.fscratch.workers.call_ways
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = exec;
        1
    }
}
pub(super) use super::layout::dy_strides;
use resolve::{cm_strides, rm_strides};

// ---------------------------------------------------------------------------
// Device selection (read once and cached).
// ---------------------------------------------------------------------------

/// Runtime-selected SIMD width for the fused-loop kernel clones (Step 4b).
///
/// The generic build targets baseline x86-64 (SSE-2), leaving 2x-4x of vector
/// width unused on AVX2/AVX-512 machines. The hot fused-loop bodies are
/// compiled again under `#[target_feature]` (same Rust source, same scalar
/// semantics, wider lanes — LLVM's auto-vectorizer is not permitted to
/// reassociate or contract FP ops, so the clones are bit-identical; pinned by
/// `simd_clone_bit_identity`), and ONE clone is selected per process — never
/// per element or per micro-op, which is the twice-measured dispatch trap.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SimdLevel {
    /// The portable baseline codegen (and the only level off x86-64).
    Generic,
    #[cfg(target_arch = "x86_64")]
    Avx2,
    #[cfg(target_arch = "x86_64")]
    Avx512,
}

/// Select the clone, once: AVX2 where the CPU has it, the generic codegen
/// otherwise.
///
/// The AVX-512 clone is opt-in. Its loops run in 512-bit registers, and on
/// the Xeon cores this tier is measured on that lowers the core clock for the
/// whole call, the scalar pieces included (scan chains, gathers, the per-call
/// passes), which costs more than the wider lanes give back.
///
/// `ESS_TAPE_SIMD_DISABLE=1` forces the generic codegen and
/// `ESS_TAPE_SIMD_LEVEL=generic|avx2|avx512` chooses a level (one the CPU
/// lacks falls back to the next narrower): DEVICE selection, not strategy
/// selection — every level runs
/// the same program and is bit-identical (`simd_clone_bit_identity`), so
/// neither is a way to reach a different evaluator
/// (`esm-libraries-spec.md` §2.5.10).
pub(crate) fn simd_level() -> SimdLevel {
    use std::sync::OnceLock;
    static LEVEL: OnceLock<SimdLevel> = OnceLock::new();
    *LEVEL.get_or_init(|| {
        let off = std::env::var("ESS_TAPE_SIMD_DISABLE")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if off {
            return SimdLevel::Generic;
        }
        // `ESS_TAPE_SIMD_LEVEL=generic|avx2|avx512` (measurement aid; a level
        // the CPU lacks falls back). Unset = AVX2 where available.
        let cap = std::env::var("ESS_TAPE_SIMD_LEVEL").unwrap_or_default();
        if cap.eq_ignore_ascii_case("generic") {
            return SimdLevel::Generic;
        }
        #[cfg(target_arch = "x86_64")]
        {
            let allow512 = cap.eq_ignore_ascii_case("avx512");
            if allow512
                && std::arch::is_x86_feature_detected!("avx512f")
                && std::arch::is_x86_feature_detected!("avx512vl")
                && std::arch::is_x86_feature_detected!("avx512dq")
                && std::arch::is_x86_feature_detected!("avx512bw")
            {
                return SimdLevel::Avx512;
            }
            if std::arch::is_x86_feature_detected!("avx2") {
                return SimdLevel::Avx2;
            }
        }
        SimdLevel::Generic
    })
}

// ---------------------------------------------------------------------------
// Executor state.
// ---------------------------------------------------------------------------

/// Per-scratch executor state: the slab and everything preallocated so a
/// steady-state call performs zero heap allocation.
pub(crate) struct TapeExec {
    /// Indexed like prog.forcings, refreshed with each map load.
    invalid_forcing: Vec<bool>,
    /// Flat `f64` slab backing every storage bucket.
    slab: Vec<f64>,
    /// Per-slot flat offset into the slab (`usize::MAX` for never-defined
    /// slots, which no reachable instruction references): the program's own
    /// layout ([`Prepared::slot_off`]), or the current call plan's once one
    /// is built.
    slot_off: Vec<usize>,
    /// The published observeds: an export enters it the first time its
    /// `Export` runs, and later publishes overwrite it in place. Nothing in
    /// a call reads it; it is for the caller that asked for exports.
    pub(crate) obs: ArrMap,
    /// Indexed like `prog.exports`: `true` until the export's first publish,
    /// which allocates its array (name and shape from [`export_shape`]) and
    /// inserts it into `obs`. Nothing is allocated for an export that is never
    /// published (exports run only when a caller asked for them,
    /// [`TapeCtx::set_exports_active`]); later publishes overwrite in place.
    parked: Vec<bool>,
    /// Pending `(resume_pc, skip)` records for taken `JmpIfZero` branches
    /// (the reference executor's discipline). Capacity preallocated.
    pending: Vec<(u32, u32)>,
    /// The decoded form of the scalar instructions (see
    /// [`interp::ScalarCode`]), for the slot layout of generation `layout`.
    scalar: interp::ScalarCode,
    /// The straight-line instructions as one stream (see [`stream`]).
    stream: stream::Stream,
    /// The row forms of the program's recurrence sweeps (see `rows`), for
    /// the same layout generation.
    rows: rows::RowCodes,
    /// Bumped whenever `slot_off` changes, so `scalar` is decoded again.
    layout: u64,
    /// Step 4 epochs: the parameter / forcing epochs the CONST resp. SEGMENT
    /// sections last primed under (0 = never primed; live epochs start at 1).
    /// Checked per call as two integer compares — see `run_tape_call`.
    primed_param_epoch: u64,
    primed_forcing_epoch: u64,
    /// The calling thread's scratch for straight-line instructions.
    scratch: Scratch,
    /// Where the slab of the frame being run starts in `slab` (a function's
    /// batched execution, [`FuncFrames`]); 0 otherwise.
    frame_off: usize,
    /// Per fused group: the resolved positions of its folded gathers whose
    /// subscripts the CONST or SEGMENT section defines, refilled when those
    /// slots are written or restored.
    idx_tables: Vec<Vec<Option<fused::IndexTable>>>,
    /// The lane programs' chunk registers.
    lscratch: lanes::LaneScratch,
    /// Step 4 export demotion: `Export` instructions only execute when
    /// a caller explicitly requested them ([`TapeCtx::set_exports_active`]):
    /// nothing inside a call reads the published arrays. With no possible reader they are
    /// skipped (the exported values themselves are still computed — they are
    /// ordinary slots — only the publish memcpy is elided).
    exports_active: bool,
    /// Rule count, cached off the program for the per-call stats.
    pub(crate) n_taped: usize,
    /// The most threads a call may run on, the calling thread included: 1
    /// runs every call on the calling thread alone (no split, no fork-join
    /// on the process-wide pool), as a program's serial workspace does
    /// (API_SPEC §5.8, "No internal threads"); a threaded workspace sets its
    /// process-capped budget; `None` (the solve's executor) takes the caller's
    /// thread budget from `par::thread_budget`. The wasm build runs every call
    /// serially and never reads it.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    max_threads: Option<usize>,
    /// Step 4b: the SIMD clone this executor runs its fused loops through,
    /// selected ONCE at executor construction (never per element).
    simd: SimdLevel,
    /// Estimated element-operations of one steady call, which sets how wide
    /// a call splits (see `par::call_ways`).
    #[cfg(not(target_arch = "wasm32"))]
    call_work: usize,
    #[cfg(not(target_arch = "wasm32"))]
    chain_scratch: chain::ChainScratch,
    /// The phases a threaded call runs in (see `plan`), built by the first
    /// call at a split width and kept while the width holds.
    #[cfg(not(target_arch = "wasm32"))]
    plan: Option<plan::CallPlan>,
    /// The scratch of each thread beside the calling one in a planned call,
    /// grown the first time a call forks wider.
    #[cfg(not(target_arch = "wasm32"))]
    peers: Vec<Scratch>,
    /// A measuring tool's select probe (see `probe`), set for one call and
    /// taken back after it; `None` on every ordinary call.
    pub(crate) probe: Option<Box<SelectProbe>>,
    /// The instruction ranges of the kept sections this executor ran again,
    /// by set of changed inputs (the pass `kept_reach`).
    reach: super::kept_reach::ReachCache,
}

/// One thread's mutable scratch for straight-line instructions (see
/// [`interp::exec_straight`]): the calling thread's lives in [`TapeExec`].
pub(super) struct Scratch {
    /// A fused group's resolved operands, sized for the largest group so a
    /// call never allocates.
    fscratch: fused::FusedScratch,
    /// The resolved parts of the assembly being split (native targets
    /// only), sized by the first split so steady calls do not allocate.
    #[cfg(not(target_arch = "wasm32"))]
    asm_parts: Vec<par::AsmPart>,
    /// This thread's execution contexts of each function the program calls
    /// ([`TapeProgram::funcs`]), made by its first call on this thread.
    pub(super) funcs: FuncContexts,
}

/// One thread's contexts of the functions a program calls, by function.
#[derive(Default)]
pub(super) struct FuncContexts {
    /// Those of the calls that run at every call of the program. Each holds
    /// its slab, with its primed values, from one run to the next.
    kept: Vec<Option<Box<FuncFrames>>>,
    /// Those of the calls of its CONST and SEGMENT sections: each is lent a
    /// slab for a run ([`lent`]). In a context that is itself lent its slab,
    /// every context made for its body's calls is one of these.
    lent: Vec<Option<Box<FuncFrames>>>,
    /// The program is the body of such a context.
    in_lent: bool,
    /// The sections being run have run before, for other parameters or
    /// another forcing ([`lent::give`]).
    recurs: bool,
}

impl FuncContexts {
    fn of(&mut self, lent: bool) -> &mut Vec<Option<Box<FuncFrames>>> {
        if lent { &mut self.lent } else { &mut self.kept }
    }

    /// The context function `f` of `prog` runs in, made on first use; the
    /// caller puts it back. `keep`: its values are kept for the next run
    /// ([`interp::keeps_frames`]).
    pub(super) fn take(&mut self, prog: &TapeProgram, f: usize, keep: bool) -> Box<FuncFrames> {
        let lent = self.in_lent || !keep;
        let recurs = self.recurs;
        let at = self.of(lent);
        if at.len() <= f {
            at.resize_with(prog.funcs.len().max(f + 1), || None);
        }
        let mut ff = at[f]
            .take()
            .unwrap_or_else(|| Box::new(FuncFrames::new(&prog.funcs[f], lent)));
        ff.ctx.exec.scratch.funcs.recurs = recurs;
        ff
    }

    /// Put back what [`Self::take`] gave for the same `f` and `keep`.
    pub(super) fn put(&mut self, f: usize, keep: bool, mut ff: Box<FuncFrames>) {
        if !keep {
            ff.give_back(self.recurs);
        }
        let lent = ff.lent;
        self.of(lent)[f] = Some(ff);
    }

    /// Contexts for another thread that runs the same sections.
    pub(super) fn follow(&mut self, other: &FuncContexts) {
        self.in_lent = other.in_lent;
        self.recurs = other.recurs;
    }

    fn clear(&mut self) {
        self.kept.clear();
        self.lent.clear();
    }
}

/// One thread's execution context of one function ([`TapeProgram::funcs`]),
/// for one call or for the frames of a batched execution
/// ([`super::batch`]): frame `k`'s slots live at `k * frame_len` in the
/// context's slab, laid out alike, so the frames share the decoded scalar
/// code, the index tables and the scratch. Frame 0 also runs a lone call.
pub(super) struct FuncFrames {
    pub(super) ctx: Box<TapeCtx>,
    /// The slab is lent for a run ([`lent`]), not the context's own.
    pub(super) lent: bool,
    /// The current slab came from the pool and has not grown.
    pooled: bool,
    /// The slab length of one frame.
    pub(super) frame_len: usize,
    #[cfg(test)]
    pub(super) measured_slab: Option<MeasuredSlab>,
    /// The frames that hold the CONST values, once frame 0 does.
    pub(super) cap: usize,
    /// Whether the CONST section has run. A function's CONST section reads
    /// no argument (a scalar argument, an array argument and the time are
    /// CONTINUOUS inside a function), so it runs once, in frame 0; a frame
    /// added later starts as a copy of frame 0.
    pub(super) primed: bool,
    /// The arguments of the calls being executed, frame by frame.
    pub(super) args: FrameArgs,
    /// Whether the body can run one instruction at a time across the frames:
    /// it has no branch region, no recurrence body and no per-instruction
    /// precision after its CONST part.
    pub(super) by_instr: bool,
    /// Whether the body can latch a fault ([`TapeProgram::can_fault`]): run
    /// one instruction at a time across the frames, a later frame can reach
    /// a fault before an earlier one does, so a batched execution that
    /// latched one runs again frame by frame ([`interp::run_frames`]).
    pub(super) can_fault: bool,
    /// Per state variable: [`NOT_MIRRORED`] (a function's state is its
    /// arguments, never mirrored).
    pub(super) no_mirror: Vec<usize>,
    /// Per fused group: whether it runs over all the frames at once
    /// ([`fused::frames_ok`]).
    pub(super) fused_frames: Vec<bool>,
    /// The scratch of a fused group run over the frames.
    pub(super) fx: fused::FramesScratch,
    /// `(pc, output)`: the fused group that defines the function's result,
    /// as that output, when it is the result's only definition and nothing
    /// after it reads the result: it writes each frame's result straight
    /// into the caller's slot ([`FrameArgs::targets`]).
    pub(super) direct: Option<(usize, usize)>,
}

/// `(pc, output)` of the fused group that may write function `prog`'s
/// result straight into its caller's slot (see [`FuncFrames::direct`]).
fn direct_result(prog: &TapeProgram) -> Option<(usize, usize)> {
    let (_, result) = *prog.exports.first()?;
    let tables = prog.slot_tables();
    let mut writer = None;
    let mut n_defs = 0usize;
    for (pc, ins) in prog.instrs.iter().enumerate() {
        ins.for_each_def(&tables, |s| {
            if s == result {
                n_defs += 1;
                writer = Some(pc);
            }
        });
    }
    let pc = writer?;
    let prime_end = (prog.n_const + prog.n_segment) as usize;
    let Instr::Fused { spec } = prog.instrs[pc] else {
        return None;
    };
    let fs = &prog.fused[spec as usize];
    if n_defs != 1 || pc < prime_end || !fused::frames_ok(fs) {
        return None;
    }
    let mut read_after = false;
    for ins in &prog.instrs[pc + 1..] {
        if matches!(ins, Instr::Export { .. }) {
            continue;
        }
        ins.for_each_read(&tables, |s| read_after |= s == result);
    }
    if read_after {
        return None;
    }
    let o = fs.outputs.iter().position(|&(_, s)| s == result)?;
    Some((pc, o))
}

/// The resolved arguments of the frames of one batched execution: frame
/// `k`'s array arguments are `arrays[k * n_arrays..]` (where each starts in
/// its caller's storage: a view, never a copy), its scalars
/// `scalars[k * n_scalars..]`.
#[derive(Default)]
pub(super) struct FrameArgs {
    pub(super) arrays: Vec<*const f64>,
    pub(super) scalars: Vec<f64>,
    /// Per frame: the caller's slot its result is copied into.
    pub(super) targets: Vec<*mut f64>,
    pub(super) n: usize,
}

// SAFETY: the argument pointers are scratch, written by each batched
// execution before it reads them and meaningless between executions.
unsafe impl Send for FrameArgs {}

#[cfg(test)]
thread_local! {
    static RETURNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl FuncFrames {
    /// A context without a slab: each run gives it one before it reads or
    /// writes any value, a new one of its own or, if `lent`, one of the
    /// thread's ([`lent`]).
    pub(super) fn new(prog: &Arc<TapeProgram>, lent: bool) -> Self {
        let by_instr = frames_by_instr(prog);
        // How wide an execution of the body splits is its caller's choice,
        // made for each execution ([`interp::exec_calls`]).
        let mut ctx = Box::new(TapeCtx::with_slab(Arc::clone(prog), Vec::new()));
        ctx.exec.scratch.funcs.in_lent = lent;
        FuncFrames {
            ctx,
            lent,
            pooled: false,
            frame_len: prog.slab.total_elems,
            #[cfg(test)]
            measured_slab: frame_measurement().map(|counts| MeasuredSlab { counts, elems: 0 }),
            cap: 1,
            primed: false,
            args: FrameArgs::default(),
            by_instr,
            can_fault: by_instr && prog.prepared().can_fault,
            no_mirror: vec![NOT_MIRRORED; prog.state_vars.len()],
            fused_frames: prog.fused.iter().map(fused::frames_ok).collect(),
            fx: Default::default(),
            direct: if by_instr { direct_result(prog) } else { None },
        }
    }

    /// Take the slab back from a context whose call has returned, and from the
    /// contexts of its body's calls. Nothing in it is kept: the next run
    /// primes the context again, as it would a new one.
    fn give_back(&mut self, recurs: bool) {
        #[cfg(test)]
        RETURNS.set(RETURNS.get() + 1);
        let exec = &mut self.ctx.exec;
        lent::give(std::mem::take(&mut exec.slab), recurs || self.pooled);
        exec.invalid_forcing.fill(false);
        self.primed = false;
        self.cap = 1;
        #[cfg(test)]
        if let Some(slab) = &mut self.measured_slab {
            slab.resize(0);
        }
        for ff in exec.scratch.funcs.lent.iter_mut().flatten() {
            // Nested priming calls already returned their own subtrees.
            if ff.primed {
                ff.give_back(recurs);
            }
        }
    }

    /// Where frame `k`'s result (the function's one export) starts in the
    /// context's slab.
    pub(super) fn result(&self, k: usize) -> *const f64 {
        let (_, result) = self.ctx.prog.exports[0];
        let exec = &self.ctx.exec;
        exec.slab
            .as_ptr()
            .wrapping_add(k * self.frame_len + exec.slot_off[result as usize])
    }
}

// A test opts into slab accounting. Frames carry their counter with them
// because execution contexts can be created by a worker and dropped by its caller.
#[cfg(test)]
#[derive(Default)]
pub(super) struct FrameMeasurement {
    live: std::sync::atomic::AtomicUsize,
    peak: std::sync::atomic::AtomicUsize,
    /// Constant-table elements copied into slabs: by [`Instr::ConstArray`]
    /// and by a new batched frame copying frame 0's constants.
    const_copied: std::sync::atomic::AtomicUsize,
    segment_probes: std::sync::atomic::AtomicUsize,
    gathered_at_build: std::sync::atomic::AtomicUsize,
}

/// Count `elems` constant-table elements copied into a slab, when a test
/// measures them ([`measure_frames`]).
#[cfg(test)]
pub(super) fn note_const_copied(elems: usize) {
    if let Some(m) = frame_measurement() {
        m.const_copied
            .fetch_add(elems, std::sync::atomic::Ordering::Relaxed);
    }
}

/// What [`measure_frames`] measured.
#[cfg(test)]
#[derive(Debug)]
pub(super) struct FrameStats {
    /// The most execution-context slab elements live at once.
    pub(super) peak: usize,
    /// Those still live at the end.
    pub(super) live: usize,
    /// Constant-table elements copied into slabs.
    pub(super) const_copied: usize,
    /// Elements materialized by constant gather folding.
    pub(super) gathered_at_build: usize,
    pub(super) segment_probes: usize,
}

/// Run `f`, measuring execution-context slab space and constant copies
/// on this thread.
#[cfg(test)]
pub(super) fn measure_frames<T>(f: impl FnOnce() -> T) -> (T, FrameStats) {
    use std::sync::atomic::Ordering::Relaxed;

    let counts = Arc::new(FrameMeasurement::default());
    let result = with_frame_measurement(Some(Arc::clone(&counts)), f);
    let stats = FrameStats {
        peak: counts.peak.load(Relaxed),
        live: counts.live.load(Relaxed),
        const_copied: counts.const_copied.load(Relaxed),
        segment_probes: counts.segment_probes.load(Relaxed),
        gathered_at_build: counts.gathered_at_build.load(Relaxed),
    };
    (result, stats)
}

#[cfg(test)]
thread_local! {
    static FRAME_MEASUREMENT: std::cell::RefCell<Option<Arc<FrameMeasurement>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn frame_measurement() -> Option<Arc<FrameMeasurement>> {
    FRAME_MEASUREMENT.with(|slot| slot.borrow().clone())
}

#[cfg(test)]
pub(super) fn with_frame_measurement<T>(
    measurement: Option<Arc<FrameMeasurement>>,
    f: impl FnOnce() -> T,
) -> T {
    struct Restore(Option<Arc<FrameMeasurement>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            FRAME_MEASUREMENT.with(|slot| slot.replace(self.0.take()));
        }
    }
    let _restore = Restore(FRAME_MEASUREMENT.with(|slot| slot.replace(measurement)));
    f()
}

#[cfg(test)]
pub(super) struct MeasuredSlab {
    counts: Arc<FrameMeasurement>,
    elems: usize,
}

#[cfg(test)]
impl MeasuredSlab {
    pub(super) fn resize(&mut self, elems: usize) {
        use std::sync::atomic::Ordering::Relaxed;

        if let Some(added) = elems.checked_sub(self.elems) {
            let live = self.counts.live.fetch_add(added, Relaxed) + added;
            self.counts.peak.fetch_max(live, Relaxed);
        } else {
            self.counts.live.fetch_sub(self.elems - elems, Relaxed);
        }
        self.elems = elems;
    }
}

#[cfg(test)]
impl Drop for MeasuredSlab {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;

        let live = self.counts.live.fetch_sub(self.elems, Relaxed);
        assert!(live >= self.elems);
    }
}

/// Whether the function body can run one instruction at a time across frames.
fn frames_by_instr(prog: &TapeProgram) -> bool {
    let tables = prog.slot_tables();
    let prime_end = (prog.n_const + prog.n_segment) as usize;
    // Per-instruction precision is armed by the instruction loop.
    prog.precision.is_empty()
        && prog.instrs[prime_end..]
            .iter()
            .all(|i| i.region_len(&tables) == 0 && !matches!(i, Instr::Lanes { .. }))
}

/// The logical shape of export `e`'s published array: empty for a scalar,
/// and axis-reversed in a column-major program, whose box is stored reversed.
pub(super) fn export_shape(prog: &TapeProgram, e: usize) -> Vec<usize> {
    let desc = &prog.tables.slots[prog.exports[e].1 as usize];
    if desc.scalar {
        Vec::new()
    } else if prog.col_major {
        desc.shape.iter().rev().copied().collect()
    } else {
        desc.shape.to_vec()
    }
}

impl TapeExec {
    /// An executor over `slab`, which holds the program's slab unless the
    /// program is a function's, whose runs bring it ([`FuncFrames`]).
    fn with_slab(prog: &TapeProgram, slab: Vec<f64>) -> Self {
        let obs: ArrMap = ArrMap::default();
        let parked = vec![true; prog.exports.len()];
        let idx_tables = fused::index_tables_for(prog);
        if let Some(reach) = &prog.kept_reach {
            reach.refresh_by_slot.get_or_init(|| {
                let mut by_slot = rustc_hash::FxHashMap::<_, Vec<_>>::default();
                for (group, inputs) in idx_tables.iter().enumerate() {
                    for (input, table) in inputs.iter().enumerate() {
                        if let Some(table) = table {
                            by_slot
                                .entry(table.subscript)
                                .or_default()
                                .push(RefreshTarget::Index { group, input });
                        }
                    }
                }
                #[cfg(not(target_arch = "wasm32"))]
                for ch in &prog.prepared().seg_chains {
                    if let Some(plan) = ch.compact {
                        for slot in std::iter::once(plan.mask).chain(plan.w_slot()) {
                            by_slot
                                .entry(slot)
                                .or_default()
                                .push(RefreshTarget::Chain(ch.id));
                        }
                    }
                }
                let targets = by_slot.values().map(Vec::len).sum();
                (by_slot, targets)
            });
        }
        TapeExec {
            invalid_forcing: vec![false; prog.forcings.len()],
            slab,
            slot_off: prog.prepared().slot_off.clone(),
            obs,
            parked,
            pending: Vec::with_capacity(16),
            scalar: interp::ScalarCode::default(),
            stream: stream::Stream::default(),
            rows: rows::RowCodes::default(),
            layout: 0,
            primed_param_epoch: 0,
            primed_forcing_epoch: 0,
            reach: Default::default(),
            scratch: Scratch {
                fscratch: fused::FusedScratch::for_program(prog),
                #[cfg(not(target_arch = "wasm32"))]
                asm_parts: Vec::new(),
                funcs: FuncContexts::default(),
            },
            frame_off: 0,
            idx_tables,
            lscratch: lanes::LaneScratch::for_program(prog),
            exports_active: false,
            n_taped: prog.rules.len(),
            max_threads: None,
            simd: simd_level(),
            #[cfg(not(target_arch = "wasm32"))]
            call_work: prog.prepared().work,
            #[cfg(not(target_arch = "wasm32"))]
            chain_scratch: chain::ChainScratch::default(),
            #[cfg(not(target_arch = "wasm32"))]
            plan: None,
            #[cfg(not(target_arch = "wasm32"))]
            peers: Vec::new(),
            probe: None,
        }
    }
}

/// The compiled-tape context a [`super::super::RhsScratch`] carries. `None`
/// on a scratch means "legacy interpreter path".
/// Row-major mirror of the state variables a program stored row-major
/// ([`TapeProgram::col_major`] false) reads, refilled once per call for the
/// variables `mirror_vars` lists (each column-major block transposed into its
/// own packed block), so reads of state run over contiguous memory. Pure
/// data movement, so bit-identical to reading the strided view directly.
///
/// Only variables the program may read ([`super::ir::StateRef::read`]) are
/// mirrored, packed one after another: a program built for one derived
/// document of a large model carries every state variable of that model, and
/// mirroring them all would cost a full-state copy per program and a full
/// transpose per call (EarthSciAST #1038).
///
/// Kept beside the [`TapeExec`] rather than inside it: a call borrows it
/// shared (through [`Env`]) while the executor is borrowed mutably.
pub(in crate::simulate_array) struct StateMirror {
    /// The mirrored values, each mirrored variable's block at its `offset`.
    /// Empty when no variable needs it.
    state_rm: Vec<f64>,
    /// Per state variable: where its block starts in `state_rm`, or
    /// [`NOT_MIRRORED`] when reads go to the caller's state in place (a
    /// column-major program, whose boxes ARE the state's layout; a variable
    /// whose two layouts are the same walk; a variable the program does not
    /// read).
    offset: Vec<usize>,
    /// The variables mirrored, so a call's refill does not walk every state
    /// variable (a 0-d state model has one per state).
    mirror_vars: Vec<u32>,
}

/// [`StateMirror::offset`] of a variable read in place.
pub(super) const NOT_MIRRORED: usize = usize::MAX;

impl StateMirror {
    fn new(prog: &TapeProgram) -> Self {
        let mut offset = vec![NOT_MIRRORED; prog.state_vars.len()];
        let mut mirror_vars = Vec::new();
        let mut len = 0usize;
        for (i, sv) in prog.state_vars.iter().enumerate() {
            // A function's state variables are its array arguments, which the
            // call resolves to the caller's row-major views.
            if prog.is_function
                || prog.col_major
                || !sv.read
                || super::layout::order_free(&sv.shape)
            {
                continue;
            }
            offset[i] = len;
            len += sv.shape.iter().product::<usize>();
            mirror_vars.push(i as u32);
        }
        StateMirror {
            state_rm: vec![0.0f64; len],
            offset,
            mirror_vars,
        }
    }
}

pub(in crate::simulate_array) struct TapeCtx {
    pub(crate) prog: Arc<TapeProgram>,
    pub(crate) exec: TapeExec,
    mirror: StateMirror,
    /// Step 4 epoch counters (see `run_tape_call`). The parameter epoch is
    /// bumped whenever the caller's params slice differs, bit for bit, from
    /// the one the last call saw (the slice is the only channel callers have,
    /// so it remains the epoch SOURCE); the forcing epoch is a driver-owned
    /// counter, bumped between segments when the live forcing buffer is
    /// refreshed, which re-runs only the SEGMENT section.
    param_epoch: u64,
    forcing_epoch: u64,
    /// The params slice the last call ran with (`None` before the first).
    /// With the pass `kept_reach`, only the parameters the kept sections
    /// read ([`super::kept_reach::KeptReach::params`]), in that order.
    last_params: Option<Vec<f64>>,
    /// The inputs of the kept sections that changed at this call (the pass
    /// `kept_reach`): a bit set over its parameters and the forcing.
    changed: Vec<u64>,
    /// The SEGMENT values of other forcing epochs primed under the current
    /// parameters, when the context keeps them ([`TapeCtx::keep_segments`]).
    segments: Option<SegmentStore>,
}

/// How many other forcing epochs' SEGMENT values a context keeps
/// ([`TapeCtx::keep_segments`]): the set on the other side of a forcing
/// refresh, with one to spare. Past it the least recently used is dropped, so
/// a caller holding many live sets (or a context whose own counter only ever
/// moves on) keeps no more than this.
const KEPT_SEGMENTS: usize = 2;

/// The SEGMENT values of the other forcing epochs a context primed under its
/// current parameters (see [`TapeCtx::keep_segments`]). The context's slab
/// holds the epoch it last primed; each kept entry holds what the slab's
/// SEGMENT ranges held when the context last left another epoch. A call on a
/// kept epoch exchanges those ranges with the entry (which then holds the
/// epoch the slab held), so returning to an epoch allocates nothing. The
/// SEGMENT section is a function of the parameters and the forcing alone, so
/// the exchanged-in values are, bit for bit, what running the section again
/// would write.
struct SegmentStore {
    /// The slab ranges, in the program's own layout, of the SEGMENT section's
    /// dedicated storages: the values a later section reads that depend on
    /// the forcing. The rest of the slab is the CONST section's (the same
    /// for every epoch under one parameter vector) or a section's scratch.
    ranges: Vec<std::ops::Range<usize>>,
    /// The parameter epoch every kept entry was primed under.
    param_epoch: u64,
    /// `(forcing epoch, its concatenated ranges, forcing validity)`, least
    /// recently used first; at most [`KEPT_SEGMENTS`].
    kept: Vec<(u64, Vec<f64>, Vec<bool>)>,
    /// Dropped entries, whose storage the next ones take: a change of the
    /// parameters drops every entry, and a chemistry step makes one for each
    /// column.
    spare: Vec<(u64, Vec<f64>, Vec<bool>)>,
}

impl SegmentStore {
    fn stores(st: &StorageDesc) -> bool {
        st.dedicated && st.cadence == Cadence::Segment && st.elems > 0
    }

    fn new(prog: &TapeProgram) -> Self {
        let mut spans: Vec<std::ops::Range<usize>> = prog
            .slab
            .storages
            .iter()
            .filter(|s| Self::stores(s))
            .map(|s| s.offset..s.offset + s.elems)
            .collect();
        spans.sort_by_key(|r| r.start);
        let mut ranges: Vec<std::ops::Range<usize>> = Vec::with_capacity(spans.len());
        for r in spans {
            match ranges.last_mut() {
                Some(m) if m.end >= r.start => m.end = m.end.max(r.end),
                _ => ranges.push(r),
            }
        }
        SegmentStore {
            ranges,
            param_epoch: 0,
            kept: Vec::new(),
            spare: Vec::new(),
        }
    }

    /// Drop every entry.
    fn clear(&mut self) {
        self.spare.append(&mut self.kept);
    }

    /// Drop the entry of every forcing epoch `keep` refuses.
    fn retain(&mut self, mut keep: impl FnMut(u64) -> bool) {
        let mut k = 0;
        while k < self.kept.len() {
            if keep(self.kept[k].0) {
                k += 1;
            } else {
                self.spare.push(self.kept.remove(k));
            }
        }
    }

    /// Make `slab` the one primed for `forcing_epoch` if an entry is kept
    /// for it under `param_epoch`, keeping the values it replaces under
    /// `primed`, the epoch the slab held; `false` (and nothing moved)
    /// otherwise.
    fn swap_in(
        &mut self,
        param_epoch: u64,
        primed: u64,
        forcing_epoch: u64,
        exec: &mut TapeExec,
    ) -> bool {
        if self.param_epoch != param_epoch {
            return false;
        }
        let Some(k) = self.kept.iter().position(|e| e.0 == forcing_epoch) else {
            return false;
        };
        let (_, mut vals, mut invalid) = self.kept.remove(k);
        std::mem::swap(&mut invalid, &mut exec.invalid_forcing);
        let mut at = 0;
        for r in &self.ranges {
            let n = r.len();
            exec.slab[r.clone()].swap_with_slice(&mut vals[at..at + n]);
            at += n;
        }
        self.kept.push((primed, vals, invalid));
        true
    }

    /// Keep `slab`'s SEGMENT values, primed for `primed` under
    /// `param_epoch`, before the SEGMENT section runs again over them for
    /// another epoch, dropping the least recently used entry when full.
    fn keep(&mut self, param_epoch: u64, primed: u64, exec: &TapeExec) {
        if self.param_epoch != param_epoch {
            self.param_epoch = param_epoch;
            self.clear();
        }
        let (_, mut vals, mut invalid) = if self.kept.len() >= KEPT_SEGMENTS {
            self.kept.remove(0)
        } else {
            self.spare.pop().unwrap_or_else(|| {
                (
                    0,
                    Vec::with_capacity(self.ranges.iter().map(|r| r.len()).sum()),
                    Vec::new(),
                )
            })
        };
        invalid.clone_from(&exec.invalid_forcing);
        vals.clear();
        for r in &self.ranges {
            vals.extend_from_slice(&exec.slab[r.clone()]);
        }
        self.kept.push((primed, vals, invalid));
    }
}

impl TapeCtx {
    /// Whether the last call told the calls of its CONST and SEGMENT sections
    /// that those had run before.
    #[cfg(test)]
    pub(in crate::simulate_array) fn primed_again(&self) -> bool {
        self.exec.scratch.funcs.recurs
    }

    pub(in crate::simulate_array) fn new(prog: Arc<TapeProgram>) -> Self {
        let slab = vec![0.0f64; prog.slab.total_elems];
        Self::with_slab(prog, slab)
    }

    fn with_slab(prog: Arc<TapeProgram>, slab: Vec<f64>) -> Self {
        let exec = TapeExec::with_slab(&prog, slab);
        let mirror = StateMirror::new(&prog);
        TapeCtx {
            prog,
            exec,
            mirror,
            param_epoch: 0,
            forcing_epoch: 1,
            last_params: None,
            changed: Vec::new(),
            segments: None,
        }
    }

    /// Keep the SEGMENT values of up to [`KEPT_SEGMENTS`] other forcing
    /// epochs this context primes under its current parameters, so a call
    /// that returns to one exchanges its values back in instead of running
    /// the SEGMENT section again: for a context shared by calls that
    /// alternate between forcing sets. Each entry holds the slab's SEGMENT
    /// ranges only; the least recently used is dropped past the bound, and
    /// [`Self::retain_segments`] drops entries sooner. Not used while
    /// exports are active ([`Self::set_exports_active`]) or a call plan has
    /// moved the slab: an exchange skips the SEGMENT section, its `Export`
    /// publishes included.
    pub(crate) fn keep_segments(&mut self) {
        if self.segments.is_none() {
            self.segments = Some(SegmentStore::new(&self.prog));
        }
    }

    /// Drop the kept entry of every forcing epoch `keep` refuses.
    pub(crate) fn retain_segments(&mut self, keep: impl FnMut(u64) -> bool) {
        if let Some(store) = &mut self.segments {
            store.retain(keep);
        }
    }

    /// Whether this context holds SEGMENT values primed for `forcing_epoch`
    /// under its current parameters: in its slab, or kept.
    pub(crate) fn holds_segment(&self, forcing_epoch: u64) -> bool {
        self.exec.primed_forcing_epoch == forcing_epoch
            || self
                .segments
                .as_ref()
                .is_some_and(|s| s.kept.iter().any(|e| e.0 == forcing_epoch))
    }

    /// The forcing epochs this context holds primed: its slab's, then every
    /// kept entry's (least recently used first).
    #[cfg(test)]
    pub(crate) fn primed_segments(&self) -> Vec<u64> {
        let mut out = vec![self.exec.primed_forcing_epoch];
        if let Some(s) = &self.segments {
            out.extend(s.kept.iter().map(|e| e.0));
        }
        out
    }

    /// Where the values of each kept entry are stored.
    #[cfg(test)]
    pub(crate) fn kept_segment_storage(&self) -> Vec<*const f64> {
        let store = self.segments.as_ref().expect("the context keeps segments");
        store.kept.iter().map(|e| e.1.as_ptr()).collect()
    }

    /// Invalidate the SEGMENT section: the driver calls this after refreshing
    /// the live forcing buffer between integration segments, keeping one warm
    /// executor for the whole solve (`driver::SolveScratches`). The next call
    /// re-runs the SEGMENT section, where the DISCRETE forcing loads live, and
    /// not the CONST one.
    pub(crate) fn bump_forcing_epoch(&mut self) {
        self.forcing_epoch += 1;
    }

    /// Run every call of this context on the calling thread alone.
    pub(crate) fn set_serial(&mut self) {
        self.set_max_threads(1);
    }

    /// Let each call of this context split across at most `threads`
    /// threads, the calling thread included (1: serial), and never more than
    /// the process default (`par::default_threads`).
    pub(crate) fn set_max_threads(&mut self, threads: usize) {
        let threads = threads.max(1);
        #[cfg(not(target_arch = "wasm32"))]
        let threads = if threads > 1 {
            threads.min(par::default_threads())
        } else {
            threads
        };
        self.exec.max_threads = Some(threads);
    }

    /// Forget the primed CONST and SEGMENT sections, so the next call runs
    /// both again: a call that latched a fault in them leaves values behind
    /// that a later call must not be served.
    pub(crate) fn invalidate_sections(&mut self) {
        self.last_params = None;
        self.exec.primed_param_epoch = 0;
        self.exec.primed_forcing_epoch = 0;
        if let Some(store) = &mut self.segments {
            store.clear();
        }
        self.exec.scratch.funcs.clear();
        #[cfg(not(target_arch = "wasm32"))]
        for p in &mut self.exec.peers {
            p.funcs.clear();
        }
    }

    /// Elements of export arrays allocated so far. Only a published export
    /// has an array: one never published costs nothing.
    #[cfg(test)]
    pub(crate) fn export_elems_allocated(&self) -> usize {
        self.exec.obs.values().map(|a| a.len()).sum()
    }

    /// Force `Export` instructions on/off (off by default; a harvesting
    /// scratch turns them on because it IS the reader).
    pub(crate) fn set_exports_active(&mut self, on: bool) {
        self.exec.exports_active = on;
    }

    /// The observed arrays the last call published.
    ///
    /// Complete only when the program was built to export every observed —
    /// which a `native` build is (see `compute_exports`) — and when the
    /// publishes are active.
    pub(in crate::simulate_array) fn exported_observeds(&self) -> &ArrMap {
        &self.exec.obs
    }
}

// ---------------------------------------------------------------------------
// The per-call entry.
// ---------------------------------------------------------------------------

/// Everything immutable an instruction may consult, bundled so the
/// interpreter loop can split-borrow the mutable executor pieces beside it.
#[derive(Clone, Copy)]
struct Env<'a> {
    prog: &'a TapeProgram,
    /// The program's executor-side analyses ([`TapeProgram::prepared`]).
    prep: &'a Prepared,
    forcing: ForcingView<'a>,
    state: &'a [f64],
    /// Row-major per-variable mirror of `state` (see [`StateMirror`]).
    state_rm: &'a [f64],
    /// Per state variable: where its block starts in `state_rm`, or
    /// [`NOT_MIRRORED`] when it is read from `state` in place (see
    /// [`StateMirror`]).
    mirror: &'a [usize],
    params: &'a [f64],
    t: f64,
    /// The model's declared-name set (see `EvalCtx::declared`), for the
    /// forcing load's missing-entry fault.
    declared: &'a HashSet<String>,
    /// In a function program ([`TapeProgram::is_function`]): where each of
    /// its state variables (the running call's array arguments) starts.
    /// Empty otherwise.
    arrays: &'a [*const f64],
}

/// [`Instr::LoadForcing`]'s element semantics, shared by the fast and the
/// reference executor: `lookup_variable`'s forcing arm written into `dst`.
///
/// Returns whether the entry exists with the expected shape.
/// The entry is copied in row-major order whatever its memory layout (an
/// `ArrayD` iterates logically), and a 0-d entry is rounded to the active
/// precision as the lookup's scalar arm rounds it; an array entry is not,
/// because it was rounded where it entered the problem. A missing entry
/// latches the lookup's own fault, and an entry of another shape the
/// mismatch fault ([`check_forcing`]); both leave `dst` `NaN`. A `quiet` load
/// latches neither.
///
/// `reversed` is a column-major program's load ([`TapeProgram::col_major`]):
/// `dst` is the entry's box axis-reversed, so the entry is copied in the
/// row-major order of its reversed view.
pub(in crate::simulate_array::tape) fn load_forcing(
    fr: &ForcingRef,
    buffer: &HashMap<String, ArrayD<f64>>,
    declared: &HashSet<String>,
    reversed: bool,
    quiet: bool,
    dst: &mut [f64],
) -> bool {
    let Some(a) = buffer.get(&fr.name).filter(|a| a.shape() == &fr.shape[..]) else {
        if !quiet {
            check_forcing(fr, buffer, declared);
        }
        dst.fill(f64::NAN);
        return false;
    };
    if fr.shape.is_empty() {
        dst[0] = crate::precision::active().round(a[IxDyn(&[])]);
    } else if reversed && !super::layout::order_free(&fr.shape) {
        for (d, v) in dst.iter_mut().zip(a.view().reversed_axes().iter()) {
            *d = *v;
        }
    } else if let Some(src) = a.as_slice() {
        dst.copy_from_slice(src);
    } else {
        for (d, v) in dst.iter_mut().zip(a.iter()) {
            *d = *v;
        }
    }
    true
}

#[cfg(test)]
thread_local! {
    pub(super) static FORCING_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// [`Instr::CheckForcing`]: latch the fault for an entry the buffer does not
/// hold, or holds in another shape than the program was built against.
pub(in crate::simulate_array::tape) fn check_forcing(
    fr: &ForcingRef,
    buffer: &HashMap<String, ArrayD<f64>>,
    declared: &HashSet<String>,
) {
    #[cfg(test)]
    FORCING_CHECKS.with(|n| n.set(n.get() + 1));
    match buffer.get(&fr.name) {
        None => latch_unbound_read(&fr.name, declared),
        Some(a) if a.shape() != &fr.shape[..] => {
            latch_forcing_shape_mismatch(&fr.name, &fr.shape, a.shape());
        }
        Some(_) => {}
    }
}

/// Where a call's forcing loads read from.
#[derive(Clone, Copy)]
pub(in crate::simulate_array) enum ForcingView<'a> {
    /// The forcing buffer, by name (row-major arrays).
    Map(&'a HashMap<String, ArrayD<f64>>),
    /// A forcing set's buffers (column-major, first index fastest), with the
    /// buffer each of the program's [`ForcingRef`]s reads, resolved when the
    /// program was built against the set's slots.
    Slots {
        bufs: &'a [Arc<[f64]>],
        slot_of: &'a [u32],
    },
}

impl ForcingView<'_> {
    /// Whether an [`Instr::CheckForcing`] of `fr` latches nothing.
    fn holds(&self, fr: &ForcingRef) -> bool {
        match self {
            ForcingView::Map(buffer) => buffer
                .get(&fr.name)
                .is_some_and(|a| a.shape() == &fr.shape[..]),
            // A set's slots were checked when the set was made.
            ForcingView::Slots { .. } => true,
        }
    }
}

/// [`Instr::LoadForcing`] from a forcing set's buffer `src`, column-major over
/// `fr.shape` and of its length (both checked when the set was made). The
/// same values [`load_forcing`] writes from a row-major entry of the same
/// field: a column-major program's box is the column-major order itself, a
/// row-major program's is transposed on the way, and a 0-d entry is rounded
/// to the active precision.
pub(crate) fn load_forcing_slot(fr: &ForcingRef, src: &[f64], col_major: bool, dst: &mut [f64]) {
    if fr.shape.is_empty() {
        dst[0] = crate::precision::active().round(src[0]);
    } else if col_major || super::layout::order_free(&fr.shape) {
        dst.copy_from_slice(src);
    } else {
        let rm = rm_strides(&fr.shape);
        let cm = cm_strides(&fr.shape);
        // SAFETY: `dst` and `src` both hold the box's element count, and the
        // strides address that box.
        unsafe { kernels::copy_strided(dst.as_mut_ptr(), &rm, src.as_ptr(), &cm, &fr.shape) }
    }
}

/// The number of `f64`s [`load_forcing`] writes for `fr`: one for a 0-d entry,
/// else the element count of its box (zero for an empty one).
pub(crate) fn forcing_len(fr: &ForcingRef) -> usize {
    if fr.shape.is_empty() {
        1
    } else {
        fr.shape.iter().product()
    }
}

/// Run the call's continuous instructions `range`: as a plan of phases when
/// the call splits and publishes nothing (see `plan`), else through the
/// instruction loop.
fn run_continuous(env: &Env, range: std::ops::Range<usize>, exec: &mut TapeExec, dy: &mut [f64]) {
    if let Some(mut probe) = exec.probe.take() {
        probe::run_probed(env, range, exec, dy, &mut probe);
        exec.probe = Some(probe);
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let ways = call_ways(exec);
        if ways > 1 && !exec.exports_active {
            if !exec.plan.as_ref().is_some_and(|p| p.fits(&range, ways)) {
                exec.plan = plan::CallPlan::build(env.prog, env.prep, range.clone(), ways);
                // Every later call, planned or not, runs in the plan's
                // layout: the slots it moved hold no value across calls.
                if let Some(p) = &exec.plan {
                    if exec.slab.len() < p.slab_len {
                        exec.slab.resize(p.slab_len, 0.0);
                    }
                    exec.slot_off.clone_from(&p.slot_off);
                    // The scalar code holds slab offsets of the old layout.
                    exec.layout += 1;
                }
            }
            if let Some(p) = exec.plan.take() {
                plan::run_plan(&p, env, exec, dy);
                exec.plan = Some(p);
                return;
            }
        }
    }
    run_range(env, range, exec, dy);
}

#[cfg(test)]
thread_local! {
    static SECTION_PRIMES: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
}

/// Test hook: how many times this thread's tape calls ran the CONST and
/// SEGMENT sections together, whole, and how many ran the SEGMENT section
/// alone (a forcing-epoch bump; under the pass `kept_reach`, the parts of it
/// the forcing reaches, which [`reach_runs`] counts as well).
#[cfg(test)]
pub(crate) fn section_primes() -> (u64, u64) {
    SECTION_PRIMES.with(std::cell::Cell::get)
}

/// Whether `params` is, bit for bit, the slice `last` recorded (so `-0.0`
/// and `0.0` differ and a NaN equals only the same NaN).
fn same_params(last: &[f64], params: &[f64]) -> bool {
    last.len() == params.len()
        && last
            .iter()
            .zip(params)
            .all(|(a, b)| a.to_bits() == b.to_bits())
}

/// Run again the parts of the kept sections the inputs in `changed` reach
/// (the pass `kept_reach`), in program order.
fn run_reached(
    env: &Env,
    reach: &super::kept_reach::KeptReach,
    changed: &[u64],
    exec: &mut TapeExec,
    dy: &mut [f64],
) {
    let mut cache = std::mem::take(&mut exec.reach);
    let replay = cache.replay(env.prog, reach, changed);
    let ranges = &replay.ranges;
    #[cfg(test)]
    REACH_RUNS.with(|c| {
        let n: usize = ranges.iter().map(|r| r.len()).sum();
        c.set((c.get().0 + 1, c.get().1 + n as u64));
    });
    for r in ranges {
        run_range(env, r.clone(), exec, dy);
    }
    refill_primed(env.prog, exec, PrimedRefresh::Replay(&replay.refresh));
    exec.reach = cache;
}

#[cfg(test)]
thread_local! {
    static REACH_RUNS: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
}

/// Test hook: how many times this thread's tape calls ran parts of the kept
/// sections again under the pass `kept_reach`, and how many instructions
/// those runs covered in all.
#[cfg(test)]
pub(crate) fn reach_runs() -> (u64, u64) {
    REACH_RUNS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(super) use fused::index_refills;

#[cfg(test)]
thread_local! {
    static INDEX_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test hook: how many gather tables a full refresh or snapshot restore
/// checked for affected inputs.
#[cfg(test)]
pub(super) fn index_checks() -> usize {
    INDEX_CHECKS.with(std::cell::Cell::get)
}

enum PrimedRefresh<'a> {
    All,
    RestoredSegment,
    Replay(&'a [RefreshTarget]),
}

/// Rebuild the folded gathers' positions and compacted chains' tuples after
/// priming, replaying, or restoring the kept values they read.
fn refill_primed(prog: &TapeProgram, exec: &mut TapeExec, refresh: PrimedRefresh<'_>) {
    exec.scratch.fscratch.sections_ran();
    let slab = resolve::Slab::new(&mut exec.slab, &exec.slot_off, &prog.tables.slots);
    if let PrimedRefresh::Replay(targets) = refresh {
        for &target in targets {
            // SAFETY: targets come from this program's tables, the kept
            // sections have run, and nothing else is writing the slab.
            unsafe {
                match target {
                    RefreshTarget::Index { group, input } => exec.idx_tables[group][input]
                        .as_mut()
                        .expect("an indexed gather table")
                        .refill(slab),
                    #[cfg(not(target_arch = "wasm32"))]
                    RefreshTarget::Chain(id) => {
                        chain::refill_compact(id, &mut exec.chain_scratch, prog, slab)
                    }
                }
            }
        }
        return;
    }
    let wrote = |s: SlotId| {
        if matches!(refresh, PrimedRefresh::All) {
            return true;
        }
        // A snapshot exchanges only dedicated SEGMENT storages.
        let storage = prog.tables.slots[s as usize].storage as usize;
        prog.slab
            .storages
            .get(storage)
            .is_some_and(SegmentStore::stores)
    };
    for table in exec.idx_tables.iter_mut().flatten().flatten() {
        #[cfg(test)]
        INDEX_CHECKS.with(|c| c.set(c.get() + 1));
        if wrote(table.subscript) {
            // SAFETY: the kept sections have run and the slab is idle.
            unsafe { table.refill(slab) };
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    for ch in &prog.prepared().seg_chains {
        if let Some(plan) = ch.compact
            && (wrote(plan.mask) || plan.w_slot().is_some_and(wrote))
        {
            // SAFETY: as above.
            unsafe { chain::refill_compact(ch.id, &mut exec.chain_scratch, prog, slab) };
        }
    }
}

/// Execute one RHS call through the tape: prime the CONST + SEGMENT sections
/// if needed (first call of the scratch, or a changed parameter vector), then
/// run the CONTINUOUS section. Writes every element of `dy` (zero where no
/// rule writes it) and bumps `stats`.
/// The caller supplies the shared per-call inputs as an [`RhsCall`] (the
/// remaining [`Env`] fields — the program and the row-major state mirror —
/// are owned by the tape context).
pub(in crate::simulate_array) fn run_tape_call(
    ctx: &mut TapeCtx,
    call: &RhsCall,
    dy: &mut [f64],
    stats: &mut RhsStats,
) {
    let &RhsCall {
        state,
        params,
        forcing,
        t,
        declared,
        ..
    } = call;
    let forcing = forcing.borrow();
    let inputs = CallInputs {
        state,
        params,
        forcing: ForcingView::Map(&forcing),
        forcing_epoch: None,
        t,
        declared,
    };
    run_tape_inputs(ctx, &inputs, dy, ZeroDy::Unwritten);
    stats.taped_rules += ctx.exec.n_taped;
}

/// The per-call inputs of [`run_tape_inputs`]: the state vector the program's
/// state layout addresses, the positional parameters, the forcing buffer's
/// entries, the time, and the declared-name set for the forcing fault.
pub(in crate::simulate_array) struct CallInputs<'a> {
    pub(in crate::simulate_array) state: &'a [f64],
    pub(in crate::simulate_array) params: &'a [f64],
    pub(in crate::simulate_array) forcing: ForcingView<'a>,
    /// The epoch of the forcing the call reads, when the caller names one
    /// (a forcing set's): the SEGMENT section re-runs when it differs from
    /// the epoch the context last primed under. `None` keeps the context's
    /// own counter ([`TapeCtx::bump_forcing_epoch`]).
    pub(in crate::simulate_array) forcing_epoch: Option<u64>,
    pub(in crate::simulate_array) t: f64,
    pub(in crate::simulate_array) declared: &'a HashSet<String>,
}

/// Which elements of `dy` a call zeroes before the rules write it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::simulate_array) enum ZeroDy {
    /// Every element no rule is certain to write.
    Unwritten,
    /// Only those a conditional write may write on some calls: the caller
    /// keeps every row no rule writes zero itself
    /// ([`crate::RhsWorkspace::set_keep_unwritten`]).
    Unsure,
    /// None: they are left as the caller holds them, which is what a
    /// range-restricted program promises (API_SPEC §5.8: only the owned rows
    /// of the written variables are touched).
    None,
}

/// [`run_tape_call`]'s body; `zero_dy` says which elements of `dy` it zeroes
/// first ([`ZeroDy`]).
pub(in crate::simulate_array) fn run_tape_inputs(
    ctx: &mut TapeCtx,
    inputs: &CallInputs,
    dy: &mut [f64],
    zero_dy: ZeroDy,
) {
    let &CallInputs {
        state,
        params,
        forcing,
        forcing_epoch,
        t,
        declared,
    } = inputs;
    if let Some(epoch) = forcing_epoch {
        ctx.forcing_epoch = epoch;
    }
    // Parameter epoch: a params slice that differs bit for bit from the last
    // one bumps it (the negative-control test in `tests/tape_exec.rs` guards
    // this: bypassing it serves stale CONST values). The kept copy only
    // reallocates when the slice grows.
    //
    // With the pass `kept_reach`, only the parameters the kept sections read
    // are kept and compared, and `ctx.changed` marks those that differ (all
    // of them on the first call); the epoch moves when one does.
    let reach = ctx.prog.kept_reach.as_ref();
    match reach {
        Some(r) => {
            ctx.changed.clear();
            ctx.changed.resize(r.words(), 0);
            let fresh = ctx
                .last_params
                .as_ref()
                .is_none_or(|l| l.len() != r.params.len());
            let last = ctx.last_params.get_or_insert_with(Vec::new);
            if fresh {
                last.clear();
                last.extend(r.params.iter().map(|&p| params[p as usize]));
            }
            let mut moved = fresh;
            for (i, (&p, kept)) in r.params.iter().zip(last.iter_mut()).enumerate() {
                let v = params[p as usize];
                if fresh || v.to_bits() != kept.to_bits() {
                    *kept = v;
                    super::kept_reach::KeptReach::mark(&mut ctx.changed, i);
                    moved = true;
                }
            }
            if moved {
                ctx.param_epoch += 1;
            }
        }
        None => match &mut ctx.last_params {
            Some(last) if same_params(last, params) => {}
            slot => {
                let last = slot.get_or_insert_with(Vec::new);
                last.clear();
                last.extend_from_slice(params);
                ctx.param_epoch += 1;
            }
        },
    }
    let (param_epoch, forcing_epoch) = (ctx.param_epoch, ctx.forcing_epoch);
    let TapeCtx {
        prog,
        exec,
        mirror,
        segments,
        changed,
        ..
    } = ctx;
    let prog = &**prog;
    // Kept SEGMENT values are ranges of the program's own layout, which a
    // call plan may grow and move; and an exchange skips the section's
    // `Export` publishes, which an active reader would miss.
    #[cfg(not(target_arch = "wasm32"))]
    let segments = segments
        .as_mut()
        .filter(|_| exec.plan.is_none() && !exec.exports_active);
    #[cfg(target_arch = "wasm32")]
    let segments = segments.as_mut().filter(|_| !exec.exports_active);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let threads = exec.max_threads.unwrap_or_else(par::thread_budget);
        let ways = if threads <= 1 {
            1
        } else {
            par::call_ways(exec.call_work, threads)
        };
        exec.scratch.fscratch.workers.call_ways = ways;
        exec.scratch.fscratch.workers.threads = threads;
    }
    let prep = prog.prepared();
    // Every position the program writes lies in `dy`; the writes below are
    // unchecked, so this is checked once per call, in every build.
    assert!(
        dy.len() >= prep.dy.min_len,
        "dy has {} elements, but the program writes {}",
        dy.len(),
        prep.dy.min_len
    );
    // Zero what no rule writes; every other element is overwritten below.
    match zero_dy {
        ZeroDy::Unwritten => {
            for (a, b) in prep.dy.zero_ranges(dy.len()) {
                dy[a..b].fill(0.0);
            }
        }
        ZeroDy::Unsure => {
            for (a, b) in prep.dy.unsure_ranges() {
                dy[a..b].fill(0.0);
            }
        }
        ZeroDy::None => {}
    }
    // Refill the row-major state mirror: one strided pass per mirrored
    // variable block (column-major flat -> row-major at the same offset).
    let ways = call_ways(exec);
    for &i in &mirror.mirror_vars {
        let sv = &prog.state_vars[i as usize];
        let rm = &prep.state_rm[i as usize];
        let cm = &prep.state_cm[i as usize];
        unsafe {
            copy_strided_maybe_split(
                ways,
                mirror.state_rm.as_mut_ptr().add(mirror.offset[i as usize]),
                rm,
                state.as_ptr().add(sv.flat_offset),
                cm,
                &sv.shape,
            );
        }
    }
    let env = Env {
        prog,
        prep,
        forcing,
        state,
        state_rm: &mirror.state_rm,
        mirror: &mirror.offset,
        params,
        t,
        declared,
        arrays: &[],
    };

    // Section invalidation: two integer compares per steady-state call.
    // CONST depends on the parameter epoch alone; SEGMENT additionally on the
    // forcing epoch (a forcing refresh re-runs only the SEGMENT section).
    let const_end = prog.n_const as usize;
    let prime_end = (prog.n_const + prog.n_segment) as usize;
    // With the pass `kept_reach`, a primed executor runs again only the
    // parts of the kept sections a changed input reaches
    // ([`super::kept_reach`]); with exports active it runs them whole, so
    // that every `Export` of the sections publishes.
    let reach = prog
        .kept_reach
        .as_ref()
        .filter(|_| exec.primed_param_epoch != 0 && !exec.exports_active);
    exec.scratch.funcs.recurs = exec.primed_param_epoch != 0;
    if exec.primed_param_epoch != param_epoch {
        let forcing_moved = exec.primed_forcing_epoch != forcing_epoch;
        exec.primed_param_epoch = param_epoch;
        exec.primed_forcing_epoch = forcing_epoch;
        if let Some(store) = segments {
            store.param_epoch = param_epoch;
            store.clear();
        }
        match reach {
            Some(r) => {
                if forcing_moved {
                    super::kept_reach::KeptReach::mark(changed, r.params.len());
                }
                run_reached(&env, r, changed, exec, dy);
            }
            None => {
                #[cfg(test)]
                SECTION_PRIMES.with(|c| c.set((c.get().0 + 1, c.get().1)));
                run_range(&env, 0..prime_end, exec, dy);
                refill_primed(prog, exec, PrimedRefresh::All);
            }
        }
    } else if exec.primed_forcing_epoch != forcing_epoch {
        let primed = std::mem::replace(&mut exec.primed_forcing_epoch, forcing_epoch);
        let swapped = match segments {
            Some(store) => {
                let swapped = store.swap_in(param_epoch, primed, forcing_epoch, exec);
                if !swapped && primed != 0 {
                    store.keep(param_epoch, primed, exec);
                }
                swapped
            }
            None => false,
        };
        if swapped {
            refill_primed(prog, exec, PrimedRefresh::RestoredSegment);
        } else {
            #[cfg(test)]
            SECTION_PRIMES.with(|c| c.set((c.get().0, c.get().1 + 1)));
            match reach {
                Some(r) => {
                    changed.iter_mut().for_each(|w| *w = 0);
                    super::kept_reach::KeptReach::mark(changed, r.params.len());
                    run_reached(&env, r, changed, exec, dy);
                }
                None => {
                    run_range(&env, const_end..prime_end, exec, dy);
                    refill_primed(prog, exec, PrimedRefresh::All);
                }
            }
        }
    }
    // With nothing reading the published observeds, the output-only tail of
    // the section is not run.
    let end = if exec.exports_active {
        prog.instrs.len()
    } else {
        prime_end + prog.n_rhs as usize
    };
    run_continuous(&env, prime_end..end, exec, dy);
}

#[cfg(test)]
fn note_segment_probes(count: usize) {
    if let Some(m) = frame_measurement() {
        m.segment_probes
            .fetch_add(count, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Plans in output-to-source order. Trace only the requested elements
/// through intermediate boxes, which may be much larger than either end.
pub(super) fn gather_values(plans: &[&GatherPlan], src: &[f64]) -> Vec<f64> {
    let plan = plans[0];
    let src_shape = &plans.last().unwrap().src_shape;
    assert_eq!(src.len(), src_shape.iter().product::<usize>());
    let size = plan.shape.iter().product::<usize>();
    #[cfg(test)]
    if let Some(m) = frame_measurement() {
        m.gathered_at_build
            .fetch_add(size, std::sync::atomic::Ordering::Relaxed);
    }
    if plans.len() > 1 {
        let steps: Vec<_> = plans
            .iter()
            .map(|p| {
                let (base, strides) =
                    kernels::gather_strides(p, &resolve::rm_strides(&p.src_shape));
                // Index fragmented axes once, never the Cartesian product.
                // For sparse reads, keep searching if all searches together
                // cost at most one pass over the axis.
                let axes: Vec<_> = p
                    .segs
                    .iter()
                    .zip(&p.shape)
                    .map(|(segs, &n)| {
                        if segs.len() <= 2 || size <= n / segs.len().ilog2() as usize {
                            return None;
                        }
                        let mut coords = vec![usize::MAX; n];
                        #[cfg(test)]
                        note_segment_probes(n);
                        for &(o, len, s) in segs {
                            #[cfg(test)]
                            note_segment_probes(1 + len);
                            for (j, coord) in coords[o..o + len].iter_mut().enumerate() {
                                *coord = s + j;
                            }
                        }
                        Some(coords)
                    })
                    .collect();
                (base, strides, axes)
            })
            .collect();
        return (0..size)
            .map(|mut index| {
                for (p, (base, strides, axes)) in plans.iter().zip(&steps) {
                    let mut offset = *base;
                    for d in (0..p.shape.len()).rev() {
                        let i = index % p.shape[d];
                        index /= p.shape[d];
                        let coord = if let Some(coords) = &axes[d] {
                            #[cfg(test)]
                            note_segment_probes(1);
                            if coords[i] == usize::MAX {
                                return 0.0; // uncovered ghost
                            }
                            coords[i]
                        } else {
                            let segs = &p.segs[d];
                            let at = segs.partition_point(|&(o, len, _)| {
                                #[cfg(test)]
                                note_segment_probes(1);
                                o + len <= i
                            });
                            let Some(&(o, _, s)) = segs.get(at).filter(|&&(o, _, _)| o <= i) else {
                                return 0.0; // uncovered ghost
                            };
                            s + (i - o)
                        };
                        offset += coord as i64 * strides[d];
                    }
                    index = offset as usize;
                }
                src[index]
            })
            .collect();
    }
    let mut out = vec![0.0; size];
    let strides = resolve::rm_strides(src_shape);
    let sv = resolve::SrcView {
        ptr: src.as_ptr(),
        shape: src_shape,
        strides: &strides,
    };
    // SAFETY: `src` holds the plan's whole source box and `out` its output
    // box.
    unsafe { kernels::exec_gather(plan, &sv, out.as_mut_ptr(), false) };
    out
}
