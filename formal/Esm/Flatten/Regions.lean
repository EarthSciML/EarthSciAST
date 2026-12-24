import Mathlib.Data.List.Perm.Basic
import Mathlib.Data.List.Dedup

/-! The region cover of an arrayed unknown (esm-spec §4.9.4, Q-149 ruling).

Each equation that writes an arrayed unknown writes a region of its index space,
read off the equation's left-hand side (`Target.region`): the whole variable,
one element, or the box a `faq` sweeps. The unknown balances when the regions
cover its index space exactly once. `cover` decides that without enumerating
the space: along each axis the number of boxes over an element changes only
where a box starts or ends, so one representative index for each run of equal
indices is enough. -/

namespace Esm.Flatten.Regions

/-- An inclusive interval of indices along one axis; empty when `stop < start`. -/
abbrev Interval := Int × Int

/-- One interval for each axis. -/
abbrev Box := List Interval

/-- `cell`, one index for each axis, is in the box. -/
def Box.contains : Box → List Int → Bool
  | [], [] => true
  | (start, stop) :: box, i :: cell => decide (start ≤ i) && decide (i ≤ stop) && Box.contains box cell
  | _, _ => false

theorem Box.length_of_contains : ∀ (box : Box) (cell : List Int),
    box.contains cell = true → cell.length = box.length
  | [], [], _ => rfl
  | [], _ :: _, inside | _ :: _, [], inside => by simp [Box.contains] at inside
  | (_, _) :: box, _ :: cell, inside => by
    simp only [Box.contains, Bool.and_eq_true] at inside
    simp [Box.length_of_contains box cell inside.2]

/-- No cell: some axis is empty. -/
def Box.isEmpty (box : Box) : Bool := box.any fun (start, stop) => decide (stop < start)

/-- The cell with the smallest index on every axis. -/
def Box.first (box : Box) : List Int := box.map Prod.fst

/-- The cell with the largest index on every axis. -/
def Box.last (box : Box) : List Int := box.map Prod.snd

theorem Box.contains_first : ∀ box : Box, box.isEmpty = false → box.contains box.first = true
  | [], _ => rfl
  | (start, stop) :: box, inhabited => by
    simp only [Box.isEmpty, List.any_cons, Bool.or_eq_false_iff, decide_eq_false_iff_not] at inhabited
    have more := Box.contains_first box inhabited.2
    simp only [Box.first] at more
    simp [Box.first, Box.contains, more]
    omega

theorem Box.contains_last : ∀ box : Box, box.isEmpty = false → box.contains box.last = true
  | [], _ => rfl
  | (start, stop) :: box, inhabited => by
    simp only [Box.isEmpty, List.any_cons, Bool.or_eq_false_iff, decide_eq_false_iff_not] at inhabited
    have more := Box.contains_last box inhabited.2
    simp only [Box.last] at more
    simp [Box.last, Box.contains, more]
    omega

theorem Box.not_contains_of_isEmpty : ∀ (box : Box) (cell : List Int),
    box.isEmpty = true → box.contains cell = false
  | [], _, empty => by simp [Box.isEmpty] at empty
  | (start, stop) :: box, [], _ => rfl
  | (start, stop) :: box, i :: cell, empty => by
    simp only [Box.isEmpty, List.any_cons, Bool.or_eq_true, decide_eq_true_eq] at empty
    rcases empty with here | rest
    · by_cases low : start ≤ i
      · have : ¬ i ≤ stop := by omega
        simp [Box.contains, this]
      · simp [Box.contains, low]
    · simp [Box.contains, Box.not_contains_of_isEmpty box cell rest]

/-- Every cell between two cells of a box is in it. -/
theorem Box.contains_of_corners : ∀ (space box : Box) (cell : List Int),
    space.contains box.first = true → space.contains box.last = true →
      box.contains cell = true → space.contains cell = true
  | [], [], [], _, _, _ => rfl
  | [], [], _ :: _, _, _, inside | _, _ :: _, [], _, _, inside => by simp [Box.contains] at inside
  | [], _ :: _, _, low, _, _ | _ :: _, [], _, low, _, _ => by simp [Box.first, Box.contains] at low
  | (lo, hi) :: space, (start, stop) :: box, i :: cell, low, high, inside => by
    simp only [Box.first, Box.last, List.map_cons, Box.contains, Bool.and_eq_true,
      decide_eq_true_eq] at low high inside ⊢
    exact ⟨⟨by omega, by omega⟩, Box.contains_of_corners space box cell low.2 high.2 inside.2⟩

/-- How many of the boxes hold the cell. -/
def writes (boxes : List Box) (cell : List Int) : Nat := boxes.countP (·.contains cell)

/-! ## Finding a cell not written exactly once -/

/-- The rest of each box that holds index `i` on its first axis. -/
def slice (i : Int) (boxes : List Box) : List Box :=
  boxes.filterMap fun
    | (start, stop) :: box => if start ≤ i ∧ i ≤ stop then some box else none
    | [] => none

theorem writes_cons (i : Int) (cell : List Int) : ∀ boxes : List Box,
    writes boxes (i :: cell) = writes (slice i boxes) cell
  | [] => rfl
  | [] :: boxes => by
    have more := writes_cons i cell boxes
    simp only [writes, slice] at more ⊢
    simp [Box.contains, more]
  | ((start, stop) :: box) :: boxes => by
    have more := writes_cons i cell boxes
    simp only [writes, slice] at more ⊢
    by_cases here : start ≤ i ∧ i ≤ stop
    · simp [List.countP_cons, Box.contains, here, more]
    · rw [List.countP_cons, more, List.filterMap_cons]
      have : (Box.contains ((start, stop) :: box) (i :: cell)) = false := by
        simp only [Box.contains, Bool.and_eq_false_iff, decide_eq_false_iff_not]
        by_cases low : start ≤ i
        · exact .inl (.inr fun high => here ⟨low, high⟩)
        · exact .inl (.inl low)
      simp [here, this]

private theorem mem_runs (i : Int) (xs : List Int) : i ∈ xs.eraseReps ↔ i ∈ xs := by
  have loop (a : Int) (rest acc : List Int) :
      i ∈ List.eraseRepsBy.loop (· == ·) a rest acc ↔ i ∈ acc ∨ i = a ∨ i ∈ rest := by
    induction rest generalizing a acc with
    | nil => simp [List.eraseRepsBy.loop, or_comm]
    | cons b rest ih =>
      by_cases h : a = b
      · subst b
        simp [List.eraseRepsBy.loop, ih]
      · simp only [List.eraseRepsBy.loop, beq_eq_false_iff_ne.mpr h, ih, List.mem_cons]
        grind
  cases xs <;> simp [List.eraseReps, List.eraseRepsBy, loop]

/-- The indices of `[lo, hi]` where the set of boxes over an index can change:
`lo`, each box's start and the index after each box's stop. -/
def representatives (lo hi : Int) (boxes : List Box) : List Int :=
  -- Collapse repeated starts before sorting when strips span this whole axis.
  ((lo :: boxes.flatMap fun
    | (start, stop) :: _ => [start, stop + 1]
    | [] => []).filter fun i => decide (lo ≤ i) && decide (i ≤ hi)).eraseReps.mergeSort.eraseReps

theorem mem_representatives {lo hi i : Int} {boxes : List Box} :
    i ∈ representatives lo hi boxes ↔ (lo ≤ i ∧ i ≤ hi) ∧
      (i = lo ∨ ∃ start stop box, (start, stop) :: box ∈ boxes ∧ (i = start ∨ i = stop + 1)) := by
  simp only [representatives, mem_runs]
  rw [(List.mergeSort_perm _ _).mem_iff]
  simp only [mem_runs, List.mem_filter, List.mem_cons, List.mem_flatMap, Bool.and_eq_true, decide_eq_true_eq]
  rw [and_comm]
  refine and_congr_right fun _ => or_congr_right ?_
  constructor
  · rintro ⟨box, inBoxes, isEnd⟩
    match box, isEnd with
    | (start, stop) :: rest, isEnd => exact ⟨start, stop, rest, inBoxes, by simpa using isEnd⟩
  · rintro ⟨start, stop, box, inBoxes, isEnd⟩
    exact ⟨_, inBoxes, by simpa using isEnd⟩

/-- A nonempty list of integers bounded by `x` holds a greatest one. -/
theorem exists_greatest (x : Int) : ∀ (is : List Int) (i : Int), i ∈ is → i ≤ x →
    ∃ r ∈ is, r ≤ x ∧ ∀ j ∈ is, j ≤ x → j ≤ r
  | [], _, inIs, _ => by cases inIs
  | first :: more, i, inIs, below => by
    by_cases rest : ∃ j ∈ more, j ≤ x
    · obtain ⟨j, inMore, jBelow⟩ := rest
      obtain ⟨r, rIn, rBelow, greatest⟩ := exists_greatest x more j inMore jBelow
      by_cases larger : first ≤ x ∧ r < first
      · refine ⟨first, List.mem_cons_self .., larger.1, fun k kIn kBelow => ?_⟩
        rcases List.mem_cons.1 kIn with rfl | kMore
        · exact Int.le_refl _
        · have := greatest k kMore kBelow; omega
      · refine ⟨r, List.mem_cons_of_mem _ rIn, rBelow, fun k kIn kBelow => ?_⟩
        rcases List.mem_cons.1 kIn with rfl | kMore
        · by_contra bigger; exact larger ⟨kBelow, by omega⟩
        · exact greatest k kMore kBelow
    · rcases List.mem_cons.1 inIs with rfl | inMore
      · refine ⟨i, List.mem_cons_self .., below, fun k kIn kBelow => ?_⟩
        rcases List.mem_cons.1 kIn with rfl | kMore
        · exact Int.le_refl _
        · exact absurd ⟨k, kMore, kBelow⟩ rest
      · exact absurd ⟨i, inMore, below⟩ rest

/-- Every index of an axis has a representative with the same boxes over it. -/
theorem exists_representative {lo hi x : Int} (boxes : List Box) (low : lo ≤ x) (high : x ≤ hi) :
    ∃ r ∈ representatives lo hi boxes, slice r boxes = slice x boxes := by
  obtain ⟨r, rIn, rBelow, greatest⟩ := exists_greatest x (representatives lo hi boxes) lo
    (mem_representatives.2 ⟨⟨Int.le_refl _, by omega⟩, .inl rfl⟩) low
  have rLow := (mem_representatives.1 rIn).1.1
  refine ⟨r, rIn, List.filterMap_congr fun box inBoxes => ?_⟩
  match box, inBoxes with
  | [], _ => rfl
  | (start, stop) :: rest, inBoxes =>
    have startBelow : start ≤ x → start ≤ r := by
      intro below
      by_cases inside : lo ≤ start
      · exact greatest start (mem_representatives.2
          ⟨⟨inside, by omega⟩, .inr ⟨start, stop, rest, inBoxes, .inl rfl⟩⟩) below
      · omega
    have stopAbove : r ≤ stop → x ≤ stop := by
      intro above
      by_contra beyond
      have := greatest (stop + 1) (mem_representatives.2
        ⟨⟨by omega, by omega⟩, .inr ⟨start, stop, rest, inBoxes, .inr rfl⟩⟩) (by omega)
      omega
    have same : (start ≤ r ∧ r ≤ stop) ↔ (start ≤ x ∧ x ≤ stop) :=
      ⟨fun h => ⟨by omega, stopAbove h.2⟩, fun h => ⟨startBelow h.1, by omega⟩⟩
    simp only [same]

private def intersecting (indices : List Int) (boxes : List Box) : List Box :=
  if h : indices ≠ [] then
    let lo := indices.min h
    let hi := indices.max h
    boxes.filter fun
      | (start, stop) :: _ => decide (start ≤ hi ∧ lo ≤ stop)
      | [] => false
  else []

private theorem slice_intersecting {i : Int} {indices : List Int} (mem : i ∈ indices)
    (boxes : List Box) : slice i (intersecting indices boxes) = slice i boxes := by
  have low := List.min_le_of_mem mem
  have high := List.le_max_of_mem mem
  rw [intersecting, dite_eq_left (List.ne_nil_of_mem mem)]
  simp only [slice, List.filterMap_filter]
  congr 1
  funext box
  match box with
  | [] => rfl
  | (start, stop) :: rest =>
    by_cases hit : start ≤ i ∧ i ≤ stop
    · have bounds : start ≤ indices.max (List.ne_nil_of_mem mem) ∧
          indices.min (List.ne_nil_of_mem mem) ≤ stop := by omega
      simp [bounds]
    · simp [hit]

/-- Divide the sorted boundaries in half, keeping only boxes that can contribute
to each half. For disjoint strips each level visits only O(number of strips) boxes. -/
private def search (visit : Int → List Box → Option (List Int)) :
    Nat → List Int → List Box → Option (List Int)
  | 0, indices, boxes => indices.findSome? fun i => visit i (slice i boxes)
  | _ + 1, [], _ => none
  | _ + 1, [i], boxes => visit i (slice i boxes)
  | n + 1, indices@(_ :: _ :: _), boxes =>
    let mid := indices.length / 2
    let left := indices.take mid
    let right := indices.drop mid
    search visit n left (intersecting left boxes) <|>
      search visit n right (intersecting right boxes)

private theorem search_eq (visit : Int → List Box → Option (List Int)) (n : Nat)
    (indices : List Int) (boxes : List Box) :
    search visit n indices boxes = indices.findSome? fun i => visit i (slice i boxes) := by
  have prune (xs : List Int) (boxes : List Box) :
      (xs.findSome? fun i => visit i (slice i (intersecting xs boxes))) =
      xs.findSome? fun i => visit i (slice i boxes) := by
    generalize h : intersecting xs boxes = smaller
    have same : ∀ i ∈ xs, slice i smaller = slice i boxes := by
      subst smaller
      exact fun _ mem => slice_intersecting mem boxes
    clear h
    induction xs with
    | nil => rfl
    | cons i rest ih =>
      simp only [List.findSome?_cons, same i (by simp), ih (fun j hj => same j (by simp [hj]))]
  induction n generalizing indices boxes with
  | zero => rfl
  | succ n ih =>
    match indices with
    | [] => rfl
    | [i] => simp [search]
    | a :: b :: rest =>
      rw [search]
      rw [ih, ih, prune, prune]
      simp only [Option.orElse_eq_orElse, Option.orElse_eq_or, ← List.findSome?_append, List.take_append_drop]

/-- Prepend a box to each bucket in a half-open range of offsets. -/
private def addRange (box : Box) (start : Nat) : Nat → Array (List Box) → Array (List Box)
  | 0, acc => acc
  | n + 1, acc => addRange box start n (acc.modify (start + n) (box :: ·))

private theorem addRange_eq (box : Box) (start n k : Nat) (acc : Array (List Box)) :
    (addRange box start n acc)[k]? =
      if start ≤ k ∧ k < start + n then acc[k]?.map (box :: ·) else acc[k]? := by
  induction n generalizing acc with
  | zero => simp [addRange]; omega
  | succ n ih =>
    by_cases last : start + n = k
    · subst k
      simp [addRange, ih, Array.getElem?_modify]
    · have same : (start ≤ k ∧ k < start + (n + 1)) ↔ start ≤ k ∧ k < start + n := by omega
      simp [addRange, ih, Array.getElem?_modify, last, same]

/-- Bucket intervals by offset, retaining the order of each slice. -/
private def buckets (lo : Int) (width : Nat) (boxes : List Box) : Array (List Box) :=
  boxes.foldr (fun box acc => match box with
    | [] => acc
    | (i, j) :: rest =>
      let start := (i - lo).toNat
      addRange rest start ((j + 1 - lo).toNat - start) acc) (Array.replicate width [])

private theorem bucket_eq (lo : Int) (width k : Nat) (bound : k < width)
    (boxes : List Box) :
    (buckets lo width boxes)[k]? = some (slice (lo + k) boxes) := by
  induction boxes with
  | nil => simp [buckets, slice, bound]
  | cons box more ih =>
    match box with
    | [] => exact ih
    | (i, j) :: tail =>
      have same : ((i - lo).toNat ≤ k ∧
          k < (i - lo).toNat + ((j + 1 - lo).toNat - (i - lo).toNat)) ↔
          i ≤ lo + k ∧ lo + k ≤ j := by omega
      simp only [buckets, slice] at ih ⊢
      simp only [List.foldr_cons, List.filterMap_cons, addRange_eq, ih, same]
      split <;> rfl

/-- Bound both table size and total bucket insertions by the work of a balanced search,
with a small minimum per box for short partitions. -/
private def dense (lo hi : Int) (boxes : List Box) : Bool :=
  let n := boxes.length
  let budget := max 4 n.log2 * n
  decide ((hi + 1 - lo).toNat ≤ budget) &&
    -- When all boxes span the axis, one representative avoids repeating the inner search.
    (lo == hi || boxes.any fun
      | [] => false
      | (i, j) :: _ => i != lo || j != hi) &&
    decide (boxes.foldl (fun total box => match box with
      | [] => total
      | (i, j) :: _ => total + (j + 1 - i).toNat) 0 ≤ budget)

private def axisIndices (lo hi : Int) :=
  (List.range (hi + 1 - lo).toNat).map (fun k : Nat => lo + k)

private def indicesFor (lo hi : Int) (boxes : List Box) : List Int :=
  if dense lo hi boxes then axisIndices lo hi
  else representatives lo hi boxes

private def searchAxis (visit : Int → List Box → Option (List Int))
    (lo hi : Int) (boxes : List Box) : Option (List Int) :=
  if dense lo hi boxes then
    let table := buckets lo (hi + 1 - lo).toNat boxes
    (axisIndices lo hi).findSome? fun i => visit i (table[(i - lo).toNat]?.getD [])
  else
    let indices := representatives lo hi boxes
    search visit indices.length indices boxes

private theorem searchAxis_eq (visit : Int → List Box → Option (List Int))
    (lo hi : Int) (boxes : List Box) :
    searchAxis visit lo hi boxes =
      (indicesFor lo hi boxes).findSome? fun i => visit i (slice i boxes) := by
  by_cases h : dense lo hi boxes = true
  · simp only [searchAxis, indicesFor, axisIndices, h, ite_true]
    generalize hn : List.range (hi + 1 - lo).toNat = xs
    have bounded : ∀ k ∈ xs, k < (hi + 1 - lo).toNat := by simp [← hn]
    clear hn
    induction xs with
    | nil => rfl
    | cons k xs ih =>
      have hit := bucket_eq lo _ k (bounded k (by simp)) boxes
      simp only [List.map_cons, List.findSome?_cons, show (lo + k - lo).toNat = k by omega,
        hit, Option.getD_some, ih (fun j hj => bounded j (by simp [hj]))]
  · simp [searchAxis, indicesFor, h, search_eq]

/-- The first cell of the space, axis by axis over the representatives, that is
not written exactly once. -/
def findDefect : Box → List Box → Option (List Int)
  | [], boxes => if writes boxes [] = 1 then none else some []
  | (lo, hi) :: space, boxes =>
    searchAxis (fun i active => (findDefect space active).map (i :: ·)) lo hi boxes

/-- A cell `findDefect` names is in the space and is not written exactly once. -/
theorem findDefect_sound : ∀ (space : Box) (boxes : List Box) (cell : List Int),
    findDefect space boxes = some cell →
      space.contains cell = true ∧ writes boxes cell ≠ 1
  | [], boxes, cell, found => by
    simp only [findDefect] at found
    split at found
    · cases found
    · rename_i wrong
      cases found
      exact ⟨rfl, wrong⟩
  | (lo, hi) :: space, boxes, cell, found => by
    rw [findDefect, searchAxis_eq] at found
    obtain ⟨i, inReps, inner⟩ := List.exists_of_findSome?_eq_some found
    simp only [Option.map_eq_some_iff] at inner
    obtain ⟨rest, restFound, rfl⟩ := inner
    obtain ⟨inside, wrong⟩ := findDefect_sound space (slice i boxes) rest restFound
    have bounds : lo ≤ i ∧ i ≤ hi := by
      unfold indicesFor at inReps
      split at inReps
      · obtain ⟨k, hk, rfl⟩ := List.mem_map.mp inReps
        have := List.mem_range.mp hk
        omega
      · exact (mem_representatives.1 inReps).1
    exact ⟨by simp [Box.contains, bounds, inside], by rwa [writes_cons]⟩

/-- When `findDefect` names none, every cell of the space is written once. -/
theorem findDefect_complete : ∀ (space : Box) (boxes : List Box),
    findDefect space boxes = none →
      ∀ cell, space.contains cell = true → writes boxes cell = 1
  | [], boxes, clean, cell, inside => by
    match cell, inside with
    | [], _ =>
      by_contra wrong
      simp [findDefect, wrong] at clean
  | (lo, hi) :: space, boxes, clean, cell, inside => by
    match cell, inside with
    | i :: rest, inside =>
      simp only [Box.contains, Bool.and_eq_true, decide_eq_true_eq] at inside
      have rep : ∃ r ∈ indicesFor lo hi boxes, slice r boxes = slice i boxes := by
        unfold indicesFor
        split
        · exact ⟨i, List.mem_map.mpr ⟨(i - lo).toNat, List.mem_range.mpr (by omega),
            by omega⟩, rfl⟩
        · exact exists_representative boxes inside.1.1 inside.1.2
      obtain ⟨r, inReps, same⟩ := rep
      rw [findDefect, searchAxis_eq, List.findSome?_eq_none_iff] at clean
      have inner := clean r inReps
      rw [Option.map_eq_none_iff, same] at inner
      rw [writes_cons]
      exact findDefect_complete space (slice i boxes) inner rest inside.2

/-! ## The cover -/

/-- What an equation's left-hand side writes. -/
inductive Region where
  | whole
  | box (box : Box)
  /-- A form the check does not analyse. -/
  | unanalysable
  deriving DecidableEq

inductive Verdict where
  /-- Every element is written once. -/
  | exact
  /-- Some region is unanalysable, so the cover is not checked. -/
  | unchecked
  | gap (cell : List Int)
  | overlap (cell : List Int)
  | outside (cell : List Int)
  deriving DecidableEq

/-- The axis-by-axis hull of two boxes. -/
def hull (a b : Box) : Box := List.zipWith (fun i j => (min i.1 j.1, max i.2 j.2)) a b

/-- The smallest box holding every element the boxes write: the index space of
an unknown whose declared shape has no known size. -/
def bounding (boxes : List Box) : Option Box :=
  match boxes.filter (!·.isEmpty) with
  | [] => none
  | first :: more => some (more.foldl hull first)

/-- The boxes the regions write in a space: a whole-variable equation writes all
of it. `none` when a region is unanalysable, or is a box of another rank. -/
def boxesIn (space : Box) (regions : List Region) : Option (List Box) :=
  regions.mapM fun
    | .whole => some space
    | .box box => if box.length = space.length then some box else none
    | .unanalysable => none

/-- Check boxes against their space: a box that leaves it, then a cell not
written exactly once. -/
def coverBoxes (space : Box) (boxes : List Box) : Verdict :=
  let escaping := boxes.findSome? fun box =>
    if box.isEmpty then none
    else if !space.contains box.first then some box.first
    else if !space.contains box.last then some box.last
    else none
  match escaping with
  | some cell => .outside cell
  | none => match findDefect space boxes with
    | none => .exact
    | some cell => if writes boxes cell = 0 then .gap cell else .overlap cell

/-- The box parts of the regions. -/
def boxes (regions : List Region) : List Box :=
  regions.filterMap fun | .box box => some box | _ => none

/-- The index space: the declared one when its sizes are known, else the
smallest box holding every element written. `none` when no box says. -/
def spaceOf (declared : Option Box) (regions : List Region) : Option Box :=
  declared.orElse fun _ => bounding (boxes regions)

/-- The §4.9.4 cover check of one arrayed unknown. With no declared sizes and
no element written by a box, only whole-variable equations can write anything:
one writes everything once. -/
def cover (declared : Option Box) (regions : List Region) : Verdict :=
  if regions.contains .unanalysable then .unchecked
  else match spaceOf declared regions with
    | some space => match boxesIn space regions with
      | some boxes => coverBoxes space boxes
      | none => .unchecked
    | none => match (regions.filter (· == .whole)).length with
      | 0 | 1 => .exact
      | _ => .overlap []

/-- Every element of the space is written by exactly one box, and nothing
outside it is written. -/
def ExactlyOnce (space : Box) (boxes : List Box) : Prop :=
  ∀ cell, writes boxes cell = if space.contains cell then 1 else 0

private theorem writes_eq_zero_iff (boxes : List Box) (cell : List Int) :
    writes boxes cell = 0 ↔ ∀ box ∈ boxes, box.contains cell = false := by
  simp [writes, List.countP_eq_zero]

/-- **The check is exact.** Boxes are accepted if and only if every element of
the index space is written exactly once and no element outside it is written. -/
theorem coverBoxes_exact_iff (space : Box) (boxes : List Box) :
    coverBoxes space boxes = .exact ↔ ExactlyOnce space boxes := by
  unfold coverBoxes
  dsimp only
  split
  · rename_i cell escaping
    simp only [reduceCtorEq, false_iff]
    intro once
    obtain ⟨box, inBoxes, escapes⟩ := List.exists_of_findSome?_eq_some escaping
    have leaves : box.contains cell = true ∧ space.contains cell = false := by
      split at escapes
      · cases escapes
      · rename_i inhabited
        have inhabited := Bool.eq_false_iff.2 inhabited
        split at escapes
        · rename_i out; cases escapes
          exact ⟨box.contains_first inhabited, by simpa using out⟩
        · split at escapes
          · rename_i out; cases escapes
            exact ⟨box.contains_last inhabited, by simpa using out⟩
          · cases escapes
    have none_ := once cell
    simp only [leaves.2, Bool.false_eq_true, ite_false, writes_eq_zero_iff] at none_
    exact absurd leaves.1 (by simp [none_ box inBoxes])
  · rename_i inside
    rw [List.findSome?_eq_none_iff] at inside
    have within : ∀ box ∈ boxes, ∀ cell, box.contains cell = true → space.contains cell = true := by
      intro box inBoxes cell holds
      have corners := inside box inBoxes
      have inhabited : box.isEmpty = false := by
        cases empty : box.isEmpty
        · rfl
        · rw [box.not_contains_of_isEmpty cell empty] at holds; cases holds
      simp only [inhabited, Bool.false_eq_true, ite_false] at corners
      by_cases low : space.contains box.first = true
      · by_cases high : space.contains box.last = true
        · exact Box.contains_of_corners space box cell low high holds
        · simp [low, high] at corners
      · simp [low] at corners
    split
    · rename_i clean
      simp only [true_iff]
      intro cell
      split
      · rename_i inSpace; exact findDefect_complete space boxes clean cell inSpace
      · rename_i out
        rw [writes_eq_zero_iff]
        intro box inBoxes
        by_contra holds
        exact out (within box inBoxes cell (by simpa using holds))
    · rename_i cell found
      obtain ⟨inSpace, wrong⟩ := findDefect_sound space boxes cell found
      constructor
      · intro accepted; split at accepted <;> cases accepted
      · intro once
        have := once cell
        simp only [inSpace, ite_true] at this
        exact absurd this wrong

/-- **A refusal names a real defect**: a gap is an element of the space nothing
writes, an overlap an element of it written at least twice, and an outside
element is written but not in the space. -/
theorem coverBoxes_witness (space : Box) (boxes : List Box) (cell : List Int) :
    (coverBoxes space boxes = .gap cell → space.contains cell = true ∧ writes boxes cell = 0) ∧
    (coverBoxes space boxes = .overlap cell → space.contains cell = true ∧ 2 ≤ writes boxes cell) ∧
    (coverBoxes space boxes = .outside cell → space.contains cell = false ∧ 1 ≤ writes boxes cell) := by
  unfold coverBoxes
  dsimp only
  split
  · rename_i found escaping
    refine ⟨nofun, nofun, fun named => ?_⟩
    cases named
    obtain ⟨box, inBoxes, escapes⟩ := List.exists_of_findSome?_eq_some escaping
    have holds : box.contains cell = true ∧ space.contains cell = false := by
      split at escapes
      · cases escapes
      · rename_i inhabited
        have inhabited := Bool.eq_false_iff.2 inhabited
        split at escapes
        · rename_i out; cases escapes
          exact ⟨box.contains_first inhabited, by simpa using out⟩
        · split at escapes
          · rename_i out; cases escapes
            exact ⟨box.contains_last inhabited, by simpa using out⟩
          · cases escapes
    refine ⟨holds.2, Nat.one_le_iff_ne_zero.2 fun zero => ?_⟩
    rw [writes_eq_zero_iff] at zero
    exact absurd holds.1 (by simp [zero box inBoxes])
  · split
    · exact ⟨nofun, nofun, nofun⟩
    · rename_i found defect
      obtain ⟨inSpace, wrong⟩ := findDefect_sound space boxes found defect
      split
      · rename_i zero
        exact ⟨fun named => by cases named; exact ⟨inSpace, zero⟩, nofun, nofun⟩
      · rename_i some_
        exact ⟨nofun, fun named => by cases named; exact ⟨inSpace, by omega⟩, nofun⟩

/-! ### The index space of an undeclared shape -/

/-- Both extreme cells of `box` are in `space`. -/
private def Corners (space box : Box) : Prop :=
  space.contains box.first = true ∧ space.contains box.last = true

private theorem corners_iff_subset (space box : Box) (inhabited : box.isEmpty = false) :
    Corners space box ↔ ∀ cell, box.contains cell = true → space.contains cell = true :=
  ⟨fun corners cell => Box.contains_of_corners space box cell corners.1 corners.2,
    fun subset => ⟨subset _ (box.contains_first inhabited), subset _ (box.contains_last inhabited)⟩⟩

private theorem hull_inhabited : ∀ (a b : Box), a.length = b.length → a.isEmpty = false →
    b.isEmpty = false → (hull a b).isEmpty = false ∧ (hull a b).length = a.length
  | [], [], _, _, _ => ⟨rfl, rfl⟩
  | [], _ :: _, same, _, _ | _ :: _, [], same, _, _ => by simp at same
  | (_, _) :: a, (_, _) :: b, same, ha, hb => by
    simp only [Box.isEmpty, List.any_cons, Bool.or_eq_false_iff, decide_eq_false_iff_not] at ha hb
    obtain ⟨rest, length⟩ := hull_inhabited a b (by simpa using same) ha.2 hb.2
    simp only [hull, Box.isEmpty] at rest length ⊢
    simp only [List.zipWith_cons_cons, List.any_cons, Bool.or_eq_false_iff,
      decide_eq_false_iff_not, List.length_cons, length, and_true]
    exact ⟨by omega, rest⟩

private theorem corners_hull : ∀ (space a b : Box), a.length = b.length → a.isEmpty = false →
    b.isEmpty = false → (Corners space (hull a b) ↔ Corners space a ∧ Corners space b)
  | _, [], [], _, _, _ => by simp [hull, Corners]
  | _, [], _ :: _, same, _, _ | _, _ :: _, [], same, _, _ => by simp at same
  | [], _ :: _, _ :: _, _, _, _ => by simp [hull, Corners, Box.first, Box.contains]
  | (lo, hi) :: space, (_, _) :: a, (_, _) :: b, same, ha, hb => by
    simp only [Box.isEmpty, List.any_cons, Bool.or_eq_false_iff, decide_eq_false_iff_not] at ha hb
    have rest := corners_hull space a b (by simpa using same) ha.2 hb.2
    simp only [Corners, Box.first, Box.last, hull, List.zipWith_cons_cons, List.map_cons,
      Box.contains, Bool.and_eq_true, decide_eq_true_eq] at rest ⊢
    constructor
    · rintro ⟨⟨low, first⟩, high, last⟩
      obtain ⟨⟨af, al⟩, bf, bl⟩ := rest.1 ⟨first, last⟩
      exact ⟨⟨⟨by omega, af⟩, by omega, al⟩, ⟨by omega, bf⟩, by omega, bl⟩
    · rintro ⟨⟨⟨afLow, af⟩, alHigh, al⟩, ⟨bfLow, bf⟩, blHigh, bl⟩
      obtain ⟨first, last⟩ := rest.2 ⟨⟨af, al⟩, bf, bl⟩
      exact ⟨⟨by omega, first⟩, by omega, last⟩

private theorem foldl_hull (space : Box) : ∀ (more : List Box) (first : Box),
    first.isEmpty = false → (∀ box ∈ more, box.length = first.length ∧ box.isEmpty = false) →
      (more.foldl hull first).isEmpty = false ∧
        (Corners space (more.foldl hull first) ↔
          Corners space first ∧ ∀ box ∈ more, Corners space box)
  | [], first, inhabited, _ => by simp [inhabited]
  | box :: more, first, inhabited, all => by
    obtain ⟨sameLength, boxInhabited⟩ := all box (List.mem_cons_self ..)
    obtain ⟨hullInhabited, hullLength⟩ := hull_inhabited first box sameLength.symm inhabited boxInhabited
    obtain ⟨result, corners⟩ := foldl_hull space more (hull first box) hullInhabited
      (fun other inMore => by
        rw [hullLength]; exact all other (List.mem_cons_of_mem _ inMore))
    refine ⟨result, ?_⟩
    rw [List.foldl_cons, corners, corners_hull space first box sameLength.symm inhabited boxInhabited]
    simp [and_assoc]

/-- **The space of an undeclared shape is the smallest box holding what is
written.** For boxes of one rank, a box holds all of `bounding`'s space exactly
when it holds every element some box writes. -/
theorem bounding_least (boxes : List Box) (rank : Nat) (ranks : ∀ box ∈ boxes, box.length = rank)
    (space : Box) (found : bounding boxes = some space) (other : Box) :
    (∀ cell, space.contains cell = true → other.contains cell = true) ↔
      ∀ cell, 1 ≤ writes boxes cell → other.contains cell = true := by
  have written : (∀ cell, 1 ≤ writes boxes cell → other.contains cell = true) ↔
      ∀ box ∈ boxes.filter (!·.isEmpty), Corners other box := by
    constructor
    · intro all box inBoxes
      obtain ⟨belongs, inhabited⟩ := List.mem_filter.1 inBoxes
      rw [corners_iff_subset other box (by simpa using inhabited)]
      exact fun cell holds => all cell (List.countP_pos_iff.2 ⟨box, belongs, holds⟩)
    · intro all cell some_
      obtain ⟨box, belongs, holds⟩ := List.countP_pos_iff.1 some_
      have inhabited : box.isEmpty = false := by
        cases empty : box.isEmpty
        · rfl
        · rw [box.not_contains_of_isEmpty cell empty] at holds; cases holds
      exact (corners_iff_subset other box inhabited).1
        (all box (List.mem_filter.2 ⟨belongs, by simp [inhabited]⟩)) cell holds
  rw [written]
  have all : ∀ box ∈ boxes.filter (!·.isEmpty), box.length = rank ∧ box.isEmpty = false := by
    intro box inBoxes
    obtain ⟨belongs, inhabited⟩ := List.mem_filter.1 inBoxes
    exact ⟨ranks box belongs, by simpa using inhabited⟩
  unfold bounding at found
  split at found
  · cases found
  · rename_i first more isFilter
    cases found
    rw [isFilter] at all ⊢
    obtain ⟨firstRank, firstInhabited⟩ := all first (List.mem_cons_self ..)
    obtain ⟨inhabited, corners⟩ := foldl_hull other more first firstInhabited (fun box inMore => by
      rw [firstRank]; exact all box (List.mem_cons_of_mem _ inMore))
    rw [← corners_iff_subset other _ inhabited, corners]
    simp

private theorem mapM_eq_none {α β : Type} (f : α → Option β) : ∀ (xs : List α) (x : α), x ∈ xs →
    f x = none → xs.mapM f = none
  | first :: more, x, belongs, fails => by
    rcases List.mem_cons.1 belongs with rfl | later
    · simp [fails]
    · simp [mapM_eq_none f more x later fails]

/-- **The cover check is exact on the forms it analyses.** Once the index space
is known and every region is the whole variable or a box of its rank, the check
accepts if and only if every element of the space is written exactly once and
nothing outside it is written. -/
theorem cover_exact_iff (declared : Option Box) (regions : List Region) (space : Box)
    (boxes : List Box) (known : spaceOf declared regions = some space)
    (analysed : boxesIn space regions = some boxes) :
    cover declared regions = .exact ↔ ExactlyOnce space boxes := by
  have analysable : regions.contains .unanalysable = false := by
    cases present : regions.contains .unanalysable
    · rfl
    · rw [boxesIn, mapM_eq_none _ regions _ (List.contains_iff_mem.1 present) rfl] at analysed
      cases analysed
  rw [cover, analysable, known]
  simp only [Bool.false_eq_true, ite_false, analysed]
  exact coverBoxes_exact_iff space boxes

/-- **A cover with an unanalysable region is never refused.** -/
theorem cover_unanalysable (declared : Option Box) (regions : List Region)
    (present : .unanalysable ∈ regions) : cover declared regions = .unchecked := by
  simp [cover, present]

/-! ## The region a left-hand side writes -/

/-- A subscript of a written element: an integer literal, or an output index of
the enclosing `faq` plus an integer literal. -/
inductive Subscript where
  | literal (index : Int)
  | shifted (symbol : String) (offset : Int)
  deriving DecidableEq

/-- An analysable left-hand side, under any `D`: the variable itself, or an
element under a `faq` with these output ranges (none for a bare element). -/
inductive Target where
  | whole
  | element (output : List (String × Interval)) (subscripts : List Subscript)

/-- The index a subscript names at an assignment of the output symbols. -/
def Subscript.at (values : String → Int) : Subscript → Int
  | .literal index => index
  | .shifted symbol offset => values symbol + offset

/-- The interval a subscript writes. -/
def Subscript.interval (output : List (String × Interval)) : Subscript → Option Interval
  | .literal index => some (index, index)
  | .shifted symbol offset =>
    (output.lookup symbol).map fun (start, stop) => (start + offset, stop + offset)

/-- The output symbols the subscripts read, in subscript order. -/
def symbols (subscripts : List Subscript) : List String :=
  subscripts.filterMap fun | .shifted symbol _ => some symbol | .literal _ => none

/-- The region a target writes. A box needs distinct output symbols, each read
by exactly one subscript: a symbol read twice writes a diagonal, and one read
nowhere writes its elements once per value. -/
def Target.region : Target → Region
  | .whole => .whole
  | .element output subscripts =>
    if (output.map Prod.fst).Nodup ∧ (symbols subscripts).Perm (output.map Prod.fst) then
      match subscripts.mapM (·.interval output) with
      | some box => .box box
      | none => .unanalysable
    else .unanalysable

/-- An assignment gives each output symbol an index in its range. -/
def InRange (output : List (String × Interval)) (values : String → Int) : Prop :=
  ∀ entry ∈ output, entry.2.1 ≤ values entry.1 ∧ values entry.1 ≤ entry.2.2

private theorem lookup_of_mem {output : List (String × Interval)} (distinct : (output.map Prod.fst).Nodup)
    {symbol : String} {range : Interval} (belongs : (symbol, range) ∈ output) :
    output.lookup symbol = some range := by
  induction output with
  | nil => cases belongs
  | cons head more ih =>
    obtain ⟨name, first⟩ := head
    simp only [List.map_cons, List.nodup_cons] at distinct
    rcases List.mem_cons.1 belongs with same | later
    · cases same; simp [List.lookup]
    · have differs : (symbol == name) = false := by
        rw [beq_eq_false_iff_ne]
        rintro rfl
        exact distinct.1 (List.mem_map.2 ⟨_, later, rfl⟩)
      simp only [List.lookup, differs]
      exact ih distinct.2 later

private theorem mem_of_lookup {output : List (String × Interval)} {symbol : String} {range : Interval}
    (found : output.lookup symbol = some range) : (symbol, range) ∈ output := by
  obtain ⟨before, after, rfl, _⟩ := List.lookup_eq_some_iff.1 found
  simp

/-- The box holds a cell exactly when some values of the subscripts' symbols,
each in its range, spell it. -/
private theorem contains_iff_values (output : List (String × Interval)) :
    ∀ (subscripts : List Subscript) (box : Box), subscripts.mapM (·.interval output) = some box →
      (symbols subscripts).Nodup → ∀ cell : List Int, box.contains cell = true ↔
        ∃ values : String → Int, (∀ symbol ∈ symbols subscripts, ∀ range,
          output.lookup symbol = some range → range.1 ≤ values symbol ∧ values symbol ≤ range.2) ∧
          subscripts.map (·.at values) = cell
  | [], box, made, _, cell => by
    simp only [List.mapM_nil, Option.pure_def, Option.some.injEq] at made
    subst made
    cases cell <;> simp [Box.contains, symbols]
  | subscript :: more, box, made, distinct, cell => by
    simp only [List.mapM_cons, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def,
      Option.some.injEq] at made
    obtain ⟨⟨start, stop⟩, here, rest, restMade, rfl⟩ := made
    cases cell with
    | nil => simp [Box.contains]
    | cons i cell =>
      cases subscript with
      | literal index =>
        simp only [Subscript.interval, Option.some.injEq, Prod.mk.injEq] at here
        obtain ⟨rfl, rfl⟩ := here
        have ih := contains_iff_values output more rest restMade distinct cell
        simp only [Box.contains, Bool.and_eq_true, decide_eq_true_eq, ih, List.map_cons,
          Subscript.at, List.cons.injEq, symbols, List.filterMap_cons]
        constructor
        · rintro ⟨bounds, values, ranges, spelled⟩
          exact ⟨values, ranges, by omega, spelled⟩
        · rintro ⟨values, ranges, rfl, spelled⟩
          exact ⟨by omega, values, ranges, spelled⟩
      | shifted symbol offset =>
        simp only [Subscript.interval, Option.map_eq_some_iff, Prod.mk.injEq] at here
        obtain ⟨⟨first, last⟩, found, rfl, rfl⟩ := here
        simp only [symbols, List.filterMap_cons, List.nodup_cons] at distinct
        have ih := contains_iff_values output more rest restMade distinct.2 cell
        simp only [Box.contains, Bool.and_eq_true, decide_eq_true_eq, ih, List.map_cons,
          Subscript.at, List.cons.injEq, symbols, List.filterMap_cons, List.mem_cons,
          forall_eq_or_imp]
        constructor
        · rintro ⟨bounds, values, ranges, spelled⟩
          refine ⟨fun name => if name = symbol then i - offset else values name, ⟨?_, ?_⟩, ?_, ?_⟩
          · intro range isRange
            rw [found] at isRange
            cases isRange
            simp only [ite_true]
            omega
          · intro name inMore range isRange
            have : name ≠ symbol := fun same => distinct.1 (same ▸ inMore)
            simpa [this] using ranges name inMore range isRange
          · simp
          · rw [← spelled]
            apply List.map_congr_left
            intro other inMore
            cases other with
            | literal _ => rfl
            | shifted name shift =>
              have : name ≠ symbol := by
                rintro rfl
                exact distinct.1 (List.mem_filterMap.2 ⟨_, inMore, rfl⟩)
              simp [this]
        · rintro ⟨values, ⟨own, ranges⟩, rfl, spelled⟩
          have := own _ found
          exact ⟨by simp only at this; omega, values, ranges, spelled⟩

/-- **A region is what its equation writes.** When a left-hand side is read as a
box, the box holds a cell exactly when some assignment of the `faq`'s output
symbols, each in its range, writes that cell, and any two assignments that
write the same cell agree on every output symbol, so the equation writes each
cell of its box once. -/
theorem region_box_iff (output : List (String × Interval)) (subscripts : List Subscript) (box : Box)
    (read : (Target.element output subscripts).region = .box box) (cell : List Int) :
    (box.contains cell = true ↔
      ∃ values, InRange output values ∧ subscripts.map (·.at values) = cell) ∧
    ∀ first second : String → Int, subscripts.map (·.at first) = cell →
      subscripts.map (·.at second) = cell → ∀ entry ∈ output, first entry.1 = second entry.1 := by
  simp only [Target.region] at read
  split at read
  · rename_i form
    obtain ⟨distinct, same⟩ := form
    split at read
    · rename_i made
      cases read
      constructor
      · rw [contains_iff_values output subscripts box made (same.nodup_iff.2 distinct) cell]
        refine exists_congr fun values => and_congr_left fun _ => ?_
        constructor
        · intro ranges entry belongs
          exact ranges entry.1 (same.mem_iff.2 (List.mem_map.2 ⟨entry, belongs, rfl⟩)) entry.2
            (lookup_of_mem distinct belongs)
        · intro inRange symbol _ range found
          exact inRange (symbol, range) (mem_of_lookup found)
      · intro first second firstCell secondCell entry belongs
        have read_ : entry.1 ∈ symbols subscripts :=
          same.mem_iff.2 (List.mem_map.2 ⟨entry, belongs, rfl⟩)
        obtain ⟨subscript, inSubscripts, isSymbol⟩ := List.mem_filterMap.1 read_
        cases subscript with
        | literal _ => cases isSymbol
        | shifted symbol offset =>
          simp only [Option.some.injEq] at isSymbol
          subst isSymbol
          have agree := List.map_eq_map_iff.1 (firstCell.trans secondCell.symm) _ inSubscripts
          simp only [Subscript.at] at agree
          omega
    · cases read
  · cases read

end Esm.Flatten.Regions
