import Adapter.CouplingImports
import Adapter.FlattenLift
import Adapter.FlattenReactions
import Adapter.FlattenRegions
import Adapter.FlattenShapes
import Adapter.FlattenTendencies
import Adapter.Rewrite
import Esm.Coupling.Compose
import Esm.Coupling.Couple
import Esm.Document.Source.InitMigration
import Esm.Events.Affects
import Esm.Flatten.Namespacing

/-! The `FlattenedSystem` projection of esm-libraries-spec §4.7.5.
The adapter operates on the ordered, resolved document and expands operator
references before scoping their expressions. It reads the components into an
`Esm.Flatten.Tree` and takes its component list, flat names and name resolution
from `Esm/Flatten/Namespacing.lean`, where namespacing is proved to preserve
the hierarchical system. -/

namespace Adapter.Flatten

open Esm.Document (Json)
open Esm.Rewrite.Imports (Entries Failure entries get remove set string?)

private def invalid (detail : String) : Failure := ⟨"invalid_document", detail⟩
private def unsupported (detail : String) : Failure := ⟨"unsupported_construct", detail⟩

private def readEntries (node : Json) (key : String) : Except Failure Entries :=
  match get node key with
  | none => .ok []
  | some (.obj fields) => .ok fields
  | _ => .error (invalid s!"{key} must be an object")

private def readList (node : Json) (key : String) : Except Failure (List Json) :=
  match get node key with
  | none => .ok []
  | some (.arr values) => .ok values
  | _ => .error (invalid s!"{key} must be an array")

private def hasContent (node : Json) (key : String) : Bool :=
  match get node key with
  | none | some .null | some (.arr []) | some (.obj []) => false
  | _ => true

private def withField (f : Json → Except Failure Json) (node : Json) (key : String) :
    Except Failure Json := do
  match get node key with
  | none | some .null => pure node
  | some value => return set node key (← f value)

private abbrev scopedName := Esm.Flatten.scopedName

/-- What the namespacing model carries opaquely for each component. -/
private structure Payload where
  equations : List Json
  reactionParticipants : Option (List String)
  deriving Inhabited

private abbrev Component := Esm.Flatten.Component Json Payload

/-- The component's dotted path, the scope its references are read in. -/
private def Component.owner (component : Component) : String := Esm.Scoping.dotted component.path

private partial def mentionsOp (name : String) : Json → Bool
  | .arr values => values.any (mentionsOp name)
  | node@(.obj fields) =>
    (get node "op" >>= string?) == some name || fields.any fun (_, value) => mentionsOp name value
  | _ => false

/-- A model's `equations`, with its deprecated `initialization_equations` moved in
(§11.4.4). The parameter-default and no-time-derivative rewrites are not modelled. -/
private def modelEquations (root : Json) (path : String) (node : Json) :
    Except Failure (List Json) := do
  let equations ← readList node "equations"
  let initialization ← readList node "initialization_equations"
  if initialization.isEmpty then return equations
  let isDerivative (equation : Json) :=
    ((get equation "lhs").bind (get · "op") >>= string?) == some "D"
  unless equations.any isDerivative do
    throw (unsupported s!"{path}: initialization_equations of a model with no time derivative")
  let isUnknown := Esm.Document.Source.InitMigration.namesUnknown root node
  let wrap := Esm.Document.Source.InitMigration.wrap isUnknown
  let migrated ← initialization.mapM fun equation => do
    if let some name := Esm.Document.Source.InitMigration.paramTarget node true equation then
      throw (unsupported s!"{path}: initial value of parameter {name}")
    return set (set equation "lhs" (wrap ((get equation "lhs").getD .null)))
      "rhs" (wrap ((get equation "rhs").getD .null))
  return equations ++ migrated

/-- The declaration an event affect's left-hand side names in `node`: a local
name, or a dotted path through its `subsystems`. -/
private partial def affectKind (node : Json) (name : String) : Option Esm.Events.Kind :=
  match name.splitOn "." with
  | [local_] =>
    let declared (field : String) := (get node field >>= (get · local_))
    if (declared "species").isSome then some .unknown
    else if (declared "parameters").isSome then some .parameter
    else match declared "variables" >>= (get · "type") >>= string? with
      | some "parameter" => some .parameter
      | some _ => some .unknown
      | none => none
  | child :: rest => (get node "subsystems" >>= (get · child)).bind fun child =>
      affectKind child (".".intercalate rest)
  | [] => none

/-- §5.3: every event affect writes an unknown (`Esm.Events.checkAffects`). -/
private def checkEventAffects (path : String) (node : Json) : Except Failure Unit := do
  for field in ["continuous_events", "discrete_events"] do
    for (event, index) in (← readList node field).zipIdx do
      let mut targets : List String := []
      for side in ["affects", "affect_neg"] do
        for affect in (← readList event side) do
          if let some lhs := get affect "lhs" >>= string? then targets := targets ++ [lhs]
      match Esm.Events.checkAffects (affectKind node) targets with
      | none => pure ()
      | some fault =>
        let lhs := (targets.find? fun lhs => Esm.Events.checkAffect (affectKind node) lhs == some fault).getD ""
        let code := match fault with
          | .affectsParameter => "event_affects_parameter"
          | .varUndeclared => "event_var_undeclared"
        throw ⟨code, s!"{path}/{field}/{index}: {lhs}"⟩

private partial def readComponent (root : Json) (path : String) (reaction : Bool) (node : Json) :
    Except Failure (Esm.Flatten.Tree Json Payload) := do
  let declaredVariables ← readEntries node "variables"
  discard (readEntries node "species")
  discard (readEntries node "parameters")
  checkEventAffects path node
  if ["continuous_events", "discrete_events", "guesses"].any (hasContent node) then
    throw (unsupported s!"{path} carries events or initialization constraints")
  if (get node "ref").isSome then throw ⟨"unresolved_subsystem_ref", path⟩
  -- §11.4.1: a reaction system hosts no initial conditions of its own.
  if reaction then
    for (equation, index) in (← readList node "constraint_equations").zipIdx do
      if mentionsOp "ic" equation then
        throw ⟨"ic_in_reaction_system", s!"{path}: constraint_equations[{index}]"⟩
  let (model, participants) ← if reaction then do
      let (model, participants) ← (Reactions.lower node).mapError invalid
      pure (model, some (participants.map (scopedName path)))
    else pure (node, none)
  let decls ← if reaction then readEntries model "variables" else pure declaredVariables
  for (name, declaration) in decls do
    match get declaration "type" with
    | some (.str "unknown") | some (.str "parameter") => pure ()
    | _ => throw (invalid s!"{scopedName path name} has no declared variable type")
    match get declaration "shape" with
    | none | some .null => pure ()
    | some (.arr axes) =>
      unless axes.all (string? · |>.isSome) do
        throw (invalid s!"{scopedName path name} has an invalid shape")
    | _ => throw (invalid s!"{scopedName path name} has an invalid shape")
  let equations ← if reaction then readList model "equations" else modelEquations root path model
  let children ← (← readEntries node "subsystems").mapM fun (name, child) => do
    return (name, ← readComponent root (scopedName path name) ((get child "species").isSome) child)
  return .mk decls ⟨equations, participants⟩ children

structure Variable where
  name : String
  owner : String
  declaration : Json

private def Variable.isParameter (var : Variable) : Bool :=
  (get var.declaration "type" >>= string?) == some "parameter"

/-- The index sets the declaration names, or `none` when it declares no shape. -/
private def Variable.shape? (var : Variable) : Option (List String) :=
  match get var.declaration "shape" with
  | some (.arr axes) => some (axes.filterMap string?)
  | _ => none

private def Variable.keys (decls : List Variable) : List String := decls.map (·.name)

private def Variable.mapOf (decls : List Variable) : Json :=
  .obj (decls.map fun var => (var.name, var.declaration))

/-- How the names of an expression are rewritten: a reference under the loop
symbols its enclosing nodes bind, and a join name under the symbols its own node
binds (the adapter's `Esm.Flatten.Resolver`). -/
private structure NameMap where
  ref : List String → String → Except Failure Json
  key : List String → String → Except Failure Json

/-- Replace the names `lookup` gives an expression. A loop symbol is not a name of
the system, so it stays (§4.3). -/
private def NameMap.replacing (lookup : String → Option Json) : NameMap where
  ref bound name :=
    pure (if Esm.Flatten.isLoop bound name then .str name else (lookup name).getD (.str name))
  key own name :=
    if Esm.Flatten.isLoop own name then pure (.str name)
    else match lookup name with
      | none => pure (.str name)
      | some (.str renamed) => pure (.str renamed)
      | some _ => .error (unsupported s!"join name {name} replaced by an expression")

/-- `Esm.Flatten.qualifier` over the hash indexes of the document's names
(`Esm.Flatten.Registry.ofSets_eq`), with the refusals outside the namespacing
model. `owner` is the path of the reading component. `_var` is left for operator_compose to expand. -/
private def qualify (names : Esm.Flatten.Registry) (owner : List String) : NameMap :=
  let refuse (name : String) : Failure :=
    ⟨if name.contains '.' then "unresolved_scoped_ref" else "undefined_variable",
      s!"{Esm.Scoping.dotted owner}: {name}"⟩
  let read (resolved : Option String) (name : String) : Except Failure Json :=
    match resolved with
    | some flat => .ok (.str flat)
    | none => .error (refuse name)
  { ref := fun bound name =>
      if name == "_var" && !bound.contains name then .ok (.str name)
      else read (Esm.Flatten.qualifyRef names owner bound name) name
    key := fun own name =>
      if name == "_var" && !own.contains name then .ok (.str name)
      else read (Esm.Flatten.qualifyKey names owner own name) name }

def opName (node : Json) : Option String := get node "op" >>= string?

private def arguments (node : Json) : Option (List Json) :=
  match get node "args" with
  | some (.arr args) => some args
  | _ => none

private def op (name : String) (args : List Json) : Json :=
  .obj [("op", .str name), ("args", .arr args)]

private inductive ExprContext where
  | value | equation | update | initialization
  /-- An equation's left-hand side, down to the element it writes. -/
  | target
  deriving BEq

/-- The fields of a node that hold one expression, and those that hold a list. -/
private def expressionFields : List String := ["expr", "filter", "key", "lower", "upper"]
private def expressionLists : List String := ["args", "values"]

/-- A named coupling can replace a read with a scaled variable. Its constant
factor remains outside the pre-update read. -/
private partial def preValue (node : Json) : Json → Json
  | name@(.str _) => set node "args" (.arr [name])
  | value => match arguments value with
    | some args => set value "args" (.arr (args.map (preValue node)))
    | none => value

/-- Every loop symbol bound in a tree. -/
private partial def loopsIn : Json → List String
  | .arr items => items.flatMap loopsIn
  | .obj fields => Esm.Rewrite.loopNames fields ++ fields.flatMap (loopsIn ·.2)
  | _ => []

/-- The loop symbols an operator `makearray` leaves free for the pointwise lift
to bind (esm-libraries-spec §4.7.5): the subscripts of a gather, inside its
`values`, that has one bare name per dimension of its regions. -/
private partial def operatorLoops (rank : Nat) : Json → List String
  | .arr items => items.flatMap (operatorLoops rank)
  | tree@(.obj fields) =>
    let own := match opName tree, arguments tree with
      | some "index", some (.str _ :: subscripts) =>
        let names := subscripts.filterMap string?
        if names.length == rank && subscripts.length == rank then names else []
      | _, _ => []
    own ++ fields.flatMap (operatorLoops rank ·.2)
  | _ => []

private def regionRank (makearray : Json) : Nat :=
  match get makearray "regions" with
  | some (.arr (.arr region :: _)) => region.length
  | _ => 0

/-- The free loop symbols of every operator `makearray` in a tree. -/
private partial def stencilLoops : Json → List String
  | .arr items => items.flatMap stencilLoops
  | tree@(.obj fields) =>
    if opName tree == some "makearray" then operatorLoops (regionRank tree) tree
    else fields.flatMap (stencilLoops ·.2)
  | _ => []

/-- `names` read as loop symbols where the document declares no such variable. -/
private def NameMap.orLoops (f : NameMap) (names : List String) : NameMap :=
  if names.isEmpty then f else { f with
    ref := fun bound name => match f.ref bound name with
      | .error failure => if names.contains name then .ok (.str name) else .error failure
      | ok => ok }

/-- Join names (CONFORMANCE §5.5.6): both sides of an `on` pair and the envelope
factors of an `overlap` gate. -/
private def mapJoin (f : NameMap) (own : List String) (clause : Json) : Except Failure Json := do
  let name : Json → Except Failure Json
    | .str name => f.key own name
    | _ => throw (invalid "a join names its columns")
  let names (value : Json) : Except Failure Json := match value with
    | .arr items => .arr <$> items.mapM name
    | _ => throw (invalid "a join names its columns in a list")
  let clause ← withField (fun
    | .arr pairs => .arr <$> pairs.mapM names
    | _ => throw (invalid "a join's on must be a list of pairs")) clause "on"
  withField (fun gate => do withField names (← withField names gate "src_env") "tgt_env") clause "overlap"

/-- Map every name an expression reads, in its scope. A node's loop symbols
(`loopNames`) are in scope in all its child expressions (§4.3). Its other
fields (`output_idx`, the `ranges` keys and index-set names, shapes, axis names,
the operator's own name) name loop symbols, index sets or nothing the system
declares, and are copied. -/
private partial def mapExpr (f : NameMap) (context : ExprContext) (tree : Json)
    (bound : List String := []) : Except Failure Json := do
  match tree with
  | .str name => f.ref bound name
  | .num _ | .bool _ => pure tree
  | .obj fields => do
    let some name := opName tree | throw (invalid "expression has no op")
    let some args := arguments tree | throw (invalid s!"{name} requires an args array")
    if name == "const" then
      unless args.isEmpty && (get tree "value").isSome do throw (invalid "const requires a value and no args")
      return tree
    if !(name == Rewrite.appliedNameOp || Esm.Document.Notation.coreOpNames.contains name) then throw ⟨"unlowered_operator", name⟩
    -- §11.4.3: an initialization equation may read a starting value anywhere.
    if name == "ic" && context == .initialization then
      let [.str target] := args | throw (unsupported "ic requires a scalar variable")
      let .str renamed ← f.ref bound target | throw (invalid s!"ic target {target} is not a variable")
      return set tree "args" (.arr [.str renamed])
    if ["ic", "enum", "apply_operator"].contains name then
      throw (unsupported s!"{name} in a value position")
    if name == "Pre" then
      unless context == .update do throw (unsupported "Pre outside a parameter update")
      let [.str operand] := args | throw (invalid "Pre requires a scalar variable")
      return preValue tree (← f.ref bound operand)
    if name == "D" then
      unless [.equation, .initialization, .target].contains context && Tendencies.isTimeDerivative tree do
        throw ⟨"unlowered_operator", "D outside an equation right hand side"⟩
      unless args.length == 1 do throw ⟨"operator_arity", "D requires one operand"⟩
    let own := Esm.Rewrite.loopNames fields
    let inner := own ++ bound
    let f := if name == "makearray" then f.orLoops (operatorLoops (regionRank tree) (.obj fields)) else f
    let item (key : String) (value : Json) : Except Failure Json := do
      -- Below the `faq` and `D` of a left-hand side, everything is a value.
      let context := if context != .target || (name == "faq" && key == "expr") || (name == "D" && opName value == some "index")
        then context else .value
      mapExpr f context value inner
    let mapped ← fields.mapM fun (key, value) => do
      if let .null := value then return (key, value)
      if expressionFields.contains key then return (key, ← item key value)
      if expressionLists.contains key then
        let .arr items := value | throw (invalid s!"{name}: {key} must be an array")
        return (key, .arr (← items.mapM (item key)))
      if key == "ranges" then
        let .obj ranges := value | throw (invalid s!"{name}: ranges must be an object")
        return (key, .obj (← ranges.mapM fun (symbol, range) => match range with
          | .arr bounds => return (symbol, .arr (← bounds.mapM (item key)))
          | _ => return (symbol, range)))
      if key == "join" then
        let .arr clauses := value | throw (invalid s!"{name}: join must be an array")
        return (key, .arr (← clauses.mapM (mapJoin f own)))
      -- An application's arguments are read at its site, and may be written over
      -- its body's loop symbols (§4.2, `argmin`).
      if key == Rewrite.applicationField then
        let .obj roles := value | throw (invalid s!"{name}: {key} must be an object")
        let bound := loopsIn (.obj (fields.filter (·.1 != key))) ++ bound
        return (key, .obj (← roles.mapM fun (role, arguments) => do
          let .arr items := arguments | throw (invalid s!"{name}: {role} must be an array")
          return (role, .arr (← items.mapM (mapExpr f context · bound)))))
      return (key, value)
    return .obj mapped
  | _ => throw (unsupported "non-scalar expression")

private def scalarTarget (node : Json) (head : String) : Option String :=
  match opName node, arguments node with
  | some name, some [.str var] => if name == head then some var else none
  | _, _ => none

/-- The variable a left-hand side names, read through any `faq`, `D` and `index`
(§6.3.1, its base name), and whether a time derivative is on the way. An
expression left-hand side names none. -/
private partial def writtenVariable (lhs : Json) (derivative : Bool := false) : Option (String × Bool) :=
  match lhs with
  | .str name => some (name, derivative)
  | _ => match opName lhs, arguments lhs with
    | some "D", some [operand] =>
      if Tendencies.isTimeDerivative lhs then writtenVariable operand true else none
    | some "index", some (operand :: _) =>
      -- An indexed expression is a value, not the variable it is computed from.
      match operand with
      | .str name => some (name, derivative)
      | _ => (scalarTarget operand "D").map (·, true)
    | some "faq", some _ => (get lhs "expr").bind (writtenVariable · derivative)
    | _, _ => none

/-- The variable whose derivative a left-hand side writes. -/
private def derivativeTarget (lhs : Json) : Option String :=
  match writtenVariable lhs with
  | some (name, true) => some name
  | _ => none

/-- A left-hand side that names its variable without writing all of it. -/
private def writesElements (lhs : Json) : Bool :=
  (writtenVariable lhs).isSome && (string? lhs).isNone && (scalarTarget lhs "D").isNone

private def mapEquationSide (f : NameMap) (isLhs : Bool) (expr : Json) (bound : List String := []) :
    Except Failure Json := do
  if opName expr == some "ic" || (isLhs && opName expr == some "D") then
    let head := (opName expr).getD ""
    if head == "D" && ((get expr "wrt" >>= string?).getD "t") != "t" then
      throw (unsupported "spatial derivative on the left hand side")
    if let some name := scalarTarget expr head then
      let .str renamed ← f.ref [] name | throw (invalid s!"{head} target {name} is not a variable")
      return set expr "args" (.arr [.str renamed])
    unless head == "D" && writesElements expr do throw (unsupported s!"{head} requires a variable")
  if isLhs && opName expr == some "index" then
    -- §6.3.1, the bare-index definition: `bound` holds the symbols of the
    -- right-hand side, which the subscripts read and the variable does not.
    let some (operand :: subscripts) := arguments expr | throw (invalid "index requires an operand")
    let operand ← mapExpr f .target operand
    return set expr "args" (.arr (operand :: (← subscripts.mapM (mapExpr f .value · bound))))
  if isLhs then mapExpr f .target expr else
    -- The lift's loop goes around the whole right-hand side, so a stencil's loop
    -- symbol is one outside the stencil too (§4.3.2).
    mapExpr (f.orLoops (stencilLoops expr)) .equation expr bound

/-- One summand of a right-hand side and its authors (esm-libraries-spec
§4.7.5, "Per-term provenance"). -/
abbrev Contribution := Json × List Json

private def isInt (value : Int) : Json → Bool
  | .num (.int z) => z == value
  | _ => false

/-- A sum that drops a literal-zero operand. -/
private def plus (a b : Json) : Json :=
  if isInt 0 a then b else if isInt 0 b then a else op "+" [a, b]

/-- A product that drops a literal-one operand and folds a literal zero. -/
private def times (a b : Json) : Json :=
  if isInt 1 a then b else if isInt 1 b then a
  else if isInt 0 a || isInt 0 b then .num (.int 0) else op "*" [a, b]

/-- The right-hand side a contribution list stands for: their left fold under `+`. -/
private def foldTerms : List Contribution → Json
  | [] => .num (.int 0)
  | (first, _) :: rest => rest.foldl (fun sum (expr, _) => plus sum expr) first

/-- Every origin of `terms` then `extra`, deduplicated in first-appearance order. -/
private def unionOrigins (terms : List Contribution) (extra : List Json) : List Json :=
  (terms.flatMap Prod.snd ++ extra).foldl
    (fun out origin => if out.any (Esm.Rewrite.sameValue origin) then out else out ++ [origin]) []

/-- The top-level component a component path belongs to (keys hold no `.`, Q-124). -/
private def rootOf (path : String) : String := (path.splitOn ".").headD path

private structure Equation where
  owner : String
  /-- The top-level component whose equation list it sits in, which decides
  what a later `operator_compose` sees (esm-libraries-spec §4.7.1 step 4). -/
  slot : String
  lhs : Json
  rhs : Json
  contributions : List Contribution
  /-- The grid a lift ranges the right-hand side over. The contributions are what
  is inside its `faq`. -/
  grid : Option Lift.Grid := none

/-- The equation with a new contribution list and the right-hand side it folds to. -/
private def Equation.withTerms (equation : Equation) (contributions : List Contribution) : Equation :=
  let body := foldTerms contributions
  { equation with rhs := (equation.grid.map (·.wrap body)).getD body, contributions }

/-- The conventional coordinate names of §4.9.1 clause (iii). -/
private def conventionalCoordinates : List String := ["x", "y", "z", "lon", "lat", "lev"]

/-- Every name the document makes a coordinate (§4.9.1 clauses (i) and (ii)):
an `index_sets` key, or the value of a `dim` or `wrt` field anywhere. `t` and the
independent variable are time. -/
private partial def axisNames : Json → List String
  | .obj fields => fields.flatMap fun (key, value) =>
      match key, value with
      | "dim", .str name | "wrt", .str name => [name]
      | _, value => axisNames value
  | .arr values => values.flatMap axisNames
  | _ => []

private def documentCoordinates (document : Json) (time : String) : List String :=
  (((readEntries document "index_sets").toOption.getD []).map Prod.fst ++ axisNames document).filter
    fun name => name != time && name != "t"

private def Equation.mentionsIc (equation : Equation) : Bool :=
  mentionsOp "ic" equation.lhs || mentionsOp "ic" equation.rhs

/-- §4.3: the loop symbols of an indexed left-hand side, `faq{k}(index(V, k)) ~ …`,
are bound over the right-hand side too, whatever the component declares. -/
private def frameSymbols : Json → List String
  | lhs@(.obj fields) => if opName lhs == some "faq" then Esm.Rewrite.loopNames fields else []
  | _ => []

/-- Map every name of an equation. -/
private def Equation.mapNames (f : NameMap) (equation : Equation) : Except Failure Equation := do
  let frame := frameSymbols equation.lhs
  if equation.mentionsIc then
    let side (isLhs : Bool) (expr : Json) : Except Failure Json :=
      if opName expr == some "ic" then mapEquationSide f isLhs expr
      else mapExpr f .initialization expr (if isLhs then [] else frame)
    let terms ← equation.contributions.mapM fun (expr, origins) => return (← side false expr, origins)
    return ({ equation with lhs := ← side true equation.lhs }).withTerms terms
  let bound := if opName equation.rhs == some "faq" then
      ((get equation.rhs "output_idx").map Esm.Rewrite.Imports.strings).getD []
    else []
  let lhs ← mapEquationSide f true equation.lhs bound
  let terms ← equation.contributions.mapM fun (expr, origins) =>
    return (← mapEquationSide f false expr frame, origins)
  return ({ equation with lhs }).withTerms terms

/-- §6.3.1: a string subscript on a left-hand side that names no declared variable
is bound there, or by the right-hand side of a bare-index definition. -/
private partial def checkSubscripts (declared : String → Bool) (site : String) (bound : List String) :
    Json → Except Failure Unit
  | tree@(.obj fields) => do
    let inner := Esm.Rewrite.loopNames fields ++ bound
    let args := (arguments tree).getD []
    if opName tree == some "index" then
      for subscript in args.tail do
        if let .str name := subscript then
          unless inner.contains name || declared name do throw ⟨"unbound_index_symbol", s!"{site}: {name}"⟩
    args.forM (checkSubscripts declared site inner)
    if let some body := get tree "expr" then checkSubscripts declared site inner body
  | _ => pure ()

private def Equation.encode (equation : Equation) : Json :=
  .obj [("lhs", equation.lhs), ("rhs", equation.rhs), ("source_system", .str equation.owner),
    ("contributions", .arr (equation.contributions.map fun (expr, origins) =>
      .obj [("expr", expr), ("origins", .arr origins)]))]

/-- The expressions a node holds, in every field that has one. -/
def children (fields : Entries) : List Json :=
  fields.flatMap fun (key, value) =>
    if expressionFields.contains key then [value]
    else if expressionLists.contains key then
      match value with | .arr items => items | _ => []
    else if key == "ranges" then
      match value with
      | .obj ranges => ranges.flatMap fun (_, range) => match range with | .arr bounds => bounds | _ => []
      | _ => []
    else []

/-- The names a node's `join` clauses hold, both sides of each `on` pair and each
envelope factor of an `overlap` gate. -/
def joinNames (fields : Entries) : List String :=
  match fields.lookup "join" with
  | some (.arr clauses) => clauses.flatMap fun clause =>
      let pairs := match get clause "on" with
        | some (.arr pairs) => pairs.flatMap Esm.Rewrite.Imports.strings
        | _ => []
      let gate := (get clause "overlap").getD .null
      pairs ++ ["src_env", "tgt_env"].flatMap fun side =>
        ((get gate side).map Esm.Rewrite.Imports.strings).getD []
  | _ => []

private theorem child_smaller {fields : Entries} {child : Json} (member : child ∈ children fields) :
    sizeOf child < sizeOf (Json.obj fields) := by
  obtain ⟨⟨key, value⟩, inFields, inValue⟩ := List.mem_flatMap.1 member
  have field := List.sizeOf_lt_of_mem inFields
  simp only [Json.obj.sizeOf_spec, Prod.mk.sizeOf_spec] at field ⊢
  simp only at inValue
  split at inValue
  · obtain rfl := List.mem_singleton.1 inValue
    omega
  split at inValue
  · split at inValue
    · have := List.sizeOf_lt_of_mem inValue
      simp only [Json.arr.sizeOf_spec] at field
      omega
    · cases inValue
  split at inValue
  · split at inValue
    · rename_i ranges
      obtain ⟨⟨symbol, range⟩, inRanges, inRange⟩ := List.mem_flatMap.1 inValue
      have entry := List.sizeOf_lt_of_mem inRanges
      simp only at inRange
      split at inRange
      · have := List.sizeOf_lt_of_mem inRange
        simp only [Json.obj.sizeOf_spec, Json.arr.sizeOf_spec, Prod.mk.sizeOf_spec] at field entry
        omega
      · cases inRange
    · cases inValue
  · cases inValue

/-- The names of the system an expression reads under the loop symbols `bound`:
its free references and its nodes' join names. -/
def referenceNames (bound : List String) : Json → List String
  | .str name => if Esm.Flatten.isLoop bound name then [] else [name]
  | .obj fields =>
    let own := Esm.Rewrite.loopNames fields
    (joinNames fields).filter (!Esm.Flatten.isLoop own ·) ++
      (children fields).attach.flatMap fun child => referenceNames (own ++ bound) child.val
  | _ => []
termination_by expr => sizeOf expr
decreasing_by exact child_smaller child.property

/-- `name` occurs free in an expression read under the loop symbols `bound`: as a
reference no enclosing node binds (§4.3), reached through any field that holds
expressions, or as a join name its own node does not bind. Other fields,
including an operator's name, loop symbols and index-set names, hold no
reference. -/
inductive Occurs (name : String) : List String → Json → Prop where
  | ref {bound : List String} : Esm.Flatten.isLoop bound name = false → Occurs name bound (.str name)
  | join {bound : List String} {fields : Entries} :
      name ∈ joinNames fields → Esm.Flatten.isLoop (Esm.Rewrite.loopNames fields) name = false →
      Occurs name bound (.obj fields)
  | child {bound : List String} {fields : Entries} {child : Json} :
      child ∈ children fields → Occurs name (Esm.Rewrite.loopNames fields ++ bound) child →
      Occurs name bound (.obj fields)

private theorem mem_referenceNames (name : String) (bound : List String) (expr : Json) :
    name ∈ referenceNames bound expr ↔ Occurs name bound expr := by
  cases expr with
  | str s =>
    rw [referenceNames]
    constructor
    · intro member
      split at member
      · cases member
      · obtain rfl := List.mem_singleton.1 member
        exact .ref (Bool.eq_false_iff.2 ‹¬ _›)
    · rintro ⟨free⟩
      simp [free]
  | obj fields =>
    rw [referenceNames]
    simp only [List.mem_append, List.mem_filter, Bool.not_eq_true', List.mem_flatMap]
    constructor
    · rintro (⟨member, free⟩ | ⟨child, _, member⟩)
      · exact .join member free
      · have := child_smaller child.property
        exact .child child.property ((mem_referenceNames name _ child.val).mp member)
    · intro occurs
      cases occurs with
      | join member free => exact .inl ⟨member, free⟩
      | child inFields occurs =>
        have := child_smaller inFields
        exact .inr ⟨⟨_, inFields⟩, List.mem_attach _ _, (mem_referenceNames name _ _).mpr occurs⟩
  | _ => simp only [referenceNames, List.not_mem_nil, false_iff]; intro h; cases h
termination_by sizeOf expr
decreasing_by all_goals assumption

def references (name : String) (expr : Json) : Bool := (referenceNames [] expr).contains name

private def rewriteExprField (f : NameMap) (node : Json) (key : String)
    (context : ExprContext := .value) : Except Failure Json :=
  withField (mapExpr f context) node key

private def rewriteUpdate (f : NameMap) (rule : Json) : Except Failure Json := do
  let .obj _ := rule | throw (invalid "update rule must be an object")
  if hasContent rule "handler" then throw (unsupported "registered parameter update handler")
  let rule ← rewriteExprField f rule "when" .update
  let rule ← rewriteExprField f rule "expression" .update
  withField (fun binding => rewriteExprField f binding "unit_conversion") rule "from"

private def Variable.mapNames (f : NameMap) (var : Variable) : Except Failure Variable := do
  let declaration ← rewriteExprField f var.declaration "lb"
  let declaration ← rewriteExprField f declaration "ub"
  let declaration ← withField (fun value => match value with
    | .arr rules => .arr <$> rules.mapM (rewriteUpdate f)
    | rule => rewriteUpdate f rule) declaration "update"
  return { var with declaration }

private def int (value : Nat) : Json := .num (.int value)

private def updateRules (declaration : Json) : List Json :=
  match get declaration "update" with
  | none | some .null => []
  | some (.arr rules) => rules
  | some rule => [rule]

private def updateKind (rule : Json) : Option String := get rule "kind" >>= string?

private def isDataFed (var : Variable) : Bool :=
  (updateRules var.declaration).any fun rule => updateKind rule == some "data"

/-- How many records a data-fed parameter receives (§8.5.1): two when its record
shape begins with a record axis. -/
private def recordCount (document : Json) (var : Variable) (temporal : Json) : Except Failure Nat := do
  let isRecordAxis (name : String) :=
    match (entries document "index_sets").lookup name >>= (get · "records") with
    | some (.bool true) => true
    | _ => false
  let axes := var.shape?.getD []
  if axes.tail.any isRecordAxis then throw ⟨"record_axis_misplaced", var.name⟩
  unless axes.head?.any isRecordAxis do return 1
  if (get temporal "start").isNone then throw ⟨"record_axis_time_invariant_source", var.name⟩
  return 2

private def loaderFields (document : Json) (var : Variable) : Except Failure (List Json) := do
  let rules := (updateRules var.declaration).filter fun rule => updateKind rule == some "data"
  if rules.length > 1 then throw (unsupported s!"{var.name} has multiple data update rules")
  rules.mapM fun rule => do
    let some source := get rule "source" >>= string?
      | throw (invalid s!"{var.name} has a data update without a source")
    let some sourceDeclaration := (entries document "data_sources").lookup source
      | throw ⟨"data_source_undefined", s!"{var.name}: {source}"⟩
    let binding := (get rule "from").getD .null
    let some fileVariable := get binding "file_variable" >>= string?
      | throw (invalid s!"{var.name} has a data update without file_variable")
    let temporal := (get sourceDeclaration "temporal").getD .null
    let writtenCount := (get binding "records_per_sample").orElse fun _ => get temporal "records_per_sample"
    let records ← recordCount document var temporal
    if let some count := writtenCount then
      unless Esm.Rewrite.sameValue count (int records) do
        throw ⟨"records_per_sample_invalid", s!"{var.name} receives {records} record(s)"⟩
    let cadence := match temporal with | .null => "const" | _ => "discrete"
    let fields := [("name", .str var.name), ("owner", .str var.owner),
      ("source", .str source), ("file_variable", .str fileVariable),
      ("cadence", .str cadence), ("records_per_sample", int records)]
    return .obj (fields ++ ((get binding "unit_conversion").map ("unit_conversion", ·)).toList)

/-- A right-hand side as an expression that stands by itself (esm-libraries-spec
§4.7.5 step 2): one that reads an output symbol of an indexed left-hand side is
written out over that side's loops. -/
private def inFrame (lhs rhs : Json) : Json :=
  let outputs := if opName lhs == some "faq" then
      ((get lhs "output_idx").map Esm.Rewrite.Imports.strings).getD []
    else []
  let read := referenceNames [] rhs
  if !outputs.any read.contains then rhs else
    let ranges := (entries lhs "ranges").filter fun (name, _) => outputs.contains name
    .obj [("op", .str "faq"), ("args", .arr []), ("output_idx", .arr (outputs.map .str)),
      ("expr", rhs), ("ranges", .obj ranges)]

/-- Read a component's equations in its scope. §4.9.1 clause (iii) (Q-128, Q-130):
an equation that mentions `ic`, on either side, also reads the conventional
coordinate names. -/
private def readEquations (names : Esm.Flatten.Registry) (component : Component) :
    Except Failure (List Equation) := do
  let owner := component.owner
  let initial := { names with
    coordinate := fun name => names.coordinate name || (conventionalCoordinates.contains name && name != names.time) }
  let locals := Std.HashSet.ofList (component.decls.map Prod.fst)
  component.payload.equations.mapM fun equation => do
    let some lhs := get equation "lhs" | throw (invalid s!"{owner}: missing equation lhs")
    let some rhs := get equation "rhs" | throw (invalid s!"{owner}: missing equation rhs")
    -- A left-hand side is a value only in `rhs ~ ic(x)`.
    let lhs := if opName rhs == some "ic" then lhs else Rewrite.appliedName lhs
    let equation : Equation :=
      ⟨owner, rootOf owner, lhs, rhs, [(rhs, [.obj [("component", .str owner)]])], none⟩
    unless equation.mentionsIc do
      let outputs := if opName rhs == some "faq" && opName lhs == some "index" then
          ((get rhs "output_idx").map Esm.Rewrite.Imports.strings).getD []
        else []
      checkSubscripts (fun name => name.contains '.' || locals.contains name) owner outputs lhs
    let equation ← equation.mapNames (qualify (if equation.mentionsIc then initial else names) component.path)
    return equation.withTerms (equation.contributions.map fun (expr, origins) => (inFrame equation.lhs expr, origins))

private def replaceNames (replacements : Entries) : NameMap := .replacing fun name => replacements.lookup name

private structure Flat where
  decls : List Variable
  equations : List Equation
  replacements : Entries := []
  /-- Each applied entry's description, with its index: entries apply by kind
  but are reported in declaration order (esm-libraries-spec §4.7). -/
  couplingRules : List (Nat × String) := []
  /-- Each spelling an `operator_compose` merge deleted, onto its survivor. -/
  merged : List (String × String) := []
  /-- Reported, not refused (`operator_compose_partial_merge`). -/
  warnings : List Json := []
  /-- §10.5: what a `variable_map` with a non-pointwise `lifting` feeds, by the
  component it feeds, and the components of a non-pointwise `operator_compose`. -/
  scalarReads : List (String × String) := []
  elementwiseOnly : List String := []

/-- Whether an entry's `lifting` is present and not pointwise. -/
private def nonPointwise (index : Nat) (entry : Json) : Except Failure Bool :=
  match get entry "lifting" with
  | none | some .null | some (.str "pointwise") => .ok false
  | some (.str name) =>
    if ["broadcast", "mean", "integral"].contains name then .ok true
    else .error (invalid s!"coupling[{index}] has an unknown lifting {name}")
  | _ => .error (invalid s!"coupling[{index}] has a lifting that is not a name")

/-- Append new equations within each top-level slot, preserving order. -/
private def appendInSlots (roots : List String) (equations added : List Equation) : List Equation :=
  if added.isEmpty then equations
  else
    let add := fun (slots : Std.HashMap String (List Equation)) (equation : Equation) =>
      slots.insert equation.slot (equation :: slots[equation.slot]?.getD [])
    let slots := added.foldl add (equations.foldl add {})
    roots.flatMap fun root => (slots[root]?.getD []).reverse

/-- §10.3, §10.4 (Q-63, Q-127): a coupling-authored expression (a `variable_map`
transform, a `couple` connector expression) may name the independent variable
unscoped; any other bare name is `undefined_variable` at `site`. -/
private def qualifyScoped (names : Std.HashSet String) (time site : String) (rename : String → String) :
    NameMap where
  ref bound name := do
    if Esm.Flatten.isLoop bound name || name == time then return .str name
    -- A spelling an operator_compose merged away reads its survivor (§4.7.1 step 4).
    if names.contains name then return .str (rename name)
    let code := if name.contains '.' then "unresolved_scoped_ref" else "undefined_variable"
    throw ⟨code, s!"{site}: {name}"⟩
  key own name := do
    if Esm.Flatten.isLoop own name || !name.contains '.' then return .str name
    if names.contains name then return .str (rename name)
    throw ⟨"unresolved_scoped_ref", s!"{site}: {name}"⟩

/-- esm-libraries-spec §4.7.3: a data-fed source that declares no shape takes the
shape of the shaped target it replaces, and one that declares a shape has the
target's. An adopted shape is a declared one to the entries after it, so the
order of the entries does not matter. -/
private def adoptShape (flat : Flat) (source : String) (target : Variable) : Except Failure Flat := do
  let axes := target.shape?.getD []
  let some var := flat.decls.find? (·.name == source) | return flat
  if axes.isEmpty || !isDataFed var then return flat
  if let some own := var.shape? then
    unless own == axes do
      throw ⟨"variable_map_shape_conflict", s!"{source} {own} -> {target.name} {axes}"⟩
    return flat
  let declaration := set var.declaration "shape" (.arr (axes.map .str))
  return { flat with decls := flat.decls.map fun var =>
    if var.name == source then { var with declaration } else var }

private def applyVariableMap (names : Std.HashSet String) (rootRanks : Std.HashMap String Nat)
    (time : String) (index : Nat) (flat : Flat)
    (entry authored : Json) : Except Failure Flat := do
  let nonPointwise ← nonPointwise index entry
  let some authoredSource := get entry "from" >>= string? | throw (invalid s!"coupling[{index}] is missing from")
  let some authoredTarget := get entry "to" >>= string? | throw (invalid s!"coupling[{index}] is missing to")
  unless names.contains authoredSource && names.contains authoredTarget do
    throw ⟨"unresolved_scoped_ref", s!"coupling[{index}]: {authoredSource} -> {authoredTarget}"⟩
  let source := (flat.merged.lookup authoredSource).getD authoredSource
  let target := (flat.merged.lookup authoredTarget).getD authoredTarget
  let some targetVariable := flat.decls.find? (fun var => var.name == target && var.isParameter)
    | throw (unsupported s!"variable_map target {target} is not a live parameter")
  let factor := get entry "factor"
  let transform := (get entry "transform").getD (.str "identity")
  -- A template can expand to a bare scoped reference. The authored object
  -- still denotes an expression transform and authors an observed equation.
  if let some (.obj _) := get authored "transform" then
    if factor.isSome then throw (invalid "an expression transform cannot carry a factor")
    if nonPointwise then throw (unsupported s!"coupling[{index}]: lifting on an expression transform")
    let rename := fun name => (flat.merged.lookup name).getD name
    let body ← mapExpr (qualifyScoped names time s!"coupling[{index}].transform" rename) .equation transform
    unless references source body do
      throw ⟨"variable_map_transform_missing_from", s!"coupling[{index}]: {source}"⟩
    let body ← mapExpr (replaceNames flat.replacements) .equation body
    let declaration := ["update", "distribution", "default"].foldl remove targetVariable.declaration
    let declaration := set declaration "type" (.str "unknown")
    let decls := flat.decls.map fun var => if var.name == target then { var with declaration } else var
    -- The receiving component is the top-level one that contains the target, and
    -- the equation is its last (esm-libraries-spec §4.7.5 "Ordering").
    let receiver := rootOf targetVariable.owner
    let equation : Equation := ⟨receiver, receiver, .str target, body,
      [(body, [.obj [("coupling", int index)]])], none⟩
    let rank (slot : String) := rootRanks[slot]?.getD rootRanks.size
    let (before, after) := flat.equations.span fun old => rank old.slot ≤ rank receiver
    let equations := before ++ equation :: after
    let couplingRules :=
      flat.couplingRules ++ [(index, s!"variable_map({authoredSource} -> {authoredTarget}, transform=expression)")]
    return { flat with decls, equations, couplingRules }
  let .str transform := transform | throw (invalid "variable_map transform is not a name or expression")
  let scaled := ["additive", "multiplicative", "conversion_factor"].contains transform
  unless scaled || ["identity", "param_to_var"].contains transform do
    throw (unsupported s!"variable_map transform {transform}")
  if !scaled && factor.isSome then throw (invalid s!"{transform} cannot carry a factor")
  let factor := factor.getD (int 1)
  let .num _ := factor | throw (invalid "variable_map factor must be numeric")
  let unscaled := Esm.Rewrite.sameValue factor (int 1)
  let flat := if nonPointwise then
      { flat with scalarReads := (rootOf targetVariable.owner, source) :: flat.scalarReads }
    else flat
  let rule := s!"variable_map({authoredSource} -> {authoredTarget}, transform={transform})"
  let rule := if unscaled then rule else rule ++ s!" [factor={Doc.render factor}]"
  let flat := { flat with couplingRules := flat.couplingRules ++ [(index, rule)] }
  if source == target && unscaled then return flat
  let body := (flat.replacements.lookup source).getD (.str source)
  if source != target && references target body then
    throw (invalid s!"variable_map forms a cycle at {target}")
  let replacement := if unscaled then body else op "*" [factor, body]
  let f := replaceNames [(target, replacement)]
  let flat ← if transform == "param_to_var" then adoptShape flat source targetVariable else pure flat
  let equations ← flat.equations.mapM (Equation.mapNames f)
  let decls ← (flat.decls.filter (fun var => source == target || var.name != target)).mapM
    (Variable.mapNames f)
  let replacements ← flat.replacements.mapM fun (name, value) => do
    return (name, ← mapExpr f .value value)
  let replacements := if source == target then replacements else replacements ++ [(target, replacement)]
  return { flat with decls, equations, replacements }

/-! ### `couple` (esm-spec §10.3, esm-libraries-spec §4.7.2) -/

abbrev Head := String × String × Json

private def Equation.toCouple (equation : Equation) : Esm.Coupling.Couple.Equation Head Contribution :=
  ⟨(equation.owner, equation.slot, equation.lhs), equation.contributions⟩

private def Equation.ofCouple (equation : Esm.Coupling.Couple.Equation Head Contribution) : Equation :=
  let (owner, slot, lhs) := equation.head
  ({ owner, slot, lhs, rhs := .null, contributions := [] } : Equation).withTerms equation.terms

/-- The variable an equation defines: its left-hand side's base name (§6.3.1). -/
private def definitionTarget (equation : Equation) : Option String :=
  (writtenVariable equation.lhs).map Prod.fst

private theorem scalarTarget_str (name head : String) : scalarTarget (.str name) head = none := by
  simp [scalarTarget, opName, Esm.Rewrite.Imports.get, Esm.Rewrite.Imports.objectFields]

private theorem opName_of_scalarTarget {node : Json} {head v : String}
    (h : scalarTarget node head = some v) : opName node = some head := by
  unfold scalarTarget at h
  split at h
  · rename_i name _ hop _
    split at h
    · simp_all
    · simp at h
  · simp at h

/-- The adapter's instance of the generic connector application over JSON
terms. `applyCouple` runs it on the whole equation pool; a new definition goes
last and is filed in its owner's slot afterwards (`appendInSlots`). The laws
are proven here, so every theorem of `Esm.Coupling.Couple` holds of this
instance, about the pool the connector acts on. -/
def coupleOps (decls : Std.HashMap String Variable) :
    Esm.Coupling.Couple.Ops Head Contribution where
  tendencyOf head := scalarTarget head.2.2 "D"
  definitionOf head := match head.2.2 with
    | .str name => some name
    | _ => none
  isUnknown target := match decls[target]? with
    | some var => !var.isParameter
    | none => false
  scale terms term := (times (foldTerms terms) term.1, unionOrigins terms term.2)
  newDefinition target :=
    let owner := (decls[target]?.map (·.owner)).getD ""
    (owner, rootOf owner, .str target)
  place equation equations := equations ++ [equation]
  implicitReads equation :=
    let lhs := equation.head.2.2
    let implicit := match lhs with
      | .str _ => false
      | lhs => !(["D", "ic", "index", "faq"].contains ((opName lhs).getD ""))
    if implicit then referenceNames [] lhs ++ equation.terms.flatMap (referenceNames [] ∘ Prod.fst)
    else []
  definition_not_tendency head x defines := by
    obtain ⟨owner, slot, lhs⟩ := head
    cases lhs <;> simp_all [scalarTarget_str]
  newDefinition_defines _ := rfl
  place_inserts equation equations := ⟨equations, [], by simp, rfl⟩

open Esm.Coupling.Couple in
/-- The connector rules for the adapter's own instance: `additive` and
`multiplicative` are refused exactly when no equation of the pool is
`D(to)`, and `replacement` exactly when one is, `to` is no declared unknown, or
`to` occurs in an implicit equation of the pool.
The value statements (`additive_adds`, `multiplicative_scales_last`,
`replacement_sets_value`) hold of this instance too: they take a valuation of
the JSON terms, and `multiplicative_scales_last` also the evaluator's law that
the collapsed term is the product. -/
private theorem coupleOps_rules (decls : Std.HashMap String Variable)
    (eqs : List (Esm.Coupling.Couple.Equation Head Contribution)) (target : String) (term : Contribution) :
    (∀ transform, transform ≠ .replacement →
      (apply (coupleOps decls) eqs target transform term = .error transform.noTendency ↔
        ∀ e ∈ eqs, scalarTarget e.head.2.2 "D" ≠ some target)) ∧
    (apply (coupleOps decls) eqs target .replacement term = .error .replacementNotAlgebraic ↔
      (∃ e ∈ eqs, scalarTarget e.head.2.2 "D" = some target) ∨ (coupleOps decls).isUnknown target = false ∨
        ∃ e ∈ eqs, (coupleOps decls).implicitMention e target = true) :=
  ⟨fun transform scaling => (needs_tendency (coupleOps decls) eqs target term transform scaling).1,
    (replacement_refused_iff_implicit (coupleOps decls) eqs target term).1⟩

/-- The adapter's implicit-equation test is exactly the Q-148 one (esm-spec
§10.3): the left side is not a bare name and its `op` is not `D`, `ic`, `index`
or `faq`, and `x` occurs free (`Occurs`: under no node that binds it, in any field
that holds an expression, or as a join name) on the left side or in a contribution
of the right side. -/
theorem coupleOps_implicitMention (decls : Std.HashMap String Variable)
    (equation : Esm.Coupling.Couple.Equation Head Contribution) (x : String) :
    (coupleOps decls).implicitMention equation x = true ↔
      ((∀ name, equation.head.2.2 ≠ .str name) ∧
        (opName equation.head.2.2).getD "" ∉ ["D", "ic", "index", "faq"]) ∧
      (Occurs x [] equation.head.2.2 ∨ ∃ t ∈ equation.terms, Occurs x [] t.1) := by
  obtain ⟨⟨owner, slot, lhs⟩, terms⟩ := equation
  simp only [Esm.Coupling.Couple.Ops.implicitMention, Esm.Coupling.Couple.Ops.implicitNames,
    coupleOps]
  cases lhs with
  | str name => simp [scalarTarget_str]
  | obj fields =>
    by_cases hD : (scalarTarget (.obj fields) "D").isSome
    · have hop : opName (.obj fields) = some "D" := opName_of_scalarTarget (Option.get_mem hD)
      simp [hD, hop]
    · simp only [Bool.not_eq_true] at hD
      simp [hD, List.mem_flatMap, mem_referenceNames]
  | _ => simp [scalarTarget, opName, Esm.Rewrite.Imports.get, Esm.Rewrite.Imports.objectFields,
      List.mem_flatMap, mem_referenceNames]

/-- What `applyCouple` runs is the specification: one indexed step of the pool
equals `apply (coupleOps decls)` on the pool's equation list, since `coupleOps`
places a new definition last. -/
theorem coupleOps_pool_apply (decls : Std.HashMap String Variable)
    (pool : Esm.Coupling.Couple.Pool (coupleOps decls)) (target : String)
    (transform : Esm.Coupling.Couple.Transform) (term : Contribution) :
    (pool.apply target transform term).map (·.equations.toList) =
      Esm.Coupling.Couple.apply (coupleOps decls) pool.equations.toList target transform term :=
  pool.apply_eq_apply (fun _ _ => rfl) target transform term

/-- The same over a whole sequence of connector equations, as `applyCouple`'s
loop runs them: folding the indexed steps over a pool equals folding `apply`
over its equation list, the first refusal included. -/
theorem coupleOps_pool_fold (decls : Std.HashMap String Variable)
    (steps : List (String × Esm.Coupling.Couple.Transform × Contribution))
    (pool : Esm.Coupling.Couple.Pool (coupleOps decls)) :
    (steps.foldlM (fun (p : Esm.Coupling.Couple.Pool (coupleOps decls)) s => p.apply s.1 s.2.1 s.2.2)
        pool).map (·.equations.toList) =
      steps.foldlM (fun eqs s => Esm.Coupling.Couple.apply (coupleOps decls) eqs s.1 s.2.1 s.2.2)
        pool.equations.toList := by
  induction steps generalizing pool with
  | nil => rfl
  | cons s rest ih =>
    obtain ⟨target, transform, term⟩ := s
    have h := coupleOps_pool_apply decls pool target transform term
    simp only [List.foldlM_cons]
    cases hp : pool.apply target transform term with
    | error e =>
      rw [hp] at h
      rw [← h]
      rfl
    | ok next =>
      rw [hp] at h
      rw [← h]
      exact ih next

private def applyCouple (names : Std.HashSet String) (roots : List String) (time : String)
    (index : Nat) (flat : Flat) (entry : Json) : Except Failure Flat := do
  let systems ← (← readList entry "systems").mapM fun system => match system with
    | .str name => pure name
    | _ => throw (invalid s!"coupling[{index}].systems must name systems")
  let some connector := get entry "connector" | throw (invalid s!"coupling[{index}] has no connector")
  let updates ← readList connector "equations"
  -- The rules run on the whole equation pool. A new definition goes last
  -- and is filed in its owner's slot afterwards (`appendInSlots`).
  let decls := Std.HashMap.ofList (flat.decls.map fun var => (var.name, var))
  let mut pool := Esm.Coupling.Couple.Pool.ofList (coupleOps decls)
    (flat.equations.map Equation.toCouple)
  let merged := Std.HashMap.ofList flat.merged.reverse
  for (connectorEquation, j) in updates.zipIdx do
    let site := s!"coupling[{index}].connector.equations[{j}]"
    let some source := get connectorEquation "from" >>= string? | throw (invalid s!"{site} has no from")
    let some target := get connectorEquation "to" >>= string? | throw (invalid s!"{site} has no to")
    -- An undeclared `to` is refused by the transform's own rule (§4.7.2:
    -- "or simply an undefined name"), not as an unresolved reference.
    unless names.contains source do throw ⟨"unresolved_scoped_ref", s!"{site}: {source}"⟩
    let rename := fun name => merged[name]?.getD name
    let target := rename target
    if flat.equations.any fun equation => definitionTarget equation == some target && writesElements equation.lhs then
      throw (unsupported s!"{site}: {target} is written element by element")
    let expression ← mapExpr (qualifyScoped names time s!"{site}.expression" rename) .equation
      ((get connectorEquation "expression").getD (.str source))
    let transform ← match (get connectorEquation "transform" >>= string?).getD "additive" with
      | "additive" | "" => pure Esm.Coupling.Couple.Transform.additive
      | "multiplicative" => pure .multiplicative
      | "replacement" => pure .replacement
      | other => throw (invalid s!"{site} has an unknown connector transform {other}")
    match pool.apply target transform
        (expression, [.obj [("coupling", int index)]]) with
    | .ok updated => pool := updated
    | .error .additiveNoTendency => throw ⟨"couple_additive_no_tendency", target⟩
    | .error .multiplicativeNoTendency => throw ⟨"couple_multiplicative_no_tendency", target⟩
    | .error .replacementNotAlgebraic => throw ⟨"couple_replacement_not_algebraic", target⟩
  -- Every pool equation folds its right-hand side from its contributions, so
  -- reading one back changes only the equations a connector rewrote.
  let (original, added) := (pool.equations.toList.map Equation.ofCouple).splitAt flat.equations.length
  let ordered := appendInSlots roots original added
  let rule := s!"couple({" <-> ".intercalate systems})"
  return { flat with equations := ordered, couplingRules := flat.couplingRules ++ [(index, rule)] }

/-! ### `operator_compose` (esm-spec §10.2, esm-libraries-spec §4.7.1) -/

open Esm.Coupling.Compose in
/-- The `translate` map as authored: `{key: value}` or `{key: {var, factor}}`. -/
private def readTranslate (index : Nat) (entry : Json) : Except Failure (List (Entry Json)) := do
  (← readEntries entry "translate").mapM fun (key, value) => match value with
    | .str name => pure ⟨key, name, int 1⟩
    | spec@(.obj _) =>
      match get spec "var" >>= string? with
      | some name => pure ⟨key, name, (get spec "factor").getD (int 1)⟩
      | none => throw (invalid s!"coupling[{index}].translate.{key} names no variable")
    | _ => throw (invalid s!"coupling[{index}].translate.{key} must be a name or an object")

/-- Apply a name map to every equation and declaration, then drop the
declarations of the names it moved away (esm-libraries-spec §4.7.1 step 4). -/
private def retarget (renames : List (String × String)) (decls : List Variable)
    (equations : List Equation) : Except Failure (List Variable × List Equation) := do
  if renames.isEmpty then return (decls, equations)
  let names := Std.HashMap.ofList renames.reverse
  let f := NameMap.replacing fun name => names[name]?.map .str
  let equations ← equations.mapM (Equation.mapNames f)
  let decls ← (decls.filter fun var => !names.contains var.name).mapM (Variable.mapNames f)
  return (decls, equations)

/-- The factor rendered as the coupling-rule metadata spells it (a float). -/
private def renderFactor (factor : Json) : String :=
  match factor with
  | .num (.int z) => s!"{z}.0"
  | other => Doc.render other

/-- The `D` of a derivative equation's left-hand side `D(x)`, or of its per-cell
form `faq{k}(D(x[k]))`. -/
private partial def derivativeNode (lhs : Json) : Option Json :=
  match opName lhs with
  | some "faq" => (get lhs "expr").bind derivativeNode
  | some "D" => some lhs
  | _ => none

/-- The left-hand side of two merged equations for `target` (esm-libraries-spec
§4.7.1 step 4): the derivative one if there is one, `A`'s when both or neither
are. When one of them is for a whole variable that declares a shape, so is the
merged one, `D(target)` or `target`: the other covers the same elements. -/
private def mergedLhs (target : String) (shape : List String) (a b : Json) : Json :=
  let lhs := if (derivativeNode a).isNone && (derivativeNode b).isSome then b else a
  if shape.isEmpty || !(Regions.writesWhole a || Regions.writesWhole b) then lhs
  else match derivativeNode lhs with
    | some derivative => set derivative "args" (.arr [.str target])
    | none => .str target

/-- `A`'s equations for one variable, which may be written region by region: each
with its position among `A`'s equations and whether it took a merge. The merge
rules see them as one equation for that variable. -/
private abbrev Group := List (Nat × Equation × Bool)

/-- `A`'s equations grouped by the variable they define, by first appearance. An
equation that defines none is alone. -/
private def groupByTarget (equations : List Equation) : List Group :=
  let (groups, _) := equations.zipIdx.foldl (init := (#[], ({} : Std.HashMap String Nat)))
    fun ((groups : Array Group), places) (equation, i) =>
      match definitionTarget equation with
      | none => (groups.push [(i, equation, false)], places)
      | some name => match places[name]? with
        | some place => (groups.modify place (· ++ [(i, equation, false)]), places)
        | none => (groups.push [(i, equation, false)], places.insert name groups.size)
  groups.toList

/-- Replace the last member that `f` accepts; none when it accepts no member. -/
private def Group.replaceLast (group : Group) (f : Equation → Option Equation) : Option Group := do
  let (i, updated) ← group.reverse.findSome? fun (i, equation, _) => (f equation).map (i, ·)
  return group.map fun member => if member.1 == i then (i, updated, true) else member

open Esm.Coupling.Compose in
private def applyCompose (indexSets : Entries) (roots : List String) (index : Nat) (flat : Flat) (entry : Json) :
    Except Failure Flat := do
  let [.str a, .str b] ← readList entry "systems"
    | throw (invalid s!"coupling[{index}].systems must name two systems")
  for system in [a, b] do
    unless roots.contains system do throw ⟨"unresolved_scoped_ref", s!"coupling[{index}].systems: {system}"⟩
  let translate ← readTranslate index entry
  -- §10.2: once qualified, every endpoint names a declared variable (or one an
  -- earlier merge renamed away); only a value of `_var` or `B._var` is exempt.
  let previous := Std.HashMap.ofList flat.merged.reverse
  let declared := Std.HashSet.ofList (flat.decls.map (·.name))
  let resolves (name : String) := declared.contains name || previous.contains name
  for e in translate do
    let key := Esm.Coupling.Compose.qualify a e.key
    unless resolves key do throw ⟨"unresolved_scoped_ref", s!"coupling[{index}].translate: {key}"⟩
    unless isPlaceholder b e.value do
      let value := Esm.Coupling.Compose.qualify b e.value
      unless resolves value do
        throw ⟨"unresolved_scoped_ref", s!"coupling[{index}].translate: {value}"⟩
  let requireMatch ← match get entry "require_match" with
    | none | some .null => pure RequireMatch.absent
    | some (.bool true) => pure .yes
    | some (.bool false) => pure .no
    | _ => throw (invalid s!"coupling[{index}].require_match must be a boolean")
  -- Step 3, placeholder expansion: one clone of each of B's `_var` equations
  -- per ODE state of A (§4.9.1: `ode_states`), in declaration order.
  let dynamic := Std.HashSet.ofList (flat.equations.filterMap (derivativeTarget ·.lhs))
  let odeStates := flat.decls.filter (fun var => rootOf var.owner == a && !var.isParameter &&
    dynamic.contains var.name)
  let mut expanded := #[]
  for equation in flat.equations do
    if equation.slot == b && (references "_var" equation.lhs || references "_var" equation.rhs) then
      for state in odeStates do
        expanded := expanded.push (← Equation.mapNames (replaceNames [("_var", .str state.name)]) equation)
    else expanded := expanded.push equation
  let equations := expanded.toList
  -- Steps 2-4: the match decisions, on A's and B's equations as they now
  -- stand, then each matched equation of B merges into the last of A's
  -- equations for its target that writes the same cells.
  -- `Compose.composeTables` computes the decisions through hash tables and
  -- is `Compose.compose` (`composeTables_eq_compose`), which reads `translate`
  -- only through the plan (`compose_of_plan`).
  let aGroups := groupByTarget (equations.filter (·.slot == a))
  let bEquations := equations.filter (·.slot == b)
  let shapes := Std.HashMap.ofList (flat.decls.map fun var => (var.name, var.shape?.getD []))
  let renameLoops := fun (names : List (String × String)) subscript =>
    ((mapExpr (replaceNames (names.map fun (name, new) => (name, .str new))) .value subscript).toOption).getD subscript
  let absorb (old equation : Group) (dep : String) (target : Target Json) : Except Failure Group := do
    let [(_, equation, _)] := equation | throw (invalid "B's equations merge one at a time")
    let onto ← equation.mapNames (replaceNames [(dep, .str target.dep)])
    let terms := match target.factor with
      | some factor =>
        if isInt 1 factor then onto.contributions
        else [(op "*" [factor, foldTerms onto.contributions], unionOrigins onto.contributions [])]
      | none => onto.contributions
    let shape := shapes[target.dep]?.getD []
    let merge (old : Equation) : Option Equation := do
      let ours ← Regions.withOwnLoops old.lhs old.rhs
      let theirs ← Regions.withOwnLoops onto.lhs onto.rhs
      guard (Regions.sameCells indexSets shape renameLoops ours theirs)
      return { old with lhs := mergedLhs target.dep shape ours theirs }.withTerms (old.contributions ++ terms)
    match old.replaceLast merge with
    | some merged => return merged
    | none =>
      throw ⟨"conflicting_derivative",
        s!"operator_compose({a} + {b}): {target.dep} is written over different index ranges"⟩
  let result ← composeTables (fun group => group.head?.bind (definitionTarget ·.2.1)) absorb a b
    (fun name => previous[name]?.getD name) translate aGroups (bEquations.map fun e => [(0, e, false)])
  let aMerged := Std.HashMap.ofList (result.a.toList.flatMap Prod.fst)
  let bKept := result.bKept.flatMap (·.map (·.2.1))
  let mut moved := result.moved
  let bare := result.bare
  let authored := result.authored
  let unmatched := result.unmatched
  -- Step 5: report what the entry merged.
  let where_ := s!"operator_compose({a} + {b})"
  let names := ", ".intercalate unmatched.reverse
  let mut warnings := flat.warnings
  match report requireMatch authored (authored - unmatched.length) with
  | .clean => pure ()
  | .noMerge => throw ⟨"operator_compose_no_merge", s!"{where_}: {names}"⟩
  | .requireMatchUnmatched => throw ⟨"operator_compose_require_match_unmatched", s!"{where_}: {names}"⟩
  | .partialMerge =>
    warnings := warnings ++ [.obj [("code", .str "operator_compose_partial_merge"),
      ("detail", .str s!"{where_}: {names}")]]
  -- The bare-name fallback keeps the spelling of the side that is a state;
  -- two states are ambiguous (§4.7.1 step 3).
  let observed := Std.HashSet.ofList (equations.filterMap fun equation => match writtenVariable equation.lhs with
    | some (name, false) => some name
    | _ => none)
  let unknowns := Std.HashSet.ofList (Variable.keys (flat.decls.filter (fun var => !var.isParameter)))
  let isState := fun name => unknowns.contains name && !observed.contains name
  let mut inverted : List (String × String) := []
  let mut stateWins : Std.HashSet String := {}
  for (dep, target) in bare.reverse do
    if isState dep then
      if isState target then
        throw ⟨"operator_compose_ambiguous_bare_name", s!"{where_}: {dep}, {target}"⟩
      inverted := (target, dep) :: inverted
      stateWins := stateWins.insert dep
  inverted := inverted.reverse
  moved := moved.reverse.filter (fun (dep, _) => !stateWins.contains dep)
  -- Reassemble in document order, then relocate merged equations whose
  -- dependent variable belongs to another top-level component.
  let mut tagged := #[]
  let mut aPos := 0
  let mut bDone := false
  for equation in equations do
    if equation.slot == a then
      if let some updated := aMerged[aPos]? then tagged := tagged.push updated
      aPos := aPos + 1
    else if equation.slot == b then
      unless bDone do
        tagged := bKept.reverse.foldl (fun acc e => acc.push (e, false)) tagged
        bDone := true
    else tagged := tagged.push (equation, false)
  let taggedEquations := tagged.toList
  let (decls, retargeted) ← retarget inverted flat.decls (taggedEquations.map Prod.fst)
  let mut kept : List Equation := []
  let mut relocated : List Equation := []
  let rootNames := Std.HashSet.ofList roots
  for (equation, isMerged) in retargeted.zip (taggedEquations.map Prod.snd) do
    match isMerged, (definitionTarget equation).map rootOf with
    | true, some root =>
      if root != a && rootNames.contains root then relocated := { equation with slot := root } :: relocated
      else kept := equation :: kept
    | _, _ => kept := equation :: kept
  let equations := appendInSlots roots kept.reverse relocated.reverse
  let (decls, equations) ← retarget moved decls equations
  -- Renames chain: an earlier survivor that is now merged away moves on.
  let renames := moved ++ inverted
  let next := Std.HashMap.ofList renames.reverse
  let previous := flat.merged.map fun (gone, survivor) => (gone, next[survivor]?.getD survivor)
  let mut seen : Std.HashSet String := {}
  let mut merged : List (String × String) := []
  for (gone, survivor) in previous ++ renames do
    unless seen.contains gone do
      seen := seen.insert gone
      merged := (gone, survivor) :: merged
  merged := merged.reverse
  let translateText := if translate.isEmpty then ""
    else " [translate: " ++ ", ".intercalate (translate.map fun (entry : Entry Json) =>
      s!"{entry.key}->{entry.value}*{renderFactor entry.factor}") ++ "]"
  let rule := s!"operator_compose({a} + {b})" ++ translateText
  let couplingRules := flat.couplingRules ++ [(index, rule)]
  let elementwiseOnly := (if ← nonPointwise index entry then [a, b] else []) ++ flat.elementwiseOnly
  return { flat with decls, equations, merged, warnings, couplingRules, elementwiseOnly }

private def sortedNames (names : List String) : List String :=
  names.eraseDups.mergeSort (fun a b => decide (a ≤ b))

/-- esm-libraries-spec §4.7.5, "Conflict detection". A tendency whose component an
`operator_compose` composes with the species' reaction system is not a conflict:
the composition sums the two (QUESTIONS.md Q-156). -/
private def checkReactionConflicts (composed : List (String × String)) (components : List Component)
    (equations : List (List Equation)) : Except Failure Unit := do
  let participants := components.flatMap fun component =>
    component.payload.reactionParticipants.getD []
  let conflicts := (components.zip equations).flatMap fun (component, equations) =>
    if component.payload.reactionParticipants.isSome then []
    else
      let root := component.path.headD ""
      (equations.filterMap (derivativeTarget ·.lhs)).filter fun name =>
        participants.contains name && !composed.contains (root, rootOf name) &&
          !composed.contains (rootOf name, root)
  unless conflicts.isEmpty do
    throw ⟨"conflicting_derivative", ", ".intercalate (sortedNames conflicts)⟩

private partial def visitObserved (graph : Std.HashMap String (List String))
    (owners : Std.HashMap String String) (ancestors : List String) (name : String) :
    StateT (Std.HashSet String) (Except Failure) Unit := do
  if ancestors.contains name then
    let cycle := name :: (ancestors.takeWhile (· != name)).reverse ++ [name]
    let crossScope := cycle.any (fun other => owners[other]? != owners[name]?)
    throw ⟨if crossScope then "circular_dependency" else "observed_cycle", " → ".intercalate cycle⟩
  if (← getThe (Std.HashSet String)).contains name then return
  for next in graph[name]?.getD [] do
    visitObserved graph owners (name :: ancestors) next
  modify fun done => done.insert name

/-- The reads an expression makes of `name` through `index`: whether each has a
subscript that is not a bare name. -/
private partial def indexReads (name : String) (bound : List String) : Json → List Bool
  | tree@(.obj fields) =>
    let own := match opName tree, arguments tree with
      | some "index", some (.str operand :: subscripts) =>
        if operand == name && !Esm.Flatten.isLoop bound name then
          [subscripts.any fun subscript => (string? subscript).isNone]
        else []
      | _, _ => []
    own ++ (children fields).flatMap (indexReads name (Esm.Rewrite.loopNames fields ++ bound))
  | _ => []

/-- Drop the edges a recurrence candidate exempts (§4.9.6): an arrayed observed's
own when it reads itself through `index` (§4.3.1.1), and those inside a group of
arrayed observeds (§4.3.1.2), a strongly connected component whose every edge has
an `index` read, one of them with a subscript that is not a bare name. Whether the
recurrence is well founded is judged elsewhere. -/
private partial def dropRecurrences (arrayed : String → Bool) (definitions : Std.HashMap String (List Json))
    (graph : Std.HashMap String (List String)) : Std.HashMap String (List String) :=
  let reads (source target : String) := (definitions[source]?.getD []).flatMap (indexReads target [])
  let graph := graph.map fun source targets =>
    if arrayed source && targets.contains source && !(reads source source).isEmpty then
      targets.filter (· != source)
    else targets
  let rec reach (seen : Std.HashSet String) (name : String) : Std.HashSet String :=
    (graph[name]?.getD []).foldl (init := seen) fun seen next =>
      if seen.contains next then seen else reach (seen.insert next) next
  let onCycle := (graph.toList.map Prod.fst).filterMap fun name =>
    let reached := reach {} name
    if reached.contains name then some (name, reached) else none
  let reached := Std.HashMap.ofList onCycle
  let groupOf (name : String) := (reached[name]?.map fun after =>
    onCycle.filterMap fun (other, back) => if after.contains other && back.contains name then some other else none).getD []
  let exempt := Std.HashSet.ofList ((onCycle.map Prod.fst).filter fun name =>
    let group := groupOf name
    let edges := group.flatMap fun source =>
      ((graph[source]?.getD []).filter group.contains).map (reads source)
    group.length ≥ 2 && group.all arrayed && edges.all (!·.isEmpty) && edges.any (·.any id))
  if exempt.isEmpty then graph
  else graph.map fun source targets =>
    if exempt.contains source then targets.filter fun target => !(groupOf source).contains target else targets

private def checkObservedCycles (arrayed : String → Bool) (observed : List Variable)
    (equations : List Equation) : Except Failure Unit := do
  let owners : Std.HashMap String String := observed.foldl (fun map var => map.insert var.name var.owner) {}
  let mut graph : Std.HashMap String (List String) := {}
  let mut definitions : Std.HashMap String (List Json) := {}
  for equation in equations do
    if let some (name, false) := writtenVariable equation.lhs then
      let deps := (referenceNames [] equation.rhs).filter owners.contains
      graph := graph.insert name (sortedNames (graph[name]?.getD [] ++ deps))
      definitions := definitions.insert name (equation.rhs :: definitions[name]?.getD [])
  graph := dropRecurrences arrayed definitions graph
  let roots := sortedNames (Variable.keys observed)
  let _ ← (roots.forM (visitObserved graph owners [])).run {}

private def showCell (name : String) (cell : List Int) : String :=
  s!"{name}[{", ".intercalate (cell.map toString)}]"

/-- §4.9.4 (Q-149): the equations writing one arrayed unknown cover its index
space exactly once (`Esm.Flatten.Regions.cover`). -/
private def checkCover (indexSets : Entries) (var : Variable) (writers : List Json) : Except Failure Unit :=
  let refuse (cell : List Int) (what : String) : Except Failure Unit :=
    .error ⟨"equation_count_mismatch", s!"{showCell var.name cell} {what}: " ++ "; ".intercalate (writers.map Doc.render)⟩
  match Esm.Flatten.Regions.cover (Regions.space? indexSets (var.shape?.getD []))
      (writers.map (Regions.region indexSets)) with
  | .exact | .unchecked => .ok ()
  | .gap cell => refuse cell "is written by no equation"
  | .overlap cell => refuse cell "is written twice"
  | .outside cell => refuse cell "is written outside the declared index space"

/-- The two lifts, on the coupled equations (esm-libraries-spec §4.7.5: after step
3, before step 3a). `states` are the state variables that declare no shape and
that no equation writes element by element. -/
private def liftPointwise (system : Shapes.System) (indexSets : Entries) (flat : Flat)
    (states : List Variable) (equations : List Equation) : Except Failure (Lift.Result × List Equation) := do
  let derivatives := Std.HashMap.ofList (equations.filterMap fun equation =>
    (scalarTarget equation.lhs "D").map (·, equation.rhs))
  -- Candidates are taken in equation order, then the states no equation has.
  let position := Std.HashMap.ofList ((equations.filterMap fun e => scalarTarget e.lhs "D").zipIdx)
  let states := states.mergeSort fun a b =>
    position[a.name]?.getD equations.length ≤ position[b.name]?.getD equations.length
  let result ← Lift.decide system {
    states := states.map fun var => ⟨var.name, rootOf var.owner, derivatives[var.name]?⟩
    indexSets, scalarReads := flat.scalarReads, elementwiseOnly := flat.elementwiseOnly }
  let grids := Std.HashMap.ofList result.grids
  let system := { system with
    applications := true
    shapes := result.grids.foldl (init := system.shapes) fun shapes (name, grid) =>
      shapes.insert name (some grid.axes) }
  let equations ← equations.mapM fun equation => do
    let some name := scalarTarget equation.lhs "D" | return equation
    let some grid := grids[name]? | return equation
    let operator := !grid.loops.isEmpty
    let grid := if operator then grid
      else Lift.Grid.fresh grid.axes (equation.lhs :: equation.contributions.map Prod.fst)
    let terms ← equation.contributions.mapM fun (expr, origins) =>
      return (← (Lift.cell system grid operator [] expr).run' {}, origins)
    let element := set equation.lhs "args" (.arr [← grid.gather (.str name) grid.axes])
    return { equation with lhs := grid.wrap element, grid }.withTerms terms
  return (result, equations)

/-- §9.6.11: the elementwise lift of a right-hand side that applies a definition to
an array, over the target's index sets, or the union of its operands' when the
target declares none. -/
private def elementwiseGrid (system : Shapes.System) (declared : Option (List String)) (rhs : Json) :
    Except Failure (Option Lift.Grid) := do
  if declared == some [] then return none
  unless ← (Lift.holdsApplication system rhs).run' {} do return none
  let axes ← match declared with
    | some axes => pure axes
    | none => match ((Shapes.axes system [] rhs).run {}).1 with
      | some axes => pure axes
      | none => throw (unsupported "elementwise application beside an array whose index sets are undecided")
  return some (Lift.Grid.fresh axes [rhs])

private def encode (document : Json) (roots reactionOwners : List String) (flat : Flat) :
    Except Failure Json := do
  let mut equations := []
  let mut initial := []
  let mut initialization := []
  -- §11.4.3: an explicit initial condition sets a starting value; every other
  -- equation that mentions `ic` belongs to the initialization system.
  for equation in flat.equations do
    match scalarTarget equation.lhs "ic", scalarTarget equation.rhs "ic" with
    | some state, none =>
      if mentionsOp "ic" equation.rhs then initialization := equation :: initialization
      else initial := (state, equation.rhs) :: initial
    | none, some state =>
      if mentionsOp "ic" equation.lhs then initialization := equation :: initialization
      else initial := (state, equation.lhs) :: initial
    | _, _ =>
      if mentionsOp "ic" equation.lhs || mentionsOp "ic" equation.rhs then
        initialization := equation :: initialization
      else equations := equation :: equations
  equations := equations.reverse
  initial := initial.reverse
  initialization := initialization.reverse
  let parameters := flat.decls.filter Variable.isParameter
  let unknowns := flat.decls.filter (fun var => !var.isParameter)
  let unknownNames := Std.HashSet.ofList (Variable.keys unknowns)
  for equation in equations do
    if let some name := definitionTarget equation then
      unless unknownNames.contains name do throw ⟨"equation_defines_parameter", name⟩
  -- §6.3.1: an unknown differentiated on some left-hand side is an ODE state;
  -- one an equation names there otherwise, bare or through `index`, is observed.
  -- The state map also carries an observed no bare left-hand side defines.
  let writers := equations.foldl (init := ({} : Std.HashMap String (List Json))) fun writers equation =>
    match definitionTarget equation with
    | some name => writers.insert name (equation.lhs :: writers[name]?.getD [])
    | none => writers
  let bareNames := Std.HashSet.ofList (equations.filterMap fun equation => string? equation.lhs)
  let derivativeNames := Std.HashSet.ofList (equations.filterMap (derivativeTarget ·.lhs))
  let isObserved (var : Variable) := (writers.contains var.name || bareNames.contains var.name) &&
    !derivativeNames.contains var.name
  let arrayed := Std.HashSet.ofList ((unknowns.filter fun var =>
    !(var.shape?.getD []).isEmpty || (writers[var.name]?.getD []).any writesElements).map (·.name))
  let dynamicNames := equations.filterMap fun equation => scalarTarget equation.lhs "D"
  let observed := unknowns.filter isObserved
  let states := unknowns.filter (fun var => !bareNames.contains var.name)
  let (dynamicSet, duplicateTendencies) := dynamicNames.foldl (init := (({} : Std.HashSet String), []))
    fun (seen, duplicates) name =>
      if seen.contains name then (seen, name :: duplicates) else (seen.insert name, duplicates)
  unless duplicateTendencies.isEmpty do
    throw ⟨"conflicting_derivative", ", ".intercalate (sortedNames duplicateTendencies)⟩
  -- §6.3.1 makes such an unknown an ODE state; CONFORMANCE §5.52 refuses the
  -- second definition, naming the unknown and both equations.
  if let some name := (sortedNames (bareNames.toList.filter dynamicSet.contains)).head? then
    let spell (equation : Equation) := s!"{Doc.render equation.lhs} ~ {Doc.render equation.rhs}"
    let defining := equations.filter fun equation => definitionTarget equation == some name
    throw ⟨"equation_count_mismatch", s!"{name}: " ++ "; ".intercalate (defining.map spell)⟩
  let indexSets := entries document "index_sets"
  for var in unknowns do
    if arrayed.contains var.name && writers.contains var.name then
      checkCover indexSets var (writers[var.name]?.getD []).reverse
  -- §4.9.4 (Q-134): the whole flattened system balances. An arrayed unknown's
  -- equations count as one. A reaction-system
  -- species no equation targets is the inert or catalyst case that
  -- esm-libraries-spec §4.6.1 leaves to the backend, so it is not counted.
  let counted := unknowns.filter fun var => !reactionOwners.contains var.owner || writers.contains var.name
  let equationCount := arrayed.fold (init := equations.length) fun count name =>
    count - ((writers[name]?.getD []).length - 1)
  if counted.length != equationCount then
    let missing := sortedNames ((Variable.keys counted).filter (!writers.contains ·))
    let named := if missing.isEmpty then "" else s!"; missing equations for {", ".intercalate missing}"
    throw ⟨"equation_count_mismatch",
      s!"Number of equations ({equationCount}) does not match number of unknowns ({counted.length}){named}"⟩
  -- §11.4.3: two `faq` right-hand sides may set disjoint cells.
  if (initial.map Prod.fst).eraseDups.length != initial.length then
    if (initial.filter fun (_, rhs) => opName rhs == some "faq").length ≥ 2 then
      throw (unsupported "several initial conditions over cells of one state")
    throw ⟨"conflicting_derivative", "multiple initial conditions for the same state"⟩
  for (name, _) in initial do
    unless states.any fun var => var.name == name && !isObserved var do
      throw (unsupported s!"initial condition on {name} is not explicit")
  let shapes : Shapes.System := {
    shapes := Std.HashMap.ofList (flat.decls.map fun var => (var.name, var.shape?))
    definitions := Std.HashMap.ofList (equations.filterMap fun equation =>
      (string? equation.lhs).map (·, equation.rhs)) }
  let (lift, lifted) ← liftPointwise shapes indexSets flat
    (states.filter fun var => (var.shape?.getD []).isEmpty && !arrayed.contains var.name) equations
  let grids := Std.HashMap.ofList lift.grids
  let targets := equations.map fun equation => scalarTarget equation.lhs "D"
  let shapes := { shapes with
    applications := true
    unread := true
    shapes := lift.grids.foldl (init := shapes.shapes) fun shapes (name, grid) => shapes.insert name (some grid.axes)
    definitions := Std.HashMap.ofList (lifted.filterMap fun equation => (string? equation.lhs).map (·, equation.rhs)) }
  -- §9.6.11: a lift refused on any right-hand side leaves every one as written,
  -- for the build to refuse.
  let sides := lifted.filterMap fun equation =>
    if equation.grid.isSome then none
    else ((string? equation.lhs).orElse fun _ => scalarTarget equation.lhs "D").map (·, equation.rhs)
  let refused ← (sides ++ initial).anyM fun (name, rhs) => do
    let some grid ← elementwiseGrid shapes ((shapes.shapes[name]?).getD none) rhs | return false
    match (Lift.cell shapes grid false [] rhs).run' {} with
    | .ok _ => return false
    | .error failure => if failure.code == "array_shape_mismatch" then return true else throw failure
  let elementwiseGrid (name : String) (rhs : Json) : Except Failure (Option Lift.Grid) :=
    if refused then pure none else elementwiseGrid shapes ((shapes.shapes[name]?).getD none) rhs
  let settle (expr : Json) : Except Failure Json :=
    if refused then pure (Shapes.unmarked expr) else (Shapes.settle shapes [] expr).run' {}
  let settleEquation (equation : Equation) : Except Failure Equation := do
    let name := (string? equation.lhs).orElse fun _ => scalarTarget equation.lhs "D"
    let grid ← match equation.grid, name with
      | none, some name => elementwiseGrid name equation.rhs
      | _, _ => pure none
    -- The lifted side is one term, with every contribution's origins.
    let equation ← match grid with
      | none => pure equation
      | some grid => do
        -- The contributions collapse into the one `faq` (§9.6.11).
        let body ← (Lift.cell shapes grid false [] equation.rhs).run' {}
        pure (equation.withTerms [(grid.wrap body, unionOrigins equation.contributions [])])
    -- A declared scalar's equation is never lifted, so an application in it stands (§9.6.11).
    let scalar := name.any fun name => shapes.shapes[name]? == some (some [])
    let settle := if scalar then pure ∘ Shapes.unmarked else settle
    let terms ← equation.contributions.mapM fun (expr, origins) => return (← settle expr, origins)
    return { equation with lhs := ← settle equation.lhs }.withTerms terms
  equations ← lifted.mapM settleEquation
  initialization ← initialization.mapM settleEquation
  initial ← initial.mapM fun (name, rhs) => do
    let rhs ← match ← elementwiseGrid name rhs with
      | none => pure rhs
      | some grid => grid.wrap <$> (Lift.cell shapes grid false [] rhs).run' {}
    return (name, ← settle rhs)
  let settleVariable (var : Variable) : Except Failure Variable :=
    return { var with declaration := ← settle var.declaration }
  let parameters ← parameters.mapM settleVariable
  let states ← states.mapM fun var => do
    let var ← settleVariable var
    let some grid := grids[var.name]? | return var
    return { var with declaration := set var.declaration "shape" (.arr (grid.axes.map .str)) }
  let observed ← observed.mapM settleVariable
  let tendencies : Tendencies.System := {
    arrayed := arrayed.contains
    tendencies := (targets.zip equations).filterMap fun (target, equation) => target.map (·, equation.rhs)
    definitions := equations.filterMap fun equation => (string? equation.lhs).map (·, equation.rhs)
    parameters := (Variable.keys parameters).foldl Std.HashSet.insert {}
  }
  equations ← equations.mapM fun equation => do
    let terms ← equation.contributions.mapM fun (expr, origins) =>
      return (← Tendencies.resolve tendencies expr, origins)
    return equation.withTerms terms
  initial ← initial.mapM fun (name, rhs) => do
    return (name, ← Tendencies.resolve tendencies rhs)
  let isArray (name : String) := arrayed.contains name ||
    shapes.definitions[name]?.any fun rhs => opName rhs == some "faq" && hasContent rhs "output_idx"
  checkObservedCycles isArray observed equations
  let algebraic := states.filter (fun var => !derivativeNames.contains var.name && !isObserved var)
  let brownian := parameters.filter (fun var => (updateRules var.declaration).any
    (fun rule => updateKind rule == some "wiener"))
  let discrete := parameters.filter (fun var => !((updateRules var.declaration).isEmpty) &&
    !((Variable.keys brownian).contains var.name))
  let loaders ← parameters.mapM (loaderFields document)
  let kind := if !brownian.isEmpty then "sde" else if derivativeNames.isEmpty then "nonlinear" else "ode"
  let metadata := Json.obj [("source_systems", .arr (roots.map Json.str)),
    ("coupling_rules", .arr ((flat.couplingRules.mergeSort (fun a b => a.1 ≤ b.1)).map (Json.str ·.2))), ("operator_applies", .arr []),
    ("callbacks", .arr []), ("merged_variable_renames", .obj (flat.merged.map fun (name, target) =>
      (name, .str target)))]
  return .obj [("independent_variables", .arr [.str "t"]), ("state_variables", Variable.mapOf states),
    ("parameters", Variable.mapOf parameters), ("observed_variables", Variable.mapOf observed),
    ("algebraic_variables", Variable.mapOf algebraic), ("brownian_parameters", Variable.mapOf brownian),
    ("discrete_parameters", Variable.mapOf discrete), ("equations", .arr (equations.map Equation.encode)),
    ("continuous_events", .arr []), ("discrete_events", .arr []),
    ("domain", (get document "domain").getD .null), ("metadata", metadata),
    ("index_sets", .obj (indexSets ++ lift.synthetic)), ("template_registry", .obj []),
    ("field_ics", .arr (initial.map fun (name, rhs) => .obj [("target", .str name), ("rhs", rhs)])),
    ("loader_fields", .arr loaders.flatten), ("lifted_shapes", .obj (states.filterMap fun var =>
      grids[var.name]?.map fun grid => (var.name, lift.sizes indexSets grid))),
    ("initialization_equations", .arr (initialization.map Equation.encode)),
    ("system_kind", .str kind)]

/-- Flatten a resolved document after its declaration keys have been checked. -/
private def flattenChecked (document authored : Json) : Except Failure (Json × List Json) := do
  let models ← readEntries document "models"
  let reactions ← readEntries document "reaction_systems"
  discard (readEntries document "coupling_roles")
  let roots := (models ++ reactions).map Prod.fst
  if roots.isEmpty then throw (invalid "flatten requires a model or reaction system")
  let modelTrees ← models.mapM fun (name, node) => return (name, ← readComponent document name false node)
  let reactionTrees ← reactions.mapM fun (name, node) => return (name, ← readComponent document name true node)
  let components : List Component := Esm.Flatten.components (modelTrees ++ reactionTrees)
  let qualified := Esm.Flatten.qualifiedDecls components
  let decls : List Variable := qualified.map fun (name, owner, declaration) =>
    ⟨name, owner, declaration⟩
  let nameList := Esm.Flatten.qualifiedNames components
  let names := Std.HashSet.ofList nameList
  if names.size != nameList.length then throw (invalid "duplicate qualified variable name")
  let time := (Doc.docIndependentVariable document).getD "t"
  -- §4.9.1.1: no declaration at any depth spells the independent variable or `_var`.
  for component in components do
    for (name, _) in component.decls do
      if name == time || name == "_var" then
        throw ⟨"reserved_variable_name", scopedName component.owner name⟩
  let registry := Esm.Flatten.Registry.ofSets (components.map (·.path)) nameList
    (documentCoordinates document time) time
  let decls ← decls.mapM fun var =>
    Variable.mapNames (qualify registry (Esm.Scoping.segments var.owner)) var
  let componentEquations ← components.mapM (readEquations registry)
  let composed := (← readList document "coupling").filterMap fun entry =>
    match get entry "type", get entry "systems" with
    | some (.str "operator_compose"), some (.arr [.str a, .str b]) => some (a, b)
    | _, _ => none
  checkReactionConflicts composed components componentEquations
  let equations := componentEquations.flatten
  let parameterNames := Std.HashSet.ofList (Variable.keys (decls.filter Variable.isParameter))
  for equation in equations do
    if (definitionTarget equation).any parameterNames.contains then
      throw ⟨"equation_defines_parameter", (definitionTarget equation).getD ""⟩
  let coupling ← readList document "coupling"
  let authoredCoupling ← readList authored "coupling"
  if coupling.length != authoredCoupling.length then throw (unsupported "expanded coupling library")
  -- esm-libraries-spec §4.7: entries apply by kind, each kind in array order.
  let entries := (coupling.zip authoredCoupling).zipIdx
  let kind (entry : Json) := (get entry "type" >>= string?).getD ""
  for ((entry, _), index) in entries do
    unless ["operator_compose", "couple", "variable_map"].contains (kind entry) do
      throw (unsupported s!"coupling[{index}] is outside operator_compose, couple and variable_map")
  let indexSets := Esm.Rewrite.Imports.entries document "index_sets"
  let flat ← entries.foldlM (init := { decls, equations }) fun flat ((entry, _), index) =>
    if kind entry == "operator_compose" then applyCompose indexSets roots index flat entry else pure flat
  let flat ← entries.foldlM (init := flat) fun flat ((entry, _), index) =>
    if kind entry == "couple" then applyCouple names roots time index flat entry else pure flat
  let rootRanks := Std.HashMap.ofList roots.zipIdx
  let flat ← entries.foldlM (init := flat) fun flat ((entry, authoredEntry), index) =>
    if kind entry == "variable_map" then applyVariableMap names rootRanks time index flat entry authoredEntry
    else pure flat
  -- §6.4: a placeholder no operator_compose expanded names no state.
  for equation in flat.equations do
    if references "_var" equation.lhs || references "_var" equation.rhs then
      throw (unsupported s!"{equation.owner}: the _var placeholder outside an operator_compose")
  let reactionOwners := (components.filter (·.payload.reactionParticipants.isSome)).map (·.owner)
  return (← encode document roots reactionOwners flat, flat.warnings)

/-- Flatten resolved models and reaction systems, retaining ordered declarations,
scoped parameter updates and provenance, with the warnings flattening reports
(`operator_compose_partial_merge`). -/
def flattenReporting (document authored : Json) : Except Failure (Json × List Json) := do
  SubsystemMounts.checkComponentKeys document
  SubsystemMounts.checkDottedDeclarationKeys document
  flattenChecked document authored

def flatten (document authored : Json) : Except Failure Json :=
  (flattenReporting document authored).map Prod.fst

/-- Load a document for flattening: a coupling library on its own is checked
(§10.9) and has nothing to flatten; a document's `coupling_import` entries are
expanded after its mounts resolve (§10.10.3). -/
private def load (file : System.FilePath) : IO (Except Failure (Json × Json)) := do
  let authored ← match ← Rewrite.loadSource file with
    | .error error => return .error error
    | .ok authored => pure authored
  if (get authored "coupling_roles").isSome then
    -- §4.9.1.3 walks a role key before the library's payload is judged.
    return readEntries authored "coupling_roles" >>= SubsystemMounts.checkWalkedKeys "" "coupling_roles" >>=
      fun () => CouplingImports.checkLibrary file.toString authored >>= fun () =>
      .error (invalid "flatten requires a model or reaction system")
  let hasImports := (get authored "coupling").any fun
    | .arr entries => entries.any fun entry => (get entry "type" >>= string?) == some "coupling_import"
    | _ => false
  let resolved ← match ← Rewrite.resolveSource file authored (keepMountedDefinitions := hasImports) with
    | .error error => return .error error
    | .ok resolved => pure resolved
  pure ((← CouplingImports.expand file resolved authored) >>= fun (document, authored, deferred) => do
    return (← Rewrite.appliedProjection document authored deferred, authored))

def main (args : List String) : IO UInt32 := do
  let [file] := args | IO.eprintln "usage: esm-lean flatten <document.esm>"; return 2
  let result : Except Failure (Json × List Json) ← try
      pure ((← load (System.FilePath.mk file)) >>= fun (document, authored) =>
        flattenChecked document authored)
    catch error => pure (.error (invalid error.toString))
  match result with
  | .ok (output, warnings) =>
    for warning in warnings do IO.eprintln (Doc.render (.obj [("warning", warning)]))
    IO.println (Doc.render output); return 0
  | .error error =>
    IO.eprintln (Doc.render (.obj [("code", .str error.code), ("detail", .str error.detail)]))
    return 1

end Adapter.Flatten
