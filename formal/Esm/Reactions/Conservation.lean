import Esm.Reactions.Stoichiometry
import Esm.Reactions.CertificateChecker

/-! Generate a rational left-kernel basis by reducing the transpose of a
stoichiometric tendency matrix. Candidate generation and checking are separate. -/

namespace Esm.Reactions

open scoped BigOperators Matrix

/-- Reduce the transpose, choosing pivots in species order and the first
available reaction row in each column. Each free column then gives a vector
with coordinate 1 there and coordinate 0 at the other free columns. -/
def leftKernelBasis {species reactions : Nat}
    (matrix : Matrix (Fin species) (Fin reactions) ℚ) : Array (Array ℚ) := Id.run do
  let mut rows := Array.ofFn fun (j : Fin reactions) =>
    Array.ofFn fun (i : Fin species) => matrix i j
  let mut pivots : Array Nat := #[]
  for column in [0:species] do
    let pivotRow := pivots.size
    if pivotRow == reactions then break
    let some source := (List.range' pivotRow (reactions - pivotRow)).find?
      (fun row => (rows[row]!)[column]! != 0) | continue
    rows := rows.swapIfInBounds pivotRow source
    let divisor := (rows[pivotRow]!)[column]!
    let pivot := rows[pivotRow]!.map (· / divisor)
    rows := rows.mapIdx fun index row =>
      if index == pivotRow then pivot
      else
        let factor := row[column]!
        if factor == 0 then row
        else row.mapIdx fun j value => value - factor * pivot[j]!
    pivots := pivots.push column
  return (Array.range species).filterMap fun free =>
    if pivots.contains free then none
    else some <| Array.ofFn fun (i : Fin species) =>
      if i.val == free then 1
      else match pivots.findIdx? (· == i.val) with
        | none => 0
        | some row => -(rows[row]!)[free]!

/-- The nonzero coefficients of a column, visited in declared species order. -/
def sparseColumn {species reactions : Nat} (matrix : Matrix (Fin species) (Fin reactions) ℚ)
    (j : Fin reactions) : List (Fin species × ℚ) :=
  (List.ofFn fun (i : Fin species) => (i, matrix i j)).filter (fun entry => entry.2 != 0)

private theorem sparseDot_filter_nonzero {species : Nat} (terms : List (Fin species × ℚ))
    (weights : Fin species → ℚ) :
    sparseDot (terms.filter (fun entry => entry.2 != 0)) weights = sparseDot terms weights := by
  induction terms with
  | nil => rfl
  | cons term rest ih =>
    by_cases h : term.2 = 0
    · simp [sparseDot, h] at ih ⊢
      exact ih
    · simp [sparseDot, h] at ih ⊢
      rw [ih]

theorem sparseDot_sparseColumn {species reactions : Nat}
    (matrix : Matrix (Fin species) (Fin reactions) ℚ) (j : Fin reactions)
    (weights : Fin species → ℚ) :
    sparseDot (sparseColumn matrix j) weights = ∑ i, weights i * matrix i j := by
  rw [sparseColumn, sparseDot_filter_nonzero]
  simp [sparseDot, List.map_ofFn, List.sum_ofFn]

/-- Checking successive blocks of reaction columns is equivalent to checking
the whole matrix in one reduction. -/
theorem checkSparseBasis_append_columns {species : Nat}
    (first second : Array (List (Fin species × ℚ))) (basis : Array (Array ℚ)) :
    checkSparseBasis species (first ++ second) basis = true ↔
      checkSparseBasis species first basis = true ∧
        checkSparseBasis species second basis = true := by
  simp only [checkSparseBasis, Array.all_append, Bool.and_eq_true_iff, Array.all_eq_true']
  constructor
  · intro checked
    exact ⟨fun v h => ⟨(checked v h).1, (checked v h).2.1⟩,
      fun v h => ⟨(checked v h).1, (checked v h).2.2⟩⟩
  · rintro ⟨checkedFirst, checkedSecond⟩ v belongs
    exact ⟨(checkedFirst v belongs).1, (checkedFirst v belongs).2,
      (checkedSecond v belongs).2⟩

theorem checkSparseBasis_sound {species reactions : Nat}
    (matrix : Matrix (Fin species) (Fin reactions) ℚ) (basis : Array (Array ℚ))
    (checked : checkSparseBasis species (Array.ofFn (sparseColumn matrix)) basis = true)
    (weights : Array ℚ) (present : weights ∈ basis) :
    checkConservation matrix (fun i => weights[i.val]!) = true := by
  have allWeights := Array.all_eq_true'.mp checked weights present
  have allColumns := Array.all_eq_true'.mp (Bool.and_eq_true_iff.mp allWeights).2
  unfold checkConservation
  refine @decide_eq_true _ Fintype.decidableForallFintype ?_
  intro j
  have belongs : sparseColumn matrix j ∈ Array.ofFn (sparseColumn matrix) :=
    Array.mem_ofFn.mpr ⟨j, rfl⟩
  have zero := beq_iff_eq.mp (allColumns (sparseColumn matrix j) belongs)
  rw [sparseDot_sparseColumn] at zero
  exact zero

end Esm.Reactions
