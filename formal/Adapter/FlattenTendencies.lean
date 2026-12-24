import Adapter.Doc
import Esm.Rewrite.Imports

/-! Resolve structural time derivatives after coupling (esm-spec §4.2). -/

namespace Adapter.Flatten.Tendencies

open Esm.Document (Json)
open Esm.Rewrite.Imports (Entries Failure get set string?)

structure System where
  tendencies : Entries
  definitions : Entries
  parameters : Std.HashSet String
  /-- The arrayed unknowns. One written element by element has no whole tendency
  or definition to read. -/
  arrayed : String → Bool

private def op (name : String) (args : List Json) : Json :=
  .obj [("op", .str name), ("args", .arr args)]

private def zero : Json := .num (.int 0)
private def one : Json := .num (.int 1)

private def isZero (value : Json) : Bool := Esm.Rewrite.sameValue value zero
private def isOne (value : Json) : Bool := Esm.Rewrite.sameValue value one

private def sum (terms : List Json) : Json :=
  match terms.filter (fun term => !isZero term) with
  | [] => zero
  | [term] => term
  | terms => op "+" terms

private def product (factors : List Json) : Json :=
  if factors.any isZero then zero
  else match factors.filter (fun factor => !isOne factor) with
    | [] => one
    | [factor] => factor
    | factors => op "*" factors

private def negate (expr : Json) : Json :=
  if isZero expr then zero
  else match expr with
    | .num (.int n) => (Doc.toJNum? (-n) 0).map Json.num |>.getD (op "-" [expr])
    | .num (.dec sign digits exponent) => .num (.dec (!sign) digits exponent)
    | _ => op "-" [expr]

private def difference (a b : Json) : Json :=
  if isZero b then a else if isZero a then negate b else op "-" [a, b]

private def quotient (a b : Json) : Json :=
  if isZero a then zero else op "/" [a, b]

def isTimeDerivative (expr : Json) : Bool :=
  (get expr "op" >>= string?) == some "D" &&
    ((get expr "wrt" >>= string?).getD "t") == "t"

private def unresolved (expr : Json) : Failure :=
  ⟨"unlowered_operator", s!"cannot resolve time derivative of {Doc.render expr}"⟩

mutual

private partial def substitute (system : System) (active : List String) (expr : Json) :
    Except Failure Json := do
  let some (.arr args) := get expr "args" | return expr
  if isTimeDerivative expr then
    let [arg] := args | throw ⟨"operator_arity", "D requires one operand"⟩
    derive system active arg
  else
    return set expr "args" (.arr (← args.mapM (substitute system active)))

private partial def derive (system : System) (active : List String) (expr : Json) :
    Except Failure Json := do
  match expr with
  | .num _ => return zero
  | .str name =>
    if active.contains name then
      throw ⟨"unlowered_operator", s!"cyclic time derivative: {" → ".intercalate ((name :: active).reverse)}"⟩
    if let some rhs := system.tendencies.lookup name then
      substitute system (name :: active) rhs
    else if let some rhs := system.definitions.lookup name then
      derive system (name :: active) rhs
    else if system.parameters.contains name then return zero
    else if system.arrayed name then
      throw ⟨"unsupported_construct", s!"time derivative of {name}, which is written element by element"⟩
    else throw (unresolved expr)
  | _ =>
    let d := derive system active
    match get expr "op" >>= string?, get expr "args" with
    | some "const", some (.arr []) =>
      if let some (.num _) := get expr "value" then return zero else throw (unresolved expr)
    | some "+", some (.arr args) => return sum (← args.mapM d)
    | some "-", some (.arr [a, b]) => return difference (← d a) (← d b)
    | some "-", some (.arr [a]) | some "neg", some (.arr [a]) => return negate (← d a)
    | some "*", some (.arr args) =>
      let terms ← args.zipIdx.mapM fun (arg, i) => do
        return product ((← d arg) :: args.eraseIdx i)
      return sum terms
    | some "/", some (.arr [a, b]) =>
      let da ← d a
      let db ← d b
      if isZero db then return quotient da b
      let numerator := difference (product [da, b]) (product [a, db])
      return quotient numerator (product [b, b])
    | some op, _ =>
      if ["index", "faq", "makearray", "reshape", "transpose", "concat", "broadcast"].contains op then
        throw ⟨"unsupported_construct", s!"time derivative of {op}"⟩
      else throw (unresolved expr)
    | _, _ => throw (unresolved expr)

end

/-- Whether a time derivative is left anywhere in a tree. -/
private partial def holdsDerivative : Json → Bool
  | .arr items => items.any holdsDerivative
  | node@(.obj fields) => isTimeDerivative node || fields.any (holdsDerivative ·.2)
  | _ => false

/-- Resolve the derivatives reached through operands. One inside a `faq` or
`makearray` body is per cell, which is not modelled. -/
def resolve (system : System) (expr : Json) : Except Failure Json := do
  let resolved ← substitute system [] expr
  if holdsDerivative resolved then
    throw ⟨"unsupported_construct", "time derivative inside an array node"⟩
  return resolved

end Adapter.Flatten.Tendencies
