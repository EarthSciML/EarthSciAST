import Adapter.FlattenLift
import Esm.Flatten.Regions

open Esm.Document (Json)
open Esm.Flatten.Regions
open Adapter.Flatten

private def unit (i : Int) : Axis := { start := i, stop := i }

-- Each writer has its own boundary. Scanning all writers per boundary takes
-- hundreds of millions of box checks on these exact partitions.
#eval show IO Unit from do
  let cells := (List.range 20000).map fun i => [unit (Int.ofNat i)]
  unless coverGrids [(0, 19999)] cells == .exact do
    throw (IO.userError "individual cells should cover the interval")
  let strips := cells.map fun cell => cell ++ [⟨0, 99999, 0⟩]
  unless coverGrids [(0, 19999), (0, 99999)] strips == .exact do
    throw (IO.userError "adjacent strips should cover the rectangle")

-- A full first axis and shuffled unit intervals on the second.
#eval show IO Unit from do
  for n in [2000, 20000] do
    let cols := (List.range n).map fun k =>
      let i := Int.ofNat ((k * 7919) % n) - 10000
      [⟨-50000, 50000, 0⟩, unit i]
    let start ← IO.getNumHeartbeats
    unless coverGrids [(-50000, 50000), (-10000, Int.ofNat n - 10001)] cols == .exact do
      throw (IO.userError "shuffled columns should cover the rectangle")
    if (← IO.getNumHeartbeats) - start > 24 * n then
      throw (IO.userError "unit strip coverage exceeded its allocation budget")

-- Fixed-width partitions should stay within the bucket allocation budget
-- even when the width exceeds four cells per box.
#eval show IO Unit from do
  for (width, budget) in [(2, 16), (5, 21)] do
    for n in [2000, 20000] do
      let intervals := (List.range n).map fun k =>
        let i := Int.ofNat (width * ((k * 7919) % n))
        [⟨i, i + Int.ofNat width - 1, 0⟩]
      let start ← IO.getNumHeartbeats
      unless coverGrids [(0, Int.ofNat (width * n) - 1)] intervals == .exact do
        throw (IO.userError s!"adjacent {width}-cell intervals should cover the interval")
      if (← IO.getNumHeartbeats) - start > budget * n then
        throw (IO.userError s!"{width}-cell coverage exceeded its allocation budget")

-- Stepped ranges: `n` of step `n` over the whole interval; pairs of step 2; and
-- evens in `n` long ranges of step `2 n` beside odds in `n` short ones of step 2,
-- each of which lies inside all the long ones.
#eval show IO Unit from do
  let nat := Int.ofNat
  let interleaved (n : Nat) := (List.range n).map fun k =>
    [Axis.mk (nat ((k * 7919) % n)) (nat (1000 * n) - 1) (n - 1)]
  let paired (n : Nat) := (List.range n).map fun k =>
    let first := nat (200 * (k / 2) + k % 2)
    [Axis.mk first (first + 198) 1]
  let nested (n : Nat) := (List.range n).flatMap fun k =>
    [[Axis.mk (nat (2 * k)) (nat (40 * n) - 1) (2 * n - 1)],
      [Axis.mk (nat (40 * k) + 1) (nat (40 * k) + 39) 1]]
  for (name, n, size, grids, budget) in
      [("interleaved", 2000, 1000 * 2000, interleaved 2000, 50),
        ("interleaved", 20000, 1000 * 20000, interleaved 20000, 50),
        ("paired", 2000, 100 * 2000, paired 2000, 50),
        ("paired", 20000, 100 * 20000, paired 20000, 50),
        ("nested", 200, 40 * 200, nested 200, 600), ("nested", 4000, 40 * 4000, nested 4000, 600)] do
    let space := [(0, nat size - 1)]
    let start ← IO.getNumHeartbeats
    unless coverGrids space grids == .exact do
      throw (IO.userError s!"{name} stepped ranges should cover the interval")
    if (← IO.getNumHeartbeats) - start > budget * n then
      throw (IO.userError s!"{name} stepped coverage exceeded its allocation budget")
    unless coverGrids space (grids.drop 1) matches .gap _ do
      throw (IO.userError s!"{name} ranges without the first should leave a gap")
    unless coverGrids space ([unit (nat size - 1)] :: grids) == .overlap [nat size - 1] do
      throw (IO.userError s!"{name} ranges should overlap a repeated last index")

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
