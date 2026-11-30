import Esm.Expr.Template

/-! Explicit template expansion (§9.6.4 rule 2) is independent of excess fuel
and lookup-preserving registry order. A decreasing rank on body references
bounds the fuel needed even after lexical substitution. -/

namespace Esm.Expr

private def KeepsSuccess {α : Type} (left right : Except ExpandError α) : Prop :=
  ∀ result, left = .ok result → right = .ok result

private theorem keepsSelf {α : Type} (value : Except ExpandError α) : KeepsSuccess value value :=
  fun _ equal => equal

private theorem keepsBind {α β : Type} {left right : Except ExpandError α}
    {f g : α → Except ExpandError β} (input : KeepsSuccess left right)
    (continuation : ∀ value, KeepsSuccess (f value) (g value)) :
    KeepsSuccess (left >>= f) (right >>= g) := by
  intro result equal
  cases h : left with
  | error err => simp [h, bind, Except.bind] at equal
  | ok value =>
    have rightEq := input value h
    rw [rightEq]
    exact continuation value result (by simpa [h, bind, Except.bind] using equal)

mutual

private theorem walkKeeps (f g : String → Binds → Except ExpandError Ast)
    (refines : ∀ name bindings, KeepsSuccess (f name bindings) (g name bindings)) :
    ∀ term, KeepsSuccess (walkRefs f term) (walkRefs g term)
  | .num _ _ | .var _ | .const _ => keepsSelf _
  | .node _ args | .array _ args => keepsBind (listKeeps f g refines args) fun _ => keepsSelf _
  | .faq _ _ ranges value args =>
    keepsBind (rangesKeep f g refines ranges) fun _ =>
      keepsBind (walkKeeps f g refines value) fun _ =>
        keepsBind (listKeeps f g refines args) fun _ => keepsSelf _
  | .faqWhere _ _ ranges filter value args =>
    keepsBind (rangesKeep f g refines ranges) fun _ =>
      keepsBind (walkKeeps f g refines filter) fun _ =>
        keepsBind (walkKeeps f g refines value) fun _ =>
          keepsBind (listKeeps f g refines args) fun _ => keepsSelf _
  | .faqJoin _ _ ranges _ filter value args =>
    keepsBind (rangesKeep f g refines ranges) fun _ =>
      keepsBind (walkKeeps f g refines filter) fun _ =>
        keepsBind (walkKeeps f g refines value) fun _ =>
          keepsBind (listKeeps f g refines args) fun _ => keepsSelf _
  | .apply name bindings => keepsBind (bindsKeep f g refines bindings) (refines name)

private theorem listKeeps (f g : String → Binds → Except ExpandError Ast)
    (refines : ∀ name bindings, KeepsSuccess (f name bindings) (g name bindings)) :
    ∀ args, KeepsSuccess (walkRefsList f args) (walkRefsList g args)
  | [] => keepsSelf _
  | a :: rest => keepsBind (walkKeeps f g refines a) fun _ =>
      keepsBind (listKeeps f g refines rest) fun _ => keepsSelf _

private theorem rangesKeep (f g : String → Binds → Except ExpandError Ast)
    (refines : ∀ name bindings, KeepsSuccess (f name bindings) (g name bindings)) :
    ∀ ranges, KeepsSuccess (walkRefsRanges f ranges) (walkRefsRanges g ranges)
  | .nil => keepsSelf _
  | .cons _ args rest => keepsBind (listKeeps f g refines args) fun _ =>
      keepsBind (rangesKeep f g refines rest) fun _ => keepsSelf _
  | .fromSet _ _ rest | .fromRagged _ _ _ rest =>
    keepsBind (rangesKeep f g refines rest) fun _ => keepsSelf _

private theorem bindsKeep (f g : String → Binds → Except ExpandError Ast)
    (refines : ∀ name bindings, KeepsSuccess (f name bindings) (g name bindings)) :
    ∀ bindings, KeepsSuccess (walkRefsBinds f bindings) (walkRefsBinds g bindings)
  | .nil => keepsSelf _
  | .cons _ v rest => keepsBind (walkKeeps f g refines v) fun _ =>
      keepsBind (bindsKeep f g refines rest) fun _ => keepsSelf _

end

/-- A larger fuel bound preserves an already successful explicit expansion,
including expansions whose references occur inside other references' bindings. -/
theorem expandRefs_of_le (lib : List (String × Template)) (fuel larger : Nat)
    (budget : fuel ≤ larger) (term result : Ast) (expanded : expandRefs lib fuel term = .ok result) :
    expandRefs lib larger term = .ok result := by
  induction fuel generalizing larger term result with
  | zero =>
    cases larger with
    | zero => exact expanded
    | succ larger =>
      apply walkKeeps _ _ _ term result expanded
      intro _ _ _ impossible
      cases impossible
  | succ fuel ih =>
    cases larger with
    | zero => omega
    | succ larger =>
      apply walkKeeps _ _ _ term result expanded
      intro name bindings
      cases lib.lookup name with
      | none => exact keepsSelf _
      | some definition =>
        exact keepsBind (keepsSelf (expand definition bindings.toList)) fun body output resultEq =>
          ih larger (by omega) body output resultEq

/-- Keeping the same name lookup while changing registry order preserves
successful expansions. -/
theorem expandRefs_of_lookup_eq (left right : List (String × Template))
    (lookup : ∀ name, left.lookup name = right.lookup name) (fuel : Nat) (term result : Ast)
    (expanded : expandRefs left fuel term = .ok result) : expandRefs right fuel term = .ok result := by
  induction fuel generalizing term result with
  | zero => exact expanded
  | succ fuel ih =>
    apply walkKeeps _ _ _ term result expanded
    intro name bindings
    rw [← lookup name]
    cases left.lookup name with
    | none => exact keepsSelf _
    | some definition =>
      exact keepsBind (keepsSelf (expand definition bindings.toList)) fun body output resultEq =>
        ih body output resultEq

/-- Two successful explicit expansions with the same definition lookup agree
exactly, even when their traversal budgets differ. -/
theorem expandRefs_unique (left right : List (String × Template))
    (lookup : ∀ name, left.lookup name = right.lookup name) (leftFuel rightFuel : Nat)
    (term leftResult rightResult : Ast) (leftOk : expandRefs left leftFuel term = .ok leftResult)
    (rightOk : expandRefs right rightFuel term = .ok rightResult) : leftResult = rightResult := by
  have leftCommon := expandRefs_of_le left leftFuel (max leftFuel rightFuel)
    (Nat.le_max_left _ _) term leftResult leftOk
  have rightCommon := expandRefs_of_le right rightFuel (max leftFuel rightFuel)
    (Nat.le_max_right _ _) term rightResult rightOk
  have equal := expandRefs_of_lookup_eq left right lookup _ term leftResult leftCommon
  exact Except.ok.inj (equal.symm.trans rightCommon)

/-- Instantiating an outer body does not bind a same-spelled free name in a
separate nested definition. The nested definition is expanded in its own scope. -/
theorem expandRefs_preserves_nested_free_name (outer inner parameter : String)
    (different : outer ≠ inner) (coefficient : Int) (exponent : Nat) :
    expandRefs [(outer, ⟨[parameter], .apply inner .nil⟩), (inner, ⟨[], .var parameter⟩)] 2
      (.apply outer (.cons parameter (.num coefficient exponent) .nil)) = .ok (.var parameter) := by
  have differentBEq : (inner == outer) = false := beq_eq_false_iff_ne.2 different.symm
  simp [expandRefs, walkRefs, walkRefsBinds, Binds.toList, expand, subst, substBinds,
    List.lookup, differentBEq, bind, Except.bind, pure, Except.pure]

mutual

/-- Authored template references, including those in bounds, filters, and
binding values. Scalar metadata and parameter names are not references. -/
def referenceNames : Ast → List String
  | .num .. | .var .. | .const .. => []
  | .node _ args | .array _ args => referenceNamesList args
  | .faq _ _ ranges body args =>
    referenceNamesRanges ranges ++ (referenceNames body ++ referenceNamesList args)
  | .faqWhere _ _ ranges test body args | .faqJoin _ _ ranges _ test body args =>
    referenceNamesRanges ranges ++ (referenceNames test ++ (referenceNames body ++ referenceNamesList args))
  | .apply name bindings => name :: referenceNamesBinds bindings

def referenceNamesList : List Ast → List String
  | [] => []
  | a :: rest => referenceNames a ++ referenceNamesList rest

def referenceNamesRanges : Ranges → List String
  | .nil => []
  | .cons _ args rest => referenceNamesList args ++ referenceNamesRanges rest
  | .fromSet _ _ rest | .fromRagged _ _ _ rest => referenceNamesRanges rest

def referenceNamesBinds : Binds → List String
  | .nil => []
  | .cons _ value rest => referenceNames value ++ referenceNamesBinds rest

end

mutual

/-- Substitution of reference-free bindings introduces no body-graph edges
and preserves every authored reference, including names in nested calls. -/
theorem referenceNames_subst (bindings : Bindings)
    (free : ∀ name value, bindings.lookup name = some value → referenceNames value = []) :
    ∀ term, referenceNames (subst bindings term) = referenceNames term
  | .num .. | .const .. => rfl
  | .var name => by
    rw [subst]
    split
    · rename_i value found
      exact free name value found
    · rfl
  | .node _ args => by
    simp only [subst, referenceNames, referenceNamesList_subst bindings free args]
  | .array op args => by
    simp only [subst, referenceNames, referenceNamesList_subst bindings free args]
  | .faq _ _ ranges body args => by
    simp only [subst, referenceNames, referenceNamesRanges_subst bindings free ranges,
      referenceNames_subst bindings free body, referenceNamesList_subst bindings free args]
  | .faqWhere _ _ ranges test body args | .faqJoin _ _ ranges _ test body args => by
    simp only [subst, referenceNames, referenceNamesRanges_subst bindings free ranges,
      referenceNames_subst bindings free test, referenceNames_subst bindings free body,
      referenceNamesList_subst bindings free args]
  | .apply _ supplied => by
    simp only [subst, referenceNames, referenceNamesBinds_subst bindings free supplied]

private theorem referenceNamesList_subst (bindings : Bindings)
    (free : ∀ name value, bindings.lookup name = some value → referenceNames value = []) :
    ∀ args, referenceNamesList (substList bindings args) = referenceNamesList args
  | [] => rfl
  | a :: rest => by
    simp only [substList, referenceNamesList, referenceNames_subst bindings free a,
      referenceNamesList_subst bindings free rest]

private theorem referenceNamesRanges_subst (bindings : Bindings)
    (free : ∀ name value, bindings.lookup name = some value → referenceNames value = []) :
    ∀ ranges, referenceNamesRanges (substRanges bindings ranges) = referenceNamesRanges ranges
  | .nil => rfl
  | .cons _ args rest => by
    simp only [substRanges, referenceNamesRanges, referenceNamesList_subst bindings free args,
      referenceNamesRanges_subst bindings free rest]
  | .fromSet _ _ rest | .fromRagged _ _ _ rest => by
    simp only [substRanges, referenceNamesRanges, referenceNamesRanges_subst bindings free rest]

private theorem referenceNamesBinds_subst (bindings : Bindings)
    (free : ∀ name value, bindings.lookup name = some value → referenceNames value = []) :
    ∀ supplied, referenceNamesBinds (substBinds bindings supplied) = referenceNamesBinds supplied
  | .nil => rfl
  | .cons _ value rest => by
    simp only [substBinds, referenceNamesBinds, referenceNames_subst bindings free value,
      referenceNamesBinds_subst bindings free rest]

end

private theorem referenceNames_of_binding : ∀ bindings : Binds, referenceNamesBinds bindings = [] →
    ∀ name value, bindings.toList.lookup name = some value → referenceNames value = []
  | .nil, _, _, _, found => by simp [Binds.toList] at found
  | .cons _ head tail, free, name, value, found => by
    have ⟨headFree, tailFree⟩ := List.append_eq_nil_iff.mp free
    simp only [Binds.toList, List.lookup] at found
    split at found
    · exact (congrArg referenceNames (Option.some.inj found)).symm.trans headFree
    · exact referenceNames_of_binding tail tailFree name value found

/-- Fuel was sufficient. Successful results satisfy the predicate. An
ill-formed call can still report its own lookup or binding error. -/
private def Completes {α : Type} (post : α → Prop) : Except ExpandError α → Prop
  | .ok value => post value
  | .error .tooDeep => False
  | .error _ => True

private theorem completesBind {α β : Type} {P : α → Prop} {Q : β → Prop}
    {value : Except ExpandError α} {next : α → Except ExpandError β}
    (runs : Completes P value) (thenRuns : ∀ v, P v → Completes Q (next v)) :
    Completes Q (value >>= next) := by
  cases value with
  | ok value => exact thenRuns value runs
  | error err => cases err <;> exact runs

private theorem completesOk {α : Type} {P : α → Prop} {value : α} (h : P value) :
    Completes P (.ok value) := h

private abbrev NamesSatisfy (allowed : String → Prop) (names : List String) : Prop :=
  ∀ name ∈ names, allowed name

mutual

private theorem walkCompletes (allowed : String → Prop) (f : String → Binds → Except ExpandError Ast)
    (call : ∀ name bs, allowed name → referenceNamesBinds bs = [] →
      Completes (fun a => referenceNames a = []) (f name bs)) :
    ∀ term, NamesSatisfy allowed (referenceNames term) →
      Completes (fun a => referenceNames a = []) (walkRefs f term)
  | .num .., _ | .var .., _ | .const .., _ => completesOk rfl
  | .node _ args, within | .array _ args, within =>
    completesBind (walkListCompletes allowed f call args within) fun _ free => completesOk free
  | .faq _ _ ranges body args, within => by
    simp only [referenceNames, NamesSatisfy, List.forall_mem_append] at within
    exact completesBind (walkRangesCompletes allowed f call ranges within.1) fun _ rangesFree =>
      completesBind (walkCompletes allowed f call body within.2.1) fun _ bodyFree =>
        completesBind (walkListCompletes allowed f call args within.2.2) fun _ argsFree =>
          completesOk (by simp [referenceNames, rangesFree, bodyFree, argsFree])
  | .faqWhere _ _ ranges test body args, within | .faqJoin _ _ ranges _ test body args, within => by
    simp only [referenceNames, NamesSatisfy, List.forall_mem_append] at within
    exact completesBind (walkRangesCompletes allowed f call ranges within.1) fun _ rangesFree =>
      completesBind (walkCompletes allowed f call test within.2.1) fun _ testFree =>
        completesBind (walkCompletes allowed f call body within.2.2.1) fun _ bodyFree =>
          completesBind (walkListCompletes allowed f call args within.2.2.2) fun _ argsFree =>
            completesOk (by simp [referenceNames, rangesFree, testFree, bodyFree, argsFree])
  | .apply name bindings, within =>
    completesBind (walkBindsCompletes allowed f call bindings
      fun n member => within n (List.mem_cons_of_mem _ member))
      fun bs free => call name bs (within name List.mem_cons_self) free

private theorem walkListCompletes (allowed : String → Prop) (f : String → Binds → Except ExpandError Ast)
    (call : ∀ name bs, allowed name → referenceNamesBinds bs = [] →
      Completes (fun a => referenceNames a = []) (f name bs)) :
    ∀ args, NamesSatisfy allowed (referenceNamesList args) →
      Completes (fun a => referenceNamesList a = []) (walkRefsList f args)
  | [], _ => completesOk rfl
  | a :: rest, within => by
    simp only [referenceNamesList, NamesSatisfy, List.forall_mem_append] at within
    exact completesBind (walkCompletes allowed f call a within.1) fun _ aFree =>
      completesBind (walkListCompletes allowed f call rest within.2) fun _ restFree =>
        completesOk (by simp [referenceNamesList, aFree, restFree])

private theorem walkRangesCompletes (allowed : String → Prop) (f : String → Binds → Except ExpandError Ast)
    (call : ∀ name bs, allowed name → referenceNamesBinds bs = [] →
      Completes (fun a => referenceNames a = []) (f name bs)) :
    ∀ ranges, NamesSatisfy allowed (referenceNamesRanges ranges) →
      Completes (fun a => referenceNamesRanges a = []) (walkRefsRanges f ranges)
  | .nil, _ => completesOk rfl
  | .cons _ args rest, within => by
    simp only [referenceNamesRanges, NamesSatisfy, List.forall_mem_append] at within
    exact completesBind (walkListCompletes allowed f call args within.1) fun _ argsFree =>
      completesBind (walkRangesCompletes allowed f call rest within.2) fun _ restFree =>
        completesOk (by simp [referenceNamesRanges, argsFree, restFree])
  | .fromSet _ _ rest, within | .fromRagged _ _ _ rest, within =>
    completesBind (walkRangesCompletes allowed f call rest within) fun _ free => completesOk free

private theorem walkBindsCompletes (allowed : String → Prop) (f : String → Binds → Except ExpandError Ast)
    (call : ∀ name bs, allowed name → referenceNamesBinds bs = [] →
      Completes (fun a => referenceNames a = []) (f name bs)) :
    ∀ bindings, NamesSatisfy allowed (referenceNamesBinds bindings) →
      Completes (fun a => referenceNamesBinds a = []) (walkRefsBinds f bindings)
  | .nil, _ => completesOk rfl
  | .cons _ value rest, within => by
    simp only [referenceNamesBinds, NamesSatisfy, List.forall_mem_append] at within
    exact completesBind (walkCompletes allowed f call value within.1) fun _ valueFree =>
      completesBind (walkBindsCompletes allowed f call rest within.2) fun _ restFree =>
        completesOk (by simp [referenceNamesBinds, valueFree, restFree])

end

/-- Every authored body reference points strictly downward in `rank`.
Unknown names need no definition for this condition and still fail lookup. -/
def RankedTemplateBodies (lib : List (String × Template)) (rank : String → Nat) : Prop :=
  ∀ name template, lib.lookup name = some template →
    ∀ child ∈ referenceNames template.body, rank child < rank name

/-- A body-graph edge from a visible template to one of its authored calls. -/
def TemplateBodyReference (lib : List (String × Template)) (child caller : String) : Prop :=
  ∃ t, lib.lookup caller = some t ∧ child ∈ referenceNames t.body

theorem rankedTemplateBodies_wellFounded (lib : List (String × Template)) (rank : String → Nat)
    (descending : RankedTemplateBodies lib rank) : WellFounded (TemplateBodyReference lib) := by
  refine Subrelation.wf ?_ (measure rank).wf
  intro child caller edge
  obtain ⟨t, found, present⟩ := edge
  exact descending caller t found child present

private theorem expandPreservesRefs (template : Template) (bindings : Binds)
    (free : referenceNamesBinds bindings = []) :
    Completes (fun a => referenceNames a = referenceNames template.body)
      (expand template bindings.toList) := by
  unfold expand
  split <;> try trivial
  split <;> try trivial
  exact referenceNames_subst bindings.toList (referenceNames_of_binding bindings free) template.body

private theorem expandRefs_completes_ranked (lib : List (String × Template)) (rank : String → Nat)
    (descending : RankedTemplateBodies lib rank) (fuel : Nat) (term : Ast)
    (within : ∀ name ∈ referenceNames term, rank name < fuel) :
    Completes (fun a => referenceNames a = []) (expandRefs lib fuel term) := by
  induction fuel generalizing term with
  | zero =>
    exact walkCompletes (fun name => rank name < 0) _
      (fun name _ allowed _ => (Nat.not_lt_zero (rank name) allowed).elim) term within
  | succ smaller ih =>
    apply walkCompletes (fun name => rank name < smaller + 1) _ _ term within
    intro name bindings allowed free
    cases found : lib.lookup name with
    | none => exact True.intro
    | some template =>
      apply completesBind (expandPreservesRefs template bindings free)
      intro body names
      apply ih
      intro child present
      rw [names] at present
      exact Nat.lt_of_lt_of_le (descending name template found child present) (Nat.le_of_lt_succ allowed)

/-- With fuel strictly above every input reference's rank, expansion cannot
exhaust its budget. Successful expansion removes all references. Undefined
templates and missing or extra bindings retain their existing errors. -/
theorem expandRefs_ranked (lib : List (String × Template)) (rank : String → Nat)
    (descending : RankedTemplateBodies lib rank) (fuel : Nat) (term : Ast)
    (within : ∀ name ∈ referenceNames term, rank name < fuel) :
    expandRefs lib fuel term ≠ .error .tooDeep ∧
      ∀ result, expandRefs lib fuel term = .ok result → referenceNames result = [] := by
  have outcome := expandRefs_completes_ranked lib rank descending fuel term within
  cases found : expandRefs lib fuel term with
  | error err =>
    rw [found] at outcome
    cases err <;> simp_all [Completes]
  | ok output =>
    rw [found] at outcome
    exact ⟨by simp, fun _ equal => (congrArg referenceNames (Except.ok.inj equal)).symm.trans outcome⟩

end Esm.Expr
