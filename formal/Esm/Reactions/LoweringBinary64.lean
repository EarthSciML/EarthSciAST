import Esm.Reactions.LoweringProofs
import Esm.Float64

/-! Binary64 and exact coefficient arithmetic lower to the same tree when the
binary64 sums are exact.

esm-libraries-spec §4.6.2 rule 2 computes a net coefficient in binary64: each
side is a left fold of additions, then one subtraction. The proofs in
`Esm/Reactions/LoweringProofs.lean` run the lowering with exact decimal
coefficients instead. The two can differ (substrate `0.3` against products
`0.1 + 0.2` nets exactly `0` and emits no term, but about `5.55e-17` in
binary64 and emits one). Here the lowering runs with the binary64 model of
`Esm/Float64.lean` (`fadd`, `fsub`: one round-to-nearest each) and is shown to
make the same decisions and emit the same coefficients as the exact lowering
whenever every coefficient is an integer and a reaction's coefficients sum, in
magnitude, to at most `2^53`. Every partial sum and the difference are then
integers of magnitude at most `2^53`, which binary64 represents exactly.

Lean's own `Float`, which the `esm-lean flatten` adapter runs, is opaque, and
the adapter's parse of a JSON decimal into a `Float` is not modelled here. -/

namespace Esm.Reactions.Lowering

variable {C D R T : Type}

/-! ## Changing the coefficient type -/

def Entry.mapCoeff (f : C → D) (entry : Entry C) : Entry D := ⟨entry.species, f entry.coefficient⟩

def Reaction.mapCoeff (f : C → D) (reaction : Reaction C R) : Reaction D R :=
  ⟨reaction.substrates.map (Entry.mapCoeff f), reaction.products.map (Entry.mapCoeff f),
    reaction.rate⟩

/-- An emitter for coefficients of type `D`, fed coefficients of type `C`
through `f`. -/
def Emit.comap (f : C → D) (emit : Emit D R T) : Emit C R T :=
  { emit with power := fun name c => emit.power name (f c), coefficient := fun c => emit.coefficient (f c) }

/-- Two coefficient arithmetics agree on one reaction and species, through
`f`: the net coefficient carries across, and the zero and one tests decide
alike on it and on every substrate coefficient. -/
structure Agree (ops₁ : CoeffOps C) (ops₂ : CoeffOps D) (f : C → D) (name : String)
    (reaction : Reaction C R) : Prop where
  netCarries : f (net ops₁ name reaction) = net ops₂ name (reaction.mapCoeff f)
  isZero : ops₂.isZero (f (net ops₁ name reaction)) = ops₁.isZero (net ops₁ name reaction)
  isOne : ops₂.isOne (f (net ops₁ name reaction)) = ops₁.isOne (net ops₁ name reaction)
  substrateOne : ∀ entry ∈ reaction.substrates, ops₂.isOne (f entry.coefficient) = ops₁.isOne entry.coefficient

theorem rateLaw_mapCoeff (ops₁ : CoeffOps C) (ops₂ : CoeffOps D) (f : C → D) (emit : Emit D R T)
    (reaction : Reaction C R)
    (one : ∀ entry ∈ reaction.substrates, ops₂.isOne (f entry.coefficient) = ops₁.isOne entry.coefficient) :
    rateLaw ops₁ (emit.comap f) reaction = rateLaw ops₂ emit (reaction.mapCoeff f) := by
  obtain ⟨substrates, products, rate⟩ := reaction
  cases substrates with
  | nil => rfl
  | cons first rest =>
    show emit.product (emit.rate rate :: (first :: rest).map _) =
      emit.product (emit.rate rate :: ((first :: rest).map (Entry.mapCoeff f)).map _)
    rw [List.map_map]
    congr 2
    refine List.map_congr_left fun entry inAll => ?_
    have carried := one entry inAll
    simp only [Function.comp_apply, Emit.comap, Entry.mapCoeff, carried]

theorem term_mapCoeff (ops₁ : CoeffOps C) (ops₂ : CoeffOps D) (f : C → D) (emit : Emit D R T)
    (name : String) (reaction : Reaction C R) (agree : Agree ops₁ ops₂ f name reaction) :
    term ops₁ (emit.comap f) name (prepare ops₁ (emit.comap f) reaction) =
      term ops₂ emit name (prepare ops₂ emit (reaction.mapCoeff f)) := by
  simp only [term, prepare, ← agree.netCarries, agree.isZero, agree.isOne,
    rateLaw_mapCoeff ops₁ ops₂ f emit reaction agree.substrateOne]
  rfl

/-- **The lowering only depends on the decisions the arithmetic makes.** If
two coefficient arithmetics agree, through `f`, on every reaction for a
species, the lowering emits the same tree for it with either. -/
theorem speciesRhs_mapCoeff (ops₁ : CoeffOps C) (ops₂ : CoeffOps D) (f : C → D)
    (emit : Emit D R T) (reactions : List (Reaction C R)) (name : String)
    (agree : ∀ reaction ∈ reactions, Agree ops₁ ops₂ f name reaction) :
    speciesRhs ops₁ (emit.comap f) (reactions.map (prepare ops₁ (emit.comap f))) name =
      speciesRhs ops₂ emit ((reactions.map (Reaction.mapCoeff f)).map (prepare ops₂ emit)) name := by
  have same : (reactions.map (prepare ops₁ (emit.comap f))).filterMap (term ops₁ (emit.comap f) name) =
      ((reactions.map (Reaction.mapCoeff f)).map (prepare ops₂ emit)).filterMap
        (term ops₂ emit name) := by
    simp only [List.filterMap_map, Function.comp_apply]
    exact List.filterMap_congr fun reaction inReactions =>
      term_mapCoeff ops₁ ops₂ f emit name reaction (agree reaction inReactions)
  simp only [speciesRhs, same]
  rfl

/-! ## The binary64 model -/

open Classical in
/-- §4.6.2 rule 2 in the binary64 model: each addition and the subtraction
rounded once to nearest, ties to even. -/
noncomputable def binary64Ops : CoeffOps ℝ where
  zero := 0
  add := Esm.F64.fadd
  sub := Esm.F64.fsub
  isZero c := decide (c = 0)
  isOne c := decide (c = 1)

/-- A decimal coefficient as the real it denotes. -/
noncomputable def toReal (d : Dec) : ℝ := ((d.value : ℚ) : ℝ)

/-- Every coefficient of the reaction is an integer, and their magnitudes sum
to at most `2^53`. -/
def ExactInBinary64 (reaction : Reaction Dec R) : Prop :=
  (∀ entry ∈ reaction.substrates ++ reaction.products, ∃ n : ℤ, entry.coefficient.value = n) ∧
    ((reaction.substrates ++ reaction.products).map fun entry => |entry.coefficient.value|).sum ≤ 2 ^ 53

private theorem round_int {m : ℤ} (bound : |(m : ℝ)| ≤ 2 ^ 53) : Esm.F64.rn (m : ℝ) = m := by
  refine Esm.F64.rn_of_repr (Esm.F64.repr_intCast ?_)
  exact_mod_cast bound

/-- The exact sum of one side's coefficients for `name`, as a real. -/
private noncomputable def exactSide (name : String) (side : List (Entry Dec)) : ℝ :=
  ((side.map fun entry => if entry.species = name then entry.coefficient.value else 0).sum : ℚ)

private noncomputable def magnitude (side : List (Entry Dec)) : ℚ :=
  (side.map fun entry => |entry.coefficient.value|).sum

private theorem magnitude_cons (entry : Entry Dec) (rest : List (Entry Dec)) :
    magnitude (entry :: rest) = |entry.coefficient.value| + magnitude rest := by
  simp [magnitude]

private theorem magnitude_nonneg (side : List (Entry Dec)) : 0 ≤ magnitude side :=
  List.sum_nonneg fun x hx => by
    obtain ⟨e, _, rfl⟩ := List.mem_map.1 hx
    exact abs_nonneg _

/-- A binary64 left fold over integer coefficients is exact while the running
magnitude stays at most `2^53`, and its result is an integer. -/
private theorem fold_exact (name : String) (side : List (Entry Dec)) (start : ℤ)
    (integral : ∀ entry ∈ side, ∃ n : ℤ, entry.coefficient.value = n)
    (bound : |(start : ℚ)| + magnitude side ≤ 2 ^ 53) :
    (side.map (Entry.mapCoeff toReal)).foldl
        (fun sum entry => if entry.species == name then binary64Ops.add sum entry.coefficient else sum)
        (start : ℝ) = start + exactSide name side := by
  induction side generalizing start with
  | nil => simp [exactSide]
  | cons entry rest ih =>
    obtain ⟨n, hn⟩ := integral entry List.mem_cons_self
    have restIntegral := fun e (h : e ∈ rest) => integral e (List.mem_cons_of_mem _ h)
    rw [magnitude_cons, hn] at bound
    have restMagnitude := magnitude_nonneg rest
    simp only [List.map_cons, List.foldl_cons, Entry.mapCoeff, toReal, hn]
    by_cases same : entry.species = name
    · simp only [same, beq_self_eq_true, ite_true]
      have sumBound : |((start + n : ℤ) : ℚ)| + magnitude rest ≤ 2 ^ 53 := by
        push_cast
        have := abs_add_le (start : ℚ) (n : ℚ)
        linarith
      have rounded : binary64Ops.add (start : ℝ) ((n : ℚ) : ℝ) = ((start + n : ℤ) : ℝ) := by
        change Esm.F64.rn _ = _
        have : (start : ℝ) + ((n : ℚ) : ℝ) = ((start + n : ℤ) : ℝ) := by push_cast; ring
        rw [this]
        refine round_int ?_
        have : |((start + n : ℤ) : ℚ)| ≤ 2 ^ 53 := by linarith
        exact_mod_cast this
      rw [rounded, ih (start + n) restIntegral sumBound]
      simp only [exactSide, List.map_cons, List.sum_cons, same, ite_true, hn]
      push_cast
      ring
    · have differs : (entry.species == name) = false := by simpa using same
      simp only [differs, Bool.false_eq_true, ite_false]
      rw [ih start restIntegral (by have := abs_nonneg ((n : ℤ) : ℚ); linarith)]
      simp [exactSide, same]

private theorem exactSide_int (name : String) (side : List (Entry Dec))
    (integral : ∀ entry ∈ side, ∃ n : ℤ, entry.coefficient.value = n) :
    ∃ m : ℤ, (side.map fun entry => if entry.species = name then entry.coefficient.value else 0).sum = m ∧
      |(m : ℚ)| ≤ magnitude side := by
  induction side with
  | nil => exact ⟨0, by simp [magnitude]⟩
  | cons entry rest ih =>
    obtain ⟨m, hm, hb⟩ := ih fun e h => integral e (List.mem_cons_of_mem _ h)
    obtain ⟨n, hn⟩ := integral entry List.mem_cons_self
    simp only [List.map_cons, List.sum_cons, magnitude] at hb ⊢
    by_cases same : entry.species = name
    · refine ⟨n + m, by simp [same, hm, hn], ?_⟩
      push_cast
      exact (abs_add_le _ _).trans (by rw [hn]; linarith)
    · exact ⟨m, by simp [same, hm], by have := abs_nonneg entry.coefficient.value; linarith⟩

private theorem sideSum_binary64 (name : String) (side : List (Entry Dec))
    (integral : ∀ entry ∈ side, ∃ n : ℤ, entry.coefficient.value = n)
    (bound : magnitude side ≤ 2 ^ 53) :
    sideSum binary64Ops name (side.map (Entry.mapCoeff toReal)) = exactSide name side := by
  unfold sideSum
  rw [show binary64Ops.zero = ((0 : ℤ) : ℝ) by simp [binary64Ops]]
  rw [fold_exact name side 0 integral (by simpa using bound), Int.cast_zero, zero_add]

/-- Under `ExactInBinary64`, binary64 and exact arithmetic agree on the
reaction, for every species. -/
theorem agree_of_exact (name : String) (reaction : Reaction Dec R)
    (exact : ExactInBinary64 reaction) : Agree Dec.ops binary64Ops toReal name reaction := by
  obtain ⟨integral, bound⟩ := exact
  have subIntegral := fun e (h : e ∈ reaction.substrates) => integral e (List.mem_append_left _ h)
  have prodIntegral := fun e (h : e ∈ reaction.products) => integral e (List.mem_append_right _ h)
  have split : magnitude reaction.substrates + magnitude reaction.products ≤ 2 ^ 53 := by
    simpa [magnitude, List.map_append, List.sum_append] using bound
  have zeroIff : ∀ d : Dec, binary64Ops.isZero (toReal d) = Dec.ops.isZero d := fun d => by
    rw [Bool.eq_iff_iff, Dec.isZero_iff]
    simp only [binary64Ops, toReal, decide_eq_true_eq]
    exact_mod_cast Iff.rfl
  have oneIff : ∀ d : Dec, binary64Ops.isOne (toReal d) = Dec.ops.isOne d := fun d => by
    rw [Bool.eq_iff_iff, Dec.isOne_iff]
    simp only [binary64Ops, toReal, decide_eq_true_eq]
    exact_mod_cast Iff.rfl
  refine ⟨?_, zeroIff _, oneIff _, fun entry _ => oneIff _⟩
  obtain ⟨p, hp, hpb⟩ := exactSide_int name reaction.products prodIntegral
  obtain ⟨s, hs, hsb⟩ := exactSide_int name reaction.substrates subIntegral
  simp only [net, Reaction.mapCoeff]
  rw [sideSum_binary64 name _ prodIntegral (by linarith [magnitude_nonneg reaction.substrates]),
    sideSum_binary64 name _ subIntegral (by linarith [magnitude_nonneg reaction.products])]
  change toReal (Dec.sub _ _) = Esm.F64.rn _
  simp only [toReal, Dec.value_sub, sideSum_value, exactSide, hp, hs]
  have : ((p : ℚ) : ℝ) - ((s : ℚ) : ℝ) = ((p - s : ℤ) : ℝ) := by push_cast; ring
  rw [this, round_int]
  · push_cast; ring
  · have : |((p - s : ℤ) : ℚ)| ≤ 2 ^ 53 := by
      push_cast
      exact (abs_sub _ _).trans (by linarith)
    exact_mod_cast this

/-- **Binary64 and exact coefficient arithmetic lower to the same tree when
every sum is exact in binary64.** For any tree builder, a reaction list whose
coefficients are integers summing in magnitude to at most `2^53` per reaction
lowers, for every species, to the same tree under the binary64 model of
§4.6.2 rule 2 as under exact decimal arithmetic. -/
theorem speciesRhs_binary64_eq_exact (emit : Emit ℝ R T) (reactions : List (Reaction Dec R))
    (name : String) (exact : ∀ reaction ∈ reactions, ExactInBinary64 reaction) :
    speciesRhs Dec.ops (emit.comap toReal)
        (reactions.map (prepare Dec.ops (emit.comap toReal))) name =
      speciesRhs binary64Ops emit
        ((reactions.map (Reaction.mapCoeff toReal)).map (prepare binary64Ops emit)) name :=
  speciesRhs_mapCoeff _ _ _ emit reactions name fun reaction inReactions =>
    agree_of_exact name reaction (exact reaction inReactions)

end Esm.Reactions.Lowering
