import Adapter.LibraryPath
import Adapter.Rewrite
import Esm.Coupling.Import
import Esm.Rewrite.Imports

/-! Coupling libraries and `coupling_import` for the flatten adapter
(esm-spec §10.9-§10.11). The JSON is read into the shapes of
`Esm.Coupling.Import`, whose proven checks decide every refusal; the
expansion rewrites each §10.10.2 occurrence site with `Import.substitute`. -/

namespace Adapter.CouplingImports

open Esm.Document (Json)
open Esm.Rewrite.Imports (Failure entries get set string?)
open Esm.Coupling

private def codeName : Import.Code → String
  | .illegalPayload => "coupling_library_illegal_payload"
  | .nestedImport => "coupling_library_nested_import"
  | .edgeUnknownRole => "coupling_edge_unknown_role"
  | .roleUnused => "coupling_role_unused"
  | .unknownRole => "coupling_import_unknown_role"
  | .roleUnbound => "coupling_import_role_unbound"
  | .bindNotAComponent => "coupling_import_bind_not_a_component"

private def isLibrary (document : Json) : Bool := (get document "coupling_roles").isSome

/-- Rewrite every reference of an expression: strings, the single and list
child fields, and the `bindings` values of an `apply_operator` node. -/
private partial def mapExpr (f : String → String) : Json → Json
  | .str name => .str (f name)
  | .obj fields =>
    let operator := fields.lookup "op"
    .obj (fields.map fun (key, value) =>
      if ["lower", "upper", "expr", "filter", "key"].contains key then (key, mapExpr f value)
      else if ["args", "values"].contains key then
        match value with
        | .arr items => (key, .arr (items.map (mapExpr f)))
        | other => (key, other)
      else if key == "bindings" && operator == some (.str "apply_operator") then
        match value with
        | .obj bindings => (key, .obj (bindings.map fun (name, child) => (name, mapExpr f child)))
        | other => (key, other)
      else (key, value))
  | other => other

private def mapString (f : String → String) : Json → Json
  | .str name => .str (f name)
  | other => other

private def mapField (node : Json) (key : String) (f : Json → Json) : Json :=
  match get node key with
  | some value => set node key (f value)
  | none => node

private def mapArray (f : Json → Json) : Json → Json
  | .arr items => .arr (items.map f)
  | other => other

/-- §10.10.2: rewrite the structural references of an edge with `structural`,
the `translate` endpoints with `endpoint`, and the references inside its
expressions and on an affect's left side with `expression`. A `translate`
endpoint may be bare (§10.2), and a bare one is relative to `systems[0]` or
`systems[1]`, not a role; a bare affect left side or expression operand, `_var`
included, is not a system reference. -/
private def mapEdge (structural endpoint expression : String → String) (edge : Json) : Json :=
  let affect (node : Json) : Json :=
    mapField (mapField node "lhs" (mapString expression)) "rhs" (mapExpr expression)
  match get edge "type" >>= string? with
  | some "variable_map" =>
    let edge := mapField (mapField edge "from" (mapString structural)) "to" (mapString structural)
    match get edge "transform" with
    | some (.obj _) => mapField edge "transform" (mapExpr expression)
    | _ => edge
  | some "couple" =>
    let edge := mapField edge "systems" (mapArray (mapString structural))
    mapField edge "connector" fun connector =>
      mapField connector "equations" <| mapArray fun equation =>
        let equation := mapField (mapField equation "from" (mapString structural)) "to"
          (mapString structural)
        mapField equation "expression" (mapExpr expression)
  | some "operator_compose" =>
    let edge := mapField edge "systems" (mapArray (mapString structural))
    mapField edge "translate" fun
      | .obj pairs => .obj (pairs.map fun (key, value) =>
          (endpoint key, match value with
            | .str name => .str (endpoint name)
            | .obj _ => mapField value "var" (mapString endpoint)
            | other => other))
      | other => other
  | some "event" =>
    let edge := mapField edge "conditions" (mapArray (mapExpr expression))
    let edge := mapField edge "affects" (mapArray affect)
    let edge := mapField edge "affect_neg" (mapArray affect)
    mapField edge "trigger" fun trigger =>
      if (get trigger "type" >>= string?) == some "condition" then
        mapField trigger "expression" (mapExpr expression)
      else trigger
  | _ => edge

private def markedString (s : String) : List String :=
  if s.startsWith "\u0000" then [(s.drop 1).toString] else []

private partial def marked : Json → List String
  | .str s => markedString s
  | .arr items => items.flatMap marked
  | .obj fields => fields.flatMap (marked ∘ Prod.snd)
  | _ => []

/-- A reference that can carry a role: not the placeholder `_var` (§4.9.1,
which names a variable of `systems[1]`, not a system), and, where `scopedOnly`,
scoped (contains a `.`). -/
private def roleSite (scopedOnly : Bool) (ref : String) : Bool :=
  ref != "_var" && (!scopedOnly || ref.contains '.')

/-- The top-level segment at each occurrence site: every structural
reference, and each `translate` endpoint, affect left side and expression
reference that is scoped; never `_var`. `mapEdge` visits exactly the sites, so the segments are
read back from a rewrite that marks each one. -/
private def segments (edge : Json) : List String :=
  let mark (scopedOnly : Bool) (ref : String) : String :=
    if roleSite scopedOnly ref then "\u0000" ++ (Import.split ref).1 else ""
  let mapped := mapEdge (mark false) (mark true) (mark true) edge
  -- `marked` reads values only; a `translate` key is a site too.
  let keys := match get mapped "type" >>= string?, get mapped "translate" with
    | some "operator_compose", some (.obj pairs) => pairs.flatMap (markedString ∘ Prod.fst)
    | _, _ => []
  marked mapped ++ keys

/-- §10.10.2: substitute the roles of `bind` at every occurrence site, and
nowhere else. -/
private def substituteEdge (bind : List (String × String)) : Json → Json :=
  let at_ (scopedOnly : Bool) (ref : String) : String :=
    if roleSite scopedOnly ref then Import.substitute bind ref else ref
  mapEdge (at_ false) (at_ true) (at_ true)

private def readEdge (edge : Json) : Import.Edge :=
  { type := (get edge "type" >>= string?).getD ""
    operatorImports := (get edge "operator_imports").isSome
    segments := segments edge }

private def readLibrary (document : Json) : Import.Library :=
  let keys := match document with
    | .obj fields => fields.map Prod.fst
    | _ => []
  let roles := match get document "coupling_roles" with
    | some (.obj fields) => fields.map Prod.fst
    | _ => []
  let edges := match get document "coupling" with
    | some (.arr items) => items.map readEdge
    | _ => []
  { keys, roles, edges }

/-- §10.9: refuse an impure or malformed coupling library. -/
def checkLibrary (where_ : String) (document : Json) : Except Failure Unit :=
  (Import.checkLibrary (readLibrary document)).mapError fun code => ⟨codeName code, where_⟩

private instance : Inhabited Esm.Scoping.System := ⟨.mk [] []⟩

private partial def systemOf : Json → Esm.Scoping.System
  | .obj fields =>
    let children := match fields.lookup "subsystems" with
      | some (.obj subsystems) => subsystems.map fun (key, child) => (key, systemOf child)
      | _ => []
    .mk [] children
  | _ => .mk [] []

/-- §10.10.1: walk a `bind` value through the resolved document's top-level
components and nested `subsystems`; data sources are never components. The
parser refuses a repeated object key and the loader `duplicate_component_key`,
so the tree meets `Import.walk_component_iff`'s distinct-key hypotheses; its
no-`.` hypothesis is `dotted_declaration_key`. -/
private def isComponent (document : Json) (value : String) : Bool :=
  let components (key : String) := match get document key with
    | some (.obj components) => components.map fun (name, child) => (name, systemOf child)
    | _ => []
  let tree : Esm.Scoping.Document :=
    { models := components "models", reactionSystems := components "reaction_systems" }
  !value.isEmpty && Import.walk tree.system (Esm.Scoping.segments value)

private def readFailure (detail : String) : Failure := ⟨"coupling_import_unresolved", detail⟩

/-- Load a coupling-library file the way a document is loaded. -/
def loadLibrary (path : System.FilePath) : IO (Except Failure Json) := do
  try
    return (← Rewrite.loadSource path).mapError (fun error => readFailure error.detail)
  catch error => return .error (readFailure s!"{path}: {error}")

/-- §10.10.3: replace every `coupling_import` entry of `resolved` (the
document the flattener reads) and `authored` with the edges of its library,
bound to its `bind` map, in the position of the entry. Return the expanded
indices whose transforms resolve after the rewrite fixpoint. -/
def expand (file : System.FilePath) (resolved authored : Json) :
    IO (Except Failure (Json × Json × Std.HashSet Nat)) := do
  let .some (.arr coupling) := get resolved "coupling" | return .ok (resolved, authored, {})
  let .some (.arr authoredCoupling) := get authored "coupling" | return .ok (resolved, authored, {})
  if coupling.length != authoredCoupling.length then return .ok (resolved, authored, {})
  let dir := file.parent.getD "."
  let mut expanded : List Json := []
  let mut expandedAuthored : List Json := []
  let mut deferred : Std.HashSet Nat := {}
  let mut index := 0
  for (entry, authoredEntry) in coupling.zip authoredCoupling do
    unless (get entry "type" >>= string?) == some "coupling_import" do
      expanded := entry :: expanded
      expandedAuthored := authoredEntry :: expandedAuthored
      index := index + 1
      continue
    let some ref := get entry "ref" >>= string? | return .error (readFailure "coupling_import has no ref")
    -- A value that is not a string names no component; `""` is never one,
    -- so it keeps its key for the role checks.
    let bind : List (String × String) := match get entry "bind" with
      | some (.obj pairs) => pairs.map fun (key, value) => (key, (string? value).getD "")
      | _ => []
    let path ← match ← (LibraryPath.resolve dir ref).run with
      | .ok path => pure path
      | .error error => return .error (readFailure error)
    let library ← match ← loadLibrary path with
      | .ok library => pure library
      | .error error => return .error error
    unless isLibrary library do return .error ⟨"coupling_import_not_library", ref⟩
    if let .error error := checkLibrary ref library then return .error error
    let roles := (readLibrary library).roles
    if let .error code := Import.checkBind roles bind (isComponent resolved) then
      return .error ⟨codeName code, ref⟩
    let .some (.arr edges) := get library "coupling" | return .error ⟨codeName .illegalPayload, ref⟩
    let edges := edges.map (substituteEdge bind)
    for edge in edges do
      if let some (.obj _) := get edge "transform" then
        deferred := deferred.insert index
      index := index + 1
    expanded := edges.reverse ++ expanded
    expandedAuthored := edges.reverse ++ expandedAuthored
  return .ok (set resolved "coupling" (.arr expanded.reverse), set authored "coupling" (.arr expandedAuthored.reverse), deferred)

end Adapter.CouplingImports
