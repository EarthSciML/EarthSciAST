import Esm.Expr.Core
import Esm.Expr.Canonical.Json
import Esm.Float64.Decimal

/-!
# The coefficient walk (esm-spec §4.3.1.1)

An index argument of a causal self-read is put in the canonical form of the
discretization RFC §5.4 and then walked once. The walk gives a node the integer
multiple of the frame symbol it carries and integer bounds for the rest, or says
that it is not affine. Every coefficient and bound is a signed 64-bit integer,
and so is every partial sum, difference and product inside one node, taken in the
canonical form's operand order (Q-160).

The canonical form is only the input of the walk. The read itself is evaluated
as written.
-/

namespace Esm.Expr.Recurrence

open Canonical.Typed (Expression Literal canonicalize Expression.render)

/-! ## Canonical form of an index argument -/

/-- The fraction `n / d` as a literal: itself when it is an integer binary64
represents, otherwise rounded to binary64. `none` when it overflows. -/
def floatLiteral (negative : Bool) (n d : Nat) : Option Literal :=
  if n % d = 0 ∧ n / d ≤ 2 ^ 53 then some (.float negative (n / d) 0)
  else (Esm.F64.Decimal.toBinary64 n d).map fun (m, k) => .float negative m k

/-- The rounding the canonical form needs, of `coefficient · 10^shift`. -/
def roundFloat (negative : Bool) (coefficient : Nat) (shift : Int) : Option Literal :=
  floatLiteral negative (coefficient * 10 ^ shift.toNat) (10 ^ (-shift).toNat)

mutual

/-- An index argument as the canonical form's typed tree. Every node other than
an operator application is opaque to the walk, so only its kind is kept. -/
def typed : Ast → Option Expression
  | .num m 0 => some (.number (.int m))
  | .num m e => .number <$> floatLiteral (m < 0) m.natAbs (10 ^ e)
  | .var name => some (.reference name)
  | .node op args => do return .node op (← typedList args) []
  | .const _ => some (.node "const" [] [])
  | .array _ _ => some (.node "makearray" [] [])
  | .faq _ _ _ _ _ | .faqWhere _ _ _ _ _ _ | .faqJoin _ _ _ _ _ _ _ => some (.node "faq" [] [])
  | .apply _ _ => some (.node "apply_operator" [] [])

def typedList : List Ast → Option (List Expression)
  | [] => some []
  | a :: rest => do return (← typed a) :: (← typedList rest)

end

/-- The canonical form, or `none` when it is refused (a non-finite literal,
`0/0`). It orders the operands of `+` and `*`, which decides their partial results. -/
def canonicalIndex (e : Ast) : Option Expression := do
  (canonicalize Expression.render roundFloat "" (← typed e)).toOption

/-! ## The walk -/

/-- Inclusive integer bounds, or unknown. -/
abbrev Bounds := Option (Int × Int)

/-- `coefficient · k` plus a rest within `bounds`. -/
structure Affine where
  coefficient : Int
  bounds : Bounds
  deriving DecidableEq, Repr

namespace Affine

def int64 (n : Int) : Bool := -(2 ^ 63) ≤ n && n < 2 ^ 63

/-- Not affine outside the signed 64-bit range. -/
def checked (a : Affine) : Option Affine :=
  if int64 a.coefficient && a.bounds.all (fun b => int64 b.1 && int64 b.2) then some a else none

def constant (n : Int) : Affine := ⟨0, some (n, n)⟩

/-- The one value of a node with coefficient 0 and bounds `[v, v]`. -/
def pinned (a : Affine) : Option Int :=
  match a with
  | ⟨0, some (lo, hi)⟩ => if lo = hi then some lo else none
  | _ => none

def add (a b : Affine) : Affine :=
  ⟨a.coefficient + b.coefficient, do
    let x ← a.bounds
    let y ← b.bounds
    return (x.1 + y.1, x.2 + y.2)⟩

def scale (n : Int) (a : Affine) : Affine :=
  ⟨n * a.coefficient, a.bounds.map fun (lo, hi) => (min (n * lo) (n * hi), max (n * lo) (n * hi))⟩

/-- The left fold of `step` over the operands from the first one, each result in
the signed 64-bit range. -/
def running (step : Affine → Affine → Affine) (first : Affine) (rest : List Affine) :
    Option Affine :=
  rest.foldlM (fun acc b => (step acc b).checked) first

def sub (a b : Affine) : Affine := a.add (b.scale (-1))

/-- The product of the pinned values, each running product in the signed 64-bit
range. -/
def pinnedProduct : List Int → Option Int
  | [] => some 1
  | first :: rest => rest.foldlM (fun acc n => if int64 (acc * n) then some (acc * n) else none) first

/-- A product is affine when every operand but at most one is pinned. -/
def product (operands : List Affine) : Option Affine := do
  let factor ← pinnedProduct (operands.filterMap pinned)
  match operands.filter (fun a => a.pinned.isNone) with
  | [] => some (constant factor)
  | [a] => some (a.scale factor)
  | _ => none

def combine (op : String) (operands : List Affine) : Option Affine :=
  if op = "+" then
    match operands with
    | [] => some (constant 0)
    | a :: rest => running add a rest
  else if op = "-" then
    match operands with
    | [] => none
    | [a] => some (a.scale (-1))
    | a :: rest => running sub a rest
  else if op = "*" then product operands
  else none

end Affine

/-- The integer value of an integer literal, or of a float literal that has one. -/
def integral : Literal → Option Int
  | .int n => some n
  | .float negative m k =>
    let magnitude : Option Nat :=
      if 0 ≤ k then some (m * 2 ^ k.toNat)
      else if m % 2 ^ (-k).toNat = 0 then some (m / 2 ^ (-k).toNat) else none
    magnitude.map fun n => if negative then -(n : Int) else n

mutual

/-- The walk over a canonical form, for the frame symbol `frame`. `range` gives
the bounds of the index symbols in scope and is unknown for any other name. -/
def walk (frame : String) (range : String → Bounds) : Expression → Option Affine
  | .number n => do (Affine.constant (← integral n)).checked
  | .reference name =>
    if name = frame then some ⟨1, some (0, 0)⟩ else Affine.checked ⟨0, range name⟩
  | .node op args [] => do (← Affine.combine op (← walkList frame range args)).checked
  | .node _ _ (_ :: _) => none

def walkList (frame : String) (range : String → Bounds) : List Expression → Option (List Affine)
  | [] => some []
  | a :: rest => do return (← walk frame range a) :: (← walkList frame range rest)

end

/-- The walk applied to an index argument as written. -/
def indexAffine (frame : String) (range : String → Bounds) (e : Ast) : Option Affine := do
  walk frame range (← canonicalIndex e)

/-- A range bound that is an integer literal. -/
def literalInt (e : Ast) : Option Int := do
  let .number n ← canonicalIndex e | none
  integral n

/-! ## The lag -/

/-- One axis of a causal read (the *Admitted lag* table). -/
inductive Lag where
  /-- Exactly `[0, 0]`: this axis stays on the cell being written. -/
  | same
  /-- `hi(lag) ≤ 0`: the same cell or a later one, for every value. -/
  | later
  /-- `lo(lag) ≥ 1`, with the upper bound: strictly earlier for every value. -/
  | earlier (max : Int)
  /-- Straddling zero or not provable. The upper bound, when there is one. -/
  | unproven (max : Option Int)
  deriving DecidableEq, Repr

/-- The table's row for an index argument, or `none` when the argument does not
carry the frame symbol with coefficient 1. `lag = k − index`, so its bounds are
the walk's, negated. -/
def Lag.ofAffine (a : Affine) : Option Lag :=
  if a.coefficient ≠ 1 then none
  else match a.bounds with
    | none => some (.unproven none)
    | some (lo, hi) =>
      if lo = 0 ∧ hi = 0 then some .same
      else if -lo ≤ 0 then some .later
      else if 1 ≤ -hi then some (.earlier (-lo))
      else some (.unproven (some (-lo)))

end Esm.Expr.Recurrence
