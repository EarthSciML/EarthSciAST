import Esm.Expr.Recurrence.Locality

/-!
# The cells of a frame and the orders of a sweep

`SliceBySlice` describes the schedules §4.3.1.1 allows (point 4, *Slices*),
extended to groups: slices in ascending order, and at one cell the members in
within-cell order. The sequential sweep is one of them.
-/

namespace Esm.Expr.Recurrence

open Esm.Closed

theorem mem_indices {n : Nat} {i : Int} : i ∈ indices 1 n ↔ 1 ≤ i ∧ i ≤ n := by
  simp only [indices, List.mem_map, List.mem_range]
  constructor
  · rintro ⟨k, h, rfl⟩; omega
  · intro h; exact ⟨(i - 1).toNat, by omega, by omega⟩

theorem indices_ascending (n : Nat) : (indices 1 (n : Int)).Pairwise (· < ·) := by
  simp only [indices, List.pairwise_map]
  exact List.pairwise_lt_range.imp fun h => by omega

theorem mem_boxCells : ∀ {extents : List Nat} {cell : List Int}, cell ∈ boxCells extents ↔ InBox extents cell
  | [], cell => by
    simp only [boxCells, List.mem_singleton]
    exact ⟨fun h => h ▸ .nil, fun h => by cases h; rfl⟩
  | n :: rest, cell => by
    simp only [boxCells, List.mem_flatMap, List.mem_map, mem_indices]
    constructor
    · rintro ⟨i, inside, tail, member, rfl⟩
      exact .cons inside (mem_boxCells.mp member)
    · intro h
      cases h with
      | cons head tail => exact ⟨_, head, _, mem_boxCells.mpr tail, rfl⟩

theorem boxCells_nodup : ∀ extents : List Nat, (boxCells extents).Nodup
  | [] => by simp [boxCells]
  | n :: rest => by
    rw [boxCells, List.nodup_flatMap]
    refine ⟨fun i _ => (boxCells_nodup rest).map fun _ _ h => (List.cons.inj h).2, ?_⟩
    refine (indices_ascending n).imp fun {i j} less => ?_
    intro cell one two
    obtain ⟨_, _, rfl⟩ := List.mem_map.mp one
    obtain ⟨_, _, eq⟩ := List.mem_map.mp two
    have := (List.cons.inj eq).1
    omega

private theorem inBox_insert : ∀ {extents : List Nat} {axis : Nat} (inside : axis < extents.length)
    {rest : List Int} {t : Int}, InBox (extents.eraseIdx axis) rest → 1 ≤ t → t ≤ extents[axis] →
      InBox extents (rest.insertIdx axis t)
  | _ :: _, 0, _, _, _, h, low, high => .cons ⟨low, high⟩ h
  | n :: extents, axis + 1, inside, _, t, h, low, high => by
    cases h with
    | cons head tail => exact .cons head (inBox_insert (by simpa using inside) tail low high)

private theorem inBox_erase {extents : List Nat} {cell : List Int} (h : InBox extents cell) :
    ∀ axis, InBox (extents.eraseIdx axis) (cell.eraseIdx axis) := by
  induction h with
  | nil => intro axis; exact .nil
  | cons head tail ih =>
    intro axis
    cases axis with
    | zero => exact tail
    | succ axis => exact .cons head (ih axis)

private theorem inBox_get {extents : List Nat} {cell : List Int} (h : InBox extents cell) (axis : Nat)
    (inside : axis < extents.length) :
    ∃ t, cell[axis]? = some t ∧ 1 ≤ t ∧ t ≤ extents[axis] := by
  have length := h.length_eq
  refine ⟨cell[axis], List.getElem?_eq_getElem _, ?_⟩
  exact (List.forall₂_iff_get.mp h).2 axis (by omega) inside

private theorem insertIdx_getElem? {rest : List Int} {axis : Nat} (inside : axis ≤ rest.length) (t : Int) :
    (rest.insertIdx axis t)[axis]? = some t := by
  rw [List.getElem?_insertIdx_self]
  simp [inside]

/-- A slice holds exactly the cells of the box at its coordinate. -/
theorem mem_slice {extents : List Nat} {axis : Nat} (inside : axis < extents.length) {t : Int}
    (range : 1 ≤ t ∧ t ≤ extents[axis]) {cell : List Int} :
    cell ∈ slice extents axis t ↔ InBox extents cell ∧ cell[axis]? = some t := by
  simp only [slice, List.mem_map, mem_boxCells]
  constructor
  · rintro ⟨rest, h, rfl⟩
    refine ⟨inBox_insert inside h range.1 range.2, insertIdx_getElem? ?_ t⟩
    have := h.length_eq
    rw [List.length_eraseIdx_of_lt inside] at this
    omega
  · rintro ⟨h, coordinate⟩
    refine ⟨cell.eraseIdx axis, inBox_erase h axis, ?_⟩
    obtain ⟨small, rfl⟩ := List.getElem?_eq_some_iff.mp coordinate
    exact List.insertIdx_eraseIdx_getElem small

private theorem slice_nodup (extents : List Nat) (axis : Nat) (t : Int) : (slice extents axis t).Nodup :=
  (boxCells_nodup _).map (List.insertIdx_injective axis t)

/-- `q` is computed before `p` in every admissible order: it is in an earlier
slice, or at the same cell with a member that comes first. -/
def Earlier (axis : Nat) (q p : Position) : Prop :=
  (∃ s t, q.1[axis]? = some s ∧ p.1[axis]? = some t ∧ s < t) ∨ q.1 = p.1 ∧ q.2 < p.2

/-- The schedules §4.3.1.1 allows: every cell once, and each only after the cells
that are earlier than it. -/
structure SliceBySlice (extents : List Nat) (axis members : Nat) (schedule : List (List Position)) : Prop where
  nodup : schedule.flatten.Nodup
  complete : ∀ q, q ∈ schedule.flatten ↔ InBox extents q.1 ∧ q.2 < members
  ordered : ∀ before batch rest, schedule = before ++ batch :: rest → ∀ p ∈ batch,
    ∀ q ∈ schedule.flatten, Earlier axis q p → q ∈ before.flatten

/-- Pairwise conditions give the ordering condition. -/
private theorem ordered_of_pairwise {axis : Nat} {schedule : List (List Position)}
    (inside : ∀ batch ∈ schedule, ∀ p ∈ batch, ∀ q ∈ batch, ¬ Earlier axis q p)
    (across : schedule.Pairwise fun one two => ∀ p ∈ one, ∀ q ∈ two, ¬ Earlier axis q p) :
    ∀ before batch rest, schedule = before ++ batch :: rest → ∀ p ∈ batch,
      ∀ q ∈ schedule.flatten, Earlier axis q p → q ∈ before.flatten := by
  rintro before batch rest rfl p member q scheduled earlier
  simp only [List.flatten_append, List.flatten_cons, List.mem_append] at scheduled
  rcases scheduled with early | same | late
  · exact early
  · exact absurd earlier (inside batch (by simp) p member q same)
  · obtain ⟨batch', inRest, member'⟩ := List.mem_flatten.mp late
    have := (List.pairwise_append.mp across).2.1
    exact absurd earlier ((List.pairwise_cons.mp this).1 batch' inRest p member q member')

section Orders

variable {extents : List Nat} {axis members : Nat}

private theorem extent_eq (inside : axis < extents.length) : extents.getD axis 0 = extents[axis] := by
  simp [List.getD, List.getElem?_eq_getElem inside]

theorem mem_sweepOrder (inside : axis < extents.length) {q : Position} :
    q ∈ sweepOrder extents axis members ↔ InBox extents q.1 ∧ q.2 < members := by
  obtain ⟨cell, member⟩ := q
  simp only [sweepOrder, extent_eq inside, List.mem_flatMap, List.mem_map, List.mem_range, mem_indices,
    Prod.mk.injEq]
  constructor
  · rintro ⟨t, range, _, inSlice, _, less, rfl, rfl⟩
    exact ⟨((mem_slice inside range).mp inSlice).1, less⟩
  · rintro ⟨box, less⟩
    obtain ⟨t, coordinate, range⟩ := inBox_get box axis inside
    exact ⟨t, range, cell, (mem_slice inside range).mpr ⟨box, coordinate⟩, member, less, rfl, rfl⟩

private theorem not_earlier {p q : Position} {s t : Int} (hp : p.1[axis]? = some s) (hq : q.1[axis]? = some t)
    (le : s ≤ t) (cells : q.1 = p.1 → p.2 ≤ q.2) : ¬ Earlier axis q p := by
  rintro (⟨a, b, ha, hb, less⟩ | ⟨same, less⟩)
  · rw [hq] at ha; rw [hp] at hb
    cases ha; cases hb
    omega
  · have := cells same
    omega

private theorem sweepOrder_pairwise (inside : axis < extents.length) :
    (sweepOrder extents axis members).Pairwise fun p q => p ≠ q ∧ ¬ Earlier axis q p := by
  rw [sweepOrder, extent_eq inside, List.pairwise_flatMap]
  constructor
  · intro t range
    have range := mem_indices.mp range
    rw [List.pairwise_flatMap]
    constructor
    · intro cell inSlice
      have coordinate := ((mem_slice inside range).mp inSlice).2
      rw [List.pairwise_map]
      refine List.pairwise_lt_range.imp fun {a b} less => ⟨fun eq => ?_, ?_⟩
      · have := (Prod.mk.inj eq).2; omega
      · exact not_earlier coordinate coordinate le_rfl fun _ => less.le
    · refine (slice_nodup extents axis t).imp_of_mem fun {one two} inOne inTwo ne p hp q hq => ?_
      obtain ⟨a, _, rfl⟩ := List.mem_map.mp hp
      obtain ⟨b, _, rfl⟩ := List.mem_map.mp hq
      refine ⟨fun eq => ne (Prod.mk.inj eq).1, ?_⟩
      exact not_earlier ((mem_slice inside range).mp inOne).2 ((mem_slice inside range).mp inTwo).2 le_rfl
        fun eq => absurd eq.symm ne
  · refine (indices_ascending _).imp_of_mem fun {s t} inS inT less p hp q hq => ?_
    obtain ⟨one, inOne, a, _, rfl⟩ := by simpa only [List.mem_flatMap, List.mem_map] using hp
    obtain ⟨two, inTwo, b, _, rfl⟩ := by simpa only [List.mem_flatMap, List.mem_map] using hq
    have atS := ((mem_slice inside (mem_indices.mp inS)).mp inOne).2
    have atT := ((mem_slice inside (mem_indices.mp inT)).mp inTwo).2
    have ne : one ≠ two := by
      rintro rfl
      rw [atS] at atT
      cases atT
      exact lt_irrefl _ less
    exact ⟨fun eq => ne (Prod.mk.inj eq).1, not_earlier atS atT less.le fun eq => absurd eq.symm ne⟩

theorem sweepOrder_nodup (inside : axis < extents.length) : (sweepOrder extents axis members).Nodup :=
  (sweepOrder_pairwise inside).imp And.left

/-- The sequential sweep is an admissible schedule. -/
theorem sweepOrder_sliceBySlice (inside : axis < extents.length) :
    SliceBySlice extents axis members ((sweepOrder extents axis members).map ([·])) := by
  have flat : ((sweepOrder extents axis members).map ([·])).flatten = sweepOrder extents axis members := by
    rw [← List.flatMap_def, List.flatMap_singleton']
  refine ⟨by rw [flat]; exact sweepOrder_nodup inside, by rw [flat]; exact fun q => mem_sweepOrder inside,
    ordered_of_pairwise ?_ ?_⟩
  · intro batch member p hp q hq
    obtain ⟨r, _, rfl⟩ := List.mem_map.mp member
    obtain rfl := List.mem_singleton.mp hp
    obtain rfl := List.mem_singleton.mp hq
    rintro (⟨a, b, ha, hb, less⟩ | ⟨_, less⟩)
    · rw [ha] at hb; cases hb; omega
    · omega
  · rw [List.pairwise_map]
    exact (sweepOrder_pairwise inside).imp fun h p hp q hq => by
      obtain rfl := List.mem_singleton.mp hp
      obtain rfl := List.mem_singleton.mp hq
      exact h.2

/-- Computing each slice of each member at once is an admissible schedule. -/
theorem sliceBatches_sliceBySlice (inside : axis < extents.length) :
    SliceBySlice extents axis members (sliceBatches extents axis members) := by
  have batchAt {batch : List Position} (h : batch ∈ sliceBatches extents axis members) :
      ∃ (t : Int) (m : Nat), (1 ≤ t ∧ t ≤ extents[axis]) ∧ m < members ∧ batch = (slice extents axis t).map (·, m) := by
    simp only [sliceBatches, extent_eq inside, List.mem_flatMap, List.mem_map, List.mem_range, mem_indices] at h
    obtain ⟨t, range, m, less, rfl⟩ := h
    exact ⟨t, m, range, less, rfl⟩
  have pairs : (sliceBatches extents axis members).Pairwise fun one two =>
      ∀ p ∈ one, ∀ q ∈ two, p ≠ q ∧ ¬ Earlier axis q p := by
    rw [sliceBatches, extent_eq inside, List.pairwise_flatMap]
    constructor
    · intro t range
      have range := mem_indices.mp range
      rw [List.pairwise_map]
      refine List.pairwise_lt_range.imp fun {a b} less p hp q hq => ?_
      obtain ⟨one, inOne, rfl⟩ := List.mem_map.mp hp
      obtain ⟨two, inTwo, rfl⟩ := List.mem_map.mp hq
      refine ⟨fun eq => ?_, not_earlier ((mem_slice inside range).mp inOne).2
        ((mem_slice inside range).mp inTwo).2 le_rfl fun _ => less.le⟩
      have := (Prod.mk.inj eq).2
      omega
    · refine (indices_ascending _).imp_of_mem fun {s t} inS inT less one hone two htwo p hp q hq => ?_
      obtain ⟨a, _, rfl⟩ := List.mem_map.mp hone
      obtain ⟨b, _, rfl⟩ := List.mem_map.mp htwo
      obtain ⟨one, inOne, rfl⟩ := List.mem_map.mp hp
      obtain ⟨two, inTwo, rfl⟩ := List.mem_map.mp hq
      have atS := ((mem_slice inside (mem_indices.mp inS)).mp inOne).2
      have atT := ((mem_slice inside (mem_indices.mp inT)).mp inTwo).2
      have ne : one ≠ two := by
        rintro rfl
        rw [atS] at atT
        cases atT
        exact lt_irrefl _ less
      exact ⟨fun eq => ne (Prod.mk.inj eq).1, not_earlier atS atT less.le fun eq => absurd eq.symm ne⟩
  refine ⟨?_, fun q => ?_, ordered_of_pairwise ?_ (pairs.imp fun h p hp q hq => (h p hp q hq).2)⟩
  · rw [List.nodup_flatten]
    refine ⟨fun batch h => ?_, pairs.imp fun h p hp hq => (h p hp p hq).1 rfl⟩
    obtain ⟨t, m, _, _, rfl⟩ := batchAt h
    exact (slice_nodup extents axis t).map fun _ _ eq => (Prod.mk.inj eq).1
  · obtain ⟨cell, member⟩ := q
    rw [List.mem_flatten]
    constructor
    · rintro ⟨batch, h, inBatch⟩
      obtain ⟨t, m, range, less, rfl⟩ := batchAt h
      obtain ⟨_, inSlice, eq⟩ := List.mem_map.mp inBatch
      cases eq
      exact ⟨((mem_slice inside range).mp inSlice).1, less⟩
    · rintro ⟨box, less⟩
      obtain ⟨t, coordinate, range⟩ := inBox_get box axis inside
      refine ⟨(slice extents axis t).map (·, member), ?_, List.mem_map.mpr
        ⟨cell, (mem_slice inside range).mpr ⟨box, coordinate⟩, rfl⟩⟩
      simp only [sliceBatches, extent_eq inside, List.mem_flatMap, List.mem_map, List.mem_range, mem_indices]
      exact ⟨t, range, member, less, rfl⟩
  · intro batch h p hp q hq
    obtain ⟨t, m, range, _, rfl⟩ := batchAt h
    obtain ⟨one, inOne, rfl⟩ := List.mem_map.mp hp
    obtain ⟨two, inTwo, rfl⟩ := List.mem_map.mp hq
    exact not_earlier ((mem_slice inside range).mp inOne).2 ((mem_slice inside range).mp inTwo).2 le_rfl
      fun _ => le_rfl

/-- Two admissible schedules publish the same cells before `p` along the line
through `p` parallel to the recurrence axis. -/
theorem SliceBySlice.inTime {one two : List (List Position)} (hOne : SliceBySlice extents axis members one)
    (hTwo : SliceBySlice extents axis members two) (inside : axis < extents.length) :
    ∀ before batch rest before' batch' rest', one = before ++ batch :: rest →
      two = before' ++ batch' :: rest' → ∀ p ∈ batch, p ∈ batch' → ∀ q,
        SamePencil axis p.1 q.1 → q ∈ before.flatten → q ∈ before'.flatten := by
  intro before batch rest before' batch' rest' split split' p member member' q pencil early
  have pOne : p ∈ one.flatten := by rw [split]; simp [member]
  have qOne : q ∈ one.flatten := by rw [split]; simp [early]
  have notBoth : p ∉ before.flatten := by
    have nodup := hOne.nodup
    rw [split, List.flatten_append, List.nodup_append] at nodup
    exact fun h => nodup.2.2 p h p (by simp [member]) rfl
  have qTwo : q ∈ two.flatten := (hTwo.complete q).mpr ((hOne.complete q).mp qOne)
  refine hTwo.ordered before' batch' rest' split' p member' q qTwo ?_
  obtain ⟨t, atP, _⟩ := inBox_get ((hOne.complete p).mp pOne).1 axis inside
  obtain ⟨s, atQ, _⟩ := inBox_get ((hOne.complete q).mp qOne).1 axis inside
  -- the other two cases put `p` before itself
  have later (h : Earlier axis p q) : False := by
    obtain ⟨batchQ, inBefore, memberQ⟩ := List.mem_flatten.mp early
    obtain ⟨front, back, splitBefore⟩ := List.append_of_mem inBefore
    refine notBoth ?_
    have := hOne.ordered front batchQ (back ++ batch :: rest) (by rw [split, splitBefore]; simp)
      q memberQ p pOne h
    rw [splitBefore]
    simp [this]
  rcases lt_trichotomy s t with less | same | more
  · exact .inl ⟨s, t, atQ, atP, less⟩
  · have cells : q.1 = p.1 := by
      apply List.ext_getElem?
      intro j
      by_cases h : j = axis
      · rw [h, atQ, atP, same]
      · exact pencil.2 j h
    rcases lt_trichotomy q.2 p.2 with less | sameMember | more
    · exact .inr ⟨cells, less⟩
    · exact absurd (Prod.ext cells sameMember ▸ early) notBoth
    · exact (later (.inr ⟨cells.symm, more⟩)).elim
  · exact (later (.inl ⟨t, s, atP, atQ, more⟩)).elim

end Orders

end Esm.Expr.Recurrence
