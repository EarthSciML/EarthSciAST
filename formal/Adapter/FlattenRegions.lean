import Esm.Coupling.Cells
import Esm.Flatten.Regions
import Esm.Rewrite.Imports
import Esm.Rewrite.Match

/-! Read the region an equation's left-hand side writes (esm-spec §4.9.4, "The
region an equation writes"), and compare two left-hand sides cell by cell
(esm-libraries-spec §4.7.1). `Esm/Flatten/Regions.lean` decides the cover, and
`Esm/Coupling/Cells.lean` whether two loops visit the same indices. -/

namespace Adapter.Flatten.Regions

open Esm.Document (Json)
open Esm.Flatten.Regions (Interval Axis Subscript Target Region Box stepped)
open Esm.Rewrite.Imports (Entries entries get string?)

private def integer? : Json → Option Int
  | .num (.int value) => some value
  | _ => none

/-- The interval of an index set of known size. -/
def axis? (indexSets : Entries) (name : String) : Option Interval := do
  let declaration ← indexSets.lookup name
  guard ((get declaration "kind" >>= string?) == some "interval")
  return (1, ← get declaration "size" >>= integer?)

private def range? (indexSets : Entries) : Json → Option Axis
  | .arr [start, stop] => do stepped (← integer? start) 1 (← integer? stop)
  | .arr [start, step, stop] => do stepped (← integer? start) (← integer? step) (← integer? stop)
  | .obj [("from", .str name)] => do
    let (start, stop) ← axis? indexSets name
    return { start, stop }
  | _ => none

/-- A subscript of an element outside a `faq`. -/
private def literal? : Json → Option Subscript
  | .num (.int value) => some (.literal value)
  | _ => none

/-- A subscript under a `faq`: an output symbol, shifted by an integer. -/
private def subscript? : Json → Option Subscript
  | .str symbol => some (.shifted symbol 0)
  | node => do
    match get node "op" >>= string?, ← get node "args" with
    | some "+", .arr [.str symbol, .num (.int offset)]
    | some "+", .arr [.num (.int offset), .str symbol] => return .shifted symbol offset
    | some "-", .arr [.str symbol, .num (.int offset)] => return .shifted symbol (-offset)
    | _, _ => none

private def isWhole : Json → Bool
  | .str _ => true
  | _ => false

private def underDerivative (node : Json) : Json :=
  match get node "op" >>= string?, get node "args" with
  | some "D", some (.arr [operand]) => operand
  | _, _ => node

private def element? (output : List (String × Axis)) (subscript? : Json → Option Subscript)
    (node : Json) : Option Target := do
  let node := underDerivative node
  guard ((get node "op" >>= string?) == some "index")
  let .arr (operand :: subscripts) ← get node "args" | none
  guard (isWhole operand)
  return .element output (← subscripts.mapM subscript?)

private def target? (indexSets : Entries) (lhs : Json) : Option Target := do
  if isWhole (underDerivative lhs) then return .whole
  if (get lhs "op" >>= string?) != some "faq" then return ← element? [] literal? lhs
  -- A filter or a join leaves elements out, and a contracted symbol reduces.
  guard (["filter", "join", "key"].all fun field => (get lhs field).isNone)
  let .arr output ← get lhs "output_idx" | none
  let ranges := entries lhs "ranges"
  guard (output.length == ranges.length)
  let output ← output.mapM fun symbol => do
    let symbol ← string? symbol
    return (symbol, ← range? indexSets (← ranges.lookup symbol))
  element? output subscript? (← get lhs "expr")

/-- The region a left-hand side writes. -/
def region (indexSets : Entries) (lhs : Json) : Region :=
  ((target? indexSets lhs).map Target.region).getD .unanalysable

/-- The declared index space, when every index set has a known size. -/
def space? (indexSets : Entries) (shape : List String) : Option Box :=
  if shape.isEmpty then none else shape.mapM (axis? indexSets)

/-! ### Two left-hand sides over the same cells (esm-libraries-spec §4.7.1 step 3) -/

/-- `x` or `D(x)`, not an element or a per-cell form. -/
def writesWhole (lhs : Json) : Bool := isWhole (underDerivative lhs)

/-- A per-cell left-hand side: the output indices of its `faq` with their ranges
(none for `index(u, …)`), and the subscripts of the variable. -/
private structure Cells where
  loops : List (String × Json)
  subscripts : List Json

/-- `lhs` as a per-cell write; none when it is not one or its `faq` does more
than range over its output indices. -/
private def cells? (lhs : Json) : Option Cells := do
  let node := underDerivative lhs
  let (loops, node) : List (String × Json) × Json ← if (get node "op" >>= string?) == some "faq" then do
      guard (["filter", "join", "key"].all fun field => (get node field).isNone)
      let .arr output ← get node "output_idx" | none
      let ranges := entries node "ranges"
      let symbols ← output.mapM string?
      guard (symbols.length == ranges.length && symbols.eraseDups.length == symbols.length)
      let loops ← symbols.mapM fun symbol => return (symbol, ← ranges.lookup symbol)
      pure (loops, underDerivative (← get node "expr"))
    else pure ([], node)
  guard ((get node "op" >>= string?) == some "index")
  let .arr (operand :: subscripts) ← get node "args" | none
  guard (isWhole operand && !subscripts.isEmpty)
  return ⟨loops, subscripts⟩

/-- A subscript reads a name with no dot. In a flattened equation a declared name
has one, so this one is a loop symbol. -/
private partial def readsLoopSymbol : Json → Bool
  | .str name => !name.contains '.'
  | node => match get node "args" with
    | some (.arr operands) => operands.any readsLoopSymbol
    | _ => false

/-- `lhs` with its loops written on it; none when it has none to write. The
subscripts of a bare-index definition `index(u, k…) ~ faq{k…}(…)` are bound by its
right-hand side (esm-spec §6.3.1), so its left-hand side alone is
`faq{k…}(index(u, k…))`. Any other form is already complete, unless a subscript
reads a loop symbol that nothing binds this way. -/
def withOwnLoops (lhs rhs : Json) : Option Json := do
  if (get lhs "op" >>= string?) != some "index" then return lhs
  let some (.arr (operand :: subscripts)) := get lhs "args" | return lhs
  unless subscripts.any readsLoopSymbol do return lhs
  guard ((get rhs "op" >>= string?) == some "faq" && isWhole operand)
  let .arr output ← get rhs "output_idx" | none
  let symbols ← output.mapM string?
  guard (subscripts.map string? == symbols.map some)
  let declared := entries rhs "ranges"
  let ranges ← symbols.mapM fun symbol => return (symbol, ← declared.lookup symbol)
  return .obj [("op", .str "faq"), ("args", .arr []), ("output_idx", .arr output),
    ("ranges", .obj ranges), ("expr", lhs)]

/-- The indices a range visits. A `{"from": <set>}` range is read only when the
set is the axis's own, or the axis has none. -/
private def loop? (indexSets : Entries) (axis : Option String) : Json → Option Esm.Coupling.Cells.Loop
  | .arr [start, stop] => do Esm.Coupling.Cells.Loop.of (← integer? start) 1 (← integer? stop)
  | .arr [start, step, stop] => do Esm.Coupling.Cells.Loop.of (← integer? start) (← integer? step) (← integer? stop)
  | .obj [("from", .str name)] => do
    guard (axis.all (· == name))
    let (start, stop) ← axis? indexSets name
    Esm.Coupling.Cells.Loop.of start 1 stop
  | _ => none

/-- Two ranges visit the same indices in the same order. Two that both name an
index set name the same one: a `faq` aligns by the names of its sets (esm-spec
§4.3.4), not by their sizes. -/
private def sameRange (indexSets : Entries) (axis : Option String) (a b : Json) : Bool :=
  match a, b with
  | .obj _, .obj _ => Esm.Rewrite.sameValue a b
  | _, _ => match loop? indexSets axis a, loop? indexSets axis b with
    | some a, some b => a.same b
    | _, _ => false

private def shifted? (subscript : Json) : Option (String × Int) :=
  match subscript? subscript with
  | some (.shifted symbol offset) => some (symbol, offset)
  | _ => none

/-- The cells are all of the variable's, one loop per axis in axis order. With no
declared shape, a range that starts at 1 may be all of an axis. -/
private def Cells.whole (indexSets : Entries) (shape : List String) (cells : Cells) : Bool :=
  cells.subscripts.map shifted? == cells.loops.map (fun (symbol, _) => some (symbol, 0)) &&
    if shape.isEmpty then cells.loops.all fun (_, range) => match range with
      | .obj [("from", .str _)] => true
      | _ => (loop? indexSets none range).any fun loop => loop.same { loop with start := 1, step := 1 }
    else shape.length == cells.loops.length && (shape.zip cells.loops).all fun (set, _, range) =>
      sameRange indexSets (some set) (.obj [("from", .str set)]) range

/-- `spec` with the parents its `of` names renamed. -/
private def renamedRange (names : List (String × String)) : Json → Json
  | .obj fields => .obj (fields.map fun (key, value) => match key, value with
    | "of", .arr parents => (key, .arr (parents.map fun parent =>
        (((string? parent).bind (List.lookup · names)).map .str).getD parent))
    | _, _ => (key, value))
  | range => range

/-- Two left-hand sides for one variable, of the given declared shape, write the
same elements in the same loops, so their right-hand sides add element by
element. `rename` replaces the loop symbols of a subscript. A form this cannot
decide does not. -/
def sameCells (indexSets : Entries) (shape : List String)
    (rename : List (String × String) → Json → Json) (a b : Json) : Bool :=
  if Esm.Rewrite.sameValue a b then true else match writesWhole a, writesWhole b with
  | true, true => true
  | true, false => (cells? b).any (·.whole indexSets shape)
  | false, true => (cells? a).any (·.whole indexSets shape)
  | false, false => match cells? a, cells? b with
    | some a, some b =>
      let paired := (b.loops.zip a.loops).map fun ((theirs, _), ours, _) => (theirs, ours)
      let axisOf (symbol : String) : Option String :=
        if shape.length != a.subscripts.length then none
        else ((shape.zip a.subscripts).find? fun (_, subscript) =>
          (shifted? subscript).any (·.1 == symbol)).map Prod.fst
      a.loops.length == b.loops.length && a.subscripts.length == b.subscripts.length &&
        (a.subscripts.zip b.subscripts).all (fun (ours, theirs) =>
          let theirs := rename paired theirs
          Esm.Rewrite.sameValue ours theirs ||
            ((shifted? ours).isSome && shifted? ours == shifted? theirs)) &&
        (a.loops.zip b.loops).all fun ((symbol, ours), _, theirs) =>
          sameRange indexSets (axisOf symbol) ours (renamedRange paired theirs)
    | _, _ => false

end Adapter.Flatten.Regions
