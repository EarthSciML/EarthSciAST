import Esm.Expr.Recurrence.Affine
import Esm.Expr.ShapeConformance
import Esm.Expr.Template

/-! Arrays in the body of a `faq` (esm-spec §4.3.1). The `expr` and `filter` of a
`faq` have one value per index tuple. An array that one of them combines elementwise
stands for its element at the cell the output indices name, by index set or by
position (§4.3.4). `read` writes that element as an `index`. A `faq` without output
indices names no cell, so an array there is refused. -/

namespace Adapter.BodyArrays

open Esm.Expr
open Esm.Expr.Recurrence (literalInt)

/-- The extents of the sized index sets, and what `expressionDims` reads. -/
structure Scope where
  sizes : List (String × Nat)
  dims : Env Float

def Scope.of (sizes : List (String × Nat)) (shapes : List (String × List String)) : Scope where
  sizes
  dims := sizes.map (fun (name, size) => (setKey name, .num (Float.ofNat size))) ++
    shapes.filterMap fun (name, axes) => do
      return (shapeKey name, .shaped (← axes.mapM (sizes.lookup ·)) [])

/-- One output axis: the whole index set it is over, if any, how many cells it has,
and the 1-based position of the current one. -/
private structure Axis where
  set : Option String := none
  count : Option Nat := none
  position : Ast := .num 1 0

private def axis (sizes : List (String × Nat)) (symbol : String) : Ranges → Axis
  | .nil => {}
  | .cons name tuple rest =>
    if name != symbol then axis sizes symbol rest else
      let offset (start : Int) := Ast.node "-" [.var symbol, .num start 0]
      match tuple.mapM literalInt with
      | some [start, stop] =>
        { count := (stop - start + 1).toNat
          position := if start == 1 then .var symbol else .node "+" [offset start, .num 1 0] }
      | some [start, step, stop] =>
        if step == 0 then {} else
          { count := some (if (stop - start) * step < 0 then 0 else ((stop - start) / step + 1).toNat)
            position := .node "+" [.node "/" [offset start, .num step 0], .num 1 0] }
      | _ => {}
  | .fromSet name set rest =>
    if name != symbol then axis sizes symbol rest
    else { set, count := sizes.lookup set, position := .var symbol }
  | .fromRagged name _ _ rest => if name != symbol then axis sizes symbol rest else {}

private def axes (scope : Scope) (output : List OutputIndex) (ranges : Ranges) : List Axis :=
  output.map fun
    | .symbol name => axis scope.sizes name ranges
    | .singleton => { count := some 1 }

/-- The axes of a `faq`, refused when an output index has no range. -/
private def rangedAxes (scope : Scope) (output : List OutputIndex) (ranges : Ranges) :
    Except String (List Axis) := do
  for index in output do
    if let .symbol name := index then
      unless ranges.names.contains name do
        throw s!"output_index_without_range: {name} has no range (esm-spec §4.3.1)"
  return axes scope output ranges

/-- The index sets of a `faq` whose output indices all range over one. -/
private def namedAxes (scope : Scope) : Ast → Option (List String)
  | .faq output _ ranges _ _ | .faqWhere output _ ranges _ _ _
  | .faqJoin output _ ranges _ _ _ _ => (axes scope output ranges).mapM (·.set)
  | _ => none

/-- The subscripts of the element of an array at the cell of `cells`, by the index
sets it names or by position. -/
private def placed (cells : List Axis) (named : Option (List String)) (extents : List Nat) :
    Except String (List Ast) := do
  let sets := cells.map (·.set)
  if let some own := named then
    if own.map some == sets then return cells.map (·.position)
    return ← own.mapM fun set => do
      let some cell := cells.find? (·.set == some set) | mismatch s!"an array over {own}"
      unless sets.count (some set) == 1 && own.count set == 1 do mismatch s!"an array over {own}"
      return cell.position
  unless extents.length ≤ cells.length &&
      (extents.zip cells).all (fun (n, cell) => n == 1 || cell.count == some n) do
    mismatch s!"an array of extents {extents}"
  return (extents.zip cells).map fun (n, cell) => if n == 1 then .num 1 0 else cell.position
where
  mismatch {α : Type} (what : String) : Except String α :=
    throw s!"array_shape_mismatch: the body of a faq has {what}, whose element the output indices do not identify"

mutual

/-- An expression with the arrays in the bodies of its `faq`s read at the cell. -/
partial def read (scope : Scope) : Ast → Except String Ast
  | .node op args => .node op <$> args.mapM (read scope)
  | .array op args => .array op <$> args.mapM (read scope)
  | .faq output red ranges body args =>
    return .faq output red ranges (← atCell scope (← rangedAxes scope output ranges) body) args
  | .faqWhere output red ranges filter body args => do
    let cell := atCell scope (← rangedAxes scope output ranges)
    return .faqWhere output red ranges (← cell filter) (← cell body) args
  | .faqJoin output red ranges gates filter body args => do
    let cell := atCell scope (← rangedAxes scope output ranges)
    return .faqJoin output red ranges gates (← cell filter) (← cell body) args
  | e => pure e

/-- An expression on the value path of a body, at the cell of `cells`. -/
private partial def atCell (scope : Scope) (cells : List Axis) (e : Ast) : Except String Ast := do
  match e with
  | .node op args =>
    if broadcastArity op args.length then .node op <$> args.mapM (atCell scope cells) else read scope e
  | .array (.broadcast fn) args => .array (.broadcast fn) <$> args.mapM (atCell scope cells)
  | .var _ | .num .. => pure e
  | _ =>
    let array ← read scope e
    let .ok (some extents) := expressionDims e scope.dims | return array
    if extents.isEmpty then return array
    if cells.isEmpty then throw "faq_array_body: a faq with no output index has an array in its body or filter"
    return .node "index" (array :: (← placed cells (namedAxes scope e) extents))

end

end Adapter.BodyArrays
