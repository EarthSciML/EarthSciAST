import Esm.Rewrite.Imports

/-! Route coupling-entry imports and inline transforms to the component that
owns them (esm-spec §9.7.10, §10.4, and §10.8). -/

namespace Adapter.CouplingRewrite

open Esm.Document (Json)
open Esm.Rewrite.Imports
open System (FilePath)

abbrev ScopePath := List String
abbrev Additions := List (ScopePath × List Json)

def owner (reference : String) : Option ScopePath :=
  match reference.splitOn "." with
  | [] | [_] => none
  | names => if names.any String.isEmpty then none else some names.dropLast

def components (document : Json) : Entries :=
  entries document "models" ++ entries document "reaction_systems"

def findChild (parent : Json) (name : String) : Option Json :=
  (entries parent "subsystems").lookup name

def findComponent (document : Json) : ScopePath → Option Json
  | [] => none
  | name :: children => do
    let top ← (components document).lookup name
    children.foldlM findChild top

private partial def scopedOwners : Json → List ScopePath
  | .str name => (owner name).toList
  | .arr values => values.flatMap scopedOwners
  | .obj fields => fields.flatMap fun (name, value) =>
      if ["args", "expr", "filter", "key", "lhs", "rhs", "lower", "upper", "values"].contains name then
        scopedOwners value
      else if ["bindings", "ranges"].contains name then
        (objectFields value).flatMap (scopedOwners ∘ Prod.snd)
      else []
  | _ => []

private def referencedSystems (entry : Json) : List ScopePath :=
  match get entry "type" >>= string? with
  | some "operator_compose" | some "couple" =>
    ((get entry "systems").map strings |>.getD []).map (·.splitOn ".")
  | some "variable_map" => ["from", "to"].filterMap fun key => get entry key >>= string? >>= owner
  | some "event" => ["conditions", "affects"].flatMap fun key =>
      (get entry key).map scopedOwners |>.getD []
  | _ => [] -- callback configurations and deferred coupling imports name no targets here

private def resolveRelative (dir : FilePath) (entry : Json) : Except Failure Json := do
  let some (.str reference) := get entry "ref"
    | throw ⟨"invalid_document", "coupling operator import is missing ref"⟩
  let path := FilePath.mk reference
  if path.isAbsolute || reference.contains ':' then return entry
  return set entry "ref" (.str (dir / path).toString)

def couplingEntries (document : Json) : Except Failure (List Json) :=
  match get document "coupling" with
  | none => pure []
  | some (.arr entries) => pure entries
  | _ => throw ⟨"invalid_document", "coupling must be an array"⟩

/-- Collect injections in coupling-array order. A mount can still hide a
descendant, so the mount loader checks those paths while traversing it. -/
def collect (source : FilePath) (document : Json) : Except Failure (Additions × Json) := do
  if (get document "coupling").isNone then return ([], document)
  let mut additions : Additions := []
  let mut couplings := #[]
  for entry in ← couplingEntries document do
    let .obj _ := entry | throw ⟨"invalid_document", "coupling entries must be objects"⟩
    if let some injection := get entry "operator_imports" then
      let .obj targets := injection
        | throw ⟨"operator_inject_target_not_component", "operator_imports must be a target map"⟩
      let referenced := referencedSystems entry
      for (target, imports) in targets do
        let path := target.splitOn "."
        unless referenced.contains path do throw ⟨"operator_inject_target_unknown", target⟩
        let .obj _ := ((components document).lookup (path.headD "")).getD .null
          | throw ⟨"operator_inject_target_not_component", target⟩
        let .arr imports := imports | throw ⟨"operator_import_not_library", target⟩
        let imports ← imports.mapM (resolveRelative (source.parent.getD "."))
        additions := additions ++ [(path, imports)]
    couplings := couplings.push (remove entry "operator_imports")
  return (additions, set document "coupling" (.arr couplings.toList))

structure Transform where
  index : Nat
  target : ScopePath
  body : Json

/-- Inline expression transforms enter the receiver's rewrite scope. Named
transforms and coupling-library imports keep their authored form. -/
def readTransforms (document : Json) : Except Failure (List Transform) := do
  let mut transforms := []
  for (entry, index) in (← couplingEntries document).zipIdx do
    if (get entry "type" >>= string?) == some "variable_map" then
      if let some body@(.obj _) := get entry "transform" then
        let some target := get entry "to" >>= string? >>= owner
          | throw ⟨"invalid_document", s!"coupling[{index}]: missing scoped transform target"⟩
        transforms := transforms ++ [⟨index, target, body⟩]
  return transforms

/-- Target paths can be checked once the mount resolver has exposed the
components in the referenced files. -/
def checkTargets (document : Json) (transforms : List Transform) : Except Failure Unit := do
  for transform in transforms do
    unless (findComponent document transform.target).isSome do
      let target := ".".intercalate transform.target
      throw ⟨"invalid_document", s!"coupling[{transform.index}]: unknown transform target {target}"⟩

def replaceBodies (document : Json) (rewritten : List (Nat × Json)) : Json :=
  match get document "coupling" with
  | some (.arr couplings) =>
    set document "coupling" (.arr (couplings.zipIdx.map fun (entry, index) =>
      match rewritten.lookup index with
      | some transform => set entry "transform" transform
      | none => entry))
  | _ => document

end Adapter.CouplingRewrite
