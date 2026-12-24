import Esm.Expr.Recurrence.Affine

/-!
# Which self-references are recurrences (esm-spec §4.3.1.1, §4.3.1.2)

`analyse` takes a model's observed definitions and decides, from the equations
alone:

* which self-edges and which cycles of the dependency graph (§4.9.6) belong to a
  recurrence **candidate**. A cycle that does not is `observed_cycle`. The gate is
  candidacy and not the verdict of the checks below (CONFORMANCE_SPEC §5.19.5);
* whether each candidate is well founded: every causal read is strictly earlier
  along one axis, by the coefficient walk and the *Admitted lag* table. Otherwise
  it gives the code of the *Rejections* tables.

A single recurrence is a group of one member, so there is one check for both.

`Refusal.outsideModel` is not a verdict on the document. It marks two things the
model does not evaluate: a `join` on a recurrence definition, and a frame range
off the recurrence axis that is not `1 … n` in steps of one. On the recurrence
axis such a range is not well founded (Q-161).
-/

namespace Esm.Expr.Recurrence

/-! ## Occurrences of names -/

/-- An `index(target, args…)` read of a name no enclosing `faq` binds. -/
structure Read where
  target : String
  args : List Ast
  /-- The bounds of the symbols bound between the cell and the read. -/
  scope : List (String × Bounds)
  /-- Every node between the cell and the read can be restricted to one cell:
  none is a `makearray`, `reshape`, `transpose` or `concat`. -/
  cellwise : Bool

inductive Occurrence where
  | read (r : Read)
  /-- The name itself, not through `index`. -/
  | bare (name : String)

def Occurrence.name : Occurrence → String
  | .read r => r.target
  | .bare name => name

/-- The bounds of each declared range, from integer literals and `extent`, the
sizes of the index sets known from the document. -/
def rangeBounds (extent : String → Option Nat) : Ranges → List (String × Bounds)
  | .nil => []
  | .cons k tuple rest =>
    let bounds : Bounds := match tuple with
      | [lo, hi] => do return (← literalInt lo, ← literalInt hi)
      | [lo, step, hi] => do
        let a ← literalInt lo
        let b ← literalInt hi
        if (← literalInt step) < 0 then return (b, a) else return (a, b)
      | _ => none
    (k, bounds) :: rangeBounds extent rest
  | .fromSet k set rest => (k, (extent set).map fun n => (1, (n : Int))) :: rangeBounds extent rest
  | .fromRagged k _ _ rest => (k, none) :: rangeBounds extent rest

/-- The symbols a `faq` binds, with their bounds. -/
def boundSymbols (extent : String → Option Nat) (out : List OutputIndex) (ranges : Ranges) :
    List (String × Bounds) :=
  rangeBounds extent ranges ++ (outputNames out).map (·, none)

def ShapeOp.cellwise : ShapeOp → Bool
  | .broadcast _ => true
  | _ => false

mutual

/-- The free names of an expression with how each is read, in document order.
A `faq`'s `args` list repeats the names its body reads and is not walked. -/
def occurrences (extent : String → Option Nat) (scope : List (String × Bounds)) (cellwise : Bool) :
    Ast → List Occurrence
  | .num _ _ | .const _ => []
  | .var name => if (scope.lookup name).isSome then [] else [.bare name]
  | .node op args =>
    match args with
    | .var name :: subscripts =>
      if op = "index" ∧ (scope.lookup name).isNone then
        .read ⟨name, subscripts, scope, cellwise⟩ :: occurrencesIn extent scope cellwise subscripts
      else occurrencesIn extent scope cellwise (.var name :: subscripts)
    | args => occurrencesIn extent scope cellwise args
  | .array op args => occurrencesIn extent scope (cellwise && ShapeOp.cellwise op) args
  | .faq out _ ranges body _ =>
    let scope := boundSymbols extent out ranges ++ scope
    occurrencesInRanges extent scope cellwise ranges ++ occurrences extent scope cellwise body
  | .faqWhere out _ ranges filter body _ | .faqJoin out _ ranges _ filter body _ =>
    let scope := boundSymbols extent out ranges ++ scope
    occurrencesInRanges extent scope cellwise ranges ++ occurrences extent scope cellwise filter ++
      occurrences extent scope cellwise body
  | .apply _ bindings => occurrencesInBinds extent scope cellwise bindings

def occurrencesIn (extent : String → Option Nat) (scope : List (String × Bounds)) (cellwise : Bool) :
    List Ast → List Occurrence
  | [] => []
  | a :: rest => occurrences extent scope cellwise a ++ occurrencesIn extent scope cellwise rest

def occurrencesInRanges (extent : String → Option Nat) (scope : List (String × Bounds))
    (cellwise : Bool) : Ranges → List Occurrence
  | .nil => []
  | .cons _ tuple rest =>
    occurrencesIn extent scope cellwise tuple ++ occurrencesInRanges extent scope cellwise rest
  | .fromSet _ _ rest | .fromRagged _ _ _ rest => occurrencesInRanges extent scope cellwise rest

def occurrencesInBinds (extent : String → Option Nat) (scope : List (String × Bounds))
    (cellwise : Bool) : Binds → List Occurrence
  | .nil => []
  | .cons _ value rest =>
    occurrences extent scope cellwise value ++ occurrencesInBinds extent scope cellwise rest

end

/-! ## The dependency graph and candidacy -/

/-- An observed unknown and its defining right-hand side. -/
structure Definition where
  name : String
  rank : Nat
  rhs : Ast

inductive Rejection where
  | notWellFounded
  | unsupportedForm
  | groupAxisMismatch
  deriving DecidableEq, Repr

def Rejection.code : Rejection → String
  | .notWellFounded => "recurrence_not_wellfounded"
  | .unsupportedForm => "recurrence_unsupported_form"
  | .groupAxisMismatch => "recurrence_group_axis_mismatch"

/-- Why a recurrence candidate is not evaluated, at the definition of `owner`.
There is no cycle among the reasons: once a candidate has been recognized, no
check of it can answer `observed_cycle`. -/
structure Refusal where
  owner : String
  /-- `none` when the model, and not the format, refuses it. -/
  rejection : Option Rejection
  detail : String

inductive Diagnosis where
  | observedCycle (cycle : List String)
  | refused (refusal : Refusal)

section Graph

variable (extent : String → Option Nat) (definitions : List Definition)

def reads (d : Definition) : List Occurrence := occurrences extent [] true d.rhs

/-- The other definitions a definition reads. -/
def dependencies (name : String) : List String :=
  match definitions.find? (·.name == name) with
  | none => []
  | some d => ((reads extent d).map Occurrence.name).eraseDups.filter fun target =>
      target != name && definitions.any (·.name == target)

/-- Everything a definition reads, directly or through others. -/
def reachable (name : String) : List String :=
  let step := fun seen : List String =>
    (seen ++ seen.flatMap (dependencies extent definitions)).eraseDups
  step^[definitions.length] (dependencies extent definitions name)

/-- The strongly connected component of a definition, in equation order. -/
def component (d : Definition) : List Definition :=
  definitions.filter fun e => e.name == d.name ||
    (reachable extent definitions d.name).contains e.name &&
      (reachable extent definitions e.name).contains d.name

def selfEdge (d : Definition) : Bool := (reads extent d).any (·.name == d.name)

/-- §4.3.1.1: an array-shaped unknown with an `index` read of itself. -/
def selfCandidate (d : Definition) : Bool :=
  d.rank != 0 && (reads extent d).any fun
    | .read r => r.target == d.name
    | .bare _ => false

def isBareName : Ast → Bool
  | .var _ => true
  | _ => false

/-- §4.3.1.2: every member is array-shaped, every edge between two members is
carried by an `index` read, and some `index` read of a member can be offset. A
member's read of itself counts for the last condition (Q-162). -/
def groupCandidate (members : List Definition) : Bool :=
  let names := members.map (·.name)
  let internal := fun (d : Definition) => (reads extent d).filter fun o =>
    o.name != d.name && names.contains o.name
  let indexed := fun (d : Definition) (name : String) => (internal d).any fun
    | .read r => r.target == name
    | .bare _ => false
  members.all (fun d => d.rank != 0 && (internal d).all fun o => indexed d o.name) &&
    members.any fun d => (reads extent d).any fun
      | .read r => names.contains r.target && !r.args.all isBareName
      | .bare _ => false

/-- A cycle through `d` that stays when the edges of recurrence candidates are
dropped (§4.9.6): a self-edge of a definition that is no candidate, or a
component that is no group candidate. -/
def closesCycle (d : Definition) : Bool :=
  selfEdge extent d && !selfCandidate extent d ||
    1 < (component extent definitions d).length &&
      !groupCandidate extent (component extent definitions d)

end Graph

/-! ## The cell frame -/

inductive Axis where
  /-- A unit-step ascending interval. -/
  | interval (lo hi : Int)
  | stepped (lo step hi : Int)
  /-- A ragged or derived index set. -/
  | dataDependent
  /-- Bounds that are not integer literals. -/
  | unresolved
  /-- An output index with no declared range. -/
  | undeclared
  deriving DecidableEq, Repr

def Axis.ofRanges (extent : String → Option Nat) (symbol : String) : Ranges → Axis
  | .nil => .undeclared
  | .cons k tuple rest =>
    if k = symbol then
      match tuple.map literalInt with
      | [some lo, some hi] => .interval lo hi
      | [some lo, some step, some hi] =>
        if step = 1 then .interval lo hi else .stepped lo step hi
      | _ => .unresolved
    else ofRanges extent symbol rest
  | .fromSet k set rest =>
    if k = symbol then
      match extent set with | some n => .interval 1 n | none => .dataDependent
    else ofRanges extent symbol rest
  | .fromRagged k _ _ rest => if k = symbol then .dataDependent else ofRanges extent symbol rest

structure Frame where
  symbols : List String
  axes : List Axis
  deriving DecidableEq

/-- A defining `faq`: its frame, the bounds of every symbol it binds, and what is
evaluated at one cell. -/
structure Cell where
  frame : Frame
  scope : List (String × Bounds)
  occurrences : List Occurrence

def refuse {β : Type} (d : Definition) (rejection : Option Rejection) (detail : String) :
    Except Refusal β := .error ⟨d.name, rejection, detail⟩

def cellOf (extent : String → Option Nat) (d : Definition) : Except Refusal Cell := do
  let build := fun (out : List OutputIndex) (ranges : Ranges) (parts : List Ast) => do
    let symbols := outputNames out
    unless symbols.length = out.length ∧ out.length = d.rank ∧ symbols.Nodup do
      refuse d (some .unsupportedForm) "the right-hand side is not a faq over the variable's frame"
    return {
      frame := ⟨symbols, symbols.map fun k => Axis.ofRanges extent k ranges⟩
      scope := rangeBounds extent ranges
      occurrences := occurrencesInRanges extent [] true ranges ++ occurrencesIn extent [] true parts }
  match d.rhs with
  | .faq out _ ranges body _ => build out ranges [body]
  | .faqWhere out _ ranges filter body _ => build out ranges [filter, body]
  | .faqJoin _ _ _ _ _ _ _ => refuse d none "recurrence with a join"
  | _ => refuse d (some .unsupportedForm) "the right-hand side is not a faq"

/-! ## Well-foundedness -/

/-- An admitted causal read: strictly earlier on one axis or not provably so, or
(for a peer) the cell being written. -/
structure Admitted where
  target : String
  /-- The recurrence axis with the lag along it; `none` at the same cell. -/
  lag : Option (Nat × Lag)

def Lag.isSame : Lag → Bool
  | .same => true
  | _ => false

/-- The lag along each axis of the frame, `none` where the index argument is not
affine in the axis's own symbol with coefficient 1. A symbol an inner `faq`
binds again is not the frame's. -/
def readLags (cell : Cell) (r : Read) : List (Option Lag) :=
  (cell.frame.symbols.zip r.args).map fun (symbol, arg) =>
    if (r.scope.lookup symbol).isSome then none
    else do
      Lag.ofAffine (← indexAffine symbol (fun s => ((r.scope ++ cell.scope).lookup s).join) arg)

/-- The *Admitted lag* table over every axis of one causal read. -/
def admitRead (d : Definition) (cell : Cell) (r : Read) : Except Refusal Admitted := do
  let reject := fun {β : Type} (why : String) =>
    (refuse d (some .notWellFounded) s!"index({r.target}, …) {why}" : Except Refusal β)
  unless r.cellwise do
    refuse d (some .unsupportedForm) s!"index({r.target}, …) is inside a whole-array operator"
  unless r.args.length = cell.frame.symbols.length do
    reject "does not give one index per axis of the frame"
  let lags ← (readLags cell r).mapM fun
    | some lag => pure lag
    | none => reject "has an index that does not carry its frame symbol with coefficient 1"
  if lags.any (· == .later) then reject "is at the same cell or a later one"
  match lags.zipIdx.filter (fun (lag, _) => !lag.isSame) with
  | [] =>
    if r.target = d.name then reject "is the cell being defined"
    -- A lag of exactly 0 on every axis is the cell being written (Q-163).
    return ⟨r.target, none⟩
  | [(lag, axis)] =>
    if r.target ≠ d.name then
      if let .unproven _ := lag then reject "reads another member at a position not provably earlier"
    return ⟨r.target, some (axis, lag)⟩
  | _ => reject "is offset on more than one axis"

/-- One member of a group, with every read of a member admitted. -/
structure Member where
  definition : Definition
  frame : Frame
  admitted : List Admitted
  /-- `none` for a member that reads its peers at the written cell only. -/
  axis : Option Nat

/-- What the format asks of the frame's ranges: every one is declared and known
before the sweep, and the recurrence axis is a unit-step interval from 1 (Q-161). -/
def checkRanges (d : Definition) (axes : List Axis) (axis : Option Nat) : Except Refusal Unit := do
  if axes.contains .undeclared then
    refuse d (some .notWellFounded) "an output index has no declared range"
  if let some position := axis then
    match axes[position]? with
    | some (.interval lo _) =>
      if lo ≠ 1 then refuse d (some .notWellFounded) "the recurrence axis does not start at 1"
    | some (.stepped ..) =>
      refuse d (some .notWellFounded) "the recurrence axis is not a unit-step ascending interval"
    | some .dataDependent => refuse d (some .notWellFounded) "the recurrence axis is ragged or derived"
    | _ => refuse d (some .unsupportedForm) "the recurrence axis is not statically resolvable"
  if axes.any fun a => a == .dataDependent || a == .unresolved then
    refuse d (some .unsupportedForm) "an output range is not statically resolvable"

def checkMember (extent : String → Option Nat) (names : List String) (d : Definition) :
    Except Refusal Member := do
  let cell ← cellOf extent d
  let isFree := fun name => (cell.scope.lookup name).isNone && !cell.frame.symbols.contains name
  let causal := cell.occurrences.filter fun o => names.contains o.name && isFree o.name
  let admitted ← causal.mapM fun
    | .bare name => refuse d (some .notWellFounded) s!"{name} is read whole while it is being swept"
    | .read r => admitRead d cell r
  let axes := admitted.filterMap fun a => a.lag.map Prod.fst
  let axis := axes.head?
  unless axes.all (some · == axis) do
    refuse d (some .notWellFounded) "two causal reads disagree on the recurrence axis"
  checkRanges d cell.frame.axes axis
  return ⟨d, cell.frame, admitted, axis⟩

private theorem checkRanges_ok {d : Definition} {axes : List Axis} {axis : Option Nat}
    (ok : checkRanges d axes axis = .ok ()) :
    .undeclared ∉ axes ∧
      ∀ position, axis = some position → ∃ hi, axes[position]? = some (.interval 1 hi) := by
  unfold checkRanges at ok
  by_cases missing : axes.contains .undeclared = true
  · rw [ite_eq_left missing] at ok; cases ok
  · refine ⟨by simpa using missing, ?_⟩
    rintro position rfl
    simp only [missing, bind, Except.bind, pure, Except.pure] at ok
    cases at_ : axes[position]? with
    | none => simp [at_, refuse] at ok
    | some range =>
      cases range with
      | interval lo hi =>
        by_cases one : lo = 1
        · exact ⟨hi, by rw [one]⟩
        · simp [at_, one, refuse] at ok
      | _ => simp [at_, refuse] at ok

/-- A member that passes its checks has a declared range for every output index,
and one that folds along an axis has a unit-step range from 1 on it. -/
theorem checkMember_ranges {extent : String → Option Nat} {names : List String} {d : Definition}
    {m : Member} (ok : checkMember extent names d = .ok m) :
    .undeclared ∉ m.frame.axes ∧
      ∀ position, m.axis = some position → ∃ hi, m.frame.axes[position]? = some (.interval 1 hi) := by
  simp only [checkMember, bind, Except.bind] at ok
  repeat' split at ok
  all_goals first
    | cases ok; done
    | (cases ok; exact checkRanges_ok (by assumption))

/-! ## Groups -/

/-- The members another member reads at the cell being written. -/
def Member.sameCell (m : Member) : List String :=
  (m.admitted.filter (·.lag.isNone)).map (·.target)

/-- Members ordered so that one another reads at the written cell comes first,
ties in equation order. `none` when those reads close a cycle. -/
def withinCellOrder : Nat → List Member → Option (List Member)
  | _, [] => some []
  | 0, _ :: _ => none
  | fuel + 1, members => do
    let waiting := members.map (·.definition.name)
    let next ← members.find? fun m => !m.sameCell.any waiting.contains
    let rest ← withinCellOrder fuel (members.filter (·.definition.name != next.definition.name))
    return next :: rest

/-- The first member, in equation order, on a cycle of same-cell reads. -/
def onSameCellCycle (members : List Member) : Option Member :=
  let successors := fun name => (members.filter (·.definition.name == name)).flatMap (·.sameCell)
  members.find? fun m =>
    let step := fun seen : List String => (seen ++ seen.flatMap successors).eraseDups
    (step^[members.length] m.sameCell).contains m.definition.name

/-- A well-founded recurrence: its members in within-cell order, the extents of
the shared frame and the axis it folds along. -/
structure Plan where
  members : List Member
  extents : List Nat
  axis : Nat

def checkGroup (extent : String → Option Nat) (definitions : List Definition) :
    Except Refusal (Option Plan) := do
  let members ← definitions.mapM (checkMember extent (definitions.map (·.name)))
  let some first := members.head? | return none
  let some leader := members.find? (·.axis.isSome) |
    refuse first.definition (some .notWellFounded) "the members read each other at one cell only"
  for m in members do
    unless m.frame = leader.frame && (m.axis.isNone || m.axis == leader.axis) do
      refuse m.definition (some .groupAxisMismatch)
        s!"its frame or recurrence axis differs from {leader.definition.name}'s"
  let some ordered := withinCellOrder members.length members |
    refuse ((onSameCellCycle members).getD first).definition (some .notWellFounded)
      "the members read each other in a cycle at one cell"
  unless leader.frame.axes.all (fun | .interval lo _ => lo == 1 | _ => false) do
    refuse leader.definition none "recurrence with a frame range off its axis that is not 1 … n"
  return some {
    members := ordered
    extents := leader.frame.axes.map fun
      | .interval _ hi => hi.toNat
      | _ => 0
    axis := leader.axis.getD 0 }

/-! ## A whole model -/

/-- The checked recurrence whose first equation defines `d`, if there is one. -/
def planOf (extent : String → Option Nat) (definitions : List Definition) (d : Definition) :
    Except Diagnosis (Option Plan) :=
  let group := component extent definitions d
  let isLeader := (group.head?.map (·.name)) == some d.name
  if isLeader && (1 < group.length || selfCandidate extent d) then
    (checkGroup extent group).mapError .refused
  else return none

/-- Every recurrence of a model, in equation order, or the first defect. A cycle
that no candidate owns comes before the candidates' own checks. -/
def analyse (extent : String → Option Nat) (definitions : List Definition) :
    Except Diagnosis (List Plan) := do
  if let some d := definitions.find? (closesCycle extent definitions) then
    throw (.observedCycle ((component extent definitions d).map (·.name)))
  return (← definitions.mapM (planOf extent definitions)).filterMap id

private theorem mapM_error {β γ ε : Type} {f : β → Except ε γ} {error : ε} : ∀ {items : List β},
    items.mapM f = .error error → ∃ x ∈ items, f x = .error error
  | [], h => by cases h
  | x :: rest, h => by
    rw [List.mapM_cons] at h
    cases hx : f x with
    | error e => rw [hx] at h; cases h; exact ⟨x, by simp, hx⟩
    | ok y =>
      cases tail : rest.mapM f with
      | error e =>
        rw [hx, tail] at h
        cases h
        obtain ⟨z, member, hz⟩ := mapM_error tail
        exact ⟨z, by simp [member], hz⟩
      | ok ys => rw [hx, tail] at h; cases h

/-- The `observed_cycle` diagnosis is given exactly when some cycle has no
candidate to own it. No defect of a candidate can produce it or hide it. -/
theorem analyse_observedCycle_iff (extent : String → Option Nat) (definitions : List Definition) :
    (∃ cycle, analyse extent definitions = .error (.observedCycle cycle)) ↔
      ∃ d ∈ definitions, closesCycle extent definitions d = true := by
  unfold analyse
  cases found : definitions.find? (closesCycle extent definitions) with
  | some d =>
    exact ⟨fun _ => ⟨d, List.mem_of_find?_eq_some found, List.find?_some found⟩, fun _ => ⟨_, rfl⟩⟩
  | none =>
    have none := List.find?_eq_none.mp found
    constructor
    · rintro ⟨cycle, h⟩
      cases plans : definitions.mapM (planOf extent definitions) with
      | ok _ => rw [plans] at h; cases h
      | error e =>
        rw [plans] at h
        cases h
        obtain ⟨d, _, failed⟩ := mapM_error plans
        unfold planOf at failed
        simp only at failed
        split at failed
        · cases checked : checkGroup extent (component extent definitions d) with
          | ok _ => rw [checked] at failed; cases failed
          | error _ => rw [checked] at failed; cases failed
        · cases failed
    · rintro ⟨d, member, closes⟩
      exact absurd closes (none d member)

/-! ## Build inspection -/

/-- The derived maximum lag of one member: the largest upper bound over its own
self-reads that have one, and whether every one was proved strictly earlier. -/
def Member.lagReport (m : Member) : Int × Bool :=
  let lags := (m.admitted.filter (·.target == m.definition.name)).filterMap (·.lag.map Prod.snd)
  let bounds := lags.filterMap fun
    | .earlier n => some n
    | .unproven n => n
    | _ => none
  (bounds.foldl max 0, lags.all fun | .earlier _ => true | _ => false)

end Esm.Expr.Recurrence
