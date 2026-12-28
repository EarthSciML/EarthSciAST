import Std.Data.HashMap
import Esm.Expr.JoinResolve
import Adapter.LibraryPath
import Lean.Data.Json
import Esm.Expr.Template

/-! `esm-lean templates <document.esm> [model]`: the `apply_operator`
equations of a template-application document (the standard-library template
tiers under `tests/conformance/*_templates`), evaluated with the model's
expression evaluator (`Esm.Expr.evalApply`) at `Float`.

Reads only what those documents use: one model (the one named, or the
document's sole model when none is); its `operator_imports` (old name `expression_template_imports`)
(each `ref` a library file relative to the document, or `esm:std/<file>.esm`
for the repository's `lib/`; `only` honoured); its
`parameter` variables' `default`s (a number, or a nested array of numbers up
to rank 3) and the variables defined by an equation `x ~ const(...)`, which
form the environment, together with every interval index set's `size` (so a
`{"from": set}` range evaluates over the set's positions); each equation
`lhs ~ apply_operator(...)` (or the old `apply_expression_template`); and each array equation `lhs ~ faq(...)`
whose output indices each range over a whole interval index set
(`{"from": set}`, extent from `index_sets`), with no `join` or `filter` — its
body, or the reduction over its remaining (contracted) ranges, evaluated at
every output index tuple. An equation may be written `lhs ~ ...` or, for an array equation,
`index(lhs, i, ...) ~ faq(...)`. A `distinct` value-invention `faq` (the
producer of a derived index set, `materialize`) is evaluated to its ascending
integer members, which give the derived sets it produces their sizes and their
`member_factor` arrays. A ragged range in a producer binds the actual members.
Each result is bound for the equations after it. With
a third argument, a caller-data case file (`{"params": {...}, "const_arrays":
{...}}`, the relational rewrites tier's form), its values bind over the
document's defaults. Prints

```json
{"results": [{"name": "r_x", "value": 15.0, "bits": "4624633867356078080"},
             {"name": "A", "coords": {"src_cells": 1, "tgt_cells": 2}, "value": 0.5, ...},
             {"name": "r_y", "error": "..."},
             {"name": "B", "skipped": "faq with join"}]}
```

with one entry per scalar equation and per array entry, in document order; an
array equation outside that slice is reported `skipped`, not evaluated. Anything else in the
document (an equation of another form, a state, a test block) is ignored: this
mode evaluates expressions, it does not simulate. Exit status 0 on a
well-formed document, 2 on a usage or parse error. -/

namespace Adapter.Templates

open Lean Esm.Expr

/-- A result value: `value` a JSON number (or the string `"NaN"`), `bits` the
IEEE-754 bit pattern as a decimal string, for exact comparison. -/
def floatJson (x : Float) : Json :=
  let v : Json := if x.isNaN then .str "NaN"
    else match JsonNumber.fromFloat? x with
      | .inr n => .num n
      | .inl s => .str s
  Json.mkObj [("value", v), ("bits", .str (toString x.toBits))]

/-- Resolve the bundled library or a path relative to the importing file. -/
abbrev libPath := Adapter.LibraryPath.resolve

partial def constOf (j : Json) : Except String Const :=
  match j with
  | .num n => .ok (.leaf n.mantissa n.exponent)
  | .arr a => return .arr (← a.toList.mapM constOf)
  | _ => .error s!"const value: {j.compress}"

/-- A JSON Expression (§4.1) as an `Ast`. A node field outside the modelled
slice is refused, not dropped. -/
partial def astOf (j : Json) (resolveJoin : Option (Json → Except String (List JoinGate)) := none)
    (signatures : Std.HashMap String (List String) := {}) : Except String Ast := do
  let parse := fun value => astOf value resolveJoin signatures
  match j with
  | .num n => return .num n.mantissa n.exponent
  | .str s => return .var s
  | .obj kvs =>
    let op ← j.getObjValAs? String "op"
    let fields := kvs.toArray.map (·.1)
    -- `id` and `expect_cadence` are node-header fields (esm-spec §9.7.6): they
    -- describe the node and do not change its value
    let allowed : List String := ["id", "expect_cadence"] ++
      (if op == "const" then ["op", "args", "value", "units"]
      else if op == "apply_operator" || op == "apply_expression_template" then ["op", "args", "name", "bindings"]
      else if op == "faq" then
        ["op", "args", "output_idx", "reduce", "semiring", "ranges", "expr", "filter", "join", "distinct"]
      else if op == "reshape" then ["op", "args", "shape"]
      else if op == "transpose" then ["op", "args", "perm"]
      else if op == "concat" then ["op", "args", "axis"]
      else if op == "broadcast" then ["op", "args", "fn"]
      else if op == "makearray" then ["op", "args", "regions", "values"]
      else ["op", "args"])
    for f in fields do
      unless allowed.contains f do throw s!"{op} node field {f} is outside the modelled slice"
    -- An absent `distinct` and `distinct: false` are the same node (CONFORMANCE
    -- §5.36.1); a value-invention producer is read by `materialize` instead.
    if op == "faq" && (j.getObjVal? "distinct").isOk &&
        (j.getObjValAs? Bool "distinct").toOption != some false then
      throw "faq node field distinct is outside the modelled slice"
    let args ← match j.getObjVal? "args" with
      | .ok (.arr a) => a.toList.mapM parse
      | _ => pure []
    if op == "const" then
      return .const (← constOf (← j.getObjVal? "value"))
    else if op == "apply_operator" || op == "apply_expression_template" then
      let bs ← (← j.getObjVal? "bindings").getObj?
      let binds ← bs.toArray.toList.foldrM (fun (k, v) acc => do
        return Binds.cons k (← parse v) acc) Binds.nil
      return .apply (← j.getObjValAs? String "name") binds
    else if op == "reshape" then
      let dims ← (← (← j.getObjVal? "shape").getArr?).toList.mapM fun d =>
        match d with
        | .str name => pure (Sum.inr name)
        | _ => Sum.inl <$> d.getNat?
      return .array (.reshape dims) args
    else if op == "transpose" then
      let perm ← match j.getObjVal? "perm" with
        | .error _ => pure none
        | .ok p => some <$> (← p.getArr?).toList.mapM (·.getNat?)
      return .array (.transpose perm) args
    else if op == "concat" then
      return .array (.concat (← j.getObjValAs? Nat "axis")) args
    else if op == "broadcast" then
      let fn ← (j.getObjValAs? String "fn").mapError (fun _ => "invalid_broadcast_fn")
      unless broadcastArity fn args.length do throw "invalid_broadcast_fn"
      return .array (.broadcast fn) args
    else if op == "makearray" then
      let regions ← (← (← j.getObjVal? "regions").getArr?).toList.mapM fun r => do
        (← r.getArr?).toList.mapM fun b => do
          let #[lo, hi] ← b.getArr? | throw "makearray bound is not a pair"
          return (← lo.getInt?, ← hi.getInt?)
      if let some code := ArrayData.regionDefect regions then throw code
      let values ← (← (← j.getObjVal? "values").getArr?).toList.mapM parse
      return .array (.makearray regions) values
    else if op == "faq" then
      let out ← match j.getObjVal? "output_idx" with
        | .ok (.arr a) => a.toList.mapM fun o =>
          match o with
          | .str sym => pure (OutputIndex.symbol sym)
          | _ => match o.getNat? with
            | .ok 1 => pure OutputIndex.singleton
            | _ => throw "faq output index is neither a symbol nor a singleton"
        | _ => pure []
      let semiring ← match j.getObjVal? "semiring" with
        | .ok field => some <$> field.getStr?
        | .error _ => pure none
      let legacy := (j.getObjValAs? String "reduce").toOption
      let red ← Esm.Semiring.resolveReduction semiring legacy
      let ranges ← match j.getObjVal? "ranges" with
        | .ok (.obj rs) =>
          rs.toArray.toList.foldrM (fun (k, t) acc => do
            match t with
              | .arr a => return Ranges.cons k (← a.toList.mapM parse) acc
              | _ =>
                let o ← t.getObj?
                for (f, _) in o.toArray do
                  unless f == "from" || f == "of" do throw s!"faq range {k}: unknown field {f}"
                let set ← t.getObjValAs? String "from"
                match t.getObjVal? "of" with
                | .error _ => return Ranges.fromSet k set acc
                | .ok field =>
                  let parents ← (← field.getArr?).toList.mapM (·.getStr?)
                  if parents.isEmpty then throw s!"faq range {k}: `of` must name a parent"
                  return Ranges.fromRagged k set parents acc) Ranges.nil
        | _ => pure Ranges.nil
      let body ← parse (← j.getObjVal? "expr")
      let filter ← (j.getObjVal? "filter").toOption.mapM parse
      if (j.getObjVal? "join").isOk then
        let some resolve := resolveJoin
          | throw "unsupported_construct: faq node field join is outside the modelled slice"
        let gates ← resolve j
        if !gates.isEmpty then
          return .faqJoin out red ranges gates (filter.getD (.node "true" [])) body args
      match filter with
      | some p => return .faqWhere out red ranges p body args
      | none => return .faq out red ranges body args
    else if let some params := signatures[op]? then
      -- Resolve positional calls to the same AST as explicit apply_operator.
      unless params.length == args.length do
        throw s!"unsupported_construct: {op}: expected {params.length} arguments, got {args.length}"
      let binds := (params.zip args).foldr (fun (k, v) acc => Binds.cons k v acc) Binds.nil
      return .apply op binds
    else
      return .node op args
  | _ => throw s!"not an Expression: {j.compress}"

/-- The libraries a component imports (`operator_imports`, or its old name
`expression_template_imports`, §9.6.12): each file's document, and the names
`only` admits for direct use (none when every name is). An import that renames
or rebinds is refused. -/
def importedLibraries (dir : System.FilePath) (component : Json) :
    ExceptT String IO (List (Json × Option (List String))) := do
  let imports := ((component.getObjVal? "operator_imports").toOption.getD
    (component.getObjValD "expression_template_imports")).getArr?.toOption.getD #[]
  imports.toList.mapM fun entry => do
    for (field, _) in (← liftExcept entry.getObj?).toArray do
      unless field == "ref" || field == "only" do
        throw s!"unsupported_construct: import field {field}"
    let ref ← liftExcept (entry.getObjValAs? String "ref")
    let library ← liftExcept (Json.parse (← IO.FS.readFile (← libPath dir ref)))
    let only ← liftExcept ((entry.getObjVal? "only").toOption.mapM fun names => do
      (← names.getArr?).toList.mapM (·.getStr?))
    return (library, only)

/-- A library's or component's definitions (`operators`, or the old name
`expression_templates`, §9.6.12). -/
def definitionEntries (owner : Json) : Except String (List (String × Json)) := do
  let blocks ← ["operators", "expression_templates"].filterMapM fun field =>
    (owner.getObjVal? field).toOption.mapM (·.getObj?)
  return blocks.flatMap (·.toArray.toList)

def paramsOf (j : Json) : Except String (List String) := do
  let params ← (← j.getObjVal? "params").getArr?
  params.toList.mapM (·.getStr?)

def templateOf (j : Json) : Except String Template := do
  return { params := ← paramsOf j, body := ← astOf (← j.getObjVal? "body") }

/-- Translate the ragged entries in a document registry to evaluator metadata. -/
def raggedSetBindings (sets : Json) : Except String (Env Float) := do
  if sets.isNull then return []
  let entries := (← sets.getObj?).toArray.toList
  entries.filterMapM fun (name, decl) => do
    unless (decl.getObjValAs? String "kind").toOption == some "ragged" do return none
    let rank := (← (← decl.getObjVal? "of").getArr?).size
    let offsets ← decl.getObjValAs? String "offsets"
    let values ← decl.getObjValAs? String "values"
    return some (raggedSetKey name, .raggedSet rank offsets values)

def errorString : ApplyError → String
  | .expand (.missingBinding p) => s!"apply_operator: no binding for {p}"
  | .expand (.extraBinding b) => s!"apply_operator: binding {b} names no parameter"
  | .expand (.unknownTemplate n) => s!"apply_operator: no definition {n} in scope"
  | .expand .tooDeep => "template_body_expansion_too_deep"
  | .eval (.unsupported w) => s!"unsupported: {w}"
  | .eval (.unbound n) => s!"unbound: {n}"
  | .eval (.typeError w) => s!"type error: {w}"
  | .eval .shapeMismatch => "array_shape_mismatch"
  | .eval .outOfRange => "E_TREEWALK_CONSTARRAY_OOB"
  | .eval .nonIntegral => "index not integral"
  | .eval .recurUnavailable => "E_TREEWALK_RECUR_UNAVAILABLE"

/-- Every index tuple of the given extents, 1-based, in row-major order. -/
def tuples : List Nat → List (List Nat)
  | [] => [[]]
  | n :: ns => (List.range n).flatMap (fun i => (tuples ns).map (fun t => (i + 1) :: t))

/-- Consecutive runs of `n` elements. -/
def chunk {β : Type} (n : Nat) (l : List β) : List (List β) :=
  (List.range (l.length / n)).map (fun i => (l.drop (i * n)).take n)

/-- An array of rank 1 to 3 from its row-major entries. -/
def shapeVal (sizes : List Nat) (vals : List Float) : Option (Val Float) :=
  match sizes with
  | [_] => some (.arr1 vals)
  | [_, n2] => some (.arr2 (chunk n2 vals))
  | [_, n2, n3] => some (.arr3 (chunk n2 (chunk n3 vals)))
  | _ => none

/-- A `faq` body at one index tuple, references expanded through `scope`. -/
def evalAt (scope : List (String × Template)) (env : Env Float) (body : Ast)
    (syms : List String) (t : List Nat) : Except String Float := do
  let a ← match expandRefs scope 64 body with
    | .ok a => pure a
    | .error e => throw (errorString (.expand e))
  let env' := (syms.zip t).foldl (fun e (sk : String × Nat) =>
    (sk.1, Val.num (Float.ofNat sk.2)) :: e) env
  match eval a env' with
  | .ok (.num x) => pure x
  | .ok _ => throw "not a scalar"
  | .error e => throw (errorString (.eval e))

/-- A `faq` whose output indices each range over a whole interval index set
(`{"from": set}`), with no `join` or `filter`: its output symbols, their
index-set names and extents in `output_idx` order, and the faq left to
evaluate at each output tuple — the node itself with no output indices and only
its contracted ranges, or just its body when it contracts nothing. Or why it is
not one. -/
def mapFaq (sets : Json) (derived : List (String × Nat)) (rhs : Json) :
    Except String (List String × List String × List Nat × Json) := do
  for f in ["join", "filter", "key"] do
    if (rhs.getObjVal? f).toOption.isSome then throw s!"faq with {f}"
  -- An absent `distinct` and `distinct: false` are the same node (CONFORMANCE §5.36.1).
  if (rhs.getObjValAs? Bool "distinct").toOption == some true then throw "faq with distinct"
  if let .ok srField := rhs.getObjVal? "semiring" then
    let sr ← srField.getStr?
    unless sr == "sum_product" do throw s!"faq with semiring {sr}"
  let out ← (← rhs.getObjVal? "output_idx").getArr?
  let syms ← out.toList.mapM (·.getStr?)
  let ranges ← (← rhs.getObjVal? "ranges").getObj?
  let mut names : List String := []
  let mut sizes : List Nat := []
  for k in syms do
    let r ← match ranges.get? k with
      | some r => pure r
      | none => throw s!"output index {k} has no range"
    let set ← r.getObjValAs? String "from"
    let size ← match derived.lookup set with
      | some n => pure n
      | none => match (sets.getObjValD set).getObjValAs? Nat "size" with
        | .ok n => pure n
        | .error _ => throw s!"index set {set} has no size (a derived set not materialised, or not declared)"
    names := names ++ [set]
    sizes := sizes ++ [size]
  let contracted := ranges.toArray.toList.filter (fun (k, _) => !syms.contains k)
  let cell := if contracted.isEmpty then rhs.getObjValD "expr"
    else Json.mkObj ([("op", Json.str "faq"), ("output_idx", Json.arr #[]),
      ("ranges", Json.mkObj contracted), ("expr", rhs.getObjValD "expr")] ++
      (["semiring", "reduce"].filterMap (fun k => (rhs.getObjVal? k).toOption.map (k, ·))))
  return (syms, names, sizes, cell)

/-- The literal `{"op": "true"}` (a value-invention body or filter that always
holds). -/
def isTrue (j : Json) : Bool := (j.getObjValAs? String "op").toOption == some "true"

/-- How a derived set could not be materialised: outside the modelled slice
(reported `skipped`), or a value-invention error (reported `error`). -/
inductive VIFail where
  | skip (why : String)
  | error (what : String)
  | missing (name : String)

private structure VIRange where
  symbol : String
  set : String
  parents : Option (List String)

private def viEval {α : Type} : Except EvalError α → Except VIFail α
  | .ok value => .ok value
  | .error (.unbound name) => .error (.missing name)
  | .error err => .error (.error (errorString (.eval err)))

private def viRanges (sets rhs : Json) : Except VIFail (List VIRange) := do
  let ranges ← (rhs.getObjValD "ranges").getObj?.mapError VIFail.skip
  ranges.toArray.toList.mapM fun (symbol, spec) => do
    let fields ← spec.getObj?.mapError (fun _ => .skip s!"distinct faq range {symbol}: not an index set")
    let set ← (spec.getObjValAs? String "from").mapError VIFail.skip
    let kind := (sets.getObjValD set).getObjValAs? String "kind"
    match fields.toArray.toList.map Prod.fst, kind with
    | ["from"], .ok "interval" | ["from"], .ok "derived" => return ⟨symbol, set, none⟩
    | ["from", "of"], .ok "ragged" =>
      let parents ← (do (← (← spec.getObjVal? "of").getArr?).toList.mapM Json.getStr?).mapError
        VIFail.skip
      unless !parents.isEmpty do throw (.error s!"faq ragged set {set}: no parent symbols")
      return ⟨symbol, set, some parents⟩
    | _, _ => throw (.skip s!"distinct faq range {symbol}: unsupported set form for {set}")

/-- Parents have to be bound before reading a ragged row, regardless of the
order of the range keys. -/
private def orderVIRanges : Nat → List VIRange → Except VIFail (List VIRange)
  | _, [] => pure []
  | 0, _ => throw (.error "cyclic distinct faq ragged ranges")
  | fuel + 1, pending => do
    let symbols := pending.map (·.symbol)
    let some range := pending.find? (fun r => !(r.parents.getD []).any symbols.contains)
      | throw (.error "cyclic distinct faq ragged ranges")
    return range :: (← orderVIRanges fuel (pending.filter (·.symbol != range.symbol)))

private def lookupVI (env : Env Float) (name : String) : Except VIFail (Val Float) :=
  match env.lookup name with
  | some value => pure value
  | none => throw (.missing name)

private def viDenseRange (range : VIRange) : Option (FaqRange Float) := do
  if range.parents.isSome then none else
    some (range.symbol, fun env => do
      unless (env.lookup (setKey range.set)).isSome do throw (.unbound (setKey range.set))
      return indices 1 (← setSize range.set env))

private def viMembers (data env : Env Float) (dense : List (FaqRange Float)) (range : VIRange) :
    Except VIFail (List (Val Float)) := do
  match range.parents with
  | none =>
    let some visit := dense.lookup range.symbol | throw (.error s!"missing range {range.symbol}")
    return (← viEval (visit env)).map (fun i => .num (Lits.ofDec i 0))
  | some parents =>
    let some (.raggedSet rank lengths values) := data.lookup (raggedSetKey range.set)
      | throw (.error s!"faq ragged set {range.set}: missing backing factor declarations")
    unless rank == parents.length do throw (.error s!"faq ragged set {range.set}: parent rank mismatch")
    let parents ← parents.mapM fun p => do
      let value ← lookupVI env p
      viEval (do asInt (← asNum value))
    viEval (raggedMembers (← lookupVI data lengths) (← lookupVI data values) parents)

private def foldVIRanges (data : Env Float) (dense : List (FaqRange Float))
    (step : Env Float → List Float → Except VIFail (List Float)) :
    List VIRange → Env Float → List Float → Except VIFail (List Float)
  | [], env, keys => step env keys
  | range :: rest, env, keys => do
    let members ← viMembers data env dense range
    members.foldlM (fun acc member =>
      foldVIRanges data dense step rest ((range.symbol, member) :: env) acc) keys

/-- The index set of a rank-1 variable (its `shape`), or none. -/
def shape1 (vars : Json) (name : String) : Option String :=
  match (vars.getObjValD name).getObjValD "shape" with
  | .arr #[.str s] => some s
  | _ => none

/-- §9.6.6 value invention: a `bool_and_or` `faq` with `distinct: true`,
ranges over whole interval or materialized derived sets or over ragged
members, body `true`, an optional `filter`, and an integer-valued `key`.
Overlap joins between whole sets use the FAQ's candidate driver. Equality
clauses on rank-one columns with distinct axes test their rows. Each
admitted tuple that passes the filter contributes its key; a NaN key is
`value_invention_key_out_of_range`; `-0.0` is `+0.0`; the members are the
distinct keys in ascending order. -/
def materialize (scope : List (String × Template)) (env : Env Float) (vars sets rhs : Json) :
    Except VIFail (List Float) := do
  let skip (w : String) : Except VIFail Unit := throw (.skip w)
  let id := (rhs.getObjValAs? String "id").toOption.getD "?"
  if (rhs.getObjValAs? String "semiring").toOption != some "bool_and_or" then
    skip "distinct faq outside the bool_and_or semiring"
  unless isTrue (rhs.getObjValD "expr") do skip "distinct faq body other than true"
  let ranges ← viRanges sets rhs
  let setOf := ranges.map (fun range => (range.symbol, range.set))
  for range in ranges do
    unless (range.parents.getD []).all (fun parent => (setOf.lookup parent).isSome) do
      throw (.error s!"faq ragged set {range.set}: parent is not a range symbol")
  let ranges ← orderVIRanges ranges.length ranges
  let parse (j : Json) : Except VIFail Ast :=
    match astOf j with
    | .error w => throw (.skip w)
    | .ok a => match expandRefs scope 64 a with
      | .ok a => pure a
      | .error e => throw (.error (errorString (.expand e)))
  let keyAst ← parse (← match rhs.getObjVal? "key" with
    | .ok k => pure k
    | .error _ => throw (.skip "distinct faq without key"))
  let mut conds : List Ast := []
  if let .ok f := rhs.getObjVal? "filter" then
    unless isTrue f do conds := conds ++ [← parse f]
  let mut overlapGates : List JoinGate := []
  if let .ok join := rhs.getObjVal? "join" then
    let clauses ← join.getArr?.mapError VIFail.error
    let shapes := (vars.getObj?.toOption.map (·.toArray.toList)).getD [] |>.filterMap
      fun (name, decl) => do
        let shape ← (decl.getObjValD "shape").getArr?.toOption
        let axes ← shape.toList.mapM (·.getStr?.toOption)
        return (name, axes)
    let joinScope : Joins.Scope := ⟨sets, shapes, [], []⟩
    for c in clauses do
      if let .ok overlap := c.getObjVal? "overlap" then
        let gate ← (Joins.overlap joinScope rhs c overlap).mapError VIFail.error
        overlapGates := .overlap gate :: overlapGates
        continue
      let fields := (c.getObj?.toOption.map (·.toArray.toList.map (·.1))).getD []
      unless fields == ["on"] do throw (.skip "distinct faq equality join requires an on clause")
      let some (.arr pairs) := (c.getObjVal? "on").toOption | throw (.skip "join on")
      for pr in pairs do
        let some #[.str a, .str b] := pr.getArr?.toOption | throw (.skip "join on pair")
        let symFor (col : String) : Except VIFail String := do
          let some set := shape1 vars col | throw (.skip s!"join column {col}: not a rank-1 variable")
          match setOf.filter (·.2 == set) with
          | [(k, _)] => pure k
          | _ => throw (.skip s!"join column {col}: no single range over {set}")
        let ka ← symFor a
        let kb ← symFor b
        conds := conds ++ [.node "==" [.node "index" [.var a, .var ka], .node "index" [.var b, .var kb]]]
  let dense := ranges.filterMap viDenseRange
  let candidates ← viEval (joinPartners overlapGates.reverse dense env)
  let dense := driveJoinRanges candidates [] dense
  let ev (a : Ast) (e : Env Float) : Except VIFail Float :=
    match eval a e with
    | .ok (.num x) => pure x
    | .ok _ => throw (.error "not a scalar")
    | .error err => viEval (.error err)
  let keys ← foldVIRanges env dense (fun e keys => do
    let mut keep := true
    for c in conds do
      if keep then keep := truthy (← ev c e)
    if !keep then return keys
    let k ← ev keyAst e
    unless k.isFinite && k.floor == k do
      let row := ranges.map fun r => (r.symbol, (e.lookup r.symbol).bind fun v => (asNum v).toOption)
      throw (.error s!"value_invention_key_out_of_range: key of {id} at {row} is not an integer")
    return (if k == 0.0 then 0.0 else k) :: keys) ranges env []
  let sorted := keys.mergeSort (fun a b => a ≤ b)
  return sorted.foldr (fun x acc => match acc with
    | y :: _ => if x == y then acc else x :: acc
    | [] => [x]) []

def main (args : List String) : IO UInt32 := do
  match args with
  | path :: rest =>
    if rest.length > 2 then
      IO.eprintln "usage: esm-lean templates <document.esm> [model [case.json]]"
      return 2
    let dir := (System.FilePath.mk path).parent.getD "."
    let run : ExceptT String IO Json := do
      let doc ← liftExcept (Json.parse (← IO.FS.readFile path))
      let modelsJ ← liftExcept (doc.getObjVal? "models")
      let models ← liftExcept modelsJ.getObj?
      let m ← match rest.take 1, models.toArray.toList with
        | [name], _ => match modelsJ.getObjVal? name with
          | .ok m => pure m
          | .error _ => throw s!"no model {name}"
        | _, [(_, m)] => pure m
        | _, ms => throw s!"{ms.length} models: name the one to evaluate"
      -- the imported templates
      let mut tpls : List (String × Template) := []
      -- every template of an imported library: the scope its bodies' references
      -- resolve in (§9.7.3), whatever `only` admits for direct use
      let mut scope : List (String × Template) := []
      for (lib, only) in ← importedLibraries dir m do
        for (name, tj) in ← liftExcept (definitionEntries lib) do
          let t ← liftExcept (templateOf tj)
          scope := (name, t) :: scope
          if only.all (·.contains name) then
            tpls := (name, t) :: tpls
      -- parameter defaults (numbers or nested arrays of numbers) and variables
      -- defined by a `const` equation (§4.3.3) form the environment
      let vars ← liftExcept ((← liftExcept (m.getObjVal? "variables")).getObj?)
      let mut env : Env Float := []
      for (name, v) in vars.toArray.toList do
        -- Inline array data is only a shaped variable's value (esm-spec §6.3).
        let unshaped := match v.getObjValD "shape" with
          | .null => true
          | .arr dims => dims.isEmpty
          | _ => false
        if unshaped && (v.getObjValD "default" matches .arr _) then
          throw s!"array_default_without_shape: {name}"
        if (v.getObjValAs? String "type").toOption == some "parameter" then
          match v.getObjVal? "default" with
          | .ok (.num n) => env := (name, .num (Lits.ofDec n.mantissa n.exponent)) :: env
          | .ok (.arr a) =>
            if let .ok c := constOf (.arr a) then
              if let .ok val := constVal (α := Float) c then env := (name, val) :: env
          | _ => pure ()
      -- a caller-data case (the relational rewrites tier): its `params` and
      -- `const_arrays` bind over the defaults
      if let [_, casePath] := rest then
        let cj ← liftExcept (Json.parse (← IO.FS.readFile casePath))
        if let .ok ps := (cj.getObjValD "params").getObj? then
          for (k, v) in ps.toArray.toList do
            if let .ok n := v.getNum? then env := (k, .num (Lits.ofDec n.mantissa n.exponent)) :: env
        if let .ok cs := (cj.getObjValD "const_arrays").getObj? then
          for (k, v) in cs.toArray.toList do
            match constOf v with
            | .ok c => match constVal (α := Float) c with
              | .ok val => env := (k, val) :: env
              | .error _ => throw s!"case array {k}: not an array of rank 1 to 3"
            | .error w => throw s!"case array {k}: {w}"
      let eqs := (m.getObjValD "equations").getArr?.toOption.getD #[]
      for e in eqs do
        if let .ok lhs := e.getObjValAs? String "lhs" then
          let rhs := e.getObjValD "rhs"
          if (rhs.getObjValAs? String "op").toOption == some "const" then
            if let .ok c := (rhs.getObjVal? "value").bind constOf then
              if let .ok val := constVal (α := Float) c then env := (lhs, val) :: env
      -- every lhs ~ apply_operator(...) equation, and every array
      -- equation lhs ~ faq(...) that maps such a template (or any expression
      -- the evaluator covers) over whole index sets; each result is bound for
      -- the equations after it
      let sets := match doc.getObjVal? "index_sets" with
        | .ok j => j
        | .error _ => m.getObjValD "index_sets"
      -- A ragged set resolves its length only after its parent is bound.
      env := (← liftExcept (raggedSetBindings sets)) ++ env
      -- Every interval set's declared size, for the `{"from": set}` ranges.
      if let .ok so := sets.getObj? then
        for (name, sj) in so.toArray.toList do
          if (sj.getObjValAs? String "kind").toOption == some "interval" then
            if let .ok n := sj.getObjValAs? Nat "size" then
              env := (setKey name, .num (Float.ofNat n)) :: env
      -- equations are evaluated in document order, in passes until a pass
      -- evaluates no more of them than the one before: a document may define a
      -- variable after the equations that read it
      let mut out : Array Json := #[]
      -- the sizes of the derived sets materialised so far
      let mut derived : List (String × Nat) := []
      let mut prevOk := 0
      for _pass in List.range (eqs.size + 1) do
        out := #[]
        for e in eqs do
          let rhs := e.getObjValD "rhs"
          let op := (rhs.getObjValAs? String "op").toOption
          -- `x` or `index(x, i, ...)` (an array equation's element form)
          let lhsJ := e.getObjValD "lhs"
          let indexed := (lhsJ.getObjValAs? String "op").toOption == some "index"
          let some lhs := (match lhsJ with
            | .str s => some s
            | l => if indexed then
                match l.getObjValD "args" with
                | .arr a => (a[0]?.bind (·.getStr?.toOption))
                | _ => none
              else none) | continue
          if op == some "faq" && (rhs.getObjValAs? Bool "distinct").toOption == some true then
            let id := (rhs.getObjValAs? String "id").toOption.getD ""
            match materialize scope env (Json.mkObj vars.toArray.toList) sets rhs with
            | .error (.skip why) =>
              out := out.push (Json.mkObj [("name", lhs), ("set", id), ("skipped", why)])
            | .error (.error what) =>
              out := out.push (Json.mkObj [("name", lhs), ("set", id), ("error", what)])
            | .error (.missing name) =>
              out := out.push (Json.mkObj [("name", lhs), ("set", id), ("error", s!"unbound: {name}")])
            | .ok keys =>
              out := out.push (Json.mkObj [("name", lhs), ("set", id),
                ("members", toJson (keys.map floatJson)),
                ("extent", toJson keys.length)])
              -- every index set this node produces gets its size, and its
              -- `member_factor` the ascending keys
              if let .ok so := sets.getObj? then
                for (name, sj) in so.toArray.toList do
                  if (sj.getObjValAs? String "from_faq").toOption == some id then
                    env := (setKey name, .num (Float.ofNat keys.length)) :: env
                    derived := (name, keys.length) :: derived
                    if let .ok mf := sj.getObjValAs? String "member_factor" then
                      env := (mf, .arr1 keys) :: env
          else if indexed && op != some "faq" then
            continue
          else if op == some "apply_operator" || op == some "apply_expression_template" then
            let name ← liftExcept (rhs.getObjValAs? String "name")
            let some t := tpls.lookup name | throw s!"{lhs}: template {name} is not imported"
            let bs ← liftExcept ((← liftExcept (rhs.getObjVal? "bindings")).getObj?)
            let σ ← liftExcept (bs.toArray.toList.mapM (fun (k, v) => do return (k, ← astOf v)))
            match evalApplyIn scope 64 t σ env with
            | .ok (.num x) =>
              out := out.push ((floatJson x).mergeObj (Json.mkObj [("name", lhs)]))
              env := (lhs, .num x) :: env
            | .ok (.inf neg) =>
              let x : Float := if neg then -(1.0 / 0.0) else 1.0 / 0.0
              out := out.push ((floatJson x).mergeObj (Json.mkObj [("name", lhs)]))
            | .ok _ => out := out.push (Json.mkObj [("name", lhs), ("error", "not a scalar")])
            | .error err =>
              out := out.push (Json.mkObj [("name", lhs), ("error", errorString err)])
          else if op == some "faq" && !indexed &&
              ((rhs.getObjValD "output_idx").getArr?.toOption.any Array.isEmpty) &&
              (rhs.getObjValAs? String "semiring").toOption == some "bool_and_or" then
            match astOf rhs >>= fun body => evalAt scope env body [] [] with
            | .error why => out := out.push (Json.mkObj [("name", lhs), ("skipped", why)])
            | .ok x =>
              out := out.push ((floatJson x).mergeObj (Json.mkObj [("name", lhs)]))
              env := (lhs, .num x) :: env
          else if op == some "faq" && (rhs.getObjVal? "output_idx").toOption.isSome then
            match mapFaq sets derived rhs with
            | .error why => out := out.push (Json.mkObj [("name", lhs), ("skipped", why)])
            | .ok (syms, names, sizes, cell) =>
              match astOf cell with
              | .error why => out := out.push (Json.mkObj [("name", lhs), ("skipped", why)])
              | .ok body =>
                let ts := tuples sizes
                match ts.mapM (evalAt scope env body syms) with
                | .error why => out := out.push (Json.mkObj [("name", lhs), ("skipped", why)])
                | .ok vals =>
                  for (t, x) in ts.zip vals do
                    let coords := Json.mkObj ((names.zip t).map (fun (n, k) => (n, toJson k)))
                    out := out.push ((floatJson x).mergeObj
                      (Json.mkObj [("name", lhs), ("coords", coords)]))
                  if let some v := shapeVal sizes vals then env := (lhs, v) :: env
        let ok := (out.filter (fun r => (r.getObjVal? "skipped").toOption.isNone &&
          (r.getObjVal? "error").toOption.isNone)).size
        if ok == prevOk then break
        prevOk := ok
      return Json.mkObj [("results", Json.arr out)]
    match ← run.run with
    | .ok j => IO.println j.compress; return 0
    | .error e => IO.eprintln s!"esm-lean templates: {e}"; return 2
  | _ => IO.eprintln "usage: esm-lean templates <document.esm> [model]"; return 2

end Adapter.Templates
