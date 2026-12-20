import Std.Data.HashMap.Basic
import Std.Data.HashSet.Basic

/-! Resolved FAQ join gates. A partner list preserves the visiting order
of the corresponding range. The FAQ evaluator can drive from either side. -/

namespace Esm.Expr

variable {α : Type}

inductive JoinMember where
  | integer (value : Int)
  | category (value : String)
  deriving BEq

inductive JoinSource where
  | position
  | members (values : Array JoinMember)
  | column (name : String) (declaredData : Bool)
  deriving BEq

structure JoinSide where
  symbol : String
  source : JoinSource

structure JoinPair where
  left : JoinSide
  right : JoinSide

inductive EnvelopeSource where
  | point (x y : String)
  | rectangle (xmin ymin xmax ymax : String)
  | ring (name : String)

structure OverlapSide where
  symbol : String
  factors : EnvelopeSource

structure OverlapGate where
  source : OverlapSide
  target : OverlapSide
  epsMantissa : Int := 0
  epsExponent : Nat := 0

inductive JoinGate where
  | on (pair : JoinPair)
  | overlap (gate : OverlapGate)

def EnvelopeSource.names : EnvelopeSource → List String
  | .point x y => [x, y]
  | .rectangle xmin ymin xmax ymax => [xmin, ymin, xmax, ymax]
  | .ring name => [name]

private def EnvelopeSource.mapNames (f : String → String) : EnvelopeSource → EnvelopeSource
  | .point x y => .point (f x) (f y)
  | .rectangle xmin ymin xmax ymax => .rectangle (f xmin) (f ymin) (f xmax) (f ymax)
  | .ring name => .ring (f name)

/-- An environment entry recording that a declared key column was rounded. -/
def joinColumnPrecisionKey (name : String) : String := "{join key precision}:" ++ name

/-- A loop symbol and an alias for its same index-set key combine
positionally. Distinct key columns on one range still restrict its rows. -/
def JoinPair.positional (pair : JoinPair) : Bool :=
  pair.left.symbol == pair.right.symbol && match pair.left.source with
    | .column .. => false
    | source => source == pair.right.source

def JoinPair.mapNames (f : String → String) (pair : JoinPair) : JoinPair :=
  let side (s : JoinSide) : JoinSide :=
    ⟨f s.symbol, match s.source with
      | .column name declaredData => .column (f name) declaredData
      | source => source⟩
  ⟨side pair.left, side pair.right⟩

def JoinGate.mapNames (f : String → String) : JoinGate → JoinGate
  | .on pair => .on (pair.mapNames f)
  | .overlap gate =>
    let side (s : OverlapSide) := OverlapSide.mk (f s.symbol) (s.factors.mapNames f)
    .overlap { gate with source := side gate.source, target := side gate.target }

structure Envelope (α : Type) where
  xmin : α
  ymin : α
  xmax : α
  ymax : α

def Envelope.point (x y : α) : Envelope α := ⟨x, y, x, y⟩

/-- Extend an envelope to contain one more vertex. -/
def Envelope.includeVertex (min max : α → α → α) (box : Envelope α) (vertex : α × α) :
    Envelope α :=
  ⟨min box.xmin vertex.1, min box.ymin vertex.2, max box.xmax vertex.1, max box.ymax vertex.2⟩

/-- An empty ring encloses no point and supplies no envelope. -/
def Envelope.ring (min max : α → α → α) : List (α × α) → Option (Envelope α)
  | [] => none
  | first :: rest => some (rest.foldl (includeVertex min max) (point first.1 first.2))

/-- Both envelopes are inflated before comparing their closed boundaries. -/
def Envelope.inflate (sub add : α → α → α) (eps : α) (box : Envelope α) : Envelope α :=
  ⟨sub box.xmin eps, sub box.ymin eps, add box.xmax eps, add box.ymax eps⟩

def Envelope.intersects (le : α → α → Bool) (q c : Envelope α) : Bool :=
  le q.xmin c.xmax && le c.xmin q.xmax && le q.ymin c.ymax && le c.ymin q.ymax

def overlapPositionLE (a b : Int × Int) : Bool :=
  decide (a.1 < b.1 ∨ a.1 = b.1 ∧ a.2 ≤ b.2)

/-- The §5.5.6 broad-phase oracle. Each row carries its one-based position,
and the resulting pairs are in ascending position order. -/
def overlapCandidates (le : α → α → Bool) (sub add : α → α → α) (eps : α)
    (queries cells : List (Int × Envelope α)) : List (Int × Int) :=
  let inflateRows := List.map fun (i, box) => (i, Envelope.inflate sub add eps box)
  let cells := inflateRows cells
  ((inflateRows queries).flatMap fun (i, q) => cells.filterMap fun (j, c) =>
    if q.intersects le c then some (i, j) else none).mergeSort overlapPositionLE

/-- Membership for a gate when both symbols are bound, and ordered partners
when one symbol still needs to be visited. -/
structure JoinPositions where
  order : List Int := []
  members : Std.HashSet Int := {}

structure JoinPartners where
  left : String
  right : String
  leftByRight : Std.HashMap Int JoinPositions
  rightByLeft : Std.HashMap Int JoinPositions
  leftActive : Option JoinPositions := none
  rightActive : Option JoinPositions := none

private def positionsOf (order : List Int) : JoinPositions :=
  ⟨order, order.foldl (fun set i => set.insert i) {}⟩

/-- Index each candidate from both orientations. Restore each range's own
visiting order for accumulation and record the eligible starting positions. -/
def JoinPartners.ofOverlapCandidates (left right : String) (leftOrder rightOrder : List Int)
    (candidates : List (Int × Int)) : JoinPartners :=
  let candidates := if left == right then candidates.filter (fun (l, r) => l == r) else candidates
  let leftRanks := leftOrder.zipIdx.foldl (fun (m : Std.HashMap Int Nat) (i, rank) =>
    m.insert i rank) {}
  let rightRanks := rightOrder.zipIdx.foldl (fun (m : Std.HashMap Int Nat) (i, rank) =>
    m.insert i rank) {}
  let gather (pairs : List (Int × Int)) (ranks : Std.HashMap Int Nat) :=
    let rows := pairs.foldl (fun (m : Std.HashMap Int (List Int)) (key, value) =>
      m.insert key (value :: m.getD key [])) {}
    rows.fold (fun (m : Std.HashMap Int JoinPositions) key partners =>
      m.insert key (positionsOf (partners.mergeSort fun a b => decide (ranks.getD a 0 ≤ ranks.getD b 0)))) {}
  let leftByRight := gather (candidates.map fun (l, r) => (r, l)) leftRanks
  let rightByLeft := gather candidates rightRanks
  { left, right, leftByRight, rightByLeft
    leftActive := some (positionsOf (leftOrder.filter rightByLeft.contains))
    rightActive := some (positionsOf (rightOrder.filter leftByRight.contains)) }

inductive JoinKey (α : Type) where
  | number (value : α)
  | infinity (negative : Bool)
  | category (value : String)

private def JoinKey.le (le : α → α → Bool) : JoinKey α → JoinKey α → Bool
  | .category a, .category b => decide (a ≤ b)
  | _, .category _ => true
  | .category _, _ => false
  | .number a, .number b => le a b
  | .infinity a, .infinity b => a || !b
  | .infinity negative, .number _ => negative
  | .number _, .infinity negative => !negative

private structure KeyRow (α : Type) where
  key : JoinKey α
  position : Int
  order : Nat
  left : Bool

/-- Sort the two columns by exact key and group equal keys. Order within a
group is the visiting order on each side, irrespective of key order. -/
def JoinPartners.ofKeys (le : α → α → Bool) (pair : JoinPair)
    (left right : List (Int × JoinKey α)) : JoinPartners :=
  let rows (isLeft : Bool) (keys : List (Int × JoinKey α)) : List (KeyRow α) :=
    keys.zipIdx.map fun ((position, key), order) => ⟨key, position, order, isLeft⟩
  let equalKey (a b : KeyRow α) := a.key.le le b.key && b.key.le le a.key
  let sorted := (rows true left ++ rows false right).mergeSort fun a b =>
    if equalKey a b then decide (a.order ≤ b.order) else a.key.le le b.key
  let partners : JoinPartners := (sorted.splitBy equalKey).foldl (fun partners group =>
    let l := (group.filter (·.left)).map (·.position)
    let r := (group.filter (fun row => !row.left)).map (·.position)
    if l.isEmpty || r.isEmpty then partners else
    let lp := positionsOf l
    let rp := positionsOf r
    { partners with
      leftByRight := r.foldl (fun m i => m.insert i lp) partners.leftByRight
      rightByLeft := l.foldl (fun m i => m.insert i rp) partners.rightByLeft })
    { left := pair.left.symbol, right := pair.right.symbol, leftByRight := {}, rightByLeft := {} }

  { partners with
    leftActive := some (positionsOf (left.map Prod.fst |>.filter partners.rightByLeft.contains))
    rightActive := some (positionsOf (right.map Prod.fst |>.filter partners.leftByRight.contains)) }

end Esm.Expr
