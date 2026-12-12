import Init.Data.Rat
import Init.Data.List.Sort

/-! The certificate kernel needs only Lean's exact rational arithmetic.
`Esm.Reactions.Conservation` proves the connection to the tendency matrix. -/

namespace Esm.Reactions

def sparseDot {species : Nat} (terms : List (Fin species × Rat))
    (weights : Fin species → Rat) : Rat :=
  (terms.map fun (i, coefficient) => weights i * coefficient).sum

/-- Free and pivot coordinates partition the declared species. -/
def orderedSpeciesCoordinates {species : Nat} (free pivot : Array (Fin species)) : List Nat :=
  ((free ++ pivot).toList.map Fin.val).mergeSort (· ≤ ·)

def checkOrderedSpecies (species : Nat) (coordinates : List Nat) : Bool :=
  coordinates == List.range species

def checkSpeciesCoverage (species : Nat) (free pivot : Array (Fin species)) : Bool :=
  checkOrderedSpecies species (orderedSpeciesCoordinates free pivot)

/-- Reify just the factors used by the sparse dot products. A kernel check
does not need to repeatedly traverse a full weight vector to find each term. -/
def prepareWeightedDot {width : Nat} (expected : Rat) (terms : List (Fin width × Rat))
    (weights : Array Rat) : Rat × List (Rat × Rat) :=
  (expected, terms.map fun (i, entry) => (weights[i.val]!, entry))

def prepareUnitRow {width : Nat} (row : Nat)
    (columns : Array (Nat × List (Fin width × Rat))) (weights : Array Rat) :
    Array (Rat × List (Rat × Rat)) :=
  columns.map fun (column, terms) =>
    prepareWeightedDot (if row == column then 1 else 0) terms weights

def prepareConservationRow {species : Nat}
    (columns : Array (List (Fin species × Rat))) (weights : Array Rat) :
    Array (Rat × List (Rat × Rat)) :=
  columns.map fun terms => prepareWeightedDot 0 terms weights

/-- Check exact weighted sums against their expected values. -/
def checkWeightedDots (checks : Array (Rat × List (Rat × Rat))) : Bool :=
  checks.all fun (expected, terms) =>
    (terms.map fun (weight, entry) => weight * entry).sum == expected

/-- These dot products reduce to zero from their weights alone. -/
def trivialZeroDot (check : Rat × List (Rat × Rat)) : Bool :=
  check.1 == 0 && check.2.all fun (weight, _) => weight == 0

def nontrivialDotChecks (checks : Array (Rat × List (Rat × Rat))) : Array (Rat × List (Rat × Rat)) :=
  checks.filter fun check => !trivialZeroDot check

/-- Every basis vector has one weight per declared species, and its exact
weighted sum in each sparse reaction column is zero. -/
def checkSparseBasis (species : Nat) (columns : Array (List (Fin species × Rat)))
    (basis : Array (Array Rat)) : Bool :=
  basis.all fun weights => weights.size == species &&
    checkWeightedDots (prepareConservationRow columns weights)

end Esm.Reactions
