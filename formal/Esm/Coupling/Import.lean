import Esm.Scoping.Paths

/-! Coupling libraries and `coupling_import` (esm-spec §10.9, §10.10).

A coupling-library file is roles plus wiring. `checkLibrary` is the §10.9
check of a library document, `checkBind` the §10.10.1 check of one import's
`bind` map, `walk` the component-path resolution of a `bind` value, and
`substitute` the §10.10.2 role substitution of one scoped reference. The
flatten adapter (`Adapter/CouplingImports.lean`) reads the JSON into these
shapes and runs this code. The order in which several faults of one document
are reported follows the Python binding; the spec does not fix it. -/

namespace Esm.Coupling.Import

/-- The §10.11 codes this module reports. -/
inductive Code where
  | illegalPayload
  | nestedImport
  | edgeUnknownRole
  | roleUnused
  | unknownRole
  | roleUnbound
  | bindNotAComponent
  deriving DecidableEq, Repr

/-- What the checks read of one library edge. -/
structure Edge where
  type : String
  /-- The edge carries an `operator_imports` map. -/
  operatorImports : Bool
  /-- The top-level segment at each role-occurrence site (§10.10.2). -/
  segments : List String

/-- What the checks read of a coupling-library document. -/
structure Library where
  /-- The document's top-level keys. -/
  keys : List String
  roles : List String
  edges : List Edge

/-- §10.9: what a coupling library MUST NOT declare. -/
def forbiddenKeys : List String :=
  ["models", "reaction_systems", "data_sources", "domain", "index_sets", "metaparameters", "operators"]

/-- §10.9: the role-bearing entry types a library may contain. -/
def roleBearing : List String := ["variable_map", "couple", "operator_compose", "event"]

/-- The first fault of one edge, if any. -/
def edgeFault (roles : List String) (edge : Edge) : Option Code :=
  if edge.type = "coupling_import" then some .nestedImport
  else if edge.type = "callback" ∨ edge.operatorImports then some .illegalPayload
  else if edge.type ∉ roleBearing then some .illegalPayload
  else if edge.segments.all (· ∈ roles) then none
  else some .edgeUnknownRole

/-- §10.9: the payload, the roles and edges, each edge, then every role used. -/
def checkLibrary (library : Library) : Except Code Unit :=
  if forbiddenKeys.any (· ∈ library.keys) then .error .illegalPayload
  else if library.roles.isEmpty || library.edges.isEmpty then .error .illegalPayload
  else match library.edges.findSome? (edgeFault library.roles) with
    | some fault => .error fault
    | none =>
      if library.roles.all (fun role => library.edges.any (role ∈ ·.segments)) then .ok ()
      else .error .roleUnused

/-- Each declared role, in order: bound, and to a component. -/
def checkRoles (bind : List (String × String)) (isComponent : String → Bool) :
    List String → Except Code Unit
  | [] => .ok ()
  | role :: rest =>
    match bind.lookup role with
    | none => .error .roleUnbound
    | some value => if isComponent value then checkRoles bind isComponent rest else .error .bindNotAComponent

/-- §10.10.1: every key a role, every role bound, every bound value a component. -/
def checkBind (roles : List String) (bind : List (String × String)) (isComponent : String → Bool) :
    Except Code Unit :=
  if bind.all (·.1 ∈ roles) then checkRoles bind isComponent roles else .error .unknownRole

/-! ## What the checks accept

These are statements about `Library` and `Edge`, what the checks read of a
document. That an edge's `segments` lists exactly its §10.10.2 role-occurrence
sites is the reader's job (`Adapter/CouplingImports.lean`), not proven here. -/

/-- An edge with no fault: not an import, not a callback, no `operator_imports`,
a role-bearing type, and every occurrence site names a declared role. -/
def CleanEdge (roles : List String) (edge : Edge) : Prop :=
  edge.type ≠ "coupling_import" ∧ edge.type ≠ "callback" ∧ edge.operatorImports = false ∧
    edge.type ∈ roleBearing ∧ ∀ segment ∈ edge.segments, segment ∈ roles

theorem edgeFault_none_iff (roles : List String) (edge : Edge) :
    edgeFault roles edge = none ↔ CleanEdge roles edge := by
  unfold edgeFault CleanEdge
  by_cases i : edge.type = "coupling_import" <;> simp only [i, ite_true, ite_false] <;>
    by_cases c : edge.type = "callback" <;> cases o : edge.operatorImports <;>
    by_cases r : edge.type ∈ roleBearing <;> by_cases a : edge.segments.all (· ∈ roles) <;>
    simp_all [List.all_eq_true]

/-- **What `checkLibrary` accepts.** It accepts a library iff the library
declares none of the forbidden keys, has at least one role and one edge, every
edge is clean, and every role occurs in some edge. Refusing an empty role or
edge list is this model's reading (Q-142). -/
theorem checkLibrary_ok_iff (library : Library) :
    checkLibrary library = .ok () ↔
      (∀ key ∈ forbiddenKeys, key ∉ library.keys) ∧ library.roles ≠ [] ∧ library.edges ≠ [] ∧
        (∀ edge ∈ library.edges, CleanEdge library.roles edge) ∧
        ∀ role ∈ library.roles, ∃ edge ∈ library.edges, role ∈ edge.segments := by
  have clean_iff : forbiddenKeys.any (· ∈ library.keys) = false ↔
      ∀ key ∈ forbiddenKeys, key ∉ library.keys := by
    simp [List.any_eq_false]
  have edges_iff : library.edges.findSome? (edgeFault library.roles) = none ↔
      ∀ edge ∈ library.edges, CleanEdge library.roles edge := by
    rw [List.findSome?_eq_none_iff]
    exact forall₂_congr fun edge _ => edgeFault_none_iff library.roles edge
  have used_iff : library.roles.all (fun role => library.edges.any (role ∈ ·.segments)) = true ↔
      ∀ role ∈ library.roles, ∃ edge ∈ library.edges, role ∈ edge.segments := by
    simp [List.all_eq_true, List.any_eq_true]
  unfold checkLibrary
  cases f : forbiddenKeys.any (· ∈ library.keys)
  · have clean := clean_iff.1 f
    cases e : (library.roles.isEmpty || library.edges.isEmpty)
    · simp only [Bool.or_eq_false_iff, List.isEmpty_eq_false_iff] at e
      cases found : library.edges.findSome? (edgeFault library.roles) with
      | some fault =>
        have notClean : ¬ ∀ edge ∈ library.edges, CleanEdge library.roles edge :=
          fun all => by rw [edges_iff.2 all] at found; cases found
        simp only [Bool.false_eq_true, ite_false, reduceCtorEq, false_iff]
        exact fun ⟨_, _, _, all, _⟩ => notClean all
      | none =>
        have all := edges_iff.1 found
        simp only [Bool.false_eq_true, ite_false]
        cases u : library.roles.all (fun role => library.edges.any (role ∈ ·.segments))
        · have notUsed : ¬ ∀ role ∈ library.roles, ∃ edge ∈ library.edges, role ∈ edge.segments :=
            fun used => by rw [used_iff.2 used] at u; cases u
          simp only [Bool.false_eq_true, ite_false, reduceCtorEq, false_iff]
          exact fun ⟨_, _, _, _, used⟩ => notUsed used
        · simp only [ite_true, true_iff]
          exact ⟨clean, e.1, e.2, all, used_iff.1 u⟩
    · simp only [Bool.or_eq_true, List.isEmpty_iff] at e
      simp only [Bool.false_eq_true, ite_false, ite_true, reduceCtorEq, false_iff]
      rintro ⟨_, roles, edges, _⟩
      rcases e with e | e
      · exact roles e
      · exact edges e
  · have notClean : ¬ ∀ key ∈ forbiddenKeys, key ∉ library.keys :=
      fun all => by rw [clean_iff.2 all] at f; cases f
    simp only [ite_true, reduceCtorEq, false_iff]
    exact fun ⟨all, _⟩ => notClean all

/-- **A forbidden payload key is `coupling_library_illegal_payload`**, whatever
else the library holds. -/
theorem checkLibrary_forbidden (library : Library) (key : String) (forbidden : key ∈ forbiddenKeys)
    (declared : key ∈ library.keys) : checkLibrary library = .error .illegalPayload := by
  have : forbiddenKeys.any (· ∈ library.keys) = true := List.any_eq_true.2 ⟨key, forbidden, by simpa⟩
  simp [checkLibrary, this]

/-- **A library whose only fault is an edge of one kind is refused with that
kind's code.** With a pure payload, at least one role and one edge, and every
edge either clean or of the one kind: a nested `coupling_import` is
`coupling_library_nested_import`; a `callback`, or an edge with
`operator_imports`, is `coupling_library_illegal_payload`. -/
theorem checkLibrary_edge_kind (library : Library) (pure_ : ∀ key ∈ forbiddenKeys, key ∉ library.keys)
    (roles : library.roles ≠ []) (edges : library.edges ≠ []) :
    ((∀ edge ∈ library.edges, CleanEdge library.roles edge ∨ edge.type = "coupling_import") →
        (∃ edge ∈ library.edges, edge.type = "coupling_import") →
        checkLibrary library = .error .nestedImport) ∧
    ((∀ edge ∈ library.edges, CleanEdge library.roles edge ∨
          (edge.type ≠ "coupling_import" ∧ (edge.type = "callback" ∨ edge.operatorImports = true))) →
        (∃ edge ∈ library.edges, edge.type = "callback" ∨ edge.operatorImports = true) →
        checkLibrary library = .error .illegalPayload) := by
  have clean : forbiddenKeys.any (· ∈ library.keys) = false := by
    rw [Bool.eq_false_iff]
    intro any
    obtain ⟨key, isForbidden, declared⟩ := List.any_eq_true.1 any
    exact pure_ key isForbidden (by simpa using declared)
  have nonempty : (library.roles.isEmpty || library.edges.isEmpty) = false := by
    simp [roles, edges]
  have first : ∀ (c : Code) (edges : List Edge),
      (∀ edge ∈ edges, edgeFault library.roles edge = none ∨ edgeFault library.roles edge = some c) →
      (∃ edge ∈ edges, edgeFault library.roles edge = some c) →
      edges.findSome? (edgeFault library.roles) = some c := by
    intro c edges each some_
    induction edges with
    | nil => simp at some_
    | cons edge rest ih =>
      rcases each edge (List.mem_cons_self ..) with h | h
      · rw [List.findSome?_cons, h]
        apply ih (fun e mem => each e (List.mem_cons_of_mem _ mem))
        obtain ⟨e, mem, fault⟩ := some_
        rcases List.mem_cons.1 mem with rfl | mem
        · rw [h] at fault; cases fault
        · exact ⟨e, mem, fault⟩
      · rw [List.findSome?_cons, h]
  constructor
  · intro each exists_
    have found : library.edges.findSome? (edgeFault library.roles) = some .nestedImport := by
      apply first
      · intro edge mem
        rcases each edge mem with c | i
        · exact Or.inl ((edgeFault_none_iff _ _).2 c)
        · exact Or.inr (by simp [edgeFault, i])
      · obtain ⟨edge, mem, i⟩ := exists_
        exact ⟨edge, mem, by simp [edgeFault, i]⟩
    simp [checkLibrary, clean, nonempty, found]
  · intro each exists_
    have fault : ∀ edge : Edge, edge.type ≠ "coupling_import" →
        (edge.type = "callback" ∨ edge.operatorImports = true) →
        edgeFault library.roles edge = some .illegalPayload := by
      intro edge i c
      simp only [edgeFault, i, ite_false]
      simp [c]
    have found : library.edges.findSome? (edgeFault library.roles) = some .illegalPayload := by
      apply first
      · intro edge mem
        rcases each edge mem with c | ⟨i, c⟩
        · exact Or.inl ((edgeFault_none_iff _ _).2 c)
        · exact Or.inr (fault edge i c)
      · obtain ⟨edge, mem, c⟩ := exists_
        rcases each edge mem with clean' | ⟨i, _⟩
        · exfalso
          obtain ⟨_, notCallback, noImports, _, _⟩ := clean'
          rcases c with c | c
          · exact notCallback c
          · rw [noImports] at c; cases c
        · exact ⟨edge, mem, fault edge i c⟩
    simp [checkLibrary, clean, nonempty, found]

/-- **`bind` is total and checked by name.** `checkBind` accepts exactly when
every key names a declared role, every declared role has a value, and every
role's value resolves to a component. -/
theorem checkBind_ok_iff (roles : List String) (bind : List (String × String))
    (isComponent : String → Bool) :
    checkBind roles bind isComponent = .ok () ↔
      (∀ entry ∈ bind, entry.1 ∈ roles) ∧
        ∀ role ∈ roles, ∃ value, bind.lookup role = some value ∧ isComponent value = true := by
  have roles_ok : ∀ roles : List String, checkRoles bind isComponent roles = .ok () ↔
      ∀ role ∈ roles, ∃ value, bind.lookup role = some value ∧ isComponent value = true := by
    intro roles
    induction roles with
    | nil => simp [checkRoles]
    | cons role rest ih =>
      simp only [checkRoles, List.mem_cons, forall_eq_or_imp]
      cases h : bind.lookup role with
      | none => simp
      | some value =>
        by_cases c : isComponent value = true
        · simp [c, ih]
        · simp [c]
  unfold checkBind
  by_cases keys : bind.all (fun entry => decide (entry.1 ∈ roles)) = true
  · simp only [keys, ite_true, roles_ok]
    simp only [List.all_eq_true, decide_eq_true_eq] at keys
    exact ⟨fun all => ⟨keys, all⟩, fun both => both.2⟩
  · simp only [keys, Bool.false_eq_true, ite_false, reduceCtorEq, false_iff, not_and]
    intro all
    exact absurd (List.all_eq_true.2 fun entry mem => by simpa using all entry mem) keys

/-- **Each binding fault has its code.** A key that names no role is
`coupling_import_unknown_role`; with every key a role, a role with no entry is
`coupling_import_role_unbound` when every earlier role's value is a component,
and a value that is not a component is `coupling_import_bind_not_a_component`
when every earlier role is bound to one and the later ones are all bound. -/
theorem checkBind_codes (roles : List String) (bind : List (String × String))
    (isComponent : String → Bool) :
    ((∃ entry ∈ bind, entry.1 ∉ roles) → checkBind roles bind isComponent = .error .unknownRole) ∧
    ((∀ entry ∈ bind, entry.1 ∈ roles) →
      (∀ role ∈ roles, ∀ value, bind.lookup role = some value → isComponent value = true) →
      (∃ role ∈ roles, bind.lookup role = none) →
      checkBind roles bind isComponent = .error .roleUnbound) ∧
    ((∀ entry ∈ bind, entry.1 ∈ roles) → (∀ role ∈ roles, (bind.lookup role).isSome) →
      (∃ role ∈ roles, ∃ value, bind.lookup role = some value ∧ isComponent value = false) →
      checkBind roles bind isComponent = .error .bindNotAComponent) := by
  have keysOk : (∀ entry ∈ bind, entry.1 ∈ roles) →
      bind.all (fun entry => decide (entry.1 ∈ roles)) = true :=
    fun all => List.all_eq_true.2 fun entry mem => by simpa using all entry mem
  refine ⟨?_, ?_, ?_⟩
  · rintro ⟨entry, mem, notRole⟩
    have : bind.all (fun entry => decide (entry.1 ∈ roles)) = false := by
      rw [Bool.eq_false_iff]
      intro all
      exact notRole (by simpa using List.all_eq_true.1 all entry mem)
    simp [checkBind, this]
  · intro keys components unbound
    simp only [checkBind, keysOk keys, ite_true]
    clear keys keysOk
    induction roles with
    | nil => simp at unbound
    | cons role rest ih =>
      simp only [checkRoles]
      cases h : bind.lookup role with
      | none => rfl
      | some value =>
        simp only [components role (List.mem_cons_self ..) value h, ite_true]
        apply ih (fun r mem => components r (List.mem_cons_of_mem _ mem))
        obtain ⟨r, mem, none⟩ := unbound
        rcases List.mem_cons.1 mem with rfl | mem
        · rw [h] at none; cases none
        · exact ⟨r, mem, none⟩
  · intro keys bound bad
    simp only [checkBind, keysOk keys, ite_true]
    clear keys keysOk
    induction roles with
    | nil => simp at bad
    | cons role rest ih =>
      simp only [checkRoles]
      obtain ⟨value, h⟩ := Option.isSome_iff_exists.1 (bound role (List.mem_cons_self ..))
      rw [h]
      by_cases c : isComponent value = true
      · simp only [c, ite_true]
        apply ih (fun r mem => bound r (List.mem_cons_of_mem _ mem))
        obtain ⟨r, mem, v, hv, notComponent⟩ := bad
        rcases List.mem_cons.1 mem with rfl | mem
        · rw [h] at hv; cases hv; rw [c] at notComponent; cases notComponent
        · exact ⟨r, mem, v, hv, notComponent⟩
      · simp [c]

/-! ## Component paths (§10.10.1) -/

open Esm.Scoping (System)

mutual

/-- Walk a `bind` value's segments: each names a key of the current system's
subsystem map (the root's are the top-level components), and the walk ends
on a system. -/
def walk : System → List String → Bool
  | _, [] => true
  | .mk _ subsystems, key :: rest => walkIn subsystems key rest

def walkIn : List (String × System) → String → List String → Bool
  | [], _, _ => false
  | (k, child) :: more, key, rest => if k = key then walk child rest else walkIn more key rest

end

mutual

/-- Every system of the tree, as the segments of its path from the root. -/
def systemPaths : System → List (List String)
  | .mk _ subsystems => [] :: systemPathsIn subsystems

def systemPathsIn : List (String × System) → List (List String)
  | [] => []
  | (k, child) :: more => (systemPaths child).map (k :: ·) ++ systemPathsIn more

end

theorem systemPathsIn_head : ∀ (subsystems : List (String × System)) (key : String)
    (rest : List String), key :: rest ∈ systemPathsIn subsystems → key ∈ subsystems.map Prod.fst
  | [], _, _, belongs => by simp [systemPathsIn] at belongs
  | (k, child) :: more, key, rest, belongs => by
    simp only [systemPathsIn, List.mem_append, List.mem_map, List.cons.injEq] at belongs
    rcases belongs with ⟨_, _, rfl, _⟩ | inMore
    · exact List.mem_cons_self ..
    · exact List.mem_cons_of_mem _ (systemPathsIn_head more key rest inMore)

mutual

theorem walk_iff : ∀ (system : System), Esm.Scoping.WellKeyed system →
    ∀ (path : List String), walk system path = true ↔ path ∈ systemPaths system
  | .mk names subsystems, keyed, path => by
    obtain ⟨distinct, keyedIn⟩ := keyed
    match path with
    | [] => simp [walk, systemPaths]
    | key :: rest =>
      simp only [walk, systemPaths, List.mem_cons, reduceCtorEq, false_or]
      exact walkIn_iff subsystems distinct keyedIn key rest

theorem walkIn_iff : ∀ (subsystems : List (String × System)),
    (subsystems.map Prod.fst).Nodup → Esm.Scoping.WellKeyedIn subsystems →
    ∀ (key : String) (rest : List String),
      walkIn subsystems key rest = true ↔ key :: rest ∈ systemPathsIn subsystems
  | [], _, _, key, rest => by simp [walkIn, systemPathsIn]
  | (k, child) :: more, distinct, keyed, key, rest => by
    obtain ⟨keyedChild, keyedMore⟩ := keyed
    have distinctMore : (more.map Prod.fst).Nodup := (List.nodup_cons.1 distinct).2
    have fresh : k ∉ more.map Prod.fst := (List.nodup_cons.1 distinct).1
    simp only [walkIn, systemPathsIn, List.mem_append, List.mem_map, List.cons.injEq]
    by_cases same : k = key
    · subst same
      simp only [ite_true, exists_eq_right_right, and_true]
      rw [walk_iff child keyedChild rest]
      constructor
      · exact fun inChild => Or.inl inChild
      · rintro (inChild | inMore)
        · exact inChild
        · exact absurd (systemPathsIn_head more k rest inMore) fresh
    · simp only [same, ite_false, false_and, and_false, exists_false, false_or]
      exact walkIn_iff more distinctMore keyedMore key rest

end

/-- The walk succeeds on a segment list iff it is the path of a system of the
tree, when every subsystem map has distinct keys. The root's own path, the
empty list, is one of them; `walk_component_iff` is the statement about
`bind` values. -/
theorem walk_iff_mem_systemPaths : ∀ (system : System), Esm.Scoping.WellKeyed system →
    ∀ (path : List String), walk system path = true ↔ path ∈ systemPaths system :=
  walk_iff

theorem systemPathsIn_ne_nil : ∀ (subsystems : List (String × System)),
    ∀ path ∈ systemPathsIn subsystems, path ≠ []
  | [], _, belongs => by simp [systemPathsIn] at belongs
  | (k, child) :: more, path, belongs => by
    simp only [systemPathsIn, List.mem_append, List.mem_map] at belongs
    rcases belongs with ⟨_, _, rfl⟩ | inMore
    · exact List.cons_ne_nil _ _
    · exact systemPathsIn_ne_nil more path inMore

mutual

theorem systemPaths_avoid : ∀ (system : System), Esm.Scoping.Avoids '.' system →
    ∀ path ∈ systemPaths system, ∀ segment ∈ path, '.' ∉ segment.toList
  | .mk _ subsystems, ⟨_, childrenAvoid⟩, path, belongs => by
    simp only [systemPaths, List.mem_cons] at belongs
    rcases belongs with rfl | inChildren
    · simp
    · exact systemPathsIn_avoid subsystems childrenAvoid path inChildren

theorem systemPathsIn_avoid : ∀ (subsystems : List (String × System)),
    Esm.Scoping.AvoidsIn '.' subsystems →
    ∀ path ∈ systemPathsIn subsystems, ∀ segment ∈ path, '.' ∉ segment.toList
  | [], _, path, belongs => by simp [systemPathsIn] at belongs
  | (k, child) :: more, ⟨keyAvoids, childAvoids, moreAvoid⟩, path, belongs => by
    simp only [systemPathsIn, List.mem_append, List.mem_map] at belongs
    rcases belongs with ⟨tail, inChild, rfl⟩ | inMore
    · intro segment inPath
      rcases List.mem_cons.1 inPath with rfl | inTail
      · exact keyAvoids
      · exact systemPaths_avoid child childAvoids tail inChild segment inTail
    · exact systemPathsIn_avoid more moreAvoid path inMore

end

open Esm.Scoping (Document segments dotted) in
/-- **A `bind` value names a component exactly when it is the dotted path of
one.** In a valid document (`Esm.Scoping.Document.Valid`: distinct keys in
every map, the two top-level maps disjoint, no `.` in any key), splitting a
non-empty `bind` value on `.` and walking the segments from the top-level
`models` and `reaction_systems` through nested `subsystems` succeeds iff the
value is a top-level component's key or such a key followed by `.`-joined
subsystem keys. The document root, the empty path, is not a component. -/
theorem walk_component_iff (document : Document) (valid : document.Valid) (value : String)
    (nonempty : value ≠ "") :
    walk document.system (segments value) = true ↔
      value ∈ (systemPathsIn (document.models ++ document.reactionSystems)).map dotted := by
  obtain ⟨keyed, avoids⟩ := valid.validKeys
  have notRoot : segments value ≠ [] := fun empty =>
    nonempty (by rw [← Esm.Scoping.dotted_segments value, empty]; simp [dotted])
  rw [walk_iff _ keyed]
  simp only [Document.system, systemPaths, List.mem_cons, notRoot, false_or]
  constructor
  · exact fun belongs => List.mem_map.2 ⟨_, belongs, Esm.Scoping.dotted_segments value⟩
  · intro belongs
    obtain ⟨path, mem, rfl⟩ := List.mem_map.1 belongs
    rwa [Esm.Scoping.segments_dotted path (systemPathsIn_avoid _ avoids.2 path mem)
      (systemPathsIn_ne_nil _ path mem)]

/-! ## Role substitution (§10.10.2) -/

/-- The top-level segment of a scoped reference, and the rest (from its first `.`). -/
def split (ref : String) : String × String :=
  (String.ofList (ref.toList.takeWhile (· ≠ '.')), String.ofList (ref.toList.dropWhile (· ≠ '.')))

/-- §10.10.2: a role-named top-level segment becomes its bound actual. -/
def substitute (bind : List (String × String)) (ref : String) : String :=
  match bind.lookup (split ref).1 with
  | some actual => actual ++ (split ref).2
  | none => ref

theorem split_scoped (role rest : String) (bare : '.' ∉ role.toList)
    (boundary : rest.toList.head? = none ∨ rest.toList.head? = some '.') :
    split (role ++ rest) = (role, rest) := by
  have take : (role.toList ++ rest.toList).takeWhile (· ≠ '.') = role.toList := by
    rw [List.takeWhile_append_of_pos (fun c mem => by
      simp only [ne_eq, decide_eq_true_eq]; rintro rfl; exact bare mem)]
    rcases boundary with h | h
    · simp [List.head?_eq_none_iff.1 h]
    · obtain ⟨tail, eq⟩ : ∃ tail, rest.toList = '.' :: tail := by
        cases r : rest.toList with
        | nil => simp [r] at h
        | cons c tail => simp [r] at h; exact ⟨tail, by rw [h]⟩
      simp [eq]
  have drop : (role.toList ++ rest.toList).dropWhile (· ≠ '.') = rest.toList := by
    rw [List.dropWhile_append_of_pos (fun c mem => by
      simp only [ne_eq, decide_eq_true_eq]; rintro rfl; exact bare mem)]
    rcases boundary with h | h
    · simp [List.head?_eq_none_iff.1 h]
    · obtain ⟨tail, eq⟩ : ∃ tail, rest.toList = '.' :: tail := by
        cases r : rest.toList with
        | nil => simp [r] at h
        | cons c tail => simp [r] at h; exact ⟨tail, by rw [h]⟩
      simp [eq]
  simp only [split, String.toList_append, take, drop, String.ofList_toList]

/-- **Role substitution rewrites the top-level segment only, simultaneously.**
For any `bind` map: a reference whose top-level segment (up to its first `.`)
is a bound role `R` is the actual bound to `R` followed by the reference's
remaining segments unchanged, and a reference whose top-level segment is bound
to nothing is unchanged. That the adapter applies it once to each authored
reference, so no substituted reference is substituted again, is a fact about
the adapter's single pass, not part of this statement. -/
theorem substitute_spec (bind : List (String × String)) :
    (∀ (role actual rest : String), '.' ∉ role.toList →
        (rest.toList.head? = none ∨ rest.toList.head? = some '.') →
        bind.lookup role = some actual → substitute bind (role ++ rest) = actual ++ rest) ∧
    (∀ ref, bind.lookup (split ref).1 = none → substitute bind ref = ref) := by
  refine ⟨fun role actual rest bare boundary bound => ?_, fun ref unbound => ?_⟩
  · simp [substitute, split_scoped role rest bare boundary, bound]
  · simp [substitute, unbound]

end Esm.Coupling.Import
