import Esm.Expr.ArrayConformance

/-! # Declared shapes, `makearray` regions and broadcast operators

`conformDims` is the one rule by which a value fills a variable's declared
extents: inline array data must have exactly those extents, and a scalar is
the value of every cell (esm-spec §6.3, §6.6.2; CONFORMANCE §5.28.4, §5.32,
§5.41). The static adapter applies it to defaults, overrides and computed
observeds. The remaining laws concern the extent of an assembled `makearray`
(`1 … max stop` over its non-empty regions), how the evaluator rejects inverted
`makearray` regions and invalid `broadcast` operators (§4.3.2, §4.3.4), and
the shape of a pointwise conditional with one array branch. -/

namespace Esm.Expr

open Esm.Closed

variable {α : Type}

/-- Why a value cannot fill a declared shape. -/
inductive ConformError where
  /-- A rectangular array with other extents or another rank. -/
  | extents (actual : List Nat)
  /-- Nested rows of different lengths, or a value that is not a number. -/
  | notRectangular

/-- An empty literal array, `[]`. It nests no arrays, so it has no extent
beyond its first axis and no rank of its own. -/
def Val.isEmptyLiteral : Val α → Bool
  | .arr1 [] | .arr2 [] | .arr3 [] => true
  | _ => false

/-- Fit a value to declared extents. A rectangular array must have exactly
those extents and is never truncated, padded or broadcast. An empty literal
matches any shape whose first extent is 0: every array it contains (none)
has the right extent (esm-spec §6.3). A scalar is the value of every cell of
the declared grid. -/
def conformDims (dims : List Nat) (value : Val α) : Except ConformError (Val α) :=
  if value.isEmptyLiteral then
    if dims.head? = some 0 then .ok (.shaped dims []) else .error (.extents [0])
  else
  match value.arrayData with
  | some (actual, _) => if actual = dims then .ok value else .error (.extents actual)
  | none =>
    match value with
    | .num _ | .inf _ =>
      .ok (if dims.isEmpty then value else .shaped dims (List.replicate dims.prod value))
    | _ => .error .notRectangular

/-- A scalar on a shaped variable has the declared extents, and every
in-range element reads that scalar. -/
theorem conformDims_scalar (dims : List Nat) (x : α) (nonempty : dims ≠ []) :
    ∃ cells, conformDims dims (.num x) = .ok (.shaped dims cells) ∧
      ∀ ix, List.Forall₂ (fun n i : Nat => i < n) dims ix →
        indexCell (.shaped dims cells) (oneBased ix) = .ok (.num x) := by
  refine ⟨List.replicate dims.prod (.num x), ?_, ?_⟩
  · have notEmpty : dims.isEmpty = false := List.isEmpty_eq_false_iff.mpr nonempty
    simp [conformDims, Val.isEmptyLiteral, Val.arrayData, notEmpty]
  · intro ix valid
    have located := coords_at_offset dims ix valid
    have inRange : ArrayData.offset dims ix < dims.prod := by
      rw [← coords_length_eq_product dims]
      exact (List.getElem?_eq_some_iff.mp located).1
    rw [indexCell_at_offset dims ix _ valid]
    simp [inRange]

private theorem not_isEmptyLiteral (value : Val α) (actual : List Nat) (cells : List (Val α))
    (rectangular : value.arrayData = some (actual, cells)) (occupied : cells ≠ []) :
    value.isEmptyLiteral = false := by
  cases value with
  | arr1 xs => cases xs with
    | nil => simp_all [Val.arrayData]
    | cons _ _ => rfl
  | arr2 rows => cases rows with
    | nil => simp_all [Val.arrayData]
    | cons _ _ => rfl
  | arr3 planes => cases planes with
    | nil => simp_all [Val.arrayData]
    | cons _ _ => rfl
  | _ => rfl

/-- An empty literal array is the value of any declared shape whose first
extent is 0, whatever the trailing extents. -/
theorem conformDims_empty_literal (dims : List Nat) (value : Val α)
    (empty : value.isEmptyLiteral = true) (firstZero : dims.head? = some 0) :
    conformDims dims value = .ok (.shaped dims []) := by
  simp [conformDims, empty, firstZero]

/-- Inline array data with at least one cell is accepted only with exactly
the declared extents, and then it is the value unchanged. -/
theorem conformDims_array (dims actual : List Nat) (cells : List (Val α)) (value result : Val α)
    (rectangular : value.arrayData = some (actual, cells)) (occupied : cells ≠ [])
    (accepted : conformDims dims value = .ok result) :
    actual = dims ∧ result = value := by
  unfold conformDims at accepted
  rw [not_isEmptyLiteral value actual cells rectangular occupied, rectangular] at accepted
  simp only [Bool.false_eq_true, ite_false] at accepted
  by_cases same : actual = dims
  · simp only [same, ite_true] at accepted
    exact ⟨same, (Except.ok.inj accepted).symm⟩
  · simp only [same, ite_false] at accepted
    cases accepted

/-- Rectangular data with other extents is reported with the extents it has. -/
theorem conformDims_extents_mismatch (dims actual : List Nat) (cells : List (Val α))
    (value : Val α) (rectangular : value.arrayData = some (actual, cells)) (occupied : cells ≠ [])
    (differs : actual ≠ dims) :
    conformDims dims value = .error (.extents actual) := by
  simp [conformDims, not_isEmptyLiteral value actual cells rectangular occupied, rectangular, differs]

/-- Rows of different lengths are never a value of any declared shape. -/
theorem conformDims_ragged (dims : List Nat) (rows : List (List α)) (first second : List α)
    (hasFirst : first ∈ rows) (hasSecond : second ∈ rows) (ragged : first.length ≠ second.length) :
    conformDims dims (.arr2 rows) = .error .notRectangular := by
  have notAll : (rows.all fun row => row.length == (rows.head?.map List.length).getD 0) = false := by
    rw [Bool.eq_false_iff]
    intro all
    rw [List.all_eq_true] at all
    have a := beq_iff_eq.mp (all first hasFirst)
    have b := beq_iff_eq.mp (all second hasSecond)
    exact ragged (a.trans b.symm)
  have nonempty : rows ≠ [] := List.ne_nil_of_mem hasFirst
  cases rows with
  | nil => exact absurd rfl nonempty
  | cons r rs =>
    simp [conformDims, Val.isEmptyLiteral, Val.arrayData] at notAll ⊢
    obtain ⟨x, member, differs⟩ := notAll
    have uneven : ¬ ∀ y ∈ rs, y.length = r.length := fun all => differs (all x member)
    simp [uneven]

/-! ## A right-hand side over the variable it defines -/

/-- Whether an array of extents `own` broadcasts by position onto `dims`: no more
axes, and along each axis one element or as many as there (esm-spec §4.3.4). -/
def broadcastsOnto (own dims : List Nat) : Bool :=
  own.length ≤ dims.length && (own.zip dims).all fun (n, want) => n == 1 || n == want

/-- Fit the value of a whole right-hand side to the extents of the variable it
defines. Beyond `conformDims`, an array repeats along an axis of one element and
along the trailing axes it lacks (esm-spec §4.3.4 rule 2). -/
def broadcastToDims (dims : List Nat) (value : Val α) : Except ConformError (Val α) :=
  match conformDims dims value, value.arrayData with
  | .error (.extents actual), some (own, cells) =>
    if broadcastsOnto own dims then
      match (ArrayData.coords dims).mapM (ArrayData.broadcastAt ⟨own, cells⟩) with
      | some cells => .ok (.shaped dims cells)
      | none => .error (.extents actual)
    else .error (.extents actual)
  | result, _ => result

private theorem mapM_some_getElem {β γ : Type} (f : β → Option γ) (xs : List β) (ys : List γ)
    (mapped : xs.mapM f = some ys) (i : Nat) (x : β) (at_i : xs[i]? = some x) :
    ∃ y, f x = some y ∧ ys[i]? = some y := by
  induction xs generalizing ys i with
  | nil => simp at at_i
  | cons head tail ih =>
    simp only [List.mapM_cons, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def,
      Option.some.injEq] at mapped
    obtain ⟨y, here, rest, there, rfl⟩ := mapped
    cases i with
    | zero => simp only [List.getElem?_cons_zero, Option.some.injEq] at at_i; subst at_i
              exact ⟨y, here, rfl⟩
    | succ i => exact ih rest there i (by simpa using at_i)

/-- A misfitting array that is accepted has the variable's extents, and each cell
reads the array's element at the same position, its first along an axis of one
element. -/
theorem broadcastToDims_cell (dims own : List Nat) (cells : List (Val α)) (value result : Val α)
    (rectangular : value.arrayData = some (own, cells)) (occupied : cells ≠ [])
    (differs : own ≠ dims) (accepted : broadcastToDims dims value = .ok result) :
    ∀ ix, List.Forall₂ (fun n i : Nat => i < n) dims ix →
      ∃ cell, ArrayData.broadcastAt ⟨own, cells⟩ ix = some cell ∧
        indexCell result (oneBased ix) = .ok cell := by
  intro ix valid
  simp only [broadcastToDims, conformDims_extents_mismatch dims own cells value rectangular
    occupied differs, rectangular] at accepted
  split at accepted
  · split at accepted
    · rename_i out mapped
      obtain ⟨cell, reads, located⟩ :=
        mapM_some_getElem _ _ out mapped _ ix (coords_at_offset dims ix valid)
      refine ⟨cell, reads, ?_⟩
      rw [← Except.ok.inj accepted, indexCell_at_offset dims ix out valid, located]
    · cases accepted
  · cases accepted

/-- An array with an extent that is neither 1 nor the variable's, or with more
axes, is refused. -/
theorem broadcastToDims_misfit (dims own : List Nat) (cells : List (Val α)) (value : Val α)
    (rectangular : value.arrayData = some (own, cells)) (occupied : cells ≠ [])
    (misfit : broadcastsOnto own dims = false) :
    broadcastToDims dims value = .error (.extents own) := by
  have differs : own ≠ dims := by
    rintro rfl
    simp only [broadcastsOnto, le_refl, decide_true, Bool.true_and, List.all_eq_false] at misfit
    obtain ⟨⟨a, b⟩, member, unequal⟩ := misfit
    obtain ⟨i, inside, same⟩ := List.mem_iff_getElem.mp member
    simp only [List.getElem_zip, Prod.mk.injEq] at same
    simp [← same.1, ← same.2] at unequal
  simp [broadcastToDims, conformDims_extents_mismatch dims own cells value rectangular occupied
    differs, rectangular, misfit]

/-! ## `makearray` regions -/

/-- An inverted region leaves the assembled array without extents. -/
theorem regionDims_inverted (regions : List (List (Int × Int)))
    (inverted : regions.any ArrayData.invertedRegion = true) :
    ArrayData.regionDims regions = none := by
  obtain ⟨region, member, isInverted⟩ := List.any_eq_true.mp inverted
  cases regions with
  | nil => simp at member
  | cons first rest =>
    have blocked : ¬ (ArrayData.invertedRegion first = false ∧
        ∀ x ∈ rest, x.length = first.length ∧ ArrayData.invertedRegion x = false) := by
      rintro ⟨head, tail⟩
      rcases List.mem_cons.mp member with rfl | inRest
      · simp [isInverted] at head
      · simp [(tail region inRest).2] at isInverted
    simp [ArrayData.regionDims, blocked]

/-- The array assembly itself refuses an inverted region. -/
theorem makearray_inverted {β : Type} (regions : List (List (Int × Int)))
    (values : List (ArrayData β)) (zero : β)
    (inverted : regions.any ArrayData.invertedRegion = true) :
    ArrayData.makearray regions values zero = none := by
  unfold ArrayData.makearray
  by_cases sameCount : regions.length = values.length <;>
    simp [sameCount, regionDims_inverted regions inverted, guard, failure]

private theorem le_foldr_max (l : List Nat) (x : Nat) (member : x ∈ l) : x ≤ l.foldr max 0 := by
  induction l with
  | nil => simp at member
  | cons y ys ih =>
    rcases List.mem_cons.mp member with rfl | rest
    · exact le_max_left _ _
    · exact le_trans (ih rest) (le_max_right _ _)

private theorem foldr_max_mem (l : List Nat) : l.foldr max 0 = 0 ∨ l.foldr max 0 ∈ l := by
  induction l with
  | nil => simp
  | cons y ys ih =>
    rcases max_choice y (ys.foldr max 0) with here | there
    · exact .inr (by rw [List.foldr_cons, here]; exact List.mem_cons_self)
    · rcases ih with zero | member
      · exact .inl (by rw [List.foldr_cons, there, zero])
      · exact .inr (by rw [List.foldr_cons, there]; exact List.mem_cons_of_mem _ member)

/-- The extent of an axis is at least the `stop` of every non-empty region on
that axis. -/
theorem le_axisExtent (regions : List (List (Int × Int))) (axis : Nat)
    (region : List (Int × Int)) (member : region ∈ regions)
    (nonEmpty : ArrayData.emptyRegion region = false) (bound : Int × Int)
    (at_axis : region[axis]? = some bound) :
    bound.2.toNat ≤ ArrayData.axisExtent regions axis := by
  unfold ArrayData.axisExtent
  apply le_foldr_max
  refine List.mem_map.mpr ⟨region, ?_, by simp [at_axis]⟩
  simp [ArrayData.nonEmptyRegions, member, nonEmpty]

/-- The extent of an axis is 0 or the `stop` of some non-empty region on that
axis: nothing but a non-empty region's bound can set it. -/
theorem axisExtent_attained (regions : List (List (Int × Int))) (axis : Nat) :
    ArrayData.axisExtent regions axis = 0 ∨
      ∃ region ∈ regions, ArrayData.emptyRegion region = false ∧
        region[axis]?.map (fun b => b.2.toNat) = some (ArrayData.axisExtent regions axis) := by
  unfold ArrayData.axisExtent
  rcases foldr_max_mem ((ArrayData.nonEmptyRegions regions).map
      fun r => (r[axis]?.map fun b => b.2.toNat).getD 0) with zero | member
  · exact .inl zero
  · obtain ⟨region, kept, value⟩ := List.mem_map.mp member
    simp only [ArrayData.nonEmptyRegions, List.mem_filter, Bool.not_eq_true'] at kept
    cases at_axis : region[axis]? with
    | none => exact .inl (by simp [at_axis] at value; exact value.symm)
    | some bound =>
      refine .inr ⟨region, kept.1, kept.2, ?_⟩
      simp [at_axis] at value ⊢
      exact value

private theorem regionDims_dims (regions : List (List (Int × Int))) (dims : List Nat)
    (built : ArrayData.regionDims regions = some dims) :
    dims = (List.range dims.length).map (ArrayData.axisExtent regions) := by
  cases regions with
  | nil => simp [ArrayData.regionDims] at built
  | cons first rest =>
    simp only [ArrayData.regionDims] at built
    split at built
    · cases built
      simp
    · cases built

/-- The assembled array has extent `axisExtent regions axis` on each axis:
`1 … max stop` over the non-empty regions (§4.3.2). -/
theorem makearray_dims {β : Type} (regions : List (List (Int × Int)))
    (values : List (ArrayData β)) (zero : β) (data : ArrayData β)
    (assembled : ArrayData.makearray regions values zero = some data) :
    data.dims = (List.range data.dims.length).map (ArrayData.axisExtent regions) := by
  unfold ArrayData.makearray ArrayData.assemble at assembled
  cases dimsOf : ArrayData.regionDims regions with
  | none => by_cases sameCount : regions.length = values.length <;>
      simp [dimsOf, sameCount, guard, failure] at assembled
  | some dims =>
    cases cellsOf : ArrayData.assembleCells dims (ArrayData.regionEntries regions values) zero with
    | none => by_cases sameCount : regions.length = values.length <;>
        simp [dimsOf, cellsOf, sameCount, guard, failure] at assembled
    | some cells =>
      by_cases sameCount : regions.length = values.length <;>
        simp [dimsOf, cellsOf, sameCount, guard, failure, pure] at assembled
      subst data
      exact regionDims_dims regions dims dimsOf

private theorem regionDims_of_rank (regions : List (List (Int × Int))) (n : Nat)
    (nonempty : regions ≠ []) (rank : ∀ x ∈ regions, x.length = n) :
    ArrayData.regionDims regions =
      if regions.all (fun r => !ArrayData.invertedRegion r) then
        some ((List.range n).map (ArrayData.axisExtent regions))
      else none := by
  cases regions with
  | nil => exact absurd rfl nonempty
  | cons first rest =>
    have firstRank : first.length = n := rank first List.mem_cons_self
    have sameAll : ((first :: rest).all fun r => r.length == first.length &&
        !ArrayData.invertedRegion r) = (first :: rest).all (fun r => !ArrayData.invertedRegion r) := by
      apply Bool.eq_iff_iff.mpr
      simp only [List.all_eq_true, Bool.and_eq_true, beq_iff_eq]
      constructor
      · intro all x member
        exact (all x member).2
      · intro all x member
        exact ⟨(rank x member).trans firstRank.symm, all x member⟩
    simp only [ArrayData.regionDims]
    rw [sameAll, firstRank]

/-- An empty region (one with a bound pair `stop = start − 1`) leaves the
assembled array exactly as it is without that region: it adds no cell, does
not grow any extent, and its value is never read. -/
theorem makearray_empty_region_unchanged {β : Type}
    (pre post : List (List (Int × Int))) (region : List (Int × Int))
    (valuesPre valuesPost : List (ArrayData β)) (value : ArrayData β) (zero : β)
    (aligned : pre.length = valuesPre.length)
    (empty : ArrayData.emptyRegion region = true)
    (notInverted : ArrayData.invertedRegion region = false)
    (rank : ∀ x ∈ pre ++ post, x.length = region.length)
    (others : pre ++ post ≠ []) :
    ArrayData.makearray (pre ++ region :: post) (valuesPre ++ value :: valuesPost) zero =
      ArrayData.makearray (pre ++ post) (valuesPre ++ valuesPost) zero := by
  have extents : ∀ axis, ArrayData.axisExtent (pre ++ region :: post) axis =
      ArrayData.axisExtent (pre ++ post) axis := by
    intro axis
    simp [ArrayData.axisExtent, ArrayData.nonEmptyRegions, List.filter_append, empty]
  have rankWith : ∀ x ∈ pre ++ region :: post, x.length = region.length := by
    intro x member
    simp only [List.mem_append, List.mem_cons] at member
    rcases member with inPre | rfl | inPost
    · exact rank x (List.mem_append_left _ inPre)
    · rfl
    · exact rank x (List.mem_append_right _ inPost)
  have dims : ArrayData.regionDims (pre ++ region :: post) = ArrayData.regionDims (pre ++ post) := by
    rw [regionDims_of_rank _ region.length (by simp) rankWith,
      regionDims_of_rank _ region.length others rank, funext extents]
    simp [List.all_append, notInverted]
  have entries : ArrayData.regionEntries (pre ++ region :: post) (valuesPre ++ value :: valuesPost) =
      ArrayData.regionEntries (pre ++ post) (valuesPre ++ valuesPost) := by
    unfold ArrayData.regionEntries
    rw [List.zip_append aligned, List.zip_append aligned]
    simp [List.filter_append, empty]
  have counts : (pre.length + (post.length + 1) = valuesPre.length + (valuesPost.length + 1)) ↔
      (pre.length + post.length = valuesPre.length + valuesPost.length) := by
    omega
  unfold ArrayData.makearray
  rw [dims, entries]
  simp only [guard, List.length_append, List.length_cons, counts]

/-- A first region that starts at 2 still assembles from position 1: the
array has three elements and the first, which no region covers, is zero. -/
theorem makearray_starts_at_one :
    ArrayData.makearray [[((2 : Int), (3 : Int))]] [ArrayData.scalar (5 : Nat)] 0 =
      some ⟨[3], [0, 5, 5]⟩ := by
  rfl

/-- An empty region's large bound does not grow the array. -/
theorem makearray_empty_bound_ignored :
    ArrayData.makearray [[((1 : Int), (3 : Int))], [((101 : Int), (100 : Int))]]
        [ArrayData.scalar (4 : Nat), ArrayData.scalar 9] 0 =
      some ⟨[3], [4, 4, 4]⟩ := by
  rfl

/-- When every region is empty the array has extent 0 on every axis. -/
theorem makearray_all_empty :
    ArrayData.makearray [[((2 : Int), (1 : Int)), ((1 : Int), (4 : Int))]]
        [ArrayData.scalar (4 : Nat)] 0 =
      some ⟨[0, 0], []⟩ := by
  rfl

section Eval

variable [Scalar α] [Lits α] [Elem α]

/-- A `makearray` whose regions carry a load refusal is rejected with it
before any region value is read, whatever the values and the environment.
The first defective region decides (`ArrayData.regionDefect`). -/
theorem eval_makearray_region_defect (env : Env α) (regions : List (List (Int × Int)))
    (args : List Ast) (code : String) (defect : ArrayData.regionDefect regions = some code) :
    eval (.array (.makearray regions) args) env = .error (.typeError code) := by
  simp [eval, defect, bind, Except.bind, throw, throwThe, MonadExceptOf.throw]

/-- The per-cell evaluator rejects the same regions at every coordinate. -/
theorem evalCell_makearray_region_defect (env : Env α) (regions : List (List (Int × Int)))
    (args : List Ast) (ix : List Nat) (code : String)
    (defect : ArrayData.regionDefect regions = some code) :
    evalCell (.array (.makearray regions) args) env ix = .error (.typeError code) := by
  simp [evalCell, defect, bind, Except.bind, throw, throwThe, MonadExceptOf.throw]

/-- The first defective region decides the code; within one region an
inverted pair is reported before a start below 1. -/
theorem regionDefect_cons (region : List (Int × Int)) (rest : List (List (Int × Int))) :
    ArrayData.regionDefect (region :: rest) =
      if ArrayData.invertedRegion region then some "makearray_region_inverted"
      else if ArrayData.outOfRangeRegion region then some "makearray_region_out_of_range"
      else ArrayData.regionDefect rest := by
  unfold ArrayData.regionDefect
  by_cases inv : ArrayData.invertedRegion region = true <;>
    by_cases out : ArrayData.outOfRangeRegion region = true <;>
    simp [inv, out]

/-- Region values matter only for non-empty regions. -/
theorem evalRegions_ignores_empty (env : Env α) (regions : List (List (Int × Int)))
    (args args' : List Ast) (sameLength : args.length = args'.length)
    (agree : List.Forall₂ (fun (region : List (Int × Int)) (pair : Ast × Ast) =>
      ArrayData.emptyRegion region = true ∨ pair.1 = pair.2) regions (args.zip args')) :
    evalRegions regions args env = evalRegions regions args' env := by
  induction regions generalizing args args' with
  | nil =>
    have zipEmpty : args.zip args' = [] := List.forall₂_nil_left_iff.mp agree
    cases args with
    | nil => cases args' with
      | nil => rfl
      | cons _ _ => simp at sameLength
    | cons a as => cases args' with
      | nil => simp at sameLength
      | cons b bs => simp at zipEmpty
  | cons region regions ih =>
    cases args with
    | nil => simp at agree
    | cons a as =>
      cases args' with
      | nil => simp at agree
      | cons b bs =>
        rw [List.zip_cons_cons] at agree
        obtain ⟨here, rest⟩ := List.forall₂_cons.mp agree
        have tail := ih as bs (by simpa using sameLength) rest
        rcases here with empty | same
        · simp [evalRegions, empty, tail]
        · simp only at same
          rw [same]
          simp [evalRegions, tail]

/-- A region that covers no cell never consults its value: replacing that
value, even by one that faults, leaves the `makearray` unchanged. -/
theorem eval_makearray_ignores_empty (env : Env α) (regions : List (List (Int × Int)))
    (args args' : List Ast) (sameLength : args.length = args'.length)
    (agree : List.Forall₂ (fun (region : List (Int × Int)) (pair : Ast × Ast) =>
      ArrayData.emptyRegion region = true ∨ pair.1 = pair.2) regions (args.zip args')) :
    eval (.array (.makearray regions) args) env = eval (.array (.makearray regions) args') env := by
  simp only [eval, evalRegions_ignores_empty env regions args args' sameLength agree]

/-! ## `broadcast` operators -/

/-- A `broadcast` whose `fn` is not a scalar operator at its operand count
is rejected without evaluating any operand. -/
theorem eval_broadcast_invalid_fn (env : Env α) (fn : String) (args : List Ast)
    (invalid : broadcastArity fn args.length = false) :
    eval (.array (.broadcast fn) args) env = .error (.typeError "invalid_broadcast_fn") := by
  simp [eval, invalid, bind, Except.bind, throw, throwThe, MonadExceptOf.throw]

/-- The per-cell evaluator rejects the same `broadcast` at every coordinate. -/
theorem evalCell_broadcast_invalid_fn (env : Env α) (fn : String) (args : List Ast) (ix : List Nat)
    (invalid : broadcastArity fn args.length = false) :
    evalCell (.array (.broadcast fn) args) env ix = .error (.typeError "invalid_broadcast_fn") := by
  simp [evalCell, invalid, throw, throwThe, MonadExceptOf.throw]

/-! ## Conditionals and derived index sets -/

private theorem mapM_ok_length {β γ ε : Type} (f : β → Except ε γ) (xs : List β) (ys : List γ)
    (evaluated : xs.mapM f = .ok ys) : ys.length = xs.length := by
  induction xs generalizing ys with
  | nil =>
    simp [List.mapM_nil, pure, Except.pure] at evaluated
    subst ys
    rfl
  | cons x rest ih =>
    cases head : f x with
    | error err => simp [List.mapM_cons, head, bind, Except.bind] at evaluated
    | ok value =>
      cases tail : rest.mapM f with
      | error err => simp [List.mapM_cons, head, tail, bind, Except.bind] at evaluated
      | ok values =>
        simp [List.mapM_cons, head, tail, bind, Except.bind, pure, Except.pure] at evaluated
        subst ys
        simp [ih values tail]

private theorem mergeDims_nil_right (dims : List Nat) : ArrayData.mergeDims dims [] = some dims := by
  cases dims <;> rfl

private theorem mapM_const {β γ ε : Type} (xs : List β) (value : γ) :
    xs.mapM (fun _ => (Except.ok value : Except ε γ)) = .ok (List.replicate xs.length value) := by
  induction xs with
  | nil => rfl
  | cons x rest ih =>
    simp [List.mapM_cons, ih, bind, Except.bind, pure, Except.pure, List.replicate_succ]

/-- A pointwise conditional whose branches broadcast to non-scalar extents has
those extents whichever branch its scalar condition selects. -/
theorem eval_broadcast_ifelse_extents (env : Env α) (condition yes no : Ast) (tested : α)
    (yesDims noDims dims : List Nat) (result : Val α)
    (scalarCondition : eval condition env = .ok (.num tested))
    (yesShape : expressionDims yes env = .ok (some yesDims))
    (noShape : expressionDims no env = .ok (some noDims))
    (merged : ArrayData.mergeDims yesDims noDims = some dims) (nonempty : dims ≠ [])
    (evaluated : eval (.array (.broadcast "ifelse") [condition, yes, no]) env = .ok result) :
    ∃ cells, result = .shaped dims cells ∧ cells.length = dims.prod := by
  have arity : broadcastArity "ifelse" 3 = true := by simp [broadcastArity, Op.ofString]
  have scalarDims : (ArrayData.scalar (Val.num tested)).dims = [] := rfl
  simp [eval, scalarDims, arity, evalBroadcastIfelse, scalarCondition, yesShape, noShape, shapeData,
    broadcastDims, ArrayData.mergeDims, merged, shapeResult, ArrayData.broadcastAt_scalar, asNum,
    nonempty, elementwiseResult, bind, Except.bind, pure, Except.pure] at evaluated
  split at evaluated
  · cases evaluated
  · rename_i value produced
    split at produced
    · cases produced
    · rename_i cells materialized
      cases produced
      cases evaluated
      exact ⟨cells, rfl, by rw [mapM_ok_length _ _ _ materialized, coords_length_eq_product]⟩

/-- When the scalar condition selects a literal scalar branch against an
array branch, every cell of the array branch's extents holds that scalar. -/
theorem eval_broadcast_ifelse_scalar_fill (env : Env α) (condition yes : Ast) (tested : α)
    (m : Int) (e : Nat) (dims : List Nat)
    (scalarCondition : eval condition env = .ok (.num tested)) (notTaken : truthy tested = false)
    (yesShape : expressionDims yes env = .ok (some dims)) (nonempty : dims ≠ []) :
    eval (.array (.broadcast "ifelse") [condition, yes, .num m e]) env =
      .ok (.shaped dims (List.replicate dims.prod (.num (Lits.ofDec m e)))) := by
  have arity : broadcastArity "ifelse" 3 = true := by simp [broadcastArity, Op.ofString]
  have scalarDims : (ArrayData.scalar (Val.num tested)).dims = [] := rfl
  simp [eval, scalarDims, nonempty, arity, evalBroadcastIfelse, scalarCondition, yesShape, shapeData, expressionDims,
    broadcastDims, ArrayData.mergeDims, mergeDims_nil_right, shapeResult,
    ArrayData.broadcastAt_scalar, asNum, notTaken, evalCell,
    mapM_const, coords_length_eq_product, elementwiseResult, bind, Except.bind, pure, Except.pure]

/-- The symmetric case: a literal scalar then-branch selected by the condition
fills every cell of the else-branch's extents. -/
theorem eval_broadcast_ifelse_scalar_then_fill (env : Env α) (condition no : Ast) (tested : α)
    (m : Int) (e : Nat) (dims : List Nat)
    (scalarCondition : eval condition env = .ok (.num tested)) (taken : truthy tested = true)
    (noShape : expressionDims no env = .ok (some dims)) (nonempty : dims ≠ []) :
    eval (.array (.broadcast "ifelse") [condition, .num m e, no]) env =
      .ok (.shaped dims (List.replicate dims.prod (.num (Lits.ofDec m e)))) := by
  have arity : broadcastArity "ifelse" 3 = true := by simp [broadcastArity, Op.ofString]
  have scalarDims : (ArrayData.scalar (Val.num tested)).dims = [] := rfl
  simp [eval, scalarDims, nonempty, arity, evalBroadcastIfelse, scalarCondition, noShape, shapeData,
    expressionDims, broadcastDims, ArrayData.mergeDims, shapeResult,
    ArrayData.broadcastAt_scalar, asNum, taken, evalCell,
    mapM_const, coords_length_eq_product, elementwiseResult, bind, Except.bind, pure, Except.pure]

-- The match on `red` needs `notBoolean`; the linter does not see that use.
set_option linter.unusedSimpArgs false in
/-- A contraction over an index set with no materialized size is declined
as outside the model, never evaluated as an empty range that would yield
the reduction's identity. -/
theorem eval_faq_unsized_set (env : Env α) (symbol set red : String) (body : Ast) (args : List Ast)
    (notBoolean : red ≠ "bool_and_or") (unsized : env.lookup (setKey set) = none) :
    ∃ reason, eval (.faq [] red (.fromSet symbol set .nil) body args) env =
      .error (.unsupported reason) := by
  simp [eval, notBoolean, setSize, unsized, bind, Except.bind]

end Eval

/-- No array, tensor or form op is a scalar operator at any arity. -/
theorem broadcastArity_nonpointwise (op : String) (n : Nat)
    (listed : op ∈ ["faq", "makearray", "index", "reshape", "transpose", "concat", "broadcast",
      "D", "ic", "Pre", "const", "true", "false", "enum", "apply_operator"]) :
    broadcastArity op n = false := by
  simp only [List.mem_cons, List.not_mem_nil, or_false] at listed
  rcases listed with h | h | h | h | h | h | h | h | h | h | h | h | h | h | h <;>
    subst h <;> simp [broadcastArity, Op.ofString]

/-- Each elementary function of §4.2 is a scalar operator of exactly one operand. -/
theorem broadcastArity_unary (fn : String) (n : Nat)
    (listed : fn ∈ ["exp", "log", "log10", "sqrt", "abs", "sign", "floor", "ceil", "sin", "cos",
      "tan", "asin", "acos", "atan", "sinh", "cosh", "tanh", "asinh", "acosh", "atanh", "gamma",
      "loggamma", "erf", "erfc", "not"]) :
    broadcastArity fn n = true ↔ n = 1 := by
  simp only [List.mem_cons, List.not_mem_nil, or_false] at listed
  rcases listed with h | h | h | h | h | h | h | h | h | h | h | h | h | h | h | h | h | h | h |
      h | h | h | h | h | h <;>
    subst h <;> simp [broadcastArity, Op.ofString]

/-- Division, power, comparisons and `atan2` are scalar operators of exactly
two operands. -/
theorem broadcastArity_binary (op : String) (n : Nat)
    (listed : op ∈ ["/", "^", "==", "!=", "<", "<=", ">", ">=", "atan2"]) :
    broadcastArity op n = true ↔ n = 2 := by
  simp only [List.mem_cons, List.not_mem_nil, or_false] at listed
  rcases listed with h | h | h | h | h | h | h | h | h <;>
    subst h <;> simp [broadcastArity, Op.ofString]

end Esm.Expr
