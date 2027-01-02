//! `cell_program` (API_SPEC §5.8, "Evaluation at cells"): a program evaluated
//! at a run-time list of cells, in the program's own layout.
//!
//! A cell is one combination of indices on a list of index sets, the cell
//! sets. A call takes the program's whole-domain inputs and a list of cells,
//! and writes, for each listed cell, every element of every written state that
//! lies on that cell, each equal bit for bit to the whole-domain evaluation
//! ([`RhsProgram::eval_into`]); every other element of `du` is left as it
//! was. It computes only what the listed cells depend on.
//!
//! The program is the lane program over the cell sets with every other axis
//! whole in each lane (a [`LaneKind::Columns`] lane program,
//! [`super::lanes`]): a lane is one cell. A state over exactly the cell sets
//! is one element per lane; a state over more is a column per lane; a state
//! that does not carry every cell set is left out when the program neither
//! reads it nor writes it anything but zero, and is not written by a call. A
//! call gathers each batch of cells from the whole-domain inputs into the
//! lane layout, evaluates it, and scatters the lanes back.

use super::forcing::{ForcingSet, RhsError, shape};
use super::{LaneKind, LaneProgram, RhsProgram, RhsWorkspace, TileBlock};
use crate::passes::Pass;
use crate::simulate::SimulateError;
use std::sync::{Arc, OnceLock};

/// Where a lane block's values sit in the whole-domain layout.
#[derive(Debug, Clone)]
struct CellCopy {
    /// The block's offset in the lane layout, in units of lanes.
    lane_offset: usize,
    /// Slot in the whole-domain buffer of the block's first element at a
    /// cell, before the cell's own offset: per element of the column, in
    /// the lane layout's element order.
    column: Vec<usize>,
    /// The whole-domain stride and storage origin of each cell set's axis.
    cell_axes: Vec<(usize, i64)>,
}

impl CellCopy {
    fn new(
        whole: &TileBlock,
        lane_offset: usize,
        sets: &[String],
        what: &str,
    ) -> Result<CellCopy, SimulateError> {
        let mut cell_axes = vec![(0usize, 0i64); sets.len()];
        let mut inner: Vec<(usize, i64, i64)> = Vec::new();
        for (d, set) in whole.sets.iter().enumerate() {
            let (lo, hi) = whole.storage[d];
            match sets.iter().position(|s| s == set) {
                Some(k) => cell_axes[k] = (whole.strides[d], lo),
                None => inner.push((whole.strides[d], lo, hi)),
            }
        }
        // A 0-d block (a state every lane holds in automatic tiling) is at the
        // same slot for every cell.
        if !whole.storage.is_empty() && sets.iter().any(|s| !whole.sets.contains(s)) {
            return Err(super::build_error(format!(
                "`cell_program`: the {what} block `{}` does not carry every cell set {sets:?}",
                whole.name
            )));
        }
        // The column, first inner axis fastest (the lane layout's order).
        let mut column = vec![whole.base];
        for &(stride, lo, hi) in &inner {
            let n = (hi - lo + 1).max(0) as usize;
            let mut next = Vec::with_capacity(column.len() * n);
            for j in 0..n {
                next.extend(column.iter().map(|&c| c + j * stride));
            }
            column = next;
        }
        Ok(CellCopy {
            lane_offset,
            column,
            cell_axes,
        })
    }

    /// The whole-domain offset of `cell` (1-based global indices).
    fn cell_offset(&self, cell: &[i32]) -> usize {
        self.cell_axes
            .iter()
            .zip(cell)
            .map(|(&(stride, lo), &c)| (i64::from(c) - lo) as usize * stride)
            .sum()
    }
}

/// A program evaluated at a run-time list of cells ([`RhsProgram::cell_program`]).
/// `Send + Sync + Clone`; it reads the forcing sets of the program it was
/// built from.
#[derive(Clone, Debug)]
pub struct CellProgram {
    lanes: LaneProgram,
    sets: Vec<String>,
    extents: Vec<i64>,
    u: Vec<CellCopy>,
    aux: Vec<CellCopy>,
    /// The blocks a call scatters back to the whole-domain output.
    du: Vec<CellCopy>,
    whole_u: usize,
    whole_aux: usize,
    /// The `smaller_batches` pass's lane programs, shared by every clone.
    smaller: Arc<SmallerBatches>,
    /// The lane program's pass records, with `smaller_batches`'s own.
    records: Vec<crate::passes::PassRecord>,
}

/// One capacity's lane program and where its blocks sit in the
/// whole-domain layout.
#[derive(Clone, Debug)]
struct Batch {
    lanes: LaneProgram,
    u: Vec<CellCopy>,
    aux: Vec<CellCopy>,
    du: Vec<CellCopy>,
}

/// The `smaller_batches` pass (a backend pass of the tape's cell programs):
/// the program at a quarter of its capacity, a sixteenth, and so on down to
/// one cell, so that a batch of fewer cells than the capacity runs at the smallest of
/// them that holds it, rather than computing the padding lanes up to the
/// full capacity. Each lane is computed exactly as at any other capacity
/// (`cell_program`'s values are the whole-domain evaluation's, bit for
/// bit), so only the work changes. Every program here has a fixed batch:
/// nothing about a program's shape depends on data. They are built
/// together, the first time a call has a batch one of them holds, and kept.
/// Steps of four rather than two: each smaller program costs a lane build
/// and a context of its own, and halving gains little over quartering (a
/// batch of `n` cells runs at most `4n` lanes instead of `2n`).
struct SmallerBatches {
    /// What they are built from; `None` with the pass off, for a capacity
    /// of one, and for the automatic column tiling.
    source: Option<(RhsProgram, Vec<usize>)>,
    /// In descending capacity. Empty when one of them could not be built:
    /// every batch then runs at the full capacity, with the same values.
    built: OnceLock<Vec<Batch>>,
}

impl std::fmt::Debug for SmallerBatches {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmallerBatches")
            .field(
                "capacities",
                &self.source.as_ref().map(|(_, c)| c.as_slice()),
            )
            .field("built", &self.built.get().map(Vec::len))
            .finish()
    }
}

/// The buffers of one capacity's batch: its lane program's workspace and
/// lane buffers.
struct BatchWs {
    ws: RhsWorkspace,
    u: Vec<f64>,
    aux: Vec<f64>,
    du: Vec<f64>,
}

impl BatchWs {
    fn of(lanes: &LaneProgram) -> BatchWs {
        let lay = lanes.layout();
        BatchWs {
            ws: lanes.new_workspace(),
            u: vec![0.0; lay.u_len],
            aux: vec![0.0; lay.aux_len],
            du: vec![0.0; lay.u_len],
        }
    }
}

/// Buffers for [`CellProgram::eval_cells_into`]: the lane program's
/// workspace and one batch's lane buffers, and those of the smaller
/// capacities' programs, made the first time each runs.
pub struct CellWorkspace {
    main: BatchWs,
    smaller: Vec<Option<BatchWs>>,
}

impl RhsProgram {
    /// This program at a run-time list of cells of the index sets `sets`
    /// (API_SPEC §5.8, "Evaluation at cells"), evaluated `capacity` cells at
    /// a time. `native` only. Refused (`compiler_refused_rule`) when a rule
    /// reads another cell of a state along a cell set; `range_box_invalid`
    /// when a set is not an interval index set of the program, or a state
    /// lacks a cell set and the program reads it or writes it rows other than
    /// zero.
    pub fn cell_program(
        &self,
        sets: &[String],
        capacity: usize,
    ) -> Result<CellProgram, SimulateError> {
        self.cell_program_inner(sets, capacity, false)
    }

    /// [`Self::cell_program`], also used by the program's automatic column
    /// tiling ([`super::column_tiles`]).
    pub(super) fn cell_program_inner(
        &self,
        sets: &[String],
        capacity: usize,
        automatic: bool,
    ) -> Result<CellProgram, SimulateError> {
        if sets.is_empty() {
            return Err(super::build_error(
                "`cell_program`: at least one cell set is needed".to_string(),
            ));
        }
        let kind = LaneKind::Columns {
            sets: sets.to_vec(),
        };
        let lanes = if automatic {
            if self.compiler() != crate::problem::Compiler::Native {
                return Err(super::native_only(self.compiler(), "lanes"));
            }
            super::lanes::build(self, &kind, capacity, true, &[], &[], &[], false)?
        } else {
            self.lanes(kind, capacity)?
        };
        let Batch { lanes, u, aux, du } = self.batch_of(lanes, sets)?;
        let whole = self.layout();
        let sizes = super::index_set_sizes(self.inner.flat());
        let on = !automatic && self.inner.passes.on(Pass::SmallerBatches);
        let mut smaller_caps = Vec::new();
        let mut c = capacity;
        while on && c > 1 {
            c = (c / 4).max(1);
            smaller_caps.push(c);
        }
        let mut records = lanes.passes().to_vec();
        if let Some(r) = records.iter_mut().find(|r| r.name == "smaller_batches") {
            r.ran = on;
            r.fired = smaller_caps.len() as u64;
        }
        let source = (!smaller_caps.is_empty()).then(|| (self.clone(), smaller_caps));
        Ok(CellProgram {
            extents: sets.iter().map(|s| sizes[s]).collect(),
            sets: sets.to_vec(),
            lanes,
            u,
            aux,
            du,
            whole_u: whole.u_len,
            whole_aux: whole.aux_len,
            smaller: Arc::new(SmallerBatches {
                source,
                built: OnceLock::new(),
            }),
            records,
        })
    }

    /// `lanes`, a lane program of this program over the cell sets `sets`,
    /// with where its blocks sit in the whole-domain layout.
    fn batch_of(&self, lanes: LaneProgram, sets: &[String]) -> Result<Batch, SimulateError> {
        let whole = self.layout();
        let lane = lanes.layout().clone();
        let find = |name: &str| -> Result<&TileBlock, SimulateError> {
            whole.block(name).ok_or_else(|| {
                super::build_error(format!(
                    "`cell_program`: the lane block `{name}` has no whole-domain block"
                ))
            })
        };
        let mut u = Vec::with_capacity(lane.u.len());
        for b in &lane.u {
            u.push(CellCopy::new(find(&b.name)?, b.offset, sets, "state")?);
        }
        let mut aux = Vec::with_capacity(lane.aux.len());
        for b in &lane.aux {
            aux.push(CellCopy::new(find(&b.name)?, b.offset, sets, "auxiliary")?);
        }
        let writes: std::collections::HashSet<&str> =
            self.writes().iter().map(String::as_str).collect();
        let du = lane
            .u
            .iter()
            .zip(&u)
            .filter(|(b, _)| writes.contains(b.name.as_str()))
            .map(|(_, c)| c.clone())
            .collect();
        // A call gathers only the blocks the lane program may read: a
        // Jacobian document's entries are states it writes and never reads.
        let cap = lanes.capacity().max(1);
        let read = |c: &CellCopy, at: usize| {
            let lo = at + c.lane_offset * cap;
            lanes.reads_any(lo..lo + c.column.len() * cap)
        };
        u.retain(|c| read(c, 0));
        aux.retain(|c| read(c, lane.u_len));
        Ok(Batch { lanes, u, aux, du })
    }
}

impl CellProgram {
    /// What each optimization pass did for this program: its lane program's
    /// records ([`LaneProgram::passes`]).
    pub fn passes(&self) -> &[crate::passes::PassRecord] {
        &self.records
    }

    /// The cell sets, in the order a cell lists its indices.
    pub fn sets(&self) -> &[String] {
        &self.sets
    }

    /// The number of cells one batch evaluates.
    pub fn capacity(&self) -> usize {
        self.lanes.capacity()
    }

    /// The tape census of one batch of [`Self::eval_cells_into`]: its lane
    /// program's ([`LaneProgram::tape_census`]). A call evaluates its cells
    /// [`Self::capacity`] at a time.
    pub fn tape_census(&self) -> crate::simulate_array::tape::TapeCensus {
        self.lanes.tape_census()
    }

    /// A measuring tool: [`Self::eval_cells_into`], recording what the
    /// condition of each select held, and the census of the selects of the
    /// last batch of cells it evaluated: per branch of each select, the
    /// arithmetic it computed and the share of its elements whose value
    /// reached an output (see [`crate::simulate_array::tape::SelectCensus`]).
    /// Pass exactly one full batch ([`Self::capacity`] cells) so padding
    /// lanes cannot contribute to the census. `du` receives the same values
    /// as from [`Self::eval_cells_into`].
    ///
    /// Only select instructions the tape runs on their own, outside fused
    /// groups, lane programs, recurrence sweeps and jump regions, are
    /// observed: build the program with the passes `fuse`, `reroll` and
    /// `taken_branch` off
    /// (`ProblemOptions::passes`) to observe every select of the elementwise
    /// code. The selects of the pre-gather program and of called functions
    /// are not observed. Ordinary calls never probe and cost nothing more.
    #[allow(clippy::too_many_arguments)]
    pub fn select_census(
        &self,
        u: &[f64],
        aux: &[f64],
        p: &[f64],
        t: f64,
        forcing: &ForcingSet,
        cells: &[i32],
        du: &mut [f64],
        ws: &mut CellWorkspace,
    ) -> Result<crate::simulate_array::tape::SelectCensus, RhsError> {
        let expected = self.capacity() * self.sets.len();
        if cells.len() != expected {
            return Err(shape("cells (one full batch)", expected, cells.len()));
        }
        LaneProgram::swap_probe(&mut ws.main.ws, Some(Box::default()));
        let result = self.eval_cells_into(u, aux, p, t, forcing, cells, du, ws);
        let probe = LaneProgram::swap_probe(&mut ws.main.ws, None).unwrap_or_default();
        result?;
        Ok(self.lanes.select_census(&probe))
    }

    /// Buffers for [`Self::eval_cells_into`].
    pub fn new_workspace(&self) -> CellWorkspace {
        CellWorkspace {
            main: BatchWs::of(&self.lanes),
            smaller: Vec::new(),
        }
    }

    /// The smaller capacities' programs (`smaller_batches`), built the
    /// first time a batch of `nb` cells fits one; empty when none would
    /// hold it or the pass is off.
    fn smaller_for(&self, nb: usize) -> &[Batch] {
        let Some((prog, caps)) = &self.smaller.source else {
            return &[];
        };
        if caps.first().is_none_or(|&c| nb > c) {
            return &[];
        }
        self.smaller.built.get_or_init(|| {
            let kind = LaneKind::Columns {
                sets: self.sets.clone(),
            };
            caps.iter()
                .map(|&c| {
                    let lanes = prog.lanes(kind.clone(), c).ok()?;
                    prog.batch_of(lanes, &self.sets).ok()
                })
                .collect::<Option<Vec<_>>>()
                .unwrap_or_default()
        })
    }

    /// Evaluate the program at `cells` (`[D, n]`, column-major: cell `c`'s
    /// 1-based index on cell set `d` at `cells[c * D + d]`, `D` the number of
    /// cell sets), `u`, `aux` and `du` in the program's whole-domain layout
    /// ([`RhsProgram::layout`]). For each listed cell, every element of every
    /// written state on that cell is set to the whole-domain evaluation's
    /// value, bit for bit; every other element of `du` is left as it was. A
    /// cell listed twice is evaluated twice, to the same value.
    #[allow(clippy::too_many_arguments)]
    pub fn eval_cells_into(
        &self,
        u: &[f64],
        aux: &[f64],
        p: &[f64],
        t: f64,
        forcing: &ForcingSet,
        cells: &[i32],
        du: &mut [f64],
        ws: &mut CellWorkspace,
    ) -> Result<(), RhsError> {
        self.lanes.check_workspace(&ws.main.ws)?;
        if u.len() != self.whole_u {
            return Err(shape("u", self.whole_u, u.len()));
        }
        if aux.len() != self.whole_aux {
            return Err(shape("aux", self.whole_aux, aux.len()));
        }
        if du.len() != self.whole_u {
            return Err(shape("du", self.whole_u, du.len()));
        }
        let d = self.sets.len();
        self.check_cells(cells)?;
        let cap = self.lanes.capacity();
        let n = cells.len() / d;
        let mut at = 0;
        while at < n {
            let nb = (n - at).min(cap);
            let batch = &cells[at * d..(at + nb) * d];
            self.with_batch(nb, ws, |b, bws| {
                gather_batch(b, u, aux, batch, d, bws);
                eval_scatter_batch(b, p, t, forcing, batch, d, du, bws)
            })?;
            at += nb;
        }
        Ok(())
    }

    /// Checks that every cell of `cells` (`[D, n]`) lies on its index sets.
    fn check_cells(&self, cells: &[i32]) -> Result<(), RhsError> {
        let d = self.sets.len();
        if !cells.len().is_multiple_of(d) {
            return Err(shape("cells (a multiple of the cell sets)", d, cells.len()));
        }
        for cell in cells.chunks_exact(d) {
            for (&c, &ext) in cell.iter().zip(&self.extents) {
                if i64::from(c) < 1 || i64::from(c) > ext {
                    return Err(shape(
                        "cells (a cell outside its index set)",
                        ext as usize,
                        c.max(0) as usize,
                    ));
                }
            }
        }
        Ok(())
    }

    /// Runs `f` with the program and buffers a batch of `nb` cells runs at:
    /// the smallest capacity that holds it (`smaller_batches`), else the
    /// full capacity.
    fn with_batch<R>(
        &self,
        nb: usize,
        ws: &mut CellWorkspace,
        f: impl FnOnce(BatchParts<'_>, &mut BatchWs) -> R,
    ) -> R {
        let smaller = self.smaller_for(nb);
        match smaller.iter().rposition(|b| b.lanes.capacity() >= nb) {
            Some(k) => {
                if ws.smaller.len() < smaller.len() {
                    ws.smaller.resize_with(smaller.len(), || None);
                }
                let b = &smaller[k];
                let bws = ws.smaller[k].get_or_insert_with(|| BatchWs::of(&b.lanes));
                f((&b.lanes, &b.u[..], &b.aux[..], &b.du[..]), bws)
            }
            None => f(
                (&self.lanes, &self.u[..], &self.aux[..], &self.du[..]),
                &mut ws.main,
            ),
        }
    }

    /// The program and copies a batch of `nb` cells runs at, as
    /// [`Self::with_batch`] chooses them.
    fn batch_parts(&self, nb: usize) -> BatchParts<'_> {
        let smaller = self.smaller_for(nb);
        match smaller.iter().rposition(|b| b.lanes.capacity() >= nb) {
            Some(k) => {
                let b = &smaller[k];
                (&b.lanes, &b.u[..], &b.aux[..], &b.du[..])
            }
            None => (&self.lanes, &self.u[..], &self.aux[..], &self.du[..]),
        }
    }

    /// Where the lane buffers of one batch of `batch` (`[D, nb]`, at most
    /// [`Self::capacity`] cells) come from in the whole-domain layout: per
    /// element of the batch program's lane `u` and `aux` buffers, the slot
    /// of the whole-domain `u` or `aux` that [`Self::eval_cells_into`]
    /// gathers into it, padding lanes included (they repeat the batch's
    /// first cell). A caller that holds the inputs in another layout fills
    /// the lane buffers from these slots and evaluates the batch with
    /// [`Self::eval_batch_filled`], with no whole-domain staging in between.
    pub fn lane_slots(&self, batch: &[i32]) -> Result<LaneSlots, RhsError> {
        let mut out = LaneSlots::default();
        self.lane_slots_into(batch, &mut out)?;
        Ok(out)
    }

    /// Writes the map described by [`Self::lane_slots`], reusing the storage
    /// in `out`. Start with [`LaneSlots::default`] or reuse a previous map.
    /// If validation fails, `out` is left as it was.
    pub fn lane_slots_into(&self, batch: &[i32], out: &mut LaneSlots) -> Result<(), RhsError> {
        let d = self.sets.len();
        self.check_cells(batch)?;
        let nb = batch.len() / d;
        if nb == 0 || nb > self.lanes.capacity() {
            return Err(shape("cells (one batch)", self.lanes.capacity(), nb));
        }
        let (lanes, u_copies, aux_copies, _) = self.batch_parts(nb);
        let cap = lanes.capacity();
        let lay = lanes.layout();
        out.capacity = cap;
        for (copies, dst, len) in [
            (u_copies, &mut out.u, lay.u_len),
            (aux_copies, &mut out.aux, lay.aux_len),
        ] {
            let retained = dst.len().min(len);
            dst.resize(len, usize::MAX);
            let mut end = 0;
            for c in copies {
                // Copies follow lane layout order. Reset retained gaps;
                // resize already initialized newly added entries.
                let start = c.lane_offset * cap;
                dst[end.min(retained)..start.min(retained)].fill(usize::MAX);
                for l in 0..cap {
                    // Padding lanes repeat the first cell.
                    let cell = &batch[if l < nb { l * d } else { 0 }..][..d];
                    let off = c.cell_offset(cell);
                    for (e, &slot) in c.column.iter().enumerate() {
                        dst[start + e * cap + l] = slot + off;
                    }
                }
                end = start + c.column.len() * cap;
            }
            dst[end.min(retained)..retained].fill(usize::MAX);
        }
        Ok(())
    }

    /// Evaluates one batch of `batch` (`[D, nb]`, at most
    /// [`Self::capacity`] cells) from lane buffers that `fill` writes, laid
    /// out as [`Self::lane_slots`] describes for the same batch, and
    /// scatters its written blocks into the whole-domain `du` as
    /// [`Self::eval_cells_into`] does. `fill` receives the lane `u` and
    /// `aux` buffers holding what the previous batch at that capacity left;
    /// an element whose slot the program does not read may be left as it
    /// is. Filled from the slots of whole-domain inputs, this is
    /// [`Self::eval_cells_into`] at the batch, bit for bit: the same lane
    /// program runs on the same buffers.
    #[allow(clippy::too_many_arguments)]
    pub fn eval_batch_filled(
        &self,
        batch: &[i32],
        p: &[f64],
        t: f64,
        forcing: &ForcingSet,
        du: &mut [f64],
        ws: &mut CellWorkspace,
        fill: impl FnOnce(&mut [f64], &mut [f64]),
    ) -> Result<(), RhsError> {
        self.lanes.check_workspace(&ws.main.ws)?;
        if du.len() != self.whole_u {
            return Err(shape("du", self.whole_u, du.len()));
        }
        let d = self.sets.len();
        self.check_cells(batch)?;
        let nb = batch.len() / d;
        if nb == 0 || nb > self.lanes.capacity() {
            return Err(shape("cells (one batch)", self.lanes.capacity(), nb));
        }
        self.with_batch(nb, ws, |b, bws| {
            fill(&mut bws.u, &mut bws.aux);
            eval_scatter_batch(b, p, t, forcing, batch, d, du, bws)
        })
    }
}

/// Where a batch's lane buffers come from ([`CellProgram::lane_slots`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaneSlots {
    /// The capacity of the program the batch runs at: element `e` of a
    /// lane block at lane offset `o` is at `(o + e) * capacity + l` for
    /// lane `l`.
    pub capacity: usize,
    /// Per element of the lane `u` buffer, its slot in the whole-domain
    /// `u`; `usize::MAX` for an element no block is gathered into.
    pub u: Vec<usize>,
    /// The same for the lane `aux` buffer and the whole-domain `aux`.
    pub aux: Vec<usize>,
}

/// One capacity's lane program and its gather and scatter copies.
type BatchParts<'a> = (
    &'a LaneProgram,
    &'a [CellCopy],
    &'a [CellCopy],
    &'a [CellCopy],
);

/// Gathers one batch of `batch` (`d` cell sets) from the whole-domain `u`
/// and `aux` into the lane layout of `ws`, padding lanes repeating the
/// first cell.
fn gather_batch(
    parts: BatchParts<'_>,
    u: &[f64],
    aux: &[f64],
    batch: &[i32],
    d: usize,
    ws: &mut BatchWs,
) {
    let (lanes, u_copies, aux_copies, _) = parts;
    let cap = lanes.capacity();
    let nb = batch.len() / d;
    for (copies, src, dst) in [(u_copies, u, &mut ws.u), (aux_copies, aux, &mut ws.aux)] {
        for c in copies.iter() {
            for (l, cell) in batch.chunks_exact(d).enumerate() {
                let off = c.cell_offset(cell);
                for (e, &slot) in c.column.iter().enumerate() {
                    dst[(c.lane_offset + e) * cap + l] = src[slot + off];
                }
            }
            // The tape evaluates padding too. Its cell indices
            // repeat lane one, so its state and aux must match it.
            if nb < cap {
                for e in 0..c.column.len() {
                    let base = (c.lane_offset + e) * cap;
                    let first = dst[base];
                    dst[base + nb..base + cap].fill(first);
                }
            }
        }
    }
}

/// Evaluates one batch whose lane buffers `ws` holds and scatters its
/// written blocks into `du`.
#[allow(clippy::too_many_arguments)]
fn eval_scatter_batch(
    parts: BatchParts<'_>,
    p: &[f64],
    t: f64,
    forcing: &ForcingSet,
    batch: &[i32],
    d: usize,
    du: &mut [f64],
    ws: &mut BatchWs,
) -> Result<(), RhsError> {
    let (lanes, _, _, du_copies) = parts;
    let cap = lanes.capacity();
    let nb = batch.len() / d;
    lanes.eval_validated_cells_into(
        &ws.u, &ws.aux, p, t, forcing, batch, nb, &mut ws.du, &mut ws.ws,
    )?;
    for c in du_copies {
        for (l, cell) in batch.chunks_exact(d).enumerate() {
            let off = c.cell_offset(cell);
            for (e, &slot) in c.column.iter().enumerate() {
                du[slot + off] = ws.du[(c.lane_offset + e) * cap + l];
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "cells_tests.rs"]
mod tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod smaller_batch_tests {
    use crate::{Compiler, ProblemOptions, esm_problem, rhs_program};
    use serde_json::json;

    #[test]
    fn smaller_batches_dispatch_at_the_smallest_capacity() {
        let doc = json!({
            "esm": "2.0.0",
            "metadata": {"name": "batch_capacity"},
            "index_sets": {"cells": {"kind": "interval", "size": 16}},
            "models": {"M": {
                "variables": {"u": {"type": "unknown", "shape": ["cells"], "default": 1.0}},
                "equations": [{
                    "lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                    "rhs": {"op": "-", "args": ["u"]}
                }]
            }}
        });
        let file = crate::parse::load_string(&doc.to_string()).unwrap();
        let problem = esm_problem(
            &file,
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(Compiler::Native),
                ..Default::default()
            },
        )
        .unwrap();
        let prog = rhs_program(&problem).unwrap();
        let cp = prog.cell_program(&["cells".into()], 16).unwrap();
        let forcing = prog.default_forcing();
        for n in 1..=16 {
            let cells: Vec<i32> = (1..=n).collect();
            let mut ws = cp.new_workspace();
            let mut du = [0.0; 16];
            cp.eval_cells_into(
                &[1.0; 16],
                &[],
                &[],
                0.0,
                &forcing,
                &cells,
                &mut du,
                &mut ws,
            )
            .unwrap();

            // A single batch writes into exactly one workspace. This model
            // has one state element per lane, so the buffer length is its width.
            let mut used = std::iter::once(&ws.main)
                .chain(ws.smaller.iter().flatten())
                .filter(|batch| batch.du[0] == -1.0);
            let expected = match n {
                1 => 1,
                2..=4 => 4,
                _ => 16,
            };
            assert_eq!(used.next().unwrap().du.len(), expected, "{n} cells");
            assert!(used.next().is_none(), "{n} cells ran more than one batch");
        }
    }
}
