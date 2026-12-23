import Esm.Expr.Recurrence.Schedule

/-!
# What a cell of a recurrence depends on

`Readable` is the part of the expression language the proofs about the sweep
cover. For a right-hand side in it, the value at a cell depends on a member only
through published cells that agree with the cell on every axis but the
recurrence axis, and it is the same whether the member is bound to the array
being swept or to the finished array.
-/

namespace Esm.Expr.Recurrence

open Esm.Closed

/-! ## Results that carry over -/

/-- Whenever `x` has a value, `y` has the same one. -/
def Carries {ε β : Type} (x y : Except ε β) : Prop := ∀ v, x = .ok v → y = .ok v

namespace Carries

variable {ε β γ : Type}

theorem refl (x : Except ε β) : Carries x x := fun _ h => h

theorem of_eq {x y : Except ε β} (h : x = y) : Carries x y := h ▸ refl x

theorem bind {x y : Except ε β} {f g : β → Except ε γ} (first : Carries x y)
    (next : ∀ a, x = .ok a → Carries (f a) (g a)) : Carries (x >>= f) (y >>= g) := by
  intro v h
  cases hx : x with
  | error e => rw [hx] at h; cases h
  | ok a =>
    rw [hx] at h
    rw [first a hx]
    exact next a hx v h

theorem same {x : Except ε β} {f g : β → Except ε γ} (next : ∀ a, Carries (f a) (g a)) :
    Carries (x >>= f) (x >>= g) := (refl x).bind fun a _ => next a

theorem foldlM {δ : Type} {f g : β → δ → Except ε β} : ∀ (items : List δ) (acc : β),
    (∀ acc, ∀ i ∈ items, Carries (f acc i) (g acc i)) → Carries (items.foldlM f acc) (items.foldlM g acc)
  | [], _, _ => refl _
  | i :: rest, acc, h => by
    simp only [List.foldlM_cons]
    exact (h acc i (by simp)).bind fun a _ => foldlM rest a fun acc j member => h acc j (by simp [member])

end Carries

theorem bind_ok {ε β γ : Type} {x : Except ε β} {f : β → Except ε γ} {v : γ} (h : (x >>= f) = .ok v) :
    ∃ a, x = .ok a ∧ f a = .ok v := by
  cases x with
  | error e => cases h
  | ok a => exact ⟨a, rfl, h⟩

section Fragment

variable {α : Type} [Scalar α] [Lits α] [Elem α]

/-! ## The fragment -/

/-- Expressions the locality proof covers, for members `swept`, frame `symbols`
and recurrence axis `axis`: numbers, literals, names that are not members,
operators on evaluated operands, `ifelse`, gathers from a name or a literal, and
scalar folds over one range. A gather from a member has one subscript per axis,
and off the recurrence axis it is the bare frame symbol. No fold rebinds a frame
symbol. -/
inductive Readable (swept symbols : List String) (axis : Nat) : Ast → Prop
  | num (m : Int) (e : Nat) : Readable swept symbols axis (.num m e)
  | const (c : Const) : Readable swept symbols axis (.const c)
  | var (name : String) (free : name ∉ swept) : Readable swept symbols axis (.var name)
  | strict (op : String) (o : StrictOp) (args : List Ast) (name : Op.ofString op = .strict o)
      (notIndex : o ≠ .index) (operands : ∀ a ∈ args, Readable swept symbols axis a) :
      Readable swept symbols axis (.node op args)
  | ifelse (c a b : Ast) (condition : Readable swept symbols axis c) (yes : Readable swept symbols axis a)
      (no : Readable swept symbols axis b) : Readable swept symbols axis (.node "ifelse" [c, a, b])
  | gather (name : String) (subscripts : List Ast)
      (operands : ∀ a ∈ subscripts, Readable swept symbols axis a)
      (offAxis : name ∈ swept → ∀ j s, j ≠ axis → symbols[j]? = some s → subscripts[j]? = some (.var s)) :
      Readable swept symbols axis (.node "index" (.var name :: subscripts))
  | gatherConst (c : Const) (subscripts : List Ast)
      (operands : ∀ a ∈ subscripts, Readable swept symbols axis a) :
      Readable swept symbols axis (.node "index" (.const c :: subscripts))
  | fold (red k : String) (lo hi body : Ast) (args : List Ast)
      (reduction : red ∈ ["+", "*", "min", "max"]) (fresh : k ∉ symbols)
      (low : Readable swept symbols axis lo) (high : Readable swept symbols axis hi)
      (term : Readable swept symbols axis body) :
      Readable swept symbols axis (.faq [] red (.cons k [lo, hi] .nil) body args)
  | foldSet (red k set : String) (body : Ast) (args : List Ast)
      (reduction : red ∈ ["+", "*", "min", "max"]) (fresh : k ∉ symbols) (size : setKey set ∉ swept)
      (term : Readable swept symbols axis body) :
      Readable swept symbols axis (.faq [] red (.fromSet k set .nil) body args)

/-! ## Environments that agree -/

/-- `position` is the cell `cell` up to its coordinate on `axis`. -/
def SamePencil (axis : Nat) (cell position : List Int) : Prop :=
  position.length = cell.length ∧ ∀ j, j ≠ axis → position[j]? = cell[j]?

/-- `whole` has the extents of the array being swept, and holds every published
cell a read from `cell` can reach. -/
def Holds (axis : Nat) (cell : List Int) (partly whole : Val α) : Prop :=
  ∃ dims read, partly = .sweep dims read ∧ valueDims whole = dims ∧ dims.length = cell.length ∧
    ∀ (subscripts : List (Val α)) position c, gatherSubscripts subscripts = .ok position →
      position.length = dims.length → SamePencil axis cell position → read position = some c →
        applyWholeStrict .index (whole :: subscripts) = .ok c

/-- The environments bind every name alike, except that a member bound to an
array being swept in the first is bound in the second to one that holds it. -/
def Agree (swept : List String) (axis : Nat) (cell : List Int) (first second : Env α) : Prop :=
  ∀ name, first.lookup name = second.lookup name ∨
    name ∈ swept ∧ ∃ partly whole, first.lookup name = some partly ∧ second.lookup name = some whole ∧
      Holds axis cell partly whole

/-- The frame symbols have the cell's coordinates. -/
def AtCell (symbols : List String) (cell : List Int) (env : Env α) : Prop :=
  symbols.length = cell.length ∧ ∀ (j : Nat) (s : String), symbols[j]? = some s →
    ∃ i : Int, cell[j]? = some i ∧ env.lookup s = some (.num (Lits.ofDec i 0))

theorem Agree.extend {swept : List String} {axis : Nat} {cell : List Int} {first second : Env α}
    (h : Agree swept axis cell first second) (k : String) (v : Val α) :
    Agree swept axis cell ((k, v) :: first) ((k, v) :: second) := by
  intro name
  by_cases eq : name = k
  · left; simp [eq]
  · simpa [List.lookup_cons, beq_eq_false_iff_ne.mpr eq] using h name

omit [Scalar α] [Elem α] in
theorem AtCell.extend {symbols : List String} {cell : List Int} {env : Env α}
    (h : AtCell symbols cell env) {k : String} (fresh : k ∉ symbols) (v : Val α) :
    AtCell symbols cell ((k, v) :: env) := by
  refine ⟨h.1, fun j s found => ?_⟩
  obtain ⟨i, coordinate, bound⟩ := h.2 j s found
  have ne : s ≠ k := fun eq => fresh (eq ▸ List.mem_of_getElem? found)
  exact ⟨i, coordinate, by simpa [List.lookup_cons, beq_eq_false_iff_ne.mpr ne] using bound⟩

/-! ## Expressions -/

private theorem applyWholeStrict_sweep (dims : List Nat) (read : List Int → Option (Val α))
    (subscripts : List (Val α)) :
    applyWholeStrict .index (.sweep dims read :: subscripts) =
      (gatherSubscripts subscripts >>= readSweep dims read) := rfl

omit [Scalar α] [Elem α] in
private theorem gatherSubscripts_get {values : List (Val α)} {position : List Int}
    (h : gatherSubscripts values = .ok position) :
    position.length = values.length ∧ ∀ (j : Nat) (i : Int),
      values[j]? = some (.num (Lits.ofDec i 0)) → Lits.toInt? (Lits.ofDec i 0 : α) = some i →
        position[j]? = some i := by
  induction values generalizing position with
  | nil => cases h; simp
  | cons v rest ih =>
    simp only [gatherSubscripts, List.mapM_cons] at h
    cases hv : (do asInt (← asNum v) : Except EvalError Int) with
    | error e => rw [hv] at h; cases h
    | ok i =>
      cases hr : gatherSubscripts rest with
      | error e => simp only [gatherSubscripts] at hr; rw [hv, hr] at h; cases h
      | ok is =>
        obtain ⟨length, get⟩ := ih hr
        simp only [gatherSubscripts] at hr
        rw [hv, hr] at h
        cases h
        refine ⟨by simp [length], fun j n found decodes => ?_⟩
        cases j with
        | zero =>
          simp only [List.getElem?_cons_zero, Option.some.injEq] at found ⊢
          subst found
          simp [asNum, asInt, decodes, bind, Except.bind] at hv
          exact hv.symm
        | succ j => exact get j n (by simpa using found) decodes

private theorem evalList_carries {first second : Env α} : ∀ (args : List Ast),
    (∀ a ∈ args, Carries (eval a first) (eval a second)) →
      Carries (evalList args first) (evalList args second)
  | [], _ => by simp only [evalList]; exact Carries.refl _
  | a :: rest, h => by
    simp only [evalList]
    exact (h a (by simp)).bind fun _ _ =>
      (evalList_carries rest fun b member => h b (by simp [member])).bind fun _ _ => Carries.refl _

private theorem evalList_get {env : Env α} : ∀ {args : List Ast} {values : List (Val α)},
    evalList args env = .ok values → values.length = args.length ∧ ∀ (j : Nat) (s : String) (v : Val α),
      args[j]? = some (.var s) → env.lookup s = some v → values[j]? = some v
  | [], _, h => by simp only [evalList] at h; cases h; simp
  | a :: rest, _, h => by
    simp only [evalList] at h
    cases ha : eval a env with
    | error e => rw [ha] at h; cases h
    | ok w =>
      cases hr : evalList rest env with
      | error e => rw [ha, hr] at h; cases h
      | ok ws =>
        rw [ha, hr] at h
        cases h
        obtain ⟨length, get⟩ := evalList_get hr
        refine ⟨by simp [length], fun j s v found bound => ?_⟩
        cases j with
        | zero =>
          simp only [List.getElem?_cons_zero, Option.some.injEq] at found ⊢
          subst found
          simp only [eval, bound] at ha
          exact (Except.ok.inj ha).symm
        | succ j => exact get j s v (by simpa using found) bound

omit [Elem α] in
private theorem foldRed_carries {red : String} (js : List Int) {f g : Int → Except EvalError (Val α)}
    (h : ∀ j, Carries (f j) (g j)) : Carries (foldRed red js f) (foldRed red js g) := by
  unfold foldRed
  split
  · exact (Carries.foldlM _ _ fun _ j _ => (h j).bind fun _ _ => Carries.refl _).bind fun _ _ => Carries.refl _
  split
  · exact Carries.foldlM _ _ fun _ j _ => (h j).bind fun _ _ => Carries.refl _
  split
  · cases js with
    | nil => exact Carries.refl _
    | cons j js =>
      exact (h j).bind fun _ _ => Carries.same fun _ =>
        (Carries.foldlM _ _ fun _ j _ => (h j).bind fun _ _ => Carries.refl _).bind fun _ _ => Carries.refl _
  split
  · cases js with
    | nil => exact Carries.refl _
    | cons j js =>
      exact (h j).bind fun _ _ => Carries.same fun _ =>
        (Carries.foldlM _ _ fun _ j _ => (h j).bind fun _ _ => Carries.refl _).bind fun _ _ => Carries.refl _
  · exact Carries.refl _

/-- A scalar fold over a dense range is the shared fold of its reduction. -/
theorem eval_fold (red k : String) (lo hi body : Ast) (args : List Ast)
    (reduction : red ∈ ["+", "*", "min", "max"]) (env : Env α) :
    eval (.faq [] red (.cons k [lo, hi] .nil) body args) env = (do
      let a ← asInt (← asNum (← eval lo env))
      let b ← asInt (← asNum (← eval hi env))
      foldRed red (indices a b) fun j => eval body ((k, .num (Lits.ofDec j 0)) :: env)) := by
  simp only [List.mem_cons, List.not_mem_nil, or_false] at reduction
  rcases reduction with rfl | rfl | rfl | rfl <;> rw [eval] <;> simp only [foldRed] <;> rfl

/-- A readable expression has the same value where a member is bound to more. -/
theorem eval_carries {swept symbols : List String} {axis : Nat} {cell : List Int}
    (decodes : ∀ i ∈ cell, Lits.toInt? (Lits.ofDec i 0 : α) = some i) {e : Ast}
    (readable : Readable swept symbols axis e) : ∀ {first second : Env α},
      Agree swept axis cell first second → AtCell symbols cell first →
        Carries (eval e first) (eval e second) := by
  induction readable with
  | num m e => intros; simp only [eval]; exact Carries.refl _
  | const c => intros; simp only [eval]; exact Carries.refl _
  | var name free =>
    intro first second agree _
    rcases agree name with eq | ⟨member, _⟩
    · simp only [eval, eq]; exact Carries.refl _
    · exact absurd member free
  | strict op o args name notIndex _ ih =>
    intro first second agree at_
    simp only [eval, name, notIndex, ite_false]
    exact (evalList_carries args fun a h => ih a h agree at_).bind fun _ _ => Carries.refl _
  | ifelse c a b _ _ _ condition yes no =>
    intro first second agree at_
    have name : Op.ofString "ifelse" = .ifelse := rfl
    simp only [eval, name, evalIfelse]
    refine (condition agree at_).bind fun _ _ => Carries.same fun _ => ?_
    split
    · exact yes agree at_
    · exact no agree at_
  | gatherConst c subscripts _ ih =>
    intro first second agree at_
    have name : Op.ofString "index" = .strict .index := rfl
    simp only [eval, name, ite_true, evalIndex, isElementwiseGatherBase, Bool.false_eq_true, ite_false]
    exact Carries.same fun _ =>
      (evalList_carries subscripts fun a h => ih a h agree at_).bind fun _ _ => Carries.refl _
  | gather name subscripts _ offAxis ih =>
    intro first second agree at_
    have opName : Op.ofString "index" = .strict .index := rfl
    simp only [eval, opName, ite_true, evalIndex, isElementwiseGatherBase, Bool.false_eq_true,
      ite_false, zeroGhostRead, computedGatherBase, Bool.false_and]
    have operands := evalList_carries subscripts fun a h => ih a h agree at_
    rcases agree name with eq | ⟨member, partly, whole, boundFirst, boundSecond, dims, read, rfl, _, rankCell, holds⟩
    · rw [eq]
      exact Carries.same fun _ => operands.bind fun _ _ => Carries.refl _
    · rw [boundFirst, boundSecond]
      change Carries (evalList subscripts first >>= fun values =>
          applyWholeStrict .index (.sweep dims read :: values))
        (evalList subscripts second >>= fun values => applyWholeStrict .index (whole :: values))
      refine operands.bind fun values evaluated => ?_
      intro v h
      rw [applyWholeStrict_sweep] at h
      cases gathered : gatherSubscripts values with
      | error e => rw [gathered] at h; cases h
      | ok position =>
        rw [gathered] at h
        change readSweep dims read position = .ok v at h
        unfold readSweep at h
        split at h
        · rename_i rank
          split at h
          · rename_i c published
            cases h
            obtain ⟨count, coordinates⟩ := gatherSubscripts_get gathered
            obtain ⟨countArgs, bound⟩ := evalList_get evaluated
            refine holds values position v gathered rank ⟨rank.trans rankCell, fun j off => ?_⟩ published
            cases symbol : symbols[j]? with
            | none =>
              have beyond := List.getElem?_eq_none_iff.mp symbol
              rw [List.getElem?_eq_none (by rw [rank, rankCell, ← at_.1]; exact beyond),
                List.getElem?_eq_none (by rw [← at_.1]; exact beyond)]
            | some s =>
              obtain ⟨i, coordinate, lookup⟩ := at_.2 j s symbol
              rw [coordinate]
              exact coordinates j i (bound j s _ (offAxis member j s off symbol) lookup)
                (decodes i (List.mem_of_getElem? coordinate))
          · cases h
        · cases h
  | fold red k lo hi body args reduction fresh _ _ _ low high term =>
    intro first second agree at_
    rw [eval_fold red k lo hi body args reduction, eval_fold red k lo hi body args reduction]
    exact (low agree at_).bind fun _ _ => Carries.same fun _ => Carries.same fun _ =>
      (high agree at_).bind fun _ _ => Carries.same fun _ => Carries.same fun _ =>
        foldRed_carries _ fun _ => term (agree.extend _ _) (at_.extend fresh _)
  | foldSet red k set body args reduction fresh size _ term =>
    intro first second agree at_
    have sizes : setSize set first = setSize set second := by
      rcases agree (setKey set) with eq | ⟨member, _⟩
      · simp only [setSize, eq]
      · exact absurd member size
    have notBool : red ≠ "bool_and_or" := by rintro rfl; simp at reduction
    have unfolded (env : Env α) : eval (.faq [] red (.fromSet k set .nil) body args) env =
        (setSize set env >>= fun n =>
          foldRed red (indices 1 n) fun j => eval body ((k, .num (Lits.ofDec j 0)) :: env)) := by
      rw [eval]
      exact notBool
    rw [unfolded, unfolded, sizes]
    exact Carries.same fun _ => foldRed_carries _ fun _ => term (agree.extend _ _) (at_.extend fresh _)

/-! ## The folds of a defining `faq` -/

/-- Ranges whose bounds are readable. None is ragged. -/
inductive ReadableRanges (swept symbols : List String) (axis : Nat) : Ranges → Prop
  | nil : ReadableRanges swept symbols axis .nil
  | interval (k : String) (lo hi : Ast) (rest : Ranges) (low : Readable swept symbols axis lo)
      (high : Readable swept symbols axis hi) (others : ReadableRanges swept symbols axis rest) :
      ReadableRanges swept symbols axis (.cons k [lo, hi] rest)
  | fromSet (k set : String) (rest : Ranges) (size : setKey set ∉ swept)
      (others : ReadableRanges swept symbols axis rest) :
      ReadableRanges swept symbols axis (.fromSet k set rest)

theorem ReadableRanges.raggedUses {swept symbols : List String} {axis : Nat} {ranges : Ranges}
    (h : ReadableRanges swept symbols axis ranges) : ranges.raggedUses = [] := by
  induction h with
  | nil => rfl
  | interval _ _ _ _ _ _ _ ih => exact ih
  | fromSet _ _ _ _ _ ih => exact ih

/-- A range visits the same values wherever a member is bound to more. -/
def RangeCarries (swept symbols : List String) (axis : Nat) (cell : List Int) (range : FaqRange α) : Prop :=
  ∀ first second : Env α, Agree swept axis cell first second → AtCell symbols cell first →
    Carries (range.2 first) (range.2 second)

private theorem faqRanges_carries {swept symbols : List String} {axis : Nat} {cell : List Int}
    (decodes : ∀ i ∈ cell, Lits.toInt? (Lits.ofDec i 0 : α) = some i) {ranges : Ranges}
    (h : ReadableRanges swept symbols axis ranges) : ∀ {resolved : List (FaqRange α)},
      faqRanges ranges = .ok resolved → ∀ r ∈ resolved, RangeCarries swept symbols axis cell r := by
  induction h with
  | nil => intro resolved ok; rw [faqRanges] at ok; cases ok; simp
  | interval k lo hi rest low high _ ih =>
    intro resolved ok
    rw [faqRanges] at ok
    cases tail : (faqRanges rest : Except EvalError (List (FaqRange α))) with
    | error e => rw [tail] at ok; cases ok
    | ok others =>
      rw [tail] at ok
      cases ok
      intro r member
      rcases List.mem_cons.mp member with rfl | member
      · intro first second agree at_
        exact (eval_carries decodes low agree at_).bind fun _ _ => Carries.same fun _ => Carries.same fun _ =>
          (eval_carries decodes high agree at_).bind fun _ _ => Carries.refl _
      · exact ih tail r member
  | fromSet k set rest size _ ih =>
    intro resolved ok
    rw [faqRanges] at ok
    cases tail : (faqRanges rest : Except EvalError (List (FaqRange α))) with
    | error e => rw [tail] at ok; cases ok
    | ok others =>
      rw [tail] at ok
      cases ok
      intro r member
      rcases List.mem_cons.mp member with rfl | member
      · intro first second agree _
        have sizes : setSize set first = setSize set second := by
          rcases agree (setKey set) with eq | ⟨member, _⟩
          · simp only [setSize, eq]
          · exact absurd member size
        exact Carries.of_eq (by simp only [sizes])
      · exact ih tail r member

private theorem variableDims_agree {swept : List String} {axis : Nat} {cell : List Int}
    {first second : Env α} (agree : Agree swept axis cell first second) (name : String) :
    variableDims first name = variableDims second name := by
  have dims (key : String) : (first.lookup key).map valueDims = (second.lookup key).map valueDims := by
    rcases agree key with eq | ⟨_, partly, whole, one, two, dims, read, rfl, same, _⟩
    · rw [eq]
    · rw [one, two]; simp [valueDims, ← same]
  have here := dims name
  have shape := dims (shapeKey name)
  unfold variableDims
  cases one : first.lookup name <;> cases two : second.lookup name <;>
    simp_all

omit [Scalar α] [Elem α] in
mutual

private theorem implicitFaqAxes_eq {first second : Env α}
    (dims : ∀ name, variableDims first name = variableDims second name) :
    ∀ e : Ast, implicitFaqAxes first e = implicitFaqAxes second e
  | .num _ _ | .var _ | .const _ | .apply _ _ | .faq _ _ _ _ _ | .faqWhere _ _ _ _ _ _
  | .faqJoin _ _ _ _ _ _ _ => by simp only [implicitFaqAxes]
  | .array _ args => by simp only [implicitFaqAxes]; exact implicitFaqArgs_eq dims args
  | .node op args => by
    unfold implicitFaqAxes
    split
    · rename_i base is eq
      cases eq
      have gather : gatherDims first base = gatherDims second base := by
        cases base <;> simp only [gatherDims, dims]
      rw [gather, implicitFaqAxes_eq dims base, implicitFaqArgs_eq dims is]
    · rename_i args' _ eq
      cases eq
      exact implicitFaqArgs_eq dims args
    · rename_i eq
      cases eq
    · rfl

private theorem implicitFaqArgs_eq {first second : Env α}
    (dims : ∀ name, variableDims first name = variableDims second name) :
    ∀ args : List Ast, implicitFaqArgs first args = implicitFaqArgs second args
  | [] => by simp only [implicitFaqArgs]
  | a :: rest => by
    simp only [implicitFaqArgs, implicitFaqAxes_eq dims a, implicitFaqArgs_eq dims rest]

end

private theorem filterMapM_mem {β γ ε : Type} {f : β → Except ε (Option γ)} : ∀ {items : List β} {out : List γ},
    items.filterMapM f = .ok out → ∀ y ∈ out, ∃ x ∈ items, f x = .ok (some y)
  | [], _, ok => by cases ok; simp
  | x :: rest, out, ok => by
    rw [List.filterMapM_cons] at ok
    cases hx : f x with
    | error e => rw [hx] at ok; cases ok
    | ok found =>
      rw [hx] at ok
      cases found with
      | none =>
        intro y member
        obtain ⟨z, inRest, hz⟩ := filterMapM_mem ok y member
        exact ⟨z, by simp [inRest], hz⟩
      | some z =>
        cases tail : rest.filterMapM f with
        | error e => simp [tail, bind, Except.bind] at ok
        | ok others =>
          simp only [bind, Except.bind, tail, pure, Except.pure] at ok
          cases ok
          intro y member
          rcases List.mem_cons.mp member with rfl | member
          · exact ⟨x, by simp, hx⟩
          · obtain ⟨z, inRest, hz⟩ := filterMapM_mem tail y member
            exact ⟨z, by simp [inRest], hz⟩

private theorem checkedFaqRanges_agree {swept symbols : List String} {axis : Nat} {cell : List Int}
    {first second : Env α} (agree : Agree swept axis cell first second) (out : List OutputIndex)
    (ranges : List (FaqRange α)) (body : Ast) (filter : Option Ast) :
    checkedFaqRanges out [] ranges body filter first = checkedFaqRanges out [] ranges body filter second ∧
      ∀ resolved, checkedFaqRanges out [] ranges body filter first = .ok resolved →
        ∃ implicit, resolved = ranges ++ implicit ∧
          ∀ r ∈ implicit, RangeCarries swept symbols axis cell r := by
  have dims := variableDims_agree agree
  have bound (name : String) : (first.lookup name).isSome = (second.lookup name).isSome := by
    rcases agree name with eq | ⟨_, _, _, one, two, _⟩
    · rw [eq]
    · rw [one, two]; rfl
  have unchecked (env : Env α) : checkedFaqRanges out [] ranges body filter env =
      declareFaqRanges out ranges body filter env := by
    unfold checkedFaqRanges
    cases declareFaqRanges out ranges body filter env <;> rfl
  rw [unchecked, unchecked]
  have filters : filter.map (implicitFaqAxes first) = filter.map (implicitFaqAxes second) := by
    cases filter <;> simp [implicitFaqAxes_eq dims]
  constructor
  · simp only [declareFaqRanges, implicitFaqAxes_eq dims, filters, bound]
  · intro resolved ok
    unfold declareFaqRanges at ok
    obtain ⟨implicit, found, rfl⟩ : ∃ implicit, _ ∧ ranges ++ implicit = resolved := by
      obtain ⟨implicit, found, rest⟩ := bind_ok ok
      exact ⟨implicit, found, Except.ok.inj rest⟩
    refine ⟨implicit, rfl, fun r member => ?_⟩
    obtain ⟨name, _, produced⟩ := filterMapM_mem found r member
    simp only at produced
    split at produced
    · cases produced
    · obtain ⟨lengths, _, produced⟩ := bind_ok produced
      have produced := Except.ok.inj produced
      simp only [Option.map_eq_some_iff] at produced
      obtain ⟨size, _, rfl⟩ := produced
      exact fun _ _ _ _ => Carries.refl _

/-- The value of a cell once its frame symbols are bound. -/
def foldCell (red : String) (contracted : List (FaqRange α)) (reverse : Bool)
    (passesFilter : Env α → Except EvalError Bool) (term : Env α → Except EvalError (Val α))
    (env : Env α) : Except EvalError (Val α) := do
  if red == "bool_and_or" then
    unless contracted.isEmpty do throw (.unsupported "array-valued bool_and_or reduction")
  let identity ← faqIdentity red
  if contracted.isEmpty then
    if ← passesFilter env then
      match ← term env with
      | .num x => pure (.num x)
      | .inf neg => pure (.inf neg)
      | _ => throw (.typeError "faq: expected a scalar body")
    else pure identity
  else
    faqFold reverse (fun acc e => do
      if ← passesFilter e then faqCombine red acc (← term e) else pure acc) contracted env identity

/-- The frame symbols bound to a cell, the first axis outermost. -/
def bindSymbols : List String → List Int → Env α → Env α
  | s :: symbols, i :: cell, env => bindSymbols symbols cell ((s, .num (Lits.ofDec i 0)) :: env)
  | _, _, env => env

/-- The frame's ranges resolve to `1 … extent`. -/
def FrameResolves (symbols : List String) (extents : List Nat) (ranges : List (FaqRange α)) (env : Env α) :
    Prop :=
  List.Forall₂ (fun s (n : Nat) => ∃ bounds, ranges.lookup s = some bounds ∧
    bounds env = .ok (indices 1 n)) symbols extents

/-- A one-based cell inside the extents. -/
def InBox (extents : List Nat) (cell : List Int) : Prop :=
  List.Forall₂ (fun (i : Int) (n : Nat) => 1 ≤ i ∧ i ≤ n) cell extents

private theorem outputNames_symbols (symbols : List String) :
    outputNames (symbols.map OutputIndex.symbol) = symbols := by
  induction symbols with
  | nil => rfl
  | cons s rest ih => exact congrArg (s :: ·) ih

omit [Scalar α] [Lits α] [Elem α] in
private theorem faqOutputRanges_frame {ranges : List (FaqRange α)} {env : Env α} {symbols : List String}
    {extents : List Nat} (frame : FrameResolves symbols extents ranges env) :
    faqOutputRanges ranges env (symbols.map .symbol) =
      .ok (List.zipWith (fun s (n : Nat) => (some s, indices 1 (n : Int))) symbols extents) := by
  induction frame with
  | nil => rfl
  | cons head tail ih =>
    obtain ⟨bounds, found, resolved⟩ := head
    simp only [List.map_cons, faqOutputRanges, found, resolved, ih]
    rfl

private theorem indices_at {i : Int} {n : Nat} (h : 1 ≤ i ∧ i ≤ n) :
    (indices 1 (n : Int)).toArray[if (indices 1 (n : Int)).toArray.size == 1 then 0 else (i - 1).toNat]? =
      some i := by
  have size : (indices 1 (n : Int)).toArray.size = n := by simp [indices]
  rw [size]
  have at_ : (if n == 1 then 0 else (i - 1).toNat) = (i - 1).toNat := by
    split
    · rename_i one
      have : n = 1 := by simpa using one
      omega
    · rfl
  rw [at_]
  simp only [indices, List.getElem?_toArray, List.getElem?_map]
  rw [List.getElem?_range (by omega)]
  simp
  omega

omit [Scalar α] [Elem α] in
private theorem bindings_frame {extents : List Nat} : ∀ {symbols : List String} {cell : List Int} {env : Env α},
    symbols.length = cell.length → InBox extents cell →
      ((((List.zipWith (fun s (n : Nat) => (some s, indices 1 (n : Int))) symbols extents).map
          fun (axis : Option String × List Int) => (axis.1, axis.2.toArray)).zip
            (cell.map fun i => (i - 1).toNat)).foldlM (fun (e : Env α) (entry : (Option String × Array Int) × Nat) => do
        let some i := entry.1.2[if entry.1.2.size == 1 then 0 else entry.2]? | throw EvalError.shapeMismatch
        return match entry.1.1 with
          | some k => (k, .num (Lits.ofDec i 0)) :: e
          | none => e) env : Except EvalError (Env α)) = .ok (bindSymbols symbols cell env) := by
  intro symbols cell env length inBox
  induction inBox generalizing symbols env with
  | nil =>
    obtain rfl : symbols = [] := by simpa using length
    rfl
  | @cons i n cell extents head tail ih =>
    cases symbols with
    | nil => cases length
    | cons s symbols =>
      simp only [List.zipWith_cons_cons, List.map_cons, List.zip_cons_cons, List.foldlM_cons,
        indices_at head]
      exact ih (by simpa using length)

private theorem evalFaq_cell {symbols : List String} (nonempty : symbols ≠ []) (red : String)
    (ranges : List (FaqRange α)) (isReverse : List String → List String → Bool)
    (passesFilter : Env α → Except EvalError Bool) (term : Env α → Except EvalError (Val α))
    {env : Env α} {extents : List Nat} {cell : List Int} (frame : FrameResolves symbols extents ranges env)
    (inBox : InBox extents cell) :
    let contracted := (ranges.filter fun r => !symbols.contains r.1).mergeSort fun a b => decide (a.1 ≤ b.1)
    evalFaq (symbols.map .symbol) red ranges isReverse passesFilter term env
        (some (cell.map fun i => (i - 1).toNat)) [] =
      foldCell red contracted (isReverse symbols (contracted.map Prod.fst)) passesFilter term
        (bindSymbols symbols cell env) := by
  intro contracted
  have lengths : symbols.length = cell.length := by rw [frame.length_eq, inBox.length_eq]
  have output : (symbols.map OutputIndex.symbol).isEmpty = false := by
    cases symbols with
    | nil => exact absurd rfl nonempty
    | cons => rfl
  have bindings := bindings_frame (env := env) lengths inBox
  unfold evalFaq foldCell
  simp only [outputNames_symbols, List.isEmpty_nil, ite_true, List.filter_nil, output,
    Bool.false_eq_true, ite_false, pure_bind]
  have axes : ((fun (l : List (Option String × List Int)) => l.map fun (name, values) => (name, values.toArray)) <$>
      faqOutputRanges ranges env (symbols.map .symbol) : Except EvalError _) =
        .ok ((List.zipWith (fun s (n : Nat) => (some s, indices 1 (n : Int))) symbols extents).map
          fun axis => (axis.1, axis.2.toArray)) := by
    rw [faqOutputRanges_frame frame]
    rfl
  have count : ((List.zipWith (fun s (n : Nat) => (some s, indices 1 (n : Int))) symbols extents).map
      fun axis => (axis.1, axis.2.toArray)).length ≤ (cell.map fun i => (i - 1).toNat).length := by
    simp [lengths]
  have run : ∀ (next : Env α → Except EvalError (Val α)),
      ((fun (l : List (Option String × List Int)) => l.map fun (name, values) => (name, values.toArray)) <$>
        faqOutputRanges ranges env (symbols.map .symbol) >>= fun axes => do
          unless axes.length ≤ (cell.map fun i => (i - 1).toNat).length do throw .shapeMismatch
          let bindings ← (axes.zip (cell.map fun i => (i - 1).toNat)).foldlM (fun e ((name, values), pos) => do
            let some i := values[if values.size == 1 then 0 else pos]? | throw .shapeMismatch
            return match name with
              | some k => (k, .num (Lits.ofDec i 0)) :: e
              | none => e) env
          next bindings) = next (bindSymbols symbols cell env) := by
    intro next
    rw [axes]
    simp only [bind, Except.bind, count, ite_true] at bindings ⊢
    rw [bindings]
  split
  · split
    · exact congrArg _ (funext fun _ => run _)
    · rfl
  · exact congrArg _ (funext fun _ => run _)

/-! ## A cell of a defining `faq` -/

private theorem faqFold_carries {swept symbols : List String} {axis : Nat} {cell : List Int}
    {step : Val α → Env α → Except EvalError (Val α)}
    (steps : ∀ acc (first second : Env α), Agree swept axis cell first second → AtCell symbols cell first →
      Carries (step acc first) (step acc second)) (reverse : Bool) :
    ∀ (ranges : List (FaqRange α)), (∀ r ∈ ranges, r.1 ∉ symbols ∧ RangeCarries swept symbols axis cell r) →
      ∀ acc (first second : Env α), Agree swept axis cell first second → AtCell symbols cell first →
        Carries (faqFold reverse step ranges first acc) (faqFold reverse step ranges second acc)
  | [], _, acc, first, second, agree, at_ => by simp only [faqFold]; exact steps acc first second agree at_
  | (name, bounds) :: rest, h, acc, first, second, agree, at_ => by
    simp only [faqFold]
    obtain ⟨fresh, range⟩ := h (name, bounds) (by simp)
    exact (range first second agree at_).bind fun values _ => Carries.foldlM _ _ fun acc i _ =>
      faqFold_carries steps reverse rest (fun r member => h r (by simp [member])) acc _ _
        (agree.extend _ _) (at_.extend fresh _)

theorem bindSymbols_agree {swept : List String} {axis : Nat} {at_ : List Int} :
    ∀ (symbols : List String) (cell : List Int) {first second : Env α},
      Agree swept axis at_ first second →
        Agree swept axis at_ (bindSymbols symbols cell first) (bindSymbols symbols cell second)
  | [], [], _, _, h | [], _ :: _, _, _, h | _ :: _, [], _, _, h => h
  | _ :: symbols, _ :: cell, _, _, h => bindSymbols_agree symbols cell (h.extend _ _)

omit [Scalar α] [Elem α] in
private theorem bindSymbols_lookup : ∀ (symbols : List String) (cell : List Int) (env : Env α) (name : String),
    name ∉ symbols → (bindSymbols symbols cell env).lookup name = env.lookup name
  | [], [], _, _, _ | [], _ :: _, _, _, _ | _ :: _, [], _, _, _ => rfl
  | s :: symbols, i :: cell, env, name, h => by
    simp only [List.mem_cons, not_or] at h
    rw [bindSymbols, bindSymbols_lookup symbols cell _ name h.2]
    simp [List.lookup_cons, beq_eq_false_iff_ne.mpr h.1]

omit [Scalar α] [Elem α] in
theorem bindSymbols_atCell : ∀ (symbols : List String) (cell : List Int) (env : Env α),
    symbols.Nodup → symbols.length = cell.length → AtCell symbols cell (bindSymbols symbols cell env)
  | [], cell, _, _, length => ⟨length, fun j s h => by simp at h⟩
  | s :: symbols, [], _, _, length => by cases length
  | s :: symbols, i :: cell, env, nodup, length => by
    obtain ⟨fresh, nodup⟩ := List.nodup_cons.mp nodup
    have rest := bindSymbols_atCell symbols cell ((s, .num (Lits.ofDec i 0)) :: env) nodup (by simpa using length)
    refine ⟨length, fun j t h => ?_⟩
    cases j with
    | zero =>
      obtain rfl : s = t := by simpa using h
      exact ⟨i, by simp, by rw [bindSymbols, bindSymbols_lookup _ _ _ _ fresh]; simp⟩
    | succ j => simpa [bindSymbols] using rest.2 j t (by simpa using h)

/-- Right-hand sides the proofs about the sweep cover: one `faq` over the frame
`symbols`, with an optional filter, whose ranges, filter and body are readable.
It may contract further ranges, in any reduction. -/
inductive Defining (swept symbols : List String) (axis : Nat) : Ast → Ranges → Prop
  | faq (red : String) (ranges : Ranges) (body : Ast) (args : List Ast)
      (bounds : ReadableRanges swept symbols axis ranges) (term : Readable swept symbols axis body) :
      Defining swept symbols axis (.faq (symbols.map .symbol) red ranges body args) ranges
  | faqWhere (red : String) (ranges : Ranges) (filter body : Ast) (args : List Ast)
      (bounds : ReadableRanges swept symbols axis ranges) (condition : Readable swept symbols axis filter)
      (term : Readable swept symbols axis body) :
      Defining swept symbols axis (.faqWhere (symbols.map .symbol) red ranges filter body args) ranges

/-- The frame's ranges are declared and resolve to `1 … extent`. -/
def FrameIn (symbols : List String) (extents : List Nat) (ranges : Ranges) (env : Env α) : Prop :=
  ∃ resolved, faqRanges ranges = .ok resolved ∧ FrameResolves symbols extents resolved env

private theorem lookup_append {β : Type} {name : String} {value : β} :
    ∀ {first second : List (String × β)}, first.lookup name = some value →
      (first ++ second).lookup name = some value
  | [], _, h => by cases h
  | (k, v) :: rest, second, h => by
    simp only [List.cons_append, List.lookup_cons] at h ⊢
    split at h
    · exact h
    · exact lookup_append h

private theorem foldCell_carries {swept symbols : List String} {axis : Nat} {cell : List Int} (red : String)
    (ranges : List (FaqRange α)) (reverse : Bool)
    (bounds : ∀ r ∈ ranges, r.1 ∉ symbols ∧ RangeCarries swept symbols axis cell r)
    {passes passes' : Env α → Except EvalError Bool} {term : Env α → Except EvalError (Val α)}
    (same : passes = passes')
    (filters : ∀ first second : Env α, Agree swept axis cell first second → AtCell symbols cell first →
      Carries (passes first) (passes second))
    (terms : ∀ first second : Env α, Agree swept axis cell first second → AtCell symbols cell first →
      Carries (term first) (term second))
    {first second : Env α} (agree : Agree swept axis cell first second) (at_ : AtCell symbols cell first) :
    Carries (foldCell red ranges reverse passes term first)
      (foldCell red ranges reverse passes' term second) := by
  subst same
  unfold foldCell
  have folded : ∀ identity : Val α, Carries
      (if ranges.isEmpty then (do
        if ← passes first then
          match ← term first with
          | .num x => pure (.num x)
          | .inf neg => pure (.inf neg)
          | _ => throw (.typeError "faq: expected a scalar body")
        else pure identity)
      else faqFold reverse (fun acc e => do
        if ← passes e then faqCombine red acc (← term e) else pure acc) ranges first identity)
      (if ranges.isEmpty then (do
        if ← passes second then
          match ← term second with
          | .num x => pure (.num x)
          | .inf neg => pure (.inf neg)
          | _ => throw (.typeError "faq: expected a scalar body")
        else pure identity)
      else faqFold reverse (fun acc e => do
        if ← passes e then faqCombine red acc (← term e) else pure acc) ranges second identity) := by
    intro identity
    split
    · refine (filters first second agree at_).bind fun admitted _ => ?_
      cases admitted with
      | false => exact Carries.refl _
      | true => exact (terms first second agree at_).bind fun _ _ => Carries.refl _
    · refine faqFold_carries (fun acc first second agree at_ => ?_) reverse ranges bounds _ _ _ agree at_
      refine (filters first second agree at_).bind fun admitted _ => ?_
      cases admitted with
      | false => exact Carries.refl _
      | true => exact (terms first second agree at_).bind fun _ _ => Carries.refl _
  cases empty : ranges.isEmpty <;> simp only [empty, Bool.false_eq_true, ite_false, ite_true] at folded ⊢
  · split
    · intro _ h; cases h
    · exact Carries.same folded
  · split <;> exact Carries.same folded

/-- A defining `faq` has the same value at a cell where a member is bound to more. -/
theorem evalCell_carries {swept symbols : List String} {axis : Nat} {extents : List Nat} {cell : List Int}
    (decodes : ∀ i ∈ cell, Lits.toInt? (Lits.ofDec i 0 : α) = some i) (nonempty : symbols ≠ [])
    (nodup : symbols.Nodup) {rhs : Ast} {ranges : Ranges} (defining : Defining swept symbols axis rhs ranges)
    (inBox : InBox extents cell) {first second : Env α} (agree : Agree swept axis cell first second)
    (frameFirst : FrameIn symbols extents ranges first)
    (frameSecond : FrameIn symbols extents ranges second) :
    Carries ((evalCell rhs first).run (cell.map fun i => (i - 1).toNat))
      ((evalCell rhs second).run (cell.map fun i => (i - 1).toNat)) := by
  obtain ⟨resolved, found, frameFirst⟩ := frameFirst
  obtain ⟨resolved', found', frameSecond⟩ := frameSecond
  rw [found] at found'
  cases found'
  have length : symbols.length = cell.length := by rw [frameFirst.length_eq, inBox.length_eq]
  have agreeCell := bindSymbols_agree symbols cell agree
  have atCell := bindSymbols_atCell symbols cell first nodup length
  have shared (bounds : ReadableRanges swept symbols axis ranges) (red : String) (body : Ast)
      (filter : Option Ast) (isReverse : List String → List String → Bool)
      (passes : Env α → Except EvalError Bool)
      (filters : ∀ first second : Env α, Agree swept axis cell first second → AtCell symbols cell first →
        Carries (passes first) (passes second)) (term : Readable swept symbols axis body) :
      Carries (do
          let ranges ← checkedFaqRanges (symbols.map .symbol) ranges.raggedUses (← faqRanges ranges) body filter first
          evalFaq (symbols.map .symbol) red ranges isReverse passes (eval body) first
            (some (cell.map fun i => (i - 1).toNat)) [])
        (do
          let ranges ← checkedFaqRanges (symbols.map .symbol) ranges.raggedUses (← faqRanges ranges) body filter second
          evalFaq (symbols.map .symbol) red ranges isReverse passes (eval body) second
            (some (cell.map fun i => (i - 1).toNat)) []) := by
    rw [found, bounds.raggedUses]
    obtain ⟨same, implicits⟩ :=
      checkedFaqRanges_agree (symbols := symbols) agree (symbols.map .symbol) resolved body filter
    refine (Carries.refl _).bind fun _ resolvedOk => ?_
    cases resolvedOk
    rw [← same]
    refine (Carries.refl _).bind fun all checked => ?_
    obtain ⟨implicit, rfl, implicitCarries⟩ := implicits all checked
    have frame {env : Env α} (h : FrameResolves symbols extents resolved env) :
        FrameResolves symbols extents (resolved ++ implicit) env :=
      h.imp fun _ _ ⟨bounds, lookup, value⟩ => ⟨bounds, lookup_append lookup, value⟩
    rw [evalFaq_cell nonempty red _ isReverse passes (eval body) (frame frameFirst) inBox,
      evalFaq_cell nonempty red _ isReverse passes (eval body) (frame frameSecond) inBox]
    refine foldCell_carries red _ _ (fun r member => ?_) rfl filters
      (fun _ _ agree at_ => eval_carries decodes term agree at_) agreeCell atCell
    have member := List.mem_filter.mp (List.mem_mergeSort.mp member)
    refine ⟨by simpa using member.2, ?_⟩
    rcases List.mem_append.mp member.1 with member | member
    · exact faqRanges_carries decodes bounds found r member
    · exact implicitCarries r member
  cases defining with
  | faq red _ body args bounds term =>
    simp only [evalCell]
    have := shared bounds red body none (fun _ _ => false) (fun _ => pure true)
      (fun _ _ _ _ => Carries.refl _) term
    simpa only [bounds.raggedUses] using this
  | faqWhere red _ filter body args bounds condition term =>
    simp only [evalCell]
    have := shared bounds red body (some filter) (fun outputs contracted => reverseFaqWindow outputs contracted (some filter))
      (fun e => do return truthy (← asNum (← eval filter e)))
      (fun _ _ agree at_ => (eval_carries decodes condition agree at_).bind fun _ _ => Carries.refl _) term
    simpa only [bounds.raggedUses] using this

private theorem faqRanges_names : ∀ {ranges : Ranges} {resolved : List (FaqRange α)},
    faqRanges ranges = .ok resolved → resolved.map Prod.fst = ranges.names
  | .nil, _, ok => by rw [faqRanges] at ok; cases ok; rfl
  | .cons k [lo, hi] rest, _, ok | .cons k [lo, step, hi] rest, _, ok | .fromSet k set rest, _, ok
  | .fromRagged k set parents rest, _, ok => by
    rw [faqRanges] at ok
    obtain ⟨others, tail, ok⟩ := bind_ok ok
    cases ok
    simp [Ranges.names, faqRanges_names tail]
  | .cons k [] rest, _, ok | .cons k [_] rest, _, ok | .cons k (_ :: _ :: _ :: _ :: _) rest, _, ok => by
    rw [faqRanges] at ok
    · cases ok
    all_goals simp

/-- A `faq` cell that contracts nothing has no value when its body has none. -/
theorem evalCell_fails {symbols : List String} (nonempty : symbols ≠ []) {extents : List Nat} {cell : List Int}
    (inBox : InBox extents cell) {ranges : Ranges} (unragged : ranges.raggedUses = []) {env : Env α}
    (frame : FrameIn symbols extents ranges env) {red : String} {body : Ast} {args : List Ast}
    (declared : ∀ s ∈ ranges.names, s ∈ symbols) (implied : ∀ s ∈ implicitFaqAxes env body, s.1 ∈ symbols)
    (fails : ∀ v, eval body (bindSymbols symbols cell env) ≠ .ok v) :
    ∀ v, (evalCell (.faq (symbols.map .symbol) red ranges body args) env).run
      (cell.map fun i => (i - 1).toNat) ≠ .ok v := by
  intro v ok
  simp only [evalCell, unragged] at ok
  obtain ⟨resolved, found, ok⟩ := bind_ok ok
  obtain ⟨all, checked, ok⟩ := bind_ok ok
  obtain ⟨resolved', found', frame⟩ := frame
  rw [found] at found'
  cases found'
  obtain ⟨declaredAll, declaredOk, checked⟩ := bind_ok checked
  obtain ⟨_, _, checked⟩ := bind_ok checked
  cases checked
  obtain ⟨implicit, produced, declaredOk⟩ := bind_ok declaredOk
  cases declaredOk
  have uncontracted : ((resolved ++ implicit).filter fun r => !symbols.contains r.1) = [] := by
    rw [List.filter_eq_nil_iff]
    intro r member
    suffices r.1 ∈ symbols by simpa using this
    rcases List.mem_append.mp member with member | member
    · exact declared _ (faqRanges_names found ▸ List.mem_map_of_mem member)
    · obtain ⟨name, read, value⟩ := filterMapM_mem produced r member
      simp only at value
      split at value
      · cases value
      · obtain ⟨_, _, value⟩ := bind_ok value
        have value := Except.ok.inj value
        simp only [Option.map_eq_some_iff] at value
        obtain ⟨_, _, rfl⟩ := value
        simp only [Option.map_none, Option.getD_none, List.append_nil, List.mem_eraseDups] at read
        obtain ⟨axis, inBody, rfl⟩ := List.mem_map.mp read
        exact implied axis inBody
  have frame : FrameResolves symbols extents (resolved ++ implicit) env :=
    frame.imp fun _ _ ⟨bounds, lookup, value⟩ => ⟨bounds, lookup_append lookup, value⟩
  rw [evalFaq_cell nonempty red _ _ _ (eval body) frame inBox] at ok
  simp only [uncontracted, List.mergeSort_nil, foldCell, List.isEmpty_nil, ite_true] at ok
  have body_ok : ∃ w, eval body (bindSymbols symbols cell env) = .ok w := by
    split at ok
    all_goals
      obtain ⟨_, _, ok⟩ := bind_ok ok
      obtain ⟨_, admitted, ok⟩ := bind_ok ok
      cases admitted
      simp only [ite_true] at ok
      obtain ⟨w, value, _⟩ := bind_ok ok
      exact ⟨w, value⟩
  obtain ⟨w, value⟩ := body_ok
  exact fails w value

end Fragment

end Esm.Expr.Recurrence
