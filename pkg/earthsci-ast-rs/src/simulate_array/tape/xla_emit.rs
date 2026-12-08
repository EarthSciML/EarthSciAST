//! Step 5 (phase 2): emit the tape IR as an **XLA computation**.
//!
//! This is the Rust half of the compiled-backend plan
//! (`tests/conformance/compiled_rhs/README.md`). It walks a [`TapeProgram`]
//! once and builds, through the `xla` crate's `XlaBuilder`, a single program
//!
//! ```text
//! rhs(u: f64[N], p: f64[M], t: f64[]) -> du: f64[N]
//! ```
//!
//! A program that reads the forcing buffer ([`Instr::LoadForcing`]) takes a
//! fourth parameter, `f: f64[F]`: every forcing it loads, row-major, one after
//! another ([`ForcingFeed`] says where each one sits and packs it).
//!
//! that reproduces what [`super::exec`] / `super::refexec` compute for the
//! same inputs — numerically, within the tier's tolerance classes, never bit
//! for bit (XLA's `exp`/`log`/`pow` are not Rust's libm).
//!
//! ## Hard error, never a fallback
//!
//! A model whose tape declined a rule (there is then no program at all; see
//! [`DeclinedTape`]), or whose program carries ANY instruction this emitter
//! cannot lower, is a **compile error** naming the rule and the reason
//! ([`XlaEmitError`]). There is no mixed execution and no interpreter arm: the
//! adapter turns the error into the tier's `refused` outcome and moves on to
//! the next fixture. This is the ruling of 2026-09-13 made mechanical.
//!
//! ## Layout conventions this file has to honour
//!
//! * **A slot's array value is ROW-MAJOR over `SlotDesc::shape`**, the same
//!   convention `refexec`'s `ArrayD` values use. Scalars are rank-0.
//! * **The flat state vector `u` and `dy` are COLUMN-MAJOR per variable
//!   block.** The emitter asks for the tape's state-layout alignment
//!   ([`super::layout`]), the same pass the native executor runs: when it
//!   applies ([`TapeProgram::col_major`]) every box of the program is stored
//!   axis-reversed, so a column-major block of `u` IS the row-major slot over
//!   the reversed box. A state view is then a reshape and a `du` block a
//!   flatten — bitcasts, with no transpose for XLA to fuse into its
//!   consumers as a strided read. Forcings are packed reversed on the host for
//!   the same reason. When the pass declines (an instruction with no reversed
//!   meaning, or a model whose state is all order-free) the program stays in
//!   logical order, and a state view is the column-major block reshaped to the
//!   REVERSED shape and transposed, with the inverse transpose per `du` block.
//!   [`Emitter::layout_box`] is the one place that turns a logical box into
//!   the program's.
//!
//! ## Cadence
//!
//! CONST, SEGMENT and CONTINUOUS are all emitted into the ONE program, in
//! program order. That recomputes the parameter-invariant prefix on every
//! call, which the slab executor hoists. Hoisting it here — emitting the
//! CONST/SEGMENT prefix as a separate computation whose outputs are extra
//! parameters of the continuous one, or letting XLA constant-fold it behind a
//! donated buffer — is a later optimization, deliberately not done in this
//! phase: it changes nothing about the numbers and everything about the
//! amount of machinery under test.
//!
//! ## Fusion
//!
//! The emitter is built over the UNFUSED tape: [`emit_rhs`] calls
//! `build_tape_opts(.., None)`, so [`Instr::Fused`] never reaches the match.
//! A fused group is a scalar micro-program over a register file — precisely
//! the shape XLA's own fusion wants to choose for itself.
//!
//! ## Reductions are numerically, not bitwise, equal
//!
//! [`Instr::Reduce`] carries a load-bearing visiting order — row-major over
//! the contraction box, which IS the per-cell oracle's odometer — because
//! floating-point `+` is not associative. XLA's `reduce` does NOT pin the
//! association: the backend is free to split the fold into lanes and combine
//! them in any order. So a compiled reduction is bit-identical to the
//! interpreter only by luck, and this emitter does not claim otherwise. The
//! tier's `reduction` tolerance class (rtol 1e-11, atol scaled by the probe's
//! largest magnitude) is what that lowering is measured against, and it was
//! written for exactly this kind of summation-order difference.
//!
//! ## When the tape grows
//!
//! The instruction match ends in a catch-all arm that REFUSES with a message
//! saying the tape grew and this emitter has to follow. New instruction kinds
//! (array constants, carried observed shapes, rank-0 reductions) therefore
//! surface as named refusals rather than as wrong numbers. That arm is where
//! they plug in.

use super::super::{ArrayCompiled, BinCode, UnCode, VarShape};
use super::ir::*;
use ndarray::ArrayD;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::Rc;
use xla::{ArrayElement, ElementType, PrimitiveType, XlaBuilder, XlaComputation, XlaOp};

/// Why a recurrence sweep ([`Instr::Sweep`]) is refused: the emitter lowers
/// neither the ordered per-cell loop nor a channel for the causal self-read's
/// fail-closed fault, and CONFORMANCE_SPEC §5.19.3b wants a route that cannot
/// agree to decline loudly rather than return a number.
/// The window length from which an [`Instr::Count`] over compile-time keys
/// is lowered as a bisection ([`Emitter::count_search`]) rather than as one
/// comparison per key.
const COUNT_SEARCH_MIN: usize = 64;

/// The most terms one `reduce` folds along a MAJOR axis
/// ([`Emitter::emit_major_reduce`]); a longer axis is folded as chunks of at
/// most this many, combined in order.
const MAJOR_REDUCE_CHUNK: usize = 6;

const RECURRENCE_REFUSAL: &str = "a causal self-reference (recurrence, esm-spec §4.3.1.1) is a \
     sequential sweep whose self-read fails closed at run time; this emitter lowers neither \
     the ordered per-cell loop nor a channel for that fault, so the model is refused \
     (CONFORMANCE_SPEC §5.19.3b)";

/// A model the emitter refuses to lower.
///
/// `rule` names the tape rule (or the pseudo-rule `<program>` for a
/// whole-program property) and `reason` says what could not be lowered. The
/// conformance adapter copies both straight into the tier's `refused` entry,
/// which is why they are separate fields rather than one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XlaEmitError {
    /// The rule whose lowering failed, or `<program>`.
    pub rule: String,
    /// Why it could not be lowered.
    pub reason: String,
}

impl XlaEmitError {
    pub fn new(rule: impl Into<String>, reason: impl Into<String>) -> Self {
        XlaEmitError {
            rule: rule.into(),
            reason: reason.into(),
        }
    }
}

impl fmt::Display for XlaEmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "rule {}: {}", self.rule, self.reason)
    }
}

impl std::error::Error for XlaEmitError {}

/// Row-major strides (elements) of `shape` — the layout every slot value has.
fn rm_strides(shape: &[usize]) -> Vec<i64> {
    let mut st = vec![0i64; shape.len()];
    let mut acc = 1i64;
    for d in (0..shape.len()).rev() {
        st[d] = acc;
        acc *= shape[d] as i64;
    }
    st
}

/// A lowered right-hand side: the computation plus the shapes its caller has
/// to feed it.
pub struct EmittedRhs {
    computation: XlaComputation,
    n_states: usize,
    params_len: usize,
    n_instrs: usize,
    opcode_counts: Vec<(&'static str, usize)>,
    forcing: Option<ForcingFeed>,
    io: Option<SubsetIo>,
}

/// The state blocks a program emitted in subset form reads and writes
/// (`(flat offset, length)` in the model's flat layout).
///
/// In subset form the program's parameters are `p`, `t`, then `f` when it
/// loads a forcing, then ONE parameter per state block it reads, in
/// `inputs` order, each that block of `u` as it sits in `u` (column-major).
/// Its output is the blocks of `du` it writes, in `outputs` order and the
/// same layout, followed by any runtime-check values; every other block of
/// `du` is zero. A program that reads or writes a few of a large model's
/// variables then moves only those across the call.
#[derive(Debug, Clone, Default)]
pub struct SubsetIo {
    pub inputs: Vec<(usize, usize)>,
    pub outputs: Vec<(usize, usize)>,
}

/// Where the forcing parameter `f` of a program that reads the forcing buffer
/// comes from, and how it is laid out.
///
/// Each entry is one forcing the program loads, at its offset in `f`, in the
/// order the program first loads them. [`Self::pack`] fills `f` from the
/// model's live buffer with exactly the tape's load semantics, faults
/// included, so a missing entry fails the solve with the interpreter's own
/// error rather than as a device failure.
pub struct ForcingFeed {
    buffer: Rc<RefCell<HashMap<String, ArrayD<f64>>>>,
    declared: HashSet<String>,
    layout: Vec<(ForcingRef, usize)>,
    len: usize,
    /// The program is stored axis-reversed ([`TapeProgram::col_major`]): each
    /// forcing goes into `f` in its reversed box's row-major order, which is
    /// the column-major order of its logical box.
    col_major: bool,
}

impl ForcingFeed {
    /// Length of `f` (at least one element, like `p`).
    pub fn len(&self) -> usize {
        self.len.max(1)
    }

    /// Always false: `f` is never zero-length (see [`Self::len`]).
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Each forcing the program loads and its offset in `f`, in `f` order.
    pub(crate) fn layout(&self) -> &[(ForcingRef, usize)] {
        &self.layout
    }

    /// Whether each forcing goes into `f` column-major (the program is
    /// stored axis-reversed) rather than row-major.
    pub(crate) fn col_major(&self) -> bool {
        self.col_major
    }

    /// `f` as the buffer stands now.
    pub fn pack(&self) -> Vec<f64> {
        let mut f = vec![0.0f64; self.len()];
        let buffer = self.buffer.borrow();
        for (fr, off) in &self.layout {
            let n = super::exec::forcing_len(fr);
            super::exec::load_forcing(
                fr,
                &buffer,
                &self.declared,
                self.col_major,
                &mut f[*off..*off + n],
            );
        }
        f
    }
}

impl EmittedRhs {
    /// The `rhs(u, p, t) -> du` computation.
    pub fn computation(&self) -> &XlaComputation {
        &self.computation
    }
    /// Length of the flat state vector `u` and of the result `du`.
    pub fn n_states(&self) -> usize {
        self.n_states
    }
    /// Length of the `p` buffer the compiled program expects, which is
    /// `max(tape params, 1)`: a model with no parameters still gets a
    /// one-element dummy, because a zero-element PJRT buffer is an awkward
    /// thing to build on every call for no gain. A caller with fewer values
    /// than this zero-fills the rest (`CompiledRhs::eval` does).
    pub fn params_len(&self) -> usize {
        self.params_len
    }
    /// Tape instruction count that was lowered (diagnostics only).
    pub fn n_instrs(&self) -> usize {
        self.n_instrs
    }
    /// How many instructions of each opcode the lowered tape carried
    /// (diagnostics only), in first-seen program order.
    pub fn opcode_counts(&self) -> &[(&'static str, usize)] {
        &self.opcode_counts
    }
    /// The forcing parameter's feed, for a program that reads the forcing
    /// buffer; `None` for the three-parameter form.
    pub fn forcing(&self) -> Option<&ForcingFeed> {
        self.forcing.as_ref()
    }
    /// The subset-form inputs and outputs ([`SubsetIo`]); `None` for the
    /// whole-state `rhs(u, p, t)` form.
    pub fn io(&self) -> Option<&SubsetIo> {
        self.io.as_ref()
    }
    /// Take the forcing feed, for the runtime that will own it.
    pub fn take_forcing(&mut self) -> Option<ForcingFeed> {
        self.forcing.take()
    }
    /// HLO text of the computation, for a debug dump. NEVER a gate: the tier
    /// compares numbers, never programs.
    pub fn hlo_text(&self) -> Result<String, XlaEmitError> {
        self.computation
            .proto()
            .to_string()
            .map_err(|e| XlaEmitError::new("<program>", format!("HLO dump failed: {e}")))
    }
}

/// Build this model's tape (fusion OFF) and emit it as an XLA computation.
///
/// The single entry point outside this module. Everything the emitter needs
/// beyond the tape — the flat state layout, the parameter count, the working
/// precision — it reads off `compiled`.
pub fn emit_rhs(compiled: &ArrayCompiled) -> Result<EmittedRhs, XlaEmitError> {
    // Evaluate under the model's own captured precision, exactly as
    // `debug_eval_rhs` does: the tape lowering consults it.
    let _guard = compiled.precision.enter();
    if compiled.precision.is_f32() {
        return Err(XlaEmitError::new(
            "<program>",
            "document working precision is Float32; this emitter lowers the \
             Float64 kernel tables only (the tier's precision-changing \
             fixtures are excluded, CONFORMANCE_SPEC §5.38.4)",
        ));
    }
    if crate::precision::has_variable_overrides() {
        return Err(XlaEmitError::new(
            "<program>",
            "document carries per-variable element types (esm-spec §11.3.1); \
             the tape itself is disabled for such documents",
        ));
    }
    // `None` = the fusion pass off. The emitter is defined over the unfused
    // instruction set; see the module docs.
    // Aligned: the program's boxes are axis-reversed whenever the pass
    // applies, so the state and `du` blocks need no transpose (module docs).
    let (prog, _report) = compiled.build_tape_layout(&std::collections::HashSet::new(), None, true);
    match prog {
        Ok(prog) => emit_program(&prog, compiled),
        Err(declined) => {
            let (rule, reason) = declined
                .declined_rules()
                .into_iter()
                .next()
                .expect("a declined tape names at least one rule");
            Err(XlaEmitError::new(
                rule,
                format!(
                    "rule is not on the tape (the lowering bailed: {reason}); a \
                     compiled program cannot re-enter the interpreter, so the whole \
                     model is refused"
                ),
            ))
        }
    }
}

/// Emit an already-built program. Split out so a test can drive a program it
/// built itself.
pub(crate) fn emit_program(
    prog: &TapeProgram,
    compiled: &ArrayCompiled,
) -> Result<EmittedRhs, XlaEmitError> {
    emit_program_opts(prog, compiled, false, false).map(|(e, _)| e)
}

/// [`emit_rhs`] for a caller that checks the program's fail-closed faults on
/// the host after every call ([`RuntimeCheck`]): a computed-subscript gather
/// that can fault, and a fault scan, outside every branch, are then emitted
/// rather than refused, and the program's one output is `du` followed by the
/// values each check reads. `discrete_forcing` is the tape's discrete-forcing
/// set, as `ArrayCompiled::strict_tape` takes it.
pub(crate) fn emit_rhs_checked(
    compiled: &ArrayCompiled,
    discrete_forcing: &HashSet<String>,
) -> Result<(EmittedRhs, Vec<RuntimeCheck>), XlaEmitError> {
    let _guard = compiled.precision.enter();
    if compiled.precision.is_f32() || crate::precision::has_variable_overrides() {
        return Err(XlaEmitError::new(
            "<program>",
            "this emitter lowers Float64 documents without per-variable element types only",
        ));
    }
    let (prog, _report) = compiled.build_tape_layout(discrete_forcing, None, true);
    match prog {
        Ok(prog) => emit_program_opts(&prog, compiled, true, true),
        Err(declined) => {
            let (rule, reason) = declined
                .declined_rules()
                .into_iter()
                .next()
                .expect("a declined tape names at least one rule");
            Err(XlaEmitError::new(
                rule,
                format!("rule is not on the tape (the lowering bailed: {reason})"),
            ))
        }
    }
}

/// A fail-closed fault the compiled program cannot raise, checked on the host
/// after each call from values the program returns beside `du`: exactly the
/// check the tape makes ([`DataGatherSpec::at`], [`FaultScanSpec::first`]).
pub(crate) struct RuntimeCheck {
    rule: String,
    what: FaultCheckKind,
    /// The length of each value the check reads, in output order.
    lens: Vec<usize>,
    /// The values are stored axis-reversed ([`TapeProgram::col_major`]).
    col_major: bool,
}

impl RuntimeCheck {
    /// Elements of the program's output this check reads.
    pub(crate) fn len(&self) -> usize {
        self.lens.iter().sum()
    }

    /// The rule the check belongs to.
    pub(crate) fn rule(&self) -> &str {
        &self.rule
    }

    /// The first fault the values `out` (this check's slice of the output)
    /// raise, as the tape's message.
    pub(crate) fn first_fault(&self, out: &[f64]) -> Option<String> {
        let mut vals: Vec<&[f64]> = Vec::with_capacity(self.lens.len());
        let mut at = 0;
        for &n in &self.lens {
            vals.push(&out[at..at + n]);
            at += n;
        }
        match &self.what {
            FaultCheckKind::Gather(spec) => {
                let n_out = vals.first().map_or(0, |s| s.len());
                (0..n_out).find_map(|e| match spec.at(|d| vals[d][e]) {
                    DataAt::Fault { d, raw } => Some(spec.fault_message(d, raw)),
                    _ => None,
                })
            }
            FaultCheckKind::Scan { spec, faults, ops } => spec
                .first(faults, |op, cell| {
                    if let Operand::Lit(v) = op {
                        return *v;
                    }
                    let i = ops
                        .iter()
                        .position(|o| o == op)
                        .expect("every operand a fault scan reads was evaluated");
                    match cell {
                        Some((shape, c)) => vals[i][super::ir::slab_flat(shape, c, self.col_major)],
                        None => vals[i][0],
                    }
                })
                .map(|(_, msg)| msg),
        }
    }
}

fn emit_program_opts(
    prog: &TapeProgram,
    compiled: &ArrayCompiled,
    checked: bool,
    subset: bool,
) -> Result<(EmittedRhs, Vec<RuntimeCheck>), XlaEmitError> {
    let hoisted = hoist(prog, compiled)?;
    let builder = XlaBuilder::new("earthsci_rhs");
    let mut em = Emitter::new_opts(&builder, prog, compiled, subset)?;
    if let Some(h) = hoisted {
        em.define_hoisted(&h)?;
    }
    let checks: FaultChecks = Rc::new(RefCell::new(Vec::new()));
    if checked {
        em.fault_checks = Some(Rc::clone(&checks));
    }
    let du = em.run()?;
    em.fault_checks = None;
    let mut runtime = Vec::new();
    let du = {
        let checks = checks.take();
        if checks.is_empty() {
            du
        } else {
            let mut pieces: Vec<XlaOp> = Vec::new();
            for check in checks {
                let mut lens = Vec::with_capacity(check.vals.len());
                for v in &check.vals {
                    let n: usize = em.dims(v)?.iter().product::<usize>();
                    pieces.push(em.wrap(v.reshape(&[n as i64]), "runtime check: flatten")?);
                    lens.push(n);
                }
                runtime.push(RuntimeCheck {
                    rule: check.rule,
                    what: check.what,
                    lens,
                    col_major: prog.col_major,
                });
            }
            em.wrap(du.concat_in_dim(&pieces, 0), "runtime check: concatenate")?
        }
    };
    let forcing = em.forcing_param.take().map(|_| ForcingFeed {
        buffer: Rc::clone(&compiled.forcing),
        declared: compiled.declared_names.clone(),
        layout: em.forcing_layout.clone(),
        len: em.forcing_len,
        col_major: prog.col_major,
    });
    let computation = du
        .build()
        .map_err(|e| XlaEmitError::new("<program>", format!("XlaBuilder::build failed: {e}")))?;
    Ok((
        EmittedRhs {
            computation,
            n_states: compiled.n_states,
            // The DECLARED buffer length, which is what a caller has to feed:
            // `Emitter::new` widens a zero-parameter model to `f64[1]`.
            params_len: prog.params_len.max(1),
            n_instrs: prog.instrs.len(),
            opcode_counts: opcode_counts(prog),
            forcing,
            io: em.lazy.as_ref().map(|l| SubsetIo {
                inputs: l.borrow().inputs.clone(),
                outputs: em.outputs.clone(),
            }),
        },
        runtime,
    ))
}

/// Instructions per opcode, in first-seen program order.
fn opcode_counts(prog: &TapeProgram) -> Vec<(&'static str, usize)> {
    let mut counts: Vec<(&'static str, usize)> = Vec::new();
    for i in &prog.instrs {
        let op = i.opcode();
        match counts.iter_mut().find(|(o, _)| *o == op) {
            Some((_, n)) => *n += 1,
            None => counts.push((op, 1)),
        }
    }
    counts
}

// ---------------------------------------------------------------------------
// Constant hoisting.
// ---------------------------------------------------------------------------

/// Elements the hoistable instructions write, at and above which they are
/// evaluated once ahead of the program rather than on every call.
const HOIST_MIN_ELEMENTS: usize = 4096;

/// Which slots hold compile-time constants: defined once, outside every
/// branch, by an instruction of a pure kind whose every input is a literal or
/// another constant slot. No state, parameter, time or forcing reaches one.
fn constant_slots(prog: &TapeProgram) -> Vec<bool> {
    constant_slots_in(prog, false)
}

/// [`constant_slots`], with a function program's arguments (its state
/// variables and parameters) counted as constants when `args_const`: what
/// the function computes when every argument its call passes is one. A
/// [`Instr::Call`] is a constant when its arguments are and the result of
/// the function so seeded is.
fn constant_slots_in(prog: &TapeProgram, args_const: bool) -> Vec<bool> {
    let args_const = args_const && prog.is_function;
    let n = prog.tables.slots.len();
    let tables = prog.slot_tables();
    let mut defs = vec![0u32; n];
    for ins in &prog.instrs {
        ins.for_each_def(&tables, |s| defs[s as usize] += 1);
    }
    let mut in_branch = vec![false; prog.instrs.len()];
    for (pc, ins) in prog.instrs.iter().enumerate() {
        if let Instr::JmpIfZero {
            n_true, n_false, ..
        } = ins
        {
            let end = (pc + 1 + *n_true as usize + *n_false as usize).min(prog.instrs.len());
            in_branch[pc + 1..end].iter_mut().for_each(|f| *f = true);
        }
    }
    let mut k = vec![false; n];
    for (pc, ins) in prog.instrs.iter().enumerate() {
        let Some(out) = ins.out() else { continue };
        if in_branch[pc] || defs[out as usize] != 1 {
            continue;
        }
        let constant = {
            let op = |o: &Operand| match o {
                Operand::Lit(_) => true,
                Operand::Slot(s) => k[*s as usize],
                Operand::State(_) | Operand::Param(_) => args_const,
                Operand::Time => false,
            };
            let src = |s: &SrcRef| match s {
                SrcRef::Slot(id) => k[*id as usize],
                SrcRef::State(_) => args_const,
            };
            match ins {
                Instr::ConstArray { .. } | Instr::Ramp { .. } => true,
                Instr::Bin { a, b, .. } => op(a) && op(b),
                Instr::Un { a, .. }
                | Instr::Neg { a, .. }
                | Instr::Fill { v: a, .. }
                | Instr::Copy { a, .. } => op(a),
                Instr::Select { cond, a, b, .. } => op(cond) && op(a) && op(b),
                Instr::Gather { src: s, .. }
                | Instr::LoadElem { src: s, .. }
                | Instr::Reduce { src: s, .. }
                | Instr::Scan { src: s, .. }
                | Instr::TableGather { src: s, .. }
                | Instr::Reshape { src: s, .. } => src(s),
                Instr::Count { axis, x, .. } => src(axis) && op(x),
                Instr::IndexGather { src: s, idx, .. } => src(s) && op(idx),
                Instr::DataGather { src: s, spec, .. } => {
                    src(s) && prog.tables.data_gathers[*spec as usize].subs.iter().all(op)
                }
                Instr::SegReduce { src: s, mask, .. } => {
                    k[*s as usize] && mask.is_none_or(|m| k[m as usize])
                }
                Instr::Region { base, src: s, .. } => k[*base as usize] && op(s),
                Instr::Call { call, .. } => {
                    let spec = &prog.tables.calls[*call as usize];
                    let f = &prog.funcs[spec.func as usize];
                    spec.arrays.iter().all(src)
                        && spec.scalars.iter().all(op)
                        && f.exports
                            .first()
                            .is_some_and(|(_, r)| constant_slots_in(f, true)[*r as usize])
                }
                _ => false,
            }
        };
        if constant {
            k[out as usize] = true;
        }
    }
    k
}

/// The phrase every refusal of a fault raised on every call carries, so that
/// one found while hoisting a called function propagates as that refusal.
const FAULTS_ON_EVERY_CALL: &str = "raises a fail-closed evaluation fault on every call";

/// A faulting computed-subscript gather [`hoist`] emitted as a constant: its
/// spec and its subscripts over its box, which the host checks as
/// [`DataGatherSpec::at`] checks them.
struct FaultCheck {
    rule: String,
    what: FaultCheckKind,
    /// The values the host reads, each flattened row-major.
    vals: Vec<XlaOp>,
}

enum FaultCheckKind {
    /// A faulting computed-subscript gather: `vals` are its subscripts over
    /// its box.
    Gather(Box<DataGatherSpec>),
    /// A [`Instr::FaultScan`]: `vals` are the values of `ops`, every operand
    /// its candidates read, resolved as [`FaultScanSpec::first`] reads them.
    Scan {
        spec: FaultScanSpec,
        faults: Vec<String>,
        ops: Vec<Operand>,
    },
}

type FaultChecks = Rc<RefCell<Vec<FaultCheck>>>;

/// The axes a row-major array over `dims` varies along, and its values on
/// them: element-wise (bitwise) equal to its first slice along every other
/// axis. Small arrays are left whole.
fn narrow_constant(values: &[f64], dims: &[usize]) -> (Vec<f64>, Vec<usize>) {
    let all: Vec<usize> = (0..dims.len()).collect();
    if dims.len() < 2 || values.len() < 4096 || values.len() != dims.iter().product::<usize>() {
        return (Vec::new(), all);
    }
    let mut strides = vec![1usize; dims.len()];
    for k in (0..dims.len() - 1).rev() {
        strides[k] = strides[k + 1] * dims[k + 1];
    }
    let invariant = |k: usize| -> bool {
        if dims[k] == 1 {
            return true;
        }
        let (n, st) = (dims[k], strides[k]);
        values.iter().enumerate().all(|(i, v)| {
            let ik = (i / st) % n;
            ik == 0 || v.to_bits() == values[i - ik * st].to_bits()
        })
    };
    let keep: Vec<usize> = all.iter().copied().filter(|&k| !invariant(k)).collect();
    if keep.len() == dims.len() {
        return (Vec::new(), all);
    }
    let nat: usize = keep.iter().map(|&k| dims[k]).product();
    let mut natural = Vec::with_capacity(nat);
    let mut idx = vec![0usize; keep.len()];
    for _ in 0..nat {
        let off: usize = keep.iter().zip(&idx).map(|(&k, &i)| i * strides[k]).sum();
        natural.push(values[off]);
        for j in (0..idx.len()).rev() {
            idx[j] += 1;
            if idx[j] < dims[keep[j]] {
                break;
            }
            idx[j] = 0;
        }
    }
    (natural, keep)
}

/// What [`hoist`] evaluated: which slots are constants, and the values of
/// those the rest of the program reads.
#[derive(Clone)]
struct Hoisted {
    slots: Vec<bool>,
    values: Vec<(SlotId, Vec<f64>)>,
}

/// Evaluate the program's compile-time constants once, ahead of it.
///
/// The emitted program recomputes its whole CONST section on every call (the
/// module docs' cadence note). When that section holds real work — a table
/// read at literal subscripts — it is emitted on its own, run once with the same
/// emitter arms, and its results enter the program as literals: the same
/// numbers, computed once. A computed-subscript gather that can fault, which
/// the program could not report, is resolved here too: its subscripts are
/// evaluated with the rest and checked on the host exactly as
/// [`DataGatherSpec::at`] checks them — a fault there is a fault on every
/// call, and the model is refused with it; otherwise the gather is a
/// constant like any other.
///
/// `None` when there is too little constant work to pay for the extra
/// compile and nothing that can fault, or when the constant section does not
/// emit on its own (the program then emits as before and reports whatever it
/// refuses itself).
fn hoist(prog: &TapeProgram, compiled: &ArrayCompiled) -> R<Option<Hoisted>> {
    let k = constant_slots(prog);
    let is_const = |ins: &Instr| ins.out().is_some_and(|o| k[o as usize]);
    let mut work = 0usize;
    let mut faulting = Vec::new();
    for (pc, ins) in prog.instrs.iter().enumerate() {
        if !is_const(ins) {
            continue;
        }
        match ins {
            Instr::ConstArray { .. } | Instr::Ramp { .. } | Instr::Fill { .. } => {}
            Instr::DataGather { faults: true, .. } => faulting.push(pc),
            // A constant call may hold a faulting gather; it is checked
            // through `fault_checks` like one of the program's own.
            Instr::Call { .. } => faulting.push(pc),
            _ => {
                let o = ins.out().expect("a constant instruction defines a slot");
                work += prog.tables.slots[o as usize]
                    .shape
                    .iter()
                    .product::<usize>();
            }
        }
    }
    if faulting.is_empty() && work < HOIST_MIN_ELEMENTS {
        return Ok(None);
    }
    let tables = prog.slot_tables();
    let mut frontier: Vec<SlotId> = Vec::new();
    for ins in &prog.instrs {
        if !is_const(ins) {
            ins.for_each_read(&tables, |s| {
                if k[s as usize] && !frontier.contains(&s) {
                    frontier.push(s);
                }
            });
        }
    }
    let rule_of = |pc: usize| {
        prog.provenance
            .get(pc)
            .and_then(|ord| prog.rules.get(*ord as usize))
            .map_or_else(|| "<program>".to_string(), |r| r.name.clone())
    };

    let b = XlaBuilder::new("earthsci_rhs_constants");
    let mut em = Emitter::new(&b, prog, compiled)?;
    let checks: FaultChecks = Rc::new(RefCell::new(Vec::new()));
    em.fault_checks = Some(Rc::clone(&checks));
    for (pc, ins) in prog.instrs.iter().enumerate() {
        if !is_const(ins) {
            continue;
        }
        em.cur_rule = rule_of(pc);
        match em.emit_one(pc) {
            Ok(()) => {}
            // A fault on every call, found while hoisting a called function.
            Err(e) if e.reason.contains(FAULTS_ON_EVERY_CALL) => return Err(e),
            Err(_) => return Ok(None),
        }
    }
    let checks = checks.take();
    // Everything the host needs, flattened into one vector: the frontier
    // slots, then each faulting gather's subscripts over its box.
    let mut pieces: Vec<XlaOp> = Vec::new();
    let mut lens: Vec<usize> = Vec::new();
    let mut flat = |em: &Emitter, v: &XlaOp| -> R<()> {
        let n: usize = em.dims(v)?.iter().product::<usize>();
        pieces.push(em.wrap(v.reshape(&[n as i64]), "hoist: flatten")?);
        lens.push(n);
        Ok(())
    };
    for &s in &frontier {
        let v = em.slots[s as usize]
            .clone()
            .ok_or_else(|| em.err(format!("hoisted slot {s} was not defined")))?;
        flat(&em, &v)?;
    }
    for check in &checks {
        for v in &check.vals {
            flat(&em, v)?;
        }
    }
    if pieces.is_empty() {
        return Ok(Some(Hoisted {
            slots: k,
            values: Vec::new(),
        }));
    }
    let all = if pieces.len() == 1 {
        pieces.pop().expect("one piece")
    } else {
        let rest: Vec<XlaOp> = pieces.split_off(1);
        em.wrap(pieces[0].concat_in_dim(&rest, 0), "hoist: concatenate")?
    };
    let Ok(comp) = all.build() else {
        return Ok(None);
    };
    let Ok(client) = crate::xla_runtime::client() else {
        return Ok(None);
    };
    let Ok(exe) = client.compile(&comp) else {
        return Ok(None);
    };
    let mut args = vec![
        xla::Literal::vec1(&vec![0.0f64; compiled.n_states]),
        xla::Literal::vec1(&vec![0.0f64; prog.params_len.max(1)]),
        xla::Literal::scalar(0.0f64),
    ];
    if em.forcing_param.is_some() {
        args.push(xla::Literal::vec1(&vec![0.0f64; em.forcing_len.max(1)]));
    }
    let total: usize = lens.iter().sum();
    let mut host = vec![0.0f64; total];
    let copied = exe.execute::<xla::Literal>(&args).ok().and_then(|r| {
        let buf = r.first()?.first()?;
        buf.copy_raw_to_host_sync(&mut host, 0).ok()
    });
    if copied.is_none() {
        return Ok(None);
    }

    let mut at = 0usize;
    let mut values = Vec::with_capacity(frontier.len());
    for (i, &s) in frontier.iter().enumerate() {
        values.push((s, host[at..at + lens[i]].to_vec()));
        at += lens[i];
    }
    let mut li = frontier.len();
    for check in &checks {
        let mut vals: Vec<&[f64]> = Vec::with_capacity(check.vals.len());
        for _ in &check.vals {
            vals.push(&host[at..at + lens[li]]);
            at += lens[li];
            li += 1;
        }
        let spec = match &check.what {
            FaultCheckKind::Gather(spec) => spec,
            FaultCheckKind::Scan { spec, faults, ops } => {
                let first = spec.first(faults, |op, cell| {
                    if let Operand::Lit(v) = op {
                        return *v;
                    }
                    let i = ops
                        .iter()
                        .position(|o| o == op)
                        .expect("every operand a fault scan reads was evaluated");
                    match cell {
                        Some((shape, c)) => vals[i][super::ir::slab_flat(shape, c, prog.col_major)],
                        None => vals[i][0],
                    }
                });
                if let Some((_, msg)) = first {
                    return Err(XlaEmitError::new(
                        check.rule.clone(),
                        format!(
                            "the program {FAULTS_ON_EVERY_CALL}, which a compiled program \
                             cannot report: {msg}"
                        ),
                    ));
                }
                continue;
            }
        };
        let subs = vals;
        let n_out = subs.first().map_or(0, |s| s.len());
        for e in 0..n_out {
            if let DataAt::Fault { d, raw } = spec.at(|d| subs[d][e]) {
                return Err(XlaEmitError::new(
                    check.rule.clone(),
                    format!(
                        "the program {FAULTS_ON_EVERY_CALL} (a computed-subscript gather \
                         over compile-time data), which a compiled program cannot report: {}",
                        spec.fault_message(d, raw)
                    ),
                ));
            }
        }
    }
    Ok(Some(Hoisted { slots: k, values }))
}

// ---------------------------------------------------------------------------
// The emitter.
// ---------------------------------------------------------------------------

type R<T> = Result<T, XlaEmitError>;

struct Emitter<'a> {
    b: &'a XlaBuilder,
    prog: &'a TapeProgram,
    /// `u`, `p`, `t` parameters.
    u: XlaOp,
    p: XlaOp,
    t: XlaOp,
    /// Per-slot SSA value; `None` until the defining instruction is emitted.
    slots: Vec<Option<XlaOp>>,
    /// Per `prog.state_vars` index: the state array as the tape reads it
    /// (row-major over its shape; rank 0 for a 0-d variable).
    state: Vec<XlaOp>,
    /// `dy` accumulator, one ROW-MAJOR block per state variable, in
    /// `var_order`. `None` = nothing written yet (stays zero).
    blocks: Vec<Option<XlaOp>>,
    /// State variables ordered by `flat_offset`, with their layout.
    var_order: Vec<(String, VarShape)>,
    /// Variable name → index into `var_order` / `blocks`.
    var_ix: HashMap<String, usize>,
    /// Rule name attached to whatever instruction is being lowered, for the
    /// error's `rule` field.
    cur_rule: String,
    /// The fourth parameter `f`, present when the program loads a forcing.
    forcing_param: Option<XlaOp>,
    /// Per `prog.forcings` index: its offset in `f`.
    forcing_offsets: Vec<Option<usize>>,
    /// The loaded forcings in `f` order, and `f`'s length.
    forcing_layout: Vec<(ForcingRef, usize)>,
    forcing_len: usize,
    /// Per slot: a compile-time constant [`hoist`] evaluated ahead of the
    /// program, so the instruction defining it is not emitted (the slots the
    /// rest of the program reads arrive as literals).
    hoisted: Vec<bool>,
    /// The model, which a called function's constant section is hoisted
    /// against ([`hoist`]).
    compiled: &'a ArrayCompiled,
    /// Per called function program (keyed by its address): what [`hoist`]
    /// evaluated of its constant section, computed once and shared by every
    /// call of it, nested calls included.
    func_hoists: Rc<RefCell<HashMap<usize, Option<Hoisted>>>>,
    /// Set only while [`hoist`] emits a constant section: a faulting gather
    /// is then emitted and its subscripts recorded for the host to check,
    /// instead of refused.
    fault_checks: Option<FaultChecks>,
    /// How many `JmpIfZero` arms enclose the instruction being lowered. A
    /// fault check is recorded only at depth 0: both arms of a branch are
    /// evaluated (`select`), so a check inside one could fire for the arm the
    /// tape never takes.
    branch_depth: usize,
    /// Subset form ([`SubsetIo`]): the state views made so far, one
    /// parameter per block read, created on its first read.
    lazy: Option<RefCell<LazyState>>,
    /// Subset form: the `du` blocks the root carries, in output order.
    outputs: Vec<(usize, usize)>,
    /// Hoisted constant slots whose every value is `+0.0`.
    zero_hoisted: HashSet<SlotId>,
}

/// The state blocks of a subset-form program, made as they are first read.
struct LazyState {
    views: Vec<Option<XlaOp>>,
    next_param: i64,
    inputs: Vec<(usize, usize)>,
}

impl<'a> Emitter<'a> {
    fn new(b: &'a XlaBuilder, prog: &'a TapeProgram, compiled: &'a ArrayCompiled) -> R<Self> {
        Self::new_opts(b, prog, compiled, false)
    }

    fn new_opts(
        b: &'a XlaBuilder,
        prog: &'a TapeProgram,
        compiled: &'a ArrayCompiled,
        subset: bool,
    ) -> R<Self> {
        let subset = subset && !prog.is_function;
        let n_states = compiled.n_states;
        let pm = prog.params_len.max(1);
        // Whole-state form: (u, p, t[, f]). Subset form: (p, t[, f], then
        // one parameter per state block read).
        let base: i64 = if subset { 0 } else { 1 };
        let u = if subset {
            None
        } else {
            Some(
                b.parameter(0, f64::TY, &[n_states as i64], "u")
                    .map_err(|e| XlaEmitError::new("<program>", format!("parameter u: {e}")))?,
            )
        };
        let p = b
            .parameter(base, f64::TY, &[pm as i64], "p")
            .map_err(|e| XlaEmitError::new("<program>", format!("parameter p: {e}")))?;
        let t = b
            .parameter(base + 1, f64::TY, &[], "t")
            .map_err(|e| XlaEmitError::new("<program>", format!("parameter t: {e}")))?;
        // Only a called function's sub-emitter and a test read `u`
        // directly; a subset-form program has no `u`, so `p` stands in.
        let u = u.unwrap_or_else(|| p.clone());

        // The flat layout is the model's, not the tape's: a variable the tape
        // never touches still owns its slice of `du`.
        let mut var_order: Vec<(String, VarShape)> = compiled
            .var_shapes
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        var_order.sort_by_key(|(_, v)| v.flat_offset);
        let mut next = 0usize;
        for (name, vs) in &var_order {
            if vs.flat_offset != next {
                return Err(XlaEmitError::new(
                    "<program>",
                    format!(
                        "flat state layout is not contiguous: variable {name} starts at \
                         {} but {next} was expected",
                        vs.flat_offset
                    ),
                ));
            }
            next += vs.shape.iter().product::<usize>().max(1);
        }
        if next != n_states {
            return Err(XlaEmitError::new(
                "<program>",
                format!("flat state layout covers {next} slots but the model declares {n_states}"),
            ));
        }
        let var_ix: HashMap<String, usize> = var_order
            .iter()
            .enumerate()
            .map(|(i, (n, _))| (n.clone(), i))
            .collect();

        // `f` holds only the forcings an instruction loads, in the order the
        // program first loads them.
        let mut forcing_offsets: Vec<Option<usize>> = vec![None; prog.forcings.len()];
        let mut forcing_layout: Vec<(ForcingRef, usize)> = Vec::new();
        let mut forcing_len = 0usize;
        for ins in &prog.instrs {
            if let Instr::LoadForcing { forcing, .. } = ins {
                let ix = *forcing as usize;
                if forcing_offsets[ix].is_none() {
                    let fr = prog.forcings[ix].clone();
                    forcing_offsets[ix] = Some(forcing_len);
                    forcing_len += super::exec::forcing_len(&fr);
                    forcing_layout.push((fr, forcing_offsets[ix].expect("just set")));
                }
            }
        }
        let forcing_param = if forcing_layout.is_empty() {
            None
        } else {
            Some(
                b.parameter(base + 2, f64::TY, &[forcing_len.max(1) as i64], "f")
                    .map_err(|e| XlaEmitError::new("<program>", format!("parameter f: {e}")))?,
            )
        };

        let mut em = Emitter {
            b,
            prog,
            u,
            p,
            t,
            slots: vec![None; prog.tables.slots.len()],
            state: Vec::new(),
            blocks: vec![None; var_order.len()],
            var_order,
            var_ix,
            cur_rule: "<program>".to_string(),
            forcing_param,
            forcing_offsets,
            forcing_layout,
            forcing_len,
            hoisted: vec![false; prog.tables.slots.len()],
            compiled,
            func_hoists: Rc::new(RefCell::new(HashMap::new())),
            fault_checks: None,
            branch_depth: 0,
            lazy: None,
            outputs: Vec::new(),
            zero_hoisted: HashSet::new(),
        };
        if subset {
            let next = base + 2 + i64::from(em.forcing_param.is_some());
            em.lazy = Some(RefCell::new(LazyState {
                views: vec![None; prog.state_vars.len()],
                next_param: next,
                inputs: Vec::new(),
            }));
            return Ok(em);
        }
        em.state = if prog.is_function {
            // A function's state variables are its call's array arguments,
            // not blocks of `u`. Only [`hoist`] builds an emitter for one on
            // its own, and the constant section it emits reads no state.
            prog.state_vars
                .iter()
                .map(|sv| em.zeros(&sv.shape))
                .collect::<R<Vec<XlaOp>>>()?
        } else {
            em.build_state_views()?
        };
        Ok(em)
    }

    /// One view per `prog.state_vars` entry: the variable's block of `u`,
    /// relabelled from column-major to row-major (see the module docs).
    fn build_state_views(&self) -> R<Vec<XlaOp>> {
        let mut out = Vec::with_capacity(self.prog.state_vars.len());
        for sv in &self.prog.state_vars {
            let off = sv.flat_offset as i64;
            let n: usize = sv.shape.iter().product::<usize>().max(1);
            let flat = self
                .u
                .slice_in_dim(off, off + n as i64, 1, 0)
                .map_err(|e| self.err(format!("state slice for {}: {e}", sv.name)))?;
            out.push(self.state_view(sv, flat)?);
        }
        Ok(out)
    }

    /// A state variable's flat, column-major block as the program's box over
    /// it: a reshape when the program is stored axis-reversed (`sv.shape` is
    /// then already the reversed box), else relabelled row-major.
    fn state_view(&self, sv: &StateRef, flat: XlaOp) -> R<XlaOp> {
        {
            let op = if sv.shape.is_empty() {
                flat.reshape(&[])
                    .map_err(|e| self.err(format!("state reshape for {}: {e}", sv.name)))?
            } else if self.prog.col_major || super::layout::order_free(&sv.shape) {
                let d: Vec<i64> = sv.shape.iter().map(|&d| d as i64).collect();
                flat.reshape(&d)
                    .map_err(|e| self.err(format!("state reshape for {}: {e}", sv.name)))?
            } else {
                let rev: Vec<i64> = sv.shape.iter().rev().map(|&d| d as i64).collect();
                let perm: Vec<i64> = (0..sv.shape.len() as i64).rev().collect();
                flat.reshape(&rev)
                    .and_then(|a| a.transpose(&perm))
                    .map_err(|e| self.err(format!("state relabel for {}: {e}", sv.name)))?
            };
            Ok(op)
        }
    }

    /// The state variable `ix` as the tape reads it. In subset form its
    /// parameter is made on the first read.
    fn state_at(&self, ix: usize) -> R<XlaOp> {
        let Some(lazy) = &self.lazy else {
            return Ok(self.state[ix].clone());
        };
        if let Some(v) = &lazy.borrow().views[ix] {
            return Ok(v.clone());
        }
        let sv = &self.prog.state_vars[ix];
        let n: usize = sv.shape.iter().product::<usize>().max(1);
        let num = lazy.borrow().next_param;
        let flat = self
            .b
            .parameter(num, f64::TY, &[n as i64], &format!("u_{}", sv.name))
            .map_err(|e| self.err(format!("state parameter for {}: {e}", sv.name)))?;
        let view = self.state_view(sv, flat)?;
        let mut l = lazy.borrow_mut();
        l.next_param += 1;
        l.inputs.push((sv.flat_offset, n));
        l.views[ix] = Some(view.clone());
        Ok(view)
    }

    fn err(&self, reason: impl Into<String>) -> XlaEmitError {
        XlaEmitError::new(self.cur_rule.clone(), reason)
    }

    /// The box this program stores a value of LOGICAL box `logical` as:
    /// reversed when the program is axis-reversed ([`TapeProgram::col_major`]),
    /// else unchanged. Every box the emitter derives from the model rather
    /// than from the (already rewritten) tape goes through here; the tape's
    /// own shapes, axes and positions arrive in the program's coordinates.
    fn layout_box(&self, logical: &[usize]) -> Vec<usize> {
        if self.prog.col_major {
            logical.iter().rev().copied().collect()
        } else {
            logical.to_vec()
        }
    }

    /// Lower the whole program and return the root `du`.
    fn run(&mut self) -> R<XlaOp> {
        self.emit_range(0, self.prog.instrs.len())?;
        self.assemble_du()
    }

    // -- small builder helpers ---------------------------------------------

    fn dims(&self, op: &XlaOp) -> R<Vec<usize>> {
        op.dims().map_err(|e| self.err(format!("dims: {e}")))
    }

    fn c(&self, v: f64) -> R<XlaOp> {
        self.b.c0(v).map_err(|e| self.err(format!("constant: {e}")))
    }

    fn ci(&self, v: i64) -> R<XlaOp> {
        self.b
            .c0(v)
            .map_err(|e| self.err(format!("s64 constant: {e}")))
    }

    fn zeros(&self, dims: &[usize]) -> R<XlaOp> {
        let z = self.c(0.0)?;
        if dims.is_empty() {
            return Ok(z);
        }
        let d: Vec<i64> = dims.iter().map(|&x| x as i64).collect();
        z.broadcast(&d).map_err(|e| self.err(format!("zeros: {e}")))
    }

    /// A scalar constant with `like`'s shape (so every binary op below has two
    /// operands of exactly the same shape and never leans on XLA's implicit
    /// rank-0 broadcast).
    ///
    /// The constant is built on `like`'s OWN builder, not on `self.b`. That is
    /// what lets [`Self::bin`] and [`Self::un`] be reused inside a `reduce`
    /// sub-computation, which lives on a separate [`XlaBuilder`]; mixing ops
    /// from two builders is an error XLA reports far from its cause.
    fn splat_like(&self, like: &XlaOp, v: f64) -> R<XlaOp> {
        let d = self.dims(like)?;
        let c = like
            .builder()
            .c0(v)
            .map_err(|e| self.err(format!("constant: {e}")))?;
        if d.is_empty() {
            return Ok(c);
        }
        let d: Vec<i64> = d.iter().map(|&x| x as i64).collect();
        c.broadcast(&d).map_err(|e| self.err(format!("splat: {e}")))
    }

    /// Broadcast a rank-0 value to `dims`; pass anything else through after
    /// checking it already has that shape.
    fn to_shape(&self, op: &XlaOp, dims: &[usize]) -> R<XlaOp> {
        let have = self.dims(op)?;
        if have == dims {
            return Ok(op.clone());
        }
        if have.is_empty() {
            let d: Vec<i64> = dims.iter().map(|&x| x as i64).collect();
            return op
                .broadcast(&d)
                .map_err(|e| self.err(format!("broadcast to {dims:?}: {e}")));
        }
        Err(self.err(format!(
            "operand shape {have:?} does not match the instruction's box {dims:?}"
        )))
    }

    fn pred_to_f64(&self, op: XlaOp) -> R<XlaOp> {
        op.convert(PrimitiveType::F64)
            .map_err(|e| self.err(format!("pred -> f64: {e}")))
    }

    fn wrap(&self, r: Result<XlaOp, xla::Error>, what: &str) -> R<XlaOp> {
        r.map_err(|e| self.err(format!("{what}: {e}")))
    }

    // -- operands ----------------------------------------------------------

    /// Resolve an operand to its natural value (rank 0 for a scalar).
    fn operand(&self, op: &Operand) -> R<XlaOp> {
        match op {
            Operand::Lit(v) => self.c(*v),
            Operand::Time => Ok(self.t.clone()),
            Operand::Param(ix) => {
                let i = *ix as i64;
                self.wrap(
                    self.p
                        .slice_in_dim(i, i + 1, 1, 0)
                        .and_then(|s| s.reshape(&[])),
                    &format!("parameter {ix}"),
                )
            }
            Operand::Slot(s) => self.slots[*s as usize]
                .clone()
                .ok_or_else(|| self.err(format!("read of slot {s} before its definition"))),
            Operand::State(ix) => self.state_at(*ix as usize),
        }
    }

    fn src(&self, s: &SrcRef) -> R<XlaOp> {
        match s {
            SrcRef::Slot(id) => self.slots[*id as usize]
                .clone()
                .ok_or_else(|| self.err(format!("gather source slot {id} is undefined"))),
            SrcRef::State(ix) => self.state_at(*ix as usize),
        }
    }

    /// The output box of a slot, as a `dims` slice (empty for a scalar).
    fn out_dims(&self, slot: SlotId) -> Vec<usize> {
        let d = &self.prog.tables.slots[slot as usize];
        if d.scalar {
            Vec::new()
        } else {
            d.shape.to_vec()
        }
    }

    // -- kernels -----------------------------------------------------------

    /// `binary_kernel_of(op)` in XLA. Operands already share a shape.
    fn bin(&self, op: BinCode, a: &XlaOp, b: &XlaOp) -> R<XlaOp> {
        let cmp = |r: Result<XlaOp, xla::Error>, what: &str| -> R<XlaOp> {
            self.pred_to_f64(self.wrap(r, what)?)
        };
        match op {
            BinCode::Add => self.wrap(a.add_(b), "add"),
            BinCode::Sub => self.wrap(a.sub_(b), "sub"),
            BinCode::Mul => self.wrap(a.mul_(b), "mul"),
            BinCode::Div => self.wrap(a.div_(b), "div"),
            BinCode::Pow => self.wrap(a.pow(b), "pow"),
            BinCode::Atan2 => self.wrap(a.atan2(b), "atan2"),
            // A NaN operand makes the result NaN (esm-spec §4.2), as the
            // interpreter's `faq::nan_min` / `nan_max` kernels do. XLA's own
            // Min/Max are not relied on for that: the select pins it.
            BinCode::Min => self.nan_aware(a, b, true),
            BinCode::Max => self.nan_aware(a, b, false),
            BinCode::Eq => cmp(a.eq(b), "eq"),
            BinCode::Ne => cmp(a.ne(b), "ne"),
            BinCode::Lt => cmp(a.lt(b), "lt"),
            BinCode::Le => cmp(a.le(b), "le"),
            BinCode::Gt => cmp(a.gt(b), "gt"),
            BinCode::Ge => cmp(a.ge(b), "ge"),
            BinCode::And => {
                let za = self.splat_like(a, 0.0)?;
                let x = self.wrap(a.ne(&za), "and: a != 0")?;
                let y = self.wrap(b.ne(&za), "and: b != 0")?;
                self.pred_to_f64(self.wrap(x.and(&y), "and")?)
            }
            BinCode::Or => {
                let za = self.splat_like(a, 0.0)?;
                let x = self.wrap(a.ne(&za), "or: a != 0")?;
                let y = self.wrap(b.ne(&za), "or: b != 0")?;
                self.pred_to_f64(self.wrap(x.or(&y), "or")?)
            }
            BinCode::Unknown => Err(self.err(
                "binary operator resolved to BinCode::Unknown (the interpreter's NaN \
                 sentinel); refusing rather than emitting a silent NaN",
            )),
        }
    }

    fn nan_aware(&self, a: &XlaOp, b: &XlaOp, is_min: bool) -> R<XlaOp> {
        let base = if is_min {
            self.wrap(a.min(b), "min")?
        } else {
            self.wrap(a.max(b), "max")?
        };
        let a_nan = self.wrap(a.ne(a), "a is NaN")?;
        let b_nan = self.wrap(b.ne(b), "b is NaN")?;
        let r = self.wrap(b_nan.select(b, &base), "min/max: b NaN")?;
        self.wrap(a_nan.select(a, &r), "min/max: a NaN")
    }

    /// `unary_kernel_of(op)` in XLA. XLA's op set has no `tan`, `asin`,
    /// `acos`, `atan`, `log10` or the hyperbolics other than `tanh`, so those
    /// are synthesized from the ops it does have. Each identity is chosen to
    /// keep the small-argument and infinite cases right, not merely the
    /// algebra: `sinh`/`asinh`/`acosh` switch between a `log1p`/`expm1` form
    /// near the cancelling region and a plain form outside it.
    ///
    /// KNOWN LIMIT: the plain arms of `asinh`/`acosh` square their argument,
    /// so they overflow to infinity above about 1e154 where the true value is
    /// finite (~355). No fixture in the corpus reaches that; a model that does
    /// needs the log-shifted identity instead.
    fn un(&self, op: UnCode, a: &XlaOp) -> R<XlaOp> {
        let one = self.splat_like(a, 1.0)?;
        let two = self.splat_like(a, 2.0)?;
        let half = self.splat_like(a, 0.5)?;
        let zero = self.splat_like(a, 0.0)?;
        match op {
            UnCode::Exp => self.wrap(a.exp(), "exp"),
            UnCode::Ln => self.wrap(a.log(), "log"),
            UnCode::Log10 => {
                let l = self.wrap(a.log(), "log10: log")?;
                let c = self.splat_like(a, std::f64::consts::LN_10)?;
                self.wrap(l.div_(&c), "log10: div")
            }
            UnCode::Sqrt => self.wrap(a.sqrt(), "sqrt"),
            UnCode::Abs => self.wrap(a.abs(), "abs"),
            UnCode::Sign => {
                // The interpreter's kernel is `x>0 ? 1 : x<0 ? -1 : 0`, which
                // maps NaN and -0.0 to +0.0; XLA's `sign` maps NaN to NaN and
                // -0.0 to -0.0. Spell out the interpreter's form.
                let neg = self.splat_like(a, -1.0)?;
                let pos = self.wrap(a.gt(&zero), "sign: >0")?;
                let negp = self.wrap(a.lt(&zero), "sign: <0")?;
                let inner = self.wrap(negp.select(&neg, &zero), "sign: inner")?;
                self.wrap(pos.select(&one, &inner), "sign: outer")
            }
            UnCode::Floor => self.wrap(a.floor(), "floor"),
            UnCode::Ceil => self.wrap(a.ceil(), "ceil"),
            UnCode::Sin => self.wrap(a.sin(), "sin"),
            UnCode::Cos => self.wrap(a.cos(), "cos"),
            UnCode::Tan => {
                let s = self.wrap(a.sin(), "tan: sin")?;
                let c = self.wrap(a.cos(), "tan: cos")?;
                self.wrap(s.div_(&c), "tan: div")
            }
            UnCode::Asin => {
                // atan2(x, sqrt(1 - x^2)): exact at |x| = 1 (atan2(±1, 0)) and
                // NaN outside the domain, both matching `f64::asin`.
                let x2 = self.wrap(a.mul_(a), "asin: x^2")?;
                let r = self.wrap(one.sub_(&x2), "asin: 1-x^2")?;
                let s = self.wrap(r.sqrt(), "asin: sqrt")?;
                self.wrap(a.atan2(&s), "asin: atan2")
            }
            UnCode::Acos => {
                let x2 = self.wrap(a.mul_(a), "acos: x^2")?;
                let r = self.wrap(one.sub_(&x2), "acos: 1-x^2")?;
                let s = self.wrap(r.sqrt(), "acos: sqrt")?;
                self.wrap(s.atan2(a), "acos: atan2")
            }
            UnCode::Atan => self.wrap(a.atan2(&one), "atan"),
            UnCode::Sinh => {
                // |x| <= 0.5: (expm1(x) + expm1(x)/(expm1(x)+1))/2, which has
                // no cancellation as x -> 0. Outside: (exp(x) - exp(-x))/2,
                // which is also what keeps ±inf mapping to ±inf.
                let e = self.wrap(a.expm1(), "sinh: expm1")?;
                let d = self.wrap(e.add_(&one), "sinh: expm1+1")?;
                let q = self.wrap(e.div_(&d), "sinh: ratio")?;
                let small = self.wrap(
                    e.add_(&q).and_then(|s| s.mul_(&half)),
                    "sinh: small-argument form",
                )?;
                let ex = self.wrap(a.exp(), "sinh: exp")?;
                let en = self.wrap(a.neg().and_then(|n| n.exp()), "sinh: exp(-x)")?;
                let big =
                    self.wrap(ex.sub_(&en).and_then(|s| s.mul_(&half)), "sinh: plain form")?;
                let thresh = self.splat_like(a, 0.5)?;
                let absx = self.wrap(a.abs(), "sinh: |x|")?;
                let use_big = self.wrap(absx.gt(&thresh), "sinh: select")?;
                self.wrap(use_big.select(&big, &small), "sinh: merge")
            }
            UnCode::Cosh => {
                let ex = self.wrap(a.exp(), "cosh: exp")?;
                let en = self.wrap(a.neg().and_then(|n| n.exp()), "cosh: exp(-x)")?;
                self.wrap(ex.add_(&en).and_then(|s| s.mul_(&half)), "cosh")
            }
            UnCode::Tanh => self.wrap(a.tanh(), "tanh"),
            UnCode::Asinh => {
                let absx = self.wrap(a.abs(), "asinh: |x|")?;
                let x2 = self.wrap(absx.mul_(&absx), "asinh: x^2")?;
                let root = self.wrap(x2.add_(&one).and_then(|s| s.sqrt()), "asinh: sqrt")?;
                // small: log1p(a + a^2/(1 + sqrt(1+a^2)))
                let den = self.wrap(one.add_(&root), "asinh: 1+sqrt")?;
                let frac = self.wrap(x2.div_(&den), "asinh: ratio")?;
                let small = self.wrap(
                    absx.add_(&frac).and_then(|s| s.log1p()),
                    "asinh: small-argument form",
                )?;
                let big = self.wrap(absx.add_(&root).and_then(|s| s.log()), "asinh: plain form")?;
                let use_big = self.wrap(absx.gt(&two), "asinh: select")?;
                let mag = self.wrap(use_big.select(&big, &small), "asinh: merge")?;
                let negm = self.wrap(mag.neg(), "asinh: negate")?;
                let isneg = self.wrap(a.lt(&zero), "asinh: sign")?;
                self.wrap(isneg.select(&negm, &mag), "asinh: apply sign")
            }
            UnCode::Acosh => {
                // x < 1 must be NaN: both arms take a square root of a
                // negative number there, so both deliver it.
                let s = self.wrap(a.sub_(&one), "acosh: x-1")?;
                let sp2 = self.wrap(s.add_(&two), "acosh: x+1")?;
                let root = self.wrap(s.mul_(&sp2).and_then(|q| q.sqrt()), "acosh: sqrt")?;
                let small = self.wrap(
                    s.add_(&root).and_then(|q| q.log1p()),
                    "acosh: small-argument form",
                )?;
                let x2 = self.wrap(a.mul_(a), "acosh: x^2")?;
                let root2 = self.wrap(x2.sub_(&one).and_then(|q| q.sqrt()), "acosh: sqrt2")?;
                let big = self.wrap(a.add_(&root2).and_then(|q| q.log()), "acosh: plain form")?;
                let use_big = self.wrap(a.gt(&two), "acosh: select")?;
                self.wrap(use_big.select(&big, &small), "acosh: merge")
            }
            UnCode::Atanh => {
                // 0.5 * log1p(2x / (1 - x)): x = ±1 give ±inf and |x| > 1 give
                // NaN, matching `f64::atanh`.
                let num = self.wrap(two.mul_(a), "atanh: 2x")?;
                let den = self.wrap(one.sub_(a), "atanh: 1-x")?;
                let q = self.wrap(num.div_(&den), "atanh: ratio")?;
                self.wrap(q.log1p().and_then(|l| l.mul_(&half)), "atanh: 0.5*log1p")
            }
            UnCode::Not => {
                let p = self.wrap(a.eq(&zero), "not")?;
                self.pred_to_f64(p)
            }
            UnCode::RoundF32 => Err(self.err("the XLA emitter does not lower binary32 reads")),
            // XLA's `Erf` opcode, which the `xla` crate binds: a library
            // implementation of the error function, evaluated in f64.
            UnCode::Erf => self.wrap(a.erf(), "erf"),
            // The `xla` crate binds no `erfc`, and 1 - erf(x) loses the tail
            // to rounding (erfc(10) ≈ 2.1e-45 becomes 0) — the very thing
            // `erfc` exists to avoid. A hard error by this file's ruling
            // (never a fallback).
            UnCode::Erfc => Err(self.err(
                "op `erfc`: the `xla` crate binds no erfc operation, and \
                 1 - erf(x) would lose the tail to rounding; refusing rather \
                 than emitting a wrong program",
            )),
            // XLA has no gamma opcode. exp(lgamma(x)) would drop the sign of
            // Γ(x) on negative non-integers (the reason the Julia Reactant
            // emitter refuses a traced `gamma` too), and the `xla` crate binds
            // no lgamma operation anyway, so `loggamma` refuses as well.
            UnCode::Gamma => Err(self.err(
                "op `gamma`: XLA has no gamma opcode, and exp(lgamma(x)) would \
                 lose the sign of Γ on negative non-integers; refusing rather \
                 than emitting a wrong program",
            )),
            UnCode::LogGamma => Err(self.err(
                "op `loggamma`: the `xla` crate binds no lgamma operation; \
                 refusing rather than emitting an approximation",
            )),
            UnCode::Unknown => Err(self.err(
                "unary operator resolved to UnCode::Unknown (the interpreter's NaN \
                 sentinel); refusing rather than emitting a silent NaN",
            )),
        }
    }

    // -- the instruction loop ----------------------------------------------

    fn emit_range(&mut self, start: usize, end: usize) -> R<()> {
        let mut pc = start;
        while pc < end {
            if let Some(ord) = self.prog.provenance.get(pc) {
                if let Some(info) = self.prog.rules.get(*ord as usize) {
                    self.cur_rule = info.name.clone();
                }
            }
            if let Instr::JmpIfZero {
                cond,
                n_true,
                n_false,
            } = &self.prog.instrs[pc]
            {
                let (nt, nf) = (*n_true as usize, *n_false as usize);
                let cond = *cond;
                let t_start = pc + 1;
                let f_start = t_start + nt;
                let f_end = f_start + nf;
                if f_end > end {
                    return Err(self.err(format!(
                        "JmpIfZero at {pc} spans past the end of its section ({f_end} > {end})"
                    )));
                }
                self.emit_branch(&cond, t_start, f_start, f_end)?;
                pc = f_end;
                continue;
            }
            if let Instr::Sweep { .. } = &self.prog.instrs[pc] {
                return Err(self.err(RECURRENCE_REFUSAL));
            }
            if !self.prog.instrs[pc]
                .out()
                .is_some_and(|o| self.hoisted[o as usize])
            {
                self.emit_one(pc)?;
            }
            pc += 1;
        }
        Ok(())
    }

    /// Lower a `JmpIfZero` pair as `select`.
    ///
    /// The tape short-circuits: the untaken branch NEVER executes. A single
    /// XLA program has no such thing, so both branches are emitted and the
    /// live-out slots selected. That is value-equivalent because every
    /// instruction the tape can put in a branch is a pure floating-point map —
    /// an untaken `log(-1)` or `1/0` produces a NaN or an infinity that the
    /// `select` then discards, and IEEE-754 arithmetic raises no trap that
    /// could escape. (`XlaOp::conditional` would preserve the short circuit
    /// literally; it is not used because it would need a separate builder and
    /// an explicit tuple of every live value crossing the branch, for no
    /// difference in the numbers.)
    ///
    /// A branch carrying a side effect — a `DyWrite` or an `Export` — is
    /// refused rather than guessed at.
    fn emit_branch(&mut self, cond: &Operand, t0: usize, f0: usize, f1: usize) -> R<()> {
        for pc in t0..f1 {
            match &self.prog.instrs[pc] {
                Instr::DyWrite { .. } | Instr::Export { .. } => {
                    return Err(self.err(format!(
                        "instruction {} inside a JmpIfZero branch has an effect beyond \
                         its slot; this emitter lowers branches as `select` over both \
                         arms and cannot order such an effect",
                        self.prog.instrs[pc].opcode()
                    )));
                }
                _ => {}
            }
        }
        let c = self.operand(cond)?;
        if !self.dims(&c)?.is_empty() {
            return Err(self.err("JmpIfZero condition is not a scalar"));
        }
        let cz = self.c(0.0)?;
        let pred0 = self.wrap(c.ne(&cz), "JmpIfZero: cond != 0")?;

        let before = self.slots.clone();
        let blocks_before = self.blocks.clone();
        self.branch_depth += 1;
        let arms = self.emit_range(t0, f0).map(|()| {
            let after_t = std::mem::replace(&mut self.slots, before.clone());
            let blocks_t = std::mem::replace(&mut self.blocks, blocks_before.clone());
            (after_t, blocks_t)
        });
        let arms = arms.and_then(|t| self.emit_range(f0, f1).map(|()| t));
        self.branch_depth -= 1;
        let (after_t, blocks_t) = arms?;
        let after_f = std::mem::take(&mut self.slots);
        let blocks_f = std::mem::take(&mut self.blocks);
        if blocks_t.len() != blocks_f.len() {
            return Err(self.err("JmpIfZero branches disagree on the dy blocks"));
        }
        self.blocks = blocks_before;

        let mut merged = Vec::with_capacity(after_t.len());
        for i in 0..after_t.len() {
            let v = match (&after_t[i], &after_f[i]) {
                (Some(tv), Some(fv)) => {
                    if before[i].is_some() && std::ptr::eq(tv, fv) {
                        // Untouched by both arms.
                        Some(tv.clone())
                    } else {
                        let dims = self.dims(tv)?;
                        let fd = self.dims(fv)?;
                        if dims != fd {
                            return Err(self.err(format!(
                                "JmpIfZero phi slot {i} has shape {dims:?} on one arm and \
                                 {fd:?} on the other"
                            )));
                        }
                        let pred = if dims.is_empty() {
                            pred0.clone()
                        } else {
                            let d: Vec<i64> = dims.iter().map(|&x| x as i64).collect();
                            self.wrap(pred0.broadcast(&d), "JmpIfZero: broadcast cond")?
                        };
                        Some(self.wrap(pred.select(tv, fv), "JmpIfZero: select")?)
                    }
                }
                // Defined on one arm only: it can only be read inside that
                // arm (the tape joins its branches on a shared phi slot), so
                // keeping it is safe and keeps nested branches working.
                (Some(v), None) | (None, Some(v)) => Some(v.clone()),
                (None, None) => None,
            };
            merged.push(v);
        }
        self.slots = merged;
        Ok(())
    }

    fn emit_one(&mut self, pc: usize) -> R<()> {
        let instr = self.prog.instrs[pc].clone();
        match &instr {
            Instr::Bin { op, a, b, out } => {
                let dims = self.out_dims(*out);
                let av = self.operand(a)?;
                let bv = self.operand(b)?;
                let av = self.to_shape(&av, &dims)?;
                let bv = self.to_shape(&bv, &dims)?;
                let v = self.bin(*op, &av, &bv)?;
                self.define(*out, v);
            }
            Instr::Un { op, a, out } => {
                let dims = self.out_dims(*out);
                let av = self.operand(a)?;
                let av = self.to_shape(&av, &dims)?;
                let v = self.un(*op, &av)?;
                self.define(*out, v);
            }
            Instr::Neg { a, out } => {
                let dims = self.out_dims(*out);
                let av = self.operand(a)?;
                let av = self.to_shape(&av, &dims)?;
                // The oracle's `negate`, i.e. `-x`, NOT `0 - x` (they differ on ±0).
                let v = self.wrap(av.neg(), "neg")?;
                self.define(*out, v);
            }
            Instr::Select { cond, a, b, out } => {
                let dims = self.out_dims(*out);
                let cv = self.operand(cond)?;
                let av = self.operand(a)?;
                let bv = self.operand(b)?;
                let cv = self.to_shape(&cv, &dims)?;
                let av = self.to_shape(&av, &dims)?;
                let bv = self.to_shape(&bv, &dims)?;
                let z = self.splat_like(&cv, 0.0)?;
                let pred = self.wrap(cv.ne(&z), "select: cond != 0")?;
                let v = self.wrap(pred.select(&av, &bv), "select")?;
                self.define(*out, v);
            }
            Instr::Gather { src, plan, out } => {
                let s = self.src(src)?;
                let plan = &self.prog.tables.plans[*plan as usize];
                let have = self.dims(&s)?;
                if have != plan.src_shape.as_slice() {
                    return Err(self.err(format!(
                        "gather source has shape {have:?} but the plan expects {:?}",
                        &plan.src_shape[..]
                    )));
                }
                let v = self.emit_gather(plan, &s)?;
                self.define(*out, v);
            }
            Instr::LoadElem { src, idx, out } => {
                let s = self.src(src)?;
                let mut cur = s;
                for (d, &i) in idx.iter().enumerate() {
                    cur = self.wrap(
                        cur.slice_in_dim(i as i64, i as i64 + 1, 1, d as i64),
                        "load_elem: slice",
                    )?;
                }
                let v = self.wrap(cur.reshape(&[]), "load_elem: reshape")?;
                self.define(*out, v);
            }
            Instr::Ramp { axis, lo, out } => {
                let dims = self.out_dims(*out);
                if dims.is_empty() {
                    return Err(self.err("Ramp into a scalar slot"));
                }
                let d: Vec<i64> = dims.iter().map(|&x| x as i64).collect();
                // Integer ramp then one convert, so the value is exactly
                // `(lo + p) as f64` rather than an f64 add.
                let io = self.wrap(
                    self.b.iota(ElementType::S64, &d, *axis as i64),
                    "ramp: iota",
                )?;
                let loc = self.ci(*lo)?;
                let loc = self.wrap(loc.broadcast(&d), "ramp: broadcast lo")?;
                let v = self.wrap(
                    io.add_(&loc).and_then(|s| s.convert(PrimitiveType::F64)),
                    "ramp: add + convert",
                )?;
                self.define(*out, v);
            }
            Instr::Fill { v, out } => {
                let dims = self.out_dims(*out);
                let vv = self.operand(v)?;
                if !self.dims(&vv)?.is_empty() {
                    return Err(self.err("Fill with an array operand"));
                }
                let vv = self.to_shape(&vv, &dims)?;
                self.define(*out, vv);
            }
            Instr::Copy { a, out } => {
                let dims = self.out_dims(*out);
                let av = self.operand(a)?;
                let av = self.to_shape(&av, &dims)?;
                self.define(*out, av);
            }
            Instr::Region {
                base,
                src,
                region,
                out,
            } => {
                let spec = &self.prog.tables.regions[*region as usize];
                let basev = self.slots[*base as usize]
                    .clone()
                    .ok_or_else(|| self.err("Region base slot is undefined"))?;
                let sv = self.operand(src)?;
                let upd = self.to_shape(&sv, &spec.shape)?;
                let starts: Vec<XlaOp> = spec
                    .dest_lo
                    .iter()
                    .map(|&x| self.ci(x as i64))
                    .collect::<R<Vec<_>>>()?;
                let v = self.wrap(
                    basev.dynamic_update_slice(&upd, &starts),
                    "region: dynamic_update_slice",
                )?;
                self.define(*out, v);
            }
            Instr::Assemble { table, out } => {
                let dims = self.out_dims(*out);
                let mut cur = self.zeros(&dims)?;
                for (src, region) in &self.prog.tables.assemblies[*table as usize].parts {
                    let spec = &self.prog.tables.regions[*region as usize];
                    let sv = self.operand(src)?;
                    let upd = self.to_shape(&sv, &spec.shape)?;
                    let starts: Vec<XlaOp> = spec
                        .dest_lo
                        .iter()
                        .map(|&x| self.ci(x as i64))
                        .collect::<R<Vec<_>>>()?;
                    cur = self.wrap(
                        cur.dynamic_update_slice(&upd, &starts),
                        "assemble: dynamic_update_slice",
                    )?;
                }
                self.define(*out, cur);
            }
            // An export publishes an observed for the passes the tape serves
            // outside the right-hand side; the emitted program's only output
            // is `du`, and every in-program read is by slot.
            Instr::Export { .. } => {}
            Instr::DyWrite { write } => {
                let w = self.prog.tables.dy_writes[*write as usize].clone();
                self.emit_dy_write(&w)?;
            }
            Instr::ConstArray { data, out } => {
                let payload = &self.prog.tables.const_data[*data as usize];
                let dims = self.out_dims(*out);
                if payload.shape.as_slice() != dims.as_slice() {
                    return Err(self.err(format!(
                        "ConstArray literal has shape {:?} but its slot's box is {dims:?}",
                        &payload.shape[..]
                    )));
                }
                // Row-major elements, which is the layout every slot uses, so
                // the literal goes in as a flat r1 constant and is reshaped.
                let flat = self.wrap(
                    self.b.constant_r1(&payload.values[..]),
                    "const array: literal",
                )?;
                let v = if dims.is_empty() {
                    self.wrap(flat.reshape(&[]), "const array: reshape to scalar")?
                } else {
                    let d: Vec<i64> = dims.iter().map(|&x| x as i64).collect();
                    self.wrap(flat.reshape(&d), "const array: reshape")?
                };
                self.define(*out, v);
            }
            Instr::LoadForcing { forcing, out } => {
                let fr = &self.prog.forcings[*forcing as usize];
                let off = self.forcing_offsets[*forcing as usize]
                    .ok_or_else(|| self.err("forcing load with no place in `f`"))?;
                let n = super::exec::forcing_len(fr);
                let f = self
                    .forcing_param
                    .clone()
                    .ok_or_else(|| self.err("forcing load in a program without `f`"))?;
                let flat = self.wrap(
                    f.slice_in_dim(off as i64, (off + n) as i64, 1, 0),
                    "forcing: slice",
                )?;
                let dims = self.out_dims(*out);
                let d: Vec<i64> = dims.iter().map(|&x| x as i64).collect();
                let v = self.wrap(flat.reshape(&d), "forcing: reshape")?;
                self.define(*out, v);
            }
            // `reverse` fixes a fold order, and XLA's `reduce` pins none (module
            // docs): either direction is measured against the tolerance class.
            Instr::Reduce {
                op,
                init,
                src,
                axes,
                reverse: _,
                src_shape,
                out,
            } => {
                let s = self.src(src)?;
                let have = self.dims(&s)?;
                if have != src_shape.as_slice() {
                    return Err(self.err(format!(
                        "reduce source has shape {have:?} but the instruction expects {:?}",
                        &src_shape[..]
                    )));
                }
                if let Some(v) = self.emit_major_reduce(*op, *init, &s, &have, axes)? {
                    self.define(*out, v);
                    return Ok(());
                }
                let comp = self.reduce_computation(*op)?;
                let init_op = self.c(*init)?;
                let dims: Vec<i64> = axes.iter().map(|&a| a as i64).collect();
                // XLA:CPU rewrites a reduction longer than its tree window
                // (32) as a reduce-window then a reduce, and no producer
                // fuses into the reduce-window: a masked contraction's whole
                // source box is then written out and read back. Folding a long
                // single axis as chunks of at most 32 keeps each chunk's
                // producer fused into its reduce; the partial results combine
                // in chunk order.
                const CHUNK: usize = 32;
                // Only sums are chunked: measured on the 3-D storm, chunking
                // the `Max` reductions of WSM6 sedimentation made that kernel
                // 1.4x slower, while chunked sums sped the acoustic step's
                // cumulative integral up by 1.35x.
                let v = if matches!(op, BinCode::Add) && axes.len() == 1 && have[axes[0] as usize] > CHUNK {
                    let ax = axes[0] as usize;
                    let len = have[ax];
                    let pieces = len.div_ceil(CHUNK);
                    let step = len.div_ceil(pieces);
                    let mut acc: Option<XlaOp> = None;
                    let mut lo = 0usize;
                    while lo < len {
                        let hi = (lo + step).min(len);
                        let kernel = self.reduce_computation(*op)?;
                        let part = self.wrap(
                            s.slice_in_dim(lo as i64, hi as i64, 1, ax as i64)
                                .and_then(|c| c.reduce(init_op.clone(), kernel, &dims, false)),
                            "reduce: chunk",
                        )?;
                        acc = Some(match acc {
                            None => part,
                            Some(a) => self.bin(*op, &a, &part)?,
                        });
                        lo = hi;
                    }
                    acc.expect("at least one chunk")
                } else {
                    self.wrap(s.reduce(init_op, comp, &dims, false), "reduce")?
                };
                // `keep_dims = false` drops exactly `axes`, which is how the
                // tape defines the output box; check rather than trust.
                let got = self.dims(&v)?;
                let want = self.out_dims(*out);
                if got != want {
                    return Err(self.err(format!(
                        "reduce produced shape {got:?} but its slot's box is {want:?}"
                    )));
                }
                self.define(*out, v);
            }
            Instr::Scan {
                op,
                init,
                src,
                axis,
                inclusive,
                reverse,
                src_shape,
                out,
            } => {
                let s = self.src(src)?;
                let have = self.dims(&s)?;
                if have != src_shape.as_slice() {
                    return Err(self.err(format!(
                        "scan source has shape {have:?} but the instruction expects {:?}",
                        &src_shape[..]
                    )));
                }
                let v = self.emit_scan_loop(
                    *op,
                    *init,
                    &s,
                    &have,
                    *axis as usize,
                    *inclusive,
                    *reverse,
                )?;
                self.define(*out, v);
            }
            Instr::TableGather { src, table, out } => {
                let s = self.src(src)?;
                let tbl = &self.prog.tables.gather_tables[*table as usize];
                let have = self.dims(&s)?;
                if have != tbl.src_shape.as_slice() {
                    return Err(self.err(format!(
                        "table gather source has shape {have:?} but its table expects {:?}",
                        &tbl.src_shape[..]
                    )));
                }
                let v = self.emit_table_gather(&s, &have, &tbl.pos)?;
                self.define(*out, v);
            }
            Instr::SegReduce {
                op,
                init,
                src,
                mask,
                table,
                out,
            } => {
                let terms = self.operand(&Operand::Slot(*src))?;
                let mask = match mask {
                    Some(m) => Some(self.operand(&Operand::Slot(*m))?),
                    None => None,
                };
                let rows = &self.prog.tables.seg_tables[*table as usize].rows;
                let v = self.emit_seg_reduce(*op, *init, &terms, mask.as_ref(), rows)?;
                let want = self.out_dims(*out);
                let d: Vec<i64> = want.iter().map(|&x| x as i64).collect();
                let v = self.wrap(v.reshape(&d), "segmented reduce: output box")?;
                self.define(*out, v);
            }
            // The count is a sum of 0/1 integers, exact in any order, so XLA's
            // unpinned reduction gives the interpreter's value bit for bit.
            Instr::Count {
                rel,
                axis,
                lo,
                n,
                sorted,
                x,
                out,
            } => {
                let a = self.src(axis)?;
                let have = self.dims(&a)?;
                let (lo, n) = (*lo as usize, *n as usize);
                if have.len() != 1 || lo + n > have[0] {
                    return Err(self.err(format!(
                        "count axis has shape {have:?}, which does not hold the window \
                         {lo}..{}",
                        lo + n
                    )));
                }
                let dims = self.out_dims(*out);
                let q = self.operand(x)?;
                let q = self.to_shape(&q, &dims)?;
                let win = self.wrap(
                    a.slice_in_dim(lo as i64, (lo + n) as i64, 1, 0),
                    "count: axis window",
                )?;
                // A window the lowering proved non-decreasing at build (its
                // own literal, or the sorted copy of its non-NaN entries).
                if *sorted && n >= COUNT_SEARCH_MIN {
                    let v = self.count_search(*rel, &win, n, &dims, &q)?;
                    self.define(*out, v);
                    return Ok(());
                }
                let mut wide: Vec<i64> = dims.iter().map(|&d| d as i64).collect();
                wide.push(n as i64);
                let keep: Vec<i64> = (0..dims.len() as i64).collect();
                let qb = self.wrap(q.broadcast_in_dim(&wide, &keep), "count: broadcast query")?;
                let ab = self.wrap(
                    win.broadcast_in_dim(&wide, &[dims.len() as i64]),
                    "count: broadcast axis",
                )?;
                let pred = match rel {
                    CountRel::Le => ab.le(&qb),
                    CountRel::Lt => ab.lt(&qb),
                    CountRel::Ge => ab.ge(&qb),
                    CountRel::Gt => ab.gt(&qb),
                };
                let pred = self.wrap(pred, "count: compare")?;
                let ones = self.wrap(pred.convert(PrimitiveType::S32), "count: pred -> s32")?;
                let c = self.wrap(ones.reduce_sum(&[dims.len() as i64], false), "count: sum")?;
                let v = self.wrap(c.convert(PrimitiveType::F64), "count: s32 -> f64")?;
                self.define(*out, v);
            }
            Instr::IndexGather {
                src,
                idx,
                spec,
                out,
            } => {
                let v = self.emit_index_gather(src, idx, *spec)?;
                self.define(*out, v);
            }
            Instr::Reshape { src, out } => {
                let s = self.src(src)?;
                let dims = self.out_dims(*out);
                let have = self.dims(&s)?;
                if have.iter().product::<usize>() != dims.iter().product::<usize>() {
                    return Err(self.err(format!(
                        "reshape source has shape {have:?}, which does not hold the \
                         {dims:?} its slot's box needs"
                    )));
                }
                // XLA's reshape is row-major, which is the tape's definition.
                let d: Vec<i64> = dims.iter().map(|&x| x as i64).collect();
                let v = self.wrap(s.reshape(&d), "reshape")?;
                self.define(*out, v);
            }
            Instr::Fault { fault } => {
                // A computation has no channel to latch a fault through: its
                // one output is `du`. The model is refused with the fault it
                // would raise rather than compiled to return the `NaN` the
                // interpreter substitutes WITHOUT the error that goes with it.
                return Err(self.err(format!(
                    "the program raises a fail-closed evaluation fault, which a compiled \
                     program cannot report: {}",
                    self.prog.tables.faults[*fault as usize]
                )));
            }
            Instr::FaultScan { spec } if self.fault_checks.is_some() && self.branch_depth == 0 => {
                // Hoisting a constant section: every condition and subscript
                // the scan reads is a constant, so the host decides once
                // whether it fires.
                let scan = self.prog.tables.fault_scans[*spec as usize].clone();
                let mut ops: Vec<Operand> = Vec::new();
                let mut push = |o: &Operand| {
                    if !matches!(o, Operand::Lit(_)) && !ops.contains(o) {
                        ops.push(*o);
                    }
                };
                for c in &scan.cands {
                    for pc in &c.path {
                        push(&pc.op);
                    }
                    if let FaultWhat::ConstOob { dims, .. } = &c.what {
                        for d in dims {
                            if let OobSub::Data { op, .. } = &d.sub {
                                push(op);
                            }
                        }
                    }
                }
                let vals = ops
                    .iter()
                    .map(|o| self.operand(o))
                    .collect::<R<Vec<XlaOp>>>()?;
                if let Some(checks) = &self.fault_checks {
                    checks.borrow_mut().push(FaultCheck {
                        rule: self.cur_rule.clone(),
                        what: FaultCheckKind::Scan {
                            spec: scan,
                            faults: self.prog.tables.faults.clone(),
                            ops,
                        },
                        vals,
                    });
                }
            }
            Instr::FaultScan { .. } => {
                // As for `Instr::Fault`: the program may raise a fail-closed
                // fault, depending on which cells it evaluates, and has no
                // channel to report it through.
                return Err(self.err(
                    "the program may raise a fail-closed evaluation fault (a read the \
                     interpreter evaluates only where a condition holds), which a compiled \
                     program cannot report",
                ));
            }
            Instr::JmpIfZero { .. } => {
                return Err(self.err("JmpIfZero reached emit_one (handled by emit_range)"));
            }
            Instr::Sweep { .. } => return Err(self.err(RECURRENCE_REFUSAL)),
            Instr::DataGather {
                src,
                spec,
                out,
                faults,
            } => {
                if *faults
                    && self.branch_depth == 0
                    && let Some(checks) = &self.fault_checks
                {
                    let gs = self.prog.tables.data_gathers[*spec as usize].clone();
                    let dims = self.out_dims(*out);
                    let subs = gs
                        .subs
                        .iter()
                        .map(|o| self.operand(o).and_then(|v| self.to_shape(&v, &dims)))
                        .collect::<R<Vec<XlaOp>>>()?;
                    checks.borrow_mut().push(FaultCheck {
                        rule: self.cur_rule.clone(),
                        what: FaultCheckKind::Gather(Box::new(gs)),
                        vals: subs,
                    });
                } else if *faults {
                    return Err(self.err(
                        "a computed-subscript const-array gather (`DataGather`) can raise a \
                         fail-closed fault, which a compiled program cannot report",
                    ));
                }
                let v = self.emit_data_gather(src, *spec, *out)?;
                self.define(*out, v);
            }
            Instr::ScalarRead { .. } => {
                // Only a recurrence body holds one, and the sweep is refused
                // before its body is reached; this arm keeps the refusal named
                // should another construct start using it.
                return Err(self.err(
                    "a run-time-subscript read (`ScalarRead`) can raise a fail-closed \
                     fault, which a compiled program cannot report",
                ));
            }
            Instr::Fused { .. } => {
                return Err(self.err(
                    "Instr::Fused reached the emitter; the tape must be built with the \
                     fusion pass OFF for emission (build_tape_opts(.., None)) — a fused \
                     group is a scalar micro-program, which is the shape XLA's own \
                     fusion chooses for itself",
                ));
            }
            Instr::Call { call, out } => {
                let v = self.emit_call(*call)?;
                self.define(*out, v);
            }
            // ---- WHERE NEW TAPE INSTRUCTIONS PLUG IN --------------------
            // `ConstArray` and `Reduce` arrived this way and are lowered
            // above. Anything this emitter has not learned lands here and is
            // REFUSED by name, so the gap shows up as a named refusal in the
            // conformance report instead of as wrong numbers. Add the arm
            // above, not a special case here.
            #[allow(unreachable_patterns)]
            other => {
                return Err(self.err(format!(
                    "tape instruction `{}` has no lowering: the tape has grown and the \
                     XLA emitter must follow",
                    other.opcode()
                )));
            }
        }
        Ok(())
    }

    /// Lower a call of a compiled operator definition (esm-spec §9.6.4 rule
    /// 2) by emitting the function program inline on this builder. Its state
    /// variables read the caller's array arguments in place, its parameters
    /// the scalar arguments, in order, and its first export is the result.
    /// XLA sees one program, so a definition called from several sites is
    /// emitted once per site; its own fusion and common-subexpression passes
    /// decide what to share.
    fn emit_call(&self, call: u32) -> R<XlaOp> {
        let spec = &self.prog.tables.calls[call as usize];
        let f: &TapeProgram = &self.prog.funcs[spec.func as usize];
        if f.state_vars.len() != spec.arrays.len() {
            return Err(self.err(format!(
                "a call passes {} array arguments to a function with {} state variables",
                spec.arrays.len(),
                f.state_vars.len()
            )));
        }
        if f.instrs.iter().any(|i| {
            matches!(
                i,
                Instr::LoadForcing { .. } | Instr::DyWrite { .. } | Instr::Sweep { .. }
            )
        }) {
            return Err(self.err(
                "a called function loads a forcing, writes dy or opens a recurrence sweep; \
                 the emitter lowers only pure function bodies",
            ));
        }
        let state = spec
            .arrays
            .iter()
            .map(|a| self.src(a))
            .collect::<R<Vec<XlaOp>>>()?;
        let mut scalars = Vec::with_capacity(spec.scalars.len());
        for sc in &spec.scalars {
            let v = self.operand(sc)?;
            if !self.dims(&v)?.is_empty() {
                return Err(self.err("a scalar argument of a call is not rank 0"));
            }
            scalars.push(self.wrap(v.reshape(&[1]), "call: scalar argument")?);
        }
        let p = match scalars.split_first() {
            None => self.zeros(&[1])?,
            Some((head, [])) => head.clone(),
            Some((head, rest)) => self.wrap(head.concat_in_dim(rest, 0), "call: parameters")?,
        };
        let key = std::ptr::from_ref(f) as usize;
        let cached = self.func_hoists.borrow().get(&key).cloned();
        let hoisted = match cached {
            Some(h) => h,
            None => {
                let h = hoist(f, self.compiled)?;
                self.func_hoists.borrow_mut().insert(key, h.clone());
                h
            }
        };
        let mut sub = Emitter {
            b: self.b,
            prog: f,
            u: self.u.clone(),
            p,
            t: self.t.clone(),
            slots: vec![None; f.tables.slots.len()],
            state,
            blocks: Vec::new(),
            var_order: Vec::new(),
            var_ix: HashMap::new(),
            cur_rule: self.cur_rule.clone(),
            forcing_param: None,
            forcing_offsets: vec![None; f.forcings.len()],
            forcing_layout: Vec::new(),
            forcing_len: 0,
            hoisted: vec![false; f.tables.slots.len()],
            compiled: self.compiled,
            func_hoists: Rc::clone(&self.func_hoists),
            fault_checks: self.fault_checks.clone(),
            branch_depth: self.branch_depth,
            lazy: None,
            outputs: Vec::new(),
            zero_hoisted: HashSet::new(),
        };
        if let Some(h) = hoisted {
            sub.define_hoisted(&h)?;
        }
        sub.emit_range(0, f.instrs.len())?;
        let (_, result) = f
            .exports
            .first()
            .ok_or_else(|| self.err("a called function exports no result"))?;
        sub.slots[*result as usize]
            .clone()
            .ok_or_else(|| self.err("a called function never defines its result"))
    }

    /// Enter what [`hoist`] evaluated as literals, and skip the instructions
    /// that defined them.
    fn define_hoisted(&mut self, h: &Hoisted) -> R<()> {
        for (slot, values) in &h.values {
            let dims = self.out_dims(*slot);
            let d: Vec<i64> = dims.iter().map(|&x| x as i64).collect();
            // A value invariant along some axes of its box (a per-level
            // table broadcast over the grid, a [node, level] mask over the
            // columns) enters as a literal of its natural shape broadcast to
            // the box, which XLA fuses into its readers, rather than as a
            // box-sized literal every call streams through memory.
            if values.iter().all(|v| v.to_bits() == 0) {
                self.zero_hoisted.insert(*slot);
            }
            let (natural, keep) = narrow_constant(values, &dims);
            let lit = if keep.len() == dims.len() {
                self.wrap(
                    self.b.constant_r1(&values[..]).and_then(|c| c.reshape(&d)),
                    "hoisted constant",
                )?
            } else {
                let nd: Vec<i64> = keep.iter().map(|&k| dims[k] as i64).collect();
                let bd: Vec<i64> = keep.iter().map(|&k| k as i64).collect();
                self.wrap(
                    self.b
                        .constant_r1(&natural[..])
                        .and_then(|c| c.reshape(&nd))
                        .and_then(|c| c.broadcast_in_dim(&d, &bd)),
                    "hoisted constant (broadcast)",
                )?
            };
            self.define(*slot, lit);
        }
        self.hoisted = h.slots.clone();
        Ok(())
    }

    /// Whether `slot` is `+0.0` everywhere at build time: a hoisted constant
    /// of zeros, a fill or copy of a literal `+0.0`, or an all-zero literal
    /// array.
    fn is_zero_slot(&self, slot: SlotId) -> bool {
        if self.zero_hoisted.contains(&slot) {
            return true;
        }
        let zero = |o: &Operand| matches!(o, Operand::Lit(x) if x.to_bits() == 0);
        // Every definition of the slot (a branch's arms each define it).
        let mut defs = self.prog.instrs.iter().filter(|i| i.out() == Some(slot)).peekable();
        defs.peek().is_some()
            && defs.all(|i| match i {
                Instr::Fill { v, .. } | Instr::Copy { a: v, .. } => {
                    zero(v) || matches!(v, Operand::Slot(s) if *s != slot && self.is_zero_slot(*s))
                }
                Instr::ConstArray { data, .. } => self.prog.tables.const_data[*data as usize]
                    .values
                    .iter()
                    .all(|v| v.to_bits() == 0),
                _ => false,
            })
    }

    fn define(&mut self, slot: SlotId, v: XlaOp) {
        self.slots[slot as usize] = Some(v);
    }

    /// An `f64` constant with the output box's shape.
    fn splat(&self, v: f64, dims: &[usize]) -> R<XlaOp> {
        let c = self.c(v)?;
        self.to_shape(&c, dims)
    }

    /// An `s32` constant with the output box's shape (the index arithmetic
    /// above stays integral so the cell address is exact).
    fn ci32(&self, v: i32, dims: &[usize]) -> R<XlaOp> {
        let c = self
            .b
            .c0(v)
            .map_err(|e| self.err(format!("s32 constant: {e}")))?;
        if dims.is_empty() {
            return Ok(c);
        }
        let d: Vec<i64> = dims.iter().map(|&x| x as i64).collect();
        self.wrap(c.broadcast(&d), "interp: broadcast s32 constant")
    }

    /// [`Instr::Count`] over a window of `m` keys the lowering proved
    /// non-decreasing (`Instr::Count::sorted`), as a bisection.
    ///
    /// A non-decreasing window holds no NaN, and under `<=` it puts `-0.0`
    /// and `+0.0` together as the comparison does, so the keys satisfying
    /// `a <= x` / `a < x` are a prefix and those satisfying `a >= x` /
    /// `a > x` a suffix, whatever `x` is (a NaN `x` satisfies none). The
    /// prefix of keys where `P` holds — the relation for `<=`/`<`, its
    /// negation for `>=`/`>` — is found by binary lifting in `s32`:
    /// `c += step` whenever `P(keys[c + step - 1])`, for each power of two
    /// from the largest down, which ends at the prefix's length. The count is
    /// that length, or the remaining keys for `>=`/`>`: the same integer the
    /// fold reaches, so the same `f64`.
    fn count_search(
        &self,
        rel: CountRel,
        kv: &XlaOp,
        m: usize,
        dims: &[usize],
        q: &XlaOp,
    ) -> R<XlaOp> {
        if dims.is_empty() {
            let q1 = self.wrap(q.reshape(&[1]), "count: scalar query")?;
            let c = self.count_search(rel, kv, m, &[1], &q1)?;
            return self.wrap(c.reshape(&[]), "count: scalar count");
        }
        let prefix = matches!(rel, CountRel::Le | CountRel::Lt);
        if m == 0 {
            return self.splat(0.0, dims);
        }
        let mut c = self.ci32(0, dims)?;
        let top = self.ci32(m as i32, dims)?;
        let one = self.ci32(1, dims)?;
        let mut step = 1usize << (usize::BITS - 1 - m.leading_zeros());
        while step > 0 {
            let cand = self.wrap(c.add_(&self.ci32(step as i32, dims)?), "count: candidate")?;
            let ok = self.wrap(cand.le(&top), "count: candidate in range")?;
            let at = self.wrap(
                cand.min(&top).and_then(|x| x.sub_(&one)),
                "count: probe position",
            )?;
            let a = self.wrap(kv.take(&at, 0), "count: probe key")?;
            let held = match rel {
                CountRel::Le => a.le(q),
                CountRel::Lt => a.lt(q),
                CountRel::Ge => a.ge(q).and_then(|p| p.not()),
                CountRel::Gt => a.gt(q).and_then(|p| p.not()),
            };
            let held = self.wrap(held, "count: probe compare")?;
            let take = self.wrap(ok.and(&held), "count: advance")?;
            c = self.wrap(take.select(&cand, &c), "count: step")?;
            step >>= 1;
        }
        let c = if prefix {
            c
        } else {
            self.wrap(top.sub_(&c), "count: suffix length")?
        };
        self.wrap(c.convert(PrimitiveType::F64), "count: s32 -> f64")
    }

    /// Lower one [`Instr::IndexGather`]: the subscript is rounded and
    /// range-checked exactly as [`data_subscript`] does it (NaN reads as 0,
    /// an out-of-range position as the zero ghost), each output element's
    /// row-major source offset is built in `s64`, and one `take` over the
    /// flattened source reads them.
    fn emit_index_gather(&self, src: &SrcRef, idx: &Operand, spec: u32) -> R<XlaOp> {
        let spec = &self.prog.tables.index_gathers[spec as usize];
        let s = self.src(src)?;
        let have = self.dims(&s)?;
        if have != spec.src_shape.as_slice() {
            return Err(self.err(format!(
                "indexed gather source has shape {have:?} but the spec expects {:?}",
                &spec.src_shape[..]
            )));
        }
        let dims: Vec<usize> = spec.shape.to_vec();
        let d64: Vec<i64> = dims.iter().map(|&x| x as i64).collect();
        let total: i64 = spec.src_shape.iter().product::<usize>() as i64;
        let flat = self.wrap(s.reshape(&[total]), "indexed gather: flatten source")?;
        let strides = rm_strides(&spec.src_shape);
        let data_d = spec.data_axis();
        let n = spec.src_shape[data_d] as f64;

        let iv = self.operand(idx)?;
        let iv = self.to_shape(&iv, &dims)?;
        let r = self.wrap(iv.round(), "indexed gather: round")?;
        let nan = self.wrap(r.ne(&r), "indexed gather: isnan")?;
        let zero = self.splat(0.0, &dims)?;
        let r = self.wrap(nan.select(&zero, &r), "indexed gather: NaN reads as 0")?;
        // Pinned to [0, n + 1] before the integer convert, so every value
        // converts exactly and the out-of-range ones stay out of range.
        let top = self.splat(n + 1.0, &dims)?;
        let r = self.wrap(
            r.max(&zero).and_then(|x| x.min(&top)),
            "indexed gather: pin",
        )?;
        let one_based = self.wrap(r.convert(PrimitiveType::S64), "indexed gather: convert")?;
        let splat_i = |v: i64| -> R<XlaOp> {
            let c = self.ci(v)?;
            self.to_shape(&c, &dims)
        };
        let (one, zero_i, n_i, last_i) = (
            splat_i(1)?,
            splat_i(0)?,
            splat_i(n as i64)?,
            splat_i(n as i64 - 1)?,
        );
        let valid = self.wrap(
            one_based
                .ge(&one)
                .and_then(|lo| one_based.le(&n_i).and_then(|hi| lo.and(&hi))),
            "indexed gather: in range",
        )?;
        let pos = self.wrap(
            one_based
                .sub_(&one)
                .and_then(|p| p.max(&zero_i))
                .and_then(|p| p.min(&last_i)),
            "indexed gather: position",
        )?;
        let stride_data = splat_i(strides[data_d])?;
        let mut off = self.wrap(pos.mul_(&stride_data), "indexed gather: data offset")?;
        for (d, ax) in spec.axes.iter().enumerate() {
            let term = match *ax {
                GatherAxis::Data => continue,
                GatherAxis::Fixed(i) => splat_i(i as i64 * strides[d])?,
                GatherAxis::Affine { axis, off: k } => {
                    let io = self.wrap(
                        self.b.iota(ElementType::S64, &d64, axis as i64),
                        "indexed gather: iota",
                    )?;
                    let (k, st) = (splat_i(k)?, splat_i(strides[d])?);
                    self.wrap(
                        io.add_(&k).and_then(|x| x.mul_(&st)),
                        "indexed gather: affine offset",
                    )?
                }
            };
            off = self.wrap(off.add_(&term), "indexed gather: offset")?;
        }
        let g = self.wrap(flat.take(&off, 0), "indexed gather: take")?;
        self.wrap(valid.select(&g, &zero), "indexed gather: ghost")
    }

    /// Lower one non-faulting [`Instr::DataGather`]: each subscript resolved
    /// as [`DataGatherSpec::at`] resolves it — rounded half away from zero
    /// (XLA's `round`), converted to an integer the way [`subscript_of`]'s
    /// `as i64` does (NaN reads as 0, out-of-range magnitudes saturate), then
    /// the zero ghost or the const array's boundary policy — the row-major
    /// offset built in `s64`, and one `take` over the flattened source. Every
    /// step is integer selection, so the element read is the oracle's.
    fn emit_data_gather(&self, src: &SrcRef, spec: u32, out: SlotId) -> R<XlaOp> {
        use crate::value_invention::BoundaryKind;
        let spec = &self.prog.tables.data_gathers[spec as usize];
        let s = self.src(src)?;
        let have = self.dims(&s)?;
        if have != spec.src_shape.as_slice() {
            return Err(self.err(format!(
                "computed-subscript gather source has shape {have:?} but the spec expects \
                 {:?}",
                &spec.src_shape[..]
            )));
        }
        let dims = self.out_dims(out);
        let total: i64 = spec.src_shape.iter().product::<usize>() as i64;
        let flat = self.wrap(s.reshape(&[total]), "data gather: flatten source")?;
        let splat_i = |v: i64| -> R<XlaOp> {
            let c = self.ci(v)?;
            self.to_shape(&c, &dims)
        };
        let strides = rm_strides(&spec.src_shape);
        let mut off = splat_i(0)?;
        let mut ghost: Option<XlaOp> = None;
        for (d, &n) in spec.src_shape.iter().enumerate() {
            let v = self.operand(&spec.subs[d])?;
            let v = self.to_shape(&v, &dims)?;
            let r = self.wrap(v.round(), "data gather: round")?;
            // `f as i64`: NaN -> 0, and saturation outside the s64 range.
            let nan = self.wrap(r.ne(&r), "data gather: isnan")?;
            let zero = self.splat(0.0, &dims)?;
            let r = self.wrap(nan.select(&zero, &r), "data gather: NaN reads as 0")?;
            // 2^63 and -2^63, exactly; the largest f64 below 2^63 converts
            // exactly too.
            let (hi_f, lo_f) = (
                self.splat(i64::MAX as f64, &dims)?,
                self.splat(i64::MIN as f64, &dims)?,
            );
            let too_hi = self.wrap(r.ge(&hi_f), "data gather: saturate high")?;
            let too_lo = self.wrap(r.lt(&lo_f), "data gather: saturate low")?;
            let safe = self.wrap(
                r.min(&self.splat((i64::MAX - 1023) as f64, &dims)?)
                    .and_then(|x| x.max(&lo_f)),
                "data gather: pin",
            )?;
            let ri = self.wrap(safe.convert(PrimitiveType::S64), "data gather: convert")?;
            let (imax, imin) = (splat_i(i64::MAX)?, splat_i(i64::MIN)?);
            let ri = self.wrap(
                too_hi
                    .select(&imax, &ri)
                    .and_then(|x| too_lo.select(&imin, &x)),
                "data gather: saturate",
            )?;
            let n_i = n as i64;
            let (one, nv) = (splat_i(1)?, splat_i(n_i)?);
            let inside = self.wrap(
                ri.ge(&one)
                    .and_then(|lo| ri.le(&nv).and_then(|hi| lo.and(&hi))),
                "data gather: in range",
            )?;
            let (zero_i, last_i) = (splat_i(0)?, splat_i((n_i - 1).max(0))?);
            let in_pos = self.wrap(
                ri.sub_(&one)
                    .and_then(|p| p.max(&zero_i))
                    .and_then(|p| p.min(&last_i)),
                "data gather: position",
            )?;
            let policy = match &spec.kind {
                ScalarReadKind::ConstArray { policy, .. } => Some(policy[d]),
                _ => None,
            };
            let pos = match policy {
                Some(BoundaryKind::Periodic) if n_i >= 1 => {
                    // `periodic_offset`'s `(r - 1) mod n`, as
                    // `((r rem n) - 1) mod n`: the remainder comes first, so
                    // no step overflows, even at a saturated `i64::MIN`.
                    let m =
                        self.wrap(ri.rem_(&nv).and_then(|x| x.sub_(&one)), "data gather: rem")?;
                    let neg = self.wrap(m.lt(&zero_i), "data gather: rem sign")?;
                    let wrapped = self.wrap(m.add_(&nv), "data gather: rem + n")?;
                    let m = self.wrap(neg.select(&wrapped, &m), "data gather: rem_euclid")?;
                    self.wrap(inside.select(&in_pos, &m), "data gather: periodic")?
                }
                Some(BoundaryKind::Clamp) if n_i >= 1 => self.wrap(
                    ri.max(&one)
                        .and_then(|x| x.min(&nv))
                        .and_then(|x| x.sub_(&one)),
                    "data gather: clamp",
                )?,
                Some(_) => {
                    // An `error` axis: the spec cannot fault (checked above),
                    // so no element reaches it; `at` reads position 0 there.
                    self.wrap(inside.select(&in_pos, &zero_i), "data gather: error axis")?
                }
                None => {
                    let out_of = self.wrap(inside.not(), "data gather: ghost axis")?;
                    ghost = Some(match ghost {
                        None => out_of,
                        Some(g) => self.wrap(g.or(&out_of), "data gather: ghost")?,
                    });
                    in_pos
                }
            };
            let st = splat_i(strides[d])?;
            off = self.wrap(
                pos.mul_(&st).and_then(|t| off.add_(&t)),
                "data gather: offset",
            )?;
        }
        let g = if dims.is_empty() {
            let o1 = self.wrap(off.reshape(&[1]), "data gather: scalar index")?;
            let g1 = self.wrap(flat.take(&o1, 0), "data gather: take")?;
            self.wrap(g1.reshape(&[]), "data gather: scalar result")?
        } else {
            self.wrap(flat.take(&off, 0), "data gather: take")?
        };
        match ghost {
            None => Ok(g),
            Some(gh) => {
                let zero = self.splat(0.0, &dims)?;
                self.wrap(gh.select(&zero, &g), "data gather: zero ghost")
            }
        }
    }

    // -- gather ------------------------------------------------------------

    /// Lower one precompiled [`GatherPlan`] — a transliteration of
    /// `refexec::exec_gather`'s four stages into XLA:
    ///
    /// 1. fixed source axes -> `slice_in_dim` + `reshape` (drop the axis);
    /// 2. the mapped-axis permutation -> `transpose`;
    /// 3. broadcast axes -> one `broadcast_in_dim`;
    /// 4. the per-axis copy-segment schedule -> nested `slice_in_dim` +
    ///    `concat_in_dim`, with a zero constant for every uncovered (ghost)
    ///    stretch. The schedule is a CARTESIAN product of per-axis segments,
    ///    which is exactly what that nesting expresses; contiguous plans (the
    ///    common shifted-stencil read) collapse to a single slice with no
    ///    concatenation at all.
    ///
    /// The alternative — an XLA `gather` over an explicit index array — would
    /// materialize one s64 index per output element for what is, in every plan
    /// the corpus produces, pure affine data movement.
    fn emit_gather(&self, plan: &GatherPlan, src: &XlaOp) -> R<XlaOp> {
        let mut cur = src.clone();
        // 1. fixed axes, descending so lower axis numbers stay valid.
        for &(d, i0) in &plan.fixed_desc {
            let dims = self.dims(&cur)?;
            if d >= dims.len() {
                return Err(self.err("gather plan fixes an axis the source does not have"));
            }
            let mut nd: Vec<i64> = dims.iter().map(|&x| x as i64).collect();
            nd.remove(d);
            cur = self.wrap(
                cur.slice_in_dim(i0 as i64, i0 as i64 + 1, 1, d as i64)
                    .and_then(|s| s.reshape(&nd)),
                "gather: fixed axis",
            )?;
        }
        // 2. permutation of the remaining source axes.
        if plan.perm.len() > 1 && !plan.perm.iter().enumerate().all(|(i, &p)| i == p) {
            let perm: Vec<i64> = plan.perm.iter().map(|&x| x as i64).collect();
            cur = self.wrap(cur.transpose(&perm), "gather: transpose")?;
        }
        // 3. broadcast axes.
        let out_ndim = plan.shape.len();
        let mapped_axes: Vec<i64> = (0..out_ndim)
            .filter(|&a| plan.mapped[a])
            .map(|a| a as i64)
            .collect();
        let cur_dims = self.dims(&cur)?;
        if cur_dims.len() != mapped_axes.len() {
            return Err(self.err(format!(
                "gather plan maps {} source axes but {} output axes are marked mapped",
                cur_dims.len(),
                mapped_axes.len()
            )));
        }
        if out_ndim > 0 {
            let mut bshape: Vec<i64> = Vec::with_capacity(out_ndim);
            let mut k = 0usize;
            for a in 0..out_ndim {
                if plan.mapped[a] {
                    bshape.push(cur_dims[k] as i64);
                    k += 1;
                } else {
                    bshape.push(plan.shape[a] as i64);
                }
            }
            if bshape.len() != cur_dims.len()
                || !mapped_axes
                    .iter()
                    .enumerate()
                    .all(|(i, &a)| a as usize == i)
            {
                cur = self.wrap(
                    cur.broadcast_in_dim(&bshape, &mapped_axes),
                    "gather: broadcast_in_dim",
                )?;
            }
        }
        // 4. the copy-segment schedule.
        self.emit_segments(&cur, plan, 0)
    }

    fn emit_segments(&self, cur: &XlaOp, plan: &GatherPlan, d: usize) -> R<XlaOp> {
        if d == plan.shape.len() {
            return Ok(cur.clone());
        }
        let extent = plan.shape[d];
        let mut segs: Vec<(usize, usize, usize)> = plan.segs[d].to_vec();
        segs.sort_by_key(|s| s.0);
        // Fast path: one segment covering the whole axis with no offset.
        if segs.len() == 1 && segs[0] == (0, extent, 0) {
            let cd = self.dims(cur)?;
            if cd[d] == extent {
                return self.emit_segments(cur, plan, d + 1);
            }
        }
        let cd = self.dims(cur)?;
        let piece_zeros = |len: usize| -> R<XlaOp> {
            let mut shape: Vec<usize> = cd.clone();
            shape[d] = len;
            for (e, s) in shape.iter_mut().enumerate().skip(d + 1) {
                *s = plan.shape[e];
            }
            self.zeros(&shape)
        };
        let mut pieces: Vec<XlaOp> = Vec::new();
        let mut next = 0usize;
        for (o, l, s) in segs {
            if o < next {
                return Err(self.err("gather plan segments overlap along an axis"));
            }
            if o > next {
                pieces.push(piece_zeros(o - next)?);
            }
            let sl = self.wrap(
                cur.slice_in_dim(s as i64, (s + l) as i64, 1, d as i64),
                "gather: segment slice",
            )?;
            pieces.push(self.emit_segments(&sl, plan, d + 1)?);
            next = o + l;
        }
        if next > extent {
            return Err(self.err("gather plan segments run past the output extent"));
        }
        if next < extent {
            pieces.push(piece_zeros(extent - next)?);
        }
        match pieces.len() {
            0 => Err(self.err("gather plan has no segments and no extent along an axis")),
            1 => Ok(pieces.remove(0)),
            _ => {
                let head = pieces.remove(0);
                self.wrap(
                    head.concat_in_dim(&pieces, d as i64),
                    "gather: concat_in_dim",
                )
            }
        }
    }

    // -- dy ----------------------------------------------------------------

    /// Apply one [`DyWrite`] to the accumulator block of its variable.
    ///
    /// `refexec` writes straight into the flat, COLUMN-MAJOR `dy`. Here each
    /// variable keeps a ROW-MAJOR block over its box in the program's
    /// coordinates ([`Self::layout_box`]), so a write is a plain
    /// `dynamic_update_slice` at `dest_lo` rather than a strided scatter, and
    /// [`Self::assemble_du`] flattens the set (an axis-reversed block is
    /// already column-major; a logical one is relabelled there).
    fn emit_dy_write(&mut self, w: &DyWrite) -> R<()> {
        if w.scatter.is_some() {
            return Err(self.err(
                "a state derivative whose left-hand side is not a constant shift of its \
                 output indices (a per-cell dy scatter) has no XLA lowering",
            ));
        }
        // `DyWrite::var` is only meaningful for the ARRAY form. A scalar rule
        // (`RhsRule::Scalar` / `IndexedScalar`) carries `var: 0` as a dummy
        // and addresses `dy` by the absolute flat slot in `scalar_flat`, so
        // its owning variable has to be found from that slot instead — using
        // `var` there would write into whichever variable happens to sit
        // first in the layout.
        let vi = match w.scalar_flat {
            Some(flat) => self.var_owning_slot(flat)?,
            None => {
                let sv = &self.prog.state_vars[w.var as usize];
                *self.var_ix.get(&sv.name).ok_or_else(|| {
                    self.err(format!("dy write names unknown variable {}", sv.name))
                })?
            }
        };
        let (var_name, vs) = &self.var_order[vi];
        let var_name = var_name.clone();
        let logical: Vec<usize> = vs.shape.clone();
        let shape: Vec<usize> = self.layout_box(&logical);
        let var_offset = vs.flat_offset;
        let val = self.slots[w.slot as usize]
            .clone()
            .ok_or_else(|| self.err("dy-write slot is undefined"))?;
        let val_dims = self.dims(&val)?;

        // Subset form: a write of a literal `+0.0` into a block nothing has
        // written leaves it out of the output (the host zeroes it), so a
        // document that writes `D(x) = 0` for the states it does not advance
        // moves none of them.
        if self.lazy.is_some() && self.blocks[vi].is_none() && self.is_zero_slot(w.slot) {
            return Ok(());
        }
        let cur = match &self.blocks[vi] {
            Some(b) => b.clone(),
            None => self.zeros(&shape)?,
        };

        let next = match w.scalar_flat {
            Some(flat) => {
                // A scalar rule writing ONE flat slot: decode its
                // column-major position inside the variable's box.
                if !val_dims.is_empty() {
                    return Err(self.err("scalar dy write with an array value"));
                }
                if shape.is_empty() {
                    val
                } else {
                    let mut rem = flat - var_offset;
                    let mut multi = vec![0usize; logical.len()];
                    for d in 0..logical.len() {
                        multi[d] = rem % logical[d];
                        rem /= logical[d];
                    }
                    if rem != 0 {
                        return Err(self.err("scalar dy write lands past its variable block"));
                    }
                    let multi = self.layout_box(&multi);
                    let ones: Vec<i64> = shape.iter().map(|_| 1i64).collect();
                    let upd = self.wrap(val.reshape(&ones), "dy write: reshape scalar")?;
                    let starts: Vec<XlaOp> = multi
                        .iter()
                        .map(|&x| self.ci(x as i64))
                        .collect::<R<Vec<_>>>()?;
                    self.wrap(
                        cur.dynamic_update_slice(&upd, &starts),
                        "dy write: dynamic_update_slice",
                    )?
                }
            }
            None => {
                if shape.is_empty() {
                    if !val_dims.is_empty() {
                        return Err(self.err("array dy write into a 0-d variable"));
                    }
                    val
                } else {
                    if val_dims.len() != shape.len() {
                        return Err(self.err(format!(
                            "dy write value has rank {} but variable {var_name} has rank {}",
                            val_dims.len(),
                            shape.len()
                        )));
                    }
                    let starts: Vec<XlaOp> = w
                        .dest_lo
                        .iter()
                        .map(|&x| self.ci(x as i64))
                        .collect::<R<Vec<_>>>()?;
                    self.wrap(
                        cur.dynamic_update_slice(&val, &starts),
                        "dy write: dynamic_update_slice",
                    )?
                }
            }
        };
        self.blocks[vi] = Some(next);
        Ok(())
    }

    /// Lower a single-axis [`Instr::Reduce`] over a MAJOR axis (one with a
    /// non-trivial axis after it) as `reduce`s over chunks of at most
    /// [`MAJOR_REDUCE_CHUNK`] terms along it, combined in ascending chunk
    /// order. `None` when the reduction is not of that kind or the axis is no
    /// longer than one chunk; the caller then emits it as before.
    ///
    /// XLA:CPU emits a fused `reduce` as a loop over the output elements with
    /// the folded axis innermost, so a major folded axis is read at a stride
    /// of the whole trailing box. That is the common case in an axis-reversed
    /// program ([`TapeProgram::col_major`]), where a contraction's summed
    /// index, logically last, becomes the first axis: a constant-triangular
    /// cumulative integral or a data-dependent overlap contraction such as
    /// WSM6 sedimentation's (`f64[40,41,40,40]` folded over axis 0). Short
    /// chunks keep each output element's strided walk short and let XLA
    /// vectorize the chunk reductions along the trailing axes, with the
    /// chunk's producer still fused in. Measured in the 3-D WRF storm, against
    /// one `reduce` (or the 32-term chunks below) over the major axis:
    /// sedimentation 149 -> 68 ms per call, the acoustic step's right-hand
    /// side 10.4 -> 8.0 ms; 2-, 3-, 4-, 5- and 8-term chunks and an ordered or
    /// pairwise fold of single planes were each slower on some document.
    ///
    /// Like any `reduce` here this pins no association (module docs).
    fn emit_major_reduce(
        &self,
        op: BinCode,
        init: f64,
        src: &XlaOp,
        dims: &[usize],
        axes: &[u8],
    ) -> R<Option<XlaOp>> {
        let [ax] = axes else { return Ok(None) };
        let ax = *ax as usize;
        let len = dims[ax];
        let trailing: usize = dims[ax + 1..].iter().product();
        if trailing <= 1 || len <= MAJOR_REDUCE_CHUNK {
            return Ok(None);
        }
        let init_op = self.c(init)?;
        let fold = [ax as i64];
        let mut acc: Option<XlaOp> = None;
        let mut lo = 0usize;
        while lo < len {
            let hi = (lo + MAJOR_REDUCE_CHUNK).min(len);
            let kernel = self.reduce_computation(op)?;
            let part = self.wrap(
                src.slice_in_dim(lo as i64, hi as i64, 1, ax as i64)
                    .and_then(|p| p.reduce(init_op.clone(), kernel, &fold, false)),
                "major reduce: chunk",
            )?;
            acc = Some(match acc {
                None => part,
                Some(a) => self.bin(op, &a, &part)?,
            });
            lo = hi;
        }
        Ok(acc)
    }

    /// The scalar `(a, b) -> kernel(op)(a, b)` sub-computation an
    /// [`Instr::Reduce`] folds with, on its own [`XlaBuilder`] (XLA requires
    /// the reducer to be a separate computation).
    fn reduce_computation(&self, op: BinCode) -> R<XlaComputation> {
        let rb = XlaBuilder::new("reduce_kernel");
        let a = rb
            .parameter(0, f64::TY, &[], "a")
            .map_err(|e| self.err(format!("reduce kernel parameter a: {e}")))?;
        let b = rb
            .parameter(1, f64::TY, &[], "b")
            .map_err(|e| self.err(format!("reduce kernel parameter b: {e}")))?;
        let body = self.bin(op, &a, &b)?;
        body.build()
            .map_err(|e| self.err(format!("reduce kernel build: {e}")))
    }

    /// Lower one [`Instr::TableGather`]: the source flattened row-major, one
    /// `take` at the build-time positions, and the ghost positions selected
    /// to `+0.0`.
    fn emit_table_gather(&self, src: &XlaOp, dims: &[usize], pos: &[u32]) -> R<XlaOp> {
        let n: usize = dims.iter().product::<usize>().max(1);
        let flat = self.wrap(src.reshape(&[n as i64]), "table gather: flatten")?;
        let at: Vec<i64> = pos
            .iter()
            .map(|&p| if p == GATHER_GHOST { 0 } else { p as i64 })
            .collect();
        let at = self.wrap(self.b.constant_r1(&at[..]), "table gather: positions")?;
        let taken = self.wrap(flat.take(&at, 0), "table gather: take")?;
        if !pos.contains(&GATHER_GHOST) {
            return Ok(taken);
        }
        let live: Vec<f64> = pos
            .iter()
            .map(|&p| if p == GATHER_GHOST { 0.0 } else { 1.0 })
            .collect();
        let live = self.wrap(self.b.constant_r1(&live[..]), "table gather: live mask")?;
        let z = self.splat_like(&taken, 0.0)?;
        let keep = self.wrap(live.ne(&z), "table gather: live != 0")?;
        self.wrap(keep.select(&taken, &z), "table gather: ghost")
    }

    /// Lower one [`Instr::SegReduce`] as a scatter-combine of each term into
    /// its output cell, excluded terms first replaced by the identity. Like
    /// [`Instr::Reduce`] this is equal to the interpreter numerically, not
    /// bit for bit: XLA does not order the updates a scatter combines.
    /// Returns the flat `n_out` result.
    fn emit_seg_reduce(
        &self,
        op: BinCode,
        init: f64,
        terms: &XlaOp,
        mask: Option<&XlaOp>,
        rows: &[u32],
    ) -> R<XlaOp> {
        let n_out = rows.len() - 1;
        let m = rows[n_out] as usize;
        let base = {
            let c = self.c(init)?;
            self.wrap(c.broadcast(&[n_out as i64]), "segmented reduce: identity")?
        };
        if m == 0 {
            return Ok(base);
        }
        let terms = match mask {
            None => terms.clone(),
            Some(mk) => {
                let z = self.splat_like(mk, 0.0)?;
                let keep = self.wrap(mk.ne(&z), "segmented reduce: mask != 0")?;
                let id = self.splat_like(terms, init)?;
                self.wrap(keep.select(terms, &id), "segmented reduce: mask")?
            }
        };
        let mut cell: Vec<i64> = Vec::with_capacity(m);
        for c in 0..n_out {
            cell.extend(std::iter::repeat_n(
                c as i64,
                (rows[c + 1] - rows[c]) as usize,
            ));
        }
        let cell = self.wrap(
            self.b
                .constant_r1(&cell[..])
                .and_then(|c| c.reshape(&[m as i64, 1])),
            "segmented reduce: cell ids",
        )?;
        let comp = self.reduce_computation(op)?;
        self.wrap(
            base.scatter(&cell, &terms, &comp, &[], &[0], &[0], 1),
            "segmented reduce: scatter",
        )
    }

    /// Lower one [`Instr::Scan`] as ONE `while` loop over the scanned axis,
    /// so the program's size does not grow with the scan's length.
    ///
    /// The loop carries `(k, src, acc, out)`: step `k` slices plane `k` of
    /// `src`, combines it into the running `acc` (a plane-shaped value), and
    /// writes the inclusive or exclusive partial into plane `k` of `out`.
    /// Planes are folded strictly in ascending order, one elementwise combine
    /// per step, so every position folds its terms in the tape's own
    /// association: this lowering adds no reordering of its own.
    #[allow(clippy::too_many_arguments)]
    fn emit_scan_loop(
        &self,
        op: BinCode,
        init: f64,
        src: &XlaOp,
        dims: &[usize],
        ax: usize,
        inclusive: bool,
        reverse: bool,
    ) -> R<XlaOp> {
        use xla::Shape;
        let full: Vec<i64> = dims.iter().map(|&x| x as i64).collect();
        let mut plane = full.clone();
        plane[ax] = 1;
        let carried = Shape::tuple(vec![
            Shape::array::<i64>(vec![]),
            Shape::array::<f64>(full.clone()),
            Shape::array::<f64>(plane.clone()),
            Shape::array::<f64>(full.clone()),
        ]);
        let n = full[ax];

        let cb = XlaBuilder::new("scan_cond");
        let st = self.wrap(cb.parameter_s(0, &carried, "st"), "scan cond: parameter")?;
        let k = self.wrap(st.get_tuple_element(0), "scan cond: k")?;
        let bound = self.wrap(cb.c0(n), "scan cond: bound")?;
        let cond = self.wrap(k.lt(&bound), "scan cond: k < n")?;
        let cond = cond
            .build()
            .map_err(|e| self.err(format!("scan cond build: {e}")))?;

        let bb = XlaBuilder::new("scan_body");
        let st = self.wrap(bb.parameter_s(0, &carried, "st"), "scan body: parameter")?;
        let part = |i: i64| self.wrap(st.get_tuple_element(i), "scan body: unpack");
        let (k, s, acc, out) = (part(0)?, part(1)?, part(2)?, part(3)?);
        let zero = self.wrap(bb.c0(0i64), "scan body: zero")?;
        // Step `k` visits plane `k`, or plane `n - 1 - k` for a reverse scan.
        let pos = if reverse {
            let last = self.wrap(bb.c0(n - 1), "scan body: last")?;
            self.wrap(last.sub_(&k), "scan body: n - 1 - k")?
        } else {
            k.clone()
        };
        let starts: Vec<XlaOp> = (0..full.len())
            .map(|d| if d == ax { pos.clone() } else { zero.clone() })
            .collect();
        let pl = self.wrap(s.dynamic_slice(&starts, &plane), "scan body: plane")?;
        let next = self.bin(op, &acc, &pl)?;
        let written = if inclusive { &next } else { &acc };
        let out = self.wrap(
            out.dynamic_update_slice(written, &starts),
            "scan body: write plane",
        )?;
        let one = self.wrap(bb.c0(1i64), "scan body: one")?;
        let k1 = self.wrap(k.add_(&one), "scan body: k + 1")?;
        let body = self.wrap(bb.tuple(&[k1, s, next, out]), "scan body: pack")?;
        let body = body
            .build()
            .map_err(|e| self.err(format!("scan body build: {e}")))?;

        let acc0 = {
            let c = self.c(init)?;
            self.wrap(c.broadcast(&plane), "scan: initial accumulator")?
        };
        let start = self.wrap(
            self.b
                .tuple(&[self.ci(0)?, src.clone(), acc0, self.zeros(dims)?]),
            "scan: initial state",
        )?;
        let res = self.wrap(XlaOp::while_(cond, body, start), "scan: while")?;
        self.wrap(res.get_tuple_element(3), "scan: result")
    }

    /// The variable whose flat block contains `flat`.
    fn var_owning_slot(&self, flat: usize) -> R<usize> {
        for (i, (_, vs)) in self.var_order.iter().enumerate() {
            let n: usize = vs.shape.iter().product::<usize>().max(1);
            if flat >= vs.flat_offset && flat < vs.flat_offset + n {
                return Ok(i);
            }
        }
        Err(self.err(format!(
            "scalar dy write addresses flat slot {flat}, which lies in no variable block"
        )))
    }

    /// Concatenate the per-variable blocks into the flat, column-major `du`.
    fn assemble_du(&mut self) -> R<XlaOp> {
        self.cur_rule = "<program>".to_string();
        let subset = self.lazy.is_some();
        let mut flat: Vec<XlaOp> = Vec::with_capacity(self.var_order.len());
        let mut outputs = Vec::new();
        for (i, (_, vs)) in self.var_order.iter().enumerate() {
            let n: usize = vs.shape.iter().product::<usize>().max(1);
            let blk = match &self.blocks[i] {
                Some(b) => b.clone(),
                None if subset => continue,
                None => self.zeros(&self.layout_box(&vs.shape))?,
            };
            outputs.push((vs.flat_offset, n));
            let f = if vs.shape.is_empty() {
                self.wrap(blk.reshape(&[1]), "du: reshape scalar block")?
            } else if self.prog.col_major || super::layout::order_free(&vs.shape) {
                // The block is over the reversed box: row-major there is
                // column-major over the logical one, so this is a bitcast.
                self.wrap(blk.reshape(&[n as i64]), "du: flatten block")?
            } else {
                // Row-major -> column-major is the reversing transpose.
                let perm: Vec<i64> = (0..vs.shape.len() as i64).rev().collect();
                self.wrap(
                    blk.transpose(&perm).and_then(|b| b.reshape(&[n as i64])),
                    "du: relabel block",
                )?
            };
            flat.push(f);
        }
        self.outputs = outputs;
        match flat.len() {
            0 => self.zeros(&[0]),
            1 => Ok(flat.remove(0)),
            _ => {
                let head = flat.remove(0);
                self.wrap(head.concat_in_dim(&flat, 0), "du: concat")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`Emitter::count_search`] against a direct count, over a
    /// non-decreasing window with signed zeros (in both orders) and
    /// duplicates, for every relation, at queries on, between and outside
    /// the keys, NaN and both infinities. Unsorted keys and NaN keys reach
    /// the bisection through the lowering's sorted copy, which the template
    /// tests run end to end.
    #[test]
    fn bisection_counts_what_a_direct_count_counts() {
        if std::env::var_os("XLA_EXTENSION_DIR").is_none() {
            eprintln!("SKIP: XLA_EXTENSION_DIR is unset");
            return;
        }
        let mut q = vec![
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            0.0,
            -0.0,
            -3.0,
            9.0,
        ];
        let mut keys: Vec<f64> = (0..70)
            .map(|j| ((j * 37) % 23) as f64 * 0.25 - 2.0)
            .collect();
        keys.sort_by(|a, b| a.partial_cmp(b).expect("no NaN key"));
        let z = keys.iter().position(|&k| k == 0.0).expect("a zero key");
        keys[z] = -0.0;
        keys.insert(z, 0.0);
        keys.insert(z, -0.0);
        assert!(non_decreasing(keys.len(), |j| keys[j]));
        for &k in keys.iter().filter(|k| k.is_finite()) {
            q.extend([k, k + 0.125]);
        }
        let n = q.len();
        let d = super::super::test_support::doc(
            serde_json::json!({"u": {"type": "unknown", "shape": ["i"]}}),
            vec![super::super::test_support::d_eq(
                "u",
                n as i64,
                serde_json::json!({"op": "neg", "args": [{"op": "index", "args": ["u", "i"]}]}),
            )],
        );
        let compiled = super::super::test_support::compile(d);
        let (prog, _) = compiled.build_tape_layout(&HashSet::new(), None, false);
        let prog = prog.expect("tape");
        let client = crate::xla_runtime::client().expect("client");
        for rel in [CountRel::Le, CountRel::Lt, CountRel::Ge, CountRel::Gt] {
            let b = XlaBuilder::new("count_search_probe");
            let em = Emitter::new(&b, &prog, &compiled).expect("emitter");
            let kv = b.constant_r1(&keys[..]).expect("keys");
            let c = em
                .count_search(rel, &kv, keys.len(), &[n], &em.u)
                .expect("bisection");
            let exe = client.compile(&c.build().expect("build")).expect("compile");
            let args = [
                xla::Literal::vec1(&q),
                xla::Literal::vec1(&vec![0.0f64; prog.params_len.max(1)]),
                xla::Literal::scalar(0.0f64),
            ];
            let out = exe.execute::<xla::Literal>(&args).expect("execute");
            let mut got = vec![0.0f64; n];
            out[0][0].copy_raw_to_host_sync(&mut got, 0).expect("copy");
            for (x, g) in q.iter().zip(&got) {
                let want = keys.iter().filter(|&&k| rel.holds(k, *x)).count() as f64;
                assert_eq!(g.to_bits(), want.to_bits(), "{rel:?} at {x}: {g} vs {want}");
            }
        }
    }
}
