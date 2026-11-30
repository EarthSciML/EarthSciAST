import Esm.Expr.Join
import Mathlib.Basic.Real.Basic
import Mathlib.Tactic.Linarith

/-! The exact broad-phase contract for FAQ overlap gates (CONFORMANCE §5.5.6).
The executable candidate enumeration is shared by the real-valued theorems
and the floating-point evaluator. -/

namespace Esm.Expr

variable {α : Type}

theorem mem_overlapCandidates (le : α → α → Bool) (sub add : α → α → α) (eps : α)
    (queries cells : List (Int × Envelope α)) (i j : Int) :
    (i, j) ∈ overlapCandidates le sub add eps queries cells ↔
      ∃ q c, (i, q) ∈ queries ∧ (j, c) ∈ cells ∧
        (q.inflate sub add eps).intersects le (c.inflate sub add eps) = true := by
  simp only [overlapCandidates, List.mem_mergeSort, List.mem_flatMap, List.mem_filterMap,
    List.mem_map]
  constructor
  · rintro ⟨_, ⟨⟨qi, q⟩, hq, rfl⟩, _, ⟨⟨cj, c⟩, hc, rfl⟩, hit⟩
    split at hit
    · rename_i admitted
      obtain ⟨rfl, rfl⟩ := Prod.mk.inj (Option.some.inj hit)
      exact ⟨q, c, hq, hc, admitted⟩
    · contradiction
  · rintro ⟨q, c, hq, hc, admitted⟩
    exact ⟨_, ⟨(i, q), hq, rfl⟩, _, ⟨(j, c), hc, rfl⟩, by simp [admitted]⟩

theorem overlapCandidates_sorted (le : α → α → Bool) (sub add : α → α → α) (eps : α)
    (queries cells : List (Int × Envelope α)) :
    (overlapCandidates le sub add eps queries cells).Pairwise
      (fun a b => a.1 < b.1 ∨ a.1 = b.1 ∧ a.2 ≤ b.2) := by
  have transitive : ∀ a b c, overlapPositionLE a b = true → overlapPositionLE b c = true →
      overlapPositionLE a c = true := by
    intro a b c ab bc
    simp [overlapPositionLE] at ab bc ⊢
    omega
  have total : ∀ a b, (overlapPositionLE a b || overlapPositionLE b a) = true := by
    intro a b
    simp [overlapPositionLE]
    omega
  simpa only [overlapCandidates, overlapPositionLE, decide_eq_true_eq] using
    (List.pairwise_mergeSort transitive total
      (((queries.map fun (i, box) => (i, Envelope.inflate sub add eps box)).flatMap
        fun (i, q) => (cells.map fun (j, box) => (j, Envelope.inflate sub add eps box)).filterMap
          fun (j, c) => if q.intersects le c then some (i, j) else none)))

def Envelope.containsPoint (box : Envelope ℝ) (p : ℝ × ℝ) : Prop :=
  box.xmin ≤ p.1 ∧ p.1 ≤ box.xmax ∧ box.ymin ≤ p.2 ∧ p.2 ≤ box.ymax

private theorem includeVertex_contains (box : Envelope ℝ) (v p : ℝ × ℝ)
    (present : box.containsPoint p ∨ p = v) : (box.includeVertex min max v).containsPoint p := by
  rcases present with present | rfl
  · exact ⟨(min_le_left _ _).trans present.1, present.2.1.trans (le_max_left _ _),
      (min_le_left _ _).trans present.2.2.1, present.2.2.2.trans (le_max_left _ _)⟩
  · exact ⟨min_le_right _ _, le_max_right _ _, min_le_right _ _, le_max_right _ _⟩

private theorem fold_ring_contains (vertices : List (ℝ × ℝ)) (box : Envelope ℝ) (p : ℝ × ℝ)
    (present : box.containsPoint p ∨ p ∈ vertices) :
    (vertices.foldl (Envelope.includeVertex min max) box).containsPoint p := by
  induction vertices generalizing box with
  | nil => simpa using present
  | cons v rest ih =>
    apply ih
    rcases present with inside | member
    · exact Or.inl (includeVertex_contains box v p (.inl inside))
    · rcases List.mem_cons.mp member with head | tail
      · exact Or.inl (includeVertex_contains box v p (.inr head))
      · exact Or.inr tail

theorem ring_envelope_contains_vertex (vertices : List (ℝ × ℝ)) (box : Envelope ℝ) (p : ℝ × ℝ)
    (envelope : Envelope.ring min max vertices = some box) (member : p ∈ vertices) :
    box.containsPoint p := by
  cases vertices with
  | nil => simp [Envelope.ring] at envelope
  | cons v rest =>
    simp only [Envelope.ring, Option.some.injEq] at envelope
    rw [← envelope]
    apply fold_ring_contains
    exact (List.mem_cons.mp member).imp_left (fun same => by simp [same, Envelope.point, Envelope.containsPoint])

/-- Both sides may overlap at a single boundary point. -/
theorem overlapCandidates_conservative (eps : ℝ)
    (queries cells : List (Int × Envelope ℝ)) (i j : Int) (q c : Envelope ℝ) (p : ℝ × ℝ)
    (nonnegative : 0 ≤ eps) (qrow : (i, q) ∈ queries) (crow : (j, c) ∈ cells)
    (qp : q.containsPoint p) (cp : c.containsPoint p) :
    (i, j) ∈ overlapCandidates (fun a b : ℝ => decide (a ≤ b)) (· - ·) (· + ·) eps queries cells := by
  apply (mem_overlapCandidates ..).2
  refine ⟨q, c, qrow, crow, ?_⟩
  rcases qp with ⟨qxlo, qxhi, qylo, qyhi⟩
  rcases cp with ⟨cxlo, cxhi, cylo, cyhi⟩
  simp [Envelope.intersects, Envelope.inflate]
  exact ⟨⟨⟨by linarith, by linarith⟩, by linarith⟩, by linarith⟩

theorem overlapCandidates_monotone (initial enlarged : ℝ)
    (queries cells : List (Int × Envelope ℝ)) (i j : Int) (larger : initial ≤ enlarged)
    (candidate : (i, j) ∈ overlapCandidates (fun a b : ℝ => decide (a ≤ b))
      (· - ·) (· + ·) initial queries cells) :
    (i, j) ∈ overlapCandidates (fun a b : ℝ => decide (a ≤ b)) (· - ·) (· + ·) enlarged queries cells := by
  rw [mem_overlapCandidates] at candidate ⊢
  obtain ⟨q, c, qrow, crow, hit⟩ := candidate
  refine ⟨q, c, qrow, crow, ?_⟩
  simp [Envelope.intersects, Envelope.inflate] at hit ⊢
  rcases hit with ⟨⟨⟨xFirst, xSecond⟩, yFirst⟩, ySecond⟩
  exact ⟨⟨⟨by linarith, by linarith⟩, by linarith⟩, by linarith⟩

end Esm.Expr
