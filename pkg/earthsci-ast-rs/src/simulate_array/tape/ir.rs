//! The tape IR: a flat, straight-line instruction program compiled from the
//! post-CSE expression graph of one model's RHS + observed rules.
//!
//! This is the compile-time half of tape compilation (Step 3a). Step 3b's
//! fast slab executor (`super::exec`) runs the program as the production RHS
//! hot path; a slow, allocation-happy *reference* executor lives in the
//! test-support module and pins the lowering bit-for-bit against the
//! production interpreter independently of the slab coloring.
//!
//! ## Semantics contract
//!
//! Every instruction's element semantics is DEFINED to be the per-cell
//! oracle's (`eval`), computed with the oracle's own kernels:
//!
//! * [`Instr::Bin`] applies
//!   [`binary_kernel_of`](super::super::eval::binary_kernel_of) elementwise
//!   in `(a, b)` order (scalar operands broadcast).
//! * [`Instr::Un`] applies
//!   [`unary_kernel_of`](super::super::eval::unary_kernel_of);
//!   [`Instr::Neg`] applies `x → -x` (the oracle's `negate` — NOT `0 - x`,
//!   which differs on signed zero).
//! * [`Instr::Select`] is `out[k] = cond[k] != 0 ? a[k] : b[k]`, with BOTH
//!   branches already evaluated. A scalar `cond` operand broadcasts (the §5.3
//!   runtime-scalar filter gate), which is elementwise-identical to keeping
//!   or replacing the whole term.
//! * [`Instr::JmpIfZero`] is the scalar-`ifelse` short circuit: the untaken
//!   branch's instructions are NEVER executed.
//! * [`Instr::Gather`] is a precompiled affine `index`: per-axis
//!   shift/wrap/fixed/broadcast segments (the axis classes of
//!   `vectorized.rs`) with ghost-0 (homogeneous Dirichlet) fill outside the
//!   source extent.
//! * [`Instr::Ramp`] is a coordinate ramp: an index symbol read as a value
//!   along one axis of the box.
//! * [`Instr::Region`] is one `eval_makearray` region write (later regions
//!   overwrite earlier ones).
//! * [`Instr::Assemble`] is a whole `eval_makearray`: the zero-filled
//!   array box with every region written in order, in one instruction.
//! * [`Instr::ConstArray`] materializes an inline array literal: the elements
//!   `eval_const` produces for that node, in row-major order,
//!   already precision-rounded at ingress — the same `f64`s the interpreter
//!   would have read out of the same `Value::Array`.
//! * [`Instr::Count`] counts the entries of a rank-1 array window that stand
//!   in one comparison to the query, elementwise in the query: the rank-0
//!   indicator sum of an interpolation bracket, whose fold of `0.0`/`1.0`
//!   terms is that count exactly, however it is computed.
//! * [`Instr::Reduce`] folds a source box down over a set of axes with a
//!   binary kernel, visiting the source in ROW-MAJOR order. That order is the
//!   per-cell oracle's contraction odometer (`CartesianTuples`, LAST name
//!   fastest) from the reduction identity, which is what makes a scalar
//!   reduction bit-identical to `reduce_contraction`'s `acc = combine(acc,
//!   term)` loop.
//! * [`Instr::Scan`] is `run_prefix_scan` over a whole box: a running fold
//!   along one axis, ascending (descending for a reverse scan), independently for every position of the
//!   other axes, writing the inclusive or exclusive partial result.
//! * [`Instr::IndexGather`] is `index_into` with one subscript that is DATA:
//!   the subscript operand is rounded (`f64::round`, then `as i64`, exactly
//!   `eval_index_args`) and an out-of-range position reads the zero ghost.
//! * [`Instr::DataGather`] is `index_into` once per element, every
//!   subscript a value computed per element (or one scalar for the box):
//!   rounded as `eval_index_args` rounds it, then the zero ghost (a state or
//!   observed source) or the const array's boundary policy, else the
//!   fail-closed `E_TREEWALK_CONSTARRAY_OOB` the oracle latches at its first
//!   faulting cell.
//! * [`Instr::TableGather`] reads its source at positions fixed at build
//!   time (one per output element, or the ghost `+0.0`): an `index` whose
//!   subscripts are build-time data rather than an affine map of the box.
//! * [`Instr::SegReduce`] is a compressed-row reduction: each output cell
//!   folds its own contiguous run of a term list, skipping the terms a mask
//!   excludes, which is `reduce_contraction`'s loop over an explicit list of
//!   admitted contraction tuples (a join-gated or ragged contraction).
//! * [`Instr::LoadForcing`] is `lookup_variable`'s forcing arm: the entry the
//!   forcing buffer holds for the name, copied in row-major order (a 0-d entry
//!   read as a scalar, rounded to the active precision), and the same
//!   fail-closed fault when the buffer holds none. For a read inside a
//!   conditional branch the entry is loaded ahead of the branch and
//!   [`Instr::CheckForcing`] raises the fault inside it.
//! * [`Instr::Reshape`] is a row-major reinterpretation: the source's
//!   elements, in row-major order, under the output slot's box.
//! * [`Instr::Sweep`] is `sweep_recurrence`: its body runs once per cell of
//!   a recurrence's frame, the recurrence axis outermost and ascending, and
//!   each cell is published (rounded to the working precision) before the
//!   next one runs.
//! * [`Instr::ScalarRead`] is `eval_index` with every subscript a run-time
//!   scalar: a causal self-read (`RecurScope::read`, fail-closed), or
//!   `index_into` on a state, observed or const array.
//! * [`Instr::Fault`] latches one fail-closed evaluation fault
//!   (`E_TREEWALK_CONSTARRAY_OOB`, `E_TREEWALK_INDEX_ON_SCALAR`) exactly as
//!   the per-cell oracle's `latch_gather_fault` does at the same point: the
//!   FIRST fault latched in an evaluation wins, and the caller drains it.
//! * [`Instr::FaultScan`] is the same latch for faults the oracle meets only
//!   where it evaluates them (an `ifelse` arm, a filtered term): it finds the
//!   first cell, in the oracle's visiting order, at which a candidate faults
//!   AND every condition that leads to it holds, and latches that fault — or
//!   nothing ([`FaultScanSpec::first`]).
//!
//! Array operands within one instruction share one box (shape + 1-based
//! origin), checked at lowering time: a mismatch declines the rule, and with
//! it the whole program (see [`DeclinedTape`]).

// A few descriptor fields are read only by the test-gated reference executor
// and the diagnostics, which the lib-only dead-code pass cannot see.
#![allow(dead_code)]

use super::super::{BinCode, UnCode};
use super::super::{DimI, DimU};
use smallvec::SmallVec;

/// Index of a value slot (SSA-style: each instruction defines a fresh slot;
/// slab coloring maps slots onto shared storage afterwards).
pub(crate) type SlotId = u32;

/// Which section of the program an instruction / slot belongs to. Sections run
/// in order; CONST runs once per solve, SEGMENT once per integration segment,
/// CONTINUOUS on every RHS call. Classification is *structural only* in this
/// step (no epoch/invalidation machinery): an instruction lands in the
/// earliest section its operands allow, mirroring the observed tiers of the
/// driver's `observed_dependencies` (`crate::dependency`)
/// and the CSE overlay's box-pure (ess-lih) hoist.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Cadence {
    Const = 0,
    Segment = 1,
    Continuous = 2,
}

/// A value read by an instruction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Operand {
    /// A slot defined earlier in the program (scalar or array per its desc).
    Slot(SlotId),
    /// An `f64` literal (number/integer leaves, folded scalar constants, bound
    /// contraction-index values).
    Lit(f64),
    /// The scalar parameter at this index of the positional parameter vector.
    Param(u32),
    /// The current solver time `t`.
    Time,
    /// The whole persistent array of state variable `state_vars[i]`, read from
    /// the current state vector (origin all-1s). A 0-d state variable reads as
    /// a scalar, as the oracle's `lookup_variable` reads it.
    State(u32),
    /// The whole immutable payload `tables.const_data[d]`, read in place
    /// where the program holds it (origin all-1s, as a state variable's).
    /// Never stored in a slab: every context reading it shares the one
    /// payload ([`super::shared_consts`]).
    Const(u32),
}

/// An array source for [`Instr::Gather`] / [`Instr::LoadElem`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SrcRef {
    Slot(SlotId),
    State(u32),
    /// As [`Operand::Const`].
    Const(u32),
}

impl From<SrcRef> for Operand {
    /// The operand reading the whole source.
    fn from(src: SrcRef) -> Self {
        match src {
            SrcRef::Slot(s) => Operand::Slot(s),
            SrcRef::State(i) => Operand::State(i),
            SrcRef::Const(d) => Operand::Const(d),
        }
    }
}

/// One read of an instruction, as [`Instr::for_each_read_ref_mut`] visits it.
pub(crate) enum ReadRef<'a> {
    Op(&'a mut Operand),
    Src(&'a mut SrcRef),
    Raw(SlotId),
}

/// An operand by identity, for comparing and hashing values: a literal by its
/// bits, so `-0.0` and `0.0` stay apart and a `NaN` equals itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum OperandKey {
    Slot(SlotId),
    Lit(u64),
    Param(u32),
    Time,
    State(u32),
    Const(u32),
}

impl Operand {
    /// This operand's identity.
    pub(crate) fn key(&self) -> OperandKey {
        match *self {
            Operand::Slot(s) => OperandKey::Slot(s),
            Operand::Lit(v) => OperandKey::Lit(v.to_bits()),
            Operand::Param(p) => OperandKey::Param(p),
            Operand::Time => OperandKey::Time,
            Operand::State(i) => OperandKey::State(i),
            Operand::Const(d) => OperandKey::Const(d),
        }
    }
}

/// The scalar kernel of an elementwise instruction ([`Instr::as_elementwise`])
/// or micro-op, without its operands. `Mov` is a [`Instr::Fill`] or an
/// [`Instr::Copy`]: per element, its operand's value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Kernel {
    Bin(BinCode),
    Un(UnCode),
    Neg,
    Select,
    Mov,
}

/// "This kernel on these operands": the identity of an elementwise value,
/// over whatever names its operands (`R`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ElemKey<R> {
    pub kernel: Kernel,
    pub ops: SmallVec<[R; 3]>,
}

/// An elementwise instruction taken apart: its kernel, its operands in
/// order and the slot it defines.
#[derive(Clone, Debug)]
pub(crate) struct Elementwise {
    pub kernel: Kernel,
    pub ops: SmallVec<[Operand; 3]>,
    pub out: SlotId,
}

impl Elementwise {
    /// Its identity, each operand named by `name`.
    pub(crate) fn key<R>(&self, name: impl FnMut(&Operand) -> R) -> ElemKey<R> {
        ElemKey {
            kernel: self.kernel,
            ops: self.ops.iter().map(name).collect(),
        }
    }
}

impl Kernel {
    /// The micro-op applying this kernel to `refs` (the operands in order)
    /// into register `out`.
    pub(crate) fn to_micro(self, refs: &[MRef], out: GroupIx) -> MicroOp {
        match self {
            Kernel::Bin(op) => MicroOp::Bin {
                op,
                a: refs[0],
                b: refs[1],
                out,
            },
            Kernel::Un(op) => MicroOp::Un {
                op,
                a: refs[0],
                out,
            },
            Kernel::Neg => MicroOp::Neg { a: refs[0], out },
            Kernel::Select => MicroOp::Select {
                cond: refs[0],
                a: refs[1],
                b: refs[2],
                out,
            },
            Kernel::Mov => MicroOp::Mov { a: refs[0], out },
        }
    }
}

/// What running an instruction does besides defining its slots
/// ([`Instr::effect`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    /// A map of its operands into its own slots: it may run wherever its
    /// operands are available, and dropping it when nothing reads its slots
    /// changes nothing.
    Pure,
    /// May latch the evaluation's fail-closed fault.
    Faults,
    /// Chooses which of the instructions after it run ([`Instr::JmpIfZero`]).
    Branch,
    /// Runs the instructions after it once per cell ([`Instr::Sweep`]).
    Recurrence,
    /// Publishes into the runtime observed map ([`Instr::Export`]).
    Publishes,
    /// Writes `dy`.
    WritesDy,
    /// Runs a lane program ([`Instr::Lanes`]), which writes slots, `dy`
    /// positions, or both ([`LaneSpec::writes_dy`]).
    Lanes,
}

/// One tape instruction. See the module docs for the semantics contract.
#[derive(Clone, Debug)]
pub(crate) enum Instr {
    /// `out[k] = kernel(op)(a[k], b[k])` — elementwise, scalar operands
    /// broadcast, array operands share `out`'s box.
    Bin {
        op: BinCode,
        a: Operand,
        b: Operand,
        out: SlotId,
    },
    /// `out[k] = kernel(op)(a[k])`.
    Un { op: UnCode, a: Operand, out: SlotId },
    /// `out[k] = -a[k]` (the oracle's `negate`; distinct from `0 - x` on signed zero).
    Neg { a: Operand, out: SlotId },
    /// `out[k] = cond[k] != 0 ? a[k] : b[k]`; both `a` and `b` are already
    /// evaluated (array-`ifelse` / filter-gate semantics).
    Select {
        cond: Operand,
        a: Operand,
        b: Operand,
        out: SlotId,
    },
    /// Precompiled affine `index`: gather `src` through `plans[plan]` into
    /// `out` (ghost positions stay 0).
    Gather { src: SrcRef, plan: u32, out: SlotId },
    /// Read the single element at (0-based) `idx` of `src` into scalar `out`
    /// (the all-fixed `index(...)` select).
    LoadElem {
        src: SrcRef,
        idx: SmallVec<[usize; 4]>,
        out: SlotId,
    },
    /// Coordinate ramp: element `p` along `axis` of `out`'s box holds
    /// `(lo + p) as f64`; constant along every other axis.
    Ramp { axis: u8, lo: i64, out: SlotId },
    /// Fill `out` with the scalar operand `v` (array `out`: broadcast fill;
    /// scalar `out`: plain copy).
    Fill { v: Operand, out: SlotId },
    /// Copy `a` into `out` (same box, or scalar → scalar). Used to join the
    /// two branches of a [`Instr::JmpIfZero`] into one phi slot and to
    /// re-origin an observed value to the 1-based convention.
    Copy { a: Operand, out: SlotId },
    /// `out = base` with `regions[region]` overwritten by `src` (a scalar fill
    /// or an array spanning the region box). Later regions overwrite.
    Region {
        base: SlotId,
        src: Operand,
        region: u32,
        out: SlotId,
    },
    /// A whole `makearray` in one instruction: `out` zero-filled, then each
    /// part of `assemblies[table]` written over its region IN ORDER (a later
    /// region overwrites an earlier one) — what a chain of [`Instr::Region`]
    /// writes computes, with no per-region copy of the box. `out` never
    /// aliases a part's source.
    Assemble { table: u32, out: SlotId },
    /// `out[k] = #{ j in 0..n : rel(axis[lo + j], x[k]) }`, as an `f64`: how
    /// many entries of the window `lo .. lo + n` of the rank-1 array `axis`
    /// stand in relation `rel` to the query, per element of `out`'s box (a
    /// scalar `x` broadcasts as [`Instr::Bin`]'s operands do).
    ///
    /// This is the rank-0 `faq` `sum_j ifelse(axis[j] REL x, 1, 0)`, the
    /// bracket of an interpolation, which the per-cell oracle folds term by
    /// term: every term is exactly `0.0` or `1.0`, so its fold from `+0.0`
    /// is the count, exact in binary64 (and binary32) far beyond any axis
    /// length. ANY way of computing the count is therefore bit-identical to
    /// the fold, for any axis content, which is what lets [`count_rel`] use a
    /// binary search on a window it finds non-decreasing and a plain linear
    /// count otherwise.
    ///
    /// `axis` is an array operand, not a const-pool index: the window is read
    /// at run time, so a computed or state-dependent axis is counted as
    /// readily as a literal one. `sorted` says the lowering found the window
    /// non-decreasing in a build-time literal, so the per-execution check is
    /// skipped.
    Count {
        rel: CountRel,
        axis: SrcRef,
        lo: u32,
        n: u32,
        sorted: bool,
        x: Operand,
        out: SlotId,
    },
    /// Materialize the inline array literal `const_data[data]` into `out`:
    /// a straight row-major store of the literal's elements, origin all-1s.
    ///
    /// One instruction regardless of the literal's size — the payload lives in
    /// [`ProgramTables::const_data`], not in the instruction stream — and it is
    /// classified CONST, so a solve stores each literal exactly once. (An
    /// XlaBuilder emitter lowers this to a `ConstantLiteral` of the same
    /// row-major buffer.)
    ConstArray { data: u32, out: SlotId },
    /// Copy the forcing-buffer entry `forcings[forcing]` names into `out`
    /// (row-major, origin all-1s; a scalar slot for a 0-d entry).
    ///
    /// The forcing buffer only changes between integration segments, so this
    /// runs in the CONST section for a forcing nothing refreshes and in the
    /// SEGMENT section for a DISCRETE one, and every reader takes the slot:
    /// no instruction ever reads the buffer itself. A missing entry latches
    /// the fault the interpreter's lookup raises and fills `out` with `NaN`;
    /// an entry whose shape is not the one the program was built against
    /// latches a fault naming both.
    ///
    /// A `quiet` load latches neither: it is made ahead of a conditional read,
    /// which holds an [`Instr::CheckForcing`] of its own.
    LoadForcing {
        forcing: u32,
        quiet: bool,
        out: SlotId,
    },
    /// Latch the fault a [`Instr::LoadForcing`] of `forcings[forcing]` would
    /// latch now, if any: what a read inside a conditional branch keeps in the
    /// branch, where it runs only when the read does. The values come from a
    /// `quiet` load ahead of it.
    CheckForcing { forcing: u32 },
    /// Reduce `src` over `axes` with `op`'s kernel, from `init`:
    ///
    /// ```text
    /// out[*] = init
    /// for k in ROW-MAJOR order of src_shape:
    ///     out[drop(k, axes)] = kernel(op)(out[drop(k, axes)], src[k])
    /// ```
    ///
    /// `axes` is duplicate-free and lists the folded axes in visiting order,
    /// the outermost first: ascending, except in a program stored
    /// axis-reversed ([`super::layout`]), which lists them descending so that
    /// the terms keep their logical order. `out`'s box is `src_shape` with
    /// those axes dropped (a scalar slot when every axis is reduced, which is
    /// the rank-0 `faq` case). `init` is always the reduction's identity.
    ///
    /// **The visiting order is load-bearing.** Floating-point `+` is not
    /// associative, so a reduction is only bit-identical to the interpreter if
    /// it folds the same terms in the same order. Row-major (last axis
    /// fastest) over the contraction box IS the per-cell oracle's
    /// `CartesianTuples` odometer over the contracted names, and the tape
    /// lowers the contraction box with its axes in that same name order. An
    /// emitter that cannot promise this order (XLA's `reduce` leaves the
    /// association to the backend) is free to emit it anyway — but then it is
    /// no longer bitwise-pinned to the interpreter, only numerically equal.
    Reduce {
        op: BinCode,
        init: f64,
        src: SrcRef,
        /// Source axes folded away, in visiting order and duplicate-free.
        axes: SmallVec<[u8; 4]>,
        /// The one folded axis is walked from its high end: a reverse
        /// window (esm-spec §4.3.1). Only with a single folded axis.
        reverse: bool,
        /// The expected source box (validation).
        src_shape: DimU,
        out: SlotId,
    },
    /// Forward prefix scan (esm-spec §4.3.1) of `src` along `axis`, with
    /// `op`'s kernel from `init`, independently for every position of the
    /// other axes:
    ///
    /// ```text
    /// acc = init
    /// for k in 0..len(axis), ascending (descending when `reverse`):
    ///     inclusive:  acc = kernel(op)(acc, src[k]);  out[k] = acc
    ///     exclusive:  out[k] = acc;  acc = kernel(op)(acc, src[k])
    /// ```
    ///
    /// `out`'s box is `src_shape`. This is `run_prefix_scan`'s sweep, folding
    /// each window in the same association (`init` is the reduction identity
    /// and the first combine is NOT elided: `0.0 + (-0.0)` is `0.0`), so a
    /// scan is bit-identical to the per-cell oracle. One instruction, whatever
    /// the scanned length.
    Scan {
        op: BinCode,
        init: f64,
        src: SrcRef,
        axis: u8,
        inclusive: bool,
        /// A reverse (`j >= i`) scan: the sweep runs from the high end down.
        reverse: bool,
        /// The expected source (and output) box (validation).
        src_shape: DimU,
        out: SlotId,
    },
    /// `out[k] = src[pos(k)]`, where source axis `index_gathers[spec].data_axis`
    /// is addressed by the 1-based subscript `idx[k]` (a data value, rounded
    /// as the interpreter rounds it) and every other source axis by an affine
    /// map of an output axis or a fixed position. A subscript outside the
    /// source extent reads the zero ghost, `eval_index`'s state and observed
    /// rule; a const-array base is never lowered here.
    IndexGather {
        src: SrcRef,
        idx: Operand,
        spec: u32,
        out: SlotId,
    },
    /// `out[e, lane] = init + Σ_f x[..] * src[.., pos[lane], ..]`, the terms
    /// added in the order of the axes `table_sums[spec]` folds: the sum of a
    /// broadcast of `x` times an [`Instr::IndexGather`] of `src` whose
    /// subscript `idx` has one value per position of the innermost axis
    /// ([`super::table_sum`]).
    TableSum {
        x: SrcRef,
        src: SrcRef,
        idx: Operand,
        spec: u32,
        out: SlotId,
    },
    /// `out[k] = src[pos[k]]`, with `pos = gather_tables[table].pos` the
    /// ROW-MAJOR flat position of each element's source cell, resolved at
    /// build time; a [`GATHER_GHOST`] position reads `+0.0` (the zero ghost of
    /// an out-of-range read). `out` is a 1-D box of `pos.len()` elements.
    ///
    /// This is `eval_index` with every subscript already evaluated: the
    /// lowering computes each position exactly as `index_into` does (the
    /// subscript rounded, then the zero ghost or the const-array boundary
    /// policy), so the element read is the one the interpreter reads.
    TableGather {
        src: SrcRef,
        table: u32,
        out: SlotId,
    },
    /// `out[k] = src[s_0[k], …, s_{n-1}[k]]` with `s_d =
    /// data_gathers[spec].subs[d]` (a scalar operand, or an array over
    /// `out`'s box): each subscript rounded ([`subscript_of`]) and resolved
    /// by the spec's kind exactly as `index_into` resolves it — the zero ghost
    /// for a state or observed source, the declared boundary policy for a
    /// const array, and where that is `error`, `NaN` and the
    /// `E_TREEWALK_CONSTARRAY_OOB` of the first such element in the oracle's
    /// visiting order ([`FaultOrder`]). `faults` says the spec can fault: the
    /// instruction then latches, so it runs on the calling thread.
    DataGather {
        src: SrcRef,
        spec: u32,
        out: SlotId,
        faults: bool,
    },
    /// A compressed-row reduction over the 1-D term list `src`:
    ///
    /// ```text
    /// for c in 0..n_out:
    ///     acc = init
    ///     for k in rows[c] .. rows[c + 1]:
    ///         if mask is None or mask[k] != 0:  acc = kernel(op)(acc, src[k])
    ///     out[c] = acc
    /// ```
    ///
    /// with `rows = seg_tables[table].rows` (`n_out + 1` ascending offsets,
    /// the last equal to `src`'s length) and `c` the ROW-MAJOR cell of
    /// `out`'s box (a scalar `out` has one cell). Each cell's run lists its
    /// admitted contraction tuples in the interpreter's odometer order (the
    /// last contracted name fastest), and an excluded term is SKIPPED, not
    /// combined as the identity, exactly as `reduce_contraction`'s `continue`
    /// does — so the fold is bit-identical, signed zeros and NaNs included.
    SegReduce {
        op: BinCode,
        init: f64,
        src: SlotId,
        mask: Option<SlotId>,
        table: u32,
        out: SlotId,
    },
    /// `out`'s elements, in ROW-MAJOR order, are `src`'s elements in
    /// row-major order: the same element count under a different box. A
    /// column-major reshape (`eval_reshape`) is this between two axis
    /// reversals, which are plain [`Instr::Gather`] permutations.
    Reshape { src: SrcRef, out: SlotId },
    /// Latch `faults[fault]` as the evaluation's fail-closed fault, unless an
    /// earlier one is already latched (the oracle's `latch_gather_fault`,
    /// which keeps the FIRST). The lowering emits one where the per-cell
    /// oracle latches for certain whenever this point executes — an
    /// out-of-range read of a const array with no boundary policy, a
    /// subscript on a 0-D parameter — and it defines no slot: the value the
    /// oracle substitutes there (`NaN`) is carried by the ordinary
    /// instructions around it.
    Fault { fault: u32 },
    /// Latch the first fault of `fault_scans[spec]` the per-cell oracle would
    /// have met, if any ([`FaultScanSpec::first`]). Defines no slot; reads the
    /// candidates' conditions.
    FaultScan { spec: u32 },
    /// A causal self-reference sweep (esm-spec §4.3.1.1) over
    /// `sweeps[spec]`: the next `body_len` instructions are the recurrence's
    /// cell body, lowered once over the sweep position, and they run once per
    /// cell of the frame, in the order the spec fixes:
    ///
    /// ```text
    /// for cell in frame, recurrence axis outermost ascending,
    ///                    the other axes inside it in output_idx order:
    ///     coords[d] = cell[d] (1-based)
    ///     run the body
    ///     out[cell] = round(result)      // published before the next cell
    /// ```
    ///
    /// `round` is this instruction's own working precision, the rule's
    /// (`RecurScope::publish`). This is the interpreter's `sweep_recurrence`
    /// loop: every cell is evaluated by itself, in the normative order, and
    /// nothing is batched or reordered (CONFORMANCE_SPEC §5.19.2). Fusion
    /// copies it and its body verbatim.
    Sweep { spec: u32 },
    /// `out = src[subs]`, every subscript a scalar known only at run time
    /// (`scalar_reads[spec]`): each one rounded as `eval_index_args` rounds
    /// it, then resolved by the spec's kind — a causal self-read of the array
    /// an [`Instr::Sweep`] is building (the fail-closed
    /// `E_TREEWALK_RECUR_UNAVAILABLE` for a cell the sweep has not published),
    /// a state or observed read (the zero ghost out of range), or a
    /// const-array read (its boundary policy, else
    /// `E_TREEWALK_CONSTARRAY_OOB`). This is `index_into` with one full
    /// subscript tuple, and the recurrence scope's `read`.
    ScalarRead { src: SrcRef, spec: u32, out: SlotId },
    /// Scalar-`ifelse` short circuit: if `cond != 0`, execute the next
    /// `n_true` instructions then skip the following `n_false`; else skip
    /// `n_true` and execute the following `n_false`. The untaken branch is
    /// NEVER executed. Both branches end by defining the same phi slot.
    JmpIfZero {
        cond: Operand,
        n_true: u32,
        n_false: u32,
    },
    /// Publish `slot` into the runtime observed map as `exports[export].0`
    /// (a scalar slot publishes a 0-d array).
    Export { slot: SlotId, export: u32 },
    /// Scatter `dy_writes[write]` into the flat `dy` vector (column-major
    /// sub-block placement), at exactly this point in the program order.
    DyWrite { write: u32 },
    /// Step 4: execute the fused elementwise group `fused[spec]` — a
    /// straight-line micro-program applied once per element of the group box,
    /// replacing a DAG segment of same-box elementwise instructions (and any
    /// folded shifted-read gathers). Per element it applies EXACTLY the same
    /// scalar kernels in the same order as the unfused instructions, so bit
    /// identity is by construction (elementwise maps are independent across
    /// elements; no reductions are ever fused).
    Fused { spec: u32 },
    /// Execute the lane program `lanes[spec]`: one scalar micro-program run
    /// once per lane, each lane reading its own scalar sources and writing
    /// its own `dy` positions (see [`LaneSpec`]). Defines no slot.
    ///
    /// The rerolling pass ([`super::reroll`]) emits it: scalar instructions
    /// repeated with one structure over different scalars (one box of a
    /// many-box chemistry document per repetition) become one lane each.
    /// Per lane it applies exactly the kernels the scalar instructions
    /// applied, in their order, to the same operand values, so every value
    /// is the one the scalar program computed.
    Lanes { spec: u32 },
    /// Call a compiled operator definition (esm-spec §9.6.4 rule 2): run the
    /// function program `TapeProgram::funcs[calls[call].func]` with the
    /// call's arguments and write its result into `out`. The arguments are
    /// passed BY REFERENCE: each array argument is the source the caller
    /// would read (a slot of the caller's slab, or a state block), which the
    /// function reads in place as its state variable of the same position;
    /// each scalar argument is the value of a caller operand, which the
    /// function reads as its parameter of the same position. A definition
    /// instance is compiled once and every reference to it calls it.
    Call { call: u32, out: SlotId },
}

impl Instr {
    /// Slot this instruction defines, if any.
    pub(crate) fn out(&self) -> Option<SlotId> {
        match self {
            Instr::Bin { out, .. }
            | Instr::Un { out, .. }
            | Instr::Neg { out, .. }
            | Instr::Select { out, .. }
            | Instr::Gather { out, .. }
            | Instr::LoadElem { out, .. }
            | Instr::Ramp { out, .. }
            | Instr::Fill { out, .. }
            | Instr::Copy { out, .. }
            | Instr::Region { out, .. }
            | Instr::Assemble { out, .. }
            | Instr::ConstArray { out, .. }
            | Instr::LoadForcing { out, .. }
            | Instr::Count { out, .. }
            | Instr::Reduce { out, .. }
            | Instr::Scan { out, .. }
            | Instr::IndexGather { out, .. }
            | Instr::TableSum { out, .. }
            | Instr::TableGather { out, .. }
            | Instr::DataGather { out, .. }
            | Instr::SegReduce { out, .. }
            | Instr::Reshape { out, .. }
            | Instr::ScalarRead { out, .. }
            | Instr::Call { out, .. } => Some(*out),
            Instr::JmpIfZero { .. }
            | Instr::Sweep { .. }
            | Instr::Fault { .. }
            | Instr::FaultScan { .. }
            | Instr::CheckForcing { .. }
            | Instr::Export { .. }
            | Instr::DyWrite { .. }
            | Instr::Fused { .. }
            | Instr::Lanes { .. } => None,
        }
    }

    /// Visit every slot this instruction DEFINES ([`Instr::out`] plus the
    /// multi-output [`Instr::Fused`] and [`Instr::Sweep`] cases: a sweep
    /// defines the array it builds and its coordinate slots).
    pub(crate) fn for_each_def(&self, t: &SlotTables, mut f: impl FnMut(SlotId)) {
        match self {
            Instr::Sweep { spec } => {
                let sw = &t.sweeps[*spec as usize];
                f(sw.out);
                for &c in &sw.coords {
                    f(c);
                }
            }
            Instr::Lanes { spec } => {
                for w in &t.lanes[*spec as usize].writes {
                    if let LaneDst::Slot(s) = w.dst {
                        f(s);
                    }
                }
            }
            Instr::Fused { spec } => {
                let fs = &t.fused[*spec as usize];
                for &(_, slot) in &fs.outputs {
                    f(slot);
                }
                if let Some(r) = &fs.reduce {
                    f(r.out);
                }
                if let Some(p) = &fs.pre {
                    f(p.out);
                }
            }
            other => {
                if let Some(o) = other.out() {
                    f(o);
                }
            }
        }
    }

    /// Visit every slot this instruction READS.
    ///
    /// An [`Instr::Sweep`] reports the result it stores after each pass
    /// through its body; that read happens at the END of the body, which is
    /// where the slab coloring keeps it live to (`color_slab`). The body's
    /// instructions report their own reads.
    pub(crate) fn for_each_read(&self, t: &SlotTables, mut f: impl FnMut(SlotId)) {
        let mut op = |o: &Operand| {
            if let Operand::Slot(s) = o {
                f(*s);
            }
        };
        match self {
            Instr::Bin { a, b, .. } => {
                op(a);
                op(b);
            }
            Instr::Un { a, .. } | Instr::Neg { a, .. } => op(a),
            Instr::Select { cond, a, b, .. } => {
                op(cond);
                op(a);
                op(b);
            }
            Instr::Gather { src, .. }
            | Instr::LoadElem { src, .. }
            | Instr::Reduce { src, .. }
            | Instr::Scan { src, .. }
            | Instr::TableGather { src, .. }
            | Instr::Reshape { src, .. } => {
                if let SrcRef::Slot(s) = src {
                    f(*s);
                }
            }
            Instr::IndexGather { src, idx, .. } => {
                if let SrcRef::Slot(s) = src {
                    op(&Operand::Slot(*s));
                }
                op(idx);
            }
            Instr::TableSum { x, src, idx, .. } => {
                for r in [x, src] {
                    if let SrcRef::Slot(s) = r {
                        op(&Operand::Slot(*s));
                    }
                }
                op(idx);
            }
            Instr::SegReduce { src, mask, .. } => {
                f(*src);
                if let Some(m) = mask {
                    f(*m);
                }
            }
            Instr::Ramp { .. } | Instr::ConstArray { .. } | Instr::LoadForcing { .. } => {}
            Instr::Call { call, .. } => {
                let c = &t.calls[*call as usize];
                for src in &c.arrays {
                    if let SrcRef::Slot(s) = src {
                        op(&Operand::Slot(*s));
                    }
                }
                for sc in &c.scalars {
                    op(sc);
                }
            }
            Instr::Lanes { spec } => {
                let ls = &t.lanes[*spec as usize];
                for inp in &ls.inputs {
                    if inp.kind == LaneKind::Slot {
                        for l in 0..ls.lanes as usize {
                            op(&Operand::Slot(inp.ix.at(l)));
                        }
                    }
                }
                for sc in &ls.scalars {
                    op(sc);
                }
            }
            Instr::Count { axis, x, .. } => {
                if let SrcRef::Slot(s) = axis {
                    op(&Operand::Slot(*s));
                }
                op(x);
            }
            Instr::Fill { v, .. } => op(v),
            Instr::Copy { a, .. } => op(a),
            Instr::Region { base, src, .. } => {
                op(src);
                op(&Operand::Slot(*base));
            }
            Instr::Assemble { table, .. } => {
                for (src, _) in &t.assemblies[*table as usize].parts {
                    op(src);
                }
            }
            Instr::DataGather { src, spec, .. } => {
                if let SrcRef::Slot(s) = src {
                    op(&Operand::Slot(*s));
                }
                for s in &t.data_gathers[*spec as usize].subs {
                    op(s);
                }
            }
            Instr::ScalarRead { src, spec, .. } => {
                if let SrcRef::Slot(s) = src {
                    op(&Operand::Slot(*s));
                }
                let sp = &t.scalar_reads[*spec as usize];
                for s in &sp.subs {
                    op(s);
                }
                if let ScalarReadKind::SelfRead { sweep } = sp.kind {
                    for &c in &t.sweeps[sweep as usize].coords {
                        op(&Operand::Slot(c));
                    }
                }
            }
            Instr::JmpIfZero { cond, .. } => op(cond),
            Instr::Sweep { spec } => {
                for b in &t.sweeps[*spec as usize].bodies {
                    op(&b.result);
                }
            }
            Instr::Fault { .. } | Instr::CheckForcing { .. } => {}
            Instr::FaultScan { spec } => {
                for c in &t.fault_scans[*spec as usize].cands {
                    c.operands().for_each(&mut op);
                    if let Some(s) = c.read {
                        op(&Operand::Slot(s));
                    }
                }
            }
            Instr::Export { slot, .. } => f(*slot),
            Instr::DyWrite { write } => f(t.dy_writes[*write as usize].slot),
            Instr::Fused { spec } => {
                let fs = &t.fused[*spec as usize];
                for inp in &fs.inputs {
                    if let SrcRef::Slot(s) = inp.src {
                        op(&Operand::Slot(s));
                    }
                }
                for sc in &fs.scalars {
                    op(sc);
                }
                if let Some(PreReduce {
                    src: SrcRef::Slot(s),
                    ..
                }) = &fs.pre
                {
                    op(&Operand::Slot(*s));
                }
            }
        }
    }

    /// Visit the position in the parameter vector of every parameter this
    /// instruction reads: its [`Operand::Param`] operands, wherever
    /// [`Instr::for_each_read`] finds operands, and a lane program's
    /// per-lane parameter inputs. A parameter is visited once per read.
    pub(crate) fn for_each_param(&self, t: &SlotTables, mut f: impl FnMut(u32)) {
        let mut op = |o: &Operand| {
            if let Operand::Param(p) = o {
                f(*p);
            }
        };
        match self {
            Instr::Bin { a, b, .. } => {
                op(a);
                op(b);
            }
            Instr::Un { a, .. } | Instr::Neg { a, .. } => op(a),
            Instr::Select { cond, a, b, .. } => {
                op(cond);
                op(a);
                op(b);
            }
            Instr::IndexGather { idx, .. } | Instr::TableSum { idx, .. } => op(idx),
            Instr::Call { call, .. } => {
                for sc in &t.calls[*call as usize].scalars {
                    op(sc);
                }
            }
            Instr::Lanes { spec } => {
                let ls = &t.lanes[*spec as usize];
                for inp in &ls.inputs {
                    if inp.kind == LaneKind::Param {
                        for l in 0..ls.lanes as usize {
                            op(&Operand::Param(inp.ix.at(l)));
                        }
                    }
                }
                for sc in &ls.scalars {
                    op(sc);
                }
            }
            Instr::Count { x, .. } => op(x),
            Instr::Fill { v, .. } => op(v),
            Instr::Copy { a, .. } => op(a),
            Instr::Region { src, .. } => op(src),
            Instr::Assemble { table, .. } => {
                for (src, _) in &t.assemblies[*table as usize].parts {
                    op(src);
                }
            }
            Instr::DataGather { spec, .. } => {
                for s in &t.data_gathers[*spec as usize].subs {
                    op(s);
                }
            }
            Instr::ScalarRead { spec, .. } => {
                for s in &t.scalar_reads[*spec as usize].subs {
                    op(s);
                }
            }
            Instr::JmpIfZero { cond, .. } => op(cond),
            Instr::Sweep { spec } => {
                for b in &t.sweeps[*spec as usize].bodies {
                    op(&b.result);
                }
            }
            Instr::FaultScan { spec } => {
                for c in &t.fault_scans[*spec as usize].cands {
                    c.operands().for_each(&mut op);
                    if let Some(s) = c.read {
                        op(&Operand::Slot(s));
                    }
                }
            }
            Instr::Fused { spec } => {
                for sc in &t.fused[*spec as usize].scalars {
                    op(sc);
                }
            }
            Instr::Gather { .. }
            | Instr::LoadElem { .. }
            | Instr::Reduce { .. }
            | Instr::Scan { .. }
            | Instr::TableGather { .. }
            | Instr::Reshape { .. }
            | Instr::SegReduce { .. }
            | Instr::Ramp { .. }
            | Instr::ConstArray { .. }
            | Instr::LoadForcing { .. }
            | Instr::Fault { .. }
            | Instr::CheckForcing { .. }
            | Instr::Export { .. }
            | Instr::DyWrite { .. } => {}
        }
    }

    /// Visit every slot this instruction READS, mutably and in
    /// [`Instr::for_each_read`]'s order, so a pass can rename what it reads.
    /// A read held in a program table (a `dy` write's slot, a fused group's
    /// inputs, a lane program's per-lane slots, …) is renamed in that table,
    /// which belongs to this one instruction.
    ///
    /// The one exception is a causal self-read's coordinates: they are the
    /// enclosing [`Instr::Sweep`]'s definitions, shared with it, so they are
    /// visited as copies and must come back unchanged.
    pub(crate) fn for_each_read_mut(
        &mut self,
        t: &mut SlotTablesMut,
        mut f: impl FnMut(&mut SlotId),
    ) {
        fn op(o: &mut Operand, f: &mut impl FnMut(&mut SlotId)) {
            if let Operand::Slot(s) = o {
                f(s);
            }
        }
        fn src(s: &mut SrcRef, f: &mut impl FnMut(&mut SlotId)) {
            if let SrcRef::Slot(s) = s {
                f(s);
            }
        }
        let f = &mut f;
        match self {
            Instr::Bin { a, b, .. } => {
                op(a, f);
                op(b, f);
            }
            Instr::Un { a, .. } | Instr::Neg { a, .. } => op(a, f),
            Instr::Select { cond, a, b, .. } => {
                op(cond, f);
                op(a, f);
                op(b, f);
            }
            Instr::Gather { src: s, .. }
            | Instr::LoadElem { src: s, .. }
            | Instr::Reduce { src: s, .. }
            | Instr::Scan { src: s, .. }
            | Instr::TableGather { src: s, .. }
            | Instr::Reshape { src: s, .. } => src(s, f),
            Instr::IndexGather { src: s, idx, .. } => {
                src(s, f);
                op(idx, f);
            }
            Instr::TableSum { x, src: s, idx, .. } => {
                src(x, f);
                src(s, f);
                op(idx, f);
            }
            Instr::SegReduce { src: s, mask, .. } => {
                f(s);
                if let Some(m) = mask {
                    f(m);
                }
            }
            Instr::Ramp { .. } | Instr::ConstArray { .. } | Instr::LoadForcing { .. } => {}
            Instr::Call { call, .. } => {
                let c = &mut t.calls[*call as usize];
                for a in &mut c.arrays {
                    src(a, f);
                }
                for sc in &mut c.scalars {
                    op(sc, f);
                }
            }
            Instr::Lanes { spec } => {
                let ls = &mut t.lanes[*spec as usize];
                let lanes = ls.lanes as usize;
                for inp in ls.inputs.iter_mut().filter(|i| i.kind == LaneKind::Slot) {
                    let mut ix: Vec<u32> = (0..lanes).map(|l| inp.ix.at(l)).collect();
                    let before = ix.clone();
                    for s in &mut ix {
                        f(s);
                    }
                    if ix != before {
                        inp.ix = LaneIx::of(ix);
                    }
                }
                for sc in &mut ls.scalars {
                    op(sc, f);
                }
            }
            Instr::Count { axis, x, .. } => {
                src(axis, f);
                op(x, f);
            }
            Instr::Fill { v, .. } => op(v, f),
            Instr::Copy { a, .. } => op(a, f),
            Instr::Region { base, src: s, .. } => {
                op(s, f);
                f(base);
            }
            Instr::Assemble { table, .. } => {
                for (s, _) in &mut t.assemblies[*table as usize].parts {
                    op(s, f);
                }
            }
            Instr::DataGather { src: s, spec, .. } => {
                src(s, f);
                for o in &mut t.data_gathers[*spec as usize].subs {
                    op(o, f);
                }
            }
            Instr::ScalarRead { src: s, spec, .. } => {
                src(s, f);
                let sp = &mut t.scalar_reads[*spec as usize];
                for o in &mut sp.subs {
                    op(o, f);
                }
                if let ScalarReadKind::SelfRead { sweep } = sp.kind {
                    for &c in &t.sweeps[sweep as usize].coords {
                        let mut copy = c;
                        f(&mut copy);
                        debug_assert_eq!(copy, c, "a sweep's coordinates are its definitions");
                    }
                }
            }
            Instr::JmpIfZero { cond, .. } => op(cond, f),
            Instr::Sweep { spec } => {
                for b in &mut t.sweeps[*spec as usize].bodies {
                    op(&mut b.result, f);
                }
            }
            Instr::Fault { .. } | Instr::CheckForcing { .. } => {}
            Instr::FaultScan { spec } => {
                for c in &mut t.fault_scans[*spec as usize].cands {
                    let outer = c.parents.iter_mut().flat_map(|p| &mut p.path);
                    for pc in outer.chain(&mut c.path) {
                        op(&mut pc.op, f);
                    }
                    if let FaultWhat::ConstOob { dims, .. } = &mut c.what {
                        for od in dims {
                            if let OobSub::Data { op: o, .. } = &mut od.sub {
                                op(o, f);
                            }
                        }
                    }
                    if let Some(s) = &mut c.read {
                        f(s);
                    }
                }
            }
            Instr::Export { slot, .. } => f(slot),
            Instr::DyWrite { write } => f(&mut t.dy_writes[*write as usize].slot),
            Instr::Fused { spec } => {
                let fs = &mut t.fused[*spec as usize];
                for inp in &mut fs.inputs {
                    src(&mut inp.src, f);
                }
                for sc in &mut fs.scalars {
                    op(sc, f);
                }
                if let Some(PreReduce { src: s, .. }) = &mut fs.pre {
                    src(s, f);
                }
            }
        }
    }

    /// Visit every read of this instruction as it is held, in
    /// [`Instr::for_each_read`]'s order: an [`Operand`] or a [`SrcRef`]
    /// mutably, so a pass can change what kind of value it reads, and a read
    /// held only as a slot id ([`ReadRef::Raw`]: a segmented reduction's
    /// source, a region's base, a lane's slot, an export, a `dy` write, a
    /// self-read's coordinates) as that id. Unlike
    /// [`Instr::for_each_read`], it visits every operand, slot or not.
    pub(crate) fn for_each_read_ref_mut(
        &mut self,
        t: &mut SlotTablesMut,
        mut f: impl FnMut(ReadRef<'_>),
    ) {
        fn op(o: &mut Operand, f: &mut impl FnMut(ReadRef<'_>)) {
            f(ReadRef::Op(o));
        }
        fn src(s: &mut SrcRef, f: &mut impl FnMut(ReadRef<'_>)) {
            f(ReadRef::Src(s));
        }
        let f = &mut f;
        match self {
            Instr::Bin { a, b, .. } => {
                op(a, f);
                op(b, f);
            }
            Instr::Un { a, .. } | Instr::Neg { a, .. } => op(a, f),
            Instr::Select { cond, a, b, .. } => {
                op(cond, f);
                op(a, f);
                op(b, f);
            }
            Instr::Gather { src: s, .. }
            | Instr::LoadElem { src: s, .. }
            | Instr::Reduce { src: s, .. }
            | Instr::Scan { src: s, .. }
            | Instr::TableGather { src: s, .. }
            | Instr::Reshape { src: s, .. } => src(s, f),
            Instr::IndexGather { src: s, idx, .. } => {
                src(s, f);
                op(idx, f);
            }
            Instr::TableSum { x, src: s, idx, .. } => {
                src(x, f);
                src(s, f);
                op(idx, f);
            }
            Instr::SegReduce { src: s, mask, .. } => {
                f(ReadRef::Raw(*s));
                if let Some(m) = mask {
                    f(ReadRef::Raw(*m));
                }
            }
            Instr::Ramp { .. } | Instr::ConstArray { .. } | Instr::LoadForcing { .. } => {}
            Instr::Call { call, .. } => {
                let c = &mut t.calls[*call as usize];
                for a in &mut c.arrays {
                    src(a, f);
                }
                for sc in &mut c.scalars {
                    op(sc, f);
                }
            }
            Instr::Lanes { spec } => {
                let ls = &mut t.lanes[*spec as usize];
                let lanes = ls.lanes as usize;
                for inp in ls.inputs.iter().filter(|i| i.kind == LaneKind::Slot) {
                    for l in 0..lanes {
                        f(ReadRef::Raw(inp.ix.at(l)));
                    }
                }
                for sc in &mut ls.scalars {
                    op(sc, f);
                }
            }
            Instr::Count { axis, x, .. } => {
                src(axis, f);
                op(x, f);
            }
            Instr::Fill { v, .. } => op(v, f),
            Instr::Copy { a, .. } => op(a, f),
            Instr::Region { base, src: s, .. } => {
                op(s, f);
                f(ReadRef::Raw(*base));
            }
            Instr::Assemble { table, .. } => {
                for (s, _) in &mut t.assemblies[*table as usize].parts {
                    op(s, f);
                }
            }
            Instr::DataGather { src: s, spec, .. } => {
                src(s, f);
                for o in &mut t.data_gathers[*spec as usize].subs {
                    op(o, f);
                }
            }
            Instr::ScalarRead { src: s, spec, .. } => {
                src(s, f);
                let sp = &mut t.scalar_reads[*spec as usize];
                for o in &mut sp.subs {
                    op(o, f);
                }
                if let ScalarReadKind::SelfRead { sweep } = sp.kind {
                    for &c in &t.sweeps[sweep as usize].coords {
                        f(ReadRef::Raw(c));
                    }
                }
            }
            Instr::JmpIfZero { cond, .. } => op(cond, f),
            Instr::Sweep { spec } => {
                for b in &mut t.sweeps[*spec as usize].bodies {
                    op(&mut b.result, f);
                }
            }
            Instr::Fault { .. } | Instr::CheckForcing { .. } => {}
            Instr::FaultScan { spec } => {
                for c in &mut t.fault_scans[*spec as usize].cands {
                    let outer = c.parents.iter_mut().flat_map(|p| &mut p.path);
                    for pc in outer.chain(&mut c.path) {
                        op(&mut pc.op, f);
                    }
                    if let FaultWhat::ConstOob { dims, .. } = &mut c.what {
                        for od in dims {
                            if let OobSub::Data { op: o, .. } = &mut od.sub {
                                op(o, f);
                            }
                        }
                    }
                    if let Some(s) = &mut c.read {
                        f(ReadRef::Raw(*s));
                    }
                }
            }
            Instr::Export { slot, .. } => f(ReadRef::Raw(*slot)),
            Instr::DyWrite { write } => f(ReadRef::Raw(t.dy_writes[*write as usize].slot)),
            Instr::Fused { spec } => {
                let fs = &mut t.fused[*spec as usize];
                for inp in &mut fs.inputs {
                    src(&mut inp.src, f);
                }
                for sc in &mut fs.scalars {
                    op(sc, f);
                }
                if let Some(PreReduce { src: s, .. }) = &mut fs.pre {
                    src(s, f);
                }
            }
        }
    }

    /// The elementwise family taken apart: `Bin`, `Un`, `Neg`, `Select`,
    /// `Fill` and `Copy`, each a per-element map of its operands; `None` for
    /// every other instruction.
    pub(crate) fn as_elementwise(&self) -> Option<Elementwise> {
        let (kernel, ops, out) = match *self {
            Instr::Bin { op, a, b, out } => (Kernel::Bin(op), smallvec::smallvec![a, b], out),
            Instr::Un { op, a, out } => (Kernel::Un(op), smallvec::smallvec![a], out),
            Instr::Neg { a, out } => (Kernel::Neg, smallvec::smallvec![a], out),
            Instr::Select { cond, a, b, out } => {
                (Kernel::Select, smallvec::smallvec![cond, a, b], out)
            }
            Instr::Fill { v, out } => (Kernel::Mov, smallvec::smallvec![v], out),
            Instr::Copy { a, out } => (Kernel::Mov, smallvec::smallvec![a], out),
            _ => return None,
        };
        Some(Elementwise { kernel, ops, out })
    }

    /// A short opcode name for diagnostics.
    pub(crate) fn opcode(&self) -> &'static str {
        match self {
            Instr::Bin { .. } => "Bin",
            Instr::Un { .. } => "Un",
            Instr::Neg { .. } => "Neg",
            Instr::Select { .. } => "Select",
            Instr::Gather { .. } => "Gather",
            Instr::LoadElem { .. } => "LoadElem",
            Instr::Ramp { .. } => "Ramp",
            Instr::Fill { .. } => "Fill",
            Instr::Copy { .. } => "Copy",
            Instr::Region { .. } => "Region",
            Instr::Assemble { .. } => "Assemble",
            Instr::ConstArray { .. } => "ConstArray",
            Instr::LoadForcing { .. } => "LoadForcing",
            Instr::CheckForcing { .. } => "CheckForcing",
            Instr::Count { .. } => "Count",
            Instr::Reduce { .. } => "Reduce",
            Instr::Scan { .. } => "Scan",
            Instr::IndexGather { .. } => "IndexGather",
            Instr::TableSum { .. } => "TableSum",
            Instr::TableGather { .. } => "TableGather",
            Instr::DataGather { .. } => "DataGather",
            Instr::SegReduce { .. } => "SegReduce",
            Instr::Reshape { .. } => "Reshape",
            Instr::Fault { .. } => "Fault",
            Instr::FaultScan { .. } => "FaultScan",
            Instr::Sweep { .. } => "Sweep",
            Instr::ScalarRead { .. } => "ScalarRead",
            Instr::JmpIfZero { .. } => "JmpIfZero",
            Instr::Export { .. } => "Export",
            Instr::DyWrite { .. } => "DyWrite",
            Instr::Fused { .. } => "Fused",
            Instr::Lanes { .. } => "Lanes",
            Instr::Call { .. } => "Call",
        }
    }

    /// What running this instruction does besides defining its slots.
    pub(crate) fn effect(&self) -> Effect {
        match self {
            Instr::Bin { .. }
            | Instr::Un { .. }
            | Instr::Neg { .. }
            | Instr::Select { .. }
            | Instr::Gather { .. }
            | Instr::LoadElem { .. }
            | Instr::Ramp { .. }
            | Instr::Fill { .. }
            | Instr::Copy { .. }
            | Instr::Region { .. }
            | Instr::Assemble { .. }
            | Instr::ConstArray { .. }
            | Instr::Count { .. }
            | Instr::Reduce { .. }
            | Instr::Scan { .. }
            | Instr::IndexGather { .. }
            | Instr::TableSum { .. }
            | Instr::TableGather { .. }
            | Instr::DataGather { faults: false, .. }
            | Instr::SegReduce { .. }
            | Instr::Reshape { .. }
            | Instr::Fused { .. }
            | Instr::LoadForcing { quiet: true, .. }
            | Instr::Call { .. } => Effect::Pure,
            Instr::LoadForcing { quiet: false, .. }
            | Instr::CheckForcing { .. }
            | Instr::Fault { .. }
            | Instr::FaultScan { .. }
            | Instr::ScalarRead { .. }
            | Instr::DataGather { faults: true, .. } => Effect::Faults,
            Instr::JmpIfZero { .. } => Effect::Branch,
            Instr::Sweep { .. } => Effect::Recurrence,
            Instr::Export { .. } => Effect::Publishes,
            Instr::DyWrite { .. } => Effect::WritesDy,
            Instr::Lanes { .. } => Effect::Lanes,
        }
    }

    /// How many instructions after this one form its region: a
    /// [`Instr::JmpIfZero`]'s two branches, a [`Instr::Sweep`]'s body, 0
    /// for every other instruction.
    pub(crate) fn region_len(&self, t: &SlotTables) -> usize {
        match self {
            Instr::JmpIfZero {
                n_true, n_false, ..
            } => (*n_true + *n_false) as usize,
            Instr::Sweep { spec } => t.sweeps[*spec as usize].body_len as usize,
            Instr::Bin { .. }
            | Instr::Un { .. }
            | Instr::Neg { .. }
            | Instr::Select { .. }
            | Instr::Gather { .. }
            | Instr::LoadElem { .. }
            | Instr::Ramp { .. }
            | Instr::Fill { .. }
            | Instr::Copy { .. }
            | Instr::Region { .. }
            | Instr::Assemble { .. }
            | Instr::ConstArray { .. }
            | Instr::LoadForcing { .. }
            | Instr::Count { .. }
            | Instr::Reduce { .. }
            | Instr::Scan { .. }
            | Instr::IndexGather { .. }
            | Instr::TableSum { .. }
            | Instr::TableGather { .. }
            | Instr::DataGather { .. }
            | Instr::SegReduce { .. }
            | Instr::Reshape { .. }
            | Instr::Fault { .. }
            | Instr::FaultScan { .. }
            | Instr::CheckForcing { .. }
            | Instr::ScalarRead { .. }
            | Instr::Export { .. }
            | Instr::DyWrite { .. }
            | Instr::Fused { .. }
            | Instr::Lanes { .. }
            | Instr::Call { .. } => 0,
        }
    }

    /// Whether a slot this instruction defines may take over the storage of
    /// a source that dies here. True only where element `k` of the output
    /// is written after the last read of element `k` of every source and of
    /// nothing else: an index-aligned elementwise map, or an instruction
    /// that defines no array. A gather, region write, reduction or fused
    /// group reads its sources at other offsets than the one it writes.
    pub(crate) fn may_overwrite_source(&self) -> bool {
        match self {
            Instr::Bin { .. }
            | Instr::Un { .. }
            | Instr::Neg { .. }
            | Instr::Select { .. }
            | Instr::LoadElem { .. }
            | Instr::Ramp { .. }
            | Instr::Fill { .. }
            | Instr::Copy { .. }
            | Instr::ConstArray { .. }
            | Instr::LoadForcing { .. }
            | Instr::CheckForcing { .. }
            | Instr::Fault { .. }
            | Instr::FaultScan { .. }
            | Instr::JmpIfZero { .. }
            | Instr::Export { .. }
            | Instr::DyWrite { .. } => true,
            Instr::Gather { .. }
            | Instr::Region { .. }
            | Instr::Assemble { .. }
            | Instr::Count { .. }
            | Instr::Reduce { .. }
            | Instr::Scan { .. }
            | Instr::IndexGather { .. }
            | Instr::TableSum { .. }
            | Instr::TableGather { .. }
            | Instr::DataGather { .. }
            | Instr::SegReduce { .. }
            | Instr::Reshape { .. }
            | Instr::Sweep { .. }
            | Instr::ScalarRead { .. }
            | Instr::Fused { .. }
            | Instr::Lanes { .. }
            | Instr::Call { .. } => false,
        }
    }

    /// Whether the executors may run this instruction on any thread, as a
    /// straight-line instruction: it reads and writes only slab slots, the
    /// state, the parameters, `t` and `dy`, moves no control, latches no
    /// fault and publishes nothing.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn may_run_on_worker(&self) -> bool {
        match self {
            Instr::Bin { .. }
            | Instr::Un { .. }
            | Instr::Neg { .. }
            | Instr::Select { .. }
            | Instr::Gather { .. }
            | Instr::LoadElem { .. }
            | Instr::Ramp { .. }
            | Instr::Fill { .. }
            | Instr::Copy { .. }
            | Instr::Region { .. }
            | Instr::Assemble { .. }
            | Instr::ConstArray { .. }
            | Instr::Count { .. }
            | Instr::Reduce { .. }
            | Instr::Scan { .. }
            | Instr::IndexGather { .. }
            | Instr::TableSum { .. }
            | Instr::TableGather { .. }
            | Instr::DataGather { faults: false, .. }
            | Instr::SegReduce { .. }
            | Instr::Reshape { .. }
            | Instr::DyWrite { .. }
            | Instr::Fused { .. } => true,
            // Latches a fault, which the calling thread orders.
            Instr::LoadForcing { .. }
            | Instr::CheckForcing { .. }
            | Instr::Fault { .. }
            | Instr::FaultScan { .. }
            | Instr::ScalarRead { .. }
            | Instr::DataGather { faults: true, .. } => false,
            // Moves control over the instructions after it.
            Instr::JmpIfZero { .. } | Instr::Sweep { .. } => false,
            // Publishes into the observed map.
            Instr::Export { .. } => false,
            // Runs through the lane executor, which owns its register file.
            Instr::Lanes { .. } => false,
            // Runs the function on the thread that takes it, in that
            // thread's own context of the function.
            Instr::Call { .. } => true,
        }
    }

    /// Whether running this instruction can latch a fault: it latches one
    /// itself, or it is a call of a function that can (`funcs_fault`, per
    /// function of the program's [`TapeProgram::funcs`], with `calls` its
    /// call table).
    pub(crate) fn can_fault(&self, calls: &[CallSpec], funcs_fault: &[bool]) -> bool {
        match self {
            Instr::LoadForcing { quiet: false, .. }
            | Instr::CheckForcing { .. }
            | Instr::Fault { .. }
            | Instr::FaultScan { .. }
            | Instr::ScalarRead { .. }
            | Instr::DataGather { faults: true, .. } => true,
            Instr::Call { call, .. } => funcs_fault[calls[*call as usize].func as usize],
            _ => false,
        }
    }
}

// ---------------------------------------------------------------------------
// Step 4: fused elementwise groups.
// ---------------------------------------------------------------------------

/// An index local to one fused group: a register, an array input, a scalar
/// input or a shifted input. It stays 16-bit because the executor walks the
/// micro-program once per chunk and a compact op is part of that loop's
/// cost; the fusion pass closes a group before any of its tables could
/// outgrow it (`GBuilder::has_room`). Indices into the program's own tables
/// (states, observed reads, parameters, slots) are 32-bit.
pub(crate) type GroupIx = u16;

/// Reference to a value inside a fused micro-program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum MRef {
    /// Temporary register defined by an earlier micro-op of the same group.
    Reg(GroupIx),
    /// Array input `FusedSpec::inputs[i]`, read at the current element (for a
    /// folded gather: at the current element plus the run's source offset).
    In(GroupIx),
    /// Scalar input `FusedSpec::scalars[i]`, broadcast over the box.
    Scal(GroupIx),
}

/// One micro-op of a fused group. Element semantics are EXACTLY the scalar
/// kernels of the corresponding [`Instr`] (`binary_kernel_of` /
/// `unary_kernel_of` / `-x` / `Select`'s per-element pick / a plain move),
/// applied in program order per element. The single executable definition is
/// `exec::eval_micro_op` (which the per-element interpreters share; the
/// chunked executor's monomorphized loops are pinned bit-identical to it by
/// the A/B tests).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MicroOp {
    Bin {
        op: BinCode,
        a: MRef,
        b: MRef,
        out: GroupIx,
    },
    Un {
        op: UnCode,
        a: MRef,
        out: GroupIx,
    },
    Neg {
        a: MRef,
        out: GroupIx,
    },
    Select {
        cond: MRef,
        a: MRef,
        b: MRef,
        out: GroupIx,
    },
    /// `out = a` (a fused `Fill`/`Copy`).
    Mov {
        a: MRef,
        out: GroupIx,
    },
    /// Superop: `t = kernel(op1)(a, b); out = swap ? kernel(op2)(c, t)
    /// : kernel(op2)(t, c)` — two adjacent Bin micro-ops whose intermediate
    /// `t` has exactly one consumer, merged into one loop. Element semantics
    /// are EXACTLY the two constituent kernels applied in order (the
    /// intermediate lives in a register instead of a chunk buffer — no value
    /// change).
    Bin2 {
        op1: BinCode,
        a: MRef,
        b: MRef,
        op2: BinCode,
        c: MRef,
        swap: bool,
        out: GroupIx,
    },
    /// An absorbed [`Instr::Scan`] along one axis of the group box: `row`
    /// steps along that axis, each `post` flat elements apart (the extent of
    /// the axes after it). Lane `q = flat % post` keeps its running fold of
    /// `a` from `init` in carry slot `carry + q`, restarted where the step
    /// index `(flat / post) % row` is 0 and carried across chunks and runs.
    /// Inclusive: `acc = kernel(op)(acc, a); out = acc`; exclusive: `out =
    /// acc; acc = kernel(op)(acc, a)`. A group visits its box in ascending
    /// flat order, which visits every lane's steps in ascending order, so
    /// every element folds the same terms in the same association as
    /// `Instr::Scan`.
    ///
    /// A `reverse` scan runs along the box's leading axis and restarts at the
    /// LAST step (`row - 1`). A group holding one visits its rows from the
    /// last, each row in ascending flat order ([`FusedSpec::rows_reversed`]),
    /// so every lane again folds its steps in the scan's order; it holds no
    /// forward scan and no reduction.
    Scan {
        op: BinCode,
        a: MRef,
        init: f64,
        inclusive: bool,
        reverse: bool,
        row: u32,
        post: u32,
        carry: u32,
        out: GroupIx,
    },
    /// A folded [`Instr::IndexGather`] whose subscript the group computes:
    /// `out = src[...]` at the data position `a` names, through input
    /// `src`'s [`FoldedIndex`] (whose `by` is [`FoldedIndex::IN_GROUP`]) —
    /// the same element the pre-loaded form reads for the same subscript.
    Load {
        a: MRef,
        src: GroupIx,
        out: GroupIx,
    },
}

/// One array input of a fused group.
#[derive(Clone, Debug)]
pub(crate) struct FusedInput {
    pub src: SrcRef,
    /// `Some(i)`: a folded shifted-read gather — the source flat offset for a
    /// run lives at `FusedRun::in_off[i]`. `None`: aligned (the source is read
    /// at the same flat offset as the output).
    pub shifted_ix: Option<GroupIx>,
    /// The source array's expected shape (equals the group box for aligned
    /// inputs; a folded gather's source box may differ — its run offsets are
    /// flat in THIS shape's row-major layout). Validated at execution.
    pub src_shape: DimU,
    /// Per-element source advance within a run (1 = contiguous; a LINEAR
    /// folded gather — e.g. a level slice of a deeper box — advances by a
    /// constant stride; 0 = one source element for the whole run, a read
    /// broadcast along the box's innermost axis). Meaningful only for shifted
    /// inputs.
    pub elem_stride: i64,
    /// For a shifted input with `elem_stride` other than 1 and 0: the chunk
    /// register the executor
    /// pre-loads this input into (`GroupIx::MAX` otherwise; a zero-stride
    /// input is then read as the run's one element). A folded data-subscript
    /// gather is always pre-loaded.
    pub load_reg: GroupIx,
    /// `Some`: a folded [`Instr::IndexGather`] (see [`FoldedIndex`]);
    /// `inputs[by]` is the subscript array, an aligned input.
    pub index: Option<FoldedIndex>,
    /// `Some`: a folded [`Instr::Gather`] whose shifts would split the box
    /// into too many runs to fold as a shifted read (a shift along the
    /// innermost axis), read through its plan into this input's chunk
    /// register one chunk at a time (see [`ChunkGather`]). An aligned input
    /// otherwise.
    pub gather: Option<Box<ChunkGather>>,
}

/// A folded [`Instr::IndexGather`]: the element at output offset `k` is
/// `src[p * s_data + base + s_inner * (k % period)]` with `p =
/// data_subscript(inputs[by][k], n)`, the zero ghost when that is `None`.
/// A rank-1 source is `s_data = 1, base = 0, s_inner = 0`; a source with a
/// fixed axis or one read along the box's innermost axis adds them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FoldedIndex {
    pub by: GroupIx,
    /// The source's extent along its data axis.
    pub n: usize,
    /// The source's row-major stride along its data axis.
    pub s_data: usize,
    pub base: usize,
    pub s_inner: usize,
    /// The box's innermost extent (1 when `s_inner` is 0).
    pub period: usize,
    /// The source's element count.
    pub src_len: usize,
}

impl FoldedIndex {
    /// The `by` of a gather whose subscript is a register of the group,
    /// read by a [`MicroOp::Load`] rather than pre-loaded.
    pub(crate) const IN_GROUP: GroupIx = GroupIx::MAX;

    /// Whether the executor pre-loads this gather from an aligned subscript
    /// input (otherwise a [`MicroOp::Load`] reads it).
    pub(crate) fn preloaded(&self) -> bool {
        self.by != Self::IN_GROUP
    }

    /// The source offset at output offset `k` for data position `p`.
    #[inline]
    pub(crate) fn at(&self, p: usize, k: usize) -> usize {
        p * self.s_data + self.base + self.s_inner * (k % self.period)
    }
}

/// A gather plan read over a flat range of its output box: the element at
/// row-major output position `(i_0, .., i_{d-1})` is the source element at
/// `base + Σ strides[a] · (so_a + i_a - o_a)` (a broadcast axis has stride
/// 0, a fixed source axis is in `base`, and a transposing plan's mapped axes
/// take their source strides in output order, as `exec_gather` permutes
/// them) when every `i_a` lies in a segment `(o_a, len, so_a)` of axis `a`,
/// and the zero ghost otherwise — the element `Instr::Gather` would write
/// there (its segments are disjoint).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChunkGather {
    /// Per output axis: copy segments `(out_off, len, src_off)`, ascending in
    /// `out_off`.
    pub segs: SmallVec<[SmallVec<[(usize, usize, usize); 2]>; 4]>,
    /// Per output axis: the row-major flat stride of the source axis mapped
    /// onto it (0 along a broadcast axis).
    pub strides: SmallVec<[i64; 4]>,
    /// The output box.
    pub shape: DimU,
    /// Read the whole box once when the group starts, into the executor's
    /// scratch, and then like an aligned input — for rows so short, or a
    /// group so light, that the per-row work of a chunk read costs more. The
    /// choice changes no instruction, so it may depend on the box.
    pub whole: bool,
    /// The flat source offset every element adds: the source axes the
    /// gather holds fixed, at their fixed index.
    pub base: i64,
    /// The source offsets of one period of the innermost axes, for a
    /// gather with no ghost whose rows are short ([`Self::with_offsets`]).
    pub offsets: Option<InnerOffsets>,
    /// `P > 0`: the box is the same `P` elements over and over (every axis
    /// before the last `P` positions is a broadcast one, see
    /// [`Self::period`]), and the read holds two registers, where the
    /// executor may lay one period out past a chunk's length and read every
    /// chunk from it instead of gathering each. 0: every chunk is gathered.
    /// A property of the plan and the box, never of the values read.
    pub repeat: usize,
    /// A whole read eligible for retention across continuous calls
    /// ([`super::fuse::mark_invariant_reads`]). The executor can reuse the
    /// box until the build-time or segment section runs again.
    pub invariant: bool,
}

/// The source offsets, relative to the leading axes' offset, of the
/// positions of a [`ChunkGather`]'s `axes` innermost axes, row-major: read
/// through them, a chunk costs one load per element instead of a loop
/// iteration per short row.
#[derive(Clone, PartialEq)]
pub(crate) struct InnerOffsets {
    pub axes: usize,
    pub offs: std::sync::Arc<[u32]>,
}

impl std::fmt::Debug for InnerOffsets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "InnerOffsets({} axes, {})", self.axes, self.offs.len())
    }
}

/// Rows of a [`ChunkGather`] shorter than this read through [`InnerOffsets`].
const OFFSETS_ROW: usize = 16;

/// The most positions an [`InnerOffsets`] holds.
const OFFSETS_MAX: usize = 1024;

impl ChunkGather {
    /// `self` with [`Self::offsets`] built when the gather has no ghost, is
    /// not a plain shift and its innermost rows are shorter than
    /// [`OFFSETS_ROW`]: over as many innermost axes as fit in
    /// [`OFFSETS_MAX`] positions. The elements read are the same either way.
    pub(crate) fn with_offsets(mut self) -> Self {
        self.offsets = None;
        let nd = self.shape.len();
        if nd == 0
            || !self.covers_box()
            || self.flat_shift().is_some()
            || self.shape[nd - 1] >= OFFSETS_ROW
        {
            return self;
        }
        let mut axes = 1;
        let mut period = self.shape[nd - 1];
        while axes < nd && period * self.shape[nd - 1 - axes] <= OFFSETS_MAX {
            period *= self.shape[nd - 1 - axes];
            axes += 1;
        }
        if period < 2 {
            return self;
        }
        let mut offs = Vec::with_capacity(period);
        for r in 0..period {
            let mut rest = r;
            let mut off = 0i64;
            for a in (nd - axes..nd).rev() {
                let i = rest % self.shape[a];
                rest /= self.shape[a];
                off += self.strides[a] * (self.segs[a][0].2 + i) as i64;
            }
            let Ok(o) = u32::try_from(off) else {
                return self;
            };
            offs.push(o);
        }
        self.offsets = Some(InnerOffsets {
            axes,
            offs: offs.into(),
        });
        self
    }

    /// [`Self::fill`] through [`Self::offsets`]: each period of the
    /// innermost axes is one pass over the offsets from the leading axes'
    /// source offset, carried from period to period like an odometer.
    ///
    /// # Safety
    /// As for [`Self::fill`], with `src` already advanced by `base`.
    #[inline(always)]
    unsafe fn fill_offsets(
        &self,
        t: &InnerOffsets,
        src: *const f64,
        at: usize,
        c: usize,
        dst: *mut f64,
    ) {
        let offs = &t.offs[..];
        let p = offs.len();
        let lead = self.shape.len() - t.axes;
        let mut idx: SmallVec<[usize; 4]> = SmallVec::from_elem(0, lead);
        let mut q = at / p;
        let mut r = at % p;
        let mut off = 0i64;
        for a in (0..lead).rev() {
            idx[a] = q % self.shape[a];
            q /= self.shape[a];
            off += self.strides[a] * (self.segs[a][0].2 + idx[a]) as i64;
        }
        let mut k = 0usize;
        while k < c {
            let len = (c - k).min(p - r);
            unsafe {
                let base = src.offset(off as isize);
                let d = std::slice::from_raw_parts_mut(dst.add(k), len);
                for (x, &o) in d.iter_mut().zip(&offs[r..r + len]) {
                    *x = *base.add(o as usize);
                }
            }
            k += len;
            r = 0;
            for a in (0..lead).rev() {
                idx[a] += 1;
                off += self.strides[a];
                if idx[a] < self.shape[a] {
                    break;
                }
                idx[a] = 0;
                off -= self.strides[a] * self.shape[a] as i64;
            }
        }
    }

    /// The positions after which the box repeats: the product of the axes
    /// after the leading broadcast ones (stride 0, or extent 1, and no
    /// ghost), when those hold more than one position. `None` when a leading
    /// axis selects other source elements.
    pub(crate) fn period(&self) -> Option<usize> {
        let lead = (0..self.shape.len())
            .take_while(|&a| {
                let n = self.shape[a];
                matches!(self.segs[a][..], [(0, l, _)] if l == n)
                    && (n == 1 || self.strides[a] == 0)
            })
            .count();
        let (outer, inner) = self.shape.split_at(lead);
        let p: usize = inner.iter().product();
        (p > 0 && outer.iter().product::<usize>() > 1).then_some(p)
    }

    /// Lay the repeating box out from position 0: `dst[k]` is the element at
    /// position `k % P`, for every `k < len`. One period is gathered, the
    /// rest copied from it.
    ///
    /// # Safety
    /// As for [`Self::fill`] over one period, with `dst` holding `len >= P`
    /// elements and `P` the box's [`Self::period`].
    pub(crate) unsafe fn fill_repeated(&self, src: *const f64, len: usize, dst: *mut f64) {
        let p = self.repeat;
        debug_assert!(self.period() == Some(p) && len >= p);
        unsafe { self.fill(src, 0, p, dst) };
        let mut have = p;
        while have < len {
            // `have` is a multiple of `p` until the last copy.
            let c = have.min(len - have);
            unsafe { std::ptr::copy_nonoverlapping(dst, dst.add(have), c) };
            have += c;
        }
    }

    /// The source coordinate along axis `a` at output coordinate `i`, or
    /// `None` in the ghost.
    #[inline(always)]
    fn coord(&self, a: usize, i: usize) -> Option<usize> {
        self.segs[a]
            .iter()
            .find(|&&(o, l, _)| o <= i && i < o + l)
            .map(|&(o, _, so)| so + (i - o))
    }

    /// The flat source offset of output position `flat`, or `None` in the
    /// ghost (the per-element definition the reference executor uses).
    pub(crate) fn src_offset(&self, flat: usize) -> Option<i64> {
        self.offset_of_axes(self.shape.len(), flat)
    }

    /// What the axes before the last one add to the offset of every element of
    /// row `row` of the output, or `None` in the ghost.
    pub(super) fn leading_offset(&self, row: usize) -> Option<i64> {
        self.offset_of_axes(self.shape.len() - 1, row)
    }

    /// The offset of position `flat` of the box of the first `n` axes.
    #[inline(always)]
    fn offset_of_axes(&self, n: usize, flat: usize) -> Option<i64> {
        let mut rest = flat;
        let mut off = 0i64;
        for a in (0..n).rev() {
            let i = rest % self.shape[a];
            rest /= self.shape[a];
            off += self.strides[a] * self.coord(a, i)? as i64;
        }
        Some(off + self.base)
    }

    /// Write output positions `at .. at + c` into `dst[0 .. c]`, one row of
    /// the innermost axis at a time: the leading axes' source offset is
    /// carried from row to row like an odometer, and each row is its
    /// innermost-axis segments copied and the gaps between them zeroed. A
    /// plain shift ([`Self::flat_shift`]) is copied in one piece instead.
    ///
    /// # Safety
    /// `src` must hold the plan's source box row-major and `dst` `c`
    /// elements, disjoint from it.
    #[inline(always)]
    pub(crate) unsafe fn fill(&self, src: *const f64, at: usize, c: usize, dst: *mut f64) {
        let src = unsafe { src.offset(self.base as isize) };
        if let Some(delta) = self.flat_shift() {
            unsafe { self.fill_shifted(delta, src, at, c, dst) };
            return;
        }
        if let Some(t) = &self.offsets {
            unsafe { self.fill_offsets(t, src, at, c, dst) };
            return;
        }
        if self.covers_box() {
            unsafe { self.fill_covered(src, at, c, dst) };
            return;
        }
        let nd = self.shape.len();
        let last = self.shape[nd - 1];
        let s_last = self.strides[nd - 1];
        // The leading coordinates of the first row, and each one's source
        // contribution (`None` in the ghost).
        let mut idx: SmallVec<[usize; 4]> = SmallVec::from_elem(0, nd - 1);
        let mut part: SmallVec<[Option<i64>; 4]> = SmallVec::from_elem(None, nd - 1);
        let mut rest = at / last;
        for a in (0..nd - 1).rev() {
            idx[a] = rest % self.shape[a];
            rest /= self.shape[a];
            part[a] = self.coord(a, idx[a]).map(|x| self.strides[a] * x as i64);
        }
        let mut col = at % last;
        let mut k = 0usize;
        while k < c {
            let len = (c - k).min(last - col);
            let off = part.iter().try_fold(0i64, |o, p| p.map(|p| o + p));
            unsafe {
                let d = std::slice::from_raw_parts_mut(dst.add(k), len);
                match off {
                    None => d.fill(0.0),
                    Some(off) => {
                        // Segments are disjoint; walk them in output order,
                        // zeroing what lies between.
                        let mut pos = col;
                        for &(o, l, so) in &self.segs[nd - 1] {
                            let lo = o.max(col);
                            let hi = (o + l).min(col + len);
                            if lo >= hi {
                                continue;
                            }
                            if lo > pos {
                                d[pos - col..lo - col].fill(0.0);
                            }
                            let s = src.offset((off + s_last * (so + lo - o) as i64) as isize);
                            let out = &mut d[lo - col..hi - col];
                            if s_last == 1 {
                                out.copy_from_slice(std::slice::from_raw_parts(s, hi - lo));
                            } else {
                                for (j, x) in out.iter_mut().enumerate() {
                                    *x = *s.offset(j as isize * s_last as isize);
                                }
                            }
                            pos = pos.max(hi);
                        }
                        if pos < col + len {
                            d[pos - col..].fill(0.0);
                        }
                    }
                }
            }
            k += len;
            col = 0;
            // Next row: advance the leading odometer.
            let mut a = nd - 1;
            while a > 0 {
                a -= 1;
                idx[a] += 1;
                if idx[a] < self.shape[a] {
                    part[a] = self.coord(a, idx[a]).map(|x| self.strides[a] * x as i64);
                    break;
                }
                idx[a] = 0;
                part[a] = self.coord(a, 0).map(|x| self.strides[a] * x as i64);
            }
        }
    }

    /// The flat offset `delta` when the gather is one shift of a source laid
    /// out like its output box (`strides` row-major over `shape`, one
    /// non-empty segment per axis): output position `flat` inside the
    /// segment box then reads source position `flat + delta`.
    #[inline(always)]
    fn flat_shift(&self) -> Option<i64> {
        let mut stride = 1i64;
        let mut delta = 0i64;
        for a in (0..self.shape.len()).rev() {
            let &[(o, l, so)] = &self.segs[a][..] else {
                return None;
            };
            if self.strides[a] != stride || l == 0 {
                return None;
            }
            delta += stride * (so as i64 - o as i64);
            stride *= self.shape[a] as i64;
        }
        Some(delta)
    }

    /// Whether every axis is one segment over its whole extent: no ghost
    /// anywhere (a broadcast of a smaller source, a fixed slice of one).
    fn covers_box(&self) -> bool {
        self.segs
            .iter()
            .zip(&self.shape)
            .all(|(s, &n)| matches!(s[..], [(0, l, _)] if l == n))
    }

    /// [`Self::fill`] for a gather that [`covers_box`](Self::covers_box): each
    /// element's source offset carried from the previous one, the innermost
    /// axis fastest.
    ///
    /// # Safety
    /// As for [`Self::fill`].
    #[inline(always)]
    unsafe fn fill_covered(&self, src: *const f64, at: usize, c: usize, dst: *mut f64) {
        let nd = self.shape.len();
        let mut idx: SmallVec<[usize; 4]> = SmallVec::from_elem(0, nd);
        let mut off = 0i64;
        let mut rest = at;
        for a in (0..nd).rev() {
            idx[a] = rest % self.shape[a];
            rest /= self.shape[a];
            off += self.strides[a] * (self.segs[a][0].2 + idx[a]) as i64;
        }
        let last = nd - 1;
        let (n_last, s_last) = (self.shape[last], self.strides[last]);
        let mut col = idx[last];
        let mut copied = 0;
        while copied < c {
            let len = (c - copied).min(n_last - col);
            // The innermost stride is constant for the rest of this row.
            // Update the leading coordinates only when crossing a row boundary.
            unsafe {
                let row = src.offset(off as isize);
                let out = std::slice::from_raw_parts_mut(dst.add(copied), len);
                match s_last {
                    0 => out.fill(*row),
                    1 => out.copy_from_slice(std::slice::from_raw_parts(row, len)),
                    stride => {
                        for (j, x) in out.iter_mut().enumerate() {
                            *x = *row.offset(j as isize * stride as isize);
                        }
                    }
                }
            }
            copied += len;
            if copied == c {
                break;
            }
            off -= col as i64 * s_last;
            col = 0;
            for a in (0..last).rev() {
                idx[a] += 1;
                off += self.strides[a];
                if idx[a] < self.shape[a] {
                    break;
                }
                idx[a] = 0;
                off -= self.strides[a] * self.shape[a] as i64;
            }
        }
    }

    /// [`Self::fill`] for a [`Self::flat_shift`] gather: the window's part of
    /// the segment box's flat span copied in one piece, then the ghost
    /// positions in it zeroed, axis by axis (each axis's out-of-segment
    /// slabs, a ghost reached twice is zeroed twice).
    ///
    /// # Safety
    /// As for [`Self::fill`].
    #[inline(always)]
    unsafe fn fill_shifted(&self, delta: i64, src: *const f64, at: usize, c: usize, dst: *mut f64) {
        let nd = self.shape.len();
        let (mut first, mut last, mut stride) = (0usize, 0usize, 1usize);
        for a in (0..nd).rev() {
            let (o, l, _) = self.segs[a][0];
            first += stride * o;
            last += stride * (o + l - 1);
            stride *= self.shape[a];
        }
        let end = at + c;
        let (lo, hi) = (at.max(first), end.min(last + 1));
        if lo < hi {
            // Every position of `[first, last]` reads in bounds: its ends
            // read the segment box's first and last source elements.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    src.offset(lo as isize + delta as isize),
                    dst.add(lo - at),
                    hi - lo,
                )
            };
        }
        let mut inner = 1usize;
        for a in (0..nd).rev() {
            let (o, l, _) = self.segs[a][0];
            let n = self.shape[a];
            let blk = n * inner;
            if o > 0 || o + l < n {
                let gaps = [(0, o * inner), ((o + l) * inner, blk)];
                let mut q = at - at % blk;
                while q < end {
                    for &(g0, g1) in &gaps {
                        let (s, e) = ((q + g0).max(at), (q + g1).min(end));
                        if s >= e {
                            continue;
                        }
                        // One-element gaps (a unit shift's ghost row ends)
                        // are stored directly rather than through `memset`.
                        unsafe {
                            if e - s == 1 {
                                *dst.add(s - at) = 0.0;
                            } else {
                                std::slice::from_raw_parts_mut(dst.add(s - at), e - s).fill(0.0);
                            }
                        }
                    }
                    q += blk;
                }
            }
            inner = blk;
        }
    }
}

/// Sentinel source offset: the input reads the gather's Dirichlet ghost
/// (`+0.0`) over the whole run.
pub(crate) const GHOST_OFF: i64 = i64::MIN;

/// One contiguous run of a fused group's precompiled schedule. Runs partition
/// the (row-major flat) output box; within a run every shifted input is either
/// a single constant flat offset into its source or entirely ghost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FusedRun {
    pub out_off: u32,
    pub len: u32,
    /// Per SHIFTED input (indexed by `FusedInput::shifted_ix`): the 0-based
    /// flat source offset of the run's first element, or [`GHOST_OFF`].
    pub in_off: SmallVec<[i64; 2]>,
}

impl FusedRun {
    /// This run moved `k` steps of `(out_step, in_step)`: every offset
    /// advanced, a ghost input left ghost.
    pub(crate) fn stepped(&self, k: i64, out_step: i64, in_step: &[i64]) -> FusedRun {
        FusedRun {
            out_off: (self.out_off as i64 + k * out_step) as u32,
            len: self.len,
            in_off: self
                .in_off
                .iter()
                .zip(in_step)
                .map(|(&o, &s)| if o == GHOST_OFF { o } else { o + k * s })
                .collect(),
        }
    }
}

/// One node of a [`RunSchedule`].
#[derive(Clone, Debug)]
pub(crate) enum RunNode {
    Run(FusedRun),
    /// The `body` nodes that follow (a subtree), executed `count` (>= 2)
    /// times in order; the `k`-th time (from 0) every run in them has its
    /// `out_off` advanced by `k * out_step` and every non-ghost `in_off[j]`
    /// by `k * in_step[j]`. A regular sequence of rows -- one row's runs
    /// repeated at a constant stride in the output and in every source -- is
    /// one such node, so the schedule's size does not grow with the box.
    Repeat {
        count: u32,
        body: u32,
        out_step: i64,
        in_step: SmallVec<[i64; 2]>,
    },
}

/// A fused group's precompiled run schedule: the runs, in ascending
/// `out_off` and maximally coalesced, that partition its box, with regular
/// repetitions kept as [`RunNode::Repeat`] instead of written out.
#[derive(Clone, Debug)]
pub(crate) struct RunSchedule {
    /// Pre-order: a `Repeat` is followed by its body.
    pub nodes: Vec<RunNode>,
    /// The runs it executes (a repeated body counted once per repetition).
    pub n_runs: usize,
    /// The deepest nesting of `Repeat` nodes.
    pub depth: usize,
}

impl RunSchedule {
    /// The one-run schedule `(0, n_elems, [])` of a group with no shifted
    /// inputs.
    pub(crate) fn whole(n_elems: usize) -> Self {
        RunSchedule {
            nodes: vec![RunNode::Run(FusedRun {
                out_off: 0,
                len: n_elems as u32,
                in_off: SmallVec::new(),
            })],
            n_runs: 1,
            depth: 0,
        }
    }

    /// Every run the schedule executes, in execution order, with its
    /// repetition applied (diagnostics and the reference executor; the
    /// production executor walks the nodes without expanding them).
    pub(crate) fn for_each_run(&self, mut f: impl FnMut(&FusedRun)) {
        fn walk(nodes: &[RunNode], out_d: i64, in_d: &[i64], f: &mut impl FnMut(&FusedRun)) {
            let mut i = 0usize;
            while i < nodes.len() {
                match &nodes[i] {
                    RunNode::Run(r) => {
                        f(&r.stepped(1, out_d, in_d));
                        i += 1;
                    }
                    RunNode::Repeat {
                        count,
                        body,
                        out_step,
                        in_step,
                    } => {
                        let body_nodes = &nodes[i + 1..i + 1 + *body as usize];
                        for k in 0..*count as i64 {
                            let d: SmallVec<[i64; 2]> =
                                in_d.iter().zip(in_step).map(|(&a, &s)| a + k * s).collect();
                            walk(body_nodes, out_d + k * out_step, &d, f);
                        }
                        i += 1 + *body as usize;
                    }
                }
            }
        }
        let n_in = self.nodes.iter().find_map(|n| match n {
            RunNode::Run(r) => Some(r.in_off.len()),
            RunNode::Repeat { .. } => None,
        });
        let zeros: SmallVec<[i64; 2]> = SmallVec::from_elem(0, n_in.unwrap_or(0));
        walk(&self.nodes, 0, &zeros, &mut f);
    }

    /// The expanded runs (see [`Self::for_each_run`]).
    pub(crate) fn expanded(&self) -> Vec<FusedRun> {
        let mut v = Vec::with_capacity(self.n_runs);
        self.for_each_run(|r| v.push(r.clone()));
        v
    }
}

/// A fused elementwise group: a straight-line micro-program over virtual
/// registers, executed once per element of `shape` (in one pass over the box),
/// then its live-out registers stored to the slab.
#[derive(Clone, Debug)]
pub(crate) struct FusedSpec {
    /// The group box shape (the run schedule is row-major flat over it).
    pub shape: DimU,
    pub inputs: Vec<FusedInput>,
    /// Scalar operands (literals, params, `t`, scalar slots, 0-d state),
    /// resolved once per call.
    pub scalars: Vec<Operand>,
    pub micro: Vec<MicroOp>,
    /// Physical register count after last-use recycling. An op's `out`
    /// register never aliases one of its operand registers.
    pub n_regs: GroupIx,
    /// Additional registers appended after `n_regs` for strided-input
    /// pre-loads (`FusedInput::load_reg` indexes into `n_regs..n_regs +
    /// n_load_regs`).
    pub n_load_regs: GroupIx,
    /// `(register, slot)` live-outs stored back to the slab.
    pub outputs: SmallVec<[(GroupIx, SlotId); 2]>,
    /// `(micro-op, output)`: the micro-op writes that entry of `outputs`
    /// straight to its destination instead of its register, which is then
    /// not stored. It is the register's last writer, no later micro-op (nor
    /// the reduction) reads the register, and no other output names it. A
    /// group's outputs never share storage with its inputs (a `Fused`
    /// instruction is not alias-safe for the slab coloring), so an early
    /// store cannot change what a later micro-op reads. In ascending
    /// micro-op order (the executor walks it alongside the micro-ops).
    pub direct: SmallVec<[(u32, u32); 2]>,
    /// Absorbed scans the executor runs in one loop with their single-use
    /// `+ - * /` neighbours (see [`ScanFuse`]).
    pub scan_fuse: SmallVec<[ScanFuse; 1]>,
    /// Precompiled run schedule (see [`RunSchedule`]); a group with no
    /// shifted inputs has the single run `(0, n_elems, [])`.
    pub schedule: RunSchedule,
    /// An absorbed [`Instr::Reduce`] over the group box, folding one register
    /// instead of storing it (see [`FusedReduce`]).
    pub reduce: Option<FusedReduce>,
    /// For a group with an absorbed reduction whose box is a few leading
    /// positions of one run each (run `k` covering `[k * n_inner, (k + 1) *
    /// n_inner)`) and no scan: those runs, expanded. The executor then walks
    /// the accumulator chunk by chunk, folding every position into a chunk
    /// before the next — the same per-output fold order.
    pub interleave: Option<Vec<FusedRun>>,
    /// An [`Instr::Reduce`] of the leading axes of a source over this
    /// group's box, whose result the group reads: run by the group itself,
    /// a range of inner positions (whole columns) at a time, each range
    /// folded and then consumed while its columns are in cache (see
    /// [`PreReduce`]).
    pub pre: Option<PreReduce>,
    /// Diagnostics: original instructions replaced (members incl. deleted
    /// folded gathers).
    pub n_fused_instrs: u32,
    pub n_folded_gathers: u32,
    /// The spans of `micro` that only one operand of one select reads, each
    /// run only when some element of the chunk takes that operand (the
    /// `taken_branch` pass, [`super::taken_branch`]), in ascending `at`, an
    /// outer span before the spans it holds. An executor that ignores them
    /// computes every span, with the same bits.
    pub skips: Vec<MicroSkip>,
    /// The micro-ops for a small box ([`super::exec::ShortCode`]),
    /// worked out when the group first runs; `None` inside when its box is
    /// larger.
    pub short: std::sync::OnceLock<Option<super::exec::ShortCode>>,
    /// The micro-ops each row needs, where the build knows which side a
    /// select takes along it (the `decided_select` pass, [`super::decided`]).
    /// An executor that ignores them runs `micro`, with the same bits.
    pub by_row: Option<Box<RowLists>>,
}

/// Lists of micro-ops for the rows of a group (see [`FusedSpec::by_row`]).
#[derive(Clone, Debug)]
pub(crate) struct RowLists {
    /// Distinct, so at most one per stretch.
    pub lists: Vec<MicroList>,
    /// What covers the box, in the order of the schedule.
    pub stretches: Vec<Stretch>,
}

/// Elements `from .. from + len` of a run, and the list they take.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stretch {
    pub run: u32,
    pub from: u32,
    pub len: u32,
    pub list: u16,
}

/// Micro-ops with what [`FusedSpec`] says of its own.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MicroList {
    pub micro: Vec<MicroOp>,
    /// The register of each output, or [`Self::NOT_READ`].
    pub outputs: SmallVec<[GroupIx; 2]>,
    pub direct: SmallVec<[(u32, u32); 2]>,
    /// The register a reduction folds.
    pub reduce: Option<GroupIx>,
}

impl MicroList {
    /// In place of an output's register: nothing reads the output in these
    /// rows, and it is not written ([`super::unread`]).
    pub const NOT_READ: GroupIx = GroupIx::MAX;
}

/// One span of a fused group's micro-ops (see [`FusedSpec::skips`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct MicroSkip {
    /// The span's first micro-op.
    pub at: u32,
    /// How many micro-ops it holds.
    pub len: u32,
    /// The condition of the select whose operand the span computes.
    pub cond: MRef,
    /// Which operand: the span runs when some element's condition is
    /// nonzero (`true`) or zero (`false`), as the select reads it.
    pub when: bool,
}

/// The [`Instr::Reduce`] a [`FusedSpec`] runs ahead of its own micro-ops,
/// inner positions `[a, b)` at a time: `out[c] = init`, then `out[c] =
/// op(out[c], src[r * n_inner + c])` for every leading position `r`
/// ascending — the instruction's own fold, cell for cell — and then the
/// group's elements at those inner positions, which read `out` there. The
/// box the group runs over is the source's (`rows` leading positions of
/// `n_inner` each), so a range's elements are exactly the ones that read the
/// range's cells.
#[derive(Clone, Debug)]
pub(crate) struct PreReduce {
    pub op: BinCode,
    pub init: f64,
    pub src: SrcRef,
    pub rows: usize,
    pub n_inner: usize,
    pub out: SlotId,
}

/// A [`MicroOp::Scan`] along the group box's last axis (`post == 1`) whose
/// operand, when `pre`, is the `Bin` just before it (read by the scan
/// alone), and whose value, when `post`, no micro-op but the `Bin` just
/// after it reads (it may still be a live-out, which `keep` says). The
/// neighbours are `+ - * /`, the scan a sum or a product. Under Float64 the
/// executor runs them as one loop, element by element in order: `x =
/// pre(..)`, the scan's combine, `out = post(..)` — the same kernels in the
/// same order as the three passes, with the absorbed neighbours' registers
/// never written. The latency-bound fold then carries the neighbours' loads
/// and stores, which otherwise each take a pass of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScanFuse {
    /// The scan's micro-op index.
    pub scan: u32,
    pub pre: bool,
    pub post: bool,
    /// With `post`: the scan's value is also a live-out, so the loop stores
    /// it to its register as well (unless no output it feeds is stored).
    pub keep: bool,
}

/// The fold of a fused group's value over its box's LEADING axes, or over
/// its TRAILING axes — an [`Instr::Reduce`] whose source only the group
/// produced and only the reduction reads, so the source never materializes:
///
/// ```text
/// out[*] = init
/// for k in ROW-MAJOR order of the group box:
///     c = (k / trail) % n_inner
///     out[c] = kernel(op)(out[c], reg[k])
/// ```
///
/// (`trail == 1` folds the leading axes; otherwise the trailing axes, whose
/// `trail` elements per output cell are contiguous in the box.) Runs and
/// their chunks execute in ascending flat order, which is the `Reduce`
/// visiting order, so every output cell folds the same terms in the same
/// association as the unfused instruction.
#[derive(Clone, Debug)]
pub(crate) struct FusedReduce {
    /// The register holding the folded value (physical, after allocation).
    pub reg: GroupIx,
    pub op: BinCode,
    pub init: f64,
    /// The reduction's output slot: the group box with the folded axes
    /// dropped (a scalar slot when every axis is folded).
    pub out: SlotId,
    /// The output's element count (with `trail == 1`, the elements per
    /// leading-axes position).
    pub n_inner: usize,
    /// The elements of the folded trailing axes per output cell, or 1 when
    /// the fold is over the leading axes.
    pub trail: usize,
}

impl FusedReduce {
    /// The output cell flat box position `k` folds into.
    #[inline(always)]
    pub(crate) fn cell(&self, k: usize) -> usize {
        (k / self.trail) % self.n_inner
    }
}

impl FusedSpec {
    pub(crate) fn n_elems(&self) -> usize {
        self.shape.iter().product::<usize>()
    }

    /// `(rows, row elements)` when the group holds a reverse scan and so
    /// visits its leading-axis rows from the last (see [`MicroOp::Scan`]).
    pub(crate) fn rows_reversed(&self) -> Option<(usize, usize)> {
        self.micro.iter().find_map(|m| match m {
            MicroOp::Scan {
                reverse: true,
                row,
                post,
                ..
            } => Some((*row as usize, *post as usize)),
            _ => None,
        })
    }
}

/// Fusion-pass diagnostics carried on the program for the build report.
#[derive(Clone, Debug, Default)]
pub struct FuseStats {
    /// Whole-program instruction count before / after fusion.
    pub instrs_before: usize,
    pub instrs_after: usize,
    /// Fused groups emitted.
    pub n_groups: usize,
    /// Spans of micro-ops a group runs only where some element takes them
    /// ([`FusedSpec::skips`]).
    pub n_branch_skips: usize,
    /// Original instructions absorbed into groups (incl. folded gathers).
    pub n_member_instrs: usize,
    /// Gathers folded into consumers as shifted reads (instruction deleted).
    pub n_gathers_folded: usize,
    /// Gathers that stayed materialized (unfoldable plan, external readers of
    /// the gathered value are counted as folded — this counts kept Gather
    /// instructions in the fused program).
    pub n_gathers_kept: usize,
    /// Reductions absorbed into the group producing their source
    /// ([`FusedReduce`]; the `Reduce` instruction is deleted).
    pub n_reduces_folded: usize,
    /// Scans absorbed into a group as [`MicroOp::Scan`] (the `Scan`
    /// instruction is deleted).
    pub n_scans_folded: usize,
    /// Group size histogram buckets: [2-3, 4-7, 8-15, 16-31, 32-63, 64+]
    /// member instructions.
    pub group_size_hist: [usize; 6],
    /// Step 4b diagnostics (weighted by group element count, i.e. per-RHS
    /// element-op cost): final micro-op kind histogram, descending.
    pub micro_hist: Vec<(String, usize)>,
    /// Pre-superop single-use producer→consumer adjacency histogram
    /// (`"producer>consumer"`), descending — the data that drives which
    /// deeper superop shapes are worth monomorphizing.
    pub adj_hist: Vec<(String, usize)>,
    /// Pre-superop maximal arith (`+ - * /` Bin) chain lengths (single-use,
    /// consumed by the immediately following op), weighted by element count.
    pub chain_hist: Vec<(usize, usize)>,
}

/// Descriptor of one value slot.
#[derive(Clone, Debug)]
pub(crate) struct SlotDesc {
    /// Array shape (empty for a scalar).
    pub shape: DimU,
    /// Per-axis 1-based origin (empty for a scalar).
    pub origin: DimI,
    /// A single `f64` rather than an array.
    pub scalar: bool,
    /// Section the defining instruction lives in.
    pub cadence: Cadence,
    /// Storage bucket assigned by slab coloring (index into
    /// [`SlabLayout::storages`]); `u32::MAX` until colored.
    pub storage: u32,
}

impl SlotDesc {
    pub(crate) fn elems(&self) -> usize {
        if self.scalar {
            1
        } else {
            self.shape.iter().copied().product::<usize>()
        }
    }
}

/// A precompiled affine-`index` gather plan. All classification (affine shifts,
/// periodic wraps, fixed selects, broadcast axes) has been resolved at build
/// time; execution is a pure segment-copy schedule.
#[derive(Clone, Debug)]
pub(crate) struct GatherPlan {
    /// Fixed source axes as `(src_axis, 0-based index)`, sorted DESCENDING by
    /// axis so `index_axis` application keeps lower axis numbers valid.
    pub fixed_desc: SmallVec<[(usize, usize); 4]>,
    /// Permutation applied to the remaining (mapped) source axes so they land
    /// in output-axis order.
    pub perm: SmallVec<[usize; 4]>,
    /// Per output axis: `true` if a source axis maps onto it, `false` if the
    /// source is broadcast (stride-0) along it.
    pub mapped: SmallVec<[bool; 4]>,
    /// Per output axis: copy segments `(out_off, len, src_off)` (0-based)
    /// into the reduced/permuted/broadcast source view. Ghost (uncovered)
    /// positions keep the zero fill.
    pub segs: SmallVec<[SmallVec<[(usize, usize, usize); 2]>; 4]>,
    /// The output box.
    pub shape: DimU,
    pub origin: DimI,
    /// The expected source box (validation).
    pub src_shape: DimU,
    pub src_origin: DimI,
}

/// The payload of one [`Instr::ConstArray`]: an inline array literal's
/// elements, materialized once at build time by `eval_const` and stored
/// row-major (the layout every slab slot uses). Held on the program rather
/// than in the instruction so the instruction stream stays O(1) per literal.
#[derive(Clone, Debug)]
pub(crate) struct ConstArrayData {
    pub shape: DimU,
    /// Row-major elements, exactly as `eval_const` produces them from the
    /// literal (precision-rounded at ingress under `element_type: "Float32"`).
    /// Shared, so a payload the build already holds (a folded contraction's
    /// input, bound on every chunk's tape) is not copied.
    pub values: std::sync::Arc<Vec<f64>>,
}

/// The position an [`Instr::TableGather`] element reads when its source cell
/// is out of range: the element is the zero ghost `+0.0`.
pub(crate) const GATHER_GHOST: u32 = u32::MAX;

/// The build-time positions of one [`Instr::TableGather`].
#[derive(Clone, Debug)]
pub(crate) struct GatherTable {
    /// The source box the positions are row-major flat offsets into.
    pub src_shape: DimU,
    /// One source position per output element, or [`GATHER_GHOST`].
    pub pos: Vec<u32>,
    /// The positions are runs of this many consecutive elements (1: none
    /// known), the lanes of a list grouped by lanes.
    pub run: u32,
}

/// The row offsets of one [`Instr::SegReduce`]: output cell `c` folds terms
/// `rows[c] .. rows[c + 1]`.
///
/// With `lanes > 1` the list is grouped by lanes ([`super::lane_lists`]): its
/// term `j` is the row `src[j * lanes ..][.. lanes]`, and row `q` of the output
/// box (its last axis, the lanes) folds the terms `rows[q] .. rows[q + 1]` one
/// row after another.
#[derive(Clone, Debug)]
pub(crate) struct SegTable {
    pub rows: Vec<u32>,
    pub lanes: u32,
}

/// The constant part of one [`Instr::Sweep`].
#[derive(Clone, Debug)]
pub(crate) struct SweepSpec {
    /// The variable the recurrence defines, as the compiled model spells it:
    /// the name an unavailable self-read's fault message carries.
    pub var: String,
    /// The array being built: the whole frame, origin all 1s, stored as its
    /// program stores every array ([`TapeProgram::col_major`]).
    pub out: SlotId,
    /// One scalar slot per frame axis, in `output_idx` order, holding the
    /// current cell's 1-based coordinate while the body runs.
    pub coords: SmallVec<[SlotId; 4]>,
    /// The frame's extents (origin all 1s), in logical coordinates, as
    /// everything here is.
    pub shape: DimU,
    /// The recurrence axis: the outermost loop, ascending.
    pub axis: u8,
    /// The bodies together: this many instructions after the `Sweep`.
    pub body_len: u32,
    /// What a cell runs: one body for every cell, or, for a stacked
    /// recurrence group, one per position of the frame's last axis, the
    /// members one after another (`recurrence_group`).
    pub bodies: SmallVec<[SweepBody; 1]>,
}

/// One body of a [`SweepSpec`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct SweepBody {
    /// Its end among the sweep's body instructions; it starts where the one
    /// before it ends.
    pub end: u32,
    /// The cell's value, read after each pass through the body.
    pub result: Operand,
}

impl SweepSpec {
    /// Cells in the frame (0 when an extent is 0).
    pub(crate) fn n_cells(&self) -> usize {
        self.shape.iter().product()
    }

    /// The frame axes in sweep order, slowest first: the recurrence axis,
    /// then every other axis in `output_idx` order.
    fn order(&self) -> impl DoubleEndedIterator<Item = usize> + '_ {
        let axis = self.axis as usize;
        std::iter::once(axis).chain((0..self.shape.len()).filter(move |&d| d != axis))
    }

    /// Whether the frame's last axis selects the body (a recurrence group).
    pub(crate) fn by_member(&self) -> bool {
        self.bodies.len() > 1
    }

    /// Body `b`: its instructions, counted from the first after the `Sweep`,
    /// and its result.
    pub(crate) fn body(&self, b: usize) -> (std::ops::Range<usize>, &Operand) {
        let start = b.checked_sub(1).map_or(0, |p| self.bodies[p].end as usize);
        (start..self.bodies[b].end as usize, &self.bodies[b].result)
    }

    /// The body the 0-based frame cell `cell` runs, as [`Self::body`].
    pub(crate) fn body_at(&self, cell: &[usize]) -> (std::ops::Range<usize>, &Operand) {
        self.body(match cell.last() {
            Some(&m) if self.by_member() => m,
            _ => 0,
        })
    }

    /// Advance the 0-based frame cell `cell` to the next one in sweep order
    /// (the last axis of the order fastest, as `CartesianTuples` walks the
    /// inner axes); `false` after the last cell.
    pub(crate) fn advance(&self, cell: &mut [usize]) -> bool {
        for d in self.order().rev() {
            cell[d] += 1;
            if cell[d] < self.shape[d] {
                return true;
            }
            cell[d] = 0;
        }
        false
    }

    /// Where the 0-based frame cell `cell` falls in the sweep.
    pub(crate) fn ordinal(&self, cell: &[usize]) -> usize {
        self.order().fold(0, |o, d| o * self.shape[d] + cell[d])
    }

    /// Flat offset of the 0-based frame cell `cell` in `out`, as its program
    /// stores it ([`slab_flat`]).
    pub(crate) fn flat(&self, cell: &[usize], col_major: bool) -> usize {
        slab_flat(&self.shape, cell, col_major)
    }
}

/// The order key of one fault: where the per-cell oracle meets it, compared
/// lexicographically (the lowering's `FaultKey`).
pub(crate) type FaultOrderKey = SmallVec<[i64; 12]>;

/// The constant part of one [`Instr::FaultScan`]: every fault of one rule
/// whose firing depends on which cells the oracle evaluates, plus the rule's
/// unconditional fault if it has one.
#[derive(Clone, Debug)]
pub(crate) struct FaultScanSpec {
    /// The rule the candidates belong to (the latch's order is per rule).
    pub rule: u32,
    pub cands: Vec<FaultCand>,
}

/// One candidate fault of a [`FaultScanSpec`].
#[derive(Clone, Debug)]
pub(crate) struct FaultCand {
    /// The key ahead of the cell part: the enclosing evaluations' positions.
    pub prefix: FaultOrderKey,
    /// Parent boxes the faulting expression is evaluated in as a whole.
    pub parents: Vec<FaultParent>,
    /// The box the faulting read is evaluated over, in LOGICAL coordinates
    /// (the program's axis reversal does not apply): empty `shape` with
    /// `cells == false` is a single evaluation.
    pub cells: bool,
    pub shape: DimU,
    pub lo: DimI,
    /// The box's axes in the oracle's visiting order, slowest first.
    pub visit: SmallVec<[u8; 4]>,
    /// The bound contraction tuple of the box, after the cell in the key.
    pub cvals: SmallVec<[i64; 4]>,
    /// The fault's position among the rule's faults at one cell.
    pub seq: i64,
    /// What leads the oracle to the read, outermost first.
    pub path: Vec<PathCond>,
    pub what: FaultWhat,
    /// The slot an [`Instr::DataGather`] over the candidate's box wrote,
    /// `NaN` wherever a subscript fell outside its source: a cell where it
    /// holds a number does not fault, whatever its conditions.
    pub read: Option<SlotId>,
}

/// A parent whose per-cell conditions control the entire nested evaluation.
#[derive(Clone, Debug)]
pub(crate) struct FaultParent {
    /// Offset of this box's coordinates in the fault's order key prefix.
    pub prefix_at: usize,
    pub shape: DimU,
    pub visit: SmallVec<[u8; 4]>,
    /// Conditions read at each cell of this parent box.
    pub path: Vec<PathCond>,
}

/// One condition on a [`FaultCand`]'s path: `op` must be nonzero (`want`)
/// or zero (`!want`) — the oracle's `c != 0.0` arm test, and
/// `filter_excludes` for a filter.
#[derive(Clone, Debug)]
pub(crate) struct PathCond {
    pub op: Operand,
    pub want: bool,
    /// `op` is a slot over exactly the candidate's box, read at each cell;
    /// otherwise a scalar.
    pub array: bool,
}

/// Which cells of a [`FaultCand`]'s box fault, and with what message.
#[derive(Clone, Debug)]
pub(crate) enum FaultWhat {
    /// Every cell, with `faults[msg]`.
    Every(u32),
    /// An out-of-range const-array gather (`E_TREEWALK_CONSTARRAY_OOB`):
    /// `index_into`'s first source dim out of range with no policy.
    ConstOob {
        name: String,
        /// Per source dim, in dim order.
        dims: Vec<OobDim>,
    },
}

/// One source dim of a [`FaultWhat::ConstOob`] gather.
#[derive(Clone, Debug)]
pub(crate) struct OobDim {
    /// The dim's extent.
    pub n: i64,
    /// Whether an out-of-range subscript faults (no boundary policy).
    pub error: bool,
    pub sub: OobSub,
}

/// The 1-based subscript of an [`OobDim`] at a cell.
#[derive(Clone, Debug)]
pub(crate) enum OobSub {
    /// The same at every cell.
    Fixed(i64),
    /// Read along box axis `axis`: `raw[p]` at position `p`.
    Axis { axis: u8, raw: Vec<i64> },
    /// Computed at run time ([`Instr::DataGather`]): `op` read at the cell
    /// (`array`: a slot over the candidate's box) or as a scalar, then
    /// rounded as `eval_index_args` rounds it.
    Data { op: Operand, array: bool },
}

impl OobDim {
    fn raw_at(
        &self,
        shape: &[usize],
        cell: &[usize],
        read: &mut impl FnMut(&Operand, Option<(&[usize], &[usize])>) -> f64,
    ) -> i64 {
        match &self.sub {
            OobSub::Fixed(r) => *r,
            OobSub::Axis { axis, raw } => raw[cell[*axis as usize]],
            OobSub::Data { op, array } => subscript_of(read(op, array.then_some((shape, cell)))),
        }
    }

    pub(super) fn faults(&self, raw: i64) -> bool {
        self.error && (raw < 1 || raw > self.n)
    }
}

impl FaultCand {
    /// The conditions and computed subscripts this candidate reads.
    pub(crate) fn operands(&self) -> impl Iterator<Item = &Operand> {
        let dims = match &self.what {
            FaultWhat::Every(_) => &[],
            FaultWhat::ConstOob { dims, .. } => dims.as_slice(),
        };
        let subs = dims.iter().filter_map(|d| match &d.sub {
            OobSub::Data { op, .. } => Some(op),
            _ => None,
        });
        self.parents
            .iter()
            .flat_map(|p| &p.path)
            .chain(&self.path)
            .map(|pc| &pc.op)
            .chain(subs)
    }

    /// The message the oracle latches at `cell` (0-based), or `None` where
    /// the read is in range.
    fn message_at(
        &self,
        cell: &[usize],
        faults: &[String],
        read: &mut impl FnMut(&Operand, Option<(&[usize], &[usize])>) -> f64,
    ) -> Option<String> {
        match &self.what {
            FaultWhat::Every(m) => Some(faults[*m as usize].clone()),
            FaultWhat::ConstOob { name, dims } => dims.iter().enumerate().find_map(|(d, od)| {
                let raw = od.raw_at(&self.shape, cell, read);
                od.faults(raw)
                    .then(|| crate::simulate_array::eval::const_oob_message(name, raw, od.n, d))
            }),
        }
    }

    /// Per box axis, the positions at which some source dim read along it
    /// faults; `None` when every cell faults.
    fn faulting_positions(&self) -> Option<Vec<Vec<bool>>> {
        let FaultWhat::ConstOob { dims, .. } = &self.what else {
            return None;
        };
        let mut at: Vec<Vec<bool>> = self.shape.iter().map(|&n| vec![false; n]).collect();
        for od in dims {
            match &od.sub {
                OobSub::Fixed(r) if od.faults(*r) => return None,
                OobSub::Fixed(_) => {}
                OobSub::Axis { axis, raw } => {
                    for (p, &r) in raw.iter().enumerate() {
                        if od.faults(r) {
                            at[*axis as usize][p] = true;
                        }
                    }
                }
                // Known only at run time: any cell may fault.
                OobSub::Data { .. } if od.error => return None,
                OobSub::Data { .. } => {}
            }
        }
        Some(at)
    }

    /// The key of the fault at `cell`.
    pub(super) fn key(&self, mut key: FaultOrderKey, cell: Option<&[usize]>) -> FaultOrderKey {
        if let Some(cell) = cell {
            for &a in &self.visit {
                key.push(self.lo[a as usize] + cell[a as usize] as i64);
            }
        }
        key.extend(self.cvals.iter().copied());
        key.push(self.seq);
        key
    }

    /// The first fault of this candidate the oracle meets: the first cell in
    /// visiting order that faults and that every condition on `path` admits.
    /// `cond(op, at)` reads a condition operand: with `at = (shape, cell)`,
    /// the element at the 0-based logical `cell` of a slot over the logical
    /// box `shape` (see [`slab_flat`]); otherwise the scalar. `missed(slot)`
    /// says whether [`Self::read`] holds a `NaN` anywhere.
    fn first(
        &self,
        faults: &[String],
        cond: &mut impl FnMut(&Operand, Option<(&[usize], &[usize])>) -> f64,
        missed: &mut impl FnMut(SlotId) -> bool,
    ) -> Option<(FaultOrderKey, String)> {
        // Scalars first, outermost first: an inner condition may sit in a
        // branch an outer scalar one skipped, and is read only past it.
        for pc in self.path.iter().filter(|pc| !pc.array) {
            if (cond(&pc.op, None) != 0.0) != pc.want {
                return None;
            }
        }
        // A skipped scalar branch may never have written the gather slot.
        if self.read.is_some_and(|s| !missed(s)) {
            return None;
        }
        // A nested whole evaluation is the same at every reached cell of
        // its parent. Place its faults at the first cell that admits it.
        let mut prefix = self.prefix.clone();
        for parent in &self.parents {
            let mut cell: SmallVec<[usize; 4]> = SmallVec::from_elem(0, parent.shape.len());
            if !walk_fault_box(
                (&parent.shape, &parent.visit),
                0,
                false,
                None,
                &mut cell,
                &mut |c| {
                    parent
                        .path
                        .iter()
                        .all(|pc| (cond(&pc.op, Some((&parent.shape, c))) != 0.0) == pc.want)
                },
            ) {
                return None;
            }
            for (offset, &axis) in parent.visit.iter().enumerate() {
                prefix[parent.prefix_at + offset] += cell[axis as usize] as i64;
            }
        }
        if !self.cells {
            let msg = self.message_at(&[], faults, cond)?;
            return Some((self.key(prefix, None), msg));
        }
        if self.shape.contains(&0) {
            return None;
        }
        let pos = self.faulting_positions();
        let rank = self.shape.len();
        let mut cell: SmallVec<[usize; 4]> = SmallVec::from_elem(0, rank);
        // Depth-first over the visiting order. Below a level whose position
        // faults on its own, every cell is a candidate; otherwise the last
        // level visits only its faulting positions.
        let mut found = None;
        walk_fault_box(
            (&self.shape, &self.visit),
            0,
            false,
            pos.as_deref(),
            &mut cell,
            &mut |c| {
                if !self
                    .path
                    .iter()
                    .filter(|pc| pc.array)
                    .all(|pc| (cond(&pc.op, Some((&self.shape, c))) != 0.0) == pc.want)
                {
                    return false;
                }
                match self.message_at(c, faults, cond) {
                    Some(m) => {
                        found = Some((self.key(prefix.clone(), Some(c)), m));
                        true
                    }
                    None => false,
                }
            },
        );
        found
    }
}

/// Visit the cells below `level` in visiting order until `f` accepts one.
fn walk_fault_box(
    axes: (&[usize], &[u8]),
    level: usize,
    hit: bool,
    pos: Option<&[Vec<bool>]>,
    cell: &mut [usize],
    f: &mut impl FnMut(&[usize]) -> bool,
) -> bool {
    let (shape, visit) = axes;
    if level == visit.len() {
        return f(cell);
    }
    let a = visit[level] as usize;
    let last = level + 1 == visit.len();
    for p in 0..shape[a] {
        let here = match pos {
            None => true,
            Some(at) => hit || at[a][p],
        };
        if last && !here {
            continue;
        }
        cell[a] = p;
        if walk_fault_box(axes, level + 1, here, pos, cell, f) {
            return true;
        }
    }
    false
}

/// The slab offset of the 0-based LOGICAL `cell` of an array slot over the
/// logical box `shape`: row-major, or — in a program stored axis-reversed
/// ([`TapeProgram::col_major`]) — column-major.
pub(crate) fn slab_flat(shape: &[usize], cell: &[usize], col_major: bool) -> usize {
    if col_major {
        (0..shape.len())
            .rev()
            .fold(0, |o, d| o * shape[d] + cell[d])
    } else {
        (0..shape.len()).fold(0, |o, d| o * shape[d] + cell[d])
    }
}

impl FaultScanSpec {
    /// The fault the per-cell oracle latches first among the candidates, if
    /// any fires. The single definition every executor calls.
    pub(crate) fn first(
        &self,
        faults: &[String],
        mut cond: impl FnMut(&Operand, Option<(&[usize], &[usize])>) -> f64,
        mut missed: impl FnMut(SlotId) -> bool,
    ) -> Option<(FaultOrderKey, String)> {
        self.cands
            .iter()
            .filter_map(|c| c.first(faults, &mut cond, &mut missed))
            .min_by(|a, b| a.0.cmp(&b.0))
    }
}

/// How an [`Instr::ScalarRead`] resolves its subscripts.
#[derive(Clone, Debug)]
pub(crate) enum ScalarReadKind {
    /// A causal self-read of the array `sweeps[sweep]` is building
    /// (`RecurScope::read`): a cell outside the frame, or one the sweep has
    /// not published yet — at or after the current cell in sweep order — is
    /// the fail-closed `E_TREEWALK_RECUR_UNAVAILABLE`, never a value. A read
    /// cell is rounded to the working precision, as the scope rounds it.
    SelfRead { sweep: u32 },
    /// A state or observed array: out of range reads the zero ghost.
    ZeroGhost,
    /// A const array (CONFORMANCE_SPEC §5.5.5): out of range resolves by
    /// `policy[d]` (already `Error` for an empty dimension), and the error is
    /// `E_TREEWALK_CONSTARRAY_OOB` naming `name`.
    ConstArray {
        name: String,
        policy: SmallVec<[crate::value_invention::BoundaryKind; 4]>,
    },
}

/// The constant part of one [`Instr::ScalarRead`].
#[derive(Clone, Debug)]
pub(crate) struct ScalarReadSpec {
    /// One scalar subscript per source axis.
    pub subs: SmallVec<[Operand; 4]>,
    pub kind: ScalarReadKind,
}

/// What an [`Instr::ScalarRead`] reads, once its subscripts are known.
pub(crate) enum ScalarReadAt {
    /// The source element at these 0-based positions.
    Elem(SmallVec<[usize; 4]>),
    /// The zero ghost.
    Ghost,
    /// A fail-closed fault with this message; the value is `NaN`.
    Fault(String),
}

impl ScalarReadSpec {
    /// Resolve the 1-based subscripts `raw` (each already rounded by
    /// [`subscript_of`]) against a source of logical extents `src_shape`, to a
    /// logical position (`super::layout::logical_view`). `cur` is the
    /// sweep's current 0-based cell, read only by a self-read.
    ///
    /// The single definition every executor calls, so their reads cannot
    /// drift from one another; it restates `index_into` (the zero ghost, the
    /// const-array policies, the first faulting dimension's message) and
    /// `RecurScope::read` + `latch_recur_unavailable`.
    pub(crate) fn resolve(
        &self,
        raw: &[i64],
        src_shape: &[usize],
        sweeps: &[SweepSpec],
        cur: &[usize],
    ) -> ScalarReadAt {
        match &self.kind {
            ScalarReadKind::SelfRead { sweep } => {
                let sw = &sweeps[*sweep as usize];
                let mut cell: SmallVec<[usize; 4]> = SmallVec::new();
                for (d, &r) in raw.iter().enumerate() {
                    if r < 1 || r > sw.shape[d] as i64 {
                        return ScalarReadAt::Fault(
                            crate::simulate_array::eval::recur_unavailable_message(&sw.var, raw),
                        );
                    }
                    cell.push((r - 1) as usize);
                }
                if sw.ordinal(&cell) >= sw.ordinal(cur) {
                    return ScalarReadAt::Fault(
                        crate::simulate_array::eval::recur_unavailable_message(&sw.var, raw),
                    );
                }
                ScalarReadAt::Elem(cell)
            }
            ScalarReadKind::ZeroGhost => {
                let mut ix: SmallVec<[usize; 4]> = SmallVec::new();
                for (d, &r) in raw.iter().enumerate() {
                    if r < 1 || r > src_shape[d] as i64 {
                        return ScalarReadAt::Ghost;
                    }
                    ix.push((r - 1) as usize);
                }
                ScalarReadAt::Elem(ix)
            }
            ScalarReadKind::ConstArray { name, policy } => {
                use crate::value_invention::BoundaryKind;
                let mut ix: SmallVec<[usize; 4]> = SmallVec::new();
                for (d, &r) in raw.iter().enumerate() {
                    let n = src_shape[d] as i64;
                    let at = if (1..=n).contains(&r) {
                        Some((r - 1) as usize)
                    } else {
                        match policy[d] {
                            BoundaryKind::Periodic if n >= 1 => {
                                Some(crate::simulate_array::eval::periodic_offset(r, n))
                            }
                            BoundaryKind::Clamp if n >= 1 => Some((r.clamp(1, n) - 1) as usize),
                            _ => None,
                        }
                    };
                    match at {
                        Some(i) => ix.push(i),
                        None => {
                            return ScalarReadAt::Fault(
                                crate::simulate_array::eval::const_oob_message(name, r, n, d),
                            );
                        }
                    }
                }
                ScalarReadAt::Elem(ix)
            }
        }
    }
}

/// The 1-based position an index expression's value names: `eval_index_args`'
/// `f.round() as i64` (NaN reads as 0, and an out-of-range value saturates).
#[inline]
pub(crate) fn subscript_of(v: f64) -> i64 {
    // `f64::round` is a libm call on the baseline target; below 2^52 the
    // same value comes from the truncating conversion and the exact
    // remainder `v - trunc(v)`, half away from zero as `round` rounds. NaN,
    // infinities and larger magnitudes take `round` itself.
    let i = v as i64;
    if i as f64 == v {
        // Already a whole number (the usual subscript): exact.
        return i;
    }
    if v.abs() < 4.0e15 {
        let f = v - i as f64;
        if f >= 0.5 {
            i + 1
        } else if f <= -0.5 {
            i - 1
        } else {
            i
        }
    } else {
        v.round() as i64
    }
}

/// The program tables an instruction's slot reads and definitions are found
/// through ([`Instr::for_each_read`], [`Instr::for_each_def`]).
pub(crate) struct SlotTables<'a> {
    pub dy_writes: &'a [DyWrite],
    pub fused: &'a [FusedSpec],
    pub assemblies: &'a [AssembleSpec],
    pub sweeps: &'a [SweepSpec],
    pub scalar_reads: &'a [ScalarReadSpec],
    pub data_gathers: &'a [DataGatherSpec],
    pub lanes: &'a [LaneSpec],
    pub fault_scans: &'a [FaultScanSpec],
    pub calls: &'a [CallSpec],
}

/// [`SlotTables`], mutably ([`Instr::for_each_read_mut`]).
pub(crate) struct SlotTablesMut<'a> {
    pub dy_writes: &'a mut [DyWrite],
    pub fused: &'a mut [FusedSpec],
    pub assemblies: &'a mut [AssembleSpec],
    pub sweeps: &'a mut [SweepSpec],
    pub scalar_reads: &'a mut [ScalarReadSpec],
    pub data_gathers: &'a mut [DataGatherSpec],
    pub lanes: &'a mut [LaneSpec],
    pub fault_scans: &'a mut [FaultScanSpec],
    pub calls: &'a mut [CallSpec],
}

/// Where every slot of a program is defined and read: the one def/use index
/// the passes over a [`TapeProgram`] share.
pub(crate) struct DefUse {
    /// Per slot: how many instructions define it (a branch join's phi slot
    /// is defined once per branch).
    pub n_defs: Vec<u32>,
    /// Per slot: the first instruction that defines it, or [`DefUse::NONE`].
    pub first_def: Vec<usize>,
    /// Per slot: the last instruction that defines it, or [`DefUse::NONE`].
    pub last_def: Vec<usize>,
    /// Per slot: the instructions that read it, ascending, each once.
    pub readers: Vec<SmallVec<[u32; 4]>>,
}

impl DefUse {
    /// No instruction.
    pub(crate) const NONE: usize = usize::MAX;

    /// The index of `prog` as it stands.
    pub(crate) fn of(prog: &TapeProgram) -> Self {
        let n_slots = prog.tables.slots.len();
        let mut du = DefUse {
            n_defs: vec![0; n_slots],
            first_def: vec![Self::NONE; n_slots],
            last_def: vec![Self::NONE; n_slots],
            readers: vec![SmallVec::new(); n_slots],
        };
        let t = prog.slot_tables();
        for (pc, ins) in prog.instrs.iter().enumerate() {
            ins.for_each_def(&t, |s| {
                let s = s as usize;
                du.n_defs[s] += 1;
                if du.first_def[s] == Self::NONE {
                    du.first_def[s] = pc;
                }
                du.last_def[s] = pc;
            });
            ins.for_each_read(&t, |s| {
                let r = &mut du.readers[s as usize];
                if r.last() != Some(&(pc as u32)) {
                    r.push(pc as u32);
                }
            });
        }
        du
    }

    /// The instruction defining `s`, when exactly one does.
    pub(crate) fn single_def(&self, s: SlotId) -> Option<usize> {
        (self.n_defs[s as usize] == 1).then_some(self.first_def[s as usize])
    }

    /// The last instruction reading `s`, if any does.
    pub(crate) fn last_read(&self, s: SlotId) -> Option<usize> {
        self.readers[s as usize].last().map(|&r| r as usize)
    }
}

/// One forcing-buffer entry the program reads ([`Instr::LoadForcing`]).
#[derive(Clone, Debug)]
pub(crate) struct ForcingRef {
    /// The buffer key, which is the variable's name as the compiled model
    /// spells it.
    pub name: String,
    /// The box the program was built against (empty for a 0-d entry): the
    /// entry's shape when the buffer held it at build time, else the
    /// variable's declared shape.
    pub shape: DimU,
}

/// The comparison an [`Instr::Count`] counts: `axis[j] REL x`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CountRel {
    Le,
    Lt,
    Ge,
    Gt,
}

impl CountRel {
    /// `a REL x`, IEEE-754: false whenever either side is NaN.
    #[inline(always)]
    pub(crate) fn holds(self, a: f64, x: f64) -> bool {
        match self {
            CountRel::Le => a <= x,
            CountRel::Lt => a < x,
            CountRel::Ge => a >= x,
            CountRel::Gt => a > x,
        }
    }

    /// The relation with its two sides exchanged: `x REL a` is
    /// `a REL.mirror() x`.
    pub(crate) fn mirror(self) -> CountRel {
        match self {
            CountRel::Le => CountRel::Ge,
            CountRel::Lt => CountRel::Gt,
            CountRel::Ge => CountRel::Le,
            CountRel::Gt => CountRel::Lt,
        }
    }

    /// The relation a comparison operator names, if it is one of the four.
    pub(crate) fn from_op(op: &str) -> Option<CountRel> {
        match op {
            "<=" => Some(CountRel::Le),
            "<" => Some(CountRel::Lt),
            ">=" => Some(CountRel::Ge),
            ">" => Some(CountRel::Gt),
            _ => None,
        }
    }
}

/// Whether `at(0) <= at(1) <= … <= at(n - 1)`: false when any entry is NaN.
pub(crate) fn non_decreasing(n: usize, at: impl Fn(usize) -> f64) -> bool {
    (1..n).all(|j| at(j - 1) <= at(j))
}

/// [`Instr::Count`]'s element: `#{ j in 0..n : rel(at(j), x) }` as an `f64`.
///
/// On a non-decreasing window (`sorted`, every entry ordered by `<=`, so no
/// NaN) the entries that satisfy `a <= x` or `a < x` are a prefix and those
/// that satisfy `a >= x` or `a > x` a suffix, whatever `x` is (a NaN `x`
/// satisfies none, an empty prefix or suffix): its length is found by
/// bisection. Otherwise every entry is tested. Both are the exact count.
#[inline]
pub(crate) fn count_rel(
    rel: CountRel,
    n: usize,
    at: impl Fn(usize) -> f64,
    sorted: bool,
    x: f64,
) -> f64 {
    if !sorted {
        return (0..n).filter(|&j| rel.holds(at(j), x)).count() as f64;
    }
    // The first position where `in_prefix` turns false (it is true on a
    // prefix of the window): the answer lies in `base..=base + size`, and
    // each step halves `size` with a select rather than a branch.
    fn split(n: usize, at: &impl Fn(usize) -> f64, in_prefix: impl Fn(f64) -> bool) -> usize {
        if n == 0 {
            return 0;
        }
        let (mut base, mut size) = (0usize, n);
        while size > 1 {
            let half = size / 2;
            let mid = base + half;
            base = if in_prefix(at(mid)) { mid } else { base };
            size -= half;
        }
        base + usize::from(in_prefix(at(base)))
    }
    let c = match rel {
        CountRel::Le => split(n, &at, |a| a <= x),
        CountRel::Lt => split(n, &at, |a| a < x),
        CountRel::Ge => n - split(n, &at, |a| !CountRel::Ge.holds(a, x)),
        CountRel::Gt => n - split(n, &at, |a| !CountRel::Gt.holds(a, x)),
    };
    c as f64
}

/// How one source axis of an [`Instr::IndexGather`] is addressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GatherAxis {
    /// By the data subscript (the instruction's `idx` operand).
    Data,
    /// 0-based position `p + off` for output position `p` along `axis`; in
    /// range for every position, checked at lowering.
    Affine { axis: u8, off: i64 },
    /// This 0-based position.
    Fixed(usize),
}

/// The constant part of one [`Instr::IndexGather`].
#[derive(Clone, Debug)]
pub(crate) struct IndexGatherSpec {
    /// One entry per source axis; exactly one is [`GatherAxis::Data`].
    pub axes: SmallVec<[GatherAxis; 4]>,
    /// The expected source box (validation).
    pub src_shape: DimU,
    /// The output box.
    pub shape: DimU,
}

impl IndexGatherSpec {
    /// The source axis the data subscript addresses.
    pub(crate) fn data_axis(&self) -> usize {
        self.axes
            .iter()
            .position(|a| *a == GatherAxis::Data)
            .expect("an IndexGather has one data axis")
    }

    /// The source offset of an output position without its data axis's part, as
    /// the offset of the first one and a step per output axis, given the
    /// source's strides. The output box has at most `N` axes.
    pub(crate) fn source_steps<const N: usize>(&self, strides: &[i64]) -> (i64, [i64; N]) {
        let (mut base, mut steps) = (0i64, [0i64; N]);
        for (ax, stride) in self.axes.iter().zip(strides) {
            match *ax {
                GatherAxis::Data => {}
                GatherAxis::Fixed(i) => base += stride * i as i64,
                GatherAxis::Affine { axis, off } => {
                    base += stride * off;
                    steps[axis as usize] += stride;
                }
            }
        }
        (base, steps)
    }
}

/// The constant part of one [`Instr::TableSum`].
#[derive(Clone, Debug)]
pub(crate) struct TableSumSpec {
    /// The broadcast of the first factor over the box (`plans`).
    pub plan: u32,
    /// The table's reads over the box (`index_gathers`).
    pub gather: u32,
    /// The box's axes the sum folds, in visiting order.
    pub axes: SmallVec<[u8; 4]>,
    /// The value a sum starts from.
    pub init: f64,
    /// Per row of the result, whether anything reads it; empty for all of them
    /// ([`super::unread`]). An executor that ignores it sums every row.
    pub rows: Vec<bool>,
}

#[cfg(test)]
thread_local! {
    pub(super) static SUBSCRIPT_RESOLUTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static FULL_STRIDED_RUNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The 0-based source position a data subscript `v` addresses along an axis
/// of extent `n`, or `None` for the zero ghost — `eval_index_args` then
/// `index_into` exactly: `v.round() as i64` (NaN reads as 0, out-of-range
/// values saturate), and a 1-based position outside `1..=n` is out of range.
#[inline]
pub(crate) fn data_subscript(v: f64, n: usize) -> Option<usize> {
    #[cfg(test)]
    SUBSCRIPT_RESOLUTIONS.set(SUBSCRIPT_RESOLUTIONS.get() + 1);
    if n as u64 >= 1 << 52 {
        let one_based = subscript_of(v);
        return (one_based >= 1 && one_based <= n as i64).then(|| (one_based - 1) as usize);
    }
    // `round(v)` lies in `1..=n` exactly when `v` lies in `[0.5, n + 0.5)`
    // (NaN in neither), and there `floor(v + 0.5)` is `round(v)`: the sum is
    // exact, or rounds only between two values with the same floor. Two
    // compares and a truncation instead of `subscript_of`'s saturating
    // conversion.
    if v >= 0.5 && v < n as f64 + 0.5 {
        // SAFETY: `v + 0.5` lies in `[1, n + 1)`, which `i64` holds (the
        // signed conversion is one instruction; the unsigned one is not).
        Some(unsafe { (v + 0.5).to_int_unchecked::<i64>() } as usize - 1)
    } else {
        None
    }
}

/// Where, in its rule's per-cell evaluation, an [`Instr::DataGather`]
/// element's fault sits: the key the lowering gives a fault at that cell of
/// the gather's box (`TapeBuilder::note_fault`'s `FaultKey`), so the latch
/// can keep the one the oracle reaches first.
#[derive(Clone, Debug)]
pub(crate) struct FaultOrder {
    /// The rule ordinal the gather belongs to.
    pub rule: u32,
    /// The enclosing boxes' part of the key.
    pub head: SmallVec<[i64; 12]>,
    /// The output axes in the oracle's visiting order, slowest first; empty
    /// when the box is evaluated once rather than per cell.
    pub axes: SmallVec<[u8; 4]>,
    /// The output box's 1-based origin, per axis.
    pub lo: DimI,
    /// The bound contraction tuple, then the site's sequence number.
    pub tail: SmallVec<[i64; 8]>,
}

impl FaultOrder {
    /// The key of the fault at 0-based `cell` of the output box.
    pub(crate) fn key(&self, cell: &[usize]) -> SmallVec<[i64; 12]> {
        let mut k = self.head.clone();
        for &a in &self.axes {
            k.push(self.lo[a as usize] + cell[a as usize] as i64);
        }
        k.extend(self.tail.iter().copied());
        k
    }
}

/// The constant part of one [`Instr::DataGather`].
#[derive(Clone, Debug)]
pub(crate) struct DataGatherSpec {
    /// One subscript per source axis: a scalar, or an array over `shape`.
    pub subs: SmallVec<[Operand; 4]>,
    /// [`ScalarReadKind::ZeroGhost`] or [`ScalarReadKind::ConstArray`].
    pub kind: ScalarReadKind,
    /// The expected source box (validation).
    pub src_shape: DimU,
    /// The output box (empty for a scalar slot).
    pub shape: DimU,
    /// Present exactly when the kind can fault.
    pub order: Option<FaultOrder>,
    /// The source axes are stored reversed ([`TapeProgram::col_major`]):
    /// axis `d` here is logical axis `subs.len() - 1 - d`, which is the one
    /// a fault names and the order the oracle checks them in.
    pub reversed: bool,
}

/// What one element of an [`Instr::DataGather`] reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum DataAt {
    /// The source element at this row-major offset.
    Elem(usize),
    /// The zero ghost.
    Ghost,
    /// The fail-closed fault on source axis `d` at 1-based subscript `raw`.
    Fault { d: usize, raw: i64 },
}

impl DataGatherSpec {
    /// Resolve one element's raw subscript values `v` (one per source axis,
    /// unrounded) to what it reads: `eval_index_args` then `index_into` —
    /// of the axes that fault, the first in LOGICAL order is the one
    /// reported (`index_into` stops there), and an out-of-range axis of a
    /// zero-ghost source makes the element the ghost.
    #[inline]
    pub(crate) fn at(&self, v: impl Fn(usize) -> f64) -> DataAt {
        use crate::value_invention::BoundaryKind;
        let mut flat = 0usize;
        let mut ghost = false;
        let mut fault: Option<(usize, i64)> = None;
        let m = self.src_shape.len();
        for (d, &n) in self.src_shape.iter().enumerate() {
            let r = subscript_of(v(d));
            let n_i = n as i64;
            let i = if r >= 1 && r <= n_i {
                (r - 1) as usize
            } else {
                match &self.kind {
                    ScalarReadKind::ConstArray { policy, .. } => match policy[d] {
                        BoundaryKind::Periodic if n_i >= 1 => {
                            crate::simulate_array::eval::periodic_offset(r, n_i)
                        }
                        BoundaryKind::Clamp if n_i >= 1 => (r.clamp(1, n_i) - 1) as usize,
                        _ => {
                            let logical = if self.reversed { m - 1 - d } else { d };
                            if fault.is_none_or(|(l, _)| logical < l) {
                                fault = Some((logical, r));
                            }
                            0
                        }
                    },
                    _ => {
                        ghost = true;
                        0
                    }
                }
            };
            flat = flat * n + i;
        }
        match fault {
            Some((d, raw)) => DataAt::Fault { d, raw },
            None if ghost => DataAt::Ghost,
            None => DataAt::Elem(flat),
        }
    }

    /// The row-major offset [`Self::at`] resolves at subscripts `v` (one per
    /// source axis, in stored order, over extents `ext`) when every one is a
    /// whole number inside its axis, or `None` for any other subscript
    /// (fractional, out of range, NaN), which `at` itself resolves. The one
    /// fast path every executor's computed-subscript gather takes.
    #[inline(always)]
    pub(crate) fn direct_offset<const M: usize>(ext: &[usize; M], v: &[f64; M]) -> Option<usize> {
        let mut flat = 0usize;
        let mut inside = true;
        for d in 0..M {
            let (ok, i) = Self::whole_offset(ext[d], v[d]);
            inside &= ok;
            flat = flat.wrapping_mul(ext[d]).wrapping_add(i);
        }
        inside.then_some(flat)
    }

    /// Whether subscript `x` is a whole number inside `1 ..= n`, and if so its
    /// 0-based position (otherwise any number).
    #[inline(always)]
    pub(crate) fn whole_offset(n: usize, x: f64) -> (bool, usize) {
        // In range first (false for NaN), so the conversion is exact and
        // needs no saturation; then a whole number.
        let ok = x >= 1.0 && x <= n as f64;
        let i = if ok {
            // SAFETY: `x` is finite and inside `1 ..= n`.
            unsafe { x.to_int_unchecked::<i64>() }
        } else {
            1
        };
        (ok && i as f64 == x, (i as usize).wrapping_sub(1))
    }

    /// The message of a fault [`Self::at`] reports on LOGICAL axis `d`.
    pub(crate) fn fault_message(&self, d: usize, raw: i64) -> String {
        let name = match &self.kind {
            ScalarReadKind::ConstArray { name, .. } => name.as_str(),
            _ => unreachable!("only a const-array gather faults"),
        };
        let m = self.src_shape.len();
        let stored = if self.reversed { m - 1 - d } else { d };
        let n = self.src_shape[stored] as i64;
        crate::simulate_array::eval::const_oob_message(name, raw, n, d)
    }

    /// The fault the oracle latches first among the elements of a gather
    /// that faulted, with its key: every element is resolved again (this
    /// runs only after a fault) and the smallest key wins. `v(d, k)` is
    /// subscript `d`'s raw value at row-major element `k`.
    pub(crate) fn first_fault(
        &self,
        v: impl Fn(usize, usize) -> f64,
    ) -> Option<(SmallVec<[i64; 12]>, String)> {
        let order = self.order.as_ref()?;
        let nd = self.shape.len();
        let n: usize = self.shape.iter().product();
        let mut cell: DimU = DimU::from_elem(0, nd);
        let mut best: Option<(SmallVec<[i64; 12]>, usize, i64)> = None;
        for k in 0..n {
            if let DataAt::Fault { d, raw } = self.at(|d| v(d, k)) {
                let key = order.key(&cell);
                if best.as_ref().is_none_or(|(b, _, _)| key < *b) {
                    best = Some((key, d, raw));
                }
            }
            let mut a = nd;
            while a > 0 {
                a -= 1;
                cell[a] += 1;
                if cell[a] < self.shape[a] {
                    break;
                }
                cell[a] = 0;
            }
        }
        best.map(|(key, d, raw)| (key, self.fault_message(d, raw)))
    }
}

/// One makearray region: placement of a region write within the assembled box.
#[derive(Clone, Debug)]
pub(crate) struct RegionSpec {
    /// 0-based start of the region within the base slot's box.
    pub dest_lo: DimU,
    /// Region extent.
    pub shape: DimU,
}

/// The parts of one [`Instr::Assemble`]: each source (a scalar fill or an
/// array spanning its region) and the region it is written over, in the
/// `makearray`'s region order.
#[derive(Clone, Debug)]
pub(crate) struct AssembleSpec {
    /// `(source, index into TapeProgram::regions)`.
    pub parts: Vec<(Operand, u32)>,
}

/// A state variable the program reads/writes, snapshot of its `VarShape`.
#[derive(Clone, Debug)]
pub(crate) struct StateRef {
    pub name: String,
    pub shape: DimU,
    pub origin: DimI,
    pub flat_offset: usize,
    /// Whether any instruction of the program may read the variable. A
    /// program built for one derived document of a large model carries every
    /// state variable of that model, but reads a few; the executor mirrors
    /// only the read ones ([`super::exec`]'s `StateMirror`). Conservative:
    /// set wherever the lowering resolves the name to the state, including
    /// on a path it later abandons.
    pub read: bool,
}

/// One taped `D(var) = …` result scatter: slot → column-major sub-block of the
/// variable's flat `dy` block (`scatter_col_major_offset` placement).
#[derive(Clone, Debug)]
pub(crate) struct DyWrite {
    pub slot: SlotId,
    /// Index into [`TapeProgram::state_vars`].
    pub var: u32,
    /// 0-based sub-block start per axis (from `subblock_dest`).
    pub dest_lo: SmallVec<[usize; 4]>,
    /// Single flat slot for scalar rules (`RhsRule::Scalar`/`IndexedScalar`):
    /// when `Some`, `slot` is scalar and is written to `dy[flat]` directly.
    pub scalar_flat: Option<usize>,
    /// A left-hand side that is not a constant shift of the output indices
    /// (`D(u[n + 1 - i])`, `D(m[j, i])` over `[i, j]`): the absolute `dy`
    /// position of each element of `slot`, in its ROW-MAJOR order, written in
    /// that order, so where two cells address one position the later one
    /// stands — the per-cell oracle's walk over the output box. `dest_lo` is
    /// unused when this is `Some`.
    pub scatter: Option<Vec<usize>>,
}

/// What the entries of a [`LaneTable`] address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum LaneKind {
    /// A flat offset into the state vector (a scalar state's element).
    State,
    /// A position in the parameter vector.
    Param,
    /// A scalar slot.
    Slot,
}

/// One `u32` per lane: a table, or `base + l * step` when the lanes are
/// evenly spaced (stored without the table).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LaneIx {
    Affine { base: u32, step: u32 },
    Table(Vec<u32>),
}

impl LaneIx {
    /// The compact form of `ix`.
    pub(crate) fn of(ix: Vec<u32>) -> Self {
        if let [b, n, ..] = ix[..]
            && n >= b
        {
            let step = n - b;
            if ix
                .iter()
                .enumerate()
                .all(|(l, &v)| u64::from(b) + l as u64 * u64::from(step) == u64::from(v))
            {
                return LaneIx::Affine { base: b, step };
            }
        }
        LaneIx::Table(ix)
    }

    /// Lane `l`'s entry.
    #[inline(always)]
    pub(crate) fn at(&self, l: usize) -> u32 {
        match self {
            LaneIx::Affine { base, step } => base + l as u32 * step,
            LaneIx::Table(t) => t[l],
        }
    }
}

/// The per-lane scalar sources of one lane-program input, all of one kind.
#[derive(Clone, Debug)]
pub(crate) struct LaneTable {
    pub kind: LaneKind,
    pub ix: LaneIx,
}

/// Where a lane program's write lands.
#[derive(Clone, Debug)]
pub(crate) enum LaneDst {
    /// Lane `l` writes `dy[pos.at(l)]`.
    Dy(LaneIx),
    /// The scalar slot (a one-lane program only): a value read after the
    /// program.
    Slot(SlotId),
}

/// One write of a lane program, after its micro-program.
#[derive(Clone, Debug)]
pub(crate) struct LaneWrite {
    pub src: MRef,
    pub dst: LaneDst,
}

/// A lane program ([`Instr::Lanes`]): `micro` runs once per lane over a
/// register file of `n_regs` registers, `MRef::In(i)` reading lane `l`'s
/// entry of `inputs[i]` and `MRef::Scal(i)` the operand `scalars[i]` (the
/// same for every lane). Then each write stores its value at its lane's `dy`
/// position, or (one lane only) in its slot. The `dy` positions of all lanes
/// and writes are distinct, so the order lanes run in reaches no result.
///
/// A one-lane program is a compiled straight run of scalar instructions:
/// its operands are all scalars, read once, and its micro-ops run one
/// after another over a scalar register file.
#[derive(Clone, Debug)]
pub(crate) struct LaneSpec {
    pub lanes: u32,
    pub inputs: Vec<LaneTable>,
    pub scalars: Vec<Operand>,
    pub micro: Vec<MicroOp>,
    pub n_regs: GroupIx,
    pub writes: Vec<LaneWrite>,
    /// `(micro-op, write)`: the micro-op stores its chunk straight into the
    /// `dy` run of that write (an evenly spaced, unit-step `Dy` write),
    /// which then does nothing. It is the last writer of the write's
    /// register, nothing after it reads that register, and no other write
    /// names it. Empty for a one-lane program.
    pub direct: Vec<(u32, u32)>,
}

impl LaneSpec {
    /// Whether any write stores to `dy` (rather than to a slot).
    pub(crate) fn writes_dy(&self) -> bool {
        self.writes.iter().any(|w| matches!(w.dst, LaneDst::Dy(_)))
    }
}

/// What kind of source rule a program rule entry describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RuleKind {
    /// `observed_rules[i]`.
    Observed(usize),
    /// `rhs_rules[i]`.
    Rhs(usize),
}

/// One rule of the program, in evaluation order (observed rules in dependency
/// order, then RHS rules).
///
/// A rule in a [`TapeProgram`] is on the tape: a program exists only when
/// every rule lowered (see [`DeclinedTape`]), so there is no status to carry.
#[derive(Clone, Debug)]
pub(crate) struct RuleInfo {
    pub name: String,
    pub kind: RuleKind,
    pub cadence: Cadence,
}

/// The result of a tape build in which at least one rule did not lower.
///
/// There is no program. The instruction set has no way to hand a rule to the
/// per-cell oracle, so a model with a rule the tape cannot express has no
/// tape at all: a strict compiler refuses it at construction, and the
/// interpreter runs the whole model per cell. The
/// lowering still runs to the end so that every rule's cadence, and every
/// declined rule's reason, is known to the compiler report.
#[derive(Clone, Debug)]
pub(crate) struct DeclinedTape {
    /// Every rule of the model, in the order a program would have run them.
    pub rules: Vec<RuleInfo>,
    /// Parallel to `rules`: `None` for a rule that lowered, else the DEEPEST
    /// decline reached while trying. At
    /// least one entry is `Some`.
    pub reasons: Vec<Option<Bail>>,
    /// What the lowering-time passes did before the build declined (boxed:
    /// a declined build is the rare case, and keeps the result small).
    pub pass_counts: Box<crate::passes::PassCounts>,
}

/// Why a rule could not be lowered. Carries the DEEPEST bail site (the first
/// log entry is the actual unsupported construct).
#[derive(Clone, Debug)]
pub(crate) struct Bail {
    /// The diagnostic code a decline that is a user-facing error carries (a
    /// range restriction's `range_*`), raised as that error rather than as
    /// `compiler_refused_rule`.
    pub code: Option<&'static str>,
    pub reason: String,
}

impl Bail {
    pub(crate) fn new(reason: String) -> Self {
        Bail { code: None, reason }
    }

    pub(crate) fn coded(code: &'static str, reason: String) -> Self {
        Bail {
            code: Some(code),
            reason,
        }
    }

    /// The more informative of two declines of one construct, `self` the
    /// earlier form's and `later` the next form's: a coded decline (raised as
    /// its own user-facing error) over an uncoded one, otherwise the earlier,
    /// which names the form the construct was first meant for.
    pub(crate) fn or_later(self, later: Bail) -> Bail {
        if self.code.is_none() && later.code.is_some() {
            later
        } else {
            self
        }
    }

    /// The decline as reports spell it: the reason, after its code when it
    /// has one.
    pub(crate) fn message(&self) -> String {
        match self.code {
            Some(code) => format!("{code}: {}", self.reason),
            None => self.reason.clone(),
        }
    }
}

/// One storage bucket of the slab: several slots may share it (recycling).
#[derive(Clone, Debug)]
pub(crate) struct StorageDesc {
    /// Capacity in elements, large enough for every slot that uses it.
    pub elems: usize,
    /// Flat `f64` offset within the slab.
    pub offset: usize,
    /// Section whose lifetime this storage belongs to. CONST/SEGMENT storages
    /// holding cross-section-live values are dedicated (never recycled).
    pub cadence: Cadence,
    /// `true` when the storage holds a value read by a LATER section and is
    /// therefore never recycled.
    pub dedicated: bool,
}

/// Slab layout summary produced by liveness + greedy interval coloring.
#[derive(Clone, Debug, Default)]
pub(crate) struct SlabLayout {
    pub storages: Vec<StorageDesc>,
    /// Total slab size in `f64` elements.
    pub total_elems: usize,
    /// Elements held by dedicated (cross-section-live) CONST storages.
    pub const_elems: usize,
    /// Elements held by dedicated SEGMENT storages.
    pub segment_elems: usize,
    /// Elements in recycled (within-section) storages.
    pub recycled_elems: usize,
}

/// The tables a program's instructions index, and the slots they define:
/// one type for the builder that grows them and the program that holds them,
/// so a rollback names every table by construction ([`ProgramTables::mark`]).
#[derive(Default, Debug)]
pub(crate) struct ProgramTables {
    pub slots: Vec<SlotDesc>,
    pub plans: Vec<GatherPlan>,
    pub regions: Vec<RegionSpec>,
    /// `makearray` assemblies (`Instr::Assemble` indexes here).
    pub assemblies: Vec<AssembleSpec>,
    /// Inline array-literal payloads (`Instr::ConstArray` indexes here).
    pub const_data: Vec<ConstArrayData>,
    /// Data-subscript gathers' constant parts (`Instr::IndexGather` indexes
    /// here).
    pub index_gathers: Vec<IndexGatherSpec>,
    /// Sums over a table's reads (`Instr::TableSum` indexes them).
    pub table_sums: Vec<TableSumSpec>,
    /// Build-time gather positions (`Instr::TableGather` indexes here).
    pub gather_tables: Vec<GatherTable>,
    /// Compressed-row offsets (`Instr::SegReduce` indexes here).
    pub seg_tables: Vec<SegTable>,
    /// Fail-closed fault messages (`Instr::Fault` indexes here), each the
    /// text the per-cell oracle latches at the same point.
    pub faults: Vec<String>,
    /// Parallel to `faults`: the rule each one belongs to and its position
    /// in that rule's evaluation order (see
    /// [`crate::simulate_array::eval::latch_ordered_fault`]).
    pub fault_order: Vec<(u32, SmallVec<[i64; 12]>)>,
    /// Conditional fault scans (`Instr::FaultScan` indexes here).
    pub fault_scans: Vec<FaultScanSpec>,
    /// Recurrence sweeps (`Instr::Sweep` indexes here).
    pub sweeps: Vec<SweepSpec>,
    /// Run-time-subscript reads (`Instr::ScalarRead` indexes here).
    pub scalar_reads: Vec<ScalarReadSpec>,
    /// Computed-subscript gathers (`Instr::DataGather` indexes here).
    pub data_gathers: Vec<DataGatherSpec>,
    pub dy_writes: Vec<DyWrite>,
    /// Calls of compiled operator definitions (`Instr::Call` indexes here).
    pub calls: Vec<CallSpec>,
}

/// One [`Instr::Call`]: the function it runs and its arguments, in the
/// function's state-variable and parameter order.
#[derive(Clone, Debug)]
pub(crate) struct CallSpec {
    /// Index into [`TapeProgram::funcs`].
    pub func: u32,
    /// The array arguments, read in place by the function as its state
    /// variables (`state_vars[k]` reads `arrays[k]`).
    pub arrays: Vec<SrcRef>,
    /// The scalar arguments, read by the function as its parameters
    /// (`Operand::Param(k)` reads `scalars[k]`).
    pub scalars: Vec<Operand>,
}

/// How long each of a [`ProgramTables`]'s tables was ([`ProgramTables::mark`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct TablesMark([usize; 16]);

impl ProgramTables {
    /// The tables' lengths now.
    pub(crate) fn mark(&self) -> TablesMark {
        let ProgramTables {
            slots,
            plans,
            regions,
            assemblies,
            const_data,
            index_gathers,
            table_sums,
            gather_tables,
            seg_tables,
            faults,
            // Parallel to `faults`.
            fault_order: _,
            fault_scans,
            sweeps,
            scalar_reads,
            data_gathers,
            dy_writes,
            calls,
        } = self;
        TablesMark([
            slots.len(),
            plans.len(),
            regions.len(),
            assemblies.len(),
            const_data.len(),
            index_gathers.len(),
            table_sums.len(),
            gather_tables.len(),
            seg_tables.len(),
            faults.len(),
            fault_scans.len(),
            sweeps.len(),
            scalar_reads.len(),
            data_gathers.len(),
            dy_writes.len(),
            calls.len(),
        ])
    }

    /// Drop every entry added since `mark` was taken.
    pub(crate) fn truncate_to(&mut self, mark: TablesMark) {
        let ProgramTables {
            slots,
            plans,
            regions,
            assemblies,
            const_data,
            index_gathers,
            table_sums,
            gather_tables,
            seg_tables,
            faults,
            fault_order,
            fault_scans,
            sweeps,
            scalar_reads,
            data_gathers,
            dy_writes,
            calls,
        } = self;
        let [
            n_slots,
            n_plans,
            n_regions,
            n_assemblies,
            n_const_data,
            n_index_gathers,
            n_table_sums,
            n_gather_tables,
            n_seg_tables,
            n_faults,
            n_fault_scans,
            n_sweeps,
            n_scalar_reads,
            n_data_gathers,
            n_dy_writes,
            n_calls,
        ] = mark.0;
        slots.truncate(n_slots);
        plans.truncate(n_plans);
        regions.truncate(n_regions);
        assemblies.truncate(n_assemblies);
        const_data.truncate(n_const_data);
        index_gathers.truncate(n_index_gathers);
        table_sums.truncate(n_table_sums);
        gather_tables.truncate(n_gather_tables);
        seg_tables.truncate(n_seg_tables);
        faults.truncate(n_faults);
        fault_order.truncate(n_faults);
        fault_scans.truncate(n_fault_scans);
        sweeps.truncate(n_sweeps);
        scalar_reads.truncate(n_scalar_reads);
        data_gathers.truncate(n_data_gathers);
        dy_writes.truncate(n_dy_writes);
        calls.truncate(n_calls);
    }
}

/// The compiled tape program.
pub(crate) struct TapeProgram {
    /// Scalar parameters used to build join matches, retained for RHS validation.
    pub baked_params: rustc_hash::FxHashMap<String, f64>,
    /// All instructions: CONST section, then SEGMENT, then CONTINUOUS.
    pub instrs: Vec<Instr>,
    /// Per instruction, the precision its kernels run at (esm-spec §11.3.1):
    /// the precision in force while it was lowered — its observed rule's
    /// variable's, or a precision-boundary marker's inside it. Every executor
    /// arms it around the instruction. EMPTY when every instruction runs at
    /// the precision the program executes under, which is every document that
    /// declares no per-variable element type.
    pub precision: Vec<crate::precision::Precision>,
    /// Instruction count of the CONST section.
    pub n_const: u32,
    /// Instruction count of the SEGMENT section.
    pub n_segment: u32,
    /// How many leading CONTINUOUS instructions a call whose exports are
    /// off runs: the ones a derivative or a fault depends on. The rest
    /// compute observeds only the observed and output passes read
    /// (`prune`).
    pub n_rhs: u32,
    /// The tables instructions index ([`ProgramTables`]).
    pub tables: ProgramTables,
    pub state_vars: Vec<StateRef>,
    /// Forcing-buffer entries the program loads (`Instr::LoadForcing`
    /// indexes here).
    pub forcings: Vec<ForcingRef>,
    /// Observed values published back into the runtime observed map: names
    /// the samples/observed-trajectory dependency cone reads, or every
    /// observed when the tape serves the observed passes.
    pub exports: Vec<(String, SlotId)>,
    /// All rules in program order, every one of them taped.
    pub rules: Vec<RuleInfo>,
    pub slab: SlabLayout,
    /// Rule ordinal (into `rules`) per instruction, parallel to `instrs`.
    pub provenance: Vec<u32>,
    /// Length of the positional parameter vector this program binds.
    pub params_len: usize,
    /// Whether the program may read each entry of that vector. One lowered
    /// and dropped by a later pass counts as read.
    pub params_read: Vec<bool>,
    /// Step 4: fused elementwise groups (`Instr::Fused` indexes here).
    pub fused: Vec<FusedSpec>,
    /// Lane programs (`Instr::Lanes` indexes here).
    pub lanes: Vec<LaneSpec>,
    /// Fusion-pass diagnostics (all-zero when fusion is disabled).
    pub fuse_stats: FuseStats,
    /// Every box in the program is stored AXIS-REVERSED (see
    /// [`super::layout`]): slot and state shapes, plans, regions, axis
    /// fields and table positions all count axes from the last logical axis,
    /// so a row-major slot is the column-major array the state vector holds.
    /// A state block is then read in place and a whole-box `dy` write is one
    /// copy. The boundaries with logical arrays (forcing loads, exports)
    /// transpose. `false` is the program exactly as lowered.
    pub col_major: bool,
    /// The executor's analyses of the finished program, built by the first
    /// execution context and shared by every later one ([`Self::prepared`]).
    /// Empty while the lowering passes still rewrite the program.
    pub(in crate::simulate_array::tape) prepared: std::sync::OnceLock<super::prepared::Prepared>,
    /// The compiled operator definitions this program calls
    /// (`CallSpec::func` indexes here), each a program of its own whose state
    /// variables and parameters are its arguments.
    pub funcs: Vec<std::sync::Arc<TapeProgram>>,
    /// This program is a compiled operator definition: its state variables
    /// and parameters are the arguments of the running call, not the
    /// model's, so the executor reads them through the call's frame.
    pub is_function: bool,
    /// Per instruction: at the first of a run of [`Instr::Call`]s of one
    /// function that are independent of each other, the run's length; they
    /// execute as one batched call ([`super::batch`]). 0 elsewhere; empty
    /// when the program has no batch.
    pub call_batches: Vec<u16>,
    /// What each optimization pass did in this program's build, the passes
    /// inside the functions it calls included (`crate::passes`). Read by the
    /// build report, never by the executor.
    pub(crate) pass_counts: crate::passes::PassCounts,
    /// What the pass `kept_reach` recorded: the inputs each part of the kept
    /// sections depends on ([`super::kept_reach`]). `None` when the pass did
    /// not run, and the executor then runs a kept section again whole.
    pub(crate) kept_reach: Option<super::kept_reach::KeptReach>,
}

/// Per function program of `funcs`, in id order: whether running it can
/// latch a fault ([`Instr::can_fault`]). A function calls only functions
/// with smaller ids, so one pass in id order settles each.
pub(crate) fn funcs_can_fault<'a>(funcs: impl IntoIterator<Item = &'a TapeProgram>) -> Vec<bool> {
    let mut can = Vec::new();
    for f in funcs {
        let c = f.can_fault_with(&can);
        can.push(c);
    }
    can
}

impl TapeProgram {
    /// Whether running this program can latch a fault, `funcs_fault` saying
    /// per function it calls whether that function can.
    pub(crate) fn can_fault_with(&self, funcs_fault: &[bool]) -> bool {
        self.instrs
            .iter()
            .any(|i| i.can_fault(&self.tables.calls, funcs_fault))
    }

    /// Whether running this program can latch a fault.
    pub(crate) fn can_fault(&self) -> bool {
        self.can_fault_with(&funcs_can_fault(self.funcs.iter().map(|f| &**f)))
    }

    /// The nonempty state blocks the program may read, as (offset, length).
    pub(in crate::simulate_array) fn state_read_blocks(
        &self,
    ) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.state_vars
            .iter()
            .filter(|sv| sv.read)
            .filter_map(|sv| {
                let len = sv.shape.iter().product();
                (len != 0).then_some((sv.flat_offset, len))
            })
    }

    /// Sorted ranges [start, end) the program may write in its derivative
    /// layout, including conditional writes.
    pub(in crate::simulate_array) fn derivative_write_ranges(&self) -> &[(usize, usize)] {
        self.prepared().dy.written_ranges()
    }

    /// The executor's analyses of this program ([`super::prepared`]), built
    /// on first use. Only a finished program is asked: an execution context
    /// holds it behind an `Arc`, so nothing rewrites it afterwards.
    pub(in crate::simulate_array::tape) fn prepared(&self) -> &super::prepared::Prepared {
        self.prepared
            .get_or_init(|| super::prepared::Prepared::of(self))
    }

    /// The tables [`Instr::for_each_read`] and [`Instr::for_each_def`] read.
    pub(crate) fn slot_tables(&self) -> SlotTables<'_> {
        SlotTables {
            dy_writes: &self.tables.dy_writes,
            fused: &self.fused,
            assemblies: &self.tables.assemblies,
            sweeps: &self.tables.sweeps,
            scalar_reads: &self.tables.scalar_reads,
            data_gathers: &self.tables.data_gathers,
            lanes: &self.lanes,
            fault_scans: &self.tables.fault_scans,
            calls: &self.tables.calls,
        }
    }

    /// The instructions and, mutably beside them, the tables
    /// [`Instr::for_each_read_mut`] renames through.
    pub(crate) fn instrs_and_tables_mut(&mut self) -> (&mut [Instr], SlotTablesMut<'_>) {
        (
            &mut self.instrs,
            SlotTablesMut {
                dy_writes: &mut self.tables.dy_writes,
                fused: &mut self.fused,
                assemblies: &mut self.tables.assemblies,
                sweeps: &mut self.tables.sweeps,
                scalar_reads: &mut self.tables.scalar_reads,
                data_gathers: &mut self.tables.data_gathers,
                lanes: &mut self.lanes,
                fault_scans: &mut self.tables.fault_scans,
                calls: &mut self.tables.calls,
            },
        )
    }

    /// The tables [`Instr::for_each_read_mut`] renames through.
    pub(crate) fn tables_mut(&mut self) -> SlotTablesMut<'_> {
        self.instrs_and_tables_mut().1
    }

    /// Which counted part of the program instruction `pc` lies in: the
    /// CONST section, the SEGMENT section, the CONTINUOUS instructions a
    /// derivative call runs ([`TapeProgram::n_rhs`]), or the rest.
    fn part_of(&self, pc: usize) -> usize {
        match self.section_of(pc) {
            Cadence::Const => 0,
            Cadence::Segment => 1,
            Cadence::Continuous => {
                let cont = (self.n_const + self.n_segment) as usize;
                if pc < cont + self.n_rhs as usize {
                    2
                } else {
                    3
                }
            }
        }
    }

    /// Replace each instruction range of `edits` with its new instructions,
    /// keeping `instrs`, `provenance`, the optional `precision` and the
    /// counters `n_const`, `n_segment` and `n_rhs` in step. The ranges are
    /// ascending, disjoint and non-empty, and none spans a section or the
    /// end of the derivative part; a range's new instructions (any number,
    /// none to delete it) land in the part the range stood in. Each new
    /// instruction is tagged with the old position whose provenance and
    /// precision it takes.
    pub(crate) fn splice(
        &mut self,
        edits: impl IntoIterator<Item = (std::ops::Range<usize>, Vec<(Instr, usize)>)>,
    ) {
        // Positions move: a batch table made before is void.
        self.call_batches.clear();
        let old = std::mem::take(&mut self.instrs);
        let old_prov = std::mem::take(&mut self.provenance);
        let old_prec = std::mem::take(&mut self.precision);
        let tagged = !old_prec.is_empty();
        let n = old.len();
        let mut instrs: Vec<Instr> = Vec::with_capacity(n);
        let mut prov: Vec<u32> = Vec::with_capacity(n);
        let mut prec = Vec::with_capacity(if tagged { n } else { 0 });
        let mut counts = [0u32; 4];
        let mut edits = edits.into_iter().peekable();
        let mut old = old.into_iter().enumerate();
        while let Some((pc, ins)) = old.next() {
            // The old counters stay in place until the end.
            let part = self.part_of(pc);
            let body = match edits.peek() {
                Some((range, _)) if range.start == pc => {
                    let (range, body) = edits.next().expect("peeked");
                    debug_assert!(
                        !range.is_empty(),
                        "an edit replaces at least one instruction"
                    );
                    debug_assert_eq!(
                        self.part_of(range.end - 1),
                        part,
                        "an edit stays inside one part of the program"
                    );
                    for _ in pc + 1..range.end {
                        old.next();
                    }
                    body
                }
                _ => vec![(ins, pc)],
            };
            for (ins, from) in body {
                instrs.push(ins);
                prov.push(old_prov[from]);
                if tagged {
                    prec.push(old_prec[from]);
                }
                counts[part] += 1;
            }
        }
        debug_assert!(edits.next().is_none(), "every edit lies inside the program");
        self.instrs = instrs;
        self.provenance = prov;
        self.precision = prec;
        self.n_const = counts[0];
        self.n_segment = counts[1];
        self.n_rhs = counts[2];
    }

    /// The `[start, end)` instruction range of a section.
    pub(crate) fn section_range(&self, c: Cadence) -> std::ops::Range<usize> {
        let nc = self.n_const as usize;
        let ns = self.n_segment as usize;
        match c {
            Cadence::Const => 0..nc,
            Cadence::Segment => nc..nc + ns,
            Cadence::Continuous => nc + ns..self.instrs.len(),
        }
    }

    /// Per instruction: whether it sits inside a conditional region (a
    /// `JmpIfZero` branch) or a recurrence body (a `Sweep`'s), which a call
    /// may skip or repeat. The region's header itself is not inside it.
    pub(crate) fn guarded_positions(&self) -> Vec<bool> {
        let mut guarded = vec![false; self.instrs.len()];
        let tables = self.slot_tables();
        for (pc, ins) in self.instrs.iter().enumerate() {
            let len = ins.region_len(&tables);
            let end = (pc + 1 + len).min(guarded.len());
            guarded[pc + 1..end].fill(true);
        }
        guarded
    }

    /// Section an instruction index belongs to.
    pub(crate) fn section_of(&self, i: usize) -> Cadence {
        if i < self.n_const as usize {
            Cadence::Const
        } else if i < (self.n_const + self.n_segment) as usize {
            Cadence::Segment
        } else {
            Cadence::Continuous
        }
    }
}
