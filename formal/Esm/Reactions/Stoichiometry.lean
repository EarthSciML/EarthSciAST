import Mathlib.Analysis.Calculus.Deriv.Add
import Mathlib.Analysis.Calculus.Deriv.Mul
import Mathlib.Analysis.Calculus.MeanValue
import Mathlib.Analysis.SpecialFunctions.Pow.Real
import Mathlib.Algebra.BigOperators.Ring.List
import Mathlib.Algebra.Order.BigOperators.GroupWithZero.List
import Mathlib.Data.Matrix.Mul

/-! The mass-action ODE of esm-spec §7.3a–7.4. Coefficients and conservation
weights are exact rationals. Rates and concentrations have real semantics.
The reservoir mask selects the rows for which the spec generates derivatives. -/

namespace Esm.Reactions

open scoped BigOperators Matrix

variable {Species ReactionId : Type}

/-- A positive finite coefficient as specified in §7.3a. -/
structure Term (Species : Type) where
  species : Species
  coefficient : ℚ
  positive : 0 < coefficient

/-- An empty side represents a source or sink when that side is null. -/
structure Reaction (Species : Type) where
  substrates : List (Term Species)
  products : List (Term Species)

def totalAt [DecidableEq Species] (i : Species) (side : List (Term Species)) : ℚ :=
  (side.map fun term => if term.species = i then term.coefficient else 0).sum

/-- Product coefficients minus substrate coefficients, accumulated by species. -/
def stoichiometry [DecidableEq Species] (reactions : ReactionId → Reaction Species) :
    Matrix Species ReactionId ℚ :=
  fun i j => totalAt i (reactions j).products - totalAt i (reactions j).substrates

/-- The matrix acting on the rates in the ODE. Reservoir rows contribute
zero tendency while their chemical stoichiometry remains in `stoichiometry`. -/
def tendencyMatrix [DecidableEq Species] (reactions : ReactionId → Reaction Species)
    (reservoir : Species → Bool) : Matrix Species ReactionId ℚ :=
  fun i j => if reservoir i then 0 else stoichiometry reactions i j

noncomputable def massAction (reaction : Reaction Species) (effectiveRate : ℝ)
    (state : Species → ℝ) : ℝ :=
  effectiveRate * (reaction.substrates.map fun term =>
    state term.species ^ (term.coefficient : ℝ)).prod

/-- The sum of the individual contributions from §7.4 for each species. -/
noncomputable def rhs [DecidableEq Species] [Fintype ReactionId] (reactions : ReactionId → Reaction Species)
    (reservoir : Species → Bool) (effectiveRate : ReactionId → ℝ) (state : Species → ℝ)
    (i : Species) : ℝ :=
  ∑ j, (tendencyMatrix reactions reservoir i j : ℝ) * massAction (reactions j) (effectiveRate j) state

theorem rhs_eq_mulVec [DecidableEq Species] [Fintype ReactionId]
    (reactions : ReactionId → Reaction Species) (reservoir : Species → Bool)
    (effectiveRate : ReactionId → ℝ) (state : Species → ℝ) :
    rhs reactions reservoir effectiveRate state =
      (fun i j => (tendencyMatrix reactions reservoir i j : ℝ)) *ᵥ
        (fun j => massAction (reactions j) (effectiveRate j) state) := rfl

/-- Reservoir concentrations may enter rates and keep a zero derivative. -/
theorem rhs_reservoir [DecidableEq Species] [Fintype ReactionId]
    (reactions : ReactionId → Reaction Species) (reservoir : Species → Bool)
    (effectiveRate : ReactionId → ℝ) (state : Species → ℝ) (i : Species)
    (fixed : reservoir i = true) : rhs reactions reservoir effectiveRate state i = 0 := by
  simp [rhs, tendencyMatrix, fixed]

/-- Check a proposed left-kernel certificate using exact arithmetic. -/
def checkConservation [Fintype Species] [Fintype ReactionId] [DecidableEq ReactionId]
    (matrix : Matrix Species ReactionId ℚ) (weights : Species → ℚ) : Bool :=
  decide (∀ j, ∑ i, weights i * matrix i j = 0)

theorem weighted_rhs_eq_zero [DecidableEq Species] [Fintype Species] [Fintype ReactionId]
    [DecidableEq ReactionId] (reactions : ReactionId → Reaction Species)
    (reservoir : Species → Bool) (weights : Species → ℚ)
    (effectiveRate : ReactionId → ℝ) (state : Species → ℝ)
    (checked : checkConservation (tendencyMatrix reactions reservoir) weights = true) :
    ∑ i, (weights i : ℝ) * rhs reactions reservoir effectiveRate state i = 0 := by
  have kernel := of_decide_eq_true (p := ∀ j, ∑ i, weights i * tendencyMatrix reactions reservoir i j = 0)
    checked
  simp only [rhs, Finset.mul_sum, ← mul_assoc]
  rw [Finset.sum_comm]
  apply Finset.sum_eq_zero
  intro j _
  rw [← Finset.sum_mul]
  have balance : ∑ i, (weights i : ℝ) * (tendencyMatrix reactions reservoir i j : ℝ) = 0 := by
    exact_mod_cast kernel j
  rw [balance, zero_mul]

/-- A checked certificate gives zero derivative along any solution of the
mass-action ODE at the stated time. -/
theorem conservation_derivative [DecidableEq Species] [Fintype Species] [Fintype ReactionId]
    [DecidableEq ReactionId] (reactions : ReactionId → Reaction Species)
    (reservoir : Species → Bool) (weights : Species → ℚ) (effectiveRate : ReactionId → ℝ)
    (state : ℝ → Species → ℝ) (time : ℝ)
    (checked : checkConservation (tendencyMatrix reactions reservoir) weights = true)
    (solution : ∀ i, HasDerivAt (fun t => state t i)
      (rhs reactions reservoir effectiveRate (state time) i) time) :
    HasDerivAt (fun t => ∑ i, (weights i : ℝ) * state t i) 0 time := by
  have derivative := HasDerivAt.fun_sum (u := Finset.univ) fun i _ =>
    (solution i).const_mul (weights i : ℝ)
  rw [weighted_rhs_eq_zero reactions reservoir weights effectiveRate (state time) checked] at derivative
  exact derivative

/-- The concentration sum stays constant along a solution, including when
the effective rates depend on time. -/
theorem conservation_on_interval [DecidableEq Species] [Fintype Species] [Fintype ReactionId]
    [DecidableEq ReactionId] (reactions : ReactionId → Reaction Species)
    (reservoir : Species → Bool) (weights : Species → ℚ) (effectiveRate : ℝ → ReactionId → ℝ)
    (state : ℝ → Species → ℝ) (start finish : ℝ) (ordered : start ≤ finish)
    (checked : checkConservation (tendencyMatrix reactions reservoir) weights = true)
    (solution : ∀ t ∈ Set.Icc start finish, ∀ i, HasDerivAt (fun s => state s i)
      (rhs reactions reservoir (effectiveRate t) (state t) i) t) :
    ∑ i, (weights i : ℝ) * state finish i = ∑ i, (weights i : ℝ) * state start i := by
  have zeroDerivative (t : ℝ) (within : t ∈ Set.Icc start finish) :=
    conservation_derivative reactions reservoir weights (effectiveRate t) state t checked
      (solution t within)
  exact constant_of_has_deriv_right_zero
    (fun t ht => (zeroDerivative t ht).continuousAt.continuousWithinAt)
    (fun t ht => (zeroDerivative t ⟨ht.1, ht.2.le⟩).hasDerivWithinAt)
    finish ⟨ordered, le_rfl⟩

private theorem massAction_nonneg (reaction : Reaction Species) (effectiveRate : ℝ)
    (state : Species → ℝ) (rateNonneg : 0 ≤ effectiveRate) (stateNonneg : ∀ i, 0 ≤ state i) :
    0 ≤ massAction reaction effectiveRate state := by
  refine mul_nonneg rateNonneg (List.prod_nonneg ?_)
  intro value belongs
  obtain ⟨term, _, rfl⟩ := List.mem_map.1 belongs
  exact Real.rpow_nonneg (stateNonneg term.species) _

private theorem totalAt_nonneg [DecidableEq Species] (i : Species) (side : List (Term Species)) :
    0 ≤ totalAt i side := by
  induction side with
  | nil => exact le_rfl
  | cons term rest nonnegative =>
    change 0 ≤ (if term.species = i then term.coefficient else 0) + totalAt i rest
    exact add_nonneg (by split <;> first | exact le_of_lt term.positive | exact le_rfl) nonnegative

private theorem totalAt_of_absent [DecidableEq Species] (i : Species) (side : List (Term Species))
    (absent : ∀ t ∈ side, t.species ≠ i) : totalAt i side = 0 := by
  induction side with
  | nil => rfl
  | cons term rest ih =>
    change (if term.species = i then term.coefficient else 0) + totalAt i rest = 0
    rw [ite_eq_right (absent term (List.mem_cons_self ..)),
      ih fun t ht => absent t (List.mem_cons_of_mem _ ht), zero_add]

/-- A zero-valued species has a nonnegative tendency in a nonnegative state.
Reactions consuming that species have rate zero, including fractional orders. -/
theorem rhs_nonneg_at_zero [DecidableEq Species] [Fintype ReactionId]
    (reactions : ReactionId → Reaction Species) (reservoir : Species → Bool)
    (effectiveRate : ReactionId → ℝ) (state : Species → ℝ) (i : Species)
    (rateNonneg : ∀ j, 0 ≤ effectiveRate j) (stateNonneg : ∀ k, 0 ≤ state k)
    (zero : state i = 0) : 0 ≤ rhs reactions reservoir effectiveRate state i := by
  apply Finset.sum_nonneg
  intro j _
  by_cases consumes : ∃ term ∈ (reactions j).substrates, term.species = i
  · obtain ⟨term, belongs, same⟩ := consumes
    have coefficient : (term.coefficient : ℝ) ≠ 0 := by exact_mod_cast term.positive.ne'
    have factor : (0 : ℝ) ∈ ((reactions j).substrates.map fun item =>
        state item.species ^ (item.coefficient : ℝ)) :=
      List.mem_map.2 ⟨term, belongs, by rw [same, zero, Real.zero_rpow coefficient]⟩
    simp [massAction, List.prod_eq_zero factor]
  · have empty := totalAt_of_absent i (reactions j).substrates fun term ht same =>
      consumes ⟨term, ht, same⟩
    apply mul_nonneg _ (massAction_nonneg _ _ _ (rateNonneg j) stateNonneg)
    unfold tendencyMatrix stoichiometry
    split
    · simp
    · rw [empty, sub_zero]
      exact_mod_cast totalAt_nonneg i (reactions j).products

end Esm.Reactions
