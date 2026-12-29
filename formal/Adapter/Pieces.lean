import Esm.Expr.Recurrence.Affine
import Esm.Expr.ShapeConformance
import Esm.Expr.Template
import Esm.Flatten.Regions

/-! Arrays defined cell by cell (esm-spec §4.3.4, §4.9.4, §6.3.1). Several
equations may define the cells of one unknown between them: `w[1] ~ a` beside
`faq{k in 2..5}(w[k]) ~ b`. `define` writes them as the one `faq` over the whole
array that they denote. Its body picks the equation that writes the cell and reads
that equation's right-hand side there, so equations that read the array they
define are an ordinary recurrence (§4.3.1.1). `readNested` reads the arrays in the
body of a `faq` at its cells in the same way. -/

namespace Adapter.Pieces

open Esm.Expr
open Esm.Expr.Recurrence (literalInt)
open Esm.Flatten.Regions (Grid Subscript Target Region stepped cover spaceOf)

/-- The index sets of the shaped variables, the extents of the sized index sets,
and both as an environment for `expressionDims`. -/
structure Scope where
  shapes : List (String × List String)
  sizes : List (String × Nat)
  dims : Env Float

/-- One equation for some cells of an unknown: the cells, and for each axis its
subscript and the index set its range names. `frame` holds the axis each output
index names, in `output_idx` order. `visits` holds the index each axis writes first
and the step to the next, which is negative where its range descends. -/
structure Piece where
  subscripts : List Subscript
  grid : Grid
  visits : List (Int × Int)
  sets : List (Option String)
  frame : List Nat
  rhs : Ast

private def unsupported {α : Type} (reason : String) : Except String α :=
  .error s!"unsupported_construct: {reason}"

/-- How many indices an axis holds. -/
private def count (axis : Esm.Flatten.Regions.Axis) : Nat :=
  ((axis.stop - axis.start) / (axis.skip + 1 : Int) + 1).toNat

/-! ## Reading a left-hand side -/

/-- A range with known bounds: its indices, the first and the step to the next in the
order it runs, and its index set. -/
private structure Span where
  axis : Esm.Flatten.Regions.Axis
  first : Int := 1
  step : Int := 1
  set : Option String := none

private def range? (sizes : List (String × Nat)) (symbol : String) : Ranges → Option Span
  | .nil => none
  | .cons name tuple rest =>
    if name != symbol then range? sizes symbol rest else do
      let (start, step, stop) ← match ← tuple.mapM literalInt with
        | [start, stop] => some (start, 1, stop)
        | [start, step, stop] => some (start, step, stop)
        | _ => none
      let axis ← stepped start step stop
      -- The step of a range of one index says nothing.
      return if count axis == 1 then { axis := { start, stop := start }, first := start }
        else { axis, first := start, step }
  | .fromSet name set rest =>
    if name != symbol then range? sizes symbol rest else do
      return { axis := { start := 1, stop := ← sizes.lookup set }, set }
  | .fromRagged name _ _ rest => if name != symbol then range? sizes symbol rest else none

private def subscript? : Ast → Option Subscript
  | .var symbol => some (.shifted symbol 0)
  | .node "+" [.var symbol, offset] | .node "+" [offset, .var symbol] =>
    return .shifted symbol (← literalInt offset)
  | .node "-" [.var symbol, offset] => return .shifted symbol (-(← literalInt offset))
  | e => .literal <$> literalInt e

/-- The cells that the equation `lhs ~ rhs` writes. None when `lhs` is not one of
the forms of esm-spec §6.3.1, "Running a definition in pieces". -/
def read (sizes : List (String × Nat)) (lhs rhs : Ast) : Option Piece := do
  let (output, ranges, gather) := match lhs with
    | .faq output _ ranges gather _ => (output, ranges, gather)
    | _ => match rhs with
      | .faq output _ ranges _ _ | .faqWhere output _ ranges _ _ _
      | .faqJoin output _ ranges _ _ _ _ => (output, ranges, lhs)
      | _ => ([], .nil, lhs)
  let .node "index" (.var _ :: arguments) := gather | none
  let subscripts ← arguments.mapM subscript?
  let output ← match lhs with
    | .faq .. => output.mapM fun | .symbol name => some name | .singleton => none
    | _ =>
      let symbols := Esm.Flatten.Regions.symbols subscripts
      guard (symbols.isEmpty ||
        output.map (fun | .symbol name => some name | .singleton => none) == symbols.map some &&
          subscripts.all fun | .shifted _ offset => offset == 0 | .literal _ => true)
      pure symbols
  let output ← output.mapM fun symbol => return (symbol, ← range? sizes symbol ranges)
  let .grid grid := Target.region (.element (output.map fun (s, span) => (s, span.axis)) subscripts)
    | none
  let frame ← output.mapM fun (symbol, _) => subscripts.findIdx? fun
    | .shifted name _ => name == symbol
    | .literal _ => false
  return {
    subscripts, grid, frame, rhs
    visits := subscripts.map fun
      | .shifted name offset => match output.lookup name with
        | some span => (span.first + offset, span.step)
        | none => (offset, 1)
      | .literal index => (index, 1)
    sets := subscripts.map fun
      | .shifted name _ => (output.lookup name).bind (·.set)
      | .literal _ => none }

/-! ## Reading an array at the cell being written -/

/-- The index sets of a `faq` whose output indices all range over one. -/
def namedAxes (output : List OutputIndex) (ranges : Ranges) : Option (List String) :=
  let rec set? (symbol : String) : Ranges → Option String
    | .nil => none
    | .fromSet name set rest => if name == symbol then some set else set? symbol rest
    | .cons name _ rest | .fromRagged name _ _ rest =>
      if name == symbol then none else set? symbol rest
  if output.isEmpty then none else output.mapM fun
    | .symbol name => set? name ranges
    | .singleton => none

private def faqAxes : Ast → Option (List OutputIndex × Ranges)
  | .faq output _ ranges _ _ | .faqWhere output _ ranges _ _ _
  | .faqJoin output _ ranges _ _ _ _ => some (output, ranges)
  | _ => none

/-- The index of the whole array along one axis. A NUL-prefixed symbol cannot
occur in a valid authored ESM identifier. -/
private def cellSymbol (axis : Nat) : String := s!"\x00cell_{axis}"

private def shifted (e : Ast) (offset : Int) : Ast :=
  if offset == 0 then e else .node "+" [e, .num offset 0]

/-- Where an axis of an array lies: along an axis of the unknown, by the index set
they share or by position among the cells written, or it repeats its one element. -/
private inductive Placement where
  | byName (axis : Nat)
  | byPosition (axis : Nat)
  | repeated

/-- The index of the element read at a cell, on an axis whose indices are
`start`, `start + step`, …. `visits` is that of the piece that writes the cell. -/
private def Placement.index (visits : List (Int × Int)) (start step : Int) : Placement → Ast
  | .repeated => .num start 0
  | .byName axis => .var (cellSymbol axis)
  | .byPosition axis =>
    let cell := Ast.var (cellSymbol axis)
    let (first, width) := visits[axis]?.getD (1, 1)
    if step == width then shifted cell (start - first)
    else shifted (.node "*" [.node "/" [shifted cell (-first), .num width 0], .num step 0]) start

/-- `σ` on a field that holds a name and not an expression. -/
private def nameField (σ : Bindings) : Except String (String → String) :=
  if σ.all fun (_, value) => value matches .var _ then pure (fieldSub σ)
  else unsupported "a join or a ragged range under a shifted left-hand side"

mutual

/-- Replace the symbols of `σ` where they are free in an expression. -/
private partial def replace (σ : Bindings) : Ast → Except String Ast
  | .var name => pure ((σ.lookup name).getD (.var name))
  | .node op args => .node op <$> args.mapM (replace σ)
  | .array op args => .array op <$> args.mapM (replace σ)
  | .faq output red ranges body args => do
    let σ := σ.filter fun (name, _) => !(outputNames output ++ ranges.names).contains name
    return .faq output red (← replaceRanges σ ranges) (← replace σ body) args
  | .faqWhere output red ranges filter body args => do
    let σ := σ.filter fun (name, _) => !(outputNames output ++ ranges.names).contains name
    return .faqWhere output red (← replaceRanges σ ranges) (← replace σ filter) (← replace σ body) args
  | .faqJoin output red ranges gates filter body args => do
    let σ := σ.filter fun (name, _) => !(outputNames output ++ ranges.names).contains name
    return .faqJoin output red (← replaceRanges σ ranges) (gates.map (JoinGate.mapNames (← nameField σ)))
      (← replace σ filter) (← replace σ body) args
  | e => pure e

private partial def replaceRanges (σ : Bindings) : Ranges → Except String Ranges
  | .nil => pure .nil
  | .cons name tuple rest => return .cons name (← tuple.mapM (replace σ)) (← replaceRanges σ rest)
  | .fromSet name set rest => .fromSet name set <$> replaceRanges σ rest
  | .fromRagged name set parents rest =>
    return .fromRagged name set (parents.map (← nameField σ)) (← replaceRanges σ rest)

end

private def Ranges.without (names : List String) : Ranges → Ranges
  | .nil => .nil
  | .cons name tuple rest =>
    if names.contains name then without names rest else .cons name tuple (without names rest)
  | .fromSet name set rest =>
    if names.contains name then without names rest else .fromSet name set (without names rest)
  | .fromRagged name set parents rest =>
    if names.contains name then without names rest else .fromRagged name set parents (without names rest)

/-- The element of an array at a cell. A `faq` gives its body there, so that a
self-read in it is in terms of the cell; one whose fold order or join depends on
its output indices is gathered from instead. -/
private def element (sizes : List (String × Nat)) (visits : List (Int × Int)) (placements : List Placement)
    (array : Ast) : Except String Ast := do
  let gathered := Ast.node "index" (array :: placements.map (·.index visits 1 1))
  let inline (output : List OutputIndex) (ranges : Ranges)
      (build : Ranges → (Ast → Except String Ast) → Except String Ast) : Except String Ast := do
    let some values := (output.zip placements).mapM fun
        | (.singleton, _) => some none
        | (.symbol name, placement) => (range? sizes name ranges).map fun span =>
          some (name, placement.index visits span.first span.step)
      | return gathered
    let σ := values.filterMap id
    build (← replaceRanges σ (Ranges.without (σ.map Prod.fst) ranges)) (replace σ)
  match array with
  | .faq output red ranges body args => inline output ranges fun rest at_ =>
      return .faq [] red rest (← at_ body) args
  | .faqWhere output red ranges filter body args =>
    let names := outputNames output
    if reverseFaqWindow names (ranges.names.filter (!names.contains ·)) (some filter) then return gathered
    inline output ranges fun rest at_ =>
      return .faqWhere [] red rest (← at_ filter) (← at_ body) args
  | _ => return gathered

/-- The right-hand side of `piece` at a cell of `name`: each array it combines
elementwise is read there (esm-spec §4.3.4). -/
private partial def atCell (scope : Scope) (name : String) (piece : Piece) (e : Ast) :
    Except String Ast := do
  let mismatch {α : Type} (what : String) : Except String α :=
    throw s!"array_shape_mismatch: an equation for {name} reads {what}"
  let declared := (scope.shapes.lookup name).getD []
  let sets := piece.sets.zipIdx.map fun (set, axis) => set <|> declared[axis]?
  let byName (axes : List String) : Option (List Placement) :=
    if axes.map some == sets then some ((List.range axes.length).map .byName)
    else axes.mapM fun set => do
      guard (sets.count (some set) == 1 && axes.count set == 1)
      return .byName (← sets.idxOf? (some set))
  match e with
  | .node op args =>
    if broadcastArity op args.length then .node op <$> args.mapM (atCell scope name piece) else return e
  | .array (.broadcast fn) args => .array (.broadcast fn) <$> args.mapM (atCell scope name piece)
  | .var operand =>
    let axes := (scope.shapes.lookup operand).getD []
    if axes.isEmpty then return e
    let some placements := byName axes | mismatch s!"{operand} over {axes}"
    element scope.sizes piece.visits placements e
  | _ =>
    let own ← match expressionDims e scope.dims with
      | .ok (some own) => pure own
      | _ => unsupported s!"an equation for {name} reads an array whose extents are not static"
    if own.isEmpty then return e
    if let some axes := (faqAxes e).bind fun (output, ranges) => namedAxes output ranges then
      if let some placements := byName axes then
        return ← element scope.sizes piece.visits placements e
      if piece.frame.all fun axis => (sets[axis]?.join).isSome then
        mismatch s!"a faq over {axes}"
    let written := piece.frame.map fun axis => (piece.grid[axis]?.map count).getD 0
    unless broadcastsOnto own written do
      mismatch s!"an array of extents {own} over cells of extents {written}"
    element scope.sizes piece.visits ((own.zip (written.zip piece.frame)).map fun (n, count, axis) =>
      if n == count then .byPosition axis else .repeated) e

private partial def readsArray (scope : Scope) : Ast → Bool
  | .var name => !((scope.shapes.lookup name).getD []).isEmpty
  | .node op args => broadcastArity op args.length && args.any (readsArray scope)
  | .array (.broadcast _) args => args.any (readsArray scope)
  | .array .. | .const (.arr _) => true
  | .faq output .. | .faqWhere output .. | .faqJoin output .. => !output.isEmpty
  | _ => false

/-! ## Arrays in the body of a `faq` -/

/-- The loops of a `faq` that stands in `depth` others, by output index. -/
private def loopSymbol (depth axis : Nat) : String := s!"\x00loop_{depth}_{axis}"

private def renameRanges (names : String → String) : Ranges → Ranges
  | .nil => .nil
  | .cons name tuple rest => .cons (names name) tuple (renameRanges names rest)
  | .fromSet name set rest => .fromSet (names name) set (renameRanges names rest)
  | .fromRagged name set parents rest =>
    .fromRagged (names name) set (parents.map names) (renameRanges names rest)

/-- The cells of a `faq` as the frame its body is read in, and how to read a part of
the body there. -/
private def frameOf (scope : Scope) (depth : Nat) (query : Ast)
    (output : List OutputIndex) (ranges : Ranges) :
    Except String ((String → String) × (Ast → Except String Ast)) := do
  if output.isEmpty then throw "faq_array_body: a faq with no output index has an array in its body or filter"
  let spans : List Span ← output.zipIdx.mapM fun
    | (.singleton, _) => pure { axis := { start := 1, stop := 1 } }
    | (.symbol name, axis) => match range? scope.sizes name ranges with
      | some span => pure span
      | none => do
        -- Omitted ranges start at one. Infer their lengths from gathers in
        -- the original body and filter, before inserting any cell reads.
        unless ranges.names.contains name do
          if let .ok (some dims) := expressionDims query scope.dims then
            if let some size := dims[axis]? then
              return { axis := { start := 1, stop := size } }
        unsupported s!"a faq reads an array at its cells, but the range of {name} is not static"
  let piece : Piece := {
    subscripts := output.map fun | .symbol name => .shifted name 0 | .singleton => .literal 1
    grid := spans.map (·.axis)
    visits := spans.map fun span => (span.first, span.step)
    sets := spans.map (·.set)
    frame := List.range output.length
    rhs := .num 0 0 }
  let fresh := output.zipIdx.filterMap fun
    | (.symbol name, axis) => some (name, loopSymbol depth axis)
    | (.singleton, _) => none
  let cells := output.zipIdx.map fun
    | (.symbol _, axis) => (cellSymbol axis, Ast.var (loopSymbol depth axis))
    | (.singleton, axis) => (cellSymbol axis, .num 1 0)
  let read (e : Ast) : Except String Ast := do
    let e ← replace (fresh.map fun (name, symbol) => (name, .var symbol)) e
    replace cells (← atCell scope "a faq" piece e)
  return (fun name => (fresh.lookup name).getD name, read)

/-- An expression with every array that the body or filter of a `faq` combines read
at the cell of that `faq`, whose axes are its output indices (esm-spec §4.3.4). -/
partial def readNested (scope : Scope) (depth : Nat) : Ast → Except String Ast
  | .node op args => .node op <$> args.mapM (readNested scope depth)
  | .array op args => .array op <$> args.mapM (readNested scope depth)
  | query@(.faq output red ranges body args) => do
    let (scope, body) ← inside output ranges body
    if !readsArray scope body then return .faq output red ranges body args
    let (names, read) ← frameOf scope depth query output ranges
    return .faq (renamed names output) red (renameRanges names ranges) (← read body) args
  | query@(.faqWhere output red ranges filter body args) => do
    let (scope, body) ← inside output ranges body
    let filter ← readNested scope (depth + 1) filter
    if !(readsArray scope body || readsArray scope filter) then
      return .faqWhere output red ranges filter body args
    let (names, read) ← frameOf scope depth query output ranges
    return .faqWhere (renamed names output) red (renameRanges names ranges) (← read filter)
      (← read body) args
  | query@(.faqJoin output red ranges gates filter body args) => do
    let (scope, body) ← inside output ranges body
    let filter ← readNested scope (depth + 1) filter
    if !(readsArray scope body || readsArray scope filter) then
      return .faqJoin output red ranges gates filter body args
    let (names, read) ← frameOf scope depth query output ranges
    return .faqJoin (renamed names output) red (renameRanges names ranges)
      (gates.map (JoinGate.mapNames names)) (← read filter) (← read body) args
  | e => pure e
where
  renamed (names : String → String) (output : List OutputIndex) : List OutputIndex :=
    output.map fun | .symbol name => .symbol (names name) | .singleton => .singleton
  /-- The body of a `faq`, itself read so, and the scope there: a loop symbol hides
  the variable of its name. -/
  inside (output : List OutputIndex) (ranges : Ranges) (body : Ast) : Except String (Scope × Ast) := do
    let bound := outputNames output ++ ranges.names
    let scope := { scope with shapes := scope.shapes.filter fun (name, _) => !bound.contains name }
    return (scope, ← readNested scope (depth + 1) body)

/-! ## The whole array -/

/-- What some equations define: the array, and each equation alone, by its
position among them, as a `faq` over the whole array. -/
structure Definition where
  rhs : Ast
  parts : List Ast

private def wholeRanges (axes : List (String × Nat)) : Ranges :=
  axes.foldr (fun (symbol, n) rest => .cons symbol [.num 1 0, .num n 0] rest) .nil

/-- Whether the cell is one that `grid` holds, tested where it can fail. -/
private def isWritten (grid : Grid) (extents : List Nat) : Option Ast :=
  let tests := (grid.zip extents).zipIdx.flatMap fun ((axis, n), d) =>
    let cell := Ast.var (cellSymbol d)
    let is (op : String) (bound : Int) := Ast.node op [cell, .num bound 0]
    if axis.start == axis.last then (if n == 1 then [] else [is "==" axis.start]) else
    let strides := Ast.node "/" [shifted cell (-axis.start), .num (axis.skip + 1) 0]
    (if axis.start == 1 then [] else [is ">=" axis.start]) ++
      (if axis.last == n then [] else [is "<=" axis.last]) ++
      if axis.skip == 0 then [] else [.node "==" [.node "floor" [strides], strides]]
  match tests with
  | [] => none
  | first :: rest => some (rest.foldl (fun all test => .node "and" [all, test]) first)

/-- The array that `pieces`, all the equations for `name`, define. They must write
every cell of it exactly once (esm-spec §4.9.4). -/
def define (scope : Scope) (name : String) (pieces : List Piece) : Except String Definition := do
  let shape := scope.shapes.lookup name
  let rank := (shape.map List.length).getD ((pieces.head?.map (·.grid.length)).getD 0)
  unless pieces.all (·.grid.length == rank) do
    throw s!"array_shape_mismatch: an equation defining {name} does not have {rank} subscripts"
  let declared ← shape.mapM fun shape => shape.mapM fun axis => match scope.sizes.lookup axis with
    | some n => pure (1, (n : Int))
    | none => unsupported s!"{name} is defined cell by cell over {axis}, which has no static extent"
  let regions := pieces.map (Region.grid ·.grid)
  let space := (spaceOf declared regions).getD (List.replicate rank (1, 0))
  unless space.all (·.1 == 1) do
    unsupported s!"{name} has no declared shape and its first index is not 1"
  let extents := space.map (·.2.toNat)
  let ordered := match pieces with
    | [piece] => piece.frame.length == rank && piece.visits.all (· == (1, 1))
    | _ => false
  if let (true, [piece]) := (ordered, pieces) then
    let written := piece.grid.map count
    unless written == extents do
      throw s!"array_shape_mismatch: {name} has extents {extents}, its equation {written}"
  let refuse (cell : List Int) (what : String) : Except String Unit :=
    throw s!"equation_count_mismatch: {name}{cell} {what}"
  match cover declared regions with
  | .exact => pure ()
  | .gap cell => refuse cell "is written by no equation"
  | .overlap cell => refuse cell "is written twice"
  | .outside cell => refuse cell "is written outside its index space"
  | .unchecked => unsupported s!"the cells of {name}"
  -- One equation for all cells in order keeps the symbols it was written with.
  if let (true, [piece]) := (ordered && pieces.all (·.frame == List.range rank), pieces) then
    let symbols := Esm.Flatten.Regions.symbols piece.subscripts
    if !readsArray scope piece.rhs then
      let ranges := if shape.isSome then wholeRanges (symbols.zip extents) else
        ((symbols.zip extents).zip piece.sets).foldr (init := Ranges.nil) fun ((symbol, n), set) rest =>
          match set with
          | some set => .fromSet symbol set rest
          | none => .cons symbol [.num 1 0, .num n 0] rest
      let rhs := Ast.faq (symbols.map .symbol) "+" ranges piece.rhs []
      return ⟨rhs, [rhs]⟩
    if let some (output, ranges) := faqAxes piece.rhs then
      let sameSets := match namedAxes output ranges, shape with
        | some axes, some shape => axes == shape
        | _, _ => true
      if sameSets && output.map (fun | .symbol s => some s | .singleton => none) == symbols.map some &&
          (expressionDims piece.rhs scope.dims).toOption.join == some extents then
        return ⟨piece.rhs, [piece.rhs]⟩
  let bodies ← pieces.mapM fun piece => do
    let cell := (piece.subscripts.zipIdx).filterMap fun
      | (.shifted symbol offset, d) => some (symbol, shifted (.var (cellSymbol d)) (-offset))
      | (.literal _, _) => none
    return (piece.grid, ← atCell scope name piece (← replace cell piece.rhs))
  let symbols := (List.range rank).map cellSymbol
  let over (body : Ast) : Ast :=
    .faq (symbols.map .symbol) "+" (wholeRanges (symbols.zip extents)) body []
  -- Every cell is written, so the last equation needs no test.
  let body := (bodies.filter (!·.1.isEmpty)).foldr (init := none) fun (grid, value) rest =>
    match rest, isWritten grid extents with
    | some rest, some test => some (.node "ifelse" [test, value, rest])
    | _, _ => some value
  return ⟨over (body.getD (.num 0 0)), bodies.map (over ·.2)⟩

end Adapter.Pieces
