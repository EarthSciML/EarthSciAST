import Adapter.OrderedJson
import Adapter.CouplingRewrite
import Adapter.LibraryEnums
import Esm.Rewrite.BodyGraph
import Adapter.SubsystemMounts
import Esm.Rewrite.Definitions
import Esm.Rewrite.Match

/-! Reference-preserving and expanded rewrite views of components and documents. -/

namespace Adapter.Rewrite

open Esm.Document Esm.Rewrite

private abbrev Failure := Imports.Failure

local instance : Inhabited Failure := ⟨⟨"", ""⟩⟩

private def field (j : Json) (name : String) : Option Json :=
  match j with
  | .obj fields => fields.lookup name
  | _ => none

private def fields (j : Json) : List (String × Json) :=
  match j with
  | .obj items => items
  | _ => []

private def strings : Json → Option (List String)
  | .arr values => values.mapM fun | .str s => some s | _ => none
  | _ => none

private def badDefinition (name message : String) : Failure :=
  ⟨"operator_invalid_definition", s!"{name}: {message}"⟩

private def readRule (name : String) (definition : Json) : Except Failure Rule := do
  let some params := (field definition "params").bind strings
    | throw (badDefinition name "expected an ordered array of params")
  if !decide params.Nodup || params.any String.isEmpty then
    throw (badDefinition name "params must be distinct and non-empty")
  let some body := field definition "body" | throw (badDefinition name "missing body")
  let priority ← match field definition "priority" with
    | none => pure 0
    | some (.num (.int p)) => pure p
    | _ => throw (badDefinition name "priority must be an integer")
  let defines ← match field definition "defines" with
    | none => pure none
    | some (.str op) => pure (some op)
    | _ => throw (badDefinition name "defines must be a string")
  let referenceOnly ← match field definition "reference_only" with
    | none => pure false
    | some (.bool value) => pure value
    | _ => throw (badDefinition name "reference_only must be boolean")
  let pattern := field definition "match"
  let constraints := field definition "where"
  let (mounts, distance) := SubsystemMounts.ownerDistance definition
  return { name, params, body, priority, defines, referenceOnly, pattern, constraints, mounts, distance }

private def readRules (document component : Json) : Except Failure (List Rule) := do
  let indexSets := (fields ((field document "index_sets").getD .null) ++
    fields ((field component "index_sets").getD .null)).map Prod.fst
  let registry := (field component "operators").getD (.obj [])
  let .obj definitions := registry | throw (badDefinition "operators" "expected an object")
  definitions.mapM fun (name, definition) => do
    let rule ← readRule name definition
    (validateRule indexSets rule).mapError fun code => ⟨code, name⟩
    return rule

private abbrev Values := List (String × Json)

private structure Arguments where
  -- Only the explicit view substitutes these trees into the definition body.
  expanded : Values := []
  -- A reference stays opaque even when its explicit expansion is a bare variable.
  instanceArgs : InstanceEnv := []
  -- The parameters bound to an expression node, by the use or by the uses around it.
  -- Each with what the node is, for a message.
  nodes : List (String × String) := []
  deriving Inhabited

private structure Scope where
  rules : List Rule
  arities : DefinitionArities
  shapes : ShapeEnv
  /-- The variables, species and parameters of the component. -/
  declared : List String := []
  independent : String
  enums : Json
  rewriteMatches : Bool := true
  /-- The expressions are a coupling library's, which must arrive lowered (§10.9). -/
  libraryPayload : Bool := false
  /-- How many mounts lie between the component being lowered and the file the
  expression in hand was written in. -/
  mounts : Nat := 0
  /-- Bodies are read as they are written, with no rule and no enum applied. -/
  asWritten : Bool := false
  deriving Inhabited

private def Scope.withRules (scope : Scope) (rules : List Rule) : Except Failure Scope := do
  let arities ← (buildDefinitionArities rules).mapError fun error => ⟨error.code, error.detail⟩
  return { scope with rules, arities }

/-- The scope that reads the body of `rule`: every definition around the use
(§9.6.3), except those of a mounted component the owner lies outside of. They
were applied in that component's own file (§4.7). -/
private def Scope.within (scope : Scope) (rule : Rule) : Except Failure Scope :=
  if rule.mounts == 0 then .ok scope
  else return { ← scope.withRules (scope.rules.filter fun other => other.mounts ≥ rule.mounts) with
    mounts := rule.mounts }

private def referenceNameField (items : Values) (key : String) : Bool :=
  match items.lookup "op" with
  | some (.str "apply_operator") => key == "name"
  | _ => false

private partial def substitute (values : Values) : Json → Json
  | .str name => (values.lookup name).getD (.str name)
  | .arr items => .arr (items.map (substitute values))
  | .obj items => .obj (items.map fun (k, v) =>
      (k, if referenceNameField items k then v else
        match k, v with
        | "bindings", .obj bs | "ranges", .obj bs =>
          .obj (bs.map fun (p, arg) => (p, substitute values arg))
        | _, _ => substitute values v))
  | leaf => leaf

private def bindingLiteral (arguments : Arguments) : Json → Option Json
  | value@(.str name) =>
    match arguments.instanceArgs.lookup name with
    | some arg => arg.literal
    | none => some value
  | value@(.num _) | value@(.bool _) => some value
  | _ => none

private def bindingShape (scope : Scope) (arguments : Arguments) (shadowed : List String) :
    Json → Option (List String)
  | .str name =>
    if shadowed.contains name || name.contains '.' then none
    else match arguments.instanceArgs.lookup name with
      | some arg => arg.shape
      | none => scope.shapes.lookup name
  | _ => none

private def Arguments.params (arguments : Arguments) : List String :=
  arguments.instanceArgs.map Prod.fst

/-- The key columns and envelope factors one `join` clause names. -/
private def joinNames (clause : Json) : List String :=
  let names := fun value => ((value.bind strings).getD [])
  let columns := match field clause "on" with
    | some (.arr pairs) => pairs.flatMap fun pair => names (some pair)
    | _ => []
  let overlap := (field clause "overlap").getD .null
  columns ++ names (field overlap "src_env") ++ names (field overlap "tgt_env")

/-- What a node reads: its operands, the bounds of its dense ranges, the names in
its `join` clauses and the binding values of a reference. -/
private def readOperands (entries : Values) : List Json :=
  entries.flatMap fun (key, value) => match key, value with
    | "args", .arr items | "values", .arr items => items
    | "bindings", .obj items => items.map (·.2)
    | "ranges", .obj items => items.flatMap fun
      | (_, .arr bounds) => bounds
      | _ => []
    | "join", .arr clauses => (clauses.flatMap joinNames).map .str
    | _, _ => if ["expr", "filter", "key", "lower", "upper", "values"].contains key then [value] else []

/-- The names an expression reads and does not bind itself. A binding value of a
nested reference is a read. -/
private partial def freeNames : Json → List String
  | .str name => [name]
  | tree@(.obj entries) =>
    if (field tree "op").isNone then [] else
      let bound := loopNames entries
      ((readOperands entries).flatMap freeNames).filter (!bound.contains ·)
  | _ => []

/-- Refuse a use of `rule` when a symbol of `loops`, those bound around the use,
is a declared variable that `body` spells (§9.6.3 constraint 5). -/
private def checkCapturedNames (scope : Scope) (loops : List String) (rule : Rule) (body : Json) :
    Except Failure Unit := do
  let captured := loops.filter scope.declared.contains
  if captured.isEmpty then return
  if let some name := (freeNames body).find? fun name => captured.contains name && !rule.params.contains name then
    throw ⟨"operator_free_name_captured",
      s!"the body of definition '{rule.name}' reads the variable '{name}', and a loop over '{name}' is around the call"⟩

/-- The names in the scalar fields of a tree and the arguments of its enum nodes:
every string but an operand, a bound of a dense range and an op. -/
private partial def fieldNames : Json → List String
  | .arr items => items.flatMap fieldNames
  | .obj entries => entries.flatMap fun (key, value) =>
      let isEnum := entries.lookup "op" matches some (.str "enum")
      if key == "op" || referenceNameField entries key then [] else
      match key, value with
      | "attrs", .obj attrs => attrs.flatMap (texts ·.2)
      | "ranges", .obj ranges => ranges.flatMap fun (_, range) =>
          match range with
          | .arr _ => fieldNames range
          | _ => fieldNames range ++ texts range
      | "bindings", .obj bindings => bindings.flatMap (fieldNames ·.2)
      | _, _ => fieldNames value ++
          if ["args", "values", "expr", "filter", "key", "lower", "upper"].contains key &&
              !(key == "args" && isEnum) then [] else texts value
  | _ => []
where
  /-- The strings of `value` that no object inside it holds. -/
  texts : Json → List String
    | .str name => [name]
    | .arr items => items.flatMap texts
    | _ => []

private def isReference (tree : Json) : Bool :=
  field tree "op" matches some (.str "apply_operator")

/-- In an authored body any matching definition might win. A parameter body
yields its captured operand, which must itself be able to give a leaf. -/
private partial def Scope.couldBeLeaf (scope : Scope) (arguments : Arguments)
    (shadowed : List String) (node : Json) : Bool :=
  match node with
  | .obj _ =>
    !isReference node && scope.rules.any fun rule =>
      let matchesRule := eligibleWithTime scope.independent scope.shapes arguments.instanceArgs
      match matchesRule shadowed { rule with constraints := none } node with
      | none => false
      | some bindings =>
        match rule.body with
        | .str name => (bindings.lookup name).all fun arg =>
            scope.couldBeLeaf arguments shadowed arg.value
        | .num _ | .bool _ => true
        | _ => false
  | .arr _ => false
  | _ => true

private def Scope.nodeText? (scope : Scope) (arguments : Arguments) (shadowed : List String)
    (node : Json) : Option String := Id.run do
  let text key := ((field node key).bind Imports.string?).getD ""
  if isReference node then return some s!"a call of '{text "name"}'"
  if scope.asWritten && scope.couldBeLeaf arguments shadowed node then return none
  return some s!"an expression ('{text "op"}')"

/-- Refuse a use of `rule` that binds a call or another expression node to a
parameter which `body` spells in a scalar field (§9.6.3 constraint 5). A parameter
that `body` passes on is bound to a node in that use too (`Arguments.nodes`). -/
private def checkFieldArguments (arguments : Arguments) (rule : Rule) (body : Json) :
    Except Failure Unit := do
  if arguments.nodes.isEmpty then return
  if let some (param, node) := (fieldNames body).findSome? fun name => arguments.nodes.find? (·.1 == name) then
    throw ⟨"operator_field_bound_to_call",
      s!"{node} is bound to the parameter '{param}' of definition '{rule.name}', which fills a scalar field"⟩

/-- The symbols of `loops`, bound by nodes of a body, as they read where the body
is used: a parameter names the loop its argument spells. -/
private def Arguments.loops (arguments : Arguments) (loops : List String) : List String :=
  loops.map fun symbol => match (arguments.instanceArgs.lookup symbol).bind (·.literal) with
    | some (.str name) => name
    | _ => symbol

/-- The definition whose body reads a parameter inside a loop, and the parameter. -/
private abbrev ArgumentOrigin := String × String

/-- A loop around a read. -/
private structure Loop where
  name : String
  /-- The parameter that names it, of the definition whose body holds the
  expression; `none` for a loop that body names itself. -/
  namedBy : Option String := none
  /-- The parameter that brought the read into it; `none` for a loop of the
  expression. -/
  origin : Option ArgumentOrigin := none
  deriving Inhabited

/-- A name the expansion of an expression reads. -/
private structure Read where
  name : String
  /-- It is a parameter of the definition whose body holds the expression. -/
  isParam : Bool
  /-- The loops around it in the expression and in the bodies it is passed to. -/
  loops : List Loop
  /-- Loops surrounding every occurrence of this read. -/
  always : List String := []
  /-- A body supplied this name, so the caller cannot pass it as an index. -/
  hidden : Bool := false
  deriving Inhabited

/-- What the expansion of an expression reads, and the names that calls in it
pass into a loop of the same name (§9.6.3 constraint 5, "Captured arguments"). -/
private structure Landing where
  reads : List Read := []
  captured : List (String × ArgumentOrigin) := []
  deriving Inhabited

/-- The first loop of each name and namer. -/
private def distinctLoops (loops : List Loop) : List Loop :=
  loops.foldl (init := []) fun kept loop =>
    if kept.any fun other => other.name == loop.name && other.namedBy == loop.namedBy then kept
    else kept ++ [loop]

/-- Keep the first origin for each name, even through repeated calls in a DAG. -/
private def mergeCaptures (hits : List (String × ArgumentOrigin)) : List (String × ArgumentOrigin) :=
  hits.foldl (init := []) fun kept hit =>
    if kept.any (·.1 == hit.1) then kept else kept ++ [hit]

/-- Union the possible loops and intersect the guaranteed ones across reads. -/
private def mergeReads (reads : List Read) : List Read :=
  reads.foldl (init := []) fun merged read =>
    let same (other : Read) := other.name == read.name && other.isParam == read.isParam && other.hidden == read.hidden
    if merged.any same then merged.map fun other =>
      if same other then { other with
        loops := distinctLoops (other.loops ++ read.loops)
        always := other.always.filter read.always.contains } else other
    else merged ++ [read]

/-- The `Landing` of `tree`, from the bottom up. `callee` gives the definition a
reference inside the loops `shadowed` names, and the `Landing` of its body.
`written` holds for an expression of a component, where each call is judged,
also one in an argument that the called body does not read. `indices` holds the
names that a call around `tree` gives to a loop that `tree` is passed into. -/
private partial def landing (arguments : Arguments) (written : Bool)
    (callee : Json → List String → Option (Rule × Landing)) (shadowed indices : List String) : Json → Landing
  | .str name => if indices.contains name then {} else
    { reads := [{ name, isParam := (arguments.instanceArgs.lookup name).isSome, loops := [] }] }
  | tree@(.obj entries) =>
    if isReference tree then
      match callee tree shadowed with
      | none => {}
      | some (rule, body) =>
      let bindings := fields ((field tree "bindings").getD .null)
      let spelled (param : String) := (bindings.lookup param).bind Imports.string?
      let given := bindings.map fun (param, value) =>
        let reads := body.reads.filter fun (read : Read) => read.isParam && read.name == param
        let loops := reads.flatMap Read.loops
        let own := (loops.filter fun (loop : Loop) => loop.namedBy.isNone).map Loop.name
        -- A loop that the call names itself: its index may be passed into it.
        let named := loops.filterMap fun (loop : Loop) =>
          if own.contains loop.name || !reads.all (·.always.contains loop.name) then none
          else loop.namedBy.bind spelled
        (param, landing arguments written callee shadowed (named ++ indices) value)
      let isRead param := body.reads.any fun read => read.isParam && read.name == param
      let passed : List Read := body.reads.flatMap fun read =>
        if !read.isParam then [{ read with loops := [], always := [], hidden := true }] else
          let isOwn name := (arguments.instanceArgs.lookup name).isSome
          let into := read.loops.map fun loop =>
            { loop with
              namedBy := (loop.namedBy.bind spelled).filter isOwn
              origin := some (loop.origin.getD (rule.name, read.name)) }
          ((given.lookup read.name).getD {}).reads.map fun (inner : Read) =>
            -- A mixed read survives outside the loop the call itself names.
            let visible := if inner.hidden then into else
              (read.loops.zip into).filterMap fun (loop, mapped) =>
                if loop.namedBy.bind spelled == some inner.name then none else some mapped
            ({ inner with loops := distinctLoops (inner.loops ++ visible)
                          always := (inner.always ++ read.always).eraseDups } : Read)
      let captured := passed.filterMap fun read =>
        if read.isParam then none else
          (read.loops.findSome? fun loop => if loop.name == read.name then loop.origin else none).map (read.name, ·)
      let inside := (given.filter fun (param, _) => written || isRead param).flatMap (·.2.captured)
      ⟨mergeReads passed, mergeCaptures (body.captured ++ inside ++ captured)⟩
    else match field tree "op" with
      -- The arguments of an `enum` name it and a member.
      | none | some (.str "enum") => {}
      | some _ =>
        let symbols := loopNames entries arguments.params
        let inner := (readOperands entries).map (landing arguments written callee (symbols ++ shadowed) indices)
        -- A `ranges` key is no substitution site (§9.6.1).
        let keys := (fields ((field tree "ranges").getD .null)).map fun (name, _) => ({ name } : Loop)
        let named := (symbols.zip (arguments.loops symbols)).map fun (symbol, name) =>
          ({ name, namedBy := if (arguments.instanceArgs.lookup symbol).isSome then some symbol else none } : Loop)
        let loops := distinctLoops (keys ++ named)
        let isLoop name := loops.any (·.name == name)
        let isIndex (read : Read) := if read.isParam then symbols.contains read.name else isLoop read.name
        let reads := (inner.flatMap (·.reads)).filter (!isIndex ·)
        ⟨mergeReads (reads.map fun read =>
            { read with loops := distinctLoops (read.loops ++ loops)
                        always := (read.always ++ loops.map Loop.name).eraseDups }),
          mergeCaptures ((inner.flatMap (·.captured)).filter fun (name, _) => !isLoop name)⟩
  | _ => {}

/-- `checkCapturedNames` for the rules whose body is just a variable name. A
firing writes that name, not a reference, so `tree` is rewritten once more with
bodies that leave a reference. -/
private partial def checkNamedBodies (scope : Scope) (arguments : Arguments) (shadowed around : List String)
    (tree : Json) (depth : Nat) : Except Failure Unit := do
  let isNamed (rule : Rule) := match rule.body with
    | .str name => scope.declared.contains name && !rule.params.contains name
    | _ => false
  if !scope.rules.any isNamed then return
  let rules := scope.rules.map fun rule => if isNamed rule then { rule with body := .arr [rule.body] } else rule
  let .ok lowered := rewriteTrackedAt ⟨arguments.params, shadowed⟩ rules
      (eligibleWithTime scope.independent scope.shapes arguments.instanceArgs) tree depth
    | return
  visit isNamed shadowed lowered.tree
where
  visit (isNamed : Rule → Bool) (shadowed : List String) : Json → Except Failure Unit
    | .arr items => items.forM (visit isNamed shadowed)
    | .obj entries => do
      if let (some (.str "apply_operator"), some (.str name)) := (entries.lookup "op", entries.lookup "name") then
        if let some rule := scope.rules.find? fun rule => rule.name == name && isNamed rule then
          checkCapturedNames scope (arguments.loops shadowed ++ around) rule rule.body
      let shadowed := loopNames entries arguments.params ++ shadowed
      entries.forM fun (_, value) => visit isNamed shadowed value
    | _ => pure ()

/-- `tree` rewritten to its fixpoint, with the symbols `shadowed` bound around it,
and `around` around the use of the body it is. -/
private def lowerTree (scope : Scope) (arguments : Arguments) (shadowed around : List String)
    (tree : Json) (depth : Nat) (owner : String) : Except Failure RewriteResult := do
  unless scope.rewriteMatches do return ⟨tree, [], 0⟩
  let lowered ← (rewriteTrackedAt ⟨arguments.params, shadowed⟩ scope.rules
    (eligibleWithTime scope.independent scope.shapes arguments.instanceArgs) tree depth)
    |>.mapError fun error => ⟨"rewrite_rule_nonterminating", s!"{owner}: {error.rule} at {error.path}"⟩
  checkNamedBodies scope arguments shadowed around tree depth
  (checkCallArities scope.arities lowered.tree).mapError fun error => ⟨error.code, error.detail⟩
  return lowered

private def readBindings (rule : Rule) (refer : Json) : Except Failure Values := do
  let some (.obj bindings) := field refer "bindings"
    | throw ⟨"operator_bindings_mismatch", rule.name⟩
  unless bindings.length == rule.params.length do throw ⟨"operator_bindings_mismatch", rule.name⟩
  rule.params.mapM fun param =>
    match bindings.lookup param with
    | some value => pure (param, value)
    | none => throw ⟨"operator_bindings_mismatch", s!"{rule.name}: missing {param}"⟩

private partial def references : Json → List Json
  | .arr values => values.flatMap references
  | j@(.obj items) =>
    let nested := items.flatMap fun (k, value) =>
      if k == "attrs" || referenceNameField items k then [] else references value
    match items.lookup "op" with
    | some (.str "apply_operator") => j :: nested
    | _ => nested
  | _ => []

/-- Check a reference written in a file `mounts` mounts away. It names a
definition of that file (§4.7). -/
private def validateReference (scope : Scope) (mounts : Nat) (ref : Json) : Except Failure String := do
  let some (.str name) := field ref "name" | throw ⟨"operator_unknown_definition", "missing name"⟩
  let some rule := scope.rules.find? (fun rule =>
      rule.name == name && rule.pattern.isNone && rule.mounts == mounts)
    | throw ⟨"operator_unknown_definition", name⟩
  let some (.arr []) := field ref "args" | throw ⟨"operator_bindings_mismatch", name⟩
  let _ ← readBindings rule ref
  return name

private def validateRegistry (scope : Scope) : Except Failure Unit := do
  let graph ← scope.rules.mapM fun rule => do
    let names ← (references rule.body).mapM (validateReference scope rule.mounts)
    return (rule.name, names)
  (BodyGraph.checkGraph graph).mapError fun (code, detail) => ⟨code, detail⟩

private def pathText (path : List String) : String := "/" ++ "/".intercalate path

private structure InstanceKey where
  definition : String
  context : String
  deriving BEq, Hashable

private structure VisitKey where
  instanceKey : InstanceKey
  bindings : String
  depth : Nat
  remaining : Nat
  /-- The variables whose names loops around the use bind. -/
  loops : List String
  /-- The parameters bound to an expression node. -/
  nodes : List (String × String)
  deriving BEq, Hashable

private inductive Projection where
  | roots | expanded | applied | emitted
  deriving BEq

private abbrev ReferenceTargets := List (List String × InstanceKey)

private structure TreeView where
  tree : Json
  targets : ReferenceTargets := []
  deriving Inhabited

private def instanceKey (name : String) (instances : InstanceEnv) : InstanceKey :=
  let context := instances.map fun (param, arg) =>
    (param, Json.arr [arg.literal.getD .null,
      (arg.shape.map (fun axes => Json.arr (axes.map Json.str))).getD .null])
  ⟨name, Doc.render (.obj context)⟩

private structure ExpansionState where
  active : List InstanceKey := []
  completed : Std.HashSet VisitKey := {}
  instances : Std.HashMap InstanceKey TreeView := {}
  instanceOrder : List InstanceKey := []
  /-- What the body of each instance reads. -/
  landings : Std.HashMap InstanceKey Landing := {}

private abbrev Expansion := StateT ExpansionState (Except Failure)

private def putField (items : Values) (key : String) (value : Json) : Values :=
  if (items.lookup key).isSome then items.map fun (k, v) => (k, if k == key then value else v)
  else items ++ [(key, value)]

/-- The field the applied view adds to an expansion's root: `read`, the arguments
its body reads in value positions, and `unread`, those it never reads. Either may be
empty: the field also says that the node is an application's expansion. It is not
part of the document format, and `Adapter.Flatten` removes it. -/
def applicationField : String := "$application"

/-- The operator the applied view puts around an expansion that is a bare name,
which has no field of its own. It denotes its operand, and `Adapter.Flatten`
removes it. -/
def appliedNameOp : String := "$applied_name"

/-- The arguments an expansion's root records under `key`. -/
def applicationArguments (tree : Json) (key : String) : List Json :=
  match (field tree applicationField).bind (field · key) with
  | some (.arr arguments) => arguments
  | _ => []

/-- The bare name an `appliedNameOp` node denotes; any other expression as it is. -/
def appliedName (tree : Json) : Json :=
  match (field tree "op").bind Imports.string?, field tree "args" with
  | some name, some (.arr [operand]) => if name == appliedNameOp then operand else tree
  | _, _ => tree

/-- The operand `index` of `op` with the mark of a bare name removed where it is
in an array position (§9.6.11). -/
private def arrayOperand (op : String) (index : Nat) (operand : Json) : Json :=
  if ["ic", "Pre", "D", "reshape", "transpose", "concat"].contains op || (op == "index" && index == 0)
  then appliedName operand else operand

private partial def namesIn : Json → List String
  | .str name => [name]
  | .arr items => items.flatMap namesIn
  | .obj entries => entries.flatMap fun (_, value) => namesIn value
  | _ => []

/-- The bare names a definition body reads in a value position (§9.6.11): through
an elementwise operator, the `expr` and `filter` of a `faq` with no output index,
and the subscripts of an `index`. A name in `bound`, a loop symbol of an enclosing
node, is not one. A nested reference is its own application. -/
private partial def valueNames (bound : List String) : Json → List String
  | .str name => if bound.contains name then [] else [name]
  | node@(.obj entries) =>
    let inner := loopNames entries ++ bound
    let args := (entries.lookup "args").map (fun | .arr xs => xs | _ => []) |>.getD []
    match (field node "op").bind Imports.string? with
    | some "faq" => match entries.lookup "output_idx" with
      | some (.arr (_ :: _)) => []
      | _ => (["expr", "filter"].filterMap fun key => entries.lookup key).flatMap (valueNames inner)
    | some "index" => args.tail.flatMap (valueNames inner)
    | some op => if ["apply_operator", "makearray", "reshape", "transpose", "concat"].contains op then []
      else args.flatMap (valueNames inner)
    | none => []
  | _ => []

/-- What a use of a definition binds to its parameters. -/
private def instanceArguments (scope : Scope) (arguments : Arguments) (shadowed : List String)
    (bindings : Values) : InstanceEnv :=
  bindings.map fun (param, value) =>
    (param, { literal := bindingLiteral arguments value, shape := bindingShape scope arguments shadowed value })

/-- The `landing` of `tree`, whose references have been expanded. -/
private def ExpansionState.landing (state : ExpansionState) (scope : Scope) (arguments : Arguments)
    (written : Bool) (shadowed : List String) (tree : Json) : Landing :=
  Rewrite.landing arguments written callee shadowed [] tree
where
  callee (refer : Json) (shadowed : List String) : Option (Rule × Landing) := do
    let .str name ← field refer "name" | none
    let rule ← scope.rules.find? (·.name == name)
    let bindings ← (readBindings rule refer).toOption
    let body ← state.landings[instanceKey name (instanceArguments scope arguments shadowed bindings)]?
    return (rule, body)

/-- Refuse `tree`, an expression of a component inside the loops `shadowed`, when
a call passes a declared variable into a loop of the same name (§9.6.3 constraint
5). A name of a loop around the call is that loop's index. -/
private def checkCapturedArguments (scope : Scope) (shadowed : List String) (tree : Json) : Expansion Unit := do
  let captured := ((← get).landing scope {} true shadowed tree).captured
  if let some (name, definition, param) := captured.find? fun (name, _) =>
      scope.declared.contains name && !shadowed.contains name then
    throw ⟨"operator_argument_captured",
      s!"the variable '{name}' is passed for the parameter '{param}' of definition '{definition}', whose body reads it inside a loop over '{name}'"⟩

/-- Only the expanded and applied views substitute trees. The emitted view
records the instance named by each reference for placement after every root is
lowered. The applied view keeps with each expansion what §9.6.11 decides on.
`shadowed` holds the loop symbols bound in `tree`'s own body, `around` those bound
around the use of that body. -/
private partial def expandTree (mode : Projection) (scope : Scope) (arguments : Arguments)
    (origins : List Origin) (depth remaining : Nat) (shadowed around path : List String) (tree : Json) :
    Expansion TreeView := do
  let materialize := mode == .expanded || mode == .applied
  let track := mode == .emitted
  match tree with
  | .str name => return ⟨if materialize then (arguments.expanded.lookup name).getD tree else tree, []⟩
  | .arr xs =>
    let items ← xs.zipIdx.mapM fun (item, index) =>
      expandTree mode scope arguments origins depth remaining shadowed around (path ++ [toString index]) item
    return ⟨if materialize then .arr (items.map (·.tree)) else tree, items.flatMap (·.targets)⟩
  | .obj entries =>
    if let some (.str "apply_operator") := entries.lookup "op" then
      let some (.str name) := entries.lookup "name" | throw ⟨"operator_invalid_reference", pathText path⟩
      let some rule := scope.rules.find? (fun rule => rule.name == name)
        | throw ⟨"operator_unknown_definition", name⟩
      let origin := origins.find? (fun origin => origin.path == path)
      -- A written reference names a definition of its own file (§4.7). Only a
      -- rule can bring in one of a file that mounts it.
      if origin.isNone && rule.mounts != scope.mounts then
        throw ⟨"operator_unknown_definition", name⟩
      let bindings ← readBindings rule tree
      let instanceArgs := instanceArguments scope arguments shadowed bindings
      let views ← bindings.mapM fun (param, value) => do
        return (param, ← expandTree mode scope arguments origins depth remaining shadowed around
          (path ++ ["bindings", param]) value)
      let nodes := bindings.filterMap fun (param, value) => match value with
        | .str passed => (arguments.nodes.lookup passed).map (param, ·)
        | .obj _ => (scope.nodeText? arguments shadowed value).map (param, ·)
        | _ => none
      let passed : Arguments := {
        instanceArgs, nodes, expanded := if materialize then views.map (fun (p, view) => (p, view.tree)) else [] }
      let depth := max depth ((origin.map (·.depth)).getD 0)
      let currentInstance := instanceKey name instanceArgs
      let targets := if track then (path, currentInstance) :: views.flatMap (·.2.targets) else []
      let active := (← get).active
      if active.contains currentInstance then
        throw ⟨"rewrite_rule_nonterminating", s!"{name}: rewriting needs the same definition instance"⟩
      let loops := (arguments.loops shadowed ++ around).filter scope.declared.contains
        |>.eraseDups.mergeSort fun a b => decide (a ≤ b)
      let key : Option VisitKey := if materialize then none else
        some ⟨currentInstance, Doc.render (.obj bindings), depth, remaining, loops, nodes⟩
      if let some key := key then
        if (← get).completed.contains key then return ⟨tree, targets⟩
      let symbols := instanceArgs.filterMap fun (param, arg) =>
        match arg.literal with | some (.str symbol) => some (param, symbol) | _ => none
      let body ← if scope.asWritten then pure rule.body else
        (LibraryEnums.lowerBody scope.enums rule.params symbols rule.body).mapError fun error =>
          (⟨error.code, s!"{name}: {error.detail}"⟩ : Failure)
      let within ← scope.within rule
      let lowered ← lowerTree within passed [] loops body depth name
      checkCapturedNames scope loops rule lowered.tree
      checkFieldArguments passed rule lowered.tree
      let remaining + 1 := remaining
        | throw ⟨"operator_body_expansion_too_deep", name⟩
      modify fun state => { state with active := currentInstance :: active }
      let view ← expandTree mode within passed lowered.origins depth remaining [] loops [] lowered.tree
      modify fun state =>
        let completed := match key with
          | some key => state.completed.insert key
          | none => state.completed
        let landings := if state.landings.contains currentInstance then state.landings else
          state.landings.insert currentInstance (state.landing within passed false [] lowered.tree)
        let state := { state with active, completed, landings }
        if track && !state.instances.contains currentInstance then
          { state with
            instances := state.instances.insert currentInstance view
            instanceOrder := currentInstance :: state.instanceOrder }
        else state
      if mode == .applied then
        let read := valueNames [] lowered.tree
        -- Read off the definition: a rule may have dropped a parameter that fills a
        -- scalar field, whose binding is no value.
        let named := namesIn rule.body ++ (fields (rule.constraints.getD .null)).map (·.1)
        let select (key : String) (keep : String → Bool) : List Json :=
          applicationArguments view.tree key ++ (views.filter (keep ·.1)).map (·.2.tree)
        -- A free name of the body is a trailing parameter each reference binds to
        -- that name (§9.6.4 rule 7).
        let free := (read.filter fun name => (views.lookup name).isNone).eraseDups
        let read := select "read" read.contains ++ free.map .str
        let unread := select "unread" (!named.contains ·)
        let application := Json.obj [("read", .arr read), ("unread", .arr unread)]
        match view.tree with
        | .obj expansion =>
          return { view with tree := .obj (putField expansion applicationField application) }
        | .str _ =>
          return { view with tree := .obj [("op", .str appliedNameOp), ("args", .arr [view.tree]),
            (applicationField, application)] }
        | _ => pure ()
      return if materialize then view else ⟨tree, targets⟩
    else
      if scope.libraryPayload then
        if let some (.str op) := entries.lookup "op" then
          let wrt := ((field tree "wrt").map (substitute arguments.expanded) >>= Imports.string?).getD "t"
          if !Notation.coreOpNames.contains op ||
              (op == "D" && wrt != "t" && wrt != scope.independent) then
            throw ⟨"coupling_library_illegal_payload", s!"unlowered operator {op} at {pathText path}"⟩
      let shadowed := loopNames entries arguments.params ++ shadowed
      let children ← entries.mapM fun (key, value) => do
        if key == "attrs" then
          return (key, (⟨if materialize then substitute arguments.expanded value else value, []⟩ : TreeView))
        let view ← expandTree mode scope arguments origins depth remaining shadowed around (path ++ [key]) value
        match mode, key, entries.lookup "op", view.tree with
        | .applied, "args", some (.str op), .arr operands =>
          return (key, { view with tree := .arr (operands.mapIdx (arrayOperand op)) })
        | _, _, _, _ => return (key, view)
      return ⟨if materialize then .obj (children.map (fun (key, view) => (key, view.tree))) else tree,
        children.flatMap (·.2.targets)⟩
  | _ => return ⟨tree, []⟩

private def lowerRoot (scope : Scope) (mode : Projection) (tree : Json)
    (shadowed : List String := []) : Expansion TreeView := do
  (references tree).forM fun ref => do
    let _ ← validateReference scope scope.mounts ref
  let lowered ← lowerTree scope {} shadowed [] tree 0 "expression"
  let view ← expandTree mode scope {} lowered.origins 0 maxRewritePasses shadowed [] [] lowered.tree
  checkCapturedArguments scope shadowed lowered.tree
  return view

/-- Check unused definitions as written (§9.6.3 constraint 5). Expansion already
checked reached bodies with the argument shapes needed for constrained rewrites. -/
private def checkDefinitionBodies (scope : Scope) (state : ExpansionState) : Except Failure Unit := do
  let reached := Std.HashSet.ofList (state.landings.keys.map (·.definition))
  let written := { scope with asWritten := true, rewriteMatches := false, declared := [] }
  let _ ← (scope.rules.forM fun rule => do
    if reached.contains rule.name then return
    let unbound : Arguments := { instanceArgs := rule.params.map (·, {}) }
    let _ ← expandTree .roots { written with mounts := rule.mounts } unbound [] 0 maxRewritePasses [] [] []
      rule.body).run {}

/-- The loop symbols the `faq` on an equation's left-hand side binds over the
right-hand side (§4.3). -/
private def leftHandLoops (equation : Values) : List String :=
  match equation.lookup "lhs" with
  | some lhs@(.obj entries) => if field lhs "op" matches some (.str "faq") then loopNames entries else []
  | _ => []

private def projectItems (scope : Scope) (component : Json) (mode : Projection)
    (collection : String) (expressions : List String) : Expansion (String × TreeView) := do
  let .arr items := (field component collection).getD (.arr [])
    | throw ⟨"invalid_document", s!"{collection} must be an array"⟩
  let views ← items.zipIdx.mapM fun (item, index) => do
    let .obj record := item | throw ⟨"invalid_document", s!"{collection}: expected an object"⟩
    let children ← record.mapM fun (key, value) => do
      let view ← if expressions.contains key then
          lowerRoot scope mode value (if key == "rhs" then leftHandLoops record else [])
        else pure ⟨value, []⟩
      let targets := view.targets.map fun (path, target) => (collection :: toString index :: key :: path, target)
      return (key, { view with targets })
    return (⟨.obj (children.map fun (key, view) => (key, view.tree)),
      children.flatMap (·.2.targets)⟩ : TreeView)
  return (collection, ⟨.arr (views.map (·.tree)), views.flatMap (·.targets)⟩)

private def declarations (component : Json) : Values :=
  ["variables", "species", "parameters"].flatMap fun key => fields ((field component key).getD .null)

private def shapes (component : Json) : ShapeEnv :=
  (declarations component).filterMap fun (name, declaration) =>
    ((field declaration "shape").bind strings).map fun dims => (name, dims)

private abbrev InstanceNames := Std.HashMap InstanceKey String
private abbrev InstanceGroups := Std.HashMap String (List InstanceKey)

private def operatorEntries (component : Json) : Values :=
  fields ((field component "operators").getD .null)

private def authoredOperatorNames (authored : Option Json) (resolved : Json) : List String :=
  let component := match authored with
    | some component => if (field component "ref").isSome then resolved else component
    | none => resolved
  (operatorEntries component).map Prod.fst

private partial def repointJson (names : Std.HashMap (List String) String) (path : List String) : Json → Json
  | .arr xs => .arr (xs.zipIdx.map fun (x, i) => repointJson names (path ++ [toString i]) x)
  | .obj entries =>
    let children := entries.map fun (k, v) =>
      (k, if k == "attrs" then v else repointJson names (path ++ [k]) v)
    .obj (match names[path]? with
      | none => children
      | some name => putField children "name" (.str name))
  | leaf => leaf

private def TreeView.repoint (view : TreeView) (names : InstanceNames) : Json :=
  let targets := view.targets.foldl (init := ({} : Std.HashMap (List String) String))
    fun acc (path, key) => match names[key]? with
      | none => acc
      | some name => acc.insert path name
  repointJson targets [] view.tree

private partial def sortJson : Json → Json
  | .arr xs => .arr (xs.map sortJson)
  | .obj entries => .obj (Source.sortKeys (entries.map fun (k, v) => (k, sortJson v)))
  | leaf => leaf

private def bodyBytes (body : Json) : String := Doc.render (sortJson body)

private def dependencyGraph (state : ExpansionState) (groups : InstanceGroups) :
    Std.HashMap String (List String) :=
  groups.fold (init := {}) fun graph name keys =>
    let children := keys.flatMap fun key =>
      ((state.instances[key]?.getD default).targets.map fun (_, target) => target.definition)
    graph.insert name children.eraseDups

private partial def placementOrder (graph : Std.HashMap String (List String))
    (active : List String) (done : Std.HashSet String × List String) (name : String) :
    Except Failure (Std.HashSet String × List String) := do
  if done.1.contains name then return done
  if active.contains name then
    throw ⟨"rewrite_rule_nonterminating", s!"{name}: rewritten bodies depend on their own definition"⟩
  let (visited, order) ← (graph[name]?.getD []).foldlM (placementOrder graph (name :: active)) done
  return (visited.insert name, name :: order)

private def instanceBodies (state : ExpansionState) (keys : List InstanceKey) (names : InstanceNames) :
    List (InstanceKey × Json × String) :=
  keys.map fun key =>
    let body := (state.instances[key]?.getD default).repoint names
    (key, body, bodyBytes body)

private def distinctBodies (bodies : List (InstanceKey × Json × String)) : List String :=
  (bodies.map (·.2.2)).mergeSort (fun a b => decide (a ≤ b)) |>.eraseDups

/-- Use unique symbolic names for child bodies to determine which definitions
need variants before choosing whether their authored bodies stay visible. -/
private def multibodyDefinitions (state : ExpansionState) (groups : InstanceGroups)
    (order : List String) : Std.HashSet String :=
  (order.foldl (init := (({} : InstanceNames), ({} : Std.HashSet String)))
    fun (names, multi) name =>
      let bodies := instanceBodies state (groups[name]?.getD []) names
      let distinct := distinctBodies bodies
      let different := distinct.length > 1
      let names := bodies.foldl (init := names) fun acc (key, _, bytes) =>
        let candidate := if different then name ++ String.singleton (Char.ofNat 31) ++ toString (distinct.idxOf bytes)
          else name
        acc.insert key candidate
      (names, if different then multi.insert name else multi)).2

private def referenceNames (body : Json) : List String :=
  (references body).filterMap fun ref => match field ref "name" with
    | some (.str name) => some name
    | _ => none

private partial def exposedDefinitions (scope : Scope) (groups : InstanceGroups) (multi : Std.HashSet String) :
    Std.HashSet String := Id.run do
  let matchless := scope.rules.filter (·.pattern.isNone)
  let edges := matchless.foldl (init := ({} : Std.HashMap String (List String)))
    fun graph rule => graph.insert rule.name (referenceNames rule.body)
  let roots := matchless.filterMap fun rule =>
    if !groups.contains rule.name || multi.contains rule.name then some rule.name else none
  return visit edges groups roots {}
where
  visit (edges : Std.HashMap String (List String)) (groups : InstanceGroups)
      (pending : List String) (seen : Std.HashSet String) : Std.HashSet String :=
    match pending with
    | [] => seen
    | name :: rest =>
      let children := (edges[name]?.getD []).filter fun child =>
        edges.contains child && groups.contains child && !seen.contains child
      let seen := children.foldl (fun seen child => seen.insert child) seen
      visit edges groups (children ++ rest) seen

private def definitionEntry (name : String) (entry : Json) : Values :=
  let declared := (fields entry).filter fun (key, _) => key != SubsystemMounts.ownerField
  if (declared.lookup "defines").isSome then declared else
    let fromPattern := match (field entry "match").bind (field · "op") with
      | some (.str op) => if Notation.coreOpNames.contains op then name else op
      | _ => name
    putField declared "defines" (.str fromPattern)

private def referenceOnly (entry : Values) : Values :=
  putField (entry.filter fun (k, _) => !(["match", "where", "priority"].contains k))
    "reference_only" (.bool true)

private def freshName (taken : Std.HashMap String Json) (name : String) : String :=
  go (taken.size + 1) name
where
  go : Nat → String → String
    | 0, name => name
    | fuel + 1, name => if taken.contains name then go fuel (name ++ "_") else name

private structure Placement where
  names : InstanceNames := {}
  entries : Std.HashMap String Json := {}

private def placeDefinition (state : ExpansionState) (groups : InstanceGroups)
    (exposed : Std.HashSet String) (placement : Placement) (name : String) : Placement := Id.run do
  let original := placement.entries[name]?.getD .null
  let entry := fields original
  let authoredBody := (entry.lookup "body").getD .null
  let bodies := instanceBodies state (groups[name]?.getD []) placement.names
  let distinct := distinctBodies bodies
  if let [bytes] := distinct then
    if !exposed.contains name || bytes == bodyBytes authoredBody then
      let names := bodies.foldl (fun acc (key, _, _) => acc.insert key name) placement.names
      let body := (bodies.head?.map (·.2.1)).getD authoredBody
      let entry := if (entry.lookup "match").isSome then referenceOnly entry else entry
      return ⟨names, placement.entries.insert name (.obj (putField entry "body" body))⟩
  let mut placement := placement
  for (bytes, index) in distinct.zipIdx do
    let variant := freshName placement.entries s!"{name}.variant{index + 1}"
    let some (_, body, _) := bodies.find? (fun (_, _, encoded) => bytes == encoded) | continue
    let entries := placement.entries.insert variant (.obj (putField (referenceOnly entry) "body" body))
    let names := bodies.foldl (init := placement.names) fun acc (key, _, encoded) =>
      if bytes == encoded then acc.insert key variant else acc
    placement := ⟨names, entries⟩
  return placement

private partial def reachableEntries (entries : Std.HashMap String Json) (pending : List String)
    (seen : Std.HashSet String) : Std.HashSet String :=
  match pending with
  | [] => seen
  | name :: rest =>
    if seen.contains name then reachableEntries entries rest seen
    else
      let children := referenceNames (entries[name]?.getD .null)
      reachableEntries entries (children ++ rest) (seen.insert name)

private def emitProjection (scope : Scope) (component : Json) (authored : List String)
    (view : TreeView) (state : ExpansionState) (keepDefinitions : Bool) : Except Failure Json := do
  let groups := state.instanceOrder.foldl (init := ({} : InstanceGroups)) fun groups key =>
    groups.insert key.definition (key :: groups[key.definition]?.getD [])
  let graph := dependencyGraph state groups
  let (_, order) ← (scope.rules.filterMap fun rule =>
    if groups.contains rule.name then some rule.name else none).foldlM (placementOrder graph []) ({}, [])
  let order := order.reverse
  let exposed := exposedDefinitions scope groups (multibodyDefinitions state groups order)
  -- A deferred transform can still name any matchless definition by its
  -- original name. Give rewritten instances variants when their bodies differ.
  let retained := if keepDefinitions then scope.rules.filterMap fun rule =>
    if rule.pattern.isNone then some rule.name else none
    else []
  let exposed := retained.foldl Std.HashSet.insert exposed
  let authoredSet := Std.HashSet.ofList authored
  let retained := retained.filter (fun name => !authoredSet.contains name)
  let authoredSet := retained.foldl Std.HashSet.insert authoredSet
  let entries := (fields ((field component "operators").getD .null)).foldl (init := {})
    fun entries (name, entry) => entries.insert name (.obj (definitionEntry name entry))
  let placement := order.foldl (placeDefinition state groups exposed) { entries }
  let roots := view.repoint placement.names
  let authoredEntries := (authored ++ retained).filterMap fun name => do
    let entry ← placement.entries[name]?
    if (field entry "match").isSome then none else some (name, entry)
  let materialized := reachableEntries placement.entries
    (referenceNames roots ++ authoredEntries.map Prod.fst) {}
  let names := (materialized.toList.filter fun name => !authoredSet.contains name)
    |>.mergeSort (fun a b => decide (a ≤ b))
  let registry := authoredEntries ++ (names.filterMap fun name => (placement.entries[name]?).map (name, ·))
  return if registry.isEmpty then roots else .obj (putField (fields roots) "operators" (.obj registry))

private structure ScopeProjection where
  component : Json
  transforms : List (Nat × Json)

/-- Whether `authored` mounts a component from another file, or is missing
because such a mount brought the component in. -/
private def isMounted (authored : Option Json) : Bool :=
  authored.all fun component => (field component "ref").isSome

/-- Project the expressions of one component. Those of a mounted one were lowered
in its own file (§4.7), so its definitions do not apply to them again. -/
private def projectScope (document component : Json) (authored : Option Json)
    (path : CouplingRewrite.ScopePath) (reaction : Bool)
    (mode : Projection) (incoming : List CouplingRewrite.Transform)
    (deferred : Std.HashSet Nat := {}) (keepDefinitions : Bool := false) :
    Except Failure ScopeProjection := do
  let rules ← readRules document component
  let scope ← Scope.withRules {
    rules := [], arities := {}, shapes := shapes component
    declared := (declarations component).map Prod.fst
    independent := (Doc.docIndependentVariable document).getD "t"
    enums := (field document "enums").getD .null } rules
  LibraryEnums.checkBlock (".".intercalate path) scope.enums
  validateRegistry scope
  let collections := if reaction then [("reactions", ["rate"]), ("constraint_equations", ["lhs", "rhs"])]
    else [("equations", ["lhs", "rhs"]), ("initialization_equations", ["lhs", "rhs"])]
  let action : Expansion (List (String × TreeView) × List TreeView) := do
    let roots ← (collections.filter fun (key, _) => (field component key).isSome).mapM
      fun (collection, expressions) => projectItems { scope with rewriteMatches := !isMounted authored }
        component mode collection expressions
    let transforms ← incoming.mapM fun transform =>
      let libraryPayload := deferred.contains transform.index
      lowerRoot { scope with rewriteMatches := !libraryPayload, libraryPayload } mode transform.body
    return (roots, transforms)
  let ((roots, transforms), state) ← action.run {}
  checkDefinitionBodies scope state
  let tree := Json.obj ((roots.map fun (key, view) => (key, view.tree)) ++
    [("coupling", .arr (transforms.map (·.tree)))])
  let targets := roots.flatMap (·.2.targets) ++ transforms.zipIdx.flatMap fun (view, index) =>
    view.targets.map fun (path, target) => ("coupling" :: toString index :: path, target)
  let authoredNames := authoredOperatorNames authored component
  let result ← if mode == .emitted then emitProjection scope component authoredNames ⟨tree, targets⟩ state keepDefinitions
    else pure tree
  let .arr lowered := (field result "coupling").getD (.arr [])
    | throw ⟨"invalid_document", "invalid lowered coupling projection"⟩
  return ⟨Imports.remove result "coupling", (incoming.map (·.index)).zip lowered⟩

private def applyScopeProjection (mode : Projection) (component projection : Json) : Json :=
  let original := if mode == .roots then component else Imports.remove component "operators"
  (fields projection).foldl (fun current (key, value) => Imports.set current key value) original

private partial def projectTree (document component : Json) (authored : Option Json)
    (path : CouplingRewrite.ScopePath) (reaction : Bool) (mode : Projection) (inherited : Values)
    (transforms : List CouplingRewrite.Transform) (deferred : Std.HashSet Nat)
    (keepDefinitions : Bool) : Except Failure ScopeProjection := do
  let own := operatorEntries component
  let visible := SubsystemMounts.withSurrounding own inherited
  let withScope := Imports.set component "operators" (.obj visible)
  let lowered ← projectScope document withScope authored path reaction mode
    (transforms.filter (fun transform => transform.target == path)) deferred keepDefinitions
  let component := applyScopeProjection mode component lowered.component
  let some subsystems := field component "subsystems" | return { lowered with component }
  let children ← (fields subsystems).mapM fun (name, child) => do
    let raw := authored >>= (CouplingRewrite.findChild · name)
    let reaction := (field child "species").isSome
    -- The mount loader already lowered a referenced leaf in its own scope
    -- plus its edge injections. Only inline children still see this scope.
    let inherited := if isMounted raw then [] else SubsystemMounts.seenFromSubsystem visible
    let lower ← projectTree document child raw (path ++ [name]) reaction mode inherited transforms deferred keepDefinitions
    return (name, lower)
  let component := Imports.set component "subsystems" (.obj (children.map fun (name, lower) => (name, lower.component)))
  return ⟨component, lowered.transforms ++ children.flatMap (·.2.transforms)⟩

private partial def sortEmitted : Json → Json
  | .arr values => .arr (values.map sortEmitted)
  | .obj entries => .obj (Source.sortKeys (entries.map fun (key, value) =>
      (key, if key == "operators" then .obj ((fields value).map fun (name, entry) => (name, sortJson entry))
        else sortEmitted value)))
  | leaf => leaf

private partial def carriesOperators (component : Json) : Bool :=
  !((operatorEntries component).isEmpty) ||
    (fields ((field component "subsystems").getD .null)).any fun (_, child) => carriesOperators child

/-- Emitted registries use the §9.6.12 spelling. Keep any declared version
at or above that format's floor. -/
private def stampRegistryVersion (document : Json) : Json :=
  if !(CouplingRewrite.components document).any (carriesOperators ∘ Prod.snd) then document
  else
    let atLeast240 := match (field document "esm" >>= Imports.string?).map (·.splitOn ".") with
      | some (major :: minor :: _) => match major.toNat?, minor.toNat? with
        | some a, some b => a > 2 || (a == 2 && b ≥ 4)
        | _, _ => false
      | _ => false
    if atLeast240 then document else Imports.set document "esm" (.str "2.4.0")

private def projectDocument (document authored : Json) (mode : Projection)
    (transforms : List CouplingRewrite.Transform) (deferred : Std.HashSet Nat := {})
    (keepDefinitions : Bool := false) : Except Failure (Json × List (Nat × Json)) := do
  CouplingRewrite.checkTargets document transforms
  let mut rewritten : List (Nat × Json) := []
  let mut result := document
  for collection in ["models", "reaction_systems"] do
    if let some block := field document collection then
      let children ← (fields block).mapM fun (name, component) => do
        let raw := field authored collection >>= (field · name)
        let lower ← projectTree document component raw [name] (collection == "reaction_systems") mode [] transforms deferred keepDefinitions
        return (name, lower)
      result := Imports.set result collection (.obj (children.map fun (name, lower) => (name, lower.component)))
      rewritten := rewritten ++ children.flatMap (·.2.transforms)
  let normalized := Doc.spellRules false (CouplingRewrite.replaceBodies result rewritten)
  return ((if mode == .emitted then stampRegistryVersion normalized else normalized), rewritten)

private def documentProjection (document authored : Json) (mode : Projection)
    (deferred : Std.HashSet Nat := {}) : Except Failure Json := do
  let transforms ← CouplingRewrite.readTransforms document
  let (result, _) ← projectDocument document authored mode transforms deferred
  return if mode == .emitted then sortEmitted result else result

private def lowerMounted (keepDefinitions : Bool) : SubsystemMounts.LowerMounted :=
  fun resolved authored transforms => projectDocument resolved authored .emitted transforms
    (keepDefinitions := keepDefinitions)

private def project (document authored : Json) (componentName : String) (mode : Projection) :
    Except Failure Json := do
  let some component := CouplingRewrite.findComponent document [componentName]
    | throw ⟨"invalid_document", s!"unknown component {componentName}"⟩
  let reaction := (field document "reaction_systems" >>= (field · componentName)).isSome
  let incoming ← CouplingRewrite.readTransforms document
  CouplingRewrite.checkTargets document incoming
  let lowered ← projectScope document component (CouplingRewrite.findComponent authored [componentName])
    [componentName] reaction mode
    (incoming.filter (·.target == [componentName]))
  let projection := if mode == .emitted then match field document "index_sets" with
    | some indexSets => Imports.set lowered.component "index_sets" indexSets
    | none => lowered.component
    else lowered.component
  let normalized := Doc.spellRules false projection
  return if mode == .emitted then sortEmitted normalized else normalized

/-- Read the ordered, normalized source shared by the loaders. -/
def loadSource (file : System.FilePath) : IO (Except Failure Json) := do
  let input ← IO.FS.readFile file
  return (OrderedJson.parse input).mapError (fun error => ⟨"invalid_document", error⟩) |>.map
    (fun raw => Doc.spellRules false raw (omitFaqDefaults := false))

def resolveSource (file : System.FilePath) (authored : Json) (keepMountedDefinitions : Bool := false) :
    IO (Except Failure Json) :=
  SubsystemMounts.resolve file authored (some (lowerMounted keepMountedDefinitions))

/-- Expand the operators in a resolved document using its authored scopes. -/
def expandedProjection (document authored : Json) (deferred : Std.HashSet Nat := {}) : Except Failure Json :=
  documentProjection document authored .expanded deferred

/-- The expanded view with `applicationField` on each expansion. -/
def appliedProjection (document authored : Json) (deferred : Std.HashSet Nat := {}) : Except Failure Json :=
  documentProjection document authored .applied deferred

private def loadProjection {α : Type} (file : System.FilePath) (view : Json → Json → Except Failure α) :
    IO (Except Failure α) := do
  let authored ← match ← loadSource file with
    | .ok authored => pure authored
    | .error error => return .error error
  let resolved ← resolveSource file authored
  pure (resolved >>= fun document => view document authored)

/-- Load the explicit rewrite view alongside its normalized source. -/
def loadExpanded (file : System.FilePath) : IO (Except Imports.Failure (Json × Json)) :=
  loadProjection file fun document authored => do
    return (← expandedProjection document authored, authored)

private inductive Target where
  | component (name : String)
  | document

def main (args : List String) : IO UInt32 := do
  let options : Option (String × Target × Projection) := match args with
    | ["--document", file] => some (file, .document, .emitted)
    | ["--expanded", "--document", file] => some (file, .document, .expanded)
    | ["--emitted", "--document", file] => some (file, .document, .emitted)
    | [file, component] => some (file, .component component, .roots)
    | ["--expanded", file, component] => some (file, .component component, .expanded)
    | ["--emitted", file, component] => some (file, .component component, .emitted)
    | _ => none
  let some (file, target, mode) := options
    | IO.eprintln "usage: esm-lean rewrite-templates [--expanded|--emitted] (<document.esm> <component> | --document <document.esm>)"; return 2
  let result ← loadProjection (System.FilePath.mk file) fun document authored =>
    match target with
    | .document => documentProjection document authored mode
    | .component component => project document authored component mode
  match result with
  | .ok output => IO.println (Doc.render output); return 0
  | .error error =>
    IO.eprintln (Doc.render (.obj [("code", .str error.code), ("detail", .str error.detail)]))
    return 1

end Adapter.Rewrite
