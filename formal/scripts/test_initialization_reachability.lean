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
