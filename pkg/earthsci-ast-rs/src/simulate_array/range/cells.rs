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
use crate::simulate::SimulateError;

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
    /// The written blocks, as `u` lists them, that a call writes.
    du: Vec<CellCopy>,
    whole_u: usize,
    whole_aux: usize,
}

/// Buffers for [`CellProgram::eval_cells_into`]: the lane program's
/// workspace and one batch's lane buffers.
pub struct CellWorkspace {
    ws: RhsWorkspace,
    u: Vec<f64>,
    aux: Vec<f64>,
    du: Vec<f64>,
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
            super::lanes::build(self, &kind, capacity, true)?
        } else {
            self.lanes(kind, capacity)?
        };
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
        let sizes = super::index_set_sizes(self.inner.flat());
        Ok(CellProgram {
            extents: sets.iter().map(|s| sizes[s]).collect(),
            sets: sets.to_vec(),
            lanes,
            u,
            aux,
            du,
            whole_u: whole.u_len,
            whole_aux: whole.aux_len,
        })
    }
}

impl CellProgram {
    /// What each optimization pass did for this program: its lane program's
    /// records ([`LaneProgram::passes`]).
    pub fn passes(&self) -> &[crate::passes::PassRecord] {
        self.lanes.passes()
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
        LaneProgram::swap_probe(&mut ws.ws, Some(Box::default()));
        let result = self.eval_cells_into(u, aux, p, t, forcing, cells, du, ws);
        let probe = LaneProgram::swap_probe(&mut ws.ws, None).unwrap_or_default();
        result?;
        Ok(self.lanes.select_census(&probe))
    }

    /// Buffers for [`Self::eval_cells_into`].
    pub fn new_workspace(&self) -> CellWorkspace {
        let lay = self.lanes.layout();
        CellWorkspace {
            ws: self.lanes.new_workspace(),
            u: vec![0.0; lay.u_len],
            aux: vec![0.0; lay.aux_len],
            du: vec![0.0; lay.u_len],
        }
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
        self.lanes.check_workspace(&ws.ws)?;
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
        let cap = self.lanes.capacity();
        let n = cells.len() / d;
        let mut at = 0;
        while at < n {
            let nb = (n - at).min(cap);
            let batch = &cells[at * d..(at + nb) * d];
            for (copies, src, dst) in [(&self.u, u, &mut ws.u), (&self.aux, aux, &mut ws.aux)] {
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
            self.lanes.eval_into(
                &ws.u, &ws.aux, p, t, forcing, batch, nb, &mut ws.du, &mut ws.ws,
            )?;
            for c in &self.du {
                for (l, cell) in batch.chunks_exact(d).enumerate() {
                    let off = c.cell_offset(cell);
                    for (e, &slot) in c.column.iter().enumerate() {
                        du[slot + off] = ws.du[(c.lane_offset + e) * cap + l];
                    }
                }
            }
            at += nb;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "cells_tests.rs"]
mod tests;
