import Esm.Expr.Recurrence.Grid

/-!
# The sweep of a recurrence solves its equations

For recurrences whose right-hand sides are `Defining`: the finished arrays
satisfy the defining equation at every cell and nothing else does, every
slice-by-slice schedule gives the values of the sequential sweep, and a read of
an unavailable cell leaves the run without a value.
-/

namespace Esm.Expr.Recurrence

open Esm.Closed

section Sweeps

variable {α : Type} [Scalar α] [Lits α] [Elem α]

/-- What the theorems of this file assume of a recurrence: distinct members over
one frame `symbols` of the given extents, each right-hand side `Defining`, the
frame's ranges resolving to `1 … extent` whatever the members are bound to, and a
scalar type that holds the frame's coordinates exactly. -/
structure Covered (symbols : List String) (extents : List Nat) (axis : Nat)
    (members : List (String × Ast)) (env : Env α) : Prop where
  distinct : (members.map Prod.fst).Nodup
  frame : symbols.Nodup
  axisInside : axis < extents.length
  defining : ∀ member ∈ members, ∃ ranges, Defining (members.map Prod.fst) symbols axis member.2 ranges ∧
    ∀ env' : Env α, (∀ name ∉ members.map Prod.fst, env'.lookup name = env.lookup name) →
      FrameIn symbols extents ranges env'
  coordinates : ∀ n ∈ extents, ∀ i : Int, 1 ≤ i → i ≤ n → Lits.toInt? (Lits.ofDec i 0 : α) = some i

/-- The finished array of each member, from the value at each cell. -/
def finished (extents : List Nat) (names : List String) (cells : Position → Val α) : Env α :=
  names.zipIdx.map fun (name, member) =>
    (name, .shaped extents ((boxCells extents).map fun cell => cells (cell, member)))

/-- The arrays of the members satisfy every defining equation: at each cell, the
right-hand side with the members bound to the arrays themselves is that cell. -/
def Solves (extents : List Nat) (members : List (String × Ast)) (env arrays : Env α) : Prop :=
  ∃ cells : Position → Val α, arrays = finished extents (members.map Prod.fst) cells ∧
    ∀ cell, InBox extents cell → ∀ member name rhs, members[member]? = some (name, rhs) →
      (evalCell rhs (arrays ++ env)).run (cell.map fun i => (i - 1).toNat) = .ok (cells (cell, member))

/-! ## Bindings of the members -/

private theorem lookup_zipIdx {β : Type} (f : Nat → β) : ∀ (names : List String) (start : Nat), names.Nodup →
    ∀ (rest : List (String × β)) (name : String),
      (∀ member, names[member]? = some name →
        ((names.zipIdx start).map (fun entry : String × Nat => (entry.1, f entry.2)) ++ rest).lookup name = some (f (start + member))) ∧
      (name ∉ names →
        ((names.zipIdx start).map (fun entry : String × Nat => (entry.1, f entry.2)) ++ rest).lookup name = rest.lookup name)
  | [], _, _, _, _ => by simp
  | n :: names, start, nodup, rest, name => by
    obtain ⟨fresh, nodup⟩ := List.nodup_cons.mp nodup
    obtain ⟨found, missing⟩ := lookup_zipIdx f names (start + 1) nodup rest name
    simp only [List.zipIdx_cons, List.map_cons, List.cons_append, List.lookup_cons]
    constructor
    · intro member at_
      cases member with
      | zero =>
        obtain rfl : n = name := by simpa using at_
        simp
      | succ member =>
        have at_ : names[member]? = some name := by simpa using at_
        have ne : name ≠ n := fun eq => fresh (eq ▸ List.mem_of_getElem? at_)
        simp only [beq_eq_false_iff_ne.mpr ne]
        rw [found member at_]
        congr 2
        omega
    · intro absent
      simp only [List.mem_cons, not_or] at absent
      simp only [beq_eq_false_iff_ne.mpr absent.1]
      exact missing absent.2

private theorem flatMap_get {β γ : Type} {g : β → List γ} {size : Nat} : ∀ (items : List β),
    (∀ i ∈ items, (g i).length = size) → ∀ {k offset : Nat} {item : β}, items[k]? = some item →
      offset < size → (items.flatMap g)[k * size + offset]? = (g item)[offset]?
  | [], _, _, _, _, at_, _ => by simp at at_
  | i :: rest, uniform, k, offset, item, at_, small => by
    have here := uniform i (by simp)
    rw [List.flatMap_cons]
    cases k with
    | zero =>
      obtain rfl : i = item := by simpa using at_
      rw [Nat.zero_mul, Nat.zero_add, List.getElem?_append_left (by omega)]
    | succ k =>
      have split : (k + 1) * size + offset = size + (k * size + offset) := by ring
      rw [split, List.getElem?_append_right (by omega), here, Nat.add_sub_cancel_left]
      exact flatMap_get rest (fun j member => uniform j (by simp [member])) (by simpa using at_) small

private theorem boxCells_length : ∀ extents : List Nat, (boxCells extents).length = extents.prod
  | [] => rfl
  | n :: rest => by
    simp only [boxCells, List.length_flatMap, List.length_map, boxCells_length rest, List.prod_cons]
    simp [indices, Function.comp_def]

/-- A complete gather from an array written in cell order. -/
private theorem indexOffset_box : ∀ (extents : List Nat) (cell : List Int), InBox extents cell → ∀ start : Nat,
    ∃ offset, indexOffset start extents cell = .ok (start * extents.prod + offset) ∧
      offset < extents.prod ∧ (boxCells extents)[offset]? = some cell
  | [], _, h, start => by cases h; exact ⟨0, by simp [indexOffset], by simp, by simp [boxCells]⟩
  | n :: extents, _, .cons (a := i) (l₁ := cell) head tail, start => by
    obtain ⟨offset, found, small, at_⟩ := indexOffset_box extents cell tail (start * n + (i - 1).toNat)
    refine ⟨(i - 1).toNat * extents.prod + offset, ?_, ?_, ?_⟩
    · simp only [indexOffset, head, and_self, ite_true, found, List.prod_cons]
      congr 1
      ring
    · have : (i - 1).toNat < n := by omega
      rw [List.prod_cons]
      calc _ < (i - 1).toNat * extents.prod + extents.prod := by omega
        _ = ((i - 1).toNat + 1) * extents.prod := by ring
        _ ≤ n * extents.prod := Nat.mul_le_mul_right _ (by omega)
    · have position : (indices 1 (n : Int))[(i - 1).toNat]? = some i := by
        simp only [indices, List.getElem?_map]
        rw [List.getElem?_range (by omega)]
        simp
        omega
      rw [boxCells, flatMap_get _ (fun _ _ => by rw [List.length_map, boxCells_length]) position small]
      simp [at_]

private theorem index_finished {extents : List Nat} {f : List Int → Val α}
    {subscripts : List (Val α)} {position : List Int} (gathered : gatherSubscripts subscripts = .ok position)
    (inBox : InBox extents position) :
    applyWholeStrict .index (.shaped extents ((boxCells extents).map f) :: subscripts) = .ok (f position) := by
  obtain ⟨offset, found, _, at_⟩ := indexOffset_box extents position inBox 0
  have length := inBox.length_eq
  have whole : applyWholeStrict .index (.shaped extents ((boxCells extents).map f) :: subscripts) =
      (gatherSubscripts subscripts >>= indexCell (.shaped extents ((boxCells extents).map f))) := rfl
  rw [whole, gathered]
  change indexRect ⟨extents, (boxCells extents).map f⟩ position = _
  simp only [Nat.zero_mul, Nat.zero_add] at found
  simp [indexRect, length, found, at_, bind, Except.bind, pure, Except.pure]

variable {symbols : List String} {extents : List Nat} {axis : Nat} {members : List (String × Ast)} {env : Env α}

private theorem Covered.symbols_ne (h : Covered symbols extents axis members env) (positive : members ≠ []) :
    symbols ≠ [] := by
  obtain ⟨member, rest, rfl⟩ := List.exists_cons_of_ne_nil positive
  obtain ⟨ranges, _, frame⟩ := h.defining member (by simp)
  obtain ⟨_, _, frame⟩ := frame env fun _ _ => rfl
  rintro rfl
  have inside := h.axisInside
  rw [← frame.length_eq] at inside
  simp at inside

private theorem Covered.decodes (h : Covered symbols extents axis members env) {cell : List Int}
    (inBox : InBox extents cell) : ∀ i ∈ cell, Lits.toInt? (Lits.ofDec i 0 : α) = some i := by
  intro i member
  obtain ⟨j, small, rfl⟩ := List.getElem_of_mem member
  have := (List.forall₂_iff_get.mp inBox).2 j small (by rw [← inBox.length_eq]; exact small)
  exact h.coordinates _ (List.getElem_mem _) _ this.1 this.2

/-- The members' bindings as one list, whatever each is bound to. -/
private def bindings (f : Nat → Val α) (members : List (String × Ast)) : Env α :=
  (members.map Prod.fst).zipIdx.map fun (name, member) => (name, f member)

/-- Binding the members to more carries every value of a cell over. -/
private theorem Covered.cell_carries (h : Covered symbols extents axis members env) {cell : List Int}
    (inBox : InBox extents cell) {member : Nat} {name : String} {rhs : Ast}
    (at_ : members[member]? = some (name, rhs)) {f g : Nat → Val α}
    (holds : ∀ m < members.length, Holds axis cell (f m) (g m)) :
    Carries ((evalCell rhs (bindings f members ++ env)).run (cell.map fun i => (i - 1).toNat))
      ((evalCell rhs (bindings g members ++ env)).run (cell.map fun i => (i - 1).toNat)) := by
  have inMembers := List.mem_of_getElem? at_
  obtain ⟨ranges, defining, frame⟩ := h.defining _ inMembers
  have outside (f : Nat → Val α) : ∀ name ∉ members.map Prod.fst,
      (bindings f members ++ env).lookup name = env.lookup name := fun name absent =>
    (lookup_zipIdx f _ 0 h.distinct env name).2 absent
  refine evalCell_carries (h.decodes inBox) (h.symbols_ne (List.ne_nil_of_mem inMembers)) h.frame defining
    inBox (fun name => ?_) (frame _ (outside f)) (frame _ (outside g))
  by_cases member : name ∈ members.map Prod.fst
  · right
    obtain ⟨m, small, rfl⟩ := List.getElem_of_mem member
    have found := List.getElem?_eq_getElem small
    refine ⟨member, f (0 + m), g (0 + m), (lookup_zipIdx f _ 0 h.distinct env _).1 m found,
      (lookup_zipIdx g _ 0 h.distinct env _).1 m found, ?_⟩
    rw [Nat.zero_add]
    exact holds m (by simpa using small)
  · left
    rw [outside f name member, outside g name member]

/-- The evaluator of a cell depends only on published cells on its own line along
the recurrence axis. -/
theorem Covered.local (h : Covered symbols extents axis members env) :
    ∀ p : Position, InBox extents p.1 → ∀ cells more : Store (Val α),
      (∀ q c, SamePencil axis p.1 q.1 → cells q = some c → more q = some c) →
        Carries (cellValue extents members env cells p) (cellValue extents members env more p) := by
  intro p inBox cells more carry
  unfold cellValue
  cases at_ : members[p.2]? with
  | none => exact Carries.refl _
  | some member =>
    obtain ⟨name, rhs⟩ := member
    refine h.cell_carries inBox at_ (f := fun m => .sweep extents fun cell => cells (cell, m))
      (g := fun m => .sweep extents fun cell => more (cell, m)) fun m _ => ?_
    refine ⟨extents, _, rfl, rfl, inBox.length_eq.symm, fun subscripts position c gathered rank pencil found => ?_⟩
    have published := carry (position, m) c pencil found
    have unfolded : applyWholeStrict .index ((.sweep extents fun cell => more (cell, m)) :: subscripts) =
        (gatherSubscripts subscripts >>= readSweep extents fun cell => more (cell, m)) := rfl
    rw [unfolded, gathered]
    change readSweep extents (fun cell => more (cell, m)) position = _
    simp [readSweep, rank, published]

theorem cellValue_eq {cells : Store (Val α)} {p : Position} {name : String} {rhs : Ast}
    (at_ : members[p.2]? = some (name, rhs)) :
    cellValue extents members env cells p =
      (evalCell rhs (memberBindings extents (members.map Prod.fst) cells ++ env)).run
        (p.1.map fun i => (i - 1).toNat) := by
  unfold cellValue
  rw [at_]

/-- A cell whose `faq` contracts nothing has no value when its body has none. -/
theorem Covered.cell_fails (h : Covered symbols extents axis members env) {cells : Store (Val α)}
    {p : Position} (inBox : InBox extents p.1) {name red : String} {ranges : Ranges} {body : Ast}
    {args : List Ast} (at_ : members[p.2]? = some (name, .faq (symbols.map .symbol) red ranges body args))
    (declared : ∀ s ∈ ranges.names, s ∈ symbols)
    (implied : ∀ s ∈ implicitFaqAxes (memberBindings extents (members.map Prod.fst) cells ++ env) body, s.1 ∈ symbols)
    (fails : ∀ v, eval body
      (bindSymbols symbols p.1 (memberBindings extents (members.map Prod.fst) cells ++ env)) ≠ .ok v) :
    ∀ v, (evalCell (.faq (symbols.map .symbol) red ranges body args)
      (memberBindings extents (members.map Prod.fst) cells ++ env)).run
        (p.1.map fun i => (i - 1).toNat) ≠ .ok v := by
  have inMembers := List.mem_of_getElem? at_
  obtain ⟨_, defining, frame⟩ := h.defining _ inMembers
  cases defining with
  | faq _ _ _ _ bounds _ =>
    exact evalCell_fails (h.symbols_ne (List.ne_nil_of_mem inMembers)) inBox bounds.raggedUses
      (frame _ fun name absent => (lookup_zipIdx (fun m => .sweep extents fun cell => cells (cell, m)) _ 0 h.distinct env name).2 absent) declared implied fails

/-- The equation at a cell, with the members bound to finished arrays. -/
private def equation (extents : List Nat) (members : List (String × Ast)) (env : Env α)
    (cells : Position → Val α) (p : Position) : Except EvalError (Val α) :=
  match members[p.2]? with
  | none => .error (.typeError "no such recurrence member")
  | some (_, rhs) =>
    (evalCell rhs (finished extents (members.map Prod.fst) cells ++ env)).run (p.1.map fun i => (i - 1).toNat)

/-- A value obtained during the sweep is the equation's value on finished arrays
that hold what was published. -/
private theorem Covered.lift (h : Covered symbols extents axis members env) (cells : Position → Val α)
    {p : Position} (inBox : InBox extents p.1) (partly : Store (Val α))
    (published : ∀ q c, partly q = some c → InBox extents q.1 ∧ cells q = c) :
    Carries (cellValue extents members env partly p) (equation extents members env cells p) := by
  unfold equation
  cases at_ : members[p.2]? with
  | none => intro v found; simp [cellValue, at_] at found
  | some member =>
    obtain ⟨name, rhs⟩ := member
    rw [cellValue_eq at_]
    refine h.cell_carries inBox at_ (f := fun m => .sweep extents fun cell => partly (cell, m))
      (g := fun m => .shaped extents ((boxCells extents).map fun cell => cells (cell, m))) fun m _ => ?_
    refine ⟨extents, _, rfl, rfl, inBox.length_eq.symm, fun subscripts position c gathered _ _ found => ?_⟩
    obtain ⟨inside, rfl⟩ := published (position, m) c found
    exact index_finished gathered inside

private theorem mapM_ok_map {β γ ε : Type} {f : β → Except ε γ} {g : β → γ} : ∀ (items : List β),
    (∀ x ∈ items, f x = .ok (g x)) → items.mapM f = .ok (items.map g)
  | [], _ => rfl
  | x :: rest, h => by
    rw [List.mapM_cons, h x (by simp), mapM_ok_map rest fun y member => h y (by simp [member])]
    rfl

/-- A run that succeeds is a successful sweep whose cells are the arrays. -/
private theorem evaluate_ok {arrays : Env α}
    (ok : evaluate extents axis members env = .ok arrays) :
    ∃ after, sweep (cellValue extents members env) (sweepOrder extents axis members.length) Store.empty =
        .ok after ∧ ∀ cells : Position → Val α,
          (∀ q, InBox extents q.1 → q.2 < members.length → after q = some (cells q)) →
            arrays = finished extents (members.map Prod.fst) cells := by
  obtain ⟨after, swept, collected⟩ := bind_ok ok
  refine ⟨after, swept, fun cells stored => ?_⟩
  have each := mapM_ok_map (g := fun (entry : (String × Ast) × Nat) =>
    (entry.1.1, Val.shaped extents ((boxCells extents).map fun cell => cells (cell, entry.2))))
    members.zipIdx fun entry member => by
      have small := (List.mem_zipIdx member).2.1
      have values := mapM_ok_map (f := fun cell => (match after (cell, entry.2) with
          | some v => pure v
          | none => throw EvalError.recurUnavailable : Except EvalError (Val α))) (g := fun cell => cells (cell, entry.2))
        (boxCells extents) fun cell inBox => by
          rw [stored (cell, entry.2) (mem_boxCells.mp inBox) (by simpa using small)]
          rfl
      change ((boxCells extents).mapM fun cell => (match after (cell, entry.2) with
          | some v => pure v
          | none => throw EvalError.recurUnavailable : Except EvalError (Val α))) >>=
            (fun values => pure (entry.1.1, Val.shaped extents values)) = _
      rw [values]
      rfl
  have eq := Except.ok.inj (collected.symm.trans each)
  rw [eq, finished, List.zipIdx_map, List.map_map]
  rfl

/-- **A finished recurrence is the unique solution of its defining equations.**
When the ordered sweep succeeds, its arrays satisfy each member's equation at
every cell, with the members read from the finished arrays, and no other arrays
of the same extents do. -/
theorem evaluate_unique_solution (h : Covered symbols extents axis members env) {arrays : Env α}
    (ok : evaluate extents axis members env = .ok arrays) :
    Solves extents members env arrays ∧ ∀ other, Solves extents members env other → other = arrays := by
  obtain ⟨after, swept, arraysEq⟩ := evaluate_ok ok
  have inOrder (q : Position) := mem_sweepOrder (members := members.length) h.axisInside (q := q)
  have nodup := sweepOrder_nodup (members := members.length) h.axisInside
  have outside : ∀ q, q ∉ sweepOrder extents axis members.length → after q = none := by
    rw [sweep_eq_batches] at swept
    have flat : ((sweepOrder extents axis members.length).map ([·])).flatten =
        sweepOrder extents axis members.length := by rw [← List.flatMap_def, List.flatMap_singleton']
    have := ((sweepBatches_ok_iff _ _ _ _ (by rwa [flat])).mp swept).1
    rw [flat] at this
    exact this
  -- the equation, restricted to published cells of the box
  have solved : ∀ cells : Position → Val α, (∀ q c, after q = some c → cells q = c) →
      ∀ p ∈ sweepOrder extents axis members.length, ∃ v, after p = some v ∧
        equation extents members env cells p = .ok v := fun cells stored =>
    sweep_solves nodup swept (solution := after)
      (fun p member partly below => h.lift cells ((inOrder p).mp member).1 partly fun q c found => by
        have := below q c found
        refine ⟨?_, stored q c this⟩
        by_contra out
        rw [outside q fun member => out ((inOrder q).mp member).1] at this
        cases this)
      fun _ _ => rfl
  let cells : Position → Val α := fun q => (after q).getD (.num zero)
  have stored : ∀ q c, after q = some c → cells q = c := fun q c found => by simp [cells, found]
  have total := solved cells stored
  have isArrays : arrays = finished extents (members.map Prod.fst) cells := arraysEq cells fun q inBox small => by
    obtain ⟨v, found, _⟩ := total q ((inOrder q).mpr ⟨inBox, small⟩)
    rw [found, stored q v found]
  refine ⟨⟨cells, isArrays, fun cell inBox member name rhs at_ => ?_⟩, ?_⟩
  · have small := (List.getElem?_eq_some_iff.mp at_).1
    obtain ⟨v, found, value⟩ := total (cell, member) ((inOrder _).mpr ⟨inBox, small⟩)
    simp only [equation, at_] at value
    rw [isArrays, stored _ v found]
    exact value
  · rintro other ⟨cells', rfl, solves⟩
    have same := sweep_unique nodup swept
      (solution := fun q => if q ∈ sweepOrder extents axis members.length then some (cells' q) else none)
      (equation := equation extents members env cells')
      (fun p member partly below => h.lift cells' ((inOrder p).mp member).1 partly fun q c found => by
        have := below q c found
        split at this
        · rename_i scheduled
          exact ⟨((inOrder q).mp scheduled).1, Option.some.inj this⟩
        · cases this)
      (fun p member => ⟨cells' p, by simp [member], by
        obtain ⟨inBox, small⟩ := (inOrder p).mp member
        obtain ⟨name, rhs⟩ := members[p.2]
        have at_ := List.getElem?_eq_getElem small
        simp only [equation, at_]
        exact solves p.1 inBox p.2 _ _ at_⟩)
    exact (arraysEq cells' fun q inBox small => by
      have member := (inOrder q).mpr ⟨inBox, small⟩
      rw [same q member]
      simp [member]).symm

/-- **Every slice-by-slice order gives the sequential sweep's values.** For every
schedule that computes each cell once, slices ascending and, at one cell, members
in within-cell order, and that publishes a batch only when all of it is computed:
it succeeds exactly when the sequential sweep does, with the same cells. -/
theorem slices_agree (h : Covered symbols extents axis members env) {schedule : List (List Position)}
    (admissible : SliceBySlice extents axis members.length schedule) (after : Store (Val α)) :
    sweepBatches (cellValue extents members env) schedule Store.empty = .ok after ↔
      sweep (cellValue extents members env) (sweepOrder extents axis members.length) Store.empty = .ok after := by
  -- cells outside the box are never evaluated, so locality is only needed inside it
  let value : Store (Val α) → Position → Except EvalError (Val α) := fun cells p =>
    if p ∈ sweepOrder extents axis members.length then cellValue extents members env cells p
    else .error .outOfRange
  have localValue : Local value fun p q => SamePencil axis p.1 q.1 := by
    intro p cells more carry
    simp only [value]
    split
    · rename_i member
      exact h.local p ((mem_sweepOrder h.axisInside).mp member).1 cells more carry
    · exact Carries.refl _
  have sequential := sweepOrder_sliceBySlice (members := members.length) h.axisInside
  have replace {one : List (List Position)} (admissible : SliceBySlice extents axis members.length one) :
      sweepBatches (cellValue extents members env) one Store.empty = .ok after ↔
        sweepBatches value one Store.empty = .ok after := by
    rw [sweepBatches_ok_iff _ _ _ _ admissible.nodup, sweepBatches_ok_iff _ _ _ _ admissible.nodup]
    refine and_congr_right fun _ => forall_congr' fun before => forall_congr' fun batch =>
      forall_congr' fun rest => forall_congr' fun split => forall₂_congr fun p member => ?_
    have scheduled : p ∈ sweepOrder extents axis members.length :=
      (mem_sweepOrder h.axisInside).mpr ((admissible.complete p).mp (by rw [split]; simp [member]))
    simp only [value, scheduled, ite_true]
  have transfer {one two : List (List Position)} (hOne : SliceBySlice extents axis members.length one)
      (hTwo : SliceBySlice extents axis members.length two)
      (ok : sweepBatches value one Store.empty = .ok after) : sweepBatches value two Store.empty = .ok after :=
    sweepBatches_transfer localValue hOne.nodup hTwo.nodup
      (fun q => (hOne.complete q).trans (hTwo.complete q).symm) (hOne.inTime hTwo h.axisInside) ok
  rw [sweep_eq_batches, replace admissible, replace sequential]
  exact ⟨transfer admissible sequential, transfer sequential admissible⟩

end Sweeps

end Esm.Expr.Recurrence
