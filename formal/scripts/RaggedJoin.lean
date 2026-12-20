import Esm.Expr.Core

open Esm.Expr

/-- Count the first contracted positions visited by the driver's ranges. The
unrestricted dense axis would contribute `n * n` visits. The slot bounds
deliberately fail if the driver tries to materialize the ragged row. -/
private def visits (n : Nat) : Except EvalError (Nat × Nat) := do
  let pair : JoinPair := ⟨⟨"k", .column "keys" true⟩, ⟨"j", .position⟩⟩
  let dense : FaqRange Float := ("j", fun _ => pure (indices 1 n))
  let slots : FaqRange Float := ("k", fun _ => throw .shapeMismatch)
  let gates ← joinPartners [.on pair] [dense, slots] [("keys", .arr1 [2, 4])] [("k", 2)]
  let driven := driveRaggedJoinRanges gates ["i"] [("k", ⟨fun _ => pure 1⟩)] [dense, slots]
  let some ids := driven.lookup "j" | throw (.unbound "j")
  let some activeSlots := driven.lookup "k" | throw (.unbound "k")
  (List.range n).foldlM (fun (outer, leaves) i => do
    let env : Env Float := [("i", .num (Lits.ofDec ((i : Int) + 1) 0))]
    let positions ← ids env
    let count ← positions.foldlM (fun count j => do
      let slots ← activeSlots (("j", .num (Lits.ofDec j 0)) :: env)
      return count + slots.length) leaves
    return (outer + positions.length, count)) (0, 0)

#guard (visits 32).toOption == some (64, 32)
#guard (visits 256).toOption == some (512, 256)

/-- Trace the declared key checks in the production evaluator. Three output
cells select the joined branch, so its two reachable keys should be checked
once each. -/
private def selectedJoin : Except EvalError (List Float) := do
  let floatElem : Elem Float := inferInstance
  let tracedElem : Elem Float := { floatElem with
    floor := fun x => dbgTrace "key read" (fun _ => x.floor) }
  let pair : JoinPair := ⟨⟨"k", .column "keys" true⟩, ⟨"i", .position⟩⟩
  let ranges := Ranges.fromSet "i" "rows" (.fromRagged "k" "slots" ["i"] .nil)
  let body := Ast.node "index" [.var "values", .var "i", .var "k"]
  let join := Ast.faqJoin [.symbol "i"] "+" ranges [.on pair] (.num 1 0) body []
  let expr := Ast.array (.broadcast "ifelse") [.var "mask", join, .num 0 0]
  let env : Env Float := [
    (setKey "rows", .num 3),
    (raggedSetKey "slots", .raggedSet 1 "lengths" "values"),
    ("lengths", .arr1 [2, 2, 2]), ("keys", .arr1 [3, 1]), ("mask", .arr1 [1, 1, 1]),
    ("values", .arr2 [[4, 2], [4, 2], [4, 2]])]
  let value ← @eval Float inferInstance inferInstance tracedElem expr env
  let some ([3], cells) := value.arrayData | throw .shapeMismatch
  cells.mapM asNum

/--
info: key read
key read
---
info: true
-/
#guard_msgs in
#eval (selectedJoin.toOption == some [2, 0, 4])
