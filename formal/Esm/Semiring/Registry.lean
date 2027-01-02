/-! # The closed FAQ semiring registry (CONFORMANCE_SPEC §5.6) -/

namespace Esm.Semiring

/-- The semirings a `faq` can name in its `semiring` field. The list is closed: a
document cannot add one, and a new row is a change to the specification. Each row
fixes the reduction ⊕ and the value of an empty one (`Esm.Expr.faqIdentity`), and the
product ⊗ and the value of an empty one (`operations`). -/
inductive Name where
  | sumProduct
  | maxProduct
  | minSum
  | maxSum
  | boolAndOr
  deriving DecidableEq

/-- How each semiring is written in a document. -/
def Name.spelling : Name → String
  | .sumProduct => "sum_product"
  | .maxProduct => "max_product"
  | .minSum => "min_sum"
  | .maxSum => "max_sum"
  | .boolAndOr => "bool_and_or"

/-- Read the `semiring` field. Any other spelling is an error in every binding. The
schema's enumeration excludes it too, so a binding that does not evaluate refuses it
when it validates. -/
def Name.parse : String → Except String Name
  | "sum_product" => .ok .sumProduct
  | "max_product" => .ok .maxProduct
  | "min_sum" => .ok .minSum
  | "max_sum" => .ok .maxSum
  | "bool_and_or" => .ok .boolAndOr
  | other => .error s!"unregistered semiring {other}"

/-- The reduction ⊕ of each semiring. The author writes the product of factors in the
body Expression (esm-spec §4.8.3); a scalar FAQ evaluator uses only ⊕. -/
def Name.reduction : Name → String
  | .sumProduct => "+"
  | .maxProduct | .maxSum => "max"
  | .minSum => "min"
  | .boolAndOr => "bool_and_or"

/-- The reduction of a `faq` from its fields `semiring` and `reduce`. `semiring`
decides when both are written, so `semiring: "min_sum"` reduces with `min` whatever
`reduce` says. `reduce` alone is the older shorthand for the same reductions: `"+"`,
`"*"`, `"max"` or `"min"`. With neither, the reduction is `+`, that of
`sum_product`. -/
def resolveReduction (semiring legacy : Option String) : Except String String :=
  match semiring with
  | some name => Name.reduction <$> Name.parse name
  | none =>
    match legacy with
    | some "bool_and_or" => .error "bool_and_or requires the semiring field"
    | _ => .ok (legacy.getD "+")

/-- The `bool_and_or` reduction: whether any term is true, starting from false. Every
term is tested, including those after the first true one, because evaluating a term
can fail. The result does not depend on the order of the terms
(`foldBoolM_except_perm`). -/
def foldBoolM {α : Type} {m : Type → Type} [Monad m] (items : List α)
    (term : α → m Bool) : m Bool :=
  items.foldlM (fun acc item => do
    let value ← term item
    pure (acc || value)) false

end Esm.Semiring
