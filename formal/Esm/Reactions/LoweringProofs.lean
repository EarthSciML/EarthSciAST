import Esm.Reactions.Lowering
import Esm.Reactions.Stoichiometry
import Esm.Expr.ArrayConformance

/-! The lowered reaction tree evaluates to the §7.4 mass-action tendency.

`Esm.Reactions.Lowering.speciesRhs` is the code the flatten adapter runs.
Here it runs with exact decimal coefficients (`Dec`, the JSON numbers as
written) and builds `Esm.Expr.Ast` nodes, which the model's evaluator
evaluates over the exact reals. The adapter computes the net coefficient in
binary64 (esm-libraries-spec §4.6.2 rule 2); with exact coefficients the
result is exactly the stoichiometric matrix applied to the rate vector
(`Esm.Reactions.rhs`). -/

namespace Esm.Reactions.Lowering

open Esm.Expr Esm.Closed

/-- A JSON decimal `mantissa · 10^-exponent`, kept exact. -/
structure Dec where
  mantissa : Int
  exponent : Nat

namespace Dec

def value (d : Dec) : ℚ := d.mantissa / 10 ^ d.exponent

/-- Both operands brought to the exponent `a.exponent + b.exponent`. -/
def add (a b : Dec) : Dec :=
  ⟨a.mantissa * 10 ^ b.exponent + b.mantissa * 10 ^ a.exponent, a.exponent + b.exponent⟩

def sub (a b : Dec) : Dec :=
  ⟨a.mantissa * 10 ^ b.exponent - b.mantissa * 10 ^ a.exponent, a.exponent + b.exponent⟩

/-- Exact decimal coefficient arithmetic. -/
def ops : CoeffOps Dec where
  zero := ⟨0, 0⟩
  add := add
  sub := sub
  isZero d := d.mantissa == 0
  isOne d := d.mantissa == 10 ^ d.exponent

private theorem pow_ne (e : Nat) : (10 : ℚ) ^ e ≠ 0 := pow_ne_zero _ (by norm_num)

theorem value_add (a b : Dec) : (add a b).value = a.value + b.value := by
  simp only [value, add, pow_add]
  push_cast
  field_simp [pow_ne]

theorem value_sub (a b : Dec) : (sub a b).value = a.value - b.value := by
  simp only [value, sub, pow_add]
  push_cast
  field_simp [pow_ne]

theorem value_zero : (ops.zero).value = 0 := by simp [ops, value]

theorem isZero_iff (d : Dec) : ops.isZero d = true ↔ d.value = 0 := by
  simp [ops, value]

theorem isOne_iff (d : Dec) : ops.isOne d = true ↔ d.value = 1 := by
  simp only [ops, value, beq_iff_eq]
  rw [div_eq_one_iff_eq (pow_ne _)]
  exact_mod_cast Iff.rfl

theorem real_value (d : Dec) : ((d.value : ℚ) : ℝ) = (d.mantissa : ℝ) / 10 ^ d.exponent := by
  simp [value]

end Dec

/-- The lowered tree as model expressions. -/
def astEmit : Emit Dec Ast Ast where
  rate := id
  species := .var
  power name c := .node "^" [.var name, .num c.mantissa c.exponent]
  coefficient c := .num c.mantissa c.exponent
  product := .node "*"
  sum := .node "+"

/-! ## The mass-action values -/

/-- `Sᵢ^nᵢ` with a real exponent. -/
noncomputable def factorValue (state : String → ℝ) (entry : Entry Dec) : ℝ :=
  state entry.species ^ ((entry.coefficient.value : ℚ) : ℝ)

/-- `v = k · ∏ᵢ Sᵢ^nᵢ` (§7.4). -/
noncomputable def rateLawValue (rate : Reaction Dec Ast → ℝ) (state : String → ℝ)
    (reaction : Reaction Dec Ast) : ℝ :=
  rate reaction * (reaction.substrates.map (factorValue state)).prod

/-- `Σⱼ net_stoich_X · vⱼ` over the reaction list. -/
noncomputable def tendency (rate : Reaction Dec Ast → ℝ) (state : String → ℝ) (name : String)
    (reactions : List (Reaction Dec Ast)) : ℝ :=
  (reactions.map fun reaction =>
    (((net Dec.ops name reaction).value : ℚ) : ℝ) * rateLawValue rate state reaction).sum

/-! ## Evaluation lemmas -/

private theorem foldl_mul_fin (a : ℝ) (xs : List ℝ) :
    (xs.map Num.fin).foldl Scalar.mul (Num.fin a) = Num.fin (a * xs.prod) := by
  induction xs generalizing a with
  | nil => simp
  | cons x xs ih =>
    simp only [List.map_cons, List.foldl_cons, List.prod_cons]
    change (xs.map Num.fin).foldl Scalar.mul (Num.fin (a * x)) = _
    rw [ih, mul_assoc]

private theorem foldl_add_fin (a : ℝ) (xs : List ℝ) :
    (xs.map Num.fin).foldl Scalar.add (Num.fin a) = Num.fin (a + xs.sum) := by
  induction xs generalizing a with
  | nil => simp
  | cons x xs ih =>
    simp only [List.map_cons, List.foldl_cons, List.sum_cons]
    change (xs.map Num.fin).foldl Scalar.add (Num.fin (a + x)) = _
    rw [ih, add_assoc]

private theorem mapM_asNum_fin (xs : List ℝ) :
    ((xs.map Num.fin).map Val.num).mapM (asNum (α := Num)) = .ok (xs.map Num.fin) := by
  induction xs with
  | nil => rfl
  | cons x xs ih =>
    simp only [List.map_cons, List.mapM_cons, asNum, ih]
    rfl

/-- Operands that each evaluate to a finite real. -/
theorem evalList_fin (env : Env Num) (args : List Ast) (values : List ℝ)
    (evaluated : List.Forall₂ (fun a v => eval a env = .ok (.num (.fin v))) args values) :
    evalList args env = .ok ((values.map Num.fin).map Val.num) := by
  induction evaluated with
  | nil => simp [evalList]
  | cons head _ ih =>
    rw [evalList, head, ih]
    rfl

private theorem op_mul : Op.ofString "*" = .strict .mul := rfl
private theorem op_add : Op.ofString "+" = .strict .add := rfl
private theorem op_pow : Op.ofString "^" = .strict .pow := rfl

/-- An n-ary product of finite operands is their real product. -/
theorem eval_product (env : Env Num) (args : List Ast) (values : List ℝ)
    (evaluated : List.Forall₂ (fun a v => eval a env = .ok (.num (.fin v))) args values)
    (nonempty : values ≠ []) :
    eval (.node "*" args) env = .ok (.num (.fin values.prod)) := by
  rw [eval_strict_numbers env "*" args .mul _ op_mul (by decide)
    (evalList_fin env args values evaluated)]
  obtain ⟨a, rest, rfl⟩ := List.exists_cons_of_ne_nil nonempty
  simp only [List.map_cons, applyStrict, asNum, mapM_asNum_fin, bind, Except.bind, pure,
    Except.pure, Except.map, foldl_mul_fin, List.prod_cons]

/-- An n-ary sum of finite operands is their real sum. -/
theorem eval_sum (env : Env Num) (args : List Ast) (values : List ℝ)
    (evaluated : List.Forall₂ (fun a v => eval a env = .ok (.num (.fin v))) args values)
    (nonempty : values ≠ []) :
    eval (.node "+" args) env = .ok (.num (.fin values.sum)) := by
  rw [eval_strict_numbers env "+" args .add _ op_add (by decide)
    (evalList_fin env args values evaluated)]
  obtain ⟨a, rest, rfl⟩ := List.exists_cons_of_ne_nil nonempty
  simp only [List.map_cons, applyStrict, asNum, mapM_asNum_fin, bind, Except.bind, pure,
    Except.pure, Except.map, foldl_add_fin, List.sum_cons]

theorem eval_coefficient (env : Env Num) (c : Dec) :
    eval (astEmit.coefficient c) env = .ok (.num (.fin ((c.value : ℚ) : ℝ))) := by
  simp [astEmit, eval, Lits.ofDec, Dec.real_value]

/-- A substrate factor `S^n` with a nonnegative concentration and a positive
exponent is the real power. -/
theorem eval_power (env : Env Num) (name : String) (c : Dec) (x : ℝ)
    (bound : env.lookup name = some (.num (.fin x))) (nonneg : 0 ≤ x) (positive : 0 < c.value) :
    eval (astEmit.power name c) env = .ok (.num (.fin (x ^ ((c.value : ℚ) : ℝ)))) := by
  have positiveReal : (0 : ℝ) < ((c.value : ℚ) : ℝ) := by exact_mod_cast positive
  have operands : List.Forall₂ (fun a v => eval a env = .ok (.num (.fin v)))
      [Ast.var name, Ast.num c.mantissa c.exponent] [x, ((c.value : ℚ) : ℝ)] := by
    refine .cons ?_ (.cons ?_ .nil)
    · simp [eval, bound]
    · simp [eval, Lits.ofDec, Dec.real_value]
  simp only [astEmit]
  rw [eval_strict_numbers env "^" _ .pow _ op_pow (by decide)
    (evalList_fin env _ _ operands)]
  simp only [List.map_cons, List.map_nil, applyStrict, asNum, bind, Except.bind, pure,
    Except.pure, Except.map]
  simp [Elem.pow, Esm.Expr.numPow, realPow, not_lt.2 nonneg, not_lt.2 positiveReal.le]

/-! ## The lowered tree -/

/-- Rule 1 evaluates to `v = k · ∏ᵢ Sᵢ^nᵢ`. -/
theorem eval_rateLaw (env : Env Num) (rate : Reaction Dec Ast → ℝ) (state : String → ℝ)
    (reaction : Reaction Dec Ast)
    (rateEvaluated : eval reaction.rate env = .ok (.num (.fin (rate reaction))))
    (bound : ∀ e ∈ reaction.substrates,
      env.lookup e.species = some (.num (.fin (state e.species))) ∧ 0 ≤ state e.species)
    (positive : ∀ e ∈ reaction.substrates, 0 < e.coefficient.value) :
    eval (rateLaw Dec.ops astEmit reaction) env =
      .ok (.num (.fin (rateLawValue rate state reaction))) := by
  unfold rateLawValue
  cases substrateField : reaction.substrates with
  | nil => simp [rateLaw, substrateField, astEmit, rateEvaluated]
  | cons first others =>
    rw [substrateField] at bound positive
    let factor (entry : Entry Dec) : Ast :=
      if Dec.ops.isOne entry.coefficient then astEmit.species entry.species
      else astEmit.power entry.species entry.coefficient
    have factorEval : ∀ entry ∈ first :: others,
        eval (factor entry) env = .ok (.num (.fin (factorValue state entry))) := by
      intro entry belongs
      obtain ⟨lookup, nonneg⟩ := bound entry belongs
      have pos := positive entry belongs
      simp only [factor]
      by_cases one : Dec.ops.isOne entry.coefficient = true
      · have valueOne := (Dec.isOne_iff _).1 one
        simp [one, astEmit, eval, lookup, factorValue, valueOne]
      · simp only [one, ite_false, Bool.false_eq_true]
        rw [eval_power env _ _ _ lookup nonneg pos]
        rfl
    have factors : List.Forall₂ (fun a v => eval a env = .ok (.num (.fin v)))
        ((first :: others).map factor) ((first :: others).map (factorValue state)) := by
      rw [List.forall₂_map_left_iff, List.forall₂_map_right_iff]
      exact List.forall₂_same.2 factorEval
    have := eval_product env (reaction.rate :: (first :: others).map factor)
      (rate reaction :: (first :: others).map (factorValue state)) (.cons rateEvaluated factors)
      (List.cons_ne_nil _ _)
    simp only [rateLaw, substrateField]
    simpa [astEmit, List.prod_cons, factor] using this

/-- One reaction's contribution `net_stoich_X · v`. -/
noncomputable def termValue (rate : Reaction Dec Ast → ℝ) (state : String → ℝ) (name : String)
    (reaction : Reaction Dec Ast) : ℝ :=
  (((net Dec.ops name reaction).value : ℚ) : ℝ) * rateLawValue rate state reaction

/-- Rule 3: a dropped term contributes zero; an emitted one evaluates to
`net_stoich_X · v`. -/
theorem eval_term (env : Env Num) (rate : Reaction Dec Ast → ℝ) (state : String → ℝ)
    (name : String) (reaction : Reaction Dec Ast)
    (rateLaw : eval (rateLaw Dec.ops astEmit reaction) env =
      .ok (.num (.fin (rateLawValue rate state reaction)))) :
    match term Dec.ops astEmit name (prepare Dec.ops astEmit reaction) with
    | none => termValue rate state name reaction = 0
    | some t => eval t env = .ok (.num (.fin (termValue rate state name reaction))) := by
  simp only [term, prepare, termValue]
  by_cases zero : Dec.ops.isZero (net Dec.ops name reaction) = true
  · simp only [zero, ite_true]
    rw [(Dec.isZero_iff _).1 zero]
    simp
  · by_cases one : Dec.ops.isOne (net Dec.ops name reaction) = true
    · simp only [zero, one, ite_true, ite_false, Bool.false_eq_true]
      rw [(Dec.isOne_iff _).1 one, rateLaw]
      simp
    · simp only [zero, one, ite_false, Bool.false_eq_true]
      have := eval_product env [astEmit.coefficient (net Dec.ops name reaction),
        Esm.Reactions.Lowering.rateLaw Dec.ops astEmit reaction]
        [(((net Dec.ops name reaction).value : ℚ) : ℝ), rateLawValue rate state reaction]
        (.cons (eval_coefficient env _) (.cons rateLaw .nil)) (List.cons_ne_nil _ _)
      simpa [astEmit] using this

private theorem terms_eval (env : Env Num) (rate : Reaction Dec Ast → ℝ) (state : String → ℝ)
    (name : String) (reactions : List (Reaction Dec Ast))
    (rateLaws : ∀ r ∈ reactions, eval (rateLaw Dec.ops astEmit r) env =
      .ok (.num (.fin (rateLawValue rate state r)))) :
    ∃ values : List ℝ,
      List.Forall₂ (fun a v => eval a env = .ok (.num (.fin v)))
        ((reactions.map (prepare Dec.ops astEmit)).filterMap (term Dec.ops astEmit name)) values ∧
      values.sum = tendency rate state name reactions := by
  induction reactions with
  | nil => exact ⟨[], .nil, by simp [tendency]⟩
  | cons reaction rest ih =>
    obtain ⟨values, evaluated, total⟩ := ih fun r hr => rateLaws r (List.mem_cons_of_mem _ hr)
    have head := eval_term env rate state name reaction (rateLaws reaction (List.mem_cons_self ..))
    have unfoldTendency : tendency rate state name (reaction :: rest) =
        termValue rate state name reaction + tendency rate state name rest := by
      simp [tendency, termValue]
    rw [unfoldTendency, ← total]
    revert head
    rw [List.map_cons, List.filterMap_cons]
    cases term Dec.ops astEmit name (prepare Dec.ops astEmit reaction) with
    | none => intro zero; exact ⟨values, evaluated, by simp [zero]⟩
    | some t =>
      intro evaluatedHead
      exact ⟨_ :: values, .cons evaluatedHead evaluated, by simp⟩

/-- **The lowered right-hand side of a species is its §7.4 tendency.** For
every reaction list and species, with each rate evaluating to a finite real
and each substrate bound to a nonnegative concentration with a positive
coefficient, the tree `speciesRhs` builds evaluates to
`Σⱼ net_stoich_X · kⱼ · ∏ᵢ Sᵢ^nᵢ`. When it builds no equation, that sum is 0. -/
theorem speciesRhs_eval (env : Env Num) (rate : Reaction Dec Ast → ℝ) (state : String → ℝ)
    (name : String) (reactions : List (Reaction Dec Ast))
    (rates : ∀ r ∈ reactions, eval r.rate env = .ok (.num (.fin (rate r))))
    (bound : ∀ r ∈ reactions, ∀ e ∈ r.substrates,
      env.lookup e.species = some (.num (.fin (state e.species))) ∧ 0 ≤ state e.species)
    (positive : ∀ r ∈ reactions, ∀ e ∈ r.substrates, 0 < e.coefficient.value) :
    match speciesRhs Dec.ops astEmit (reactions.map (prepare Dec.ops astEmit)) name with
    | none => tendency rate state name reactions = 0
    | some rhs => eval rhs env = .ok (.num (.fin (tendency rate state name reactions))) := by
  obtain ⟨values, evaluated, total⟩ := terms_eval env rate state name reactions fun r hr =>
    eval_rateLaw env rate state r (rates r hr) (bound r hr) (positive r hr)
  rw [← total]
  unfold speciesRhs
  cases terms : (reactions.map (prepare Dec.ops astEmit)).filterMap (term Dec.ops astEmit name) with
  | nil =>
    rw [terms] at evaluated
    cases evaluated
    rfl
  | cons first others =>
    rw [terms] at evaluated
    cases evaluated with
    | cons head rest =>
      cases rest with
      | nil => simpa using head
      | cons second more =>
        have := eval_sum env _ _ (.cons head (.cons second more)) (List.cons_ne_nil _ _)
        simpa [astEmit] using this

/-! ## The stoichiometric matrix -/

/-- A lowering entry with a positive coefficient as a term of the ODE model
(`Esm/Reactions/Stoichiometry.lean`). -/
def Entry.toTerm (entry : Entry Dec) (positive : 0 < entry.coefficient.value) :
    Esm.Reactions.Term String :=
  ⟨entry.species, entry.coefficient.value, positive⟩

/-- Every coefficient of the reaction is positive (§7.3a). -/
def Positive (reaction : Reaction Dec Ast) : Prop :=
  ∀ entry ∈ reaction.substrates ++ reaction.products, 0 < entry.coefficient.value

/-- A reaction with positive coefficients as a reaction of the ODE model. -/
def Reaction.toModel (reaction : Reaction Dec Ast) (positive : Positive reaction) :
    Esm.Reactions.Reaction String :=
  ⟨reaction.substrates.attach.map fun entry =>
      entry.1.toTerm (positive entry.1 (List.mem_append_left _ entry.2)),
    reaction.products.attach.map fun entry =>
      entry.1.toTerm (positive entry.1 (List.mem_append_right _ entry.2))⟩

private theorem map_attach_toTerm {β : Type} (side : List (Entry Dec))
    (positive : ∀ entry ∈ side, 0 < entry.coefficient.value) (g : Esm.Reactions.Term String → β)
    (g' : Entry Dec → β) (same : ∀ entry (h : 0 < entry.coefficient.value),
      g (entry.toTerm h) = g' entry) :
    (side.attach.map fun entry => entry.1.toTerm (positive entry.1 entry.2)).map g = side.map g' := by
  rw [List.map_map]
  conv_rhs => rw [← List.attach_map_subtype_val side, List.map_map]
  exact List.map_congr_left fun entry _ => same entry.1 _

private theorem foldl_sideSum (name : String) (side : List (Entry Dec)) (start : Dec) :
    (side.foldl (fun sum entry => if entry.species == name then Dec.ops.add sum entry.coefficient
      else sum) start).value =
      start.value + (side.map fun entry => if entry.species = name then entry.coefficient.value
        else 0).sum := by
  induction side generalizing start with
  | nil => simp
  | cons entry rest ih =>
    simp only [List.foldl_cons, List.map_cons, List.sum_cons]
    rw [ih]
    by_cases same : entry.species = name
    · simp only [same, beq_self_eq_true, ite_true]
      change (Dec.add start entry.coefficient).value + _ = _
      rw [Dec.value_add, add_assoc]
    · simp [same]

theorem sideSum_value (name : String) (side : List (Entry Dec)) :
    (sideSum Dec.ops name side).value =
      (side.map fun entry => if entry.species = name then entry.coefficient.value else 0).sum := by
  unfold sideSum
  rw [foldl_sideSum, Dec.value_zero, zero_add]

/-- **The lowered tendency is the stoichiometric matrix applied to the rate
vector.** With every reaction's coefficients positive, `tendency` equals
`Esm.Reactions.rhs` (no reservoirs: §4.6.1 emits no equation for one) for the
model reactions indexed by position in the list, so `speciesRhs_eval` and
`Esm.Reactions.rhs_eq_mulVec` together say the lowered tree evaluates to
`(S · v)_X`. -/
theorem tendency_eq_rhs (reactions : List (Reaction Dec Ast))
    (positive : ∀ r ∈ reactions, Positive r) (rate : Reaction Dec Ast → ℝ) (state : String → ℝ)
    (name : String) :
    tendency rate state name reactions =
      Esm.Reactions.rhs
        (fun j : Fin reactions.length =>
          reactions[j.1].toModel (positive _ (List.getElem_mem j.2)))
        (fun _ => false) (fun j => rate reactions[j.1]) state name := by
  unfold Esm.Reactions.rhs
  have summand : ∀ j : Fin reactions.length,
      ((Esm.Reactions.tendencyMatrix (fun j : Fin reactions.length =>
          reactions[j.1].toModel (positive _ (List.getElem_mem j.2))) (fun _ => false) name j : ℚ) : ℝ) *
        Esm.Reactions.massAction (reactions[j.1].toModel (positive _ (List.getElem_mem j.2)))
          (rate reactions[j.1]) state =
      termValue rate state name reactions[j.1] := by
    intro j
    have pos := positive _ (List.getElem_mem j.2)
    unfold termValue rateLawValue Esm.Reactions.massAction
    congr 1
    · simp only [Esm.Reactions.tendencyMatrix, Bool.false_eq_true, ite_false,
        Esm.Reactions.stoichiometry, Esm.Reactions.totalAt, net, Reaction.toModel]
      have count := fun (side : List (Entry Dec)) (inSide : ∀ e ∈ side, 0 < e.coefficient.value) =>
        map_attach_toTerm side inSide (fun term => if term.species = name then term.coefficient else 0)
          (fun entry => if entry.species = name then entry.coefficient.value else 0) (fun _ _ => rfl)
      rw [count _ (fun e h => pos e (List.mem_append_right _ h)),
        count _ (fun e h => pos e (List.mem_append_left _ h))]
      change _ = (((Dec.sub _ _).value : ℚ) : ℝ)
      rw [Dec.value_sub, sideSum_value, sideSum_value]
    · simp only [Reaction.toModel]
      rw [map_attach_toTerm _ (fun e h => pos e (List.mem_append_left _ h))
        (fun term => state term.species ^ (term.coefficient : ℝ)) (factorValue state)
        (fun _ _ => rfl)]
  rw [Finset.sum_congr rfl fun j _ => summand j, Fin.sum_univ_fun_getElem]
  rfl

/-- The coefficient arithmetic the proofs use is exact. -/
theorem exact_coefficient_ops :
    (∀ (name : String) (side : List (Entry Dec)), (sideSum Dec.ops name side).value =
      (side.map fun entry => if entry.species = name then entry.coefficient.value else 0).sum) ∧
    (∀ d : Dec, Dec.ops.isZero d = true ↔ d.value = 0) ∧
    (∀ d : Dec, Dec.ops.isOne d = true ↔ d.value = 1) :=
  ⟨sideSum_value, Dec.isZero_iff, Dec.isOne_iff⟩

end Esm.Reactions.Lowering
