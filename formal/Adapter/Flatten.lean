import Adapter.FlattenReactions
import Adapter.FlattenTendencies
import Adapter.Rewrite
import Esm.Document.Source.InitMigration
import Esm.Flatten.Namespacing

/-! The scalar `FlattenedSystem` projection of esm-libraries-spec §4.7.5.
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

/-- §4.9.1.3 (Q-124) and §4.9.1.6: a key that scoped references walk never
contains `.` and is never empty. -/
private def checkWalkedKeys (path field : String) (keys : List String) : Except Failure Unit := do
  if keys.contains "" then throw ⟨"empty_declaration_key", s!"{path}{field}/"⟩
  if let some key := keys.find? (·.contains '.') then
    throw ⟨"dotted_declaration_key", s!"{path}{field}/{key}"⟩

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

private partial def readComponent (root : Json) (path : String) (reaction : Bool) (node : Json) :
    Except Failure (Esm.Flatten.Tree Json Payload) := do
  for field in ["variables", "species", "parameters", "subsystems"] do
    checkWalkedKeys path s!"/{field}" ((← readEntries node field).map Prod.fst)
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
  let decls ← readEntries model "variables"
  for (name, declaration) in decls do
    match get declaration "type" with
    | some (.str "unknown") | some (.str "parameter") => pure ()
    | _ => throw (invalid s!"{scopedName path name} has no declared variable type")
    match get declaration "shape" with
    | none | some .null | some (.arr []) => pure ()
    | some (.arr _) => throw (unsupported s!"{scopedName path name} has an array shape")
    | _ => throw (invalid s!"{scopedName path name} has an invalid shape")
    if let some (.arr _) := get declaration "default" then
      throw (unsupported s!"{scopedName path name} has an array default")
  let equations ← if reaction then readList model "equations" else modelEquations root path model
  let children ← (← readEntries node "subsystems").mapM fun (name, child) => do
    return (name, ← readComponent root (scopedName path name) ((get child "species").isSome) child)
  return .mk decls ⟨equations, participants⟩ children

private structure Variable where
  name : String
  owner : String
  declaration : Json

private def Variable.isParameter (var : Variable) : Bool :=
  (get var.declaration "type" >>= string?) == some "parameter"

private def Variable.keys (decls : List Variable) : List String := decls.map (·.name)

private def Variable.mapOf (decls : List Variable) : Json :=
  .obj (decls.map fun var => (var.name, var.declaration))

private abbrev NameMap := String → Except Failure Json

/-- `Esm.Flatten.qualifyName`, with the refusals outside the namespacing model.
`components` lists every component's path; `owner` is the reading component's. -/
private def qualify (components : List (List String)) (names : List String) (time : String)
    (owner : List String) (name : String) : Except Failure Json := do
  -- §6.4: the placeholder is declared wherever a state is legal; the
  -- operator_compose and couple forms that give it a meaning are not modelled.
  if name == "_var" && !Esm.Flatten.isTime time name then
    throw (unsupported s!"{Esm.Scoping.dotted owner}: the _var placeholder")
  if let some flat := Esm.Flatten.qualifyName components names time owner name then return .str flat
  let code := if name.contains '.' then "unresolved_scoped_ref" else "undefined_variable"
  throw ⟨code, s!"{Esm.Scoping.dotted owner}: {name}"⟩

private def opName (node : Json) : Option String := get node "op" >>= string?

private def arguments (node : Json) : Option (List Json) :=
  match get node "args" with
  | some (.arr args) => some args
  | _ => none

private def op (name : String) (args : List Json) : Json :=
  .obj [("op", .str name), ("args", .arr args)]

private inductive ExprContext where
  | value | equation | update | initialization
  deriving BEq

/-- A named coupling can replace a read with a scaled variable. Its constant
factor remains outside the pre-update read. -/
private partial def preValue (node : Json) : Json → Json
  | name@(.str _) => set node "args" (.arr [name])
  | value => match arguments value with
    | some args => set value "args" (.arr (args.map (preValue node)))
    | none => value

/-- Map references in scalar value positions. The scalar metadata fields and
unit-bearing literal payloads are outside this walk. -/
private partial def mapExpr (f : NameMap) (context : ExprContext) : Json → Except Failure Json
  | .str name => f name
  | value@(.num _) | value@(.bool _) => pure value
  | value@(.obj _) => do
    let some name := opName value | throw (invalid "expression has no op")
    let some args := arguments value | throw (invalid s!"{name} requires an args array")
    if name == "const" then
      let some (.num _) := get value "value" | throw (unsupported "non-scalar const expression")
      if !args.isEmpty || hasContent value "shape" then
        throw (unsupported "non-scalar const expression")
      return value
    if !(Esm.Document.Notation.coreOpNames.contains name) then throw ⟨"unlowered_operator", name⟩
    -- §11.4.3: an initialization equation may read a starting value anywhere.
    if name == "ic" && context == .initialization then
      let [.str target] := args | throw (unsupported "ic requires a scalar variable")
      let .str renamed ← f target | throw (invalid s!"ic target {target} is not a variable")
      return set value "args" (.arr [.str renamed])
    if ["ic", "enum", "faq", "makearray", "index", "broadcast", "reshape",
        "transpose", "concat", "apply_operator"].contains name ||
        ["dim", "shape", "expr", "filter", "key", "lower", "upper", "values", "bindings"].any
          (hasContent value) then
      throw (unsupported s!"{name} in a scalar value position")
    if name == "Pre" then
      unless context == .update do throw (unsupported "Pre outside a parameter update")
      let [.str operand] := args | throw (invalid "Pre requires a scalar variable")
      return preValue value (← f operand)
    if name == "D" then
      unless (context == .equation || context == .initialization) &&
          Tendencies.isTimeDerivative value do
        throw ⟨"unlowered_operator", "D outside a scalar equation right hand side"⟩
      unless args.length == 1 do throw ⟨"operator_arity", "D requires one operand"⟩
    return set value "args" (.arr (← args.mapM (mapExpr f context)))
  | _ => throw (unsupported "non-scalar expression")

private def scalarTarget (node : Json) (head : String) : Option String :=
  match opName node, arguments node with
  | some name, some [.str var] => if name == head then some var else none
  | _, _ => none

private def mapEquationSide (f : NameMap) (isLhs : Bool) (expr : Json) : Except Failure Json := do
  if opName expr == some "ic" || (isLhs && opName expr == some "D") then
    let head := (opName expr).getD ""
    let some name := scalarTarget expr head | throw (unsupported s!"{head} requires a scalar variable")
    let .str renamed ← f name | throw (invalid s!"{head} target {name} is not a variable")
    if head == "D" && ((get expr "wrt" >>= string?).getD "t") != "t" then
      throw (unsupported "spatial derivative on the left hand side")
    return set expr "args" (.arr [.str renamed])
  mapExpr f (if isLhs then .value else .equation) expr

private structure Equation where
  owner : String
  lhs : Json
  rhs : Json
  origin : Json

/-- The conventional coordinate names of §4.9.1 clause (iii). -/
private def conventionalCoordinates : List String := ["x", "y", "z", "lon", "lat", "lev"]

/-- Every name the document makes a coordinate (§4.9.1 clauses (i) and (ii)):
an `index_sets` key, or the value of a `dim` or `wrt` field anywhere. -/
private partial def axisNames : Json → List String
  | .obj fields => fields.flatMap fun (key, value) =>
      match key, value with
      | "dim", .str name | "wrt", .str name => [name]
      | _, value => axisNames value
  | .arr values => values.flatMap axisNames
  | _ => []

private def documentCoordinates (document : Json) (time : String) : List String :=
  (conventionalCoordinates ++ ((readEntries document "index_sets").toOption.getD []).map Prod.fst ++
    axisNames document).filter (· != time)

/-- §4.9.1 clause (iii) (Q-128, Q-130): in an equation that mentions `ic`, on
either side, an undeclared bare name is a coordinate when it is one of
`coordinates`; any other stays `undefined_variable`. -/
private def coordinateFallback (coordinates : List String) (f : NameMap) : NameMap := fun name =>
  match f name with
  | .error failure =>
    if failure.code == "undefined_variable" && coordinates.contains name then .ok (.str name)
    else .error failure
  | ok => ok

private def Equation.mapNames (f : NameMap) (equation : Equation) (coordinates : List String := []) :
    Except Failure Equation := do
  if mentionsOp "ic" equation.lhs || mentionsOp "ic" equation.rhs then
    let f := coordinateFallback coordinates f
    let side (isLhs : Bool) (expr : Json) : Except Failure Json :=
      if opName expr == some "ic" then mapEquationSide f isLhs expr
      else mapExpr f .initialization expr
    return { equation with lhs := ← side true equation.lhs, rhs := ← side false equation.rhs }
  let lhs ← mapEquationSide f true equation.lhs
  let rhs ← mapEquationSide f false equation.rhs
  return { equation with lhs, rhs }

private def Equation.encode (equation : Equation) : Json :=
  .obj [("lhs", equation.lhs), ("rhs", equation.rhs), ("source_system", .str equation.owner),
    ("contributions", .arr [.obj [("expr", equation.rhs), ("origins", .arr [equation.origin])]])]

private partial def referenceNames (expr : Json) : List String :=
  match expr with
  | .str name => [name]
  | _ => ((arguments expr).getD []).flatMap referenceNames

private def references (name : String) (expr : Json) : Bool := (referenceNames expr).contains name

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
    if let some count := writtenCount then
      unless Esm.Rewrite.sameValue count (int 1) do
        throw ⟨"records_per_sample_invalid", s!"{var.name} has a scalar record shape"⟩
    let cadence := match temporal with | .null => "const" | _ => "discrete"
    let fields := [("name", .str var.name), ("owner", .str var.owner),
      ("source", .str source), ("file_variable", .str fileVariable),
      ("cadence", .str cadence), ("records_per_sample", int 1)]
    return .obj (fields ++ ((get binding "unit_conversion").map ("unit_conversion", ·)).toList)

private def readEquations (paths : List (List String)) (names coordinates : List String) (time : String)
    (component : Component) : Except Failure (List Equation) := do
  let owner := component.owner
  component.payload.equations.mapM fun equation => do
    let some lhs := get equation "lhs" | throw (invalid s!"{owner}: missing equation lhs")
    let some rhs := get equation "rhs" | throw (invalid s!"{owner}: missing equation rhs")
    Equation.mapNames (qualify paths names time component.path)
      ⟨owner, lhs, rhs, .obj [("component", .str owner)]⟩ coordinates

private def replaceName (replacements : Entries) (name : String) : Except Failure Json :=
  pure ((replacements.lookup name).getD (.str name))

private structure Flat where
  decls : List Variable
  equations : List Equation
  replacements : Entries := []
  couplingRules : List String := []

private def insertEquation (owners : List String) (equation : Equation) (equations : List Equation) :
    List Equation :=
  let (before, after) := equations.span (fun old => owners.idxOf old.owner ≤ owners.idxOf equation.owner)
  before ++ (equation :: after)

/-- §10.4 (Q-63): a transform may name the independent variable unscoped; any
other bare name is `undefined_variable`. -/
private def qualifyTransform (names : List String) (time : String) (index : Nat) (name : String) :
    Except Failure Json := do
  if name == time || names.contains name then return .str name
  let code := if name.contains '.' then "unresolved_scoped_ref" else "undefined_variable"
  throw ⟨code, s!"coupling[{index}].transform: {name}"⟩

private def applyVariableMap (names owners : List String) (time : String) (index : Nat) (flat : Flat)
    (entry authored : Json) : Except Failure Flat := do
  if (get entry "type" >>= string?) != some "variable_map" || hasContent entry "lifting" then
    throw (unsupported s!"coupling[{index}] is outside scalar variable_map")
  let some source := get entry "from" >>= string? | throw (invalid s!"coupling[{index}] is missing from")
  let some target := get entry "to" >>= string? | throw (invalid s!"coupling[{index}] is missing to")
  unless names.contains source && names.contains target do
    throw ⟨"unresolved_scoped_ref", s!"coupling[{index}]: {source} -> {target}"⟩
  let some targetVariable := flat.decls.find? (fun var => var.name == target && var.isParameter)
    | throw (unsupported s!"variable_map target {target} is not a live parameter")
  let factor := get entry "factor"
  let transform := (get entry "transform").getD (.str "identity")
  -- A template can expand to a bare scoped reference. The authored object
  -- still denotes an expression transform and authors an observed equation.
  if let some (.obj _) := get authored "transform" then
    if factor.isSome then throw (invalid "an expression transform cannot carry a factor")
    let body ← mapExpr (qualifyTransform names time index) .equation transform
    unless references source body do
      throw ⟨"variable_map_transform_missing_from", s!"coupling[{index}]: {source}"⟩
    let body ← mapExpr (replaceName flat.replacements) .equation body
    let declaration := ["update", "distribution", "default"].foldl remove targetVariable.declaration
    let declaration := set declaration "type" (.str "unknown")
    let decls := flat.decls.map fun var => if var.name == target then { var with declaration } else var
    let equation : Equation := ⟨targetVariable.owner, .str target, body, .obj [("coupling", int index)]⟩
    let equations := insertEquation owners equation flat.equations
    let couplingRules := flat.couplingRules ++ [s!"variable_map({source} -> {target}, transform=expression)"]
    return { flat with decls, equations, couplingRules }
  let .str transform := transform | throw (invalid "variable_map transform is not a name or expression")
  let scaled := ["additive", "multiplicative", "conversion_factor"].contains transform
  unless scaled || ["identity", "param_to_var"].contains transform do
    throw (unsupported s!"variable_map transform {transform}")
  if !scaled && factor.isSome then throw (invalid s!"{transform} cannot carry a factor")
  let factor := factor.getD (int 1)
  let .num _ := factor | throw (invalid "variable_map factor must be numeric")
  let unscaled := Esm.Rewrite.sameValue factor (int 1)
  let rule := s!"variable_map({source} -> {target}, transform={transform})"
  let rule := if unscaled then rule else rule ++ s!" [factor={Doc.render factor}]"
  let flat := { flat with couplingRules := flat.couplingRules ++ [rule] }
  if source == target && unscaled then return flat
  let body ← replaceName flat.replacements source
  if source != target && references target body then
    throw (invalid s!"variable_map forms a cycle at {target}")
  let replacement := if unscaled then body else op "*" [factor, body]
  let f := replaceName [(target, replacement)]
  let equations ← flat.equations.mapM (Equation.mapNames f)
  let decls ← (flat.decls.filter (fun var => source == target || var.name != target)).mapM
    (Variable.mapNames f)
  let replacements ← flat.replacements.mapM fun (name, value) => do
    return (name, ← mapExpr f .value value)
  let replacements := if source == target then replacements else replacements ++ [(target, replacement)]
  return { flat with decls, equations, replacements }

private def definitionTarget (equation : Equation) : Option String :=
  match equation.lhs with
  | .str name => some name
  | lhs => scalarTarget lhs "D"

private def sortedNames (names : List String) : List String :=
  names.eraseDups.mergeSort (fun a b => decide (a ≤ b))

private def checkReactionConflicts (components : List Component) (equations : List (List Equation)) :
    Except Failure Unit := do
  let participants := components.flatMap (fun component =>
    component.payload.reactionParticipants.getD [])
  let conflicts := (components.zip equations).flatMap fun (component, equations) =>
    if component.payload.reactionParticipants.isSome then []
    else (equations.filterMap fun equation => scalarTarget equation.lhs "D").filter participants.contains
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

private def checkObservedCycles (observed : List Variable) (equations : List Equation) :
    Except Failure Unit := do
  let owners : Std.HashMap String String := observed.foldl (fun map var => map.insert var.name var.owner) {}
  let mut graph : Std.HashMap String (List String) := {}
  for equation in equations do
    if let .str name := equation.lhs then
      let deps := (referenceNames equation.rhs).filter owners.contains
      graph := graph.insert name (sortedNames (graph[name]?.getD [] ++ deps))
  let roots := sortedNames (Variable.keys observed)
  let _ ← (roots.forM (visitObserved graph owners [])).run {}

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
      if mentionsOp "ic" equation.rhs then initialization := initialization ++ [equation]
      else initial := initial ++ [(state, equation.rhs)]
    | none, some state =>
      if mentionsOp "ic" equation.lhs then initialization := initialization ++ [equation]
      else initial := initial ++ [(state, equation.lhs)]
    | _, _ =>
      if mentionsOp "ic" equation.lhs || mentionsOp "ic" equation.rhs then
        initialization := initialization ++ [equation]
      else equations := equations ++ [equation]
  let parameters := flat.decls.filter Variable.isParameter
  let unknowns := flat.decls.filter (fun var => !var.isParameter)
  for equation in equations do
    if let some name := definitionTarget equation then
      unless (Variable.keys unknowns).contains name do throw ⟨"equation_defines_parameter", name⟩
  let observedNames := equations.filterMap fun equation => string? equation.lhs
  let dynamicNames := equations.filterMap fun equation => scalarTarget equation.lhs "D"
  let observed := unknowns.filter (fun var => observedNames.contains var.name)
  let states := unknowns.filter (fun var => !observedNames.contains var.name)
  let (_, duplicateTendencies) := dynamicNames.foldl (init := (({} : Std.HashSet String), []))
    fun (seen, duplicates) name =>
      if seen.contains name then (seen, name :: duplicates) else (seen.insert name, duplicates)
  unless duplicateTendencies.isEmpty do
    throw ⟨"conflicting_derivative", ", ".intercalate (sortedNames duplicateTendencies)⟩
  -- §6.3.1 makes such an unknown an ODE state; CONFORMANCE §5.52 refuses the
  -- second definition, naming the unknown and both equations.
  if let some name := (sortedNames (observedNames.filter dynamicNames.contains)).head? then
    let spell (equation : Equation) := s!"{Doc.render equation.lhs} ~ {Doc.render equation.rhs}"
    let defining := equations.filter fun equation => definitionTarget equation == some name
    throw ⟨"equation_count_mismatch", s!"{name}: " ++ "; ".intercalate (defining.map spell)⟩
  -- §4.9.4 (Q-134): the whole flattened system balances. A reaction-system
  -- species no equation targets is the inert or catalyst case that
  -- esm-libraries-spec §4.6.1 leaves to the backend, so it is not counted.
  let targets := equations.filterMap definitionTarget
  let counted := unknowns.filter fun var => !reactionOwners.contains var.owner || targets.contains var.name
  if counted.length != equations.length then
    let missing := sortedNames ((Variable.keys counted).filter (!targets.contains ·))
    let named := if missing.isEmpty then "" else s!"; missing equations for {", ".intercalate missing}"
    throw ⟨"equation_count_mismatch",
      s!"Number of equations ({equations.length}) does not match number of unknowns ({counted.length}){named}"⟩
  if (initial.map Prod.fst).eraseDups.length != initial.length then
    throw ⟨"conflicting_derivative", "multiple initial conditions for the same state"⟩
  for (name, _) in initial do
    unless (Variable.keys states).contains name do
      throw (unsupported s!"initial condition on {name} is not explicit")
  let tendencies : Tendencies.System := {
    tendencies := equations.filterMap fun equation =>
      (scalarTarget equation.lhs "D").map (·, equation.rhs)
    definitions := equations.filterMap fun equation => (string? equation.lhs).map (·, equation.rhs)
    parameters := (Variable.keys parameters).foldl Std.HashSet.insert {}
  }
  equations ← equations.mapM fun equation => do
    return { equation with rhs := ← Tendencies.resolve tendencies equation.rhs }
  initial ← initial.mapM fun (name, rhs) => do
    return (name, ← Tendencies.resolve tendencies rhs)
  checkObservedCycles observed equations
  let algebraic := states.filter (fun var => !dynamicNames.contains var.name)
  let brownian := parameters.filter (fun var => (updateRules var.declaration).any
    (fun rule => updateKind rule == some "wiener"))
  let discrete := parameters.filter (fun var => !((updateRules var.declaration).isEmpty) &&
    !((Variable.keys brownian).contains var.name))
  let loaders ← parameters.mapM (loaderFields document)
  let kind := if !brownian.isEmpty then "sde" else if dynamicNames.isEmpty then "nonlinear" else "ode"
  let metadata := Json.obj [("source_systems", .arr (roots.map Json.str)),
    ("coupling_rules", .arr (flat.couplingRules.map Json.str)), ("operator_applies", .arr []),
    ("callbacks", .arr []), ("merged_variable_renames", .obj [])]
  return .obj [("independent_variables", .arr [.str "t"]), ("state_variables", Variable.mapOf states),
    ("parameters", Variable.mapOf parameters), ("observed_variables", Variable.mapOf observed),
    ("algebraic_variables", Variable.mapOf algebraic), ("brownian_parameters", Variable.mapOf brownian),
    ("discrete_parameters", Variable.mapOf discrete), ("equations", .arr (equations.map Equation.encode)),
    ("continuous_events", .arr []), ("discrete_events", .arr []),
    ("domain", (get document "domain").getD .null), ("metadata", metadata),
    ("index_sets", (get document "index_sets").getD (.obj [])), ("template_registry", .obj []),
    ("field_ics", .arr (initial.map fun (name, rhs) => .obj [("target", .str name), ("rhs", rhs)])),
    ("loader_fields", .arr loaders.flatten), ("lifted_shapes", .obj []),
    ("initialization_equations", .arr (initialization.map Equation.encode)),
    ("system_kind", .str kind)]

/-- Flatten resolved scalar models and reaction systems, retaining ordered declarations,
scoped parameter updates and provenance. The scalar subset has no spatial promotion. -/
def flatten (document authored : Json) : Except Failure Json := do
  let models ← readEntries document "models"
  let reactions ← readEntries document "reaction_systems"
  checkWalkedKeys "" "/models" (models.map Prod.fst)
  checkWalkedKeys "" "/reaction_systems" (reactions.map Prod.fst)
  checkWalkedKeys "" "/coupling_roles" ((← readEntries document "coupling_roles").map Prod.fst)
  SubsystemMounts.checkComponentKeys document
  let roots := (models ++ reactions).map Prod.fst
  if roots.isEmpty then throw (invalid "flatten requires a model or reaction system")
  let modelTrees ← models.mapM fun (name, node) => return (name, ← readComponent document name false node)
  let reactionTrees ← reactions.mapM fun (name, node) => return (name, ← readComponent document name true node)
  let components : List Component := Esm.Flatten.components (modelTrees ++ reactionTrees)
  let qualified := Esm.Flatten.qualifiedDecls components
  let decls : List Variable := qualified.map fun (name, owner, declaration) =>
    ⟨name, owner, declaration⟩
  let names := Esm.Flatten.qualifiedNames components
  if names.eraseDups.length != names.length then throw (invalid "duplicate qualified variable name")
  let time := (Doc.docIndependentVariable document).getD "t"
  -- §4.9.1.1: no declaration at any depth spells the independent variable or `_var`.
  for component in components do
    for (name, _) in component.decls do
      if name == time || name == "_var" then
        throw ⟨"reserved_variable_name", scopedName component.owner name⟩
  let paths := components.map (·.path)
  let decls ← decls.mapM fun var =>
    Variable.mapNames (qualify paths names time (Esm.Scoping.segments var.owner)) var
  let coordinates := documentCoordinates document time
  let componentEquations ← components.mapM (readEquations paths names coordinates time)
  checkReactionConflicts components componentEquations
  let equations := componentEquations.flatten
  let parameterNames := Variable.keys (decls.filter Variable.isParameter)
  for equation in equations do
    if (definitionTarget equation).any parameterNames.contains then
      throw ⟨"equation_defines_parameter", (definitionTarget equation).getD ""⟩
  let owners := components.map (·.owner)
  let coupling ← readList document "coupling"
  let authoredCoupling ← readList authored "coupling"
  if coupling.length != authoredCoupling.length then throw (unsupported "expanded coupling library")
  let flat ← (coupling.zip authoredCoupling).zipIdx.foldlM (init := ⟨decls, equations, [], []⟩)
    fun flat ((entry, authoredEntry), index) =>
      applyVariableMap names owners time index flat entry authoredEntry
  let reactionOwners := (components.filter (·.payload.reactionParticipants.isSome)).map (·.owner)
  encode document roots reactionOwners flat

def main (args : List String) : IO UInt32 := do
  let [file] := args | IO.eprintln "usage: esm-lean flatten <document.esm>"; return 2
  let result : Except Failure Json ← try
      pure ((← Rewrite.loadExpanded (System.FilePath.mk file)) >>= fun (document, authored) =>
        flatten document authored)
    catch error => pure (.error (invalid error.toString))
  match result with
  | .ok output => IO.println (Doc.render output); return 0
  | .error error =>
    IO.eprintln (Doc.render (.obj [("code", .str error.code), ("detail", .str error.detail)]))
    return 1

end Adapter.Flatten
