import Mathlib.Data.List.Basic

/-! Scoped references (esm-spec §4.6, §4.9.2).

A reference `s₁.s₂.….sₙ` is split on `"."`; `sₙ` names a variable and the
preceding segments walk the subsystem hierarchy, one segment per level, at
any depth. The other way to resolve a reference is to list every variable
once under its dotted path (`paths` joined by `dotted`) and look the whole
reference up in that list; the flatten adapter (`Adapter/Flatten.lean`)
resolves this way. The two agree when no declared key contains a `"."`; a key
that does can be listed but never walked (Q-124).
`Esm.Flatten.qualifiedNames_eq_dotted_paths` proves that the flattener's name list
is the one described here. -/

namespace Esm.Scoping

/-- A component: the names it declares and its `subsystems` map in key
order. The document root is a component that declares no names and whose
subsystems are the top-level `models` and `reaction_systems`. -/
inductive System where
  | mk (names : List String) (subsystems : List (String × System))

mutual

/-- Whether the segments of a reference name a declared variable. The last
segment is the name of a variable, species or parameter. Every segment before it
is a key of the `subsystems` map of the component reached so far, starting at the
given component. The walk visits every segment, at any depth: in
`A.B.C.variable` it goes from `A` to `B` to `C`, and never reads `B.C.variable` as
one name. A walk that does not arrive is the error `unresolved_scoped_ref`. -/
def resolve : System → List String → Bool
  | .mk names _, [name] => names.contains name
  | .mk _ subsystems, key :: rest@(_ :: _) => resolveIn subsystems key rest
  | .mk _ _, [] => false

/-- Look `key` up in a `subsystems` map (the first entry with that key) and
walk the rest of the path there. -/
def resolveIn : List (String × System) → String → List String → Bool
  | [], _, _ => false
  | (k, child) :: more, key, rest => if k = key then resolve child rest else resolveIn more key rest

end

mutual

/-- Every declared variable as the list of segments of its scoped path. -/
def paths : System → List (List String)
  | .mk names subsystems => names.map (fun name => [name]) ++ pathsIn subsystems

def pathsIn : List (String × System) → List (List String)
  | [] => []
  | (k, child) :: more => (paths child).map (k :: ·) ++ pathsIn more

end

mutual

/-- Each `subsystems` map has distinct keys, at every depth (a JSON object). -/
def WellKeyed : System → Prop
  | .mk _ subsystems => (subsystems.map Prod.fst).Nodup ∧ WellKeyedIn subsystems

def WellKeyedIn : List (String × System) → Prop
  | [] => True
  | (_, child) :: more => WellKeyed child ∧ WellKeyedIn more

end

mutual

/-- No declared name or subsystem key contains `c`. -/
def Avoids (c : Char) : System → Prop
  | .mk names subsystems => (∀ name ∈ names, c ∉ name.toList) ∧ AvoidsIn c subsystems

def AvoidsIn (c : Char) : List (String × System) → Prop
  | [] => True
  | (k, child) :: more => c ∉ k.toList ∧ Avoids c child ∧ AvoidsIn c more

end

mutual

/-- Every component below this one, as its path of `subsystems` keys, each
before its own subsystems. -/
def componentPaths : System → List (List String)
  | .mk _ subsystems => componentPathsIn subsystems

def componentPathsIn : List (String × System) → List (List String)
  | [] => []
  | (k, child) :: more => [k] :: (componentPaths child).map (k :: ·) ++ componentPathsIn more

end

mutual

/-- Whether walking `path` down the `subsystems` maps from this component
reaches a component (any entry with the key, at each step). The empty path is
this component itself. -/
def isComponent : System → List String → Bool
  | _, [] => true
  | .mk _ subsystems, key :: rest => isComponentIn subsystems key rest

def isComponentIn : List (String × System) → String → List String → Bool
  | [], _, _ => false
  | (k, child) :: more, key, rest => (k == key && isComponent child rest) || isComponentIn more key rest

end

mutual

/-- A non-empty path is walked to a component exactly when it is one of the
component paths. -/
theorem isComponent_cons_iff : ∀ (system : System) (key : String) (rest : List String),
    isComponent system (key :: rest) = true ↔ key :: rest ∈ componentPaths system
  | .mk _ subsystems, key, rest => by
    rw [isComponent, componentPaths]
    exact isComponentIn_iff subsystems key rest

theorem isComponentIn_iff : ∀ (subsystems : List (String × System)) (key : String) (rest : List String),
    isComponentIn subsystems key rest = true ↔ key :: rest ∈ componentPathsIn subsystems
  | [], _, _ => by simp [isComponentIn, componentPathsIn]
  | (k, child) :: more, key, rest => by
    have tail := isComponentIn_iff more key rest
    have here : isComponent child rest = true ↔ rest = [] ∨ rest ∈ componentPaths child := by
      cases rest with
      | nil => simp [isComponent]
      | cons r rs => simp [isComponent_cons_iff child r rs]
    simp only [isComponentIn, componentPathsIn, Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq,
      List.mem_cons, List.mem_append, List.mem_map, tail, here, List.cons.injEq]
    constructor
    · rintro (⟨rfl, rfl | inChild⟩ | inMore)
      · exact Or.inl (Or.inl ⟨rfl, rfl⟩)
      · exact Or.inl (Or.inr ⟨rest, inChild, rfl, rfl⟩)
      · exact Or.inr inMore
    · rintro ((⟨rfl, rfl⟩ | ⟨p, inChild, rfl, rfl⟩) | inMore)
      · exact Or.inl ⟨rfl, Or.inl rfl⟩
      · exact Or.inl ⟨rfl, Or.inr inChild⟩
      · exact Or.inr inMore

end

/-- The written form of a path. -/
def dotted (segments : List String) : String := String.intercalate (String.singleton '.') segments

/-- The segments of a written reference: its parts between the dots. -/
def segments (reference : String) : List String := (reference.split '.').toList.map (·.copy)

mutual

theorem paths_ne_nil : ∀ (system : System), ∀ path ∈ paths system, path ≠ []
  | .mk names subsystems, path, belongs => by
    simp only [paths, List.mem_append, List.mem_map] at belongs
    rcases belongs with ⟨name, _, rfl⟩ | inChildren
    · exact List.cons_ne_nil _ _
    · exact pathsIn_ne_nil subsystems path inChildren

theorem pathsIn_ne_nil : ∀ (subsystems : List (String × System)),
    ∀ path ∈ pathsIn subsystems, path ≠ []
  | [], path, belongs => by simp [pathsIn] at belongs
  | (k, child) :: more, path, belongs => by
    simp only [pathsIn, List.mem_append, List.mem_map] at belongs
    rcases belongs with ⟨_, _, rfl⟩ | inMore
    · exact List.cons_ne_nil _ _
    · exact pathsIn_ne_nil more path inMore

end

mutual

/-- **The walk finds exactly the listed paths.** In a component whose
subsystem maps have distinct keys, a segment list resolves by the §4.6 walk
iff it is the path of a declared variable. -/
theorem resolve_iff_mem_paths : ∀ (system : System), WellKeyed system →
    ∀ (path : List String), resolve system path = true ↔ path ∈ paths system
  | .mk names subsystems, keyed, path => by
    obtain ⟨distinct, keyedIn⟩ := keyed
    match path with
    | [] =>
      simp only [resolve, Bool.false_eq_true, false_iff]
      exact fun belongs => paths_ne_nil (.mk names subsystems) [] belongs rfl
    | [name] =>
      simp only [resolve, List.contains_iff_mem, paths, List.mem_append, List.mem_map,
        List.cons.injEq, and_true, exists_eq_right]
      constructor
      · exact Or.inl
      · rintro (inNames | inChildren)
        · exact inNames
        · exfalso
          exact singleton_not_mem_pathsIn subsystems name inChildren
    | key :: next :: more =>
      simp only [resolve, paths, List.mem_append, List.mem_map, List.cons.injEq, reduceCtorEq,
        and_false, exists_false, false_or]
      exact resolveIn_iff_mem subsystems distinct keyedIn key (next :: more) (List.cons_ne_nil _ _)

theorem resolveIn_iff_mem : ∀ (subsystems : List (String × System)),
    (subsystems.map Prod.fst).Nodup → WellKeyedIn subsystems →
    ∀ (key : String) (rest : List String), rest ≠ [] →
      (resolveIn subsystems key rest = true ↔ key :: rest ∈ pathsIn subsystems)
  | [], _, _, key, rest, _ => by simp [resolveIn, pathsIn]
  | (k, child) :: more, distinct, keyed, key, rest, nonempty => by
    obtain ⟨keyedChild, keyedMore⟩ := keyed
    have distinctMore : (more.map Prod.fst).Nodup := (List.nodup_cons.1 distinct).2
    have fresh : k ∉ more.map Prod.fst := (List.nodup_cons.1 distinct).1
    simp only [resolveIn, pathsIn, List.mem_append, List.mem_map, List.cons.injEq]
    by_cases same : k = key
    · subst same
      simp only [ite_true, exists_eq_right_right, and_true]
      rw [resolve_iff_mem_paths child keyedChild rest]
      constructor
      · exact fun inChild => Or.inl inChild
      · rintro (inChild | inMore)
        · exact inChild
        · exfalso
          exact fresh (head_mem_keys more k rest inMore)
    · simp only [same, ite_false, false_and, exists_false, false_or, and_false]
      exact resolveIn_iff_mem more distinctMore keyedMore key rest nonempty

theorem singleton_not_mem_pathsIn : ∀ (subsystems : List (String × System)) (name : String),
    [name] ∉ pathsIn subsystems
  | [], _ => by simp [pathsIn]
  | (k, child) :: more, name => by
    simp only [pathsIn, List.mem_append, List.mem_map, List.cons.injEq, not_or, not_exists,
      not_and]
    refine ⟨fun path inChild _ empty => paths_ne_nil child path inChild empty, ?_⟩
    exact singleton_not_mem_pathsIn more name

theorem head_mem_keys : ∀ (subsystems : List (String × System)) (key : String)
    (rest : List String), key :: rest ∈ pathsIn subsystems → key ∈ subsystems.map Prod.fst
  | [], _, _, belongs => by simp [pathsIn] at belongs
  | (k, child) :: more, key, rest, belongs => by
    simp only [pathsIn, List.mem_append, List.mem_map, List.cons.injEq] at belongs
    rcases belongs with ⟨_, _, rfl, _⟩ | inMore
    · exact List.mem_cons_self ..
    · exact List.mem_cons_of_mem _ (head_mem_keys more key rest inMore)

end

/-! ## Dotted references -/

theorem segments_dotted (path : List String) (avoids : ∀ segment ∈ path, '.' ∉ segment.toList)
    (nonempty : path ≠ []) : segments (dotted path) = path := by
  have split := String.toList_split_intercalate (c := '.') avoids
  simp only [nonempty, ite_false] at split
  exact split

theorem dotted_segments (reference : String) : dotted (segments reference) = reference := by
  apply String.ext
  simp [dotted, segments, String.toList_split_char, String.toList_intercalate,
    List.intercalate_splitOn]

theorem segments_dotted_inverse :
    (∀ (path : List String), (∀ segment ∈ path, '.' ∉ segment.toList) → path ≠ [] →
      segments (dotted path) = path) ∧
    ∀ reference : String, dotted (segments reference) = reference :=
  ⟨segments_dotted, dotted_segments⟩

mutual

theorem paths_avoid : ∀ (system : System), Avoids '.' system →
    ∀ path ∈ paths system, ∀ segment ∈ path, '.' ∉ segment.toList
  | .mk names subsystems, ⟨namesAvoid, childrenAvoid⟩, path, belongs => by
    simp only [paths, List.mem_append, List.mem_map] at belongs
    rcases belongs with ⟨name, inNames, rfl⟩ | inChildren
    · simpa using namesAvoid name inNames
    · exact pathsIn_avoid subsystems childrenAvoid path inChildren

theorem pathsIn_avoid : ∀ (subsystems : List (String × System)), AvoidsIn '.' subsystems →
    ∀ path ∈ pathsIn subsystems, ∀ segment ∈ path, '.' ∉ segment.toList
  | [], _, path, belongs => by simp [pathsIn] at belongs
  | (k, child) :: more, ⟨keyAvoids, childAvoids, moreAvoid⟩, path, belongs => by
    simp only [pathsIn, List.mem_append, List.mem_map] at belongs
    rcases belongs with ⟨tail, inChild, rfl⟩ | inMore
    · intro segment inPath
      rcases List.mem_cons.1 inPath with rfl | inTail
      · exact keyAvoids
      · exact paths_avoid child childAvoids tail inChild segment inTail
    · exact pathsIn_avoid more moreAvoid path inMore

end

/-- **Splitting and walking a reference agrees with looking it up among the
dotted paths** (the flatten adapter resolves by such a lookup), when
every subsystem map has distinct keys and no declared name or key contains
a `"."`. -/
theorem resolve_segments_iff_mem_dotted (system : System) (keyed : WellKeyed system)
    (avoids : Avoids '.' system) (reference : String) :
    resolve system (segments reference) = true ↔ reference ∈ (paths system).map dotted := by
  rw [resolve_iff_mem_paths system keyed, List.mem_map]
  constructor
  · intro belongs
    exact ⟨_, belongs, dotted_segments reference⟩
  · rintro ⟨path, belongs, rfl⟩
    rw [segments_dotted path (paths_avoid system avoids path belongs)
      (paths_ne_nil system path belongs)]
    exact belongs

/-- Without the no-dot condition the two disagree: a top-level model keyed
`A.B` declaring `c` lists `A.B.c`, which the walk reads as `A` → `B` → `c`
and does not find (Q-124). -/
theorem dotted_key_unreachable : ¬ ∀ (system : System), WellKeyed system → ∀ reference : String,
    (resolve system (segments reference) = true ↔ reference ∈ (paths system).map dotted) := by
  intro claim
  let system := System.mk [] [("A.B", .mk ["c"] [])]
  have keyed : WellKeyed system := by simp [system, WellKeyed, WellKeyedIn]
  have listed : dotted ["A.B", "c"] ∈ (paths system).map dotted := by
    simp [system, paths, pathsIn]
  have split : segments (dotted ["A.B", "c"]) = ["A", "B", "c"] := by
    have same : dotted ["A.B", "c"] = dotted ["A", "B", "c"] := by decide
    rw [same, segments_dotted _ (by decide) (by simp)]
  have walked := (claim system keyed (dotted ["A.B", "c"])).2 listed
  rw [split] at walked
  revert walked
  decide

/-- The keys of a valid document's component tree (§4.9.1.3, Q-124 ruling
2026-12-19): distinct at each level, as JSON object keys are, and free of `.`. -/
def ValidKeys (system : System) : Prop := WellKeyed system ∧ Avoids '.' system

/-- With the dotted-key rule in force, splitting a reference on `.` and
walking agrees with the dotted-name lookup for every valid document. -/
theorem valid_resolve_segments_iff_mem_dotted (system : System) (valid : ValidKeys system)
    (reference : String) :
    resolve system (segments reference) = true ↔ reference ∈ (paths system).map dotted :=
  resolve_segments_iff_mem_dotted system valid.1 valid.2 reference

end Esm.Scoping

namespace Esm.Scoping

/-- A document's top level as the §4.6 walk sees it: its `models` and
`reaction_systems` maps, each in key order. Each component is a `System`: its
declared names (`variables`, or a reaction system's `species` and
`parameters`) and its `subsystems` map. -/
structure Document where
  models : List (String × System)
  reactionSystems : List (String × System)

/-- The component tree the walk descends from the top level: the first segment is
a key of `models` or of `reaction_systems`, which share one namespace. An entry of
`data_sources` is not a component, so no scoped reference names one. -/
def Document.system (document : Document) : System :=
  .mk [] (document.models ++ document.reactionSystems)

/-- The rules a valid document's walked keys obey, each where it is enforced.

A component's declared names and its `subsystems` keys need not be distinct
from each other: the walk reads the last segment among the names and every
earlier segment among the subsystem keys, so a variable and a subsystem that
share a key never compete. A species and a parameter that share a name only
repeat an entry of the names, which the walk tests by membership. -/
structure Document.Valid (document : Document) : Prop where
  /-- `models` is a JSON object, which holds one value per key. -/
  modelKeys : (document.models.map Prod.fst).Nodup
  /-- `reaction_systems` is a JSON object, which holds one value per key. -/
  reactionSystemKeys : (document.reactionSystems.map Prod.fst).Nodup
  /-- §4.9.1.4 (Q-131 ruling 2026-12-19, `duplicate_component_key`): the two
  maps share one namespace. -/
  sharedNamespace : ∀ key ∈ document.models.map Prod.fst,
    key ∉ document.reactionSystems.map Prod.fst
  /-- Every component's `subsystems`, at every depth, is a JSON object, which
  holds one value per key. -/
  subsystemKeys : WellKeyedIn (document.models ++ document.reactionSystems)
  /-- §4.9.1.3 (Q-124 ruling 2026-12-19, `dotted_declaration_key`): no walked
  key or declared name contains `.`. -/
  noDots : AvoidsIn '.' (document.models ++ document.reactionSystems)

/-- The rules of a valid document give the key conditions the walk needs: the
top-level keys are distinct because each map's are and Q-131 keeps the two
maps apart. -/
theorem Document.Valid.validKeys {document : Document} (valid : document.Valid) :
    ValidKeys document.system := by
  refine ⟨⟨?_, valid.subsystemKeys⟩, ⟨by simp, valid.noDots⟩⟩
  rw [List.map_append, List.nodup_append]
  exact ⟨valid.modelKeys, valid.reactionSystemKeys,
    fun a inModels b inReactions same => valid.sharedNamespace a inModels (same ▸ inReactions)⟩

/-- **In every valid document, splitting a reference on `.` and walking the
segments finds it iff it is one of the document's dotted variable paths.** -/
theorem valid_document_resolve_segments_iff_mem_dotted (document : Document)
    (valid : document.Valid) (reference : String) :
    resolve document.system (segments reference) = true ↔
      reference ∈ (paths document.system).map dotted :=
  valid_resolve_segments_iff_mem_dotted document.system valid.validKeys reference

end Esm.Scoping
