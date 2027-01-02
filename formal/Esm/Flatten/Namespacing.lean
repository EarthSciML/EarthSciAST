import Esm.Scoping.Paths
import Mathlib.Data.List.Forall2
import Std.Data.HashSet.Lemmas

/-! Flattening's namespacing step (esm-libraries-spec §4.7.5 step 2, esm-spec
§10.7) and what it preserves.

A document's components form a tree (`Tree`): the top-level `models` and
`reaction_systems`, each with its declarations and its `subsystems`, at any
depth. Flattening lists every component with its path (`components`), names
every declaration by its dotted path (`qualifiedNames`) and rewrites each
reference and join name of a component's equations and declarations into a flat
name (`qualifyRef`, `qualifyKey`). The flatten adapter (`Adapter/Flatten.lean`)
reads the document into a `Tree` and uses these functions for its name list and
its name resolution, with flat names and component paths indexed in hash sets.

The hierarchical system the flat one must agree with resolves each reference
in the scope of the component that owns it (§4.6, esm-libraries-spec §4.7.5
step 2, Q-132 ruling 2026-12-21): the independent variable stands for time;
a bare name, or a dotted name whose first segment is a key of the owner's
`subsystems` (`localHead`, read off the tree), is walked below the owning
component and nowhere else; any other dotted name is walked from the top
level. There is no fallback from the first reading to the second. The walk is
`Esm.Scoping.resolve` on the tree, not a lookup in the flat name list.

Expressions are `Term`s: literals, references and nodes. A node binds loop
symbols (a `faq`'s `output_idx` entries and `ranges` keys, an `integral`'s
variable), carries join names (§5.5.6 of the conformance spec) and has operands
inside and outside the binders' scope; its interpretation is any function of the
operands' values at every assignment of its loop symbols, which covers a
reduction in any order, a filter, a range bound and a gather. A bare name some
enclosing node binds is the loop symbol (esm-spec §4.3, "Shadowing"); a dotted
name never is. An equation has any left-hand side: `D(x)`, `x`, an element, a
`faq` over elements or an implicit expression. The definition
`index(V, k) ~ faq{k}(…)` is read with its left-hand side a node that binds the
right-hand `faq`'s output symbols over the subscripts and holds `V` outside them
(§6.3.1). A declaration keeps its `shape` and `default` and carries the
expressions of its update rules and bounds. A reaction system enters as the
model of its §4.6.2 lowering (`Esm/Reactions/Lowering.lean`, whose equations the
adapter builds before it reads the tree).

Index sets are document scoped: their names are never prefixed. They occur in a
declaration's `shape` and in a node's `ranges`, which flattening copies, as a
join key, and as a coordinate symbol (§4.9.1), which is in scope in every
component that declares no variable of that name. -/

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

/-- A document flattening can read: its walked keys are valid
(`Esm.Scoping.Document.Valid`, the scoping rules) and, a flatten-side rule
kept apart from them, its independent variable `time` contains no `.`
(§4.9.1.5, Q-133 ruling 2026-12-21, `dotted_independent_variable`), so no
flat name (which always contains one) spells it. -/
structure FlattenValid (time : String) (models reactionSystems : List (String × Tree D C)) :
    Prop where
  keys : (document models reactionSystems).Valid
  timeNoDot : '.' ∉ time.toList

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

/-! ## The flattener's component list is the document's component paths -/

mutual

theorem components_paths (path : List String) : ∀ tree : Tree D C,
    (tree.components path).map (·.path) = path :: (componentPaths tree.system).map (path ++ ·)
  | .mk decls payload subsystems => by
    rw [Tree.components, List.map_cons, components_pathsIn path subsystems, Tree.system,
      componentPaths]

theorem components_pathsIn (path : List String) : ∀ trees : List (String × Tree D C),
    (Tree.componentsIn path trees).map (·.path) =
      (componentPathsIn (Tree.systemIn trees)).map (path ++ ·)
  | [] => by simp [Tree.componentsIn, Tree.systemIn, componentPathsIn]
  | (key, tree) :: more => by
    rw [Tree.componentsIn, List.map_append, components_paths (path ++ [key]) tree,
      components_pathsIn path more, Tree.systemIn, componentPathsIn]
    simp [Function.comp_def]

end

/-- **The flattener's components are exactly the document's components**, by
path, in the same order. -/
theorem components_eq_componentPaths (models reactionSystems : List (String × Tree D C)) :
    (components (models ++ reactionSystems)).map (·.path) =
      componentPaths (document models reactionSystems).system := by
  rw [components, components_pathsIn, Esm.Scoping.Document.system, document, componentPaths,
    ← systemIn_append]
  simp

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

/-! ## Expressions -/

/-- An expression. In `node head binders keys outer inner`, `head` holds the
operator and every field flattening copies (`semiring`, a range's index set, …),
`binders` the loop symbols the node binds, `keys` its join names, `inner` the
operands in the binders' scope and `outer` those outside it. -/
inductive Term (R L : Type) where
  | lit (value : L)
  | ref (name : R)
  | node (head : L) (binders : List String) (keys : List R) (outer inner : List (Term R L))

variable {R R' R'' L : Type}

/-- How the names of an expression are rewritten: a reference under the loop
symbols its enclosing nodes bind, a join name under the symbols its own node
binds. `none` refuses. -/
structure Resolver (R R' : Type) where
  ref : List String → R → Option R'
  key : List String → R → Option R'

/-- A rewriting that never refuses. -/
structure Renamer (R R' : Type) where
  ref : List String → R → R'
  key : List String → R → R'

mutual

/-- Rewrite every name in its scope; fails if any name fails. -/
def Term.traverse (f : Resolver R R') (bound : List String) : Term R L → Option (Term R' L)
  | .lit value => some (.lit value)
  | .ref name => (f.ref bound name).map .ref
  | .node head binders keys outer inner =>
    match traverseL (f.key binders) keys, Term.traverseList f bound outer,
        Term.traverseList f (binders ++ bound) inner with
    | some keys, some outer, some inner => some (.node head binders keys outer inner)
    | _, _, _ => none

def Term.traverseList (f : Resolver R R') (bound : List String) :
    List (Term R L) → Option (List (Term R' L))
  | [] => some []
  | term :: more =>
    match term.traverse f bound, Term.traverseList f bound more with
    | some head, some tail => some (head :: tail)
    | _, _ => none

end

mutual

def Term.map (f : Renamer R R') (bound : List String) : Term R L → Term R' L
  | .lit value => .lit value
  | .ref name => .ref (f.ref bound name)
  | .node head binders keys outer inner =>
    .node head binders (keys.map (f.key binders)) (Term.mapList f bound outer)
      (Term.mapList f (binders ++ bound) inner)

def Term.mapList (f : Renamer R R') (bound : List String) : List (Term R L) → List (Term R' L)
  | [] => []
  | term :: more => term.map f bound :: Term.mapList f bound more

end

/-- What a join name denotes: a loop symbol of its own node, a document-scoped
name (an index set), or a variable, given by its value. -/
inductive KeyValue (α : Type) where
  | loop (symbol : String)
  | document (name : String)
  | variable (value : α)

/-- An interpretation: a value for each literal, and for each node any function
of its loop symbols, its join names' denotations, its operands' values outside
the binders' scope, and its operands' values inside it as a function of the
loop symbols' values. -/
structure Interp (L α : Type) where
  lit : L → α
  node : L → List String → List (KeyValue α) → List α → ((String → α) → List α) → α

/-- How names read values: a reference under the symbols in scope and their
values, a join name under the symbols its own node binds. -/
structure Env (R α : Type) where
  ref : List String → (String → α) → R → α
  key : List String → R → KeyValue α

/-- The names of `R` read through `f`. -/
def Env.through {α : Type} (env : Env R' α) (f : Renamer R R') : Env R α where
  ref bound loops name := env.ref bound loops (f.ref bound name)
  key own name := env.key own (f.key own name)

/-- The loop symbols' values once a node has bound `binders` to `values`. -/
def bindLoops {α : Type} (binders : List String) (values loops : String → α) (symbol : String) : α :=
  if binders.contains symbol then values symbol else loops symbol

section Eval

variable {α : Type} (interp : Interp L α)

mutual

/-- The value of an expression at `loops`, the values of the symbols `bound`
that enclosing nodes bind. -/
def Term.eval (env : Env R α) (bound : List String) (loops : String → α) : Term R L → α
  | .lit value => interp.lit value
  | .ref name => env.ref bound loops name
  | .node head binders keys outer inner =>
    interp.node head binders (keys.map (env.key binders)) (Term.evalList env bound loops outer)
      (fun values => Term.evalList env (binders ++ bound) (bindLoops binders values loops) inner)

def Term.evalList (env : Env R α) (bound : List String) (loops : String → α) :
    List (Term R L) → List α
  | [] => []
  | term :: more => term.eval env bound loops :: Term.evalList env bound loops more

end

mutual

theorem Term.eval_map (f : Renamer R R') (env : Env R' α) : ∀ (term : Term R L)
    (bound : List String) (loops : String → α),
    (term.map f bound).eval interp env bound loops = term.eval interp (env.through f) bound loops
  | .lit _, _, _ => rfl
  | .ref _, _, _ => rfl
  | .node head binders keys outer inner, bound, loops => by
    simp only [Term.map, Term.eval]
    rw [Term.evalList_mapList f env outer]
    congr 1
    · simp [Env.through]
    · funext values
      exact Term.evalList_mapList f env inner _ _

theorem Term.evalList_mapList (f : Renamer R R') (env : Env R' α) : ∀ (terms : List (Term R L))
    (bound : List String) (loops : String → α),
    Term.evalList interp env bound loops (Term.mapList f bound terms) =
      Term.evalList interp (env.through f) bound loops terms
  | [], _, _ => rfl
  | term :: more, bound, loops => by
    simp only [Term.mapList, Term.evalList]
    rw [Term.eval_map f env term, Term.evalList_mapList f env more]

end

end Eval

/-- Renaming by `f` and then reading back by `g` is resolving by `h`, name by
name and in every scope. -/
structure Resolver.Agrees (f : Resolver R R') (g : Renamer R' R'') (h : Resolver R R'') : Prop where
  ref : ∀ bound name, (f.ref bound name).map (g.ref bound) = h.ref bound name
  key : ∀ own name, (f.key own name).map (g.key own) = h.key own name

mutual

/-- Renaming then reading back is renaming by the composite. -/
theorem Term.traverse_map {f : Resolver R R'} {g : Renamer R' R''} {h : Resolver R R''}
    (agree : f.Agrees g h) : ∀ (term : Term R L) (bound : List String),
      (term.traverse f bound).map (Term.map g bound) = term.traverse h bound
  | .lit _, _ => rfl
  | .ref name, bound => by
    simp only [Term.traverse, ← agree.ref bound name]
    cases f.ref bound name <;> rfl
  | .node head binders keys outer inner, bound => by
    simp only [Term.traverse]
    rw [← Term.traverseList_mapList agree outer bound,
      ← Term.traverseList_mapList agree inner (binders ++ bound),
      ← traverseL_map _ (g.key binders) _ keys (fun name _ => agree.key binders name)]
    cases traverseL (f.key binders) keys <;> cases Term.traverseList f bound outer <;>
      cases Term.traverseList f (binders ++ bound) inner <;> rfl

theorem Term.traverseList_mapList {f : Resolver R R'} {g : Renamer R' R''} {h : Resolver R R''}
    (agree : f.Agrees g h) : ∀ (terms : List (Term R L)) (bound : List String),
      (Term.traverseList f bound terms).map (Term.mapList g bound) = Term.traverseList h bound terms
  | [], _ => rfl
  | term :: more, bound => by
    simp only [Term.traverseList]
    rw [← Term.traverse_map agree term bound, ← Term.traverseList_mapList agree more bound]
    cases term.traverse f bound <;> cases Term.traverseList f bound more <;> rfl

end

/-! ## Equations and declarations -/

/-- An equation. Its left-hand side may be any expression. -/
structure Equation (R L : Type) where
  lhs : Term R L
  rhs : Term R L

/-- A declaration's update rules, each the list of its expressions (`when`,
`expression`, `unit_conversion`, and the declaration's `lb`/`ub`). A bound is
any expression (esm-spec §6.3.2, Q-151), so it is a term like the others; a
number or a single name is the special case. All of them are read in the
scope of the declaring component (§4.6, Q-150). -/
abbrev Rules (R L : Type) := List (List (Term R L))

/-- What flattening reads of a declaration: its `shape`, a list of
document-scoped index-set names (empty for a scalar), its `default`, a number or
an array literal, and its rules. -/
structure Declaration (R L : Type) where
  shape : List String
  default : Option L
  rules : Rules R L

/-- A model: each component carries its declarations and its equations. -/
abbrev Model (L : Type) := Tree (Declaration String L) (List (Equation String L))

/-- A system with names `N` for declarations and references `R`: declarations
with their contents, and equations. -/
structure Assembled (N R L : Type) where
  decls : List (N × Declaration R L)
  equations : List (Equation R L)

def Equation.map (f : Renamer R R') (equation : Equation R L) : Equation R' L :=
  ⟨equation.lhs.map f [], equation.rhs.map f []⟩

def Equation.traverse (f : Resolver R R') (equation : Equation R L) : Option (Equation R' L) :=
  match equation.lhs.traverse f [], equation.rhs.traverse f [] with
  | some lhs, some rhs => some ⟨lhs, rhs⟩
  | _, _ => none

def Rules.traverse (f : Resolver R R') (rules : Rules R L) : Option (Rules R' L) :=
  traverseL (traverseL (Term.traverse f [])) rules

def Rules.map (f : Renamer R R') (rules : Rules R L) : Rules R' L :=
  List.map (List.map (Term.map f [])) rules

/-- Rewrite a declaration's expressions; its `shape` and `default` are copied. -/
def Declaration.traverse (f : Resolver R R') (decl : Declaration R L) : Option (Declaration R' L) :=
  (Rules.traverse f decl.rules).map (⟨decl.shape, decl.default, ·⟩)

def Declaration.map (f : Renamer R R') (decl : Declaration R L) : Declaration R' L :=
  ⟨decl.shape, decl.default, Rules.map f decl.rules⟩

theorem Equation.traverse_map {f : Resolver R R'} {g : Renamer R' R''} {h : Resolver R R''}
    (agree : f.Agrees g h) (equation : Equation R L) :
    (equation.traverse f).map (Equation.map g) = equation.traverse h := by
  simp only [Equation.traverse]
  rw [← Term.traverse_map agree equation.lhs, ← Term.traverse_map agree equation.rhs]
  cases equation.lhs.traverse f [] <;> cases equation.rhs.traverse f [] <;> rfl

theorem Rules.traverse_map {f : Resolver R R'} {g : Renamer R' R''} {h : Resolver R R''}
    (agree : f.Agrees g h) (rules : Rules R L) :
    (Rules.traverse f rules).map (Rules.map g) = Rules.traverse h rules := by
  unfold Rules.traverse Rules.map
  apply traverseL_map
  intro rule _
  apply traverseL_map
  intro term _
  exact Term.traverse_map agree term []

theorem Declaration.traverse_map {f : Resolver R R'} {g : Renamer R' R''} {h : Resolver R R''}
    (agree : f.Agrees g h) (decl : Declaration R L) :
    (decl.traverse f).map (Declaration.map g) = decl.traverse h := by
  simp only [Declaration.traverse]
  rw [← Rules.traverse_map agree decl.rules]
  cases Rules.traverse f decl.rules <;> rfl

/-- Rename a component's declarations and equations, naming each declaration
by `name` applied to its key. -/
def renameComponent {N : Type} (name : String → N) (f : Resolver String R)
    (c : Component (Declaration String L) (List (Equation String L))) : Option (Assembled N R L) :=
  match traverseL (fun entry => (Declaration.traverse f entry.2).map (name entry.1, ·)) c.decls,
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

/-- A name with no `.`: one segment. -/
def isBare (name : String) : Bool := !name.toList.contains '.'

/-- esm-spec §4.3, "Shadowing": a bare name an enclosing node binds is that loop
symbol. A dotted name never is, whatever the nodes bind. -/
def isLoop (bound : List String) (name : String) : Bool := isBare name && bound.contains name

/-- `owner.name`. -/
def scopedName (owner name : String) : String := owner ++ "." ++ name

/-- §4.6 (Q-132 ruling 2026-12-21): a bare reference is local. A dotted
reference is local exactly when its head names a child of `owner`. -/
def isLocalWith (hasComponent : List String → Bool) (owner : List String) (name : String) : Bool :=
  match segments name with
  | head :: _ :: _ => hasComponent (owner ++ [head])
  | _ => true

/-- Read a reference's scope using the list of component paths. -/
def isLocal (components : List (List String)) (owner : List String) (name : String) : Bool :=
  isLocalWith components.contains owner name

/-- The document-scoped facts name resolution reads: membership in the flat
name list and in the component paths, the coordinate symbols (§4.9.1: an
index-set key or an axis some node names), and the independent variable. -/
structure Registry where
  contains : String → Bool
  hasComponent : List String → Bool
  coordinate : String → Bool
  time : String

/-- The flat name of a reference read under the loop symbols `bound`. A loop
symbol, the independent variable and a coordinate no declaration shadows stay
themselves, a local reference is prefixed with its owner, and an absolute
reference keeps its spelling. -/
def qualifyRef (names : Registry) (owner bound : List String) (name : String) : Option String :=
  if isLoop bound name then some name
  else if isTime names.time name then some name
  else if isLocalWith names.hasComponent owner name then
    if names.contains (scopedName (dotted owner) name) then some (scopedName (dotted owner) name)
    else if isBare name && names.coordinate name then some name
    else none
  else if names.contains name then some name
  else none

/-- The flat spelling of a join name (CONFORMANCE §5.5.6) on a node binding
`own`. The node's own loop symbols come first and stay; a name declared in the
owner's scope is prefixed; any other bare name (an index set) and every
absolute reference stay. A dotted name whose head is a local subsystem that
declares no such variable is refused. -/
def qualifyKey (names : Registry) (owner own : List String) (name : String) : Option String :=
  if isLoop own name then some name
  else if isLocalWith names.hasComponent owner name then
    if names.contains (scopedName (dotted owner) name) then some (scopedName (dotted owner) name)
    else if isBare name then some name
    else none
  else some name

def qualifier (names : Registry) (owner : List String) : Resolver String String :=
  ⟨qualifyRef names owner, qualifyKey names owner⟩

/-- The registry of the model's lists. -/
def Registry.ofLists (components : List (List String)) (names coordinates : List String)
    (time : String) : Registry :=
  ⟨names.contains, components.contains, coordinates.contains, time⟩

/-- The same lists indexed in hash sets. -/
def Registry.ofSets (components : List (List String)) (names coordinates : List String)
    (time : String) : Registry :=
  ⟨(Std.HashSet.ofList names).contains, (Std.HashSet.ofList components).contains,
    (Std.HashSet.ofList coordinates).contains, time⟩

/-- The hash indexes give the same resolution as the model's lists. -/
theorem Registry.ofSets_eq (components : List (List String)) (names coordinates : List String)
    (time : String) :
    Registry.ofSets components names coordinates time =
      Registry.ofLists components names coordinates time := by
  simp only [Registry.ofSets, Registry.ofLists, Registry.mk.injEq, and_true]
  refine ⟨?_, ?_, ?_⟩ <;> funext name <;> simp

-- The child path makes B.k local even when only the top-level B declares k.
#guard qualifyRef (.ofSets [["A"], ["A", "B"], ["B"]] ["B.k"] [] "t") ["A"] [] "B.k" == none

/-- Flatten: name every declaration by its dotted path and rewrite every
reference of each component in that component's scope. `coordinates` lists the
document's coordinate symbols. -/
def flatten (time : String) (tops : List (String × Model L)) (coordinates : List String := []) :
    Option (Assembled String String L) :=
  let parts := components tops
  let names := Registry.ofSets (parts.map (·.path)) (qualifiedNames parts) coordinates time
  (traverseL (fun c => renameComponent (fun key => dotted (c.path ++ [key]))
    (qualifier names c.path) c) parts).map Assembled.join

/-! ## The hierarchical system -/

/-- A name resolved in the hierarchy: time, a variable's path, a loop symbol of
an enclosing node, or a document-scoped name (an index set or coordinate). -/
inductive HRef where
  | time
  | path (segments : List String)
  | loop (symbol : String)
  | document (name : String)
  deriving DecidableEq

/-- Whether a reference written in the component at `owner` is read relative to
that component. It is when it is bare, or when its first segment is a key of the
component's own `subsystems`. The first segment alone decides; what the rest of
the document declares is not consulted.
This is the spec side; the flattener's `isLocal` tests the same thing against
its list of component paths (`localHead_eq_isLocal`). -/
def localHead (system : System) (owner : List String) (name : String) : Bool :=
  match segments name with
  | head :: _ :: _ => isComponent system (owner ++ [head])
  | _ => true

/-- The spec-side test and the flattener's agree on every tree. -/
theorem localHead_eq_isLocal (system : System) (owner : List String) (name : String) :
    localHead system owner name = isLocal (componentPaths system) owner name := by
  unfold localHead isLocal isLocalWith
  split
  · rename_i head _ _ _
    cases owner with
    | nil =>
      simp only [List.nil_append]
      rw [Bool.eq_iff_iff, isComponent_cons_iff, List.contains_iff_mem]
    | cons first more =>
      simp only [List.cons_append]
      rw [Bool.eq_iff_iff, isComponent_cons_iff, List.contains_iff_mem]
  · rfl

/-- What a reference written in the component at `owner` names. This holds for
every expression the component carries: its equations, the `update` expressions and
bounds of the variables it declares, its events and its guesses.

There is no fallback from the component to the top level. In a model `A` with a
subsystem `B`, the reference `B.k` is `A.B.k`, even when `A.B` declares no `k` and a
top-level `B` does. `none` means that the reference names nothing, which is the
error `unresolvedCode` gives.

In order: a reference in the scope of the component at `owner`, under the loop symbols
`bound`. A bare name an enclosing node binds is that loop symbol (§4.3); then
the independent variable is time; else, for a bare reference or one whose first
segment is a key of the owner's `subsystems` (`localHead`), the reference's
segments are walked below `owner` and nowhere else (§4.6), and a bare name that
walk does not find is a coordinate when the document makes it one (§4.9.1);
else its segments are walked from the top level. -/
def resolveAt (system : System) (coordinates : List String) (time : String)
    (owner bound : List String) (name : String) : Option HRef :=
  if isLoop bound name then some (.loop name)
  else if isTime time name then some .time
  else if localHead system owner name then
    if resolve system (owner ++ segments name) then some (.path (owner ++ segments name))
    else if isBare name && coordinates.contains name then some (.document name)
    else none
  else if resolve system (segments name) then some (.path (segments name))
  else none

/-- The error code of a reference that names nothing: `unresolved_scoped_ref` when
it has a dot, and `undefined_variable` when it is bare. -/
def unresolvedCode (name : String) : String :=
  if name.contains '.' then "unresolved_scoped_ref" else "undefined_variable"

/-- A join name of a node binding `own`, in the scope of the component at
`owner` (CONFORMANCE §5.5.6): the node's own loop symbol; else a variable the
walk below `owner` finds; else, when bare, a document-scoped index set. An
absolute reference is the path it spells, whether or not a variable is there. -/
def resolveKeyAt (system : System) (owner own : List String) (name : String) : Option HRef :=
  if isLoop own name then some (.loop name)
  else if localHead system owner name then
    if resolve system (owner ++ segments name) then some (.path (owner ++ segments name))
    else if isBare name then some (.document name)
    else none
  else some (.path (segments name))

def resolver (system : System) (coordinates : List String) (time : String) (owner : List String) :
    Resolver String HRef :=
  ⟨resolveAt system coordinates time owner, resolveKeyAt system owner⟩

def Assembled.append {N : Type} (first second : Assembled N R L) : Assembled N R L :=
  ⟨first.decls ++ second.decls, first.equations ++ second.equations⟩

/-- Both parts, concatenated; undefined if either is. -/
def Assembled.both {N : Type} : Option (Assembled N R L) → Option (Assembled N R L) →
    Option (Assembled N R L)
  | some first, some second => some (first.append second)
  | _, _ => none

mutual

/-- The hierarchical system of the component `tree` at `path`, by recursion on
the tree: its own declarations under their paths and its own equations, each
name resolved in its scope by `scope path`, then its subsystems' in key order. -/
def hierTree (scope : List String → Resolver String HRef) (path : List String) :
    Model L → Option (Assembled (List String) HRef L)
  | .mk decls equations subsystems =>
    Assembled.both
      (match traverseL (fun (entry : String × Declaration String L) =>
          (Declaration.traverse (scope path) entry.2).map (path ++ [entry.1], ·)) decls,
        traverseL (Equation.traverse (scope path)) equations with
      | some decls, some equations => some ⟨decls, equations⟩
      | _, _ => none)
      (hierTrees scope path subsystems)

def hierTrees (scope : List String → Resolver String HRef) (path : List String) :
    List (String × Model L) → Option (Assembled (List String) HRef L)
  | [] => some ⟨[], []⟩
  | (key, tree) :: more =>
    Assembled.both (hierTree scope (path ++ [key]) tree) (hierTrees scope path more)

end

/-- The hierarchical system: every component's declarations under their paths,
and its equations with each name resolved in the component's own scope. `none`
when some name resolves nowhere. -/
def hierarchical (system : System) (time : String) (tops : List (String × Model L))
    (coordinates : List String := []) : Option (Assembled (List String) HRef L) :=
  hierTrees (resolver system coordinates time) [] tops

/-- The same system assembled component by component, the way `flatten` walks
the tree; `hierarchical_eq_byComponents` shows the two agree. -/
def byComponents (scope : List String → Resolver String HRef) (tops : List (String × Model L)) :
    Option (Assembled (List String) HRef L) :=
  (traverseL (fun c => renameComponent (fun key => c.path ++ [key]) (scope c.path) c)
    (components tops)).map Assembled.join

/-- The hierarchical reading of a resolved name: each variable's value at its
path, time, a document-scoped name's value, and a loop symbol's value. -/
def hierEnv {α : Type} (state : List String → α) (document : String → α) (now : α) : Env HRef α where
  ref _ loops
    | .time => now
    | .path p => state p
    | .loop symbol => loops symbol
    | .document name => document name
  key _
    | .time => .variable now
    | .path p => .variable (state p)
    | .loop symbol => .loop symbol
    | .document name => .document name

/-- A flat name read back as a hierarchical one, by its spelling and scope: a
bare name an enclosing node binds is the loop symbol, then the independent
variable is time, any other bare name is document scoped, and a dotted name is
the path it spells. -/
def readBack (time : String) : Renamer String HRef where
  ref bound name :=
    if isLoop bound name then .loop name else if isTime time name then .time
    else if isBare name then .document name else .path (segments name)
  key own name :=
    if isLoop own name then .loop name else if isBare name then .document name
    else .path (segments name)

/-- The flat reading: a bare name an enclosing node binds reads the loop, the
independent variable reads time, and every other name reads the flat state,
which gives each flat name and each document-scoped name a value. -/
def flatEnv {α : Type} (time : String) (state : String → α) (now : α) : Env String α where
  ref bound loops name :=
    if isLoop bound name then loops name else if isTime time name then now else state name
  key own name :=
    if isLoop own name then .loop name else if isBare name then .document name
    else .variable (state name)

/-- The flat reading is the hierarchical one, at the state that gives each path
the flat state's value at its dotted name, through `readBack`. -/
theorem flatEnv_eq {α : Type} (time : String) (state : String → α) (now : α) :
    flatEnv time state now =
      (hierEnv (fun path => state (dotted path)) state now).through (readBack time) := by
  simp only [flatEnv, Env.through, Env.mk.injEq]
  constructor
  · funext bound loops name
    simp only [readBack]
    split
    · simp [hierEnv]
    · split
      · simp [hierEnv]
      · split <;> simp [hierEnv, dotted_segments]
  · funext own name
    simp only [readBack]
    split
    · simp [hierEnv]
    · split <;> simp [hierEnv, dotted_segments]

/-- A flat system read back: declaration names split into paths and every name
read back in its scope. -/
def Assembled.read (time : String) (flat : Assembled String String L) :
    Assembled (List String) HRef L :=
  ⟨flat.decls.map fun (name, decl) => (segments name, Declaration.map (readBack time) decl),
    flat.equations.map (Equation.map (readBack time))⟩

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

/-- **The flat name of a declaration is never a loop symbol**, so prefixing a free
occurrence under a binder cannot capture it. -/
theorem flat_name_not_captured (bound owner : List String) (name : String) (nonempty : owner ≠ []) :
    isLoop bound (dotted (owner ++ [name])) = false := by
  have dot := dot_mem_dotted (owner ++ [name]) (by
    cases owner with
    | nil => exact absurd rfl nonempty
    | cons head more => simp)
  simp [isLoop, isBare, dot]

/-- **A loop symbol shadows a declaration** (§4.3): a bare name an enclosing node
binds stays as written, whatever the document declares, and reads the loop. -/
theorem loop_symbol_shadows {α : Type} (names : Registry) (owner bound : List String) (name : String)
    (binds : name ∈ bound) (bare : isBare name = true) (state : String → α) (now : α)
    (loops : String → α) :
    qualifyRef names owner bound name = some name ∧
      (flatEnv names.time state now).ref bound loops name = loops name := by
  have isBound : isLoop bound name = true := by simp [isLoop, bare, binds]
  simp [qualifyRef, flatEnv, isBound]

theorem dot_mem_scopedName (owner name : String) : '.' ∈ (scopedName owner name).toList := by
  simp [scopedName]

theorem isBare_of_dot {name : String} (dot : '.' ∈ name.toList) : isBare name = false := by
  simp [isBare, dot]

theorem isLoop_of_dot {name : String} (dot : '.' ∈ name.toList) (bound : List String) :
    isLoop bound name = false := by
  simp [isLoop, isBare_of_dot dot]

theorem not_isTime_of_dot (time name : String) (timeAvoids : '.' ∉ time.toList)
    (dot : '.' ∈ name.toList) : isTime time name = false := by
  simp only [isTime, Bool.and_eq_false_iff, Bool.not_eq_eq_eq_not, beq_eq_false_iff_ne]
  right
  rintro rfl
  exact timeAvoids dot

/-- A reference read from the top level is dotted. -/
theorem dot_of_not_isLocal {components : List (List String)} {owner : List String} {name : String}
    (absolute : isLocal components owner name = false) : '.' ∈ name.toList := by
  rw [← dotted_segments name]
  apply dot_mem_dotted
  unfold isLocal isLocalWith at absolute
  split at absolute
  · rename_i shape
    simp [shape]
  · cases absolute

/-- **Per name, in every scope: the flat name, read back, is the hierarchical
resolution.** -/
theorem qualifier_agrees {time : String} {models reactionSystems : List (String × Model L)}
    (valid : FlattenValid time models reactionSystems) (coordinates : List String)
    (c : Component (Declaration String L) (List (Equation String L)))
    (belongs : c ∈ components (models ++ reactionSystems)) :
    (qualifier (.ofLists ((components (models ++ reactionSystems)).map (·.path))
      (qualifiedNames (components (models ++ reactionSystems))) coordinates time) c.path).Agrees
        (readBack time) (resolver (document models reactionSystems).system coordinates time c.path) := by
  obtain ⟨nonempty, pathAvoids, _⟩ := valid.keys.component_avoids c belongs
  have timeAvoids : '.' ∉ time.toList := valid.timeNoDot
  have ownerSegments : segments (dotted c.path) = c.path :=
    segments_dotted c.path pathAvoids nonempty
  have scopedPath (name : String) :
      segments (scopedName (dotted c.path) name) = c.path ++ segments name := by
    rw [segments_scopedName, ownerSegments]
  have declared (name : String) :
      ((qualifiedNames (components (models ++ reactionSystems))).contains
        (scopedName (dotted c.path) name)) =
        resolve (document models reactionSystems).system (c.path ++ segments name) := by
    rw [Bool.eq_iff_iff, List.contains_iff_mem, mem_qualifiedNames_iff_resolve _ _ valid.keys,
      scopedPath]
  have top (name : String) :
      ((qualifiedNames (components (models ++ reactionSystems))).contains name) =
        resolve (document models reactionSystems).system (segments name) := by
    rw [Bool.eq_iff_iff, List.contains_iff_mem, mem_qualifiedNames_iff_resolve _ _ valid.keys]
  have scopedBare (name : String) := isBare_of_dot (dot_mem_scopedName (dotted c.path) name)
  have scopedLoop (name : String) := isLoop_of_dot (dot_mem_scopedName (dotted c.path) name)
  have scopedTime (name : String) :=
    not_isTime_of_dot time _ timeAvoids (dot_mem_scopedName (dotted c.path) name)
  constructor
  · intro bound name
    simp only [qualifier, resolver, qualifyRef, resolveAt, Registry.ofLists, declared, top]
    rw [← isLocal, components_eq_componentPaths, localHead_eq_isLocal]
    by_cases loop : isLoop bound name = true
    · simp [loop, readBack]
    simp only [loop, Bool.false_eq_true, ite_false]
    by_cases timeName : isTime time name = true
    · simp [timeName, readBack, loop]
    simp only [timeName, Bool.false_eq_true, ite_false]
    cases local_ : isLocal (componentPaths (document models reactionSystems).system) c.path name
    · have dot := dot_of_not_isLocal local_
      simp only [Bool.false_eq_true, ite_false]
      split <;> simp [readBack, loop, timeName, isBare_of_dot dot]
    · simp only [ite_true]
      split
      · simp [readBack, scopedLoop, scopedTime, scopedBare, scopedPath]
      · split
        · rename_i coordinate
          simp only [Bool.and_eq_true] at coordinate
          simp [readBack, loop, timeName, coordinate.1]
        · rfl
  · intro own name
    simp only [qualifier, resolver, qualifyKey, resolveKeyAt, Registry.ofLists, declared]
    rw [← isLocal, components_eq_componentPaths, localHead_eq_isLocal]
    by_cases loop : isLoop own name = true
    · simp [loop, readBack]
    simp only [loop, Bool.false_eq_true, ite_false]
    cases local_ : isLocal (componentPaths (document models reactionSystems).system) c.path name
    · have dot := dot_of_not_isLocal local_
      simp [readBack, loop, isBare_of_dot dot]
    · simp only [ite_true]
      split
      · simp [readBack, scopedLoop, scopedBare, scopedPath]
      · split
        · rename_i bare
          simp [readBack, loop, bare]
        · rfl

theorem renameComponent_read {time : String} {models reactionSystems : List (String × Model L)}
    (valid : FlattenValid time models reactionSystems) (coordinates : List String)
    (c : Component (Declaration String L) (List (Equation String L)))
    (belongs : c ∈ components (models ++ reactionSystems)) :
    (renameComponent (fun key => dotted (c.path ++ [key]))
      (qualifier (.ofLists ((components (models ++ reactionSystems)).map (·.path))
        (qualifiedNames (components (models ++ reactionSystems))) coordinates time) c.path) c).map
        (Assembled.read time) =
      renameComponent (fun key => c.path ++ [key])
        (resolver (document models reactionSystems).system coordinates time c.path) c := by
  obtain ⟨nonempty, pathAvoids, declAvoids⟩ := valid.keys.component_avoids c belongs
  have agree := qualifier_agrees valid coordinates c belongs
  unfold renameComponent
  have decls := traverseL_map
    (fun (entry : String × Declaration String L) =>
      (Declaration.traverse (qualifier (.ofLists ((components (models ++ reactionSystems)).map (·.path))
        (qualifiedNames (components (models ++ reactionSystems))) coordinates time) c.path)
          entry.2).map (dotted (c.path ++ [entry.1]), ·))
    (fun (entry : String × Declaration String L) =>
      (segments entry.1, Declaration.map (readBack time) entry.2))
    (fun (entry : String × Declaration String L) =>
      (Declaration.traverse (resolver (document models reactionSystems).system coordinates time c.path)
        entry.2).map (c.path ++ [entry.1], ·))
    c.decls (by
      intro entry inDecls
      have keySegments : segments (dotted (c.path ++ [entry.1])) = c.path ++ [entry.1] := by
        apply segments_dotted
        · intro s inPath
          rcases List.mem_append.1 inPath with inOwner | isKey
          · exact pathAvoids s inOwner
          · rw [List.mem_singleton.1 isKey]; exact declAvoids entry inDecls
        · simp
      rw [← Declaration.traverse_map agree entry.2]
      cases Declaration.traverse _ entry.2 <;> simp [keySegments])
  have equations := traverseL_map _ (Equation.map (readBack time))
    (Equation.traverse (resolver (document models reactionSystems).system coordinates time c.path))
    c.payload (fun equation _ => Equation.traverse_map agree equation)
  rw [← decls, ← equations]
  cases traverseL _ c.decls <;> cases traverseL _ c.payload <;> rfl

theorem Assembled.both_empty {N : Type} (part : Option (Assembled N R L)) :
    Assembled.both (some ⟨[], []⟩) part = part := by
  cases part <;> simp [Assembled.both, Assembled.append]

theorem Assembled.both_assoc {N : Type} (a b c : Option (Assembled N R L)) :
    Assembled.both (Assembled.both a b) c = Assembled.both a (Assembled.both b c) := by
  cases a <;> cases b <;> cases c <;> simp [Assembled.both, Assembled.append]

theorem traverseL_cons_join {N : Type} {α : Type} (f : α → Option (Assembled N R L))
    (x : α) (xs : List α) :
    (traverseL f (x :: xs)).map Assembled.join =
      Assembled.both (f x) ((traverseL f xs).map Assembled.join) := by
  simp only [traverseL]
  cases f x <;> cases traverseL f xs <;> simp [Assembled.both, Assembled.join, Assembled.append]

theorem traverseL_join_append {N : Type} {α : Type} (f : α → Option (Assembled N R L))
    (xs ys : List α) :
    (traverseL f (xs ++ ys)).map Assembled.join =
      Assembled.both ((traverseL f xs).map Assembled.join) ((traverseL f ys).map Assembled.join) := by
  induction xs with
  | nil => simp [traverseL, Assembled.join, Assembled.both_empty]
  | cons x more ih =>
    rw [List.cons_append, traverseL_cons_join, traverseL_cons_join, ih, Assembled.both_assoc]

mutual

theorem hierTree_eq (scope : List String → Resolver String HRef) (path : List String) :
    ∀ tree : Model L, hierTree scope path tree =
      (traverseL (fun c => renameComponent (fun key => c.path ++ [key]) (scope c.path) c)
        (tree.components path)).map Assembled.join
  | .mk decls equations subsystems => by
    rw [hierTree, Tree.components, traverseL_cons_join, hierTrees_eq scope path subsystems]
    congr 1
    unfold renameComponent
    cases traverseL _ decls <;> cases traverseL _ equations <;> rfl

theorem hierTrees_eq (scope : List String → Resolver String HRef) (path : List String) :
    ∀ trees : List (String × Model L), hierTrees scope path trees =
      (traverseL (fun c => renameComponent (fun key => c.path ++ [key]) (scope c.path) c)
        (Tree.componentsIn path trees)).map Assembled.join
  | [] => by simp [hierTrees, Tree.componentsIn, traverseL, Assembled.join]
  | (key, tree) :: more => by
    rw [hierTrees, Tree.componentsIn, traverseL_join_append, hierTree_eq scope (path ++ [key]) tree,
      hierTrees_eq scope path more]

end

/-- **The recursive hierarchical system is the one assembled component by
component**: `components` lists every component of the tree, each once, with
its own declarations and equations. -/
theorem hierarchical_eq_byComponents (system : System) (time : String)
    (tops : List (String × Model L)) (coordinates : List String) :
    hierarchical system time tops coordinates =
      byComponents (resolver system coordinates time) tops := by
  rw [hierarchical, byComponents, components, hierTrees_eq]

/-- **Flattening preserves the hierarchical system.** In a valid document whose
independent variable contains no `.`, the flat system with every name read
back in its scope is the hierarchical system, in which each name is resolved by
its enclosing binders and the §4.6 walk in its owner's scope; and flattening
refuses exactly when some name resolves nowhere. -/
theorem flatten_read (time : String) (models reactionSystems : List (String × Model L))
    (coordinates : List String) (valid : FlattenValid time models reactionSystems) :
    (flatten time (models ++ reactionSystems) coordinates).map (Assembled.read time) =
      hierarchical (document models reactionSystems).system time (models ++ reactionSystems)
        coordinates := by
  rw [hierarchical_eq_byComponents]
  dsimp only [flatten, byComponents]
  simp only [Registry.ofSets_eq]
  have parts := traverseL_map _ (Assembled.read time) _ (components (models ++ reactionSystems))
    (fun c belongs => renameComponent_read valid coordinates c belongs)
  rw [← parts]
  cases traverseL _ (components (models ++ reactionSystems)) with
  | none => rfl
  | some flat =>
    simp only [Option.map_some, Assembled.join, Assembled.read, List.map_flatMap,
      List.flatMap_map]

/-- **Flattening refuses exactly when the hierarchical system is undefined**:
when some name of some component resolves nowhere in its scope. -/
theorem flatten_eq_none_iff (time : String) (models reactionSystems : List (String × Model L))
    (coordinates : List String) (valid : FlattenValid time models reactionSystems) :
    flatten time (models ++ reactionSystems) coordinates = none ↔
      hierarchical (document models reactionSystems).system time (models ++ reactionSystems)
        coordinates = none := by
  rw [← flatten_read time models reactionSystems coordinates valid, Option.map_eq_none_iff]

/-- A flat expression and its hierarchical counterpart have the same value: at
every flat state and time, the hierarchical state giving each path the flat
value at its dotted name and each document-scoped name its flat value. -/
def SameValue {α : Type} (interp : Interp L α) (time : String) (ft : Term String L)
    (ht : Term HRef L) : Prop :=
  ∀ (state : String → α) (now : α) (loops : String → α),
    ft.eval interp (flatEnv time state now) [] loops =
      ht.eval interp (hierEnv (fun path => state (dotted path)) state now) [] loops

theorem sameValue_map {α : Type} (interp : Interp L α) (time : String) (term : Term String L) :
    SameValue interp time term (term.map (readBack time) []) := by
  intro state now loops
  rw [Term.eval_map, flatEnv_eq]

/-- **Flattening preserves both sides of every equation and every update
binding.** In a valid document whose independent variable contains no `.`, when
flattening succeeds the hierarchical system is defined, and, for any
interpretation of literals and nodes: the flat equations correspond one to one
and in order to the hierarchical ones, each left-hand side reading back to the
hierarchical one and both sides with the same value; and the flat declarations
correspond one to one and in order to the hierarchical ones, each named by its
dotted path, with the same `shape` and `default` and the same update rules
holding the same number of expressions, each with the same value. -/
theorem flatten_preserves {α : Type} (interp : Interp L α) (time : String)
    (models reactionSystems : List (String × Model L)) (coordinates : List String)
    (valid : FlattenValid time models reactionSystems) (flat : Assembled String String L)
    (done : flatten time (models ++ reactionSystems) coordinates = some flat) :
    ∃ hier, hierarchical (document models reactionSystems).system time (models ++ reactionSystems)
        coordinates = some hier ∧
      List.Forall₂ (fun (fe : Equation String L) (he : Equation HRef L) =>
        fe.lhs.map (readBack time) [] = he.lhs ∧ SameValue interp time fe.lhs he.lhs ∧
          SameValue interp time fe.rhs he.rhs)
        flat.equations hier.equations ∧
      List.Forall₂ (fun (fd : String × Declaration String L) (hd : List String × Declaration HRef L) =>
        segments fd.1 = hd.1 ∧ fd.2.shape = hd.2.shape ∧ fd.2.default = hd.2.default ∧
          List.Forall₂ (List.Forall₂ (SameValue interp time)) fd.2.rules hd.2.rules)
        flat.decls hier.decls := by
  refine ⟨flat.read time, ?_, ?_, ?_⟩
  · rw [← flatten_read time models reactionSystems coordinates valid, done]; rfl
  · simp only [Assembled.read, List.forall₂_map_right_iff]
    apply List.forall₂_same.2
    intro equation _
    exact ⟨rfl, sameValue_map interp time equation.lhs, sameValue_map interp time equation.rhs⟩
  · simp only [Assembled.read, List.forall₂_map_right_iff]
    apply List.forall₂_same.2
    intro decl _
    refine ⟨rfl, rfl, rfl, ?_⟩
    simp only [Declaration.map, Rules.map, List.forall₂_map_right_iff]
    apply List.forall₂_same.2
    intro rule _
    apply List.forall₂_same.2
    intro term _
    exact sameValue_map interp time term

/-! ## Equation balance adds up over the top-level components -/

mutual

/-- The unknowns a component and its subsystems declare, at every depth, as
`unknown` classifies each declared variable by its path. -/
def Tree.unknownCount (unknown : List String → Bool) (path : List String) : Model L → Nat
  | .mk decls _ subsystems => (decls.filter fun decl => unknown (path ++ [decl.1])).length +
      Tree.unknownCountIn unknown path subsystems

def Tree.unknownCountIn (unknown : List String → Bool) (path : List String) :
    List (String × Model L) → Nat
  | [] => 0
  | (key, tree) :: more => tree.unknownCount unknown (path ++ [key]) + Tree.unknownCountIn unknown path more

end

mutual

/-- The equations a component and its subsystems hold, at every depth. -/
def Tree.equationCount : Model L → Nat
  | .mk _ equations subsystems => equations.length + Tree.equationCountIn subsystems

def Tree.equationCountIn : List (String × Model L) → Nat
  | [] => 0
  | (_, tree) :: more => tree.equationCount + Tree.equationCountIn more

end

theorem Forall₂_filter_length {α β : Type} {rel : α → β → Prop} {p : α → Bool} {q : β → Bool}
    (same : ∀ x y, rel x y → q y = p x) :
    ∀ {xs : List α} {ys : List β}, List.Forall₂ rel xs ys →
      (ys.filter q).length = (xs.filter p).length
  | _, _, .nil => rfl
  | x :: _, y :: _, .cons here rest => by
    simp only [List.filter_cons, same x y here]
    split <;> simp [Forall₂_filter_length same rest]

theorem Assembled.both_eq_some {N : Type} {a b : Option (Assembled N R L)} {whole : Assembled N R L}
    (done : Assembled.both a b = some whole) :
    ∃ first second, a = some first ∧ b = some second ∧ whole = first.append second := by
  cases a <;> cases b <;> simp_all [Assembled.both]

mutual

theorem hierTree_counts (scope : List String → Resolver String HRef) (unknown : List String → Bool)
    (path : List String) : ∀ (tree : Model L) (hier : Assembled (List String) HRef L),
    hierTree scope path tree = some hier →
      (hier.decls.filter fun decl => unknown decl.1).length = tree.unknownCount unknown path ∧
        hier.equations.length = tree.equationCount
  | .mk decls equations subsystems, hier, done => by
    rw [hierTree] at done
    obtain ⟨own, rest, ownDone, restDone, rfl⟩ := Assembled.both_eq_some done
    obtain ⟨restDecls, restEquations⟩ :=
      hierTrees_counts scope unknown path subsystems rest restDone
    split at ownDone
    · rename_i hierDecls hierEquations declsDone equationsDone
      cases ownDone
      have declsRel := traverseL_eq_some _ _ _ declsDone
      have equationsRel := traverseL_eq_some _ _ _ equationsDone
      refine ⟨?_, ?_⟩
      · simp only [Assembled.append, List.filter_append, List.length_append, Tree.unknownCount,
          restDecls]
        congr 1
        apply Forall₂_filter_length _ declsRel
        intro entry decl made
        cases traversed : Declaration.traverse (scope path) entry.2 <;>
          simp [traversed] at made
        rw [← made]
      · simp [Assembled.append, Tree.equationCount, restEquations, equationsRel.length_eq]
    · cases ownDone

theorem hierTrees_counts (scope : List String → Resolver String HRef) (unknown : List String → Bool)
    (path : List String) : ∀ (trees : List (String × Model L)) (hier : Assembled (List String) HRef L),
    hierTrees scope path trees = some hier →
      (hier.decls.filter fun decl => unknown decl.1).length = Tree.unknownCountIn unknown path trees ∧
        hier.equations.length = Tree.equationCountIn trees
  | [], hier, done => by
    cases done
    simp [Tree.unknownCountIn, Tree.equationCountIn]
  | (key, tree) :: more, hier, done => by
    rw [hierTrees] at done
    obtain ⟨first, second, firstDone, secondDone, rfl⟩ := Assembled.both_eq_some done
    obtain ⟨firstDecls, firstEquations⟩ :=
      hierTree_counts scope unknown (path ++ [key]) tree first firstDone
    obtain ⟨secondDecls, secondEquations⟩ :=
      hierTrees_counts scope unknown path more second secondDone
    simp [Assembled.append, Tree.unknownCountIn, Tree.equationCountIn, firstDecls, firstEquations,
      secondDecls, secondEquations]

end

/-- **The flat system's counts are the sums of the top-level components'
counts.** In a valid document of the subset, when flattening succeeds, the
flat declarations that `unknown` classifies as unknowns (by the path their
name reads back to) number the sum over the top-level components of the
unknowns each declares with its subsystems, and the flat equations number the
sum of the equations each holds with its subsystems. -/
theorem flatten_counts (unknown : List String → Bool) (time : String)
    (models reactionSystems : List (String × Model L))
    (valid : FlattenValid time models reactionSystems)
    (flat : Assembled String String L) (done : flatten time (models ++ reactionSystems) = some flat) :
    (flat.decls.filter fun decl => unknown (segments decl.1)).length =
        Tree.unknownCountIn unknown [] (models ++ reactionSystems) ∧
      flat.equations.length = Tree.equationCountIn (models ++ reactionSystems) := by
  have read := flatten_read time models reactionSystems [] valid
  rw [done, Option.map_some, hierarchical] at read
  obtain ⟨decls, equations⟩ := hierTrees_counts _ unknown [] _ _ read.symm
  refine ⟨?_, ?_⟩
  · rw [← decls]
    simp [Assembled.read, List.filter_map, Function.comp_def]
  · rw [← equations]
    simp [Assembled.read]

theorem countIn_eq_of_each (unknown : List String → Bool) :
    ∀ (tops : List (String × Model L)),
      (∀ top ∈ tops, top.2.unknownCount unknown [top.1] = top.2.equationCount) →
        Tree.unknownCountIn unknown [] tops = Tree.equationCountIn tops
  | [], _ => rfl
  | (key, tree) :: more, each => by
    simp only [Tree.unknownCountIn, Tree.equationCountIn, List.nil_append]
    rw [each (key, tree) (List.mem_cons_self ..),
      countIn_eq_of_each unknown more (fun top inMore => each top (List.mem_cons_of_mem _ inMore))]

/-- **Per-model balance gives flat balance.** In a valid document of the
subset, if every top-level component balances (the unknowns it declares with
its subsystems number the equations it holds with its subsystems), then
whenever flattening succeeds the flat system balances. -/
theorem flatten_balanced_of_each (unknown : List String → Bool) (time : String)
    (models reactionSystems : List (String × Model L))
    (valid : FlattenValid time models reactionSystems)
    (each : ∀ top ∈ models ++ reactionSystems,
      top.2.unknownCount unknown [top.1] = top.2.equationCount)
    (flat : Assembled String String L) (done : flatten time (models ++ reactionSystems) = some flat) :
    (flat.decls.filter fun decl => unknown (segments decl.1)).length = flat.equations.length := by
  obtain ⟨decls, equations⟩ := flatten_counts unknown time models reactionSystems valid flat done
  rw [decls, equations, countIn_eq_of_each unknown _ each]

end Esm.Flatten
