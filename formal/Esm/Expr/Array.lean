import Mathlib.Data.List.Basic

/-! Array storage and the shape operations of esm-spec §4.3.
Coordinates in this module are zero-based. Cells are stored in row-major
order, irrespective of the index order used by an operation. -/

namespace Esm.Expr

inductive ShapeOp where
  | reshape (dims : List (Nat ⊕ String))
  | transpose (perm : Option (List Nat))
  | concat (axis : Nat)
  | broadcast (fn : String)
  | makearray (regions : List (List (Int × Int)))

structure ArrayData (β : Type) where
  dims : List Nat
  cells : List β

namespace ArrayData

variable {β ε : Type}

def scalar (cell : β) : ArrayData β := ⟨[], [cell]⟩

def coords : List Nat → List (List Nat)
  | [] => [[]]
  | n :: ns =>
    let tail := coords ns
    (List.range n).flatMap fun i => tail.map (i :: ·)

private def within (dims ix : List Nat) : Bool :=
  dims.length == ix.length && (ix.zip dims).all fun (i, n) => i < n

def offset (dims ix : List Nat) : Nat :=
  (dims.zip ix).foldl (fun acc (n, i) => acc * n + i) 0

def at? (data : ArrayData β) (ix : List Nat) : Option β :=
  if within data.dims ix then data.cells[offset data.dims ix]? else none

/-- Read a contiguous trailing slice at an already checked leading offset.
Both the offset and the size are measured in row-major blocks. -/
def trailingSlice (data : ArrayData β) (prefixRank prefixOffset : Nat) : ArrayData β :=
  let dims := data.dims.drop prefixRank
  let width := dims.prod
  ⟨dims, (data.cells.drop (prefixOffset * width)).take width⟩

private def coordsFromColumnOffset : List Nat → Nat → List Nat
  | [], _ => []
  | n :: ns, pos => pos % n :: coordsFromColumnOffset ns (pos / n)

/-- The first axis varies fastest when relabeling the elements by reshape. -/
def reshape (dims : List Nat) (source : ArrayData β) : Option (ArrayData β) := do
  guard (dims.prod = source.dims.prod ∧ source.cells.length = source.dims.prod)
  let cells ← (coords dims).mapM fun ix =>
    source.at? (coordsFromColumnOffset source.dims (offset dims.reverse ix.reverse))
  return ⟨dims, cells⟩

def transposeOrder (perm : Option (List Nat)) (rank : Nat) : Option (List Nat) := do
  let axes := List.range rank
  let order := perm.getD axes.reverse
  guard (order.length = axes.length ∧ axes.all order.contains)
  return order

def transpose (perm : Option (List Nat)) (source : ArrayData β) : Option (ArrayData β) := do
  let axes := List.range source.dims.length
  let order ← transposeOrder perm source.dims.length
  let dims ← order.mapM fun axis => source.dims[axis]?
  let cells ← (coords dims).mapM fun ix => do
    let input ← axes.mapM fun axis => ix[order.idxOf axis]?
    source.at? input
  return ⟨dims, cells⟩

private def concatAt (axis : Nat) : List (ArrayData β) → List Nat → Nat → Option β
  | [], _, _ => none
  | src :: sources, ix, i => do
    let n ← src.dims[axis]?
    if i < n then src.at? (ix.set axis i)
    else concatAt axis sources ix (i - n)

def concatDims (axis : Nat) (shapes : List (List Nat)) : Option (List Nat) := do
  let first ← shapes.head?
  let extents ← shapes.mapM fun dims => do
    let n ← dims[axis]?
    guard (dims.set axis 0 = first.set axis 0)
    return n
  return first.set axis extents.sum

def concat (axis : Nat) (operands : List (ArrayData β)) : Option (ArrayData β) := do
  let dims ← concatDims axis (operands.map (·.dims))
  let cells ← (coords dims).mapM fun (ix : List Nat) => do
    let i ← ix[axis]?
    concatAt axis operands ix i
  return ⟨dims, cells⟩

/-- Anonymous operands align from the first axis. Missing trailing dimensions
replicate, as do explicitly singleton dimensions. -/
def mergeDims : List Nat → List Nat → Option (List Nat)
  | [], b => some b
  | a, [] => some a
  | a :: as, b :: bs => do
    let n ← if a = b ∨ b = 1 then some a else if a = 1 then some b else none
    return n :: (← mergeDims as bs)

def broadcastAt (data : ArrayData β) (ix : List Nat) : Option β :=
  data.at? ((data.dims.zip ix).map fun (n, i) => if n = 1 then 0 else i)

/-- Read each broadcast operand at one result coordinate and apply the scalar
operation there. An operand that cannot supply the coordinate faults. -/
def broadcastCell (apply : List β → Except ε β) (shapeError : ε)
    (operands : List (ArrayData β)) (ix : List Nat) : Except ε β := do
  let some args := operands.mapM (broadcastAt · ix) | throw shapeError
  apply args

def broadcast (apply : List β → Except ε β) (shapeError : ε)
    (operands : List (ArrayData β)) : Except ε (ArrayData β) := do
  let some dims := operands.foldlM (fun ds operand => mergeDims ds operand.dims) []
    | throw shapeError
  let cells ← (coords dims).mapM (broadcastCell apply shapeError operands)
  return ⟨dims, cells⟩

def emptyRegion (region : List (Int × Int)) : Bool :=
  region.any fun (lo, hi) => hi == lo - 1

def invertedRegion (region : List (Int × Int)) : Bool :=
  region.any fun (lo, hi) => hi < lo - 1

/-- A non-empty region that starts below position 1 on some axis
(`makearray_region_out_of_range`, §4.3.2): positions are 1-based. -/
def outOfRangeRegion (region : List (Int × Int)) : Bool :=
  !emptyRegion region && region.any fun (lo, _) => lo < 1

/-- The load refusal a `makearray`'s regions carry, if any (§4.3.2): the
first defective region in `regions` order decides, and within one region an
inverted pair is reported before a start below 1. -/
def regionDefect (regions : List (List (Int × Int))) : Option String :=
  regions.findSome? fun r =>
    if invertedRegion r then some "makearray_region_inverted"
    else if outOfRangeRegion r then some "makearray_region_out_of_range"
    else none

def extent (bound : Int × Int) : Nat :=
  (bound.2 - bound.1 + 1).toNat

private def contains (region : List (Int × Int)) (ix : List Int) : Bool :=
  (region.zip ix).all fun ((lo, hi), i) => lo ≤ i && i ≤ hi

/-- Match all non-singleton axes. Singleton region axes may be dropped from
the source shape. -/
private def regionCoordinates : List (Int × Int) → List Nat → List Int → Option (List Nat)
  | [], [], [] => some []
  | (lo, hi) :: rs, ns, i :: is => do
    let n := extent (lo, hi)
    match ns with
    | k :: ks =>
      if n = k then (regionCoordinates rs ks is).map ((i - lo).toNat :: ·)
      else if n = 1 then regionCoordinates rs ns is
      else none
    | [] => if n = 1 then regionCoordinates rs [] is else none
  | _, _, _ => none

/-- The regions that cover at least one cell. -/
def nonEmptyRegions (regions : List (List (Int × Int))) : List (List (Int × Int)) :=
  regions.filter fun r => !emptyRegion r

/-- The extent of one axis: the largest `stop` on that axis over the
non-empty regions, or 0 when every region is empty. -/
def axisExtent (regions : List (List (Int × Int))) (axis : Nat) : Nat :=
  ((nonEmptyRegions regions).map fun r => (r[axis]?.map fun b => b.2.toNat).getD 0).foldr max 0

/-- The assembled extents: `1 … max stop` on each axis, over the non-empty
regions only. The rank is the common length of the regions' bound lists. -/
def regionDims (regions : List (List (Int × Int))) : Option (List Nat) :=
  match regions with
  | [] => none
  | first :: _ =>
    if regions.all fun r => r.length == first.length && !invertedRegion r then
      some ((List.range first.length).map (axisExtent regions))
    else none

/-- The regions that hold cells, each with its value. -/
def regionEntries (regions : List (List (Int × Int))) (values : List (ArrayData β)) :
    List (List (Int × Int) × ArrayData β) :=
  (regions.zip values).filter fun (r, _) => !emptyRegion r

/-- The cells of an array of the given extents filled from region entries.
Positions are absolute and 1-based; later entries take precedence at covered
cells, and a cell no entry covers holds `zero`. -/
def assembleCells (dims : List Nat) (entries : List (List (Int × Int) × ArrayData β))
    (zero : β) : Option (List β) := do
  for (region, source) in entries do
    unless source.dims.isEmpty do
      let _ ← regionCoordinates region source.dims (region.map Prod.fst)
  let laterFirst := entries.reverse
  (coords dims).mapM fun (ix : List Nat) => do
    let position := ix.map fun i => Int.ofNat i + 1
    match laterFirst.find? (fun (r, _) => contains r position) with
    | none => return zero
    | some (region, source) =>
      if source.dims.isEmpty then source.at? []
      else source.at? (← regionCoordinates region source.dims position)

def assemble (dims : List Nat) (entries : List (List (Int × Int) × ArrayData β)) (zero : β) :
    Option (ArrayData β) := do
  return ⟨dims, ← assembleCells dims entries zero⟩

/-- Assembly over `1 … max stop` on each axis (§4.3.2). Empty regions
contribute neither cells nor extent. -/
def makearray (regions : List (List (Int × Int))) (values : List (ArrayData β))
    (zero : β) : Option (ArrayData β) := do
  guard (regions.length = values.length)
  assemble (← regionDims regions) (regionEntries regions values) zero

end ArrayData
end Esm.Expr
