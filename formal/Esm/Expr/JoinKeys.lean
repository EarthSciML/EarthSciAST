import Lean.Data.Json

/-! The `join_key_kind` refusal of a FAQ `join.on` key that names a ragged or
derived range directly (CONFORMANCE §5.5.8, formal/QUESTIONS.md Q-116). A
ragged position repeats across parent rows and a derived position is not its
member, so a key that names such a range — by its loop symbol or by the index
set it draws — has no agreed value per position. A declared data column over
such a range (a derived set's `member_factor`) is not a direct key: it compares
its stored values and is never refused here. The adapter (`Adapter/Joins.lean`)
refuses a node for which `joinKeyKindFault` finds a key, before it resolves any
join side. -/

namespace Esm.Expr

open Lean

/-- The index set a key names directly, from the node's ranges (by name): a
range symbol's `from`, or an index set one of the ranges draws. Any other key,
a declared data column included, names no index set here. -/
def directKeySet (ranges : List (String × Json)) (key : String) : Option String :=
  match ranges.lookup key with
  | some range => (range.getObjValAs? String "from").toOption
  | none =>
    let drawn := ranges.filterMap fun (_, range) => (range.getObjValAs? String "from").toOption
    if drawn.contains key then some key else none

/-- The declared kind of `set` in the document's `index_sets`, when it is one a
key cannot name directly. -/
def unkeyedKind (sets : Json) (set : String) : Option String :=
  match ((sets.getObjValD set).getObjValAs? String "kind").toOption with
  | some "ragged" => some "ragged"
  | some "derived" => some "derived"
  | _ => none

/-- The first of `keys` that names a ragged or derived range directly, with
the index set and its kind. -/
def joinKeyKindFault (sets : Json) (ranges : List (String × Json)) (keys : List String) :
    Option (String × String × String) :=
  keys.findSome? fun key => do
    let set ← directKeySet ranges key
    let kind ← unkeyedKind sets set
    pure (key, set, kind)

/-- Every FAQ node with an `on` key that names a range over a set declared
`ragged` or `derived` directly is refused, whichever key that is. -/
theorem joinKeyKindFault_direct_isSome (sets : Json) (ranges : List (String × Json))
    (keys : List String) (key set kind : String)
    (hkey : key ∈ keys) (hset : directKeySet ranges key = some set)
    (hkind : (sets.getObjValD set).getObjValAs? String "kind" = .ok kind)
    (hunkeyed : kind = "ragged" ∨ kind = "derived") :
    (joinKeyKindFault sets ranges keys).isSome := by
  unfold joinKeyKindFault
  rw [List.findSome?_isSome_iff]
  refine ⟨key, hkey, ?_⟩
  rcases hunkeyed with rfl | rfl <;> simp [hset, unkeyedKind, hkind, Except.toOption]

/-- In particular a key naming a range symbol whose `from` is a ragged or
derived set is refused, at any position among the node's keys. -/
theorem joinKeyKindFault_rangeSymbol (sets : Json) (ranges : List (String × Json))
    (keys : List String) (key set kind : String) (range : Json)
    (hkey : key ∈ keys) (hrange : ranges.lookup key = some range)
    (hfrom : range.getObjValAs? String "from" = .ok set)
    (hkind : (sets.getObjValD set).getObjValAs? String "kind" = .ok kind)
    (hunkeyed : kind = "ragged" ∨ kind = "derived") :
    (joinKeyKindFault sets ranges keys).isSome :=
  joinKeyKindFault_direct_isSome sets ranges keys key set kind hkey
    (by simp [directKeySet, hrange, hfrom, Except.toOption]) hkind hunkeyed

/-- A key that is neither a range symbol nor an index set one of the ranges
draws — a declared data column such as a derived set's `member_factor` — is
never refused, whatever the kinds of the sets its ranges draw. -/
theorem joinKeyKindFault_dataColumn (sets : Json) (ranges : List (String × Json))
    (key : String) (hsym : ranges.lookup key = none)
    (hdrawn : key ∉ ranges.filterMap fun (_, range) =>
      (range.getObjValAs? String "from").toOption) :
    joinKeyKindFault sets ranges [key] = none := by
  simp [joinKeyKindFault, directKeySet, hsym, hdrawn]

end Esm.Expr
