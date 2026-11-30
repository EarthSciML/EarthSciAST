import Init.Data.Rat

/-! The certificate kernel needs only Lean's exact rational arithmetic.
`Esm.Reactions.Conservation` proves the connection to the tendency matrix. -/

namespace Esm.Reactions

def sparseDot {species : Nat} (terms : List (Fin species × Rat))
    (weights : Fin species → Rat) : Rat :=
  (terms.map fun (i, coefficient) => weights i * coefficient).sum

/-- Every basis vector has one weight per declared species, and its exact
weighted sum in each sparse reaction column is zero. -/
def checkSparseBasis (species : Nat) (columns : Array (List (Fin species × Rat)))
    (basis : Array (Array Rat)) : Bool :=
  basis.all fun weights => weights.size == species &&
    columns.all fun column => sparseDot column (fun i => weights[i.val]!) == 0

end Esm.Reactions
