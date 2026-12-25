import Esm.Document.Json

/-! A reference-preserving component expression fixpoint (esm-spec §9.6.3).
The caller supplies the effective declaration sequence and the eligibility
judgment. Definition instances run separately, with their call's rewrite depth
as the starting depth. -/

namespace Esm.Rewrite

open Esm.Document (Json)

/-- Object keys and zero-based array indices, from the expression root. -/
abbrev Path := List String

structure Capture where
  value : Json
  /-- The path of a captured operand within the matched node, when it has one. -/
  source : Option Path := none
  deriving Repr

abbrev Bindings := List (String × Capture)

structure Rule where
  name : String
  params : List String
  body : Json
  pattern : Option Json := none
  defines : Option String := none
  referenceOnly : Bool := false
  constraints : Option Json := none
  priority : Int := 0
  /-- How many `{ref}` mounts lie between the component that owns the definition
  and the site. A mounted component's own rules fire in its own file, before
  those of the component that mounts it (§4.7). -/
  mounts : Nat := 0
  /-- How many subsystem levels outward from the site its owner is. -/
  distance : Nat := 0
  deriving Repr

/-- Eligibility includes structural matching, call arity and `where`. The
first argument names loop symbols currently shadowing component declarations. -/
abbrev MatchRule := (shadowed : List String) → Rule → Json → Option Bindings

structure Origin where
  path : Path
  depth : Nat
  deriving DecidableEq, Repr

structure Nontermination where
  path : String
  rule : String
  depth : Nat
  deriving Repr

def Nontermination.code (_ : Nontermination) : String := "rewrite_rule_nonterminating"

structure RewriteResult where
  tree : Json
  /-- Paths of references produced by rewriting. Authored references need no entry. -/
  origins : List Origin
  productivePasses : Nat
  deriving Repr

def field? {α : Type} (fields : List (String × α)) (key : String) : Option α :=
  (fields.find? (fun entry => entry.1 == key)).map Prod.snd

private def asString : Json → Option String
  | .str value => some value
  | _ => none

private def operator? : Json → Option String
  | .obj fields => (field? fields "op").bind asString
  | _ => none

private def isReference (op : String) : Bool :=
  op == "apply_operator" || op == "apply_expression_template"

/-- Loop symbols bound at a node. Their declarations shadow free variables
while walking the node's children (§4.3.1). A `ranges` key is no substitution
site (§9.6.1), so one spelled as a parameter of the enclosing definition body
(`params`) does not bind that parameter. -/
def loopNames (fields : List (String × Json)) (params : List String := []) : List String :=
  let outputs := match field? fields "output_idx" with
    | some (.arr names) => names.filterMap asString
    | _ => []
  let ranges := match field? fields "ranges" with
    | some (.obj entries) => (entries.map Prod.fst).filter (!params.contains ·)
    | _ => []
  let integral := if operator? (.obj fields) == some "integral" then
      ((field? fields "var").bind asString).toList
    else []
  outputs ++ ranges ++ integral

/-- The selection order of §9.6.3 constraint 2: fewer mounts, then higher
priority, then the nearer owner, then a definition carrying a `where`. Equal
candidates keep the earlier declaration. -/
def outranks (candidate incumbent : Rule) : Bool :=
  decide (candidate.mounts < incumbent.mounts ∨ candidate.mounts = incumbent.mounts ∧
    (candidate.priority > incumbent.priority ∨ candidate.priority = incumbent.priority ∧
      (candidate.distance < incumbent.distance ∨ candidate.distance = incumbent.distance ∧
        (candidate.constraints.isSome = true ∧ incumbent.constraints.isSome = false))))

private def consider (matcher : MatchRule) (shadowed : List String) (term : Json)
    (best : Option (Rule × Bindings)) (candidate : Rule) : Option (Rule × Bindings) :=
  match matcher shadowed candidate term with
  | none => best
  | some bindings =>
    match best with
    | none => some (candidate, bindings)
    | some (incumbent, _) => if outranks candidate incumbent then some (candidate, bindings) else best

def select (rules : List Rule) (matcher : MatchRule) (shadowed : List String) (term : Json) :
    Option (Rule × Bindings) :=
  rules.foldl (consider matcher shadowed term) none

/-- A prefix of ineligible rules cannot affect which later rule is selected. -/
theorem select_ignores_ineligible (matcher : MatchRule) (shadowed : List String) (term : Json)
    (earlier candidates : List Rule) (ineligible : ∀ rule ∈ earlier, matcher shadowed rule term = none) :
    select (earlier ++ candidates) matcher shadowed term = select candidates matcher shadowed term := by
  induction earlier with
  | nil => rfl
  | cons rule rest ih =>
    simp only [List.cons_append, select, List.foldl_cons, consider, ineligible rule (by simp)]
    exact ih (fun entry member => ineligible entry (List.mem_cons_of_mem _ member))

/-- Eligible rules of one owner with the same priority and the same presence of a
`where` keep declaration order. -/
theorem select_declaration_tie_same_owner (matcher : MatchRule) (shadowed : List String) (term : Json)
    (first second : Rule) (firstCapture secondCapture : Bindings)
    (firstMatches : matcher shadowed first term = some firstCapture)
    (secondMatches : matcher shadowed second term = some secondCapture)
    (mounts : first.mounts = second.mounts) (distance : first.distance = second.distance)
    (priority : first.priority = second.priority) (scope : first.constraints.isSome = second.constraints.isSome) :
    select [first, second] matcher shadowed term = some (first, firstCapture) := by
  have notBetter : outranks second first = false := by
    simp only [outranks, mounts, distance, priority, scope]
    cases second.constraints <;> simp
  simp [select, consider, firstMatches, secondMatches, notBetter]

/-- A rule that outranks every other eligible one is selected wherever it stands
in the declaration sequence. -/
theorem select_of_outranks (matcher : MatchRule) (shadowed : List String) (term : Json)
    (winner other : Rule) (winnerCapture otherCapture : Bindings)
    (winnerMatches : matcher shadowed winner term = some winnerCapture)
    (otherMatches : matcher shadowed other term = some otherCapture)
    (better : outranks winner other = true) (notWorse : outranks other winner = false) :
    select [winner, other] matcher shadowed term = some (winner, winnerCapture) ∧
      select [other, winner] matcher shadowed term = some (winner, winnerCapture) := by
  simp [select, consider, winnerMatches, otherMatches, better, notWorse]

/-- At equal priority the definition whose owner is nearer to the site wins,
whichever is declared first and whichever carries a `where`. -/
theorem select_nearest_owner (matcher : MatchRule) (shadowed : List String) (term : Json)
    (near far : Rule) (nearCapture farCapture : Bindings)
    (nearMatches : matcher shadowed near term = some nearCapture)
    (farMatches : matcher shadowed far term = some farCapture)
    (mounts : near.mounts = far.mounts) (priority : near.priority = far.priority)
    (nearer : near.distance < far.distance) :
    select [near, far] matcher shadowed term = some (near, nearCapture) ∧
      select [far, near] matcher shadowed term = some (near, nearCapture) := by
  refine select_of_outranks matcher shadowed term near far _ _ nearMatches farMatches ?_ ?_ <;>
    simp only [outranks, decide_eq_true_eq, decide_eq_false_iff_not] <;> omega

/-- The higher priority wins at any distance: an enclosing component's
definition can override a subsystem's own. -/
theorem select_higher_priority (matcher : MatchRule) (shadowed : List String) (term : Json)
    (high low : Rule) (highCapture lowCapture : Bindings)
    (highMatches : matcher shadowed high term = some highCapture)
    (lowMatches : matcher shadowed low term = some lowCapture)
    (mounts : high.mounts = low.mounts) (higher : high.priority > low.priority) :
    select [high, low] matcher shadowed term = some (high, highCapture) ∧
      select [low, high] matcher shadowed term = some (high, highCapture) := by
  refine select_of_outranks matcher shadowed term high low _ _ highMatches lowMatches ?_ ?_ <;>
    simp only [outranks, decide_eq_true_eq, decide_eq_false_iff_not] <;> omega

/-- `outranks` is a strict weak order: what does not beat `b` does not beat what
`b` does not beat. -/
private theorem not_outranks_trans (a b c : Rule) (ab : outranks a b = false) (bc : outranks b c = false) :
    outranks a c = false := by
  simp only [outranks, decide_eq_false_iff_not] at *
  cases ha : a.constraints.isSome <;> cases hb : b.constraints.isSome <;>
    cases hc : c.constraints.isSome <;> simp only [ha, hb, hc] at ab bc ⊢ <;> simp at ab bc ⊢ <;> omega

private theorem outranks_chain (a b c : Rule) (ab : outranks a b = true) (ac : outranks a c = false) :
    outranks b c = false := by
  refine not_outranks_trans b a c ?_ ac
  simp only [outranks, decide_eq_true_eq, decide_eq_false_iff_not] at *
  cases ha : a.constraints.isSome <;> cases hb : b.constraints.isSome <;>
    simp only [ha, hb] at ab ⊢ <;> simp at ab ⊢ <;> omega

private theorem fold_unbeaten (matcher : MatchRule) (shadowed : List String) (term : Json)
    (rules : List Rule) (best : Option (Rule × Bindings)) (winner : Rule) (capture : Bindings)
    (selected : rules.foldl (consider matcher shadowed term) best = some (winner, capture)) :
    (∀ incumbent bindings, best = some (incumbent, bindings) → outranks incumbent winner = false) ∧
      ∀ rule ∈ rules, matcher shadowed rule term ≠ none → outranks rule winner = false := by
  have irrefl (rule : Rule) : outranks rule rule = false := by
    simp only [outranks]
    cases rule.constraints <;> simp
  induction rules generalizing best with
  | nil =>
    simp only [List.foldl_nil] at selected
    subst selected
    refine ⟨fun incumbent bindings same => ?_, by simp⟩
    cases same
    exact irrefl _
  | cons rule rest ih =>
    simp only [List.foldl_cons] at selected
    have later := ih _ selected
    cases matched : matcher shadowed rule term with
    | none =>
      simp only [consider, matched] at later
      refine ⟨later.1, fun entry member eligible => ?_⟩
      rcases List.mem_cons.mp member with same | member
      · subst same
        exact absurd matched eligible
      · exact later.2 entry member eligible
    | some captured =>
      cases best with
      | none =>
        simp only [consider, matched] at later
        refine ⟨by simp, fun entry member eligible => ?_⟩
        rcases List.mem_cons.mp member with same | member
        · subst same
          exact later.1 _ _ rfl
        · exact later.2 entry member eligible
      | some incumbent =>
        obtain ⟨incumbent, bindings⟩ := incumbent
        cases better : outranks rule incumbent with
        | true =>
          simp only [consider, matched, better, ite_true] at later
          have ruleLoses := later.1 _ _ rfl
          refine ⟨fun entry captures same => ?_, fun entry member eligible => ?_⟩
          · cases same
            exact outranks_chain _ _ _ better ruleLoses
          · rcases List.mem_cons.mp member with same | member
            · subst same
              exact ruleLoses
            · exact later.2 entry member eligible
        | false =>
          simp only [consider, matched, better] at later
          have incumbentLoses := later.1 _ _ rfl
          refine ⟨fun entry captures same => ?_, fun entry member eligible => ?_⟩
          · cases same
            exact incumbentLoses
          · rcases List.mem_cons.mp member with same | member
            · subst same
              exact not_outranks_trans _ _ _ better incumbentLoses
            · exact later.2 entry member eligible

/-- No eligible rule outranks the selected one, in any declaration sequence. -/
theorem select_unbeaten (matcher : MatchRule) (shadowed : List String) (term : Json)
    (rules : List Rule) (winner : Rule) (capture : Bindings)
    (selected : select rules matcher shadowed term = some (winner, capture)) :
    ∀ rule ∈ rules, matcher shadowed rule term ≠ none → outranks rule winner = false :=
  (fold_unbeaten matcher shadowed term rules none winner capture selected).2

private def pointer (path : Path) : String :=
  String.join (path.map fun part => "/" ++ ((part.replace "~" "~0").replace "/" "~1"))

private def atOrBelow (path : Path) (origins : List Origin) : List Origin :=
  origins.filter fun origin => path.isPrefixOf origin.path

private def movedOrigins (origins : List Origin) (matchedPath destination : Path) (capture : Capture) : List Origin :=
  match capture.source with
  | none => []
  | some localPath =>
    let source := matchedPath ++ localPath
    (atOrBelow source origins).map fun origin => { origin with path := destination ++ origin.path.drop source.length }

structure Firing where
  path : Path
  rule : String
  deriving DecidableEq, Repr

structure PassResult where
  tree : Json
  origins : List Origin
  last : Option Firing := none
  deriving Repr

private def unchanged (origins : List Origin) (path : Path) (tree : Json) : PassResult :=
  ⟨tree, atOrBelow path origins, none⟩

private def lastFiring (children : List PassResult) : Option Firing :=
  children.reverse.findSome? fun child => child.last

private def replace (origins : List Origin) (depth : Nat) (path : Path) (rule : Rule)
    (captured : Bindings) : PassResult :=
  let last := some ⟨path, rule.name⟩
  match rule.body with
  | .num _ | .bool _ => ⟨rule.body, [], last⟩
  | .str name =>
    let capture := if rule.params.contains name then field? captured name else none
    match capture with
    | none => ⟨rule.body, [], last⟩
    | some arg =>
      let inherited := movedOrigins origins path path arg
      let inherited := if ((operator? arg.value).any isReference) then
        ⟨path, depth⟩ :: inherited.filter (fun origin => origin.path != path)
      else inherited
      ⟨arg.value, inherited, last⟩
  | _ =>
    let binds : Bindings := rule.params.map fun param =>
      (param, (field? captured param).getD ⟨.str param, none⟩)
    let written := Json.obj [("op", .str "apply_operator"), ("args", .arr []),
      ("name", .str rule.name), ("bindings", .obj (binds.map fun (k, capture) => (k, capture.value)))]
    let nested := binds.flatMap fun (k, capture) => movedOrigins origins path (path ++ ["bindings", k]) capture
    ⟨written, ⟨path, depth⟩ :: nested, last⟩

private inductive Walk where
  | expression
  | bindings (params : List String)

private def expressionField (key : String) : Bool :=
  ["args", "expr", "filter", "key", "lower", "upper", "values"].contains key

private def referenceParams (rules : List Rule) (fields : List (String × Json)) : List String :=
  let named := (field? fields "name").bind asString
  match rules.find? (fun rule => named == some rule.name) with
  | some rule => rule.params
  | none => []

private def walk (rules : List Rule) (matcher : MatchRule) (params : List String) (origins : List Origin)
    (depth : Nat) (shadowed : List String) (mode : Walk) (path : Path) (term : Json) : PassResult :=
  match term with
  | .arr args =>
    let children := args.attach.zipIdx.map fun (arg, index) =>
      walk rules matcher params origins depth shadowed .expression (path ++ [toString index]) arg.val
    ⟨.arr (children.map PassResult.tree), children.flatMap PassResult.origins, lastFiring children⟩
  | .obj fields =>
    match mode with
    | .bindings order =>
      let ordered := fields.attach.mergeSort fun lhs rhs => order.idxOf lhs.val.1 ≤ order.idxOf rhs.val.1
      let rewritten := ordered.map fun entry =>
        (entry.val.1, walk rules matcher params origins depth shadowed .expression (path ++ [entry.val.1]) entry.val.2)
      let values := fields.map fun (key, value) => (key, ((field? rewritten key).map PassResult.tree).getD value)
      let children := rewritten.map Prod.snd
      ⟨.obj values, children.flatMap PassResult.origins, lastFiring children⟩
    | .expression =>
      let op := operator? term
      let reference := op.any isReference
      let eligible := if reference || op.isNone then none else select rules matcher shadowed term
      match eligible with
      | some (winner, captured) => replace origins depth path winner captured
      | none =>
        let innerShadowed := loopNames fields params ++ shadowed
        let children := fields.attach.map fun entry =>
          let key := entry.val.1
          let value := entry.val.2
          let childPath := path ++ [key]
          let result := if reference then
            if key == "bindings" then
              walk rules matcher params origins depth innerShadowed (.bindings (referenceParams rules fields)) childPath value
            else unchanged origins childPath value
          else if expressionField key then
            walk rules matcher params origins depth innerShadowed .expression childPath value
          else unchanged origins childPath value
          (key, result)
        let prior := origins.filter fun origin => origin.path == path
        let visits := children.map Prod.snd
        ⟨.obj (children.map fun (key, result) => (key, result.tree)),
          prior ++ visits.flatMap PassResult.origins, lastFiring visits⟩
  | .str _ | .num _ | .bool _ =>
    match select rules matcher shadowed term with
    | some (winner, captured) => replace origins depth path winner captured
    | none => unchanged origins path term
  | .null | .math _ => unchanged origins path term
termination_by sizeOf term
decreasing_by
  all_goals
    first
      | have smaller := List.sizeOf_lt_of_mem arg.property
        simp_wf
        omega
      | have smaller := List.sizeOf_lt_of_mem entry.property
        have component : sizeOf entry.val.2 ≤ sizeOf entry.val := by
          cases entry.val
          simp_wf
        simp_wf
        omega

/-- Where a term stands: the parameters of the definition body it is, and the loop
symbols bound around it (§4.3). -/
structure Site where
  params : List String := []
  shadowed : List String := []

/-- One outermost-first pass. A firing seals its replacement until the next pass. -/
def rewritePass (rules : List Rule) (matcher : MatchRule) (site : Site) (origins : List Origin)
    (depth : Nat) (term : Json) : PassResult :=
  walk rules matcher site.params origins depth site.shadowed .expression [] term

def maxRewritePasses : Nat := 64

private def drive (rules : List Rule) (matcher : MatchRule) (site : Site) (start : Nat) :
    Nat → Nat → Json → List Origin → Except Nontermination RewriteResult
  | fuel, depth, current, origins =>
    let pass := rewritePass rules matcher site origins depth current
    match pass.last with
    | none => .ok ⟨current, origins, depth - start - 1⟩
    | some firing =>
      match fuel with
      | 0 => .error ⟨pointer firing.path, firing.rule, depth⟩
      | remaining + 1 => drive rules matcher site start remaining (depth + 1) pass.tree pass.origins

/-- Run enough passes to detect a fixpoint within the allowed depth. A
nonproductive probe at depth 65 is permitted; a firing there is rejected. -/
def rewriteTrackedAt (site : Site) (rules : List Rule) (matcher : MatchRule) (tree : Json)
    (initialDepth : Nat := 0) : Except Nontermination RewriteResult :=
  drive rules matcher site initialDepth (maxRewritePasses - initialDepth) (initialDepth + 1) tree []

/-- `rewriteTrackedAt` for a term that stands by itself. -/
def rewriteTracked (rules : List Rule) (matcher : MatchRule) (tree : Json)
    (initialDepth : Nat := 0) : Except Nontermination RewriteResult :=
  rewriteTrackedAt {} rules matcher tree initialDepth

def rewrite (rules : List Rule) (matcher : MatchRule) (tree : Json) : Except Nontermination Json :=
  (rewriteTracked rules matcher tree).map RewriteResult.tree

private theorem drive_success_bounded (rules : List Rule) (matcher : MatchRule) (site : Site) (start : Nat)
    (fuel depth : Nat) (term : Json) (origins : List Origin) (result : RewriteResult)
    (h : drive rules matcher site start fuel depth term origins = .ok result) :
    result.productivePasses ≤ fuel + (depth - start - 1) := by
  induction fuel generalizing depth term origins with
  | zero =>
    rw [drive] at h
    split at h
    · cases h
      simp
    · cases h
  | succ fuel ih =>
    rw [drive] at h
    split at h
    · cases h
      change depth - start - 1 ≤ fuel + 1 + (depth - start - 1)
      omega
    · have bound := ih _ _ _ h
      omega

/-- Every successful result fits the original budget, including the caller's
starting depth when rewriting the body of an instance. -/
theorem rewriteTrackedAt_bounded (site : Site) (rules : List Rule) (matcher : MatchRule) (term : Json)
    (depth : Nat) (result : RewriteResult)
    (h : rewriteTrackedAt site rules matcher term depth = .ok result) :
    result.productivePasses ≤ maxRewritePasses - depth := by
  have bound := drive_success_bounded rules matcher site depth _ _ term [] result h
  omega

/-- `rewriteTrackedAt_bounded` for a term that stands by itself. -/
theorem rewriteTracked_bounded (rules : List Rule) (matcher : MatchRule) (term : Json) (depth : Nat)
    (result : RewriteResult) (h : rewriteTracked rules matcher term depth = .ok result) :
    result.productivePasses ≤ maxRewritePasses - depth :=
  rewriteTrackedAt_bounded {} rules matcher term depth result h

private theorem drive_failure_depth (rules : List Rule) (matcher : MatchRule) (site : Site) (start : Nat)
    (fuel depth : Nat) (term : Json) (origins : List Origin) (failure : Nontermination)
    (h : drive rules matcher site start fuel depth term origins = .error failure) :
    failure.depth = depth + fuel := by
  induction fuel generalizing depth term origins with
  | zero =>
    rw [drive] at h
    split at h
    · cases h
    · cases h
      simp
  | succ fuel ih =>
    rw [drive] at h
    split at h
    · cases h
    · have rejected := ih _ _ _ h
      omega

/-- Starting from a legal depth, the engine rejects precisely the first firing
that would exceed the shared depth limit. -/
theorem rewriteTrackedAt_failure_depth (site : Site) (rules : List Rule) (matcher : MatchRule)
    (term : Json) (depth : Nat) (failure : Nontermination) (legal : depth ≤ maxRewritePasses)
    (h : rewriteTrackedAt site rules matcher term depth = .error failure) :
    failure.depth = maxRewritePasses + 1 := by
  have rejected := drive_failure_depth rules matcher site depth _ _ term [] failure h
  omega

/-- `rewriteTrackedAt_failure_depth` for a term that stands by itself. -/
theorem rewriteTracked_failure_depth (rules : List Rule) (matcher : MatchRule) (term : Json)
    (depth : Nat) (failure : Nontermination) (legal : depth ≤ maxRewritePasses)
    (h : rewriteTracked rules matcher term depth = .error failure) :
    failure.depth = maxRewritePasses + 1 :=
  rewriteTrackedAt_failure_depth {} rules matcher term depth failure legal h

end Esm.Rewrite
