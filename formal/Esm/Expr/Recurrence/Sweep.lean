import Esm.Expr.Core

/-!
# The ordered sweep of a recurrence (esm-spec §4.3.1.1, §4.3.1.2)

A group of recurrences is one recurrence of its members stacked along a trailing
member axis; a single recurrence is a group of one. A `Position` is a cell of the
shared frame with a member. The sweep visits the recurrence axis first and
ascending, then the other axes in `output_idx` order, then the members, and
publishes each cell before it computes the next.

A cell is computed by `evalCell`, the evaluator of one cell of an ordinary
`faq`, in an environment where each member names the array being swept
(`Val.sweep`). A read of a cell that is not published faults there. Cells hold
values of the scalar type `α`, so evaluating at binary32 rounds every carried
value to binary32 when it is stored (CONFORMANCE_SPEC §5.19.3a).
-/

namespace Esm.Expr.Recurrence

open Esm.Closed

/-- A one-based cell of the frame, and a member. -/
abbrev Position := List Int × Nat

/-- The cells published so far. -/
abbrev Store (β : Type) := Position → Option β

def Store.publish {β : Type} (cells : Store β) (position : Position) (v : β) : Store β :=
  fun q => if q = position then some v else cells q

/-- Visit positions in order, publishing each value before the next is computed. -/
def sweep {β ε : Type} (value : Store β → Position → Except ε β) :
    List Position → Store β → Except ε (Store β)
  | [], cells => .ok cells
  | p :: rest, cells => do sweep value rest (cells.publish p (← value cells p))

/-- Compute every position of a batch from `cells`, then publish them all in `into`. -/
def runBatch {β ε : Type} (value : Store β → Position → Except ε β) (cells into : Store β)
    (batch : List Position) : Except ε (Store β) := do
  let values ← batch.mapM fun p => do return (p, ← value cells p)
  return values.foldl (fun acc (p, v) => acc.publish p v) into

/-- Visit batches in order. The cells of a batch are all computed from the cells
published before it, and published together. -/
def sweepBatches {β ε : Type} (value : Store β → Position → Except ε β) :
    List (List Position) → Store β → Except ε (Store β)
  | [], cells => .ok cells
  | batch :: rest, cells => do
    sweepBatches value rest (← runBatch value cells cells batch)

/-! ## Orders -/

/-- Every cell of a box, the first axis outermost, ascending. -/
def boxCells : List Nat → List (List Int)
  | [] => [[]]
  | n :: rest => (indices 1 n).flatMap fun i => (boxCells rest).map (i :: ·)

/-- The cells at coordinate `t` of the recurrence axis. -/
def slice (extents : List Nat) (axis : Nat) (t : Int) : List (List Int) :=
  (boxCells (extents.eraseIdx axis)).map (·.insertIdx axis t)

/-- The recurrence axis outermost, the members fastest. -/
def sweepOrder (extents : List Nat) (axis members : Nat) : List Position :=
  (indices 1 (extents.getD axis 0)).flatMap fun t =>
    (slice extents axis t).flatMap fun cell => (List.range members).map (cell, ·)

/-- One batch per member and slice, slices ascending. For one member these are
the slices of §4.3.1.1 point 4. -/
def sliceBatches (extents : List Nat) (axis members : Nat) : List (List Position) :=
  (indices 1 (extents.getD axis 0)).flatMap fun t =>
    (List.range members).map fun member => (slice extents axis t).map (·, member)

/-! ## Evaluation -/

section Eval

variable {α : Type} [Scalar α] [Lits α] [Elem α]

/-- Each member's name bound to its own part of the stacked array. -/
def memberBindings (extents : List Nat) (names : List String) (cells : Store (Val α)) : Env α :=
  names.zipIdx.map fun (name, member) => (name, .sweep extents fun cell => cells (cell, member))

/-- The right-hand side of a position's member, restricted to its cell. -/
def cellValue (extents : List Nat) (members : List (String × Ast)) (env : Env α)
    (cells : Store (Val α)) (position : Position) : Except EvalError (Val α) :=
  match members[position.2]? with
  | none => .error (.typeError "no such recurrence member")
  | some (_, rhs) =>
    (evalCell rhs (memberBindings extents (members.map Prod.fst) cells ++ env)).run
      (position.1.map fun i => (i - 1).toNat)

/-- The finished array of each member. -/
def evaluate (extents : List Nat) (axis : Nat) (members : List (String × Ast)) (env : Env α) :
    Except EvalError (List (String × Val α)) := do
  let cells ← sweep (cellValue extents members env) (sweepOrder extents axis members.length)
    (fun _ => none)
  members.zipIdx.mapM fun ((name, _), member) => do
    let values ← (boxCells extents).mapM fun cell => match cells (cell, member) with
      | some v => pure v
      | none => throw .recurUnavailable
    return (name, .shaped extents values)

end Eval

end Esm.Expr.Recurrence
