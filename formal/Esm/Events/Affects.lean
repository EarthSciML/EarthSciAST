import Mathlib.Data.List.Basic

/-! The targets of event affects (esm-spec §5.3, §4.9.1, §6.4).

Every `affects` / `affect_neg` left-hand side MUST name an unknown: one that
names a parameter is `event_affects_parameter`, one that names nothing is
`event_var_undeclared`. The operator placeholder `_var` is implicitly
declared and never `event_var_undeclared`. `kindOf` is the declaration a
left-hand side resolves to in the event's component. -/

namespace Esm.Events

inductive Kind where
  | unknown
  | parameter
  deriving DecidableEq, Repr

inductive Code where
  | affectsParameter
  | varUndeclared
  deriving DecidableEq, Repr

/-- The fault of one affect left-hand side, if any. -/
def checkAffect (kindOf : String → Option Kind) (lhs : String) : Option Code :=
  if lhs = "_var" then none
  else match kindOf lhs with
    | some .unknown => none
    | some .parameter => some .affectsParameter
    | none => some .varUndeclared

/-- The first fault among an event's affect left-hand sides, in order. -/
def checkAffects (kindOf : String → Option Kind) (targets : List String) : Option Code :=
  targets.findSome? (checkAffect kindOf)

theorem checkAffect_none_iff (kindOf : String → Option Kind) (lhs : String) :
    checkAffect kindOf lhs = none ↔ lhs = "_var" ∨ kindOf lhs = some .unknown := by
  unfold checkAffect
  by_cases placeholder : lhs = "_var"
  · simp [placeholder]
  · simp only [placeholder, ite_false, false_or]
    cases kindOf lhs with
    | none => simp
    | some kind => cases kind <;> simp

/-- **An event is accepted exactly when every affect writes an unknown**
(or the `_var` placeholder, which stands for the ODE states it is composed
over). -/
theorem checkAffects_none_iff (kindOf : String → Option Kind) (targets : List String) :
    checkAffects kindOf targets = none ↔ ∀ lhs ∈ targets, lhs = "_var" ∨ kindOf lhs = some .unknown := by
  unfold checkAffects
  rw [List.findSome?_eq_none_iff]
  exact forall₂_congr fun lhs _ => checkAffect_none_iff kindOf lhs

/-- **`_var` never yields `event_var_undeclared`, nor any other fault:**
adding the placeholder anywhere among the targets changes nothing. -/
theorem checkAffects_placeholder (kindOf : String → Option Kind) (before after : List String) :
    checkAffects kindOf (before ++ "_var" :: after) = checkAffects kindOf (before ++ after) := by
  simp [checkAffects, List.findSome?_append, checkAffect]

/-- **An event that writes a parameter is `event_affects_parameter`.** When
every target resolves to a declaration (or is `_var`) and some target is a
parameter, the event is refused with `event_affects_parameter`, whichever
trigger it has (the trigger is not an argument). -/
theorem checkAffects_parameter (kindOf : String → Option Kind) (targets : List String)
    (declared : ∀ lhs ∈ targets, lhs = "_var" ∨ (kindOf lhs).isSome)
    (writes : ∃ lhs ∈ targets, lhs ≠ "_var" ∧ kindOf lhs = some .parameter) :
    checkAffects kindOf targets = some .affectsParameter := by
  unfold checkAffects
  induction targets with
  | nil => simp at writes
  | cons lhs rest ih =>
    rw [List.findSome?_cons]
    have one : checkAffect kindOf lhs = none ∨ checkAffect kindOf lhs = some .affectsParameter := by
      unfold checkAffect
      rcases declared lhs (List.mem_cons_self ..) with placeholder | some_
      · simp [placeholder]
      · by_cases placeholder : lhs = "_var"
        · simp [placeholder]
        · obtain ⟨kind, eq⟩ := Option.isSome_iff_exists.1 some_
          cases kind <;> simp [placeholder, eq]
    rcases one with h | h
    · rw [h]
      apply ih (fun l mem => declared l (List.mem_cons_of_mem _ mem))
      obtain ⟨l, mem, notPlaceholder, parameter⟩ := writes
      rcases List.mem_cons.1 mem with rfl | mem
      · simp [checkAffect, notPlaceholder, parameter] at h
      · exact ⟨l, mem, notPlaceholder, parameter⟩
    · rw [h]

/-- **A target that names nothing is `event_var_undeclared`** when it is
the first faulty target. -/
theorem checkAffects_undeclared (kindOf : String → Option Kind) (before after : List String)
    (lhs : String) (clean : ∀ l ∈ before, l = "_var" ∨ kindOf l = some .unknown)
    (notPlaceholder : lhs ≠ "_var") (undeclared : kindOf lhs = none) :
    checkAffects kindOf (before ++ lhs :: after) = some .varUndeclared := by
  have : checkAffects kindOf before = none := (checkAffects_none_iff kindOf before).2 clean
  simp only [checkAffects] at this
  simp [checkAffects, List.findSome?_append, this, checkAffect, notPlaceholder, undeclared]

end Esm.Events
