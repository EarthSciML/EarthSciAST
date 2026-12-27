import Adapter.FlattenShapes
import Esm.Flatten.Lift

/-! The pointwise lift (esm-spec §10.5, esm-libraries-spec §4.7.5) and the
elementwise lift of a definition application (esm-spec §9.6.11). Both read a
right-hand side at a cell of a grid (`cell`) and range it over the grid (`wrap`). -/

namespace Adapter.Flatten.Lift

open Esm.Document (Json)
open Esm.Rewrite.Imports (Entries Failure get set string?)
open Esm.Flatten.Lift (Candidate conflict)

private def unsupported (detail : String) : Failure := ⟨"unsupported_construct", detail⟩
private def promotion (detail : String) : Failure := ⟨"dimension_promotion_error", detail⟩

/-- The loop symbols a lift binds and the index set each one ranges over. -/
structure Grid where
  loops : List String
  axes : List String

private def Grid.ranges (grid : Grid) : Json :=
  .obj ((grid.loops.zip grid.axes).map fun (loop, axis) => (loop, .obj [("from", .str axis)]))

/-- `body`, read at a cell, over the whole grid. -/
def Grid.wrap (grid : Grid) (body : Json) : Json :=
  .obj [("op", .str "faq"), ("args", .arr []), ("output_idx", .arr (grid.loops.map .str)),
    ("expr", body), ("ranges", grid.ranges)]

/-- `array` at the cell. -/
def Grid.gather (grid : Grid) (array : Json) (axes : List String) : Except Failure Json := do
  -- Match each occurrence to a distinct loop, including on square operator grids.
  let mut positions := grid.axes.zip grid.loops
  let mut loops := []
  for axis in axes do
    let some loop := positions.lookup axis
      | throw ⟨"array_shape_mismatch",
        s!"{Doc.render array} is on {axis}, which the result's index sets {grid.axes} do not name"⟩
    positions := positions.erase (axis, loop)
    loops := Json.str loop :: loops
  return .obj [("op", .str "index"), ("args", .arr (array :: loops.reverse))]

private partial def strings : Json → List String
  | .str name => [name]
  | .arr items => items.flatMap strings
  | .obj fields => fields.flatMap fun (key, value) => key :: strings value
  | _ => []

/-- `_p0, _p1, …` for the index sets, each prefixed with one more `_` until none is
a name the expressions hold (§9.6.11). -/
partial def Grid.fresh (axes : List String) (expressions : List Json) : Grid :=
  let taken := Std.HashSet.ofList (expressions.flatMap strings)
  let rec name (stem : String) : List String :=
    let loops := (List.range axes.length).map fun i => s!"{stem}{i}"
    if loops.any taken.contains then name ("_" ++ stem) else loops
  ⟨name "_p", axes⟩

/-- Read an expression at the cell: every array read in elementwise position, or
in a value position of a definition's body, is gathered at the grid's loops, each
axis at the loop over its index set. An array operand of an `index` and an array
node's own operands stay whole. `operator` admits the `makearray` whose loops the
grid takes. -/
partial def cell (system : Shapes.System) (grid : Grid) (operator : Bool) (bound : List String)
    (tree : Json) : StateT Shapes.Known (Except Failure) Json := do
  let whole (array : Json) : StateT Shapes.Known (Except Failure) Json := do
    let (answer, known) := (Shapes.axes system bound tree).run (← getThe Shapes.Known)
    set known
    match answer with
    | some [] => return array
    | some axes => (grid.gather array axes : Except Failure Json)
    | none => throw (unsupported s!"lift of an array whose index sets are undecided: {Doc.render tree}")
  match tree with
  | .str _ => whole tree
  | .obj fields =>
    let some op := get tree "op" >>= string? | return tree
    let args := match get tree "args" with | some (.arr args) => args | _ => []
    let bare := Json.obj (fields.filter (·.1 != Rewrite.applicationField))
    if system.unread then
      -- The expansion dropped these, but they have to be readable there.
      for argument in Rewrite.applicationArguments tree "unread" do
        let _ ← cell system grid operator bound argument
    let inner := Esm.Rewrite.loopNames fields ++ bound
    if op == Rewrite.appliedNameOp then
      if let [name] := args then return ← cell system grid operator bound name
    match op, args with
    | "makearray", _ =>
      unless operator do throw (unsupported "lift of a makearray operand")
      let loops := grid.loops.map Json.str
      return .obj [("op", .str "index"), ("args", .arr (set tree "output_idx" (.arr loops) :: loops))]
    | "faq", _ =>
      match get tree "output_idx" with
      | some (.arr (_ :: _)) => whole bare
      | _ =>
        let mut node := bare
        for key in ["expr", "filter"] do
          if let some value := get tree key then
            node := set node key (← cell system grid operator inner value)
        return node
    | "index", operand :: subscripts =>
      return set bare "args" (.arr (operand :: (← subscripts.mapM (cell system grid operator inner))))
    | "D", _ | "broadcast", _ =>
      return set bare "args" (.arr (← args.mapM (cell system grid operator inner)))
    | _, _ =>
      if Shapes.structural.contains op then whole tree
      else return set bare "args" (.arr (← args.mapM (cell system grid operator inner)))
  | leaf => return leaf

/-- Whether an elementwise application sits in elementwise position, or in a value
position of a definition's body (`inside`): a reduction's body and filter and an
`index` subscript are read there too. -/
partial def holdsApplication (system : Shapes.System) (tree : Json) (inside : Bool := false)
    (bound : List String := []) : StateT Shapes.Known (Except Failure) Bool := do
  let .obj fields := tree | return false
  if ← Shapes.isElementwise system bound tree then return true
  let some op := get tree "op" >>= string? | return false
  let inside := inside || (get tree Rewrite.applicationField).isSome
  let args := match get tree "args" with | some (.arr args) => args | _ => []
  let inner := Esm.Rewrite.loopNames fields ++ bound
  match op, args, get tree "output_idx" with
  | "faq", _, some (.arr (_ :: _)) => return false
  | "faq", _, _ =>
    if !inside then return false
    (["expr", "filter"].filterMap (get tree)).anyM (holdsApplication system · inside inner)
  | "index", _ :: subscripts, _ =>
    if !inside then return false
    subscripts.anyM (holdsApplication system · inside inner)
  | _, _, _ =>
    if Shapes.structural.contains op && op != "broadcast" then return false
    args.anyM (holdsApplication system · inside inner)

/-! ## Which states a pointwise lift lifts -/

/-- A scalar state, its top-level component, and the right-hand side of its
derivative when it has one. -/
structure State where
  name : String
  component : String
  rhs : Option Json

structure Request where
  states : List State
  indexSets : Entries
  /-- For a component, the names a non-pointwise `variable_map` onto it feeds. -/
  scalarReads : List (String × String)
  /-- Components a non-pointwise `operator_compose` takes off the operator route. -/
  elementwiseOnly : List String

structure Result where
  /-- Each lifted state's grid; no loops when the equation has to choose them. -/
  grids : List (String × Grid) := []
  /-- The synthetic index sets the lift adds. -/
  synthetic : Entries := []

private def size? (indexSets : Entries) (name : String) : Option Int :=
  match indexSets.lookup name >>= (get · "size") with
  | some (.num (.int size)) => some size
  | _ => none

/-- The operator `makearray`s of a right-hand side, outermost first. -/
private partial def makearrays : Json → List Json
  | .arr items => items.flatMap makearrays
  | tree@(.obj fields) =>
    if (get tree "op" >>= string?) == some "makearray" then [tree]
    else fields.flatMap fun (key, value) =>
      if key == Rewrite.applicationField then [] else makearrays value
  | _ => []

/-- Every `index` of a named array, at any depth: the name and its subscripts. -/
private partial def gathers : Json → List (String × List Json)
  | .arr items => items.flatMap gathers
  | tree@(.obj fields) =>
    let own := match get tree "op" >>= string?, get tree "args" with
      | some "index", some (.arr (.str name :: subscripts)) => [(name, subscripts)]
      | _, _ => []
    own ++ fields.flatMap fun (key, value) =>
      if key == Rewrite.applicationField then [] else gathers value
  | _ => []

private partial def firstName : Json → Option String
  | .str name => some name
  | tree => match get tree "args" with
    | some (.arr args) => args.findSome? firstName
    | _ => none

/-- One past the largest index the regions address on each axis. -/
private def extents (makearray : Json) : Option (List Int) := do
  let .arr regions ← get makearray "regions" | none
  let boxes : List (List (Int × Int)) ← regions.mapM fun region => do
    let .arr bounds := region | none
    bounds.mapM fun bound => match bound with
      | .arr [.num (.int start), .num (.int stop)] => some (start, stop)
      | _ => none
  let boxes := boxes.filter fun box => box.all fun (start, stop) => start ≤ stop
  let first :: more := boxes.map (·.map (·.2)) | none
  guard (more.all (·.length == first.length))
  return more.foldl (List.zipWith max) first

/-- The operator route (esm-libraries-spec §4.7.5, "Pointwise lift: index sets"). -/
private def operatorGrid (shapes : Std.HashMap String (Option (List String))) (indexSets : Entries)
    (state : String) (operators : List Json) (synthetic : Entries) : Except Failure (Grid × Entries) := do
  let some sizes := operators.head?.bind extents
    | throw (unsupported s!"{state}: a lift onto a makearray whose regions have no extent")
  let reads := operators.flatMap gathers
  let some loops := reads.findSome? fun (name, subscripts) =>
      if name == state && subscripts.length == sizes.length then subscripts.mapM string? else none
    | throw (unsupported s!"{state}: a lift onto a makearray that gathers no whole cell of it")
  let mut axes : List String := []
  let mut synthetic := synthetic
  for ((loop, size), dimension) in (loops.zip sizes).zipIdx do
    let named : List String := if loops.count loop != 1 then [] else reads.flatMap fun (name, subscripts) =>
      match shapes[name]? with
      | some (some shape) => if shape.length != subscripts.length then [] else
          (shape.zip subscripts).filterMap fun (axis, subscript) =>
            if firstName subscript == some loop && size? indexSets axis == some size then some axis else none
      | _ => []
    let sized := (indexSets.filter fun (axis, _) => size? indexSets axis == some size).map Prod.fst
    match named.eraseDups, sized with
    | [axis], _ | _, [axis] => axes := axes ++ [axis]
    | _, _ =>
      let axis := s!"_liftdim{dimension + 1}_{size}"
      let entry := Json.obj [("kind", .str "interval"), ("size", (Doc.toJNum? size 0).map Json.num |>.getD .null)]
      match (indexSets ++ synthetic).lookup axis with
      | none => synthetic := synthetic ++ [(axis, entry)]
      | some _ => unless size? (indexSets ++ synthetic) axis == some size do
          throw (promotion s!"{state}: the document declares {axis} with another size")
      axes := axes ++ [axis]
  return (⟨loops, axes⟩, synthetic)

/-- Decide which states are lifted and onto which grid. The search repeats until
no new component is lifted; every lifted component's candidates are then found
once more, with its own states read as scalars (esm-libraries-spec §4.7.5,
"Fixpoint"). -/
partial def decide (system : Shapes.System) (request : Request) : Except Failure Result := do
  let components := (request.states.map (·.component)).eraseDups
  let lifted (result : Result) (except : String) : Shapes.System :=
    let own := Std.HashSet.ofList ((request.states.filter (·.component == except)).map (·.name))
    let shapes := result.grids.foldl (init := system.shapes) fun shapes (name, grid) =>
      if own.contains name then shapes else shapes.insert name (some grid.axes)
    let shapes := request.scalarReads.foldl (init := shapes) fun shapes (component, name) =>
      if component == except then shapes.insert name (some []) else shapes
    { system with shapes }
  let candidates (result : Result) (component : String) :
      Except Failure (List (String × Grid) × Entries) := do
    let system := lifted result component
    let mut known : Shapes.Known := {}
    let mut found : List (String × Grid) := []
    let mut synthetic := result.synthetic
    for state in request.states do
      if state.component == component then
        if let some rhs := state.rhs then
          let operators := if request.elementwiseOnly.contains component then [] else makearrays rhs
          if !operators.isEmpty then
            let (grid, more) ← operatorGrid system.shapes request.indexSets state.name operators synthetic
            synthetic := more
            found := (state.name, grid) :: found
          else
            let (answer, next) := (Shapes.axes system [] rhs).run known
            known := next
            if let some axes := answer then
              unless axes.isEmpty do
                unless axes.all fun axis => (size? (request.indexSets ++ synthetic) axis).isSome do
                  throw (promotion s!"{state.name}: a grid {axes} without declared sizes")
                found := (state.name, ⟨[], axes⟩) :: found
    found := found.reverse
    match conflict (found.map fun (name, grid) => ⟨name, grid.axes⟩) with
    | some (first, other) => throw (promotion
        s!"{component}: {first.state} on {first.axes} and {other.state} on {other.axes}")
    | none => return (found, synthetic)
  let rec settle (result : Result) (done : List String) : Except Failure (Result × List String) := do
    for component in components do
      unless done.contains component do
        let (found, synthetic) ← candidates result component
        if let (_, grid) :: _ := found then
          let states := request.states.filter (·.component == component)
          let operators := Std.HashMap.ofList (found.filter fun entry => !entry.2.loops.isEmpty)
          let grids := states.map fun state =>
            (state.name, operators[state.name]?.getD ⟨[], grid.axes⟩)
          return ← settle ⟨result.grids ++ grids, synthetic⟩ (component :: done)
    return (result, done)
  let (result, done) ← settle {} []
  for component in done do
    let (found, _) ← candidates result component
    let grid := (request.states.find? (·.component == component)).bind fun state => result.grids.lookup state.name
    let grid := (grid.map (·.axes)).getD []
    if let some (first, other) := conflict (⟨component, grid⟩ :: found.map fun (name, grid) => ⟨name, grid.axes⟩) then
      throw (promotion s!"{component}: lifted onto {first.axes}, and {other.state} is on {other.axes}")
  return result

/-- The declared sizes of a lifted state's index sets. -/
def Result.sizes (result : Result) (indexSets : Entries) (grid : Grid) : Json :=
  .arr (grid.axes.map fun axis =>
    ((indexSets ++ result.synthetic).lookup axis >>= (get · "size")).getD .null)

end Adapter.Flatten.Lift
