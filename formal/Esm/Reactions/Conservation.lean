import Esm.Reactions.Stoichiometry
import Esm.Reactions.CertificateChecker

/-! Generate a rational left-kernel basis by reducing the transpose of a
stoichiometric tendency matrix. Candidate generation and checking are separate. -/

namespace Esm.Reactions

open scoped BigOperators Matrix

private structure Reduction where
  rows : Array (Array ℚ)
  pivots : Array Nat
  origins : Array Nat

/-- Gauss–Jordan elimination over the leading columns, recording which
original row supplied each pivot. Trailing columns undergo the same row
operations, so an appended identity yields an inverse when every column pivots. -/
private def reduce (input : Array (Array ℚ)) (columns : Nat) : Reduction := Id.run do
  let mut rows := input
  let mut pivots : Array Nat := #[]
  let mut origins := Array.range input.size
  for column in [0:columns] do
    let pivotRow := pivots.size
    if pivotRow == input.size then break
    let some source := (List.range' pivotRow (input.size - pivotRow)).find?
      (fun row => (rows[row]!)[column]! != 0) | continue
    rows := rows.swapIfInBounds pivotRow source
    origins := origins.swapIfInBounds pivotRow source
    let divisor := (rows[pivotRow]!)[column]!
    let pivot := rows[pivotRow]!.map (· / divisor)
    rows := rows.mapIdx fun index row =>
      if index == pivotRow then pivot
      else
        let factor := row[column]!
        if factor == 0 then row
        else row.mapIdx fun j value => value - factor * pivot[j]!
    pivots := pivots.push column
  return ⟨rows, pivots, origins⟩

private def reduceTranspose {species reactions : Nat}
    (matrix : Matrix (Fin species) (Fin reactions) ℚ) : Reduction :=
  reduce (Array.ofFn fun j => Array.ofFn fun i => matrix i j) species

private def freeSpecies (species : Nat) (reduction : Reduction) : Array (Fin species) :=
  (Array.ofFn fun (i : Fin species) => i).filter fun i => !reduction.pivots.contains i.val

private def basisWeights {species : Nat} (reduction : Reduction) (free : Array (Fin species)) :
    Array (Array ℚ) :=
  free.map fun f => Array.ofFn fun (i : Fin species) =>
    if i == f then 1
    else match reduction.pivots.findIdx? (· == i.val) with
      | none => 0
      | some row => -(reduction.rows[row]!)[f.val]!

/-- Reduce the transpose, choosing pivots in species order and the first
available reaction row in each column. Each free column then gives a vector
with coordinate 1 there and coordinate 0 at the other free columns. -/
def leftKernelBasis {species reactions : Nat}
    (matrix : Matrix (Fin species) (Fin reactions) ℚ) : Array (Array ℚ) :=
  let reduction := reduceTranspose matrix
  basisWeights reduction (freeSpecies species reduction)

structure BasisCertificate (species reactions : Nat) where
  basis : Array (Array ℚ)
  free : Array (Fin species)
  pivot : Array (Fin species)
  reaction : Fin pivot.size → Fin reactions
  inverse : Array (Array ℚ)

private def boundedIndices (bound : Nat) (indices : Array Nat) : Array (Fin bound) :=
  indices.filterMap fun n => if h : n < bound then some ⟨n, h⟩ else none

/-- Generate an untrusted basis and an inverse of the minor selected by the
pivot species and original pivot reactions. Verification can use the sparse
original minor without redoing elimination in the kernel. -/
def generateBasisCertificate {species reactions : Nat}
    (matrix : Matrix (Fin species) (Fin reactions) ℚ) : Option (BasisCertificate species reactions) := do
  let reduction := reduceTranspose matrix
  let free := freeSpecies species reduction
  let basis := basisWeights reduction free
  let pivot := boundedIndices species reduction.pivots
  let selected := boundedIndices reactions (reduction.origins.extract 0 reduction.pivots.size)
  let rank := pivot.size
  if same : rank = selected.size then
    let reaction := fun (i : Fin rank) => selected[i.cast same]
    let augmented := Array.ofFn fun (r : Fin rank) =>
      (Array.ofFn fun (p : Fin rank) => matrix pivot[p] (reaction r)) ++
      (Array.ofFn fun (i : Fin rank) => if i == r then (1 : ℚ) else 0)
    let reduced := reduce augmented rank
    let inverse := reduced.rows.map fun row => row.extract rank (rank + rank)
    return ⟨basis, free, pivot, reaction, inverse⟩
  else none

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
  simp only [checkSparseBasis, prepareConservationRow, checkWeightedDots, Array.map_append,
    Array.all_append, Bool.and_eq_true_iff, Array.all_eq_true']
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
  have prepared : prepareWeightedDot 0 (sparseColumn matrix j) weights ∈
      prepareConservationRow (Array.ofFn (sparseColumn matrix)) weights :=
    Array.mem_map_of_mem belongs
  have equal := beq_iff_eq.mp (allColumns _ prepared)
  have zero : sparseDot (sparseColumn matrix j) (fun i => weights[i.val]!) = 0 := by
    simpa [prepareWeightedDot, sparseDot, List.map_map, Function.comp_def] using equal
  rw [sparseDot_sparseColumn] at zero
  exact zero

/-- The columns that read one coordinate of a weight vector at a time. -/
def freeCoordinateColumns {species freeCount : Nat} (free : Fin freeCount → Fin species) :
    Array (Nat × List (Fin species × ℚ)) :=
  Array.ofFn fun i => (i.val, [(free i, 1)])

/-- Columns of the original pivot minor, with rows indexed by the selected
reactions and columns indexed by the selected species. -/
def pivotMinorColumns {species reactions rank : Nat}
    (matrix : Matrix (Fin species) (Fin reactions) ℚ)
    (pivot : Fin rank → Fin species) (reaction : Fin rank → Fin reactions) :
    Array (Nat × List (Fin rank × ℚ)) :=
  let minor : Matrix (Fin rank) (Fin rank) ℚ := fun r p => matrix (pivot p) (reaction r)
  Array.ofFn fun p => (p.val, sparseColumn minor p)

theorem checkWeightedDots_append (first second : Array (ℚ × List (ℚ × ℚ))) :
    checkWeightedDots (first ++ second) = true ↔
      checkWeightedDots first = true ∧ checkWeightedDots second = true := by
  simp only [checkWeightedDots, Array.all_append, Bool.and_eq_true_iff]

private theorem weightedSum_zero (terms : List (ℚ × ℚ))
    (allZero : (terms.all fun (weight, _) => weight == 0) = true) :
    (terms.map fun (weight, entry) => weight * entry).sum = 0 := by
  induction terms with
  | nil => rfl
  | cons term terms ih =>
    simp only [List.all_cons, Bool.and_eq_true_iff] at allZero
    simp [beq_iff_eq.mp allZero.1, ih allZero.2]

/-- Formally removing zero-weight products asserted to be zero preserves
the result of the full checker. -/
theorem checkWeightedDots_nontrivial (checks : Array (ℚ × List (ℚ × ℚ))) :
    checkWeightedDots (nontrivialDotChecks checks) = true ↔ checkWeightedDots checks = true := by
  simp only [checkWeightedDots, Array.all_eq_true']
  constructor
  · intro accepted check belongs
    by_cases trivial : trivialZeroDot check = true
    · obtain ⟨expected, terms⟩ := check
      obtain ⟨zero, allZero⟩ := Bool.and_eq_true_iff.mp trivial
      exact beq_iff_eq.mpr ((weightedSum_zero terms allZero).trans (beq_iff_eq.mp zero).symm)
    · exact accepted check (Array.mem_filter.mpr ⟨belongs, by simp [trivial]⟩)
  · intro accepted check belongs
    exact accepted check (Array.mem_filter.mp belongs).1

private theorem checkedUnitRow_dot {width : Nat} (row column : Nat)
    (columns : Array (Nat × List (Fin width × ℚ))) (weights : Array ℚ)
    (terms : List (Fin width × ℚ)) (present : (column, terms) ∈ columns)
    (checked : checkWeightedDots (prepareUnitRow row columns weights) = true) :
    sparseDot terms (fun i => weights[i.val]!) = if row = column then 1 else 0 := by
  let expected : ℚ := if row == column then 1 else 0
  let weighted := terms.map fun (i, entry) => (weights[i.val]!, entry)
  have entry : (expected, weighted) ∈ prepareUnitRow row columns weights :=
    Array.mem_map.2 ⟨(column, terms), present, rfl⟩
  have equal := beq_iff_eq.mp (Array.all_eq_true'.mp checked _ entry)
  simpa [sparseDot, weighted, expected, List.map_map, Function.comp_def, beq_iff_eq] using equal

/-- A free-coordinate identity makes the reported vectors independent.
A checked left inverse on the selected pivot minor proves spanning: after
subtracting the combinations read from the free coordinates, a kernel
vector vanishes on the free coordinates and therefore on the pivot minor. -/
theorem checkCompleteBasis_sound {species reactions freeCount rank : Nat}
    (matrix : Matrix (Fin species) (Fin reactions) ℚ)
    (free : Fin freeCount → Fin species)
    (pivot : Fin rank → Fin species) (reaction : Fin rank → Fin reactions)
    (basis : Fin freeCount → Array ℚ) (inverse : Fin rank → Array ℚ)
    (inKernel : checkSparseBasis species (Array.ofFn (sparseColumn matrix)) (Array.ofFn basis) = true)
    (freeIdentity : ∀ b : Fin freeCount,
      checkWeightedDots (prepareUnitRow b.val (freeCoordinateColumns free) (basis b)) = true)
    (pivotIdentity : ∀ p : Fin rank,
      checkWeightedDots (prepareUnitRow p.val (pivotMinorColumns matrix pivot reaction) (inverse p)) = true)
    (covered : checkSpeciesCoverage species (Array.ofFn free) (Array.ofFn pivot) = true) :
    (∀ (a b : Fin freeCount → ℚ),
      (∀ i : Fin species, ∑ j, a j * (basis j)[i.val]! = ∑ j, b j * (basis j)[i.val]!) → a = b) ∧
    (∀ weights : Fin species → ℚ, checkConservation matrix weights = true →
      ∃ coeff : Fin freeCount → ℚ, ∀ i : Fin species, weights i = ∑ j, coeff j * (basis j)[i.val]!) := by
  have freeEq (b f : Fin freeCount) : (basis b)[(free f).val]! = if b = f then 1 else 0 := by
    have present : (f.val, [(free f, 1)]) ∈ freeCoordinateColumns free := Array.mem_ofFn.mpr ⟨f, rfl⟩
    simpa [sparseDot, Fin.val_inj] using
      checkedUnitRow_dot b.val f.val _ _ _ present (freeIdentity b)
  have pivotEq (p q : Fin rank) :
      ∑ r : Fin rank, (inverse p)[r.val]! * matrix (pivot q) (reaction r) = if p = q then 1 else 0 := by
    let minor : Matrix (Fin rank) (Fin rank) ℚ := fun r j => matrix (pivot j) (reaction r)
    have present : (q.val, sparseColumn minor q) ∈ pivotMinorColumns matrix pivot reaction :=
      Array.mem_ofFn.mpr ⟨q, rfl⟩
    have identity := checkedUnitRow_dot p.val q.val _ _ _ present (pivotIdentity p)
    rw [sparseDot_sparseColumn] at identity
    simpa [minor, Fin.val_inj] using identity
  have cover (i : Fin species) : (∃ t, free t = i) ∨ (∃ t, pivot t = i) := by
    have present : i.val ∈ List.range species := List.mem_range.mpr i.isLt
    unfold checkSpeciesCoverage checkOrderedSpecies at covered
    have partition := beq_iff_eq.mp covered
    rw [← partition] at present
    simp only [orderedSpeciesCoordinates, List.mem_mergeSort, List.mem_map, Array.mem_toList_iff,
      Array.mem_append, Array.mem_ofFn] at present
    obtain ⟨j, ⟨f, same⟩ | ⟨p, same⟩, value⟩ := present
    · exact Or.inl ⟨f, same.trans (Fin.val_inj.mp value)⟩
    · exact Or.inr ⟨p, same.trans (Fin.val_inj.mp value)⟩
  constructor
  · intro a b equal
    funext f
    simpa [freeEq, mul_ite] using equal (free f)
  · intro weights checked
    let coeff (b : Fin freeCount) := weights (free b)
    let combo (i : Fin species) := ∑ b, coeff b * (basis b)[i.val]!
    let residual (i : Fin species) := weights i - combo i
    have basisZero (b : Fin freeCount) (j : Fin reactions) :
        ∑ i : Fin species, (basis b)[i.val]! * matrix i j = 0 := by
      have basisMem : basis b ∈ Array.ofFn basis := Array.mem_ofFn.mpr ⟨b, rfl⟩
      have zero : ∀ r, ∑ i : Fin species, (basis b)[i.val]! * matrix i r = 0 :=
        @of_decide_eq_true _ Fintype.decidableForallFintype
          (checkSparseBasis_sound matrix _ inKernel _ basisMem)
      exact zero j
    have comboZero (j : Fin reactions) : ∑ i, combo i * matrix i j = 0 := by
      simp only [combo, Finset.sum_mul, mul_assoc]
      rw [Finset.sum_comm]
      simp only [← Finset.mul_sum, basisZero, mul_zero, Finset.sum_const_zero]
    have weightsZero : ∀ j, ∑ i, weights i * matrix i j = 0 :=
      @of_decide_eq_true _ Fintype.decidableForallFintype checked
    have residualZero (j : Fin reactions) : ∑ i, residual i * matrix i j = 0 := by
      simp [residual, sub_mul, Finset.sum_sub_distrib, weightsZero, comboZero]
    have freeZero (f : Fin freeCount) : residual (free f) = 0 := by
      simp [residual, combo, coeff, freeEq, mul_ite]
    have pivotInjective : Function.Injective pivot := by
      intro p q same
      by_contra different
      have one := pivotEq p p
      rw [same] at one
      simp [pivotEq p q, different] at one
    let embedding : Fin rank ↪ Fin species := ⟨pivot, pivotInjective⟩
    have residualMinor (r : Fin rank) :
        ∑ q, residual (pivot q) * matrix (pivot q) (reaction r) = 0 := by
      let summand (i : Fin species) := residual i * matrix i (reaction r)
      calc
        ∑ q, summand (embedding q) = ∑ i ∈ Finset.univ.map embedding, summand i := by
          rw [Finset.sum_map]
        _ = ∑ i, summand i := by
          apply Finset.sum_subset (Finset.subset_univ _)
          intro i _ outside
          obtain ⟨f, rfl⟩ | ⟨p, rfl⟩ := cover i
          · simp [summand, freeZero]
          · exact (outside (Finset.mem_map.mpr ⟨p, Finset.mem_univ _, rfl⟩)).elim
        _ = 0 := residualZero (reaction r)
    have pivotZero (p : Fin rank) : residual (pivot p) = 0 := by
      calc
        residual (pivot p) = ∑ q, residual (pivot q) * (if p = q then 1 else 0) := by
          simp [mul_ite]
        _ = ∑ q, residual (pivot q) * (∑ r : Fin rank,
            (inverse p)[r.val]! * matrix (pivot q) (reaction r)) := by simp only [pivotEq]
        _ = ∑ r, (inverse p)[r.val]! * (∑ q, residual (pivot q) * matrix (pivot q) (reaction r)) := by
          simp only [Finset.mul_sum]
          rw [Finset.sum_comm]
          apply Finset.sum_congr rfl
          intro r _
          apply Finset.sum_congr rfl
          intro q _
          rw [mul_left_comm]
        _ = 0 := by simp [residualMinor]
    refine ⟨coeff, fun i => sub_eq_zero.mp ?_⟩
    obtain ⟨f, rfl⟩ | ⟨p, rfl⟩ := cover i
    · exact freeZero f
    · exact pivotZero p

end Esm.Reactions
