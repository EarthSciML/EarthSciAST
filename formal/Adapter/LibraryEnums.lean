import Adapter.Doc
import Esm.Rewrite.Imports

/-! File-local enum lowering and reference-preserving specialization at an
operator-library edge (esm-spec §9.3, §9.6.4 rule 3 and §9.7.5). -/

namespace Adapter.LibraryEnums

open Esm.Document (Json)
open Esm.Rewrite (sameValue)
open Esm.Rewrite.Imports

abbrev Symbols := List (String × String)

private def parameterNames (definition : Json) : List String :=
  (get definition "params").map strings |>.getD []

private def nameValue (params : List String) (symbols : Symbols) (name : String) : Option String :=
  if params.contains name then symbols.lookup name else some name

private def keyedExpressions (key : String) : Bool := key == "bindings" || key == "ranges"

private def mapFields {m : Type → Type} [Monad m] (visit : Json → m Json) (fields : Entries) : m Entries :=
  fields.mapM fun (key, value) => do
    if key == "attrs" then return (key, value)
    if let .obj items := value then
      if keyedExpressions key then
        return (key, .obj (← items.mapM fun (name, entry) => return (name, ← visit entry)))
    return (key, ← visit value)

private partial def containsEnum : Json → Bool
  | .arr values => values.any containsEnum
  | .obj fields => (fields.lookup "op" >>= string?) == some "enum" ||
      fields.any fun (key, value) =>
        if key == "attrs" then false
        else if keyedExpressions key then (objectFields value).any (containsEnum ∘ Prod.snd)
        else containsEnum value
  | _ => false

/-- Repeated values are invalid even when no definition reads the enum. -/
def checkBlock (source : String) (enums : Json) : Except Failure Unit := do
  for (name, entry) in objectFields enums do
    let mut seen : Std.HashMap Int String := {}
    for (symbol, value) in objectFields entry do
      let .num (.int integer) := value | continue
      if let some earlier := seen[integer]? then
        throw ⟨"enum_duplicate_value", s!"{source}: enums/{name}: {earlier} and {symbol} both map to {integer}"⟩
      seen := seen.insert integer symbol

private partial def lowerNodes (enums : Json) (params : List String) (symbols : Symbols) :
    Json → Except Failure Json
  | .arr values => return .arr (← values.mapM (lowerNodes enums params symbols))
  | node@(.obj fields) => do
    if (fields.lookup "op" >>= string?) == some "enum" then
      let some (.arr [.str name, .str symbol]) := fields.lookup "args" | return node
      let some name := nameValue params symbols name | return node
      let some symbol := nameValue params symbols symbol | return node
      let some (.obj members) := get enums name | throw ⟨"unknown_enum", name⟩
      let some (.num (.int value)) := members.lookup symbol
        | throw ⟨"unknown_enum_symbol", s!"{name}.{symbol}"⟩
      return .obj [("op", .str "const"), ("args", .arr []), ("value", .num (.int value))]
    return .obj (← mapFields (lowerNodes enums params symbols) fields)
  | leaf => pure leaf

/-- Resolve enum nodes in one body. A parameter with no known string binding
remains open for a later call site. -/
def lowerBody (enums : Json) (params : List String) (symbols : Symbols) (body : Json) :
    Except Failure Json :=
  if containsEnum body then lowerNodes enums params symbols body else pure body

private def atDefinition (owner : String) (failure : Failure) : Failure :=
  { failure with detail := s!"{owner}: {failure.detail}" }

def lowerOwnBodies (origin : String) (enums : Json) (definitions : Entries) :
    Except Failure Entries :=
  definitions.mapM fun (name, entry) => do
    let some body := get entry "body" | return (name, entry)
    let body ← (lowerBody enums (parameterNames entry) [] body).mapError (atDefinition s!"{origin}, {name}")
    return (name, set entry "body" body)

private def dependencies (definition : Json) : List String :=
  (referenceSites ((get definition "body").getD .null)).filterMap (fun site => get site "name" >>= string?)

private def enumDefinitions (definitions : Entries) : Std.HashSet String := Id.run do
  let links := definitions.map fun (name, entry) => (name, dependencies entry)
  let mut relevant := definitions.foldl (init := ({} : Std.HashSet String)) fun names (name, entry) =>
    if (get entry "body").any containsEnum then names.insert name else names
  for _ in definitions do
    let next := links.foldl (init := relevant) fun names (name, children) =>
      if children.any names.contains then names.insert name else names
    if next.size == relevant.size then break
    relevant := next
  return relevant

private structure Instance where
  definition : String
  symbols : Symbols
  deriving BEq, Hashable

private structure Candidate where
  placeholder : String
  body : Json

private structure Specializations where
  known : Std.HashMap Instance (Option String) := {}
  byDefinition : Std.HashMap String (List Candidate) := {}

private abbrev Specialize := StateT Specializations (Except Failure)

private structure Library where
  origin : String
  enums : Json
  definitions : Entries
  relevant : Std.HashSet String

mutual

private partial def specializeRefs (lib : Library) (params : List String) (symbols : Symbols) :
    Json → Specialize Json
  | .arr values => return .arr (← values.mapM (specializeRefs lib params symbols))
  | .obj fields => do
    let node := Json.obj (← mapFields (specializeRefs lib params symbols) fields)
    if (fields.lookup "op" >>= string?) != some "apply_operator" then return node
    let some name := fields.lookup "name" >>= string? | return node
    unless lib.relevant.contains name do return node
    let some definition := lib.definitions.lookup name | return node
    let bindings := (fields.lookup "bindings").map objectFields |>.getD []
    let bound := (parameterNames definition).filterMap fun param => do
      let value ← bindings.lookup param >>= string? >>= nameValue params symbols
      return (param, value)
    if bound.isEmpty then return node
    let some placeholder ← specializeInstance lib name definition bound | return node
    return set node "name" (.str placeholder)
  | leaf => pure leaf

private partial def specializeInstance (lib : Library) (name : String) (definition : Json)
    (symbols : Symbols) : Specialize (Option String) := do
  let key : Instance := ⟨name, symbols⟩
  if let some saved := (← StateT.get).known[key]? then return saved
  let body := (get definition "body").getD .null
  let params := parameterNames definition
  let lowered ← (lowerBody lib.enums params symbols body).mapError (atDefinition s!"{lib.origin}, {name}")
  let changed ← specializeRefs lib params symbols lowered
  let state ← StateT.get
  if sameValue body changed then
    modify fun state => { state with known := state.known.insert key none }
    return none
  -- A control character cannot occur in an operator identifier. Placeholders
  -- remain internal until child variants have been assigned their final names.
  let placeholder := String.singleton (Char.ofNat 31) ++ toString state.known.size
  let candidates := state.byDefinition[name]?.getD []
  modify fun state => {
    known := state.known.insert key (some placeholder)
    byDefinition := state.byDefinition.insert name (⟨placeholder, changed⟩ :: candidates) }
  return some placeholder

end

private partial def repoint (names : Std.HashMap String String) : Json → Json
  | .arr values => .arr (values.map (repoint names))
  | .obj fields =>
    .obj (fields.map fun (key, value) =>
      if key == "attrs" then (key, value)
      else if key == "name" && (fields.lookup "op" >>= string?) == some "apply_operator" then
        (key, ((string? value >>= fun symbol => names[symbol]?).map Json.str).getD value)
      else if let .obj items := value then
        if keyedExpressions key then (key, .obj (items.map fun (name, item) => (name, repoint names item)))
        else (key, repoint names value)
      else (key, repoint names value))
  | leaf => leaf

private partial def sortJson : Json → Json
  | .arr values => .arr (values.map sortJson)
  | .obj fields => .obj (Esm.Document.Source.sortKeys (fields.map fun (key, value) => (key, sortJson value)))
  | leaf => leaf

private def freshName (entries : Entries) (name : String) : String := go (entries.length + 1) name
where
  go : Nat → String → String
    | 0, candidate => candidate
    | fuel + 1, candidate =>
      if (entries.lookup candidate).isSome then go fuel (candidate ++ "_") else candidate

private structure Placement where
  entries : Entries
  names : Std.HashMap String String := {}
  done : Std.HashSet String := {}
  deriving Inhabited

private partial def place (specializations : Specializations) (state : Placement) (name : String) : Placement := Id.run do
  if state.done.contains name then return state
  let some entry := state.entries.lookup name | return state
  let state := (dependencies entry).foldl (place specializations) state
  let mut state := { state with done := state.done.insert name }
  let candidates := (specializations.byDefinition[name]?.getD []).map fun candidate =>
    let body := repoint state.names candidate.body
    (candidate.placeholder, body, Doc.render (sortJson body))
  let bodies := ((candidates.map (·.2.2)).mergeSort (fun a b => decide (a ≤ b))).eraseDups
  for (encoding, index) in bodies.zipIdx do
    let variant := freshName state.entries s!"{name}.variant{index + 1}"
    let some (_, body, _) := candidates.find? (fun (_, _, bytes) => bytes == encoding) | continue
    let defines := (get entry "defines").getD (.str name)
    let declaration := set (set (set entry "body" body) "defines" defines) "reference_only" (.bool true)
    let names := candidates.foldl (init := state.names) fun names (placeholder, _, bytes) =>
      if bytes == encoding then names.insert placeholder variant else names
    state := { state with entries := state.entries ++ [(variant, declaration)], names }
  return state

/-- Lower symbols bound by this library's own references. The registry must
already have been checked for cycles. Original definitions retain their open
bodies for callers in another file. -/
def specializeOwnCalls (origin : String) (enums : Json) (definitions : Entries) (own : List String) :
    Except Failure Entries := do
  let relevant := enumDefinitions definitions
  if relevant.isEmpty then return definitions
  let lib := ⟨origin, enums, definitions, relevant⟩
  let run : Specialize Entries := definitions.mapM fun (name, entry) => do
    unless own.contains name && relevant.contains name do return (name, entry)
    let some body := get entry "body" | return (name, entry)
    return (name, set entry "body" (← specializeRefs lib (parameterNames entry) [] body))
  let (lowered, instances) ← run.run {}
  let placed := definitions.foldl (fun state (name, _) => place instances state name) ⟨definitions, {}, {}⟩
  return placed.entries.map fun (name, entry) => match lowered.lookup name with
    | some entry => (name, set entry "body" (repoint placed.names ((get entry "body").getD .null)))
    | none => (name, entry)

end Adapter.LibraryEnums
