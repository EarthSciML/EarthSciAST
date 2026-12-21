import Esm.Initialization.Start

open Esm.Initialization (readsState)

-- Each pair of branches shares the next pair, with only parameters at the bottom.
private def diamonds (name : String) : Option (List String) := do
  let depth ← (name.drop 1).toString.toNat?
  if depth == 0 then none else some [s!"a{depth - 1}", s!"b{depth - 1}"]

-- Exercise the compiled search. An uncached search visits over a billion paths.
#eval show IO Unit from do
  unless (readsState diamonds (fun _ => false) 31 ["a30"]).isNone do
    throw (IO.userError "diamond graph should not reach a state")
  let observed := fun name =>
    if name == "long" then some ["middle"] else if name == "middle" then some ["shared"]
    else if name == "shared" then some ["first", "second"] else none
  let isState := fun name => name == "first" || name == "second"
  unless readsState observed isState 3 ["long", "shared"] == some ["shared", "first"] do
    throw (IO.userError "a short-fuel miss must not hide the first reachable state")

-- The two paths to each cell have different lengths, so indexing by fuel
-- creates quadratically many entries even though there are only two reads per cell.
private def cells (name : String) : Option (List String) := do
  let i ← name.toNat?
  if i < 2 then none else some [toString (i - 1), toString (i - 2)]

#eval show IO Unit from do
  unless (readsState cells (fun _ => false) 10001 ["10000"]).isNone do
    throw (IO.userError "parameter-only cells should not reach a state")
  unless readsState cells (· == "0") 5 ["6"] == some ["6", "5", "4", "2", "0"] do
    throw (IO.userError "the first viable chain must win over a shorter later chain")
