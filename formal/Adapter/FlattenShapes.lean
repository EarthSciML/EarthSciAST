import Adapter.FlattenTendencies
import Adapter.Rewrite
import Esm.Flatten.Namespacing

/-! The value axes of an expression on the flattened system (esm-libraries-spec
§4.7.5, "Shape inference"). -/

namespace Adapter.Flatten.Shapes

open Esm.Document (Json)
open Esm.Rewrite.Imports (Failure get string?)

/-- What the inference reads of the flattened system. -/
structure System where
  /-- Each declared variable's `shape`; `none` when it declares none. -/
  shapes : Std.HashMap String (Option (List String))
  /-- The right-hand side of each unknown a bare left-hand side defines. -/
  definitions : Std.HashMap String Json
  /-- Read an elementwise application (§9.6.11) as the array it denotes. The
  pointwise lift, which runs first, reads its expansion (§4.7.5). -/
  applications : Bool := false
  /-- Whether a lift reads an application's unread arguments at the cell too
  (§9.6.11). The pointwise lift does not: its expansion holds none. -/
  unread : Bool := false

/-- The value-position arguments of a definition's expansion. -/
def valueArguments (tree : Json) : List Json := Rewrite.applicationArguments tree "read"

/-- An ordered list of index sets, empty for a scalar; `none` is *undecided*. -/
abbrev Axes := Option (List String)

/-- The answers so far. A name whose definition is being read is `none`, so a
cycle is undecided. -/
abbrev Known := Std.HashMap String Axes

private def union (parts : List Axes) : Axes :=
  (parts.mapM id).map fun parts => parts.flatten.eraseDups

/-- The core operators with a rule of their own or none: §4.3.4 aligns the
operands of every other one element by element. -/
def structural : List String :=
  ["ic", "Pre", "enum", "const", "faq", "makearray", "index", "broadcast", "reshape",
    "transpose", "concat", "apply_operator", "D"]

mutual

private partial def nameAxes (system : System) (name : String) : StateM Known Axes := do
  if let some answer := (← get)[name]? then return answer
  match system.shapes[name]? with
  | some (some axes) => return some axes
  | some none =>
    let some definition := system.definitions[name]? | return some []
    modify (·.insert name none)
    let answer ← axes system [] definition
    modify (·.insert name answer)
    return answer
  -- Time, a coordinate, or a loop symbol of an enclosing node.
  | none => return some []

/-- The value axes of `tree` under the loop symbols `bound`. -/
partial def axes (system : System) (bound : List String) (tree : Json) : StateM Known Axes := do
  let read := if system.applications then valueArguments tree else []
  if read.isEmpty then nodeAxes system bound tree
  else return union ((← nodeAxes system bound tree) :: (← read.mapM (axes system bound)))

private partial def nodeAxes (system : System) (bound : List String) (tree : Json) : StateM Known Axes := do
  match tree with
  | .num _ | .bool _ => return some []
  | .str name => if Esm.Flatten.isLoop bound name then return some [] else nameAxes system name
  | .obj fields =>
    let args := match Esm.Rewrite.Imports.get tree "args" with | some (.arr args) => args | _ => []
    let some op := Esm.Rewrite.Imports.get tree "op" >>= string? | return none
    if op == "const" then
      match Esm.Rewrite.Imports.get tree "value" with
      | some (.num _) => return some []
      | _ => return none
    if op == "faq" then
      let ranges := Esm.Rewrite.Imports.entries tree "ranges"
      match Esm.Rewrite.Imports.get tree "output_idx" with
      | none | some .null | some (.arr []) => return some []
      | some (.arr outputs) =>
        return outputs.mapM fun output => do
          match ← ranges.lookup (← string? output) with
          | .obj [("from", .str indexSet)] => some indexSet
          | _ => none
      | _ => return none
    let inner := Esm.Rewrite.loopNames fields ++ bound
    let operands ← match op, args with
      | "index", _ :: subscripts => do
        let subscripts ← subscripts.mapM (axes system inner)
        return if subscripts.all (· == some []) then some [] else none
      | "D", _ => if Tendencies.isTimeDerivative tree then args.mapM (axes system inner) else return none
      | "broadcast", _ => args.mapM (axes system inner)
      | _, _ => if structural.contains op then return none else args.mapM (axes system inner)
    return union operands
  | _ => return none

end

/-- Whether `tree` holds an operator `makearray`. -/
partial def hasMakearray : Json → Bool
  | .arr items => items.any hasMakearray
  | tree@(.obj fields) => (get tree "op" >>= string?) == some "makearray" ||
      fields.any fun (key, value) => key != Rewrite.applicationField && hasMakearray value
  | _ => false

/-- Whether the value arguments of an application, read under `bound`, are arrays:
the application is then elementwise (§9.6.11). -/
def isElementwise (system : System) (bound : List String) (tree : Json) :
    StateT Known (Except Failure) Bool := do
  let mut elementwise := false
  for argument in valueArguments tree do
    let (answer, known) := (axes system bound argument).run (← getThe Known)
    set known
    match answer with
    | some [] => pure ()
    | some _ => elementwise := true
    | none => throw ⟨"unsupported_construct", "definition applied to an argument whose shape is undecided"⟩
  return elementwise

/-- `tree` without the marks of the applied view. -/
partial def unmarked (tree : Json) : Json :=
  match Rewrite.appliedName tree with
  | .arr items => .arr (items.map unmarked)
  | .obj fields => .obj ((fields.filter (·.1 != Rewrite.applicationField)).map fun (key, value) =>
      (key, unmarked value))
  | leaf => leaf

/-- `unmarked`, for an expression whose elementwise
applications have been lifted; one left is refused, unless its expansion is a
bare name, which stands as an authored one does. -/
partial def settle (system : System) (bound : List String) (tree : Json) :
    StateT Known (Except Failure) Json := do
  match Rewrite.appliedName tree with
  | .arr items => return .arr (← items.mapM (settle system bound))
  | .obj fields =>
    if ← isElementwise system bound tree then
      throw ⟨"unsupported_construct", "elementwise application of a definition inside an array node"⟩
    let inner := Esm.Rewrite.loopNames fields ++ bound
    let fields ← (fields.filter (·.1 != Rewrite.applicationField)).mapM fun (key, value) =>
      return (key, ← settle system inner value)
    return .obj fields
  | leaf => return leaf

end Adapter.Flatten.Shapes
