import Esm.Expr.Recurrence.AffineSound
import Esm.Expr.Recurrence.Admission
import Esm.Expr.Recurrence.SweepSound

/-!
# Reads of the array being swept

A read the *Admitted lag* table proves strictly earlier finds its cell published
whenever that cell is on the axis. A read of an unavailable cell is an error of
every expression that evaluates it, of the cell, and of the run.
-/

namespace Esm.Expr.Recurrence

open Esm.Closed

/-! ## Proven lags -/

private theorem mapM_some {ε : Type} {reject : Except ε Lag} (never : ∀ lag, reject ≠ .ok lag) :
    ∀ {items : List (Option Lag)} {lags : List Lag},
      (items.mapM fun | some lag => pure lag | none => reject) = .ok lags → items = lags.map some
  | [], _, h => by cases h; rfl
  | item :: rest, _, h => by
    rw [List.mapM_cons] at h
    obtain ⟨lag, head, h⟩ := bind_ok h
    obtain ⟨lags, tail, h⟩ := bind_ok h
    cases h
    cases item with
    | none => exact absurd head (never lag)
    | some _ => cases head; rw [mapM_some never tail]; rfl

/-- What an admitted read with a proven lag says of its index arguments. -/
private theorem admitRead_earlier {d : Definition} {cell : Cell} {r : Read} {target : String} {axis : Nat}
    {most : Int} (admitted : admitRead d cell r = .ok ⟨target, some (axis, .earlier most)⟩) :
    target = r.target ∧ r.args.length = cell.frame.symbols.length ∧ ∃ lags : List Lag,
      readLags cell r = lags.map some ∧ lags[axis]? = some (.earlier most) ∧
        ∀ (j : Nat) lag, j ≠ axis → lags[j]? = some lag → lag = .same := by
  unfold admitRead at admitted
  simp only at admitted
  split at admitted
  case isFalse => cases admitted
  split at admitted
  case isFalse => cases admitted
  rename_i arity
  obtain ⟨lags, found, admitted⟩ := bind_ok admitted
  have lagsEq := mapM_some (fun lag h => by cases h) found
  split at admitted
  · cases admitted
  · split at admitted
    · split at admitted
      · cases admitted
      · cases admitted
    · rename_i lag axis' only
      have shape : target = r.target ∧ axis' = axis ∧ lag = .earlier most := by
        split at admitted
        · split at admitted
          · cases admitted
          · cases admitted; exact ⟨rfl, rfl, rfl⟩
        · cases admitted; exact ⟨rfl, rfl, rfl⟩
      obtain ⟨rfl, rfl, rfl⟩ := shape
      refine ⟨rfl, arity, lags, lagsEq, ?_, fun j lag off at_ => ?_⟩
      · have member : ((Lag.earlier most, axis') : Lag × Nat) ∈ lags.zipIdx.filter fun (lag, _) => !lag.isSame := by
          rw [only]; simp
        exact List.mem_zipIdx_iff_getElem?.mp (List.mem_filter.mp member).1
      · by_contra notSame
        have member : (lag, j) ∈ lags.zipIdx.filter fun (lag, _) => !lag.isSame :=
          List.mem_filter.mpr ⟨List.mem_zipIdx_iff_getElem?.mpr at_, by cases lag <;> simp_all [Lag.isSame]⟩
        rw [only] at member
        have := (Prod.mk.inj (List.mem_singleton.mp member)).2
        exact off this
    · cases admitted

/-- The bounds of the index symbols in scope at a read are true of `env`. -/
def ScopeInRange (cell : Cell) (r : Read) (env : Env Num) : Prop :=
  InRange (fun s => ((r.scope ++ cell.scope).lookup s).join) (realValue env)

private theorem gather_integers {args : List Ast} {env : Env Num} {position : List Int}
    (length : position.length = args.length) (each : ∀ (j : Nat) arg (i : Int), args[j]? = some arg →
      position[j]? = some i → eval arg env = .ok (.num (.fin i))) :
    ∃ values, evalList args env = .ok values ∧ gatherSubscripts values = .ok position := by
  induction args generalizing position with
  | nil =>
    obtain rfl : position = [] := by simpa using length
    exact ⟨[], by simp [evalList], rfl⟩
  | cons arg args ih =>
    cases position with
    | nil => cases length
    | cons i position =>
      obtain ⟨values, evaluated, gathered⟩ := ih (position := position) (by simpa using length)
        fun j arg i at_ at' => each (j + 1) arg i (by simpa using at_) (by simpa using at')
      refine ⟨.num (.fin i) :: values, ?_, ?_⟩
      · simp [evalList, each 0 arg i (by simp) (by simp), evaluated, bind, Except.bind, pure, Except.pure]
      · unfold gatherSubscripts at gathered ⊢
        rw [List.mapM_cons, gathered]
        simp [asNum, asInt, Lits.toInt?, bind, Except.bind, pure, Except.pure]

/-- **A proven lag names an earlier cell of the same line.** When the table
admits a read with a proven lag of at most `most`, then at every cell, and for
every binding of the inner symbols within their ranges, the subscripts evaluate
to the cell itself moved back along the axis by an integer from 1 to `most`. -/
theorem provenEarlier_position {d : Definition} {cell : Cell} {r : Read} {target : String} {axis : Nat}
    {most : Int} (admitted : admitRead d cell r = .ok ⟨target, some (axis, .earlier most)⟩) {env : Env Num}
    {position : List Int} (atCell : AtCell cell.frame.symbols position env)
    (written : ∀ a ∈ r.args, IndexArithmetic env a) (inRange : ScopeInRange cell r env) :
    ∃ values read t lag, evalList r.args env = .ok values ∧ gatherSubscripts values = .ok read ∧
      SamePencil axis position read ∧ position[axis]? = some t ∧ read[axis]? = some (t - lag) ∧
        1 ≤ lag ∧ lag ≤ most := by
  obtain ⟨_, arity, lags, lagsEq, onAxis, offAxis⟩ := admitRead_earlier admitted
  -- each index argument, with the lag its row of the table describes
  have each : ∀ (j : Nat) lag, lags[j]? = some lag → ∃ arg i, r.args[j]? = some arg ∧ position[j]? = some i ∧
      ∃ v : ℝ, eval arg env = .ok (.num (.fin v)) ∧ lag.Holds (i - v) ∧
        (lag ≠ .unproven none → ∃ n : ℤ, (i : ℝ) - v = n) := by
    intro j lag at_
    have row : (readLags cell r)[j]? = some (some lag) := by rw [lagsEq]; simp [at_]
    simp only [readLags, List.getElem?_map, Option.map_eq_some_iff] at row
    obtain ⟨⟨symbol, arg⟩, pair, row⟩ := row
    obtain ⟨atSymbol, atArg⟩ := List.getElem?_zip_eq_some.mp pair
    simp only at row
    split at row
    · cases row
    · obtain ⟨i, coordinate, bound⟩ := atCell.2 j symbol atSymbol
      obtain ⟨v, value, holds, whole⟩ := lag_sound (written arg (List.mem_of_getElem? atArg)) inRange row
      have frame : realValue env symbol = i := by simp [realValue, bound, Lits.ofDec]
      rw [frame] at holds whole
      exact ⟨arg, i, atArg, coordinate, v, value, holds, whole⟩
  obtain ⟨axisArg, t, atAxisArg, atT, v, axisValue, bounds, whole⟩ := each axis _ onAxis
  obtain ⟨lag, lagEq⟩ := whole (by simp)
  rw [lagEq] at bounds
  have low : 1 ≤ lag := by exact_mod_cast bounds.1
  have high : lag ≤ most := by exact_mod_cast bounds.2
  have lengthLags : lags.length = position.length := by
    have := congrArg List.length lagsEq
    simp only [readLags, List.length_map, List.length_zip, arity, Nat.min_self] at this
    rw [← this, atCell.1]
  have small : axis < position.length := (List.getElem?_eq_some_iff.mp atT).1
  have read : ∃ values, evalList r.args env = .ok values ∧
      gatherSubscripts values = .ok (position.set axis (t - lag)) := by
    refine gather_integers (by rw [List.length_set, ← atCell.1, arity]) fun j arg i atArg at_ => ?_
    have inside : j < lags.length := by
      have := (List.getElem?_eq_some_iff.mp at_).1
      rw [List.length_set] at this
      omega
    obtain ⟨arg', i', atArg', at', v', value, holds, _⟩ := each j _ (List.getElem?_eq_getElem inside)
    rw [atArg] at atArg'
    cases atArg'
    by_cases eq : j = axis
    · subst eq
      rw [atArg] at atAxisArg
      cases atAxisArg
      rw [List.getElem?_set_self small] at at_
      cases at_
      have : v = ((t - lag : ℤ) : ℝ) := by push_cast; linarith
      rw [axisValue, this]
    · have same := offAxis j _ eq (List.getElem?_eq_getElem inside)
      rw [same] at holds
      rw [List.getElem?_set_ne (Ne.symm eq), at'] at at_
      cases at_
      have : v' = i := by simp only [Lag.Holds] at holds; linarith
      rw [value, this]
  obtain ⟨values, evaluated, gathered⟩ := read
  refine ⟨values, _, t, lag, evaluated, gathered, ⟨by simp, fun j off => ?_⟩, atT, ?_, low, high⟩
  · exact List.getElem?_set_ne (Ne.symm off)
  · exact List.getElem?_set_self small

/-- **A read with a proven lag never faults in range.** While a member's array is
being swept and every cell of the earlier slices is published, an admitted read
with a proven lag evaluates to the published cell whenever that cell is on the
axis (its coordinate there is at least 1). -/
theorem provenEarlier_never_faults {d : Definition} {cell : Cell} {r : Read} {target : String} {axis : Nat}
    {most : Int} (admitted : admitRead d cell r = .ok ⟨target, some (axis, .earlier most)⟩) {env : Env Num}
    {extents : List Nat} {position : List Int} (atCell : AtCell cell.frame.symbols position env)
    (written : ∀ a ∈ r.args, IndexArithmetic env a) (inRange : ScopeInRange cell r env)
    (inBox : InBox extents position) {read : List Int → Option (Val Num)}
    (swept : env.lookup target = some (.sweep extents read))
    (published : ∀ q s t, InBox extents q → q[axis]? = some s → position[axis]? = some t → s < t →
      ∃ c, read q = some c) :
    ∃ q s, q[axis]? = some s ∧ SamePencil axis position q ∧ (1 ≤ s →
      ∃ c, read q = some c ∧ eval (.node "index" (.var r.target :: r.args)) env = .ok c) := by
  obtain ⟨rfl, _⟩ := admitRead_earlier admitted
  obtain ⟨values, q, t, lag, evaluated, gathered, pencil, atT, atQ, low, _⟩ :=
    provenEarlier_position admitted atCell written inRange
  refine ⟨q, t - lag, atQ, pencil, fun onAxis => ?_⟩
  have inside : InBox extents q := by
    refine List.forall₂_iff_get.mpr ⟨by rw [pencil.1, inBox.length_eq], fun j hq he => ?_⟩
    have bound := (List.forall₂_iff_get.mp inBox).2 j (by rw [← pencil.1]; exact hq) he
    simp only [List.get_eq_getElem] at bound ⊢
    by_cases eq : j = axis
    · subst eq
      rw [List.getElem?_eq_getElem hq] at atQ
      rw [List.getElem?_eq_getElem (by rw [← pencil.1]; exact hq)] at atT
      have := Option.some.inj atQ
      have := Option.some.inj atT
      omega
    · have same := pencil.2 j eq
      rw [List.getElem?_eq_getElem hq, List.getElem?_eq_getElem (by rw [← pencil.1]; exact hq)] at same
      rw [Option.some.inj same]
      exact bound
  obtain ⟨c, found⟩ := published q _ t inside atQ atT (by omega)
  refine ⟨c, found, ?_⟩
  have name : Op.ofString "index" = .strict .index := rfl
  simp only [eval, name, ite_true, evalIndex, isElementwiseGatherBase, Bool.false_eq_true, ite_false,
    zeroGhostRead, computedGatherBase, Bool.false_and, swept, evaluated]
  change (gatherSubscripts values >>= readSweep extents read) = _
  rw [gathered]
  change readSweep extents read q = _
  simp [readSweep, inside.length_eq, found]

section Faults

variable {α : Type} [Scalar α] [Lits α] [Elem α]

omit [Scalar α] [Lits α] [Elem α] in
/-- In the sweep, the earlier slices are published when a cell is computed. -/
theorem sweep_published {extents : List Nat} {axis members : Nat} (inside : axis < extents.length)
    {value : Store (Val α) → Position → Except EvalError (Val α)} {before rest : List Position} {p : Position}
    (split : sweepOrder extents axis members = before ++ p :: rest) {cells : Store (Val α)}
    (reached : sweep value before Store.empty = .ok cells) :
    ∀ q, InBox extents q.1 → q.2 < members → Earlier axis q p → ∃ c, cells q = some c := by
  intro q inBox small earlier
  have admissible := sweepOrder_sliceBySlice (members := members) inside
  have flat (l : List Position) : (l.map ([·])).flatten = l := by rw [← List.flatMap_def, List.flatMap_singleton']
  have early := admissible.ordered (before.map ([·])) [p] (rest.map ([·])) (by simp [split]) p (by simp) q
    ((admissible.complete q).mpr ⟨inBox, small⟩) earlier
  rw [flat] at early
  have nodup : before.Nodup := by
    have := sweepOrder_nodup (members := members) inside
    rw [split, List.nodup_append] at this
    exact this.1
  rw [sweep_eq_batches] at reached
  obtain ⟨front, back, splitBefore⟩ := List.append_of_mem early
  obtain ⟨v, stored, _⟩ := ((sweepBatches_ok_iff _ _ _ _ (by rwa [flat])).mp reached).2
    (front.map ([·])) [q] (back.map ([·])) (by simp [splitBefore]) q (by simp)
  exact ⟨v, stored⟩

/-! ## Unavailable reads -/

/-- Evaluating the first expression in its environment evaluates the second in
its own: every operand of an operator on evaluated operands, every subscript of
a gather from a name, the condition and the taken branch of an `ifelse`, and
every term of a scalar fold over a dense range. -/
inductive Evaluates : Ast → Env α → Ast → Env α → Prop
  | self (e : Ast) (env : Env α) : Evaluates e env e env
  | operand {op : String} {o : StrictOp} {args : List Ast} {a e : Ast} {env env' : Env α}
      (name : Op.ofString op = .strict o) (notIndex : o ≠ .index) (member : a ∈ args)
      (inner : Evaluates a env e env') : Evaluates (.node op args) env e env'
  | subscript {name : String} {args : List Ast} {a e : Ast} {env env' : Env α} (member : a ∈ args)
      (inner : Evaluates a env e env') : Evaluates (.node "index" (.var name :: args)) env e env'
  | condition {c a b e : Ast} {env env' : Env α} (inner : Evaluates c env e env') :
      Evaluates (.node "ifelse" [c, a, b]) env e env'
  | yes {c a b e : Ast} {env env' : Env α} {v : α} (taken : eval c env = .ok (.num v)) (true_ : truthy v = true)
      (inner : Evaluates a env e env') : Evaluates (.node "ifelse" [c, a, b]) env e env'
  | no {c a b e : Ast} {env env' : Env α} {v : α} (taken : eval c env = .ok (.num v)) (false_ : truthy v = false)
      (inner : Evaluates b env e env') : Evaluates (.node "ifelse" [c, a, b]) env e env'
  | term {red k : String} {lo hi body e : Ast} {args : List Ast} {env env' : Env α} {l h : α} {a b j : Int}
      (reduction : red ∈ ["+", "*", "min", "max"]) (low : eval lo env = .ok (.num l))
      (high : eval hi env = .ok (.num h)) (first : Lits.toInt? l = some a) (last : Lits.toInt? h = some b)
      (visited : j ∈ indices a b) (inner : Evaluates body ((k, .num (Lits.ofDec j 0)) :: env) e env') :
      Evaluates (.faq [] red (.cons k [lo, hi] .nil) body args) env e env'

/-- No value. -/
def Fails {ε β : Type} (x : Except ε β) : Prop := ∀ v, x ≠ .ok v

private theorem Fails.first {ε β γ : Type} {x : Except ε β} {f : β → Except ε γ} (h : Fails x) :
    Fails (x >>= f) := fun _ ok => by
  obtain ⟨a, found, _⟩ := bind_ok ok
  exact h a found

private theorem Fails.next {ε β γ : Type} {x : Except ε β} {f : β → Except ε γ} (h : ∀ a, x = .ok a → Fails (f a)) :
    Fails (x >>= f) := fun v ok => by
  obtain ⟨a, found, rest⟩ := bind_ok ok
  exact h a found v rest

private theorem foldlM_fails {ε β δ : Type} {f : β → δ → Except ε β} {bad : δ} (h : ∀ acc, Fails (f acc bad)) :
    ∀ (items : List δ), bad ∈ items → ∀ acc, Fails (items.foldlM f acc)
  | [], member, _ => by cases member
  | i :: rest, member, acc => by
    rw [List.foldlM_cons]
    rcases List.mem_cons.mp member with rfl | member
    · exact (h acc).first
    · exact Fails.next fun a _ => foldlM_fails h rest member a

private theorem evalList_fails {env : Env α} {bad : Ast} (h : Fails (eval bad env)) :
    ∀ (args : List Ast), bad ∈ args → Fails (evalList args env)
  | [], member => by cases member
  | a :: rest, member => by
    simp only [evalList]
    rcases List.mem_cons.mp member with rfl | member
    · exact h.first
    · exact Fails.next fun _ _ => (evalList_fails h rest member).first

omit [Elem α] in
private theorem foldRed_fails {red : String} {js : List Int} {term : Int → Except EvalError (Val α)} {j : Int}
    (member : j ∈ js) (h : Fails (term j)) : Fails (foldRed red js term) := by
  unfold foldRed
  split
  · refine Fails.first (foldlM_fails (fun _ => ?_) js member _)
    exact h.first
  split
  · refine foldlM_fails (fun _ => ?_) js member _
    exact h.first
  split
  · cases js with
    | nil => cases member
    | cons i js =>
      rcases List.mem_cons.mp member with rfl | member
      · exact h.first
      · refine Fails.next fun _ _ => Fails.next fun _ _ => Fails.first (foldlM_fails (fun _ => ?_) js member _)
        exact h.first
  split
  · cases js with
    | nil => cases member
    | cons i js =>
      rcases List.mem_cons.mp member with rfl | member
      · exact h.first
      · refine Fails.next fun _ _ => Fails.next fun _ _ => Fails.first (foldlM_fails (fun _ => ?_) js member _)
        exact h.first
  · intro _ h; cases h

/-- An expression that evaluates a failing one fails. -/
theorem Evaluates.fails {e inner : Ast} {env env' : Env α} (h : Evaluates e env inner env')
    (failing : Fails (eval inner env')) : Fails (eval e env) := by
  induction h with
  | self => exact failing
  | operand name notIndex member _ ih =>
    simp only [eval, name, notIndex, ite_false]
    exact (evalList_fails (ih failing) _ member).first
  | subscript member _ ih =>
    have name : Op.ofString "index" = .strict .index := rfl
    simp only [eval, name, ite_true, evalIndex, isElementwiseGatherBase, Bool.false_eq_true, ite_false]
    exact Fails.next fun _ _ => (evalList_fails (ih failing) _ member).first
  | condition _ ih =>
    have name : Op.ofString "ifelse" = .ifelse := rfl
    simp only [eval, name, evalIfelse]
    exact (ih failing).first
  | yes taken true_ _ ih =>
    have name : Op.ofString "ifelse" = .ifelse := rfl
    simp only [eval, name, evalIfelse, taken]
    refine Fails.next fun _ h => ?_
    cases h
    refine Fails.next fun _ h => ?_
    cases h
    simp only [true_, ite_true]
    exact ih failing
  | no taken false_ _ ih =>
    have name : Op.ofString "ifelse" = .ifelse := rfl
    simp only [eval, name, evalIfelse, taken]
    refine Fails.next fun _ h => ?_
    cases h
    refine Fails.next fun _ h => ?_
    cases h
    simp only [false_, Bool.false_eq_true, ite_false]
    exact ih failing
  | @term red k lo hi body _ args _ _ l h a b j reduction low high first last visited _ ih =>
    rw [eval_fold red k lo hi body args reduction, low, high]
    refine Fails.next fun _ h => ?_
    cases h
    refine Fails.next fun _ h => ?_
    cases h
    refine Fails.next fun _ h => ?_
    simp only [asInt, first] at h
    cases h
    refine Fails.next fun _ h => ?_
    cases h
    refine Fails.next fun _ h => ?_
    cases h
    refine Fails.next fun _ h => ?_
    simp only [asInt, last] at h
    cases h
    exact foldRed_fails visited (ih failing)

/-- **An unavailable read is the fault.** A complete read of a cell the sweep has
not published, or that is outside the array, is `recurUnavailable`: never a
number, a zero ghost or a NaN. -/
theorem unavailable_read {name : String} {args : List Ast} {env : Env α} {dims : List Nat}
    {read : List Int → Option (Val α)} (swept : env.lookup name = some (.sweep dims read))
    {values : List (Val α)} {position : List Int} (evaluated : evalList args env = .ok values)
    (gathered : gatherSubscripts values = .ok position) (rank : position.length = dims.length)
    (missing : read position = none) :
    eval (.node "index" (.var name :: args)) env = .error .recurUnavailable := by
  have op : Op.ofString "index" = .strict .index := rfl
  simp only [eval, op, ite_true, evalIndex, isElementwiseGatherBase, Bool.false_eq_true, ite_false,
    zeroGhostRead, computedGatherBase, Bool.false_and, swept, evaluated]
  change (gatherSubscripts values >>= readSweep dims read) = _
  rw [gathered]
  change readSweep dims read position = _
  simp [readSweep, rank, missing]

variable {symbols : List String} {extents : List Nat} {axis : Nat} {members : List (String × Ast)} {env : Env α}

/-- **A faulting read never leaves the run with a value.** Suppose the sweep
reaches a cell, and that cell's `faq`, which contracts no range outside the
frame, evaluates an expression that fails with the cells published so far. Then
the run has no result, whatever surrounds the read. -/
theorem fault_fails_run (h : Covered symbols extents axis members env) {before rest : List Position}
    {p : Position} (split : sweepOrder extents axis members.length = before ++ p :: rest)
    {cells : Store (Val α)} (reached : sweep (cellValue extents members env) before Store.empty = .ok cells)
    {name red : String} {ranges : Ranges} {body : Ast} {args : List Ast}
    (at_ : members[p.2]? = some (name, .faq (symbols.map .symbol) red ranges body args))
    (declared : ∀ s ∈ ranges.names, s ∈ symbols)
    (implied : ∀ s ∈ implicitFaqAxes (memberBindings extents (members.map Prod.fst) cells ++ env) body, s.1 ∈ symbols)
    {e : Ast} {env' : Env α}
    (evaluates : Evaluates body
      (bindSymbols symbols p.1 (memberBindings extents (members.map Prod.fst) cells ++ env)) e env')
    (fault : Fails (eval e env')) : Fails (evaluate extents axis members env) := by
  have scheduled : p ∈ sweepOrder extents axis members.length := by rw [split]; simp
  have inBox := ((mem_sweepOrder h.axisInside).mp scheduled).1
  have failed : Fails (cellValue extents members env cells p) := by
    rw [show cellValue extents members env cells p = _ from cellValue_eq at_]
    exact h.cell_fails inBox at_ declared implied (evaluates.fails fault)
  cases value : cellValue extents members env cells p with
  | ok v => exact absurd value (failed v)
  | error error =>
    have := sweep_fault split reached value
    unfold evaluate
    rw [show (fun _ => none : Store (Val α)) = Store.empty from rfl, this]
    intro _ h
    cases h

end Faults

/-! ## The canonical example -/

/-- The defining `faq` of §4.3.1.1: `s[1] = 1`, `s[k] = 2 · s[k − 1]`. -/
def doubling : Ast :=
  .faq [.symbol "k"] "+" (.fromSet "k" "steps" .nil)
    (.node "ifelse" [.node "<=" [.var "k", .num 1 0], .num 1 0,
      .node "*" [.node "index" [.var "s", .node "-" [.var "k", .num 1 0]], .num 2 0]]) []

/-- The theorems of this development apply to it, over an axis of any length. -/
theorem doubling_covered (n : Nat) :
    Covered ["k"] [n] 0 [("s", doubling)] ([(setKey "steps", .num (.fin n))] : Env Num) where
  distinct := by simp
  frame := by simp
  axisInside := by simp
  defining := by
    have key : setKey "steps" ∉ ["s"] := by decide +kernel
    intro member inMembers
    obtain rfl := List.mem_singleton.mp inMembers
    refine ⟨.fromSet "k" "steps" .nil, .faq "+" _ _ [] (.fromSet _ _ _ key .nil) ?_, fun env' same => ?_⟩
    · have k : Readable ["s"] ["k"] 0 (.var "k") := .var _ (by decide)
      refine .ifelse _ _ _ (.strict "<=" .le _ rfl (by decide) ?_) (.num _ _)
        (.strict "*" .mul _ rfl (by decide) ?_)
      · simpa using ⟨k, .num _ _⟩
      · simp only [List.mem_cons, List.not_mem_nil, or_false, forall_eq_or_imp, forall_eq]
        refine ⟨.gather _ _ ?_ fun _ j s off at_ => ?_, .num _ _⟩
        · simp only [List.mem_cons, List.not_mem_nil, or_false, forall_eq]
          exact .strict "-" .sub _ rfl (by decide) (by simpa using ⟨k, .num _ _⟩)
        · obtain ⟨j, rfl⟩ := Nat.exists_eq_succ_of_ne_zero off
          simp at at_
    · refine ⟨[("k", fun env => do return indices 1 (← setSize "steps" env))], by rw [faqRanges, faqRanges]; rfl,
        .cons ⟨_, by simp; rfl, ?_⟩ .nil⟩
      have size : env'.lookup (setKey "steps") = some (.num (.fin n)) := by
        rw [same _ (by simpa using key)]
        simp
      simp only [setSize, size, asInt, Lits.toInt?]
      simp
  coordinates := fun _ _ i _ _ => by simp [Lits.ofDec, Lits.toInt?]

end Esm.Expr.Recurrence
