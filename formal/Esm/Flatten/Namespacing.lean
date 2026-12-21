import Esm.Scoping.Paths
import Mathlib.Data.List.Forall2
import Std.Data.HashSet.Lemmas

/-! Flattening's namespacing step (esm-libraries-spec §4.7.5 step 2, esm-spec
§10.7) and what it preserves.

A document's components form a tree (`Tree`): the top-level `models` and
`reaction_systems`, each with its declarations and its `subsystems`, at any
depth. Flattening lists every component with its path (`components`), names
every declaration by its dotted path (`qualifiedNames`) and rewrites each
reference of a component's equations and declarations into a flat name
(`qualifyName`). The flatten adapter (`Adapter/Flatten.lean`) reads the
document into a `Tree` and uses these three functions for its name list and
its name resolution, with the flat names indexed in a hash set.

The hierarchical system the flat one must agree with resolves each reference
in the scope of the component that owns it (§4.6, esm-libraries-spec §4.7.5
step 2): the independent variable stands for time; otherwise the reference's
segments are walked below the owning component (a bare name is a local
variable; a dotted one whose first segment is a local subsystem is a
subsystem-local reference), and failing that from the top level (§4.6). The
walk is `Esm.Scoping.resolve` on the tree, not a lookup in the flat name list.

Expressions are `Term`s: literals, references and operator applications, with
any interpretation of the literals and operators. Equations have a derivative
or bare-variable left-hand side; a declaration carries the expressions of its
update rules. A reaction system enters as the model of its §4.6.2 lowering
(`Esm/Reactions/Lowering.lean`, whose equations the adapter builds before it
reads the tree). -/

namespace Esm.Flatten

open Esm.Scoping

/-! ## Component trees -/

/-- A component with declarations carrying `D` and a payload `C` (its
equations), and its `subsystems` map in key order. -/
inductive Tree (D C : Type) where
  | mk (decls : List (String × D)) (payload : C) (subsystems : List (String × Tree D C))

variable {D C : Type}

instance [Inhabited C] : Inhabited (Tree D C) := ⟨.mk [] default []⟩

mutual

/-- The tree as the §4.6 walk sees it: declared names and subsystem keys. -/
def Tree.system : Tree D C → System
  | .mk decls _ subsystems => .mk (decls.map Prod.fst) (Tree.systemIn subsystems)

def Tree.systemIn : List (String × Tree D C) → List (String × System)
  | [] => []
  | (key, tree) :: more => (key, tree.system) :: Tree.systemIn more

end

/-- A document's top level as `Esm.Scoping.Document`. -/
def document (models reactionSystems : List (String × Tree D C)) : Esm.Scoping.Document :=
  ⟨Tree.systemIn models, Tree.systemIn reactionSystems⟩

/-- A component, with its path of segments from the top level. -/
structure Component (D C : Type) where
  path : List String
  decls : List (String × D)
  payload : C

mutual

/-- Every component of the tree at `path`, the tree's own first, then each
subsystem's in key order. -/
def Tree.components (path : List String) : Tree D C → List (Component D C)
  | .mk decls payload subsystems => ⟨path, decls, payload⟩ :: Tree.componentsIn path subsystems

def Tree.componentsIn (path : List String) : List (String × Tree D C) → List (Component D C)
  | [] => []
  | (key, tree) :: more => tree.components (path ++ [key]) ++ Tree.componentsIn path more

end

/-- Every component of a document whose top-level components are `tops`. -/
def components (tops : List (String × Tree D C)) : List (Component D C) := Tree.componentsIn [] tops

/-- Each declaration with its flat name, the dotted path of its owner and the
declared name (esm-spec §10.7), and its owner's dotted path. -/
def qualifiedDecls (cs : List (Component D C)) : List (String × String × D) :=
  cs.flatMap fun c => c.decls.map fun (name, decl) => (dotted (c.path ++ [name]), dotted c.path, decl)

/-- The flat name list. -/
def qualifiedNames (cs : List (Component D C)) : List String := (qualifiedDecls cs).map Prod.fst

/-! ## The flat name list is the list of dotted variable paths -/

theorem systemIn_append (xs ys : List (String × Tree D C)) :
    Tree.systemIn (xs ++ ys) = Tree.systemIn xs ++ Tree.systemIn ys := by
  induction xs with
  | nil => rfl
  | cons head more ih => obtain ⟨key, tree⟩ := head; simp [Tree.systemIn, ih]

theorem qualifiedNames_cons (c : Component D C) (cs : List (Component D C)) :
    qualifiedNames (c :: cs) = c.decls.map (fun decl => dotted (c.path ++ [decl.1])) ++
      qualifiedNames cs := by
  simp [qualifiedNames, qualifiedDecls, Function.comp_def]

theorem qualifiedNames_append (xs ys : List (Component D C)) :
    qualifiedNames (xs ++ ys) = qualifiedNames xs ++ qualifiedNames ys := by
  simp [qualifiedNames, qualifiedDecls]

mutual

theorem qualifiedNames_components (path : List String) : ∀ tree : Tree D C,
    qualifiedNames (tree.components path) = (paths tree.system).map (fun p => dotted (path ++ p))
  | .mk decls payload subsystems => by
    rw [Tree.components, qualifiedNames_cons, Tree.system, paths, List.map_append,
      qualifiedNames_componentsIn path subsystems]
    simp [Function.comp_def]

theorem qualifiedNames_componentsIn (path : List String) : ∀ trees : List (String × Tree D C),
    qualifiedNames (Tree.componentsIn path trees) =
      (pathsIn (Tree.systemIn trees)).map (fun p => dotted (path ++ p))
  | [] => by simp [Tree.componentsIn, Tree.systemIn, pathsIn, qualifiedNames, qualifiedDecls]
  | (key, tree) :: more => by
    rw [Tree.componentsIn, qualifiedNames_append, qualifiedNames_components (path ++ [key]) tree,
      qualifiedNames_componentsIn path more, Tree.systemIn, pathsIn, List.map_append]
    simp [Function.comp_def]

end

/-- **The flattener's name list is exactly the document's dotted variable
paths**, in the same order. -/
theorem qualifiedNames_eq_dotted_paths (models reactionSystems : List (String × Tree D C)) :
    qualifiedNames (components (models ++ reactionSystems)) =
      (paths (document models reactionSystems).system).map dotted := by
  rw [components, qualifiedNames_componentsIn, Esm.Scoping.Document.system, document, paths,
    ← systemIn_append]
  simp

/-- **In a valid document, a name is in the flattener's name list iff splitting
it on `.` and walking the segments (§4.6) finds a declared variable.** -/
theorem mem_qualifiedNames_iff_resolve (models reactionSystems : List (String × Tree D C))
    (valid : (document models reactionSystems).Valid) (name : String) :
    name ∈ qualifiedNames (components (models ++ reactionSystems)) ↔
      resolve (document models reactionSystems).system (segments name) = true := by
  rw [qualifiedNames_eq_dotted_paths,
    valid_document_resolve_segments_iff_mem_dotted _ valid]

/-! ## Component paths avoid `.` -/

mutual

theorem components_avoid (path : List String) (pathAvoids : ∀ s ∈ path, '.' ∉ s.toList) :
    ∀ tree : Tree D C, Avoids '.' tree.system → ∀ c ∈ tree.components path,
      (∀ s ∈ c.path, '.' ∉ s.toList) ∧ (∀ decl ∈ c.decls, '.' ∉ decl.1.toList) ∧
        path.length ≤ c.path.length
  | .mk decls payload subsystems, ⟨namesAvoid, subsAvoid⟩, c, belongs => by
    rw [Tree.components, List.mem_cons] at belongs
    rcases belongs with rfl | inner
    · refine ⟨pathAvoids, fun decl inDecls => ?_, Nat.le_refl _⟩
      exact namesAvoid decl.1 (List.mem_map.2 ⟨decl, inDecls, rfl⟩)
    · obtain ⟨a, b, longer⟩ := componentsIn_avoid path pathAvoids subsystems subsAvoid c inner
      exact ⟨a, b, Nat.le_of_lt longer⟩

theorem componentsIn_avoid (path : List String) (pathAvoids : ∀ s ∈ path, '.' ∉ s.toList) :
    ∀ trees : List (String × Tree D C), AvoidsIn '.' (Tree.systemIn trees) →
      ∀ c ∈ Tree.componentsIn path trees,
      (∀ s ∈ c.path, '.' ∉ s.toList) ∧ (∀ decl ∈ c.decls, '.' ∉ decl.1.toList) ∧
        path.length < c.path.length
  | [], _, c, belongs => by simp [Tree.componentsIn] at belongs
  | (key, tree) :: more, ⟨keyAvoids, treeAvoids, moreAvoid⟩, c, belongs => by
    rw [Tree.componentsIn, List.mem_append] at belongs
    rcases belongs with inTree | inMore
    · have extended : ∀ s ∈ path ++ [key], '.' ∉ s.toList := by
        intro s inPath
        rcases List.mem_append.1 inPath with inPrefix | isKey
        · exact pathAvoids s inPrefix
        · rw [List.mem_singleton.1 isKey]; exact keyAvoids
      obtain ⟨a, b, longer⟩ := components_avoid (path ++ [key]) extended tree treeAvoids c inTree
      refine ⟨a, b, ?_⟩
      simp only [List.length_append, List.length_singleton] at longer
      omega
    · exact componentsIn_avoid path pathAvoids more moreAvoid c inMore

end

/-- In a valid document every component's path is non-empty, and its segments
and declared names contain no `.`. -/
theorem _root_.Esm.Scoping.Document.Valid.component_avoids {models reactionSystems : List (String × Tree D C)}
    (valid : (document models reactionSystems).Valid) :
    ∀ c ∈ components (models ++ reactionSystems), c.path ≠ [] ∧
      (∀ s ∈ c.path, '.' ∉ s.toList) ∧ ∀ decl ∈ c.decls, '.' ∉ decl.1.toList := by
  intro c belongs
  have avoids : AvoidsIn '.' (Tree.systemIn (models ++ reactionSystems)) := by
    rw [systemIn_append]; exact valid.noDots
  obtain ⟨a, b, longer⟩ := componentsIn_avoid [] (by simp) _ avoids c belongs
  exact ⟨List.ne_nil_of_length_pos longer, a, b⟩

/-! ## Expressions -/

/-- An expression: a literal, a reference or an operator application. -/
inductive Term (R L : Type) where
  | lit (value : L)
  | ref (name : R)
  | app (op : String) (args : List (Term R L))

variable {R R' R'' L : Type}

mutual

/-- Rewrite every reference; fails if any reference fails. -/
def Term.traverse (f : R → Option R') : Term R L → Option (Term R' L)
  | .lit value => some (.lit value)
  | .ref name => (f name).map .ref
  | .app op args => (Term.traverseList f args).map (.app op)

def Term.traverseList (f : R → Option R') : List (Term R L) → Option (List (Term R' L))
  | [] => some []
  | term :: more =>
    match term.traverse f, Term.traverseList f more with
    | some head, some tail => some (head :: tail)
    | _, _ => none

end

mutual

def Term.map (f : R → R') : Term R L → Term R' L
  | .lit value => .lit value
  | .ref name => .ref (f name)
  | .app op args => .app op (Term.mapList f args)

def Term.mapList (f : R → R') : List (Term R L) → List (Term R' L)
  | [] => []
  | term :: more => term.map f :: Term.mapList f more

end

section Eval

variable {α : Type} (lit : L → α) (app : String → List α → α)

mutual

/-- Evaluate with the literals read by `lit`, each operator applied by `app`
to its evaluated operands, and each reference looked up in `env`. -/
def Term.eval (env : R → α) : Term R L → α
  | .lit value => lit value
  | .ref name => env name
  | .app op args => app op (Term.evalList env args)

def Term.evalList (env : R → α) : List (Term R L) → List α
  | [] => []
  | term :: more => term.eval env :: Term.evalList env more

end

mutual

theorem Term.eval_map (f : R → R') (env : R' → α) :
    ∀ term : Term R L, (term.map f).eval lit app env = term.eval lit app (env ∘ f)
  | .lit _ => rfl
  | .ref _ => rfl
  | .app op args => by
    simp only [Term.map, Term.eval]
    rw [Term.evalList_mapList f env args]

theorem Term.evalList_mapList (f : R → R') (env : R' → α) :
    ∀ terms : List (Term R L),
      Term.evalList lit app env (Term.mapList f terms) = Term.evalList lit app (env ∘ f) terms
  | [] => rfl
  | term :: more => by
    simp only [Term.mapList, Term.evalList]
    rw [Term.eval_map f env term, Term.evalList_mapList f env more]

end

end Eval

mutual

/-- Renaming then reading back is renaming by the composite. -/
theorem Term.traverse_map (f : R → Option R') (g : R' → R'') (h : R → Option R'')
    (agree : ∀ name, (f name).map g = h name) :
    ∀ term : Term R L, (term.traverse f).map (Term.map g) = term.traverse h
  | .lit _ => rfl
  | .ref name => by
    simp only [Term.traverse, ← agree name]
    cases f name <;> rfl
  | .app op args => by
    simp only [Term.traverse]
    rw [← Term.traverseList_mapList f g h agree args]
    cases Term.traverseList f args <;> rfl

theorem Term.traverseList_mapList (f : R → Option R') (g : R' → R'') (h : R → Option R'')
    (agree : ∀ name, (f name).map g = h name) :
    ∀ terms : List (Term R L),
      (Term.traverseList f terms).map (Term.mapList g) = Term.traverseList h terms
  | [] => rfl
  | term :: more => by
    simp only [Term.traverseList]
    rw [← Term.traverse_map f g h agree term, ← Term.traverseList_mapList f g h agree more]
    cases term.traverse f <;> cases Term.traverseList f more <;> rfl

end

/-! ## Lists -/

/-- Apply `f` to each element; fails if any application fails. -/
def traverseL {α β : Type} (f : α → Option β) : List α → Option (List β)
  | [] => some []
  | x :: xs =>
    match f x, traverseL f xs with
    | some y, some ys => some (y :: ys)
    | _, _ => none

theorem traverseL_map {α β γ : Type} (f : α → Option β) (g : β → γ) (h : α → Option γ) :
    ∀ xs : List α, (∀ x ∈ xs, (f x).map g = h x) → (traverseL f xs).map (List.map g) = traverseL h xs
  | [], _ => rfl
  | x :: xs, agree => by
    simp only [traverseL]
    rw [← agree x (List.mem_cons_self ..),
      ← traverseL_map f g h xs (fun y inXs => agree y (List.mem_cons_of_mem _ inXs))]
    cases f x <;> cases traverseL f xs <;> rfl

theorem traverseL_eq_some {α β : Type} (f : α → Option β) :
    ∀ (xs : List α) (ys : List β), traverseL f xs = some ys → List.Forall₂ (fun x y => f x = some y) xs ys
  | [], ys, done => by cases done; exact .nil
  | x :: xs, ys, done => by
    simp only [traverseL] at done
    cases fx : f x with
    | none => simp [fx] at done
    | some y =>
      cases rest : traverseL f xs with
      | none => simp [fx, rest] at done
      | some more =>
        simp only [fx, rest, Option.some.injEq] at done
        subst done
        exact .cons fx (traverseL_eq_some f xs more rest)

/-! ## Equations and declarations -/

/-- The left-hand side of a modelled equation. -/
inductive Kind where
  /-- `D(x) ~ rhs` (with `wrt` absent or `t`). -/
  | derivative
  /-- `x ~ rhs`: an observed or algebraic definition. -/
  | observed
  deriving DecidableEq

/-- An equation whose left-hand side is the variable `lhs`, a reference. -/
structure Equation (R L : Type) where
  kind : Kind
  lhs : R
  rhs : Term R L

/-- A declaration's update rules, each the list of its expressions (`when`,
`expression`, `unit_conversion`, and the declaration's `lb`/`ub`). -/
abbrev Rules (R L : Type) := List (List (Term R L))

/-- A model: each declaration carries its rules, each component its equations. -/
abbrev Model (L : Type) := Tree (Rules String L) (List (Equation String L))

/-- A system with names `N` for declarations and references `R`: declarations
with their rules, and equations. -/
structure Assembled (N R L : Type) where
  decls : List (N × Rules R L)
  equations : List (Equation R L)

def Equation.map (f : R → R') (equation : Equation R L) : Equation R' L :=
  ⟨equation.kind, f equation.lhs, equation.rhs.map f⟩

def Equation.traverse (f : R → Option R') (equation : Equation R L) : Option (Equation R' L) :=
  match f equation.lhs, equation.rhs.traverse f with
  | some lhs, some rhs => some ⟨equation.kind, lhs, rhs⟩
  | _, _ => none

def Rules.traverse (f : R → Option R') (rules : Rules R L) : Option (Rules R' L) :=
  traverseL (traverseL (Term.traverse f)) rules

def Rules.map (f : R → R') (rules : Rules R L) : Rules R' L := List.map (List.map (Term.map f)) rules

theorem Equation.traverse_map (f : R → Option R') (g : R' → R'') (h : R → Option R'')
    (agree : ∀ name, (f name).map g = h name) (equation : Equation R L) :
    (equation.traverse f).map (Equation.map g) = equation.traverse h := by
  simp only [Equation.traverse]
  rw [← agree equation.lhs, ← Term.traverse_map f g h agree equation.rhs]
  cases f equation.lhs <;> cases equation.rhs.traverse f <;> rfl

theorem Rules.traverse_map (f : R → Option R') (g : R' → R'') (h : R → Option R'')
    (agree : ∀ name, (f name).map g = h name) (rules : Rules R L) :
    (Rules.traverse f rules).map (Rules.map g) = Rules.traverse h rules := by
  unfold Rules.traverse Rules.map
  apply traverseL_map
  intro rule _
  apply traverseL_map
  intro term _
  exact Term.traverse_map f g h agree term

/-- Rename a component's declarations and equations, naming each declaration
by `name` applied to its key. -/
def renameComponent {N : Type} (name : String → N) (f : String → Option R)
    (c : Component (Rules String L) (List (Equation String L))) : Option (Assembled N R L) :=
  match traverseL (fun entry => (Rules.traverse f entry.2).map (name entry.1, ·)) c.decls,
      traverseL (Equation.traverse f) c.payload with
  | some decls, some equations => some ⟨decls, equations⟩
  | _, _ => none

/-- Concatenate the components' parts, in component order. -/
def Assembled.join {N : Type} (parts : List (Assembled N R L)) : Assembled N R L :=
  ⟨parts.flatMap (·.decls), parts.flatMap (·.equations)⟩

/-! ## Flattening -/

/-- The independent variable (the adapter treats an empty name as no
independent variable). -/
def isTime (time name : String) : Bool := !time.isEmpty && name == time

/-- `owner.name`. -/
def scopedName (owner name : String) : String := owner ++ "." ++ name

/-- The flat name of a reference `name` read in the component whose dotted path
is `owner`: the independent variable stays itself, then the owner-relative
name, then the name as written, whichever is in the flat name index. -/
def qualifyNameWith (contains : String → Bool) (time owner name : String) : Option String :=
  if isTime time name then some name
  else if contains (scopedName owner name) then some (scopedName owner name)
  else if contains name then some name
  else none

/-- Resolve a reference with the model's flat name list. -/
def qualifyName (names : List String) (time owner name : String) : Option String :=
  qualifyNameWith names.contains time owner name

/-- The adapter's hash index gives the same resolution as the model's list. -/
theorem qualifyNameWith_ofList (names : List String) (time owner name : String) :
    qualifyNameWith (Std.HashSet.ofList names).contains time owner name =
      qualifyName names time owner name := by
  simp [qualifyNameWith, qualifyName]

/-- Flatten: name every declaration by its dotted path and rewrite every
reference of each component in that component's scope. -/
def flatten (time : String) (tops : List (String × Model L)) : Option (Assembled String String L) :=
  let cs := components tops
  let names := qualifiedNames cs
  (traverseL (fun c => renameComponent (fun key => dotted (c.path ++ [key]))
    (qualifyName names time (dotted c.path)) c) cs).map Assembled.join

/-! ## The hierarchical system -/

/-- A reference resolved in the hierarchy: time, or a variable's path. -/
inductive HRef where
  | time
  | path (segments : List String)
  deriving DecidableEq

/-- §4.6 in the scope of the component at `owner`: time, else the reference's
segments walked below `owner`, else walked from the top level. -/
def resolveAt (system : System) (time : String) (owner : List String) (name : String) :
    Option HRef :=
  if isTime time name then some .time
  else if resolve system (owner ++ segments name) then some (.path (owner ++ segments name))
  else if resolve system (segments name) then some (.path (segments name))
  else none

/-- The hierarchical system: every component's declarations under their paths,
and its equations with each reference resolved in the component's own scope.
`none` when some reference resolves nowhere. -/
def hierarchical (system : System) (time : String) (tops : List (String × Model L)) :
    Option (Assembled (List String) HRef L) :=
  (traverseL (fun c => renameComponent (fun key => c.path ++ [key]) (resolveAt system time c.path) c)
    (components tops)).map Assembled.join

/-- The hierarchical state: each variable's value at its path, and time. -/
def hierEnv {α : Type} (state : List String → α) (now : α) : HRef → α
  | .time => now
  | .path p => state p

/-- A flat name read back as a hierarchical reference. -/
def readName (time name : String) : HRef := if isTime time name then .time else .path (segments name)

/-- The flat environment: the independent variable reads time, every other
name reads the flat state. -/
def flatEnv {α : Type} (time : String) (state : String → α) (now : α) (name : String) : α :=
  if isTime time name then now else state name

/-- The flat environment is the hierarchical one, at the state that gives each
path the flat state's value at its dotted name, read through `readName`. -/
theorem flatEnv_eq {α : Type} (time : String) (state : String → α) (now : α) :
    flatEnv time state now = hierEnv (fun path => state (dotted path)) now ∘ readName time := by
  funext name
  simp only [flatEnv, Function.comp_apply, readName]
  split <;> simp [hierEnv, dotted_segments]

/-- A flat system read back: declaration names split into paths and every
reference read back. -/
def Assembled.read (time : String) (flat : Assembled String String L) :
    Assembled (List String) HRef L :=
  ⟨flat.decls.map fun (name, rules) => (segments name, Rules.map (readName time) rules),
    flat.equations.map (Equation.map (readName time))⟩

/-! ## Flattening preserves the hierarchical system -/

theorem segments_scopedName (owner name : String) :
    segments (scopedName owner name) = segments owner ++ segments name := by
  have split (s : String) : segments s = (s.toList.splitOn '.').map String.ofList := by
    simp [segments, String.toList_split_char]
  rw [split, split, split, scopedName, String.toList_append, String.toList_append]
  simp [List.splitOn_append_cons_self]

theorem dot_mem_dotted (path : List String) (longer : 2 ≤ path.length) :
    '.' ∈ (dotted path).toList := by
  match path, longer with
  | first :: second :: more, _ =>
    simp [dotted, String.toList_intercalate, List.intercalate]

theorem dot_mem_scopedName (owner name : String) : '.' ∈ (scopedName owner name).toList := by
  simp [scopedName]

theorem not_isTime_of_dot (time name : String) (timeAvoids : '.' ∉ time.toList)
    (dot : '.' ∈ name.toList) : isTime time name = false := by
  simp only [isTime, Bool.and_eq_false_iff, Bool.not_eq_eq_eq_not, beq_eq_false_iff_ne]
  right
  rintro rfl
  exact timeAvoids dot

/-- A name the walk finds from the top level has at least two segments: the
top level declares no variable. -/
theorem two_le_of_resolve_top (tops : List (String × System)) (path : List String)
    (found : resolve (.mk [] tops) path = true) : 2 ≤ path.length := by
  match path with
  | [] => simp [resolve] at found
  | [_] => simp [resolve] at found
  | _ :: _ :: _ => simp

/-- **Per reference: the flat name, read back, is the hierarchical resolution.** -/
theorem qualifyName_read {models reactionSystems : List (String × Model L)}
    (valid : (document models reactionSystems).Valid) (time : String)
    (timeAvoids : '.' ∉ time.toList) (c : Component (Rules String L) (List (Equation String L)))
    (belongs : c ∈ components (models ++ reactionSystems)) (name : String) :
    (qualifyName (qualifiedNames (components (models ++ reactionSystems))) time (dotted c.path)
      name).map (readName time) =
      resolveAt (document models reactionSystems).system time c.path name := by
  obtain ⟨nonempty, pathAvoids, _⟩ := valid.component_avoids c belongs
  have ownerSegments : segments (dotted c.path) = c.path :=
    segments_dotted c.path pathAvoids nonempty
  unfold qualifyName qualifyNameWith resolveAt
  by_cases timeName : isTime time name = true
  · simp [timeName, readName]
  · simp only [timeName, Bool.false_eq_true, ite_false, List.contains_iff_mem]
    have localIff : scopedName (dotted c.path) name ∈
        qualifiedNames (components (models ++ reactionSystems)) ↔
        resolve (document models reactionSystems).system (c.path ++ segments name) = true := by
      rw [mem_qualifiedNames_iff_resolve _ _ valid, segments_scopedName, ownerSegments]
    have topIff := mem_qualifiedNames_iff_resolve _ _ valid name
    by_cases local_ : resolve (document models reactionSystems).system (c.path ++ segments name) = true
    · simp only [eq_true (localIff.2 local_), eq_true local_, ite_true]
      simp [readName, not_isTime_of_dot time _ timeAvoids (dot_mem_scopedName _ _),
        segments_scopedName, ownerSegments]
    · simp only [eq_false (mt localIff.1 local_), eq_false local_, ite_false]
      by_cases top : resolve (document models reactionSystems).system (segments name) = true
      · simp only [eq_true (topIff.2 top), eq_true top, ite_true]
        simp [readName, timeName]
      · simp only [eq_false (mt topIff.1 top), eq_false top, ite_false]
        rfl

theorem renameComponent_read {models reactionSystems : List (String × Model L)}
    (valid : (document models reactionSystems).Valid) (time : String)
    (timeAvoids : '.' ∉ time.toList) (c : Component (Rules String L) (List (Equation String L)))
    (belongs : c ∈ components (models ++ reactionSystems)) :
    (renameComponent (fun key => dotted (c.path ++ [key]))
      (qualifyName (qualifiedNames (components (models ++ reactionSystems))) time (dotted c.path)) c).map
        (Assembled.read time) =
      renameComponent (fun key => c.path ++ [key])
        (resolveAt (document models reactionSystems).system time c.path) c := by
  obtain ⟨nonempty, pathAvoids, declAvoids⟩ := valid.component_avoids c belongs
  have agree := qualifyName_read valid time timeAvoids c belongs
  unfold renameComponent
  have decls := traverseL_map
    (fun (entry : String × Rules String L) =>
      (Rules.traverse (qualifyName (qualifiedNames (components (models ++ reactionSystems))) time
        (dotted c.path)) entry.2).map (dotted (c.path ++ [entry.1]), ·))
    (fun (entry : String × Rules String L) => (segments entry.1, Rules.map (readName time) entry.2))
    (fun (entry : String × Rules String L) =>
      (Rules.traverse (resolveAt (document models reactionSystems).system time c.path) entry.2).map
        (c.path ++ [entry.1], ·))
    c.decls (by
      intro entry inDecls
      have keySegments : segments (dotted (c.path ++ [entry.1])) = c.path ++ [entry.1] := by
        apply segments_dotted
        · intro s inPath
          rcases List.mem_append.1 inPath with inOwner | isKey
          · exact pathAvoids s inOwner
          · rw [List.mem_singleton.1 isKey]; exact declAvoids entry inDecls
        · simp
      rw [← Rules.traverse_map _ (readName time) _ agree entry.2]
      cases Rules.traverse _ entry.2 <;> simp [keySegments])
  have equations := traverseL_map
    (Equation.traverse (qualifyName (qualifiedNames (components (models ++ reactionSystems))) time
      (dotted c.path)))
    (Equation.map (readName time))
    (Equation.traverse (resolveAt (document models reactionSystems).system time c.path))
    c.payload (fun equation _ => Equation.traverse_map _ _ _ agree equation)
  rw [← decls, ← equations]
  cases traverseL _ c.decls <;> cases traverseL _ c.payload <;> rfl

/-- **Flattening preserves the hierarchical system.** In a valid document whose
independent variable contains no `.`, the flat system with every name read
back (a declaration's name split into its path, a reference into the path it
names or time) is the hierarchical system, in which each reference is
resolved by the §4.6 walk in its owner's scope; and flattening refuses
exactly when some reference resolves nowhere. -/
theorem flatten_read (time : String) (models reactionSystems : List (String × Model L))
    (valid : (document models reactionSystems).Valid) (timeAvoids : '.' ∉ time.toList) :
    (flatten time (models ++ reactionSystems)).map (Assembled.read time) =
      hierarchical (document models reactionSystems).system time (models ++ reactionSystems) := by
  simp only [flatten, hierarchical]
  have parts := traverseL_map _ (Assembled.read time) _ (components (models ++ reactionSystems))
    (fun c belongs => renameComponent_read valid time timeAvoids c belongs)
  rw [← parts]
  cases traverseL _ (components (models ++ reactionSystems)) with
  | none => rfl
  | some flat =>
    simp only [Option.map_some, Assembled.join, Assembled.read, List.map_flatMap,
      List.flatMap_map]

/-- **Flattening refuses exactly when the hierarchical system is undefined**:
when some reference of some component resolves nowhere in its scope. -/
theorem flatten_eq_none_iff (time : String) (models reactionSystems : List (String × Model L))
    (valid : (document models reactionSystems).Valid) (timeAvoids : '.' ∉ time.toList) :
    flatten time (models ++ reactionSystems) = none ↔
      hierarchical (document models reactionSystems).system time (models ++ reactionSystems) = none := by
  rw [← flatten_read time models reactionSystems valid timeAvoids, Option.map_eq_none_iff]

/-- **Flattening preserves every right-hand side and every update binding.**
In a valid document whose independent variable contains no `.`, when
flattening succeeds the hierarchical system is defined, and, for any
interpretation of literals and operators, any flat state and any time:
the flat equations correspond one to one and in order to the hierarchical
ones, with the same kind, a left-hand side naming the same variable, and a
right-hand side whose value at any flat state equals the hierarchical one's at
the state giving each path the flat state's value at its dotted name; and the flat declarations correspond one to one and in order to the
hierarchical ones, each named by its dotted path, with the same update rules
holding the same number of expressions, each evaluating to the same value. -/
theorem flatten_preserves {α : Type} (lit : L → α) (app : String → List α → α) (time : String)
    (models reactionSystems : List (String × Model L))
    (valid : (document models reactionSystems).Valid) (timeAvoids : '.' ∉ time.toList)
    (flat : Assembled String String L) (done : flatten time (models ++ reactionSystems) = some flat) :
    ∃ hier, hierarchical (document models reactionSystems).system time (models ++ reactionSystems) =
        some hier ∧
      List.Forall₂ (fun (fe : Equation String L) (he : Equation HRef L) =>
        fe.kind = he.kind ∧ readName time fe.lhs = he.lhs ∧
          ∀ (state : String → α) (now : α),
            fe.rhs.eval lit app (flatEnv time state now) =
              he.rhs.eval lit app (hierEnv (fun path => state (dotted path)) now))
        flat.equations hier.equations ∧
      List.Forall₂ (fun (fd : String × Rules String L) (hd : List String × Rules HRef L) =>
        segments fd.1 = hd.1 ∧
          List.Forall₂ (List.Forall₂ (fun (ft : Term String L) (ht : Term HRef L) =>
            ∀ (state : String → α) (now : α),
              ft.eval lit app (flatEnv time state now) =
                ht.eval lit app (hierEnv (fun path => state (dotted path)) now)))
            fd.2 hd.2)
        flat.decls hier.decls := by
  refine ⟨flat.read time, ?_, ?_, ?_⟩
  · rw [← flatten_read time models reactionSystems valid timeAvoids, done]; rfl
  · simp only [Assembled.read, List.forall₂_map_right_iff]
    apply List.forall₂_same.2
    intro equation _
    refine ⟨rfl, rfl, fun state now => ?_⟩
    simp only [Equation.map, Term.eval_map, flatEnv_eq]
  · simp only [Assembled.read, List.forall₂_map_right_iff]
    apply List.forall₂_same.2
    intro decl _
    refine ⟨rfl, ?_⟩
    simp only [Rules.map, List.forall₂_map_right_iff]
    apply List.forall₂_same.2
    intro rule _
    apply List.forall₂_same.2
    intro term _ state now
    rw [Term.eval_map, flatEnv_eq]

end Esm.Flatten
