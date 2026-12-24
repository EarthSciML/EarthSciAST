import Adapter.Decimal
import Esm.Reactions.Lowering
import Esm.Rewrite.Imports

/-! Scalar reaction lowering for flattening (esm-spec §7.4 and
esm-libraries-spec §4.6). Variables and expression references remain local
until the flattening pass resolves their scopes. The tree itself is
`Esm.Reactions.Lowering.speciesRhs`, run here with binary64 coefficients;
`Esm/Reactions/LoweringProofs.lean` proves that the same code with exact
coefficients evaluates to the stoichiometric matrix times the rate vector. -/

namespace Adapter.Flatten.Reactions



open Esm.Document
open Esm.Rewrite.Imports (Entries get remove set)

private def coefficient (number : JNum) : Float :=
  match number with
  | .int value => Esm.F64.Decimal.toFloat value 0
  | .dec negative digits exponent =>
    let scale := exponent + 1 - (digits.length : Int)
    let mantissa : Int := Int.ofNat (JNum.digitsVal digits * 10 ^ scale.toNat)
    Esm.F64.Decimal.toFloat (if negative then -mantissa else mantissa) (-scale).toNat

/-- Spell a binary64 result with the document codec's integer-or-shortest-decimal
rule. The significand and scale come from the value's bits, not a decimal
display formatter. -/
private def literal (value : Float) : Except String Json := do
  let bits := value.toBits.toNat
  let negative := bits ≥ 2 ^ 63
  let exponent : Nat := bits / 2 ^ 52 % 2048
  let fraction : Nat := bits % 2 ^ 52
  if exponent == 2047 then throw "stoichiometric coefficient is outside the finite binary64 range"
  if exponent == 0 && fraction == 0 then return .num (.int 0)
  let mantissa := if exponent == 0 then fraction else 2 ^ 52 + fraction
  let scale : Int := if exponent == 0 then -1074 else (exponent : Int) - 1075
  let (numerator, denominator) := Esm.F64.Decimal.scale2 mantissa 1 scale
  let magnitude : Int := Int.ofNat (numerator / denominator)
  let integer := if negative then -magnitude else magnitude
  if numerator % denominator = 0 ∧ -(2 ^ 63 : Int) ≤ integer ∧ integer < 2 ^ 63 then
    return .num (.int integer)
  let (digits, decimalExponent) := Adapter.Doc.shortest mantissa scale
  return .num (.dec (decide negative) digits decimalExponent)

private def op (name : String) (args : List Json) : Json :=
  .obj [("op", .str name), ("args", .arr args)]

private def readSide (species : List String) (side : String) (value : Json) :
    Except String (List (Esm.Reactions.Lowering.Entry Float)) := do
  if let .null := value then return []
  let .arr entries := value | throw s!"{side} must be an array or null"
  entries.mapM fun entry => do
    let some (.str name) := get entry "species" | throw s!"{side} entry must name a species"
    unless species.contains name do throw s!"{side} references unknown species '{name}'"
    let some (.num number) := get entry "stoichiometry"
      | throw s!"{side} for '{name}' must have a numeric stoichiometry"
    let value := coefficient number
    unless 0 < value ∧ value.isFinite do
      throw s!"{side} for '{name}' must have positive finite stoichiometry"
    return ⟨name, value⟩

private def readReaction (species : List String) (value : Json) :
    Except String (Esm.Reactions.Lowering.Reaction Float Json) := do
  let some substrateField := get value "substrates" | throw "reaction is missing substrates"
  let some productField := get value "products" | throw "reaction is missing products"
  let some rate := get value "rate" | throw "reaction is missing its rate"
  match rate with
  | .num _ | .str _ | .obj _ => pure ()
  | _ => throw "reaction rate must be an expression"
  return ⟨← readSide species "substrates" substrateField, ← readSide species "products" productField,
    rate⟩

/-- Rule 2: each side is its own binary64 left fold. Entries of a repeated
species still contribute separate substrate factors to the rate law. -/
private def binary64 : Esm.Reactions.Lowering.CoeffOps Float where
  zero := 0
  add := (· + ·)
  sub := (· - ·)
  isZero c := c == 0
  isOne c := c == 1

private def json : Esm.Reactions.Lowering.Emit Float Json (Except String Json) where
  rate := pure
  species name := pure (.str name)
  power name c := return op "^" [.str name, ← literal c]
  coefficient := literal
  product factors := return op "*" (← factors.mapM id)
  sum terms := return op "+" (← terms.mapM id)

private def derivedEquation
    (reactions : List (Esm.Reactions.Lowering.Reaction Float Json × Except String Json))
    (name : String) : Except String (Option Json) := do
  let some rhs := Esm.Reactions.Lowering.speciesRhs binary64 json reactions name | return none
  let lhs := set (op "D" [.str name]) "wrt" (.str "t")
  return some (.obj [("lhs", lhs), ("rhs", ← rhs)])

private def speciesVariable (entry : String × Json) : Except String (String × Bool × Json) := do
  let (name, declaration) := entry
  let .obj _ := declaration | throw s!"species '{name}' must have an object declaration"
  let reservoir ← match get declaration "constant" with
    | none => pure false
    | some (.bool value) => pure value
    | _ => throw s!"species '{name}': constant must be a boolean"
  let kind := if reservoir then "parameter" else "unknown"
  return (name, reservoir, set (remove declaration "constant") "type" (.str kind))

private def parameterVariable (entry : String × Json) : Except String (String × Json) := do
  let (name, declaration) := entry
  let .obj _ := declaration | throw s!"reaction parameter '{name}' must have an object declaration"
  let shaped := match get declaration "shape" with
    | some (.arr (_ :: _)) => true
    | _ => false
  match get declaration "default" with
  | none | some .null | some (.num _) => pure ()
  | some (.arr _) => unless shaped do throw s!"reaction parameter '{name}' has an array default but no shape"
  | _ => throw s!"reaction parameter '{name}' must have a numeric default"
  return (name, set declaration "type" (.str "parameter"))

/-- Convert a resolved reaction system into model-style declarations and
local equation ASTs. Defaults and update bindings remain on their declarations.
Each non-reservoir with nonzero stoichiometry receives one equation in species
order. Additional constraint equations follow in their original order. -/
def lower (component : Json) : Except String (Json × List String) := do
  let some (.obj species) := get component "species" | throw "reaction system must declare species"
  let some (.obj parameters) := get component "parameters"
    | throw "reaction system must declare parameters"
  let some (.arr reactions) := get component "reactions" | throw "reaction system must declare reactions"
  let speciesNames := species.map Prod.fst
  let declaredSpecies ← species.mapM speciesVariable
  let declaredParameters ← parameters.mapM parameterVariable
  for (name, _) in declaredParameters do
    if speciesNames.contains name then throw s!"duplicate species and parameter name '{name}'"
  let reactions ← reactions.zipIdx.mapM fun (reaction, index) =>
    (readReaction speciesNames reaction).mapError fun msg => s!"reaction {index + 1}: {msg}"
  let prepared := reactions.map (Esm.Reactions.Lowering.prepare binary64 json)
  let derived ← declaredSpecies.filterMapM fun (name, reservoir, _) => do
    if reservoir then return none
    derivedEquation prepared name
  let constraints ← match get component "constraint_equations" with
    | none => pure []
    | some (.arr equations) => pure equations
    | _ => throw "constraint_equations must be an array"
  let declarations : Entries := declaredSpecies.map (fun (name, _, declaration) => (name, declaration)) ++
    declaredParameters
  let participants := reactions.flatMap fun reaction =>
    (reaction.substrates ++ reaction.products).map (·.species)
  return (.obj [("variables", .obj declarations), ("equations", .arr (derived ++ constraints))],
    participants.eraseDups)

end Adapter.Flatten.Reactions
