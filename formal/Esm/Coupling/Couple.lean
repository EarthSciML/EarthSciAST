import Mathlib.Algebra.BigOperators.Group.List.Basic
import Mathlib.Algebra.Ring.Defs

/-! A `couple` connector equation applied to a flattened equation list
(esm-spec §10.3, esm-libraries-spec §4.7.2), generic in the equation head and
in the right-hand-side terms.

An equation is a head (its left-hand side, plus whatever the caller keeps
beside it) and its contribution list: the right-hand side is the sum of the
contributions (esm-libraries-spec §4.7.5, "Per-term provenance"). The flatten
adapter (`Adapter/FlattenCouple.lean`) runs this code with JSON terms.

* `additive` appends a contribution to the target's tendency, or, when the
  target is an unknown with no defining equation, places a new tendency
  `D(target) ~ expression`.
* `multiplicative` collapses the target's tendency into one contribution, the
  old right-hand side times the expression. It requires a tendency: without
  one it is `couple_multiplicative_no_tendency`.

Both look the tendency up the same way: the LAST equation whose head is
`D(target)` (`lastTendency`). `replacement` is not modelled (Q-140). -/

namespace Esm.Coupling.Couple

/-- An equation: a head and its contribution list. -/
structure Equation (H T : Type) where
  head : H
  terms : List T

/-- The two modelled connector transforms. -/
inductive Transform where
  | additive
  | multiplicative
  deriving DecidableEq, Repr

/-- Why a connector equation is refused. -/
inductive Failure where
  /-- `couple_multiplicative_no_tendency`. -/
  | noTendency
  /-- An `additive` target with no tendency that the adapter refuses (an
  observed: Q-140). -/
  | notCreatable
  deriving DecidableEq, Repr

/-- What an `additive` connector does to a target with no tendency. -/
inductive Absent where
  /-- An unknown with no defining equation: the expression becomes `D(target)`. -/
  | create
  /-- A parameter: the connector is skipped, as the shared fixture
  `term_provenance/fixtures/couple_additive.esm` pins (Q-140). -/
  | skip
  /-- Anything else (Q-140). -/
  | refuse
  deriving DecidableEq, Repr

/-- What the adapter supplies. -/
structure Ops (H T : Type) where
  /-- `some x` iff the head's left-hand side is `D(x)`. -/
  tendencyOf : H → Option String
  /-- The collapsed contribution `(Σ terms) · m` of a multiplicative connector. -/
  scale : List T → T → T
  /-- The head of a new tendency `D(target)`. -/
  newHead : String → H
  /-- Where a new equation goes (after its owner's equations). -/
  place : Equation H T → List (Equation H T) → List (Equation H T)
  /-- How an `additive` connector treats a target with no tendency. -/
  absent : String → Absent

variable {H T : Type}

/-- The position of the last equation whose head is `D(target)`. -/
def lastTendency (tendencyOf : H → Option String) : List (Equation H T) → String → Option Nat
  | [], _ => none
  | e :: rest, target =>
    match lastTendency tendencyOf rest target with
    | some i => some (i + 1)
    | none => if tendencyOf e.head = some target then some 0 else none

/-- Apply one connector equation with transform `transform`, target `target` and
contribution `term` (its expression, with the coupling entry as author). -/
def apply (ops : Ops H T) (eqs : List (Equation H T)) (target : String) (transform : Transform)
    (term : T) : Except Failure (List (Equation H T)) :=
  match lastTendency ops.tendencyOf eqs target, transform with
  | some i, .additive => .ok (eqs.modify i fun e => { e with terms := e.terms ++ [term] })
  | some i, .multiplicative => .ok (eqs.modify i fun e => { e with terms := [ops.scale e.terms term] })
  | none, .multiplicative => .error .noTendency
  | none, .additive =>
    match ops.absent target with
    | .create => .ok (ops.place ⟨ops.newHead target, [term]⟩ eqs)
    | .skip => .ok eqs
    | .refuse => .error .notCreatable

/-! ## The lookup -/

theorem lastTendency_isSome_iff (tendencyOf : H → Option String) :
    ∀ (eqs : List (Equation H T)) (target : String),
      (lastTendency tendencyOf eqs target).isSome ↔ ∃ e ∈ eqs, tendencyOf e.head = some target
  | [], target => by simp [lastTendency]
  | e :: rest, target => by
    have ih := lastTendency_isSome_iff tendencyOf rest target
    simp only [lastTendency, List.mem_cons, exists_eq_or_imp]
    cases h : lastTendency tendencyOf rest target with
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

theorem lastTendency_none_iff (tendencyOf : H → Option String) (eqs : List (Equation H T))
    (target : String) :
    lastTendency tendencyOf eqs target = none ↔ ∀ e ∈ eqs, tendencyOf e.head ≠ some target := by
  rw [← Option.not_isSome_iff_eq_none, lastTendency_isSome_iff]
  simp

/-- The lookup selects a `D(target)` equation, and no later equation is one. -/
theorem lastTendency_spec (tendencyOf : H → Option String) :
    ∀ (eqs : List (Equation H T)) (target : String) (i : Nat),
      lastTendency tendencyOf eqs target = some i →
        ∃ e, eqs[i]? = some e ∧ tendencyOf e.head = some target ∧
          ∀ j e', i < j → eqs[j]? = some e' → tendencyOf e'.head ≠ some target
  | [], target, i, h => by simp [lastTendency] at h
  | e :: rest, target, i, h => by
    simp only [lastTendency] at h
    cases hr : lastTendency tendencyOf rest target with
    | some k =>
      rw [hr] at h
      cases h
      obtain ⟨e', he', hd, later⟩ := lastTendency_spec tendencyOf rest target k hr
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
          have := (lastTendency_none_iff tendencyOf rest target).1 hr
          exact this e'' (List.mem_of_getElem? (by simpa using hj))
      · simp [here] at h

/-- Rewriting the terms of equations never moves the lookup. -/
theorem lastTendency_modify (tendencyOf : H → Option String) (f : Equation H T → Equation H T)
    (keep : ∀ e, (f e).head = e.head) :
    ∀ (eqs : List (Equation H T)) (i : Nat) (target : String),
      lastTendency tendencyOf (eqs.modify i f) target = lastTendency tendencyOf eqs target
  | [], _, _ => by simp [lastTendency]
  | e :: rest, 0, target => by
    simp only [List.modify_zero_cons, lastTendency, keep]
  | e :: rest, i + 1, target => by
    simp only [List.modify_succ_cons, lastTendency, lastTendency_modify tendencyOf f keep rest i target]

/-! ## The value of a tendency -/

section Value

variable {V : Type} [CommSemiring V]

/-- The right-hand side's value: the sum of its contributions. -/
def rhsValue (val : T → V) (e : Equation H T) : V := (e.terms.map val).sum

/-- The value of the tendency `D(x)` the system integrates: the right-hand
side of the last `D(x)` equation, if there is one. -/
def tendencyValue (tendencyOf : H → Option String) (val : T → V) (eqs : List (Equation H T))
    (x : String) : Option V :=
  (lastTendency tendencyOf eqs x).bind fun i => eqs[i]?.map (rhsValue val)

end Value

/-! ## `multiplicative` -/

/-- **A multiplicative connector is refused exactly when its target has no
tendency**, and then with `couple_multiplicative_no_tendency`; it is never
dropped. -/
theorem multiplicative_refused_iff (ops : Ops H T) (eqs : List (Equation H T)) (target : String)
    (term : T) :
    (apply ops eqs target .multiplicative term = .error .noTendency ↔
      ∀ e ∈ eqs, ops.tendencyOf e.head ≠ some target) ∧
    ((∃ eqs', apply ops eqs target .multiplicative term = .ok eqs') ↔
      ∃ e ∈ eqs, ops.tendencyOf e.head = some target) := by
  have iff := lastTendency_isSome_iff ops.tendencyOf eqs target
  have none_iff := lastTendency_none_iff ops.tendencyOf eqs target
  cases h : lastTendency ops.tendencyOf eqs target with
  | none =>
    simp only [h, Option.isSome_none, Bool.false_eq_true, false_iff, true_iff] at iff none_iff
    simp only [apply, h, true_iff, reduceCtorEq, exists_false, false_iff]
    exact ⟨none_iff, iff⟩
  | some i =>
    simp only [h, Option.isSome_some, true_iff, reduceCtorEq, false_iff] at iff none_iff
    simp only [apply, h, reduceCtorEq, false_iff]
    exact ⟨none_iff, iff_of_true ⟨_, rfl⟩ iff⟩

/-- **A multiplicative connector scales the last tendency, and nothing else.**
The lookup that decides the refusal is the one that picks the equation target
scale: when the connector applies, the equation at `lastTendency` (a `D(target)`
equation after which no `D(target)` equation follows) takes the value
`rhs · m`, every other equation is unchanged, and the value of `D(target)` is
multiplied by `m`. -/
theorem multiplicative_scales_last {V : Type} [CommSemiring V] (ops : Ops H T) (val : T → V)
    (scaleValue : ∀ ts m, val (ops.scale ts m) = (ts.map val).sum * val m)
    (eqs eqs' : List (Equation H T)) (target : String) (term : T)
    (applied : apply ops eqs target .multiplicative term = .ok eqs') :
    ∃ i e, lastTendency ops.tendencyOf eqs target = some i ∧ eqs[i]? = some e ∧
      ops.tendencyOf e.head = some target ∧
      (∀ j e', i < j → eqs[j]? = some e' → ops.tendencyOf e'.head ≠ some target) ∧
      eqs'.length = eqs.length ∧
      (∀ j, j ≠ i → eqs'[j]? = eqs[j]?) ∧
      eqs'[i]?.map (·.head) = some e.head ∧
      eqs'[i]?.map (rhsValue val) = some (rhsValue val e * val term) ∧
      tendencyValue ops.tendencyOf val eqs' target =
        (tendencyValue ops.tendencyOf val eqs target).map (· * val term) := by
  cases h : lastTendency ops.tendencyOf eqs target with
  | none => simp [apply, h] at applied
  | some i =>
    simp only [apply, h, Except.ok.injEq] at applied
    subst applied
    obtain ⟨e, he, hd, later⟩ := lastTendency_spec ops.tendencyOf eqs target i h
    have same := lastTendency_modify ops.tendencyOf
      (fun e : Equation H T => { e with terms := [ops.scale e.terms term] }) (fun _ => rfl) eqs i target
    refine ⟨i, e, rfl, he, hd, later, by simp, ?_, ?_, ?_, ?_⟩
    · intro j ne
      exact List.getElem?_modify_ne _ _ (Ne.symm ne)
    · simp [List.getElem?_modify_eq, he]
    · simp [List.getElem?_modify_eq, he, rhsValue, scaleValue]
    · simp [tendencyValue, same, h, List.getElem?_modify_eq, he, rhsValue, scaleValue]

/-! ## `additive` -/

/-- The placement law the adapter's `place` satisfies: the new equation goes
somewhere in the list, and the rest keep their order. -/
def Inserts (place : Equation H T → List (Equation H T) → List (Equation H T)) : Prop :=
  ∀ e eqs, ∃ before after, before ++ after = eqs ∧ place e eqs = before ++ e :: after

private theorem lastTendency_append_fresh (tendencyOf : H → Option String) :
    ∀ (before after : List (Equation H T)) (e : Equation H T) (target : String),
      tendencyOf e.head = some target → (∀ e' ∈ after, tendencyOf e'.head ≠ some target) →
        lastTendency tendencyOf (before ++ e :: after) target = some before.length
  | [], after, e, target, here, absentAfter => by
    simp only [List.nil_append, lastTendency, List.length_nil]
    rw [(lastTendency_none_iff tendencyOf after target).2 absentAfter]
    simp [here]
  | b :: before, after, e, target, here, absentAfter => by
    simp only [List.cons_append, lastTendency,
      lastTendency_append_fresh tendencyOf before after e target here absentAfter, List.length_cons]

/-- Where an index lands after inserting one element at position `n`. -/
private def shift (n k : Nat) : Nat := if k < n then k else k + 1

private theorem lastTendency_insert_other (tendencyOf : H → Option String)
    (after : List (Equation H T)) (e : Equation H T) (x : String) (other : tendencyOf e.head ≠ some x) :
    ∀ (before : List (Equation H T)),
      lastTendency tendencyOf (before ++ e :: after) x =
        (lastTendency tendencyOf (before ++ after) x).map (shift before.length)
  | [] => by
    simp only [List.nil_append, lastTendency, List.length_nil]
    cases lastTendency tendencyOf after x with
    | none => simp [other]
    | some i => simp [shift]
  | b :: before => by
    simp only [List.cons_append, lastTendency, lastTendency_insert_other tendencyOf after e x other before,
      List.length_cons]
    cases lastTendency tendencyOf (before ++ after) x with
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
  simp only [tendencyValue, lastTendency_insert_other tendencyOf after e x other before]
  cases lastTendency tendencyOf (before ++ after) x with
  | none => rfl
  | some k => simp only [Option.map_some, Option.bind_some, getElem?_insert_shift]

/-- **An additive connector adds its expression to the target's tendency,
treating an absent tendency as zero.** When it applies target a target that has a
tendency, or that the adapter classifies `create` (an unknown with no defining
equation), the value of `D(target)` becomes the old value (or `0`) plus `m`, and
the tendency of every other variable keeps its value. The only other
successful outcome is a target with no tendency classified `skip`, which
leaves the equations unchanged (Q-140). -/
theorem additive_adds {V : Type} [CommSemiring V] (ops : Ops H T) (val : T → V)
    (inserts : Inserts ops.place) (newHead : ∀ x, ops.tendencyOf (ops.newHead x) = some x)
    (eqs eqs' : List (Equation H T)) (target : String) (term : T)
    (applied : apply ops eqs target .additive term = .ok eqs') :
    (tendencyValue ops.tendencyOf val eqs' target =
        some ((tendencyValue ops.tendencyOf val eqs target).getD 0 + val term) ∧
      ∀ x, x ≠ target → tendencyValue ops.tendencyOf val eqs' x = tendencyValue ops.tendencyOf val eqs x) ∨
    ((∀ e ∈ eqs, ops.tendencyOf e.head ≠ some target) ∧ ops.absent target = .skip ∧ eqs' = eqs) := by
  cases h : lastTendency ops.tendencyOf eqs target with
  | some i =>
    simp only [apply, h, Except.ok.injEq] at applied
    subst applied
    have same := lastTendency_modify ops.tendencyOf
      (fun e : Equation H T => { e with terms := e.terms ++ [term] }) (fun _ => rfl) eqs i
    obtain ⟨e, he, hd, _⟩ := lastTendency_spec ops.tendencyOf eqs target i h
    left
    refine ⟨?_, fun x ne => ?_⟩
    · simp [tendencyValue, same, h, List.getElem?_modify_eq, he, rhsValue]
    · simp only [tendencyValue, same]
      cases hx : lastTendency ops.tendencyOf eqs x with
      | none => rfl
      | some k =>
        simp only [Option.bind_some]
        by_cases ki : i = k
        · -- The same position answers both lookups only if `x = to`.
          subst ki
          obtain ⟨e', he', hd', _⟩ := lastTendency_spec ops.tendencyOf eqs x i hx
          rw [he] at he'
          cases he'
          exact absurd (Option.some.inj (hd'.symm.trans hd)) ne
        · rw [List.getElem?_modify_ne _ _ ki]
  | none =>
    have absentEverywhere := (lastTendency_none_iff ops.tendencyOf eqs target).1 h
    simp only [apply, h] at applied
    split at applied
    · simp only [Except.ok.injEq] at applied
      subst applied
      left
      obtain ⟨before, after, joined, placed⟩ := inserts ⟨ops.newHead target, [term]⟩ eqs
      rw [placed]
      subst joined
      refine ⟨?_, fun x ne => ?_⟩
      · have fresh := lastTendency_append_fresh ops.tendencyOf before after ⟨ops.newHead target, [term]⟩ target
          (newHead target) (fun e' mem => absentEverywhere e' (List.mem_append_right _ mem))
        simp [tendencyValue, fresh, h, rhsValue]
      · exact tendencyValue_insert_other ops.tendencyOf val before after _ x
          (by rw [newHead]; exact fun eq => ne (Option.some.inj eq).symm)
    · simp only [Except.ok.injEq] at applied
      exact Or.inr ⟨absentEverywhere, by assumption, applied.symm⟩
    · simp at applied

end Esm.Coupling.Couple
