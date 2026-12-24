import Mathlib.Data.List.Basic

/-! The grid of a pointwise-lifted component (esm-spec §10.5, esm-libraries-spec
§4.7.5, "The whole component"). Every state of a component that asks to be lifted
is a candidate and names the index sets it would live on; the component is lifted
onto one grid, so its candidates have to name the same index sets. -/

namespace Esm.Flatten.Lift

/-- A state that asks for a lift, and the index sets its right-hand side names. -/
structure Candidate where
  state : String
  axes : List String

/-- The two grids have the same index sets, in any order. -/
def sameSets (first second : List String) : Bool :=
  first.all second.contains && second.all first.contains

/-- The first candidate, and a later one on other index sets. -/
def conflict : List Candidate → Option (Candidate × Candidate)
  | [] => none
  | first :: more => (more.find? fun other => !sameSets first.axes other.axes).map (first, ·)

theorem sameSets_iff (first second : List String) :
    sameSets first second = true ↔ ∀ axis, axis ∈ first ↔ axis ∈ second := by
  simp only [sameSets, Bool.and_eq_true, List.all_eq_true, List.contains_iff_mem]
  exact ⟨fun h axis => ⟨h.1 axis, h.2 axis⟩, fun h => ⟨fun a => (h a).1, fun a => (h a).2⟩⟩

/-- **Two grids are refused, and only two grids are**: there is no conflict
exactly when every two candidates name the same index sets. -/
theorem conflict_eq_none_iff (candidates : List Candidate) :
    conflict candidates = none ↔
      ∀ a ∈ candidates, ∀ b ∈ candidates, ∀ axis, axis ∈ a.axes ↔ axis ∈ b.axes := by
  cases candidates with
  | nil => simp [conflict]
  | cons first more =>
    have agree : conflict (first :: more) = none ↔
        ∀ other ∈ more, ∀ axis, axis ∈ first.axes ↔ axis ∈ other.axes := by
      simp only [conflict, Option.map_eq_none_iff, List.find?_eq_none, Bool.not_eq_true',
        Bool.not_eq_false, sameSets_iff]
    rw [agree]
    constructor
    · intro all
      have fromFirst : ∀ c ∈ first :: more, ∀ axis, axis ∈ first.axes ↔ axis ∈ c.axes := by
        intro c belongs
        rcases List.mem_cons.1 belongs with rfl | later
        · exact fun _ => Iff.rfl
        · exact all c later
      exact fun a ha b hb axis => ((fromFirst a ha axis).symm).trans (fromFirst b hb axis)
    · exact fun all other later =>
        all first (List.mem_cons_self ..) other (List.mem_cons_of_mem _ later)

/-- **A refusal names two candidates on different index sets.** -/
theorem conflict_witness {candidates : List Candidate} {a b : Candidate}
    (found : conflict candidates = some (a, b)) :
    a ∈ candidates ∧ b ∈ candidates ∧ ¬ ∀ axis, axis ∈ a.axes ↔ axis ∈ b.axes := by
  cases candidates with
  | nil => cases found
  | cons first more =>
    simp only [conflict, Option.map_eq_some_iff, Prod.mk.injEq] at found
    obtain ⟨other, isOther, rfl, rfl⟩ := found
    refine ⟨List.mem_cons_self .., List.mem_cons_of_mem _ (List.mem_of_find?_eq_some isOther), ?_⟩
    have differs := List.find?_some isOther
    rw [← sameSets_iff]
    simpa using differs

end Esm.Flatten.Lift
