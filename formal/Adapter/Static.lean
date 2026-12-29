import Esm.Expr.JoinResolve
import Adapter.Templates
import Adapter.ValueInvention
import Adapter.BodyArrays
import Adapter.Pieces
import Esm.Units.Grammar
import Esm.Expr.ShapeConformance
import Esm.Expr.Binary32
import Esm.Expr.Recurrence.Admission
import Esm.Expr.Recurrence.Sweep

/-! `esm-lean static-assertions <document.esm> <model>` reads a JSON array of
`{test_id, assertion_idx}` requests on stdin, and returns the values in that
order as binary64 bit patterns. Each value comes from `Esm.Expr.eval` on the
model's parsed equations at the assertion's time and parameter overrides.
This covers binary64 scalar and shaped parameters and observations whose
values require no solve or angle-unit conversion, and recurrences (esm-spec
§4.3.1.1, §4.3.1.2), whose members may be binary32. A model may apply the
definitions of the library files it imports; only this file mode reads them.

`esm-lean recurrences` reads a JSON array of documents on stdin and reports the
recurrences of each, or the `(code, path)` of its first recurrence or
`observed_cycle` defect. -/

namespace Adapter.Static

open Lean Esm.Expr

private def unsupported {α : Type} (reason : String) : Except String α :=
  .error s!"unsupported_construct: {reason}"

private def number (value : Json) : Except String Float := do
  let n ← value.getNum?
  return Lits.ofDec n.mantissa n.exponent

private def hasInexactJoinInteger (value : Json) : Bool :=
  let inexact (cell : Json) : Bool :=
    cell.getNum?.toOption.any fun n =>
      let denominator := 10 ^ n.exponent
      let magnitude := n.mantissa.natAbs / denominator
      let bits := magnitude.log2 + 1
      -- A binary64 integer can have at most 1024 bits, of which 53 are significant.
      n.mantissa.natAbs % denominator == 0 &&
        (bits > 1024 || magnitude % (2 ^ (bits - 53)) != 0)
  match value with
  | .arr cells => cells.any inexact
  | cell => inexact cell

private def isFloat32 (decl : Json) : Bool :=
  (decl.getObjValAs? String "element_type").toOption == some "Float32"

private def refuseFloat32 {β : Type} (location : String) : Except String β :=
  throw s!"float32_unsupported: {location} declares Float32"

private def checkAngleUnit (location : String) (decl : Json) : Except String Unit := do
  if let .ok units := decl.getObjValAs? String "units" then
    if let .ok unit := Esm.Units.resolve units then
      if unit.dim .rad ≠ 0 ∧ unit.scale.exp ≠ Esm.Units.U.one.scale.exp then
        unsupported s!"angle units {units} in {location}"

private partial def checkConstantUnits (location : String) : Json → Except String Unit
  | .obj fields => do
    let node := Json.obj fields
    if (node.getObjValAs? String "op").toOption == some "const" then
      checkAngleUnit location node
    fields.toArray.forM fun (_, child) => checkConstantUnits location child
  | .arr items => items.forM (checkConstantUnits location)
  | _ => pure ()

private def sizedAxes (sets : Json) : List (String × (Nat × Bool)) :=
  (sets.getObj?.toOption.map (·.toArray.toList)).getD [] |>.filterMap fun (name, decl) => do
    match (decl.getObjValAs? String "kind").toOption with
    | some "interval" =>
      let size ← (decl.getObjValAs? Nat "size").toOption
      return (name, size, true)
    | some "categorical" =>
      let members ← (decl.getObjValD "members").getArr?.toOption
      return (name, members.size, false)
    | _ => none

private def dimensions (shape : List String) (sizes : List (String × Nat)) :
    Except String (List Nat) :=
  shape.mapM fun axis => match sizes.lookup axis with
    | some n => pure n
    | none => unsupported s!"axis {axis} has no static extent"

private def evalResult {α : Type} (result : Except EvalError α) : Except String α :=
  match result with
  | .ok value => .ok value
  | .error (.unsupported reason) => unsupported reason
  | .error err => .error (Templates.errorString (.eval err))

/-- Fit `value` to `name`'s declared shape by `conform`. `code` names the refusal:
`inline_array_shape_mismatch` for a parameter's inline array data (esm-spec §6.3,
§6.6.2), `array_shape_mismatch` for a computed value. -/
private def conformShape (conform : List Nat → Val Float → Except ConformError (Val Float))
    (code name : String) (shape : Option (List String))
    (sizes : List (String × Nat)) (value : Val Float) :
    Except String (Val Float) := do
  let some shape := shape | return value
  let dims ← dimensions shape sizes
  match conform dims value with
  | .ok value => return value
  | .error (.extents actual) => throw s!"{code}: {name} expected {dims}, got {actual}"
  | .error .notRectangular => throw s!"{code}: {name} is not rectangular"

private abbrev Shapes := List (String × List String)

/-- The index sets of each named operand that an expression combines elementwise. -/
private partial def namedOperands (shapes : Shapes) : Ast → List (List String)
  | .var name => (shapes.lookup name).toList
  | .faq out _ ranges _ _ | .faqWhere out _ ranges _ _ _ | .faqJoin out _ ranges _ _ _ _ =>
    (Pieces.namedAxes out ranges).toList
  | .node op args | .array (.broadcast op) args =>
    if broadcastArity op args.length then args.flatMap (namedOperands shapes) else []
  | _ => []

/-- The index sets an undeclared result spans: those of its named operands, in
order of first appearance (esm-spec §4.3.4). -/
private def unionAxes (shapes : Shapes) (ast : Ast) : List String :=
  (namedOperands shapes ast).foldl (init := []) fun union axes =>
    union ++ axes.filter (!union.contains ·)

private def faqScope (shapes : Shapes) (out : List OutputIndex) (ranges : Ranges) : Shapes :=
  let bound := out.filterMap (fun | .symbol name => some name | .singleton => none) ++ ranges.names
  shapes.filter fun (name, _) => !bound.contains name

/-- Put named operands in result-axis order through the spec's equivalent
pointwise FAQ. Whole-array operators give each operand its own axis order. -/
private partial def alignNamed (shapes : Shapes) (targetAxes : Option (List String))
    (ast : Ast) : Except String Ast := do
  let resultAxes := match targetAxes with
    | some axes => axes
    | none => unionAxes shapes ast
  -- Read an array over `axes` at the result's coordinates.
  let align (what : String) (axes : List String) (array : Ast) : Except String Ast := do
    if axes.isEmpty || axes == resultAxes then return array
    unless axes.Nodup && resultAxes.Nodup do
      throw s!"array_shape_mismatch: {what} is over {axes} in a result over {resultAxes}"
    -- A NUL-prefixed symbol cannot occur in a valid authored ESM identifier.
    let bindings := resultAxes.map (fun axis => (axis, "\x00axis_" ++ axis))
    let subscripts ← axes.mapM fun axis => match bindings.lookup axis with
      | some symbol => pure (Ast.var symbol)
      | none => throw s!"array_shape_mismatch: {what} has extra axis {axis}"
    let out := bindings.map (fun (_, symbol) => OutputIndex.symbol symbol)
    let ranges := bindings.foldr (fun (axis, symbol) rest => Ranges.fromSet symbol axis rest) .nil
    return .faq out "+" ranges (.node "index" (array :: subscripts)) []
  let producer (out : List OutputIndex) (ranges : Ranges) (array : Ast) : Except String Ast :=
    if targetAxes.isNone then pure array
    else align "a faq" ((Pieces.namedAxes out ranges).getD []) array
  match ast with
  | .var name => align name ((shapes.lookup name).getD []) ast
  | .node op args =>
    let target := if broadcastArity op args.length then some resultAxes else none
    let args ← args.mapM (alignNamed shapes target)
    -- Both surface spellings use the pointwise conditional for static arrays.
    if op == "ifelse" && args.length == 3 then return .array (.broadcast op) args
    return .node op args
  | .array (.broadcast op) args =>
    return .array (.broadcast op) (← args.mapM (alignNamed shapes (some resultAxes)))
  | .array op args =>
    return .array op (← args.mapM (alignNamed shapes none))
  | .faq out red ranges body args =>
    producer out ranges
      (.faq out red ranges (← alignNamed (faqScope shapes out ranges) none body) args)
  | .faqWhere out red ranges filter body args =>
    let localShapes := faqScope shapes out ranges
    producer out ranges (.faqWhere out red ranges (← alignNamed localShapes none filter)
      (← alignNamed localShapes none body) args)
  | .faqJoin out red ranges pairs filter body args =>
    let localShapes := faqScope shapes out ranges
    producer out ranges (.faqJoin out red ranges pairs (← alignNamed localShapes none filter)
      (← alignNamed localShapes none body) args)
  | _ => pure ast

private def operation (node : Json) : String :=
  (node.getObjValAs? String "op").toOption.getD ""

private abbrev TemplateScope := List (String × Template)

/-- The bodies of a component's own templates, as written. -/
private def templateBodies (component : Json) : List (String × Json) :=
  ["operators", "expression_templates"].flatMap fun field =>
    match component.getObjVal? field >>= (·.getObj?) with
    | .ok entries => entries.toArray.toList.map fun (name, entry) => (name, entry.getObjValD "body")
    | .error _ => []

/-- A component's own match-less templates (§9.6.1). A rewrite rule is refused. -/
private def templateScope (component : Json) (imports : TemplateScope := []) :
    Except String TemplateScope := do
  -- Collect signatures first so bodies can call definitions in any order.
  let entries ← Templates.definitionEntries component
  let localParams ← entries.mapM fun (name, entry) => do
    return (name, ← Templates.paramsOf entry)
  let signatures := localParams ++ imports.map fun (name, t) => (name, t.params)
  let signatures := Std.HashMap.ofList signatures.reverse
  let mut scope : TemplateScope := []
  for ((name, entry), (_, params)) in entries.zip localParams do
    for (key, _) in (← entry.getObj?).toArray do
      unless ["params", "body", "description"].contains key do
        unsupported s!"template {name} has the field {key}"
    checkConstantUnits s!"template {name}" (entry.getObjValD "body")
    let body ← Templates.astOf (← entry.getObjVal? "body") none signatures
    scope := (name, { params, body }) :: scope
  return scope

/-- The names of the definitions an expression applies. -/
private partial def appliedNames : Json → List String
  | .arr items => items.toList.flatMap appliedNames
  | .obj fields =>
    let node := Json.obj fields
    let nested := fields.toArray.toList.flatMap fun (_, child) => appliedNames child
    if ["apply_operator", "apply_expression_template"].contains (operation node) then
      ((node.getObjValAs? String "name").toOption.toList) ++ nested
    else nested
  | _ => []

private abbrev CallParams := Std.HashMap String (List String)

private def callParams (entries : List (String × Json)) : CallParams :=
  Std.HashMap.ofList <| entries.reverse.filterMap fun (name, entry) =>
    (entry.getObjValAs? (List String) "params").toOption.map fun params => (name, params)

/-- `json` with each operator call `{op: N, args}` of one of `definitions` written
as the `apply_operator` reference it stands for (esm-spec §9.6.1), its operands
bound to the parameters in order. A call with another number of operands is kept,
and refused where it is evaluated. -/
private partial def resolveCalls (definitions : CallParams) : Json → Json
  | .arr items => .arr (items.map (resolveCalls definitions))
  | node@(.obj fields) =>
    let resolved := Json.mkObj <| fields.toArray.toList.map fun (key, value) =>
      (key, resolveCalls definitions value)
    let reference : Option Json := do
      let name ← (node.getObjValAs? String "op").toOption
      let params ← definitions[name]?
      let args ← (resolved.getObjVal? "args" >>= (·.getArr?)).toOption
      guard (params.length == args.size && fields.toArray.all fun (key, _) => ["op", "args"].contains key)
      return Json.mkObj [("op", "apply_operator"), ("args", .arr #[]), ("name", .str name),
        ("bindings", Json.mkObj (params.zip args.toList))]
    reference.getD resolved
  | value => value

/-- `owner` with the calls of `definitions` resolved in its equations and in the
bodies of its own definitions. -/
private def resolveOwnCalls (definitions : CallParams) (owner : Json) : Json :=
  ["equations", "operators", "expression_templates"].foldl (init := owner) fun owner field =>
    match owner.getObjVal? field with
    | .ok value => owner.setObjVal! field (resolveCalls definitions value)
    | .error _ => owner

private abbrev ImportedScope := TemplateScope × List (String × Json) × Std.HashSet String

/-- The definitions of the libraries a component imports. A library body may
apply every definition of its file (§9.7.3); the component itself may apply only
the names each import admits, and naming another one is refused. -/
private def importedScope (dir : System.FilePath) (component : Json) :
    ExceptT String IO ImportedScope := do
  let locals ← liftExcept (Templates.definitionEntries component)
  let mut original := Std.HashMap.ofList locals.reverse
  let mut admitted := locals.map Prod.fst
  let mut imported : List (String × Json) := []
  for (library, only) in ← Templates.importedLibraries dir component do
    for field in ["operator_imports", "expression_template_imports"] do
      if (library.getObjVal? field).isOk then
        liftExcept (unsupported "an imported library that imports another")
    let entries ← liftExcept (Templates.definitionEntries library)
    let params := callParams entries
    let byName := Std.HashMap.ofList entries.reverse
    let selected := only.getD (entries.map Prod.fst)
    admitted := selected ++ admitted
    -- Carry private helpers for expansion, without admitting them at call sites.
    let mut pending := selected
    let mut kept : Std.HashMap String Json := {}
    repeat
      let name :: rest := pending | break
      pending := rest
      if kept.contains name then continue
      let some entry := byName[name]? | throw s!"operator_import_unknown_name: {name}"
      let resolved := resolveCalls params entry
      kept := kept.insert name resolved
      pending := appliedNames (resolved.getObjValD "body") ++ pending
    for (name, entry) in entries do
      let some resolved := kept[name]? | continue
      -- Compare the original declarations, independent of call resolution.
      if let some prior := original[name]? then
        unless prior == entry do throw s!"operator_import_name_conflict: {name}"
      else
        original := original.insert name entry
        imported := (name, resolved) :: imported
  let library := Json.mkObj [("operators", Json.mkObj imported)]
  return ⟨← liftExcept (templateScope library), imported, Std.HashSet.ofList admitted⟩

/-- A definition as authored, with its template references expanded (§9.6.4). -/
private def readExpression (scope : Joins.Scope) (templates : TemplateScope) (signatures : CallParams) (expression : Json) :
    Except String Ast := do
  let ast ← Templates.astOf expression (some (Joins.resolve scope)) signatures
  (expandRefs templates 64 ast).mapError fun err => Templates.errorString (.expand err)

private def lowerExpression (shapes : Shapes) (name : String) (ast : Ast) :
    Except String Ast :=
  (alignNamed shapes (shapes.lookup name) ast).mapError
    fun message => s!"{message}, in the definition of {name}"

private partial def variableHead (node : Json) (throughDerivative : Bool := false) : Option String := do
  if let .ok name := node.getStr? then return name
  if operation node != "index" && !(throughDerivative && operation node == "D") then none
  let args ← (node.getObjValD "args").getArr?.toOption
  variableHead (← args[0]?) throughDerivative

private def differentialTarget (lhs : Json) : Option String := do
  let lhs := if operation lhs == "faq" then lhs.getObjValD "expr" else lhs
  if operation lhs != "D" then none
  let args ← (lhs.getObjValD "args").getArr?.toOption
  variableHead (← args[0]?)

private def indexedTarget (node : Json) : Except String (String × List String) := do
  let args ← (← node.getObjVal? "args").getArr?
  let some target := args[0]? | throw "index definition lacks a target"
  let name ← target.getStr?
  let symbols ← args.toList.drop 1 |>.mapM (·.getStr?)
  return (name, symbols)

private def outputSymbols (node : Json) : Except String (List String) := do
  (← (← node.getObjVal? "output_idx").getArr?).toList.mapM (·.getStr?)

/-- The names an expression reads that no node inside it binds. -/
private partial def freeNames (bound : List String) : Json → List String
  | .str name => if bound.contains name then [] else [name]
  | node@(.obj _) =>
    let ranges := ((node.getObjValD "ranges").getObj?.toOption.map (·.toArray.toList)).getD []
    let bound := (outputSymbols node).toOption.getD [] ++ ranges.map Prod.fst ++
      (node.getObjValAs? String "var").toOption.toList ++ bound
    let lists := ["args", "values"].flatMap fun key =>
      ((node.getObjValD key).getArr?.toOption.getD #[]).toList
    let ranges := ranges.flatMap fun (_, range) => (range.getArr?.toOption.getD #[]).toList
    let bindings := ((node.getObjValD "bindings").getObj?.toOption.map (·.toArray.toList)).getD []
    let single := ["expr", "filter", "key", "lower", "upper"].map node.getObjValD
    (lists ++ ranges ++ bindings.map Prod.snd ++ single).flatMap (freeNames bound)
  | _ => []

/-- The first of `arrays` that a `faq` in `node` reads by its bare name where its
body or filter wants a number (esm-spec §4.3.1). `atCell` says that `node` itself
is such a place. A definition application is opaque, as the spec has it. -/
private partial def bareArrayOperand (arrays : Std.HashSet String) (atCell : Bool) :
    Json → Option String
  | .str name => if atCell && arrays.contains name then some name else none
  | node@(.obj _) => do
    let op := operation node
    guard !(["apply_operator", "apply_expression_template"].contains op)
    let ranges := ((node.getObjValD "ranges").getObj?.toOption.map (·.toArray.toList)).getD []
    let bound := ((node.getObjValD "output_idx").getArr?.toOption.getD #[]).toList.filterMap
        (·.getStr?.toOption) ++
      ranges.map Prod.fst ++ (node.getObjValAs? String "var").toOption.toList
    let arrays := bound.foldl (·.erase ·) arrays
    let list := fun key => ((node.getObjValD key).getArr?.toOption.getD #[]).toList
    let args := list "args"
    let fn := if op == "broadcast" then (node.getObjValAs? String "fn").toOption.getD "" else op
    let bounds := ranges.flatMap fun (_, range) => (range.getArr?.toOption.getD #[]).toList
    (["expr", "filter"].map node.getObjValD).findSome? (bareArrayOperand arrays (op == "faq")) <|>
      args.findSome? (bareArrayOperand arrays (atCell && broadcastArity fn args.length)) <|>
      (list "values" ++ bounds ++ ["key", "lower", "upper"].map node.getObjValD).findSome?
        (bareArrayOperand arrays false)
  | _ => none

/-- Refuse an equation with a `bareArrayOperand`. A right-hand side that reads an
output symbol of its left-hand `faq` is read at one cell, like the body of a
`faq`. A definition's read of its own unknown is left to the recurrence rules. -/
private def checkBareArrays (arrays : Std.HashSet String) (defined : Option String) (lhs rhs : Json) :
    Except String Unit := do
  let symbols := if operation lhs == "faq" then
      ((lhs.getObjValD "output_idx").getArr?.toOption.getD #[]).toList.filterMap (·.getStr?.toOption)
    else []
  let atCell := (freeNames [] rhs).any symbols.contains
  let shadowed := defined.toList ++ if atCell then symbols else []
  if let some name := bareArrayOperand (shadowed.foldl (·.erase ·) arrays) atCell rhs then
    throw s!"faq_bare_array_operand: the array {name} is read where one element is meant"

/-- The names free in the subscripts of an `index` chain, outermost first. -/
private partial def subscriptSymbols (node : Json) : List String :=
  match operation node == "index", (node.getObjValD "args").getArr? with
  | true, .ok args =>
    (args.toList.drop 1).flatMap (freeNames []) ++ (args[0]?.map subscriptSymbols).getD []
  | _, _ => []

/-- CONFORMANCE §5.36.2: a subscript symbol of a left-hand side that nothing
binds makes the document invalid. -/
private def checkSubscripts (bound : List String) (target : Json) : Except String Unit := do
  if let some symbol := (subscriptSymbols target).find? (!bound.contains ·) then
    throw s!"unbound_index_symbol: {(variableHead target (throughDerivative := true)).getD symbol} ({symbol})"

/-- A derivative takes no subscript from its right-hand side (esm-spec §6.3.1):
only a `faq` around it, or a declaration, binds one. -/
private def checkDerivativeSubscripts (declared : List String) (lhs : Json) : Except String Unit := do
  let wrapped := operation lhs == "faq"
  let derivative := if wrapped then lhs.getObjValD "expr" else lhs
  let bound := if wrapped then
      (outputSymbols lhs).toOption.getD [] ++
        ((lhs.getObjValD "ranges").getObj?.toOption.map (·.toArray.toList.map Prod.fst)).getD []
    else []
  if let some target := (derivative.getObjValD "args").getArr?.toOption.bind (·[0]?) then
    checkSubscripts (bound ++ declared) target

/-- The output indices of the `faq` that `node` denotes: its own, or through a
call those of the definition's body (esm-spec §9.6.4 rule 2) with the bound names
in place of its parameters. None when `node` denotes no `faq`, or calls nest
deeper than `fuel`. -/
private def denotedOutputs (bodies : List (String × Json)) : (fuel : Nat) → Json → Option (List String)
  | 0, _ => none
  | fuel + 1, node => do
    if operation node == "faq" then return ← (outputSymbols node).toOption
    guard (["apply_operator", "apply_expression_template"].contains (operation node))
    let body ← bodies.lookup (← (node.getObjValAs? String "name").toOption)
    let bindings := node.getObjValD "bindings"
    return (← denotedOutputs bodies fuel body).map fun symbol =>
      (bindings.getObjValAs? String symbol).toOption.getD symbol

/-- The unknown an equation defines, by its name alone or by an `index` of it. An
`index` of anything else is refused. -/
private def definedUnknown (bodies : List (String × Json)) (declared : List String) (lhs rhs : Json) :
    Except String (Option String) := do
  if let .ok name := lhs.getStr? then return some name
  let wrapped := operation lhs == "faq"
  let target := if wrapped then lhs.getObjValD "expr" else lhs
  if operation target != "index" then return none
  let head := variableHead target
  if !wrapped then
    let outputs := if head.isSome then (denotedOutputs bodies 64 rhs).getD [] else []
    checkSubscripts (outputs ++ declared) target
  let some name := head | throw "indexed_definition_unsupported_form: index definition lacks a target"
  return some name

/-- The array expression that the only definition of an unknown denotes, when its
cells are not a grid. A bare `index` takes its range from the RHS FAQ; a shelled
LHS can bind a cell RHS. -/
private def staticDefinition (bodies : List (String × Json)) (name : String) (lhs rhs : Json) :
    Except String Json := do
  if lhs.getStr?.isOk then return rhs
  let wrapped := operation lhs == "faq"
  let .ok (_, symbols) := indexedTarget (if wrapped then lhs.getObjValD "expr" else lhs)
    | throw s!"indexed_definition_unsupported_form: {name}"
  let rhsIsArray := denotedOutputs bodies 64 rhs == some symbols
  if !wrapped then
    unless rhsIsArray do throw s!"indexed_definition_unsupported_form: {name}"
    return rhs
  unless (← outputSymbols lhs) == symbols do
    unsupported s!"LHS of {name} does not gather in output-index order"
  if rhsIsArray then return rhs
  let ranges ← lhs.getObjVal? "ranges"
  return Json.mkObj [("op", .str "faq"), ("args", .arr #[]),
    ("output_idx", .arr (symbols.toArray.map Json.str)), ("ranges", ranges), ("expr", rhs)]

private structure Equation where
  position : Nat
  lhs : Json
  rhs : Json
  /-- `rhs` as read (`readExpression`). -/
  value : Except String Ast

/-- `x ~ rhs`, or `index(x, k…) ~ rhs` with a subscript symbol, which is the same
definition (esm-spec §6.3.1). -/
private def Equation.isWhole (equation : Equation) : Bool :=
  equation.lhs.getStr?.isOk ||
    operation equation.lhs == "index" && !(subscriptSymbols equation.lhs).isEmpty

/-- What the equations of one unknown define (esm-spec §6.3.1). The outer refusal
is the document's; the inner one is a right-hand side the model cannot read, which
matters only to an assertion that needs its value. -/
private def definition (scope : Pieces.Scope) (bodies : List (String × Json))
    (readRhs : Json → Except String Ast) (name : String) (equations : List Equation) :
    Except String (Except String Pieces.Definition) := do
  let alone (rhs : Except String Ast) := rhs.map fun rhs => (⟨rhs, [rhs]⟩ : Pieces.Definition)
  if let [equation] := equations then
    if equation.isWhole then
      let _ ← staticDefinition bodies name equation.lhs equation.rhs
    if equation.lhs.getStr?.isOk then return alone equation.value
  let values ← match equations.mapM (·.value) with
    | .ok values => pure values
    | .error message => return .error message
  let pieces := (equations.zip values).mapM fun (equation, rhs) => do
    Pieces.read scope.sizes (← (Templates.astOf equation.lhs).toOption) rhs
  match pieces, equations with
  | some pieces, _ => .ok <$> Pieces.define scope name pieces
  | none, [equation] =>
    return alone (readRhs (← staticDefinition bodies name equation.lhs equation.rhs))
  | none, _ =>
    if equations.any (·.lhs.getStr?.isOk) then
      throw s!"equation_count_mismatch: {name} is written twice, once by an equation for all of it"
    unsupported s!"{name} is defined in pieces that are not grids of cells"

/-- The names an expression combines elementwise. -/
private partial def elementwiseNames : Ast → List String
  | .var name => [name]
  | .node op args | .array (.broadcast op) args =>
    if broadcastArity op args.length then args.flatMap elementwiseNames else []
  | _ => []

/-- The index sets of the unknowns declared without a `shape`: those their whole
definitions span (esm-spec §4.3.4, "An undeclared result takes the union"). -/
private partial def inferShapes (declared : Shapes) (definitions : List (String × Ast)) : Shapes :=
  let definitions := Std.HashMap.ofList definitions
  let declared := Std.HashMap.ofList declared
  let rec visit (name : String) : StateM (Std.HashMap String (List String)) Unit := do
    if declared.contains name || (← get).contains name then return
    let some rhs := definitions[name]? | return
    -- A definition that reads itself takes no axes from that read.
    modify (·.insert name [])
    let operands := elementwiseNames rhs
    operands.forM visit
    let inferred ← get
    let shapes := operands.filterMap fun operand =>
      (inferred[operand]? <|> declared[operand]?).map (operand, ·)
    modify (·.insert name (unionAxes shapes rhs))
  let inferred := ((definitions.toList.forM fun (name, _) => visit name).run {}).2
  inferred.toList.filter (!·.2.isEmpty)

/-- `dims` with each variable known to be a scalar although it declares no `shape`:
`names`, and the unknowns whose whole `definitions` give one (esm-spec §4.3.4). -/
private partial def withScalars (dims : Env Float) (names : List String)
    (definitions : List (String × Ast)) : Env Float :=
  let bodies := Std.HashMap.ofList definitions
  let scalar (name : String) : String × Val Float := (shapeKey name, .shaped [] [])
  let rec operands : Ast → List String
    | .var name => [name]
    | .node _ args | .array _ args => args.flatMap operands
    | _ => []
  let rec visit (name : String) : StateM (Env Float × Std.HashSet String) Unit := do
    let (known, seen) ← get
    if seen.contains name || (variableDims known name).isSome then return
    let some rhs := bodies[name]? | return
    set (known, seen.insert name)
    (operands rhs).forM visit
    modify fun (known, seen) =>
      (if (expressionDims rhs known).toOption.join == some [] then scalar name :: known else known, seen)
  ((definitions.forM fun (name, _) => visit name).run (dims ++ names.map scalar, {})).2.1

private def recurrenceDefinitions (shapes : Shapes) (equations : List (String × Except String Ast)) :
    List Recurrence.Definition :=
  equations.filterMap fun (name, rhs) =>
    rhs.toOption.map fun rhs => ⟨name, ((shapes.lookup name).getD []).length, rhs⟩

/-- The model's recurrences, or its first `observed_cycle` or `recurrence_*`
defect as `code: path: detail`. `parts` gives the equations of each definition:
their places in the document, and what each says of the whole array. -/
private def readRecurrences (modelName : String) (extent : String → Option Nat)
    (parts : List (String × List (Nat × Ast))) (definitions : List Recurrence.Definition) :
    Except String (List Recurrence.Plan) :=
  match Recurrence.analyse extent definitions with
  | .ok plans => pure plans
  | .error (.observedCycle names) =>
    throw s!"observed_cycle: /models/{modelName}: {", ".intercalate names}"
  | .error (.refused ⟨owner, none, detail⟩) => unsupported s!"{owner}: {detail}"
  | .error (.refused ⟨owner, some rejection, detail⟩) => do
    let members := (definitions.find? (·.name == owner)).toList.flatMap
      (Recurrence.component extent definitions)
    let names := members.map (·.name)
    let equations := fun name => (parts.lookup name).getD []
    -- The symbols of an array defined in pieces are the model's, not the document's.
    let inPieces := names.filter fun name => 1 < (equations name).length
    if rejection == .groupAxisMismatch && !inPieces.isEmpty && inPieces.length < names.length then
      unsupported s!"recurrence group with {owner} in which only some members are defined in pieces"
    let alone := fun (rhs : Ast) =>
      { name := owner, rank := ((members.find? (·.name == owner)).map (·.rank)).getD 0, rhs : Recurrence.Definition }
    -- The equation that is refused by itself, else the first that reads a member.
    let culprit := (equations owner).find? (fun (_, rhs) =>
        !(Recurrence.checkMember extent names (alone rhs)).isOk) <|>
      (equations owner).find? fun (_, rhs) =>
        (Recurrence.reads extent (alone rhs)).any fun read => names.contains read.name
    let position := ((culprit <|> (equations owner).head?).map Prod.fst).getD 0
    throw s!"{rejection.code}: /models/{modelName}/equations/{position}/rhs: {detail}"

/-- The evaluator runs one precision at a time. A binary32 variable is accepted
as the member of a recurrence that reads no variable but its own, all of them
binary32, and that no other definition reads. -/
private def checkFloat32 (float32 declared : List String) (plans : List Recurrence.Plan)
    (extent : String → Option Nat) (definitions : List Recurrence.Definition) :
    Except String Unit := do
  for name in float32 do
    let group := (plans.map fun plan => plan.members.map (·.definition.name)).find? (·.contains name)
    let some group := group | refuseFloat32 s!"variable {name}"
    unless group.all float32.contains do refuseFloat32 s!"variable {name}"
    for d in definitions do
      let read := (Recurrence.reads extent d).map (·.name) |>.filter declared.contains
      if group.contains d.name then
        unless read.all group.contains do refuseFloat32 s!"variable {name}"
      else if read.contains name then refuseFloat32 s!"variable {name}"

structure Model where
  name : String
  independent : String
  sizes : List (String × Nat)
  /-- Ragged sets, whose extent in `sizes` is their slot width (below). -/
  slotAxes : List String
  intervalAxes : List String
  indexBindings : Env Float
  shapes : Shapes
  parameters : List (String × Json)
  differentialStates : List String
  equations : List (String × Except String Ast)
  inexactConstantColumns : List String
  invention : ValueInvention.Plan
  recurrences : List Recurrence.Plan
  /-- Recurrence members swept in binary32 (`checkFloat32`). -/
  float32 : List String
  deriving Inhabited

private partial def localizeParameters (aliases : Std.HashMap String String) : Json → Json
  | .str name => .str (aliases.getD name name)
  | .arr items => .arr (items.map (localizeParameters aliases))
  | .obj fields => Json.mkObj (fields.toArray.toList.map fun (key, value) =>
      (key, localizeParameters aliases value))
  | value => value

/-- A parent can read inline subsystem parameters by their dotted names.
Keep child equations out of the parent's template scope. An observation that
needs a child equation still has no static definition. -/
private def withSubsystemParameters (modelName : String) (component : Json) : Except String Json := do
  let .ok children := component.getObjVal? "subsystems" | return component
  let mut vars ← (← component.getObjVal? "variables").getObj?
  let children ← children.getObj?
  -- A local subsystem takes precedence over the top-level model (§4.8.4).
  let qualified := !children.contains modelName
  let mut aliases : Std.HashMap String String := {}
  for (childName, child) in children.toArray do
    for field in ["ref", "events", "subsystems", "index_set_rename"] do
      if (child.getObjVal? field).isOk then unsupported s!"subsystem {childName} uses {field}"
    for (name, decl) in (← (← child.getObjVal? "variables").getObj?).toArray do
      if (decl.getObjValAs? String "type").toOption == some "parameter" then
        let key := childName ++ "." ++ name
        if vars.contains key then throw s!"duplicate variable {key}"
        vars := vars.insert key decl
        if qualified then aliases := aliases.insert (modelName ++ "." ++ key) key
  let mut fields := (← component.getObj?).erase "subsystems"
  unless aliases.isEmpty do
    for field in ["equations", "operators"] do
      if let .ok value := component.getObjVal? field then
        fields := fields.insert field (localizeParameters aliases value)
  return .obj (fields.insert "variables" (.obj vars))

/-- Read one model. `imports` holds the definitions of its libraries
(`importedScope`); without it a model that imports any is refused. -/
def readModel (doc component : Json) (modelName : String)
    (imports : Option ImportedScope := none) : Except String Model := do
  for field in ["coupling", "subsystems"] do
    if (doc.getObjVal? field).isOk then unsupported s!"document uses {field}"
  let component ← withSubsystemParameters modelName component
  let importFields := if imports.isSome then [] else ["operator_imports", "expression_template_imports"]
  for field in ["events"] ++ importFields do
    if (component.getObjVal? field).isOk then unsupported s!"model uses {field}"
  let (importedTemplates, imported, admitted) := imports.getD ([], [], {})
  let params := callParams ((← Templates.definitionEntries component) ++ imported)
  let component := resolveOwnCalls params component
  let ownBodies := templateBodies component
  if imports.isSome then
    for expr in component.getObjValD "equations" :: ownBodies.map Prod.snd do
      for name in appliedNames expr do
        unless admitted.contains name do
          unsupported s!"operator {name} is not defined or imported"
  let templates := (← templateScope component importedTemplates) ++ importedTemplates
  let bodies := ownBodies ++ imported.map fun (name, entry) => (name, entry.getObjValD "body")
  let domain := doc.getObjValD "domain"
  if isFloat32 domain then refuseFloat32 "domain.element_type"
  let independent := (domain.getObjValAs? String "independent_variable").toOption.getD "t"
  let sets := (doc.getObjVal? "index_sets").toOption.getD (component.getObjValD "index_sets")
  let axes := sizedAxes sets
  let sizes := axes.map fun (name, size, _) => (name, size)
  let intervalAxes := axes.filterMap fun (name, _, isInterval) => if isInterval then some name else none
  let indexBindings ← Templates.raggedSetBindings sets
  let vars ← (← component.getObjVal? "variables").getObj?
  let mut parameters := []
  let mut shapes := []
  let mut float32 := []
  for (name, decl) in vars.toArray do
    let field := decl.getObjValD "shape"
    let shape ← if field.isNull then pure [] else (← field.getArr?).toList.mapM (·.getStr?)
    unless field.isNull do shapes := (name, shape) :: shapes
    -- Inline array data is only a shaped variable's value (esm-spec §6.3).
    if shape.isEmpty && (decl.getObjValD "default" matches .arr _) then
      throw s!"array_default_without_shape: {name}"
    if isFloat32 decl then float32 := name :: float32
    checkAngleUnit s!"variable {name}" decl
    if (decl.getObjValAs? String "type").toOption == some "parameter" then
      if (decl.getObjVal? "update").isOk then unsupported s!"parameter {name} has an update"
      parameters := (name, decl.getObjValD "default") :: parameters
  let declared := vars.toArray.toList.map Prod.fst ++
    ((doc.getObjValD "metaparameters").getObj?.toOption.map (·.toArray.toList.map Prod.fst)).getD []
  let mut producers := []
  let mut differentialStates := []
  let mut names := []
  let mut sides := []
  let mut defining : Std.HashMap String (List (Nat × Json × Json)) := {}
  for (eq, position) in (← (← component.getObjVal? "equations").getArr?).zipIdx do
    let lhs ← eq.getObjVal? "lhs"
    if let some name := differentialTarget lhs then
      checkDerivativeSubscripts declared lhs
      differentialStates := name :: differentialStates
    let rhs ← eq.getObjVal? "rhs"
    let defined ← definedUnknown bodies declared lhs rhs
    sides := (defined, lhs, rhs) :: sides
    if let some name := defined then
      unless ((← (Json.obj vars).getObjVal? name).getObjValAs? String "type").toOption == some "unknown" do
        throw s!"{name} is not a declared unknown"
      checkConstantUnits s!"equation {name}" rhs
      if !defining.contains name then names := name :: names
      defining := defining.insert name ((position, lhs, rhs) :: defining[name]?.getD [])
  let mut written : List (String × List (Nat × Json × Json)) := []
  for name in names do
    let several := (defining[name]?.getD []).reverse
    if let [(_, lhs, rhs)] := several then
      if ValueInvention.isProducer rhs then
        let rhs ← staticDefinition bodies name lhs rhs
        unless (appliedNames rhs).isEmpty do
          unsupported s!"{name} invents an index set with an applied operator"
        producers := rhs :: producers
        continue
    written := (name, several) :: written
  -- A variable whose shape is a ragged set holds one value per slot position
  -- (CONFORMANCE §5.5.8): the width of the set's padded `values` factor.
  let slotWidths := ((sets.getObj?.toOption.map (·.toArray.toList)).getD []).filterMap
    fun (name, decl) => do
      guard ((decl.getObjValAs? String "kind").toOption == some "ragged")
      let values ← (decl.getObjValAs? String "values").toOption
      let axis ← (shapes.lookup values).bind List.getLast?
      return (name, ← sizes.lookup axis)
  let rightSides := written.flatMap fun (name, several) => several.map fun (_, _, rhs) => (name, rhs)
  let constants := written.filterMap fun
    | (name, [(_, .str _, rhs)]) =>
      if operation rhs == "const" then some (name, rhs.getObjValD "value") else none
    | _ => none
  let declaredData := parameters.map Prod.fst ++ constants.map Prod.fst
  let nonconstant := Joins.nonconstantColumns sets (independent :: differentialStates) rightSides
  let readRhs := readExpression ⟨sets, shapes, declaredData, nonconstant⟩ templates params
  let equations := written.map fun (name, several) =>
    (name, several.map fun (position, lhs, rhs) => (⟨position, lhs, rhs, readRhs rhs⟩ : Equation))
  let whole := equations.filterMap fun
    | (name, [equation]) => if equation.isWhole then equation.value.toOption.map (name, ·) else none
    | _ => none
  let spans := inferShapes shapes whole ++ shapes
  let dims := spans.filterMap fun (name, axes) => (dimensions axes sizes).toOption.map fun dims =>
    (shapeKey name, .shaped dims [])
  let dims := dims ++ sizes.map fun (name, size) => (setKey name, .num (Float.ofNat size))
  let scope : Pieces.Scope :=
    ⟨spans, sizes, withScalars dims (independent :: parameters.map Prod.fst) whole⟩
  -- An undeclared unknown is an array if its cells or its definition say so.
  let undeclared := equations.filterMap fun (name, several) => do
    guard (several.any fun equation => !equation.lhs.getStr?.isOk ||
      (equation.value.toOption.bind (expressionDims · scope.dims |>.toOption.join)).any (!·.isEmpty))
    return name
  let arrays := Std.HashSet.ofList <|
    (spans.filter (!·.2.isEmpty)).map Prod.fst ++ undeclared.filter (spans.lookup · |>.isNone)
  sides.reverse.forM fun (defined, lhs, rhs) => checkBareArrays arrays defined lhs rhs
  let authored ← equations.mapM fun (name, several) => do
    let defined ← definition scope bodies readRhs name several
    return (name, several, do
      let defined ← defined
      return ({ rhs := ← Pieces.readNested scope 0 defined.rhs
                parts := ← defined.parts.mapM (Pieces.readNested scope 0) } : Pieces.Definition))
  let definitions := recurrenceDefinitions shapes (authored.map fun (name, _, defined) =>
    (name, defined.map (·.rhs)))
  let parts := authored.map fun (name, several, defined) =>
    (name, (several.map (·.position)).zip ((defined.toOption.map (·.parts)).getD []))
  let extent := fun set => sizes.lookup set
  let recurrences ← readRecurrences modelName extent parts definitions
  checkFloat32 float32 (vars.toArray.toList.map Prod.fst) recurrences extent definitions
  let bodyScope := BodyArrays.Scope.of sizes shapes
  let loweredEquations := authored.map fun (name, _, defined) =>
    (name, do lowerExpression spans name (← BodyArrays.read bodyScope (← defined).rhs))
  let invention ← ValueInvention.read sets (.obj vars) producers
  return {
    name := modelName
    independent
    sizes := sizes ++ slotWidths
    slotAxes := slotWidths.map Prod.fst
    intervalAxes
    indexBindings
    shapes
    parameters
    differentialStates
    equations := loweredEquations
    inexactConstantColumns := constants.filterMap fun (name, value) =>
      if hasInexactJoinInteger value then some name else none
    invention
    recurrences
    float32 }

private def Model.shape (model : Model) (name : String) : List String :=
  (model.shapes.lookup name).getD []

private def environment (model : Model) (atTime : Float) (overrides : Json) :
    Except String (List (String × Nat) × Env Float) := do
  let overrides ← if overrides.isNull then pure [] else (·.toArray.toList) <$> overrides.getObj?
  let mut exact := []
  let mut aliases := []
  let modelPrefix := model.name ++ "."
  for (key, value) in overrides do
    let qualified := (model.parameters.lookup key).isNone && key.startsWith modelPrefix
    let name := if qualified then String.ofList (key.toList.drop modelPrefix.length) else key
    unless (model.parameters.lookup name).isSome do throw s!"unknown parameter override {key}"
    if qualified then exact := (name, value) :: exact else aliases := (name, value) :: aliases
  -- §6.6.2 (Q-70): the flattened name is the exact hit and discards the bare
  -- alias claim on the same parameter.
  let resolved := exact ++ aliases.filter fun (name, _) => (exact.lookup name).isNone
  let parameterInputs := model.parameters.map fun (name, defaultValue) =>
    (name, (resolved.lookup name).getD defaultValue)
  let parameters ← parameterInputs.filterMapM fun (name, json) => do
    if json.isNull then return none
    let value ← evalResult (constVal (← Templates.constOf json))
    return some (name, value)
  let indexEnv := model.indexBindings ++
    (model.sizes.filter (fun (name, _) => !model.slotAxes.contains name)).map
      (fun (name, size) => (setKey name, .num (Float.ofNat size)))
  let (newSizes, derivedEnv) ← if model.invention.producers.isEmpty then pure ([], []) else do
    let constantArrays := model.equations.filterMap fun (name, rhs) => match rhs with
      | .ok (.const (.arr arr)) => (constVal (.arr arr)).toOption.map (name, ·)
      | _ => none
    let inline := parameters.map (fun (name, value) => ("inline_array_shape_mismatch", name, value))
    let constant := constantArrays.map (fun (name, value) => ("array_shape_mismatch", name, value))
    let data ← (inline ++ constant).filterMapM fun (code, name, value) => do
      let shape := model.shapes.lookup name
      if (dimensions (shape.getD []) model.sizes).isOk then
        return some (name, ← conformShape conformDims code name shape model.sizes value)
      else return none
    model.invention.materialize (data ++ indexEnv) (model.independent :: model.differentialStates)
  let sizes := newSizes ++ model.sizes
  let parameters ← parameters.mapM fun (name, value) => do
    return (name, ← conformShape conformDims "inline_array_shape_mismatch" name
      (model.shapes.lookup name) sizes value)
  let inexactColumns := model.inexactConstantColumns ++ parameterInputs.filterMap fun (name, json) =>
    if hasInexactJoinInteger json then some name else none
  let precisionFlags := inexactColumns.map fun name => (joinColumnPrecisionKey name, Val.num 0.0)
  let mut env : Env Float :=
    (model.independent, .num atTime) :: derivedEnv ++ parameters ++ indexEnv ++ precisionFlags
  -- Shape information can be needed even when an observed's value is never read.
  for (name, axes) in model.shapes do
    if let .ok dims := dimensions axes sizes then
      env := (shapeKey name, .shaped dims []) :: env
  let mut pending := model.equations
  for _ in [:pending.length] do
    let mut next := []
    for (name, rhs) in pending do
      if (env.lookup (shapeKey name)).isNone then
        if let .ok (some dims) := rhs.toOption.map (fun ast => expressionDims ast env)
            |>.getD (.ok none) then
          env := (shapeKey name, .shaped dims []) :: env
        else
          next := (name, rhs) :: next
    if next.isEmpty || next.length == pending.length then break
    pending := next.reverse
  return (sizes, env)

/-- The finished arrays of a recurrence, swept in the precision its members
declare. Extents a binary32 index could not count are refused. -/
private def sweepRecurrence (model : Model) (plan : Recurrence.Plan) (env : Env Float) :
    Except String (Except EvalError (List (String × Val Float))) := do
  let members ← plan.members.mapM fun m => do
    let some rhs := model.equations.lookup m.definition.name
      | unsupported s!"{m.definition.name} has no static definition"
    return (m.definition.name, ← rhs)
  if members.any (fun m => model.float32.contains m.1) then
    if model.sizes.any (·.2 > 2 ^ 24) then unsupported "binary32 recurrence over a large index set"
    let narrow := env.map fun (name, value) => (name, value.mapNumbers Float.toFloat32)
    return (Recurrence.evaluate plan.extents plan.axis members narrow).map
      (·.map fun (name, value) => (name, value.mapNumbers Float32.toFloat))
  return Recurrence.evaluate plan.extents plan.axis members env

/-- Resolve dependencies only when the AST evaluator reads them, preserving
lazy branches and surfacing a fault in a dependency at the requesting assertion.
The members of a recurrence group are computed together. -/
private partial def resolve (model : Model) (visiting : List String) (env : Env Float)
    (name : String) : Except String (Val Float × Env Float) := do
  if let some value := env.lookup name then return (value, env)
  if model.differentialStates.contains name then
    unsupported s!"requires integrated state {name}"
  if visiting.contains name then throw s!"observed_cycle: {name}"
  let some rhs := model.equations.lookup name | unsupported s!"{name} has no static definition"
  let plan := model.recurrences.find? fun plan => plan.members.any (·.definition.name == name)
  let (computing, result) ← match plan with
    | some plan => pure (plan.members.map (·.definition.name), ← sweepRecurrence model plan env)
    | none => pure ([name], (Esm.Expr.eval (← rhs) env).map fun value => [(name, value)])
  match result with
  | .error (.unbound dep) =>
    if (env.lookup dep).isNone &&
        ((model.equations.lookup dep).isSome || model.differentialStates.contains dep) then
      let (_, extended) ← resolve model (computing ++ visiting) env dep
      resolve model visiting extended name
    else
      throw (Templates.errorString (.eval (.unbound dep)))
  | _ =>
    let values ← (← evalResult result).mapM fun (name, value) => do
      return (name, ← conformShape broadcastToDims "array_shape_mismatch" name
        (model.shapes.lookup name) model.sizes value)
    let some value := values.lookup name | unsupported s!"{name} has no static definition"
    return (value, values ++ env)

def Model.value (model : Model) (name : String) (atTime : Float) (overrides : Json) :
    Except String (Val Float) := do
  let (sizes, initial) ← environment model atTime overrides
  let model := {model with sizes}
  -- §4.3.3: a consumer's guard cannot mask a separate array definition.
  -- Include inferred shapes, leaving scalar dependencies and branches lazy.
  let definitions := recurrenceDefinitions model.shapes model.equations
  let mut env := initial
  for dep in Recurrence.reachable (fun axis => sizes.lookup axis) definitions name do
    if let some (_ :: _) := variableDims env dep then
      let (_, extended) ← resolve model [] env dep
      env := extended
  let (value, _) ← resolve model [] env name
  return value

private def scalar (name : String) : Val Float → Except String Float
  | .num value => pure value
  | .inf negative => pure (Float.ofBits (if negative then 0xfff0000000000000 else 0x7ff0000000000000))
  | _ => unsupported s!"{name} does not have a scalar value"

private def localName (model : Model) (name : String) : String :=
  let modelPrefix := model.name ++ "."
  if name.startsWith modelPrefix then String.ofList (name.toList.drop modelPrefix.length) else name

private def assertionTarget (name : String) : Except String (String × List Int) := do
  match name.splitOn "[" with
  | [base] => return (base, [])
  | [base, indices] =>
    let [indices, ""] := indices.splitOn "]" | throw s!"invalid element name {name}"
    let subscripts ← (indices.splitOn ",").mapM fun token =>
      match token.trimAscii.toString.toInt? with
      | some i => pure i
      | none => throw s!"non-integral element subscript in {name}"
    return (base, subscripts)
  | _ => throw s!"invalid element name {name}"

private def coordinateSubscripts (model : Model) (name : String) (coords : Json) :
    Except String (List Int) := do
  let shape := model.shape name
  if shape.isEmpty then throw s!"assertion_rank_mismatch: {name} is not shaped"
  unless shape.all model.intervalAxes.contains do
    unsupported s!"coordinate sampling for {name} requires interval axes"
  let coords ← coords.getObj?
  for (axis, _) in coords.toArray do
    unless shape.contains axis do
      throw s!"assertion_coords_invalid: unknown coordinate axis {axis} for {name}"
  let sizes ← dimensions shape model.sizes
  (shape.zip sizes).mapM fun (axis, size) => do
    match coords.get? axis with
    | none =>
      unless size == 1 do throw s!"assertion_coords_invalid: coordinate {axis} is unpinned for {name}"
      return 1
    | some value =>
      let position ← number value
      let index ← evalResult (asInt (Float.ceil (position - 0.5)))
      unless 1 ≤ index ∧ index ≤ Int.ofNat size do
        throw s!"assertion_coords_invalid: coordinate {axis} outside 1..{size} for {name}"
      return index

private def reduceField (name op : String) (field : Val Float) : Except String Float := do
  let some (_, cells) := field.arrayData
    | throw s!"assertion_rank_mismatch: {name} is not shaped"
  let values ← cells.mapM (scalar name)
  let first :: rest := values | unsupported s!"{op} on an empty field"
  match op with
  | "min" => pure (rest.foldl fmin first)
  | "max" => pure (rest.foldl fmax first)
  | "mean" | "integral" => pure (values.foldl (· + ·) 0 / Float.ofNat values.length)
  | _ => unsupported s!"assertion reduction {op}"

/-- The values already computed for a request list, by variable, time and
overrides: the assertions on one array share its evaluation. -/
private structure CachedValue where
  value : Val Float
  indexed : Option (List Nat × Array (Val Float))

private abbrev ValueCache := List ((String × UInt64 × String) × CachedValue)

private def CachedValue.cell (cached : CachedValue) (indices : List Int) :
    Except EvalError (Val Float) := do
  if indices.isEmpty then return cached.value
  if let some (dims, cells) := cached.indexed then
    if indices.length == dims.length then
      let offset ← indexOffset 0 dims indices
      let some cell := cells[offset]? | throw (.typeError "index: inconsistent array extents")
      return cell
  indexCell cached.value indices

private def evalRequest (model : Model) (tests : Array Json) (request : Json) :
    StateT ValueCache (Except String) Json := do
  let testId ← request.getObjValAs? String "test_id"
  let idx ← request.getObjValAs? Nat "assertion_idx"
  let some test := tests.find? (fun test => (test.getObjValAs? String "id").toOption == some testId)
    | throw s!"unknown test {testId}"
  let assertions ← (← test.getObjVal? "assertions").getArr?
  let some assertion := if idx == 0 then none else assertions[idx - 1]?
    | throw s!"unknown assertion {testId}#{idx}"
  let (name, elements) ← assertionTarget (← assertion.getObjValAs? String "variable")
  let name := localName model name
  let atTime ← number (← assertion.getObjVal? "time")
  let coords := (assertion.getObjVal? "coords").toOption
  let reduce := (assertion.getObjValAs? String "reduce").toOption
  if coords.isSome && reduce.isSome || !elements.isEmpty && (coords.isSome || reduce.isSome) then
    throw s!"conflicting assertion selectors for {name}"
  if reduce.isSome && (model.shape name).isEmpty then
    throw s!"assertion_rank_mismatch: {name} is not shaped"
  if coords.isNone && reduce.isNone && elements.isEmpty && !(model.shape name).isEmpty then
    throw s!"assertion_rank_mismatch: {name} requires a field or element selector"
  let indices ← match coords with
    | some coords => coordinateSubscripts model name coords
    | none => pure elements
  let overrides := test.getObjValD "parameter_overrides"
  let key := (name, atTime.toBits, overrides.compress)
  let cached ← match (← get).lookup key with
    | some value => pure value
    | none =>
      let value ← model.value name atTime overrides
      let indexed := value.arrayData.map fun (dims, cells) => (dims, cells.toArray)
      let cached : CachedValue := ⟨value, indexed⟩
      modify ((key, cached) :: ·)
      pure cached
  let result ← match reduce with
    | some op => reduceField name op cached.value
    | none =>
      let cell ← evalResult (cached.cell indices)
      scalar name cell
  return .str (toString result.toBits)

private def evaluateRequests (doc : Json) (name : String) (requests : Json)
    (imports : Option ImportedScope := none) : Except String Json := do
  let component ← (← doc.getObjVal? "models").getObjVal? name
  let model ← readModel doc component name imports
  let tests ← (← component.getObjVal? "tests").getArr?
  return .arr (← ((← requests.getArr?).mapM (evalRequest model tests)).run' [])

def main : List String → IO UInt32
  | [path, name] => do
    let source ← IO.FS.readFile path
    let input ← (← IO.getStdin).readToEnd
    let run : ExceptT String IO Json := do
      let doc ← liftExcept (Json.parse source)
      let component ← liftExcept (do (← doc.getObjVal? "models").getObjVal? name)
      let imports ← importedScope ((System.FilePath.mk path).parent.getD ".") component
      liftExcept (evaluateRequests doc name (← liftExcept (Json.parse input)) imports)
    match ← run.run with
    | .ok values => IO.println values.compress; return 0
    | .error message => IO.eprintln message; return 1
  | _ => do
    IO.eprintln "usage: esm-lean static-assertions <document.esm> <model>"
    return 2

/-- One request per line, with failures returned in-band so the next request
can still be evaluated. The fixture and request shapes match the file mode. -/
def batch : List String → IO UInt32
  | [name] => do
    let stdin ← IO.getStdin
    let stdout ← IO.getStdout
    repeat
      let line ← stdin.getLine
      if line.isEmpty then break
      let result : Except String Json := do
        let input ← Json.parse line
        evaluateRequests (← input.getObjVal? "document") name (← input.getObjVal? "requests")
      let response := match result with
        | .ok values => Json.mkObj [("values", values)]
        | .error message => Json.mkObj [("error", .str message)]
      stdout.putStrLn response.compress
      stdout.flush
    return 0
  | _ => do
    IO.eprintln "usage: esm-lean static-assertions-jsonl <model>"
    return 2

/-- The recurrences of every model of a document, or its first defect. -/
private def recurrenceReport (doc : Json) : Except String Json := do
  let mut reports := []
  for (name, component) in (← (← doc.getObjVal? "models").getObj?).toArray do
    let model ← readModel doc component name
    for plan in model.recurrences do
      let axis := fun (m : Recurrence.Member) => m.frame.symbols.getD plan.axis ""
      reports := (match plan.members with
        | [m] =>
          let (lag, proven) := m.lagReport
          Json.mkObj [("var", .str m.definition.name), ("axis", .str (axis m)),
            ("max_lag", toJson lag), ("lag_proven", .bool proven)]
        | members => Json.mkObj [("group", toJson (members.map (·.definition.name))),
            ("axis", toJson (members.head?.map axis))]) :: reports
  return .arr reports.reverse.toArray

def recurrences : List String → IO UInt32
  | [] => do
    let input ← (← IO.getStdin).readToEnd
    match (Json.parse input).bind Json.getArr? with
    | .error message => IO.eprintln message; return 1
    | .ok documents =>
      let reports := documents.map fun doc => match recurrenceReport doc with
        | .ok report => Json.mkObj [("recurrences", report)]
        | .error message =>
          let (code, path) := match message.splitOn ": " with
            | code :: path :: _ => (code, if path.startsWith "/" then some path else none)
            | _ => (message, none)
          Json.mkObj [("code", .str code), ("path", toJson path), ("message", .str message)]
      IO.println (Json.arr reports).compress
      return 0
  | _ => do
    IO.eprintln "usage: esm-lean recurrences < <documents.json>"
    return 2

end Adapter.Static
