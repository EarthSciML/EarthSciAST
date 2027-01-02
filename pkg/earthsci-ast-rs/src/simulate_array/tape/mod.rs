//! Tape compilation and execution.
//!
//! Compiles a model's observed + RHS rule set into a flat instruction program
//! ([`TapeProgram`]) with build-time value numbering (subsuming the runtime
//! CSE overlay for taped rules), cadence-sectioned instruction streams
//! (CONST / SEGMENT / CONTINUOUS), liveness-based slab coloring, `dy` scatter
//! descriptors and observed exports (Step 3a), and executes it as the
//! DEFAULT production RHS hot path through the fast slab executor in
//! [`exec`] (Step 3b): a model builds the program once, keeps it
//! ([`TapeCache`]), and each segment's RHS scratch runs it. Which evaluator runs is the caller's
//! choice of compiler (API_SPEC §5.8) and nothing else: `native` is this
//! tape, `interpreter` is the per-cell oracle. Under `native` the tape also
//! serves the finite-difference Jacobian closure and the observed passes
//! (the build-time materialization of static observeds, the per-segment seed
//! and the observeds reported at output times; see `tape_serves_passes`).
//! `debug_eval_rhs` is the oracle and never runs the tape.
//!
//! ## Instruction set
//!
//! [`ir`] defines it and fixes each instruction's element semantics; the
//! short version is that everything is straight-line and shape-static.
//! Elementwise work is [`Instr::Bin`] / [`Instr::Un`] / [`Instr::Neg`] /
//! [`Instr::Select`] (and, after the Step 4 fusion pass, [`Instr::Fused`]);
//! data movement is [`Instr::Gather`] / [`Instr::LoadElem`] /
//! [`Instr::Copy`] / [`Instr::Region`] / [`Instr::Fill`] / [`Instr::Ramp`];
//! control flow is the one structured [`Instr::JmpIfZero`]; and the
//! boundaries with the rest of the runtime are [`Instr::Export`],
//! [`Instr::DyWrite`] and [`Instr::LoadForcing`] (the forcing buffer, read in
//! the CONST or SEGMENT section).
//!
//! There is no instruction that hands a rule to the per-cell oracle. A
//! program exists only when every rule lowered; a build with a rule the tape
//! cannot express yields a [`DeclinedTape`] instead, which names each
//! declined rule and its reason and holds nothing to execute. So `native`,
//! which runs nothing but this tape, cannot reach per-cell evaluation: the
//! per-cell code lives only in the interpreter (`evaluate_rhs_legacy`, the
//! observed passes), which the historical routing runs for a model whose tape
//! declined.
//!
//! Two instructions carry data or a fold rather than a per-element map, and
//! both exist so a whole downstream cone of rules stops declining:
//!
//! * [`Instr::ConstArray`] materializes an inline array literal into a
//!   CONST-section slot — one instruction and one store per solve, whatever
//!   the literal's size, with the payload on
//!   [`ProgramTables::const_data`]. Without it an array-valued `const` had no
//!   representation at all (`Operand::Lit` is one `f64`; `Fill` broadcasts
//!   one scalar), so every reader of such a constant bailed.
//! * [`Instr::Reduce`] folds a source box over a set of axes with a binary
//!   kernel, visiting the source in ROW-MAJOR order — which is the per-cell
//!   oracle's contraction odometer, so a rank-0 `faq` (every index
//!   contracted, scalar result) folds the same terms in the same
//!   association the interpreter would.
//!
//! A rule that reads an observed whose own rule declined declines too, at
//! the read: there is no operand for a value that is not on the tape, so the
//! decline list names the producer and every rule that reads it.

#[cfg(test)]
mod array_tests;
mod batch;
#[cfg(test)]
mod batch_tests;
mod census;
#[cfg(test)]
mod closed_template_tests;
mod const_pool;
#[cfg(test)]
mod covered_regions_tests;
#[cfg(test)]
mod data_gather_tests;
mod dedup;
mod exec;
#[cfg(test)]
mod forcing_tests;
mod fuse;
#[cfg(test)]
mod interp_template_tests;
mod ir;
#[cfg(test)]
mod keep_reads_tests;
mod kept_reach;
#[cfg(test)]
mod kept_reach_tests;
#[cfg(test)]
mod known_at_build_tests;
mod lane_lists;
#[cfg(test)]
mod lane_lists_tests;
mod layout;
mod lower;
#[cfg(test)]
pub(super) use lower::FOLDS;
#[cfg(test)]
mod lowering_limit_tests;
#[cfg(test)]
mod makearray_index_tests;
mod narrow;
#[cfg(test)]
mod narrow_tests;
mod narrow_work;
#[cfg(test)]
mod narrow_work_tests;
#[cfg(test)]
mod passes_tests;
mod positions;
mod prepared;
mod prune;
#[cfg(test)]
mod recurrence_group_tests;
#[cfg(test)]
mod refexec;
#[cfg(test)]
mod repeat_reads_tests;
mod reroll;
mod scan_shift;
#[cfg(test)]
mod scatter_tests;
mod shared_consts;
#[cfg(test)]
mod short_pattern_tests;
mod sink;
mod slab;
#[cfg(test)]
mod sweep_rows_tests;
#[cfg(test)]
mod table_read_rows_tests;
mod table_sum;
#[cfg(test)]
mod table_sum_tests;
mod taken_branch;
#[cfg(test)]
mod taken_branch_tests;
#[cfg(test)]
mod template_fixtures;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tuple_tests;
#[cfg(all(test, feature = "xla"))]
mod xla_atan_tests;
#[cfg(all(test, feature = "xla"))]
mod xla_sweep_tests;
#[cfg(all(test, feature = "xla"))]
mod xla_template_tests;
// Phase 2: the XLA emitter over this IR (feature `xla`, OFF by default). Last
// in the list because it is the only optional one.
#[cfg(feature = "xla")]
pub mod xla_emit;
#[cfg(feature = "xla")]
mod xla_pow;

pub use census::{BranchUse, CallSelects, CondDepends, SelectCensus, SelectUse, TapeCensus};
pub(crate) use census::{census as tape_census, select_census};
pub(crate) use exec::SelectProbe;
pub(in crate::simulate_array) use exec::{
    CallInputs, ForcingView, TapeCtx, ZeroDy, run_tape_call, run_tape_inputs,
};
#[cfg(feature = "xla")]
pub(crate) use exec::{forcing_len, load_forcing_slot};
#[cfg(test)]
pub(crate) use exec::{reach_runs, section_primes};
pub(crate) use ir::*;
/// The promoted-box budget, for tests that size a contraction past it.
#[doc(hidden)]
pub use lower::MAX_PROMOTED_ELEMS;
pub(crate) use lower::StandaloneError;
pub(in crate::simulate_array) use lower::baked_join_key_params;
use lower::build_tape_program;
#[cfg(test)]
pub(in crate::simulate_array) use lower::take_sub_box_key_comparisons;
pub(crate) use lower::{TileAxisDom, TileLowering, TileObserved, TilePiece};
pub(in crate::simulate_array) use lower::{
    collect_variable_names, eval_standalone_rule, rhs_rule_writes_plus_zero,
};

use super::ArrayCompiled;
use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt;
use std::rc::Rc;

/// Human-readable summary of one tape build. Public so external diagnostics
/// (the `tape_report` example) can print it; the program itself stays
/// crate-internal.
#[derive(Debug, Clone, Default)]
pub struct TapeBuildReport {
    /// Total rules considered (observed + RHS).
    pub n_rules: usize,
    /// Rules fully lowered onto the tape.
    pub n_taped: usize,
    /// `(rule name, deepest bail reason)` for every rule that did not lower.
    /// Non-empty means the build produced no program at all (the instruction
    /// counts below are then zero): the model runs on the interpreter under
    /// the historical routing, and a strict compiler refuses it.
    pub fallbacks: Vec<(String, String)>,
    pub n_instr_const: usize,
    pub n_instr_segment: usize,
    pub n_instr_continuous: usize,
    /// Instruction counts per opcode, whole program, descending.
    pub opcode_counts: Vec<(String, usize)>,
    pub n_slots: usize,
    pub n_storages: usize,
    pub n_gather_plans: usize,
    pub n_exports: usize,
    pub n_dy_writes: usize,
    /// Total slab size in bytes (all storages, `f64`).
    pub slab_bytes: usize,
    /// Dedicated (cross-section-live) CONST storage bytes.
    pub slab_bytes_const: usize,
    /// Dedicated SEGMENT storage bytes.
    pub slab_bytes_segment: usize,
    /// Recycled (within-section) storage bytes.
    pub slab_bytes_recycled: usize,
    /// Build-time value-numbering hits served from the scope-local memo.
    pub vn_scope_hits: usize,
    /// Hits served from the cross-rule (box-pure) hoist map.
    pub vn_hoist_hits: usize,
    /// Step 4: kernel-fusion diagnostics (all-zero when fusion is disabled).
    pub fuse: FuseStats,
    /// Compiled operator definitions (esm-spec §9.6.4): the functions the
    /// program calls, each compiled once.
    pub n_functions: usize,
    /// `Call` instructions: one per reference the program evaluates.
    pub n_calls: usize,
    /// Instructions inside the function programs, after their fusion.
    pub n_function_instrs: usize,
    /// Instructions inside the function programs before fusion.
    pub n_function_instrs_unfused: usize,
    /// Batches of calls of one function that run as one execution
    /// (`TapeProgram::call_batches`), in the program and in every function.
    pub n_call_batches: usize,
    /// The calls those batches hold.
    pub n_batched_calls: usize,
    /// Every backend pass that exists for the backend this tape was built
    /// for, in pass order: whether it ran and how often it fired
    /// (esm-libraries-spec §2.5.14).
    pub passes: Vec<crate::passes::PassRecord>,
}

impl fmt::Display for TapeBuildReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "tape build report")?;
        writeln!(
            f,
            "  rules: {} taped / {} declined (of {})",
            self.n_taped,
            self.fallbacks.len(),
            self.n_rules
        )?;
        for (name, reason) in &self.fallbacks {
            writeln!(f, "    declined {name}: {reason}")?;
        }
        if !self.fallbacks.is_empty() {
            return writeln!(f, "  no program: a declined rule leaves no tape");
        }
        writeln!(
            f,
            "  instructions: {} CONST + {} SEGMENT + {} CONTINUOUS = {}",
            self.n_instr_const,
            self.n_instr_segment,
            self.n_instr_continuous,
            self.n_instr_const + self.n_instr_segment + self.n_instr_continuous
        )?;
        write!(f, "  opcodes:")?;
        for (op, n) in &self.opcode_counts {
            write!(f, " {op}={n}")?;
        }
        writeln!(f)?;
        writeln!(
            f,
            "  slots: {} ({} storages, {} gather plans, {} dy writes, {} exports)",
            self.n_slots, self.n_storages, self.n_gather_plans, self.n_dy_writes, self.n_exports
        )?;
        writeln!(
            f,
            "  slab: {:.2} MiB total ({:.2} MiB CONST + {:.2} MiB SEGMENT dedicated, {:.2} MiB recycled)",
            self.slab_bytes as f64 / (1024.0 * 1024.0),
            self.slab_bytes_const as f64 / (1024.0 * 1024.0),
            self.slab_bytes_segment as f64 / (1024.0 * 1024.0),
            self.slab_bytes_recycled as f64 / (1024.0 * 1024.0),
        )?;
        writeln!(
            f,
            "  value numbering: {} scope hits, {} hoist hits",
            self.vn_scope_hits, self.vn_hoist_hits
        )?;
        if self.n_functions > 0 {
            writeln!(
                f,
                "  functions: {} compiled ({} instructions, {} before fusion), {} call instructions",
                self.n_functions,
                self.n_function_instrs,
                self.n_function_instrs_unfused,
                self.n_calls
            )?;
            writeln!(
                f,
                "  call batches: {} holding {} calls (program and function bodies)",
                self.n_call_batches, self.n_batched_calls
            )?;
        }
        if self.fuse.n_groups > 0 {
            writeln!(
                f,
                "  fusion: {} -> {} instructions; {} groups absorbing {} \
                 ({} gathers folded, {} kept, {} reductions folded); group sizes \
                 [2-3]={} [4-7]={} [8-15]={} [16-31]={} [32-63]={} [64+]={}",
                self.fuse.instrs_before,
                self.fuse.instrs_after,
                self.fuse.n_groups,
                self.fuse.n_member_instrs,
                self.fuse.n_gathers_folded,
                self.fuse.n_gathers_kept,
                self.fuse.n_reduces_folded,
                self.fuse.group_size_hist[0],
                self.fuse.group_size_hist[1],
                self.fuse.group_size_hist[2],
                self.fuse.group_size_hist[3],
                self.fuse.group_size_hist[4],
                self.fuse.group_size_hist[5],
            )?;
        }
        Ok(())
    }
}

/// Where ONE rule of a model landed, for `compiler_report` (API_SPEC §5.8).
///
/// Deliberately plain data rather than a borrow of the program: the record
/// lives on the Problem, apart from the program the model keeps.
#[derive(Clone, Debug)]
pub(crate) struct TapeRuleRecord {
    /// The rule's variable name, as the compiled model spells it (the caller
    /// qualifies it with the component).
    pub name: String,
    /// `"observed"` or `"state derivative"`.
    pub kind: &'static str,
    /// The cadence tier the rule runs at: `"const"` (once per solve, at
    /// setup), `"segment"` (once per forcing-refresh segment) or
    /// `"continuous"` (every right-hand-side call).
    pub cadence: &'static str,
    /// `None` when the rule lowered onto the tape; otherwise the DEEPEST
    /// decline reason reached while trying (and the model has no tape).
    pub fallback_reason: Option<String>,
}

/// Assemble the report from a finished program.
pub(crate) fn make_report(
    prog: &TapeProgram,
    vn_hits: (usize, usize),
    backend: &'static str,
) -> TapeBuildReport {
    let mut opcode_counts: std::collections::HashMap<&'static str, usize> =
        std::collections::HashMap::new();
    for i in &prog.instrs {
        *opcode_counts.entry(i.opcode()).or_insert(0) += 1;
    }
    let mut opcode_counts: Vec<(String, usize)> = opcode_counts
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
    opcode_counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let n_cont = prog.instrs.len() - (prog.n_const + prog.n_segment) as usize;
    TapeBuildReport {
        n_rules: prog.rules.len(),
        n_taped: prog.rules.len(),
        fallbacks: Vec::new(),
        n_instr_const: prog.n_const as usize,
        n_instr_segment: prog.n_segment as usize,
        n_instr_continuous: n_cont,
        opcode_counts,
        n_slots: prog.tables.slots.len(),
        n_storages: prog.slab.storages.len(),
        n_gather_plans: prog.tables.plans.len(),
        n_exports: prog.exports.len(),
        n_dy_writes: prog.tables.dy_writes.len(),
        slab_bytes: prog.slab.total_elems * 8,
        slab_bytes_const: prog.slab.const_elems * 8,
        slab_bytes_segment: prog.slab.segment_elems * 8,
        slab_bytes_recycled: prog.slab.recycled_elems * 8,
        vn_scope_hits: vn_hits.0,
        vn_hoist_hits: vn_hits.1,
        fuse: prog.fuse_stats.clone(),
        n_functions: prog.funcs.len(),
        n_calls: prog.tables.calls.len(),
        n_function_instrs: prog.funcs.iter().map(|f| f.instrs.len()).sum(),
        n_function_instrs_unfused: prog
            .funcs
            .iter()
            .map(|f| {
                if f.fuse_stats.n_groups > 0 {
                    f.fuse_stats.instrs_before
                } else {
                    f.instrs.len()
                }
            })
            .sum(),
        n_call_batches: std::iter::once(prog)
            .chain(prog.funcs.iter().map(|f| &**f))
            .map(|p| p.call_batches.iter().filter(|&&n| n > 1).count())
            .sum(),
        n_batched_calls: std::iter::once(prog)
            .chain(prog.funcs.iter().map(|f| &**f))
            .map(|p| p.call_batches.iter().map(|&n| n as usize).sum::<usize>())
            .sum(),
        passes: prog.pass_counts.backend_records(backend),
    }
}

/// The report of a build that declined: the rule counts and the declined
/// rules, and nothing about a program, because there is none.
pub(crate) fn make_declined_report(
    declined: &DeclinedTape,
    vn_hits: (usize, usize),
    backend: &'static str,
) -> TapeBuildReport {
    let fallbacks = declined.declined_rules();
    TapeBuildReport {
        n_rules: declined.rules.len(),
        n_taped: declined.rules.len() - fallbacks.len(),
        fallbacks,
        vn_scope_hits: vn_hits.0,
        vn_hoist_hits: vn_hits.1,
        passes: declined.pass_counts.backend_records(backend),
        ..TapeBuildReport::default()
    }
}

impl DeclinedTape {
    /// `(rule name, reason)` for every rule that did not lower, in rule order.
    pub(crate) fn declined_rules(&self) -> Vec<(String, String)> {
        self.declines()
            .map(|(r, why)| (r.name.clone(), why.message()))
            .collect()
    }

    /// Every rule that did not lower, with its decline, in rule order.
    pub(crate) fn declines(&self) -> impl Iterator<Item = (&RuleInfo, &Bail)> {
        self.rules
            .iter()
            .zip(&self.reasons)
            .filter_map(|(r, why)| why.as_ref().map(|why| (r, why)))
    }

    /// The strict compilers' refusal of this build (`compiler_refused_rule`
    /// under `compiler`), naming the first declined rule and its decline,
    /// put in `context` when its message does not already mention it.
    pub(crate) fn refusal(
        &self,
        compiler: &'static str,
        context: Option<&str>,
    ) -> crate::simulate::SimulateError {
        let (rule, why) = self
            .declines()
            .next()
            .expect("a declined tape names at least one rule");
        let message = why.message();
        let reason = match context {
            Some(what) if !message.contains(what) => format!("{what}: {message}"),
            _ => message,
        };
        crate::simulate::SimulateError::Compile(
            crate::compile_error::CompileError::CompilerRefusedRule {
                compiler,
                kind: rule.kind_name(),
                rule: rule.name.clone(),
                tier: rule.cadence_name(),
                reason,
            },
        )
    }
}

impl RuleInfo {
    /// `"observed"` or `"state derivative"`, as the compiler report spells it.
    pub(crate) fn kind_name(&self) -> &'static str {
        match self.kind {
            RuleKind::Observed(_) => "observed",
            RuleKind::Rhs(_) => "state derivative",
        }
    }

    /// The cadence tier's name in the compiler report.
    pub(crate) fn cadence_name(&self) -> &'static str {
        match self.cadence {
            Cadence::Const => "const",
            Cadence::Segment => "segment",
            Cadence::Continuous => "continuous",
        }
    }
}

/// Test seam: the program of a build every rule of which lowered, panicking
/// with the build report when one declined.
#[cfg(test)]
pub(crate) fn taped(
    (prog, report): (Result<TapeProgram, DeclinedTape>, TapeBuildReport),
) -> (TapeProgram, TapeBuildReport) {
    match prog {
        Ok(prog) => (prog, report),
        Err(_) => panic!("the tape declined a rule:\n{report}"),
    }
}

/// What a model's tape build produced: the program, or — when any rule did
/// not lower — the [`DeclinedTape`] in its place. Either way the build's
/// report rides beside it.
pub(crate) type TapeBuild = Result<std::sync::Arc<TapeProgram>, Rc<DeclinedTape>>;

/// A tape program this model built, with its report, kept so that every pass
/// that runs the tape — the construction-time gate, a state-free evaluation,
/// each solve, the diagnostic seams — runs the one program instead of
/// building its own.
///
/// What a build reads, and so what invalidates a kept program:
///
/// * the compiled model itself — its rules, state layout, parameter NAMES and
///   const-array registry. These are fixed when the model is constructed and
///   nothing mutates them through `&self`; a changed document is a new model,
///   with an empty cache.
/// * the DISCRETE-forcing set, which decides each observed's cadence tier and
///   the section each forcing load runs in. It always holds every declared
///   forcing input, refreshed or not ([`ArrayCompiled::tape`]), so a Problem
///   and its `RhsProgram` run one program and the build evaluates once the
///   constants it has to know;
/// * the NAMES and SHAPES of the forcing inputs, which decide which reads
///   are forcing loads and the box each one compiles against (from the
///   forcing buffer when it holds the name, else its declared shape);
/// * the precision in force (`crate::precision::active`), which rounds every
///   literal the build folds;
/// * whether the tape serves the observed passes (the runtime mode), which
///   decides what it exports;
/// * the optimization passes the build runs (`ArrayCompiled::passes`), which
///   decide the instructions it lowers to and how they are arranged.
///
/// The last five are the key an entry is looked up by. Parameter VALUES and
/// the forcing buffer's VALUES are not inputs: the program reads parameters
/// on every call and loads the forcing buffer in its CONST and SEGMENT
/// sections. So a new parameter vector, or new forcing data, needs no rebuild:
/// those sections are per-scratch state, re-run when the parameter vector
/// changes, and the SEGMENT section again when the driver bumps the forcing
/// epoch after a refresh (`TapeCtx::bump_forcing_epoch`).
pub(crate) struct TapeCache {
    entries: RefCell<Vec<CachedTape>>,
}

struct CachedTape {
    key: TapeKey,
    prog: TapeBuild,
    report: Rc<TapeBuildReport>,
}

#[derive(PartialEq, Eq)]
struct TapeKey {
    discrete_forcing: Vec<String>,
    forcing_shapes: rustc_hash::FxHashMap<String, super::DimU>,
    unsized_forcing: HashSet<String>,
    precision: crate::precision::Precision,
    serves_passes: bool,
    passes: (u32, u32, u32),
}

impl TapeCache {
    pub(crate) fn new() -> Self {
        TapeCache {
            entries: RefCell::new(Vec::new()),
        }
    }

    fn get(&self, key: &TapeKey) -> Option<(TapeBuild, Rc<TapeBuildReport>)> {
        self.entries
            .borrow()
            .iter()
            .find(|e| &e.key == key)
            .map(|e| (e.prog.clone(), Rc::clone(&e.report)))
    }
}

impl ArrayCompiled {
    /// The production tape for `discrete_forcing`, built on first use and then
    /// served from [`TapeCache`]: see there for what a kept program depends on.
    /// `Err` when a rule did not lower: there is then no program to run.
    pub(crate) fn tape(
        &self,
        discrete_forcing: &HashSet<String>,
    ) -> (TapeBuild, Rc<TapeBuildReport>) {
        // A program of this model (`RhsProgram`) can be given new forcing on any
        // call, so there every declared input is discrete. It is here too, so
        // that both run one tape. What reads only inputs nothing refreshes is
        // then computed again when another input is refreshed, to the same value.
        let discrete_forcing: &HashSet<String> = &discrete_forcing
            .iter()
            .chain(self.forcing_decls.keys())
            .cloned()
            .collect();
        let key = self.tape_key(discrete_forcing);
        if let Some(built) = self.tape_cache.get(&key) {
            return built;
        }
        let (prog, report) = self.build_tape(discrete_forcing);
        let (prog, report) = (
            prog.map(std::sync::Arc::new).map_err(Rc::new),
            Rc::new(report),
        );
        self.tape_cache.entries.borrow_mut().push(CachedTape {
            key,
            prog: prog.clone(),
            report: Rc::clone(&report),
        });
        (prog, report)
    }

    fn tape_key(&self, discrete_forcing: &HashSet<String>) -> TapeKey {
        let forcing = self.forcing_inputs(discrete_forcing);
        let mut discrete_forcing: Vec<_> = discrete_forcing.iter().cloned().collect();
        discrete_forcing.sort();
        TapeKey {
            discrete_forcing,
            forcing_shapes: forcing.shapes,
            unsized_forcing: forcing.unsized_,
            precision: crate::precision::active(),
            serves_passes: self.tape_serves_passes(),
            passes: self.passes.effective(),
        }
    }

    /// Reuse a Problem's tape for its `program_copy` when the copy lowers
    /// against the same forcing names and boxes.
    pub(super) fn cached_program_tape(
        &self,
        original: &Self,
        discrete_forcing: &HashSet<String>,
    ) -> Option<std::sync::Arc<TapeProgram>> {
        let (prog, _) = original.tape_cache.get(&self.tape_key(discrete_forcing))?;
        prog.ok()
    }

    /// The tape a STRICT compiler (`native`, `xla`) runs for
    /// `discrete_forcing`. A build that declined a rule has no program, so
    /// this is the strict compilers' refusal (`compiler_refused_rule`, naming
    /// the first declined rule and its reason) — there is nothing else for
    /// them to run. `esm_problem` raises the same refusal at construction,
    /// with the component-qualified rule name, before any pass gets here.
    pub(crate) fn strict_tape(
        &self,
        discrete_forcing: &HashSet<String>,
    ) -> Result<std::sync::Arc<TapeProgram>, crate::simulate::SimulateError> {
        match self.tape(discrete_forcing).0 {
            Ok(prog) => Ok(prog),
            Err(declined) => {
                Err(declined.refusal(if self.is_xla() { "xla" } else { "native" }, None))
            }
        }
    }

    /// The forcing half of a build's inputs: every name the forcing buffer can
    /// serve, with the box a read of it compiles against, and the refreshed
    /// parameters it cannot.
    ///
    /// That is every entry the buffer holds now, at its own shape (the
    /// interpreter's lookup resolves any name the buffer holds that nothing
    /// else binds), then every externally refreshed parameter the buffer does
    /// not hold yet, at its declared shape. A parameter whose declared shape
    /// the registry cannot size, and which the buffer does not hold, is not
    /// served: a read of it stays unresolved.
    fn forcing_inputs<'a>(&self, discrete: &'a HashSet<String>) -> lower::ForcingInputs<'a> {
        let mut shapes: rustc_hash::FxHashMap<String, super::DimU> = self
            .forcing
            .borrow()
            .iter()
            .map(|(name, a)| (name.clone(), a.shape().iter().copied().collect()))
            .collect();
        let mut unsized_ = HashSet::new();
        for (name, decl) in &self.forcing_decls {
            if shapes.contains_key(name) {
                continue;
            }
            match decl {
                Some(shape) => {
                    shapes.insert(name.clone(), shape.iter().copied().collect());
                }
                None => {
                    unsized_.insert(name.clone());
                }
            }
        }
        lower::ForcingInputs {
            shapes,
            unsized_,
            discrete,
        }
    }

    /// Build the tape program for this model, uncached. Production passes go
    /// through [`Self::tape`]; this is the build itself, for the tests that
    /// take a program apart.
    pub(crate) fn build_tape(
        &self,
        discrete_forcing: &HashSet<String>,
    ) -> (Result<TapeProgram, DeclinedTape>, TapeBuildReport) {
        self.build_tape_opts(discrete_forcing, Some(fuse::SuperopCfg::from_env()))
    }

    /// [`Self::build_tape`] with the fusion pass explicitly on (`Some`, with
    /// its superop configuration) or off (`None`: the program the XLA emitter
    /// lowers, without the passes that exist only for the tape executor —
    /// the entry the fused-vs-unfused A/B tests drive).
    pub(crate) fn build_tape_opts(
        &self,
        discrete_forcing: &HashSet<String>,
        fuse: Option<fuse::SuperopCfg>,
    ) -> (Result<TapeProgram, DeclinedTape>, TapeBuildReport) {
        self.build_tape_layout(discrete_forcing, fuse, true)
    }

    /// [`Self::build_tape_opts`] with the state-layout alignment
    /// ([`layout`]) explicitly on/off. The native executor and the XLA
    /// emitter both build with it on; off is for tests that compare the two
    /// layouts.
    pub(crate) fn build_tape_layout(
        &self,
        discrete_forcing: &HashSet<String>,
        fuse: Option<fuse::SuperopCfg>,
        align_layout: bool,
    ) -> (Result<TapeProgram, DeclinedTape>, TapeBuildReport) {
        let backend = if fuse.is_some() { "tape" } else { "xla" };
        let cfg = fuse.unwrap_or_else(fuse::SuperopCfg::from_env);
        self.build_tape_backend(discrete_forcing, backend, cfg, align_layout)
    }

    /// The tape of this model for `backend` (`"tape"`, the executor `native`
    /// runs, or `"xla"`, the emitter's input): built with the optimization
    /// passes of [`ArrayCompiled::passes`] that exist for that backend
    /// (`crate::passes`), and reporting them.
    pub(crate) fn build_tape_backend(
        &self,
        discrete_forcing: &HashSet<String>,
        backend: &'static str,
        cfg: fuse::SuperopCfg,
        align_layout: bool,
    ) -> (Result<TapeProgram, DeclinedTape>, TapeBuildReport) {
        let deps = self.observed_dependencies(discrete_forcing);
        let const_names = deps.at_most(crate::cadence::Cadence::Const);
        let seg_names = deps.at_most(crate::cadence::Cadence::Discrete);
        let forcing = self.forcing_inputs(discrete_forcing);
        let (prog, vn_hits) = build_tape_program(
            self,
            &const_names,
            &seg_names,
            &forcing,
            backend,
            cfg,
            align_layout,
            None,
        );
        let report = match &prog {
            Ok(prog) => make_report(prog, vn_hits, backend),
            Err(declined) => make_declined_report(declined, vn_hits, backend),
        };
        (prog, report)
    }

    /// The tape of a range-restricted program (API_SPEC §5.8): `self` holds
    /// the tile's clipped rules and storage-box state layout, `tile` the
    /// domains its reads are classified against. Built with the same sections
    /// and fusion as the whole-domain tape; `Err` names the declined rules.
    ///
    /// Every forcing name is discrete: a program reads its forcing from the
    /// set each call names, so every forcing load, and every observed that
    /// reads one, is in the SEGMENT section, re-run when the set changes.
    pub(crate) fn build_tile_tape(&self, tile: &TileLowering) -> Result<TapeProgram, DeclinedTape> {
        let discrete: HashSet<String> = self.forcing_decls.keys().cloned().collect();
        let deps = self.observed_dependencies(&discrete);
        let const_names = deps.at_most(crate::cadence::Cadence::Const);
        let seg_names = deps.at_most(crate::cadence::Cadence::Discrete);
        let forcing = self.forcing_inputs(&discrete);
        build_tape_program(
            self,
            &const_names,
            &seg_names,
            &forcing,
            "tape",
            fuse::SuperopCfg::from_env(),
            true,
            Some(tile),
        )
        .0
    }

    /// Build the tape and return the diagnostic report (see
    /// [`TapeBuildReport`]). Evaluation is unchanged: this is a build-and-
    /// discard entry for inspection tooling (`examples/tape_report.rs`).
    pub(crate) fn debug_build_tape_report(&self) -> TapeBuildReport {
        (*self.tape(&HashSet::new()).1).clone()
    }

    /// The program as text, one instruction per line with its section and
    /// the box it defines, then the fused groups (`TAPE_LISTING=1` in
    /// `examples/tape_report.rs`). Diagnostics only.
    pub(crate) fn debug_tape_listing(&self) -> String {
        use std::fmt::Write;
        let (prog, report) = self.tape(&HashSet::new());
        let Ok(prog) = prog else {
            return report.to_string();
        };
        let mut out = String::new();
        for (pc, ins) in prog.instrs.iter().enumerate() {
            let boxed = ins
                .out()
                .map(|o| {
                    let d = &prog.tables.slots[o as usize];
                    format!(" -> s{o}{:?}", &d.shape[..])
                })
                .unwrap_or_default();
            let _ = writeln!(out, "{pc:4} {:?} {ins:?}{boxed}", prog.section_of(pc));
            if let Instr::Call { call, .. } = ins {
                let batch = prog.call_batches.get(pc).copied().unwrap_or(0);
                let _ = writeln!(
                    out,
                    "       {:?} at {}{}",
                    prog.tables.calls[*call as usize],
                    arg_offsets(&prog, &prog.tables.calls[*call as usize]),
                    if batch > 1 {
                        format!(" batch of {batch}")
                    } else {
                        String::new()
                    }
                );
            }
        }
        // Each function the program calls, compiled once, with the boxes its
        // instructions define and the calls it makes.
        for (f, fp) in prog.funcs.iter().enumerate() {
            let _ = writeln!(
                out,
                "function {f}: {:?} state {:?} params {} fused groups {}",
                fp.rules.first().map(|r| &r.name),
                fp.state_vars
                    .iter()
                    .map(|sv| &sv.shape[..])
                    .collect::<Vec<_>>(),
                fp.params_len,
                fp.fused.len()
            );
            for (pc, ins) in fp.instrs.iter().enumerate() {
                let boxed = ins
                    .out()
                    .map(|o| format!(" -> {:?}", &fp.tables.slots[o as usize].shape[..]))
                    .unwrap_or_default();
                let _ = writeln!(out, "  {pc:4} {:?} {ins:?}{boxed}", fp.section_of(pc));
                if let Instr::Call { call, .. } = ins {
                    let batch = fp.call_batches.get(pc).copied().unwrap_or(0);
                    let _ = writeln!(
                        out,
                        "         {:?} at {}{}",
                        fp.tables.calls[*call as usize],
                        arg_offsets(fp, &fp.tables.calls[*call as usize]),
                        if batch > 1 {
                            format!(" batch of {batch}")
                        } else {
                            String::new()
                        }
                    );
                }
            }
            for (i, fs) in fp.fused.iter().enumerate() {
                let _ = writeln!(
                    out,
                    "  fused {i}: box {:?}, {} micro-ops, {} inputs, {} runs, {} shifted, {} gathers, {} state",
                    &fs.shape[..],
                    fs.micro.len(),
                    fs.inputs.len(),
                    fs.schedule.n_runs,
                    fs.inputs.iter().filter(|x| x.shifted_ix.is_some()).count(),
                    fs.inputs
                        .iter()
                        .filter(|x| x.gather.is_some() || x.index.is_some())
                        .count(),
                    fs.inputs
                        .iter()
                        .filter(|x| matches!(x.src, SrcRef::State(_)))
                        .count(),
                );
            }
        }
        for (i, fs) in prog.fused.iter().enumerate() {
            let _ = writeln!(
                out,
                "fused {i}: box {:?}, {} micro-ops, {} inputs ({} shifted), {} scalars, {} outputs, {} runs ({} schedule nodes), reduce {:?}",
                &fs.shape[..],
                fs.micro.len(),
                fs.inputs.len(),
                fs.inputs.iter().filter(|x| x.shifted_ix.is_some()).count(),
                fs.scalars.len(),
                fs.outputs.len(),
                fs.schedule.n_runs,
                fs.schedule.nodes.len(),
                fs.reduce
            );
            for (k, inp) in fs.inputs.iter().enumerate() {
                let _ = writeln!(out, "  in {k}: {inp:?}");
            }
            for op in &fs.micro {
                let _ = writeln!(out, "  {op:?}");
            }
        }
        for (i, ls) in prog.lanes.iter().enumerate() {
            let _ = writeln!(
                out,
                "lanes {i}: {} lanes, {} micro-ops, {} inputs, {} scalars, {} registers, {} writes",
                ls.lanes,
                ls.micro.len(),
                ls.inputs.len(),
                ls.scalars.len(),
                ls.n_regs,
                ls.writes.len()
            );
            for (k, inp) in ls.inputs.iter().enumerate() {
                let _ = writeln!(out, "  in {k}: {:?} {:?}", inp.kind, inp.ix);
            }
            for op in &ls.micro {
                let _ = writeln!(out, "  {op:?}");
            }
            for w in &ls.writes {
                let _ = writeln!(out, "  write {:?} -> {:?}", w.src, w.dst);
            }
        }
        out
    }

    /// Where every rule of this model LANDS, in program order — the per-rule
    /// half of `compiler_report` (API_SPEC §5.8).
    ///
    /// [`TapeBuildReport::fallbacks`] answers only "which rules did not lower",
    /// which is the wrong half for a caller asking what a compiler did: a
    /// document with no fallbacks reports an empty list and says nothing about
    /// the rules that DID lower, nor at which cadence they run. This walks the
    /// program's whole rule table instead, so a taped rule is named too.
    ///
    /// Read off the same kept program the solve runs ([`Self::tape`]).
    pub(crate) fn tape_rule_records(
        &self,
        discrete_forcing: &HashSet<String>,
    ) -> (Vec<TapeRuleRecord>, TapeBuildReport) {
        let (prog, report) = self.tape(discrete_forcing);
        let report = (*report).clone();
        let (rules, reasons): (&[RuleInfo], &[Option<Bail>]) = match &prog {
            Ok(prog) => (&prog.rules, &[]),
            Err(declined) => (&declined.rules, &declined.reasons),
        };
        let records = rules
            .iter()
            .enumerate()
            .map(|(k, r)| TapeRuleRecord {
                name: r.name.clone(),
                kind: r.kind_name(),
                cadence: r.cadence_name(),
                fallback_reason: reasons.get(k).and_then(|b| b.as_ref().map(Bail::message)),
            })
            .collect();
        (records, report)
    }

    /// Per-group shape statistics of the fused program, then the micro-op,
    /// adjacency and chain-length histograms of the fusion pass, as text
    /// (`examples/fuse_stats.rs`). Diagnostics only.
    pub(crate) fn debug_fuse_stats(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        let (prog, report) = self.tape(&HashSet::new());
        let _ = writeln!(out, "{report}");
        let Ok(prog) = prog else {
            return out;
        };
        let mut by_regs: Vec<&FusedSpec> = prog.fused.iter().collect();
        by_regs.sort_by_key(|f| std::cmp::Reverse(f.n_regs));
        let max_regs = by_regs.first().map(|f| f.n_regs).unwrap_or(0);
        let tot_runs: usize = prog.fused.iter().map(|f| f.schedule.n_runs).sum();
        let tot_micro: usize = prog.fused.iter().map(|f| f.micro.len()).sum();
        let tot_inputs: usize = prog.fused.iter().map(|f| f.inputs.len()).sum();
        let tot_outputs: usize = prog.fused.iter().map(|f| f.outputs.len()).sum();
        let tot_elem_ops: usize = prog.fused.iter().map(|f| f.micro.len() * f.n_elems()).sum();
        let tot_out_elems: usize = prog
            .fused
            .iter()
            .map(|f| f.outputs.len() * f.n_elems())
            .sum();
        let _ = writeln!(
            out,
            "element-ops per call: {} micro x elems | output elems stored {}",
            tot_elem_ops, tot_out_elems
        );
        let _ = writeln!(
            out,
            "fused groups: {} | micro ops {} | inputs {} | outputs {} | runs {} | max n_regs {}",
            prog.fused.len(),
            tot_micro,
            tot_inputs,
            tot_outputs,
            tot_runs,
            max_regs
        );
        let _ = writeln!(out, "micro-op histogram (element-weighted, post-superop):");
        for (k, n) in prog.fuse_stats.micro_hist.iter().take(24) {
            let _ = writeln!(out, "  {n:>10}  {k}");
        }
        let _ = writeln!(out, "single-use adjacency (element-weighted, pre-superop):");
        for (k, n) in prog.fuse_stats.adj_hist.iter().take(24) {
            let _ = writeln!(out, "  {n:>10}  {k}");
        }
        let _ = writeln!(out, "arith chain lengths (element-weighted, pre-superop):");
        for (len, n) in prog.fuse_stats.chain_hist.iter() {
            let _ = writeln!(out, "  {n:>10}  len={len}");
        }
        for f in by_regs.iter().take(12) {
            let _ = writeln!(
                out,
                "  group: shape={:?} micro={} regs={} inputs={} (shifted {}) scalars={} \
                 outputs={} runs={} folded_gathers={}",
                &f.shape[..],
                f.micro.len(),
                f.n_regs,
                f.inputs.len(),
                f.inputs.iter().filter(|i| i.shifted_ix.is_some()).count(),
                f.scalars.len(),
                f.outputs.len(),
                f.schedule.n_runs,
                f.n_folded_gathers
            );
        }
        out
    }
}

/// Where each array argument of `spec` starts: a slot's slab offset (`s@`) or
/// a state variable's flat offset (`x@`). Diagnostics only.
fn arg_offsets(prog: &TapeProgram, spec: &CallSpec) -> String {
    spec.arrays
        .iter()
        .map(|a| match a {
            SrcRef::Slot(s) => {
                let st = prog.tables.slots[*s as usize].storage;
                match prog.slab.storages.get(st as usize) {
                    Some(d) => format!("s@{}", d.offset),
                    None => "s@?".to_string(),
                }
            }
            SrcRef::State(ix) => format!("x@{}", prog.state_vars[*ix as usize].flat_offset),
            SrcRef::Const(d) => format!("c{d}"),
        })
        .collect::<Vec<_>>()
        .join(",")
}
