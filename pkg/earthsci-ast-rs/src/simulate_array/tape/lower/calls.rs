//! Operator references compiled as calls (esm-spec §9.6.4 rule 2).
//!
//! Each definition INSTANCE the program reaches is normally lowered once,
//! by a builder of its own, into a function program
//! ([`TapeProgram::is_function`]) whose state variables are its array
//! arguments and whose parameters are its scalar arguments; a reference
//! lowers to an [`Instr::Call`] that passes the caller's sources by
//! reference. Two references whose bindings have the same kind, box and
//! literal values call the same function.
//! A function that can fault in a per-cell conditional is lowered in the
//! caller so its faults participate in the caller's guarded fault scan.
//!
//! A call's bindings determine how its function reads each parameter:
//!
//! * a literal is a literal of the instance (the lowering folds it exactly as
//!   it folds the literal the expansion would have put there);
//! * `t` is the time;
//! * a bare loop symbol of the call's box is that axis of the function's box
//!   (the function is lowered over the call's box with the axis named after
//!   the parameter);
//! * a whole array (a state block, an observed, a constant array, a value the
//!   caller computed over its box) is an array argument read in place: a
//!   state variable of the function with the argument's box;
//! * in a tile build (API_SPEC §5.8), a state over its storage box or an
//!   observed over its need box is such an argument, and the function is
//!   built as a tile build over it, so its reads are classified against the
//!   global domain exactly as the caller's are (the halo walk in
//!   `range/walk.rs` reads through the call and restricts the body the
//!   reference names to the call's box);
//! * a scalar value is a scalar argument: a parameter of the function;
//! * a contraction index an unrolled contraction binds to its value at this
//!   term is that literal.
//!
//! Inside a tuple list (a join-gated or ragged contraction, `tuples`) the
//! call's box is the list, whose loop symbols are columns of build-time data
//! rather than axes. A binding that reads one is compiled into the instance
//! as a binding that reads an axis is, and the function is lowered over a
//! list of its own, one tuple per tuple of the caller's, holding the columns
//! the instance reads (the same payloads, so the instance is keyed by them).
//! Every other name is one value for every tuple and is passed as above. A
//! reference read as a subscript there must give build-time positions, as
//! any subscript in a list does: its body is folded at its bindings into the
//! gather table's positions ([`TapeBuilder::call_known_values`]), and nothing
//! of the body is emitted into the caller.
//!
//! The lowering of the body is the lowering the expansion got, with each
//! parameter resolving to what it stands for, so the function computes the
//! same values with the same kernels in the same order.

use super::super::const_pool::{self, PayloadHashes};
use super::*;
use crate::operator_refs::{CallInstance, Instances, Reference};
use std::cell::RefCell;
use std::rc::Rc;

/// What a reference binds to one parameter, as the function sees it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ArgKind {
    /// A literal: the bits of the value.
    Lit(u64),
    /// The time `t`.
    Time,
    /// An array argument over a box (shape, origin): the function's state
    /// variable of the next array position, with any proven value bounds.
    Array(DimU, DimI, Option<(u64, u64)>),
    /// A scalar argument: the function's parameter of the next scalar
    /// position.
    Scalar,
    /// An array whose values the build knows (a constant payload): part of
    /// the instance, materialized once in the function's CONST section, so
    /// the lowering reads it as build-time data exactly as the caller would
    /// (a sorted axis, an in-range gather). Box and the payload's identity.
    Known(DimU, DimI, usize),
    /// An argument the function cannot take yet: the call declines.
    Unsupported,
    /// A range-restricted source of a tile build (a state over its storage
    /// box, an observed over its need box), passed by reference like any
    /// array: box, the per-axis global domain its reads are classified
    /// against, and the caller's name for it, as a diagnostic gives it. The
    /// function reads it as the tile reads it (RFC U3 §4 rule 2).
    Tile(DimU, DimI, Vec<TileAxisDom>, String),
    /// An inline `const` array literal, passed by reference like any array
    /// and read in the function as a constant array (its out-of-range reads
    /// fault as the literal's do). Its box.
    ConstLit(DimU, DimI, bool),
    /// A binding that reads a loop symbol the body binds, compiled into the
    /// instance (its wire text): the body reads it where it reads the
    /// parameter, inside its own loops, as Julia's build does. The names it
    /// reads from the caller are arguments of their own.
    Inline(String),
}

/// The key of one function: the instance, what each parameter is, the
/// call's box, and the precision the body is lowered at.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FuncKey {
    instance: usize,
    /// Lowered whole-array, as the per-cell `eval` reads a scalar rule's
    /// body ([`TapeBuilder::lower_wholesale`]), rather than over a box.
    wholesale: bool,
    params: Vec<(String, ArgKind)>,
    /// The call's box: its loop symbols (an inlined binding reads them by
    /// name), origin and extent.
    syms: Vec<String>,
    lo: DimI,
    shape: DimU,
    /// For a call inside a tuple list (its box is the list, [`LBox::tuple`]):
    /// the loop symbols of the list the instance reads, each with the
    /// identity of its column (held in [`FuncTable::known_vals`]), by name.
    /// The function is lowered over a list of its own with these columns.
    tuple: Option<Vec<(String, usize)>>,
    /// The precision in force at the call (esm-spec §11.3.1), which the
    /// body runs at: a call at another precision is another function.
    precision: crate::precision::Precision,
}

/// The lowered arguments and callee key for one call site.
struct CallArguments {
    key: FuncKey,
    arrays: Vec<SrcRef>,
    scalars: Vec<Operand>,
    arr_lvs: Vec<LV>,
    sc_lvs: Vec<LV>,
    cadence: Cadence,
}

/// A reference to be lowered as a call, its arguments lowered.
struct CallSite<'n> {
    inst: Arc<CallInstance>,
    r: Reference<'n>,
    args: CallArguments,
    /// Inside a condition that differs per cell: the caller as it was before
    /// the arguments, to go back to where the function can fault.
    guarded: Option<SubTxn>,
}

/// What [`TapeBuilder::call_site`] makes of a reference.
enum Prepared<'n> {
    Value(Box<LV>),
    Call(Box<CallSite<'n>>),
}

/// What [`TapeBuilder::keep_function`] makes of a lowered body.
enum Kept {
    Function(Box<(u32, FuncResult)>),
    Value(Box<LV>),
}

/// What a function's builder borrows while the body is lowered.
struct Callee<'m> {
    var_shapes: IndexMap<String, VarShape>,
    param_names: Vec<String>,
    /// The body, with what the instance is compiled with in place.
    body: Expr,
    known: Vec<(String, DimU, DimI, Arc<Vec<f64>>)>,
    sorted_names: Vec<String>,
    argument_ranges: FxHashMap<u32, (f64, f64)>,
    forcing: ForcingInputs<'m>,
    /// Where an argument is a literal array: the caller's constant arrays
    /// with the arguments' names.
    const_scope: Option<ConstArrayScope>,
    tile: Option<TileLowering>,
}

/// What a finished function returns, in the caller's terms.
#[derive(Clone, Debug)]
pub(super) struct FuncResult {
    pub shape: DimU,
    pub origin: DimI,
    pub scalar: bool,
}

/// The functions one build compiles, shared by the program's builder and
/// every function builder: assembled function programs (laid out, fused and
/// colored once the caller's layout is known, [`FuncTable::finish`]) by key.
#[derive(Default)]
pub(super) struct FuncTable {
    by_key: FxHashMap<FuncKey, Option<(u32, FuncResult)>>,
    progs: Vec<TapeProgram>,
    /// Whether each program can latch a fault, indexed by function id.
    faults: Vec<bool>,
    /// The instances lowered, held so the address keying them is not reused.
    held: Vec<Arc<CallInstance>>,
    /// Build-time payloads passed as [`ArgKind::Known`], by address (held, so
    /// the address is not reused).
    known_vals: FxHashMap<usize, Arc<Vec<f64>>>,
    /// Each function's program text ([`fingerprint`]) and the precision it
    /// runs at: two instances that compile to the same program at one
    /// precision are one function. A body whose instructions carry no
    /// precision of their own runs at its caller's, so the program text
    /// alone does not tell two precisions apart.
    by_program: FxHashMap<(u128, crate::precision::Precision), (u32, FuncResult)>,
    /// The bits of each constant payload a function holds ([`fingerprint`]).
    pub(super) payloads: PayloadHashes,
    /// What the lowering-time passes (value numbering, the count fold) did
    /// inside the function bodies, added by each function's builder.
    pub(super) lowering: PassCounts,
}

/// The whole text of an assembled function program: its instructions, its
/// tables, its state variables, its parameter count, its precision and its
/// result. Two programs with the same text compute the same function of
/// their arguments. A constant payload enters by the hash of its bits,
/// computed once per payload (`payloads`): a payload the build shares, such
/// as a known array every function of a body is passed, is not read again
/// for each function that holds it.
fn fingerprint(prog: &TapeProgram, payloads: &mut PayloadHashes) -> u128 {
    // Hashed as it is written: the text is never held.
    struct H(
        std::collections::hash_map::DefaultHasher,
        std::collections::hash_map::DefaultHasher,
    );
    impl std::fmt::Write for H {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            use std::hash::Hasher;
            self.0.write(s.as_bytes());
            self.1.write_u8(0xa5);
            self.1.write(s.as_bytes());
            Ok(())
        }
    }
    use std::fmt::Write as _;
    use std::hash::Hasher;
    let mut h = H(Default::default(), Default::default());
    let t = &prog.tables;
    let _ = write!(
        h,
        "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
        prog.instrs,
        t.slots,
        t.plans,
        t.regions,
        t.assemblies,
        t.index_gathers,
        t.table_sums,
        t.gather_tables,
        t.seg_tables,
        t.faults,
        t.fault_order,
        t.fault_scans,
        t.sweeps,
        t.scalar_reads,
        t.data_gathers,
        t.dy_writes,
        t.calls,
    );
    for d in &t.const_data {
        let _ = write!(h, "|{:?}:", d.shape);
        let bits = payloads.of(&d.values);
        h.0.write_u128(bits);
        h.1.write_u128(bits.rotate_left(64));
    }
    let _ = write!(
        h,
        "|{:?}|{}|{:?}|{:?}|{}|{}",
        prog.state_vars
            .iter()
            .map(|sv| (&sv.shape, &sv.origin))
            .collect::<Vec<_>>(),
        prog.params_len,
        prog.precision,
        prog.exports.iter().map(|(_, s)| *s).collect::<Vec<_>>(),
        prog.n_const,
        prog.n_segment
    );
    (u128::from(h.0.finish()) << 64) | u128::from(h.1.finish())
}

pub(super) type SharedFuncs = Rc<RefCell<FuncTable>>;

/// A call's identity: its function, its array arguments' sources, its
/// scalar arguments' operands, and the precision it runs at (the one in
/// force where it is emitted).
pub(super) type CallKey = (
    u32,
    Vec<SrcRef>,
    Vec<OperandKey>,
    crate::precision::Precision,
);

/// Whether every slot `key` names (its arguments) is below `n_slots`: a
/// rolled-back slot's id is handed out again, so a call naming one goes.
pub(super) fn call_key_live(key: &CallKey, n_slots: SlotId) -> bool {
    key.1
        .iter()
        .all(|a| !matches!(a, SrcRef::Slot(s) if *s >= n_slots))
        && key
            .2
            .iter()
            .all(|o| !matches!(o, OperandKey::Slot(s) if *s >= n_slots))
}

impl FuncTable {
    pub(super) fn call_can_fault(&self, func: u32) -> bool {
        self.faults[func as usize]
    }

    /// Per function compiled so far: whether running it can latch a fault.
    pub(super) fn can_fault(&self) -> Vec<bool> {
        self.faults.clone()
    }

    /// Whether every function compiled so far can be laid out axis-reversed,
    /// which a column-major caller needs of each of them.
    pub(super) fn all_reversible(&self, passes: PassSwitches) -> bool {
        let sweeps = passes.on(Pass::SweepLayout);
        let free = |p| super::super::layout::reversible(p, sweeps);
        self.progs.iter().all(free)
    }

    /// Every function program, finished in the layout of the program that
    /// calls them (`col_major`), in id order: a function calls only
    /// functions with smaller ids, which it holds.
    pub(super) fn finish(
        &mut self,
        col_major: bool,
        passes: PassSwitches,
        cfg: super::super::fuse::SuperopCfg,
        counts: &mut PassCounts,
    ) -> Result<Vec<Arc<TapeProgram>>, String> {
        let mut done: Vec<Arc<TapeProgram>> = Vec::with_capacity(self.progs.len());
        let mut faults: Vec<bool> = Vec::with_capacity(self.progs.len());
        counts.absorb(&self.lowering);
        for mut prog in std::mem::take(&mut self.progs) {
            prog.funcs = done.clone();
            let not_run = lay_out_and_fuse(
                &mut prog,
                Layout::Forced(col_major),
                passes,
                cfg,
                counts,
                &mut self.payloads,
            )?;
            finish_program(
                &mut prog,
                passes,
                &not_run,
                &faults,
                counts,
                &mut self.payloads,
            );
            faults.push(prog.can_fault_with(&faults));
            done.push(Arc::new(prog));
        }
        Ok(done)
    }
}

/// How a program is laid out: chosen for its own state, or the layout of the
/// program that calls it.
pub(super) enum Layout {
    Chosen(bool),
    Forced(bool),
}

/// The passes after lowering up to fusion, in their fixed order
/// (`crate::passes::PASSES`),
/// each run only when `passes` has it on: constant dedup, scan reads, the
/// state layout (of a program with sums in order only with `sum_layout`, of one
/// with a recurrence only with `sweep_layout`),
/// rerolling, narrowing, pruning, fusion (with the sinking of build-time
/// broadcasts it folds, the spans of `taken_branch` inside each group and the
/// lists of `decided_select` for its runs). The functions a program calls are
/// laid out like it, so they are finished between this and [`finish_program`].
/// What each pass did is added to `counts`. Returns the lists of rows that
/// `decided_select` found and no group runs.
pub(super) fn lay_out_and_fuse(
    prog: &mut TapeProgram,
    layout: Layout,
    passes: PassSwitches,
    cfg: super::super::fuse::SuperopCfg,
    counts: &mut PassCounts,
    payloads: &mut PayloadHashes,
) -> Result<super::super::decided::NotRun, String> {
    if passes.on(Pass::ConstDedup) {
        counts.note(Pass::ConstDedup, super::super::dedup::dedup_const(prog));
    }
    if passes.on(Pass::ScanReads) {
        let n = super::super::scan_shift::rewrite_scan_makearray_reads(prog);
        counts.note(Pass::ScanReads, n);
    }
    match layout {
        Layout::Chosen(true) => {
            let sums = passes.on(Pass::SumLayout);
            let sweeps = passes.on(Pass::SweepLayout);
            let with_sums = super::super::layout::align_state_layout(prog, sums, sweeps, payloads);
            counts.note(Pass::StateLayout, usize::from(prog.col_major));
            if sums {
                counts.note(Pass::SumLayout, usize::from(with_sums));
            }
            if sweeps {
                let n = if prog.col_major {
                    prog.tables.sweeps.len()
                } else {
                    0
                };
                counts.note(Pass::SweepLayout, n);
            }
        }
        Layout::Chosen(false) | Layout::Forced(false) => {}
        Layout::Forced(true) => {
            if !super::super::layout::reverse_forced(prog, passes.on(Pass::SweepLayout), payloads) {
                return Err(
                    "an operator definition's body cannot be laid out as its caller's \
                     column-major program"
                        .to_string(),
                );
            }
        }
    }
    // A function's state variables are the running call's arguments, at
    // addresses only the call knows: the lane programs, which address the
    // state by flat offset, are not made for one.
    if passes.on(Pass::Reroll) && !prog.is_function {
        counts.note(Pass::Reroll, super::super::reroll::reroll_program(prog));
    }
    if passes.on(Pass::Narrow) {
        let n = super::super::narrow::narrow_const_broadcasts(prog)
            + super::super::narrow::narrow_call_subscripts(prog);
        counts.note(Pass::Narrow, n);
    }
    // Like `narrow`, this runs whether or not `fuse` does: without fusion a
    // moved value's broadcast is written out, which costs time and changes no
    // value.
    if passes.on(Pass::ReadAxes) {
        let min_saved = passes.read_axes_min_saved() as usize;
        let n = super::super::narrow_work::compute_over_read_axes(
            prog,
            min_saved,
            passes.on(Pass::Fuse),
        );
        counts.note(Pass::ReadAxes, n);
    }
    if passes.on(Pass::SharedConstants) {
        let n = super::super::shared_consts::share_constants(prog);
        counts.note(Pass::SharedConstants, n);
    }
    if passes.on(Pass::TableSum) {
        counts.note(
            Pass::TableSum,
            super::super::table_sum::sum_table_reads(prog),
        );
    }
    let cont = prog.section_range(Cadence::Continuous).len() as u32;
    if passes.on(Pass::Prune) {
        super::super::prune::split_output_only(prog);
    } else {
        prog.n_rhs = cont;
    }
    let decided =
        (passes.on(Pass::DecidedSelect)).then(|| super::super::decided::BuildTime::of(prog));
    if passes.on(Pass::Fuse) {
        let sunk = super::super::sink::sink_const_broadcasts(prog);
        let taken_branch = passes.on(Pass::TakenBranch);
        super::super::fuse::fuse_program(prog, cfg, taken_branch);
        super::super::sink::restore_unfused_broadcasts(prog, &sunk);
        counts.note(Pass::Fuse, prog.fuse_stats.n_groups);
        if taken_branch {
            counts.note(Pass::TakenBranch, prog.fuse_stats.n_branch_skips);
        }
        if passes.on(Pass::Prune) {
            super::super::prune::split_output_only(prog);
        }
    }
    // A pass on fused groups runs on a program without any too, and finds
    // nothing: its record says that it ran whatever other pass is off.
    let mut not_run = Default::default();
    if let Some(known) = decided {
        let n;
        (n, not_run) = super::super::decided::decide_selects(prog, &known);
        counts.note(Pass::DecidedSelect, n);
    }
    Ok(not_run)
}

/// The passes after fusion: the rows `unread_rows` leaves out, which follow
/// from what the finished functions in `prog.funcs` read, the marking of the
/// whole reads the executor keeps across calls, and call batching; then
/// liveness and slab coloring, which give every slot its storage and are not
/// optional. `funcs_fault` says per function the program calls whether it can
/// latch a fault.
pub(super) fn finish_program(
    prog: &mut TapeProgram,
    passes: PassSwitches,
    not_run: &super::super::decided::NotRun,
    funcs_fault: &[bool],
    counts: &mut PassCounts,
    payloads: &mut PayloadHashes,
) {
    if passes.on(Pass::UnreadRows) {
        let n = super::super::unread::leave_out_unread(prog, not_run);
        counts.note(Pass::UnreadRows, n);
    }
    if prog.is_function {
        // A function's result is its export: every instruction runs.
        prog.n_rhs = prog.section_range(Cadence::Continuous).len() as u32;
    }
    if passes.on(Pass::Prune) {
        let sec = prog.section_range(Cadence::Continuous).len();
        counts.note(Pass::Prune, sec - prog.n_rhs as usize);
    }
    if passes.on(Pass::Fuse) {
        // Not a pass of its own: the executor keeps these reads across calls
        // instead of repeating them.
        super::super::fuse::mark_invariant_reads(prog);
    }
    if passes.on(Pass::CallBatching) {
        super::super::batch::batch_calls(prog, funcs_fault);
        let batches = prog.call_batches.iter().filter(|&&n| n > 1).count();
        counts.note(Pass::CallBatching, batches);
    } else {
        prog.call_batches.clear();
    }
    // `smaller_batches` changes which of a cell program's lane programs a
    // batch runs (`range::cells`), not a tape: a build notes that it is on,
    // and a cell program counts the capacities it adds.
    if passes.on(Pass::SmallerBatches) {
        counts.note(Pass::SmallerBatches, 0);
    }
    super::super::slab::color_slab(prog);
    // After the slab is colored: the pass reads which values keep their
    // storage across sections.
    if passes.on(Pass::KeptReach) {
        prog.kept_reach = super::super::kept_reach::KeptReach::build(prog);
        let parts = prog.kept_reach.as_ref().map_or(0, |r| r.n_parts());
        counts.note(Pass::KeptReach, parts);
    }
    // Equal payloads, in this program and every other one, share one copy.
    for d in prog.tables.const_data.iter_mut() {
        d.values = const_pool::intern(&d.values, payloads);
    }
}

impl<'m> TapeBuilder<'m> {
    /// Lower the reference `node` over `bx` as a call of its instance's
    /// function.
    pub(super) fn lower_call(&mut self, node: &Arc<ExpressionNode>, bx: &LBox) -> LResult<LV> {
        self.lower_call_in(node, bx, false)
    }

    /// Lower the reference `node` in a whole-array body
    /// ([`Self::lower_wholesale`]) as a call of its instance's function,
    /// whose body is lowered whole-array too.
    pub(super) fn lower_call_wholesale(&mut self, node: &Arc<ExpressionNode>) -> LResult<LV> {
        let syms: [String; 0] = [];
        let plain = LBox::new(&syms, DimI::new(), DimU::new());
        self.lower_call_in(node, &plain, true)
    }

    /// A body that refers to another is lowered from inside this function and
    /// [`Self::build_function`], once per level. So both only hold pointers
    /// while the next level is lowered: what comes before and after it is done
    /// in functions of their own, whose stack is given back by then, and what
    /// has to be kept lies on the heap. `depth_64_chain_lowers_on_a_two_mib_stack`
    /// fails when a level takes more stack than it may.
    fn lower_call_in(
        &mut self,
        node: &Arc<ExpressionNode>,
        bx: &LBox,
        wholesale: bool,
    ) -> LResult<LV> {
        let site = match self.call_site(node, bx, wholesale)? {
            Prepared::Value(lv) => return Ok(*lv),
            Prepared::Call(site) => site,
        };
        let f = match self.function_built(&site)? {
            Some(f) => f,
            None => {
                let built = self.build_function(&site.inst, &site.args.key, bx);
                match self.keep_function(&site, built)? {
                    Kept::Function(f) => f,
                    Kept::Value(lv) => return Ok(*lv),
                }
            }
        };
        if site.guarded.is_some() && self.funcs.borrow().call_can_fault(f.0) {
            return self.lower_in_caller(site, bx, wholesale);
        }
        self.emit_call(site, *f, bx)
    }

    /// The reference `node` with its arguments lowered, or its value where it
    /// is a literal array.
    #[inline(never)]
    fn call_site<'n>(
        &mut self,
        node: &'n Arc<ExpressionNode>,
        bx: &LBox,
        wholesale: bool,
    ) -> LResult<Prepared<'n>> {
        if let Some(literal) = self.referenced_literal(node)
            && let Some(array) = literal.value.as_ref().and_then(crate::ConstValue::array)
        {
            let bx = (!wholesale).then_some(bx);
            let lv = self.const_literal_array(&literal, &array, bx)?;
            return Ok(Prepared::Value(Box::new(lv)));
        }
        let guarded = self.fault.lazy_depth > 0
            && self
                .fault
                .reach
                .iter()
                .any(|(cond, _)| self.lv_box(cond).is_some());
        let guarded = guarded.then(|| self.sub_txn());
        let name = node.name.as_deref().unwrap_or("");
        let Some(ops) = self.ops else {
            bail_tape!("operator reference `{name}`: this build has no operator registry");
        };
        let inst = ops
            .instance_of_node(node)
            .map_err(|e| Bail::new(e.to_string()))?;
        let Some(r) = crate::operator_refs::reference_node(node) else {
            bail_tape!("operator reference without a name");
        };
        let args = self.lower_call_arguments(&inst, &r, ops, bx, wholesale)?;
        Ok(Prepared::Call(Box::new(CallSite {
            inst,
            r,
            args,
            guarded,
        })))
    }

    /// The function of `site` if it is built already; if not, it is marked as
    /// being built.
    #[inline(never)]
    fn function_built(&self, site: &CallSite) -> LResult<Option<Box<(u32, FuncResult)>>> {
        let mut t = self.funcs.borrow_mut();
        match t.by_key.get(&site.args.key) {
            Some(Some(f)) => Ok(Some(Box::new(f.clone()))),
            Some(None) => bail_tape!(
                "operator reference `{}`: its definition reaches itself (esm-spec §9.7.3)",
                site.r.name
            ),
            None => {
                t.by_key.insert(site.args.key.clone(), None);
                Ok(None)
            }
        }
    }

    /// Enter what [`Self::build_function`] gave for `site` in the table.
    #[inline(never)]
    fn keep_function(&self, site: &CallSite, built: LResult<Built>) -> LResult<Kept> {
        let CallArguments {
            key,
            arr_lvs,
            sc_lvs,
            ..
        } = &site.args;
        let mut guard = self.funcs.borrow_mut();
        let t = &mut *guard;
        let (prog, res) = match built {
            Ok(Built::Function(prog, res)) => (prog, res),
            Ok(Built::Value(v)) => {
                // No instruction: the body is a literal, the time, or one of
                // its arguments returned whole.
                t.by_key.remove(key);
                return Ok(Kept::Value(Box::new(match v {
                    Passthrough::Lit(x) => LV::Lit(x),
                    Passthrough::Time => LV::Time,
                    Passthrough::Array(k) => arr_lvs[k].clone(),
                    Passthrough::Scalar(k) => sc_lvs[k].clone(),
                })));
            }
            Err(b) => {
                t.by_key.remove(key);
                return Err(b);
            }
        };
        let text = (fingerprint(&prog, &mut t.payloads), key.precision);
        t.held.push(Arc::clone(&site.inst));
        let f = if let Some(same) = t.by_program.get(&text) {
            same.clone()
        } else {
            let id = tape_index(t.progs.len(), "functions")?;
            let can_fault = prog.can_fault_with(&t.faults);
            t.faults.push(can_fault);
            t.progs.push(*prog);
            t.by_program.insert(text, (id, res.clone()));
            (id, res)
        };
        *t.by_key
            .get_mut(key)
            .expect("function marked as being built") = Some(f.clone());
        Ok(Kept::Function(Box::new(f)))
    }

    /// The function's fault scan sees its whole box without the caller's
    /// condition. Lower its bound body in the caller so that only reached
    /// cells can fault, in the caller's order.
    fn lower_in_caller(
        &mut self,
        mut site: Box<CallSite>,
        bx: &LBox,
        wholesale: bool,
    ) -> LResult<LV> {
        if let Some(txn) = site.guarded.take() {
            self.sub_rollback(txn);
        }
        let body = specialize_reference(&site.inst, site.r);
        self.held_exprs.push(body.clone());
        if wholesale {
            self.lower_wholesale(&body)
        } else {
            self.lower_expr(&body, bx)
        }
    }

    /// Emit the call of the function `func` at `site`.
    #[inline(never)]
    fn emit_call(
        &mut self,
        site: Box<CallSite>,
        (func, res): (u32, FuncResult),
        bx: &LBox,
    ) -> LResult<LV> {
        let CallArguments {
            arrays,
            scalars,
            cadence,
            ..
        } = site.args;
        // The same function over the same arguments (by identity: the same
        // source slots and views, the same scalar operands) at the same
        // precision computes the same values: a call computed
        // unconditionally before is read instead.
        let key: CallKey = (
            func,
            arrays.clone(),
            scalars.iter().map(Operand::key).collect(),
            crate::precision::active(),
        );
        if let Some(&(out, scalar)) = self.call_memo.get(&key) {
            let lv = if scalar {
                LV::Scalar(out)
            } else {
                LV::Arr(out)
            };
            return Ok(self.call_value_at_cell(lv, bx));
        }
        let call = tape_index(self.tables.calls.len(), "calls")?;
        self.tables.calls.push(CallSpec {
            func,
            arrays,
            scalars,
        });
        let sec = self.placement(cadence);
        let out = self.new_slot(&res.shape, &res.origin, res.scalar, sec);
        self.emit(Instr::Call { call, out }, sec);
        // Only a call every later read is sure to follow: not one inside a
        // conditional branch or a recurrence body.
        if !self.in_branch() && self.rule.sweep.is_none() {
            self.call_memo.insert(key, (out, res.scalar));
        }
        let lv = if res.scalar {
            LV::Scalar(out)
        } else {
            LV::Arr(out)
        };
        Ok(self.call_value_at_cell(lv, bx))
    }

    /// Lower the bindings before compiling the callee. Keep the argument
    /// preparation's stack frame off the recursive body-compilation path.
    fn lower_call_arguments(
        &mut self,
        inst: &Arc<CallInstance>,
        r: &Reference<'_>,
        ops: &Instances,
        bx: &LBox,
        wholesale: bool,
    ) -> LResult<CallArguments> {
        let name = r.name;
        // A loop symbol of the tuple list the call is inside: a column of
        // build-time data over the list.
        let is_col =
            |b: &Self, n: &str| bx.tuple != 0 && b.tuple_column_values(bx.tuple, n).is_some();
        // The box a value of the caller is lowered over to be passed: the
        // call's own, except inside a tuple list, where a name that is not a
        // column is one value for every tuple (an array is passed whole),
        // as `resolve_var` reads it there. A contraction index bound to its
        // value at this term reads as that value in either.
        let arg_box = LBox {
            syms: if bx.tuple != 0 { &[] } else { bx.syms },
            lo: if bx.tuple != 0 {
                DimI::new()
            } else {
                bx.lo.clone()
            },
            shape: if bx.tuple != 0 {
                DimU::new()
            } else {
                bx.shape.clone()
            },
            cnames: bx.cnames,
            cvals: bx.cvals.clone(),
            tuple: 0,
            visit: SmallVec::new(),
        };
        let abx = if bx.tuple != 0 { &arg_box } else { bx };
        // The columns of the list the instance reads.
        let mut cols_read: Vec<String> = Vec::new();
        // The loop symbols the expansion would bind around a binding: those
        // the instance body binds and those of the bodies it reaches.
        let mut binders: HashSet<String> = inst.binders().clone();
        binders.extend(
            ops.registry()
                .captured_symbols(&inst.definition.name)
                .iter()
                .cloned(),
        );
        let binders = &binders;
        let mut params: Vec<(String, ArgKind)> = Vec::new();
        let mut arrays: Vec<SrcRef> = Vec::new();
        let mut scalars: Vec<Operand> = Vec::new();
        // The caller's value of each array and each scalar argument.
        let mut arr_lvs: Vec<LV> = Vec::new();
        let mut sc_lvs: Vec<LV> = Vec::new();
        let mut cadence = Cadence::Const;
        let mut n_free = 0usize;
        let mut metadata_names = Vec::new();
        let mut seen_ragged_instances = HashSet::new();
        for p in &inst.definition.params {
            if inst.instance_params.iter().any(|ip| ip == p) {
                continue;
            }
            let Some(b) = r.binding(p) else { continue };
            // A parameter the body never reads: its expansion never evaluates
            // the binding, and neither does the call.
            if inst.definition.param_roles().get(p).is_none() {
                continue;
            }
            // An inline `const` is build-time data the lowering reads (a
            // sorted axis, a lookup table): it is compiled into the instance,
            // as a literal is.
            if let Expr::Operator(op) = b
                && let Some(c) = self.const_operand(op)
            {
                match eval_const(&c) {
                    // An empty array has no slot form: compiled into the
                    // instance, as a literal is.
                    Value::Array(a) if a.is_empty() => {
                        let text = inline_text(c.as_ref());
                        params.push((p.clone(), ArgKind::Inline(text)));
                    }
                    Value::Array(a) => {
                        let lv = self.const_literal_array(&c, &a, None)?;
                        let LV::Arr(slot) = lv else {
                            bail_tape!("operator reference `{name}`: a constant array argument");
                        };
                        let (shape, origin) = self.lv_box(&lv).expect("an array slot has a box");
                        arrays.push(SrcRef::Slot(slot));
                        arr_lvs.push(lv);
                        let vals: Vec<f64> = a.iter().copied().collect();
                        let sorted = non_decreasing(vals.len(), |j| vals[j]);
                        params.push((p.clone(), ArgKind::ConstLit(shape, origin, sorted)));
                    }
                    Value::Scalar(x) => {
                        params.push((
                            p.clone(),
                            ArgKind::Lit(crate::precision::round(x).to_bits()),
                        ));
                    }
                }
                continue;
            }
            // Only capture runtime reads. A nested reference can bind a
            // name to a structural parameter, such as a FAQ's index set.
            let reads = crate::operator_refs::site_reads(b, ops.registry());
            // A column of a tuple list is a loop symbol of the call's box as
            // an axis is.
            let reads_box = reads.iter().any(|n| bx.syms.contains(n) || is_col(self, n));
            // A constant array is build-time data the lowering reads by its
            // name (its values, its boundary policy): a binding that reads
            // one is compiled into the instance under that name.
            let reads_const = reads.iter().any(|n| self.const_arrays.is_const(n));
            if reads_box
                || reads_const
                || (!binders.is_empty() && reads.iter().any(|n| binders.contains(n)))
            {
                // A binding that reads a loop symbol, of the call's box or of
                // the body, has no value before the call: it is compiled into
                // the instance (its structure is part of the key) and read
                // where the body reads the parameter. Every other name it
                // reads is an argument of its own, named by position, so two
                // sites that read different arrays the same way share one
                // function.
                // A column it reads is the function's column of that name.
                cols_read.extend(
                    reads
                        .iter()
                        .filter(|n| !binders.contains(*n) && is_col(self, n))
                        .cloned(),
                );
                let caller_names: Vec<&String> = reads
                    .iter()
                    .filter(|n| !binders.contains(*n) && !bx.syms.contains(n) && !is_col(self, n))
                    .collect();
                let mut rename: FxHashMap<String, String> = FxHashMap::default();
                for n in caller_names {
                    // A constant array keeps its name (the function reads it
                    // as the caller does); any other name is positional.
                    let pos = if self.const_arrays.is_const(n) {
                        n.clone()
                    } else {
                        n_free += 1;
                        format!("\0arg{}", n_free - 1)
                    };
                    if params.iter().any(|(q, _)| *q == pos) {
                        continue;
                    }
                    if let Some(kind) = self.known_name_arg(n) {
                        params.push((pos.clone(), kind));
                        rename.insert(n.clone(), pos);
                        continue;
                    }
                    let v = Expr::Variable(n.clone());
                    let lv = if wholesale {
                        self.lower_wholesale(&v)?
                    } else {
                        self.lower_expr(&v, abx)?
                    };
                    cadence = cadence.max(self.lv_cadence(&lv));
                    let kind =
                        self.arg_kind(lv, &mut arrays, &mut scalars, &mut arr_lvs, &mut sc_lvs);
                    if kind == ArgKind::Unsupported {
                        bail_tape!(
                            "operator reference `{name}`: `{n}` is an array over a box that does \
                             not start at 1, which a called function does not take yet"
                        );
                    }
                    params.push((pos.clone(), kind));
                    rename.insert(n.clone(), pos);
                }
                let renamed =
                    crate::binders::rename_free_names(b, crate::binders::Binders::SCOPE, &|n| {
                        rename.get(n).cloned()
                    });
                collect_ragged_offsets(
                    &renamed,
                    ops,
                    &mut seen_ragged_instances,
                    &mut metadata_names,
                );
                let text = inline_text(&renamed);
                params.push((p.clone(), ArgKind::Inline(text)));
                continue;
            }
            if let Expr::Variable(n) = b
                && let Some(kind) = self.known_name_arg(n)
            {
                params.push((p.clone(), kind));
                continue;
            }
            let lv = match b {
                _ if wholesale => self.lower_wholesale(b),
                // A reference whose value is a makearray that is the same
                // array at every cell of the call's box (in a tuple list,
                // reading none of its columns) is passed whole: over the
                // box it would be placed at the box's coordinates.
                Expr::Operator(r) if self.reference_to_whole_makearray(r, bx) => {
                    self.lower_call_wholesale(r)
                }
                _ => self.lower_expr(b, abx),
            }
            .map_err(|e| {
                Bail::new(format!(
                    "operator reference `{name}`, binding of `{p}` (box {:?}{}): {}",
                    bx.syms,
                    if wholesale { ", whole-array" } else { "" },
                    e.reason
                ))
            })?;
            // A binding whose value is an array producer — an inline `faq`
            // or a reference whose value is one — that is the same array at
            // every cell of the call's box is one value, and an array value
            // carries no origin (esm-spec §4.3.2; `index` reads a
            // materialized `faq` by position). Its lowering sits at the
            // producer's own coordinates (an interior stencil's `[4, NX-3]`
            // passed to a frame that places it in its interior region): it is
            // passed from 1, as the function's array argument is.
            let lv = if self.binding_is_array_value(b, bx) {
                self.reorigin_to_one(lv)
            } else {
                lv
            };
            cadence = cadence.max(self.lv_cadence(&lv));
            let kind = self.arg_kind(lv, &mut arrays, &mut scalars, &mut arr_lvs, &mut sc_lvs);
            if kind == ArgKind::Unsupported {
                bail_tape!(
                    "operator reference `{name}`: the binding of `{p}` is an array over a box \
                     that does not start at 1, which a called function does not take yet"
                );
            }
            params.push((p.clone(), kind));
        }
        // An instance parameter's value is spelled into the instance body
        // (esm-spec §9.6.4 rule 3); a name of the caller that it spells and
        // the body also reads as a variable is an argument under that name.
        {
            let free: Vec<String> = crate::operator_refs::site_reads(&inst.body, ops.registry())
                .into_iter()
                .filter(|n| {
                    n != "t"
                        && !n.starts_with('\0')
                        && !inst.definition.params.iter().any(|p| p == n)
                        && !params.iter().any(|(q, _)| q == n)
                })
                .collect();
            // Join columns and ragged offsets name build-time data as strings.
            // Pass reachable ragged offsets through intermediate calls so each
            // callee can capture the data it needs from its immediate caller.
            collect_join_names(&inst.body, &mut metadata_names);
            collect_ragged_offsets(
                &inst.body,
                ops,
                &mut seen_ragged_instances,
                &mut metadata_names,
            );
            metadata_names.sort();
            metadata_names.dedup();
            for n in metadata_names {
                if free.contains(&n) || params.iter().any(|(q, _)| *q == n) {
                    continue;
                }
                if let Some(kind) = self.known_name_arg(&n) {
                    params.push((n, kind));
                }
            }
            for n in free {
                if is_col(self, &n) {
                    cols_read.push(n);
                    continue;
                }
                if let Some(kind) = self.known_name_arg(&n) {
                    params.push((n, kind));
                    continue;
                }
                let v = Expr::Variable(n.clone());
                let lv = if wholesale {
                    self.lower_wholesale(&v)?
                } else {
                    self.lower_expr(&v, abx)?
                };
                cadence = cadence.max(self.lv_cadence(&lv));
                let kind = self.arg_kind(lv, &mut arrays, &mut scalars, &mut arr_lvs, &mut sc_lvs);
                if kind == ArgKind::Unsupported {
                    bail_tape!(
                        "operator reference `{name}`: `{n}` is an array over a box that does not \
                         start at 1, which a called function does not take yet"
                    );
                }
                params.push((n, kind));
            }
        }
        let tuple = (bx.tuple != 0).then(|| {
            cols_read.sort();
            cols_read.dedup();
            let mut t = self.funcs.borrow_mut();
            cols_read
                .iter()
                .map(|n| {
                    let (vals, _) = self
                        .tuple_column_values(bx.tuple, n)
                        .expect("a column of the open list");
                    let id = Arc::as_ptr(&vals) as usize;
                    t.known_vals.insert(id, vals);
                    (n.clone(), id)
                })
                .collect()
        });
        let key = FuncKey {
            instance: Arc::as_ptr(inst) as usize,
            wholesale,
            params,
            syms: bx.syms.to_vec(),
            lo: bx.lo.clone(),
            shape: bx.shape.clone(),
            tuple,
            precision: crate::precision::active(),
        };
        Ok(CallArguments {
            key,
            arrays,
            scalars,
            arr_lvs,
            sc_lvs,
            cadence,
        })
    }

    /// Read a rank-0 call result as a scalar at a recurrence cell, as the
    /// per-cell evaluator does when it publishes a cell.
    fn call_value_at_cell(&mut self, lv: LV, bx: &LBox) -> LV {
        let at_cell = self.rule.sweep.is_some() && bx.shape.is_empty() && bx.tuple == 0;
        match self.lv_box(&lv) {
            Some((shape, _)) if at_cell && shape.is_empty() => self.emit_load_elem(&lv, &[]),
            _ => lv,
        }
    }

    /// The build-time values over the tuple list `bx` of the reference
    /// `node` read as a subscript: its
    /// instance body at its bindings, folded with the kernels the list's
    /// positions are folded with. The positions are build-time data the
    /// gather table holds, so nothing of the body is lowered into the caller;
    /// `None` when the body is not build-time data over the list.
    pub(super) fn call_known_values(
        &mut self,
        node: &Arc<ExpressionNode>,
        bx: &LBox,
    ) -> LResult<Option<Arc<Vec<f64>>>> {
        let Some(ops) = self.ops else {
            return Ok(None);
        };
        let Ok(inst) = ops.instance_of_node(node) else {
            return Ok(None);
        };
        let Some(r) = crate::operator_refs::reference_node(node) else {
            return Ok(None);
        };
        let body = specialize_reference(&inst, r);
        self.known_over_list(&body, bx, true)
    }

    /// A caller name whose value the build knows (a constant observed it can
    /// fold, a known payload): the instance takes it as build-time data.
    fn known_name_arg(&mut self, n: &str) -> Option<ArgKind> {
        let (shape, vals) = self.known_named(n)?;
        if shape.is_empty() {
            return None;
        }
        let id = Arc::as_ptr(&vals) as usize;
        self.funcs.borrow_mut().known_vals.insert(id, vals);
        let origin: DimI = shape.iter().map(|_| 1).collect();
        Some(ArgKind::Known(shape, origin, id))
    }

    /// Whether the binding `b`, passed in `bx`, is an array value the same
    /// at every cell of the box: an inline `faq` with output indices, or an
    /// operator reference whose value is an array producer
    /// (`compile::reference_is_array_producer`), reading none of the box's
    /// symbols.
    fn binding_is_array_value(&self, b: &Expr, bx: &LBox) -> bool {
        let Expr::Operator(node) = b else {
            return false;
        };
        let producer = if node.op == crate::operator_refs::APPLY_OP {
            self.ops.is_some_and(|ops| {
                crate::simulate_array::compile::reference_is_array_producer(node, ops)
            })
        } else {
            crate::faq::is_faq_op(&node.op)
                && node.output_idx.as_ref().is_some_and(|v| !v.is_empty())
        };
        producer && self.same_array_at_every_cell(b, bx)
    }

    /// What the function sees of an argument the caller lowered to `lv`,
    /// recording it as an array or scalar argument where it is one.
    fn arg_kind(
        &mut self,
        lv: LV,
        arrays: &mut Vec<SrcRef>,
        scalars: &mut Vec<Operand>,
        arr_lvs: &mut Vec<LV>,
        sc_lvs: &mut Vec<LV>,
    ) -> ArgKind {
        let bounds = self
            .operand_range(&self.op_of(&lv))
            .map(|(lo, hi)| (lo.to_bits(), hi.to_bits()));
        match lv {
            LV::Lit(x) => ArgKind::Lit(x.to_bits()),
            LV::Time => ArgKind::Time,
            LV::Param(i) => {
                scalars.push(Operand::Param(i));
                sc_lvs.push(lv);
                ArgKind::Scalar
            }
            LV::Scalar(s) => {
                scalars.push(Operand::Slot(s));
                sc_lvs.push(lv);
                ArgKind::Scalar
            }
            LV::Arr(_) | LV::State(_) if self.tile_source(&lv).is_some() => {
                let (name, axes) = self.tile_source(&lv).expect("a tile source");
                let (shape, origin) = self.lv_box(&lv).expect("a tile source has a box");
                arrays.push(match lv {
                    LV::Arr(s) => SrcRef::Slot(s),
                    LV::State(ix) => SrcRef::State(ix),
                    _ => unreachable!("matched above"),
                });
                arr_lvs.push(lv);
                ArgKind::Tile(shape, origin, axes, name)
            }
            LV::Arr(_) if self.lv_box(&lv).is_some_and(|(shape, _)| shape.is_empty()) => {
                // The function reads a rank-0 value through its scalar
                // arguments. Only sources with axes use the array arguments.
                let v = self.emit_load_elem(&lv, &[]);
                let LV::Scalar(s) = v else {
                    unreachable!("a loaded element is a scalar slot")
                };
                scalars.push(Operand::Slot(s));
                sc_lvs.push(v);
                ArgKind::Scalar
            }
            LV::Arr(s) => {
                let (shape, origin) = self.lv_box(&lv).expect("an array slot has a box");
                if origin.iter().any(|&o| o != 1) {
                    // A function's state variable is a whole array from 1;
                    // a value over a box that starts elsewhere has no
                    // argument form yet.
                    return ArgKind::Unsupported;
                }
                // A payload the build knows is passed by reference like any
                // array: the instance is not specialized on its values.
                arrays.push(SrcRef::Slot(s));
                arr_lvs.push(lv);
                ArgKind::Array(shape, origin, bounds)
            }
            LV::State(ix) => match self.lv_box(&lv) {
                Some((_, origin)) if origin.iter().any(|&o| o != 1) => ArgKind::Unsupported,
                Some((shape, origin)) => {
                    arrays.push(SrcRef::State(ix));
                    arr_lvs.push(lv);
                    ArgKind::Array(shape, origin, bounds)
                }
                None => {
                    scalars.push(Operand::State(ix));
                    sc_lvs.push(lv);
                    ArgKind::Scalar
                }
            },
        }
    }

    /// Lower `inst`'s body once, for the arguments `key` describes, into a
    /// function program.
    fn build_function(&self, inst: &Arc<CallInstance>, key: &FuncKey, bx: &LBox) -> LResult<Built> {
        let mut callee = self.callee(inst, key)?;
        let (mut f, body) = self.callee_builder(&mut callee, &inst.definition.name)?;
        let lv = if key.wholesale {
            f.lower_wholesale_rule(|f| f.lower_wholesale(body))?
        } else {
            self.lower_callee_body(&mut f, body, key, bx)?
        };
        f.finish_function(lv, &inst.definition.name)
    }

    /// What the function of `inst` at `key` is lowered from.
    #[inline(never)]
    fn callee(&self, inst: &CallInstance, key: &FuncKey) -> LResult<Box<Callee<'m>>> {
        let name = &inst.definition.name;
        let mut var_shapes: IndexMap<String, VarShape> = IndexMap::new();
        let mut param_names: Vec<String> = Vec::new();
        // What the instance is compiled with in place of a parameter: a
        // literal, the time, or a binding that reads a loop symbol. The
        // instance body is specialized with them once, here; every other
        // parameter is an argument of the call.
        let mut fixed: FxHashMap<String, Expr> = FxHashMap::default();
        let mut known: Vec<(String, DimU, DimI, Arc<Vec<f64>>)> = Vec::new();
        let mut const_aliases: Vec<String> = Vec::new();
        let mut sorted_names: Vec<String> = Vec::new();
        let mut argument_ranges = FxHashMap::default();
        // Each state variable's tile domain and the caller's name for it, in
        // `var_shapes` order (empty for an argument that is not a tile
        // source).
        let mut tile_states: Vec<(String, Vec<TileAxisDom>, String)> = Vec::new();
        for (p0, kind) in &key.params {
            // A runtime argument named like the time would read as the time
            // (the lowering resolves `t` first): it is renamed in the body.
            let renamed;
            let p = if p0 == "t"
                && matches!(
                    kind,
                    ArgKind::Array(..) | ArgKind::Tile(..) | ArgKind::Scalar | ArgKind::Known(..)
                ) {
                renamed = "\0param_t".to_string();
                fixed.insert(p0.clone(), Expr::Variable(renamed.clone()));
                &renamed
            } else {
                p0
            };
            match kind {
                ArgKind::Lit(bits) => {
                    fixed.insert(p.clone(), Expr::Number(f64::from_bits(*bits)));
                }
                ArgKind::Time => {
                    fixed.insert(p.clone(), Expr::Variable("t".to_string()));
                }
                ArgKind::Array(shape, origin, bounds) => {
                    let (ix, _) = var_shapes.insert_full(
                        p.clone(),
                        VarShape {
                            shape: shape.to_vec(),
                            origin: origin.to_vec(),
                            flat_offset: 0,
                        },
                    );
                    if let Some((lo, hi)) = bounds {
                        argument_ranges.insert(
                            tape_index(ix, "operator array arguments")?,
                            (f64::from_bits(*lo), f64::from_bits(*hi)),
                        );
                    }
                }
                ArgKind::Tile(shape, origin, axes, caller) => {
                    var_shapes.insert(
                        p.clone(),
                        VarShape {
                            shape: shape.to_vec(),
                            origin: origin.to_vec(),
                            flat_offset: 0,
                        },
                    );
                    tile_states.push((p.clone(), axes.clone(), caller.clone()));
                }
                ArgKind::Scalar => param_names.push(p.clone()),
                ArgKind::Unsupported => unreachable!("declined at the call"),
                ArgKind::ConstLit(shape, origin, sorted) => {
                    if *sorted {
                        sorted_names.push(p.clone());
                    }
                    var_shapes.insert(
                        p.clone(),
                        VarShape {
                            shape: shape.to_vec(),
                            origin: origin.to_vec(),
                            flat_offset: 0,
                        },
                    );
                    const_aliases.push(p.clone());
                }
                ArgKind::Known(shape, origin, id) => {
                    let vals = Arc::clone(&self.funcs.borrow().known_vals[id]);
                    known.push((p.clone(), shape.clone(), origin.clone(), vals));
                }
                ArgKind::Inline(text) => {
                    let e: Expr = serde_json::from_str(text)
                        .map_err(|e| Bail::new(format!("operator reference `{name}`: {e}")))?;
                    fixed.insert(p.clone(), e);
                }
            }
        }
        let forcing = ForcingInputs {
            shapes: FxHashMap::default(),
            unsized_: HashSet::new(),
            discrete: self.discrete_forcing,
        };
        let const_scope = (!const_aliases.is_empty()).then(|| {
            (const_aliases.iter()).fold(self.const_arrays.clone(), |sc, p| sc.with_alias(p))
        });
        // A tile source argument is read as the tile reads it: the function
        // is built as a tile build over its state variables' domains.
        let tile = (!tile_states.is_empty()).then(|| {
            let mut states = Vec::with_capacity(var_shapes.len());
            let mut names = Vec::with_capacity(var_shapes.len());
            for v in var_shapes.keys() {
                match tile_states.iter().find(|(p, _, _)| p == v) {
                    Some((_, axes, caller)) => {
                        states.push(axes.clone());
                        names.push(caller.clone());
                    }
                    None => {
                        states.push(Vec::new());
                        names.push(v.clone());
                    }
                }
            }
            TileLowering {
                states,
                observed: FxHashMap::default(),
                faq_subscripts_are_global: self.faq_subscripts_are_global,
                makearray_regions_are_clipped: true,
                names,
                state_ranges: Vec::new(),
                lane: self.lane.clone(),
            }
        });
        // Rebuilt under the interner, so a subtree the body repeats is one
        // node and value numbering shares its lowering, as it shares the
        // repeated subtrees of a loaded expression.
        // A binding compiled into the instance may read an argument that is
        // itself a literal or the time: those are substituted into it first.
        let plain: FxHashMap<String, Expr> = fixed
            .iter()
            .filter(|(p, _)| {
                key.params
                    .iter()
                    .any(|(q, k)| q == *p && matches!(k, ArgKind::Lit(_) | ArgKind::Time))
            })
            .map(|(p, e)| (p.clone(), e.clone()))
            .collect();
        if !plain.is_empty() {
            for (p, e) in fixed.iter_mut() {
                if !plain.contains_key(p) {
                    *e = specialize(e, &plain);
                }
            }
        }
        let body = {
            let _intern = crate::intern::InternScope::new();
            specialize(&inst.body, &fixed)
        };
        Ok(Box::new(Callee {
            var_shapes,
            param_names,
            body,
            known,
            sorted_names,
            argument_ranges,
            forcing,
            const_scope,
            tile,
        }))
    }

    /// The builder of the function, ready to lower the body.
    #[inline(never)]
    fn callee_builder<'b>(
        &self,
        c: &'b mut Callee<'m>,
        name: &str,
    ) -> LResult<(Box<TapeBuilder<'b>>, &'b Expr)>
    where
        'm: 'b,
    {
        let mut f: Box<TapeBuilder<'b>> = Box::new(TapeBuilder::new(
            &c.var_shapes,
            &c.param_names,
            FxHashMap::default(),
            c.const_scope.as_ref().unwrap_or(self.const_arrays),
            &c.forcing,
        ));
        f.tile = c.tile.as_ref();
        f.argument_ranges = std::mem::take(&mut c.argument_ranges);
        f.faq_subscripts_are_global = self.faq_subscripts_are_global;
        f.lane = self.lane.clone();
        f.ops = self.ops;
        for n in &c.sorted_names {
            if let Some(&ix) = f.state_ix.get(n.as_str()) {
                f.sorted_states.insert(ix as u32);
            }
        }
        f.funcs = Rc::clone(&self.funcs);
        f.passes = self.passes;
        f.is_function = true;
        // Held so the address value numbering keys its nodes by stays its.
        f.held_exprs.push(c.body.clone());
        f.begin_rule(RuleInfo {
            name: format!("operator {name}"),
            kind: RuleKind::Observed(0),
            cadence: Cadence::Continuous,
        });
        // Bound deferred: a payload the body reads only through build-time
        // data (a gather at known positions, a join gate's envelopes) is
        // never materialized, and one it reads whole is defined once at the
        // head of the CONST section ([`TapeBuilder::materialize_deferred`]).
        let defer = std::mem::replace(&mut f.defer_inputs, true);
        for (p, shape, origin, vals) in std::mem::take(&mut c.known) {
            let slot = f.emit_const_data(&shape, &origin, vals, false)?;
            f.obs_defined.insert(p, ObsVal::Taped(LV::Arr(slot)));
        }
        f.defer_inputs = defer;
        Ok((f, &c.body))
    }

    /// Lower `body` over the call's box in the function's builder `f`.
    fn lower_callee_body(
        &self,
        f: &mut TapeBuilder,
        body: &Expr,
        key: &FuncKey,
        bx: &LBox,
    ) -> LResult<LV> {
        let mut fbox = LBox::new(&key.syms, bx.lo.clone(), bx.shape.clone());
        if let Some(cols) = &key.tuple {
            // Inside a tuple list: a list of the function's own with the
            // columns of the caller's that the instance reads, one tuple
            // per tuple of the caller's.
            let len = bx.shape[0];
            let (names, vals): (Vec<String>, Vec<Arc<Vec<f64>>>) = {
                let t = self.funcs.borrow();
                cols.iter()
                    .map(|(n, id)| (n.clone(), Arc::clone(&t.known_vals[id])))
                    .unzip()
            };
            fbox.tuple = f.open_tuple_frame(names, vals, len);
        }
        f.push_scope();
        let lv = f.lower_expr(body, &fbox);
        f.pop_scope();
        lv
    }

    /// The function of this builder, whose body is lowered to `lv`.
    #[inline(never)]
    fn finish_function(self: Box<Self>, lv: LV, name: &str) -> LResult<Built> {
        let mut f = self;
        // A fail-closed fault the body can latch is emitted in the function
        // (its `Fault` / `FaultScan`), and latches when a call runs it.
        f.flush_rule_fault()?;
        f.take_tile_violation()?;
        f.end_rule();
        f.note_lowering_passes();
        let state_count = f.var_shapes.len();
        let passthrough = match lv {
            LV::Lit(x) => Some(Passthrough::Lit(x)),
            LV::Time => Some(Passthrough::Time),
            LV::State(k) if (k as usize) < state_count => Some(Passthrough::Array(k as usize)),
            LV::Param(k) => Some(Passthrough::Scalar(k as usize)),
            LV::State(_) => bail_tape!("operator reference `{name}`: an unexpected state read"),
            LV::Scalar(_) | LV::Arr(_) => None,
        };
        if let Some(value) = passthrough {
            // A folded result can still come from a faulting expression.
            // Preserve the function so the execution can report that fault.
            let funcs = f.funcs.borrow();
            let can_fault = f.streams.iter().flatten().any(|chunk| {
                chunk
                    .instrs
                    .iter()
                    .any(|(instr, _)| instr.can_fault(&f.tables.calls, &funcs.faults))
            });
            if !can_fault {
                return Ok(Built::Value(value));
            }
        }
        let result = f.ensure_slot(&lv);
        let d = &f.tables.slots[result as usize];
        let res = FuncResult {
            shape: d.shape.clone(),
            origin: d.origin.clone(),
            scalar: d.scalar,
        };
        let export = Instr::Export {
            slot: result,
            export: 0,
        };
        f.emit(export, Cadence::Continuous);
        f.materialize_deferred();
        let mut prog = f.assemble(vec![("result".to_string(), result)]);
        prog.is_function = true;
        Ok(Built::Function(Box::new(prog), res))
    }
}

/// The text of [`ArgKind::Inline`]: the wire JSON with its object keys sorted.
/// An expression holds its call bindings and ranges in hash maps, and two
/// equal bindings must have one [`FuncKey`].
fn inline_text(binding: &impl serde::Serialize) -> String {
    serde_json::to_value(binding).map_or_else(
        |_| String::new(),
        |mut value| {
            value.sort_all_objects();
            value.to_string()
        },
    )
}

/// Every name a `join` clause in `e` spells (key columns, overlap envelope
/// factors).
fn collect_join_names(e: &Expr, out: &mut Vec<String>) {
    if let Expr::Operator(node) = e {
        for clause in node.join.iter().flatten() {
            out.extend(clause.on.iter().flatten().cloned());
            if let Some(ov) = &clause.overlap {
                out.extend(ov.src_env.iter().chain(ov.tgt_env.iter()).cloned());
            }
        }
        node.for_each_child(&mut |c| collect_join_names(c, out));
    }
}

/// The offsets factors of resolved ragged ranges in `e` and its callees. A
/// contraction reads the per-parent lengths by a name no expression spells.
fn collect_ragged_offsets(
    e: &Expr,
    ops: &Instances,
    seen: &mut HashSet<*const CallInstance>,
    out: &mut Vec<String>,
) {
    if let Expr::Operator(node) = e {
        for spec in node.ranges.iter().flat_map(|r| r.values()) {
            if let Some((offsets, _)) = spec.ragged() {
                out.push(offsets.to_string());
            }
        }
        if let Some(reference) = crate::operator_refs::reference_node(node)
            && let Ok(instance) = ops.instance(&reference)
            && seen.insert(Arc::as_ptr(&instance))
        {
            collect_ragged_offsets(&instance.body, ops, seen, out);
        }
        node.for_each_child(&mut |c| collect_ragged_offsets(c, ops, seen, out));
    }
}

/// The instance body with the reference's remaining bindings applied.
pub(super) fn specialize_reference(inst: &CallInstance, r: Reference<'_>) -> Expr {
    inst.bound_body(&r)
}

/// `body` with each parameter of `fixed` that it reads replaced by what the
/// instance fixes it to, where a node of `body` does not rebind the name.
fn specialize(body: &Expr, fixed: &FxHashMap<String, Expr>) -> Expr {
    crate::operator_refs::substitute_params(body, fixed)
}

/// What lowering a body gave.
enum Built {
    Function(Box<TapeProgram>, FuncResult),
    Value(Passthrough),
}

/// A body whose value needs no instruction.
#[derive(Clone, Copy)]
enum Passthrough {
    Lit(f64),
    Time,
    /// The k-th array argument.
    Array(usize),
    /// The k-th scalar argument.
    Scalar(usize),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callee_builder_takes_argument_metadata() {
        let discrete = HashSet::new();
        let inputs = || ForcingInputs {
            shapes: Default::default(),
            unsized_: Default::default(),
            discrete: &discrete,
        };
        let vars = IndexMap::new();
        let consts = ConstArrayScope::default();
        let forcing = inputs();
        let caller = TapeBuilder::new(&vars, &[], Default::default(), &consts, &forcing);
        let mut c = Callee {
            var_shapes: IndexMap::new(),
            param_names: vec![],
            body: Expr::Variable("x".into()),
            known: vec![(
                "x".into(),
                vec![1].into(),
                vec![1].into(),
                Arc::new(vec![2.0]),
            )],
            sorted_names: vec![],
            argument_ranges: Default::default(),
            forcing: inputs(),
            const_scope: None,
            tile: None,
        };
        c.argument_ranges.insert(0, (1.0, 3.0));
        let (builder, _) = caller.callee_builder(&mut c, "test").unwrap();
        assert_eq!(builder.argument_ranges[&0], (1.0, 3.0));
        assert!(builder.obs_defined.contains_key("x"));
        drop(builder);
        assert!(c.argument_ranges.is_empty());
        assert!(c.known.is_empty());
    }

    /// Each read of the document hashes its bindings with other keys.
    #[test]
    fn equal_inline_bindings_have_one_text() {
        let doc = r#"{"op":"apply_operator","args":[],"name":"cross","bindings":
            {"a":"i","b":{"op":"+","args":["j",1]},"c":2.5,"d":"p","e":"q","f":"r"}}"#;
        let texts: HashSet<String> = (0..16)
            .map(|_| inline_text(&serde_json::from_str::<Expr>(doc).unwrap()))
            .collect();
        assert_eq!(texts.len(), 1);
        let read: Expr = serde_json::from_str(texts.iter().next().unwrap()).unwrap();
        assert_eq!(read, serde_json::from_str::<Expr>(doc).unwrap());
    }
}
