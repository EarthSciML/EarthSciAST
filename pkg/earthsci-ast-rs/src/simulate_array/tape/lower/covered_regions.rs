//! The `covered_regions` pass: a `makearray` region no element is read from.
//!
//! Regions of a `makearray` may overlap, and "later entries overwrite
//! earlier ones" (esm-spec §4.3.2). A region that one later region covers
//! entirely leaves nothing in the array, so when its value is a literal the
//! lowering drops it; the array's extent stays, since the covering region
//! reaches at least as far on every axis. An array left with one region over
//! its whole box is that region's value, with no [`Instr::Assemble`] to
//! close the fused group its readers are in.
//!
//! A generated Jacobian writes each entry this way: a literal zero over the
//! box, then the entry over the same box.
//!
//! Only literals are dropped. Any other covered value may raise a fault, and
//! the specification does not say whether an overwritten one still must.

use super::*;

/// How many later regions are looked at for one that covers a literal: a bound,
/// so the search stays linear in the regions when none covers another.
const LOOKAHEAD: usize = 8;

impl TapeBuilder<'_> {
    /// The positions, ascending, of the regions the pass drops.
    pub(super) fn covered_literal_regions(
        &mut self,
        bounds: &MakearrayBounds,
        values: &[Expr],
    ) -> Vec<usize> {
        if !self.passes.on(Pass::CoveredRegions) {
            return Vec::new();
        }
        let regions = &bounds.regions;
        let covered: Vec<usize> = (0..regions.len())
            .filter(|&at| {
                matches!(values[at], Expr::Number(_) | Expr::Integer(_))
                    && !region_is_empty(&regions[at])
                    && regions[at + 1..]
                        .iter()
                        .take(LOOKAHEAD)
                        .any(|later| covers(later, &regions[at]))
            })
            .collect();
        self.covered_regions += covered.len();
        covered
    }

    /// The value of the one region left in an array the pass dropped regions
    /// from, when it is an array over the whole box (`shape` from `origin`):
    /// the assembled array itself.
    pub(super) fn sole_covering_value(
        &self,
        covered: &[usize],
        parts: &[(LV, u32)],
        shape: &DimU,
        origin: &DimI,
    ) -> Option<LV> {
        let [(v, _)] = parts else {
            return None;
        };
        let (s, o) = self.lv_box(v)?;
        (!covered.is_empty() && s == *shape && o == *origin).then(|| v.clone())
    }
}

/// Whether region `outer` holds every element of the non-empty `inner`.
fn covers(outer: &[[i64; 2]], inner: &[[i64; 2]]) -> bool {
    outer
        .iter()
        .zip(inner)
        .all(|(o, i)| o[0] <= i[0] && i[1] <= o[1])
}
