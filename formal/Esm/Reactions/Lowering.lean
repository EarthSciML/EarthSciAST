/-! The expression tree a reaction network lowers to (esm-spec §7.4,
esm-libraries-spec §4.6.2), generic in the coefficient arithmetic and in the
tree being built.

The `esm-lean flatten` adapter runs this code with binary64 coefficients and
JSON output (`Adapter/FlattenReactions.lean`). The proofs in
`Esm/Reactions/LoweringProofs.lean` run the same code with exact decimal
coefficients and `Esm.Expr.Ast` output, and evaluate the result. -/

namespace Esm.Reactions.Lowering

/-- The coefficient arithmetic §4.6.2 rule 2 needs: the net coefficient is a
left fold of additions per side, then one subtraction. -/
structure CoeffOps (C : Type) where
  zero : C
  add : C → C → C
  sub : C → C → C
  isZero : C → Bool
  isOne : C → Bool

/-- How each kind of node of the lowered tree is built. -/
structure Emit (C R T : Type) where
  /-- The reaction's `rate`, copied as authored (rule 6). -/
  rate : R → T
  species : String → T
  /-- `{"op": "^", "args": [S, n]}`. -/
  power : String → C → T
  coefficient : C → T
  /-- An n-ary `*` node. -/
  product : List T → T
  /-- An n-ary `+` node. -/
  sum : List T → T

/-- A `{species, stoichiometry}` entry of one side of a reaction. -/
structure Entry (C : Type) where
  species : String
  coefficient : C

/-- A reaction whose sides are in listed order; a null side is empty. -/
structure Reaction (C R : Type) where
  substrates : List (Entry C)
  products : List (Entry C)
  rate : R

variable {C R T : Type}

/-- Rule 1: `k` alone with no substrates, otherwise one product with `k`
first and one factor per substrate entry in listed order. -/
def rateLaw (ops : CoeffOps C) (emit : Emit C R T) (reaction : Reaction C R) : T :=
  match reaction.substrates with
  | [] => emit.rate reaction.rate
  | substrates => emit.product (emit.rate reaction.rate :: substrates.map fun entry =>
      if ops.isOne entry.coefficient then emit.species entry.species
      else emit.power entry.species entry.coefficient)

/-- One side's total coefficient for `name`, a left fold from zero. -/
def sideSum (ops : CoeffOps C) (name : String) (side : List (Entry C)) : C :=
  side.foldl (fun sum entry => if entry.species == name then ops.add sum entry.coefficient else sum)
    ops.zero

/-- Rule 2: products minus substrates. -/
def net (ops : CoeffOps C) (name : String) (reaction : Reaction C R) : C :=
  ops.sub (sideSum ops name reaction.products) (sideSum ops name reaction.substrates)

/-- Prepare a reaction's immutable rate tree for reuse across species. -/
def prepare (ops : CoeffOps C) (emit : Emit C R T) (reaction : Reaction C R) :
    Reaction C R × T :=
  (reaction, rateLaw ops emit reaction)

/-- Rule 3: no term for a zero coefficient, the rate law itself for one,
otherwise the coefficient times the rate law. -/
def term (ops : CoeffOps C) (emit : Emit C R T) (name : String) (prepared : Reaction C R × T) :
    Option T :=
  let (reaction, rate) := prepared
  let c := net ops name reaction
  if ops.isZero c then none
  else if ops.isOne c then some rate
  else some (emit.product [emit.coefficient c, rate])

/-- Rule 4: the terms in reaction order; one term is the right-hand side, two
or more one n-ary sum, none no equation. -/
def speciesRhs (ops : CoeffOps C) (emit : Emit C R T) (reactions : List (Reaction C R × T))
    (name : String) : Option T :=
  match reactions.filterMap (term ops emit name) with
  | [] => none
  | [single] => some single
  | terms => some (emit.sum terms)

end Esm.Reactions.Lowering
