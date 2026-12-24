import Esm.Flatten.Regions
import Esm.Rewrite.Imports

/-! Read the region an equation's left-hand side writes (esm-spec §4.9.4, "The
region an equation writes"). `Esm/Flatten/Regions.lean` decides the cover. -/

namespace Adapter.Flatten.Regions

open Esm.Document (Json)
open Esm.Flatten.Regions (Interval Subscript Target Region Box)
open Esm.Rewrite.Imports (Entries entries get string?)

private def integer? : Json → Option Int
  | .num (.int value) => some value
  | _ => none

/-- The interval of an index set of known size. -/
def axis? (indexSets : Entries) (name : String) : Option Interval := do
  let declaration ← indexSets.lookup name
  guard ((get declaration "kind" >>= string?) == some "interval")
  return (1, ← get declaration "size" >>= integer?)

private def range? (indexSets : Entries) : Json → Option Interval
  | .arr [start, stop] => return (← integer? start, ← integer? stop)
  | .arr [start, .num (.int 1), stop] => return (← integer? start, ← integer? stop)
  | .obj [("from", .str name)] => axis? indexSets name
  | _ => none

private def subscript? : Json → Option Subscript
  | .num (.int value) => some (.literal value)
  | .str symbol => some (.shifted symbol 0)
  | node => do
    let .arr [.str symbol, .num (.int offset)] ← get node "args" | none
    match get node "op" >>= string? with
    | some "+" => return .shifted symbol offset
    | some "-" => return .shifted symbol (-offset)
    | _ => none

private def isWhole : Json → Bool
  | .str _ => true
  | _ => false

private def underDerivative (node : Json) : Json :=
  match get node "op" >>= string?, get node "args" with
  | some "D", some (.arr [operand]) => operand
  | _, _ => node

private def element? (output : List (String × Interval)) (node : Json) : Option Target := do
  let node := underDerivative node
  guard ((get node "op" >>= string?) == some "index")
  let .arr (operand :: subscripts) ← get node "args" | none
  guard (isWhole operand)
  return .element output (← subscripts.mapM subscript?)

private def target? (indexSets : Entries) (lhs : Json) : Option Target := do
  if isWhole (underDerivative lhs) then return .whole
  if (get lhs "op" >>= string?) != some "faq" then return ← element? [] lhs
  -- A filter or a join leaves elements out, and a contracted symbol reduces.
  guard (["filter", "join", "key"].all fun field => (get lhs field).isNone)
  let .arr output ← get lhs "output_idx" | none
  let ranges := entries lhs "ranges"
  guard (output.length == ranges.length)
  let output ← output.mapM fun symbol => do
    let symbol ← string? symbol
    return (symbol, ← range? indexSets (← ranges.lookup symbol))
  element? output (← get lhs "expr")

/-- The region a left-hand side writes. -/
def region (indexSets : Entries) (lhs : Json) : Region :=
  ((target? indexSets lhs).map Target.region).getD .unanalysable

/-- The declared index space, when every index set has a known size. -/
def space? (indexSets : Entries) (shape : List String) : Option Box :=
  if shape.isEmpty then none else shape.mapM (axis? indexSets)

end Adapter.Flatten.Regions
