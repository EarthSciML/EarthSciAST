import Adapter.OperatorImports
import Adapter.CouplingRewrite
import Esm.Document.Source.MarkdownDoc
import Esm.Document.Source.TypstDoc

/-! Local subsystem mounts (esm-spec §4.7 and §9.7.10). Close and lower each
file in its own vocabulary, then rename and merge its axes at the edge. -/

namespace Adapter.SubsystemMounts

open Esm.Document (Json)
open Esm.Rewrite
open Esm.Rewrite.Imports
open System (FilePath)

abbrev ScopePath := List String
abbrev Additions := List (ScopePath × List Json)
abbrev LowerMounted := (resolved authored : Json) → List CouplingRewrite.Transform →
  Except Failure (Json × List (Nat × Json))

private structure LoaderState where
  visited : List ScopePath := []
  expectedTargets : List ScopePath := []

private abbrev Loader := StateT LoaderState (ExceptT Failure IO)

private structure Source where
  path : FilePath
  identity : String

private inductive Kind where
  | model | reaction
  deriving BEq

private def sectionName : Kind → String
  | .model => "models"
  | .reaction => "reaction_systems"

private def kindOf (component : Json) : Kind :=
  if (get component "species").isSome || (get component "reactions").isSome then .reaction
  else .model

private structure Target where
  kind : Kind
  name : String
  path : Option ScopePath
  edgeImports : List Json
  laterImports : List Json
  inheritedRules : Entries
  inheritedAxes : Entries
  transforms : List CouplingRewrite.Transform

private structure AxisOwner where
  file : String
  -- The first edge out of this file can rename its own axes.
  edge : Option String := none

private structure FileScope where
  document : Json
  ownAxes : List String
  axisOwners : List (String × AxisOwner)
  transforms : List (Nat × Json)

private structure ComponentScope where
  path : Option ScopePath
  -- Use the authored path within the physical file for mount diagnostics.
  localPath : ScopePath
  ownInjection : List Json := []
  inheritedRules : Entries := []
  /-- The component a mount selects, whose surrounding definitions come from
  another file. -/
  enters : Bool := false

private def childScope (scope : ComponentScope) (name : String) : ComponentScope :=
  { path := scope.path.map (· ++ [name]), localPath := scope.localPath ++ [name],
    inheritedRules := scope.inheritedRules }

private def liftResult {α : Type} (result : Except Failure α) : Loader α :=
  match result with
  | .ok value => pure value
  | .error error => throw error

private def liftMeta {α : Type} (result : Except Metaparameters.Error α) : Loader α :=
  liftResult (result.mapError fun error => ⟨error.code, error.detail⟩)

private def readError (detail : String) : Failure :=
  ⟨"unresolved_subsystem_ref", detail⟩

private def canonicalPath (path : FilePath) : IO (Except Failure FilePath) := do
  try return .ok (← IO.FS.realPath path)
  catch error => return .error (readError s!"{path}: {error}")

private def resolveRef (source : Source) (ref : String) : Loader Source := do
  let relative := FilePath.mk ref
  let ref ← if source.identity.startsWith "esm:" && !ref.startsWith "esm:" && !relative.isAbsolute then
    match relative.components.filter (· != ".") with
    | [name] => pure ("esm:std/" ++ name)
    | _ => throw (readError ref)
  else pure ref
  if ref.contains ':' && !ref.startsWith "esm:" then
    throw (readError s!"URL refs are unavailable: {ref}")
  let result ← (LibraryPath.resolve (source.path.parent.getD ".") ref).run
  let path ← liftResult (result.mapError readError)
  let canonical ← liftResult (← canonicalPath path)
  return ⟨canonical, if ref.startsWith "esm:" then ref else canonical.toString⟩

private def required (value : Option Json) (detail : String) : Except String Json :=
  match value with
  | some value => .ok value
  | none => .error detail

/-- §4.9.1.4: models and reaction systems share one top-level namespace. -/
def checkComponentKeys (document : Json) : Except Failure Unit := do
  -- §4.9.1.5 (Q-133): the independent variable is an identifier with no `.`.
  if let some time := get document "domain" >>= (get · "independent_variable") >>= string? then
    if time.contains '.' then throw ⟨"dotted_independent_variable", "/domain/independent_variable"⟩
  let models := entries document "models"
  if let some (name, _) := (entries document "reaction_systems").find?
      (fun (name, _) => models.any (·.1 == name)) then
    let token := (name.replace "~" "~0").replace "/" "~1"
    throw ⟨"duplicate_component_key", s!"/reaction_systems/{token}"⟩

/-- §4.9.1.3 (Q-124) and §4.9.1.6: a key that scoped references walk never
contains `.` and is never empty. -/
def checkWalkedKeys (path field : String) (decls : Entries) : Except Failure Unit := do
  if decls.any (fun (key, _) => key.isEmpty) then
    throw ⟨"empty_declaration_key", s!"{path}/{field}/"⟩
  if let some (key, _) := decls.find? (fun (key, _) => key.contains '.') then
    throw ⟨"dotted_declaration_key", s!"{path}/{field}/{key}"⟩

private partial def checkDottedKeysIn (path : String) (node : Json) : Except Failure Unit := do
  for field in ["variables", "species", "parameters"] do
    checkWalkedKeys path field (entries node field)
  let subsystems := entries node "subsystems"
  checkWalkedKeys path "subsystems" subsystems
  for (name, child) in subsystems do
    checkDottedKeysIn s!"{path}.{name}" child

/-- Check the authored keys before coupling injection paths are split on dots.
Flattening checks map shapes on the resolved document. -/
def checkDottedDeclarationKeys (document : Json) : Except Failure Unit := do
  for field in ["models", "reaction_systems", "coupling_roles"] do
    checkWalkedKeys "" field (entries document field)
  for (name, node) in CouplingRewrite.components document do
    checkDottedKeysIn name node

private def readDocument (source : Source) : IO (Except Failure Json) := do
  try
    let input ← IO.FS.readFile source.path
    let parsed := match source.path.extension with
      | some "md" => required (Esm.Document.Source.Md.parseMd input) "invalid ESM Markdown"
      | some "typ" => required (Esm.Document.Source.Typ.parseTyp input) "invalid ESM Typst"
      | _ => OrderedJson.parse input
    return do
      let raw ← parsed.mapError (fun error => readError s!"{source.path}: {error}")
      checkComponentKeys raw
      checkDottedDeclarationKeys raw
      pure (Doc.spellRules false raw (omitFaqDefaults := false))
  catch error => return .error (readError s!"{source.path}: {error}")

private def selectComponent (source : Source) (document edge : Json) (expected : Option Kind) :
    Loader (Kind × String) := do
  if (get document "operators").isSome then
    throw ⟨"subsystem_ref_is_operator_library", source.path.toString⟩
  if (get document "coupling_roles").isSome || (get document "kind" >>= string?) == some "coupling_library" then
    throw ⟨"subsystem_ref_is_coupling_library", source.path.toString⟩
  unless (get document "esm" >>= string?).isSome && (get document "metadata").isSome &&
      (get document "kind").isNone do
    throw (readError s!"{source.path}: expected a component file with esm and metadata")
  let components := [Kind.model, .reaction].flatMap fun kind =>
    (entries document (sectionName kind)).map fun (name, _) => (kind, name)
  let model := get edge "model"
  let reaction := get edge "reaction_system"
  if model.isSome && reaction.isSome then throw (readError s!"{source.path}: multiple component selectors")
  if let some (kind, selector) := (model.map (Kind.model, ·)).orElse (fun _ => reaction.map (Kind.reaction, ·)) then
    let .str name := selector | throw (readError s!"{source.path}: component selector must be a string")
    if expected.any (· != kind) || !components.contains (kind, name) then
      throw (readError s!"{source.path}: unknown component {name}")
    return (kind, name)
  let candidates := components.filter fun (kind, _) => expected.all (· == kind)
  match candidates with
  | [(kind, name)] =>
    if expected.any (· != kind) then throw (readError s!"{source.path}: component has the wrong kind")
    return (kind, name)
  | [] => throw (readError s!"{source.path}: no model or reaction system")
  | _ =>
    if expected == some .reaction then throw (readError s!"{source.path}: multiple reaction systems")
    throw ⟨"ambiguous_subsystem_ref", source.path.toString⟩

private def imports (node : Json) : Except Failure (List Json) :=
  match get node "operator_imports" with
  | none => .ok []
  | some (.arr rules) => .ok rules
  | _ => .error ⟨"invalid_document", "operator_imports must be an array"⟩

private def anchorImport (source : Source) (item : Json) : Except Failure Json := do
  let some (.str ref) := get item "ref"
    | throw ⟨"invalid_document", "mount operator import has no ref"⟩
  let path := FilePath.mk ref
  if ref.contains ':' || path.isAbsolute then return item
  if source.identity.startsWith "esm:" then
    match path.components.filter (· != ".") with
    | [name] => return set item "ref" (.str ("esm:std/" ++ name))
    | _ => throw ⟨"operator_import_unresolved", ref⟩
  return set item "ref" (.str ((source.path.parent.getD ".") / path).toString)

private def atPath (additions : Additions) (path : Option ScopePath) : List Json :=
  additions.flatMap fun (target, rules) => if some target == path then rules else []

private def scopeFor (additions : Additions) (mount : Option Target) (kind : Kind) (name : String) :
    ComponentScope :=
  let (path, injected, inheritedRules) := match mount with
    | none => (some [name], [], [])
    | some target =>
      if target.kind == kind && target.name == name then
        (target.path, target.edgeImports ++ target.laterImports, target.inheritedRules)
      else (none, [], [])
  -- The edge has already picked up its target's coupling injections. Do not
  -- pick them up a second time when entering the physical file at its alias.
  { path, localPath := [name],
    ownInjection := if mount.isSome then injected else atPath additions path, inheritedRules,
    enters := !inheritedRules.isEmpty }

private def childWithAdditions (additions : Additions) (scope : ComponentScope) (name : String) :
    ComponentScope :=
  let child := childScope scope name
  { child with ownInjection := atPath additions child.path }

private def updateEntries (node : Json) (key : String) (values : Entries) : Json :=
  if values.isEmpty && (get node key).isNone then node else set node key (.obj values)

private partial def decorate (additions : Additions) (scope : ComponentScope) (node : Json) :
    Except Failure Json := do
  if (get node "ref").isSome then return node
  let injected := scope.ownInjection
  let node ← if injected.isEmpty then pure node
    else pure (set node "operator_imports" (.arr ((← imports node) ++ injected)))
  let children ← (entries node "subsystems").mapM fun (name, child) => do
    return (name, ← decorate additions (childWithAdditions additions scope name) child)
  return updateEntries node "subsystems" children

private def readRenames (edge : Json) : Except Failure Renames := do
  let .obj authored := (get edge "index_set_rename").getD (.obj [])
    | throw ⟨"operator_import_rename_invalid", "index_set_rename"⟩
  authored.mapM fun (name, value) => do
    let .str target := value | throw ⟨"operator_import_rename_invalid", name⟩
    unless validIdentifier target do throw ⟨"operator_import_rename_invalid", target⟩
    return (name, target)

private def checkRenames (renames : Renames) (ownAxes : List String) (allAxes : Entries) :
    Except Failure Unit := do
  for (name, _) in renames do
    unless ownAxes.contains name do throw ⟨"subsystem_index_set_rename_unknown_name", name⟩
  let targets := allAxes.map fun (name, _) => (renames.lookup name).getD name
  unless targets.eraseDups.length == targets.length do
    throw ⟨"operator_import_rename_collision", ", ".intercalate targets⟩

/-- The operators an expression writes. -/
private partial def writtenOperators : Json → List String
  | .arr items => items.flatMap writtenOperators
  | .obj fields => ((fields.lookup "op").bind string?).toList ++
      fields.flatMap fun (key, value) => if key == "attrs" then [] else writtenOperators value
  | _ => []

/-- The definitions of `registry` that a body calls, by name or by their operator. -/
private def calledDefinitions (registry : Entries) (body : Json) : List String :=
  let operators := writtenOperators body
  (referenceSites body).filterMap (get · "name" >>= string?) ++
    registry.filterMap fun (name, declaration) =>
      let operator := (get declaration "defines" >>= string?).getD (inferredOperator name declaration)
      if operators.contains operator then some name else none

private partial def matchedDependencies (registry : Entries) (seen pending : List String) : List String :=
  match pending with
  | [] => seen
  | name :: rest =>
    if seen.contains name then matchedDependencies registry seen rest
    else
      let body := registry.lookup name >>= (get · "body")
      matchedDependencies registry (name :: seen) ((body.map (calledDefinitions registry)).getD [] ++ rest)

/-- The field a definition of a surrounding component carries while it is in a
subsystem's scope: the mounts and the subsystem levels between the two. It is
not part of the document format, and `Adapter.Rewrite` removes it. -/
def ownerField : String := "$owner"

/-- The mounts and levels between a scope and the owner of one of its definitions. -/
def ownerDistance (definition : Json) : Nat × Nat :=
  match get definition ownerField with
  | some (.arr [.num (.int mounts), .num (.int levels)]) => (mounts.toNat, levels.toNat)
  | _ => (0, 0)

private def movedAway (mounts levels : Nat) (definitions : Entries) : Entries :=
  definitions.map fun (name, definition) =>
    let (fromMounts, fromLevels) := ownerDistance definition
    (name, set definition ownerField (.arr [.num (.int (fromMounts + mounts)), .num (.int (fromLevels + levels))]))

/-- A scope's definitions as a direct subsystem sees them. -/
def seenFromSubsystem : Entries → Entries := movedAway 0 1

private def freshDefinitionName (taken : List String) (name : String) : String :=
  go (taken.length + 1) name
where
  go : Nat → String → String
    | 0, name => name
    | fuel + 1, name => if taken.contains name then go fuel (name ++ "_") else name

/-- A component's definitions followed by those of the components around it. One
that shares its name with a nearer definition stays in scope for the operator it
defines (§9.6.3), under a name of its own that the bodies around it follow. -/
def withSurrounding (own inherited : Entries) : Entries :=
  let shared := inherited.filterMap fun (name, _) => if (own.lookup name).isSome then some name else none
  let renames := (shared.foldl (init := (([] : Renames), (own ++ inherited).map Prod.fst))
    fun (renames, taken) name =>
      let fresh := freshDefinitionName taken name
      ((name, fresh) :: renames, fresh :: taken)).1
  own ++ if renames.isEmpty then inherited else renameDefinitions renames inherited

/-- The definitions a component passes on to a mount below it: every definition
around the component, its own rules, and what either calls. -/
private def inheritedMatches (own inherited : Entries) : Entries :=
  let visible := withSurrounding own inherited
  let passed := visible.filterMap fun (name, rule) =>
    if (get rule "match").isSome || (get rule ownerField).isSome then some name else none
  let keep := matchedDependencies visible [] passed
  visible.filter fun (name, _) => keep.contains name

private def renameKey (renames : Renames) (name : String) : String :=
  (renames.lookup name).getD name

private def renameAxes (renames : Renames) (axes : Entries) : Entries :=
  if renames.isEmpty then axes else axes.map fun (name, axis) =>
    (renameKey renames name, renameAxisDeclaration renames axis)

private def appendVisible (own inherited : Entries) : Entries :=
  own ++ inherited.filter (fun (key, _) => (own.lookup key).isNone)

private def childTransforms (transforms : List CouplingRewrite.Transform) (name : String) :
    List CouplingRewrite.Transform :=
  transforms.filterMap fun transform =>
    match transform.target with
    | child :: rest => if child == name then some {transform with target := rest} else none
    | [] => none

private partial def renameComponent (renames : Renames) : Json → Json
  | .arr values => .arr (values.map (renameComponent renames))
  | node@(.obj fields) =>
    if (get node "op").isSome then renameExpressionAxes renames node
    else .obj (fields.map fun (name, value) => (name,
      match name with
      | "operators" => .obj ((objectFields value).map fun (key, decl) =>
          (key, renameDefinitionAxes renames key decl))
      | "coords" => .obj ((objectFields value).map fun (key, item) => (renameKey renames key, item))
      | "shape" => renameShape renames value
      | "gated_by" =>
        match value with | .str axis => .str (renameKey renames axis) | _ => value
      | "variables" | "parameters" | "subsystems" | "species" =>
        .obj ((objectFields value).map fun (key, item) => (key, renameComponent renames item))
      | "attrs" | "metadata" | "description" => value
      | _ => renameComponent renames value))
  | value => value

private def comparableAxis (axis : Json) : Json :=
  match get axis "records" with
  | some (.bool false) => remove axis "records"
  | _ => axis

/-- An index-set registry and, for each axis, who contributed it: the
declaring document, or the mount edge that brought it in. -/
private structure Axes where
  entries : Entries
  owners : List (String × AxisOwner)

private def AxisOwner.describe (owner : AxisOwner) : String :=
  match owner.edge with
  | none => owner.file
  | some edge => s!"{owner.file} (mounted at {edge})"

/-- Merge the axes a mount brings in. A non-deep-equal collision names
both contributors, both definitions and the `index_set_rename` remedy
(§9.6.6). -/
private def mergeAxes (earlier : Axes) (later : Entries)
    (ownerOf : String → AxisOwner) : Except Failure Axes :=
  later.foldlM (init := earlier) fun merged (name, axis) => do
    match merged.entries.lookup name with
    | none => return ⟨merged.entries ++ [(name, axis)], merged.owners ++ [(name, ownerOf name)]⟩
    | some previous =>
      unless sameValue (comparableAxis previous) (comparableAxis axis) do
        let owner := ownerOf name
        let first := (merged.owners.lookup name).getD ⟨"the importing document", none⟩
        let edges := (first.edge.toList ++ owner.edge.toList).eraseDups
        throw ⟨"subsystem_index_set_conflict",
          s!"{name}: {first.describe} contributes {Doc.render previous}, {owner.describe} contributes " ++
            s!"{Doc.render axis}. Set index_set_rename at {" or ".intercalate edges}"⟩
      return merged

private def locationHasScheme (location : String) : Bool :=
  match location.splitOn "://" with
  | scheme :: _ :: _ => match scheme.toList with
    | first :: rest => first.isAlpha && rest.all (fun c => c.isAlphanum || ['+', '-', '.'].contains c)
    | [] => false
  | _ => false

private def anchorLocation (directory : FilePath) (location : Json) : Except Failure Json := do
  let .str written := location | return location
  if (written.splitOn "${").length > 1 then throw ⟨"data_source_url_unresolved", written⟩
  if written.startsWith "{" || locationHasScheme written then return location
  let path := FilePath.mk written
  let absolute := if path.isAbsolute then path else directory / path
  let path := absolute.normalize.toString
  let path := if System.Platform.isWindows then path.replace "\\" "/" else path
  let segments := (path.splitOn "/").foldl (init := []) fun parts segment =>
    match segment with
    | "" | "." => parts
    | ".." => parts.drop 1
    | part => part :: parts
  let path := "/".intercalate segments.reverse
  if path.contains '?' || path.contains '#' then throw ⟨"data_source_url_unresolved", written⟩
  return .str ("file:///" ++ path)

private def anchorSource (directory : FilePath) (entry : Json) : Except Failure Json := do
  let some source := get entry "source" | return entry
  let mut source := source
  if let some template := get source "url_template" then
    source := set source "url_template" (← anchorLocation directory template)
  if let some (.arr mirrors) := get source "mirrors" then
    source := set source "mirrors" (.arr (← mirrors.mapM (anchorLocation directory)))
  return set entry "source" source

private structure DataSources where
  authored : Entries
  mounted : List (String × (Json × String)) := []

private def DataSources.merge (sources : DataSources) (edge : String) (entries : Entries) :
    Except Failure DataSources := do
  let mounted ← entries.foldlM (init := sources.mounted) fun mounted (name, entry) => do
    if (sources.authored.lookup name).isSome then return mounted
    if let some (earlier, firstEdge) := mounted.lookup name then
      unless sameValue earlier entry do
        throw ⟨"data_source_merge_conflict", s!"{name}: {firstEdge} and {edge}"⟩
      return mounted
    return mounted ++ [(name, (entry, edge))]
  return { sources with mounted }

private def DataSources.entries (sources : DataSources) : Entries :=
  sources.authored ++ sources.mounted.map (fun (name, entry, _) => (name, entry))

private structure Registries where
  axes : Axes
  sources : DataSources

private def declaredPrecision (document : Json) : Option Json :=
  get document "domain" >>= (get · "element_type")

private def rootPrecision (document : Json) : Option Json :=
  match (get document "esm" >>= string?).map (·.splitOn ".") with
  | some (major :: minor :: _) =>
    if major.toNat?.any (· < 2) || (major == "2" && minor.toNat?.any (· < 4)) then
      some (.str "Float64")
    else none
  | _ => none

/-- The §4.7 refusal names the edge and says what the mounting document's
precision is and how to resolve the conflict. -/
private def uncarried (name : String) (precision : Json) (enclosing : Option Json) : Failure :=
  let leaf := (string? precision).getD "?"
  let mounter := match enclosing.bind string? with
    | some declared => s!"The document mounting it evaluates in {declared}"
    | none => "The document mounting it has unspecified precision (esm-spec §11.3.3)"
  ⟨"element_type_uncarried", s!"{name}: the mounted document declares " ++
    s!"`domain.element_type: \"{leaf}\"`, but the component is, or carries, a reaction " ++
    s!"system, whose species and parameters cannot declare a precision of their own. " ++
    s!"{mounter}, so the mount cannot keep the leaf's precision. Declare " ++
    s!"`domain.element_type: \"{leaf}\"` on the mounting document, or remove it from the leaf"⟩

private partial def carryPrecision (kind : Kind) (name : String) (enclosing : Option Json)
    (precision component : Json) : Except Failure Json := do
  if kind == .reaction then throw (uncarried name precision enclosing)
  let declarations := (entries component "variables").map fun (key, decl) =>
    (key, if (get decl "element_type").isSome then decl else set decl "element_type" precision)
  let children ← (entries component "subsystems").mapM fun (key, child) => do
    return (key, ← carryPrecision (kindOf child) (s!"{name}.{key}") enclosing precision child)
  return updateEntries (updateEntries component "variables" declarations) "subsystems" children

private structure Context where
  lowerMounted : Option LowerMounted
  additions : Additions

private structure Environment where
  source : Source
  stack : List String
  values : Metaparameters.Bindings
  precision : Option Json
  enums : Json
  inheritedAxes : Entries

mutual

private partial def loadScope (context : Context) (source : Source) (stack : List String)
    (authored : Json) (target : Option Target) (overrides : Metaparameters.Bindings)
    (parentPrecision : Option Json) : Loader FileScope := do
  let (authoredAdditions, original) ← liftResult (CouplingRewrite.collect source.path authored)
  let rebased := match target with
    | none => authoredAdditions
    | some target =>
      authoredAdditions.filterMap fun (path, rules) => do
        let leading :: remaining := path | none
        if leading != target.name then none
        else target.path.map fun mountPath => (mountPath ++ remaining, rules)
  modify fun state => { state with expectedTargets := rebased.map Prod.fst ++ state.expectedTargets }
  let context := {context with additions := rebased ++ context.additions}
  let target := target.map fun target =>
    {target with laterImports := atPath rebased target.path ++ target.laterImports}
  let mut prepared := original
  for kind in [Kind.model, .reaction] do
    let key := sectionName kind
    let components ← (entries original key).mapM fun (name, node) => do
      return (name, ← liftResult (decorate context.additions
        (scopeFor context.additions target kind name) node))
    prepared := updateEntries prepared key components
  let (closed, values) ← liftResult (← OperatorImports.resolveScope source.path prepared overrides (deferAxisSizes := true))
  let ownAxes := (entries closed "index_sets").map Prod.fst
  let precision := (declaredPrecision closed).orElse fun _ => parentPrecision
  let inheritedAxes := target.map (·.inheritedAxes) |>.getD []
  let env : Environment :=
    ⟨source, source.identity :: stack, values, precision, (get closed "enums").getD .null, inheritedAxes⟩
  -- File-local coupling indices precede the caller's indices in this scope.
  -- The offset is undone when the caller's lowered roots leave the mount.
  let localCount := match get closed "coupling" with
    | some (.arr entries) => entries.length
    | _ => 0
  let ownTransforms ←
    if context.lowerMounted.isSome then liftResult (CouplingRewrite.readTransforms closed) else pure []
  let foreignTransforms := target.map (·.transforms) |>.getD []
  let transforms := ownTransforms ++ foreignTransforms.map (fun t => {t with index := localCount + t.index})
  let ownSources ← liftResult <| (entries closed "data_sources").mapM fun (name, entry) => do
    let anchored ← (anchorSource (source.path.parent.getD ".") entry).mapError fun error =>
      {error with detail := s!"{name}: {error.detail}"}
    return (name, anchored)
  let declaredAxes := entries closed "index_sets"
  let mut registries : Registries :=
    ⟨⟨declaredAxes, declaredAxes.map fun (name, _) => (name, ⟨source.path.toString, none⟩)⟩,
      ⟨ownSources, []⟩⟩
  let mut resolved := closed
  let mut updates := []
  for kind in [Kind.model, .reaction] do
    let key := sectionName kind
    let mut components := []
    for (name, node) in entries closed key do
      let scope := scopeFor context.additions target kind name
      let (component, nextRegistries, mounted) ←
        loadNode context env scope name node (some kind) registries (childTransforms transforms name)
      components := components ++ [(name, component)]
      registries := nextRegistries
      updates := updates ++ mounted
    resolved := updateEntries resolved key components
  let folded ← liftMeta (Metaparameters.foldIndexSets registries.axes.entries values (strict := target.isNone))
  let hasAxes := (get resolved "index_sets").isSome || !folded.isEmpty
  resolved := updateEntries resolved "data_sources" registries.sources.entries
  let withAxes := updateEntries resolved "index_sets" (appendVisible folded inheritedAxes)
  let (lowered, projected) ← match target, context.lowerMounted with
    | some _, some lowerMounted =>
      -- Missing caller targets are diagnosed in the caller's vocabulary.
      let present := transforms.filter fun t => t.index < localCount ||
        (CouplingRewrite.findComponent withAxes t.target).isSome
      let roots := present.map fun t => {t with body := (updates.lookup t.index).getD t.body}
      liftResult (lowerMounted withAxes authored roots)
    | _, _ => pure (CouplingRewrite.replaceBodies withAxes updates, [])
  let result := if hasAxes then set lowered "index_sets" (.obj folded) else remove lowered "index_sets"
  let forwarded := projected.filterMap fun (index, body) =>
    if localCount ≤ index then some (index - localCount, body) else none
  return ⟨result, ownAxes, registries.axes.owners, forwarded⟩

private partial def loadNode (context : Context) (env : Environment) (scope : ComponentScope)
    (name : String) (node : Json) (expected : Option Kind) (registries : Registries)
    (transforms : List CouplingRewrite.Transform) : Loader (Json × Registries × List (Nat × Json)) := do
  if let some path := scope.path then
    modify fun state => { state with visited := path :: state.visited }
  if let some ref := get node "ref" then
    let .str ref := ref | throw (readError s!"{name}: ref must be a string")
    if (get node "url_substitutions").isSome then
      throw (readError s!"{name}: url_substitutions are unavailable in the rewrite adapter")
    if ((get node "lift_over").map Imports.strings).any (!·.isEmpty) then
      liftResult (.error ⟨"unsupported_construct", s!"{name}: lift_over at a mount"⟩)
    let source ← resolveRef env.source ref
    if env.stack.contains source.identity then
      throw (readError (" → ".intercalate (env.stack.reverse ++ [source.identity])))
    let authored ← liftResult (← readDocument source)
    let (kind, targetName) ← selectComponent source authored node expected
    let explicit ← liftResult (imports node >>= List.mapM (anchorImport env.source))
    let values ← liftMeta (Metaparameters.edgeBindings node (env.values.map Prod.fst) env.values (strict := true))
    let renames ← liftResult (readRenames node)
    -- Interpret an ancestor rule at this leaf using the leaf's spelling for
    -- renamed axes. The outgoing component is rewritten in the opposite direction.
    let incomingNames := renames.map Prod.swap
    let inheritedRules := movedAway 1 0 scope.inheritedRules
    let inheritedRules := if incomingNames.isEmpty then inheritedRules
      else inheritedRules.map fun (name, rule) => (name, renameDefinitionAxes incomingNames name rule)
    let inheritedAxes := if inheritedRules.isEmpty then []
      else renameAxes incomingNames (appendVisible registries.axes.entries env.inheritedAxes)
    -- Rebase the registry owner, preserving the caller's scoped variable references.
    let transforms ← liftResult <| transforms.mapM fun t => do
      let target := targetName :: t.target
      if renames.isEmpty then return {t with target}
      let body := renameExpressionAxes incomingNames t.body
      unless sameValue (renameExpressionAxes renames body) t.body do
        throw ⟨"unsupported_construct", s!"coupling transform axis conflicts with a renamed axis at mount {name}"⟩
      return {t with target, body}
    let target : Target := ⟨kind, targetName, scope.path, explicit, scope.ownInjection,
      inheritedRules, inheritedAxes, transforms⟩
    let mounted ← loadScope context source env.stack authored (some target) values env.precision
    let some component := (entries mounted.document (sectionName kind)).lookup targetName
      | throw (readError s!"{source.path}: lowering lost {targetName}")
    let incoming := entries mounted.document "index_sets"
    liftResult (checkRenames renames mounted.ownAxes incoming)
    let incoming := renameAxes renames incoming
    let incoming ← liftMeta (Metaparameters.foldIndexSets incoming env.values)
    let edge := s!"{env.source.path}:{".".intercalate (scope.path.getD [name])}"
    let axisEdge := s!"{env.source.path}:{".".intercalate scope.localPath}"
    let axes ← liftResult <| mergeAxes registries.axes incoming fun key =>
      let original := renameKey incomingNames key
      let owner := (mounted.axisOwners.lookup original).getD ⟨source.path.toString, none⟩
      {owner with edge := owner.edge.orElse fun _ => some axisEdge}
    let sources ← liftResult (registries.sources.merge edge (entries mounted.document "data_sources"))
    let component := if renames.isEmpty then component else renameComponent renames component
    let component ← match declaredPrecision authored with
      | some precision =>
        if env.precision.any (sameValue precision) then pure component
        else liftResult (carryPrecision kind name env.precision precision component)
      | none => pure component
    let component := if expected.isSome then remove component "tests" else component
    let transforms := if renames.isEmpty then mounted.transforms
      else mounted.transforms.map fun (index, body) => (index, renameExpressionAxes renames body)
    return (component, ⟨axes, sources⟩, transforms)
  let own := entries node "operators"
  let transferable := inheritedMatches own scope.inheritedRules
  let transferable ← liftResult (LibraryEnums.lowerOwnBodies env.source.path.toString env.enums transferable)
  let entry := scope.inheritedRules
  let scope := {scope with inheritedRules := seenFromSubsystem transferable}
  let mut children := []
  let mut registries := registries
  let mut updates := []
  for (childName, child) in entries node "subsystems" do
    let childScope := childWithAdditions context.additions scope childName
    let (child, nextRegistries, mounted) ←
      loadNode context env childScope childName child none registries (childTransforms transforms childName)
    children := children ++ [(childName, child)]
    registries := nextRegistries
    updates := updates ++ mounted
  -- An inline subsystem reads its scope from the components written around it.
  let node := if scope.enters then updateEntries node "operators" (withSurrounding own entry) else node
  return (updateEntries node "subsystems" children, registries, updates)

end

/-- Load local mount edges and their operator imports. The optional hook lowers
each external file and the coupling roots it receives in its lexical
vocabulary before splicing a selected component. -/
def resolve (source : FilePath) (document : Json) (lowerMounted : Option LowerMounted := none)
    (additions : Additions := []) : IO (Except Failure Json) := do
  if let .error error := checkComponentKeys document *> checkDottedDeclarationKeys document then
    return .error error
  let path ← try IO.FS.realPath source
    catch error => return .error (readError s!"{source}: {error}")
  let action : Loader Json := do
    let resolved ← loadScope ⟨lowerMounted, additions⟩ ⟨path, path.toString⟩ []
      document none [] (rootPrecision document)
    let state ← getThe LoaderState
    for target in state.expectedTargets do
      unless state.visited.contains target do
        throw ⟨"operator_inject_target_not_component", ".".intercalate target⟩
    return resolved.document
  (action.run { expectedTargets := additions.map Prod.fst }).run.map (·.map Prod.fst)

end Adapter.SubsystemMounts
