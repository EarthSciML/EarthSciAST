import Mathlib.Algebra.BigOperators.Group.List.Basic
import Mathlib.Algebra.Ring.Defs
import Std.Data.HashMap.Lemmas
import Std.Data.HashSet.Lemmas

/-! A `couple` connector equation applied to a flattened equation list
(esm-spec §10.3, esm-libraries-spec §4.7.2), generic in the equation head and
in the right-hand-side terms.

An equation is a head (its left-hand side, plus whatever the caller keeps
beside it) and its contribution list: the right-hand side is the sum of the
contributions (esm-libraries-spec §4.7.5, "Per-term provenance"). The flatten
adapter (`Adapter/Flatten.lean`, `coupleOps`) runs this code with JSON terms.

* `additive` appends a contribution to the target's tendency.
* `multiplicative` collapses the target's tendency into one contribution, the
  old right-hand side times the expression.
* Both require a tendency, the LAST equation whose head is `D(target)`: without
  one they are `couple_additive_no_tendency` and
  `couple_multiplicative_no_tendency` (the rulings on Q-140).
* `replacement` replaces the algebraic value of an unknown with no tendency:
  the LAST equation whose head is the bare `target` takes the expression as its
  only contribution, or a new equation `target ~ expression` is placed when
  there is none. Any other target is `couple_replacement_not_algebraic` (the
  ruling on Q-141). -/

namespace Esm.Coupling.Couple

/-- An equation: a head and its contribution list. -/
structure Equation (H T : Type) where
  head : H
  terms : List T

/-- The three connector transforms: `additive` adds the expression to the tendency
of the target, `multiplicative` multiplies the tendency by it, and `replacement`
makes it the algebraic value of the target. -/
inductive Transform where
  | additive
  | multiplicative
  | replacement
  deriving DecidableEq, Repr

/-- Why a connector equation is refused. Each constructor is one error code, and
the error names the target. -/
inductive Failure where
  /-- `couple_additive_no_tendency`. -/
  | additiveNoTendency
  /-- `couple_multiplicative_no_tendency`. -/
  | multiplicativeNoTendency
  /-- `couple_replacement_not_algebraic`. -/
  | replacementNotAlgebraic
  deriving DecidableEq, Repr

/-- The placement law: the new equation goes somewhere in the list, and the
rest keep their order. -/
def Inserts {H T : Type} (place : Equation H T → List (Equation H T) → List (Equation H T)) : Prop :=
  ∀ e eqs, ∃ before after, before ++ after = eqs ∧ place e eqs = before ++ e :: after

/-- The operators whose left-hand side says what its equation determines: a
tendency `D(…)`, an initial condition `ic(…)`, an element `index(…)` and a `faq`
definition. An equation is **implicit** when its left-hand side is neither a bare
name nor one of these, such as `0 ~ f(x)` or `g(x) ~ h(x)`. Which unknown an
implicit equation determines cannot be read from its syntax. -/
def explicitHeads : List String := ["D", "ic", "index", "faq"]

/-- What the adapter supplies, with the laws its operations satisfy. -/
structure Ops (H T : Type) where
  /-- `some x` iff the head's left-hand side is `D(x)`. -/
  tendencyOf : H → Option String
  /-- `some x` iff the head's left-hand side is the bare variable `x`. -/
  definitionOf : H → Option String
  /-- Whether a name is a declared unknown (a state or an observed). -/
  isUnknown : String → Bool
  /-- The collapsed contribution `(Σ terms) · m` of a multiplicative connector. -/
  scale : List T → T → T
  /-- The head of a new definition `target ~ …`. -/
  newDefinition : String → H
  /-- Where a new equation goes. -/
  place : Equation H T → List (Equation H T) → List (Equation H T)
  /-- Names mentioned anywhere on either side of an implicit equation
  (`explicitHeads`, Q-148).
  Tendencies and bare definitions are filtered by `Ops.implicitNames`. -/
  implicitReads : Equation H T → List String
  /-- A definition head is never a tendency head. -/
  definition_not_tendency : ∀ h x, definitionOf h = some x → tendencyOf h = none
  /-- A new definition defines its target. -/
  newDefinition_defines : ∀ x, definitionOf (newDefinition x) = some x
  place_inserts : Inserts place

variable {H T : Type}

/-- Only implicit equations contribute reads to the replacement check. -/
def Ops.implicitNames (ops : Ops H T) (e : Equation H T) : List String :=
  if (ops.tendencyOf e.head).isSome || (ops.definitionOf e.head).isSome then []
  else ops.implicitReads e

/-- Whether the name occurs on either side of an implicit equation. -/
def Ops.implicitMention (ops : Ops H T) (e : Equation H T) (name : String) : Bool :=
  (ops.implicitNames e).contains name

/-- The position of the last equation whose head `select` maps to `target`. -/
def lastHead (select : H → Option String) : List (Equation H T) → String → Option Nat
  | [], _ => none
  | e :: rest, target =>
    match lastHead select rest target with
    | some i => some (i + 1)
    | none => if select e.head = some target then some 0 else none

/-- The refusal of a transform whose target has no tendency. -/
def Transform.noTendency : Transform → Failure
  | .additive => .additiveNoTendency
  | .multiplicative => .multiplicativeNoTendency
  | .replacement => .replacementNotAlgebraic

/-- Apply one connector equation to the equations of the flattened system: its
transform, its target `target` (the field `to`) and the contribution `term` (its
expression, with the coupling entry as author).

* `additive` and `multiplicative` act on the tendency of the target, the right-hand
  side of its last `D(target)` equation. `additive` adds the expression as one more
  term. `multiplicative` multiplies the whole right-hand side by it. A target with
  no `D(target)` equation (a parameter, an algebraic unknown or a name that is not
  declared) is refused with `couple_additive_no_tendency` or
  `couple_multiplicative_no_tendency`. The equation is never dropped, and no
  tendency is created.
* `replacement` acts on the algebraic value of the target. Its last defining
  equation takes the expression as its right-hand side, and an unknown without one
  gets `target ~ expression`. The target is refused with
  `couple_replacement_not_algebraic` when it has a `D(target)` equation, when it is
  not a declared unknown, or when it occurs in an implicit equation
  (`explicitHeads`), since that equation may already determine it. -/
def apply (ops : Ops H T) (eqs : List (Equation H T)) (target : String) (transform : Transform)
    (term : T) : Except Failure (List (Equation H T)) :=
  match transform with
  | .additive => match lastHead ops.tendencyOf eqs target with
    | some i => .ok (eqs.modify i fun e => { e with terms := e.terms ++ [term] })
    | none => .error .additiveNoTendency
  | .multiplicative => match lastHead ops.tendencyOf eqs target with
    | some i => .ok (eqs.modify i fun e => { e with terms := [ops.scale e.terms term] })
    | none => .error .multiplicativeNoTendency
  | .replacement =>
    if (lastHead ops.tendencyOf eqs target).isSome || !ops.isUnknown target ||
        eqs.any (ops.implicitMention · target) then
      .error .replacementNotAlgebraic
    else match lastHead ops.definitionOf eqs target with
      | some i => .ok (eqs.modify i fun e => { e with terms := [term] })
      | none => .ok (ops.place ⟨ops.newDefinition target, [term]⟩ eqs)

/-- Placing an equation after every equation whose rank is at most its own
(the adapter's placement, by top-level component order) inserts it. -/
def placeByRank (rank : H → Nat) (e : Equation H T) (eqs : List (Equation H T)) :
    List (Equation H T) :=
  let (before, after) := eqs.span (fun old => rank old.head ≤ rank e.head)
  before ++ e :: after

theorem placeByRank_inserts (rank : H → Nat) : Inserts (placeByRank (T := T) rank) := by
  intro e eqs
  simp only [placeByRank, List.span_eq_takeWhile_dropWhile]
  exact ⟨_, _, List.takeWhile_append_dropWhile, rfl⟩

/-! ## The lookup -/

theorem lastHead_isSome_iff (tendencyOf : H → Option String) :
    ∀ (eqs : List (Equation H T)) (target : String),
      (lastHead tendencyOf eqs target).isSome ↔ ∃ e ∈ eqs, tendencyOf e.head = some target
  | [], target => by simp [lastHead]
  | e :: rest, target => by
    have ih := lastHead_isSome_iff tendencyOf rest target
    simp only [lastHead, List.mem_cons, exists_eq_or_imp]
    cases h : lastHead tendencyOf rest target with
    | some i =>
      simp only [h, Option.isSome_some, true_iff] at ih ⊢
      exact Or.inr ih
    | none =>
      simp only [h, Option.isSome_none, Bool.false_eq_true, false_iff, not_exists, not_and] at ih
      by_cases here : tendencyOf e.head = some target
      · simp [here]
      · simp only [here, ite_false, Option.isSome_none, Bool.false_eq_true, false_or, false_iff,
          not_exists, not_and]
        exact ih

theorem lastHead_none_iff (tendencyOf : H → Option String) (eqs : List (Equation H T))
    (target : String) :
    lastHead tendencyOf eqs target = none ↔ ∀ e ∈ eqs, tendencyOf e.head ≠ some target := by
  rw [← Option.not_isSome_iff_eq_none, lastHead_isSome_iff]
  simp

/-- The lookup selects a `D(target)` equation, and no later equation is one. -/
theorem lastHead_spec (tendencyOf : H → Option String) :
    ∀ (eqs : List (Equation H T)) (target : String) (i : Nat),
      lastHead tendencyOf eqs target = some i →
        ∃ e, eqs[i]? = some e ∧ tendencyOf e.head = some target ∧
          ∀ j e', i < j → eqs[j]? = some e' → tendencyOf e'.head ≠ some target
  | [], target, i, h => by simp [lastHead] at h
  | e :: rest, target, i, h => by
    simp only [lastHead] at h
    cases hr : lastHead tendencyOf rest target with
    | some k =>
      rw [hr] at h
      cases h
      obtain ⟨e', he', hd, later⟩ := lastHead_spec tendencyOf rest target k hr
      refine ⟨e', by simpa using he', hd, ?_⟩
      intro j e'' lt hj
      cases j with
      | zero => omega
      | succ j => exact later j e'' (by omega) (by simpa using hj)
    | none =>
      rw [hr] at h
      by_cases here : tendencyOf e.head = some target
      · simp only [here, ite_true, Option.some.injEq] at h
        subst h
        refine ⟨e, rfl, here, ?_⟩
        intro j e'' lt hj
        cases j with
        | zero => omega
        | succ j =>
          have := (lastHead_none_iff tendencyOf rest target).1 hr
          exact this e'' (List.mem_of_getElem? (by simpa using hj))
      · simp [here] at h

/-- Rewriting the terms of equations never moves the lookup. -/
theorem lastHead_modify (tendencyOf : H → Option String) (f : Equation H T → Equation H T)
    (keep : ∀ e, (f e).head = e.head) :
    ∀ (eqs : List (Equation H T)) (i : Nat) (target : String),
      lastHead tendencyOf (eqs.modify i f) target = lastHead tendencyOf eqs target
  | [], _, _ => by simp [lastHead]
  | e :: rest, 0, target => by
    simp only [List.modify_zero_cons, lastHead, keep]
  | e :: rest, i + 1, target => by
    simp only [List.modify_succ_cons, lastHead, lastHead_modify tendencyOf f keep rest i target]

/-! ## The value of a tendency -/

section Value

variable {V : Type} [CommSemiring V]

/-- The right-hand side's value: the sum of its contributions. -/
def rhsValue (val : T → V) (e : Equation H T) : V := (e.terms.map val).sum

/-- The value of the last equation `select` maps to `x`: for the tendency
selector, the right-hand side of `D(x)` the system integrates; for the
definition selector, the algebraic value of `x`. -/
def tendencyValue (tendencyOf : H → Option String) (val : T → V) (eqs : List (Equation H T))
    (x : String) : Option V :=
  (lastHead tendencyOf eqs x).bind fun i => eqs[i]?.map (rhsValue val)

end Value

/-! ## `additive` and `multiplicative` need a tendency -/

/-- **An additive or multiplicative connector is refused exactly when its
target has no tendency**, with `couple_additive_no_tendency` or
`couple_multiplicative_no_tendency`; it never creates one and is never
dropped. "No tendency" covers every target no `D(target)` equation defines:
a parameter, an observed, an algebraic unknown or an undeclared name. -/
theorem needs_tendency (ops : Ops H T) (eqs : List (Equation H T)) (target : String) (term : T)
    (transform : Transform) (scaling : transform ≠ .replacement) :
    (apply ops eqs target transform term = .error transform.noTendency ↔
      ∀ e ∈ eqs, ops.tendencyOf e.head ≠ some target) ∧
    ((∃ eqs', apply ops eqs target transform term = .ok eqs') ↔
      ∃ e ∈ eqs, ops.tendencyOf e.head = some target) := by
  have iff := lastHead_isSome_iff ops.tendencyOf eqs target
  have none_iff := lastHead_none_iff ops.tendencyOf eqs target
  cases transform with
  | replacement => exact absurd rfl scaling
  | additive | multiplicative =>
    cases h : lastHead ops.tendencyOf eqs target with
    | none =>
      simp only [h, Option.isSome_none, Bool.false_eq_true, false_iff, true_iff] at iff none_iff
      simp only [apply, h, Transform.noTendency, true_iff, reduceCtorEq, exists_false, false_iff]
      exact ⟨none_iff, iff⟩
    | some i =>
      simp only [h, Option.isSome_some, true_iff, reduceCtorEq, false_iff] at iff none_iff
      simp only [apply, h, Transform.noTendency, reduceCtorEq, false_iff]
      exact ⟨none_iff, iff_of_true ⟨_, rfl⟩ iff⟩

/-- **A multiplicative connector scales the last tendency, and nothing else.**
The lookup that decides the refusal is the one that picks the equation target
scale: when the connector applies, the equation at `lastHead` (a `D(target)`
equation after which no `D(target)` equation follows) takes the value
`rhs · m`, every other equation is unchanged, and the value of `D(target)` is
multiplied by `m`. -/
theorem multiplicative_scales_last {V : Type} [CommSemiring V] (ops : Ops H T) (val : T → V)
    (scaleValue : ∀ ts m, val (ops.scale ts m) = (ts.map val).sum * val m)
    (eqs eqs' : List (Equation H T)) (target : String) (term : T)
    (applied : apply ops eqs target .multiplicative term = .ok eqs') :
    ∃ i e, lastHead ops.tendencyOf eqs target = some i ∧ eqs[i]? = some e ∧
      ops.tendencyOf e.head = some target ∧
      (∀ j e', i < j → eqs[j]? = some e' → ops.tendencyOf e'.head ≠ some target) ∧
      eqs'.length = eqs.length ∧
      (∀ j, j ≠ i → eqs'[j]? = eqs[j]?) ∧
      eqs'[i]?.map (·.head) = some e.head ∧
      eqs'[i]?.map (rhsValue val) = some (rhsValue val e * val term) ∧
      tendencyValue ops.tendencyOf val eqs' target =
        (tendencyValue ops.tendencyOf val eqs target).map (· * val term) := by
  cases h : lastHead ops.tendencyOf eqs target with
  | none => simp [apply, h] at applied
  | some i =>
    simp only [apply, h, Except.ok.injEq] at applied
    subst applied
    obtain ⟨e, he, hd, later⟩ := lastHead_spec ops.tendencyOf eqs target i h
    have same := lastHead_modify ops.tendencyOf
      (fun e : Equation H T => { e with terms := [ops.scale e.terms term] }) (fun _ => rfl) eqs i target
    refine ⟨i, e, rfl, he, hd, later, by simp, ?_, ?_, ?_, ?_⟩
    · intro j ne
      exact List.getElem?_modify_ne _ _ (Ne.symm ne)
    · simp [List.getElem?_modify_eq, he]
    · simp [List.getElem?_modify_eq, he, rhsValue, scaleValue]
    · simp [tendencyValue, same, h, List.getElem?_modify_eq, he, rhsValue, scaleValue]

private theorem lastHead_append_fresh (tendencyOf : H → Option String) :
    ∀ (before after : List (Equation H T)) (e : Equation H T) (target : String),
      tendencyOf e.head = some target → (∀ e' ∈ after, tendencyOf e'.head ≠ some target) →
        lastHead tendencyOf (before ++ e :: after) target = some before.length
  | [], after, e, target, here, absentAfter => by
    simp only [List.nil_append, lastHead, List.length_nil]
    rw [(lastHead_none_iff tendencyOf after target).2 absentAfter]
    simp [here]
  | b :: before, after, e, target, here, absentAfter => by
    simp only [List.cons_append, lastHead,
      lastHead_append_fresh tendencyOf before after e target here absentAfter, List.length_cons]

/-- Where an index lands after inserting one element at position `n`. -/
private def shift (n k : Nat) : Nat := if k < n then k else k + 1

private theorem lastHead_insert_other (tendencyOf : H → Option String)
    (after : List (Equation H T)) (e : Equation H T) (x : String) (other : tendencyOf e.head ≠ some x) :
    ∀ (before : List (Equation H T)),
      lastHead tendencyOf (before ++ e :: after) x =
        (lastHead tendencyOf (before ++ after) x).map (shift before.length)
  | [] => by
    simp only [List.nil_append, lastHead, List.length_nil]
    cases lastHead tendencyOf after x with
    | none => simp [other]
    | some i => simp [shift]
  | b :: before => by
    simp only [List.cons_append, lastHead, lastHead_insert_other tendencyOf after e x other before,
      List.length_cons]
    cases lastHead tendencyOf (before ++ after) x with
    | none =>
      simp only [Option.map_none]
      split <;> simp [shift]
    | some k =>
      simp only [Option.map_some, Option.some.injEq, shift]
      split <;> split <;> omega

private theorem getElem?_insert_shift (before after : List (Equation H T)) (e : Equation H T)
    (k : Nat) : (before ++ e :: after)[shift before.length k]? = (before ++ after)[k]? := by
  unfold shift
  split
  · rw [List.getElem?_append_left (by assumption), List.getElem?_append_left (by assumption)]
  · rw [List.getElem?_append_right (by omega), List.getElem?_append_right (by omega)]
    have : k + 1 - before.length = (k - before.length) + 1 := by omega
    rw [this, List.getElem?_cons_succ]

/-- `tendencyValue` of `x` is unchanged by inserting an equation that is not a
`D(x)` equation. -/
private theorem tendencyValue_insert_other {V : Type} [CommSemiring V]
    (tendencyOf : H → Option String) (val : T → V)
    (before after : List (Equation H T)) (e : Equation H T) (x : String)
    (other : tendencyOf e.head ≠ some x) :
    tendencyValue tendencyOf val (before ++ e :: after) x =
      tendencyValue tendencyOf val (before ++ after) x := by
  simp only [tendencyValue, lastHead_insert_other tendencyOf after e x other before]
  cases lastHead tendencyOf (before ++ after) x with
  | none => rfl
  | some k => simp only [Option.map_some, Option.bind_some, getElem?_insert_shift]

/-- **An additive connector adds its expression to the target's tendency.**
When it applies, the target has a tendency, the value of `D(target)` becomes
the old value plus `m`, and the tendency of every other variable keeps its
value. -/
theorem additive_adds {V : Type} [CommSemiring V] (ops : Ops H T) (val : T → V)
    (eqs eqs' : List (Equation H T)) (target : String) (term : T)
    (applied : apply ops eqs target .additive term = .ok eqs') :
    ∃ old, tendencyValue ops.tendencyOf val eqs target = some old ∧
      tendencyValue ops.tendencyOf val eqs' target = some (old + val term) ∧
      ∀ x, x ≠ target → tendencyValue ops.tendencyOf val eqs' x = tendencyValue ops.tendencyOf val eqs x := by
  cases h : lastHead ops.tendencyOf eqs target with
  | none => simp [apply, h] at applied
  | some i =>
    simp only [apply, h, Except.ok.injEq] at applied
    subst applied
    have same := lastHead_modify ops.tendencyOf
      (fun e : Equation H T => { e with terms := e.terms ++ [term] }) (fun _ => rfl) eqs i
    obtain ⟨e, he, hd, _⟩ := lastHead_spec ops.tendencyOf eqs target i h
    refine ⟨rhsValue val e, by simp [tendencyValue, h, he], ?_, fun x ne => ?_⟩
    · simp [tendencyValue, same, h, List.getElem?_modify_eq, he, rhsValue]
    · simp only [tendencyValue, same]
      cases hx : lastHead ops.tendencyOf eqs x with
      | none => rfl
      | some k =>
        simp only [Option.bind_some]
        by_cases ki : i = k
        · -- The same position answers both lookups only if `x = to`.
          subst ki
          obtain ⟨e', he', hd', _⟩ := lastHead_spec ops.tendencyOf eqs x i hx
          rw [he] at he'
          cases he'
          exact absurd (Option.some.inj (hd'.symm.trans hd)) ne
        · rw [List.getElem?_modify_ne _ _ ki]

/-! ## `replacement` -/

/-- **A replacement connector is refused exactly when its target is not an
unknown without a tendency, or occurs in an implicit equation**, with
`couple_replacement_not_algebraic`. -/
theorem replacement_refused_iff_implicit (ops : Ops H T) (eqs : List (Equation H T))
    (target : String) (term : T) :
    (apply ops eqs target .replacement term = .error .replacementNotAlgebraic ↔
      (∃ e ∈ eqs, ops.tendencyOf e.head = some target) ∨ ops.isUnknown target = false ∨
        ∃ e ∈ eqs, ops.implicitMention e target = true) ∧
    ((∃ eqs', apply ops eqs target .replacement term = .ok eqs') ↔
      (∀ e ∈ eqs, ops.tendencyOf e.head ≠ some target) ∧ ops.isUnknown target = true ∧
        ∀ e ∈ eqs, ops.implicitMention e target = false) := by
  have iff := lastHead_isSome_iff ops.tendencyOf eqs target
  have none_iff := lastHead_none_iff ops.tendencyOf eqs target
  unfold apply
  by_cases refused : ((lastHead ops.tendencyOf eqs target).isSome || !ops.isUnknown target ||
      eqs.any (ops.implicitMention · target)) = true
  · simp only [refused, ite_true, true_iff, reduceCtorEq, exists_false, false_iff, not_and]
    simp only [Bool.or_eq_true, Bool.not_eq_true', List.any_eq_true] at refused
    rcases refused with (t | u) | ⟨e, mem, m⟩
    · exact ⟨Or.inl (iff.1 t), fun none => absurd (iff.1 t) (by simpa using none)⟩
    · exact ⟨Or.inr (Or.inl u), fun _ known => by rw [u] at known; cases known⟩
    · exact ⟨Or.inr (Or.inr ⟨e, mem, m⟩), fun _ _ quiet => by rw [quiet e mem] at m; cases m⟩
  · simp only [refused, Bool.false_eq_true, ite_false]
    simp only [Bool.or_eq_true, Bool.not_eq_true', List.any_eq_true, not_or, not_exists,
      not_and, Bool.not_eq_false] at refused
    obtain ⟨⟨noTendency, known⟩, quiet⟩ := refused
    have absent : ∀ e ∈ eqs, ops.tendencyOf e.head ≠ some target :=
      none_iff.1 (by simpa using noTendency)
    have silent : ∀ e ∈ eqs, ops.implicitMention e target = false := fun e mem => by
      simpa using quiet e mem
    constructor
    · constructor
      · intro h; split at h <;> cases h
      · rintro (⟨e, mem, t⟩ | u | ⟨e, mem, m⟩)
        · exact absurd t (absent e mem)
        · rw [known] at u; cases u
        · rw [silent e mem] at m; cases m
    · refine iff_of_true ?_ ⟨absent, known, silent⟩
      split
      · exact ⟨_, rfl⟩
      · exact ⟨_, rfl⟩

/-- **A replacement connector sets the algebraic value of its target, and
nothing else.** When it applies, the last definition `target ~ …` (a new one if
there was none) has the expression as its value; every other variable's
definition keeps its value; and every tendency keeps its value. -/
theorem replacement_sets_value {V : Type} [CommSemiring V] (ops : Ops H T) (val : T → V)
    (eqs eqs' : List (Equation H T)) (target : String) (term : T)
    (applied : apply ops eqs target .replacement term = .ok eqs') :
    tendencyValue ops.definitionOf val eqs' target = some (val term) ∧
      (∀ x, x ≠ target →
        tendencyValue ops.definitionOf val eqs' x = tendencyValue ops.definitionOf val eqs x) ∧
      ∀ x, tendencyValue ops.tendencyOf val eqs' x = tendencyValue ops.tendencyOf val eqs x := by
  simp only [apply] at applied
  split at applied
  · cases applied
  · cases h : lastHead ops.definitionOf eqs target with
    | some i =>
      simp only [h, Except.ok.injEq] at applied
      subst applied
      have same (select : H → Option String) := lastHead_modify select
        (fun e : Equation H T => { e with terms := [term] }) (fun _ => rfl) eqs i
      obtain ⟨e, he, hd, _⟩ := lastHead_spec ops.definitionOf eqs target i h
      refine ⟨?_, fun x ne => ?_, fun x => ?_⟩
      · simp [tendencyValue, same, h, List.getElem?_modify_eq, he, rhsValue]
      · simp only [tendencyValue, same]
        cases hx : lastHead ops.definitionOf eqs x with
        | none => rfl
        | some k =>
          simp only [Option.bind_some]
          by_cases ki : i = k
          · subst ki
            obtain ⟨e', he', hd', _⟩ := lastHead_spec ops.definitionOf eqs x i hx
            rw [he] at he'
            cases he'
            exact absurd (Option.some.inj (hd'.symm.trans hd)) ne
          · rw [List.getElem?_modify_ne _ _ ki]
      · simp only [tendencyValue, same]
        cases hx : lastHead ops.tendencyOf eqs x with
        | none => rfl
        | some k =>
          simp only [Option.bind_some]
          by_cases ki : i = k
          · -- A definition head is never a tendency head.
            subst ki
            obtain ⟨e', he', hd', _⟩ := lastHead_spec ops.tendencyOf eqs x i hx
            rw [he] at he'
            cases he'
            rw [ops.definition_not_tendency _ _ hd] at hd'
            cases hd'
          · rw [List.getElem?_modify_ne _ _ ki]
    | none =>
      simp only [h, Except.ok.injEq] at applied
      subst applied
      have absentEverywhere := (lastHead_none_iff ops.definitionOf eqs target).1 h
      obtain ⟨before, after, joined, placed⟩ :=
        ops.place_inserts ⟨ops.newDefinition target, [term]⟩ eqs
      rw [placed]
      subst joined
      have defines := ops.newDefinition_defines target
      refine ⟨?_, fun x ne => ?_, fun x => ?_⟩
      · have fresh := lastHead_append_fresh ops.definitionOf before after
          ⟨ops.newDefinition target, [term]⟩ target defines
          (fun e' mem => absentEverywhere e' (List.mem_append_right _ mem))
        simp [tendencyValue, fresh, rhsValue]
      · exact tendencyValue_insert_other ops.definitionOf val before after _ x
          (by rw [defines]; exact fun eq => ne (Option.some.inj eq).symm)
      · exact tendencyValue_insert_other ops.tendencyOf val before after _ x
          (by rw [ops.definition_not_tendency _ _ defines]; exact fun eq => by cases eq)

/-! ## Indexed execution for append placement -/

private theorem lastHead_snoc (select : H → Option String) (eqs : List (Equation H T))
    (e : Equation H T) (target : String) :
    lastHead select (eqs ++ [e]) target =
      if select e.head = some target then some eqs.length else lastHead select eqs target := by
  by_cases here : select e.head = some target
  · simpa [here] using lastHead_append_fresh select eqs [] e target here (by simp)
  · simp only [ite_eq_right here]
    induction eqs with
    | nil => simp [lastHead, here]
    | cons a rest ih => simp only [List.cons_append, lastHead, ih]

/-- The equation pool, its last positions, and the names its implicit equations
read. The invariants are erased at runtime. Appending indexes the new equation. -/
structure Pool (ops : Ops H T) where
  equations : Array (Equation H T)
  tendencies : Std.HashMap String Nat
  definitions : Std.HashMap String Nat
  implicitReads : Std.HashSet String
  tendency_eq : ∀ x, tendencies[x]? = lastHead ops.tendencyOf equations.toList x
  definition_eq : ∀ x, definitions[x]? = lastHead ops.definitionOf equations.toList x
  implicit_eq : ∀ x, implicitReads.contains x = equations.toList.any (ops.implicitMention · x)

private def indexHead (table : Std.HashMap String Nat) (key : Option String) (i : Nat) :
    Std.HashMap String Nat :=
  match key with
  | none => table
  | some key => table.insert key i

private theorem indexHead_lookup (table : Std.HashMap String Nat) (key : Option String)
    (i : Nat) (x : String) :
    (indexHead table key i)[x]? = if key = some x then some i else table[x]? := by
  cases key with
  | none => simp [indexHead]
  | some k =>
    by_cases h : k = x
    · subst k
      simp [indexHead]
    · simp [indexHead, Std.HashMap.getElem?_insert, h]

private def Pool.push {ops : Ops H T} (pool : Pool ops) (e : Equation H T) : Pool ops :=
  let ⟨equations, tendencies, definitions, implicitReads, tendency_eq, definition_eq, implicit_eq⟩ := pool
  let i := equations.size
  let tendencies' := indexHead tendencies (ops.tendencyOf e.head) i
  let definitions' := indexHead definitions (ops.definitionOf e.head) i
  { equations := equations.push e
    tendencies := tendencies'
    definitions := definitions'
    implicitReads := implicitReads.insertMany (ops.implicitNames e)
    implicit_eq := fun x => by simp [implicit_eq, Ops.implicitMention]
    tendency_eq := fun x => by simp [tendencies', i, indexHead_lookup, lastHead_snoc, tendency_eq]
    definition_eq := fun x => by simp [definitions', i, indexHead_lookup, lastHead_snoc, definition_eq] }

private def Pool.empty (ops : Ops H T) : Pool ops :=
  ⟨#[], {}, {}, ∅, by simp [lastHead], by simp [lastHead], by simp⟩

def Pool.ofList (ops : Ops H T) (eqs : List (Equation H T)) : Pool ops :=
  eqs.foldl Pool.push (Pool.empty ops)

@[simp] theorem Pool.ofList_toList (ops : Ops H T) (eqs : List (Equation H T)) :
    (Pool.ofList ops eqs).equations.toList = eqs := by
  have go (pool : Pool ops) (rest : List (Equation H T)) :
      (rest.foldl Pool.push pool).equations.toList = pool.equations.toList ++ rest := by
    induction rest generalizing pool with
    | nil => simp
    | cons e rest ih => simp [ih, Pool.push, List.append_assoc]
  simp [Pool.ofList, go, Pool.empty]

private theorem any_modify_at (p : Equation H T → Bool) (f : Equation H T → Equation H T)
    (eqs : List (Equation H T)) (i : Nat)
    (keep : ∀ e, eqs[i]? = some e → p (f e) = p e) :
    (eqs.modify i f).any p = eqs.any p := by
  induction eqs generalizing i with
  | nil => simp
  | cons e rest ih =>
    cases i with
    | zero => simp [keep e rfl]
    | succ i =>
      simp only [List.modify_succ_cons, List.any_cons]
      rw [ih i (fun e h => keep e (by simpa using h))]

private def Pool.modify {ops : Ops H T} (pool : Pool ops) (i : Nat)
    (f : Equation H T → Equation H T) (keep : ∀ e, (f e).head = e.head)
    (explicit : ∀ e, pool.equations.toList[i]? = some e →
      (ops.tendencyOf e.head).isSome || (ops.definitionOf e.head).isSome) : Pool ops :=
  { equations := pool.equations.modify i f
    tendencies := pool.tendencies
    definitions := pool.definitions
    implicitReads := pool.implicitReads
    tendency_eq := fun x => by simp [lastHead_modify, keep, pool.tendency_eq]
    definition_eq := fun x => by simp [lastHead_modify, keep, pool.definition_eq]
    implicit_eq := fun x => by
      rw [Array.toList_modify, pool.implicit_eq, any_modify_at]
      intro e atIndex
      simp [Ops.implicitMention, Ops.implicitNames, keep, explicit e atIndex] }

private theorem explicit_of_lastHead (ops : Ops H T) (eqs : List (Equation H T))
    (target : String) (i : Nat)
    (found : lastHead ops.tendencyOf eqs target = some i ∨
      lastHead ops.definitionOf eqs target = some i)
    (e : Equation H T) (atIndex : eqs[i]? = some e) :
    ((ops.tendencyOf e.head).isSome || (ops.definitionOf e.head).isSome) = true := by
  rcases found with h | h
  · obtain ⟨_, atIndex', selected, _⟩ := lastHead_spec _ _ _ _ h
    rw [atIndex] at atIndex'
    cases Option.some.inj atIndex'
    simp [selected]
  · obtain ⟨_, atIndex', selected, _⟩ := lastHead_spec _ _ _ _ h
    rw [atIndex] at atIndex'
    cases Option.some.inj atIndex'
    simp [selected]

/-- Apply a connector using the indexed pool. New definitions are appended. -/
def Pool.apply {ops : Ops H T} (pool : Pool ops) (target : String) (transform : Transform)
    (term : T) : Except Failure (Pool ops) :=
  match transform with
  | .additive => match h : pool.tendencies[target]? with
    | some i => .ok (pool.modify i (fun e => { e with terms := e.terms ++ [term] }) (fun _ => rfl)
        (explicit_of_lastHead ops _ target i (Or.inl ((pool.tendency_eq target).symm.trans h))))
    | none => .error .additiveNoTendency
  | .multiplicative => match h : pool.tendencies[target]? with
    | some i => .ok (pool.modify i (fun e => { e with terms := [ops.scale e.terms term] }) (fun _ => rfl)
        (explicit_of_lastHead ops _ target i (Or.inl ((pool.tendency_eq target).symm.trans h))))
    | none => .error .multiplicativeNoTendency
  | .replacement =>
    if pool.tendencies[target]?.isSome || !ops.isUnknown target ||
        pool.implicitReads.contains target then
      .error .replacementNotAlgebraic
    else match h : pool.definitions[target]? with
      | some i => .ok (pool.modify i (fun e => { e with terms := [term] }) (fun _ => rfl)
          (explicit_of_lastHead ops _ target i (Or.inr ((pool.definition_eq target).symm.trans h))))
      | none => .ok (pool.push ⟨ops.newDefinition target, [term]⟩)

/-- Every indexed step agrees with the full-pool specification for append
placement. Successful steps return another valid pool, so the equality
applies again after any preceding connectors. -/
theorem Pool.apply_eq_apply {ops : Ops H T} (pool : Pool ops)
    (append : ∀ e eqs, ops.place e eqs = eqs ++ [e]) (target : String)
    (transform : Transform) (term : T) :
    (pool.apply target transform term).map (·.equations.toList) =
      Esm.Coupling.Couple.apply ops pool.equations.toList target transform term := by
  cases transform <;>
    simp only [Pool.apply, Esm.Coupling.Couple.apply, pool.implicit_eq]
  -- Keep the indexed scrutinees in the dependent matches and align the specification with them.
  all_goals simp only [← pool.tendency_eq, ← pool.definition_eq]
  case additive | multiplicative =>
    split <;> simp_all [Pool.modify, Except.map]
  case replacement =>
    split
    · rfl
    · split <;> simp_all [Pool.modify, Pool.push, Except.map]

end Esm.Coupling.Couple
