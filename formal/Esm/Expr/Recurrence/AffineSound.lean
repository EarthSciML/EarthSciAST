import Esm.Expr.Recurrence.Affine

/-!
# Soundness of the coefficient walk

When the walk gives an index argument a coefficient and bounds, the argument's
exact value is `coefficient · k` plus a rest within the bounds, for every binding
that keeps each index symbol in its range. This holds for the argument as
written, through its canonical form.
-/

namespace Esm.Expr.Recurrence

open Canonical.Typed
open Esm.Closed

/-! ## The walk over an expression -/

/-- `a` describes `v` when the frame symbol has the value `k`. -/
def Affine.Describes (a : Affine) (k v : ℝ) : Prop :=
  ∃ rest : ℝ, v = a.coefficient * k + rest ∧
    ∀ lo hi, a.bounds = some (lo, hi) → ∃ n : ℤ, rest = n ∧ lo ≤ n ∧ n ≤ hi

/-- Every name whose range is known has an integer value inside it. -/
def InRange (range : String → Bounds) (values : String → ℝ) : Prop :=
  ∀ name lo hi, range name = some (lo, hi) → ∃ n : ℤ, values name = n ∧ lo ≤ n ∧ n ≤ hi

namespace Affine

theorem checked_eq {a b : Affine} (h : a.checked = some b) : a = b := by
  unfold checked at h
  split at h
  · exact Option.some.inj h
  · cases h

theorem describes_constant (n : Int) (k : ℝ) : (constant n).Describes k n :=
  ⟨n, by simp [constant], fun lo hi h => by
    simp only [constant, Option.some.injEq, Prod.mk.injEq] at h
    exact ⟨n, rfl, by omega, by omega⟩⟩

theorem Describes.add {a b : Affine} {k v w : ℝ} (ha : a.Describes k v) (hb : b.Describes k w) :
    (a.add b).Describes k (v + w) := by
  obtain ⟨r, rfl, boundA⟩ := ha
  obtain ⟨s, rfl, boundB⟩ := hb
  refine ⟨r + s, by simp only [Affine.add]; push_cast; ring, fun lo hi h => ?_⟩
  obtain ⟨ca, ba⟩ := a
  obtain ⟨cb, bb⟩ := b
  cases ba with
  | none => simp [Affine.add] at h
  | some x =>
    cases bb with
    | none => simp [Affine.add] at h
    | some y =>
      obtain ⟨m, rfl, m1, m2⟩ := boundA x.1 x.2 rfl
      obtain ⟨n, rfl, n1, n2⟩ := boundB y.1 y.2 rfl
      simp only [Affine.add, Option.pure_def, Option.bind_eq_bind, Option.bind_some, Option.some.injEq, Prod.mk.injEq] at h
      exact ⟨m + n, by push_cast; ring, by omega, by omega⟩

theorem Describes.scale {a : Affine} {k v : ℝ} (n : Int) (ha : a.Describes k v) :
    (a.scale n).Describes k (n * v) := by
  obtain ⟨r, rfl, bound⟩ := ha
  refine ⟨n * r, by simp only [Affine.scale]; push_cast; ring, fun lo hi h => ?_⟩
  obtain ⟨c, b⟩ := a
  cases b with
  | none => simp [Affine.scale] at h
  | some x =>
    obtain ⟨m, rfl, m1, m2⟩ := bound x.1 x.2 rfl
    simp only [Affine.scale, Option.map_some, Option.some.injEq, Prod.mk.injEq] at h
    refine ⟨n * m, by push_cast; ring, ?_, ?_⟩
    · rw [← h.1]
      rcases le_total 0 n with hn | hn
      · exact (min_le_left _ _).trans (mul_le_mul_of_nonneg_left m1 hn)
      · exact (min_le_right _ _).trans (mul_le_mul_of_nonpos_left m2 hn)
    · rw [← h.2]
      rcases le_total 0 n with hn | hn
      · exact (mul_le_mul_of_nonneg_left m2 hn).trans (le_max_right _ _)
      · exact (mul_le_mul_of_nonpos_left m1 hn).trans (le_max_left _ _)

theorem Describes.pinned {a : Affine} {k v : ℝ} {n : Int} (ha : a.Describes k v)
    (h : a.pinned = some n) : v = n := by
  obtain ⟨r, rfl, bound⟩ := ha
  obtain ⟨c, _ | ⟨lo, hi⟩⟩ := a
  · simp [Affine.pinned] at h
  · by_cases zero : c = 0
    · subst zero
      simp only [Affine.pinned] at h
      split at h
      · cases h
        obtain ⟨m, rfl, m1, m2⟩ := bound n hi rfl
        have eq : m = n := by omega
        simp [eq]
      · cases h
    · simp [Affine.pinned, zero] at h

/-- A running result whose every step describes `op` describes the left fold. -/
private theorem describes_running {k : ℝ} {step : Affine → Affine → Affine} {op : ℝ → ℝ → ℝ}
    (sound : ∀ {a b : Affine} {v w : ℝ}, a.Describes k v → b.Describes k w →
      (step a b).Describes k (op v w)) :
    ∀ {operands : List Affine} {values : List ℝ} {acc out : Affine} {v : ℝ},
      acc.Describes k v → List.Forall₂ (fun a v => a.Describes k v) operands values →
        running step acc operands = some out → out.Describes k (values.foldl op v)
  | _, _, _, _, _, hacc, .nil, ok => by cases ok; exact hacc
  | _, _, _, _, _, hacc, .cons head tail, ok => by
    simp only [running, List.foldlM_cons, Option.bind_eq_bind, Option.bind_eq_some_iff] at ok
    obtain ⟨next, one, ok⟩ := ok
    cases checked_eq one
    have := describes_running sound (sound hacc head) tail ok
    exact this

theorem Describes.sub {a b : Affine} {k v w : ℝ} (ha : a.Describes k v) (hb : b.Describes k w) :
    (a.sub b).Describes k (v - w) := by
  have := ha.add (hb.scale (-1))
  rwa [show v + ((-1 : ℤ) : ℝ) * w = v - w by push_cast; ring] at this

private theorem foldl_add_eq (values : List ℝ) (v : ℝ) :
    values.foldl (· + ·) v = v + values.sum := by
  induction values generalizing v with
  | nil => simp
  | cons w rest ih => rw [List.foldl_cons, ih, List.sum_cons, add_assoc]

private theorem foldl_sub_eq (values : List ℝ) (v : ℝ) :
    values.foldl (· - ·) v = v - values.sum := by
  induction values generalizing v with
  | nil => simp
  | cons w rest ih => rw [List.foldl_cons, ih, List.sum_cons, sub_sub]

private theorem running_product {ns : List Int} {acc out : Int}
    (ok : ns.foldlM (fun acc n => if int64 (acc * n) then some (acc * n) else none) acc = some out) :
    out = acc * ns.prod := by
  induction ns generalizing acc with
  | nil => cases ok; simp
  | cons n rest ih =>
    simp only [List.foldlM_cons, Option.bind_eq_bind, Option.bind_eq_some_iff] at ok
    obtain ⟨next, one, ok⟩ := ok
    split at one
    · cases one; rw [ih ok, List.prod_cons, mul_assoc]
    · cases one

private theorem pinnedProduct_eq {ns : List Int} {factor : Int}
    (ok : pinnedProduct ns = some factor) : factor = ns.prod := by
  cases ns with
  | nil => cases ok; rfl
  | cons n rest => rw [running_product ok, List.prod_cons]

/-- The product of all operands is the pinned factor times the others. -/
private theorem product_split {k : ℝ} {operands : List Affine} {values : List ℝ}
    (h : List.Forall₂ (fun a v => a.Describes k v) operands values) :
    ∃ others : List ℝ,
      List.Forall₂ (fun a v => a.Describes k v) (operands.filter fun a => a.pinned.isNone) others ∧
        values.prod = ((operands.filterMap Affine.pinned).prod : ℤ) * others.prod := by
  induction h with
  | nil => exact ⟨[], by simp, by simp⟩
  | @cons a v operands values head tail ih =>
    obtain ⟨others, described, product⟩ := ih
    cases pin : a.pinned with
    | none =>
      refine ⟨v :: others, by simpa [pin] using ⟨head, described⟩, ?_⟩
      simp [pin, product]
      ring
    | some n =>
      refine ⟨others, by simpa [pin] using described, ?_⟩
      simp [pin, product, head.pinned pin]
      ring

theorem describes_product {k : ℝ} {operands : List Affine} {values : List ℝ} {a : Affine}
    (h : List.Forall₂ (fun a v => a.Describes k v) operands values)
    (ok : product operands = some a) : a.Describes k values.prod := by
  obtain ⟨others, described, product⟩ := product_split h
  simp only [Affine.product, Option.bind_eq_bind, Option.bind_eq_some_iff] at ok
  obtain ⟨factor, pinnedOk, ok⟩ := ok
  rw [product, ← pinnedProduct_eq pinnedOk]
  split at ok
  · rename_i none
    rw [none] at described
    cases described
    cases ok
    rw [List.prod_nil, mul_one]
    exact describes_constant _ k
  · rename_i single
    rw [single] at described
    obtain _ | ⟨head, tail⟩ := described
    cases tail
    cases ok
    rw [List.prod_singleton]
    exact head.scale _
  · cases ok

/-- A left fold whose result the walk accepts has every partial result in the
signed 64-bit range. -/
private theorem running_prefix {step : Affine → Affine → Affine} : ∀ {rest : List Affine}
    {first out : Affine}, running step first rest = some out → ∀ n, 0 < n → n ≤ rest.length →
      ((rest.take n).foldl step first).checked = some ((rest.take n).foldl step first)
  | [], _, _, _, n, positive, short => by simp at short; omega
  | b :: rest, first, out, ok, n + 1, _, short => by
    simp only [running, List.foldlM_cons, Option.bind_eq_bind, Option.bind_eq_some_iff] at ok
    obtain ⟨next, one, ok⟩ := ok
    cases checked_eq one
    cases n with
    | zero => exact one
    | succ n => exact running_prefix (rest := rest) ok (n + 1) (by omega) (by simpa using short)

/-- **The walk refuses an overflowing partial result.** If the walk accepts a `+`
or an n-ary `-`, the running result over its operands in order, from the first,
fits in signed 64 bits at every step. -/
theorem combine_partials_fit {op : String} {first : Affine} {rest : List Affine} {out : Affine}
    (operator : op = "+" ∨ op = "-" ∧ rest ≠ []) (ok : combine op (first :: rest) = some out)
    (n : Nat) (positive : 0 < n) (short : n ≤ rest.length) :
    let partialResult := (rest.take n).foldl (if op = "+" then add else sub) first
    partialResult.checked = some partialResult := by
  obtain rfl | ⟨rfl, more⟩ := operator
  · exact running_prefix ok n positive short
  · obtain ⟨second, others, rfl⟩ := List.exists_cons_of_ne_nil more
    exact running_prefix ok n positive short

end Affine

theorem integral_denotes {literal : Literal} {n m : Int} (h : literal.Denotes n)
    (ok : integral literal = some m) : m = n := by
  have value := polynomialValue_number (K := ℚ) (fun _ => 0) h
  cases literal with
  | int k =>
    cases ok
    have := h.2
    simpa [Literal.ratio] using this
  | float negative s e =>
    obtain ⟨_, eq⟩ := h
    simp only [integral, Option.map_eq_some_iff] at ok
    obtain ⟨magnitude, found, rfl⟩ := ok
    simp only [Literal.ratio] at eq
    split at found
    · rename_i nonneg
      cases found
      have zero : (-e).toNat = 0 := by omega
      cases negative <;> simp [zero] at eq ⊢ <;> omega
    · rename_i negativeExponent
      split at found
      · rename_i divides
        cases found
        have zero : e.toNat = 0 := by omega
        have split : (s : Int) = (s / 2 ^ (-e).toNat : Nat) * (2 ^ (-e).toNat : Nat) := by
          exact_mod_cast (Nat.div_mul_cancel (Nat.dvd_of_mod_eq_zero divides)).symm
        have positive : ((2 ^ (-e).toNat : Nat) : Int) ≠ 0 := by positivity
        cases negative
        · simp only [zero, pow_zero, Nat.cast_one, mul_one, Bool.false_eq_true, ite_false] at eq ⊢
          exact mul_right_cancel₀ positive (split.symm.trans eq)
        · simp only [zero, pow_zero, Nat.cast_one, mul_one, ite_true] at eq ⊢
          exact mul_right_cancel₀ positive (by rw [neg_mul, ← split, eq])
      · cases found

mutual

/-- The walk describes the exact value of an integer arithmetic expression. -/
theorem walk_describes {frame : String} {range : String → Bounds} {values : String → ℝ}
    (inRange : InRange range values) : ∀ (e : Expression) {a : Affine}, IntegerArithmetic e →
      walk frame range e = some a → a.Describes (values frame) (polynomialValue values e)
  | .number literal, a, arithmetic, ok => by
    obtain ⟨n, h⟩ : ∃ n, literal.Denotes n := by cases arithmetic; exact ⟨_, ‹_›⟩
    simp only [walk, Option.bind_eq_bind, Option.bind_eq_some_iff] at ok
    obtain ⟨m, found, ok⟩ := ok
    rw [← Affine.checked_eq ok, integral_denotes h found, polynomialValue_number values h]
    exact Affine.describes_constant n _
  | .reference name, a, _, ok => by
    rw [polynomialValue]
    unfold walk at ok
    split at ok
    · rename_i eq
      cases ok
      subst eq
      exact ⟨0, by simp, fun lo hi h => by
        simp only [Option.some.injEq, Prod.mk.injEq] at h
        exact ⟨0, by simp, by omega, by omega⟩⟩
    · rw [← Affine.checked_eq ok]
      exact ⟨values name, by simp, fun lo hi h => inRange name lo hi h⟩
  | .node op args (_ :: _), a, _, ok => by simp [walk] at ok
  | .node op args [], a, arithmetic, ok => by
    simp only [walk, Option.bind_eq_bind, Option.bind_eq_some_iff] at ok
    obtain ⟨operands, walked, combined, combine, ok⟩ := ok
    rw [← Affine.checked_eq ok]
    cases arithmetic with
    | node _ operator terms =>
      have described := walkList_describes inRange args terms walked
      unfold Affine.combine at combine
      split at combine
      · rename_i eq
        subst eq
        rw [polynomialValue_add]
        generalize args.map (polynomialValue values) = operandValues at described ⊢
        cases described with
        | nil =>
          cases combine
          simpa using Affine.describes_constant 0 (values frame)
        | cons head tail =>
          rw [List.sum_cons, ← Affine.foldl_add_eq]
          exact Affine.describes_running Affine.Describes.add head tail combine
      · split at combine
        · rename_i eq
          subst eq
          rw [polynomialValue_sub]
          generalize args.map (polynomialValue values) = operandValues at described ⊢
          cases described with
          | nil => cases combine
          | cons head tail =>
            cases tail with
            | nil =>
              cases combine
              simpa [differenceValue] using head.scale (-1)
            | cons second rest =>
              have := Affine.describes_running Affine.Describes.sub head (.cons second rest) combine
              rw [Affine.foldl_sub_eq] at this
              exact this
        · split at combine
          · rename_i eq
            subst eq
            rw [polynomialValue_mul]
            exact Affine.describes_product described combine
          · cases combine

theorem walkList_describes {frame : String} {range : String → Bounds} {values : String → ℝ}
    (inRange : InRange range values) : ∀ (args : List Expression) {operands : List Affine},
      (∀ a ∈ args, IntegerArithmetic a) → walkList frame range args = some operands →
        List.Forall₂ (fun a v => a.Describes (values frame) v) operands (args.map (polynomialValue values))
  | [], _, _, ok => by cases ok; exact .nil
  | e :: rest, _, terms, ok => by
    simp only [walkList, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def,
      Option.some.injEq] at ok
    obtain ⟨a, head, as, tail, rfl⟩ := ok
    exact .cons (walk_describes inRange e (terms e (by simp)) head)
      (walkList_describes inRange rest (fun a h => terms a (by simp [h])) tail)

end

/-! ## Index arguments as written -/

/-- Index arguments made of names bound to numbers, literals that denote integers
of magnitude at most `2^53`, and `+`, `*`, `-` and `neg`. -/
inductive IndexArithmetic (env : Env Num) : Ast → Prop where
  | num (m : Int) (e : Nat) (n : Int) (small : n.natAbs ≤ 2 ^ 53) (value : m = n * 10 ^ e) :
      IndexArithmetic env (.num m e)
  | var (name : String) (r : ℝ) (bound : env.lookup name = some (.num (.fin r))) :
      IndexArithmetic env (.var name)
  | node {op : String} (args : List Ast)
      (operator : (op = "+" ∨ op = "*" ∨ op = "-") ∧ args ≠ [] ∨ op = "neg" ∧ args.length = 1)
      (terms : ∀ a ∈ args, IndexArithmetic env a) : IndexArithmetic env (.node op args)

/-- The real number a name is bound to, 0 for one that is not. -/
def realValue (env : Env Num) (name : String) : ℝ :=
  match env.lookup name with
  | some (.num (.fin r)) => r
  | _ => 0

private theorem floatLiteral_denotes {n : Int} {k : Nat} {literal : Literal} (small : n.natAbs ≤ 2 ^ 53)
    (positive : 0 < k) (sign : Bool) (hs : sign = decide (n * k < 0))
    (h : floatLiteral sign (n * k).natAbs k = some literal) : literal.Denotes n := by
  have magnitude : (n * (k : Int)).natAbs = n.natAbs * k := by simp [Int.natAbs_mul]
  rw [floatLiteral, magnitude, Nat.mul_mod_left, Nat.mul_div_cancel _ positive] at h
  simp only [small, and_self, ite_true, Option.some.injEq] at h
  subst h
  have := Literal.denotes_float (negative := sign) small
  have eq : (if sign then -(n.natAbs : Int) else n.natAbs) = n := by
    have cast : (0 : Int) < k := by exact_mod_cast positive
    subst hs
    by_cases neg : n < 0
    · have sign : n * (k : Int) < 0 := mul_neg_of_neg_of_pos neg cast
      simp only [sign, decide_true, ite_true]
      omega
    · have sign : ¬ n * (k : Int) < 0 := not_lt.mpr (mul_nonneg (by omega) cast.le)
      simp only [sign, decide_false, Bool.false_eq_true, ite_false]
      omega
  rwa [eq] at this

private theorem roundFloat_exact : ExactRound roundFloat := by
  intro n literal small h
  have := floatLiteral_denotes (n := n) (k := 1) small one_pos (decide (n < 0)) (by simp)
    (by simpa [roundFloat] using h)
  exact this

private theorem foldl_add (us : List ℝ) (u : ℝ) :
    (us.map Num.fin).foldl Scalar.add (Num.fin u) = Num.fin (u + us.sum) := by
  induction us generalizing u with
  | nil => simp
  | cons v us ih => simpa [add_assoc] using ih (u + v)

private theorem foldl_mul (us : List ℝ) (u : ℝ) :
    (us.map Num.fin).foldl Scalar.mul (Num.fin u) = Num.fin (u * us.prod) := by
  induction us generalizing u with
  | nil => simp
  | cons v us ih => simpa [mul_assoc] using ih (u * v)

private theorem foldl_sub (us : List ℝ) (u : ℝ) :
    (us.map Num.fin).foldl Scalar.sub (Num.fin u) = Num.fin (u - us.sum) := by
  induction us generalizing u with
  | nil => simp
  | cons v us ih => simpa [sub_sub] using ih (u - v)

private def numbers (values : List ℝ) : List (Val Num) := values.map fun r => .num (.fin r)

private theorem mapM_asNum (values : List ℝ) :
    (numbers values).mapM asNum = .ok (values.map Num.fin) := by
  induction values with
  | nil => rfl
  | cons v rest ih =>
    simp only [numbers] at ih ⊢
    simp [List.mapM_cons, asNum, ih, bind, Except.bind, pure, Except.pure]

private theorem hasInf_numbers (values : List ℝ) : hasInf (numbers values) = false := by
  induction values with
  | nil => rfl
  | cons v rest ih => exact ih

private theorem any_numbers (values : List ℝ) :
    (numbers values).any (fun v => v.arrayData.isSome) = false := by
  induction values with
  | nil => rfl
  | cons v rest ih => exact ih

/-- A strict operator on scalars takes the scalar path. -/
private theorem eval_strict {env : Env Num} {op : String} {o : StrictOp} {args : List Ast} {values : List ℝ}
    {result : ℝ} (name : Op.ofString op = .strict o) (notIndex : o ≠ .index)
    (operands : evalList args env = .ok (numbers values))
    (applied : applyStrict o (numbers values) = .ok (.fin result)) :
    eval (.node op args) env = .ok (.num (.fin result)) := by
  have whole : applyWholeStrict o (numbers values) = .ok (.num (.fin result)) := by
    cases values with
    | nil => simp only [numbers, List.map_nil] at applied ⊢; simp [applyWholeStrict, applied, bind, Except.bind, pure, Except.pure]
    | cons v rest =>
      have any := any_numbers (v :: rest)
      have inf := hasInf_numbers (v :: rest)
      simp only [numbers, List.map_cons] at applied any inf ⊢
      simp only [applyWholeStrict, any, inf, applied, beq_eq_false_iff_ne.mpr notIndex]
      simp [bind, Except.bind, pure, Except.pure]
  simp only [eval, name, notIndex, ite_false, operands]
  simp [bind, Except.bind, whole, elementwiseResult, pure, Except.pure]

mutual

/-- An index argument, its typed tree and its evaluation have one exact value. -/
theorem typed_value {env : Env Num} : ∀ (e : Ast) {t : Expression}, IndexArithmetic env e →
    typed e = some t → IntegerArithmetic t ∧
      eval e env = .ok (.num (.fin (polynomialValue (realValue env) t)))
  | .num m e, t, h, ok => by
    cases h with
    | num _ _ n small value =>
      have denotes : ∃ literal, t = .number literal ∧ literal.Denotes n := by
        cases e with
        | zero =>
          simp only [typed, Option.some.injEq] at ok
          exact ⟨_, ok.symm, by
            simp only [pow_zero, mul_one] at value
            subst value
            exact Literal.denotes_int small⟩
        | succ e =>
          simp only [typed, Option.map_eq_map, Option.map_eq_some_iff] at ok
          obtain ⟨literal, found, rfl⟩ := ok
          refine ⟨literal, rfl, floatLiteral_denotes (k := 10 ^ (e + 1)) small (by positivity) _ rfl ?_⟩
          have cast : m = n * ((10 ^ (e + 1) : Nat) : Int) := by exact_mod_cast value
          rwa [cast] at found
      obtain ⟨literal, rfl, denotes⟩ := denotes
      refine ⟨.number _ _ denotes, ?_⟩
      rw [polynomialValue_number _ denotes]
      simp [eval, Lits.ofDec, value]
  | .var name, t, h, ok => by
    cases h with
    | var _ r bound =>
      cases ok
      exact ⟨.reference _, by simp [eval, bound, polynomialValue, realValue]⟩
  | .node op args, t, h, ok => by
    simp only [typed, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def,
      Option.some.injEq] at ok
    obtain ⟨ts, list, rfl⟩ := ok
    cases h with
    | node _ operator terms =>
      obtain ⟨arithmetic, lengths, values⟩ := typedList_value args terms list
      refine ⟨.node ts ?_ arithmetic, ?_⟩
      · have empty : ts = [] ↔ args = [] := by
          rw [← List.length_eq_zero_iff, ← List.length_eq_zero_iff, lengths]
        rcases operator with ⟨rfl | rfl | rfl, nonempty⟩ | ⟨rfl, one⟩
        · simp
        · simp
        · simp [empty, nonempty]
        · simp [lengths, one]
      · rw [show (ts.map fun t => (.num (.fin (polynomialValue (realValue env) t)) : Val Num)) =
            numbers (ts.map (polynomialValue (realValue env))) by simp [numbers]] at values
        have count : (ts.map (polynomialValue (realValue env))).length = args.length := by simp [lengths]
        rcases operator with ⟨rfl | rfl | rfl, nonempty⟩ | ⟨rfl, one⟩
        · rw [polynomialValue_add]
          generalize ts.map (polynomialValue (realValue env)) = vs at values count ⊢
          refine eval_strict (o := .add) rfl (by decide) values ?_
          obtain _ | ⟨v, rest⟩ := vs
          · exact absurd (List.length_eq_zero_iff.mp count.symm) nonempty
          · change (do let us ← (numbers rest).mapM asNum; return us.foldl Scalar.add (Num.fin v)) = _
            rw [mapM_asNum]
            exact congrArg Except.ok (foldl_add rest v)
        · rw [polynomialValue_mul]
          generalize ts.map (polynomialValue (realValue env)) = vs at values count ⊢
          refine eval_strict (o := .mul) rfl (by decide) values ?_
          obtain _ | ⟨v, rest⟩ := vs
          · exact absurd (List.length_eq_zero_iff.mp count.symm) nonempty
          · change (do let us ← (numbers rest).mapM asNum; return us.foldl Scalar.mul (Num.fin v)) = _
            rw [mapM_asNum]
            exact congrArg Except.ok (foldl_mul rest v)
        · rw [polynomialValue_sub]
          generalize ts.map (polynomialValue (realValue env)) = vs at values count ⊢
          refine eval_strict (o := .sub) rfl (by decide) values ?_
          obtain _ | ⟨v, _ | ⟨w, rest⟩⟩ := vs
          · exact absurd (List.length_eq_zero_iff.mp count.symm) nonempty
          · rfl
          · change (do let us ← (numbers (w :: rest)).mapM asNum; return us.foldl Scalar.sub (Num.fin v)) = _
            rw [mapM_asNum]
            exact congrArg Except.ok (foldl_sub (w :: rest) v)
        · rw [polynomialValue_neg]
          generalize ts.map (polynomialValue (realValue env)) = vs at values count ⊢
          refine eval_strict (o := .neg) rfl (by decide) values ?_
          obtain ⟨v, rfl⟩ := List.length_eq_one_iff.mp (count.trans one)
          rfl
  | .const _, _, h, _ | .array _ _, _, h, _ | .faq _ _ _ _ _, _, h, _ | .faqWhere _ _ _ _ _ _, _, h, _
  | .faqJoin _ _ _ _ _ _ _, _, h, _ | .apply _ _, _, h, _ => by cases h

theorem typedList_value {env : Env Num} : ∀ (args : List Ast) {ts : List Expression},
    (∀ a ∈ args, IndexArithmetic env a) → typedList args = some ts →
      (∀ t ∈ ts, IntegerArithmetic t) ∧ ts.length = args.length ∧
        evalList args env = .ok (ts.map fun t => .num (.fin (polynomialValue (realValue env) t)))
  | [], _, _, ok => by cases ok; simp [evalList]
  | a :: rest, _, terms, ok => by
    simp only [typedList, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def,
      Option.some.injEq] at ok
    obtain ⟨t, head, ts, tail, rfl⟩ := ok
    obtain ⟨headArithmetic, headValue⟩ := typed_value a (terms a (by simp)) head
    obtain ⟨tailArithmetic, length, tailValue⟩ := typedList_value rest (fun a h => terms a (by simp [h])) tail
    exact ⟨by simpa using ⟨headArithmetic, tailArithmetic⟩, by simp [length],
      by simp [evalList, headValue, tailValue, bind, Except.bind, pure, Except.pure]⟩

end

/-- **Soundness of the coefficient walk.** For an index argument written with
`IndexArithmetic`, if the walk of its canonical form gives a coefficient and
bounds, then evaluating the argument in exact arithmetic gives
`coefficient · k` plus a rest that is an integer within the bounds when they are
known, for every binding that keeps each symbol with a known range in it. -/
theorem indexAffine_sound {env : Env Num} {frame : String} {range : String → Bounds} {arg : Ast}
    {a : Affine} (written : IndexArithmetic env arg) (inRange : InRange range (realValue env))
    (ok : indexAffine frame range arg = some a) :
    ∃ v : ℝ, eval arg env = .ok (.num (.fin v)) ∧ a.Describes (realValue env frame) v := by
  simp only [indexAffine, canonicalIndex, Option.bind_eq_bind, Option.bind_eq_some_iff] at ok
  obtain ⟨canonical, ⟨t, typedOk, canonicalOk⟩, walked⟩ := ok
  obtain ⟨arithmetic, value⟩ := typed_value arg written typedOk
  have canonicalOk : canonicalize Expression.render roundFloat "" t = .ok canonical := by
    cases h : canonicalize Expression.render roundFloat "" t with
    | error e => rw [h] at canonicalOk; cases canonicalOk
    | ok c => rw [h] at canonicalOk; cases canonicalOk; rfl
  obtain ⟨closed, preserved⟩ :=
    canonicalize_preserves_integer _ roundFloat_exact (realValue env) _ _ _ canonicalOk arithmetic
  exact ⟨_, value, preserved ▸ walk_describes inRange canonical closed walked⟩

/-! ## The lag -/

/-- What a row of the *Admitted lag* table says of the lag's exact value. -/
def Lag.Holds (value : ℝ) : Lag → Prop
  | .same => value = 0
  | .later => value ≤ 0
  | .earlier most => 1 ≤ value ∧ value ≤ most
  | .unproven (some most) => value ≤ most
  | .unproven none => True

/-- The table's row for an index argument is true of `k − argument` for every
in-range binding, and an integer lag comes from an integer argument. -/
theorem lag_sound {env : Env Num} {frame : String} {range : String → Bounds} {arg : Ast}
    {lag : Lag} (written : IndexArithmetic env arg) (inRange : InRange range (realValue env))
    (ok : (indexAffine frame range arg).bind Lag.ofAffine = some lag) :
    ∃ v : ℝ, eval arg env = .ok (.num (.fin v)) ∧ lag.Holds (realValue env frame - v) ∧
      (lag ≠ .unproven none → ∃ n : ℤ, realValue env frame - v = n) := by
  obtain ⟨a, walked, row⟩ := Option.bind_eq_some_iff.mp ok
  obtain ⟨v, value, rest, rfl, bounded⟩ := indexAffine_sound written inRange walked
  refine ⟨_, value, ?_⟩
  unfold Lag.ofAffine at row
  split at row
  · cases row
  · rename_i one
    have one : a.coefficient = 1 := not_not.mp one
    have eq : realValue env frame - (a.coefficient * realValue env frame + rest) = -rest := by
      rw [one]; push_cast; ring
    rw [eq]
    split at row
    · cases row; simp [Lag.Holds]
    · rename_i lo hi known
      obtain ⟨n, rfl, low, high⟩ := bounded lo hi known
      refine ⟨?_, fun _ => ⟨-n, by simp⟩⟩
      have low : (lo : ℝ) ≤ n := by exact_mod_cast low
      have high : (n : ℝ) ≤ hi := by exact_mod_cast high
      split at row
      · rename_i zero
        cases row
        have : n = 0 := by omega
        simp [Lag.Holds, this]
      · split at row
        · rename_i nonneg
          cases row
          have : (0 : ℝ) ≤ lo := by exact_mod_cast (by omega : (0 : ℤ) ≤ lo)
          simp only [Lag.Holds]; linarith
        · split at row
          · rename_i earlier
            cases row
            have : (hi : ℝ) ≤ -1 := by exact_mod_cast (by omega : hi ≤ (-1 : ℤ))
            simp only [Lag.Holds]; push_cast; constructor <;> linarith
          · cases row
            simp only [Lag.Holds]; push_cast; linarith

end Esm.Expr.Recurrence
