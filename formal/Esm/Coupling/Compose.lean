import Mathlib.Data.List.Basic
import Std.Data.HashMap.Lemmas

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

/-- One authored `translate` entry of an `operator_compose` with `"systems": [A, B]`.
The key names a variable of `A`, the value a variable of `B`, and the factor
converts `B`'s contribution (`1` when none is written). -/
structure Entry (F : Type) where
  key : String
  value : String
  factor : F

/-- The name contains a `.`. -/
def hasDot (name : String) : Bool := name.toList.contains '.'

/-- Whether a `translate` value is the placeholder: `"_var"` or `"B._var"`, `B` being
`systems[1]`, and nothing else. Such an entry changes nothing, because placeholder
expansion happens anyway (`compose_placeholder_redundant`). Any other name ending in
`._var` is an ordinary scoped name, which names no variable since `_var` is
reserved. -/
def isPlaceholder (b name : String) : Bool :=
  name == "_var" || name == b ++ "._var"

/-- The full name of a `translate` endpoint. A bare endpoint belongs to its own
system: a key to `systems[0]`, a value to `systems[1]`. One that already contains a
`.` is taken as written. A bare `_var` never gets a system. So the bare and the
scoped spelling of an endpoint mean the same (`compose_bare_scoped_equivalent`). -/
def qualify (system name : String) : String :=
  if name == "_var" || hasDot name then name else system ++ "." ++ name

variable {F : Type}

/-- The map matching consults: `B`-name ↦ (`A`-name, factor), endpoints
qualified, then moved through `rename` (the spellings earlier merges kept),
placeholder values dropped. -/
def inverse (a b : String) (rename : String → String) (entries : List (Entry F)) :
    List (String × String × F) :=
  (entries.filter fun entry => !isPlaceholder b entry.value).map fun entry =>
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

/-- The equation of `A` that an equation of `B` for `dep` merges into
(esm-libraries-spec §4.7.1 step 3): a direct match, else the translation (which, when it names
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
    (entry : Entry F) (placeholder : isPlaceholder b entry.value = true) :
    inverse a b rename (before ++ entry :: after) = inverse a b rename (before ++ after) := by
  simp [inverse, List.filter_append, placeholder]

/-- **Only `_var` and `B._var` are dropped.** A `translate` entry whose value
is any other name, such as `A._var`, enters the map `findMatch` consults, as
an ordinary endpoint. -/
theorem inverse_ordinary (a b : String) (rename : String → String) (before after : List (Entry F))
    (entry : Entry F) (notVar : entry.value ≠ "_var") (notScopedVar : entry.value ≠ b ++ "._var") :
    inverse a b rename (before ++ entry :: after) =
      inverse a b rename before ++
        (rename (qualify b entry.value), rename (qualify a entry.key), entry.factor) ::
          inverse a b rename after := by
  simp [inverse, List.filter_append, isPlaceholder, notVar, notScopedVar]

/-- **A `translate` value of `_var` or `B._var` is redundant.** Inserting such
an entry anywhere in the map leaves every matching decision unchanged, for
any systems, renames, equations of `A` and dependent variables of `B`. -/
theorem plan_placeholder_redundant (a b : String) (rename : String → String) (aDeps : List String)
    (before after : List (Entry F)) (entry : Entry F) (bDeps : List String)
    (placeholder : entry.value = "_var" ∨ entry.value = b ++ "._var") :
    plan a b rename aDeps (before ++ entry :: after) bDeps = plan a b rename aDeps (before ++ after) bDeps := by
  have : isPlaceholder b entry.value = true := by
    rcases placeholder with h | h <;> simp [isPlaceholder, h]
  simp only [plan, inverse_placeholder a b rename before after entry this]

theorem hasDot_scoped (system name : String) : hasDot (system ++ "." ++ name) = true := by
  simp [hasDot, String.toList_append]

/-- A bare endpoint and its spelling under its own system qualify alike. -/
theorem qualify_bare (system name : String) (bare : hasDot name = false) (notVar : name ≠ "_var") :
    qualify system (system ++ "." ++ name) = qualify system name := by
  simp [qualify, notVar, bare, hasDot_scoped]

private theorem dot_not_mem_var : '.' ∉ "_var".toList := by decide

/-- A bare name is the placeholder only when it is `_var`. -/
theorem isPlaceholder_bare (b v : String) (bare : hasDot v = false) (notVar : v ≠ "_var") :
    isPlaceholder b v = false := by
  simp only [isPlaceholder, Bool.or_eq_false_iff, beq_eq_false_iff_ne, ne_eq]
  refine ⟨notVar, fun same => ?_⟩
  have : '.' ∈ v.toList := by rw [same]; simp [String.toList_append]
  simp [hasDot, this] at bare

/-- `B.v` is the placeholder only when `v` is `_var`. -/
theorem isPlaceholder_qualified (b v : String) (notVar : v ≠ "_var") :
    isPlaceholder b (b ++ "." ++ v) = false := by
  simp only [isPlaceholder, Bool.or_eq_false_iff, beq_eq_false_iff_ne, ne_eq]
  refine ⟨fun same => ?_, fun same => notVar ?_⟩
  · have : '.' ∈ (b ++ "." ++ v).toList := by simp [String.toList_append]
    rw [same] at this
    exact dot_not_mem_var this
  · have lists := congrArg String.toList same
    have dotVar : "._var".toList = '.' :: "_var".toList := by decide
    have dot : ".".toList = ['.'] := by decide
    simp only [String.toList_append, dotVar, dot, List.append_assoc, List.singleton_append,
      List.append_cancel_left_eq, List.cons.injEq, true_and] at lists
    exact String.toList_inj.mp lists

/-- **A bare `translate` endpoint means its fully scoped spelling.** Writing an
entry's key `k` as `A.k`, or its value `v` as `B.v` (`k`, `v` with no `.`
and not `_var`), leaves every matching decision unchanged. -/
theorem plan_bare_scoped_equivalent (a b : String) (rename : String → String)
    (aDeps : List String) (before after : List (Entry F)) (entry : Entry F) (bDeps : List String) :
    (hasDot entry.key = false → entry.key ≠ "_var" →
      plan a b rename aDeps (before ++ { entry with key := a ++ "." ++ entry.key } :: after) bDeps =
        plan a b rename aDeps (before ++ entry :: after) bDeps) ∧
    (hasDot entry.value = false → entry.value ≠ "_var" →
      plan a b rename aDeps (before ++ { entry with value := b ++ "." ++ entry.value } :: after) bDeps =
        plan a b rename aDeps (before ++ entry :: after) bDeps) := by
  constructor
  · intro bare notVar
    by_cases dropped : isPlaceholder b entry.value = true
    · simp [plan, inverse, List.filter_append, dropped]
    · simp [plan, inverse, List.filter_append, dropped, qualify_bare a entry.key bare notVar]
  · intro bare notVar
    simp [plan, inverse, List.filter_append, isPlaceholder_bare b entry.value bare notVar,
      isPlaceholder_qualified b entry.value notVar, qualify_bare b entry.value bare notVar]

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
    (first : ∀ e ∈ before, isPlaceholder b e.value = false → qualify b e.value ≠ dep)
    (notPlaceholder : isPlaceholder b entry.value = false) (named : qualify b entry.value = dep)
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

/-- **`translate` is consulted by `B`'s name, under any renames.** The adapter
moves every endpoint through the renames earlier entries made (`rename`).
When a dependent variable of `B` has no direct match and is the renamed,
qualified value of the first non-placeholder entry naming it, it merges into
the equation of `A` named by that entry's renamed, qualified key, with that
entry's factor, whenever `A` has one. -/
theorem findMatch_translate_renamed (a b : String) (rename : String → String) (aDeps : List String)
    (before after : List (Entry F)) (entry : Entry F) (dep : String)
    (first : ∀ e ∈ before, isPlaceholder b e.value = false → rename (qualify b e.value) ≠ dep)
    (notPlaceholder : isPlaceholder b entry.value = false) (named : rename (qualify b entry.value) = dep)
    (notDirect : dep ∉ aDeps) (target : rename (qualify a entry.key) ∈ aDeps) :
    findMatch aDeps (inverse a b rename (before ++ entry :: after)) dep =
      some ⟨rename (qualify a entry.key), some entry.factor, false⟩ := by
  have skip : ∀ p ∈ inverse a b rename before, p.1 ≠ dep := by
    intro p mem
    simp only [inverse, List.mem_map, List.mem_filter, Bool.not_eq_true'] at mem
    obtain ⟨e, ⟨mem, keep⟩, rfl⟩ := mem
    exact first e mem keep
  have split : inverse a b rename (before ++ entry :: after) =
      inverse a b rename before ++ (dep, rename (qualify a entry.key), entry.factor) ::
        inverse a b rename after := by
    simp [inverse, List.filter_append, notPlaceholder, named]
  simp only [findMatch, findMatchWith, List.contains_iff_mem, notDirect, ite_false, split,
    lookup_skip dep _ _ skip, List.lookup_cons, beq_self_eq_true, target, ite_true]

/-! ## The merge (§4.7.1 step 4) is a function of the plan -/

/-- What merging `B`'s equations into `A`'s produces. The lists are newest
first, as built. -/
structure Merged (E : Type) where
  /-- `A`'s equations, each matched equation of `B` merged into its target,
  each flagged when it took a merge. -/
  a : Array (E × Bool)
  /-- `B`'s equations that merged nowhere. -/
  bKept : List E := []
  /-- Each merged-away dependent variable of `B` and the one it became. -/
  moved : List (String × String) := []
  /-- The pairs of `moved` that came from the bare-name fallback. -/
  bare : List (String × String) := []
  /-- How many of `B`'s equations name a dependent variable. -/
  authored : Nat := 0
  /-- The dependent variables that matched nothing. -/
  unmatched : List String := []

/-- Each equation's dependent variable with its position, in order. The last
entry for a name is its last equation. -/
def positionList {E : Type} (dep : E → Option String) (eqs : List E) : List (String × Nat) :=
  eqs.zipIdx.filterMap fun (e, i) => (dep e).map (·, i)

/-- Step 4, over `B`'s equations and the match decisions for their dependent
variables, in order. `locate` gives the position of `A`'s last equation for a
dependent variable (a merge never changes which variable an equation of `A`
defines, so positions stay put), and `absorb old e dep target` is the caller's
merge of `B`'s equation `e` (dependent variable `dep`) into `A`'s equation
`old`. Nothing here reads `translate`: it reaches the merge only through the
decisions. -/
def mergeLoop {m : Type → Type} [Monad m] {E : Type} (dep : E → Option String)
    (locate : String → Option Nat) (absorb : E → E → String → Target F → m E) :
    List E → List (String × Option (Target F)) → Merged E → m (Merged E)
  | [], _, state => pure state
  | e :: rest, decisions, state =>
    match dep e, decisions with
    | none, _ => mergeLoop dep locate absorb rest decisions { state with bKept := e :: state.bKept }
    | some _, [] => mergeLoop dep locate absorb rest [] { state with bKept := e :: state.bKept }
    | some d, (_, decision) :: more =>
      let state := { state with authored := state.authored + 1 }
      let unmatched := { state with unmatched := d :: state.unmatched, bKept := e :: state.bKept }
      match decision with
      | none => mergeLoop dep locate absorb rest more unmatched
      | some target =>
        match locate target.dep with
        | none => mergeLoop dep locate absorb rest more unmatched
        | some position =>
          match state.a[position]? with
          | none => mergeLoop dep locate absorb rest more unmatched
          | some (old, _) => do
            let updated ← absorb old e d target
            let renamed := target.dep != d
            mergeLoop dep locate absorb rest more
              { state with
                a := state.a.set! position (updated, true)
                moved := if renamed then (d, target.dep) :: state.moved else state.moved
                bare := if renamed && target.bare then (d, target.dep) :: state.bare else state.bare }

/-- `operator_compose` step 4 for systems `a` and `b`: plan the matches of
`B`'s equations from the `translate` entries, then merge. The flatten adapter
runs `composeTables`, which computes the same decisions and positions through
hash tables (`composeTables_eq_compose`), and reads `translate` nowhere else
except to print `metadata.coupling_rules`. -/
def compose {m : Type → Type} [Monad m] {E : Type} (dep : E → Option String)
    (absorb : E → E → String → Target F → m E) (a b : String) (rename : String → String)
    (entries : List (Entry F)) (aEqs bEqs : List E) : m (Merged E) :=
  mergeLoop dep (fun d => (positionList dep aEqs).reverse.lookup d) absorb bEqs
    (plan a b rename (aEqs.filterMap dep) entries (bEqs.filterMap dep)) { a := (aEqs.map (·, false)).toArray }

/-- **The merge reads `translate` only through the plan.** Two `translate`
maps with the same plan merge to the same equations, kept equations, renames
and counts. -/
theorem compose_of_plan {m : Type → Type} [Monad m] {E : Type} (dep : E → Option String)
    (absorb : E → E → String → Target F → m E) (a b : String) (rename : String → String)
    (aEqs bEqs : List E) (entries entries' : List (Entry F))
    (same : plan a b rename (aEqs.filterMap dep) entries (bEqs.filterMap dep) =
      plan a b rename (aEqs.filterMap dep) entries' (bEqs.filterMap dep)) :
    compose dep absorb a b rename entries aEqs bEqs = compose dep absorb a b rename entries' aEqs bEqs := by
  simp only [compose, same]

/-- **A `translate` value of `_var` or `B._var` changes no merge.** For any
equations, renames and merge operation, inserting such an entry anywhere in
the map yields the same merged equations, kept equations, renames and counts. -/
theorem compose_placeholder_redundant {m : Type → Type} [Monad m] {E : Type}
    (dep : E → Option String) (absorb : E → E → String → Target F → m E) (a b : String)
    (rename : String → String) (aEqs bEqs : List E) (before after : List (Entry F)) (entry : Entry F)
    (placeholder : entry.value = "_var" ∨ entry.value = b ++ "._var") :
    compose dep absorb a b rename (before ++ entry :: after) aEqs bEqs =
      compose dep absorb a b rename (before ++ after) aEqs bEqs :=
  compose_of_plan dep absorb a b rename aEqs bEqs _ _
    (plan_placeholder_redundant a b rename _ before after entry _ placeholder)

/-- **A bare `translate` endpoint merges like its scoped spelling.** For any
equations, renames and merge operation, writing an entry's bare key `k` as
`A.k`, or its bare value `v` as `B.v`, yields the same merge. -/
theorem compose_bare_scoped_equivalent {m : Type → Type} [Monad m] {E : Type}
    (dep : E → Option String) (absorb : E → E → String → Target F → m E) (a b : String)
    (rename : String → String) (aEqs bEqs : List E) (before after : List (Entry F)) (entry : Entry F) :
    (hasDot entry.key = false → entry.key ≠ "_var" →
      compose dep absorb a b rename (before ++ { entry with key := a ++ "." ++ entry.key } :: after)
          aEqs bEqs =
        compose dep absorb a b rename (before ++ entry :: after) aEqs bEqs) ∧
    (hasDot entry.value = false → entry.value ≠ "_var" →
      compose dep absorb a b rename (before ++ { entry with value := b ++ "." ++ entry.value } :: after)
          aEqs bEqs =
        compose dep absorb a b rename (before ++ entry :: after) aEqs bEqs) :=
  ⟨fun bare notVar => compose_of_plan dep absorb a b rename aEqs bEqs _ _
      ((plan_bare_scoped_equivalent a b rename _ before after entry _).1 bare notVar),
    fun bare notVar => compose_of_plan dep absorb a b rename aEqs bEqs _ _
      ((plan_bare_scoped_equivalent a b rename _ before after entry _).2 bare notVar)⟩

/-! ## The same merge through hash tables

The flatten adapter looks names up in hash tables rather than lists. Each
table below is built by inserting a list's entries in turn, so a later entry
for a key overrides an earlier one; built from the reversed list, the first
entry wins, as `List.lookup` does. `composeTables_eq_compose` shows the
adapter's merge is `compose`. -/

/-- A hash table of a list's entries, inserted in order (the last one for a
key wins). -/
def tableOf {β : Type} (entries : List (String × β)) : Std.HashMap String β :=
  entries.foldl (fun table entry => table.insert entry.1 entry.2) {}

theorem foldl_insert_getElem? {β : Type} : ∀ (entries : List (String × β)) (table : Std.HashMap String β)
    (key : String),
    (entries.foldl (fun table entry => table.insert entry.1 entry.2) table)[key]? =
      (entries.reverse.lookup key).or table[key]?
  | [], table, key => by simp
  | (k, v) :: rest, table, key => by
    rw [List.foldl_cons, foldl_insert_getElem? rest, Std.HashMap.getElem?_insert]
    simp only [List.reverse_cons, List.lookup_append, List.lookup_cons, List.lookup_nil]
    by_cases same : k = key
    · subst same
      cases rest.reverse.lookup k <;> simp
    · have : (key == k) = false := by simp [Ne.symm same]
      simp [same, this]

theorem tableOf_getElem? {β : Type} (entries : List (String × β)) (key : String) :
    (tableOf entries)[key]? = entries.reverse.lookup key := by
  simp [tableOf, foldl_insert_getElem?]

/-- The proper suffixes of a name that follow a `.`, longest first. -/
def dotSuffixes : List Char → List String
  | [] => []
  | c :: rest => (if c = '.' then [String.ofList rest] else []) ++ dotSuffixes rest

theorem mem_dotSuffixes (suffix : String) : ∀ name : List Char,
    suffix ∈ dotSuffixes name ↔ '.' :: suffix.toList <:+ name
  | [] => by simp [dotSuffixes]
  | c :: rest => by
    rw [List.suffix_cons_iff, ← mem_dotSuffixes suffix rest]
    simp only [dotSuffixes, List.mem_append, List.cons.injEq]
    by_cases dot : c = '.'
    · subst dot
      simp only [ite_true, List.mem_singleton, true_and]
      constructor
      · rintro (rfl | inRest)
        · exact Or.inl (by simp)
        · exact Or.inr inRest
      · rintro (same | inRest)
        · exact Or.inl (by rw [← same, String.ofList_toList])
        · exact Or.inr inRest
    · simp [dot, Ne.symm dot]

/-- Every name of `deps` under each of its dot suffixes, in order. -/
def suffixList (deps : List String) : List (String × String) :=
  deps.flatMap fun dep => (dotSuffixes dep.toList).map (·, dep)

theorem lookup_map_const {β : Type} (key : String) (value : β) : ∀ keys : List String,
    (keys.map (·, value)).lookup key = if key ∈ keys then some value else none
  | [] => by simp
  | k :: rest => by
    simp only [List.map_cons, List.lookup_cons, List.mem_cons, lookup_map_const key value rest]
    by_cases same : key = k
    · simp [same]
    · have differ : (key == k) = false := by simp [same]
      simp [same, differ]

/-- The suffix lookup is the bare-name fallback of `findMatch`: the first name
of `deps` that ends with `.` and the suffix. -/
theorem suffixList_lookup (suffix : String) : ∀ deps : List String,
    (suffixList deps).lookup suffix = deps.find? (·.endsWith ("." ++ suffix))
  | [] => by simp [suffixList]
  | dep :: rest => by
    have ends : dep.endsWith ("." ++ suffix) = decide (suffix ∈ dotSuffixes dep.toList) := by
      rw [Bool.eq_iff_iff, decide_eq_true_iff, mem_dotSuffixes]
      change dep.toSlice.endsWith ("." ++ suffix) = true ↔ _
      rw [String.Slice.endsWith_string_iff]
      simp
    have tail := suffixList_lookup suffix rest
    simp only [suffixList] at tail ⊢
    rw [List.flatMap_cons, List.lookup_append, lookup_map_const, tail, List.find?_cons, ends]
    by_cases has : suffix ∈ dotSuffixes dep.toList <;> simp [has]

/-- The match decisions through hash tables: a direct match by name, the
inverted `translate` map with its first entry for a name winning, and the
first equation of `A` under a dot suffix. -/
def decisionsTables (a b : String) (rename : String → String) (aDeps : List String)
    (entries : List (Entry F)) (bDeps : List String) : List (String × Option (Target F)) :=
  let deps := tableOf (aDeps.map (·, ()))
  let translations := tableOf (inverse a b rename entries).reverse
  let suffixes := tableOf (suffixList aDeps).reverse
  bDeps.map fun dep => (dep, findMatchWith deps.contains (translations[·]?) (suffixes[·]?) dep)

/-- **The adapter's match decisions are the plan's.** -/
theorem decisionsTables_eq_plan (a b : String) (rename : String → String) (aDeps : List String)
    (entries : List (Entry F)) (bDeps : List String) :
    decisionsTables a b rename aDeps entries bDeps = plan a b rename aDeps entries bDeps := by
  have contains : ∀ name, (tableOf (aDeps.map (·, ()))).contains name = aDeps.contains name := by
    intro name
    rw [Std.HashMap.contains_eq_isSome_getElem?, tableOf_getElem?, ← List.map_reverse,
      lookup_map_const]
    by_cases has : name ∈ aDeps <;> simp [has]
  simp only [decisionsTables, plan, findMatch, tableOf_getElem?, List.reverse_reverse, suffixList_lookup]
  congr 1
  funext dep
  congr 2
  funext name
  exact contains name

/-- `compose` through hash tables, as the adapter runs it. -/
def composeTables {m : Type → Type} [Monad m] {E : Type} (dep : E → Option String)
    (absorb : E → E → String → Target F → m E) (a b : String) (rename : String → String)
    (entries : List (Entry F)) (aEqs bEqs : List E) : m (Merged E) :=
  let positions := tableOf (positionList dep aEqs)
  mergeLoop dep (positions[·]?) absorb bEqs
    (decisionsTables a b rename (aEqs.filterMap dep) entries (bEqs.filterMap dep))
    { a := (aEqs.map (·, false)).toArray }

/-- **The adapter's hash-table merge is `compose`.** -/
theorem composeTables_eq_compose {m : Type → Type} [Monad m] {E : Type} (dep : E → Option String)
    (absorb : E → E → String → Target F → m E) (a b : String) (rename : String → String)
    (entries : List (Entry F)) (aEqs bEqs : List E) :
    composeTables dep absorb a b rename entries aEqs bEqs = compose dep absorb a b rename entries aEqs bEqs := by
  simp only [composeTables, compose, decisionsTables_eq_plan, tableOf_getElem?]

end Esm.Coupling.Compose
