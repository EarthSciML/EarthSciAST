import Adapter.CouplingImports
import Adapter.FlattenReactions
import Adapter.FlattenTendencies
import Adapter.Rewrite
import Esm.Coupling.Compose
import Esm.Coupling.Couple
import Esm.Document.Source.InitMigration
import Esm.Events.Affects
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
    | none | some .null | some (.arr []) => pure ()
    | some (.arr _) => throw (unsupported s!"{scopedName path name} has an array shape")
    | _ => throw (invalid s!"{scopedName path name} has an invalid shape")
    if let some (.arr _) := get declaration "default" then
      throw (unsupported s!"{scopedName path name} has an array default")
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

private def Variable.keys (decls : List Variable) : List String := decls.map (·.name)

private def Variable.mapOf (decls : List Variable) : Json :=
  .obj (decls.map fun var => (var.name, var.declaration))

private abbrev NameMap := String → Except Failure Json

/-- `Esm.Flatten.qualifyName` over the hash indexes of flat names and component paths
(`Esm.Flatten.qualifyNameWith_ofList`), with the refusals outside the namespacing
model. `owner` is the path of the reading component. `_var` is left for operator_compose to expand. -/
private def qualify (components : Std.HashSet (List String)) (names : Std.HashSet String) (time : String)
    (owner : List String) (name : String) : Except Failure Json := do
  if name == "_var" then return .str name
  if let some flat := Esm.Flatten.qualifyNameWith names.contains components.contains time owner name then
    return .str flat
  let code := if name.contains '.' then "unresolved_scoped_ref" else "undefined_variable"
  throw ⟨code, s!"{Esm.Scoping.dotted owner}: {name}"⟩

def opName (node : Json) : Option String := get node "op" >>= string?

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

/-- The equation with a new contribution list and the right-hand side it folds to. -/
private def Equation.withTerms (equation : Equation) (contributions : List Contribution) : Equation :=
  { equation with rhs := foldTerms contributions, contributions }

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
    let terms ← equation.contributions.mapM fun (expr, origins) => return (← side false expr, origins)
    return ({ equation with lhs := ← side true equation.lhs }).withTerms terms
  let lhs ← mapEquationSide f true equation.lhs
  let terms ← equation.contributions.mapM fun (expr, origins) =>
    return (← mapEquationSide f false expr, origins)
  return ({ equation with lhs }).withTerms terms

private def Equation.encode (equation : Equation) : Json :=
  .obj [("lhs", equation.lhs), ("rhs", equation.rhs), ("source_system", .str equation.owner),
    ("contributions", .arr (equation.contributions.map fun (expr, origins) =>
      .obj [("expr", expr), ("origins", .arr origins)]))]

private theorem argument_smaller {fields : Entries} {arg : Json} {args : List Json}
    (found : fields.lookup "args" = some (.arr args)) (member : arg ∈ args) :
    sizeOf arg < sizeOf (Json.obj fields) := by
  obtain ⟨before, after, rfl, _⟩ := List.lookup_eq_some_iff.mp found
  have field := List.sizeOf_lt_of_mem
    (show ("args", Json.arr args) ∈ before ++ ("args", .arr args) :: after by simp)
  have operand := List.sizeOf_lt_of_mem member
  simp only [Json.obj.sizeOf_spec, Json.arr.sizeOf_spec, Prod.mk.sizeOf_spec] at field ⊢
  omega

private def referenceNames : Json → List String
  | .str name => [name]
  | .obj fields => match _found : fields.lookup "args" with
    | some (.arr args) => args.attach.flatMap fun arg => referenceNames arg.val
    | _ => []
  | _ => []
termination_by expr => sizeOf expr
decreasing_by exact argument_smaller _found arg.property

/-- Scalar references are name leaves reached through any operand.
Other fields, including an operator's name and literal metadata, are not operands. -/
inductive ScalarOccurs (name : String) : Json → Prop where
  | ref : ScalarOccurs name (.str name)
  | operand {fields : Entries} {arg : Json} {args : List Json} :
      fields.lookup "args" = some (.arr args) → arg ∈ args →
      ScalarOccurs name arg → ScalarOccurs name (.obj fields)

private theorem mem_referenceNames (name : String) (expr : Json) :
    name ∈ referenceNames expr ↔ ScalarOccurs name expr := by
  cases expr <;> simp only [referenceNames]
  case str s =>
    exact List.mem_singleton.trans ⟨fun h => h ▸ .ref, fun h => by cases h; rfl⟩
  case obj fields =>
    split
    · rename_i args found
      simp only [List.mem_flatMap]
      constructor
      · rintro ⟨arg, _, mem⟩
        have := argument_smaller found arg.property
        exact .operand found arg.property ((mem_referenceNames name arg.val).mp mem)
      · intro h
        cases h with
        | operand found' member occurs =>
          rw [found] at found'
          cases found'
          have := argument_smaller found member
          exact ⟨⟨_, member⟩, List.mem_attach _ _, (mem_referenceNames name _).mpr occurs⟩
    · rename_i missing
      simp only [List.not_mem_nil, false_iff]
      intro h
      cases h with
      | operand found _ _ => exact missing _ found
  all_goals constructor <;> intro h <;> cases h
termination_by sizeOf expr
decreasing_by all_goals assumption

def references (name : String) (expr : Json) : Bool := (referenceNames expr).contains name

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

private def readEquations (paths : Std.HashSet (List String)) (names : Std.HashSet String)
    (coordinates : List String) (time : String) (component : Component) :
    Except Failure (List Equation) := do
  let owner := component.owner
  component.payload.equations.mapM fun equation => do
    let some lhs := get equation "lhs" | throw (invalid s!"{owner}: missing equation lhs")
    let some rhs := get equation "rhs" | throw (invalid s!"{owner}: missing equation rhs")
    Equation.mapNames (qualify paths names time component.path)
      ⟨owner, rootOf owner, lhs, rhs, [(rhs, [.obj [("component", .str owner)]])]⟩ coordinates

private def replaceName (replacements : Entries) (name : String) : Except Failure Json :=
  pure ((replacements.lookup name).getD (.str name))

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
private def qualifyScoped (names : Std.HashSet String) (time site : String) (rename : String → String)
    (name : String) : Except Failure Json := do
  if name == time then return .str name
  -- A spelling an operator_compose merged away reads its survivor (§4.7.1 step 4).
  if names.contains name then return .str (rename name)
  let code := if name.contains '.' then "unresolved_scoped_ref" else "undefined_variable"
  throw ⟨code, s!"{site}: {name}"⟩

private def applyVariableMap (names : Std.HashSet String) (rootRanks ownerRanks : Std.HashMap String Nat)
    (time : String) (index : Nat) (flat : Flat)
    (entry authored : Json) : Except Failure Flat := do
  if (get entry "type" >>= string?) != some "variable_map" || hasContent entry "lifting" then
    throw (unsupported s!"coupling[{index}] is outside scalar variable_map")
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
    let rename := fun name => (flat.merged.lookup name).getD name
    let body ← mapExpr (qualifyScoped names time s!"coupling[{index}].transform" rename) .equation transform
    unless references source body do
      throw ⟨"variable_map_transform_missing_from", s!"coupling[{index}]: {source}"⟩
    let body ← mapExpr (replaceName flat.replacements) .equation body
    let declaration := ["update", "distribution", "default"].foldl remove targetVariable.declaration
    let declaration := set declaration "type" (.str "unknown")
    let decls := flat.decls.map fun var => if var.name == target then { var with declaration } else var
    let equation : Equation := ⟨targetVariable.owner, rootOf targetVariable.owner, .str target, body,
      [(body, [.obj [("coupling", int index)]])]⟩
    let ownerRank := ownerRanks[equation.owner]?.getD ownerRanks.size
    let rootRank := rootRanks[equation.slot]?.getD rootRanks.size
    let (before, after) := flat.equations.span fun old =>
      if old.slot == equation.slot then
        rootOf old.owner == old.slot && ownerRanks[old.owner]?.getD ownerRanks.size ≤ ownerRank
      else rootRanks[old.slot]?.getD rootRanks.size < rootRank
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
  let rule := s!"variable_map({authoredSource} -> {authoredTarget}, transform={transform})"
  let rule := if unscaled then rule else rule ++ s!" [factor={Doc.render factor}]"
  let flat := { flat with couplingRules := flat.couplingRules ++ [(index, rule)] }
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

/-! ### `couple` (esm-spec §10.3, esm-libraries-spec §4.7.2) -/

abbrev Head := String × String × Json

private def Equation.toCouple (equation : Equation) : Esm.Coupling.Couple.Equation Head Contribution :=
  ⟨(equation.owner, equation.slot, equation.lhs), equation.contributions⟩

private def Equation.ofCouple (equation : Esm.Coupling.Couple.Equation Head Contribution) : Equation :=
  let (owner, slot, lhs) := equation.head
  ({ owner, slot, lhs, rhs := .null, contributions := [] } : Equation).withTerms equation.terms

private def definitionTarget (equation : Equation) : Option String :=
  match equation.lhs with
  | .str name => some name
  | lhs => scalarTarget lhs "D"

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
    if implicit then referenceNames lhs ++ equation.terms.flatMap (referenceNames ∘ Prod.fst)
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
or `faq`, and `x` is referenced on the left side or in a contribution of the
right side. -/
theorem coupleOps_implicitMention (decls : Std.HashMap String Variable)
    (equation : Esm.Coupling.Couple.Equation Head Contribution) (x : String) :
    (coupleOps decls).implicitMention equation x = true ↔
      ((∀ name, equation.head.2.2 ≠ .str name) ∧
        (opName equation.head.2.2).getD "" ∉ ["D", "ic", "index", "faq"]) ∧
      (ScalarOccurs x equation.head.2.2 ∨ ∃ t ∈ equation.terms, ScalarOccurs x t.1) := by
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
  let f : NameMap := fun name => pure (.str (names[name]?.getD name))
  let equations ← equations.mapM (Equation.mapNames f)
  let decls ← (decls.filter fun var => !names.contains var.name).mapM (Variable.mapNames f)
  return (decls, equations)

/-- The factor rendered as the coupling-rule metadata spells it (a float). -/
private def renderFactor (factor : Json) : String :=
  match factor with
  | .num (.int z) => s!"{z}.0"
  | other => Doc.render other

open Esm.Coupling.Compose in
private def applyCompose (roots : List String) (index : Nat) (flat : Flat) (entry : Json) :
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
  let dynamic := Std.HashSet.ofList (flat.equations.filterMap fun e => scalarTarget e.lhs "D")
  let odeStates := flat.decls.filter (fun var => rootOf var.owner == a && !var.isParameter &&
    dynamic.contains var.name)
  let mut expanded := #[]
  for equation in flat.equations do
    if equation.slot == b && (referenceNames equation.lhs ++ referenceNames equation.rhs).contains "_var" then
      for state in odeStates do
        expanded := expanded.push (← Equation.mapNames (replaceName [("_var", .str state.name)]) equation)
    else expanded := expanded.push equation
  let equations := expanded.toList
  -- Steps 2-4: the match decisions, on A's and B's equations as they now
  -- stand, then each matched equation of B merges into A's last equation for
  -- its target. `Compose.composeTables` computes both through hash tables and
  -- is `Compose.compose` (`composeTables_eq_compose`), which reads `translate`
  -- only through the plan (`compose_of_plan`).
  let aEquations := equations.filter (·.slot == a)
  let bEquations := equations.filter (·.slot == b)
  let absorb (old equation : Equation) (dep : String) (target : Target Json) :
      Except Failure Equation := do
    let onto ← equation.mapNames (replaceName [(dep, .str target.dep)])
    let terms := match target.factor with
      | some factor =>
        if isInt 1 factor then onto.contributions
        else [(op "*" [factor, foldTerms onto.contributions], unionOrigins onto.contributions [])]
      | none => onto.contributions
    let lhs := if opName equation.lhs == some "D" && opName old.lhs != some "D" then onto.lhs else old.lhs
    return { old with lhs }.withTerms (old.contributions ++ terms)
  let result ← composeTables definitionTarget absorb a b (fun name => previous[name]?.getD name)
    translate aEquations bEquations
  let aMerged := result.a
  let bKept := result.bKept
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
  let observed := Std.HashSet.ofList (equations.filterMap fun equation => string? equation.lhs)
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
  return { flat with decls, equations, merged, warnings, couplingRules }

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
  let observedNames := Std.HashSet.ofList (equations.filterMap fun equation => string? equation.lhs)
  let dynamicNames := equations.filterMap fun equation => scalarTarget equation.lhs "D"
  let observed := unknowns.filter (fun var => observedNames.contains var.name)
  let states := unknowns.filter (fun var => !observedNames.contains var.name)
  let (dynamicSet, duplicateTendencies) := dynamicNames.foldl (init := (({} : Std.HashSet String), []))
    fun (seen, duplicates) name =>
      if seen.contains name then (seen, name :: duplicates) else (seen.insert name, duplicates)
  unless duplicateTendencies.isEmpty do
    throw ⟨"conflicting_derivative", ", ".intercalate (sortedNames duplicateTendencies)⟩
  -- §6.3.1 makes such an unknown an ODE state; CONFORMANCE §5.52 refuses the
  -- second definition, naming the unknown and both equations.
  if let some name := (sortedNames (observedNames.toList.filter dynamicSet.contains)).head? then
    let spell (equation : Equation) := s!"{Doc.render equation.lhs} ~ {Doc.render equation.rhs}"
    let defining := equations.filter fun equation => definitionTarget equation == some name
    throw ⟨"equation_count_mismatch", s!"{name}: " ++ "; ".intercalate (defining.map spell)⟩
  -- §4.9.4 (Q-134): the whole flattened system balances. A reaction-system
  -- species no equation targets is the inert or catalyst case that
  -- esm-libraries-spec §4.6.1 leaves to the backend, so it is not counted.
  let targets := Std.HashSet.ofList (equations.filterMap definitionTarget)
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
    let terms ← equation.contributions.mapM fun (expr, origins) =>
      return (← Tendencies.resolve tendencies expr, origins)
    return equation.withTerms terms
  initial ← initial.mapM fun (name, rhs) => do
    return (name, ← Tendencies.resolve tendencies rhs)
  checkObservedCycles observed equations
  let algebraic := states.filter (fun var => !dynamicSet.contains var.name)
  let brownian := parameters.filter (fun var => (updateRules var.declaration).any
    (fun rule => updateKind rule == some "wiener"))
  let discrete := parameters.filter (fun var => !((updateRules var.declaration).isEmpty) &&
    !((Variable.keys brownian).contains var.name))
  let loaders ← parameters.mapM (loaderFields document)
  let kind := if !brownian.isEmpty then "sde" else if dynamicNames.isEmpty then "nonlinear" else "ode"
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
    ("index_sets", (get document "index_sets").getD (.obj [])), ("template_registry", .obj []),
    ("field_ics", .arr (initial.map fun (name, rhs) => .obj [("target", .str name), ("rhs", rhs)])),
    ("loader_fields", .arr loaders.flatten), ("lifted_shapes", .obj []),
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
  let paths := Std.HashSet.ofList (components.map (·.path))
  let decls ← decls.mapM fun var =>
    Variable.mapNames (qualify paths names time (Esm.Scoping.segments var.owner)) var
  let coordinates := documentCoordinates document time
  let componentEquations ← components.mapM (readEquations paths names coordinates time)
  checkReactionConflicts components componentEquations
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
      throw (unsupported s!"coupling[{index}] is outside scalar operator_compose, couple and variable_map")
  let flat ← entries.foldlM (init := { decls, equations }) fun flat ((entry, _), index) =>
    if kind entry == "operator_compose" then applyCompose roots index flat entry else pure flat
  let flat ← entries.foldlM (init := flat) fun flat ((entry, _), index) =>
    if kind entry == "couple" then applyCouple names roots time index flat entry else pure flat
  let rootRanks := Std.HashMap.ofList roots.zipIdx
  let ownerRanks := Std.HashMap.ofList (components.map (·.owner)).zipIdx
  let flat ← entries.foldlM (init := flat) fun flat ((entry, authoredEntry), index) =>
    if kind entry == "variable_map" then applyVariableMap names rootRanks ownerRanks time index flat entry authoredEntry
    else pure flat
  -- §6.4: a placeholder no operator_compose expanded names no state.
  for equation in flat.equations do
    if (referenceNames equation.lhs ++ referenceNames equation.rhs).contains "_var" then
      throw (unsupported s!"{equation.owner}: the _var placeholder outside an operator_compose")
  let reactionOwners := (components.filter (·.payload.reactionParticipants.isSome)).map (·.owner)
  return (← encode document roots reactionOwners flat, flat.warnings)

/-- Flatten resolved scalar models and reaction systems, retaining ordered declarations,
scoped parameter updates and provenance, with the warnings flattening reports
(`operator_compose_partial_merge`). The scalar subset has no spatial promotion. -/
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
    return (← Rewrite.expandedProjection document authored deferred, authored))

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
