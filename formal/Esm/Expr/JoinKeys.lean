import Lean.Data.Json

/-! Which index set a FAQ `join.on` key is read at, and the `join_key_kind`
refusal of a key read at a ragged or derived range (CONFORMANCE §5.5.8,
formal/QUESTIONS.md Q-116). A ragged position repeats across parent rows and
a derived position is not its member, so neither range has one agreed key
value per position. The adapter (`Adapter/Joins.lean`) refuses a node for
which `joinKeyKindFault` finds a key, before it resolves any join side. -/

namespace Esm.Expr

open Lean

/-- The index set a key is read at, from the node's ranges (by name) and the
document's declared variable shapes. A key names a range symbol (its `from`),
an index set one of the ranges draws, or a declared 1-D column whose sole axis
one of the ranges draws. Otherwise the key resolves to no index set here. -/
def joinKeySet (ranges : List (String × Json)) (shapes : List (String × List String))
    (key : String) : Option String :=
  let drawn := ranges.filterMap fun (_, range) => (range.getObjValAs? String "from").toOption
  match ranges.lookup key with
  | some range => (range.getObjValAs? String "from").toOption
  | none =>
    if drawn.contains key then some key
    else match shapes.lookup key with
      | some [axis] => if drawn.contains axis then some axis else none
      | _ => none

/-- The declared kind of `set` in the document's `index_sets`, when it is one a
join key cannot be read at. -/
def unkeyedKind (sets : Json) (set : String) : Option String :=
  match ((sets.getObjValD set).getObjValAs? String "kind").toOption with
  | some "ragged" => some "ragged"
  | some "derived" => some "derived"
  | _ => none

/-- The first of `keys` read at a ragged or derived range, with the index set
and its kind. -/
def joinKeyKindFault (sets : Json) (shapes : List (String × List String))
    (ranges : List (String × Json)) (keys : List String) : Option (String × String × String) :=
  keys.findSome? fun key => do
    let set ← joinKeySet ranges shapes key
    let kind ← unkeyedKind sets set
    pure (key, set, kind)

/-- Every document whose FAQ node has an `on` key read at a range over a set
declared `ragged` or `derived` is refused, whichever key that is. -/
theorem joinKeyKindFault_isSome (sets : Json) (shapes : List (String × List String))
    (ranges : List (String × Json)) (keys : List String) (key set kind : String)
    (hkey : key ∈ keys) (hset : joinKeySet ranges shapes key = some set)
    (hkind : (sets.getObjValD set).getObjValAs? String "kind" = .ok kind)
    (hunkeyed : kind = "ragged" ∨ kind = "derived") :
    (joinKeyKindFault sets shapes ranges keys).isSome := by
  unfold joinKeyKindFault
  rw [List.findSome?_isSome_iff]
  refine ⟨key, hkey, ?_⟩
  rcases hunkeyed with rfl | rfl <;> simp [hset, unkeyedKind, hkind, Except.toOption]

/-- In particular a key naming a range symbol whose `from` is a ragged or
derived set is refused, at any position among the node's keys. -/
theorem joinKeyKindFault_rangeSymbol (sets : Json) (shapes : List (String × List String))
    (ranges : List (String × Json)) (keys : List String) (key set kind : String) (range : Json)
    (hkey : key ∈ keys) (hrange : ranges.lookup key = some range)
    (hfrom : range.getObjValAs? String "from" = .ok set)
    (hkind : (sets.getObjValD set).getObjValAs? String "kind" = .ok kind)
    (hunkeyed : kind = "ragged" ∨ kind = "derived") :
    (joinKeyKindFault sets shapes ranges keys).isSome :=
  joinKeyKindFault_isSome sets shapes ranges keys key set kind hkey
    (by simp [joinKeySet, hrange, hfrom, Except.toOption]) hkind hunkeyed

end Esm.Expr
