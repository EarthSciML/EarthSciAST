//! Fused groups over small boxes, or over large ones in short runs.
//!
//! A call of a few lanes runs a group over a box of one to a few hundred
//! elements, and a larger box may still be read in runs of a few lanes each.
//! The chunked loops of [`super::fused`] then spend their time around the
//! loops: each operand is resolved for each micro-op, each kernel has a loop
//! per kind of operand, and each loop starts with a scalar part. Such a group
//! is executed here instead: its operands are laid out in one table per piece
//! of a run, every kernel is one loop over blocks of [`BLOCK`] elements, and
//! the registers lie [`SHORT`] elements apart, so they share the nearest
//! cache. [`runs_short`] decides.
//!
//! The kernels are the same scalar functions applied to the same elements in
//! the same order, so every value has the bits the chunked loops give it.

use super::super::super::scalar_ops::{with_bin_kernel, with_un_kernel};
use super::super::super::{BinCode, UnCode};
use super::super::fuse::for_each_operand;
use super::super::ir::*;
use super::super::positions::{Positions, copy_run};
use super::fused::{
    Group, MSrc, chunk_takes, flag, fold_chunk, fold_chunk_trail, with_bin2_kernels,
};
use smallvec::SmallVec;

/// The most elements of a run executed at a time, and the distance between
/// registers.
pub(crate) const SHORT: usize = 128;

/// The elements a kernel computes at a time. A run is rounded up to whole
/// blocks; what is computed past its end stays in the registers and is read by
/// nothing.
pub(crate) const BLOCK: usize = 4;

type Block = [f64; BLOCK];

/// What a group's micro-ops need to run here, worked out once per program.
#[derive(Clone, Debug)]
pub(crate) struct ShortCode {
    /// The micro-ops, one list after the other.
    pub(super) ops: Vec<ShortOp>,
    /// What a piece runs ([`Piece::list`]): one list for the group, or those of
    /// [`FusedSpec::by_row`].
    pub(super) lists: Vec<ShortList>,
    /// How each input is found for a run.
    pub(super) inputs: Vec<InputAt>,
    /// Registers, the input registers included.
    pub(super) n_regs: usize,
    pub(super) group: GroupCode,
}

/// A list of micro-ops and where it leaves its results.
#[derive(Clone, Debug)]
pub(super) struct ShortList {
    /// Its part of [`ShortCode::ops`].
    pub(super) ops: std::ops::Range<usize>,
    /// Outputs written by their micro-op on whole blocks.
    stored: SmallVec<[u64; 2]>,
    /// The register of each output.
    pub(super) outs: SmallVec<[GroupIx; 2]>,
    /// The register a reduction folds (0 for none).
    pub(super) reduce: GroupIx,
    /// The inputs its micro-ops read.
    reads: SmallVec<[u64; 2]>,
}

/// Bit `k` of `bits`.
fn bit(bits: &[u64], k: usize) -> bool {
    bits[k / 64] >> (k % 64) & 1 != 0
}

impl ShortList {
    /// Whether output `k` still has to be copied from its register after a
    /// piece, which is `whole` when it ends with a block.
    #[inline(always)]
    pub(super) fn copies(&self, k: usize, whole: bool) -> bool {
        (!whole || !bit(&self.stored, k)) && self.outs[k] != MicroList::NOT_READ
    }

    /// Whether the list needs input `i` of `fs` brought to its register. A
    /// read at positions the group is given is made in any case, since it may
    /// raise a fault.
    #[inline(always)]
    pub(super) fn loads(&self, fs: &FusedSpec, i: usize) -> bool {
        fs.inputs[i].index.is_some() || bit(&self.reads, i)
    }
}

/// The runs of a group and what surrounds its micro-ops, laid out for one
/// pass over the whole box.
#[derive(Clone, Debug)]
pub(super) struct GroupCode {
    pub(super) runs: Vec<FusedRun>,
    pub(super) pieces: Vec<Piece>,
    /// Per input, how a read of the whole box goes through its plan: by
    /// stretches of the box, from where each starts, leaving out the rows
    /// whose list does not read the input.
    pub(super) whole: Vec<Option<Vec<(usize, Positions)>>>,
    /// The inputs brought to a register before the micro-ops of a run.
    pub(super) loads: Vec<u16>,
    pub(super) fold: Option<FoldKernel>,
}

/// At most [`SHORT`] elements of a run.
#[derive(Clone, Debug)]
pub(super) struct Piece {
    pub(super) run: usize,
    /// Its list ([`ShortCode::lists`]).
    pub(super) list: usize,
    pub(super) done: usize,
    pub(super) len: usize,
    /// Per entry of [`GroupCode::loads`], the read through its plan.
    pub(super) reads: Vec<Option<Positions>>,
}

/// The positions the box elements `at` read through `plan`, or `None` when
/// one of them lies outside its source.
fn positions(plan: &ChunkGather, at: std::ops::Range<usize>) -> Option<Positions> {
    // Seek once per axis at the start of a piece, then walk the sorted
    // segments forward until the coordinate wraps to the next row.
    let mut cursor = SmallVec::<[usize; 4]>::from_elem(0, plan.shape.len());
    let start = at.start;
    at.map(|flat| {
        let (mut rest, mut off) = (flat, 0i64);
        for a in (0..plan.shape.len()).rev() {
            let i = rest % plan.shape[a];
            rest /= plan.shape[a];
            let segs = &plan.segs[a];
            let k = &mut cursor[a];
            if i == 0 {
                *k = 0;
            } else if flat == start {
                *k = segs.partition_point(|&(o, l, _)| o + l <= i);
            }
            while segs.get(*k).is_some_and(|&(o, l, _)| o + l <= i) {
                *k += 1;
            }
            let &(o, _, src) = segs.get(*k)?;
            off += plan.strides[a] * (src + i.checked_sub(o)?) as i64;
        }
        u32::try_from(off + plan.base).ok()
    })
    .collect::<Option<Vec<u32>>>()
    .map(Positions::of)
}

/// The largest box that runs here whatever the length of its runs.
const MAX_ELEMS: usize = 1024;

/// The most runs of such a box.
const MAX_RUNS: usize = 256;

/// The most runs of a larger box. Each run has a piece laid out, and the gain
/// goes down as they no longer fit the nearest cache: the same group of eight
/// operations over runs of 112 elements takes 8% fewer instructions here at 128
/// runs, 5% fewer at 512 and 1% more at 1,024.
const MAX_SHORT_RUNS: usize = 1024;

/// Whether the group runs here. A run is a stretch of the box over which
/// every input advances by its own constant step.
///
/// The chunked loops take up a group anew for each run, and run it in loops
/// that cost less per element than the blocks here. So for a box larger than
/// [`MAX_ELEMS`] the length of its runs decides: it runs here when they are
/// shorter than a piece on average. Measured in instructions over the groups
/// of the chemistry column's documents with AVX2, by mean run length: 64
/// elements 11 to 52% fewer here, 112 elements 1 to 43% fewer, 128 elements
/// from 36% fewer to 30% more, about 256 elements 54% more in all.
///
/// A larger box with an input read through a position list stays with the
/// chunked loops: at such run lengths its groups take from 34% fewer to 12%
/// more here, so the length does not decide for them.
///
/// A group whose rows have lists of their own ([`FusedSpec::by_row`]) runs here
/// whatever its size: the chunked loops run one list for all rows, and the pass
/// that made the lists weighed them against those loops.
pub(crate) fn runs_short(fs: &FusedSpec) -> bool {
    if fs.by_row.is_some() {
        return true;
    }
    let (elems, runs) = (fs.n_elems(), fs.schedule.n_runs);
    if elems <= MAX_ELEMS {
        return runs <= MAX_RUNS;
    }
    runs <= MAX_SHORT_RUNS
        && elems < SHORT * runs
        && fs
            .inputs
            .iter()
            .all(|i| i.gather.is_none() && i.index.is_none())
}

/// Folds `c` values at box offset `at` into a group's reduction, whose shape
/// is the second argument ([`FusedReduce`]'s `n_inner`, or its `trail`).
pub(super) type FoldKernel =
    unsafe fn(acc: *mut f64, n: usize, at: usize, init: f64, v: *const f64, c: usize);

#[derive(Clone, Copy, Debug)]
pub(super) struct ShortOp {
    pub(super) kernel: Kernel,
    /// The operands' entries in the operand table.
    pub(super) a: u16,
    pub(super) b: u16,
    pub(super) c: u16,
    pub(super) out: u16,
    /// The output the micro-op may write instead of its register.
    pub(super) direct: u16,
}

/// `dst[k] = f(a[k], b[k], c[k])` for the first `len` elements at least, one
/// instance per scalar function.
pub(super) type Kernel = unsafe fn(dst: *mut f64, len: usize, a: &At, b: &At, c: &At);

/// How a kernel runs a scalar function that captures nothing.
#[derive(Clone, Copy)]
enum Loop {
    /// Over whole blocks.
    Blocks,
    /// Over the run's elements alone, for a function whose cost is per element.
    Each,
}

fn kernel_of<F: Fn(f64, f64, f64) -> f64 + Copy>(_: F, how: Loop) -> Kernel {
    const { assert!(std::mem::size_of::<F>() == 0) };
    #[cfg(target_arch = "x86_64")]
    if super::simd_level() != super::SimdLevel::Generic {
        // SAFETY of the call: the level says the processor has AVX2.
        return match how {
            Loop::Blocks => blocks_avx2::<F>,
            Loop::Each => each_avx2::<F>,
        };
    }
    match how {
        Loop::Blocks => blocks::<F>,
        Loop::Each => each::<F>,
    }
}

/// The value of a function type that captures nothing.
#[inline(always)]
fn the<F: Copy>() -> F {
    const { assert!(std::mem::size_of::<F>() == 0) };
    // SAFETY: a value of no size is read from any aligned pointer, and the one
    // `kernel_of` was given shows that the type has a value.
    unsafe { std::ptr::NonNull::<F>::dangling().read() }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn blocks_avx2<F: Fn(f64, f64, f64) -> f64 + Copy>(
    dst: *mut f64,
    len: usize,
    a: &At,
    b: &At,
    c: &At,
) {
    unsafe { blocks::<F>(dst, len, a, b, c) }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn each_avx2<F: Fn(f64, f64, f64) -> f64 + Copy>(
    dst: *mut f64,
    len: usize,
    a: &At,
    b: &At,
    c: &At,
) {
    unsafe { each::<F>(dst, len, a, b, c) }
}

/// See [`Loop::Blocks`].
#[inline(always)]
unsafe fn blocks<F: Fn(f64, f64, f64) -> f64 + Copy>(
    dst: *mut f64,
    len: usize,
    a: &At,
    b: &At,
    c: &At,
) {
    // A step is 0 or a block. Operands that all step share one index.
    if a.step & b.step & c.step == BLOCK {
        let [a, b, c] = [a, b, c].map(|x| At {
            ptr: x.ptr,
            step: BLOCK,
        });
        unsafe { block_loop::<F>(dst, len, a, b, c) }
    } else {
        unsafe { block_loop::<F>(dst, len, *a, *b, *c) }
    }
}

#[inline(always)]
unsafe fn block_loop<F: Fn(f64, f64, f64) -> f64 + Copy>(
    dst: *mut f64,
    len: usize,
    mut a: At,
    mut b: At,
    mut c: At,
) {
    let f = the::<F>();
    let mut j = 0;
    while j < len {
        unsafe {
            let x: Block = a.ptr.cast::<Block>().read();
            let y: Block = b.ptr.cast::<Block>().read();
            let z: Block = c.ptr.cast::<Block>().read();
            let mut r: Block = [0.0; BLOCK];
            for l in 0..BLOCK {
                r[l] = f(x[l], y[l], z[l]);
            }
            dst.add(j).cast::<Block>().write(r);
        }
        for p in [&mut a, &mut b, &mut c] {
            p.ptr = p.ptr.wrapping_add(p.step);
        }
        j += BLOCK;
    }
}

/// See [`Loop::Each`].
#[inline(always)]
unsafe fn each<F: Fn(f64, f64, f64) -> f64 + Copy>(
    dst: *mut f64,
    len: usize,
    a: &At,
    b: &At,
    c: &At,
) {
    let f = the::<F>();
    let at = |p: &At, k: usize| unsafe { *p.ptr.add(if p.step == 0 { 0 } else { k }) };
    for k in 0..len {
        unsafe { *dst.add(k) = f(at(a, k), at(b, k), at(c, k)) };
    }
}

#[inline(always)]
unsafe fn fold<F: Fn(f64, f64) -> f64 + Copy, const TRAIL: bool>(
    acc: *mut f64,
    n: usize,
    at: usize,
    init: f64,
    v: *const f64,
    c: usize,
) {
    unsafe {
        if TRAIL {
            fold_chunk_trail(acc, n, at, init, v, c, the::<F>())
        } else {
            fold_chunk(acc, n, at, init, v, c, the::<F>())
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn fold_avx2<F: Fn(f64, f64) -> f64 + Copy, const TRAIL: bool>(
    acc: *mut f64,
    n: usize,
    at: usize,
    init: f64,
    v: *const f64,
    c: usize,
) {
    unsafe { fold::<F, TRAIL>(acc, n, at, init, v, c) }
}

fn fold_kernel_of<F: Fn(f64, f64) -> f64 + Copy>(_: F, trail: bool) -> FoldKernel {
    #[cfg(target_arch = "x86_64")]
    if super::simd_level() != super::SimdLevel::Generic {
        return if trail {
            fold_avx2::<F, true>
        } else {
            fold_avx2::<F, false>
        };
    }
    if trail {
        fold::<F, true>
    } else {
        fold::<F, false>
    }
}

impl GroupCode {
    fn of(fs: &FusedSpec, lists: &[ShortList]) -> GroupCode {
        let runs = fs.schedule.expanded();
        let loads: Vec<u16> = (fs.inputs.iter().enumerate())
            .filter(|(_, inp)| inp.load_reg != GroupIx::MAX)
            .map(|(i, _)| i as u16)
            .collect();
        let mut pieces = Vec::new();
        let mut add = |run: usize, from: usize, n: usize, list: usize| {
            for done in (from..from + n).step_by(SHORT) {
                let len = (from + n - done).min(SHORT);
                let at = runs[run].out_off as usize + done;
                pieces.push(Piece {
                    run,
                    list,
                    done,
                    len,
                    reads: (loads.iter())
                        .map(|&i| positions(fs.inputs[i as usize].gather.as_deref()?, at..at + len))
                        .collect(),
                });
            }
        };
        match &fs.by_row {
            Some(b) => (b.stretches.iter()).for_each(|s| {
                add(
                    s.run as usize,
                    s.from as usize,
                    s.len as usize,
                    s.list as usize,
                );
            }),
            None => (runs.iter().enumerate()).for_each(|(k, r)| add(k, 0, r.len as usize, 0)),
        }
        // The stretches of the box in which a list reads input `i`.
        let read = |i: usize| -> Vec<std::ops::Range<usize>> {
            if fs.by_row.is_none() {
                return std::iter::once(0..fs.n_elems()).collect();
            }
            let mut at: Vec<_> = (pieces.iter().filter(|p| lists[p.list].loads(fs, i)))
                .map(|p| {
                    let from = runs[p.run].out_off as usize + p.done;
                    from..from + p.len
                })
                .collect();
            at.sort_unstable_by_key(|r| r.start);
            at.dedup_by(|next, last| {
                let joined = last.end == next.start;
                if joined {
                    last.end = next.end;
                }
                joined
            });
            at
        };
        let whole = (fs.inputs.iter().enumerate())
            .map(|(i, inp)| {
                let plan = inp.gather.as_deref().filter(|g| g.whole)?;
                (read(i).into_iter())
                    .map(|at| Some((at.start, positions(plan, at)?)))
                    .collect()
            })
            .collect();
        let fold = fs.reduce.as_ref().map(|r| {
            let op = &r.op;
            macro_rules! k {
                ($f:expr) => {
                    fold_kernel_of(|x: f64, y: f64| $f(x, y), r.trail != 1)
                };
            }
            with_bin_kernel!(f64, op, k)
        });
        GroupCode {
            runs,
            pieces,
            whole,
            loads,
            fold,
        }
    }
}

/// The kernel of a micro-op, or `None` for one the chunked loops alone run.
fn kernel(m: &MicroOp) -> Option<Kernel> {
    Some(match m {
        MicroOp::Bin { op, .. } => {
            let how = match op {
                BinCode::Pow | BinCode::Atan2 => Loop::Each,
                _ => Loop::Blocks,
            };
            macro_rules! k {
                ($f:expr) => {
                    kernel_of(|x: f64, y: f64, _: f64| $f(x, y), how)
                };
            }
            with_bin_kernel!(f64, op, k)
        }
        MicroOp::Bin2 { op1, op2, swap, .. } => {
            macro_rules! k {
                ($f1:ident, $f2:ident) => {
                    if *swap {
                        kernel_of(move |x, y, z| $f2(z, $f1(x, y)), Loop::Blocks)
                    } else {
                        kernel_of(move |x, y, z| $f2($f1(x, y), z), Loop::Blocks)
                    }
                };
            }
            with_bin2_kernels!(op1, op2, k)
        }
        MicroOp::Un { op, .. } => {
            let how = match op {
                UnCode::Sqrt | UnCode::Abs | UnCode::Not => Loop::Blocks,
                _ => Loop::Each,
            };
            macro_rules! k {
                ($f:expr) => {
                    kernel_of(|x: f64, _: f64, _: f64| $f(x), how)
                };
            }
            with_un_kernel!(f64, op, k)
        }
        MicroOp::Neg { .. } => kernel_of(|x: f64, _, _| -x, Loop::Blocks),
        MicroOp::Mov { .. } => kernel_of(|x: f64, _, _| x, Loop::Blocks),
        MicroOp::Select { .. } => kernel_of(
            |x: f64, y: f64, z: f64| std::hint::select_unpredictable(z != 0.0, x, y),
            Loop::Blocks,
        ),
        MicroOp::Scan { .. } | MicroOp::Load { .. } => return None,
    })
}

#[derive(Clone, Copy, Debug)]
pub(super) enum InputAt {
    /// At the box offset of the run.
    Aligned,
    /// In its own register.
    Register(u16),
    /// At shifted offset `s`: the elements in order, in register `r` when they
    /// are apart, or one element for the whole run.
    Shifted(u16),
    ShiftedRegister(u16, u16),
    ShiftedOne(u16),
}

pub(super) const NONE: u16 = u16::MAX;

/// One operand: its first element and how far the next block is (0 for a value
/// the whole run shares, held in a block of its own).
#[derive(Clone, Copy, Debug)]
pub(super) struct At {
    pub(super) ptr: *const f64,
    pub(super) step: usize,
}

/// The buffers a group is run with, kept between groups.
#[derive(Default)]
pub(super) struct ShortScratch {
    table: Vec<At>,
    /// The shared values, a block each: the scalars, then the inputs that are
    /// one element per run.
    shared: Vec<Block>,
    /// Copies of the inputs of a run that does not end with a block.
    padded: Vec<f64>,
}

impl ShortCode {
    /// [`Self::of`], worked out the first time `fs` runs.
    pub(super) fn cached(fs: &FusedSpec) -> Option<&ShortCode> {
        fs.short.get_or_init(|| ShortCode::of(fs)).as_ref()
    }

    /// The code of `fs`, or `None` when the chunked loops run it: where
    /// [`runs_short`] says no, or for a micro-op they alone execute.
    fn of(fs: &FusedSpec) -> Option<ShortCode> {
        if !runs_short(fs) || !fs.scan_fuse.is_empty() {
            return None;
        }
        let n_regs = fs.n_regs as usize + fs.n_load_regs as usize;
        let n_table = n_regs + fs.scalars.len() + fs.inputs.len();
        if n_table >= NONE as usize || fs.outputs.len() >= NONE as usize {
            return None;
        }
        let at = |m: &MRef| match *m {
            MRef::Reg(r) => r,
            MRef::Scal(i) => (n_regs + i as usize) as u16,
            MRef::In(i) => (n_regs + fs.scalars.len() + i as usize) as u16,
        };
        let mut ops = Vec::new();
        let mut lists = Vec::new();
        let mut add = |micro: &[MicroOp],
                       direct: &[(u32, u32)],
                       outs: SmallVec<[GroupIx; 2]>,
                       reduce: Option<GroupIx>| {
            let first = ops.len();
            let mut reads = SmallVec::from_elem(0, fs.inputs.len().div_ceil(64));
            for m in micro {
                let (a, b, c, out) = match m {
                    MicroOp::Bin { a, b, out, .. } => (at(a), at(b), at(b), *out),
                    MicroOp::Bin2 { a, b, c, out, .. } => (at(a), at(b), at(c), *out),
                    MicroOp::Un { a, out, .. }
                    | MicroOp::Neg { a, out }
                    | MicroOp::Mov { a, out } => (at(a), at(a), at(a), *out),
                    MicroOp::Select { cond, a, b, out } => (at(a), at(b), at(cond), *out),
                    MicroOp::Scan { .. } | MicroOp::Load { .. } => return None,
                };
                for_each_operand(m, |r| {
                    if let MRef::In(i) = *r {
                        reads[i as usize / 64] |= 1 << (i % 64);
                    }
                });
                ops.push(ShortOp {
                    kernel: kernel(m)?,
                    a,
                    b,
                    c,
                    out,
                    direct: NONE,
                });
            }
            let mut stored = SmallVec::from_elem(0, fs.outputs.len().div_ceil(64));
            for &(mi, k) in direct {
                stored[k as usize / 64] |= 1 << (k % 64);
                ops[first + mi as usize].direct = k as u16;
            }
            lists.push(ShortList {
                ops: first..ops.len(),
                stored,
                outs,
                reduce: reduce.unwrap_or(0),
                reads,
            });
            Some(())
        };
        match &fs.by_row {
            Some(by_row) => {
                for l in &by_row.lists {
                    add(&l.micro, &l.direct, l.outputs.clone(), l.reduce)?;
                }
            }
            None => add(
                &fs.micro,
                &fs.direct,
                fs.outputs.iter().map(|o| o.0).collect(),
                fs.reduce.as_ref().map(|r| r.reg),
            )?,
        }
        let inputs = fs.inputs.iter().map(|inp| match inp.shifted_ix {
            None if inp.load_reg != GroupIx::MAX => InputAt::Register(inp.load_reg),
            None => InputAt::Aligned,
            Some(s) if inp.load_reg != GroupIx::MAX => InputAt::ShiftedRegister(s, inp.load_reg),
            Some(s) if inp.elem_stride == 0 => InputAt::ShiftedOne(s),
            Some(s) => InputAt::Shifted(s),
        });
        Some(ShortCode {
            inputs: inputs.collect(),
            n_regs,
            group: GroupCode::of(fs, &lists),
            ops,
            lists,
        })
    }
}

#[cfg(test)]
thread_local! {
    static ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    static RAN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Run `f` with every group in the chunked executor.
#[cfg(test)]
pub(in crate::simulate_array::tape) fn without_short_groups<R>(f: impl FnOnce() -> R) -> R {
    let was = ENABLED.replace(false);
    let r = f();
    ENABLED.set(was);
    r
}

/// The groups this thread ran here since the last call.
#[cfg(test)]
pub(in crate::simulate_array::tape) fn take_short_groups() -> usize {
    RAN.replace(0)
}

/// Whether small groups run outside the chunked executor (always, but for
/// [`without_short_groups`]).
pub(super) fn enabled() -> bool {
    #[cfg(test)]
    return ENABLED.get();
    #[cfg(not(test))]
    true
}

/// Count a group run by the stream with those run here.
#[cfg(test)]
pub(super) fn note_group() {
    RAN.set(RAN.get() + 1);
}

/// Run group `g` over its whole box, or do nothing and return `false` when it
/// is not one this executor runs: the reads through a plan, the micro-ops run
/// by run, and the fold of its reduction, each without the bookkeeping that
/// windows, chunks and repeated reads need.
///
/// # Safety
/// As for `exec_fused`, with `g` resolved for this call, its accumulator
/// seeded unless it seeds itself, and `regs` its register file.
pub(super) unsafe fn run_group(g: &Group, scratch: &mut ShortScratch, regs: *mut f64) -> bool {
    #[cfg(target_arch = "x86_64")]
    if super::simd_level() != super::SimdLevel::Generic {
        // SAFETY: the level says the processor has AVX2.
        return unsafe { run_group_avx2(g, scratch, regs) };
    }
    unsafe { run_group_body(g, scratch, regs) }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn run_group_avx2(g: &Group, scratch: &mut ShortScratch, regs: *mut f64) -> bool {
    unsafe { run_group_body(g, scratch, regs) }
}

/// See [`run_group`].
#[inline(always)]
unsafe fn run_group_body(g: &Group, scratch: &mut ShortScratch, regs: *mut f64) -> bool {
    #[cfg(test)]
    if !ENABLED.get() {
        return false;
    }
    let fs = g.fs;
    let Some(code) = ShortCode::cached(fs) else {
        return false;
    };
    let group = &code.group;
    // An index gather with no table reads its subscripts in the chunked loop.
    let ready = |&i: &u16| {
        let i = i as usize;
        fs.inputs[i].index.is_none() || matches!(g.idx.get(i), Some(Some(_)))
    };
    if crate::precision::is_f32() || !group.loads.iter().all(ready) {
        return false;
    }
    #[cfg(test)]
    RAN.set(RAN.get() + 1);
    let n = fs.n_elems();
    for f in g.whole_src.0 {
        // SAFETY: the box holds the group's elements, and every position lies
        // in the plan's source.
        unsafe {
            match &group.whole[f.input] {
                Some(parts) => {
                    for (at, pos) in parts {
                        pos.read(f.src, f.dst.add(*at));
                    }
                }
                None => (*f.gather).fill(f.src, 0, n, f.dst),
            }
        }
    }
    scratch.start(code, g.svals, regs);
    let reg = |r: GroupIx| regs.wrapping_add(r as usize * SHORT);
    for piece in &group.pieces {
        let run = &group.runs[piece.run];
        let list = &code.lists[piece.list];
        let (done, len) = (piece.done, piece.len);
        let at = run.out_off as usize + done;
        for (&i, planned) in group.loads.iter().zip(&piece.reads) {
            let i = i as usize;
            if !list.loads(fs, i) {
                continue;
            }
            let inp = &fs.inputs[i];
            let (src, dst) = (g.bases[i], reg(inp.load_reg));
            // SAFETY: each source is its input's live box, each position lies
            // in it, and a register holds a run.
            unsafe {
                if let Some(plan) = inp.gather.as_deref() {
                    match planned {
                        Some(pos) => pos.read(src, dst),
                        None => plan.fill(src, at, len, dst),
                    }
                } else if let Some(Some(t)) = g.idx.get(i).filter(|_| inp.index.is_some()) {
                    let pos = &t.pos[at..at + len];
                    if t.all_in {
                        read_at(src, pos, dst);
                        continue;
                    }
                    for (k, &p) in pos.iter().enumerate() {
                        *dst.add(k) = if p == GATHER_GHOST {
                            0.0
                        } else {
                            *src.add(p as usize)
                        };
                    }
                } else if let Some(s) = inp.shifted_ix
                    && run.in_off[s as usize] != GHOST_OFF
                {
                    let from = src.offset(run.in_off[s as usize] as isize);
                    for k in 0..len {
                        let k = done + k;
                        *dst.add(k - done) = *from.offset(k as isize * inp.elem_stride as isize);
                    }
                }
            }
        }
        let r = Run {
            in_off: &run.in_off,
            at,
            done,
            len,
            bases: g.bases,
            outs: g.outs,
        };
        unsafe { run_short(fs, code, list, scratch, regs, &r) };
        if let (Some(fold), Some(r)) = (group.fold, &fs.reduce) {
            let n = if r.trail != 1 { r.trail } else { r.n_inner };
            unsafe { fold(g.red, n, at, r.init, reg(list.reduce), len) };
        }
    }
    true
}

/// `dst[k] = src[pos[k]]`.
#[inline(always)]
unsafe fn read_at(src: *const f64, pos: &[u32], dst: *mut f64) {
    for (k, &p) in pos.iter().enumerate() {
        unsafe { *dst.add(k) = *src.add(p as usize) };
    }
}

impl ShortScratch {
    /// Lay out what every run of the group shares: the registers at `regs`
    /// and the scalars.
    fn start(&mut self, code: &ShortCode, svals: &[f64], regs: *mut f64) {
        let n_in = code.inputs.len();
        self.shared.clear();
        self.shared.extend(svals.iter().map(|&v| [v; BLOCK]));
        self.shared.resize(svals.len() + n_in, [0.0; BLOCK]);
        self.table.clear();
        self.table.extend((0..code.n_regs).map(|r| At {
            ptr: regs.wrapping_add(r * SHORT),
            step: BLOCK,
        }));
        self.table.extend(self.shared.iter().map(|b| At {
            ptr: b.as_ptr(),
            step: 0,
        }));
    }
}

/// A piece of a run of a group, of at most [`SHORT`] elements.
struct Run<'a> {
    /// The run's shifted inputs' offsets.
    in_off: &'a [i64],
    /// The box offset of the piece.
    at: usize,
    /// How many elements of the run come before it.
    done: usize,
    len: usize,
    bases: &'a [*const f64],
    outs: &'a [(GroupIx, *mut f64)],
}

/// Run the micro-ops `list` of `fs` over a piece of a run and store its outputs.
///
/// # Safety
/// The pointers of `run` hold the piece's elements, and `regs` holds `code.n_regs` registers [`SHORT`] elements apart, those of
/// the inputs that have one filled.
#[inline(always)]
unsafe fn run_short(
    fs: &FusedSpec,
    code: &ShortCode,
    list: &ShortList,
    scratch: &mut ShortScratch,
    regs: *mut f64,
    run: &Run,
) {
    let (at, len) = (run.at, run.len);
    let whole = len.is_multiple_of(BLOCK);
    let n_scal = scratch.shared.len() - code.inputs.len();
    let first_in = code.n_regs + n_scal;
    if !whole {
        scratch.padded.resize(code.inputs.len() * SHORT, 0.0);
    }
    for (i, how) in code.inputs.iter().enumerate() {
        let shifted = |s: u16| match run.in_off[s as usize] {
            GHOST_OFF => None,
            o => Some(unsafe { run.bases[i].offset(o as isize) }),
        };
        let ptr = match *how {
            InputAt::Aligned => Some(unsafe { run.bases[i].add(at) }),
            InputAt::Shifted(s) => shifted(s).map(|p| unsafe { p.add(run.done) }),
            InputAt::Register(r) => {
                scratch.table[first_in + i] = scratch.table[r as usize];
                continue;
            }
            InputAt::ShiftedRegister(s, r) => {
                if shifted(s).is_some() {
                    scratch.table[first_in + i] = scratch.table[r as usize];
                    continue;
                }
                None
            }
            InputAt::ShiftedOne(s) => {
                let v = shifted(s).map_or(0.0, |p| unsafe { *p });
                scratch.shared[n_scal + i] = [v; BLOCK];
                scratch.table[first_in + i].ptr = scratch.shared[n_scal + i].as_ptr();
                continue;
            }
        };
        scratch.table[first_in + i] = match ptr {
            Some(ptr) if whole => At { ptr, step: BLOCK },
            Some(ptr) => unsafe {
                let copy = scratch.padded.as_mut_ptr().add(i * SHORT);
                copy_run(ptr, copy, len);
                At {
                    ptr: copy,
                    step: BLOCK,
                }
            },
            // Outside its source: zero.
            None => {
                scratch.shared[n_scal + i] = [0.0; BLOCK];
                At {
                    ptr: scratch.shared[n_scal + i].as_ptr(),
                    step: 0,
                }
            }
        };
    }
    let table = scratch.table.as_slice();
    let ops = &code.ops[list.ops.clone()];
    let straight = |ops: &[ShortOp]| {
        for op in ops {
            // SAFETY: every entry of the table holds the run's blocks, and the
            // destination is a register no operand names, or an output.
            unsafe {
                let dst = match op.direct {
                    k if k != NONE && whole && !run.outs[k as usize].1.is_null() => {
                        run.outs[k as usize].1.add(at)
                    }
                    _ => regs.add(op.out as usize * SHORT),
                };
                (op.kernel)(
                    dst,
                    len,
                    table.get_unchecked(op.a as usize),
                    table.get_unchecked(op.b as usize),
                    table.get_unchecked(op.c as usize),
                );
            }
        }
    };
    // The spans no element of the run takes are stepped over. They are spans of
    // the group's own list, which a row with a list of its own does not run.
    let skips: &[MicroSkip] = if fs.by_row.is_some() { &[] } else { &fs.skips };
    let mut mi = 0;
    for k in skips {
        let from = k.at as usize;
        if from < mi || from >= ops.len() {
            continue;
        }
        straight(&ops[mi..from]);
        mi = from;
        let cond = match k.cond {
            MRef::Reg(r) => r as usize,
            MRef::Scal(i) => code.n_regs + i as usize,
            MRef::In(i) => first_in + i as usize,
        };
        let cond = match table[cond] {
            At { ptr, step: 0 } => MSrc::C(unsafe { *ptr }),
            At { ptr, .. } => MSrc::P(ptr),
        };
        if !unsafe { chunk_takes(cond, len, k.when) } {
            mi = ((k.at + k.len) as usize).min(ops.len());
        }
    }
    straight(&ops[mi..]);
    for (k, (&reg, &(_, out))) in list.outs.iter().zip(run.outs).enumerate() {
        if !out.is_null() && list.copies(k, whole) {
            unsafe { copy_run(regs.add(reg as usize * SHORT), out.add(at), len) };
        }
    }
}

#[test]
fn periodic_positions_across_pieces_and_rows() {
    use smallvec::smallvec;
    let mut plan = ChunkGather {
        shape: smallvec![2, 512],
        strides: smallvec![2, 1],
        segs: smallvec![
            smallvec![(0, 2, 0)],
            (0..256).map(|k| (2 * k, 2, 0)).collect(),
        ],
        base: 3,
        whole: false,
        offsets: None,
        repeat: 0,
        invariant: false,
    };
    for range in [0..1024, 451..579] {
        let pos = positions(&plan, range.clone()).unwrap();
        for (k, p) in range.zip(pos.list()) {
            assert_eq!(p as usize, 3 + 2 * (k / 512) + k % 2);
        }
    }
    plan.segs[1].remove(250);
    assert!(positions(&plan, 499..503).is_none());
    assert!(positions(&plan, 502..512).is_some());
}
