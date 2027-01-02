//! `lanes` (API_SPEC §5.8, RFC U3 §6): a pointwise or column operator over a
//! run-time list of cells or columns.
//!
//! A lane program is the operator's rules rewritten over one lane axis of
//! `capacity` lanes (and, for a column operator, the whole of every other
//! axis), and re-lowered: a state read at the lane's own cell becomes a read
//! of the lane block, and every value that depends on the cell's index — a
//! coordinate, a level gate, an affine read of an array parameter, a forcing
//! buffer or a state-free observed — is computed from the lane's entry of
//! `cells`, which the call copies into the program's state each time. One
//! build serves every batch of up to `capacity` lanes; a lane's result
//! depends only on its own inputs, so lane order, duplicates and padding
//! cannot change a value.
//!
//! The pre-gather plan ([`LaneProgram::lane_inputs`]) hoists every read of a
//! non-state array whose subscripts depend on the lane's cell alone into a
//! per-lane buffer: [`LaneProgram::gather_lane_inputs`] fills the buffers once
//! per batch, and [`LaneProgram::eval_gathered_into`] runs the program with
//! those reads replaced by reads of the buffers. A plain call gathers for
//! itself and runs the same program, so a call's work is proportional to its
//! lanes: the whole-domain values the hoisted reads reach (state-free
//! observeds of the data) live once per lane program, in the gather
//! program's context, computed once per parameter vector and forcing set
//! and shared by every workspace.

use super::forcing::{ForcingSet, ForcingSignature, ForcingSlot, RhsError, shape};
use super::tile::{declined_error, plain_precision, refused, shell};
use super::walk::{AxisSpec, text_hash};
use super::{
    Blocks, Decomposition, LaneBlock, LaneKind, LaneLayout, ProgramModel, RhsProgram, RhsWorkspace,
    TileInput, WsExec, build_error, check_forcing, check_lengths, check_owner, index_set_sizes,
    next_program_id, slot_map, tape_fault, var_infos,
};
use crate::binders::{Binders, collect_binders, free_names};
use crate::operator_refs::{APPLY_OP, CallInstance, Instances, reference_node};
use crate::simulate::SimulateError;
use crate::simulate_array::eval::{detect_offset_prefix_scan, scan_window};
use crate::simulate_array::tape::{
    CallInputs, ForcingView, Instr, RuleKind, TapeCtx, TapeProgram, TileLowering, ZeroDy,
    funcs_can_fault, rhs_rule_writes_plus_zero, run_tape_inputs,
};
use crate::simulate_array::{AlgebraicRule, ArrayCompiled, RhsRule, VarShape};
use crate::simulate_array::{DimU, index_cell::ElementwiseCell};
use crate::types::{Expr, ExpressionNode, RegionBound};
use indexmap::IndexMap;
use rustc_hash::FxHashMap;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

mod regions;
mod shares;

/// The starting name for the loop symbol every rewritten rule runs over.
const LANE: &str = "__lane";

fn cell_var(set: &str) -> String {
    format!("__cell_{set}")
}

fn input_var(k: usize) -> String {
    format!("__lane_input_{k}")
}

/// The lane block holding each lane's time (U19): `t` in a lane rule reads
/// its lane's entry.
const LANE_T: &str = "__lane_t";

/// The start of the name of the block that holds one row per lane of an array
/// that differs between the lanes ([`RhsProgram::lanes_with_inputs`]).
const LANE_ROW: &str = "__lane_row_";

fn row_var(array: &str) -> String {
    format!("{LANE_ROW}{array}")
}

/// Whether the lane rewrite made the name `x`: the lane index, or a block with
/// one value or one row per lane (its time, a cell coordinate, a hoisted read).
fn is_lane_name(x: &str, lane: &str) -> bool {
    x == lane || x.starts_with("__cell_") || is_lane_value(x)
}

/// Whether `x` is a block of the lane program that the gather program does not
/// hold: a lane's time, a hoisted read or a row.
fn is_lane_value(x: &str) -> bool {
    x == LANE_T || x.starts_with("__lane_input_") || x.starts_with(LANE_ROW)
}

fn lane_index(v: &str, lane: &str) -> Expr {
    Expr::operator(ExpressionNode {
        op: "index".to_string(),
        args: vec![
            Expr::Variable(v.to_string()),
            Expr::Variable(lane.to_string()),
        ],
        ..Default::default()
    })
}

/// A lane program (RFC U3 §6). `Send + Sync + Clone`; it reads the forcing
/// sets of the program it was built from.
#[derive(Clone)]
pub struct LaneProgram {
    inner: Arc<LaneInner>,
}

struct LaneInner {
    id: u64,
    /// The rules rewritten over the lane axis, every hoisted read taken
    /// from its lane buffer: what every call runs.
    prog: Arc<TapeProgram>,
    /// The gather program's context, which every gather of this program
    /// and its clones runs in (see [`Shared`]). The gather program has one
    /// rule per hoisted read, and the whole-domain state-free observeds
    /// those reads reach.
    shared: Shared,
    /// The forcing slot each forcing load of `prog` and `gather` reads.
    slot_of: [Vec<u32>; 2],
    /// How `prog` reads the time (U19).
    timing: LaneTime,
    blocks: Blocks,
    layout: LaneLayout,
    /// The `(offset, length)` ranges of a call's `u` and `aux` (laid out in
    /// the lane state, `aux` after `u`) that `prog` may read, ascending and
    /// merged: the blocks of the variables its tape reads (the tape's
    /// per-variable read flag). The values elsewhere change nothing it
    /// writes, so a call copies only these.
    reads: Vec<(usize, usize)>,
    forcing_signature: ForcingSignature,
    capacity: usize,
    sets: Vec<String>,
    /// The global extent of each lane set, for validating `cells`.
    extents: Vec<i64>,
    /// The values the gather writes for each lane: one per hoisted read, then
    /// the rows.
    n_inputs: usize,
    /// What those values are, to tell whether another program's fit.
    row: Arc<InputRow>,
    params: super::ParamRule,
    declared: Arc<HashSet<String>>,
    /// Lane programs use the document precision for all variables.
    precision: crate::precision::Precision,
    /// What each pass did for the lane and gather programs together
    /// ([`LaneProgram::passes`]).
    pass_records: Vec<crate::passes::PassRecord>,
}

/// What one lane's gathered values are: equal for the programs of one document
/// and set of names built for different capacities.
#[derive(PartialEq)]
struct InputRow {
    /// The program the lanes were made from.
    source: u64,
    sets: Vec<String>,
    gathers: Vec<Expr>,
    rows: Vec<InputBlock>,
}

/// One row per lane of an array that differs between the lanes: its axes
/// outside the lane's sets, each `1..=n`, at the lane's own cell.
#[derive(Clone, PartialEq)]
struct InputBlock {
    array: String,
    /// The array at the lane's cell and the row's own symbols.
    read: Expr,
    symbols: Vec<String>,
    extents: Vec<usize>,
}

/// How a lane program reads `t` (U19).
enum LaneTime {
    /// Every rule reads `t` per lane, and every observed that depends on
    /// it is computed per lane: one program serves every batch, its lanes
    /// at one time or at several.
    PerLane,
    /// No rule reads `t`, or some state-free observed that depends on it
    /// has no lane form: that observed (with every observed of `t` it
    /// reads) stays whole-domain, evaluated at the call's one time, so a
    /// batch's lanes must share one time. The reason, when there is one,
    /// is the error a batch at mixed times returns.
    Once(Option<String>),
}

/// The gather program's context, shared by every workspace and lane input
/// of one lane program (and its clones): it holds the whole-domain values
/// of the state-free observeds the hoisted reads reach, computed once per
/// parameter vector and forcing set (the tape's CONST and SEGMENT
/// sections), so no workspace holds a whole-domain array. A gather is a
/// short critical section: it reads each hoisted value at each lane's cell.
///
/// Calls may alternate between forcing sets (a lane pool whose lanes
/// straddle a forcing refresh evaluates some stages on the old set and some
/// on the new one), so the context keeps the SEGMENT values of the last few
/// sets it left ([`TapeCtx::keep_segments`], least recently used dropped
/// first), and returning to one exchanges its values back in rather than
/// computing them over the domain again. A set's values are also dropped,
/// at the next gather, once no clone of the set is left: its epoch can never
/// be passed again.
struct Shared {
    state: std::sync::Mutex<SharedState>,
}

struct SharedState {
    ctx: Box<TapeCtx>,
    /// The sets the context holds SEGMENT values for, by epoch, with what
    /// tells whether some clone of each is alive.
    sets: Vec<(u64, std::sync::Weak<[Arc<[f64]>]>)>,
}

impl Shared {
    fn new(gather: &Arc<TapeProgram>) -> Self {
        let mut ctx = TapeCtx::new(Arc::clone(gather));
        ctx.set_serial();
        ctx.keep_segments();
        Shared {
            state: std::sync::Mutex::new(SharedState {
                ctx: Box::new(ctx),
                sets: Vec::new(),
            }),
        }
    }

    /// The context, ready for a call on `forcing`: its primed sections
    /// forgotten if a call panicked in it, the values of dropped sets
    /// released, and `forcing` recorded.
    fn lock(&self, forcing: &ForcingSet) -> std::sync::MutexGuard<'_, SharedState> {
        let mut g = match self.state.lock() {
            Ok(g) => g,
            Err(poisoned) => {
                self.state.clear_poison();
                let mut g = poisoned.into_inner();
                g.ctx.invalidate_sections();
                g
            }
        };
        g.forget_dropped();
        let epoch = forcing.epoch();
        if !g.sets.iter().any(|s| s.0 == epoch) {
            g.sets.push((epoch, forcing.liveness()));
        }
        g
    }
}

impl SharedState {
    /// Drop the kept values of every set no clone of which is left, and
    /// forget every set the context no longer holds values for.
    fn forget_dropped(&mut self) {
        let SharedState { ctx, sets } = self;
        sets.retain(|s| s.1.strong_count() > 0);
        ctx.retain_segments(|e| sets.iter().any(|s| s.0 == e));
        sets.retain(|s| ctx.holds_segment(s.0));
    }
}

impl std::fmt::Debug for LaneProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LaneProgram")
            .field("capacity", &self.inner.capacity)
            .field("sets", &self.inner.sets)
            .field("layout", &self.inner.layout)
            .field("passes", &self.inner.pass_records)
            .finish()
    }
}

/// A gather's per-lane buffers: its state (the cells, after room for the
/// values) and the values it writes, one run of `capacity` per hoisted read.
pub(super) struct GatherBufs {
    state: Vec<f64>,
    values: Vec<f64>,
}

/// The per-lane buffers of a lane program's pre-gather plan: one run of
/// `capacity` values per hoisted read. Filled by
/// [`LaneProgram::gather_lane_inputs`], read by
/// [`LaneProgram::eval_gathered_into`], which reads the forcing set they
/// were gathered from. `Send`, like a workspace.
pub struct LaneInputs {
    owner: u64,
    row: Arc<InputRow>,
    /// The last program whose rows were found to be these.
    fits: u64,
    capacity: usize,
    forcing: Option<ForcingSet>,
    bufs: GatherBufs,
    /// Scratch for rounding the gather's parameters.
    params: Vec<f64>,
}

impl std::fmt::Debug for LaneInputs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LaneInputs")
            .field("len", &self.bufs.values.len())
            .finish()
    }
}

impl LaneInputs {
    /// The gathered values, a table of the lanes by the values of one lane:
    /// value `k`'s lanes at `k * capacity ..`. The hoisted reads come first,
    /// then the rows of the arrays that differ between the lanes.
    pub fn values(&self) -> &[f64] {
        &self.bufs.values
    }
}

/// The lanes' `u` and `aux` where the program reads them
/// ([`LaneProgram::lane_state`]), for calls that do not copy them
/// ([`LaneProgram::eval_state_into`]). What is written stays as it is,
/// whatever calls are made, until it is written again. A program may have
/// several states, which share a workspace. `Send`, like a workspace.
#[derive(Debug, Clone)]
pub struct LaneState {
    owner: u64,
    /// `u`, `aux`, and after them what a call writes: the cells, the times and
    /// the hoisted values.
    values: Vec<f64>,
    /// The elements of each block of `u`, then of each block of `aux`.
    blocks: Vec<std::ops::Range<usize>>,
    /// The blocks the program may read that were never lent for writing, and
    /// how many they are.
    unwritten: Vec<bool>,
    n_unwritten: usize,
}

impl LaneState {
    /// Block `k` to write: `layout().u[k]`, and after the blocks of `u`
    /// those of `layout().aux`. Element `e` of lane `l` (both from 0) is at
    /// `e * capacity + l`. An element that was never written is NaN.
    pub fn block_mut(&mut self, k: usize) -> &mut [f64] {
        if std::mem::take(&mut self.unwritten[k]) {
            self.n_unwritten -= 1;
        }
        &mut self.values[self.blocks[k].clone()]
    }

    /// The `u` and the `aux` of the calls, `aux` behind `u`, to write; `None`
    /// until every block the program may read was lent once
    /// ([`Self::block_mut`]).
    pub fn values_mut(&mut self) -> Option<&mut [f64]> {
        let len = self.blocks.last().map_or(0, |b| b.end);
        (self.n_unwritten == 0).then(|| &mut self.values[..len])
    }
}

/// A call's `u` and `aux`: to be copied, or where the program reads them.
enum Given<'a> {
    Call(&'a [f64], &'a [f64]),
    State(&'a mut LaneState),
}

const PROG: usize = 0;
const GATHER: usize = 1;

impl LaneProgram {
    /// What each optimization pass did for this program: the Problem's
    /// document passes, then the tape's backend passes over the lane and
    /// gather programs together ([`super::RhsProgram::passes`]).
    pub fn passes(&self) -> &[crate::passes::PassRecord] {
        &self.inner.pass_records
    }

    /// The lane layout (RFC U3 §6): each variable a column-major block whose
    /// first axis is the lane (`1..=capacity`) and whose other axes are the
    /// variable's axes outside the lane's sets, in order.
    pub fn layout(&self) -> &LaneLayout {
        &self.inner.layout
    }

    /// The number of lanes the program was built for.
    pub fn capacity(&self) -> usize {
        self.inner.capacity
    }

    pub(super) fn check_workspace(&self, ws: &RhsWorkspace) -> Result<(), RhsError> {
        check_owner(ws, self.inner.id)
    }

    /// The number of values the pre-gather plan fills for each lane.
    pub fn n_lane_inputs(&self) -> usize {
        self.inner.n_inputs
    }

    /// The forcing slots a set for this program holds: the whole program's.
    pub fn forcing_slots(&self) -> &[ForcingSlot] {
        self.inner.forcing_signature.slots()
    }

    /// A forcing set for this program: `bufs[k]` is the buffer of
    /// [`Self::forcing_slots`]'s slot `k`. A program without arrays held per
    /// lane ([`RhsProgram::lanes_with_arrays`]) also takes the sets of the
    /// program it was made from.
    pub fn forcing_set(&self, bufs: Vec<Arc<[f64]>>) -> Result<ForcingSet, RhsError> {
        self.inner.forcing_signature.with_buffers(bufs)
    }

    /// The tape census of one call of [`Self::eval_into`] (see
    /// `RhsProgram::tape_census`): the lane program and, when it hoists
    /// reads, the gather a plain call runs first. It counts the program as
    /// built, for all [`Self::capacity`] lanes, which a call evaluates
    /// whatever the number of lanes it is given.
    pub fn tape_census(&self) -> crate::simulate_array::tape::TapeCensus {
        use crate::simulate_array::tape::tape_census;
        let inner = &*self.inner;
        let mut census = tape_census(&inner.prog);
        if inner.n_inputs > 0 {
            let gather = {
                let state = match inner.shared.state.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                Arc::clone(&state.ctx.prog)
            };
            census.add_scaled(&tape_census(&gather), 1);
        }
        census
    }

    /// Puts a select probe on `ws`'s lane context (`Some`) or takes it back
    /// (`None`), returning the one it held: the measuring tool behind
    /// [`super::CellProgram::select_census`].
    pub(super) fn swap_probe(
        ws: &mut RhsWorkspace,
        probe: Option<Box<crate::simulate_array::tape::SelectProbe>>,
    ) -> Option<Box<crate::simulate_array::tape::SelectProbe>> {
        match &mut ws.exec {
            super::WsExec::Lanes { ctx, .. } => std::mem::replace(&mut ctx.exec.probe, probe),
            _ => None,
        }
    }

    /// The census of the selects of the call `ws` just probed (see
    /// [`super::CellProgram::select_census`]).
    pub(super) fn select_census(
        &self,
        seen: &crate::simulate_array::tape::SelectProbe,
    ) -> crate::simulate_array::tape::SelectCensus {
        crate::simulate_array::tape::select_census(&self.inner.prog, &seen.seen)
    }

    fn gather_bufs(&self) -> GatherBufs {
        let inner = &*self.inner;
        GatherBufs {
            state: vec![0.0; inner.capacity * (inner.n_inputs + inner.sets.len())],
            values: vec![0.0; inner.capacity * inner.n_inputs],
        }
    }

    /// The length of the state the program reads: `u`, `aux`, and per lane its
    /// cell, its time and its hoisted values.
    fn state_len(&self) -> usize {
        let inner = &*self.inner;
        inner.blocks.u_len
            + inner.blocks.aux_len
            + inner.capacity * (inner.sets.len() + 1 + inner.n_inputs)
    }

    /// A state for [`Self::eval_state_into`], nothing of it written. A program
    /// that evaluates in binary32 reads rounded values and has none:
    /// [`RhsError::StatePrecision`], naming its first state.
    pub fn lane_state(&self) -> Result<LaneState, RhsError> {
        let inner = &*self.inner;
        if inner.precision.is_f32() {
            return Err(RhsError::StatePrecision {
                variable: (inner.layout.u.first()).map_or_else(String::new, |b| b.name.clone()),
                declared: inner.precision,
            });
        }
        let of = |blocks: &[LaneBlock], start: usize| -> Vec<_> {
            let range = |b: &LaneBlock| {
                let at = start + b.offset * inner.capacity;
                at..at + b.extents.iter().product::<usize>() * inner.capacity
            };
            blocks.iter().map(range).collect()
        };
        let mut blocks = of(&inner.layout.u, 0);
        blocks.extend(of(&inner.layout.aux, inner.blocks.u_len));
        let unwritten: Vec<bool> = blocks.iter().map(|b| self.reads_any(b.clone())).collect();
        Ok(LaneState {
            owner: inner.id,
            values: vec![f64::NAN; self.state_len()],
            n_unwritten: unwritten.iter().filter(|&&b| b).count(),
            blocks,
            unwritten,
        })
    }

    /// Buffers for [`Self::eval_into`] and [`Self::eval_gathered_into`].
    pub fn new_workspace(&self) -> RhsWorkspace {
        let inner = &*self.inner;
        let mut ctx = TapeCtx::new(Arc::clone(&inner.prog));
        ctx.set_serial();
        RhsWorkspace {
            owner: inner.id,
            state: vec![0.0; self.state_len()],
            dy: Vec::new(),
            ingress: Default::default(),
            exec: WsExec::Lanes {
                ctx: Box::new(ctx),
                gather: self.gather_bufs(),
            },
            keep_unwritten: false,
            _not_sync: std::marker::PhantomData,
        }
    }

    /// Copy `cells` (`[D, L]`, column-major, 1-based global indices) into the
    /// lane rows of `state` starting at `at`, as `f64`. Only lanes `1..=n` are
    /// read from `cells` (and range-checked if `CHECK_RANGE`). Every lane past
    /// `n` repeats lane 1 (or cell 1 when `n = 0`), so the padding lanes read
    /// in-range indices whatever the tail of `cells` holds.
    fn write_cells<const CHECK_RANGE: bool>(
        &self,
        state: &mut [f64],
        at: usize,
        cells: &[i32],
        n: usize,
    ) -> Result<(), RhsError> {
        let inner = &*self.inner;
        let d = inner.sets.len();
        if n > inner.capacity {
            return Err(shape("n (lanes past the capacity)", inner.capacity, n));
        }
        // Lanes over no index set have no cell rows: `cells` is empty.
        let bad = if d == 0 {
            !cells.is_empty()
        } else {
            !cells.len().is_multiple_of(d)
                || cells.len() / d < n
                || cells.len() / d > inner.capacity
        };
        if bad {
            return Err(shape(
                "cells (D times a lane count between n and the capacity)",
                d * n.max(1),
                cells.len(),
            ));
        }
        for (a, &ext) in inner.extents.iter().enumerate() {
            let rows = &mut state[at + a * inner.capacity..at + (a + 1) * inner.capacity];
            for (l, row) in rows.iter_mut().enumerate() {
                let c = match (l < n, n > 0) {
                    (true, _) => cells[l * d + a],
                    (false, true) => cells[a],
                    (false, false) => 1,
                };
                if CHECK_RANGE && l < n && (i64::from(c) < 1 || i64::from(c) > ext) {
                    return Err(shape(
                        "cells (a lane's cell outside its index set)",
                        ext as usize,
                        c.max(0) as usize,
                    ));
                }
                *row = f64::from(c);
            }
        }
        Ok(())
    }

    /// Evaluate lanes `1..=n` (RFC U3 §6): for each lane `l` and each written
    /// variable, `du` holds the whole-domain program's value at `cells[:, l]`.
    #[allow(clippy::too_many_arguments)]
    pub fn eval_into(
        &self,
        u: &[f64],
        aux: &[f64],
        p: &[f64],
        t: f64,
        forcing: &ForcingSet,
        cells: &[i32],
        n: usize,
        du: &mut [f64],
        ws: &mut RhsWorkspace,
    ) -> Result<(), RhsError> {
        self.run::<true>(
            Given::Call(u, aux),
            None,
            p,
            t,
            None,
            forcing,
            cells,
            n,
            du,
            ws,
        )
    }

    /// Evaluate a cell batch whose coordinates the cell program has checked.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn eval_validated_cells_into(
        &self,
        u: &[f64],
        aux: &[f64],
        p: &[f64],
        t: f64,
        forcing: &ForcingSet,
        cells: &[i32],
        n: usize,
        du: &mut [f64],
        ws: &mut RhsWorkspace,
    ) -> Result<(), RhsError> {
        self.run::<false>(
            Given::Call(u, aux),
            None,
            p,
            t,
            None,
            forcing,
            cells,
            n,
            du,
            ws,
        )
    }

    /// [`Self::eval_into`] with each lane at its own time (U19): lane `l`
    /// evaluates at `ts[l]`, `ts` holding at least `n` and at most
    /// `capacity` times (a padding lane takes `ts[0]`). Lane `l`'s value is
    /// the whole-domain program's at `cells[:, l]` and time `ts[l]`, bit for
    /// bit, whatever the other lanes' times. When every `ts[l]` equals
    /// `ts[0]` this is [`Self::eval_into`] at `ts[0]`. Where an observed that
    /// depends on `t` has no per-lane form (it stays one whole-domain value
    /// per call), lanes at different times are [`RhsError::MixedTimes`].
    #[allow(clippy::too_many_arguments)]
    pub fn eval_times_into(
        &self,
        u: &[f64],
        aux: &[f64],
        p: &[f64],
        ts: &[f64],
        forcing: &ForcingSet,
        cells: &[i32],
        n: usize,
        du: &mut [f64],
        ws: &mut RhsWorkspace,
    ) -> Result<(), RhsError> {
        let t = ts.first().copied().unwrap_or(0.0);
        self.run::<true>(
            Given::Call(u, aux),
            None,
            p,
            t,
            Some(ts),
            forcing,
            cells,
            n,
            du,
            ws,
        )
    }

    /// [`Self::eval_times_into`] on `state`, whose `u` and `aux` the program
    /// reads where they are. What the caller does not write again is as it
    /// was. Every lane up to the capacity is evaluated, so the lanes past `n`
    /// hold values too, such as another lane's. While a block the program may
    /// read was never lent for writing, the call is
    /// [`RhsError::UnwrittenState`]. The call writes only its cells, times and
    /// hoisted values into `state`.
    #[allow(clippy::too_many_arguments)]
    pub fn eval_state_into(
        &self,
        state: &mut LaneState,
        p: &[f64],
        ts: &[f64],
        forcing: &ForcingSet,
        cells: &[i32],
        n: usize,
        du: &mut [f64],
        ws: &mut RhsWorkspace,
    ) -> Result<(), RhsError> {
        let (from, t) = (Given::State(state), ts.first().copied().unwrap_or(0.0));
        self.run::<true>(from, None, p, t, Some(ts), forcing, cells, n, du, ws)
    }

    /// [`Self::eval_state_into`] with the hoisted reads taken from `inputs`,
    /// as [`Self::eval_gathered_times_into`] takes them.
    #[allow(clippy::too_many_arguments)]
    pub fn eval_gathered_state_into(
        &self,
        state: &mut LaneState,
        inputs: &LaneInputs,
        p: &[f64],
        ts: &[f64],
        cells: &[i32],
        n: usize,
        du: &mut [f64],
        ws: &mut RhsWorkspace,
    ) -> Result<(), RhsError> {
        let (gathered, forcing) = self.gathered(inputs)?;
        let (from, t) = (Given::State(state), ts.first().copied().unwrap_or(0.0));
        let gathered = Some(gathered);
        self.run::<true>(from, gathered, p, t, Some(ts), forcing, cells, n, du, ws)
    }

    /// Whether the lane program may read any of the lane state's elements
    /// `range` (the call's `u`, then its `aux`, as [`LaneLayout`] lays them
    /// out): a caller may leave the others unwritten, which changes nothing
    /// [`Self::eval_into`] writes.
    pub(crate) fn reads_any(&self, range: std::ops::Range<usize>) -> bool {
        if range.is_empty() {
            return false;
        }
        let reads = &self.inner.reads;
        let first = reads.partition_point(|&(off, len)| off + len <= range.start);
        reads.get(first).is_some_and(|&(off, _)| off < range.end)
    }

    /// The pre-gather plan's buffers, unfilled.
    pub fn lane_inputs(&self) -> LaneInputs {
        LaneInputs {
            owner: self.inner.id,
            row: Arc::clone(&self.inner.row),
            fits: self.inner.id,
            capacity: self.inner.capacity,
            forcing: None,
            bufs: self.gather_bufs(),
            params: Vec::new(),
        }
    }

    /// Fill `inputs` for lanes `1..=n` of `cells`: every hoisted read of a
    /// non-state input, at each lane's cell.
    pub fn gather_lane_inputs(
        &self,
        inputs: &mut LaneInputs,
        p: &[f64],
        t: f64,
        forcing: &ForcingSet,
        cells: &[i32],
        n: usize,
    ) -> Result<(), RhsError> {
        let inner = &*self.inner;
        if inputs.owner != inner.id {
            return Err(RhsError::ForeignProgram {
                what: "lane inputs",
            });
        }
        // Cleared until this gather succeeds: a failed gather leaves the
        // buffers half-written, and they must not evaluate.
        inputs.forcing = None;
        inner.params.check(p)?;
        check_forcing(forcing, &inner.forcing_signature)?;
        let at = inner.capacity * inner.n_inputs;
        self.write_cells::<true>(&mut inputs.bufs.state, at, cells, n)?;
        let p = self.rounded_params(&mut inputs.params, p);
        self.gather(&mut inputs.bufs, p, t, forcing)?;
        // Kept so the evaluation reads the set these inputs came from (a
        // clone is reference counts, not an allocation).
        inputs.forcing = Some(forcing.clone());
        Ok(())
    }

    /// Refuses two forcing sets that do not share the arrays every lane of a
    /// call reads.
    fn check_shared_arrays(&self, ours: &ForcingSet, theirs: &ForcingSet) -> Result<(), RhsError> {
        let shared = |k: &&u32| {
            let k = **k as usize;
            Arc::ptr_eq(&ours.bufs()[k], &theirs.bufs()[k])
        };
        match self.inner.slot_of[PROG].iter().find(|k| !shared(k)) {
            None => Ok(()),
            Some(&k) => Err(RhsError::ForcingSignature {
                detail: format!(
                    "all lanes of a call read one `{0}`, and these two sets hold two; name \
                     `{0}` in `lanes_with_inputs`, or, where the columns share it, make \
                     their sets from one with `ForcingSet::replace`",
                    self.inner.forcing_signature.slots()[k as usize].name
                ),
            }),
        }
    }

    /// Copy the values gathered for lane `from_lane` of `from` into lane `lane`
    /// of `inputs` (both counted from 0), whatever the other lanes hold. With
    /// [`RhsProgram::lanes_with_inputs`] the lanes of one call may so come from
    /// gathers with other parameters and forcing sets, those of other columns.
    /// The first lane copied into buffers that hold no gather fills them all,
    /// so the lanes past a call's `n` hold values that can be evaluated.
    ///
    /// `from` may belong to a program of another capacity made from the same
    /// program with the same lane sets and names. An array the lane program
    /// reads for all lanes at once must be the same buffer in both forcing
    /// sets, as in sets made from one with [`ForcingSet::replace`], or the copy
    /// is refused, even where the values are equal; the parameters not gathered per lane are
    /// those the evaluation is given.
    pub fn copy_lane_inputs(
        &self,
        inputs: &mut LaneInputs,
        lane: usize,
        from: &LaneInputs,
        from_lane: usize,
    ) -> Result<(), RhsError> {
        let inner = &*self.inner;
        if inputs.owner != inner.id {
            return Err(RhsError::ForeignProgram {
                what: "lane inputs",
            });
        }
        if inputs.fits != from.owner {
            if *inputs.row != *from.row {
                return Err(RhsError::ForeignProgram {
                    what: "lane inputs to copy from",
                });
            }
            inputs.fits = from.owner;
        }
        let Some(theirs) = &from.forcing else {
            return Err(RhsError::NotGathered);
        };
        let from_capacity = from.capacity;
        if lane >= inner.capacity {
            return Err(shape("lane", inner.capacity, lane));
        }
        if from_lane >= from_capacity {
            return Err(shape("from_lane", from_capacity, from_lane));
        }
        let first = match &inputs.forcing {
            None => true,
            Some(ours) => {
                if ours.epoch() != theirs.epoch() {
                    self.check_shared_arrays(ours, theirs)?;
                }
                false
            }
        };
        let theirs = first.then(|| theirs.clone());
        let columns = from.bufs.values.chunks_exact(from_capacity);
        for (to, from) in (inputs.bufs.values.chunks_exact_mut(inner.capacity)).zip(columns) {
            if first {
                to.fill(from[from_lane]);
            } else {
                to[lane] = from[from_lane];
            }
        }
        if first {
            inputs.forcing = theirs;
        }
        Ok(())
    }

    fn rounded_params<'a>(&self, buf: &'a mut Vec<f64>, p: &'a [f64]) -> &'a [f64] {
        let precision = self.inner.precision;
        if !precision.is_f32() {
            return p;
        }
        buf.clear();
        buf.extend(p.iter().map(|&value| precision.round(value)));
        buf
    }

    /// Run the gather for the cells already in `bufs.state`, with `p`
    /// rounded, in the shared context.
    fn gather(
        &self,
        bufs: &mut GatherBufs,
        p: &[f64],
        t: f64,
        forcing: &ForcingSet,
    ) -> Result<(), RhsError> {
        let inner = &*self.inner;
        if inner.n_inputs == 0 {
            return Ok(());
        }
        let _precision = crate::precision::enter(inner.precision);
        let mut shared = inner.shared.lock(forcing);
        let ctx = &mut shared.ctx;
        let scope = crate::simulate_array::FaultScope::enter();
        let call = CallInputs {
            state: &bufs.state,
            params: p,
            forcing: ForcingView::Slots {
                bufs: forcing.bufs(),
                slot_of: &inner.slot_of[GATHER],
            },
            forcing_epoch: Some(forcing.epoch()),
            t,
            declared: &inner.declared,
        };
        run_tape_inputs(ctx, &call, &mut bufs.values, ZeroDy::None);
        let out = tape_fault(scope, ctx);
        shared.forget_dropped();
        out
    }

    /// The hoisted values of `inputs` and the forcing set they were gathered
    /// from.
    fn gathered<'a>(
        &self,
        inputs: &'a LaneInputs,
    ) -> Result<(&'a [f64], &'a ForcingSet), RhsError> {
        if inputs.owner != self.inner.id {
            return Err(RhsError::ForeignProgram {
                what: "lane inputs",
            });
        }
        let forcing = inputs.forcing.as_ref().ok_or(RhsError::NotGathered)?;
        Ok((&inputs.bufs.values, forcing))
    }

    /// [`Self::eval_into`] with every hoisted read taken from `inputs`, and
    /// the forcing set they were gathered from.
    #[allow(clippy::too_many_arguments)]
    pub fn eval_gathered_into(
        &self,
        u: &[f64],
        aux: &[f64],
        inputs: &LaneInputs,
        p: &[f64],
        t: f64,
        cells: &[i32],
        n: usize,
        du: &mut [f64],
        ws: &mut RhsWorkspace,
    ) -> Result<(), RhsError> {
        let (gathered, forcing) = self.gathered(inputs)?;
        self.run::<true>(
            Given::Call(u, aux),
            Some(gathered),
            p,
            t,
            None,
            forcing,
            cells,
            n,
            du,
            ws,
        )
    }

    /// [`Self::eval_gathered_into`] with each lane at its own time (U19),
    /// as [`Self::eval_times_into`]. The gathered inputs do not depend on
    /// the time: a read whose subscripts involve `t` is never hoisted.
    #[allow(clippy::too_many_arguments)]
    pub fn eval_gathered_times_into(
        &self,
        u: &[f64],
        aux: &[f64],
        inputs: &LaneInputs,
        p: &[f64],
        ts: &[f64],
        cells: &[i32],
        n: usize,
        du: &mut [f64],
        ws: &mut RhsWorkspace,
    ) -> Result<(), RhsError> {
        let (gathered, forcing) = self.gathered(inputs)?;
        let t = ts.first().copied().unwrap_or(0.0);
        self.run::<true>(
            Given::Call(u, aux),
            Some(gathered),
            p,
            t,
            Some(ts),
            forcing,
            cells,
            n,
            du,
            ws,
        )
    }

    /// One call: what the program reads into the workspace's state or the
    /// caller's, with a gather of the hoisted reads unless `gathered` holds
    /// them, then the program.
    #[allow(clippy::too_many_arguments)]
    fn run<const CHECK_RANGE: bool>(
        &self,
        given: Given<'_>,
        gathered: Option<&[f64]>,
        p: &[f64],
        t: f64,
        ts: Option<&[f64]>,
        forcing: &ForcingSet,
        cells: &[i32],
        n: usize,
        du: &mut [f64],
        ws: &mut RhsWorkspace,
    ) -> Result<(), RhsError> {
        let inner = &*self.inner;
        let (nu, na) = (inner.blocks.u_len, inner.blocks.aux_len);
        let (u, aux) = match &given {
            Given::Call(u, aux) => (*u, *aux),
            Given::State(state) => {
                self.check_state(state)?;
                state.values[..nu + na].split_at(nu)
            }
        };
        check_lengths(&inner.blocks, u, aux, du, p, &inner.params)?;
        self.check_workspace(ws)?;
        check_forcing(forcing, &inner.forcing_signature)?;
        // U19: each lane's time; a padding lane takes lane 1's. A batch
        // whose lanes' times all equal (bit for bit) is the one-time call
        // at that time.
        let t = match ts {
            None => t,
            Some(ts) if ts.len() >= n && ts.len() <= inner.capacity => {
                let t0 = ts.first().copied().unwrap_or(t);
                let mixed = ts[..n].iter().any(|x| x.to_bits() != t0.to_bits());
                if let (true, LaneTime::Once(Some(why))) = (mixed, &inner.timing) {
                    return Err(RhsError::MixedTimes {
                        detail: why.clone(),
                    });
                }
                t0
            }
            Some(ts) => {
                return Err(shape(
                    "ts (one time per lane, between n and the capacity)",
                    n,
                    ts.len(),
                ));
            }
        };
        let mut params = std::mem::take(&mut ws.ingress.params);
        let p = self.rounded_params(&mut params, p);
        let WsExec::Lanes { ctx, gather } = &mut ws.exec else {
            unreachable!("a lane workspace runs a lane tape");
        };
        let state = match given {
            Given::Call(u, aux) => {
                self.copy_blocks(u, aux, &mut ws.state);
                &mut ws.state
            }
            Given::State(state) => &mut state.values,
        };
        let out = self
            .fill::<CHECK_RANGE>(gathered, p, t, ts, forcing, cells, n, state, gather)
            .and_then(|()| {
                let _precision = crate::precision::enter(inner.precision);
                let scope = crate::simulate_array::FaultScope::enter();
                let call = CallInputs {
                    state,
                    params: p,
                    forcing: ForcingView::Slots {
                        bufs: forcing.bufs(),
                        slot_of: &inner.slot_of[PROG],
                    },
                    forcing_epoch: Some(forcing.epoch()),
                    t,
                    declared: &inner.declared,
                };
                run_tape_inputs(ctx, &call, du, ZeroDy::None);
                tape_fault(scope, ctx)
            });
        ws.ingress.params = params;
        out
    }

    /// That `state` is this program's and holds what it may read: one
    /// comparison of each once it does.
    fn check_state(&self, state: &LaneState) -> Result<(), RhsError> {
        if state.owner != self.inner.id {
            return Err(RhsError::ForeignProgram { what: "lane state" });
        }
        if state.n_unwritten == 0 {
            return Ok(());
        }
        let layout = &self.inner.layout;
        let mut blocks = layout.u.iter().chain(&layout.aux).zip(&state.unwritten);
        let (block, _) = blocks.find(|(_, unwritten)| **unwritten).expect("counted");
        Err(RhsError::UnwrittenState {
            variable: block.name.clone(),
        })
    }

    /// Copy `u` and `aux`, rounded, to the start of `state`: only what the
    /// tape may read; it mirrors no other variable.
    fn copy_blocks(&self, u: &[f64], aux: &[f64], state: &mut [f64]) {
        let inner = &*self.inner;
        let nu = inner.blocks.u_len;
        let copy = |dst: &mut [f64], src: &[f64]| {
            if inner.precision.is_f32() {
                for (dst, &src) in dst.iter_mut().zip(src) {
                    *dst = inner.precision.round(src);
                }
            } else {
                dst.copy_from_slice(src);
            }
        };
        for &(off, len) in &inner.reads {
            let (lo, hi) = (off, off + len);
            if lo < nu {
                let end = hi.min(nu);
                copy(&mut state[lo..end], &u[lo..end]);
            }
            if hi > nu {
                let a = lo.max(nu);
                copy(&mut state[a..hi], &aux[a - nu..hi - nu]);
            }
        }
    }

    /// Write what a call adds to the blocks in `state`: the cells, each lane's
    /// time and the hoisted values, gathered here (with `p` rounded) unless
    /// `gathered` holds them.
    #[allow(clippy::too_many_arguments)]
    fn fill<const CHECK_RANGE: bool>(
        &self,
        gathered: Option<&[f64]>,
        p: &[f64],
        t: f64,
        ts: Option<&[f64]>,
        forcing: &ForcingSet,
        cells: &[i32],
        n: usize,
        state: &mut [f64],
        gather: &mut GatherBufs,
    ) -> Result<(), RhsError> {
        let inner = &*self.inner;
        let (nu, na) = (inner.blocks.u_len, inner.blocks.aux_len);
        let cap = inner.capacity;
        self.write_cells::<CHECK_RANGE>(state, nu + na, cells, n)?;
        let tat = nu + na + cap * inner.sets.len();
        for (l, x) in state[tat..tat + cap].iter_mut().enumerate() {
            *x = match ts {
                Some(ts) if l < n => ts[l],
                _ => t,
            };
        }
        let at = tat + cap;
        let len = cap * inner.n_inputs;
        match gathered {
            Some(g) => state[at..at + len].copy_from_slice(g),
            None => {
                let d = inner.sets.len();
                // The gather reads the cells after its values' room.
                gather.state[len..len + cap * d]
                    .copy_from_slice(&state[nu + na..nu + na + cap * d]);
                self.gather(gather, p, t, forcing)?;
                state[at..at + len].copy_from_slice(&gather.values);
            }
        }
        Ok(())
    }
}

/// The rewrite of one program's rules over the lane axis.
struct Rewriter<'a> {
    /// The index-set name of each axis of each state and array observed.
    axes: &'a HashMap<String, Vec<Option<String>>>,
    /// The axes of every variable of the build (a parameter's among them).
    shapes: &'a crate::simulate_array::ShapeTable,
    /// Report a read that would need an axis to stay whole in each lane.
    off_cell: &'a mut dyn FnMut(&str, usize),
    /// The states and state-dependent observeds that become lane blocks.
    lane_vars: &'a HashSet<String>,
    /// The scalar observeds that depend on a state or on `t`: one value per
    /// lane, read at the lane (U19). Empty in a one-time rewrite.
    lane_scalars: &'a HashSet<String>,
    /// A rewrite for lanes each at its own time: `t` reads the lane's time.
    timed: bool,
    /// The observeds that depend on a state or on `t`, which no hoisted
    /// read mentions: the gather program computes neither.
    no_hoist: &'a HashSet<String>,
    /// The parameters, forcing slots and state-free observeds of them that
    /// differ between the lanes: read only through the lane's own values.
    own: &'a HashSet<String>,
    sets: &'a [String],
    sizes: &'a HashMap<String, i64>,
    cells: bool,
    capacity: i64,
    lane: &'a str,
    rule: String,
    /// The hoisted non-state reads of the pre-gather plan, each replaced
    /// by a read of its lane buffer.
    gathers: Reads,
    /// The instances the rules' operator references name (esm-spec §9.6.4).
    ops: &'a Instances,
    /// Lane-relevant parameters of the reference body being rewritten.
    frame: Option<HashMap<String, LBound>>,
    /// How deep the rewrite has entered references.
    depth: usize,
    /// The lane definitions the rewritten references name, by name, each
    /// `(name, params, body)`, in the order made.
    defs: Vec<(String, Vec<String>, Expr)>,
    references: HashMap<LaneReferenceKey, LaneBody>,
    /// Which arrays are const, whose reads out of range raise.
    const_scope: &'a crate::simulate_array::ConstArrayScope,
    /// Reads the gather program makes only to raise where the whole domain
    /// does ([`Rewriter::read_ahead`]).
    checks: Reads,
    /// How many reads of a makearray's values stayed in the lane program that
    /// are not proven to be in range (only whether it grows matters).
    may_raise: usize,
    /// The parameters the operator body being rewritten reads as arrays.
    body_reads: BTreeSet<String>,
    /// The cells the values of the makearray being read may still be evaluated
    /// at to prove their reads in range.
    region_cells: std::cell::Cell<usize>,
    /// How many region lookups the rewrite has made, to name their literals.
    lookups: usize,
    /// The bounds of the hoisted reads whose values are known.
    input_ranges: Vec<(usize, (f64, f64))>,
}

/// What a definition parameter stands for inside a body the lane rewrite
/// entered (a reference is rewritten through, never expanded: esm-spec
/// §9.6.4).
#[derive(Clone, PartialEq, Eq, Hash)]
enum LBound {
    /// A lane array (a state, or an observed computed per lane) of that name,
    /// passed whole: the lane program passes its lane block, so a read the
    /// body makes of the parameter at the lane's own cell is a read of the
    /// block at the lane.
    Array(String),
    /// A subscript bound to the lane's own cell along this index set.
    Cell(String),
    /// A scalar with one value per lane, passed as its lane block and indexed
    /// where used: a state, or an expression over the lanes.
    LaneScalar,
    Scalar {
        shared: bool,
    },
}

/// The instance (by address, retained by `Instances`), its lane bindings in
/// declaration order, and what one element of an array-valued instance is read
/// at. Ordinary scalar bindings only affect the call site.
type LaneReferenceKey = (usize, Vec<Option<LBound>>, Option<ElementRead>);

/// Which element of an array-valued reference a lane definition computes: how
/// each subscript runs, and the region of a `makearray` the value fills, if it
/// is a region value.
#[derive(Clone, PartialEq, Eq, Hash)]
struct ElementRead {
    subs: Vec<ElementSub>,
    region: Option<Vec<[i64; 2]>>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum ElementSub {
    /// The lane's own cell along this lane set.
    Lane(String),
    Literal(i64),
    /// A parameter of the definition, over this range where it is known.
    At(Option<(i64, i64)>),
}

#[derive(Clone)]
struct LaneReference {
    name: String,
    extra: Vec<String>,
}

/// An operator body the lane rewrite entered.
#[derive(Clone)]
struct LaneBody {
    /// The lane definition it needs, if it is not the body as written.
    variant: Option<LaneReference>,
    /// The parameters it reads as arrays.
    reads: BTreeSet<String>,
    /// Whether any other read in it may raise.
    may_raise: bool,
}

/// How deep references may nest before the lane rewrite gives up.
const MAX_LANE_REFERENCE_DEPTH: usize = 64;

/// Different reads in the order they were added, found by a hash of their
/// structure, so adding one does not compare it with all the others.
#[derive(Default)]
struct Reads {
    list: Vec<Expr>,
    /// Positions in `list`. One past a [`truncate`](Reads::truncate) may hold
    /// another read, so a position counts only if the read there is equal.
    by_hash: FxHashMap<u64, Vec<usize>>,
    /// The hash of each literal array met, by the address of its node (held
    /// here, so no other node takes the address). Reads that share a table hash
    /// it once.
    literals: FxHashMap<usize, (Arc<ExpressionNode>, u64)>,
    /// How many reads were compared.
    #[cfg(test)]
    compared: usize,
}

impl Reads {
    fn len(&self) -> usize {
        self.list.len()
    }

    fn truncate(&mut self, n: usize) {
        self.list.truncate(n);
    }

    fn position(&mut self, read: &Expr) -> Option<usize> {
        let hash = self.hash(read);
        self.find(hash, read)
    }

    /// The position of `read`, added if it is new.
    fn add(&mut self, read: Expr) -> usize {
        let hash = self.hash(&read);
        if let Some(k) = self.find(hash, &read) {
            return k;
        }
        let k = self.list.len();
        self.list.push(read);
        self.by_hash.entry(hash).or_default().push(k);
        k
    }

    fn find(&mut self, hash: u64, read: &Expr) -> Option<usize> {
        let held = self.by_hash.get(&hash)?;
        #[cfg(test)]
        {
            self.compared += held.len();
        }
        (held.iter().copied()).find(|&k| self.list.get(k) == Some(read))
    }

    /// The same for equal reads. Fields that seldom tell two reads apart are
    /// left out.
    fn hash(&mut self, e: &Expr) -> u64 {
        use std::hash::{Hash, Hasher};
        // Zeros of either sign are equal.
        let bits = |x: f64| (x + 0.0).to_bits();
        let mut h = rustc_hash::FxHasher::default();
        let n = match e {
            Expr::Integer(i) => {
                (0u8, i).hash(&mut h);
                return h.finish();
            }
            Expr::Number(x) => {
                (1u8, bits(*x)).hash(&mut h);
                return h.finish();
            }
            Expr::Variable(v) => {
                (2u8, v).hash(&mut h);
                return h.finish();
            }
            Expr::Operator(n) => n,
        };
        let at = Arc::as_ptr(n) as usize;
        if let Some((_, known)) = self.literals.get(&at) {
            return *known;
        }
        (3u8, &n.op, &n.name).hash(&mut h);
        for a in n.args.iter().chain(n.expr.as_deref()) {
            self.hash(a).hash(&mut h);
        }
        if let Some(b) = &n.bindings {
            // In no order.
            let mut all = 0u64;
            for (k, a) in b {
                let mut one = rustc_hash::FxHasher::default();
                (k, self.hash(a)).hash(&mut one);
                all = all.wrapping_add(one.finish());
            }
            all.hash(&mut h);
        }
        if let Some(v) = &n.value {
            if let Some(a) = v.array() {
                a.shape().hash(&mut h);
                for &x in a.iter() {
                    bits(x).hash(&mut h);
                }
            }
            self.literals.insert(at, (Arc::clone(n), h.finish()));
        }
        h.finish()
    }
}

/// The symbols in force while rewriting: the original output symbols that
/// run along a lane set (each mapped to that set), every other symbol, and
/// the output indices of an array `faq` read at a non-lane subscript (each
/// mapped to its value there, an expression over the enclosing symbols that
/// is already rewritten).
#[derive(Clone, Default)]
struct LScope {
    lane_syms: Vec<(String, String)>,
    inner: Vec<String>,
    alias: Vec<(String, Expr)>,
    /// The range each of the rule's own non-lane loop symbols runs over.
    extents: Vec<(String, (i64, i64))>,
    /// Under a condition of the document (an arm of an `ifelse`, a filtered
    /// or possibly empty sum), so evaluated only at some cells.
    guarded: bool,
    /// The regions of a makearray whose cells take the value, when it is read
    /// at them alone.
    within: Arc<Vec<regions::RegionBox>>,
    /// The names standing for literals that differ by region, each with the
    /// (already rewritten) read of its table.
    literals: Vec<(String, Expr)>,
    /// In a subscript, where a literal's table is read in place: the read
    /// that holds it is the one to hoist.
    subscript: bool,
    /// Hoist nothing: the value is evaluated only when some lane takes it.
    in_place: bool,
    /// In a subscript of a read the gather program is to make, where what
    /// differs between the lanes is read as it is.
    gathering: bool,
}

impl LScope {
    fn lane_set(&self, sym: &str) -> Option<&str> {
        self.lane_syms
            .iter()
            .find(|(s, _)| s == sym)
            .map(|(_, set)| set.as_str())
    }

    fn alias(&self, sym: &str) -> Option<&Expr> {
        self.alias.iter().find(|(s, _)| s == sym).map(|(_, e)| e)
    }

    /// The read of the table the literal name `x` stands for.
    fn literal(&self, x: &str) -> Option<&Expr> {
        self.literals
            .iter()
            .rev()
            .find(|(s, _)| s == x)
            .map(|(_, e)| e)
    }

    /// This scope under a condition of the document.
    fn under_condition(&self) -> LScope {
        LScope {
            guarded: true,
            ..self.clone()
        }
    }

    /// The integer named by a literal or by a fixed FAQ output index.
    fn literal_index(&self, e: &Expr) -> Option<i64> {
        match e {
            Expr::Variable(x) => match self.alias(x)? {
                Expr::Integer(c) => Some(*c),
                _ => None,
            },
            Expr::Integer(c) => Some(*c),
            _ => None,
        }
    }

    fn bind_inner(&mut self, name: &str, bounds: Option<(i64, i64)>) {
        self.inner.push(name.to_string());
        if let Some(bounds) = bounds {
            self.extents.push((name.to_string(), bounds));
        }
    }

    /// `sym` as a plain non-lane loop symbol in force, with the range it
    /// runs over: itself, or the symbol an alias names.
    fn inner_extent(&self, sym: &str) -> Option<(String, (i64, i64))> {
        let sym = match self.alias(sym) {
            Some(Expr::Variable(y)) => y.as_str(),
            Some(_) => return None,
            None => sym,
        };
        if !self.inner.iter().any(|s| s == sym) {
            return None;
        }
        self.extents
            .iter()
            .find(|(s, _)| s == sym)
            .map(|(s, e)| (s.clone(), *e))
    }

    /// Whether `x`, a name in a rewritten expression, is a loop symbol of
    /// the enclosing rule: one in force, or one an alias's value names.
    fn is_loop(&self, x: &str) -> bool {
        self.inner.iter().any(|s| s == x)
            || self.alias.iter().any(|(_, e)| mentions(e, &mut |y| y == x))
    }

    /// Drop every meaning of `names`, which a nested binder rebinds.
    fn unbind(&mut self, names: &[&String]) {
        self.lane_syms.retain(|(s, _)| !names.contains(&s));
        self.inner.retain(|s| !names.contains(&s));
        self.alias.retain(|(s, _)| !names.contains(&s));
        self.extents.retain(|(s, _)| !names.contains(&s));
    }

    /// The alias in force whose value names one of `names`, which a nested
    /// binder is about to rebind: that binder would capture it.
    fn captured(&self, names: &[&String]) -> Option<&str> {
        self.alias
            .iter()
            .find(|(_, e)| mentions(e, &mut |x| names.iter().any(|n| *n == x)))
            .map(|(s, _)| s.as_str())
    }
}

/// How an output index of an array `faq` is bound where the `faq` is read.
enum OutBind {
    /// The lane's cell along this lane set.
    Lane(String),
    /// This (already rewritten) expression.
    At(Expr),
}

type RResult<T> = Result<T, SimulateError>;

/// The output axis whose index determines the order of a reverse fold.
fn reverse_window_axis<'a>(
    outputs: &[String],
    mut contracted: impl Iterator<Item = &'a String>,
    filter: Option<&Expr>,
) -> Option<usize> {
    let window = scan_window(outputs, contracted.next()?, filter?)?;
    (window.reverse && contracted.next().is_none()).then_some(window.axis)
}

fn faq_reverse_window_axis(f: &ExpressionNode) -> Option<usize> {
    let outputs = f.output_idx.as_deref()?;
    let contracted = f.ranges.as_ref()?.keys().filter(|k| !outputs.contains(k));
    reverse_window_axis(outputs, contracted, f.filter.as_deref())
}

fn mentions(e: &Expr, pred: &mut dyn FnMut(&str) -> bool) -> bool {
    match e {
        Expr::Variable(v) => pred(v),
        Expr::Operator(n) => n.any_child(&mut |c| mentions(c, pred)),
        _ => false,
    }
}

impl Rewriter<'_> {
    fn refuse<T>(&self, what: impl std::fmt::Display) -> RResult<T> {
        Err(refused(format!("lane: rule `{}` {what}", self.rule)))
    }

    /// The lane array the name `v` stands for where it is read: a lane var of
    /// the program at a rule, or the one a parameter of the body is bound to.
    /// `None` for a loop symbol in force, or anything else.
    fn lane_array(&self, v: &str, sc: &LScope) -> Option<String> {
        if sc.inner.iter().any(|s| s == v) || sc.lane_set(v).is_some() || sc.alias(v).is_some() {
            return None;
        }
        if let Some(frame) = &self.frame {
            return match frame.get(v) {
                Some(LBound::Array(root)) => Some(root.clone()),
                _ => None,
            };
        }
        let lane = self.lane_vars.contains(v) || (self.own.contains(v) && !sc.gathering);
        (lane && self.axes.get(v).is_some_and(|a| !a.is_empty())).then(|| v.to_string())
    }

    /// The block of the lane program that holds the lane array `root`.
    fn lane_block(&self, root: &str) -> String {
        if self.own.contains(root) {
            row_var(root)
        } else {
            root.to_string()
        }
    }

    /// The read of the array `v`, which differs between the lanes, as a value
    /// the gather program finds for each lane; `None` when a subscript is not
    /// decided by the lane's cell alone.
    fn own_read(&mut self, v: &str, subs: &[Expr], sc: &LScope) -> RResult<Option<Expr>> {
        let gathering = LScope {
            in_place: true,
            gathering: true,
            subscript: false,
            ..sc.clone()
        };
        let mut args = vec![Expr::Variable(v.to_string())];
        for s in subs {
            args.push(self.expr(s, &gathering)?);
        }
        let read = op_node("index", args);
        let varies = mentions(&read, &mut |x| {
            sc.is_loop(x) || x == "t" || is_lane_value(x) || self.no_hoist.contains(x)
        });
        Ok((!varies).then(|| self.lane_input(read)))
    }

    /// `read`, one value per lane, as a value the gather program fills.
    fn lane_input(&mut self, read: Expr) -> Expr {
        let k = self.gathers.add(read);
        lane_index(&input_var(k), self.lane)
    }

    /// The lane set along which the subscript `s` is the lane's own cell: a
    /// loop symbol running along it, or a parameter of the body bound to one
    /// at the call.
    fn own_set(&self, s: &Expr, sc: &LScope) -> Option<String> {
        let Expr::Variable(x) = s else {
            return None;
        };
        if let Some(set) = sc.lane_set(x) {
            return Some(set.to_string());
        }
        if sc.inner.iter().any(|y| y == x) || sc.alias(x).is_some() {
            return None;
        }
        match self.frame.as_ref()?.get(x) {
            Some(LBound::Cell(set)) => Some(set.clone()),
            _ => None,
        }
    }

    /// The operator reference `node`, rewritten through the body of the
    /// instance it names, never expanded (esm-spec §9.6.4). A binding that is
    /// a lane array passed whole stays: the lane program passes its lane
    /// block. Every other binding is rewritten at the call site, which
    /// computes its value per lane. When the body reads a lane array
    /// parameter, it reads it at the lane, so the reference is pointed at a
    /// lane definition of its own: the body rewritten, with a parameter for
    /// each lane name it reads (the lane index, a lane's cell), bound to the
    /// caller's.
    fn reference(&mut self, node: &Arc<ExpressionNode>, sc: &LScope) -> RResult<Expr> {
        self.reference_at(node, None, sc)
    }

    /// [`Self::reference`], or the element of an array-valued one at `at`: its
    /// subscripts in the caller's scope and the region it fills.
    fn reference_at(
        &mut self,
        node: &Arc<ExpressionNode>,
        at: Option<(&[Expr], Option<&[[i64; 2]]>)>,
        sc: &LScope,
    ) -> RResult<Expr> {
        let name = node.name.clone().unwrap_or_default();
        if self.depth >= MAX_LANE_REFERENCE_DEPTH {
            return self.refuse(format_args!(
                "nests operator references more than {MAX_LANE_REFERENCE_DEPTH} deep at `{name}`"
            ));
        }
        let inst = match self.ops.instance_of_node(node) {
            Ok(i) => i,
            Err(e) => return self.refuse(format_args!("holds an operator reference: {e}")),
        };
        let Some(r) = reference_node(node) else {
            return self.refuse("holds an operator reference without a name");
        };
        let mut bindings = node.bindings.clone().unwrap_or_default();
        let mut params = Vec::new();
        let mut lane_bindings = Vec::new();
        for p in &inst.definition.params {
            // An instance parameter is spelled into the instance body.
            if inst.instance_params.contains(p) {
                continue;
            }
            params.push(p.clone());
            let Some(b) = r.binding(p) else {
                lane_bindings.push(None);
                continue;
            };
            let root = match b {
                Expr::Variable(n) => self.lane_array(n, sc),
                _ => None,
            };
            let bound = match root {
                Some(root) => {
                    if self.own.contains(&root) && self.frame.is_none() {
                        bindings.insert(p.clone(), Expr::Variable(row_var(&root)));
                    }
                    Some(LBound::Array(root))
                }
                None if matches!(b, Expr::Variable(v)
                    if !sc.is_loop(v) && sc.alias(v).is_none() && sc.lane_set(v).is_none()
                    && self.frame.as_ref().map_or_else(|| self.lane_scalars.contains(v),
                        |frame| matches!(frame.get(v), Some(LBound::LaneScalar)))) =>
                {
                    Some(LBound::LaneScalar)
                }
                None => {
                    let nb = self.expr(b, sc)?;
                    let cell = self.own_set(b, sc).map(LBound::Cell);
                    let scalar = cell.is_none()
                        && self
                            .project_operand(b, &[], sc)
                            .is_some_and(|(axes, _)| axes.is_empty());
                    let (bound, value) = if scalar {
                        let (bound, value) = self.scalar_binding(nb, sc);
                        (Some(bound), value)
                    } else {
                        (cell, nb)
                    };
                    if value != *b {
                        bindings.insert(p.clone(), value);
                    }
                    bound
                }
            };
            lane_bindings.push(bound);
        }
        let element = at.map(|(subs, region)| ElementRead {
            subs: subs
                .iter()
                .map(|s| match (self.own_set(s, sc), sc.literal_index(s), s) {
                    (Some(set), _, _) => ElementSub::Lane(set),
                    (_, Some(c), _) => ElementSub::Literal(c),
                    (_, _, Expr::Variable(x)) => ElementSub::At(sc.inner_extent(x).map(|e| e.1)),
                    _ => ElementSub::At(None),
                })
                .collect(),
            region: region.map(<[_]>::to_vec),
        });
        let positions = element_params(&inst);
        for (d, s) in at.iter().flat_map(|(subs, _)| subs.iter().enumerate()) {
            if let Some(ElementSub::At(_)) = element.as_ref().map(|e| &e.subs[d]) {
                bindings.insert(positions(d), self.expr(s, sc)?);
                params.push(positions(d));
            }
        }
        let key = (Arc::as_ptr(&inst) as usize, lane_bindings, element);
        let body = if let Some(cached) = self.references.get(&key) {
            cached.clone()
        } else {
            let frame = params
                .iter()
                .zip(&key.1)
                .filter_map(|(p, b)| b.as_ref().map(|b| (p.clone(), b.clone())))
                .collect();
            let around = std::mem::take(&mut self.body_reads);
            let before = self.may_raise;
            let variant = self.rewrite_reference_body(&inst, params, frame, key.2.as_ref());
            let body = LaneBody {
                reads: std::mem::replace(&mut self.body_reads, around),
                may_raise: self.may_raise != before,
                variant: variant?,
            };
            self.may_raise = before;
            self.references.insert(key, body.clone());
            body
        };
        self.may_raise += usize::from(body.may_raise);
        for p in &body.reads {
            match r.binding(p) {
                Some(b) => self.passed_read(b, sc),
                None => self.may_raise += 1,
            }
        }
        let variant = body.variant;
        let same_bindings = node
            .bindings
            .as_ref()
            .map_or(bindings.is_empty(), |b| *b == bindings);
        if variant.is_none() && same_bindings {
            return Ok(Expr::Operator(Arc::clone(node)));
        }
        let mut n = ExpressionNode::clone(node);
        if let Some(variant) = variant {
            for x in variant.extra {
                bindings.insert(x.clone(), Expr::Variable(x.clone()));
            }
            n.name = Some(variant.name);
        }
        n.bindings = Some(bindings);
        Ok(Expr::operator(n))
    }

    /// Only loop-independent scalars may enter a lane block in a nested call.
    fn scalar_binding(&self, arg: Expr, sc: &LScope) -> (LBound, Expr) {
        let mut binders = free_names(&arg, Binders::SCOPE);
        let shared = binders.iter().all(|x| {
            let independent = |frame: &HashMap<String, LBound>| {
                matches!(
                    frame.get(x),
                    Some(LBound::Array(_) | LBound::LaneScalar | LBound::Scalar { shared: true })
                )
            };
            !sc.is_loop(x)
                && (is_lane_name(x, self.lane) || self.frame.as_ref().is_none_or(independent))
        });
        if !shared || !binders.contains(self.lane) {
            return (LBound::Scalar { shared }, arg);
        }
        // Bind the lane locally so a scan reads on its own lane axis
        // instead of capturing the caller's lane as a second axis.
        collect_binders(&arg, Binders::SCOPE, &mut binders);
        let mut own = format!("{}_arg", self.lane);
        while binders.contains(&own) {
            own.push('_');
        }
        let value = crate::binders::rename_free_names(&arg, Binders::SCOPE, &|name| {
            (name == self.lane).then(|| own.clone())
        });
        let range = crate::types::RangeSpec::Interval([1, self.capacity]);
        let block = Expr::operator(ExpressionNode {
            op: "faq".to_string(),
            output_idx: Some(vec![own.clone()]),
            ranges: Some(std::iter::once((own, range)).collect()),
            expr: Some(Box::new(value)),
            ..Default::default()
        });
        (LBound::LaneScalar, block)
    }

    fn rewrite_reference_body(
        &mut self,
        inst: &CallInstance,
        mut params: Vec<String>,
        frame: HashMap<String, LBound>,
        element: Option<&ElementRead>,
    ) -> RResult<Option<LaneReference>> {
        let saved = self.frame.replace(frame);
        self.depth += 1;
        let walked = match element {
            None => self.expr(&inst.body, &LScope::default()),
            Some(at) => self.element_body(inst, at),
        };
        self.depth -= 1;
        self.frame = saved;
        let body = walked?;
        if body == inst.body {
            return Ok(None);
        }
        let mut extra: Vec<String> = free_names(&body, Binders::SCOPE)
            .into_iter()
            .filter(|x| !params.contains(x))
            .collect();
        extra.sort();
        let name = &inst.definition.name;
        for x in &extra {
            if !is_lane_name(x, self.lane) {
                return self.refuse(format_args!(
                    "reads `{x}` in the body of `{name}`, which is none of its parameters"
                ));
            }
        }
        let text = serde_json::to_string(&body).unwrap_or_default();
        let name = format!("{name}\0lane\0{:032x}", text_hash(&text));
        if !self.defs.iter().any(|(d, _, _)| *d == name) {
            params.extend(extra.iter().cloned());
            self.defs.push((name.clone(), params, body));
        }
        Ok(Some(LaneReference { name, extra }))
    }

    /// The element `at` of the array the body of `inst` is, read in a scope
    /// that holds only the element's subscripts.
    fn element_body(&mut self, inst: &CallInstance, at: &ElementRead) -> RResult<Expr> {
        let positions = element_params(inst);
        let mut sc = LScope::default();
        let mut subs = Vec::with_capacity(at.subs.len());
        for (d, s) in at.subs.iter().enumerate() {
            let p = positions(d);
            match s {
                ElementSub::Lane(set) => sc.lane_syms.push((p.clone(), set.clone())),
                ElementSub::Literal(c) => sc.alias.push((p.clone(), Expr::Integer(*c))),
                ElementSub::At(range) => sc.bind_inner(&p, *range),
            }
            subs.push(Expr::Variable(p));
        }
        match &at.region {
            None => {
                let args = std::iter::once(inst.body.clone()).chain(subs).collect();
                self.expr(&op_node("index", args), &sc)
            }
            Some(region) => self.region_value(&inst.body, region, &subs, &sc),
        }
    }

    /// The element at `subs` of a `makearray` region's value.
    fn region_value(
        &mut self,
        value: &Expr,
        region: &[[i64; 2]],
        subs: &[Expr],
        sc: &LScope,
    ) -> RResult<Expr> {
        match value {
            Expr::Operator(f) if is_array_faq(f) => {
                let bounds: Vec<[RegionBound; 2]> =
                    region.iter().map(|b| b.map(RegionBound::Int)).collect();
                let lane_axes: Vec<_> = subs.iter().map(|s| self.own_set(s, sc)).collect();
                self.region_faq(f, &bounds, &lane_axes, subs, sc)
            }
            Expr::Operator(r) if r.op == APPLY_OP && self.is_array(value) => {
                self.reference_at(r, Some((subs, Some(region))), sc)
            }
            Expr::Operator(m) if m.op == "makearray" => {
                let Some(extent) = m
                    .regions
                    .as_deref()
                    .and_then(|r| crate::types::makearray_extent(r).ok())
                else {
                    return self.refuse("holds a nested makearray without an extent");
                };
                let singleton: Vec<_> = region.iter().map(|[lo, hi]| lo == hi).collect();
                let Ok(cover) = crate::types::region_value_cover(extent.len(), &singleton) else {
                    return self.refuse("holds a nested makearray that does not fit its region");
                };
                let mut inside = sc.clone();
                let mut offsets = Vec::with_capacity(extent.len());
                let mut positions = Vec::with_capacity(extent.len());
                for ((sub, [lo, hi]), size) in subs
                    .iter()
                    .zip(region)
                    .zip(cover)
                    .filter_map(|(axis, covered)| covered.then_some(axis))
                    .zip(extent)
                {
                    if hi - lo + 1 != size {
                        return self
                            .refuse("holds a nested makearray that does not fit its region");
                    }
                    if *lo != 1 {
                        let Expr::Variable(name) = sub else {
                            return self
                                .refuse("subscripts a nested makearray at a computed position");
                        };
                        let at = self.expr(sub, sc)?;
                        let at = match at {
                            Expr::Integer(i) => Expr::Integer(i - lo + 1),
                            _ => op_node("+", vec![at, Expr::Integer(1 - lo)]),
                        };
                        inside.unbind(&[name]);
                        inside.alias.push((name.clone(), at));
                    }
                    offsets.push(lo - 1);
                    positions.push(sub.clone());
                }
                // Keep both the sub-box and its value's index bindings in
                // outer coordinates, including for a region starting past 1.
                if self.can_assemble_reference(m, &positions, sc, true) {
                    let mut shifted = m.clone();
                    if offsets.iter().any(|&x| x != 0) {
                        for r in Arc::make_mut(&mut shifted).regions.iter_mut().flatten() {
                            for (b, offset) in r.iter_mut().zip(&offsets) {
                                let Some(bounds) = crate::types::region_bounds(b) else {
                                    return self
                                        .refuse("holds a makearray with a symbolic region bound");
                                };
                                *b = bounds.map(|i| RegionBound::Int(i + offset));
                            }
                        }
                    }
                    return self.makearray_read(&positions, &shifted, sc);
                }
                self.makearray_element(m, &positions, &inside)
            }
            _ => self.expr(value, sc),
        }
    }

    /// Whether `e` is an array written in place: an array `faq`, a
    /// `makearray`, a reference to a definition that is one, or an elementwise
    /// operation on one.
    fn is_array(&self, e: &Expr) -> bool {
        array_in_place(e, self.ops)
    }

    /// `index(makearray(…), subs…)` in the body of a definition: the value of
    /// the last region that holds the element (esm-spec §4.3.2), 0 where none
    /// does. One call computes one element, so no array is built for it.
    fn makearray_element(
        &mut self,
        m: &ExpressionNode,
        subs: &[Expr],
        sc: &LScope,
    ) -> RResult<Expr> {
        let mut out = Expr::Number(0.0);
        for (region, value) in m.regions.iter().flatten().zip(m.values.iter().flatten()) {
            if region.len() != subs.len() {
                return self.refuse("reads a makearray at the wrong rank");
            }
            let Some(bounds) = region
                .iter()
                .map(crate::types::region_bounds)
                .collect::<Option<Vec<_>>>()
            else {
                return self.refuse("holds a makearray with a symbolic region bound");
            };
            if crate::types::region_is_empty(bounds.iter().copied()) {
                continue;
            }
            // The scope of the value: each subscript inside the region.
            let mut inside = sc.clone();
            let mut conds = Vec::new();
            let mut holds = true;
            for (s, &[lo, hi]) in subs.iter().zip(&bounds) {
                if let Some(c) = sc.literal_index(s) {
                    holds &= (lo..=hi).contains(&c);
                    continue;
                }
                let set = self.own_set(s, sc);
                let range = match (&set, s) {
                    (Some(set), _) => self.sizes.get(set).map(|&n| (1, n)),
                    (None, Expr::Variable(x)) => sc.inner_extent(x).map(|(_, e)| e),
                    _ => None,
                };
                let at = self.expr(s, sc)?;
                match range {
                    Some((start, stop)) if start >= lo && stop <= hi => {}
                    Some((start, stop)) if stop < lo || start > hi => holds = false,
                    _ if lo == hi => conds.push(op_node("==", vec![at, Expr::Integer(lo)])),
                    _ => {
                        if range.is_none_or(|(start, _)| start < lo) {
                            conds.push(op_node(">=", vec![at.clone(), Expr::Integer(lo)]));
                        }
                        if range.is_none_or(|(_, stop)| stop > hi) {
                            conds.push(op_node("<=", vec![at, Expr::Integer(hi)]));
                        }
                    }
                }
                if let (None, Expr::Variable(x)) = (&set, s) {
                    let x = sc.inner_extent(x).map_or_else(|| x.clone(), |(y, _)| y);
                    let (start, stop) = range.unwrap_or((lo, hi));
                    inside.extents.retain(|(y, _)| *y != x);
                    inside.extents.push((x, (start.max(lo), stop.min(hi))));
                }
            }
            if !holds {
                continue;
            }
            let value = self.region_value(value, &bounds, subs, &inside)?;
            out = match conds.len() {
                0 => value,
                1 => op_node("ifelse", vec![conds.remove(0), value, out]),
                _ => op_node("ifelse", vec![op_node("and", conds), value, out]),
            };
        }
        Ok(out)
    }

    fn expr(&mut self, e: &Expr, sc: &LScope) -> RResult<Expr> {
        match e {
            Expr::Number(_) | Expr::Integer(_) => Ok(e.clone()),
            Expr::Variable(v) => {
                if let Some(e) = sc.alias(v) {
                    return Ok(e.clone());
                }
                if let Some(e) = sc.literal(v) {
                    let e = e.clone();
                    return Ok(if sc.subscript { e } else { self.hoist(e, sc) });
                }
                if let Some(set) = sc.lane_set(v) {
                    return Ok(lane_index(&cell_var(set), self.lane));
                }
                if sc.inner.contains(v) {
                    return Ok(e.clone());
                }
                // In a body every name is a parameter or a symbol the body
                // binds (esm-spec §9.6.4 rule 7): a parameter's value is the
                // call's, rewritten there.
                if let Some(frame) = &self.frame {
                    if matches!(frame.get(v), Some(LBound::LaneScalar)) {
                        return Ok(lane_index(v, self.lane));
                    }
                    if let Some(LBound::Array(root)) = frame.get(v) {
                        let root = root.clone();
                        return self.refuse(format_args!(
                            "reads the array `{root}` whole, through the parameter `{v}`"
                        ));
                    }
                    return Ok(e.clone());
                }
                // U19: each lane is at its own time.
                if self.timed && v == "t" {
                    return Ok(lane_index(LANE_T, self.lane));
                }
                if self.lane_scalars.contains(v) {
                    return Ok(lane_index(v, self.lane));
                }
                if self.lane_array(v, sc).is_some() {
                    return self.refuse(format_args!("reads the array `{v}` whole"));
                }
                if self.own.contains(v) && !sc.gathering && !sc.is_loop(v) {
                    return Ok(self.lane_input(e.clone()));
                }
                Ok(e.clone())
            }
            Expr::Operator(node) => match node.op.as_str() {
                "index" if !node.args.is_empty() => self.index(node, sc),
                APPLY_OP => self.reference(node, sc),
                "makearray" => self.refuse("holds a makearray outside a subscripted read"),
                "faq" => {
                    if node.output_idx.as_ref().is_some_and(|o| !o.is_empty()) {
                        return self.refuse("holds an array-valued faq in an elementwise position");
                    }
                    let mut inner = sc.clone();
                    if let Some(ranges) = &node.ranges {
                        let keys: Vec<&String> = ranges.keys().collect();
                        inner.unbind(&keys);
                        if let Some(o) = inner.captured(&keys) {
                            return self.refuse(format_args!(
                                "reads an array faq whose output index `{o}` stands for a \
                                 subscript a nested faq rebinds"
                            ));
                        }
                        for (name, range) in ranges {
                            inner.bind_inner(name, self.range_bounds(range));
                        }
                    }
                    let mut n = ExpressionNode::clone(node);
                    if let Some(b) = node.expr.as_deref() {
                        // A sum with a filter or with no terms leaves its
                        // body unevaluated.
                        let mut body = inner.clone();
                        body.guarded |= node.filter.is_some()
                            || node
                                .ranges
                                .iter()
                                .flat_map(|r| r.values())
                                .any(|r| self.range_bounds(r).is_none_or(|(lo, hi)| lo > hi));
                        n.expr = Some(Box::new(self.expr(b, &body)?));
                    }
                    if let Some(f) = node.filter.as_deref() {
                        n.filter = Some(Box::new(self.expr(f, &inner)?));
                    }
                    Ok(Expr::operator(n))
                }
                _ => {
                    let mut err = None;
                    let arm = (node.op == "ifelse" && !sc.guarded).then(|| sc.under_condition());
                    let mut condition = true;
                    let out = node.map_children(&mut |c| {
                        // The condition comes first, then the arms.
                        let sc = match &arm {
                            Some(arm) if !std::mem::replace(&mut condition, false) => arm,
                            _ => sc,
                        };
                        match self.expr(c, sc) {
                            Ok(x) => x,
                            Err(r) => {
                                err.get_or_insert(r);
                                c.clone()
                            }
                        }
                    });
                    match err {
                        Some(r) => Err(r),
                        None => Ok(Expr::operator(out)),
                    }
                }
            },
        }
    }

    fn index(&mut self, node: &Arc<ExpressionNode>, sc: &LScope) -> RResult<Expr> {
        let base = &node.args[0];
        let subs = &node.args[1..];
        let lane_root = match base {
            Expr::Variable(v) => self.lane_array(v, sc),
            _ => None,
        };
        match base {
            Expr::Variable(v) if lane_root.is_some() => {
                let root = lane_root.expect("checked");
                let own_array = self.own.contains(&root);
                if own_array
                    && self.frame.is_none()
                    && let Some(read) = self.own_read(v, subs, sc)?
                {
                    return Ok(read);
                }
                let axes = self.axes.get(&root).cloned().unwrap_or_default();
                if axes.len() != subs.len() {
                    return self.refuse(format_args!("reads `{v}` at the wrong rank"));
                }
                let block = match &self.frame {
                    None => Expr::Variable(self.lane_block(&root)),
                    Some(_) => base.clone(),
                };
                let mut new_args = vec![block, Expr::Variable(self.lane.to_string())];
                for (d, s) in subs.iter().enumerate() {
                    match axes[d]
                        .as_deref()
                        .filter(|set| self.sets.iter().any(|x| x == set))
                    {
                        Some(set) => {
                            // Along a lane set of one cell, that cell is
                            // every lane's own: a read at it is local too.
                            let own = self.own_set(s, sc).as_deref() == Some(set)
                                || (self.sizes.get(set) == Some(&1)
                                    && sc.literal_index(s) == Some(1));
                            if !own {
                                if own_array {
                                    return self.refuse(format_args!(
                                        "reads `{root}`, which differs between the lanes, along \
                                         the lane set `{set}` at a cell the gather of the lanes' \
                                         inputs cannot find; read it at the lane's own cell, or, \
                                         outside an operator's body, at a cell that the lane's own \
                                         cell and state-free values decide"
                                    ));
                                }
                                (self.off_cell)(&root, d);
                                return self.refuse(format_args!(
                                    "reads `{v}` off its own lane's cell along `{set}`, which is \
                                     not {} locality",
                                    if self.cells { "pointwise" } else { "column" }
                                ));
                            }
                        }
                        None => new_args.push(self.expr(s, sc)?),
                    }
                }
                let mut n = ExpressionNode::clone(node);
                n.args = new_args;
                Ok(Expr::operator(n))
            }
            Expr::Variable(v) => {
                let sub_sc = LScope {
                    subscript: true,
                    ..sc.clone()
                };
                let mut args = vec![base.clone()];
                for s in subs {
                    args.push(self.expr(s, &sub_sc)?);
                }
                let mut n = ExpressionNode::clone(node);
                n.args = args;
                let read = Expr::operator(n);
                if !self.by_cell(&read, sc) {
                    self.stays_in_lane(base, subs, &sub_sc);
                    return Ok(read);
                }
                let read = match self.read_ahead(v, subs, &sub_sc)? {
                    regions::Ahead::AsIs => read,
                    regions::Ahead::Never => return Ok(read),
                    regions::Ahead::Clamped(dims) => {
                        let mut n = ExpressionNode::clone(node);
                        n.args = regions::clamped(&read, &dims);
                        Expr::operator(n)
                    }
                };
                Ok(self.hoist(read, sc))
            }
            Expr::Operator(m)
                if m.op == "makearray"
                    && self.frame.is_some()
                    && !self.can_assemble_reference(m, subs, sc, false) =>
            {
                self.makearray_element(m, subs, sc)
            }
            Expr::Operator(m) if m.op == "makearray" => self.makearray_read(subs, m, sc),
            Expr::Operator(m)
                if m.op == "faq" && m.output_idx.as_ref().is_some_and(|o| !o.is_empty()) =>
            {
                self.faq_read(node, m, sc)
            }
            // A closed array expression (an inline constant table, or a
            // reference to an operator that reads only its own constants):
            // the same array in every lane, read where it stands at the
            // subscripts' per-lane values.
            Expr::Operator(_) if crate::expression::free_variables(base).is_empty() => {
                let sub_sc = LScope {
                    subscript: true,
                    ..sc.clone()
                };
                let mut new_args = Vec::with_capacity(node.args.len());
                new_args.push(base.clone());
                for s in subs {
                    new_args.push(self.expr(s, &sub_sc)?);
                }
                self.stays_in_lane(base, subs, &sub_sc);
                let mut n = ExpressionNode::clone(node);
                n.args = new_args;
                Ok(Expr::operator(n))
            }
            // An array-valued reference read at an element: the lane
            // definition that computes that element, called with the
            // subscripts.
            Expr::Operator(m) if m.op == APPLY_OP => self.reference_at(m, Some((subs, None)), sc),
            // An elementwise operation on arrays written in place, all of the
            // read's rank: the operation of their elements.
            Expr::Operator(m)
                if crate::op_registry::is_elementwise_node(m)
                    && m.args.iter().any(|a| self.is_array(a)) =>
            {
                let plan = element_plan(self.sizes, self.ops, base, 0, &|e| {
                    let axes = match e {
                        Expr::Variable(v) => self.operand_axes(v, sc)?,
                        _ => self.project_operand(e, subs, sc)?.0,
                    };
                    axes.into_iter()
                        .map(|set| usize::try_from(*self.sizes.get(set?)?).ok())
                        .collect()
                })
                .ok_or_else(|| {
                    refused(format!(
                        "lane: rule `{}` subscripts an array expression with unknown extents",
                        self.rule
                    ))
                })?;
                let read = self.guard_element_read(plan.extents(), subs, sc, plan.project(subs))?;
                self.expr(&read, sc)
            }
            // An elementwise operation over arrays read at an element
            // (`index(a * a + 1, k, s)`): the operation of its operands each
            // read there, every array operand at the subscripts and every
            // scalar one as it is (esm-spec §4.3.4), rewritten as any
            // elementwise expression.
            Expr::Operator(m) if crate::op_registry::is_elementwise_node(m) => {
                let Some(read) = self.distribute_index(base, subs, sc) else {
                    return self.refuse("subscripts an array expression a lane cannot restrict");
                };
                self.expr(&read, sc)
            }
            _ => self.refuse("subscripts an array expression a lane cannot restrict"),
        }
    }

    /// Whether `read` (rewritten in the scope `sc`) is one value per lane's
    /// cell: its subscripts depend on the cell alone, and on no other symbol.
    /// One that involves the time, or an observed that depends on a state or on
    /// the time, is not (U19). Nor is a read in an operator's body, of its
    /// parameters, which no gather can see: it is computed per lane where it
    /// stands.
    fn by_cell(&self, read: &Expr, sc: &LScope) -> bool {
        self.frame.is_none()
            && read_mentions_lane(read)
            && !mentions(read, &mut |x| {
                sc.is_loop(x) || x == "t" || is_lane_value(x) || self.no_hoist.contains(x)
            })
    }

    /// `read` as a lane input the gather program fills, when it is one value
    /// per lane's cell; else `read` where it stands.
    fn hoist(&mut self, read: Expr, sc: &LScope) -> Expr {
        if sc.in_place || !self.by_cell(&read, sc) {
            return read;
        }
        let k = self.gathers.add(read);
        lane_index(&input_var(k), self.lane)
    }

    /// Moving a read to the operands must preserve the result's zero ghost.
    fn guard_element_read(
        &self,
        axes: &[usize],
        subs: &[Expr],
        sc: &LScope,
        read: Expr,
    ) -> RResult<Expr> {
        if axes.len() != subs.len() {
            return self.refuse("subscripts an array expression at the wrong rank");
        }
        let mut guards = Vec::new();
        for (s, &size) in subs.iter().zip(axes) {
            let size = size as i64;
            let bounds = if let Some(set) = self.own_set(s, sc) {
                self.sizes.get(&set).map(|&n| (1, n))
            } else if let Some(i) = sc.literal_index(s) {
                Some((i, i))
            } else if let Expr::Variable(x) = s {
                sc.inner_extent(x).map(|(_, bounds)| bounds)
            } else {
                None
            };
            if bounds.is_none_or(|(lo, _)| lo < 1) {
                guards.push(op_node(">=", vec![s.clone(), Expr::Number(0.5)]));
            }
            if bounds.is_none_or(|(_, hi)| hi > size) {
                guards.push(op_node(
                    "<",
                    vec![s.clone(), Expr::Number(size as f64 + 0.5)],
                ));
            }
        }
        Ok(match guards.len() {
            0 => read,
            1 => op_node("ifelse", vec![guards.remove(0), read, Expr::Number(0.0)]),
            _ => op_node(
                "ifelse",
                vec![op_node("and", guards), read, Expr::Number(0.0)],
            ),
        })
    }

    /// Distribute a full read through elementwise operators whose array
    /// operands all have the same named axes. Every subscript must stay on
    /// its axis: the computed array's zero ghost need not equal the
    /// operation applied to the operands' ghost values (esm-spec §4.3.3).
    fn distribute_index(&self, base: &Expr, subs: &[Expr], sc: &LScope) -> Option<Expr> {
        let (shape, read) = self.project_operand(base, subs, sc)?;
        if shape.is_empty() || shape.len() != subs.len() {
            return None;
        }
        let on_axis = |s: &Expr, set: Option<&str>| -> bool {
            let Some(set) = set else {
                return false;
            };
            let Some(&size) = self.sizes.get(set) else {
                return false;
            };
            if self.own_set(s, sc).as_deref() == Some(set) {
                return true;
            }
            if let Some(c) = sc.literal_index(s) {
                return (1..=size).contains(&c);
            }
            match s {
                Expr::Variable(x) => sc
                    .inner_extent(x)
                    .is_some_and(|(_, (lo, hi))| lo >= 1 && hi <= size),
                _ => false,
            }
        };
        subs.iter()
            .zip(shape)
            .all(|(s, set)| on_axis(s, set))
            .then_some(read)
    }

    /// Infer the axes and build the projected AST in one bottom-up pass.
    /// Scalars keep their original AST, so any nested reads in them are
    /// handled by the usual lane rewrite.
    fn project_operand<'a>(
        &'a self,
        e: &Expr,
        subs: &[Expr],
        sc: &LScope,
    ) -> Option<(Vec<Option<&'a str>>, Expr)> {
        let scalar = || (Vec::new(), e.clone());
        match e {
            Expr::Number(_) | Expr::Integer(_) => Some(scalar()),
            Expr::Variable(v) => {
                let shape = self.operand_axes(v, sc)?;
                if shape.is_empty() {
                    return Some(scalar());
                }
                if shape.len() != subs.len() {
                    return None;
                }
                let mut args = Vec::with_capacity(1 + subs.len());
                args.push(e.clone());
                args.extend_from_slice(subs);
                Some((shape, op_node("index", args)))
            }
            Expr::Operator(n) if crate::op_registry::is_elementwise_node(n) => {
                let mut shape = Vec::new();
                let mut args = Vec::with_capacity(n.args.len());
                for arg in &n.args {
                    let (axes, read) = self.project_operand(arg, subs, sc)?;
                    if !axes.is_empty() {
                        if shape.is_empty() {
                            shape = axes;
                        } else if shape != axes {
                            return None;
                        }
                    }
                    args.push(read);
                }
                if shape.is_empty() {
                    return Some(scalar());
                }
                let mut projected = ExpressionNode::clone(n);
                projected.args = args;
                Some((shape, Expr::operator(projected)))
            }
            Expr::Operator(n) if n.op == "index" => {
                let (base, indices) = n.args.split_first()?;
                let rank = match base {
                    Expr::Variable(v) => self.operand_axes(v, sc)?.len(),
                    Expr::Operator(literal)
                        if literal.op == "const"
                            && indices
                                .iter()
                                .all(|i| self.project_operand(i, &[], sc).is_some()) =>
                    {
                        literal.value.as_ref()?.array()?.ndim()
                    }
                    _ => return None,
                };
                (rank != 0 && rank == indices.len()).then(scalar)
            }
            Expr::Operator(n)
                if n.op == "const" && n.value.as_ref().is_some_and(|v| v.is_number()) =>
            {
                Some(scalar())
            }
            Expr::Operator(n)
                if n.op == "faq" && n.output_idx.as_ref().is_none_or(Vec::is_empty) =>
            {
                Some(scalar())
            }
            _ => None,
        }
    }

    /// The axes of a variable in this scope, empty for a scalar.
    fn operand_axes<'a>(&'a self, v: &str, sc: &LScope) -> Option<Vec<Option<&'a str>>> {
        let named = |a: &'a Vec<Option<String>>| a.iter().map(|s| s.as_deref()).collect();
        if sc.inner.iter().any(|s| s == v) || sc.lane_set(v).is_some() || sc.alias(v).is_some() {
            return Some(Vec::new());
        }
        if let Some(frame) = &self.frame {
            return match frame.get(v)? {
                LBound::Array(root) => self.axes.get(root).map(named),
                LBound::Cell(_) | LBound::LaneScalar | LBound::Scalar { .. } => Some(Vec::new()),
            };
        }
        if v == "t" || self.lane_scalars.contains(v) {
            return Some(Vec::new());
        }
        Some(match self.axes.get(v) {
            Some(a) => named(a),
            None => self
                .shapes
                .axes(v)
                .map(|a| a.iter().map(|s| Some(s.as_str())).collect())
                .unwrap_or_default(),
        })
    }

    /// Keep an indexed reference's regions when the element call reads a
    /// whole box. Partial lane-set regions still need per-lane membership.
    fn can_assemble_reference(
        &self,
        m: &ExpressionNode,
        subs: &[Expr],
        sc: &LScope,
        nested: bool,
    ) -> bool {
        subs.iter().all(|s| {
            matches!(s, Expr::Variable(x)
            if sc.lane_set(x).is_some() || sc.inner_extent(x).is_some_and(|(_, (lo, _))| nested || lo == 1))
        }) && m
            .regions
            .iter()
            .flatten()
            .any(|r| !crate::types::makearray_region_is_empty(r))
            && m.regions
                .iter()
                .flatten()
                .filter(|r| !crate::types::makearray_region_is_empty(r))
                .all(|r| {
                    r.iter().zip(subs).all(|(b, s)| {
                        self.own_set(s, sc).is_none_or(|set| {
                            self.sizes
                                .get(&set)
                                .is_some_and(|&n| crate::types::region_bounds(b) == Some([1, n]))
                        })
                    })
                })
    }

    /// `index(makearray(…), syms…)` with the box's own symbols in order: a
    /// makearray whose regions span the whole of every lane set, rewritten
    /// over the lane axis and the other axes.
    fn makearray_read(
        &mut self,
        subs: &[Expr],
        m: &Arc<ExpressionNode>,
        sc: &LScope,
    ) -> RResult<Expr> {
        let (Some(regions), Some(values)) = (m.regions.as_ref(), m.values.as_ref()) else {
            return self.refuse("holds a makearray with no regions");
        };
        // Every region empty: the zero-element array (§4.3.2), whose region
        // values are never evaluated and every read of which falls outside
        // its extent, the zero ghost of a computed array. Only the
        // subscripts are evaluated, so one that could latch a fault (a
        // gather, a reference) has no lane form here.
        if !regions.is_empty()
            && regions
                .iter()
                .all(|r| crate::types::makearray_region_is_empty(r))
        {
            fn reads(e: &Expr) -> bool {
                matches!(e, Expr::Operator(n)
                    if n.op == "index" || n.op == APPLY_OP || n.any_child(&mut reads))
            }
            if subs.iter().any(reads) {
                return self.refuse("subscripts an empty makearray at a computed position");
            }
            return Ok(Expr::Number(0.0));
        }
        // A region that covers only part of a lane set along the axis a lane
        // subscript runs on (a coefficient that exists only at the surface,
        // region 1..1 along `lev`): which region holds a lane's element
        // depends on the lane's cell, so each lane takes the value of the
        // last region that holds its cell (esm-spec §4.3.2) and 0 where none
        // does ([`regions`]).
        let partial = regions
            .iter()
            .filter(|r| !crate::types::makearray_region_is_empty(r))
            .any(|region| {
                region.iter().zip(subs).any(|(b, s)| match s {
                    Expr::Variable(x) => sc.lane_set(x).is_some_and(|set| {
                        let n = self.sizes.get(set).copied().unwrap_or(-1);
                        crate::types::region_bounds(b).is_none_or(|[lo, hi]| lo != 1 || hi != n)
                    }),
                    _ => false,
                })
            });
        if partial {
            let lane_of: Vec<Option<String>> = subs
                .iter()
                .map(|s| match s {
                    Expr::Variable(x) => sc.lane_set(x).map(str::to_string),
                    _ => None,
                })
                .collect();
            return self.region_read(regions, values, subs, &lane_of, sc);
        }
        // Per axis: the lane set it runs along, if any.
        let mut lane_axes: Vec<Option<String>> = Vec::with_capacity(subs.len());
        let mut inner_subs = Vec::new();
        for s in subs {
            match s {
                Expr::Variable(x) if sc.lane_set(x).is_some() => {
                    lane_axes.push(sc.lane_set(x).map(str::to_string));
                }
                Expr::Variable(x) => {
                    // A loop symbol of the rule, or an output index an
                    // enclosing array faq read binds to one.
                    let y = match sc.alias(x) {
                        Some(Expr::Variable(y)) => y,
                        Some(_) => {
                            return self.refuse(
                                "subscripts a makearray at a shifted or computed position",
                            );
                        }
                        None => x,
                    };
                    if !sc.is_loop(y) {
                        return self
                            .refuse("subscripts a makearray at a shifted or computed position");
                    }
                    lane_axes.push(None);
                    inner_subs.push(Expr::Variable(y.clone()));
                }
                _ => {
                    return self.refuse("subscripts a makearray at a shifted or computed position");
                }
            }
        }
        // Positions are absolute (§4.3.2): subscript `s` reads coordinate
        // `s`. An empty region contributes nothing, so it is dropped.
        let mut new_regions = Vec::with_capacity(regions.len());
        let mut new_values = Vec::with_capacity(values.len());
        for (region, value) in regions.iter().zip(values) {
            if region.len() != subs.len() {
                return self.refuse("reads a makearray at the wrong rank");
            }
            if crate::types::makearray_region_is_empty(region) {
                continue;
            }
            let mut r = vec![[RegionBound::Int(1), RegionBound::Int(self.capacity)]];
            let inner_sc = sc.clone();
            for (d, b) in region.iter().enumerate() {
                let Some([lo, hi]) = crate::types::region_bounds(b) else {
                    return self.refuse("holds a makearray with a symbolic region bound");
                };
                match &lane_axes[d] {
                    Some(set) => {
                        let n = self.sizes.get(set).copied().unwrap_or(-1);
                        if lo != 1 || hi != n {
                            return self.refuse(format_args!(
                                "holds a makearray region {lo}..{hi} along the lane set `{set}`, \
                                 which depends on the lane's cell"
                            ));
                        }
                    }
                    None => r.push(b.clone()),
                }
            }
            let v = match value {
                Expr::Operator(v)
                    if v.op == "faq" && v.output_idx.as_ref().is_some_and(|o| !o.is_empty()) =>
                {
                    self.region_faq(v, region, &lane_axes, subs, &inner_sc)?
                }
                Expr::Operator(v) if v.op == APPLY_OP && self.is_array(value) => {
                    let bounds: Vec<[i64; 2]> = region
                        .iter()
                        .filter_map(crate::types::region_bounds)
                        .collect();
                    self.reference_at(v, Some((subs, Some(&bounds))), &inner_sc)?
                }
                _ => self.expr(value, &inner_sc)?,
            };
            new_values.push(v);
            new_regions.push(r);
        }
        if new_regions.is_empty() {
            return self.refuse("reads a makearray whose every region is empty");
        }
        let mut nm = ExpressionNode::clone(m);
        nm.regions = Some(new_regions);
        nm.values = Some(new_values);
        let args = std::iter::once(Expr::operator(nm))
            .chain(std::iter::once(Expr::Variable(self.lane.to_string())))
            .chain(inner_subs)
            .collect();
        Ok(op_node("index", args))
    }
}

impl Rewriter<'_> {
    /// An array `faq` region value of a makearray read at `subs`, at one
    /// cell of its region. The value must have the region's extents — along a
    /// lane set the whole set (`from` it or `[1, n]`) — the region's singleton
    /// axes either carried or left out (§4.3.2). It fills the region in order,
    /// so an output index along a lane set is bound to the lane's cell and one
    /// along another axis to that axis's subscript, less the offset of the
    /// region from the value's own range; a left-out axis is read only at its
    /// one cell. Anything else is refused.
    fn region_faq(
        &mut self,
        f: &ExpressionNode,
        region: &[[RegionBound; 2]],
        lane_axes: &[Option<String>],
        subs: &[Expr],
        sc: &LScope,
    ) -> RResult<Expr> {
        let outs = f.output_idx.as_deref().unwrap_or_default();
        let mut bounds = Vec::with_capacity(region.len());
        for b in region {
            let Some(lohi) = crate::types::region_bounds(b) else {
                return self.refuse("holds a makearray with a symbolic region bound");
            };
            bounds.push(lohi);
        }
        // An array value has its region's shape, or that shape with the
        // region's singleton axes left out (§4.3.2): a value over a region
        // one cell wide along an axis need not carry that axis.
        let singleton: Vec<_> = bounds.iter().map(|[lo, hi]| lo == hi).collect();
        let Ok(mut cover) = crate::types::region_value_cover(outs.len(), &singleton) else {
            return self.refuse("holds a faq region value that does not fit its region");
        };
        let ranges = f.ranges.clone().unwrap_or_default();
        // A literal output index is one cell of the region too, and binds no
        // name.
        let covered: Vec<usize> = (0..region.len()).filter(|&d| cover[d]).collect();
        for (o, d) in outs.iter().zip(covered) {
            if is_literal_output(o, &ranges) {
                if !singleton[d] {
                    return self.refuse("holds a faq region value that does not fit its region");
                }
                cover[d] = false;
            }
        }
        let outs: Vec<&String> = outs
            .iter()
            .filter(|o| !is_literal_output(o, &ranges))
            .collect();
        let mut binds = Vec::with_capacity(outs.len());
        let mut guards = Vec::new();
        // A left-out axis is one cell of the region. Along a lane set the
        // caller has checked that the region is the whole set; along another
        // axis the read is in the region only at that cell.
        for d in (0..region.len()).filter(|&d| !cover[d]) {
            if lane_axes[d].is_some() {
                continue;
            }
            let [lo, _] = bounds[d];
            let Expr::Variable(x) = &subs[d] else {
                return self.refuse("subscripts a makearray at a computed position");
            };
            let sub = sc.alias(x).cloned().unwrap_or_else(|| subs[d].clone());
            match sc.inner_extent(x).map(|(_, extent)| extent) {
                Some((start, stop)) if start == lo && stop == lo => {}
                _ => guards.push(op_node("==", vec![sub, Expr::Integer(lo)])),
            }
        }
        for (o, d) in outs
            .into_iter()
            .zip((0..region.len()).filter(|&d| cover[d]))
        {
            let [lo, hi] = bounds[d];
            let range = ranges.get(o);
            let b = match &lane_axes[d] {
                Some(set) => {
                    if !range.is_some_and(|r| self.whole_lane_range(r, set)) {
                        return self.refuse(format_args!(
                            "holds a faq region value whose axis `{o}` does not run over the \
                             whole lane set `{set}`"
                        ));
                    }
                    OutBind::Lane(set.clone())
                }
                None => {
                    let shift = match range.and_then(|r| self.range_bounds(r)) {
                        Some((start, stop)) if stop - start == hi - lo => start - lo,
                        _ => {
                            return self.refuse(format_args!(
                                "holds a faq region value whose axis `{o}` does not run over its \
                                 region {lo}..{hi}"
                            ));
                        }
                    };
                    let Expr::Variable(x) = &subs[d] else {
                        return self.refuse("subscripts a makearray at a computed position");
                    };
                    let sub = sc.alias(x).cloned().unwrap_or_else(|| subs[d].clone());
                    let extent = sc.inner_extent(x).map(|(_, extent)| extent);
                    if extent.is_none_or(|(start, _)| start < lo) {
                        guards.push(op_node(">=", vec![sub.clone(), Expr::Integer(lo)]));
                    }
                    if extent.is_none_or(|(_, stop)| stop > hi) {
                        guards.push(op_node("<=", vec![sub.clone(), Expr::Integer(hi)]));
                    }
                    OutBind::At(match shift {
                        0 => sub,
                        _ => op_node("+", vec![sub, Expr::Integer(shift)]),
                    })
                }
            };
            binds.push((o.clone(), b));
        }
        let value = if guards.is_empty() {
            self.faq_at(f, binds, sc)?
        } else {
            self.faq_at(f, binds, &sc.under_condition())?
        };
        // Scalarizing an array FAQ must keep its evaluation within its
        // original output ranges. A per-cell makearray can evaluate a
        // scalar region value even at cells outside that region.
        let guard = match guards.as_slice() {
            [] => return Ok(value),
            [guard] => guard.clone(),
            _ => op_node("and", guards),
        };
        Ok(op_node("ifelse", vec![guard, value, Expr::Number(0.0)]))
    }

    /// `var = makearray(regions, values)`, an array observed assembled from
    /// regions (a level-interface field with its own boundary rows, a path
    /// summed from the top), as the same makearray over the lane box: every
    /// lane-set axis of a region, which must span its whole set, becomes the
    /// lane axis, and every `faq` region value keeps its form, its output
    /// over the lane axis in place of the lane sets. Keeping the array form
    /// keeps the evaluation order the whole-domain program has: a filtered
    /// region value is a prefix scan there (esm-spec §4.3.2), which a
    /// reverse scan folds from its high end, and a per-cell scalar fold
    /// would not reproduce its bits. Returns the body and its shape.
    fn lane_makearray(&mut self, var: &str, body: &Expr) -> RResult<(Expr, Vec<usize>)> {
        let Expr::Operator(m) = body else {
            return self.refuse("is an array observed with no lane form");
        };
        let (Some(regions), Some(values), true) =
            (m.regions.as_ref(), m.values.as_ref(), m.op == "makearray")
        else {
            return self.refuse("is an array observed with no lane form");
        };
        let var_axes: Vec<Option<String>> = self.axes.get(var).cloned().unwrap_or_default();
        let lane_set = |d: usize| {
            var_axes[d]
                .as_deref()
                .filter(|set| self.sets.iter().any(|x| x == set))
                .map(str::to_string)
        };
        // Every region empty: the zero-element array (§4.3.2), its region
        // values never evaluated. Its lane form is the zero-element array
        // over the lane axis and the other axes, which every read misses
        // (the zero ghost), as every read of the original does.
        if !regions.is_empty()
            && regions
                .iter()
                .all(|r| crate::types::makearray_region_is_empty(r))
        {
            if regions.iter().any(|r| r.len() != var_axes.len()) {
                return self.refuse("holds a makearray region at the wrong rank");
            }
            let rank = 1
                + (0..var_axes.len())
                    .filter(|&d| lane_set(d).is_none())
                    .count();
            let mut nm = ExpressionNode::clone(m);
            nm.regions = Some(vec![vec![[RegionBound::Int(1), RegionBound::Int(0)]; rank]]);
            nm.values = Some(vec![Expr::Number(0.0)]);
            return Ok((Expr::operator(nm), vec![0; rank]));
        }
        let mut shape = vec![self.capacity as usize];
        let mut extent = vec![0i64; var_axes.len()];
        let mut new_regions = Vec::with_capacity(regions.len());
        let mut new_values = Vec::with_capacity(values.len());
        for (region, value) in regions.iter().zip(values) {
            if region.len() != var_axes.len() {
                return self.refuse("holds a makearray region at the wrong rank");
            }
            // An empty region contributes nothing (§4.3.2).
            if crate::types::makearray_region_is_empty(region) {
                continue;
            }
            let mut r = vec![[RegionBound::Int(1), RegionBound::Int(self.capacity)]];
            for (d, b) in region.iter().enumerate() {
                let Some([lo, hi]) = crate::types::region_bounds(b) else {
                    return self.refuse("holds a makearray with a symbolic region bound");
                };
                if lo < 1 {
                    return self.refuse("holds a makearray region below position 1");
                }
                extent[d] = extent[d].max(hi);
                match lane_set(d) {
                    Some(set) => {
                        let n = self.sizes.get(&set).copied().unwrap_or(-1);
                        if (lo, hi) != (1, n) {
                            return self.refuse(format_args!(
                                "holds a makearray region {lo}..{hi} along the lane set `{set}`, \
                                 which depends on the lane's cell"
                            ));
                        }
                    }
                    None if self.cells => {
                        return self
                            .refuse("holds a makearray along an axis that is not a lane set");
                    }
                    None => r.push(b.clone()),
                }
            }
            let v = match value {
                Expr::Number(_) | Expr::Integer(_) => value.clone(),
                Expr::Operator(f) if f.op == "faq" => {
                    let f = self.complete_region_faq(f, region)?;
                    self.lane_array_faq(&f, &lane_set)?
                }
                _ => return self.refuse("holds a makearray region value with no lane form"),
            };
            new_regions.push(r);
            new_values.push(v);
        }
        if new_regions.is_empty() {
            return self.refuse("holds a makearray whose every region is empty");
        }
        // The array runs over `1 ..= max stop` along each axis (§4.3.2).
        for (d, &hi) in extent.iter().enumerate() {
            if lane_set(d).is_none() {
                shape.push(hi as usize);
            }
        }
        let mut nm = ExpressionNode::clone(m);
        nm.regions = Some(new_regions);
        nm.values = Some(new_values);
        Ok((Expr::operator(nm), shape))
    }

    /// Restore omitted singleton outputs before replacing the lane-set
    /// axes. Explicit singleton outputs also keep placement unambiguous
    /// when the resulting lane axis has capacity one.
    fn complete_region_faq(
        &self,
        f: &Arc<ExpressionNode>,
        region: &[[RegionBound; 2]],
    ) -> RResult<Arc<ExpressionNode>> {
        let outs = f.output_idx.as_deref().unwrap_or_default();
        let no_ranges = HashMap::new();
        let authored = f.ranges.as_ref().unwrap_or(&no_ranges);
        let literal = |o: &String| is_literal_output(o, authored);
        if outs.is_empty() || outs.len() == region.len() && !outs.iter().any(literal) {
            return Ok(Arc::clone(f));
        }
        let bounds: Vec<_> = region
            .iter()
            .filter_map(crate::types::region_bounds)
            .collect();
        let singleton: Vec<_> = bounds.iter().map(|[lo, hi]| lo == hi).collect();
        let Ok(cover) = crate::types::region_value_cover(outs.len(), &singleton) else {
            return self.refuse("holds a faq region value that does not fit its region");
        };
        let mut n = ExpressionNode::clone(f);
        let ranges = n.ranges.get_or_insert_with(HashMap::new);
        if outs.iter().any(&literal)
            && outs
                .iter()
                .zip(cover.iter().zip(&bounds).filter(|(c, _)| **c))
                .any(|(o, (_, [lo, hi]))| literal(o) && lo != hi)
        {
            return self.refuse("holds a faq region value that does not fit its region");
        }
        let expr = Expr::Operator(Arc::clone(f));
        let mut names = free_names(&expr, Binders::SCOPE);
        collect_binders(&expr, Binders::SCOPE, &mut names);
        names.extend(outs.iter().cloned());
        let mut dummy = self.lane.to_string();
        let mut outs = outs.iter();
        n.output_idx = Some(
            cover
                .iter()
                .zip(bounds)
                .map(|(&covered, bound)| {
                    if covered {
                        let o = outs.next().expect("region output");
                        if !literal(o) {
                            return o.clone();
                        }
                    }
                    loop {
                        dummy.push('_');
                        if !names.contains(&dummy) {
                            break;
                        }
                    }
                    ranges.insert(dummy.clone(), crate::types::RangeSpec::Interval(bound));
                    dummy.clone()
                })
                .collect(),
        );
        Ok(Arc::new(n))
    }

    /// An array `faq` over the lane box: its outputs along the lane sets
    /// (each over the whole set) become the one lane output, the others
    /// and every contracted range unchanged.
    fn lane_array_faq(
        &mut self,
        f: &ExpressionNode,
        lane_set: &dyn Fn(usize) -> Option<String>,
    ) -> RResult<Expr> {
        if !lane_faq_fields_ok(f) {
            return self.refuse(format!("reads an array faq that {LANE_FAQ_FIELDS_REFUSAL}"));
        }
        let outs = f.output_idx.clone().unwrap_or_default();
        let ranges = f.ranges.clone().unwrap_or_default();
        if faq_reverse_window_axis(f).is_some_and(|axis| lane_set(axis).is_some()) {
            return self.refuse("has a reverse-window filter along a lane set");
        }
        // A referenced scan also reads the caller's lane as a subscript.
        // Its local output binder must be distinct from that parameter.
        let local_lane = self.frame.as_ref().map(|_| {
            let expr = Expr::operator(f.clone());
            let mut names = free_names(&expr, Binders::SCOPE);
            collect_binders(&expr, Binders::SCOPE, &mut names);
            let mut local = format!("{}_scan", self.lane);
            while names.contains(&local) {
                local.push('_');
            }
            local
        });
        let lane = local_lane.as_deref().unwrap_or(self.lane);
        let mut sc = LScope::default();
        let mut new_outs = vec![lane.to_string()];
        let mut new_ranges = indexmap::IndexMap::new();
        new_ranges.insert(
            lane.to_string(),
            crate::types::RangeSpec::Interval([1, self.capacity]),
        );
        for (d, o) in outs.iter().enumerate() {
            let Some(r) = ranges.get(o) else {
                return self.refuse("holds a faq region value with an unranged output");
            };
            match lane_set(d) {
                Some(set) => {
                    if !self.whole_lane_range(r, &set) {
                        return self.refuse(format_args!(
                            "holds a faq region value whose axis `{o}` does not run over the \
                             whole lane set `{set}`"
                        ));
                    }
                    sc.lane_syms.push((o.clone(), set));
                }
                None => {
                    sc.bind_inner(o, self.range_bounds(r));
                    new_outs.push(o.clone());
                    new_ranges.insert(o.clone(), r.clone());
                }
            }
        }
        for (k, r) in &ranges {
            if !outs.contains(k) {
                sc.bind_inner(k, self.range_bounds(r));
                new_ranges.insert(k.clone(), r.clone());
            }
        }
        let mut n = f.clone();
        let mut body_sc = sc.clone();
        body_sc.guarded |= f.filter.is_some()
            || (ranges.values()).any(|r| self.range_bounds(r).is_none_or(|(lo, hi)| lo > hi));
        let mut walk = |expr: &Expr, sc: &LScope| -> RResult<Box<Expr>> {
            let rewritten = self.expr(expr, sc)?;
            let rewritten = match &local_lane {
                Some(local) => {
                    crate::binders::rename_free_names(&rewritten, Binders::SCOPE, &|name| {
                        (name == self.lane).then(|| local.clone())
                    })
                }
                None => rewritten,
            };
            Ok(Box::new(rewritten))
        };
        if let Some(b) = f.expr.as_deref() {
            n.expr = Some(walk(b, &body_sc)?);
        }
        if let Some(flt) = f.filter.as_deref() {
            n.filter = Some(walk(flt, &sc)?);
        }
        n.output_idx = Some(new_outs);
        n.ranges = Some(new_ranges.into_iter().collect());
        Ok(Expr::operator(n))
    }

    /// Keep a wholesale reverse scan over an inner axis as an array so
    /// native lowering can reuse each suffix as it sweeps the axis.
    fn lane_reverse_scan(
        &mut self,
        var: &str,
        body: &Expr,
        output_ranges: &[(i64, i64)],
        lane_set: &dyn Fn(usize) -> Option<String>,
    ) -> Option<RResult<AlgebraicRule>> {
        let Expr::Operator(f) = body else {
            return None;
        };
        if f.op != "faq" {
            return None;
        }
        let outputs = f.output_idx.as_deref()?;
        let axis = faq_reverse_window_axis(f)?;
        if lane_set(axis).is_some() {
            return None;
        }
        let (contract, range) = f
            .ranges
            .as_ref()?
            .iter()
            .find(|(k, _)| !outputs.contains(k))?;
        let term = f.expr.as_deref()?;
        let (scan, (c_lo, c_hi)) = detect_offset_prefix_scan(
            outputs,
            std::slice::from_ref(contract),
            Some(&[self.range_bounds(range)?]),
            term,
            f.filter.as_deref(),
        )?;
        let &(lo, hi) = output_ranges.get(scan.axis)?;
        let mut f = ExpressionNode::clone(f);
        if (lo, hi) != (c_lo, c_hi) {
            // Offset lowering needs at least one admitted term.
            if c_lo > c_hi || c_hi < lo || (!scan.inclusive && c_hi == lo) {
                return None;
            }
        } else if !scan.inclusive {
            // No suffix admits the low endpoint. Keep its term unevaluated,
            // as in the scalar filtered fold, even though Scan takes a full box.
            let reduce =
                crate::faq::effective_reduce_kind(f.semiring.as_deref(), f.reduce.as_deref())
                    .ok()?;
            let keep = op_node(
                ">",
                vec![Expr::Variable(contract.clone()), Expr::Integer(c_lo)],
            );
            f.expr = Some(Box::new(op_node(
                "ifelse",
                vec![keep, term.clone(), Expr::Number(reduce.identity())],
            )));
        }
        Some(
            self.lane_array_faq(&f, lane_set)
                .map(|body| AlgebraicRule::Scalar {
                    var: var.to_string(),
                    body: Arc::new(body),
                    declared_shape: None,
                    data_shaped: None,
                }),
        )
    }

    /// Whether the range `r` runs over the whole lane set `set`: `from` it,
    /// or `[1, n]`.
    fn whole_lane_range(&self, r: &crate::types::RangeSpec, set: &str) -> bool {
        let n = self.sizes.get(set).copied().unwrap_or(-1);
        match r {
            crate::types::RangeSpec::IndexSetRef { from, of: None } => from == set,
            crate::types::RangeSpec::Interval([lo, hi]) => *lo == 1 && *hi == n,
            _ => false,
        }
    }

    /// `index(faq{output_idx o, ranges, expr}, s…)` at the lane's own cell:
    /// the array `faq` read where every subscript `s_d` is a lane symbol of
    /// a set the output axis `o_d` runs over whole, or one of the rule's
    /// own non-lane loop symbols over the range `o_d` runs over (from 1).
    /// That is the `faq`'s body with each `o_d` bound to the lane's cell
    /// along that set, or to the loop symbol: see [`Self::faq_at`]. The
    /// planner's whole-array right-hand sides `D(x) = faq{…}` arrive here,
    /// lowered to `index(faq{…}, loops…)`.
    fn faq_read(
        &mut self,
        node: &Arc<ExpressionNode>,
        f: &Arc<ExpressionNode>,
        sc: &LScope,
    ) -> RResult<Expr> {
        let subs = &node.args[1..];
        let outs = f.output_idx.as_deref().unwrap_or_default();
        if subs.len() != outs.len() {
            return self.refuse("reads an array faq at the wrong rank");
        }
        let ranges = f.ranges.clone().unwrap_or_default();
        let mut binds = Vec::with_capacity(outs.len());
        for (o, s) in outs.iter().zip(subs) {
            let range = ranges.get(o).and_then(|r| self.range_bounds(r));
            // A literal, including an enclosing FAQ's fixed output index,
            // reads that element of an output axis that runs from 1.
            if let Some(c) = sc.literal_index(s) {
                match range {
                    Some((1, hi)) if (1..=hi).contains(&c) => {
                        binds.push((o.clone(), OutBind::At(Expr::Integer(c))));
                        continue;
                    }
                    _ => {
                        return self.refuse(format_args!(
                            "reads an array faq at the element {c} outside its axis `{o}`"
                        ));
                    }
                }
            }
            let Expr::Variable(x) = s else {
                return self.refuse("reads an array faq off the lane's own cell");
            };
            if let Some(set) = sc.lane_set(x) {
                if !ranges.get(o).is_some_and(|r| self.whole_lane_range(r, set)) {
                    return self.refuse(format_args!(
                        "reads an array faq whose axis `{o}` does not run over the whole lane \
                         set `{set}`"
                    ));
                }
                binds.push((o.clone(), OutBind::Lane(set.to_string())));
                continue;
            }
            let Some((y, (lo, hi))) = sc.inner_extent(x) else {
                return self.refuse("reads an array faq off the lane's own cell");
            };
            if lo != 1 || range != Some((1, hi)) {
                return self.refuse(format_args!(
                    "reads an array faq whose axis `{o}` does not run over the range {lo}..{hi} \
                     of its subscript `{x}`"
                ));
            }
            binds.push((o.clone(), OutBind::At(Expr::Variable(y))));
        }
        // Keep a scan's output box through an element call. Turning the
        // output index into a scalar binding would repeat the whole fold.
        if self.frame.is_some()
            && let Some((contract, range)) = ranges.iter().find(|(name, _)| !outs.contains(name))
            && ranges.len() == outs.len() + 1
            && let Some(bounds) = self.range_bounds(range)
            && let Some(term) = f.expr.as_deref()
            && let Some((scan, _)) = detect_offset_prefix_scan(
                outs,
                std::slice::from_ref(contract),
                Some(&[bounds]),
                term,
                f.filter.as_deref(),
            )
            && !scan.reverse
            && matches!(&binds[scan.axis].1, OutBind::At(Expr::Variable(_)))
            && binds
                .iter()
                .all(|(_, b)| !matches!(b, OutBind::At(Expr::Integer(_))))
        {
            let lane_set = |d: usize| match &binds[d].1 {
                OutBind::Lane(set) => Some(set.clone()),
                OutBind::At(_) => None,
            };
            let mut f = f.as_ref().clone();
            if !scan.inclusive && self.range_bounds(&ranges[&outs[scan.axis]]) == Some(bounds) {
                // No strict prefix reads the final term in a same-range scan.
                let reduce =
                    crate::faq::effective_reduce_kind(f.semiring.as_deref(), f.reduce.as_deref())
                        .map_err(|e| refused(format!("lane: {e}")))?;
                let keep = op_node(
                    "<",
                    vec![Expr::Variable(contract.clone()), Expr::Integer(bounds.1)],
                );
                f.expr = Some(Box::new(op_node(
                    "ifelse",
                    vec![keep, term.clone(), Expr::Number(reduce.identity())],
                )));
            }
            let array = self.lane_array_faq(&f, &lane_set)?;
            let args = std::iter::once(array)
                .chain(std::iter::once(Expr::Variable(self.lane.to_string())))
                .chain(binds.into_iter().filter_map(|(_, b)| match b {
                    OutBind::At(s) => Some(s),
                    OutBind::Lane(_) => None,
                }))
                .collect();
            return Ok(op_node("index", args));
        }
        self.faq_at(f, binds, sc)
    }

    /// The value of the array `faq` `f` at one element: its body with each
    /// output index bound as `binds` says (an output index along a lane set
    /// to the lane's cell, any other to an expression over the enclosing
    /// symbols), rewritten in that scope. Any other range of the `faq` (a
    /// contraction) stays a scalar `faq` over it, with the `faq`'s filter;
    /// with no contraction, a filter selects the body where it holds and
    /// the reduction's identity elsewhere, as the array `faq`'s element is.
    /// The node's scoped fields must pass [`lane_faq_fields_ok`].
    fn faq_at(
        &mut self,
        f: &ExpressionNode,
        binds: Vec<(String, OutBind)>,
        sc: &LScope,
    ) -> RResult<Expr> {
        if !lane_faq_fields_ok(f) {
            return self.refuse(format!("reads an array faq that {LANE_FAQ_FIELDS_REFUSAL}"));
        }
        let Some(body) = f.expr.as_deref() else {
            return self.refuse("reads an array faq with no body");
        };
        let ranges = f.ranges.clone().unwrap_or_default();
        let outs: Vec<&String> = binds.iter().map(|(o, _)| o).collect();
        let mut contracted: HashMap<String, crate::types::RangeSpec> = ranges
            .into_iter()
            .filter(|(k, _)| !outs.contains(&k))
            .collect();
        // A reverse window (esm-spec §4.3.1) folds from the top of its one
        // contracted range, which a scalar fold, ascending, would not
        // reproduce the bits of. Read along the reflected index instead,
        // `c = lo + hi - c'`, it folds the same terms from the top.
        let reflected = if faq_reverse_window_axis(f).is_some() {
            let Some(r) = self.reflect_window(f, body, &contracted, &outs) else {
                return self.refuse("scalarizes a reverse-window filter");
            };
            contracted = r.2;
            Some((r.0, r.1))
        } else {
            None
        };
        let (body, filter) = match &reflected {
            Some((b, flt)) => (b, Some(flt)),
            None => (body, f.filter.as_deref()),
        };
        for r in contracted.values() {
            let parents = match r {
                crate::types::RangeSpec::IndexSetRef { of: Some(of), .. }
                | crate::types::RangeSpec::RaggedDyn { of, .. } => of.as_slice(),
                _ => &[],
            };
            if parents.iter().any(|p| outs.contains(&p)) {
                return self.refuse(
                    "reads an array faq whose contraction runs over a set of one of its output \
                     indices",
                );
            }
        }
        let mut inner = sc.clone();
        let bound: Vec<&String> = outs.iter().copied().chain(contracted.keys()).collect();
        inner.unbind(&bound);
        let keys: Vec<&String> = contracted.keys().collect();
        let fresh: Vec<&Expr> = binds
            .iter()
            .filter_map(|(_, b)| match b {
                OutBind::At(e) => Some(e),
                OutBind::Lane(_) => None,
            })
            .collect();
        let captured = inner.captured(&keys).is_some()
            || fresh
                .iter()
                .any(|e| mentions(e, &mut |x| keys.iter().any(|k| *k == x)));
        if captured {
            return self
                .refuse("reads an array faq whose contraction rebinds one of its subscripts");
        }
        for (o, b) in binds {
            match b {
                OutBind::Lane(set) => inner.lane_syms.push((o, set)),
                OutBind::At(e) => inner.alias.push((o, e)),
            }
        }
        for (name, range) in &contracted {
            inner.bind_inner(name, self.range_bounds(range));
        }
        let mut value = inner.clone();
        value.guarded |= filter.is_some()
            || (contracted.values()).any(|r| self.range_bounds(r).is_none_or(|(lo, hi)| lo > hi));
        let new_body = self.expr(body, &value)?;
        if contracted.is_empty() {
            let Some(flt) = filter else {
                return Ok(new_body);
            };
            // The element where the filter holds, else the reduction's
            // identity, as the whole-domain program selects it.
            let Ok(oplus) =
                crate::faq::effective_reduce_kind(f.semiring.as_deref(), f.reduce.as_deref())
            else {
                return self.refuse("reads an array faq with an unknown reduction");
            };
            let flt = self.expr(flt, &inner)?;
            return Ok(Expr::operator(ExpressionNode {
                op: "ifelse".to_string(),
                args: vec![flt, new_body, Expr::Number(oplus.identity())],
                ..Default::default()
            }));
        }
        let mut n = ExpressionNode::clone(f);
        n.output_idx = Some(Vec::new());
        n.ranges = Some(contracted);
        n.expr = Some(Box::new(new_body));
        if let Some(flt) = filter {
            n.filter = Some(Box::new(self.expr(flt, &inner)?));
        }
        Ok(Expr::operator(n))
    }

    /// The reverse-window array `faq` `f` (body `body`, contracted ranges
    /// `contracted`, output names `outs`) read along its reflected
    /// contracted index: its one contracted name `c` over `[lo, hi]`
    /// becomes a fresh `c'` over the same range, read as `lo + hi - c'` in
    /// the body and the filter, so an ascending fold over `c'` visits the
    /// terms from the top, as the whole-domain program's reverse scan folds
    /// them. `None` when the range has no bounds.
    fn reflect_window(
        &self,
        f: &ExpressionNode,
        body: &Expr,
        contracted: &HashMap<String, crate::types::RangeSpec>,
        outs: &[&String],
    ) -> Option<(Expr, Expr, HashMap<String, crate::types::RangeSpec>)> {
        let [(c, r)] = contracted.iter().collect::<Vec<_>>()[..] else {
            return None;
        };
        let (lo, hi) = self.range_bounds(r)?;
        let filter = f.filter.as_deref()?;
        let mut names: HashSet<String> = free_names(body, Binders::SCOPE);
        names.extend(free_names(filter, Binders::SCOPE));
        collect_binders(body, Binders::SCOPE, &mut names);
        collect_binders(filter, Binders::SCOPE, &mut names);
        let mut fresh = format!("{c}__desc");
        while names.contains(&fresh) || outs.iter().any(|o| **o == fresh) {
            fresh.push('_');
        }
        let at = op_node(
            "-",
            vec![Expr::Integer(lo + hi), Expr::Variable(fresh.clone())],
        );
        let sub: HashMap<String, Expr> = [(c.clone(), at)].into_iter().collect();
        let mut ranges = HashMap::new();
        ranges.insert(fresh, r.clone());
        Some((
            crate::substitute::substitute(body, &sub),
            crate::substitute::substitute(filter, &sub),
            ranges,
        ))
    }

    /// The `[lo, hi]` an output or contraction range runs over, when it is
    /// a unit-step interval or a whole interval index set.
    fn range_bounds(&self, r: &crate::types::RangeSpec) -> Option<(i64, i64)> {
        match r {
            crate::types::RangeSpec::Interval([lo, hi]) => Some((*lo, *hi)),
            crate::types::RangeSpec::IndexSetRef { from, of: None } => {
                self.sizes.get(from).map(|&n| (1, n))
            }
            _ => None,
        }
    }
}

fn read_mentions_lane(e: &Expr) -> bool {
    mentions(e, &mut |x| x.starts_with("__cell_"))
}

struct Rewritten {
    rhs: Vec<RhsRule>,
    observed: Vec<AlgebraicRule>,
    gathers: Vec<Expr>,
    /// The bounds of the hoisted reads whose values are known.
    input_ranges: Vec<(usize, (f64, f64))>,
    lane: String,
    /// The lane definitions the rewritten references name.
    defs: Vec<(String, Vec<String>, Expr)>,
    /// The state-free observeds of `t` a per-lane-times rewrite found no
    /// lane form for, and why: the rewrite is to be run again with them
    /// whole-domain ([`Timing::new`]).
    fallen: Vec<(String, String)>,
}

/// Which observeds a rewrite computes per lane, and how it reads `t`.
struct Timing {
    /// A rewrite for lanes each at its own time (U19).
    timed: bool,
    /// The states and the observeds that become lane blocks.
    lane_vars: HashSet<String>,
    /// The 0-d values held once per lane: the 0-d observeds computed per
    /// lane, and, for `cells` lanes over no index set, the 0-d states.
    lane_scalars: HashSet<String>,
    /// The observeds a lane computes for itself.
    dependent: HashSet<String>,
    /// The observeds that depend on a state.
    state: HashSet<String>,
}

impl Timing {
    /// The one-time rewrite (`timed` false: every lane at the call's `t`)
    /// computes per lane the observeds that depend on a state; the
    /// per-lane-times rewrite also those that depend on `t`, 0-d ones
    /// included, except the state-free ones in `whole`, which stay
    /// whole-domain. `observed` is the program's observed rules in their
    /// lane forms ([`lane_forms`]). With `scalar_lanes` (`cells` lanes over
    /// no index set: a lane is the whole of a 0-d model) every 0-d state,
    /// and every 0-d observed that depends on one, is one value per lane in
    /// either rewrite.
    fn new(
        compiled: &ProgramModel,
        observed: &[AlgebraicRule],
        axes: &HashMap<String, Vec<Option<String>>>,
        timed: bool,
        scalar_lanes: bool,
        broadcast: &HashSet<String>,
        whole: &HashSet<String>,
    ) -> Self {
        let state = super::tile::state_dependent(compiled);
        let mut dependent = if timed {
            lane_dependent(compiled)
        } else {
            state.clone()
        };
        dependent.retain(|v| !whole.contains(v));
        let mut lane_vars: HashSet<String> = compiled.var_shapes.keys().cloned().collect();
        let mut lane_scalars: HashSet<String> = if scalar_lanes {
            compiled
                .var_shapes
                .iter()
                .filter(|(_, vs)| vs.shape.is_empty())
                .map(|(name, _)| name.clone())
                .collect()
        } else {
            broadcast.clone()
        };
        for rule in observed {
            // A 0-d observed of a lane scalar is one value per lane too.
            if let AlgebraicRule::Scalar { var, body, .. } = rule
                && !broadcast.is_empty()
                && axes.get(var).is_none_or(Vec::is_empty)
                && crate::expression::free_variables(body)
                    .iter()
                    .any(|x| lane_scalars.contains(x))
            {
                lane_scalars.insert(var.clone());
                continue;
            }
            match rule {
                AlgebraicRule::ArrayLoop { var, .. } | AlgebraicRule::Recurrence { var, .. }
                    if dependent.contains(var) =>
                {
                    lane_vars.insert(var.clone());
                }
                // An array observed assembled by a makearray (see
                // `Rewriter::lane_makearray`).
                AlgebraicRule::Scalar { var, body, .. }
                    if dependent.contains(var)
                        && axes.get(var).is_some_and(|a| !a.is_empty())
                        && matches!(&**body, Expr::Operator(m) if m.op == "makearray") =>
                {
                    lane_vars.insert(var.clone());
                }
                AlgebraicRule::Scalar { var, .. }
                    if (timed || scalar_lanes)
                        && dependent.contains(var)
                        && axes.get(var).is_none_or(Vec::is_empty) =>
                {
                    lane_scalars.insert(var.clone());
                }
                _ => {}
            }
        }
        Timing {
            timed,
            lane_vars,
            lane_scalars,
            dependent,
            state,
        }
    }
}

/// The program's observed rules in their lane forms: a wholesale array
/// observed of `t` or of a state, `x = faq{output_idx…}` (a rule the
/// compiler keeps whole, the `faq` its body), becomes the loop over its
/// output that reads the `faq` at the loop's symbols, `x[o…] =
/// index(faq{…}, o…)`, which the rewrite reads at the lane's cell (an array
/// `faq` read, API_SPEC §5.8). Every other rule is unchanged.
fn lane_forms(
    compiled: &ProgramModel,
    dependent: &HashSet<String>,
    axes: &HashMap<String, Vec<Option<String>>>,
    sizes: &HashMap<String, i64>,
) -> Vec<AlgebraicRule> {
    compiled
        .observed_rules
        .iter()
        .map(|rule| match rule {
            AlgebraicRule::Scalar { var, body, .. } if dependent.contains(var) => {
                wholesale_loop(var, body, axes, sizes)
                    .or_else(|| elementwise_loop(var, body, axes, sizes, &compiled.operators))
                    .unwrap_or_else(|| rule.clone())
            }
            _ => rule.clone(),
        })
        .collect()
}

/// `var = e`, `e` elementwise over arrays aligned by index-set name (esm-spec
/// §4.3.4: `x = 5e-7 * n`), as the loop `var[o…] = e[o…]`: each bare array
/// operand read at the loop symbols of its own sets. `None` when `e` holds
/// anything but elementwise operators, scalars, arrays whose sets are each one
/// of `var`'s and arrays written in place, or `var`'s sets do not all span
/// their index sets. An array written in place (a `faq`, a `makearray`, a
/// reference to an operator that is one) of `var`'s rank is read in `var`'s
/// axis order; a `faq` that names its sets, by those.
fn elementwise_loop(
    var: &str,
    body: &Expr,
    axes: &HashMap<String, Vec<Option<String>>>,
    sizes: &HashMap<String, i64>,
    ops: &Instances,
) -> Option<AlgebraicRule> {
    // A `faq` or a `makearray` keeps its array form ([`wholesale_loop`],
    // [`Rewriter::lane_makearray`]), unless a region is a reference.
    if let Expr::Operator(n) = body
        && (is_array_faq(n)
            || n.op == "makearray"
                && !n.values.iter().flatten().any(
                    |v| matches!(v, Expr::Operator(r) if r.op == APPLY_OP && array_in_place(v, ops)),
                ))
    {
        return None;
    }
    let var_axes = axes.get(var).filter(|a| !a.is_empty())?;
    let sets: Vec<&str> = var_axes
        .iter()
        .map(|a| a.as_deref())
        .collect::<Option<_>>()?;
    let output_ranges: Vec<(i64, i64)> = sets
        .iter()
        .map(|s| sizes.get(*s).map(|&n| (1, n)))
        .collect::<Option<_>>()?;
    let loops: Vec<String> = (0..sets.len()).map(|d| format!("__whole{d}")).collect();
    fn at(
        e: &Expr,
        sets: &[&str],
        loops: &[String],
        axes: &HashMap<String, Vec<Option<String>>>,
        sizes: &HashMap<String, i64>,
        ops: &Instances,
    ) -> Option<Expr> {
        let elementwise =
            |n: &ExpressionNode| n.op != "broadcast" && crate::op_registry::is_elementwise_node(n);
        match e {
            Expr::Number(_) | Expr::Integer(_) => Some(e.clone()),
            Expr::Variable(v) => match axes.get(v).filter(|a| !a.is_empty()) {
                None => Some(e.clone()),
                // Over the result's own sets in their order, one of which it
                // may have twice.
                Some(a)
                    if a.iter()
                        .map(Option::as_deref)
                        .eq(sets.iter().map(|s| Some(*s))) =>
                {
                    let at = loops.iter().map(|l| Expr::Variable(l.clone()));
                    Some(op_node(
                        "index",
                        std::iter::once(e.clone()).chain(at).collect(),
                    ))
                }
                Some(a) => {
                    // A set the result has twice names no one axis of it.
                    if (a.iter())
                        .any(|x| sets.iter().filter(|s| Some(**s) == x.as_deref()).count() > 1)
                    {
                        return None;
                    }
                    let mut args = vec![e.clone()];
                    for set in a {
                        let d = sets.iter().position(|s| Some(*s) == set.as_deref())?;
                        args.push(Expr::Variable(loops[d].clone()));
                    }
                    Some(op_node("index", args))
                }
            },
            // A scalar literal with a unit.
            Expr::Operator(n)
                if n.op == "const"
                    && n.args.is_empty()
                    && n.value.as_ref().is_some_and(|v| v.is_number()) =>
            {
                Some(e.clone())
            }
            Expr::Operator(n) if !elementwise(n) && array_in_place(e, ops) => {
                // §4.3.4: an operand that names its axes aligns by name, any
                // other by position from the left.
                let own = array_axes(e, Some(e), sizes, ops)?;
                let at: Vec<usize> = if own.iter().all(|(set, _)| set.is_some()) {
                    own.iter()
                        .map(|(set, _)| sets.iter().position(|s| Some(*s) == set.as_deref()))
                        .collect::<Option<_>>()?
                } else {
                    let fits = own.len() <= sets.len()
                        && own.iter().zip(sets).all(|((set, n), s)| {
                            sizes.get(*s) == Some(n) && set.as_deref().is_none_or(|set| set == *s)
                        });
                    fits.then(|| (0..own.len()).collect())?
                };
                let at = at.into_iter().map(|d| Expr::Variable(loops[d].clone()));
                Some(op_node(
                    "index",
                    std::iter::once(e.clone()).chain(at).collect(),
                ))
            }
            Expr::Operator(n) if elementwise(n) => {
                let mut ok = true;
                let out = n.map_children(&mut |c| {
                    at(c, sets, loops, axes, sizes, ops).unwrap_or_else(|| {
                        ok = false;
                        c.clone()
                    })
                });
                ok.then(|| Expr::operator(out))
            }
            _ => None,
        }
    }
    let body = at(body, &sets, &loops, axes, sizes, ops)?;
    Some(AlgebraicRule::ArrayLoop {
        var: var.to_string(),
        output_idx_names: loops,
        output_ranges,
        body: std::sync::Arc::new(body),
    })
}

fn is_array_faq(n: &ExpressionNode) -> bool {
    n.op == "faq" && n.output_idx.as_ref().is_some_and(|o| !o.is_empty())
}

/// Whether an output index of a `faq` is a literal: it names no range (the
/// wire's integer `1`).
fn is_literal_output(o: &str, ranges: &HashMap<String, crate::types::RangeSpec>) -> bool {
    !ranges.contains_key(o) && o.parse::<i64>().is_ok()
}

/// The rank of an array written in place, `None` for any other expression: an
/// array `faq`, a `makearray`, a reference to a definition whose body is one,
/// or an elementwise operation on one. A definition whose body is an operation
/// on its parameters alone is not known to be an array here.
fn array_rank(e: &Expr, ops: &Instances) -> Option<usize> {
    fn rank(e: &Expr, ops: &Instances, depth: usize) -> Option<usize> {
        let Expr::Operator(n) = e else {
            return None;
        };
        if is_array_faq(n) {
            return n.output_idx.as_ref().map(Vec::len);
        }
        match n.op.as_str() {
            "makearray" => n.regions.as_ref()?.first().map(Vec::len),
            APPLY_OP if depth < MAX_LANE_REFERENCE_DEPTH => {
                rank(&ops.instance_of_node(n).ok()?.body, ops, depth + 1)
            }
            _ if crate::op_registry::is_elementwise_node(n) => {
                n.args.iter().find_map(|a| rank(a, ops, depth))
            }
            _ => None,
        }
    }
    rank(e, ops, 0)
}

/// Gather bases and subscripts can themselves reference definitions.
fn bound_element_shape(
    sizes: &HashMap<String, i64>,
    ops: &Instances,
    body: &Expr,
    depth: usize,
    param_shape: &impl Fn(&str) -> Option<DimU>,
) -> Option<DimU> {
    let plan = element_plan(sizes, ops, body, depth, &|operand| {
        crate::simulate_array::index_cell::leaf_shape(operand, param_shape, None, &|arg| {
            bound_element_shape(sizes, ops, arg, depth, param_shape)
        })
    })?;
    Some(plan.extents().into())
}

/// Resolve a definition's parameters in the caller's scope so that
/// bare arrays participate in the same broadcast as in-place arrays.
fn element_plan<'a>(
    sizes: &HashMap<String, i64>,
    ops: &Instances,
    e: &'a Expr,
    depth: usize,
    shape_of: &dyn Fn(&Expr) -> Option<DimU>,
) -> Option<ElementwiseCell<'a>> {
    ElementwiseCell::with_leaf_shape(e, &|leaf| {
        if let Expr::Operator(n) = leaf
            && n.op == APPLY_OP
        {
            if depth >= MAX_LANE_REFERENCE_DEPTH {
                return None;
            }
            let inst = ops.instance_of_node(n).ok()?;
            let call = reference_node(n)?;
            // Once per parameter: a body may read one any number of times.
            let bound = std::cell::RefCell::new(HashMap::<String, Option<DimU>>::new());
            let param_shape = |param: &str| {
                if let Some(shape) = bound.borrow().get(param) {
                    return shape.clone();
                }
                let shape = call
                    .binding(param)
                    .and_then(|b| element_plan(sizes, ops, b, depth, shape_of))
                    .map(|plan| plan.extents().into());
                bound.borrow_mut().insert(param.to_string(), shape.clone());
                shape
            };
            // An operand whose shape is not known here leaves the extents to
            // the arrays written in place, below.
            if let Some(shape) =
                bound_element_shape(sizes, ops, &inst.body, depth + 1, &param_shape)
            {
                return Some(shape);
            }
        }
        if array_in_place(leaf, ops) {
            return array_axes(leaf, None, sizes, ops)?
                .into_iter()
                .map(|(_, size)| usize::try_from(size).ok())
                .collect();
        }
        shape_of(leaf)
    })
}

/// The axes of an array written in place ([`array_in_place`]) as an operand of
/// an elementwise operator: the index set each names (§4.3.4: a `faq` output
/// over `{"from": set}`, through references) and its extent. `None` when the
/// array does not start at 1 on each axis, or its own operands differ.
/// To recover axis names, pass `authored` as the expression before the build
/// passes replace names with extents. A bounds check needs only extents.
fn array_axes(
    e: &Expr,
    authored: Option<&Expr>,
    sizes: &HashMap<String, i64>,
    ops: &Instances,
) -> Option<Vec<(Option<String>, i64)>> {
    use crate::types::RangeSpec;
    let (Expr::Operator(n), Expr::Operator(a)) = (e, authored.unwrap_or(e)) else {
        return None;
    };
    if n.op != a.op {
        return None;
    }
    if is_array_faq(n) {
        let ranges = n.ranges.as_ref()?;
        let named = authored.and(a.ranges.as_ref());
        return n
            .output_idx
            .iter()
            .flatten()
            .map(|o| {
                let extent = match ranges.get(o)? {
                    RangeSpec::IndexSetRef { from, of: None } => *sizes.get(from)?,
                    RangeSpec::Interval([1, n]) => *n,
                    _ => return None,
                };
                let set = match named.and_then(|ranges| ranges.get(o)) {
                    Some(RangeSpec::IndexSetRef { from, of: None }) => Some(from.clone()),
                    _ => None,
                };
                Some((set, extent))
            })
            .collect();
    }
    match n.op.as_str() {
        "makearray" => Some(
            crate::types::makearray_extent(n.regions.as_ref()?)
                .ok()?
                .into_iter()
                .map(|n| (None, n))
                .collect(),
        ),
        // The depth is bounded by `array_rank`, asked first.
        APPLY_OP => {
            let instance = ops.instance_of_node(n).ok()?;
            let definition = &instance.definition;
            let mut own = array_axes(
                &instance.body,
                authored.and(definition.body.as_ref()),
                sizes,
                ops,
            )?;
            // A set the caller names through a parameter.
            for (set, _) in &mut own {
                if let Some(param) = set.as_ref().filter(|s| definition.params.contains(s)) {
                    let Some(Expr::Variable(given)) = a.bindings.as_ref()?.get(param) else {
                        return None;
                    };
                    *set = Some(given.clone());
                }
            }
            Some(own)
        }
        _ => {
            let arrays = n.args.iter().zip(&a.args);
            let arrays = arrays.filter(|(e, _)| array_in_place(e, ops));
            let mut each = arrays.map(|(e, a)| array_axes(e, authored.map(|_| a), sizes, ops));
            let first = each.next()??;
            each.all(|a| a.as_ref() == Some(&first)).then_some(first)
        }
    }
}

fn array_in_place(e: &Expr, ops: &Instances) -> bool {
    array_rank(e, ops).is_some()
}

/// The names the subscripts of an element of `inst` take as parameters of its
/// lane definition, by position: none that the body or its parameters use.
fn element_params(inst: &CallInstance) -> impl Fn(usize) -> String + use<> {
    let mut stem = "__at".to_string();
    let used = |stem: &str| {
        let hit = |n: &String| n.starts_with(stem);
        inst.definition.params.iter().any(hit) || inst.binders().iter().any(hit)
    };
    while used(&stem) {
        stem.push('_');
    }
    move |d| format!("{stem}{d}")
}

/// The index set each output axis of the array `faq` `body` runs over: the
/// set a range is `from`; for a range `[1, n]`, the one set of length `n`
/// the body reads the output index along (as a subscript of a variable
/// whose axes are known), in the bodies of the operators it applies too. An
/// axis with no such set stays anonymous without obscuring the named axes.
/// The output indices must be distinct (repeated indices define a diagonal,
/// not an array of that rank).
fn faq_output_sets(
    body: &Expr,
    sizes: &HashMap<String, i64>,
    axes: &HashMap<String, Vec<Option<String>>>,
    ops: &Instances,
) -> Option<Vec<Option<String>>> {
    let mut search = AxisSearch {
        axes,
        ops,
        memo: HashMap::new(),
        #[cfg(test)]
        visits: 0,
    };
    let Expr::Operator(f) = body else {
        return None;
    };
    let outs = f.output_idx.as_deref().filter(|o| !o.is_empty())?;
    let ranges = f.ranges.as_ref()?;
    if f.op != "faq" || outs.iter().collect::<HashSet<_>>().len() != outs.len() {
        return None;
    }
    outs.iter()
        .map(|o| {
            Some(match ranges.get(o)? {
                crate::types::RangeSpec::IndexSetRef { from, of: None } => Some(from.clone()),
                crate::types::RangeSpec::Interval([1, n]) => {
                    let mut read = HashSet::new();
                    if let Some(e) = f.expr.as_deref() {
                        search.subscript_sets(e, o, &mut read);
                    }
                    let sets: HashSet<_> = read
                        .into_iter()
                        .filter_map(|dep| search.resolve(dep))
                        .filter(|s| sizes.get(s) == Some(n))
                        .collect();
                    let mut read = sets.into_iter();
                    match (read.next(), read.next()) {
                        (Some(k), None) => Some(k),
                        _ => None,
                    }
                }
                _ => return None,
            })
        })
        .collect()
}

/// Name the axes of the observeds of a state that are declared over index sets
/// of their own (a derivative's shared factors, over sets named by their
/// lengths). A subscript is a position, so such an axis that the definition
/// reads an array along, over one lane set of its length, is that lane set's:
/// the observed is read and computed at the lane's own cell. `cells` lanes have
/// no other form for it. Columns can hold the whole axis where no state's array
/// is read along it, so there only those count.
///
/// An observed of `t` and no state that `cells` lanes can hold whole this way is
/// named too, so that a call computes it at its cells and not over the domain;
/// `original` takes its own axes, for a reader that needs other cells.
///
/// Returns every array's axes, those of the other observeds of no state named
/// alike: they keep their own in `axes`, as no lane computes them.
fn name_lane_axes<'a>(
    compiled: &ProgramModel,
    shapes: &'a crate::simulate_array::ShapeTable,
    original: &mut HashMap<String, &'a [String]>,
    axes: &mut HashMap<String, Vec<Option<String>>>,
    sets: &[String],
    sizes: &HashMap<String, i64>,
    cells: bool,
) -> HashMap<String, Vec<Option<String>>> {
    let mut per_lane: HashSet<String> = compiled.var_shapes.keys().cloned().collect();
    let mut of_time: HashSet<String> = HashSet::from(["t".to_string()]);
    let mut known = axes.clone();
    if !cells {
        known.retain(|n, _| per_lane.contains(n));
    }
    // Elementwise operands align by the names they are declared with.
    let all = compiled
        .observed_rules
        .iter()
        .map(|r| observed_var(r).to_string());
    let forms = lane_forms(compiled, &all.collect(), axes, sizes);
    for rule in &forms {
        let var = observed_var(rule);
        let body = rule_body(rule);
        let free = crate::expression::free_variables(body);
        let of_state = free.iter().any(|n| per_lane.contains(n));
        let timed = free.iter().any(|n| of_time.contains(n));
        if timed {
            of_time.insert(var.to_string());
        }
        let Some(own) = axes.get(var).filter(|a| !a.is_empty()) else {
            if of_state {
                per_lane.insert(var.to_string());
            }
            continue;
        };
        if !of_state && !cells {
            continue;
        }
        let mut named = own.clone();
        for d in 0..own.len() {
            let Some(n) = own[d]
                .as_ref()
                .filter(|s| !sets.contains(s))
                .and_then(|s| sizes.get(s))
            else {
                continue;
            };
            let mut search = AxisSearch {
                axes: &known,
                ops: &compiled.operators,
                memo: HashMap::new(),
                #[cfg(test)]
                visits: 0,
            };
            let mut read = HashSet::new();
            match rule {
                AlgebraicRule::Scalar { body, .. } => {
                    search.definition_axis_sets(body, d, own.len(), &mut read);
                }
                // The loop that reads an array `faq` whole ([`wholesale_loop`]).
                AlgebraicRule::ArrayLoop { body, .. }
                    if matches!(&**body, Expr::Operator(n) if n.op == "index"
                        && matches!(n.args.first(), Some(Expr::Operator(f)) if is_array_faq(f))) =>
                {
                    search.definition_axis_sets(body, d, own.len(), &mut read);
                }
                AlgebraicRule::ArrayLoop {
                    output_idx_names, ..
                }
                | AlgebraicRule::Recurrence {
                    output_idx_names, ..
                } => {
                    if let Some(o) = output_idx_names.get(d) {
                        search.subscript_sets(body, o, &mut read);
                    }
                }
            }
            let found: HashSet<String> = (read.into_iter())
                .filter_map(|r| search.resolve(r))
                .filter(|s| sets.contains(s) && sizes.get(s) == Some(n))
                .collect();
            let mut found = found.into_iter();
            if let (Some(set), None) = (found.next(), found.next())
                && !named.contains(&Some(set.clone()))
            {
                named[d] = Some(set);
            }
        }
        known.insert(var.to_string(), named.clone());
        if of_state {
            per_lane.insert(var.to_string());
            axes.insert(var.to_string(), named);
        } else if timed
            && named.iter().flatten().filter(|s| sets.contains(s)).count() == named.len()
            && named != *own
            && let Some(table) = shapes.axes(var)
        {
            original.insert(var.to_string(), table);
            axes.insert(var.to_string(), named);
        }
    }
    let mut all = axes.clone();
    all.extend(known);
    all
}

/// Keep array reads symbolic until the caller supplies the array.
#[derive(Clone, PartialEq, Eq, Hash)]
enum AxisRead {
    Set(String),
    Array(String, usize, usize),
}

struct AxisSearch<'a> {
    axes: &'a HashMap<String, Vec<Option<String>>>,
    ops: &'a Instances,
    // Instances retains each instance, so its address is stable throughout the search.
    memo: HashMap<(usize, String), Arc<HashSet<AxisRead>>>,
    #[cfg(test)]
    visits: usize,
}

impl AxisSearch<'_> {
    fn resolve(&self, read: AxisRead) -> Option<String> {
        match read {
            AxisRead::Set(set) => Some(set),
            AxisRead::Array(v, d, _) => self.axes.get(&v)?.get(d)?.clone(),
        }
    }

    /// The index sets `e` reads the loop symbol `o` along: the axis of each
    /// `index(v, …)` subscript that is `o` itself, `v` a variable with known
    /// axes. A nested binder of `o` hides it. A reference that binds `o` itself
    /// to a parameter reads along what its body reads that parameter along.
    fn subscript_sets(&mut self, e: &Expr, o: &str, out: &mut HashSet<AxisRead>) {
        let Expr::Operator(n) = e else {
            return;
        };
        if n.ranges.as_ref().is_some_and(|r| r.contains_key(o)) {
            return;
        }
        if n.op == "index"
            && let Some(base) = n.args.first()
        {
            for (d, s) in n.args[1..].iter().enumerate() {
                if is_variable(s, o) {
                    self.array_axis_sets(base, d, n.args.len() - 1, out);
                }
            }
        }
        if n.op == APPLY_OP
            && let Some(bindings) = &n.bindings
            && let Ok(inst) = self.ops.instance_of_node(n)
        {
            for (param, _) in bindings.iter().filter(|(_, v)| is_variable(v, o)) {
                let key = (Arc::as_ptr(&inst) as usize, param.clone());
                let reads = if let Some(reads) = self.memo.get(&key) {
                    Arc::clone(reads)
                } else {
                    #[cfg(test)]
                    {
                        self.visits += 1;
                    }
                    let mut reads = HashSet::new();
                    self.subscript_sets(&inst.body, param, &mut reads);
                    let reads = Arc::new(reads);
                    self.memo.insert(key, Arc::clone(&reads));
                    reads
                };
                for read in reads.iter() {
                    if let AxisRead::Array(v, d, rank) = read
                        && let Some(given) = bindings.get(v)
                    {
                        self.array_axis_sets(given, *d, *rank, out);
                    } else if let Some(set) = self.resolve(read.clone()) {
                        out.insert(AxisRead::Set(set));
                    }
                }
            }
        }
        n.any_child(&mut |c| {
            self.subscript_sets(c, o, out);
            false
        });
    }

    /// The index sets a definition's right-hand side `body` reads along its axis
    /// `d` of `rank`: those of its loop there, whichever set that is `from`, or
    /// of each region of a `makearray`.
    fn definition_axis_sets(
        &mut self,
        body: &Expr,
        d: usize,
        rank: usize,
        out: &mut HashSet<AxisRead>,
    ) {
        let array = match body {
            Expr::Operator(n) if n.op == "index" => n.args.first().unwrap_or(body),
            _ => body,
        };
        match array {
            Expr::Operator(f) if is_array_faq(f) => {
                let outs = f.output_idx.as_deref().filter(|o| o.len() == rank);
                if let (Some(outs), Some(e)) = (outs, f.expr.as_deref()) {
                    self.subscript_sets(e, &outs[d], out);
                }
            }
            _ => self.array_axis_sets(body, d, rank, out),
        }
    }

    /// The index sets axis `d` of the rank-`rank` array `base` runs along: a
    /// variable's recorded axis; for an array `faq` the set its output index
    /// there runs over, or the sets its body reads that index along; for a
    /// `makearray` those of each region value (an array `faq` region value
    /// carries its region's axes, esm-spec §4.3.2), so an observed assembled
    /// from regions keeps the axes its values read along.
    fn array_axis_sets(&mut self, base: &Expr, d: usize, rank: usize, out: &mut HashSet<AxisRead>) {
        match base {
            Expr::Variable(v) => {
                out.insert(AxisRead::Array(v.clone(), d, rank));
            }
            Expr::Operator(f) if f.op == "faq" => {
                let Some(o) = f
                    .output_idx
                    .as_deref()
                    .filter(|o| o.len() == rank)
                    .map(|o| &o[d])
                else {
                    return;
                };
                match f.ranges.as_ref().and_then(|r| r.get(o)) {
                    Some(crate::types::RangeSpec::IndexSetRef { from, of: None }) => {
                        out.insert(AxisRead::Set(from.clone()));
                    }
                    _ => {
                        if let Some(e) = f.expr.as_deref() {
                            self.subscript_sets(e, o, out);
                        }
                    }
                }
            }
            Expr::Operator(m) if m.op == "makearray" => {
                for v in m.values.iter().flatten() {
                    self.array_axis_sets(v, d, rank, out);
                }
            }
            _ => {}
        }
    }
}

fn is_variable(e: &Expr, name: &str) -> bool {
    matches!(e, Expr::Variable(x) if x == name)
}

/// `var = f`, `f` an array `faq` over the whole of each of `var`'s axes, as
/// the loop `var[o…] = index(f, o…)`; `None` for any other body.
fn wholesale_loop(
    var: &str,
    body: &Expr,
    axes: &HashMap<String, Vec<Option<String>>>,
    sizes: &HashMap<String, i64>,
) -> Option<AlgebraicRule> {
    let Expr::Operator(f) = body else {
        return None;
    };
    let outs = f.output_idx.as_deref()?;
    let var_axes = axes.get(var)?;
    if f.op != "faq" || outs.is_empty() || outs.len() != var_axes.len() {
        return None;
    }
    let ranges = f.ranges.as_ref()?;
    let mut output_ranges = Vec::with_capacity(outs.len());
    for (o, set) in outs.iter().zip(var_axes) {
        let n = match ranges.get(o)? {
            crate::types::RangeSpec::IndexSetRef { from, of: None }
                if set.as_deref() == Some(from.as_str()) =>
            {
                *sizes.get(from)?
            }
            crate::types::RangeSpec::Interval([1, hi]) => *hi,
            _ => return None,
        };
        output_ranges.push((1, n));
    }
    let loops: Vec<String> = (0..outs.len()).map(|d| format!("__whole{d}")).collect();
    let read = Expr::operator(ExpressionNode {
        op: "index".to_string(),
        args: std::iter::once(body.clone())
            .chain(loops.iter().map(|l| Expr::Variable(l.clone())))
            .collect(),
        ..Default::default()
    });
    Some(AlgebraicRule::ArrayLoop {
        var: var.to_string(),
        output_idx_names: loops,
        output_ranges,
        body: std::sync::Arc::new(read),
    })
}

/// A single symbol shared by the lane and gather rules and their references.
/// It must be fresh even inside a nested definition, where a binding can
/// otherwise be captured by one of that definition's loop symbols.
fn fresh_lane_symbol(compiled: &ProgramModel, lane_rules: &[AlgebraicRule]) -> String {
    let mut names = HashSet::new();
    let mut bodies = Vec::new();
    for rule in &compiled.rhs_rules {
        if let RhsRule::ArrayLoop {
            output_idx_names,
            contract_names,
            ..
        } = rule
        {
            names.extend(output_idx_names.iter().chain(contract_names).cloned());
        }
        bodies.extend(rhs_exprs(rule));
    }
    for rule in lane_rules {
        let body = match rule {
            AlgebraicRule::ArrayLoop {
                output_idx_names,
                body,
                ..
            }
            | AlgebraicRule::Recurrence {
                output_idx_names,
                body,
                ..
            } => {
                names.extend(output_idx_names.iter().cloned());
                body
            }
            AlgebraicRule::Scalar { body, .. } => body,
        };
        bodies.push(body.as_ref());
    }
    for (_, def) in compiled.operators.registry().iter() {
        names.extend(def.params.iter().cloned());
        bodies.extend(def.body.as_ref());
    }
    for body in bodies {
        collect_binders(body, Binders::SCOPE, &mut names);
        names.extend(free_names(body, Binders::SCOPE));
    }
    let mut lane = LANE.to_string();
    while names.contains(&lane) {
        lane.push('_');
    }
    lane
}

#[allow(clippy::too_many_arguments)]
fn rewrite(
    compiled: &ProgramModel,
    lane_rules: &[AlgebraicRule],
    axes: &HashMap<String, Vec<Option<String>>>,
    shapes: &crate::simulate_array::ShapeTable,
    timing: &Timing,
    no_hoist: &HashSet<String>,
    own: &HashSet<String>,
    sets: &[String],
    sizes: &HashMap<String, i64>,
    cells: bool,
    capacity: i64,
    off_cell: &mut dyn FnMut(&str, usize),
) -> RResult<Rewritten> {
    let (lane_vars, dependent) = (&timing.lane_vars, &timing.dependent);
    let lane = fresh_lane_symbol(compiled, lane_rules);
    let mut rw = Rewriter {
        axes,
        shapes,
        off_cell,
        lane_vars,
        lane_scalars: &timing.lane_scalars,
        timed: timing.timed,
        no_hoist,
        own,
        sets,
        sizes,
        cells,
        capacity,
        lane: &lane,
        rule: String::new(),
        gathers: Reads::default(),
        ops: &compiled.operators,
        frame: None,
        depth: 0,
        defs: Vec::new(),
        references: HashMap::new(),
        const_scope: &compiled.const_scope,
        checks: Reads::default(),
        may_raise: 0,
        body_reads: BTreeSet::new(),
        region_cells: std::cell::Cell::new(regions::REGION_CELLS_MAX),
        lookups: 0,
        input_ranges: Vec::new(),
    };
    // The lane box of a rule writing `var` over `syms`/`ranges`.
    let lane_box = |rw: &Rewriter,
                    var: &str,
                    syms: &[String],
                    ranges: &[(i64, i64)]|
     -> RResult<(LScope, Vec<String>, Vec<(i64, i64)>)> {
        let var_axes = axes.get(var).cloned().unwrap_or_default();
        if var_axes.len() != syms.len() {
            return rw.refuse(format_args!(
                "writes `{var}` through a reshaped left-hand side"
            ));
        }
        let mut sc = LScope::default();
        let mut out_syms = vec![rw.lane.to_string()];
        let mut out_ranges = vec![(1, capacity)];
        for (d, s) in syms.iter().enumerate() {
            match var_axes[d]
                .as_deref()
                .filter(|set| sets.iter().any(|x| x == set))
            {
                Some(set) => {
                    let n = sizes.get(set).copied().unwrap_or(-1);
                    if ranges[d] != (1, n) {
                        return rw.refuse(format_args!(
                            "writes `{var}` over {}..{} of the lane set `{set}`, not the whole of it",
                            ranges[d].0, ranges[d].1
                        ));
                    }
                    sc.lane_syms.push((s.clone(), set.to_string()));
                }
                None => {
                    if cells {
                        return rw.refuse(format_args!(
                            "writes `{var}` along `{}`, which is not one of the lane's sets",
                            var_axes[d].as_deref().unwrap_or("an unnamed axis")
                        ));
                    }
                    sc.bind_inner(s, Some(ranges[d]));
                    out_syms.push(s.clone());
                    out_ranges.push(ranges[d]);
                }
            }
        }
        Ok((sc, out_syms, out_ranges))
    };
    // The observeds first: a per-lane-times rewrite that finds no lane form
    // for a state-free observed of `t` records it and goes on, and the
    // caller runs it again with that observed whole-domain.
    let mut observed = Vec::new();
    let mut fallen = Vec::new();
    for (rule, lane_rule) in compiled.observed_rules.iter().zip(lane_rules) {
        let var = match rule {
            AlgebraicRule::Scalar { var, .. }
            | AlgebraicRule::ArrayLoop { var, .. }
            | AlgebraicRule::Recurrence { var, .. } => var,
        };
        if !dependent.contains(var) {
            // One of what differs between the lanes is the gather's alone.
            if own.contains(var) {
                continue;
            }
            if let Some(x) = first_own(rule_body(rule), own) {
                rw.rule = var.clone();
                return rw.refuse(format_args!(
                    "depends on the time and has no lane form, so it is computed over the whole \
                     domain once per call, and it reads `{x}`, which differs between the lanes; \
                     share `{x}` between the lanes, or write the observed at the lane's own cell"
                ));
            }
            observed.push(rule.clone());
            continue;
        }
        rw.rule = var.clone();
        let lane = match lane_rule {
            AlgebraicRule::ArrayLoop {
                output_idx_names,
                output_ranges,
                body,
                ..
            } if lane_vars.contains(var) => lane_box(&rw, var, output_idx_names, output_ranges)
                .and_then(|(sc, syms, ranges)| {
                    if let AlgebraicRule::Scalar { body, .. } = rule
                        && let Some(scan) = rw.lane_reverse_scan(var, body, output_ranges, &|d| {
                            sc.lane_set(&output_idx_names[d]).map(str::to_string)
                        })
                    {
                        return scan;
                    }
                    Ok(AlgebraicRule::ArrayLoop {
                        var: var.clone(),
                        output_idx_names: syms,
                        output_ranges: ranges,
                        body: std::sync::Arc::new(rw.expr(body, &sc)?),
                    })
                }),
            // A recurrence folding along an axis that is not a lane set
            // (esm-spec §4.3.1.1): each lane folds its own cells in order, so
            // it is the same sweep over the lane box. Its self-reads are at
            // the lane's own cell along every lane set, which the rewrite
            // checks like any other read. One folding along a lane set reads
            // other cells of that set and keeps no lane form.
            AlgebraicRule::Recurrence {
                output_idx_names,
                output_ranges,
                body,
                axis,
                max_lag,
                lag_proven,
                ..
            } if lane_vars.contains(var) => lane_box(&rw, var, output_idx_names, output_ranges)
                .and_then(|(sc, syms, ranges)| {
                    let fold = &output_idx_names[*axis];
                    let Some(axis) = syms.iter().position(|s| s == fold) else {
                        return rw.refuse(format_args!(
                            "is a recurrence along the lane set of its axis `{fold}`"
                        ));
                    };
                    Ok(AlgebraicRule::Recurrence {
                        var: var.clone(),
                        output_idx_names: syms,
                        output_ranges: ranges,
                        body: std::sync::Arc::new(rw.expr(body, &sc)?),
                        axis,
                        max_lag: *max_lag,
                        lag_proven: *lag_proven,
                    })
                }),
            AlgebraicRule::Scalar { body, .. }
                if !timing.lane_scalars.contains(var)
                    && axes.get(var).is_none_or(Vec::is_empty) =>
            {
                rw.expr(body, &LScope::default()).and_then(|body| {
                    if mentions(&body, &mut |x| x.starts_with("__cell_") || x == rw.lane) {
                        return rw.refuse("is a scalar observed that reads the lane state");
                    }
                    Ok(rule.clone())
                })
            }
            AlgebraicRule::Scalar { body, .. } if timing.lane_scalars.contains(var) => {
                // A scalar observed that depends on a state or on `t` holds
                // one value per lane (U19).
                rw.expr(body, &LScope::default())
                    .map(|body| AlgebraicRule::ArrayLoop {
                        var: var.clone(),
                        output_idx_names: vec![lane.clone()],
                        output_ranges: vec![(1, capacity)],
                        body: std::sync::Arc::new(body),
                    })
            }
            AlgebraicRule::Scalar { body, .. }
                if lane_vars.contains(var) && axes.get(var).is_some_and(|a| !a.is_empty()) =>
            {
                rw.lane_makearray(var, body)
                    .map(|(body, shape)| AlgebraicRule::Scalar {
                        var: var.clone(),
                        body: std::sync::Arc::new(body),
                        declared_shape: Some(shape),
                        data_shaped: None,
                    })
            }
            _ => rw.refuse("is an observed of a state or of `t` with no lane form"),
        };
        match lane {
            Ok(r) => observed.push(r),
            Err(why) if timing.timed && !timing.state.contains(var) => {
                fallen.push((var.clone(), observed_has_no_lane_form(var, &why)));
                observed.push(rule.clone());
            }
            Err(e) => return Err(e),
        }
    }
    let mut rhs = Vec::new();
    for rule in &compiled.rhs_rules {
        // A 0-d state a lane holds (the model's own where the lanes are over no
        // index set): one value per lane, its derivative the loop over the
        // lanes.
        if let RhsRule::Scalar { body, .. } = rule
            && let Some(var) = rule.state(&compiled.var_shapes)
            && timing.lane_scalars.contains(var)
        {
            rw.rule = format!("D({var})");
            // A share reads each total at the lane's own cell.
            let sc = LScope {
                lane_syms: (sets.iter())
                    .map(|s| (shares::share_sym(s), s.clone()))
                    .collect(),
                ..LScope::default()
            };
            let body = rw.expr(body, &sc)?;
            rhs.push(RhsRule::ArrayLoop {
                var_name: var.to_string(),
                output_idx_names: vec![lane.clone()],
                output_ranges: vec![(1, capacity)],
                lhs_idx_exprs: vec![Expr::Variable(lane.clone())],
                body: Box::new(body),
                contract_names: Vec::new(),
                contract_dims: Vec::new(),
                reduce: crate::faq::ReduceKind::Sum,
                filter: None,
                overlap: Vec::new(),
            });
            continue;
        }
        let RhsRule::ArrayLoop {
            var_name,
            output_idx_names,
            output_ranges,
            lhs_idx_exprs,
            body,
            contract_names,
            contract_dims,
            reduce,
            filter,
            overlap,
        } = rule
        else {
            return Err(refused(
                "lane: a scalar or per-cell rule has no lane form".to_string(),
            ));
        };
        rw.rule = format!("D({var_name})");
        if !overlap.is_empty() {
            return rw.refuse("uses an overlap join");
        }
        let identity = lhs_idx_exprs.len() == output_idx_names.len()
            && lhs_idx_exprs
                .iter()
                .zip(output_idx_names)
                .all(|(e, s)| matches!(e, Expr::Variable(x) if x == s));
        if !identity {
            return rw.refuse("writes through a shifted or computed left-hand side");
        }
        let (mut sc, syms, ranges) = lane_box(&rw, var_name, output_idx_names, output_ranges)?;
        if reverse_window_axis(output_idx_names, contract_names.iter(), filter.as_deref())
            .is_some_and(|axis| sc.lane_set(&output_idx_names[axis]).is_some())
        {
            return rw.refuse("has a reverse-window filter along a lane set");
        }
        for (name, dim) in contract_names.iter().zip(contract_dims) {
            sc.bind_inner(name, dim.static_bound());
        }
        let mut term = sc.clone();
        term.guarded |= filter.is_some()
            || (contract_dims.iter()).any(|d| d.static_bound().is_none_or(|(lo, hi)| lo > hi));
        let body = rw.expr(body, &term)?;
        let filter = match filter {
            Some(f) => Some(Box::new(rw.expr(f, &sc)?)),
            None => None,
        };
        rhs.push(RhsRule::ArrayLoop {
            var_name: var_name.clone(),
            lhs_idx_exprs: syms.iter().map(|s| Expr::Variable(s.clone())).collect(),
            output_idx_names: syms,
            output_ranges: ranges,
            body: Box::new(body),
            contract_names: contract_names.clone(),
            contract_dims: contract_dims.clone(),
            reduce: *reduce,
            filter,
            overlap: Vec::new(),
        });
    }
    let mut gathers = rw.gathers;
    for c in rw.checks.list {
        gathers.add(c);
    }
    Ok(Rewritten {
        rhs,
        observed,
        gathers: gathers.list,
        input_ranges: rw.input_ranges,
        defs: rw.defs,
        lane,
        fallen,
    })
}

fn rule_body(rule: &AlgebraicRule) -> &Expr {
    match rule {
        AlgebraicRule::Scalar { body, .. }
        | AlgebraicRule::ArrayLoop { body, .. }
        | AlgebraicRule::Recurrence { body, .. } => body,
    }
}

/// The first name, in order, that `e` reads of those that differ between the
/// lanes.
fn first_own(e: &Expr, own: &HashSet<String>) -> Option<String> {
    if own.is_empty() {
        return None;
    }
    (crate::expression::free_variables(e).into_iter())
        .filter(|x| own.contains(x))
        .min()
}

/// Whether any rule of the program reads `t` (by name; a loop symbol
/// spelled `t` counts too, which only costs a second program).
fn reads_t(compiled: &ProgramModel) -> bool {
    let t = |e: &Expr| mentions(e, &mut |x| x == "t");
    compiled.rhs_rules.iter().any(|r| match r {
        RhsRule::ArrayLoop { body, filter, .. } => t(body) || filter.as_deref().is_some_and(t),
        RhsRule::Scalar { body, .. } | RhsRule::IndexedScalar { body, .. } => t(body),
    }) || compiled.observed_rules.iter().any(|r| match r {
        AlgebraicRule::Scalar { body, .. }
        | AlgebraicRule::ArrayLoop { body, .. }
        | AlgebraicRule::Recurrence { body, .. } => t(body),
    })
}

/// The observeds that depend on a state or on `t`, directly or through
/// other observeds (rules are in dependency order).
fn lane_dependent(compiled: &ProgramModel) -> HashSet<String> {
    let mut dep = super::tile::state_dependent(compiled);
    for rule in &compiled.observed_rules {
        let (var, body) = match rule {
            AlgebraicRule::Scalar { var, body, .. }
            | AlgebraicRule::ArrayLoop { var, body, .. }
            | AlgebraicRule::Recurrence { var, body, .. } => (var, body),
        };
        let free = crate::expression::free_variables(body);
        if free.iter().any(|n| n == "t" || dep.contains(n)) {
            dep.insert(var.clone());
        }
    }
    dep
}

/// The reason a lane rewrite refused, without the `compiler_refused_rule`
/// framing (which names a state derivative and suggests another compiler):
/// as a [`RhsError::MixedTimes`] detail it says why a batch must share one
/// time, not why a build failed.
fn refusal_reason(e: &SimulateError) -> String {
    match e {
        SimulateError::Compile(crate::compile_error::CompileError::CompilerRefusedRule {
            reason,
            ..
        }) => reason.clone(),
        e => e.to_string(),
    }
}

/// Why the observed `var` of `t` has no lane form, naming it as an observed.
fn observed_has_no_lane_form(var: &str, e: &SimulateError) -> String {
    let reason = refusal_reason(e);
    match reason.strip_prefix(&format!("lane: rule `{var}` ")) {
        Some(why) => format!("the observed `{var}` {why}"),
        None => format!("the observed `{var}` has no lane form: {reason}"),
    }
}

/// The per-lane-times rewrite (U19), run again with each state-free
/// observed of `t` it finds no lane form for whole-domain, together with
/// every observed of `t` that one reads (a whole-domain rule reads whole
/// arrays), until none falls. The rewrite and how its program reads `t`;
/// the error of a rewrite that cannot be per lane at all.
fn per_lane_times(
    compiled: &ProgramModel,
    of_t: &HashSet<String>,
    mut rewrite_with: impl FnMut(&HashSet<String>) -> RResult<Rewritten>,
) -> Result<(Rewritten, LaneTime), String> {
    let bodies: HashMap<&str, &Expr> = compiled
        .observed_rules
        .iter()
        .map(|r| match r {
            AlgebraicRule::Scalar { var, body, .. }
            | AlgebraicRule::ArrayLoop { var, body, .. }
            | AlgebraicRule::Recurrence { var, body, .. } => (var.as_str(), &**body),
        })
        .collect();
    let mut whole: HashSet<String> = HashSet::new();
    let mut why: Vec<String> = Vec::new();
    let fall = |var: String, whole: &mut HashSet<String>| {
        let mut stack = vec![var];
        while let Some(v) = stack.pop() {
            if !whole.insert(v.clone()) {
                continue;
            }
            if let Some(body) = bodies.get(v.as_str()) {
                for x in crate::expression::free_variables(body) {
                    if of_t.contains(&x) && !whole.contains(&x) {
                        stack.push(x);
                    }
                }
            }
        }
    };
    loop {
        let rw = rewrite_with(&whole).map_err(|e| refusal_reason(&e))?;
        if rw.fallen.is_empty() {
            let timing = if whole.is_empty() {
                LaneTime::PerLane
            } else {
                LaneTime::Once(Some(why.join("; ")))
            };
            return Ok((rw, timing));
        }
        for (var, msg) in rw.fallen {
            why.push(msg);
            fall(var, &mut whole);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build(
    prog: &RhsProgram,
    kind: &LaneKind,
    capacity: usize,
    automatic: bool,
    arrays: &[String],
    inputs: &[String],
    scalars: &[String],
    scalar_states: bool,
) -> Result<LaneProgram, SimulateError> {
    let compiled = &*prog.inner.model;
    let precision = plain_precision(compiled, "lane")?;
    if capacity == 0 {
        return Err(build_error(
            "`lanes`: capacity must be at least 1".to_string(),
        ));
    }
    let sets: Vec<String> = kind.sets().to_vec();
    let sizes = index_set_sizes(prog.inner.flat());
    let box_invalid =
        |m: String| super::range_error(crate::diagnostic::codes::RANGE_BOX_INVALID, m);
    for s in &sets {
        if !sizes.contains_key(s) {
            return Err(box_invalid(format!(
                "`lanes`: `{s}` is not an interval index set of this program"
            )));
        }
    }
    let cells_mode = matches!(kind, LaneKind::Cells { .. });
    // Lanes over no index set: a lane is the whole model (its `cells` has no
    // rows), so a 0-d state is one value per lane. For `cells` every written
    // state is 0-d.
    let scalar_lanes = sets.is_empty();
    // Every axis's index-set name (the decomposition is empty: lanes cut
    // nothing, they only name sets).
    let infos = var_infos(prog, &Decomposition::default());
    let mut axes: HashMap<String, Vec<Option<String>>> = infos
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                v.axes
                    .iter()
                    .map(|a| match a {
                        AxisSpec::Whole { set } => set.clone(),
                        AxisSpec::Cut { set, .. } => Some(set.clone()),
                    })
                    .collect(),
            )
        })
        .collect();
    // An observed declared with no shape has the axes the build gave it
    // (an array observed the planner writes `x = faq{…}` or `x = 5e-7 * n`
    // for), which the rewrite reads by index-set name. One with no axes
    // recorded anywhere that is defined whole by an array `faq` (a
    // derivative the planner writes) has those its output runs over.
    // Keep the positional layout of partially inferred observeds available
    // for columns whose readers cannot use an inferred lane axis.
    let mut original_axes = HashMap::new();
    // A forcing array (a data-fed parameter, or an array parameter read at
    // run time, API_SPEC §5.8) has the axes it is declared over, along which
    // an elementwise rule reads it (`x = ifelse(p > 1, 0, y)`, `p` an array
    // parameter) and an array `faq` reads its output index.
    for (name, shape) in &compiled.forcing_decls {
        let Some(shape) = shape.as_ref().filter(|s| !s.is_empty()) else {
            continue;
        };
        if !axes.get(name).is_none_or(Vec::is_empty) {
            continue;
        }
        if let Some(table) = prog.inner.shapes.axes(name)
            && table.len() == shape.len()
            && table
                .iter()
                .zip(shape)
                .all(|(s, &n)| sizes.get(s) == Some(&(n as i64)))
        {
            axes.insert(name.clone(), table.iter().cloned().map(Some).collect());
        }
    }
    // What differs between the lanes and is gathered for each.
    let mut own: HashSet<String> = HashSet::new();
    let mut own_slots: Vec<&ForcingSlot> = Vec::new();
    for name in inputs {
        if !own.insert(name.clone()) {
            continue;
        }
        if let Some(slot) = prog.inner.slots.iter().find(|s| s.name == *name) {
            let array_axes = axes.entry(name.clone()).or_default();
            if array_axes.is_empty() {
                *array_axes = vec![None; slot.shape.len()];
            }
            own_slots.push(slot);
        } else if !compiled.param_names.contains(name) {
            return Err(build_error(format!(
                "`lanes`: `{name}` is neither a scalar parameter nor a forcing slot of this program"
            )));
        }
    }
    // The run-time arrays held per lane are states from here on.
    let mut per_lane = Vec::with_capacity(arrays.len());
    for name in arrays {
        let Some(slot) = prog.inner.slots.iter().find(|s| s.name == *name) else {
            return Err(build_error(format!(
                "`lanes`: `{name}` is not a forcing slot of this program"
            )));
        };
        let array_axes = axes.entry(name.clone()).or_default();
        if array_axes.len() != slot.shape.len() {
            return Err(refused(format!(
                "lane: the axes of the run-time array `{name}` are not index sets"
            )));
        }
        if let Some(s) = sets
            .iter()
            .find(|s| array_axes.contains(&Some((*s).clone())))
        {
            return Err(refused(format!(
                "lane: the run-time array `{name}` runs over the lane set `{s}`, so a lane \
                 already reads its own cell of the shared array"
            )));
        }
        if !per_lane.iter().any(|s: &&ForcingSlot| s.name == *name) {
            per_lane.push(slot);
        }
    }
    let held_per_lane;
    let compiled: &ProgramModel = if per_lane.is_empty() {
        compiled
    } else {
        held_per_lane = compiled.with_slots_as_states(&per_lane);
        &held_per_lane
    };
    // The scalar parameters held per lane are states no rule writes, too.
    let mut held_scalars: Vec<String> = Vec::with_capacity(scalars.len());
    let mut seen = HashSet::new();
    for name in scalars {
        if !compiled.param_index.contains_key(name) {
            return Err(build_error(format!(
                "`lanes`: `{name}` is not a scalar parameter of this program"
            )));
        }
        if own.contains(name) {
            return Err(build_error(format!(
                "`lanes`: `{name}` is named both as an input gathered for each lane and as a \
                 scalar each lane holds"
            )));
        }
        if seen.insert(name) {
            axes.insert(name.clone(), Vec::new());
            held_scalars.push(name.clone());
        }
    }
    let with_scalars;
    let compiled: &ProgramModel = if held_scalars.is_empty() {
        compiled
    } else {
        with_scalars = compiled.with_parameters_as_states(&held_scalars);
        &with_scalars
    };
    for rule in &compiled.observed_rules {
        let var = observed_var(rule);
        if !axes.get(var).is_none_or(Vec::is_empty) {
            continue;
        }
        // The shape table names an axis it inferred without a set after
        // the variable (`x___r1`): the `faq`'s own sets replace those.
        let table = prog.inner.shapes.axes(var);
        let named = table.is_some_and(|a| a.iter().all(|s| sizes.contains_key(s)));
        let from_faq = match rule {
            AlgebraicRule::Scalar { body, .. } if !named => {
                faq_output_sets(body, &sizes, &axes, &compiled.operators)
            }
            _ => None,
        };
        if !cells_mode
            && from_faq
                .as_ref()
                .is_some_and(|a| a.iter().any(Option::is_none))
            && let Some(table) = table
        {
            original_axes.insert(var.to_string(), table);
        }
        let found = from_faq.or_else(|| table.map(|a| a.iter().cloned().map(Some).collect()));
        if let Some(a) = found {
            axes.insert(var.to_string(), a);
        }
    }
    // The elementwise forms align by these, the names before the lanes' own.
    let mut form_axes = axes.clone();
    let named_axes = name_lane_axes(
        compiled,
        &prog.inner.shapes,
        &mut original_axes,
        &mut axes,
        &sets,
        &sizes,
        cells_mode,
    );
    // A state the lanes cannot hold that no rule reads and whose own rows
    // are zero is carried: left out of the lane layout, with its rules.
    // In automatic tiling, a 0-d state whose own rows are zero is the same
    // in every lane: each lane holds its one value.
    let mut broadcast = if automatic {
        broadcast_scalars(prog, compiled, &sets)
    } else {
        HashSet::new()
    };
    let slots = per_lane.iter().filter(|s| s.shape.is_empty());
    broadcast.extend(slots.map(|s| s.name.clone()));
    broadcast.extend(held_scalars.iter().cloned());
    // The 0-d states of the operator itself: a total over the cells, and one
    // that other rules read.
    let with_shares;
    let mut shares = HashSet::new();
    let compiled: &ProgramModel = if scalar_states && !scalar_lanes {
        let found = shares::scalar_states(prog, compiled, &named_axes, &sets, &sizes)?;
        broadcast.extend(found.shares.iter().chain(&found.read).cloned());
        shares = found.shares;
        for var in found.observed_shares {
            let dims: Vec<_> = sets.iter().cloned().map(Some).collect();
            axes.insert(var.clone(), dims.clone());
            form_axes.insert(var, dims);
        }
        with_shares = found.model;
        &with_shares
    } else {
        compiled
    };
    let carried = carried_states(
        prog, compiled, &axes, &sets, cells_mode, &broadcast, automatic,
    )?;
    let pruned;
    let compiled: &ProgramModel = if carried.is_empty() {
        compiled
    } else {
        let tainted = reads_carried(compiled, &carried);
        pruned = compiled.keeping_rules(
            |r| {
                r.state(&compiled.var_shapes)
                    .is_none_or(|s| !carried.contains(s))
            },
            |r| !tainted.contains_key(observed_var(r)),
        );
        &pruned
    };
    let writes: Vec<String> = prog
        .inner
        .writes
        .iter()
        .filter(|n| !carried.contains(*n))
        .cloned()
        .collect();
    let aux: Vec<String> = prog
        .inner
        .aux
        .iter()
        .filter(|n| !carried.contains(*n))
        .chain(&held_scalars)
        .cloned()
        .collect();
    // Every state in `u` and `aux` carries every lane set; for `cells` the
    // lane sets are exactly the written variables' index sets.
    for name in writes.iter().chain(&aux) {
        if broadcast.contains(name) {
            continue;
        }
        let var_sets: Vec<String> = axes[name].iter().flatten().cloned().collect();
        if let Some(s) = sets.iter().find(|s| !var_sets.contains(s)) {
            return Err(box_invalid(format!(
                "`lanes`: the state `{name}` does not carry the lane set `{s}`"
            )));
        }
        if cells_mode
            && writes.contains(name)
            && let Some(s) = var_sets.iter().find(|s| !sets.contains(s))
        {
            return Err(box_invalid(format!(
                "`lanes`: `cells` lanes name every index set of the written variables, and \
                 `{name}` also has `{s}`"
            )));
        }
    }
    // U19: the program reads `t` per lane and computes per lane every
    // observed that depends on a state or on `t`, so one program serves
    // every batch, at one time or at several, and no observed of `t` is
    // computed over the whole domain per call. A state-free observed of `t`
    // with no lane form stays whole-domain (with every observed of `t` it
    // reads), one value per call; the program then serves a batch at one
    // time only, and a batch at mixed times is an error naming why.
    let mut no_hoist = lane_dependent(compiled);
    // Nor does a gather read what a lane holds beside its state.
    no_hoist.extend(held_scalars.iter().cloned());
    // The state-free observeds of what differs between the lanes differ too.
    if !own.is_empty() {
        for rule in &compiled.observed_rules {
            let var = observed_var(rule);
            if !no_hoist.contains(var) && first_own(rule_body(rule), &own).is_some() {
                own.insert(var.to_string());
            }
        }
    }
    let cap = capacity as i64;
    let mut lane_rules = lane_forms(compiled, &no_hoist, &form_axes, &sizes);
    let mut rewrite_with = |timed: bool, whole: &HashSet<String>| loop {
        let timing = Timing::new(
            compiled,
            &lane_rules,
            &axes,
            timed,
            scalar_lanes,
            &broadcast,
            whole,
        );
        let mut keep_whole = None;
        let result = rewrite(
            compiled,
            &lane_rules,
            &axes,
            &prog.inner.shapes,
            &timing,
            &no_hoist,
            &own,
            &sets,
            &sizes,
            cells_mode,
            cap,
            &mut |var, axis| {
                if timed
                    && keep_whole.is_none()
                    && !timing.state.contains(var)
                    && let Some(original) = original_axes.get(var).and_then(|a| a.get(axis))
                    && !sets.contains(original)
                {
                    keep_whole = Some((var.to_string(), axis, original.clone()));
                }
            },
        );
        // A column can compute a state-free observed at its own time over
        // the full extent of an inferred axis when a reader needs other
        // cells. Keep the other inferred axes and try the rewrite again.
        let Some((var, axis, original)) = keep_whole else {
            return result;
        };
        for axes in [&mut axes, &mut form_axes] {
            axes.get_mut(&var).expect("an inferred observed axis")[axis] = Some(original.clone());
        }
        lane_rules = lane_forms(compiled, &no_hoist, &form_axes, &sizes);
    };
    let (rw, timing) = if reads_t(compiled) {
        per_lane_times(compiled, &no_hoist, |whole| rewrite_with(true, whole)).or_else(|why| {
            Ok::<_, SimulateError>((
                rewrite_with(false, &HashSet::new()).map_err(|e| {
                    // The rewrite at one time refuses what `why` left whole.
                    if own.is_empty() {
                        e
                    } else {
                        refused(why.clone())
                    }
                })?,
                LaneTime::Once(Some(why)),
            ))
        })?
    } else {
        (rewrite_with(false, &HashSet::new())?, LaneTime::Once(None))
    };

    // The lane layout: u, then aux, each block `[capacity, inner…]`.
    let mut entries = Vec::new();
    for (input, names) in [(TileInput::U, &writes), (TileInput::Aux, &aux)] {
        for name in names {
            let vs = &compiled.var_shapes[name];
            let var_axes = &axes[name];
            if cells_mode
                && var_axes
                    .iter()
                    .any(|a| a.as_deref().is_none_or(|s| !sets.iter().any(|x| x == s)))
                && !vs.shape.is_empty()
            {
                return Err(refused(format!(
                    "lane: `{name}` has an axis outside the lane's sets {sets:?}"
                )));
            }
            let mut storage = vec![(1, cap)];
            let mut index_sets = vec!["lane".to_string()];
            for (d, a) in var_axes.iter().enumerate() {
                if a.as_deref().is_some_and(|s| sets.iter().any(|x| x == s)) {
                    continue;
                }
                let o = vs.origin[d];
                storage.push((o, o + vs.shape[d] as i64 - 1));
                index_sets.push(a.clone().unwrap_or_default());
            }
            if vs.shape.is_empty() && !scalar_lanes && !broadcast.contains(name) {
                return Err(refused(format!(
                    "lane: `{name}` is a 0-d state, which no lane holds"
                )));
            }
            entries.push((name.clone(), input, index_sets, storage.clone(), storage));
        }
    }
    let layout = Blocks::build(entries);

    // The internal state: u, aux, the lane cells, each lane's time, then
    // the hoisted inputs.
    let mut var_shapes: IndexMap<String, VarShape> = IndexMap::new();
    for v in &layout.vars {
        let flat_offset = match v.input {
            TileInput::U => v.base,
            TileInput::Aux => layout.u_len + v.base,
        };
        var_shapes.insert(
            v.name.clone(),
            VarShape {
                shape: v
                    .storage
                    .iter()
                    .map(|(lo, hi)| (hi - lo + 1) as usize)
                    .collect(),
                origin: v.storage.iter().map(|r| r.0).collect(),
                flat_offset,
            },
        );
    }
    let add_row = |shapes: &mut IndexMap<String, VarShape>, row: &InputBlock, at: &mut usize| {
        let mut extents = vec![capacity];
        extents.extend(&row.extents);
        let shape = VarShape {
            origin: vec![1; extents.len()],
            shape: extents,
            flat_offset: *at,
        };
        *at += shape.shape.iter().product::<usize>();
        shapes.insert(row_var(&row.array), shape);
    };
    let add = |shapes: &mut IndexMap<String, VarShape>, name: String, at: &mut usize| {
        shapes.insert(
            name,
            VarShape {
                shape: vec![capacity],
                origin: vec![1],
                flat_offset: *at,
            },
        );
        *at += capacity;
    };
    // Only the observeds the rewritten rules read: a state-free observed
    // every read of which is hoisted lives in the gather program alone.
    let roots: Vec<&Expr> = rw.rhs.iter().flat_map(rhs_exprs).collect();
    let mut read: BTreeSet<String> = BTreeSet::new();
    if !own.is_empty() {
        for e in &roots {
            read.extend(crate::expression::free_variables(e));
        }
    }
    let observed = reached(roots, rw.observed);
    if !own.is_empty() {
        for rule in &observed {
            read.extend(crate::expression::free_variables(rule_body(rule)));
        }
    }
    if let Some(x) = read.iter().find(|x| own.contains(*x)) {
        return Err(refused(format!(
            "lane: `{x}` differs between the lanes, and a rule reads it in a form that cannot be \
             gathered for each lane; read it as a scalar or at subscripts"
        )));
    }
    let rows: Vec<InputBlock> = (read.iter().filter_map(|x| x.strip_prefix(LANE_ROW)))
        .map(|array| {
            input_block(array, &axes[array], &own_slots, &sets, &sizes, &rw.lane).ok_or_else(|| {
                refused(format!(
                    "lane: `{array}` differs between the lanes, and the extent of one of its axes \
                     is not known; declare its `shape`"
                ))
            })
        })
        .collect::<Result<_, _>>()?;
    let row_len = |b: &InputBlock| b.extents.iter().product::<usize>();
    let n_gathers = rw.gathers.len();
    let n_inputs = n_gathers + rows.iter().map(row_len).sum::<usize>();
    let mut at = layout.u_len + layout.aux_len;
    for s in &sets {
        add(&mut var_shapes, cell_var(s), &mut at);
    }
    add(&mut var_shapes, LANE_T.to_string(), &mut at);
    for k in 0..n_gathers {
        add(&mut var_shapes, input_var(k), &mut at);
    }
    for row in &rows {
        add_row(&mut var_shapes, row, &mut at);
    }
    let held: HashSet<String> = aux
        .iter()
        .cloned()
        .chain(sets.iter().map(|s| cell_var(s)))
        .chain(std::iter::once(LANE_T.to_string()))
        .chain((0..n_gathers).map(input_var))
        .chain(rows.iter().map(|r| row_var(&r.array)))
        .collect();
    let empty = TileLowering {
        states: Vec::new(),
        observed: FxHashMap::default(),
        faq_subscripts_are_global: false,
        makearray_regions_are_clipped: false,
        names: Vec::new(),
        // A call's cells are inside their index sets.
        state_ranges: (sets.iter())
            .map(|s| (cell_var(s), (1.0, sizes[s] as f64)))
            .chain((rw.input_ranges.iter()).map(|&(k, range)| (input_var(k), range)))
            .collect(),
        lane: Some(rw.lane.clone()),
    };
    let build_tape = |c: &ArrayCompiled| -> Result<TapeProgram, SimulateError> {
        let _env = compiled.precision.enter();
        c.build_tile_tape(&empty)
            .map_err(|d| declined_error(&d, "lane"))
    };
    let gathers = rw.gathers;
    // The gather program: one rule per hoisted read and per row, writing its
    // lanes.
    let mut gshapes: IndexMap<String, VarShape> = IndexMap::new();
    let mut gat = 0usize;
    for k in 0..n_gathers {
        add(&mut gshapes, input_var(k), &mut gat);
    }
    for row in &rows {
        add_row(&mut gshapes, row, &mut gat);
    }
    for s in &sets {
        add(&mut gshapes, cell_var(s), &mut gat);
    }
    // The gather program's `du` is the inputs alone, so the cells follow
    // them in its state; the call passes the cells there.
    let fill = |var_name: String, symbols: &[String], extents: &[usize], body: &Expr| {
        let output_idx_names: Vec<String> = std::iter::once(rw.lane.clone())
            .chain(symbols.iter().cloned())
            .collect();
        RhsRule::ArrayLoop {
            var_name,
            lhs_idx_exprs: (output_idx_names.iter())
                .map(|s| Expr::Variable(s.clone()))
                .collect(),
            output_idx_names,
            output_ranges: std::iter::once((1, cap))
                .chain(extents.iter().map(|&n| (1, n as i64)))
                .collect(),
            body: Box::new(body.clone()),
            contract_names: Vec::new(),
            contract_dims: Vec::new(),
            reduce: crate::faq::ReduceKind::Sum,
            filter: None,
            overlap: Vec::new(),
        }
    };
    let grules: Vec<RhsRule> = (gathers.iter().enumerate())
        .map(|(k, g)| fill(input_var(k), &[], &[], g))
        .chain((rows.iter()).map(|r| fill(row_var(&r.array), &r.symbols, &r.extents, &r.read)))
        .collect();
    let gobserved = reached(
        gathers.iter().chain(rows.iter().map(|r| &r.read)).collect(),
        compiled
            .observed_rules
            .iter()
            .filter(|r| !no_hoist.contains(observed_var(r)))
            .cloned()
            .collect(),
    );
    let whole_tape = automatic.then(|| {
        prog.inner
            .tape
            .as_deref()
            .expect("automatic tiling has a tape")
    });
    if let Some(whole) = whole_tape {
        let kept: HashSet<&str> = observed
            .iter()
            .chain(&gobserved)
            .map(observed_var)
            .collect();
        let funcs_fault = funcs_can_fault(whole.funcs.iter().map(Arc::as_ref));
        for (ins, &owner) in whole.instrs.iter().zip(&whole.provenance) {
            let rule = &whole.rules[owner as usize];
            // Forcing loads have a checked slot on this API path.
            if matches!(rule.kind, RuleKind::Observed(_))
                && !kept.contains(rule.name.as_str())
                && !matches!(ins, Instr::LoadForcing { .. } | Instr::CheckForcing { .. })
                && ins.can_fault(&whole.tables.calls, &funcs_fault)
            {
                return Err(refused(format!(
                    "lane: drops a faulting observed `{}`",
                    rule.name
                )));
            }
        }
    }
    // The lane program itself holds none of what differs between the lanes, so
    // no rule of it can read one lane's for all.
    let without_own;
    let lane_model = if own.is_empty() {
        compiled
    } else {
        without_own = compiled.with_slots_as_states(&own_slots);
        &without_own
    };
    let mut lane_shell = shell(lane_model, var_shapes, rw.rhs, observed, held);
    // An array held per lane stays a forcing slot of the lane program, with the
    // lane axis first: what depends on it alone runs once per forcing set.
    let forcing_signature = prog
        .default_forcing()
        .signature()
        .with_lane_slots(arrays, capacity);
    for slot in forcing_signature.slots() {
        if arrays.contains(&slot.name) {
            let shape = Some(slot.shape.clone());
            lane_shell.forcing_decls.insert(slot.name.clone(), shape);
        }
    }
    if !rw.defs.is_empty() {
        lane_shell.operators = Arc::new(
            compiled
                .operators
                .with_definitions(rw.defs)
                .map_err(|why| refused(format!("lane: {why}")))?,
        );
    }
    let lane_tape = build_tape(&lane_shell)?;
    let gheld: HashSet<String> = sets.iter().map(|s| cell_var(s)).collect();
    let gather_tape = if n_inputs == 0 {
        build_tape(&shell(compiled, gshapes, Vec::new(), Vec::new(), gheld))?
    } else {
        build_tape(&shell(compiled, gshapes, grules, gobserved, gheld))?
    };
    if let Some(whole) = whole_tape {
        // A forcing field can occupy its full domain in both tapes.
        let tiled_elems = lane_tape
            .slab
            .total_elems
            .saturating_add(gather_tape.slab.total_elems);
        if tiled_elems >= whole.slab.total_elems {
            return Err(refused(
                "lane: tiled slabs are no smaller than the whole slab".to_string(),
            ));
        }
    }
    let slot_of = [
        slot_map(&lane_tape, forcing_signature.slots())?,
        slot_map(&gather_tape, forcing_signature.slots())?,
    ];
    // The lane program runs both tapes, so a pass ran for it when it ran for
    // either, and fired as often as it did in both.
    let mut counts = lane_tape.pass_counts;
    counts.absorb(&gather_tape.pass_counts);
    let pass_records = counts.program_records(prog.passes(), "tape");
    let gather = Arc::new(gather_tape);
    Ok(LaneProgram {
        inner: Arc::new(LaneInner {
            id: next_program_id(),
            reads: lane_reads(&lane_tape, layout.u_len + layout.aux_len),
            prog: Arc::new(lane_tape),
            shared: Shared::new(&gather),
            slot_of,
            timing,
            layout: layout.lane_public(&sets, capacity, &shares),
            blocks: layout,
            forcing_signature,
            capacity,
            extents: sets.iter().map(|s| sizes[s]).collect(),
            sets,
            n_inputs,
            row: Arc::new(InputRow {
                source: prog.inner.id,
                sets: kind.sets().to_vec(),
                gathers,
                rows,
            }),
            params: prog.inner.param_rule.clone(),
            declared: Arc::clone(&prog.inner.declared),
            precision,
            pass_records,
        }),
    })
}

/// The `(offset, length)` ranges of the first `n` elements of `tape`'s state
/// (a lane call's `u` and `aux`) that its variables' read flags say it may
/// read, ascending and merged.
fn lane_reads(tape: &TapeProgram, n: usize) -> Vec<(usize, usize)> {
    let mut blocks: Vec<(usize, usize)> = tape
        .state_read_blocks()
        .filter(|&(off, _)| off < n)
        .map(|(off, len)| (off, len.min(n - off)))
        .collect();
    blocks.sort_unstable();
    let mut r: Vec<(usize, usize)> = Vec::new();
    for (off, len) in blocks {
        match r.last_mut() {
            Some((o, l)) if *o + *l >= off => *l = (*l).max(off + len - *o),
            _ => r.push((off, len)),
        }
    }
    r
}

/// Whether `e` is identically zero, the rows of a state an operator carries
/// without changing it (API_SPEC §5.8, "Lanes"): a literal `0` (integer or
/// float), the negation of a zero, a `faq` summing zeros (⊕ is `+`) over any
/// ranges, a makearray of zeros, or a read of a zero array. Julia's
/// `_lane_is_zero` accepts the same forms.
fn is_zero(e: &Expr) -> bool {
    match e {
        Expr::Integer(n) => *n == 0,
        Expr::Number(x) => *x == 0.0,
        Expr::Variable(_) => false,
        Expr::Operator(node) if node.op == "-" && node.args.len() == 1 => is_zero(&node.args[0]),
        // A read of a zero array: a makearray of zeros (the zero rows a
        // whole-array `D(x) = makearray(…)` lowers to, read at each cell) or
        // a `faq` summing zeros.
        Expr::Operator(node) if node.op == "index" && !node.args.is_empty() => {
            is_zero(&node.args[0])
        }
        Expr::Operator(node) if node.op == "makearray" => node
            .values
            .as_ref()
            .is_some_and(|v| !v.is_empty() && v.iter().all(is_zero)),
        Expr::Operator(node) if crate::faq::is_faq_op(&node.op) => {
            sums(node.semiring.as_deref(), node.reduce.as_deref())
                && node.expr.as_deref().is_some_and(is_zero)
        }
        Expr::Operator(_) => false,
    }
}

/// Whether a `faq`'s ⊕ is `+`, so that a fold of zeros, empty or filtered
/// out, is zero.
fn sums(semiring: Option<&str>, reduce: Option<&str>) -> bool {
    matches!(
        crate::faq::effective_reduce_kind(semiring, reduce),
        Ok(crate::faq::ReduceKind::Sum)
    )
}

/// Whether `rule` writes rows that are identically zero ([`is_zero`]); an
/// array rule's own `faq` sums.
fn writes_zero(rule: &RhsRule) -> bool {
    match rule {
        RhsRule::ArrayLoop { body, reduce, .. } => {
            *reduce == crate::faq::ReduceKind::Sum && is_zero(body)
        }
        RhsRule::Scalar { body, .. } | RhsRule::IndexedScalar { body, .. } => is_zero(body),
    }
}

/// The states of `prog` a lane program over `sets` carries (API_SPEC §5.8,
/// "Lanes"): each one that does not fit the lanes (it lacks a lane set, or,
/// for `cells`, has an axis outside them) and that no rule reads, directly
/// or through an observed, and whose own rows are zero. Such a state has no
/// lane block and no per-lane storage. A state that does not fit and that a
/// rule reads, or that a rule writes rows other than zero, is
/// `range_box_invalid`, naming the state and the rule.
fn carried_states(
    prog: &RhsProgram,
    compiled: &ProgramModel,
    axes: &HashMap<String, Vec<Option<String>>>,
    sets: &[String],
    cells: bool,
    broadcast: &HashSet<String>,
    automatic: bool,
) -> Result<HashSet<String>, SimulateError> {
    let fits = |name: &str| {
        if broadcast.contains(name) {
            return true;
        }
        let var_axes = &axes[name];
        let has_all = sets
            .iter()
            .all(|s| var_axes.iter().any(|a| a.as_deref() == Some(s.as_str())));
        let only_lane = !cells
            || var_axes
                .iter()
                .all(|a| a.as_deref().is_some_and(|s| sets.iter().any(|x| x == s)));
        has_all && only_lane
    };
    let carried: HashSet<String> = prog
        .inner
        .writes
        .iter()
        .chain(&prog.inner.aux)
        .filter(|n| !fits(n))
        .cloned()
        .collect();
    if carried.is_empty() {
        return Ok(carried);
    }
    let tainted = reads_carried(compiled, &carried);
    let refuse = |state: &str, why: String| {
        let over: Vec<&str> = axes[state].iter().flatten().map(String::as_str).collect();
        super::range_error(
            crate::diagnostic::codes::RANGE_BOX_INVALID,
            format!(
                "`lanes`: the state `{state}` (over [{}]) is not over the lane sets {sets:?} \
                 alone, and {why}; a lane program leaves out only such a state that no rule \
                 reads and whose own rows are zero",
                over.join(", ")
            ),
        )
    };
    let reads = |e: &Expr, name: &str| {
        for x in sorted_free(e) {
            if carried.contains(&x) {
                return Err(refuse(&x, format!("the rule `{name}` reads it")));
            }
            if let Some(state) = tainted.get(&x) {
                return Err(refuse(
                    state,
                    format!("the rule `{name}` reads it through the observed `{x}`"),
                ));
            }
        }
        Ok(())
    };
    let mut seen_carried = HashSet::new();
    for rule in &compiled.rhs_rules {
        let target = rule.state(&compiled.var_shapes).unwrap_or("?");
        let name = format!("D({target})");
        if carried.contains(target) {
            let elidable = if automatic {
                seen_carried.insert(target) && rhs_rule_writes_plus_zero(rule, &compiled.var_shapes)
            } else {
                writes_zero(rule)
            };
            if !elidable {
                let why = if automatic {
                    format!("its rule `{name}` cannot be elided as zero")
                } else {
                    format!("its rule `{name}` writes rows that are not zero")
                };
                return Err(refuse(target, why));
            }
            continue;
        }
        for e in rhs_exprs(rule) {
            reads(e, &name)?;
        }
    }
    // A rule's left-hand side reads too: its `faq` ranges and filter, which
    // the compiled rule does not keep.
    for eq in &prog.inner.flat().equations {
        let Some(target) = super::select::derivative_target(&eq.lhs) else {
            continue;
        };
        if !carried.contains(target) {
            reads(&eq.lhs, &format!("D({target})"))?;
        }
    }
    Ok(carried)
}

/// The 0-d states of `prog` a lane program over the non-empty `sets` holds
/// as one value per lane: each one whose own rule the whole tape can elide,
/// or that no rule writes. Every lane reads the same value.
fn broadcast_scalars(
    prog: &RhsProgram,
    compiled: &ProgramModel,
    sets: &[String],
) -> HashSet<String> {
    if sets.is_empty() {
        return HashSet::new();
    }
    prog.inner
        .writes
        .iter()
        .chain(&prog.inner.aux)
        .filter(|name| {
            if !compiled.var_shapes[*name].shape.is_empty() {
                return false;
            }
            let mut rules = compiled
                .rhs_rules
                .iter()
                .filter(|r| r.state(&compiled.var_shapes) == Some(name.as_str()));
            rules
                .next()
                .is_none_or(|r| rhs_rule_writes_plus_zero(r, &compiled.var_shapes))
                && rules.next().is_none()
        })
        .cloned()
        .collect()
}

/// The free variables of `e`, sorted, so an error names the same one on
/// every run.
fn sorted_free(e: &Expr) -> Vec<String> {
    let mut v: Vec<String> = crate::expression::free_variables(e).into_iter().collect();
    v.sort();
    v
}

/// Each observed of `compiled` that reads a state of `carried`, directly or
/// through another observed, with the state it reads.
fn reads_carried(compiled: &ProgramModel, carried: &HashSet<String>) -> HashMap<String, String> {
    let mut tainted: HashMap<String, String> = HashMap::new();
    // The observeds are in dependency order: a rule's inputs come first.
    for rule in &compiled.observed_rules {
        let body = match rule {
            AlgebraicRule::Scalar { body, .. }
            | AlgebraicRule::ArrayLoop { body, .. }
            | AlgebraicRule::Recurrence { body, .. } => body,
        };
        let hit = sorted_free(body).into_iter().find_map(|x| {
            if carried.contains(&x) {
                Some(x)
            } else {
                tainted.get(&x).cloned()
            }
        });
        if let Some(state) = hit {
            tainted.insert(observed_var(rule).to_string(), state);
        }
    }
    tainted
}

fn observed_var(rule: &AlgebraicRule) -> &str {
    match rule {
        AlgebraicRule::Scalar { var, .. }
        | AlgebraicRule::ArrayLoop { var, .. }
        | AlgebraicRule::Recurrence { var, .. } => var,
    }
}

/// The row of `array`, whose axes are `axes`, that a lane holds: the array at
/// the lane's cell, over its other axes. `None` when an axis has no known
/// extent.
fn input_block(
    array: &str,
    axes: &[Option<String>],
    slots: &[&ForcingSlot],
    sets: &[String],
    sizes: &HashMap<String, i64>,
    lane: &str,
) -> Option<InputBlock> {
    let slot = slots.iter().find(|s| s.name == array);
    let mut args = vec![Expr::Variable(array.to_string())];
    let (mut symbols, mut extents) = (Vec::new(), Vec::new());
    for (d, axis) in axes.iter().enumerate() {
        if let Some(set) = axis.as_ref().filter(|s| sets.contains(s)) {
            args.push(lane_index(&cell_var(set), lane));
            continue;
        }
        extents.push(match slot {
            Some(slot) => slot.shape[d],
            None => usize::try_from(*sizes.get(axis.as_ref()?)?).ok()?,
        });
        let symbol = format!("{lane}_at_{d}");
        args.push(Expr::Variable(symbol.clone()));
        symbols.push(symbol);
    }
    Some(InputBlock {
        array: array.to_string(),
        read: op_node("index", args),
        symbols,
        extents,
    })
}

/// The expressions of a right-hand-side rule.
fn rhs_exprs(rule: &RhsRule) -> Vec<&Expr> {
    match rule {
        RhsRule::ArrayLoop { body, filter, .. } => {
            std::iter::once(&**body).chain(filter.as_deref()).collect()
        }
        RhsRule::Scalar { body, .. } | RhsRule::IndexedScalar { body, .. } => vec![body],
    }
}

/// The rules of `observed` (in dependency order) that `roots` read,
/// directly or through other observeds, in their order.
fn reached(roots: Vec<&Expr>, observed: Vec<AlgebraicRule>) -> Vec<AlgebraicRule> {
    let mut need: HashSet<String> = HashSet::new();
    for e in roots {
        need.extend(crate::expression::free_variables(e));
    }
    let mut keep = vec![false; observed.len()];
    for (k, rule) in observed.iter().enumerate().rev() {
        if !need.contains(observed_var(rule)) {
            continue;
        }
        keep[k] = true;
        let body = match rule {
            AlgebraicRule::Scalar { body, .. }
            | AlgebraicRule::ArrayLoop { body, .. }
            | AlgebraicRule::Recurrence { body, .. } => body,
        };
        need.extend(crate::expression::free_variables(body));
    }
    observed
        .into_iter()
        .zip(keep)
        .filter_map(|(r, k)| k.then_some(r))
        .collect()
}

fn op_node(op: &str, args: Vec<Expr>) -> Expr {
    Expr::operator(ExpressionNode {
        op: op.to_string(),
        args,
        ..Default::default()
    })
}
/// Whether a lane may read the array `faq` `f` by its body alone: no `key`,
/// `join` or `distinct` (those are scoped to the node and name its output
/// indices), and an `args` list, if any, that names only operand arrays —
/// variables, none of them an index the node binds. Such a list is the
/// arrays the body reads (esm-spec §4.3.1) and changes nothing. One rule for
/// every array `faq` a lane reads: a whole-array right-hand side, an observed
/// defined whole, and a `makearray` region value.
fn lane_faq_fields_ok(f: &ExpressionNode) -> bool {
    let bound = |n: &str| {
        f.ranges.as_ref().is_some_and(|r| r.contains_key(n))
            || f.output_idx
                .as_ref()
                .is_some_and(|o| o.iter().any(|x| x == n))
    };
    f.key.is_none()
        && f.join.as_ref().is_none_or(|j| j.is_empty())
        && f.distinct != Some(true)
        && f.args
            .iter()
            .all(|a| matches!(a, Expr::Variable(v) if !bound(v)))
}

/// What a lane says when [`lane_faq_fields_ok`] fails.
const LANE_FAQ_FIELDS_REFUSAL: &str = "carries a `key`, a `join`, `distinct`, or `args` that are \
     not only the names of its operand arrays, which a lane does not rewrite";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A pointwise loss over `nlon x 3 x 2` reading a whole-domain observed
    /// of the data (each cell sums over the whole `lon` axis), an array
    /// observed of `t` that reads it, and one of `t` declared with no shape
    /// (`E = 0.5 S`).
    fn data_and_time_program(nlon: i64) -> RhsProgram {
        let r3 = json!({"i": {"from": "lon"}, "j": {"from": "lat"}, "l": {"from": "lev"}});
        let ix = |v: &str, s: &[&str]| {
            let mut args = vec![json!(v)];
            args.extend(s.iter().map(|x| json!(x)));
            json!({"op": "index", "args": args})
        };
        let doc = json!({
            "esm": "1.2.0",
            "metadata": {"name": "lane_cost", "authors": ["test"]},
            "index_sets": {
                "lon": {"kind": "interval", "size": nlon},
                "lat": {"kind": "interval", "size": 3},
                "lev": {"kind": "interval", "size": 2}
            },
            "models": {"M": {
                "variables": {
                    "A": {"type": "unknown", "units": "1", "shape": ["lon", "lat", "lev"],
                          "default": 1.0},
                    "C": {"type": "unknown", "units": "1", "shape": ["lon", "lat"]},
                    "S": {"type": "unknown", "units": "1", "shape": ["lon", "lat", "lev"]},
                    "E": {"type": "unknown", "units": "1"},
                    "k": {"type": "parameter", "units": "1/s", "default": 0.1}
                },
                "equations": [
                    {"lhs": "C", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                        "ranges": {"i": {"from": "lon"}, "j": {"from": "lat"}},
                        "expr": {"op": "faq", "args": [], "output_idx": [],
                            "ranges": {"m": {"from": "lon"}},
                            "expr": {"op": "/", "args": [
                                {"op": "+", "args": [1.0, {"op": "*", "args": [0.1, "m", "j"]}]},
                                {"op": "+", "args": ["i", "m"]}]}}}},
                    {"lhs": "S", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j", "l"],
                        "ranges": r3,
                        "expr": {"op": "*", "args": [
                            {"op": "cos", "args": [{"op": "+", "args": ["t", "i", "l"]}]},
                            ix("C", &["i", "j"])]}}},
                    {"lhs": "E", "rhs": {"op": "*", "args": [0.5, "S"]}},
                    {"lhs": {"op": "faq", "args": [], "output_idx": ["i", "j", "l"], "ranges": r3,
                             "expr": {"op": "D", "args": [ix("A", &["i", "j", "l"])], "wrt": "t"}},
                     "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j", "l"], "ranges": r3,
                        "expr": {"op": "+", "args": [
                            {"op": "*", "args": [{"op": "-", "args": ["k"]},
                                ix("E", &["i", "j", "l"]), ix("A", &["i", "j", "l"])]},
                            {"op": "*", "args": [
                                {"op": "const", "args": [], "value": 0.01, "units": "1/s"},
                                ix("C", &["i", "j"])]}]}}}
                ]
            }}
        });
        let prob = crate::esm_problem(
            crate::ProblemInput::Json(&doc),
            (0.0, 1.0),
            crate::ProblemOptions {
                compiler: Some(crate::Compiler::Native),
                ..Default::default()
            },
        )
        .expect("builds");
        crate::rhs_program(&prob).expect("program")
    }

    /// The element operations of a call of `t`, a fused loop's each counted:
    /// every instruction past the sections primed once per parameter vector
    /// and forcing epoch.
    fn per_call_elements(t: &TapeProgram) -> usize {
        fn count(t: &TapeProgram, funcs: &[Arc<TapeProgram>]) -> usize {
            let start = (t.n_const + t.n_segment) as usize;
            let tables = t.slot_tables();
            let mut n = 0;
            for ins in &t.instrs[start..] {
                if let Instr::Call { call, .. } = ins {
                    n += count(&funcs[t.tables.calls[*call as usize].func as usize], funcs);
                }
                if let Instr::Fused { spec } = ins {
                    let f = &t.fused[*spec as usize];
                    n += f.micro.len() * f.shape.iter().product::<usize>();
                    continue;
                }
                ins.for_each_def(&tables, |s| {
                    let d = &t.tables.slots[s as usize];
                    n += if d.scalar {
                        1
                    } else {
                        d.shape.iter().product()
                    };
                });
            }
            n
        }
        count(t, &t.funcs)
    }

    #[test]
    fn makearray_one_level_regions_with_inline_tables_have_linear_lane_work() {
        use crate::simulate_array::tape::take_sub_box_key_comparisons;

        let measure = |nz, referenced, nested| {
            let regions: Vec<_> = (1..=nz).map(|k| json!([[1, 2], [k, k], [1, 2]])).collect();
            let values: Vec<_> = (1..=nz)
                .map(|k| {
                    json!({
                        "op": "faq", "args": [], "output_idx": ["i", "b"],
                        "ranges": {"i": [1, 2], "b": [1, 2]},
                        "expr": {"op": "*", "args": [
                            {"op": "index", "args": ["u", "i", k, "b"]},
                            {"op": "index", "args": [
                                {"op": "const", "args": [], "value": [2.0, 3.0], "units": "1/s"},
                                "b"
                            ]}
                        ]}
                    })
                })
                .collect();
            let mut doc = json!({
                "esm": "1.2.0",
                "metadata": {"name": "lane_regions"},
                "index_sets": {
                    "x": {"kind": "interval", "size": 2},
                    "z": {"kind": "interval", "size": nz},
                    "b": {"kind": "interval", "size": 2}
                },
                "models": {"M": {
                    "variables": {"u": {"type": "unknown", "units": "1",
                        "shape": ["x", "z", "b"], "default": 1.0}},
                    "equations": [{
                        "lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                        "rhs": {"op": "makearray", "args": [], "regions": regions, "values": values}
                    }]
                }}
            });
            if referenced {
                let model = &mut doc["models"]["M"];
                let mut body = model["equations"][0]["rhs"].take();
                for value in body["values"].as_array_mut().unwrap() {
                    value["expr"]["args"][0]["args"][0] = json!("q");
                }
                model["operators"] = json!({"column": {"params": ["q"], "body": body}});
                model["variables"]["out"] = json!({"type": "unknown", "units": "1/s",
                    "shape": ["x", "z", "b"]});
                model["equations"][0]["rhs"] = json!("out");
                model["equations"].as_array_mut().unwrap().push(json!({
                    "lhs": "out", "rhs": {"op": "apply_operator", "args": [], "name": "column",
                        "bindings": {"q": "u"}}
                }));
                if nested {
                    let rhs = &mut model["equations"][1]["rhs"];
                    *rhs = json!({"op":"makearray","args":[],"regions":[[[1,2],[1,nz],[1,2]]],
                        "values":[rhs.take()]});
                }
            }
            let prob = crate::esm_problem(
                crate::ProblemInput::Json(&doc),
                (0.0, 1.0),
                crate::ProblemOptions {
                    compiler: Some(crate::Compiler::Native),
                    ..Default::default()
                },
            )
            .expect("whole-domain program");
            take_sub_box_key_comparisons();
            let lanes = crate::rhs_program(&prob)
                .unwrap()
                .lanes(
                    LaneKind::Columns {
                        sets: vec!["x".into()],
                    },
                    2,
                )
                .expect("column lanes");
            (
                take_sub_box_key_comparisons(),
                per_call_elements(&lanes.inner.prog),
            )
        };
        for (referenced, nested) in [(false, false), (true, false), (true, true)] {
            let ((small_build, small_eval), (large_build, large_eval)) = (
                measure(8, referenced, nested),
                measure(32, referenced, nested),
            );
            // Allow extra comparisons from hash collisions as the table grows.
            assert!(
                large_build <= 5 * small_build
                    && (referenced || (small_build > 0 && large_build > 0)),
                "sub-box key comparisons: {small_build} to {large_build}"
            );
            assert!(
                small_eval > 0 && large_eval <= 4 * small_eval,
                "referenced={referenced}: tape writes: {small_eval} to {large_eval}"
            );
        }
    }

    #[test]
    fn referenced_broadcast_uses_the_bound_array_extent() {
        let mut defs = json!({
            "first": {"params":["x"], "body":{
                "op":"makearray", "args":[], "regions":[[[1,1]]],
                "values":[{"op":"index","args":["x",1]}]}},
            "sum": {"params":["q"], "body":{
                "op":"broadcast", "fn":"+", "args":[
                    {"op":"apply_operator","name":"first","args":[],"bindings":{"x":"q"}}, "q"
                ]}}
        });
        let check = |defs: &serde_json::Value| {
            let ops = Instances::new(crate::operator_refs::OperatorRegistry::from_json(
                defs.as_object().unwrap(),
            ));
            let base: Expr = serde_json::from_value(json!({"op":"*", "args":[2,
                {"op":"apply_operator","name":"sum","args":[],"bindings":{"q":"u"}}
            ]}))
            .unwrap();
            let plan = element_plan(&HashMap::new(), &ops, &base, 0, &|e| match e {
                Expr::Variable(v) if v == "u" => Some(DimU::from_slice(&[5])),
                Expr::Integer(_) | Expr::Number(_) => Some(DimU::new()),
                _ => None,
            })
            .unwrap();
            assert_eq!(plan.extents(), &[5]);
        };
        check(&defs);
        defs["next"] = json!({"params":["i"], "body":{"op":"+","args":["i",1]}});
        // A referenced subscript, then a referenced gather base, beside the broadcast.
        let next = json!({"op":"apply_operator","name":"next","args":[],"bindings":{"i":1}});
        let first = json!({"op":"apply_operator","name":"first","args":[],"bindings":{"x":"q"}});
        let broadcast = defs["sum"]["body"].take();
        for gather in [json!(["q", next]), json!([first, 1])] {
            defs["sum"]["body"] =
                json!({"op":"+", "args":[broadcast, {"op":"index","args":gather}]});
            check(&defs);
        }
    }

    #[test]
    fn shared_operator_axes_visit_each_body_once() {
        let mut defs = json!({"op0":{"params":["x","i"],"body":{"op":"index","args":["x","i"]}}});
        let call = |level: usize, x: &str| json!({"op":"apply_operator","name":format!("op{level}"),"args":[],"bindings":{"x":x,"i":"i"}});
        for level in 1..=10 {
            let child = call(level - 1, "x");
            defs[format!("op{level}")] =
                json!({"params":["x","i"],"body":{"op":"+","args":[child,child]}});
        }
        let ops = Instances::new(crate::operator_refs::OperatorRegistry::from_json(
            defs.as_object().unwrap(),
        ));
        let expr: Expr =
            serde_json::from_value(json!({"op":"+","args":[call(10,"a"),call(10,"b")]})).unwrap();
        let mut search = AxisSearch {
            axes: &HashMap::new(),
            ops: &ops,
            memo: HashMap::new(),
            visits: 0,
        };
        let mut reads = HashSet::new();
        search.subscript_sets(&expr, "i", &mut reads);
        assert_eq!(search.visits, 11);
        for name in ["a", "b"] {
            assert!(reads.contains(&AxisRead::Array(name.into(), 0, 1)));
        }
    }

    #[test]
    fn nested_references_infer_each_binding_once() {
        let defs = json!({"half": {"params":["x"], "body":{"op":"+", "args":[
            {"op":"*","args":[0.5,"x"]}, {"op":"*","args":[0.5,"x"]}]}}});
        let ops = Instances::new(crate::operator_refs::OperatorRegistry::from_json(
            defs.as_object().unwrap(),
        ));
        let mut e = json!("u");
        for _ in 0..20 {
            e = json!({"op":"apply_operator","name":"half","args":[],"bindings":{"x":e}});
        }
        let base: Expr = serde_json::from_value(json!({"op":"*", "args":[2, e]})).unwrap();
        let reads = std::cell::Cell::new(0);
        let plan = element_plan(&HashMap::new(), &ops, &base, 0, &|e| match e {
            Expr::Variable(v) if v == "u" => {
                reads.set(reads.get() + 1);
                Some(DimU::from_slice(&[5]))
            }
            Expr::Integer(_) | Expr::Number(_) => Some(DimU::new()),
            _ => None,
        })
        .unwrap();
        assert_eq!(plan.extents(), &[5]);
        assert_eq!(reads.get(), 1, "one binding chain reads `u` once");
    }

    #[test]
    fn referenced_prefix_scan_keeps_linear_lane_work() {
        // `scaled`: nothing, or the scan's factor bound to a scalar state or
        // to an expression of it.
        let measure = |n, referenced, scaled: Option<&str>, cap: usize| {
            let mut doc = json!({
                "esm": "2.6.0", "metadata": {"name": "lane_scan"},
                "index_sets": {"z": {"kind": "interval", "size": n}},
                "models": {"M": {
                    "variables": {
                        "u": {"type": "unknown", "shape": ["z"], "default": 1.0},
                        "sum": {"type": "unknown", "shape": ["z"]}
                    },
                    "equations": [
                        {"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": "sum"},
                        {"lhs": "sum", "rhs": {
                            "op": "faq", "args": [], "output_idx": ["k"],
                            "ranges": {"j": {"from": "z"}, "k": {"from": "z"}},
                            "expr": {"op": "index", "args": ["u", "j"]},
                            "filter": {"op": "<=", "args": ["j", "k"]}
                        }}
                    ]
                }}
            });
            if referenced {
                let model = &mut doc["models"]["M"];
                let mut body = model["equations"][1]["rhs"].take();
                body["expr"]["args"][0] = json!("q");
                let mut params = vec!["q"];
                let mut bindings = json!({"q": "u"});
                if let Some(factor) = scaled {
                    model["variables"]["scale"] = json!({"type": "unknown", "default": 1.0});
                    model["equations"].as_array_mut().unwrap().push(json!({
                        "lhs": {"op": "D", "args": ["scale"], "wrt": "t"}, "rhs": 0.0
                    }));
                    body["expr"] = json!({"op": "*", "args": ["factor", body["expr"].take()]});
                    params.push("factor");
                    bindings["factor"] = match factor {
                        "name" => json!("scale"),
                        _ => json!({"op": "*", "args": [2.0, "scale"]}),
                    };
                }
                model["operators"] = json!({"scan": {"params": params, "body": body}});
                model["equations"][1]["rhs"] = json!({
                    "op": "apply_operator", "args": [], "name": "scan", "bindings": bindings
                });
                if scaled == Some("nested") {
                    model["variables"]["b"] = json!({"type":"parameter", "default":2.0});
                    let mut scan = model["equations"][1]["rhs"].take();
                    scan["bindings"] = json!({"q":"x", "factor":{"op":"*", "args":["b","s"]}});
                    model["operators"]["outer"] = json!({"params":["x","b","s"],"body":scan});
                    model["equations"][1]["rhs"] = json!({
                        "op":"apply_operator","args":[],"name":"outer",
                        "bindings":{"x":"u","b":"b","s":"scale"}
                    });
                }
            } else {
                let rhs = &mut doc["models"]["M"]["equations"][1]["rhs"];
                *rhs = json!({
                    "op": "makearray", "args": [], "regions": [[[1, n]]],
                    "values": [rhs.take()]
                });
            }
            let prob = crate::esm_problem(
                &doc,
                (0.0, 1.0),
                crate::ProblemOptions {
                    compiler: Some(crate::Compiler::Native),
                    ..Default::default()
                },
            )
            .expect("whole-domain program");
            let prog = crate::rhs_program(&prob).unwrap();
            let lanes = prog
                .lanes(LaneKind::Columns { sets: vec![] }, cap)
                .expect("column lanes");
            let layout = lanes.layout();
            let offset =
                |name: &str| layout.u.iter().find(|b| b.name == name).unwrap().offset * cap;
            let mut u = vec![0.0; layout.u_len];
            let start = offset("M.u");
            for l in 0..cap {
                if scaled.is_some() {
                    u[offset("M.scale") + l] = (l + 1) as f64;
                }
                for k in 0..n {
                    u[start + k * cap + l] = if l == 0 { 1.0 } else { (k + 1) as f64 };
                }
            }
            let mut du = vec![0.0; u.len()];
            lanes
                .eval_into(
                    &u,
                    &[],
                    if scaled == Some("nested") {
                        &[2.0]
                    } else {
                        &[]
                    },
                    0.0,
                    &prog.default_forcing(),
                    &[],
                    cap,
                    &mut du,
                    &mut lanes.new_workspace(),
                )
                .unwrap();
            for k in 1..=n {
                for l in 0..cap {
                    let scale = match scaled {
                        None => 1,
                        Some("name") => l + 1,
                        Some(_) => 2 * (l + 1),
                    };
                    let sum = if l == 0 { k } else { k * (k + 1) / 2 };
                    assert_eq!(du[start + cap * (k - 1) + l], (scale * sum) as f64);
                }
            }
            let tape = &lanes.inner.prog;
            assert!(
                std::iter::once(tape.as_ref())
                    .chain(tape.funcs.iter().map(Arc::as_ref))
                    .any(|t| t.instrs.iter().any(|i| match i {
                        Instr::Scan { .. } => true,
                        Instr::Fused { spec } => t.fused[*spec as usize].micro.iter().any(
                            |m| matches!(m, crate::simulate_array::tape::MicroOp::Scan { .. })
                        ),
                        _ => false,
                    }))
            );
            per_call_elements(tape)
        };
        for (referenced, scaled) in [
            (false, None),
            (true, None),
            (true, Some("name")),
            (true, Some("expression")),
            (true, Some("nested")),
        ] {
            let work = |n, cap| measure(n, referenced, scaled, cap);
            let base = work(16, 2);
            assert!(
                work(64, 2) <= 4 * base && work(16, 8) <= 4 * base && work(16, 32) <= 16 * base,
                "referenced={referenced}, scaled={scaled:?}: {base} element operations at 16 \
                 levels and 2 lanes, {} at 64 levels, {} at 8 lanes, {} at 32",
                work(64, 2),
                work(16, 8),
                work(16, 32)
            );
        }
    }

    /// Whether a contraction is listed depends on the box of one lane, not on
    /// how many lanes run together: a box near the analysis limit is listed at
    /// one lane and at eight, and its values keep their bits.
    #[test]
    fn a_sparse_contraction_is_listed_at_any_number_of_lanes() {
        const N: usize = 1000;
        let band = |v: serde_json::Value| {
            json!({
                "op": "faq", "args": [], "output_idx": ["k"],
                "ranges": {"j": {"from": "z"}, "k": {"from": "z"}},
                "expr": {"op": "*", "args": [
                    {"op": "ifelse", "args": [
                        {"op": "<=", "args": [
                            {"op": "abs", "args": [{"op": "-", "args": ["j", "k"]}]}, 1]},
                        0.3, 0]},
                    {"op": "index", "args": [v, "j"]}
                ]}
            })
        };
        for (referenced, uneven) in [(false, false), (true, false), (false, true)] {
            let rhs = if uneven {
                // Sampling the expanded box at eight lanes used to hit row 501.
                json!({"op":"faq","args":[],"output_idx":["k"],
                    "ranges":{"j":{"from":"z"},"k":{"from":"z"}},
                    "expr":{"op":"index","args":["u","j"]},
                    "filter":{"op":"==","args":["k",501]}})
            } else if referenced {
                json!({"op": "apply_operator", "args": [], "name": "band", "bindings": {"q": "u"}})
            } else {
                band(json!("u"))
            };
            let doc = json!({
                "esm": "2.6.0", "metadata": {"name": "lane_band"},
                "index_sets": {"z": {"kind": "interval", "size": N}},
                "models": {"M": {
                    "variables": {
                        "u": {"type": "unknown", "shape": ["z"], "default": 1.0},
                        "sum": {"type": "unknown", "shape": ["z"]}
                    },
                    "operators": {"band": {"params": ["q"], "body": band(json!("q"))}},
                    "equations": [
                        {"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": "sum"},
                        {"lhs": "sum", "rhs": rhs}
                    ]
                }}
            });
            let options = crate::ProblemOptions {
                compiler: Some(crate::Compiler::Native),
                ..Default::default()
            };
            let prob = crate::esm_problem(&doc, (0.0, 1.0), options).expect("whole program");
            let prog = crate::rhs_program(&prob).unwrap();
            let measure = |n: usize| {
                let lanes = prog
                    .lanes(LaneKind::Columns { sets: vec![] }, n)
                    .unwrap_or_else(|e| panic!("{n} lanes, uneven {uneven}: {e}"));
                let u: Vec<f64> = (0..N)
                    .flat_map(|k| (0..n).map(move |l| 1.0 / (1 + k + 7 * l) as f64))
                    .collect();
                let mut du = vec![0.0; n * N];
                let mut ws = lanes.new_workspace();
                let forcing = prog.default_forcing();
                lanes
                    .eval_into(&u, &[], &[], 0.0, &forcing, &[], n, &mut du, &mut ws)
                    .unwrap();
                let at = |k: usize, l: usize| 0.3 * (1.0 / (1 + k + 7 * l) as f64);
                for l in 0..n {
                    for k in 0..N {
                        let want = if uneven {
                            if k == 500 {
                                (0..N).fold(0.0, |s, j| s + u[j * n + l])
                            } else {
                                0.0
                            }
                        } else {
                            (k.saturating_sub(1)..(k + 2).min(N)).fold(0.0, |s, j| s + at(j, l))
                        };
                        assert_eq!(
                            du[k * n + l].to_bits(),
                            want.to_bits(),
                            "lane {l}, cell {k}"
                        );
                    }
                }
                let mut passes = lanes.passes().iter();
                passes
                    .find(|p| p.name == "sparse_contraction")
                    .expect("the pass's record")
                    .fired
            };
            assert_eq!(measure(1), 1, "referenced: {referenced}");
            assert_eq!(measure(3), 1, "referenced: {referenced}");
            assert_eq!(measure(8), 1, "referenced: {referenced}");
        }
    }

    /// A lane call's work and a workspace's storage do not grow with the
    /// domain: an observed of `t` is computed per lane, and the whole-domain
    /// observed of the data lives once, in the shared gather context.
    #[test]
    fn a_lane_call_costs_its_lanes_not_the_domain() {
        let measure = |nlon: i64| {
            let prog = data_and_time_program(nlon);
            let lanes = prog
                .lanes(
                    LaneKind::Cells {
                        sets: vec!["lon".into(), "lat".into(), "lev".into()],
                    },
                    4,
                )
                .expect("lanes");
            let inner = &*lanes.inner;
            assert!(matches!(inner.timing, LaneTime::PerLane));
            let gather = Arc::clone(&inner.shared.state.lock().unwrap().ctx.prog);
            (
                per_call_elements(&inner.prog),
                inner.prog.slab.total_elems,
                per_call_elements(&gather),
                gather.slab.total_elems,
            )
        };
        let (small, large) = (measure(6), measure(60));
        assert!(small.0 > 0);
        assert_eq!(small.0, large.0, "a lane call's work grows with the domain");
        assert_eq!(small.1, large.1, "a lane workspace grows with the domain");
        assert_eq!(small.2, large.2, "a gather's work grows with the domain");
        // The shared gather context holds the whole-domain observed.
        assert!(large.3 > small.3);
    }

    /// A pointwise decay forced by `G = faq_m F[m, j]`, a whole-domain
    /// state-free observed of the forcing buffer `F[lon, lat]` (each cell
    /// sums over the whole `lon` axis): the gather program's SEGMENT
    /// section computes it.
    fn forced_observed_program(nlon: i64) -> RhsProgram {
        let refresh =
            json!({"kind": "schedule", "interval": 60.0, "handler": {"handler_id": "reload"}});
        let r2 = json!({"i": {"from": "lon"}, "j": {"from": "lat"}});
        let ix = |v: &str, s: &[&str]| {
            let mut args = vec![json!(v)];
            args.extend(s.iter().map(|x| json!(x)));
            json!({"op": "index", "args": args})
        };
        let doc = json!({
            "esm": "2.0.0",
            "metadata": {"name": "lane_forced", "authors": ["test"]},
            "index_sets": {
                "lon": {"kind": "interval", "size": nlon},
                "lat": {"kind": "interval", "size": 3}
            },
            "models": {"M": {
                "variables": {
                    "A": {"type": "unknown", "units": "1", "shape": ["lon", "lat"],
                          "default": 1.0},
                    "G": {"type": "unknown", "units": "1", "shape": ["lon", "lat"]},
                    "F": {"type": "parameter", "units": "1", "shape": ["lon", "lat"],
                          "default": 0.25, "update": refresh},
                    "k": {"type": "parameter", "units": "1/s", "default": 0.1}
                },
                "equations": [
                    {"lhs": "G", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                        "ranges": r2,
                        "expr": {"op": "faq", "args": [], "output_idx": [],
                            "ranges": {"m": {"from": "lon"}},
                            "expr": {"op": "*", "args": [ix("F", &["m", "j"]),
                                {"op": "+", "args": [1.0, "i"]}]}}}},
                    {"lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"], "ranges": r2,
                             "expr": {"op": "D", "args": [ix("A", &["i", "j"])], "wrt": "t"}},
                     "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"], "ranges": r2,
                        "expr": {"op": "+", "args": [
                            {"op": "*", "args": [{"op": "-", "args": ["k"]}, ix("A", &["i", "j"])]},
                            {"op": "*", "args": [{"op": "cos", "args": ["t"]},
                                ix("G", &["i", "j"])]}]}}}
                ]
            }}
        });
        let prob = crate::esm_problem(
            crate::ProblemInput::Json(&doc),
            (0.0, 1.0),
            crate::ProblemOptions {
                compiler: Some(crate::Compiler::Native),
                ..Default::default()
            },
        )
        .expect("builds");
        crate::rhs_program(&prob).expect("program")
    }

    #[test]
    fn lane_forcing_signature_does_not_keep_default_buffers_alive() {
        let prog = forced_observed_program(5);
        let defaults = prog.default_forcing().liveness();
        let lanes = prog.lanes(LaneKind::Columns { sets: vec![] }, 3).unwrap();
        let owned = prog
            .lanes_with_arrays(LaneKind::Columns { sets: vec![] }, 3, &["M.F".to_owned()])
            .unwrap();
        drop(prog);
        assert!(defaults.upgrade().is_none());
        assert_eq!(lanes.forcing_slots()[0].shape, [5, 3]);
        assert_eq!(owned.forcing_slots()[0].shape, [3, 5, 3]);
        assert!(owned.forcing_set(vec![vec![1.0; 15].into()]).is_err());
        let set = owned.forcing_set(vec![vec![2.0; 45].into()]).unwrap();
        assert_eq!(set.buffer(0), &[2.0; 45]);
    }

    /// Calls that alternate between forcing sets (a lane pool straddling a
    /// forcing refresh) compute the whole-domain observeds of the data once
    /// per set, not once per switch, and every lane still equals the
    /// whole-domain program at its cell and time, bit for bit. A dropped
    /// set's kept slab is dropped.
    #[test]
    fn alternating_forcing_sets_prime_the_gather_once_per_set() {
        use crate::simulate_array::tape::section_primes;
        let (nlon, nlat) = (5usize, 3usize);
        let prog = forced_observed_program(nlon as i64);
        let k = prog
            .forcing_slots()
            .iter()
            .position(|s| s.name.ends_with("F"))
            .expect("a slot for F");
        let fa = prog.default_forcing();
        let buf =
            |s: f64| -> Arc<[f64]> { (0..nlon * nlat).map(|i| s + 0.125 * i as f64).collect() };
        let fb = fa.replace(k, buf(1.0)).expect("replace");
        let p = prog
            .parameter_vector(&std::collections::HashMap::new())
            .expect("p");
        let cap = 4;
        let lanes = prog
            .lanes(
                LaneKind::Cells {
                    sets: vec!["lon".into(), "lat".into()],
                },
                cap,
            )
            .expect("lanes");
        assert!(lanes.n_lane_inputs() > 0);
        let kept = || {
            lanes
                .inner
                .shared
                .state
                .lock()
                .unwrap()
                .ctx
                .primed_segments()
                .len()
        };
        let u: Vec<f64> = (0..nlon * nlat).map(|i| 0.5 + 0.01 * i as f64).collect();
        // The whole-domain value of lane cell (i, j) at time t with set fs.
        let whole = |t: f64, fs: &ForcingSet| -> Vec<f64> {
            let mut ws = prog.new_workspace();
            let mut du = vec![f64::NAN; u.len()];
            prog.eval_into(&u, &[], &p, t, fs, &mut du, &mut ws)
                .expect("whole");
            du
        };
        let mut ws = lanes.new_workspace();
        let mut inputs = lanes.lane_inputs();
        let lay = lanes.layout().clone();
        let mut ld = vec![0.0; lay.u_len];
        let mut lu = vec![0.0; lay.u_len];
        let la = vec![0.0; lay.aux_len];
        for call in 0..8usize {
            let fs = if call % 2 == 0 { &fa } else { &fb };
            let mut cells = Vec::new();
            for l in 0..cap {
                let c = (call * 7 + l * 4) % (nlon * nlat);
                let (i, j) = (c % nlon, c / nlon);
                cells.extend([1 + i as i32, 1 + j as i32]);
                lu[l] = u[c];
            }
            let ts: Vec<f64> = (0..cap)
                .map(|l| 0.1 * call as f64 + 0.03 * l as f64)
                .collect();
            if call % 4 < 2 {
                lanes
                    .eval_times_into(&lu, &la, &p, &ts, fs, &cells, cap, &mut ld, &mut ws)
                    .expect("lanes");
            } else {
                lanes
                    .gather_lane_inputs(&mut inputs, &p, ts[0], fs, &cells, cap)
                    .expect("gather");
                lanes
                    .eval_gathered_times_into(
                        &lu, &la, &inputs, &p, &ts, &cells, cap, &mut ld, &mut ws,
                    )
                    .expect("gathered");
            }
            for l in 0..cap {
                let c = (call * 7 + l * 4) % (nlon * nlat);
                let w = whole(ts[l], fs);
                assert_eq!(
                    ld[l].to_bits(),
                    w[c].to_bits(),
                    "call {call}, lane {l}, cell {c}"
                );
            }
        }
        assert_eq!(kept(), 2, "a primed slab per set");
        // Count the gather's primes alone: alternate the sets again, on the
        // gather only.
        let before_g = section_primes();
        for call in 0..6 {
            let fs = if call % 2 == 0 { &fa } else { &fb };
            lanes
                .gather_lane_inputs(&mut inputs, &p, 0.0, fs, &[1, 1], 1)
                .expect("gather");
        }
        let after_g = section_primes();
        assert_eq!(
            (after_g.0 - before_g.0, after_g.1 - before_g.1),
            (0, 0),
            "a gather on a set already primed re-ran a primed section"
        );
        // A dropped set's context serves the next set: still two contexts.
        drop(fb);
        let fc = fa.replace(k, buf(2.0)).expect("replace");
        lanes
            .gather_lane_inputs(&mut inputs, &p, 0.0, &fc, &[1, 1], 1)
            .expect("gather");
        assert_eq!(kept(), 2, "a dropped set's slab is dropped");
        let w = whole(0.0, &fc);
        lu[0] = u[0];
        lanes
            .eval_gathered_times_into(&lu, &la, &inputs, &p, &[0.0], &[1, 1], 1, &mut ld, &mut ws)
            .expect("gathered");
        assert_eq!(
            ld[0].to_bits(),
            w[0].to_bits(),
            "the reused context's value"
        );
        // Many live sets (a driver holding a week of forcing windows) keep
        // no more than the bound, and each still evaluates bit for bit.
        let many: Vec<ForcingSet> = (0..6)
            .map(|s| fa.replace(k, buf(3.0 + s as f64)).expect("replace"))
            .collect();
        for round in 0..2 {
            for fs in &many {
                lanes
                    .gather_lane_inputs(&mut inputs, &p, 0.0, fs, &[1, 1], 1)
                    .expect("gather");
                lanes
                    .eval_gathered_times_into(
                        &lu,
                        &la,
                        &inputs,
                        &p,
                        &[0.0],
                        &[1, 1],
                        1,
                        &mut ld,
                        &mut ws,
                    )
                    .expect("gathered");
                let w = whole(0.0, fs);
                assert_eq!(ld[0].to_bits(), w[0].to_bits(), "round {round}");
                assert!(kept() <= 3, "kept {} slabs", kept());
            }
        }
        assert!(
            lanes.inner.shared.state.lock().unwrap().sets.len() <= 3,
            "the live-set list follows what the context holds"
        );
        // With exports active an exchange would skip the SEGMENT section's
        // publishes, so every switch runs the section again.
        lanes
            .inner
            .shared
            .state
            .lock()
            .unwrap()
            .ctx
            .set_exports_active(true);
        let before_x = section_primes();
        for call in 0..4 {
            let fs = &many[call % 2];
            lanes
                .gather_lane_inputs(&mut inputs, &p, 0.0, fs, &[1, 1], 1)
                .expect("gather");
        }
        let after_x = section_primes();
        assert_eq!(after_x.0 - before_x.0, 0);
        assert_eq!(after_x.1 - before_x.1, 4, "no exchange while exporting");
    }

    /// An observed of `t` declared with no shape,
    /// `E = faq_{i,j} cos(t + i + 0.5 j)` over `lon x lat`, in a document that also declares index
    /// sets of `lon`'s and `lat`'s sizes (`gf_lon`, `ring_y`): no axis of
    /// `E` can be named by its size alone, only by the axes the build
    /// inferred for it. `a_shaped`: whether the state `A` is declared over
    /// `lon x lat`, or with no shape and those axes inferred from its
    /// equation.
    fn ambiguous_time_observed_program(nlon: i64, a_shaped: bool) -> RhsProgram {
        let r2 = json!({"i": {"from": "lon"}, "j": {"from": "lat"}});
        let ix = |v: &str, s: &[&str]| {
            let mut args = vec![json!(v)];
            args.extend(s.iter().map(|x| json!(x)));
            json!({"op": "index", "args": args})
        };
        let a = if a_shaped {
            json!({"type": "unknown", "units": "1", "shape": ["lon", "lat"], "default": 1.0})
        } else {
            json!({"type": "unknown", "units": "1", "default": 1.0})
        };
        let doc = json!({
            "esm": "1.2.0",
            "metadata": {"name": "lane_ambiguous", "authors": ["test"]},
            "index_sets": {
                "lon": {"kind": "interval", "size": nlon},
                "lat": {"kind": "interval", "size": 3},
                "gf_lon": {"kind": "interval", "size": nlon},
                "ring_y": {"kind": "interval", "size": 3}
            },
            "models": {"M": {
                "variables": {
                    "A": a,
                    "E": {"type": "unknown", "units": "1"},
                    "k": {"type": "parameter", "units": "1/s", "default": 0.1}
                },
                "equations": [
                    {"lhs": "E", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                        "ranges": r2,
                        "expr": {"op": "cos", "args": [{"op": "+", "args": [
                            "t", "i", {"op": "*", "args": [0.5, "j"]}]}]}}},
                    {"lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"], "ranges": r2,
                             "expr": {"op": "D", "args": [ix("A", &["i", "j"])], "wrt": "t"}},
                     "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"], "ranges": r2,
                        "expr": {"op": "+", "args": [
                            {"op": "*", "args": [{"op": "-", "args": ["k"]}, ix("A", &["i", "j"])]},
                            ix("E", &["i", "j"])]}}}
                ]
            }}
        });
        let prob = crate::esm_problem(
            crate::ProblemInput::Json(&doc),
            (0.0, 1.0),
            crate::ProblemOptions {
                compiler: Some(crate::Compiler::Native),
                ..Default::default()
            },
        )
        .expect("builds");
        crate::rhs_program(&prob).expect("program")
    }

    /// An observed of `t` declared with no shape keeps its lane form when
    /// its axes' sizes are shared by other index sets: the lane program
    /// reads each lane's own time, and lanes at mixed times equal the
    /// whole-domain program at their cell and time, bit for bit.
    #[test]
    fn an_undeclared_observed_of_t_over_ambiguous_sizes_is_per_lane() {
        lanes_at_mixed_times_match_whole(true);
    }

    /// The same, with the state the observed feeds also declared with no
    /// shape: its axes are those the build inferred from its equation.
    #[test]
    fn an_undeclared_state_over_ambiguous_sizes_is_per_lane() {
        lanes_at_mixed_times_match_whole(false);
    }

    fn lanes_at_mixed_times_match_whole(a_shaped: bool) {
        let (nlon, nlat) = (5usize, 3usize);
        let prog = ambiguous_time_observed_program(nlon as i64, a_shaped);
        // `A` is the only state, column-major over `lon x lat`.
        let a_at = |i: usize, j: usize| i + nlon * j;
        let p = prog
            .parameter_vector(&std::collections::HashMap::new())
            .expect("p");
        let fs = prog.default_forcing();
        let cap = 4;
        let lanes = prog
            .lanes(
                LaneKind::Cells {
                    sets: vec!["lon".into(), "lat".into()],
                },
                cap,
            )
            .expect("lanes");
        assert!(
            matches!(lanes.inner.timing, LaneTime::PerLane),
            "the lane program evaluates once per call: {:?}",
            match &lanes.inner.timing {
                LaneTime::Once(r) => r.clone(),
                LaneTime::PerLane => None,
            }
        );
        let u: Vec<f64> = (0..nlon * nlat).map(|i| 0.5 + 0.01 * i as f64).collect();
        let whole = |t: f64| -> Vec<f64> {
            let mut ws = prog.new_workspace();
            let mut du = vec![f64::NAN; u.len()];
            prog.eval_into(&u, &[], &p, t, &fs, &mut du, &mut ws)
                .expect("whole");
            du
        };
        let mut ws = lanes.new_workspace();
        let lay = lanes.layout().clone();
        let mut ld = vec![0.0; lay.u_len];
        let mut lu = vec![0.0; lay.u_len];
        let la = vec![0.0; lay.aux_len];
        for call in 0..4usize {
            let mut cells = Vec::new();
            let mut at = Vec::new();
            for l in 0..cap {
                let c = (call * 7 + l * 4) % (nlon * nlat);
                let (i, j) = (c % nlon, c / nlon);
                cells.extend([1 + i as i32, 1 + j as i32]);
                lu[l] = u[a_at(i, j)];
                at.push(a_at(i, j));
            }
            let ts: Vec<f64> = (0..cap)
                .map(|l| 0.1 * call as f64 + 0.37 * l as f64)
                .collect();
            lanes
                .eval_times_into(&lu, &la, &p, &ts, &fs, &cells, cap, &mut ld, &mut ws)
                .expect("lanes at mixed times");
            for l in 0..cap {
                let w = whole(ts[l]);
                assert_eq!(ld[l].to_bits(), w[at[l]].to_bits(), "call {call}, lane {l}");
            }
        }
    }

    /// `cells` lanes over no index set (a model of 0-d states, which
    /// EarthSciIntegrator runs under `dt_scope: cell`): each lane is the
    /// whole model, its states, its observed of a state and `t` its own.
    #[test]
    fn lanes_over_no_index_set_run_a_scalar_model() {
        let doc = json!({
            "esm": "1.2.0",
            "metadata": {"name": "scalar_lanes", "authors": ["test"]},
            "models": {"M": {
                "variables": {
                    "u": {"type": "unknown", "units": "1", "default": 1.0},
                    "v": {"type": "unknown", "units": "1", "default": 2.0},
                    "w": {"type": "unknown", "units": "1"},
                    "k": {"type": "parameter", "units": "1/s", "default": 2.0}
                },
                "equations": [
                    {"lhs": "w", "rhs": {"op": "*", "args": ["u", "v"]}},
                    {"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                     "rhs": {"op": "+", "args": [
                        {"op": "*", "args": [{"op": "-", "args": ["k"]}, "u"]},
                        {"op": "sin", "args": [{"op": "*", "args": [3.0, "t"]}]}]}},
                    {"lhs": {"op": "D", "args": ["v"], "wrt": "t"},
                     "rhs": {"op": "-", "args": ["w", "v"]}}
                ]
            }}
        });
        let prob = crate::esm_problem(
            crate::ProblemInput::Json(&doc),
            (0.0, 1.0),
            crate::ProblemOptions {
                compiler: Some(crate::Compiler::Native),
                ..Default::default()
            },
        )
        .expect("builds");
        let prog = crate::rhs_program(&prob).expect("program");
        let p = prog
            .parameter_vector(&std::collections::HashMap::new())
            .expect("p");
        let fs = prog.default_forcing();
        let cap = 3;
        let lanes = prog
            .lanes(LaneKind::Cells { sets: vec![] }, cap)
            .expect("lanes over no index set");
        let lay = lanes.layout().clone();
        assert_eq!(lay.u_len, 2 * cap);
        let block = |name: &str| lay.block(name).expect("block").offset * cap;
        let (bu, bv) = (block("M.u"), block("M.v"));
        let at = |name: &str| {
            prog.state_layout()
                .iter()
                .find(|b| b.name == name)
                .expect("state")
                .flat_offset
        };
        let (iu, iv) = (at("M.u"), at("M.v"));
        let n = prog.n_states();
        let mut lu = vec![0.0; lay.u_len];
        let mut ld = vec![0.0; lay.u_len];
        let ts = [0.0, 0.4, 1.3];
        for l in 0..cap {
            lu[bu + l] = 0.5 + l as f64;
            lu[bv + l] = -1.0 + 0.25 * l as f64;
        }
        let mut ws = lanes.new_workspace();
        lanes
            .eval_times_into(&lu, &[], &p, &ts, &fs, &[], cap, &mut ld, &mut ws)
            .expect("lanes");
        for l in 0..cap {
            let mut u = vec![0.0; n];
            u[iu] = lu[bu + l];
            u[iv] = lu[bv + l];
            let mut du = vec![f64::NAN; u.len()];
            let mut whole = prog.new_workspace();
            prog.eval_into(&u, &[], &p, ts[l], &fs, &mut du, &mut whole)
                .expect("whole");
            assert_eq!(ld[bu + l].to_bits(), du[iu].to_bits(), "u, lane {l}");
            assert_eq!(ld[bv + l].to_bits(), du[iv].to_bits(), "v, lane {l}");
        }
        // One time for every lane: the call of one `t`.
        lanes
            .eval_into(&lu, &[], &p, 0.4, &fs, &[], cap, &mut ld, &mut ws)
            .expect("lanes at one time");
        // A cell row is refused: these lanes have none.
        assert!(
            lanes
                .eval_into(&lu, &[], &p, 0.4, &fs, &[1], 1, &mut ld, &mut ws)
                .is_err()
        );
    }
}

#[cfg(test)]
mod membership_tests {
    use super::*;
    use serde_json::json;

    fn e(v: serde_json::Value) -> Expr {
        serde_json::from_value(v).expect("expression")
    }

    /// `regions::membership` over the lane subscript `i` (lane set `lev`, 4
    /// cells) and, for rank 2, the loop symbol `j`.
    fn lower(regions: serde_json::Value, values: Vec<serde_json::Value>) -> Result<Expr, String> {
        let regions: Vec<Vec<[RegionBound; 2]>> = serde_json::from_value(regions).expect("regions");
        let rank = regions[0].len();
        let subs: Vec<Expr> = ["i", "j"][..rank].iter().map(|s| e(json!(s))).collect();
        let lane_of: Vec<Option<String>> = (0..rank)
            .map(|d| (d == 0).then(|| "lev".to_string()))
            .collect();
        let axes = HashMap::from([("x".to_string(), vec![Some("lev".to_string())])]);
        let sizes = HashMap::from([("lev".to_string(), 4)]);
        let values: Vec<Expr> = values.into_iter().map(e).collect();
        regions::membership(&regions, &values, &subs, &lane_of, &axes, &sizes)
    }

    fn faq(
        output: &[&str],
        ranges: serde_json::Value,
        body: serde_json::Value,
    ) -> serde_json::Value {
        json!({"op": "faq", "args": [], "output_idx": output, "ranges": ranges, "expr": body})
    }

    #[test]
    fn faq_value_shifted_onto_its_own_range() {
        let v = faq(
            &["a"],
            json!({"a": [1, 2]}),
            json!({"op": "index", "args": ["B", "a"]}),
        );
        let out = lower(json!([[[1, 1]], [[2, 3]]]), vec![json!(0.5), v]).expect("lowers");
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains(r#"{"op":"+","args":["i",-1]}"#), "{s}");
    }

    #[test]
    fn faq_value_shorter_than_its_region_is_refused() {
        let v = faq(
            &["a"],
            json!({"a": [1, 2]}),
            json!({"op": "index", "args": ["B", "a"]}),
        );
        let err = lower(json!([[[1, 4]]]), vec![v]).unwrap_err();
        assert!(err.contains("does not run over its region"), "{err}");
    }

    #[test]
    fn strided_output_range_is_refused() {
        let v = faq(
            &["a"],
            json!({"a": [1, 2, 7]}),
            json!({"op": "index", "args": ["B", "a"]}),
        );
        let err = lower(json!([[[1, 4]]]), vec![v]).unwrap_err();
        assert!(err.contains("unit stride"), "{err}");
    }

    #[test]
    fn contraction_rebinding_a_subscript_is_refused() {
        let body = json!({"op": "*", "args": [
            {"op": "index", "args": ["B", "a"]},
            {"op": "index", "args": ["C", "j"]}]});
        let v = faq(&["a"], json!({"a": [1, 4], "j": [1, 3]}), body);
        let err = lower(json!([[[1, 4], [1, 1]]]), vec![v]).unwrap_err();
        assert!(err.contains("rebinds a subscript"), "{err}");
    }

    #[test]
    fn faq_value_with_distinct_is_refused() {
        let mut v = faq(
            &["a"],
            json!({"a": [1, 4]}),
            json!({"op": "index", "args": ["B", "a"]}),
        );
        v["distinct"] = json!(true);
        let err = lower(json!([[[1, 4]]]), vec![v]).unwrap_err();
        assert!(err.contains("distinct"), "{err}");
    }

    #[test]
    fn faq_value_with_an_operand_args_list_lowers() {
        // The same rule as a whole-array right-hand side: an `args` list of
        // operand names changes nothing; one naming a bound index is refused.
        let mut v = faq(
            &["a"],
            json!({"a": [1, 4]}),
            json!({"op": "index", "args": ["B", "a"]}),
        );
        v["args"] = json!(["B"]);
        let plain = faq(
            &["a"],
            json!({"a": [1, 4]}),
            json!({"op": "index", "args": ["B", "a"]}),
        );
        assert_eq!(
            lower(json!([[[1, 4]]]), vec![v.clone()]).expect("lowers"),
            lower(json!([[[1, 4]]]), vec![plain]).expect("lowers")
        );
        v["args"] = json!(["B", "a"]);
        let err = lower(json!([[[1, 4]]]), vec![v.clone()]).unwrap_err();
        assert!(err.contains("operand arrays"), "{err}");
        v["args"] = json!([{"op": "+", "args": ["B", 1]}]);
        let err = lower(json!([[[1, 4]]]), vec![v]).unwrap_err();
        assert!(err.contains("operand arrays"), "{err}");
    }

    /// Positions are absolute (esm-spec §4.3.2): regions starting past 1
    /// are read at their own coordinates, element 1 the uncovered 0, and an
    /// empty region is dropped, its value never read.
    #[test]
    fn regions_are_read_at_their_coordinates_and_empty_ones_dropped() {
        let in_ = |lo: i64, hi: i64| {
            json!({"op": "and", "args": [
                {"op": ">=", "args": ["i", lo]}, {"op": "<=", "args": ["i", hi]}]})
        };
        let want = e(json!({"op": "ifelse", "args": [in_(3, 4), 2.0,
            {"op": "ifelse", "args": [{"op": "==", "args": ["i", 2]}, 1.0, 0.0]}]}));
        let out = lower(json!([[[2, 2]], [[3, 4]]]), vec![json!(1.0), json!(2.0)]);
        assert_eq!(out, Ok(want.clone()));
        let misfit = faq(&["a"], json!({"a": [1, 9]}), json!("a"));
        let out = lower(
            json!([[[2, 2]], [[101, 100]], [[3, 4]]]),
            vec![json!(1.0), misfit, json!(2.0)],
        );
        assert_eq!(out, Ok(want));
    }

    #[test]
    fn thin_retarget_under_a_capturing_binder_is_refused() {
        // A value with a sum over `i` inside it: writing the lane subscript
        // `i` in for `x[1]` under that sum would be captured.
        let sum = json!({"op": "faq", "args": [], "ranges": {"i": [1, 3]}, "expr": {"op": "*",
            "args": [{"op": "index", "args": ["x", 1]}, {"op": "index", "args": ["B", "i"]}]}});
        let v = json!({"op": "+", "args": [1.0, sum]});
        let err = lower(json!([[[1, 1]]]), vec![v]).unwrap_err();
        assert!(err.contains("capture"), "{err}");
    }
}
