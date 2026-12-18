//! The tape census of a program's entry points (`TapeCensus`): what one call
//! of [`RhsProgram::eval_into`], [`LaneProgram::eval_into`] or
//! [`CellProgram::eval_cells_into`] runs, counted from the instruction
//! streams of the tape programs behind it. A read-only inspection: building
//! a census runs nothing and changes nothing, and a program never builds one
//! unless asked.
//!
//! [`LaneProgram::eval_into`]: super::LaneProgram::eval_into
//! [`CellProgram::eval_cells_into`]: super::CellProgram::eval_cells_into

use super::RhsProgram;
use crate::problem::Compiler;
use crate::simulate_array::tape::{TapeCensus, tape_census};

impl RhsProgram {
    /// The tape census of one whole-domain call ([`Self::eval_into`]), with
    /// the parameters and the forcing set of the call before it: what the
    /// call's tape programs run, counted from their instructions. A program
    /// the call evaluates in column tiles (a batch of cells at a time)
    /// counts its cell program once per batch and its setup once per workspace.
    /// Returns `None` for other compilers.
    pub fn tape_census(&self) -> Option<TapeCensus> {
        let inner = &*self.inner;
        if inner.compiler != Compiler::Native {
            return None;
        }
        let tape = inner.tape.as_ref()?;
        if let Some(tiles) = self.column_tiles() {
            let cells = tiles.cells.sets().len().max(1);
            let n = tiles.all.len() / cells;
            let batches = n.div_ceil(tiles.cells.capacity().max(1)) as u64;
            let batch = tiles.cells.tape_census();
            let mut census = TapeCensus::default();
            census.add_scaled(&batch, batches);
            // Every tile uses the same cell workspace and its primed sections.
            census.primed_arithmetic = batch.primed_arithmetic;
            return Some(census);
        }
        Some(tape_census(tape))
    }

    /// Whether a whole-domain call evaluates the program in column tiles,
    /// and if so the number of cells one tile holds.
    pub fn column_tile_capacity(&self) -> Option<usize> {
        self.inner.tape.as_ref()?;
        self.column_tiles().map(|t| t.cells.capacity())
    }
}
