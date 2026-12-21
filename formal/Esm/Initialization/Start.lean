import Mathlib.Data.List.Basic

/-! Initialization at the start of a run (esm-spec §11.4.2, §11.4.3).

`chain` finds the chain of observeds through which a name read by an
initialization equation reaches a state (`ic_reads_state` names it);
`solve` is forward substitution over an initialization system already in an
order in which it is triangular. Finding that order is not modelled.

The flatten adapter runs neither: it does not build initialization. It passes
`ic` equations through as `field_ics` and refuses `initialization_equations`
and `guesses`. These are models of the checks a building binding runs. -/

namespace Esm.Initialization

variable (observed : String → Option (List String)) (isState : String → Bool)

/-- A name read at `t0` reaches a state along `path`: the path starts at the
name, each step goes from an observed (not a state) to a name its defining
expression reads, and the path ends at a state. -/
inductive Reaches : String → List String → Prop
  | state {name} : isState name = true → Reaches name [name]
  | through {name reads next path} : isState name = false → observed name = some reads →
      next ∈ reads → Reaches next path → Reaches name (name :: path)

/-- The first chain (in read order, depth first, at most `fuel` names long)
from `name` to a state. -/
def chain : Nat → String → Option (List String)
  | 0, _ => none
  | fuel + 1, name =>
    if isState name then some [name]
    else match observed name with
      | none => none
      | some reads => reads.findSome? fun next => (chain fuel next).map (name :: ·)

/-- The chain by which an initialization right-hand side reading `reads`
reaches a state, if any: the `ic_reads_state` refusal. -/
def readsState (fuel : Nat) (reads : List String) : Option (List String) :=
  reads.findSome? (chain observed isState fuel)

theorem chain_sound : ∀ (fuel : Nat) (name : String) (path : List String),
    chain observed isState fuel name = some path → Reaches observed isState name path
  | 0, _, _, h => by simp [chain] at h
  | fuel + 1, name, path, h => by
    unfold chain at h
    by_cases s : isState name = true
    · simp only [s, ite_true, Option.some.injEq] at h
      subst h
      exact .state s
    · simp only [s, Bool.false_eq_true, ite_false] at h
      have s' : isState name = false := by simpa using s
      cases o : observed name with
      | none => simp [o] at h
      | some reads =>
        rw [o] at h
        obtain ⟨next, mem, found⟩ := List.exists_of_findSome?_eq_some h
        obtain ⟨tail, inner, rfl⟩ := Option.map_eq_some_iff.1 found
        exact .through s' o mem (chain_sound fuel next tail inner)

theorem chain_complete : ∀ (fuel : Nat) (name : String) (path : List String),
    Reaches observed isState name path → path.length ≤ fuel →
    (chain observed isState fuel name).isSome
  | 0, _, _, reaches, short => by cases reaches <;> simp at short
  | fuel + 1, name, path, reaches, short => by
    unfold chain
    cases reaches with
    | state s => simp [s]
    | @through _ reads next tail notState o mem rest =>
      simp only [notState, Bool.false_eq_true, ite_false, o]
      have inner := chain_complete fuel next tail rest (by simpa using short)
      apply List.findSome?_isSome_iff.2
      exact ⟨next, mem, by simpa using inner⟩

/-- **`ic_reads_state` is refused exactly along genuine chains.** Every chain
the check reports starts at a name the right-hand side reads, passes only
through observeds via names their definitions read, and ends at a state;
and whenever some read name reaches a state by a chain of at most `fuel`
names, the check refuses. -/
theorem readsState_spec (fuel : Nat) (reads : List String) :
    (∀ path, readsState observed isState fuel reads = some path →
      ∃ name ∈ reads, Reaches observed isState name path) ∧
    ((∃ name ∈ reads, ∃ path, Reaches observed isState name path ∧ path.length ≤ fuel) →
      (readsState observed isState fuel reads).isSome) := by
  constructor
  · intro path h
    obtain ⟨name, mem, found⟩ := List.exists_of_findSome?_eq_some h
    exact ⟨name, mem, chain_sound observed isState fuel name path found⟩
  · rintro ⟨name, mem, path, reaches, short⟩
    exact List.findSome?_isSome_iff.2
      ⟨name, mem, chain_complete observed isState fuel name path reaches short⟩

/-! ## Completeness at a sufficient depth

Every chain can be shortened to one that repeats no name, and such a chain
holds at most one name per observed plus the final state. So once `fuel`
exceeds the number of observeds, `readsState` finds a chain whenever one
exists, of any length. -/

/-- From any name on a chain, the rest of the chain is a chain. -/
theorem reaches_suffix : ∀ {name : String} {path : List String},
    Reaches observed isState name path → ∀ other ∈ path,
      ∃ rest, Reaches observed isState other rest ∧ rest <:+ path
  | _, _, .state s, other, mem => by
    rw [List.mem_singleton] at mem
    subst mem
    exact ⟨_, .state s, List.suffix_refl _⟩
  | _, _, .through notState o read rest, other, mem => by
    rcases List.mem_cons.1 mem with rfl | inRest
    · exact ⟨_, .through notState o read rest, List.suffix_refl _⟩
    · obtain ⟨tail, reaches, suffix⟩ := reaches_suffix rest other inRest
      exact ⟨tail, reaches, suffix.trans (List.suffix_cons _ _)⟩

/-- A chain that repeats no name exists wherever a chain does. -/
theorem reaches_nodup : ∀ {name : String} {path : List String},
    Reaches observed isState name path → ∃ short, Reaches observed isState name short ∧ short.Nodup
  | _, _, .state s => ⟨_, .state s, by simp⟩
  | name, _, .through notState o read rest => by
    obtain ⟨tail, reaches, distinct⟩ := reaches_nodup rest
    by_cases again : name ∈ tail
    · obtain ⟨short, back, suffix⟩ := reaches_suffix observed isState reaches name again
      exact ⟨short, back, distinct.sublist suffix.sublist⟩
    · exact ⟨_, .through notState o read reaches, List.nodup_cons.2 ⟨again, distinct⟩⟩

/-- Every name of a chain but the last is an observed. -/
theorem reaches_length : ∀ {name : String} {path : List String},
    Reaches observed isState name path →
      path.length ≤ (path.filter fun step => (observed step).isSome).length + 1
  | _, _, .state _ => by simp
  | _, _, .through _ o _ rest => by
    have := reaches_length rest
    simp only [List.filter_cons, o, Option.isSome_some, ite_true, List.length_cons]
    omega

/-- **`ic_reads_state` is complete once the depth exceeds the observeds.** If
`observeds` lists every name that has a definition, and `fuel` is more than
its length, then whenever some read name reaches a state by any chain, the
check refuses. -/
theorem readsState_complete (observeds : List String)
    (listed : ∀ name, (observed name).isSome → name ∈ observeds) (fuel : Nat)
    (deep : observeds.length < fuel) (reads : List String)
    (reaching : ∃ name ∈ reads, ∃ path, Reaches observed isState name path) :
    (readsState observed isState fuel reads).isSome := by
  obtain ⟨name, mem, path, reaches⟩ := reaching
  obtain ⟨short, reachesShort, distinct⟩ := reaches_nodup observed isState reaches
  have bound := reaches_length observed isState reachesShort
  have fits : (short.filter fun step => (observed step).isSome).length ≤ observeds.length :=
    List.Nodup.length_le_of_subset (List.Pairwise.filter _ distinct) fun step inFilter =>
      listed step (by simpa using (List.mem_filter.1 inFilter).2)
  exact (readsState_spec observed isState fuel reads).2 ⟨name, mem, short, reachesShort, by omega⟩

/-! ## Triangular initialization systems (§11.4.3) -/

section Triangular

variable {α : Type}

/-- One initialization equation `target ~ value`, its right-hand side read
from the start-of-run values of every name. -/
abbrev Equation (α : Type) := String × ((String → α) → α)

def targets (equations : List (Equation α)) : List String := equations.map Prod.fst

/-- A triangular system, in solve order: each equation's target is defined
once, and its right-hand side reads no target defined at or after it. -/
inductive Triangular : List (Equation α) → Prop
  | nil : Triangular []
  | cons {target value rest} : target ∉ targets rest →
      (∀ e e' : String → α, (∀ name, name ∉ targets ((target, value) :: rest) → e name = e' name) →
        value e = value e') →
      Triangular rest → Triangular ((target, value) :: rest)

/-- Forward substitution: evaluate each equation over the values so far. -/
def solve (start : String → α) : List (Equation α) → String → α
  | [] => start
  | (target, value) :: rest => solve (Function.update start target (value start)) rest

theorem solve_other (name : String) : ∀ (equations : List (Equation α)) (start : String → α),
    name ∉ targets equations → solve start equations name = start name
  | [], _, _ => rfl
  | (target, value) :: rest, start, fresh => by
    simp only [targets, List.map_cons, List.mem_cons, not_or] at fresh
    rw [solve, solve_other name rest _ fresh.2, Function.update_of_ne fresh.1]

/-- **Solving a triangular initialization system by substitution satisfies
every equation.** For a system listed in an order in which it is triangular
(finding that order is not modelled) and any start values, the values forward substitution
produces give each target exactly its right-hand side evaluated over those
same values, and leave every name that no equation defines at its start
value. -/
theorem solve_satisfies : ∀ (equations : List (Equation α)), Triangular equations →
    ∀ (start : String → α),
      (∀ eq ∈ equations, solve start equations eq.1 = eq.2 (solve start equations)) ∧
      ∀ name, name ∉ targets equations → solve start equations name = start name
  | [], _, start => ⟨by simp, fun _ _ => rfl⟩
  | (target, value) :: rest, .cons fresh reads triangular, start => by
    refine ⟨?_, fun name notTarget => solve_other name _ start notTarget⟩
    have later := solve_satisfies rest triangular (Function.update start target (value start))
    intro eq mem
    rcases List.mem_cons.1 mem with rfl | inRest
    · simp only [solve]
      rw [solve_other target rest _ fresh, Function.update_self]
      apply reads
      intro name notTarget
      simp only [targets, List.map_cons, List.mem_cons, not_or] at notTarget
      rw [later.2 name notTarget.2, Function.update_of_ne notTarget.1]
    · exact later.1 eq inRest

end Triangular

end Esm.Initialization
