import Esm.Digits
import Esm.Expr.Canonical.Typed
import Esm.Float64.Shortest
import Esm.JsonString

/-!
# The `canonical_json` spelling

The compact JSON of a canonical form (discretization RFC §5.4.6): sorted keys and
no whitespace. It is also the key by which the canonical form orders the non-leaf
operands of `+` and `*` (§5.4.2).
-/

namespace Esm.Expr.Canonical.Typed

open Esm.JsonString (quote)

/-- The RFC §5.4.6 spelling of a binary64 value: never an integer token. -/
def printFloat (negative : Bool) (m : Nat) (k : Int) : String :=
  let sign := if negative then "-" else ""
  if m == 0 then sign ++ "0.0"
  else
    let (digits, scientific) := Esm.F64.Decimal.shortest m k
    let digits := digits.map Esm.digitChar
    let spelling :=
      if scientific < -6 || scientific ≥ 21 then
        let mantissa := String.ofList <| match digits with
          | d :: t@(_ :: _) => d :: '.' :: t
          | ds => ds
        mantissa ++ "e" ++ toString scientific
      else if scientific < 0 then
        "0." ++ String.ofList (List.replicate (-scientific - 1).toNat '0' ++ digits)
      else
        let pos := (scientific + 1).toNat
        let (whole, fraction) := digits.splitAt pos
        String.ofList (whole ++ List.replicate (pos - whole.length) '0') ++ "." ++
          (if fraction.isEmpty then "0" else String.ofList fraction)
    sign ++ spelling

def Literal.render : Literal → String
  | .int n => toString n
  | .float sign m k => printFloat sign m k

private def renderArray (items : List String) : String := "[" ++ ",".intercalate items ++ "]"

mutual

private def Payload.render : Payload → String
  | .number n => Literal.render n
  | .string s => quote s
  | .bool b => if b then "true" else "false"
  | .null => "null"
  | .array xs => renderArray (Payload.renderList xs)

private def Payload.renderList : List Payload → List String
  | [] => []
  | x :: rest => Payload.render x :: Payload.renderList rest

end

mutual

def Expression.render : Expression → String
  | .number n => Literal.render n
  | .reference s => quote s
  | .node op args fields =>
    let mandatory := [("args", renderArray (Expression.renderList args)), ("op", quote op)]
    let fields := mandatory ++ fields.map fun (key, value) => (key, Payload.render value)
    let fields := fields.mergeSort fun a b => a.1 ≤ b.1
    "{" ++ ",".intercalate (fields.map fun (key, value) => quote key ++ ":" ++ value) ++ "}"

private def Expression.renderList : List Expression → List String
  | [] => []
  | e :: rest => Expression.render e :: Expression.renderList rest

end

end Esm.Expr.Canonical.Typed
