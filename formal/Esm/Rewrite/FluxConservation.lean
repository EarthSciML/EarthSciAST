import Mathlib.Algebra.BigOperators.Group.Finset.Interval
import Mathlib.Algebra.BigOperators.Group.Finset.Sigma
import Mathlib.Algebra.BigOperators.Ring.Finset
import Mathlib.Basic.Real.Basic

/-! Exact conservation for the flux-form divergence in the discretization
RFC §7.3. The signed incidence supplies the orientation of each face in a
cell. Face metrics are included in the integrated face flux. -/

namespace Esm.Rewrite.FluxConservation

open scoped BigOperators

/-- The oriented sum of integrated face fluxes, divided by cell measure. -/
noncomputable def divergence {Cell Face : Type} [Fintype Face] (measure : Cell → ℝ)
    (orientation : Cell → Face → ℝ) (flux : Face → ℝ) (cell : Cell) : ℝ :=
  (∑ face, orientation cell face * flux face) / measure cell

/-- A full cell sum reduces to the boundary when interior faces cancel.
With two incident cells and opposite orientations an interior face satisfies
`cancel`; a boundary face retains its outward coefficient. -/
theorem boundary_flux {Cell Face : Type} [Fintype Cell] [Fintype Face] [DecidableEq Face]
    (measure : Cell → ℝ) (orientation : Cell → Face → ℝ) (flux : Face → ℝ)
    (boundary : Finset Face) (nonzero : ∀ cell, measure cell ≠ 0)
    (cancel : ∀ face ∉ boundary, ∑ cell, orientation cell face = 0) :
    ∑ cell, measure cell * divergence measure orientation flux cell =
      ∑ face ∈ boundary, (∑ cell, orientation cell face) * flux face := by
  calc
    _ = ∑ cell, ∑ face, orientation cell face * flux face := by
      apply Finset.sum_congr rfl
      intro cell _
      rw [divergence, mul_div_cancel₀ _ (nonzero cell)]
    _ = ∑ face, (∑ cell, orientation cell face) * flux face := by
      rw [Finset.sum_comm]
      simp_rw [Finset.sum_mul]
    _ = _ := (Finset.sum_subset (Finset.subset_univ boundary) fun face _ interior => by
      rw [cancel face interior, zero_mul]).symm

/-- On a line, the oriented face sum telescopes to the two ends even when
cell measures vary. The order in this equation is the exact real semantics. -/
theorem line_boundary_flux (cells : Nat) (measure flux : Nat → ℝ)
    (nonzero : ∀ i < cells, measure i ≠ 0) :
    ∑ i ∈ Finset.range cells, measure i * ((flux (i + 1) - flux i) / measure i) =
      flux cells - flux 0 := by
  calc
    _ = ∑ i ∈ Finset.range cells, (flux (i + 1) - flux i) := by
      apply Finset.sum_congr rfl
      intro i hi
      exact mul_div_cancel₀ _ (nonzero i (Finset.mem_range.1 hi))
    _ = _ := Finset.sum_range_sub flux cells

end Esm.Rewrite.FluxConservation
