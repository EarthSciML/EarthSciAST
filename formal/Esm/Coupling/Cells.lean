import Mathlib.Data.List.Range

/-! The loops of a per-cell left-hand side (esm-libraries-spec §4.7.1 step 3).

`operator_compose` adds the right-hand sides of two per-cell equations when the
two write the same elements in the same loops, which compares the indices their
ranges visit, in order. A range is kept as its first index, step and count, so
the comparison costs nothing in the range's length. -/

namespace Esm.Coupling.Cells

/-- The indices one loop visits: `start`, `start + step`, …, `count` of them. -/
structure Loop where
  start : Int
  step : Int
  count : Nat
  deriving DecidableEq, Repr

/-- The loop of `[start, step, stop]`; none for a zero step. -/
def Loop.of (start step stop : Int) : Option Loop :=
  if step = 0 then none else some ⟨start, step, ((stop - start).fdiv step + 1).toNat⟩

def Loop.visited (loop : Loop) : List Int :=
  (List.range loop.count).map fun n : Nat => loop.start + (n : Int) * loop.step

/-- The two visit the same indices in the same order. The start of a loop that
visits nothing, and the step of one that visits a single index, do not count. -/
def Loop.same (a b : Loop) : Bool :=
  a.count == b.count && (a.count == 0 || a.start == b.start) && (decide (a.count ≤ 1) || a.step == b.step)

/-- **`Loop.same` compares the indices visited, in order.** -/
theorem Loop.same_iff (a b : Loop) : a.same b = true ↔ a.visited = b.visited := by
  obtain ⟨start, step, count⟩ := a
  obtain ⟨start', step', count'⟩ := b
  simp only [Loop.same, Loop.visited, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq,
    decide_eq_true_eq]
  constructor
  · rintro ⟨⟨rfl, first⟩, next⟩
    refine List.map_congr_left fun n inside => ?_
    rw [List.mem_range] at inside
    have starts : start = start' := first.resolve_left (by omega)
    rcases next with single | rfl
    · have : n = 0 := by omega
      simp [this, starts]
    · rw [starts]
  · intro same
    have counts : count = count' := by simpa using congrArg List.length same
    subst counts
    have at_ (n : Nat) (inside : n < count) : start + n * step = start' + n * step' := by
      have := congrArg (·[n]?) same
      simpa [inside] using this
    refine ⟨⟨rfl, ?_⟩, ?_⟩
    · by_cases empty : count = 0
      · exact .inl empty
      · exact .inr (by simpa using at_ 0 (by omega))
    · by_cases short : count ≤ 1
      · exact .inl short
      · have zero := at_ 0 (by omega)
        have one := at_ 1 (by omega)
        simp at zero one
        exact .inr (by omega)

end Esm.Coupling.Cells
