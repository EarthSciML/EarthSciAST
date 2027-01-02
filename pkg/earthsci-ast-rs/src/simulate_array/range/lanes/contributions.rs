//! Adding what the lanes contribute to a state (API_SPEC §5.8, "Shares of a
//! total"): which element of the state each slot of a share block belongs to.

use super::LaneProgram;
use super::shape;
use crate::simulate_array::range::{LaneBlock, RhsError, SharePosition};

impl LaneProgram {
    /// The extents and first index of each axis of the state `state`, when the
    /// lanes hold a share of it.
    fn share_axes(&self, state: &str) -> Result<&(Vec<usize>, Vec<i64>), RhsError> {
        (self.inner.share_extents.get(state)).ok_or_else(|| RhsError::NoShare {
            state: state.to_string(),
        })
    }

    /// Refuses cells outside their index sets: an element is found from them.
    fn check_share_cells(&self, cells: &[i32], n: usize) -> Result<(), RhsError> {
        self.check_cells(cells, n)?;
        let extents = &self.inner.extents;
        for cell in cells.chunks_exact(extents.len().max(1)).take(n) {
            for (&c, &ext) in cell.iter().zip(extents) {
                if i64::from(c) < 1 || i64::from(c) > ext {
                    return Err(shape(
                        "cells (a lane's cell outside its index set)",
                        ext as usize,
                        c.max(0) as usize,
                    ));
                }
            }
        }
        Ok(())
    }

    /// The element of its state each slot of the share block `block` of
    /// [`Self::layout`] belongs to, for lanes `1..=n` of `cells`: counted from 0
    /// and column-major in the state's shape. `out` is laid out as the block is:
    /// element `e` of lane `l` (from 0) at `e * capacity + l`. The other lanes'
    /// entries are left as they are. Allocates nothing.
    pub fn share_elements(
        &self,
        block: &LaneBlock,
        cells: &[i32],
        n: usize,
        out: &mut [usize],
    ) -> Result<(), RhsError> {
        let axes = self.share_axes(&block.name)?;
        if !self.inner.layout.u.contains(block) {
            return Err(RhsError::ForeignProgram { what: "block" });
        }
        self.check_share_cells(cells, n)?;
        let (capacity, d) = (self.inner.capacity, self.inner.sets.len());
        let len = block.extents.iter().product::<usize>() * capacity;
        if out.len() != len {
            return Err(shape("out (a block's elements)", len, out.len()));
        }
        for l in 0..n {
            each_element(block, axes, &cells[l * d..][..d], |e, element| {
                out[e * capacity + l] = element;
            });
        }
        Ok(())
    }

    /// Add what lanes `1..=n` of a call contribute to the state `state` to
    /// `out`, the state's elements (column-major; one element for a 0-d state).
    /// `du` is the call's and `cells` its cells.
    ///
    /// The lanes are added in their order, each lane's blocks in layout order and
    /// each block's elements in theirs. Calls that list the same cells in the same
    /// order so give `out` the same bits, whatever the capacity and however the
    /// list is split into calls. Allocates nothing.
    pub fn add_shares(
        &self,
        state: &str,
        du: &[f64],
        cells: &[i32],
        n: usize,
        out: &mut [f64],
    ) -> Result<(), RhsError> {
        let axes = self.share_axes(state)?;
        self.check_share_cells(cells, n)?;
        let inner = &*self.inner;
        if du.len() != inner.layout.u_len {
            return Err(shape("du", inner.layout.u_len, du.len()));
        }
        let len = axes.0.iter().product::<usize>();
        if out.len() != len {
            return Err(shape("out (the state's elements)", len, out.len()));
        }
        let (capacity, d) = (inner.capacity, inner.sets.len());
        let blocks = inner.share_blocks.get(state).map_or(&[][..], Vec::as_slice);
        for l in 0..n {
            for &i in blocks {
                let block = &inner.layout.u[i];
                each_element(block, axes, &cells[l * d..][..d], |e, element| {
                    out[element] += du[(block.offset + e) * capacity + l];
                });
            }
        }
        Ok(())
    }
}

/// Call `f` with each element `e` of `block` (from 0) and the element of the
/// state it belongs to, for the lane at `cell`.
#[inline]
fn each_element(
    block: &LaneBlock,
    (extents, first): &(Vec<usize>, Vec<i64>),
    cell: &[i32],
    mut f: impl FnMut(usize, usize),
) {
    // What the cell and the constants decide, then the free positions.
    let (mut base, mut stride) = (0i64, 1i64);
    for ((at, &n), &first) in block.positions.iter().zip(extents).zip(first) {
        let index = match *at {
            SharePosition::Fixed(k) => k,
            SharePosition::Cell { set, offset } => i64::from(cell[set]) + offset,
            SharePosition::Free { offset } => 1 + offset,
        };
        base += (index - first) * stride;
        stride *= n as i64;
    }
    for e in 0..block.extents.iter().product::<usize>() {
        let (mut element, mut stride, mut left) = (base, 1i64, e);
        let mut free = block.extents.iter();
        for (at, &n) in block.positions.iter().zip(extents) {
            if let SharePosition::Free { .. } = at {
                let m = *free.next().expect("an extent for each free position");
                element += (left % m) as i64 * stride;
                left /= m;
            }
            stride *= n as i64;
        }
        f(e, element as usize);
    }
}
