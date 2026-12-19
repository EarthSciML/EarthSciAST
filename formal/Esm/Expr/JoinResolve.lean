import Esm.Expr.Join
import Esm.Expr.JoinKeys
import Lean.Data.Json

/-! Document-local resolution of FAQ equality and overlap joins
(CONFORMANCE §§5.5.6, 5.5.8). This resolves the wire names for the static
adapter (`Adapter/Static.lean`, `Adapter/Templates.lean`); it lives in `Esm` so
that properties can be proven about the code the adapter runs. The expression
evaluator builds the gates and owns the accumulation order. -/

namespace Esm.Expr.Joins

open Lean Esm.Expr

structure Scope where
  sets : Json
  shapes : List (String × List String)
  declaredData : List String
  nonconstant : List String

/-- The fields of a JSON object in order; any other value has none. -/
def fields (value : Json) : List (String × Json) :=
  (value.getObj?.toOption.map fun object => object.toArray.toList).getD []

private def strings (value : Json) : List String :=
  (value.getArr?.toOption.getD #[]).toList.filterMap fun item => item.getStr?.toOption

/-- A join key may depend on a constant computed column. Determine which
definitions reach time or state, respecting a FAQ's local index binders. -/
private partial def freeReads (sets : Json) (bound : List String) (expr : Json) : List String :=
  match expr with
  | .str name => if bound.contains name then [] else [name]
  | .obj _ =>
    let ranges := fields (expr.getObjValD "ranges")
    let outputs := strings (expr.getObjValD "output_idx")
    let scope := ranges.map Prod.fst ++ outputs ++ bound
    let args := (expr.getObjValD "args").getArr?.toOption.getD #[]
    let values := (expr.getObjValD "values").getArr?.toOption.getD #[]
    let rangeReads := ranges.flatMap fun (_, range) =>
      if let .ok axis := range.getObjValAs? String "from" then
        let decl := sets.getObjValD axis
        ((decl.getObjValAs? String "offsets").toOption.toList).filter (fun name => !bound.contains name)
      else
        (range.getArr?.toOption.getD #[]).toList.flatMap (freeReads sets bound)
    let clauses := (expr.getObjValD "join").getArr?.toOption.getD #[]
    let keys := clauses.toList.flatMap fun clause =>
      (clause.getObjValD "on").getArr?.toOption.getD #[] |>.toList.flatMap strings
    let factors := clauses.toList.flatMap fun clause =>
      let overlap := clause.getObjValD "overlap"
      strings (overlap.getObjValD "src_env") ++ strings (overlap.getObjValD "tgt_env")
    args.toList.flatMap (freeReads sets scope) ++ values.toList.flatMap (freeReads sets scope) ++
      rangeReads ++ (keys.filter (fun name => !scope.contains name)) ++ factors ++
      (fields (expr.getObjValD "bindings")).flatMap (fun (_, value) => freeReads sets scope value) ++
      freeReads sets scope (expr.getObjValD "filter") ++ freeReads sets scope (expr.getObjValD "expr")
  | _ => []

def nonconstantColumns (sets : Json) (seeds : List String) (definitions : List (String × Json)) :
    List String := Id.run do
  let reads := definitions.map fun (name, expr) => (name, freeReads sets [] expr)
  let mut current := seeds
  for _ in definitions do
    let fresh := reads.filterMap fun (name, deps) =>
      if !current.contains name && deps.any current.contains then some name else none
    if fresh.isEmpty then break
    current := fresh ++ current
  return current

private abbrev RangesByName := List (String × Json)

/-- A FAQ node's ranges in visiting order: its output symbols first, then the
rest in declaration order. -/
def visitOrder (node : Json) (ranges : RangesByName) : RangesByName :=
  let outputs := (strings (node.getObjValD "output_idx")).filterMap fun name =>
    (ranges.lookup name).map fun range => (name, range)
  outputs ++ ranges.filter (fun range => (outputs.lookup range.1).isNone)

private def source (scope : Scope) (range : Json) : Except String JoinSource := do
  if let .ok _ := range.getArr? then return .position
  let set ← range.getObjValAs? String "from"
  let decl := scope.sets.getObjValD set
  match (decl.getObjValAs? String "kind").toOption with
  | some "interval" => pure .position
  | some "categorical" =>
    let members ← (← decl.getObjVal? "members").getArr?
    let keys ← members.mapM fun member => do
      if let .ok name := member.getStr? then return JoinMember.category name
      let value ← (member.getInt?).mapError (fun _ => s!"invalid_join_key: {set} has a non-integral member")
      unless value.natAbs ≤ 9007199254740992 do
        throw s!"unsupported_construct: categorical integer in {set} exceeds the binary64 exact range"
      return JoinMember.integer value
    pure (.members keys)
  | _ => throw s!"unsupported_construct: equality join over index set {set}"

private def candidates (axis : String) (ranges : RangesByName) : RangesByName :=
  ranges.filter fun (_, range) => (range.getObjValAs? String "from").toOption == some axis

private def chooseRange (key : String) (explicit : Option String) (allowDefault right : Bool)
    (choices : RangesByName) : Except String (Option (String × Json)) := do
  if let some symbol := explicit then
    let some range := choices.lookup symbol
      | throw s!"join_side_mismatch: key {key} cannot be read at {symbol}"
    return some (symbol, range)
  match choices with
  | [] => pure none
  | [only] => pure (some only)
  | [left, last] =>
    if allowDefault then pure (some (if right then last else left))
    else throw s!"join_side_ambiguous: {key} can bind {choices.map Prod.fst}"
  | _ => throw s!"join_side_ambiguous: {key} can bind {choices.map Prod.fst}"

private def side (scope : Scope) (ranges : RangesByName) (key : String)
    (explicit : Option String) (right : Bool) : Except String (Option JoinSide) := do
  if let some range := ranges.lookup key then
    if let some symbol := explicit then
      unless key == symbol do throw s!"join_side_mismatch: key {key} cannot be read at {symbol}"
    return some ⟨key, ← source scope range⟩
  let drawn := candidates key ranges
  if !drawn.isEmpty then
    let some (symbol, range) ← chooseRange key explicit false right drawn | return none
    return some ⟨symbol, ← source scope range⟩
  let some [axis] := scope.shapes.lookup key | return none
  let some (symbol, _) ← chooseRange key explicit true right (candidates axis ranges) | return none
  match (scope.sets.getObjValD axis |>.getObjValAs? String "kind").toOption with
  | some "interval" | some "categorical" | some "derived" | some "ragged" => pure ()
  | _ => throw s!"unsupported_construct: equality join over index set {axis}"
  if scope.nonconstant.contains key then
    throw s!"join_key_not_constant: {key} reads state or the independent variable"
  return some ⟨symbol, .column key (scope.declaredData.contains key)⟩

private def resolveOn (scope : Scope) (ranges : RangesByName) (clause : Json) :
    Except String (List JoinGate) := do
  if (fields clause).any (fun (name, _) => name != "on" && name != "syms") then
    throw "unsupported_construct: unknown equality join field"
  let (left, right) ← match clause.getObjVal? "syms" with
    | .error _ => pure (none, none)
    | .ok value => do
      let #[.str a, .str b] ← value.getArr? | throw "join syms requires two range symbols"
      for symbol in [a, b] do
        unless (ranges.lookup symbol).isSome do throw s!"join_syms_unknown_symbol: {symbol}"
      pure (some a, some b)
  let pairs ← (← clause.getObjVal? "on").getArr?
  if pairs.isEmpty then throw "join on requires at least one pair"
  let mut result := []
  for pair in pairs do
    let #[.str a, .str b] ← pair.getArr? | throw "join on requires pairs of key names"
    let some l ← side scope ranges a left false | throw s!"join_key_unresolved: {a}"
    if let some r ← side scope ranges b right true then
      let pair : JoinPair := ⟨l, r⟩
      unless pair.positional do result := JoinGate.on pair :: result
  return result.reverse

private def overlapSide (scope : Scope) (ranges : RangesByName) (overlap : Json)
    (field : String) (right : Bool) : Except String OverlapSide := do
  let names ← (← (← overlap.getObjVal? field).getArr?).toList.mapM (·.getStr?)
  let (factors, rank) : EnvelopeSource × Nat ← match names with
    | [ring] => pure (.ring ring, 3)
    | [x, y] => pure (.point x y, 1)
    | [xmin, ymin, xmax, ymax] => pure (.rectangle xmin ymin xmax ymax, 1)
    | _ => throw s!"{field} requires 1, 2 or 4 factors, got {names.length}"
  let axes ← names.mapM fun name => do
    let some shape := scope.shapes.lookup name
      | throw s!"{field} factor {name} has no declared shape"
    unless shape.length == rank do
      throw s!"{field} factor {name} requires rank {rank}, got {shape.length}"
    if scope.nonconstant.contains name then
      throw s!"{field} factor {name} reads state or the independent variable"
    let axis :: _ := shape | throw s!"{field} factor {name} has no position axis"
    return axis
  let axis :: rest := axes | throw s!"{field} requires a position axis"
  unless rest.all (· == axis) do
    throw s!"{field} factors must share their first shape axis, got {axes}"
  let some (symbol, range) ← chooseRange axis none true right (candidates axis ranges)
    | throw s!"{field} position axis {axis} is not drawn by any FAQ range"
  if (range.getObjVal? "of").isOk then
    throw s!"{field} position axis {axis} requires a whole index-set range"
  return ⟨symbol, factors⟩

private def resolveOverlap (scope : Scope) (ranges : RangesByName) (clause overlap : Json) :
    Except String OverlapGate := do
  unless (fields clause).map Prod.fst == ["overlap"] do
    throw "overlap clauses cannot contain on or syms"
  let fields ← overlap.getObj?
  for (name, _) in fields.toArray do
    unless ["src_env", "tgt_env", "eps"].contains name do
      throw s!"unknown overlap field {name}"
  let source ← overlapSide scope ranges overlap "src_env" false
  let target ← overlapSide scope ranges overlap "tgt_env" true
  let eps ← (overlap.getObjVal? "eps").toOption.mapM (·.getNum?)
  let mantissa := eps.map (·.mantissa) |>.getD 0
  unless mantissa ≥ 0 do throw "eps must be nonnegative"
  return ⟨source, target, mantissa, eps.map (·.exponent) |>.getD 0⟩

private def checkedOverlap (scope : Scope) (ranges : RangesByName) (clause value : Json) :
    Except String OverlapGate :=
  (resolveOverlap scope ranges clause value).mapError (fun error => s!"E_TREEWALK_JOIN_OVERLAP: {error}")

/-- Resolve an overlap clause of a producer, retaining the node's range order
and the same structural checks used for an ordinary FAQ. -/
def overlap (scope : Scope) (node clause value : Json) : Except String OverlapGate :=
  checkedOverlap scope (visitOrder node (fields (node.getObjValD "ranges"))) clause value

/-- The key names of every `on` pair in a node's join clauses, in order. -/
def onKeys (clauses : List Json) : List String :=
  clauses.flatMap fun clause =>
    (clause.getObjValD "on").getArr?.toOption.getD #[] |>.toList.flatMap strings

def resolve (scope : Scope) (node : Json) : Except String (List JoinGate) := do
  let ranges := visitOrder node (fields (node.getObjValD "ranges"))
  let clauses ← (← node.getObjVal? "join").getArr?
  let keys := onKeys clauses.toList
  if let some (key, set, kind) := joinKeyKindFault scope.sets ranges keys then
    throw s!"join_key_kind: {key} names a range over {kind} index set {set}"
  let gates ← clauses.toList.mapM fun clause =>
    match clause.getObjVal? "overlap" with
    | .ok overlap => do
      let gate ← checkedOverlap scope ranges clause overlap
      return [JoinGate.overlap gate]
    | .error _ => resolveOn scope ranges clause
  return gates.flatten

/-- `resolve` refuses a node whose keys the key-kind check faults on, with the
`join_key_kind` message naming the blamed key, before any join side is
resolved. -/
theorem resolve_join_key_kind (scope : Scope) (node : Json) (clauses : Array Json)
    (key set kind : String) (hjoin : node.getObjVal? "join" = .ok (.arr clauses))
    (hfault : joinKeyKindFault scope.sets (visitOrder node (fields (node.getObjValD "ranges")))
      (onKeys clauses.toList) = some (key, set, kind)) :
    resolve scope node =
      .error s!"join_key_kind: {key} names a range over {kind} index set {set}" := by
  simp [resolve, hjoin, Json.getArr?, hfault, bind, Except.bind, pure, Except.pure, throw,
    throwThe, MonadExceptOf.throw]

/-- Every node with an `on` key that names a range over a ragged or derived set
directly — its loop symbol or the set's name — is refused by `resolve` with
`join_key_kind`. -/
theorem resolve_refuses_direct_key (scope : Scope) (node : Json) (clauses : Array Json)
    (key set kind : String) (hjoin : node.getObjVal? "join" = .ok (.arr clauses))
    (hkey : key ∈ onKeys clauses.toList)
    (hset : directKeySet (visitOrder node (fields (node.getObjValD "ranges"))) key = some set)
    (hkind : (scope.sets.getObjValD set).getObjValAs? String "kind" = .ok kind)
    (hunkeyed : kind = "ragged" ∨ kind = "derived") :
    ∃ blamed blamedSet blamedKind : String, resolve scope node =
      .error s!"join_key_kind: {blamed} names a range over {blamedKind} index set {blamedSet}" := by
  have h := joinKeyKindFault_direct_isSome scope.sets
    (visitOrder node (fields (node.getObjValD "ranges"))) (onKeys clauses.toList) key set kind
    hkey hset hkind hunkeyed
  obtain ⟨⟨blamed, blamedSet, blamedKind⟩, hf⟩ := Option.isSome_iff_exists.mp h
  exact ⟨blamed, blamedSet, blamedKind,
    resolve_join_key_kind scope node clauses blamed blamedSet blamedKind hjoin hf⟩

end Esm.Expr.Joins
