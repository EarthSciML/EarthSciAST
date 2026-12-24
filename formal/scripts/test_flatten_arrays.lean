import Adapter.FlattenLift
import Esm.Flatten.Regions

open Esm.Document (Json)
open Esm.Flatten.Regions
open Adapter.Flatten

-- Each writer has its own boundary. Scanning all writers per boundary takes
-- hundreds of millions of box checks on these exact partitions.
#eval show IO Unit from do
  let cells := (List.range 20000).map fun i => [(Int.ofNat i, Int.ofNat i)]
  unless coverBoxes [(0, 19999)] cells == .exact do
    throw (IO.userError "individual cells should cover the interval")
  let strips := cells.map fun cell => cell ++ [(0, 99999)]
  unless coverBoxes [(0, 19999), (0, 99999)] strips == .exact do
    throw (IO.userError "adjacent strips should cover the rectangle")

private def liftStates (states : List Lift.State) : IO Lift.Result := do
  let system : Shapes.System := {
    shapes := Std.HashMap.ofList [("a", some ["lon", "lat"]), ("b", some ["lat", "lon"])]
    definitions := {} }
  let sets := [("lon", Json.obj [("size", .num (.int 2))]),
               ("lat", Json.obj [("size", .num (.int 3))])]
  let .ok result := Lift.decide system ⟨states, sets, [], []⟩
    | throw (IO.userError "expected a pointwise lift")
  return result

#eval show IO Unit from do
  let result ← liftStates [⟨"u", "C", some (.str "a")⟩, ⟨"v", "C", some (.str "b")⟩]
  unless result.grids.map (·.2.axes) == [["lon", "lat"], ["lon", "lat"]] do
    throw (IO.userError "both states should follow the first equation's axis order")

#eval show IO Unit from do
  let grid : Lift.Grid := ⟨["i", "j"], ["lon", "lon"]⟩
  let .ok (.obj [("op", .str "index"), ("args", .arr [.str "u", .str "i", .str "j"])]) :=
      grid.gather (.str "u") grid.axes
    | throw (IO.userError "repeated axes should use distinct loop indices")

#eval show IO Unit from do
  let states := (List.range 20000).map fun i => Lift.State.mk s!"u{i}" "C" (some (.str "a"))
  let result ← liftStates states
  unless result.grids.map Prod.fst == states.map (·.name) do
    throw (IO.userError "large lifts should retain every state in order")
