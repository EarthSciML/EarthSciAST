import Mathlib.Data.List.Basic
import Std.Data.HashSet.Lemmas

/-! Initialization at the start of a run (esm-spec §11.4.2, §11.4.3).

`chain` finds the chain of observeds through which a name read by an
initialization equation reaches a state (`ic_reads_state` names it);
`solve` is forward substitution over a triangular initialization system.
Neither is run by the flatten adapter, which carries initialization
equations through without building them. -/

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

private abbrev Misses := Std.HashSet (Nat × String)

private def findWithCache (search : String → Misses → Option (List String) × Misses) :
    List String → Misses → Option (List String) × Misses
  | [], cache => (none, cache)
  | name :: rest, cache =>
    match search name cache with
    | (some path, cache) => (some path, cache)
    | (none, cache) => findWithCache search rest cache

private def chainCached : Nat → String → Misses → Option (List String) × Misses
  | 0, _, cache => (none, cache)
  | fuel + 1, name, cache =>
    if (fuel + 1, name) ∈ cache then (none, cache)
    else if isState name then (some [name], cache)
    else
      let (path, cache) := findWithCache (chainCached fuel) ((observed name).getD []) cache
      match path with
      | some path => (some (name :: path), cache)
      | none => (none, cache.insert (fuel + 1, name))

private def ValidCache (cache : Misses) : Prop :=
  ∀ key ∈ cache, chain observed isState key.1 key.2 = none

private theorem findWithCache_spec (search : String → Misses → Option (List String) × Misses)
    (expected : String → Option (List String))
    (valid : ∀ name cache, ValidCache observed isState cache →
      (search name cache).1 = expected name ∧ ValidCache observed isState (search name cache).2) :
    ∀ reads cache, ValidCache observed isState cache →
      (findWithCache search reads cache).1 = reads.findSome? expected ∧
      ValidCache observed isState (findWithCache search reads cache).2
  | [], cache, sound => ⟨rfl, sound⟩
  | name :: rest, cache, sound => by
    have h := valid name cache sound
    cases result : search name cache with
    | mk path next =>
      rw [result] at h
      cases path with
      | none =>
        simpa [findWithCache, result, List.findSome?, ← h.1] using findWithCache_spec
          search expected valid rest next h.2
      | some path =>
        simpa [findWithCache, result, List.findSome?, ← h.1] using h.2

private theorem chainCached_spec :
    ∀ fuel name cache, ValidCache observed isState cache →
      (chainCached observed isState fuel name cache).1 = chain observed isState fuel name ∧
      ValidCache observed isState (chainCached observed isState fuel name cache).2
  | 0, _, _, sound => ⟨rfl, sound⟩
  | fuel + 1, name, cache, sound => by
    rw [chainCached]
    split
    · rename_i hit
      exact ⟨(sound _ hit).symm, sound⟩
    split
    · rename_i state
      exact ⟨by simp [chain, state], sound⟩
    rename_i notState
    have h := findWithCache_spec observed isState (chainCached observed isState fuel)
      (chain observed isState fuel) (chainCached_spec fuel) ((observed name).getD []) cache sound
    have expected : chain observed isState (fuel + 1) name =
        (((observed name).getD []).findSome? (chain observed isState fuel)).map (name :: ·) := by
      simp only [chain, notState]
      cases observed name <;> simp [Function.comp_def]
    cases result : findWithCache (chainCached observed isState fuel) ((observed name).getD []) cache with
    | mk path next =>
      rw [result] at h
      rw [expected, ← h.1]
      cases path with
      | some path => exact ⟨rfl, h.2⟩
      | none =>
        refine ⟨rfl, ?_⟩
        intro key mem
        rcases Std.HashSet.mem_insert.mp mem with fresh | old
        · have eq := beq_iff_eq.mp fresh
          subst key
          simp [expected, ← h.1]
        · exact h.2 key old

private theorem emptyValid : ValidCache observed isState (∅ : Misses) := by
  intro key mem
  simp at mem

private def chainFromEmpty (fuel : Nat) (name : String) : Option (List String) :=
  (chainCached observed isState fuel name ∅).1

@[csimp] private theorem chain_eq_cached : @chain = @chainFromEmpty := by
  funext observed isState fuel name
  exact (chainCached_spec observed isState fuel name ∅ (emptyValid observed isState)).1.symm

private def readsStateCached (fuel : Nat) (reads : List String) : Option (List String) :=
  (findWithCache (chainCached observed isState fuel) reads ∅).1

/-- Use the same bounded depth-first search at runtime, reusing failed subsearches. -/
@[csimp] theorem readsState_eq_cached : @readsState = @readsStateCached := by
  funext observed isState fuel reads
  exact (findWithCache_spec observed isState _ _ (chainCached_spec observed isState fuel)
    reads ∅ (emptyValid observed isState)).1.symm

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
every equation.** For any start values, the values forward substitution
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
