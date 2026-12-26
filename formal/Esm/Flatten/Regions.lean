import Mathlib.Data.List.Perm.Basic
import Mathlib.Data.List.Dedup

/-! The region cover of an arrayed unknown (esm-spec §4.9.4, Q-149 ruling).

Each equation that writes an arrayed unknown writes a region of its index space,
read off the equation's left-hand side (`Target.region`): the whole variable,
one element, or the grid a `faq` sweeps, whose ranges may have a step. The
unknown balances when the regions cover its index space exactly once. `cover`
decides that without trying every index: along each axis the grids over an
element change only where a grid starts or ends and otherwise repeat with the
least common multiple of the steps, so one period of each such run is enough. The
work follows the number of grids and of indices tried, not their product. -/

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

/-- The indices one axis of a written region holds: every `skip + 1`-th one from
`start` as far as `stop`. A unit-step range skips none. -/
structure Axis where
  start : Int
  stop : Int
  skip : Nat := 0
  deriving DecidableEq

/-- One written range for each axis. -/
abbrev Grid := List Axis

def Axis.holds (axis : Axis) (i : Int) : Bool :=
  decide (axis.start ≤ i) && decide (i ≤ axis.stop) && decide (((axis.skip + 1 : Nat) : Int) ∣ i - axis.start)

theorem Axis.holds_iff {axis : Axis} {i : Int} : axis.holds i = true ↔
    (axis.start ≤ i ∧ i ≤ axis.stop) ∧ ((axis.skip + 1 : Nat) : Int) ∣ i - axis.start := by
  simp [Axis.holds]

/-- The largest index the axis holds, when it holds one. -/
def Axis.last (axis : Axis) : Int := axis.stop - (axis.stop - axis.start) % ((axis.skip + 1 : Nat) : Int)

private theorem emod_le_self {a b : Int} (nonneg : 0 ≤ a) (positive : 0 < b) : a % b ≤ a := by
  have split_ := Int.mul_ediv_add_emod a b
  have := Int.mul_nonneg (by omega : 0 ≤ b) (Int.ediv_nonneg nonneg (by omega : 0 ≤ b))
  omega

/-- An axis with an index holds its start and `last`, and nothing outside them. -/
theorem Axis.holds_ends (axis : Axis) (inhabited : axis.start ≤ axis.stop) :
    axis.holds axis.start = true ∧ axis.holds axis.last = true ∧
      ∀ i, axis.holds i = true → axis.start ≤ i ∧ i ≤ axis.last := by
  obtain ⟨start, stop, skip⟩ := axis
  simp only [Axis.holds_iff, Axis.last] at inhabited ⊢
  generalize step_ : ((skip + 1 : Nat) : Int) = step
  have positive : 0 < step := by omega
  have low := Int.emod_nonneg (stop - start) (by omega : step ≠ 0)
  have small : (stop - start) % step ≤ stop - start := emod_le_self (by omega) positive
  refine ⟨⟨by omega, by simp⟩, ⟨by omega, ?_⟩, fun i holds => ⟨holds.1.1, ?_⟩⟩
  · have : stop - (stop - start) % step - start = step * ((stop - start) / step) := by
      have := Int.mul_ediv_add_emod (stop - start) step
      omega
    exact ⟨_, this⟩
  · obtain ⟨⟨_, below⟩, k, multiple⟩ := holds
    have same : (stop - i) % step = (stop - start) % step := by
      rw [show stop - start = stop - i + step * k by omega, Int.add_mul_emod_self_left]
    have := emod_le_self (a := stop - i) (b := step) (by omega) positive
    omega

/-- `cell`, one index for each axis, is on the grid. -/
def Grid.contains : Grid → List Int → Bool
  | [], [] => true
  | axis :: grid, i :: cell => axis.holds i && Grid.contains grid cell
  | _, _ => false

/-- No cell: some axis is empty. -/
def Grid.isEmpty (grid : Grid) : Bool := grid.any fun axis => decide (axis.stop < axis.start)

/-- The smallest box holding a grid that has a cell. -/
def Grid.extent (grid : Grid) : Box := grid.map fun axis => (axis.start, axis.last)

/-- All of a space, as a grid: what a whole-variable equation writes. -/
def Box.grid (box : Box) : Grid := box.map fun (start, stop) => { start, stop }

theorem Grid.not_contains_of_isEmpty : ∀ (grid : Grid) (cell : List Int),
    grid.isEmpty = true → grid.contains cell = false
  | [], _, empty => by simp [Grid.isEmpty] at empty
  | _ :: _, [], _ => rfl
  | axis :: grid, i :: cell, empty => by
    simp only [Grid.isEmpty, List.any_cons, Bool.or_eq_true, decide_eq_true_eq] at empty
    rcases empty with here | rest
    · have : axis.holds i = false := by
        rw [Bool.eq_false_iff, ne_eq, Axis.holds_iff]
        omega
      simp [Grid.contains, this]
    · simp [Grid.contains, Grid.not_contains_of_isEmpty grid cell rest]

theorem Grid.extent_inhabited : ∀ (grid : Grid), grid.isEmpty = false → grid.extent.isEmpty = false
  | [], _ => rfl
  | axis :: grid, inhabited => by
    simp only [Grid.isEmpty, List.any_cons, Bool.or_eq_false_iff, decide_eq_false_iff_not] at inhabited
    have more := Grid.extent_inhabited grid inhabited.2
    obtain ⟨first, _, ends⟩ := axis.holds_ends (by omega)
    have := ends _ first
    simp only [Grid.extent, Box.isEmpty] at more ⊢
    simp only [List.map_cons, List.any_cons, more, Bool.or_false, decide_eq_false_iff_not]
    omega

/-- A grid with a cell holds both extreme cells of its extent. -/
theorem Grid.contains_corners : ∀ grid : Grid, grid.isEmpty = false →
    grid.contains grid.extent.first = true ∧ grid.contains grid.extent.last = true
  | [], _ => ⟨rfl, rfl⟩
  | axis :: grid, inhabited => by
    simp only [Grid.isEmpty, List.any_cons, Bool.or_eq_false_iff, decide_eq_false_iff_not] at inhabited
    obtain ⟨low, high⟩ := Grid.contains_corners grid inhabited.2
    obtain ⟨first, last, _⟩ := axis.holds_ends (by omega)
    simp only [Box.first, Box.last, Grid.extent, List.map_map] at low high ⊢
    simp [Grid.contains, first, last, low, high]

theorem Grid.extent_contains : ∀ (grid : Grid) (cell : List Int),
    grid.contains cell = true → grid.extent.contains cell = true
  | [], [], _ => rfl
  | [], _ :: _, inside | _ :: _, [], inside => by simp [Grid.contains] at inside
  | axis :: grid, i :: cell, inside => by
    simp only [Grid.contains, Bool.and_eq_true] at inside
    have more := Grid.extent_contains grid cell inside.2
    have bounds := Axis.holds_iff.1 inside.1
    have := (axis.holds_ends (by omega)).2.2 i inside.1
    simp only [Grid.extent] at more ⊢
    simp [Box.contains, more, this]

theorem Box.grid_contains : ∀ (box : Box) (cell : List Int),
    box.grid.contains cell = box.contains cell
  | [], [] | [], _ :: _ | _ :: _, [] => rfl
  | (start, stop) :: box, i :: cell => by
    have more := Box.grid_contains box cell
    simp only [Box.grid] at more ⊢
    simp [Grid.contains, Box.contains, Axis.holds, more]

/-- How many of the grids hold the cell. -/
def writes (grids : List Grid) (cell : List Int) : Nat := grids.countP (·.contains cell)

/-! ## Finding a cell not written exactly once -/

/-- The rest of each grid that holds index `i` on its first axis. -/
def slice (i : Int) (grids : List Grid) : List Grid :=
  grids.filterMap fun
    | axis :: grid => if axis.holds i then some grid else none
    | [] => none

theorem writes_cons (i : Int) (cell : List Int) : ∀ grids : List Grid,
    writes grids (i :: cell) = writes (slice i grids) cell
  | [] => rfl
  | [] :: grids => by
    have more := writes_cons i cell grids
    simp only [writes, slice] at more ⊢
    simp [Grid.contains, more]
  | (axis :: grid) :: grids => by
    have more := writes_cons i cell grids
    simp only [writes, slice] at more ⊢
    by_cases here : axis.holds i = true
    · simp [List.countP_cons, Grid.contains, here, more]
    · rw [List.countP_cons, more, List.filterMap_cons]
      simp [here, Grid.contains]

/-- A common multiple of the steps on the grids' first axes. -/
def period : List Grid → Nat
  | [] => 1
  | [] :: grids => period grids
  | (axis :: _) :: grids => Nat.lcm (axis.skip + 1) (period grids)

theorem period_pos : ∀ grids : List Grid, 0 < period grids
  | [] => Nat.one_pos
  | [] :: grids => period_pos grids
  | (_ :: _) :: grids => Nat.lcm_pos (Nat.succ_pos _) (period_pos grids)

theorem dvd_period : ∀ (grids : List Grid) (axis : Axis) (grid : Grid), axis :: grid ∈ grids →
    axis.skip + 1 ∣ period grids
  | [] :: grids, _, grid, belongs => by
    simp only [List.mem_cons, reduceCtorEq, false_or] at belongs
    exact dvd_period grids _ grid belongs
  | (first :: _) :: grids, axis, grid, belongs => by
    rcases List.mem_cons.1 belongs with same | later
    · cases same; exact Nat.dvd_lcm_left ..
    · exact Nat.dvd_trans (dvd_period grids axis grid later) (Nat.dvd_lcm_right ..)

/-- The first index from `lo` on where the axis would be written if it never stopped. -/
def Axis.next (axis : Axis) (lo : Int) : Int :=
  if lo ≤ axis.start then axis.start else lo + (axis.start - lo) % ((axis.skip + 1 : Nat) : Int)

theorem Axis.next_least {axis : Axis} {lo i : Int} (low : lo ≤ i) (holds : axis.holds i = true) :
    axis.next lo ≤ i ∧ ((axis.skip + 1 : Nat) : Int) ∣ i - axis.next lo := by
  obtain ⟨⟨above, _⟩, multiple⟩ := Axis.holds_iff.1 holds
  unfold Axis.next
  split
  · exact ⟨above, multiple⟩
  · generalize step_ : ((axis.skip + 1 : Nat) : Int) = step at *
    have positive : 0 < step := by omega
    have same : (axis.start - lo) % step = (i - lo) % step := by
      obtain ⟨k, multiple⟩ := multiple
      rw [show i - lo = axis.start - lo + step * k by omega, Int.add_mul_emod_self_left]
    have least := emod_le_self (a := i - lo) (b := step) (by omega) positive
    have split_ := Int.mul_ediv_add_emod (i - lo) step
    exact ⟨by omega, (i - lo) / step, by omega⟩

theorem Axis.holds_of_next {axis : Axis} {lo i : Int} (above : axis.next lo ≤ i)
    (multiple : ((axis.skip + 1 : Nat) : Int) ∣ i - axis.next lo) (below : i ≤ axis.stop) :
    axis.holds i = true := by
  rw [Axis.holds_iff]
  unfold Axis.next at above multiple
  split at above
  · rename_i first
    rw [ite_eq_left first] at multiple
    exact ⟨⟨above, below⟩, multiple⟩
  · rename_i later
    rw [ite_eq_right later] at multiple
    generalize step_ : ((axis.skip + 1 : Nat) : Int) = step at *
    have := Int.emod_nonneg (axis.start - lo) (by omega : step ≠ 0)
    have split_ := Int.mul_ediv_add_emod (axis.start - lo) step
    obtain ⟨k, multiple⟩ := multiple
    refine ⟨⟨by omega, below⟩, k - (axis.start - lo) / step, ?_⟩
    rw [Int.mul_sub]
    omega

/-- Prepend a grid to `count` buckets, `step` apart from `first` on. -/
private def addEvery (grid : Grid) (step : Nat) : Nat → Nat → Array (List Grid) → Array (List Grid)
  | _, 0, table => table
  | first, count + 1, table =>
    addEvery grid step (first + step) count (table.modify first (grid :: ·))

private theorem addEvery_eq (grid : Grid) (step : Nat) (positive : 0 < step) (count first k : Nat)
    (table : Array (List Grid)) :
    (addEvery grid step first count table)[k]? =
      if first ≤ k ∧ k < first + count * step ∧ step ∣ k - first
        then table[k]?.map (grid :: ·) else table[k]? := by
  induction count generalizing first table with
  | zero => simp [addEvery]; omega
  | succ count ih =>
    rw [addEvery, ih, Array.getElem?_modify, Nat.succ_mul]
    by_cases here : first = k
    · subst here
      have never : ¬ first + step ≤ first := by omega
      have some_ : 0 < count * step + step := by omega
      simp [never, some_]
    · by_cases later : first + step ≤ k
      · have same : step ∣ k - (first + step) ↔ step ∣ k - first := by
          rw [show k - first = k - (first + step) + step by omega]
          exact (Nat.dvd_add_left (Nat.dvd_refl _)).symm
        simp only [here, ite_false, same]
        congr 1
        simp only [eq_iff_iff]
        constructor <;> rintro ⟨_, _, h⟩ <;> exact ⟨by omega, by omega, h⟩
      · have outside : ¬ (first ≤ k ∧ k < first + (count * step + step) ∧ step ∣ k - first) := by
          rintro ⟨low, _, multiple⟩
          have := Nat.le_of_dvd (by omega) multiple
          omega
        simp [here, outside, later]

/-- How many indices of `[lo, hi]` the axis holds. -/
private def Axis.count (axis : Axis) (lo hi : Int) : Nat :=
  ((min hi axis.stop - axis.next lo) / ((axis.skip + 1 : Nat) : Int) + 1).toNat

/-- The slices at the `width` indices from `lo` on. Each grid is visited once and
then once for each index it holds. -/
private def buckets (lo : Int) (width : Nat) (grids : List Grid) : Array (List Grid) :=
  grids.foldr (fun grid table => match grid with
    | [] => table
    | axis :: rest => addEvery rest (axis.skip + 1) (axis.next lo - lo).toNat
        (axis.count lo (lo + width - 1)) table) (Array.replicate width [])

private theorem Axis.le_next (axis : Axis) (lo : Int) : lo ≤ axis.next lo := by
  unfold Axis.next
  split
  · assumption
  · have := Int.emod_nonneg (axis.start - lo) (by omega : ((axis.skip + 1 : Nat) : Int) ≠ 0)
    omega

private theorem bucket_eq (lo : Int) (width k : Nat) (bound : k < width) (grids : List Grid) :
    (buckets lo width grids)[k]? = some (slice (lo + k) grids) := by
  induction grids with
  | nil => simp [buckets, slice, bound]
  | cons grid more ih =>
    match grid with
    | [] => exact ih
    | axis :: rest =>
      have same : ((axis.next lo - lo).toNat ≤ k ∧
          k < (axis.next lo - lo).toNat + axis.count lo (lo + width - 1) * (axis.skip + 1) ∧
          axis.skip + 1 ∣ k - (axis.next lo - lo).toNat) ↔ axis.holds (lo + k) = true := by
        have low := axis.le_next lo
        have shift (above : (axis.next lo - lo).toNat ≤ k) :
            ((k - (axis.next lo - lo).toNat : Nat) : Int) = lo + k - axis.next lo := by omega
        have split_ := Int.mul_ediv_add_emod (min (lo + width - 1) axis.stop - axis.next lo)
          ((axis.skip + 1 : Nat) : Int)
        have small := Int.emod_lt_of_pos (min (lo + width - 1) axis.stop - axis.next lo)
          (by omega : (0 : Int) < ((axis.skip + 1 : Nat) : Int))
        have nonneg := Int.emod_nonneg (min (lo + width - 1) axis.stop - axis.next lo)
          (by omega : ((axis.skip + 1 : Nat) : Int) ≠ 0)
        unfold Axis.count
        generalize (min (lo + width - 1) axis.stop - axis.next lo) / ((axis.skip + 1 : Nat) : Int) = q at *
        constructor
        · rintro ⟨above, below, multiple⟩
          have multiple := Int.natCast_dvd_natCast.2 multiple
          rw [shift above] at multiple
          refine Axis.holds_of_next (by omega) multiple ?_
          obtain ⟨m, multiple⟩ := multiple
          generalize step_ : ((axis.skip + 1 : Nat) : Int) = step at *
          have less : m < (q + 1).toNat := by
            by_contra more
            have := Int.mul_le_mul_of_nonneg_left (by omega : ((q + 1).toNat : Int) ≤ m)
              (by omega : 0 ≤ step)
            have below := Int.ofNat_lt.2 below
            rw [Int.natCast_add, Int.natCast_mul, step_, Int.mul_comm] at below
            omega
          have : 0 ≤ m := by
            by_contra negative
            have := Int.mul_le_mul_of_nonneg_left (by omega : m ≤ -1) (by omega : 0 ≤ step)
            omega
          have := Int.mul_le_mul_of_nonneg_left (by omega : m ≤ q) (by omega : 0 ≤ step)
          omega
        · intro holds
          obtain ⟨above, multiple⟩ := Axis.next_least (by omega : lo ≤ lo + (k : Int)) holds
          have stop := (Axis.holds_iff.1 holds).1.2
          have above' : (axis.next lo - lo).toNat ≤ k := by omega
          refine ⟨above', ?_, Int.natCast_dvd_natCast.1 (by rw [shift above']; exact multiple)⟩
          obtain ⟨m, multiple⟩ := multiple
          generalize step_ : ((axis.skip + 1 : Nat) : Int) = step at *
          have mLow : 0 ≤ m := by
            by_contra negative
            have := Int.mul_le_mul_of_nonneg_left (by omega : m ≤ -1) (by omega : 0 ≤ step)
            omega
          have mHigh : m ≤ q := by
            by_contra more
            have := Int.mul_le_mul_of_nonneg_left (by omega : q + 1 ≤ m) (by omega : 0 ≤ step)
            rw [Int.mul_add] at this
            omega
          have := Int.mul_le_mul_of_nonneg_left (by omega : m + 1 ≤ ((q + 1).toNat : Int))
            (by omega : 0 ≤ step)
          rw [Int.mul_add] at this
          apply Int.ofNat_lt.1
          rw [Int.natCast_add, Int.natCast_mul, step_, Int.mul_comm _ step]
          omega
      simp only [buckets, slice] at ih ⊢
      simp only [List.foldr_cons, List.filterMap_cons, addEvery_eq _ _ (Nat.succ_pos _), ih, same]
      split <;> rfl

/-- `result` is what trying `visit` on the slice at each index of `[lo, hi]`
finds: an answer it gives at one of them, or none when it gives none at any. -/
private structure Finds (visit : Int → List Grid → Option (List Int)) (lo hi : Int)
    (grids : List Grid) (result : Option (List Int)) : Prop where
  sound : ∀ cell, result = some cell → ∃ i, (lo ≤ i ∧ i ≤ hi) ∧ visit i (slice i grids) = some cell
  complete : result = none → ∀ i, lo ≤ i → i ≤ hi → visit i (slice i grids) = none

section Search

variable {visit : Int → List Grid → Option (List Int)} {lo hi : Int} {grids : List Grid}

private theorem Finds.append {mid : Int} {left right : Option (List Int)} (low : lo ≤ mid)
    (high : mid ≤ hi + 1) (first : Finds visit lo (mid - 1) grids left)
    (second : Finds visit mid hi grids right) : Finds visit lo hi grids (left <|> right) := by
  constructor
  · intro cell found
    cases left with
    | some value =>
      obtain ⟨i, bounds, here⟩ := first.sound cell (by simpa using found)
      exact ⟨i, by omega, here⟩
    | none =>
      obtain ⟨i, bounds, here⟩ := second.sound cell (by simpa using found)
      exact ⟨i, by omega, here⟩
  · intro clean i above below
    cases left with
    | some value => simp at clean
    | none =>
      by_cases side : i < mid
      · exact first.complete rfl i above (by omega)
      · exact second.complete (by simpa using clean) i (by omega) below

private theorem Finds.of_slices {fewer : List Grid} {result : Option (List Int)}
    (same : ∀ i, lo ≤ i → i ≤ hi → slice i fewer = slice i grids)
    (finds : Finds visit lo hi fewer result) : Finds visit lo hi grids result := by
  constructor
  · intro cell found
    obtain ⟨i, bounds, here⟩ := finds.sound cell found
    exact ⟨i, bounds, by rw [← same i bounds.1 bounds.2]; exact here⟩
  · intro clean i above below
    rw [← same i above below]
    exact finds.complete clean i above below

/-- Try `width` indices from `lo` on. -/
private def scan (visit : Int → List Grid → Option (List Int)) (lo : Int) (width : Nat)
    (grids : List Grid) : Option (List Int) :=
  let table := buckets lo width grids
  (List.range width).findSome? fun (k : Nat) => visit (lo + k) (table[k]?.getD [])

private theorem scan_finds (visit : Int → List Grid → Option (List Int)) (lo : Int) (width : Nat)
    (grids : List Grid) : Finds visit lo (lo + width - 1) grids (scan visit lo width grids) := by
  constructor
  · intro cell found
    obtain ⟨k, belongs, here⟩ := List.exists_of_findSome?_eq_some found
    have bound := List.mem_range.1 belongs
    rw [bucket_eq lo width k bound] at here
    exact ⟨lo + k, by omega, here⟩
  · intro clean i above below
    have here := List.findSome?_eq_none_iff.1 clean (i - lo).toNat (List.mem_range.2 (by omega))
    rw [bucket_eq lo width _ (by omega), show lo + ((i - lo).toNat : Int) = i by omega] at here
    exact here

/-- Try `width` indices from `lo` on, as many at a time as there are grids. -/
private def sweep (visit : Int → List Grid → Option (List Int)) (grids : List Grid)
    (lo : Int) (width : Nat) : Option (List Int) :=
  if width ≤ grids.length + 1 then scan visit lo width grids
  else scan visit lo (grids.length + 1) grids <|>
    sweep visit grids (lo + (grids.length + 1 : Nat)) (width - (grids.length + 1))
termination_by width

private theorem sweep_finds (visit : Int → List Grid → Option (List Int)) (grids : List Grid)
    (lo : Int) (width : Nat) : Finds visit lo (lo + width - 1) grids (sweep visit grids lo width) := by
  induction width using Nat.strongRecOn generalizing lo with
  | ind width ih =>
    unfold sweep
    split
    · exact scan_finds ..
    · have rest := ih (width - (grids.length + 1)) (by omega) (lo + (grids.length + 1 : Nat))
      rw [show lo + ((grids.length + 1 : Nat) : Int) + ((width - (grids.length + 1) : Nat) : Int) - 1 =
        lo + width - 1 by omega] at rest
      exact (scan_finds visit lo (grids.length + 1) grids).append (by omega) (by omega) rest

/-- Every grid runs over all of `[lo, hi]`, so the slices repeat with `period`. -/
private def allSpan (lo hi : Int) (grids : List Grid) : Bool :=
  grids.all fun
    | axis :: _ => decide (axis.start ≤ lo ∧ hi ≤ axis.stop)
    | [] => true

private theorem slice_repeats (span : allSpan lo hi grids = true) {i : Int} (low : lo ≤ i)
    (high : i ≤ hi) : slice (lo + (i - lo) % (period grids : Int)) grids = slice i grids := by
  have positive : (0 : Int) < period grids := by exact_mod_cast period_pos grids
  have nonneg := Int.emod_nonneg (i - lo) (by omega : (period grids : Int) ≠ 0)
  have atMost : (i - lo) % (period grids : Int) ≤ i - lo := emod_le_self (by omega) positive
  have repeats : (period grids : Int) ∣ i - (lo + (i - lo) % (period grids : Int)) :=
    ⟨(i - lo) / period grids, by have := Int.mul_ediv_add_emod (i - lo) (period grids); omega⟩
  generalize (i - lo) % (period grids : Int) = n at *
  refine List.filterMap_congr fun grid belongs => ?_
  match grid, belongs with
  | [], _ => rfl
  | axis :: rest, belongs =>
    have bounds : axis.start ≤ lo ∧ hi ≤ axis.stop := by
      simpa using List.all_eq_true.1 span _ belongs
    have step : ((axis.skip + 1 : Nat) : Int) ∣ i - (lo + n) :=
      Int.dvd_trans (by exact_mod_cast dvd_period grids axis rest belongs) repeats
    have same : axis.holds (lo + n) = axis.holds i := by
      rw [Bool.eq_iff_iff, Axis.holds_iff, Axis.holds_iff]
      rw [show i - axis.start = lo + n - axis.start + (i - (lo + n)) by omega, Int.dvd_add_left step]
      exact and_congr_left fun _ => ⟨fun _ => by omega, fun _ => by omega⟩
    simp only [same]

/-- Try the first period of `[lo, hi]`, where the slices repeat. -/
private def firstPeriod (visit : Int → List Grid → Option (List Int)) (lo hi : Int)
    (grids : List Grid) : Option (List Int) :=
  sweep visit grids lo (min (hi + 1 - lo).toNat (period grids))

private theorem firstPeriod_finds (visit : Int → List Grid → Option (List Int))
    (alike : ∀ i j slice cell, visit i slice = some cell → (visit j slice).isSome)
    (lo hi : Int) (grids : List Grid) (span : allSpan lo hi grids = true) :
    Finds visit lo hi grids (firstPeriod visit lo hi grids) := by
  have finds := sweep_finds visit grids lo (min (hi + 1 - lo).toNat (period grids))
  constructor
  · intro cell found
    obtain ⟨i, bounds, here⟩ := finds.sound cell found
    exact ⟨i, by omega, here⟩
  · intro clean i above below
    have positive : (0 : Int) < period grids := by exact_mod_cast period_pos grids
    have nonneg := Int.emod_nonneg (i - lo) (by omega : (period grids : Int) ≠ 0)
    have small := Int.emod_lt_of_pos (i - lo) positive
    have atMost : (i - lo) % (period grids : Int) ≤ i - lo := emod_le_self (by omega) positive
    have first := finds.complete clean (lo + (i - lo) % (period grids : Int)) (by omega) (by omega)
    rw [slice_repeats span above below] at first
    cases here : visit i (slice i grids) with
    | none => rfl
    | some cell => simpa [first] using alike i (lo + (i - lo) % (period grids : Int)) _ cell here

private theorem sweep_all (visit : Int → List Grid → Option (List Int)) (lo hi : Int)
    (grids : List Grid) : Finds visit lo hi grids (sweep visit grids lo (hi + 1 - lo).toNat) := by
  have finds := sweep_finds visit grids lo (hi + 1 - lo).toNat
  constructor
  · intro cell found
    obtain ⟨i, bounds, here⟩ := finds.sound cell found
    exact ⟨i, by omega, here⟩
  · exact fun clean i above below => finds.complete clean i above (by omega)

/-- Try `[lo, hi]`, or only its first period when the slices repeat. -/
private def segment (visit : Int → List Grid → Option (List Int)) (lo hi : Int)
    (grids : List Grid) : Option (List Int) :=
  if allSpan lo hi grids then firstPeriod visit lo hi grids
  else sweep visit grids lo (hi + 1 - lo).toNat

private theorem segment_finds (visit : Int → List Grid → Option (List Int))
    (alike : ∀ i j slice cell, visit i slice = some cell → (visit j slice).isSome)
    (lo hi : Int) (grids : List Grid) : Finds visit lo hi grids (segment visit lo hi grids) := by
  unfold segment
  split
  · exact firstPeriod_finds visit alike lo hi grids (by assumption)
  · exact sweep_all visit lo hi grids

/-- The grids that hold an index of `[lo, hi]` on their first axis. -/
private def meeting (lo hi : Int) (grids : List Grid) : List Grid :=
  grids.filter fun
    | axis :: _ => decide (axis.next lo ≤ min hi axis.stop)
    | [] => false

private theorem slice_meeting (i : Int) (low : lo ≤ i) (high : i ≤ hi) :
    slice i (meeting lo hi grids) = slice i grids := by
  simp only [slice, meeting, List.filterMap_filter]
  congr 1
  funext grid
  match grid with
  | [] => rfl
  | axis :: rest =>
    by_cases holds : axis.holds i = true
    · have := (Axis.next_least low holds).1
      have := (Axis.holds_iff.1 holds).1.2
      have : axis.next lo ≤ min hi axis.stop := by omega
      simp [this]
    · simp [holds]

/-- Try `[lo, hi]`, divided at `cuts`. Each half keeps only the grids that hold an
index in it, so a level of the division visits a grid at most once for each index
it contributes. -/
private def search (visit : Int → List Grid → Option (List Int)) :
    Nat → Int → Int → Array Int → List Grid → Option (List Int)
  | 0, lo, hi, _, grids => segment visit lo hi grids
  | fuel + 1, lo, hi, cuts, grids =>
    let half := cuts.size / 2
    match cuts[half]? with
    | none => segment visit lo hi grids
    | some cut =>
      if lo < cut ∧ cut ≤ hi then
        search visit fuel lo (cut - 1) (cuts.extract 0 half) (meeting lo (cut - 1) grids) <|>
          search visit fuel cut hi (cuts.extract (half + 1) cuts.size) (meeting cut hi grids)
      else segment visit lo hi grids

private theorem search_finds (visit : Int → List Grid → Option (List Int))
    (alike : ∀ i j slice cell, visit i slice = some cell → (visit j slice).isSome)
    (fuel : Nat) (lo hi : Int) (cuts : Array Int) (grids : List Grid) :
    Finds visit lo hi grids (search visit fuel lo hi cuts grids) := by
  induction fuel generalizing lo hi cuts grids with
  | zero => exact segment_finds visit alike lo hi grids
  | succ fuel ih =>
    unfold search
    dsimp only
    split
    · exact segment_finds visit alike lo hi grids
    · split
      · exact ((ih ..).of_slices slice_meeting).append (by omega) (by omega)
          ((ih ..).of_slices slice_meeting)
      · exact segment_finds visit alike lo hi grids

/-- The indices after `lo` where a grid starts or has ended. Between two of them
the slices repeat. -/
private def cuts (lo hi : Int) (grids : List Grid) : Array Int :=
  -- Collapse repeated ends before sorting too: many grids may share them.
  ((grids.flatMap fun
    | axis :: _ => [axis.start, axis.stop + 1]
    | [] => []).filter fun i => decide (lo < i) && decide (i ≤ hi)).eraseReps.mergeSort.eraseReps.toArray

/-- One table for the whole axis is small: its size and the number of entries are
within the work of a balanced search, with a small minimum per grid for short
partitions. -/
private def dense (lo hi : Int) (grids : List Grid) : Bool :=
  let n := grids.length
  let budget := max 4 n.log2 * n
  decide ((hi + 1 - lo).toNat ≤ budget) &&
    decide (grids.foldl (fun total grid => match grid with
      | [] => total
      | axis :: _ => total + axis.count lo hi) 0 ≤ budget)

private def searchAxis (visit : Int → List Grid → Option (List Int)) (lo hi : Int)
    (grids : List Grid) : Option (List Int) :=
  -- One period avoids repeating the inner search when all grids span the axis.
  if allSpan lo hi grids then firstPeriod visit lo hi grids
  else if dense lo hi grids then scan visit lo (hi + 1 - lo).toNat grids
  else
    let cuts := cuts lo hi grids
    search visit cuts.size lo hi cuts grids

private theorem searchAxis_finds (visit : Int → List Grid → Option (List Int))
    (alike : ∀ i j slice cell, visit i slice = some cell → (visit j slice).isSome)
    (lo hi : Int) (grids : List Grid) : Finds visit lo hi grids (searchAxis visit lo hi grids) := by
  unfold searchAxis
  split
  · exact firstPeriod_finds visit alike lo hi grids (by assumption)
  · split
    · have finds := scan_finds visit lo (hi + 1 - lo).toNat grids
      constructor
      · intro cell found
        obtain ⟨i, bounds, here⟩ := finds.sound cell found
        exact ⟨i, by omega, here⟩
      · exact fun clean i above below => finds.complete clean i above (by omega)
    · exact search_finds visit alike ..

end Search

/-- The first cell of the space, axis by axis, that is not written exactly once. -/
def findDefect : Box → List Grid → Option (List Int)
  | [], grids => if writes grids [] = 1 then none else some []
  | (lo, hi) :: space, grids =>
    searchAxis (fun i active => (findDefect space active).map (i :: ·)) lo hi grids

private theorem findDefect_finds (lo hi : Int) (space : Box) (grids : List Grid) :
    Finds (fun i active => (findDefect space active).map (i :: ·)) lo hi grids
      (findDefect ((lo, hi) :: space) grids) := by
  rw [findDefect]
  exact searchAxis_finds _ (fun _ _ _ _ found => by
    obtain ⟨_, here, _⟩ := Option.map_eq_some_iff.1 found
    simp [here]) lo hi grids

/-- A cell `findDefect` names is in the space and is not written exactly once. -/
theorem findDefect_sound : ∀ (space : Box) (grids : List Grid) (cell : List Int),
    findDefect space grids = some cell →
      space.contains cell = true ∧ writes grids cell ≠ 1
  | [], grids, cell, found => by
    simp only [findDefect] at found
    split at found
    · cases found
    · rename_i wrong
      cases found
      exact ⟨rfl, wrong⟩
  | (lo, hi) :: space, grids, cell, found => by
    obtain ⟨i, bounds, inner⟩ := (findDefect_finds lo hi space grids).sound cell found
    simp only [Option.map_eq_some_iff] at inner
    obtain ⟨rest, restFound, rfl⟩ := inner
    obtain ⟨inside, wrong⟩ := findDefect_sound space (slice i grids) rest restFound
    exact ⟨by simp [Box.contains, bounds, inside], by rwa [writes_cons]⟩

/-- When `findDefect` names none, every cell of the space is written once. -/
theorem findDefect_complete : ∀ (space : Box) (grids : List Grid),
    findDefect space grids = none →
      ∀ cell, space.contains cell = true → writes grids cell = 1
  | [], grids, clean, cell, inside => by
    match cell, inside with
    | [], _ =>
      by_contra wrong
      simp [findDefect, wrong] at clean
  | (lo, hi) :: space, grids, clean, cell, inside => by
    match cell, inside with
    | i :: rest, inside =>
      simp only [Box.contains, Bool.and_eq_true, decide_eq_true_eq] at inside
      have inner := (findDefect_finds lo hi space grids).complete clean i inside.1.1 inside.1.2
      rw [Option.map_eq_none_iff] at inner
      rw [writes_cons]
      exact findDefect_complete space (slice i grids) inner rest inside.2

/-! ## The cover -/

/-- What an equation's left-hand side writes. -/
inductive Region where
  | whole
  | grid (grid : Grid)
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

/-- The smallest box holding every element the grids write: the index space of
an unknown whose declared shape has no known size. -/
def bounding (grids : List Grid) : Option Box :=
  match (grids.filter (!·.isEmpty)).map Grid.extent with
  | [] => none
  | first :: more => some (more.foldl hull first)

/-- The grids the regions write in a space: a whole-variable equation writes all
of it. `none` when a region is unanalysable, or is a grid of another rank. -/
def gridsIn (space : Box) (regions : List Region) : Option (List Grid) :=
  regions.mapM fun
    | .whole => some space.grid
    | .grid grid => if grid.length = space.length then some grid else none
    | .unanalysable => none

/-- Check grids against their space: a grid that leaves it, then a cell not
written exactly once. -/
def coverGrids (space : Box) (grids : List Grid) : Verdict :=
  let escaping := grids.findSome? fun grid =>
    if grid.isEmpty then none
    else if !space.contains grid.extent.first then some grid.extent.first
    else if !space.contains grid.extent.last then some grid.extent.last
    else none
  match escaping with
  | some cell => .outside cell
  | none => match findDefect space grids with
    | none => .exact
    | some cell => if writes grids cell = 0 then .gap cell else .overlap cell

/-- The grid parts of the regions. -/
def grids (regions : List Region) : List Grid :=
  regions.filterMap fun | .grid grid => some grid | _ => none

/-- The index space: the declared one when its sizes are known, else the
smallest box holding every element written. `none` when no grid says. -/
def spaceOf (declared : Option Box) (regions : List Region) : Option Box :=
  declared.orElse fun _ => bounding (grids regions)

/-- The §4.9.4 cover check of one arrayed unknown. With no declared sizes and
no element written by a grid, only whole-variable equations can write anything:
one writes everything once. -/
def cover (declared : Option Box) (regions : List Region) : Verdict :=
  if regions.contains .unanalysable then .unchecked
  else match spaceOf declared regions with
    | some space => match gridsIn space regions with
      | some grids => coverGrids space grids
      | none => .unchecked
    | none => match (regions.filter (· == .whole)).length with
      | 0 | 1 => .exact
      | _ => .overlap []

/-- Every element of the space is written by exactly one grid, and nothing
outside it is written. -/
def ExactlyOnce (space : Box) (grids : List Grid) : Prop :=
  ∀ cell, writes grids cell = if space.contains cell then 1 else 0

private theorem writes_eq_zero_iff (grids : List Grid) (cell : List Int) :
    writes grids cell = 0 ↔ ∀ grid ∈ grids, grid.contains cell = false := by
  simp [writes, List.countP_eq_zero]

/-- **The check is exact.** Boxes are accepted if and only if every element of
the index space is written exactly once and no element outside it is written. -/
theorem coverGrids_exact_iff (space : Box) (grids : List Grid) :
    coverGrids space grids = .exact ↔ ExactlyOnce space grids := by
  unfold coverGrids
  dsimp only
  split
  · rename_i cell escaping
    simp only [reduceCtorEq, false_iff]
    intro once
    obtain ⟨grid, belongs, escapes⟩ := List.exists_of_findSome?_eq_some escaping
    have leaves : grid.contains cell = true ∧ space.contains cell = false := by
      split at escapes
      · cases escapes
      · rename_i inhabited
        have inhabited := Bool.eq_false_iff.2 inhabited
        split at escapes
        · rename_i out; cases escapes
          exact ⟨(grid.contains_corners inhabited).1, by simpa using out⟩
        · split at escapes
          · rename_i out; cases escapes
            exact ⟨(grid.contains_corners inhabited).2, by simpa using out⟩
          · cases escapes
    have none_ := once cell
    simp only [leaves.2, Bool.false_eq_true, ite_false, writes_eq_zero_iff] at none_
    exact absurd leaves.1 (by simp [none_ grid belongs])
  · rename_i inside
    rw [List.findSome?_eq_none_iff] at inside
    have within : ∀ grid ∈ grids, ∀ cell, grid.contains cell = true → space.contains cell = true := by
      intro grid belongs cell holds
      have corners := inside grid belongs
      have inhabited : grid.isEmpty = false := by
        cases empty : grid.isEmpty
        · rfl
        · rw [grid.not_contains_of_isEmpty cell empty] at holds; cases holds
      simp only [inhabited, Bool.false_eq_true, ite_false] at corners
      by_cases low : space.contains grid.extent.first = true
      · by_cases high : space.contains grid.extent.last = true
        · exact Box.contains_of_corners space grid.extent cell low high (grid.extent_contains cell holds)
        · simp [low, high] at corners
      · simp [low] at corners
    split
    · rename_i clean
      simp only [true_iff]
      intro cell
      split
      · rename_i inSpace; exact findDefect_complete space grids clean cell inSpace
      · rename_i out
        rw [writes_eq_zero_iff]
        intro grid belongs
        by_contra holds
        exact out (within grid belongs cell (by simpa using holds))
    · rename_i cell found
      obtain ⟨inSpace, wrong⟩ := findDefect_sound space grids cell found
      constructor
      · intro accepted; split at accepted <;> cases accepted
      · intro once
        have := once cell
        simp only [inSpace, ite_true] at this
        exact absurd this wrong

/-- **A refusal names a real defect**: a gap is an element of the space nothing
writes, an overlap an element of it written at least twice, and an outside
element is written but not in the space. -/
theorem coverGrids_witness (space : Box) (grids : List Grid) (cell : List Int) :
    (coverGrids space grids = .gap cell → space.contains cell = true ∧ writes grids cell = 0) ∧
    (coverGrids space grids = .overlap cell → space.contains cell = true ∧ 2 ≤ writes grids cell) ∧
    (coverGrids space grids = .outside cell → space.contains cell = false ∧ 1 ≤ writes grids cell) := by
  unfold coverGrids
  dsimp only
  split
  · rename_i found escaping
    refine ⟨nofun, nofun, fun named => ?_⟩
    cases named
    obtain ⟨grid, belongs, escapes⟩ := List.exists_of_findSome?_eq_some escaping
    have holds : grid.contains cell = true ∧ space.contains cell = false := by
      split at escapes
      · cases escapes
      · rename_i inhabited
        have inhabited := Bool.eq_false_iff.2 inhabited
        split at escapes
        · rename_i out; cases escapes
          exact ⟨(grid.contains_corners inhabited).1, by simpa using out⟩
        · split at escapes
          · rename_i out; cases escapes
            exact ⟨(grid.contains_corners inhabited).2, by simpa using out⟩
          · cases escapes
    refine ⟨holds.2, Nat.one_le_iff_ne_zero.2 fun zero => ?_⟩
    rw [writes_eq_zero_iff] at zero
    exact absurd holds.1 (by simp [zero grid belongs])
  · split
    · exact ⟨nofun, nofun, nofun⟩
    · rename_i found defect
      obtain ⟨inSpace, wrong⟩ := findDefect_sound space grids found defect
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
written.** For grids of one rank, a box holds all of `bounding`'s space exactly
when it holds every element some grid writes. -/
theorem bounding_least (grids : List Grid) (rank : Nat) (ranks : ∀ grid ∈ grids, grid.length = rank)
    (space : Box) (found : bounding grids = some space) (other : Box) :
    (∀ cell, space.contains cell = true → other.contains cell = true) ↔
      ∀ cell, 1 ≤ writes grids cell → other.contains cell = true := by
  have written : (∀ cell, 1 ≤ writes grids cell → other.contains cell = true) ↔
      ∀ grid ∈ grids.filter (!·.isEmpty), Corners other grid.extent := by
    constructor
    · intro all grid inGrids
      obtain ⟨belongs, inhabited⟩ := List.mem_filter.1 inGrids
      obtain ⟨low, high⟩ := grid.contains_corners (by simpa using inhabited)
      exact ⟨all _ (List.countP_pos_iff.2 ⟨grid, belongs, low⟩),
        all _ (List.countP_pos_iff.2 ⟨grid, belongs, high⟩)⟩
    · intro all cell some_
      obtain ⟨grid, belongs, holds⟩ := List.countP_pos_iff.1 some_
      have inhabited : grid.isEmpty = false := by
        cases empty : grid.isEmpty
        · rfl
        · rw [grid.not_contains_of_isEmpty cell empty] at holds; cases holds
      have corners := all grid (List.mem_filter.2 ⟨belongs, by simp [inhabited]⟩)
      exact Box.contains_of_corners other grid.extent cell corners.1 corners.2
        (grid.extent_contains cell holds)
  have asBoxes : (∀ grid ∈ grids.filter (!·.isEmpty), Corners other grid.extent) ↔
      ∀ box ∈ (grids.filter (!·.isEmpty)).map Grid.extent, Corners other box := List.forall_mem_map.symm
  rw [written, asBoxes]
  have all : ∀ box ∈ (grids.filter (!·.isEmpty)).map Grid.extent,
      box.length = rank ∧ box.isEmpty = false := by
    intro box inBoxes
    obtain ⟨grid, inGrids, rfl⟩ := List.mem_map.1 inBoxes
    obtain ⟨belongs, inhabited⟩ := List.mem_filter.1 inGrids
    exact ⟨by simpa [Grid.extent] using ranks grid belongs,
      grid.extent_inhabited (by simpa using inhabited)⟩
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
is known and every region is the whole variable or a grid of its rank, the check
accepts if and only if every element of the space is written exactly once and
nothing outside it is written. -/
theorem cover_exact_iff (declared : Option Box) (regions : List Region) (space : Box)
    (grids : List Grid) (known : spaceOf declared regions = some space)
    (analysed : gridsIn space regions = some grids) :
    cover declared regions = .exact ↔ ExactlyOnce space grids := by
  have analysable : regions.contains .unanalysable = false := by
    cases present : regions.contains .unanalysable
    · rfl
    · rw [gridsIn, mapM_eq_none _ regions _ (List.contains_iff_mem.1 present) rfl] at analysed
      cases analysed
  rw [cover, analysable, known]
  simp only [Bool.false_eq_true, ite_false, analysed]
  exact coverGrids_exact_iff space grids

/-- **A cover with an unanalysable region is never refused.** -/
theorem cover_unanalysable (declared : Option Box) (regions : List Region)
    (present : .unanalysable ∈ regions) : cover declared regions = .unchecked := by
  simp [cover, present]

/-! ## The region a left-hand side writes -/

/-- The indices of the range `[start, step, stop]`, which may fall. `none` for a
zero step. -/
def stepped (start step stop : Int) : Option Axis :=
  if step = 0 then none
  else if 0 < step then some ⟨start, stop, (step - 1).toNat⟩
  else some ⟨stop + (start - stop) % (-step), start, (-step - 1).toNat⟩

/-- **A stepped range holds the indices it reaches**: `start`, `start + step` and
so on as far as `stop`, whichever way it runs. -/
theorem stepped_holds_iff (start step stop : Int) (axis : Axis)
    (read : stepped start step stop = some axis) (i : Int) :
    axis.holds i = true ↔
      ∃ k : Nat, i = start + k * step ∧ (if 0 < step then i ≤ stop else stop ≤ i) := by
  unfold stepped at read
  split at read
  · cases read
  · rename_i nonzero
    split at read
    · rename_i rises
      cases read
      rw [Axis.holds_iff, ite_eq_left rises]
      dsimp only
      rw [show (((step - 1).toNat + 1 : Nat) : Int) = step by omega]
      constructor
      · rintro ⟨⟨low, high⟩, k, multiple⟩
        have : 0 ≤ k := by
          by_contra negative
          have := Int.mul_neg_of_pos_of_neg rises (by omega : k < 0)
          omega
        refine ⟨k.toNat, ?_, high⟩
        rw [Int.toNat_of_nonneg this, Int.mul_comm]
        omega
      · rintro ⟨k, rfl, high⟩
        have := Int.mul_nonneg (Int.natCast_nonneg k) (by omega : 0 ≤ step)
        exact ⟨⟨by omega, high⟩, k, by rw [Int.mul_comm]; omega⟩
    · rename_i falls
      cases read
      rw [Axis.holds_iff, ite_eq_right falls]
      dsimp only
      rw [show (((-step - 1).toNat + 1 : Nat) : Int) = -step by omega]
      have low := Int.emod_nonneg (start - stop) (by omega : -step ≠ 0)
      have split_ := Int.mul_ediv_add_emod (start - stop) (-step)
      constructor
      · rintro ⟨⟨above, below⟩, k, multiple⟩
        generalize (start - stop) / -step = q at split_
        have total : start - i = -step * (q - k) := by
          rw [Int.mul_sub]; omega
        have : 0 ≤ q - k := by
          by_contra negative
          have := Int.mul_neg_of_pos_of_neg (by omega : 0 < -step) (by omega : q - k < 0)
          omega
        refine ⟨(q - k).toNat, ?_, by omega⟩
        rw [Int.toNat_of_nonneg this, Int.mul_comm]
        rw [Int.neg_mul] at total
        omega
      · rintro ⟨k, rfl, above⟩
        have down : (k : Int) * -step = -(k * step) := Int.mul_neg ..
        have nonneg := Int.mul_nonneg (Int.natCast_nonneg k) (by omega : 0 ≤ -step)
        have same : (start - stop) % -step = (start + k * step - stop) % -step := by
          rw [show start - stop = start + k * step - stop + -step * k by
            rw [Int.mul_comm (-step)]; omega, Int.add_mul_emod_self_left]
        have := emod_le_self (a := start + k * step - stop) (b := -step) (by omega) (by omega)
        refine ⟨⟨by omega, by omega⟩, (start + k * step - stop) / -step, ?_⟩
        have := Int.mul_ediv_add_emod (start + k * step - stop) (-step)
        omega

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
  | element (output : List (String × Axis)) (subscripts : List Subscript)

/-- The index a subscript names at an assignment of the output symbols. -/
def Subscript.at (values : String → Int) : Subscript → Int
  | .literal index => index
  | .shifted symbol offset => values symbol + offset

/-- The indices a subscript writes. -/
def Subscript.axis (output : List (String × Axis)) : Subscript → Option Axis
  | .literal index => some { start := index, stop := index }
  | .shifted symbol offset => (output.lookup symbol).map fun range =>
    { range with start := range.start + offset, stop := range.stop + offset }

/-- The output symbols the subscripts read, in subscript order. -/
def symbols (subscripts : List Subscript) : List String :=
  subscripts.filterMap fun | .shifted symbol _ => some symbol | .literal _ => none

/-- The region a target writes. A grid needs distinct output symbols, each read
by exactly one subscript: a symbol read twice writes a diagonal, and one read
nowhere writes its elements once per value. -/
def Target.region : Target → Region
  | .whole => .whole
  | .element output subscripts =>
    if (output.map Prod.fst).Nodup ∧ (symbols subscripts).Perm (output.map Prod.fst) then
      match subscripts.mapM (·.axis output) with
      | some grid => .grid grid
      | none => .unanalysable
    else .unanalysable

/-- An assignment gives each output symbol an index in its range. -/
def InRange (output : List (String × Axis)) (values : String → Int) : Prop :=
  ∀ entry ∈ output, entry.2.holds (values entry.1) = true

private theorem lookup_of_mem {output : List (String × Axis)} (distinct : (output.map Prod.fst).Nodup)
    {symbol : String} {range : Axis} (belongs : (symbol, range) ∈ output) :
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

private theorem mem_of_lookup {output : List (String × Axis)} {symbol : String} {range : Axis}
    (found : output.lookup symbol = some range) : (symbol, range) ∈ output := by
  obtain ⟨before, after, rfl, _⟩ := List.lookup_eq_some_iff.1 found
  simp

/-- The grid holds a cell exactly when some values of the subscripts' symbols,
each in its range, spell it. -/
private theorem contains_iff_values (output : List (String × Axis)) :
    ∀ (subscripts : List Subscript) (grid : Grid), subscripts.mapM (·.axis output) = some grid →
      (symbols subscripts).Nodup → ∀ cell : List Int, grid.contains cell = true ↔
        ∃ values : String → Int, (∀ symbol ∈ symbols subscripts, ∀ range,
          output.lookup symbol = some range → range.holds (values symbol) = true) ∧
          subscripts.map (·.at values) = cell
  | [], grid, made, _, cell => by
    simp only [List.mapM_nil, Option.pure_def, Option.some.injEq] at made
    subst made
    cases cell <;> simp [Grid.contains, symbols]
  | subscript :: more, grid, made, distinct, cell => by
    simp only [List.mapM_cons, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def,
      Option.some.injEq] at made
    obtain ⟨axis, here, rest, restMade, rfl⟩ := made
    cases cell with
    | nil => simp [Grid.contains]
    | cons i cell =>
      cases subscript with
      | literal index =>
        simp only [Subscript.axis, Option.some.injEq] at here
        subst here
        have ih := contains_iff_values output more rest restMade distinct cell
        simp only [Grid.contains, Bool.and_eq_true, Axis.holds_iff, ih, List.map_cons,
          Subscript.at, List.cons.injEq, symbols, List.filterMap_cons]
        constructor
        · rintro ⟨bounds, values, ranges, spelled⟩
          exact ⟨values, ranges, by omega, spelled⟩
        · rintro ⟨values, ranges, rfl, spelled⟩
          exact ⟨⟨by omega, by simp⟩, values, ranges, spelled⟩
      | shifted symbol offset =>
        simp only [Subscript.axis, Option.map_eq_some_iff] at here
        obtain ⟨range, found, rfl⟩ := here
        have moved (value : Int) : Axis.holds { range with
            start := range.start + offset, stop := range.stop + offset } (value + offset) =
            range.holds value := by
          rw [Bool.eq_iff_iff, Axis.holds_iff, Axis.holds_iff]
          dsimp only
          rw [show value + offset - (range.start + offset) = value - range.start by omega]
          exact and_congr_left fun _ => ⟨fun h => ⟨by omega, by omega⟩, fun h => ⟨by omega, by omega⟩⟩
        simp only [symbols, List.filterMap_cons, List.nodup_cons] at distinct
        have ih := contains_iff_values output more rest restMade distinct.2 cell
        simp only [Grid.contains, Bool.and_eq_true, ih, List.map_cons,
          Subscript.at, List.cons.injEq, symbols, List.filterMap_cons, List.mem_cons,
          forall_eq_or_imp]
        constructor
        · rintro ⟨bounds, values, ranges, spelled⟩
          refine ⟨fun name => if name = symbol then i - offset else values name, ⟨?_, ?_⟩, ?_, ?_⟩
          · intro range isRange
            rw [found] at isRange
            cases isRange
            simpa [← moved (i - offset)] using bounds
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
          exact ⟨by rw [moved]; exact own _ found, values, ranges, spelled⟩

/-- **A region is what its equation writes.** When a left-hand side is read as a
grid, the grid holds a cell exactly when some assignment of the `faq`'s output
symbols, each in its range, writes that cell, and any two assignments that
write the same cell agree on every output symbol, so the equation writes each
cell of its grid once. -/
theorem region_grid_iff (output : List (String × Axis)) (subscripts : List Subscript) (grid : Grid)
    (read : (Target.element output subscripts).region = .grid grid) (cell : List Int) :
    (grid.contains cell = true ↔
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
      · rw [contains_iff_values output subscripts grid made (same.nodup_iff.2 distinct) cell]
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
