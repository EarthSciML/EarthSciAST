import Mathlib.Data.List.Basic

/-! How an `operator_compose` entry matches equations (esm-spec §10.2,
esm-libraries-spec §4.7.1 steps 2, 3 and 5), generic in the conversion
factor.

For `"systems": [A, B]` every `translate` key names a variable of `A` and every
value a variable of `B`. Matching walks `B`'s equations, so the map is
consulted by `B`'s name: `inverse` turns the authored entries into
`B`-name ↦ (`A`-name, factor) after qualifying each bare endpoint with its own
system (a key with `A`, a value with `B`). A value that spells the `_var`
placeholder (`"_var"` or `"B._var"`) is redundant, since placeholder
expansion already matches every state of `A`, and is dropped.

`plan` decides, for each dependent variable `B`'s equations name (after
placeholder expansion), which equation of `A` it merges into: a direct
match, then a translation, then the bare-name fallback. The flatten adapter
(`Adapter/Flatten.lean`) executes the plan on JSON equations. -/

namespace Esm.Coupling.Compose

/-- One authored `translate` entry: `key` (of `A`) ↦ `value` (of `B`). -/
structure Entry (F : Type) where
  key : String
  value : String
  factor : F

/-- The name contains a `.`. -/
def hasDot (name : String) : Bool := name.toList.contains '.'

/-- The placeholder, bare or written under its system (`"_var"`, `"B._var"`). -/
def isPlaceholder (name : String) : Bool :=
  name.toList == "_var".toList || "._var".toList.isSuffixOf name.toList

/-- §10.2: a bare endpoint is resolved against its own system; one that
already contains a `.` is taken as written; `_var` is never namespaced. -/
def qualify (system name : String) : String :=
  if isPlaceholder name || hasDot name then name else system ++ "." ++ name

variable {F : Type}

/-- The map matching consults: `B`-name ↦ (`A`-name, factor), endpoints
qualified, then moved through `rename` (the spellings earlier merges kept),
placeholder values dropped. -/
def inverse (a b : String) (rename : String → String) (entries : List (Entry F)) :
    List (String × String × F) :=
  (entries.filter fun entry => !isPlaceholder entry.value).map fun entry =>
    (rename (qualify b entry.value), rename (qualify a entry.key), entry.factor)

/-- What one of `B`'s dependent variables matched. -/
structure Target (F : Type) where
  /-- The dependent variable of `A`'s equation it merges into. -/
  dep : String
  /-- The `translate` factor, when the match came from the map. -/
  factor : Option F
  /-- The match is the bare-name fallback (a name-based translation). -/
  bare : Bool

/-- The local name of a dependent variable: what follows its first `.`. -/
def localName (dep : String) : String :=
  match dep.splitOn "." with
  | [] | [_] => dep
  | _ :: rest => ".".intercalate rest

/-- Match using the caller's dependent-variable, translation and suffix lookups. -/
def findMatchWith (hasDep : String → Bool) (translation : String → Option (String × F))
    (bySuffix : String → Option String) (dep : String) : Option (Target F) :=
  if hasDep dep then some ⟨dep, none, false⟩
  else match translation dep with
    | some (target, factor) => if hasDep target then some ⟨target, some factor, false⟩ else none
    | none => (bySuffix (localName dep)).map fun target => ⟨target, none, true⟩

/-- §4.7.1 step 3: a direct match, else the translation (which, when it names
no equation of `A`, leaves the variable unmatched), else the first equation
of `A` whose dependent variable has the same local name. -/
def findMatch (aDeps : List String) (map : List (String × String × F)) (dep : String) :
    Option (Target F) :=
  findMatchWith aDeps.contains (fun name => map.lookup name)
    (fun suffix => aDeps.find? (·.endsWith ("." ++ suffix))) dep

/-- The decision for each dependent variable of `B`'s equations, in order. -/
def plan (a b : String) (rename : String → String) (aDeps : List String) (entries : List (Entry F))
    (bDeps : List String) : List (String × Option (Target F)) :=
  let map := inverse a b rename entries
  bDeps.map fun dep => (dep, findMatch aDeps map dep)

/-! ## Reporting the merge (§4.7.1 step 5) -/

/-- The tri-state `require_match`. -/
inductive RequireMatch where
  | absent
  | yes
  | no
  deriving DecidableEq, Repr

/-- What an entry's merge outcome is reported as. -/
inductive Report where
  | clean
  | partialMerge
  | noMerge
  | requireMatchUnmatched
  deriving DecidableEq, Repr

/-- The step 5 table, over the number of `B`'s equations that name a
dependent variable and the number of those that matched. -/
def report (requireMatch : RequireMatch) (authored matched : Nat) : Report :=
  if authored = 0 ∨ matched = authored then .clean
  else match requireMatch with
    | .no => .clean
    | .yes => .requireMatchUnmatched
    | .absent => if matched = 0 then .noMerge else .partialMerge

/-! ## `translate` respellings never change the plan -/

theorem inverse_placeholder (a b : String) (rename : String → String) (before after : List (Entry F))
    (entry : Entry F) (placeholder : isPlaceholder entry.value = true) :
    inverse a b rename (before ++ entry :: after) = inverse a b rename (before ++ after) := by
  simp [inverse, List.filter_append, placeholder]

theorem isPlaceholder_scoped (b : String) : isPlaceholder (b ++ "._var") = true := by
  simp only [isPlaceholder, Bool.or_eq_true]
  right
  rw [List.isSuffixOf_iff_suffix, String.toList_append]
  exact List.suffix_append _ _

/-- **A `translate` value of `_var` or `B._var` is redundant.** Inserting such
an entry anywhere in the map leaves every matching decision unchanged, for
any systems, renames, equations of `A` and dependent variables of `B`. -/
theorem plan_placeholder_redundant (a b : String) (rename : String → String) (aDeps : List String)
    (before after : List (Entry F)) (entry : Entry F) (bDeps : List String)
    (placeholder : entry.value = "_var" ∨ entry.value = b ++ "._var") :
    plan a b rename aDeps (before ++ entry :: after) bDeps = plan a b rename aDeps (before ++ after) bDeps := by
  have : isPlaceholder entry.value = true := by
    rcases placeholder with h | h
    · rw [h]; decide
    · rw [h]; exact isPlaceholder_scoped b
  simp only [plan, inverse_placeholder a b rename before after entry this]

theorem hasDot_scoped (system name : String) : hasDot (system ++ "." ++ name) = true := by
  simp [hasDot, String.toList_append]

/-- A bare endpoint and its spelling under its own system qualify alike. -/
theorem qualify_bare (system name : String) (bare : hasDot name = false)
    (notPlaceholder : isPlaceholder name = false) :
    qualify system (system ++ "." ++ name) = qualify system name := by
  simp [qualify, notPlaceholder, bare, hasDot_scoped]

/-- `"._var"` is a suffix of `b ++ "." ++ v` only when `v` is `"_var"` or
contains a `.`. -/
private theorem not_placeholder_suffix (b v : List Char) (bare : '.' ∉ v)
    (notVar : v ≠ "_var".toList) : ¬ ("._var".toList <:+ b ++ '.' :: v) := by
  intro suffix
  rw [← List.reverse_prefix] at suffix
  simp only [List.reverse_append, List.reverse_cons, List.append_assoc, List.singleton_append] at suffix
  have chars : "._var".toList = ['.', '_', 'v', 'a', 'r'] := by decide
  rw [chars] at suffix
  simp only [List.reverse_cons, List.reverse_nil, List.nil_append, List.cons_append] at suffix
  match hv : v.reverse with
  | [] => rw [hv] at suffix; simp at suffix
  | [c1] => rw [hv] at suffix; simp at suffix
  | [c1, c2] => rw [hv] at suffix; simp at suffix
  | [c1, c2, c3] => rw [hv] at suffix; simp at suffix
  | [c1, c2, c3, c4] =>
    rw [hv] at suffix
    simp only [List.cons_append, List.cons_prefix_cons, List.nil_append] at suffix
    obtain ⟨h1, h2, h3, h4, -⟩ := suffix
    subst h1 h2 h3 h4
    apply notVar
    rw [← List.reverse_reverse v, hv]
    decide
  | c1 :: c2 :: c3 :: c4 :: c5 :: rest =>
    rw [hv] at suffix
    simp only [List.cons_append, List.cons_prefix_cons] at suffix
    obtain ⟨-, -, -, -, h5, -⟩ := suffix
    subst h5
    apply bare
    rw [← List.mem_reverse, hv]
    simp

theorem isPlaceholder_qualified (b v : String) (bare : hasDot v = false)
    (notPlaceholder : isPlaceholder v = false) : isPlaceholder (b ++ "." ++ v) = false := by
  have noDot : '.' ∉ v.toList := by simpa [hasDot] using bare
  have notVar : v.toList ≠ "_var".toList := by
    intro h
    simp [isPlaceholder, h] at notPlaceholder
  simp only [isPlaceholder, Bool.or_eq_false_iff, beq_eq_false_iff_ne]
  refine ⟨?_, ?_⟩
  · intro h
    have : '.' ∈ (b ++ "." ++ v).toList := by simp [String.toList_append]
    rw [h] at this
    exact absurd this (by decide)
  · rw [Bool.eq_false_iff, ne_eq, List.isSuffixOf_iff_suffix, String.toList_append,
      String.toList_append]
    simpa using not_placeholder_suffix b.toList v.toList noDot notVar

/-- **A bare `translate` endpoint means its fully scoped spelling.** Writing an
entry's key `k` as `A.k`, or its value `v` as `B.v` (`k`, `v` with no `.`
and not the placeholder), leaves every matching decision unchanged. -/
theorem plan_bare_scoped_equivalent (a b : String) (rename : String → String)
    (aDeps : List String) (before after : List (Entry F)) (entry : Entry F) (bDeps : List String) :
    (hasDot entry.key = false → isPlaceholder entry.key = false →
      plan a b rename aDeps (before ++ { entry with key := a ++ "." ++ entry.key } :: after) bDeps =
        plan a b rename aDeps (before ++ entry :: after) bDeps) ∧
    (hasDot entry.value = false → isPlaceholder entry.value = false →
      plan a b rename aDeps (before ++ { entry with value := b ++ "." ++ entry.value } :: after) bDeps =
        plan a b rename aDeps (before ++ entry :: after) bDeps) := by
  constructor
  · intro bare notPlaceholder
    by_cases dropped : isPlaceholder entry.value = true
    · simp [plan, inverse, List.filter_append, dropped]
    · simp [plan, inverse, List.filter_append, dropped, qualify_bare a entry.key bare notPlaceholder]
  · intro bare notPlaceholder
    simp [plan, inverse, List.filter_append, notPlaceholder,
      isPlaceholder_qualified b entry.value bare notPlaceholder,
      qualify_bare b entry.value bare notPlaceholder]

private theorem lookup_skip {α β : Type} [BEq α] [LawfulBEq α] (key : α) :
    ∀ (before : List (α × β)) (rest : List (α × β)), (∀ p ∈ before, p.1 ≠ key) →
      (before ++ rest).lookup key = rest.lookup key
  | [], rest, _ => rfl
  | (k, v) :: before, rest, miss => by
    have ne : k ≠ key := miss (k, v) (List.mem_cons_self ..)
    have : (key == k) = false := by simpa [beq_iff_eq] using fun h => ne h.symm
    simp only [List.cons_append, List.lookup_cons, this]
    exact lookup_skip key before rest fun p mem => miss p (List.mem_cons_of_mem _ mem)

/-- **`translate` is consulted by `B`'s name.** When a dependent variable of
`B` has no direct match and is the qualified value of the first entry naming
it, it merges into the equation of `A` named by that entry's qualified key,
with that entry's factor, whenever `A` has one (renames being the identity). -/
theorem findMatch_translate (a b : String) (aDeps : List String) (before after : List (Entry F))
    (entry : Entry F) (dep : String)
    (first : ∀ e ∈ before, isPlaceholder e.value = false → qualify b e.value ≠ dep)
    (notPlaceholder : isPlaceholder entry.value = false) (named : qualify b entry.value = dep)
    (notDirect : dep ∉ aDeps) (target : qualify a entry.key ∈ aDeps) :
    findMatch aDeps (inverse a b id (before ++ entry :: after)) dep =
      some ⟨qualify a entry.key, some entry.factor, false⟩ := by
  have skip : ∀ p ∈ inverse a b id before, p.1 ≠ dep := by
    intro p mem
    simp only [inverse, List.mem_map, List.mem_filter, Bool.not_eq_true'] at mem
    obtain ⟨e, ⟨mem, keep⟩, rfl⟩ := mem
    exact first e mem keep
  have split : inverse a b id (before ++ entry :: after) =
      inverse a b id before ++ (dep, qualify a entry.key, entry.factor) :: inverse a b id after := by
    simp [inverse, List.filter_append, notPlaceholder, named]
  simp only [findMatch, findMatchWith, List.contains_iff_mem, notDirect, ite_false, split, lookup_skip dep _ _ skip,
    List.lookup_cons, beq_self_eq_true, target, ite_true]

end Esm.Coupling.Compose
