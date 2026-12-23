import Esm.Flatten.Regions
import Esm.Rewrite.Imports

/-! Read the region an equation's left-hand side writes (esm-spec §4.9.4, "The
region an equation writes"). `Esm/Flatten/Regions.lean` decides the cover. -/

namespace Adapter.Flatten.Regions

open Esm.Document (Json)
open Esm.Flatten.Regions (Interval Axis Subscript Target Region Box stepped)
open Esm.Rewrite.Imports (Entries entries get string?)

private def integer? : Json → Option Int
  | .num (.int value) => some value
  | _ => none

/-- The interval of an index set of known size. -/
def axis? (indexSets : Entries) (name : String) : Option Interval := do
  let declaration ← indexSets.lookup name
  guard ((get declaration "kind" >>= string?) == some "interval")
  return (1, ← get declaration "size" >>= integer?)

private def range? (indexSets : Entries) : Json → Option Axis
  | .arr [start, stop] => do stepped (← integer? start) 1 (← integer? stop)
  | .arr [start, step, stop] => do stepped (← integer? start) (← integer? step) (← integer? stop)
  | .obj [("from", .str name)] => do
    let (start, stop) ← axis? indexSets name
    return { start, stop }
  | _ => none

/-- A subscript of an element outside a `faq`. -/
private def literal? : Json → Option Subscript
  | .num (.int value) => some (.literal value)
  | _ => none

/-- A subscript under a `faq`: an output symbol, shifted by an integer. -/
private def subscript? : Json → Option Subscript
  | .str symbol => some (.shifted symbol 0)
  | node => do
    match get node "op" >>= string?, ← get node "args" with
    | some "+", .arr [.str symbol, .num (.int offset)]
    | some "+", .arr [.num (.int offset), .str symbol] => return .shifted symbol offset
    | some "-", .arr [.str symbol, .num (.int offset)] => return .shifted symbol (-offset)
    | _, _ => none

private def isWhole : Json → Bool
  | .str _ => true
  | _ => false

private def underDerivative (node : Json) : Json :=
  match get node "op" >>= string?, get node "args" with
  | some "D", some (.arr [operand]) => operand
  | _, _ => node

private def element? (output : List (String × Axis)) (subscript? : Json → Option Subscript)
    (node : Json) : Option Target := do
  let node := underDerivative node
  guard ((get node "op" >>= string?) == some "index")
  let .arr (operand :: subscripts) ← get node "args" | none
  guard (isWhole operand)
  return .element output (← subscripts.mapM subscript?)

private def target? (indexSets : Entries) (lhs : Json) : Option Target := do
  if isWhole (underDerivative lhs) then return .whole
  if (get lhs "op" >>= string?) != some "faq" then return ← element? [] literal? lhs
  -- A filter or a join leaves elements out, and a contracted symbol reduces.
  guard (["filter", "join", "key"].all fun field => (get lhs field).isNone)
  let .arr output ← get lhs "output_idx" | none
  let ranges := entries lhs "ranges"
  guard (output.length == ranges.length)
  let output ← output.mapM fun symbol => do
    let symbol ← string? symbol
    return (symbol, ← range? indexSets (← ranges.lookup symbol))
  element? output subscript? (← get lhs "expr")

/-- The region a left-hand side writes. -/
def region (indexSets : Entries) (lhs : Json) : Region :=
  ((target? indexSets lhs).map Target.region).getD .unanalysable

/-- The declared index space, when every index set has a known size. -/
def space? (indexSets : Entries) (shape : List String) : Option Box :=
  if shape.isEmpty then none else shape.mapM (axis? indexSets)

end Adapter.Flatten.Regions
