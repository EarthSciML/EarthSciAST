import Esm.Expr.ExpansionProofs
import Mathlib.Data.Finset.Card
import Mathlib.Data.List.Nodup
import Mathlib.Logic.Relation

/-! Template expansion does not depend on the order in which references are
replaced (§9.6.4 rule 2: "substitution is confluent, so the result is
order-independent").

`ExpandStep lib` replaces one reference, anywhere in the document's own tree,
by its definition's body with the bindings substituted. Every sequence of steps
terminates when the body-reference graph is acyclic, and every maximal sequence
from one tree ends in the tree `expandRefs` computes.

A step never rewrites a definition's stored body. Inlining `inner()`, whose
body has the free name `p`, into the stored body of `outer(p)` captures `p`,
and is a different operation (`expandRefs_preserves_nested_free_name`).

Two orders can disagree when a reference is bound to a parameter that fills a
scalar field (`scalarField_reference_order_matters`). §9.6.1 and §9.6.3
constraint 5 require a literal there, and `CallFits` states the part of that
requirement the proof needs. -/

namespace Esm.Expr

open Relation

-- The linter misses section variables that only a mutual sibling uses.
set_option linter.unusedSectionVars false

/-! ## References and scalar-field names of a tree -/

mutual

/-- Every `apply_operator` node of a tree with its bindings, including those
inside bounds, filters and other references' bindings. -/
def calls : Ast → List (String × Binds)
  | .num .. | .var .. | .const .. => []
  | .node _ args | .array _ args => callsList args
  | .faq _ _ ranges body args => callsRanges ranges ++ (calls body ++ callsList args)
  | .faqWhere _ _ ranges test body args | .faqJoin _ _ ranges _ test body args =>
    callsRanges ranges ++ (calls test ++ (calls body ++ callsList args))
  | .apply name bindings => (name, bindings) :: callsBinds bindings

def callsList : List Ast → List (String × Binds)
  | [] => []
  | a :: rest => calls a ++ callsList rest

def callsRanges : Ranges → List (String × Binds)
  | .nil => []
  | .cons _ args rest => callsList args ++ callsRanges rest
  | .fromSet _ _ rest | .fromRagged _ _ _ rest => callsRanges rest

def callsBinds : Binds → List (String × Binds)
  | .nil => []
  | .cons _ value rest => calls value ++ callsBinds rest

end

/-- The names a join gate's scalar fields hold. -/
def JoinGate.names : JoinGate → List String
  | .on pair => sideNames pair.left ++ sideNames pair.right
  | .overlap gate =>
    (gate.source.symbol :: gate.source.factors.names) ++
      (gate.target.symbol :: gate.target.factors.names)
where
  sideNames (side : JoinSide) : List String :=
    side.symbol :: match side.source with
      | .column name _ => [name]
      | _ => []

/-- The names an array operation's scalar fields hold. -/
def ShapeOp.fieldNames : ShapeOp → List String
  | .reshape dims => dims.filterMap Sum.getRight?
  | .broadcast fn => [fn]
  | _ => []

mutual

/-- The strings `subst` treats as scalar-field substitution sites (§9.6.1):
index-set names, `reduce`, output symbols, join names, extents. Range tuple
entries are expressions, so they are not among them. -/
def fieldNames : Ast → List String
  | .num .. | .var .. | .const .. => []
  | .node _ args => fieldNamesList args
  | .array op args => op.fieldNames ++ fieldNamesList args
  | .faq out red ranges body args =>
    (red :: outputNames out) ++ (fieldNamesRanges ranges ++ (fieldNames body ++ fieldNamesList args))
  | .faqWhere out red ranges test body args =>
    (red :: outputNames out) ++
      (fieldNamesRanges ranges ++ (fieldNames test ++ (fieldNames body ++ fieldNamesList args)))
  | .faqJoin out red ranges gates test body args =>
    (red :: outputNames out) ++ (gates.flatMap JoinGate.names ++
      (fieldNamesRanges ranges ++ (fieldNames test ++ (fieldNames body ++ fieldNamesList args))))
  | .apply _ bindings => fieldNamesBinds bindings

def fieldNamesList : List Ast → List String
  | [] => []
  | a :: rest => fieldNames a ++ fieldNamesList rest

def fieldNamesRanges : Ranges → List String
  | .nil => []
  | .cons _ args rest => fieldNamesList args ++ fieldNamesRanges rest
  | .fromSet _ set rest => set :: fieldNamesRanges rest
  | .fromRagged _ set parents rest => (set :: parents) ++ fieldNamesRanges rest

def fieldNamesBinds : Binds → List String
  | .nil => []
  | .cons _ value rest => fieldNames value ++ fieldNamesBinds rest

end

/-! ## The hypotheses, as the spec states them -/

/-- `FillsField lib name param`: the body of `name` puts `param` in a scalar
field, directly or by passing it on as the value of a nested reference's
parameter that does. A parameter passed on "occupies the positions of that
definition's parameter in its body" (§9.6.11). -/
inductive FillsField (lib : List (String × Template)) : String → String → Prop
  | direct {name param : String} {t : Template} (found : lib.lookup name = some t)
      (field : param ∈ fieldNames t.body) : FillsField lib name param
  | passed {name param inner target : String} {t : Template} {bindings : Binds}
      (found : lib.lookup name = some t) (call : (inner, bindings) ∈ calls t.body)
      (value : bindings.toList.lookup target = some (.var param))
      (fills : FillsField lib inner target) : FillsField lib name param

/-- The tree is itself an `apply_operator` node. -/
def IsReference : Ast → Prop
  | .apply .. => True
  | _ => False

/-- §9.6.3 constraint 3: the bindings cover `params` exactly, each once. -/
def CoversParams (t : Template) (bindings : Binds) : Prop :=
  (bindings.toList.map Prod.fst).Nodup ∧
    ∀ param, param ∈ bindings.toList.map Prod.fst ↔ param ∈ t.params

/-- One reference is well formed: it names a definition in scope
(`operator_unknown_definition`), its bindings cover the parameters exactly
(`operator_bindings_mismatch`), and no parameter that fills a scalar field is
bound to a reference (§9.6.1: it "MUST be a literal admissible for that
field"). The last condition admits more than the spec does. -/
def CallFits (lib : List (String × Template)) (name : String) (bindings : Binds) : Prop :=
  ∃ t, lib.lookup name = some t ∧ CoversParams t bindings ∧
    ∀ param value, bindings.toList.lookup param = some value →
      FillsField lib name param → ¬ IsReference value

/-- Every reference of a tree is well formed, including one inside a binding
that the called body never reads. -/
def CallsFit (lib : List (String × Template)) (term : Ast) : Prop :=
  ∀ call ∈ calls term, CallFits lib call.1 call.2

/-- §9.7.3: no definition reaches itself through body references
(`operator_recursive_body`). -/
def AcyclicBodies (lib : List (String × Template)) : Prop :=
  ∀ name, ¬ TransGen (TemplateBodyReference lib) name name

/-- Sufficient library hypotheses for confluence. Registration (§9.7.3)
also limits body-reference chains to 64 templates. The proof needs no depth
bound. The scalar-field restriction in `CallsFit` comes from validation
(§9.6.3 constraint 5). -/
structure ExpandableLibrary (lib : List (String × Template)) : Prop where
  acyclic : AcyclicBodies lib
  bodies : ∀ name t, lib.lookup name = some t → CallsFit lib t.body

/-! ## One expansion step -/

mutual

/-- Replace one reference of a tree by its expansion. The other rules reach
every child position, including the bindings of another reference. -/
inductive ExpandStep (lib : List (String × Template)) : Ast → Ast → Prop
  | call {name : String} {bindings : Binds} {t : Template} {result : Ast}
      (found : lib.lookup name = some t) (expanded : expand t bindings.toList = .ok result) :
      ExpandStep lib (.apply name bindings) result
  | binding {name : String} {bs bs' : Binds} (h : ExpandStepBinds lib bs bs') :
      ExpandStep lib (.apply name bs) (.apply name bs')
  | node {op : String} {args args' : List Ast} (h : ExpandStepList lib args args') :
      ExpandStep lib (.node op args) (.node op args')
  | array {op : ShapeOp} {args args' : List Ast} (h : ExpandStepList lib args args') :
      ExpandStep lib (.array op args) (.array op args')
  | faqRanges {out red rs rs' body args} (h : ExpandStepRanges lib rs rs') :
      ExpandStep lib (.faq out red rs body args) (.faq out red rs' body args)
  | faqBody {out red rs body body' args} (h : ExpandStep lib body body') :
      ExpandStep lib (.faq out red rs body args) (.faq out red rs body' args)
  | faqArgs {out red rs body args args'} (h : ExpandStepList lib args args') :
      ExpandStep lib (.faq out red rs body args) (.faq out red rs body args')
  | whereRanges {out red rs rs' test body args} (h : ExpandStepRanges lib rs rs') :
      ExpandStep lib (.faqWhere out red rs test body args) (.faqWhere out red rs' test body args)
  | whereTest {out red rs test test' body args} (h : ExpandStep lib test test') :
      ExpandStep lib (.faqWhere out red rs test body args) (.faqWhere out red rs test' body args)
  | whereBody {out red rs test body body' args} (h : ExpandStep lib body body') :
      ExpandStep lib (.faqWhere out red rs test body args) (.faqWhere out red rs test body' args)
  | whereArgs {out red rs test body args args'} (h : ExpandStepList lib args args') :
      ExpandStep lib (.faqWhere out red rs test body args) (.faqWhere out red rs test body args')
  | joinRanges {out red rs rs' gates test body args} (h : ExpandStepRanges lib rs rs') :
      ExpandStep lib (.faqJoin out red rs gates test body args)
        (.faqJoin out red rs' gates test body args)
  | joinTest {out red rs gates test test' body args} (h : ExpandStep lib test test') :
      ExpandStep lib (.faqJoin out red rs gates test body args)
        (.faqJoin out red rs gates test' body args)
  | joinBody {out red rs gates test body body' args} (h : ExpandStep lib body body') :
      ExpandStep lib (.faqJoin out red rs gates test body args)
        (.faqJoin out red rs gates test body' args)
  | joinArgs {out red rs gates test body args args'} (h : ExpandStepList lib args args') :
      ExpandStep lib (.faqJoin out red rs gates test body args)
        (.faqJoin out red rs gates test body args')

inductive ExpandStepList (lib : List (String × Template)) : List Ast → List Ast → Prop
  | head {a a' : Ast} {rest : List Ast} (h : ExpandStep lib a a') :
      ExpandStepList lib (a :: rest) (a' :: rest)
  | tail {a : Ast} {rest rest' : List Ast} (h : ExpandStepList lib rest rest') :
      ExpandStepList lib (a :: rest) (a :: rest')

inductive ExpandStepRanges (lib : List (String × Template)) : Ranges → Ranges → Prop
  | tuple {sym : String} {args args' : List Ast} {rest : Ranges} (h : ExpandStepList lib args args') :
      ExpandStepRanges lib (.cons sym args rest) (.cons sym args' rest)
  | tail {sym : String} {args : List Ast} {rest rest' : Ranges} (h : ExpandStepRanges lib rest rest') :
      ExpandStepRanges lib (.cons sym args rest) (.cons sym args rest')
  | fromSet {sym set : String} {rest rest' : Ranges} (h : ExpandStepRanges lib rest rest') :
      ExpandStepRanges lib (.fromSet sym set rest) (.fromSet sym set rest')
  | fromRagged {sym set : String} {parents : List String} {rest rest' : Ranges}
      (h : ExpandStepRanges lib rest rest') :
      ExpandStepRanges lib (.fromRagged sym set parents rest) (.fromRagged sym set parents rest')

inductive ExpandStepBinds (lib : List (String × Template)) : Binds → Binds → Prop
  | head {param : String} {value value' : Ast} {rest : Binds} (h : ExpandStep lib value value') :
      ExpandStepBinds lib (.cons param value rest) (.cons param value' rest)
  | tail {param : String} {value : Ast} {rest rest' : Binds} (h : ExpandStepBinds lib rest rest') :
      ExpandStepBinds lib (.cons param value rest) (.cons param value rest')

end

/-! ## A rank from acyclicity -/

theorem acyclicBodies_of_ranked (lib : List (String × Template)) (rank : String → Nat)
    (descending : RankedTemplateBodies lib rank) : AcyclicBodies lib := by
  have down : ∀ child caller, TransGen (TemplateBodyReference lib) child caller →
      rank child < rank caller := by
    intro child caller path
    induction path with
    | single edge => obtain ⟨t, found, present⟩ := edge; exact descending _ t found _ present
    | tail _ edge ih =>
      obtain ⟨t, found, present⟩ := edge
      exact ih.trans (descending _ t found _ present)
  exact fun name loop => Nat.lt_irrefl _ (down name name loop)

private theorem mem_of_lookup {β : Type} (name : String) (value : β) :
    ∀ entries : List (String × β), entries.lookup name = some value → (name, value) ∈ entries
  | [], found => by simp at found
  | (key, head) :: rest, found => by
    simp only [List.lookup] at found
    split at found
    · rename_i same
      simp [Option.some.inj found, eq_of_beq same]
    · exact List.mem_cons_of_mem _ (mem_of_lookup name value rest found)

/-- The number of definitions below a name ranks an acyclic library. -/
private theorem ranked_of_acyclic (lib : List (String × Template)) (acyclic : AcyclicBodies lib) :
    ∃ (rank : String → Nat) (bound : Nat), RankedTemplateBodies lib rank ∧ ∀ name, rank name < bound := by
  classical
  let referenced := (lib.flatMap fun entry => referenceNames entry.2.body).toFinset
  let below := fun name => referenced.filter fun child => TransGen (TemplateBodyReference lib) child name
  refine ⟨fun name => (below name).card, referenced.card + 1, ?_, fun name =>
    Nat.lt_succ_of_le (Finset.card_le_card (Finset.filter_subset _ _))⟩
  intro name t found child present
  have edge : TemplateBodyReference lib child name := ⟨t, found, present⟩
  apply Finset.card_lt_card
  refine Finset.ssubset_iff_of_subset ?_ |>.2 ⟨child, ?_, ?_⟩
  · intro other member
    simp only [below, Finset.mem_filter] at member ⊢
    exact ⟨member.1, member.2.tail edge⟩
  · simp only [below, Finset.mem_filter]
    refine ⟨?_, .single edge⟩
    simp only [referenced, List.mem_toFinset, List.mem_flatMap]
    exact ⟨_, mem_of_lookup name t lib found, present⟩
  · simp only [below, Finset.mem_filter, not_and]
    exact fun _ => acyclic child

/-! ## Termination

`weigh g ρ term` bounds the number of steps `term` can take, when `ρ` gives the
weight of what is bound to each name and `g` that of a definition's body. A
reference counts its bindings once even if the body drops them, and the body
counts them once more for each use. -/

mutual

private def weigh (g : String → (String → Nat) → Nat) (ρ : String → Nat) : Ast → Nat
  | .num .. | .const .. => 0
  | .var name => ρ name
  | .node _ args | .array _ args => weighList g ρ args
  | .faq _ _ ranges body args => weighRanges g ρ ranges + (weigh g ρ body + weighList g ρ args)
  | .faqWhere _ _ ranges test body args | .faqJoin _ _ ranges _ test body args =>
    weighRanges g ρ ranges + (weigh g ρ test + (weigh g ρ body + weighList g ρ args))
  | .apply name bindings => 1 + weighBinds g ρ bindings + g name (weighAt g ρ bindings)

private def weighList (g : String → (String → Nat) → Nat) (ρ : String → Nat) : List Ast → Nat
  | [] => 0
  | a :: rest => weigh g ρ a + weighList g ρ rest

private def weighRanges (g : String → (String → Nat) → Nat) (ρ : String → Nat) : Ranges → Nat
  | .nil => 0
  | .cons _ args rest => weighList g ρ args + weighRanges g ρ rest
  | .fromSet _ _ rest | .fromRagged _ _ _ rest => weighRanges g ρ rest

private def weighBinds (g : String → (String → Nat) → Nat) (ρ : String → Nat) : Binds → Nat
  | .nil => 0
  | .cons _ value rest => weigh g ρ value + weighBinds g ρ rest

private def weighAt (g : String → (String → Nat) → Nat) (ρ : String → Nat) : Binds → String → Nat
  | .nil, _ => 0
  | .cons param value rest, name => if name == param then weigh g ρ value else weighAt g ρ rest name

end

private def bodyWeight (lib : List (String × Template)) : Nat → String → (String → Nat) → Nat
  | 0 => fun _ _ => 0
  | fuel + 1 => fun name ρ => match lib.lookup name with
    | none => 0
    | some t => weigh (bodyWeight lib fuel) ρ t.body

private def Monotone' (g : String → (String → Nat) → Nat) : Prop :=
  ∀ name ρ ρ', (∀ s, ρ s ≤ ρ' s) → g name ρ ≤ g name ρ'

mutual

private theorem weigh_mono (g : String → (String → Nat) → Nat) (mono : Monotone' g)
    (ρ ρ' : String → Nat) (le : ∀ s, ρ s ≤ ρ' s) : ∀ term, weigh g ρ term ≤ weigh g ρ' term
  | .num .. | .const .. => by simp [weigh]
  | .var name => by simpa [weigh] using le name
  | .node _ args | .array _ args => by simpa [weigh] using weighList_mono g mono ρ ρ' le args
  | .faq _ _ ranges body args => by
    have h1 := weighRanges_mono g mono ρ ρ' le ranges
    have h2 := weigh_mono g mono ρ ρ' le body
    have h3 := weighList_mono g mono ρ ρ' le args
    simp only [weigh]; omega
  | .faqWhere _ _ ranges test body args | .faqJoin _ _ ranges _ test body args => by
    have h1 := weighRanges_mono g mono ρ ρ' le ranges
    have h2 := weigh_mono g mono ρ ρ' le body
    have h3 := weighList_mono g mono ρ ρ' le args
    have h4 := weigh_mono g mono ρ ρ' le test
    simp only [weigh]; omega
  | .apply name bindings => by
    have h1 := weighBinds_mono g mono ρ ρ' le bindings
    have h2 := mono name _ _ (weighAt_mono g mono ρ ρ' le bindings)
    simp only [weigh]; omega

private theorem weighList_mono (g : String → (String → Nat) → Nat) (mono : Monotone' g)
    (ρ ρ' : String → Nat) (le : ∀ s, ρ s ≤ ρ' s) : ∀ args, weighList g ρ args ≤ weighList g ρ' args
  | [] => by simp [weighList]
  | a :: rest => by
    have h1 := weigh_mono g mono ρ ρ' le a
    have h2 := weighList_mono g mono ρ ρ' le rest
    simp only [weighList]; omega

private theorem weighRanges_mono (g : String → (String → Nat) → Nat) (mono : Monotone' g)
    (ρ ρ' : String → Nat) (le : ∀ s, ρ s ≤ ρ' s) :
    ∀ ranges, weighRanges g ρ ranges ≤ weighRanges g ρ' ranges
  | .nil => by simp [weighRanges]
  | .cons _ args rest => by
    have h1 := weighList_mono g mono ρ ρ' le args
    have h2 := weighRanges_mono g mono ρ ρ' le rest
    simp only [weighRanges]; omega
  | .fromSet _ _ rest | .fromRagged _ _ _ rest => by
    simpa [weighRanges] using weighRanges_mono g mono ρ ρ' le rest

private theorem weighBinds_mono (g : String → (String → Nat) → Nat) (mono : Monotone' g)
    (ρ ρ' : String → Nat) (le : ∀ s, ρ s ≤ ρ' s) :
    ∀ bindings, weighBinds g ρ bindings ≤ weighBinds g ρ' bindings
  | .nil => by simp [weighBinds]
  | .cons _ value rest => by
    have h1 := weigh_mono g mono ρ ρ' le value
    have h2 := weighBinds_mono g mono ρ ρ' le rest
    simp only [weighBinds]; omega

private theorem weighAt_mono (g : String → (String → Nat) → Nat) (mono : Monotone' g)
    (ρ ρ' : String → Nat) (le : ∀ s, ρ s ≤ ρ' s) :
    ∀ bindings s, weighAt g ρ bindings s ≤ weighAt g ρ' bindings s
  | .nil, _ => by simp [weighAt]
  | .cons param value rest, s => by
    have h1 := weigh_mono g mono ρ ρ' le value
    have h2 := weighAt_mono g mono ρ ρ' le rest s
    simp only [weighAt]; split <;> assumption

end

private theorem bodyWeight_mono (lib : List (String × Template)) :
    ∀ fuel, Monotone' (bodyWeight lib fuel)
  | 0 => fun _ _ _ _ => Nat.le_refl _
  | fuel + 1 => fun name ρ ρ' le => by
    simp only [bodyWeight]
    split
    · exact Nat.le_refl _
    · exact weigh_mono _ (bodyWeight_mono lib fuel) ρ ρ' le _

mutual

private theorem weigh_congr (g g' : String → (String → Nat) → Nat) (ρ : String → Nat) :
    ∀ term, (∀ name ∈ referenceNames term, g name = g' name) → weigh g ρ term = weigh g' ρ term
  | .num .., _ | .const .., _ | .var _, _ => by simp [weigh]
  | .node _ args, same | .array _ args, same => by
    simpa [weigh] using weighList_congr g g' ρ args same
  | .faq _ _ ranges body args, same => by
    simp only [referenceNames, List.forall_mem_append] at same
    simp only [weigh, weighRanges_congr g g' ρ ranges same.1, weigh_congr g g' ρ body same.2.1,
      weighList_congr g g' ρ args same.2.2]
  | .faqWhere _ _ ranges test body args, same | .faqJoin _ _ ranges _ test body args, same => by
    simp only [referenceNames, List.forall_mem_append] at same
    simp only [weigh, weighRanges_congr g g' ρ ranges same.1, weigh_congr g g' ρ test same.2.1,
      weigh_congr g g' ρ body same.2.2.1, weighList_congr g g' ρ args same.2.2.2]
  | .apply name bindings, same => by
    simp only [referenceNames, List.forall_mem_cons] at same
    simp only [weigh, same.1, weighBinds_congr g g' ρ bindings same.2,
      funext (weighAt_congr g g' ρ bindings same.2)]

private theorem weighList_congr (g g' : String → (String → Nat) → Nat) (ρ : String → Nat) :
    ∀ args, (∀ name ∈ referenceNamesList args, g name = g' name) →
      weighList g ρ args = weighList g' ρ args
  | [], _ => by simp [weighList]
  | a :: rest, same => by
    simp only [referenceNamesList, List.forall_mem_append] at same
    simp only [weighList, weigh_congr g g' ρ a same.1, weighList_congr g g' ρ rest same.2]

private theorem weighRanges_congr (g g' : String → (String → Nat) → Nat) (ρ : String → Nat) :
    ∀ ranges, (∀ name ∈ referenceNamesRanges ranges, g name = g' name) →
      weighRanges g ρ ranges = weighRanges g' ρ ranges
  | .nil, _ => by simp [weighRanges]
  | .cons _ args rest, same => by
    simp only [referenceNamesRanges, List.forall_mem_append] at same
    simp only [weighRanges, weighList_congr g g' ρ args same.1, weighRanges_congr g g' ρ rest same.2]
  | .fromSet _ _ rest, same | .fromRagged _ _ _ rest, same => by
    simpa [weighRanges] using weighRanges_congr g g' ρ rest same

private theorem weighBinds_congr (g g' : String → (String → Nat) → Nat) (ρ : String → Nat) :
    ∀ bindings, (∀ name ∈ referenceNamesBinds bindings, g name = g' name) →
      weighBinds g ρ bindings = weighBinds g' ρ bindings
  | .nil, _ => by simp [weighBinds]
  | .cons _ value rest, same => by
    simp only [referenceNamesBinds, List.forall_mem_append] at same
    simp only [weighBinds, weigh_congr g g' ρ value same.1, weighBinds_congr g g' ρ rest same.2]

private theorem weighAt_congr (g g' : String → (String → Nat) → Nat) (ρ : String → Nat) :
    ∀ bindings, (∀ name ∈ referenceNamesBinds bindings, g name = g' name) →
      ∀ s, weighAt g ρ bindings s = weighAt g' ρ bindings s
  | .nil, _, _ => by simp [weighAt]
  | .cons _ value rest, same, s => by
    simp only [referenceNamesBinds, List.forall_mem_append] at same
    simp only [weighAt, weigh_congr g g' ρ value same.1, weighAt_congr g g' ρ rest same.2 s]

end

/-- A body's weight does not depend on fuel above the rank of its references. -/
private theorem bodyWeight_stable (lib : List (String × Template)) (rank : String → Nat)
    (descending : RankedTemplateBodies lib rank) : ∀ fuel name, rank name < fuel →
      bodyWeight lib fuel name = bodyWeight lib (fuel + 1) name
  | 0, _, low => (Nat.not_lt_zero _ low).elim
  | fuel + 1, name, low => by
    funext ρ
    rw [bodyWeight, bodyWeight]
    beta_reduce
    cases found : lib.lookup name with
    | none => rfl
    | some t =>
      exact weigh_congr _ _ ρ t.body fun child present =>
        bodyWeight_stable lib rank descending fuel child
          (Nat.lt_of_lt_of_le (descending name t found child present) (Nat.le_of_lt_succ low))

/-- The weight of what `σ` puts in place of a name. -/
private def boundWeight (g : String → (String → Nat) → Nat) (ρ : String → Nat) (σ : Bindings)
    (name : String) : Nat :=
  match σ.lookup name with
  | some value => weigh g ρ value
  | none => ρ name

mutual

private theorem weigh_subst (g : String → (String → Nat) → Nat) (ρ : String → Nat) (σ : Bindings) :
    ∀ term, weigh g ρ (subst σ term) = weigh g (boundWeight g ρ σ) term
  | .num .. | .const .. => by simp [subst, weigh]
  | .var name => by
    simp only [subst, weigh, boundWeight]
    cases σ.lookup name <;> simp [weigh]
  | .node _ args | .array _ args => by simp only [subst, weigh, weighList_subst g ρ σ args]
  | .faq _ _ ranges body args => by
    simp only [subst, weigh, weighRanges_subst g ρ σ ranges, weigh_subst g ρ σ body,
      weighList_subst g ρ σ args]
  | .faqWhere _ _ ranges test body args | .faqJoin _ _ ranges _ test body args => by
    simp only [subst, weigh, weighRanges_subst g ρ σ ranges, weigh_subst g ρ σ test,
      weigh_subst g ρ σ body, weighList_subst g ρ σ args]
  | .apply _ bindings => by
    simp only [subst, weigh, weighBinds_subst g ρ σ bindings, funext (weighAt_subst g ρ σ bindings)]

private theorem weighList_subst (g : String → (String → Nat) → Nat) (ρ : String → Nat) (σ : Bindings) :
    ∀ args, weighList g ρ (substList σ args) = weighList g (boundWeight g ρ σ) args
  | [] => by simp [substList, weighList]
  | a :: rest => by simp only [substList, weighList, weigh_subst g ρ σ a, weighList_subst g ρ σ rest]

private theorem weighRanges_subst (g : String → (String → Nat) → Nat) (ρ : String → Nat)
    (σ : Bindings) : ∀ ranges, weighRanges g ρ (substRanges σ ranges) =
      weighRanges g (boundWeight g ρ σ) ranges
  | .nil => by simp [substRanges, weighRanges]
  | .cons _ args rest => by
    simp only [substRanges, weighRanges, weighList_subst g ρ σ args, weighRanges_subst g ρ σ rest]
  | .fromSet _ _ rest | .fromRagged _ _ _ rest => by
    simp only [substRanges, weighRanges, weighRanges_subst g ρ σ rest]

private theorem weighBinds_subst (g : String → (String → Nat) → Nat) (ρ : String → Nat)
    (σ : Bindings) : ∀ bindings, weighBinds g ρ (substBinds σ bindings) =
      weighBinds g (boundWeight g ρ σ) bindings
  | .nil => by simp [substBinds, weighBinds]
  | .cons _ value rest => by
    simp only [substBinds, weighBinds, weigh_subst g ρ σ value, weighBinds_subst g ρ σ rest]

private theorem weighAt_subst (g : String → (String → Nat) → Nat) (ρ : String → Nat)
    (σ : Bindings) : ∀ bindings s, weighAt g ρ (substBinds σ bindings) s =
      weighAt g (boundWeight g ρ σ) bindings s
  | .nil, _ => by simp [substBinds, weighAt]
  | .cons _ value rest, s => by
    simp only [substBinds, weighAt, weigh_subst g ρ σ value, weighAt_subst g ρ σ rest s]

end

private theorem boundWeight_toList (g : String → (String → Nat) → Nat) :
    ∀ (bindings : Binds) (name : String),
      boundWeight g (fun _ => 0) bindings.toList name = weighAt g (fun _ => 0) bindings name
  | .nil, _ => by simp [boundWeight, Binds.toList, weighAt]
  | .cons param value rest, name => by
    have ih := boundWeight_toList g rest name
    simp only [boundWeight, Binds.toList, List.lookup, weighAt] at ih ⊢
    cases name == param <;> simp [ih]

private theorem expand_eq_subst {t : Template} {σ : Bindings} {result : Ast}
    (expanded : expand t σ = .ok result) : result = subst σ t.body := by
  unfold expand at expanded
  split at expanded <;> try contradiction
  split at expanded <;> try contradiction
  exact (Except.ok.inj expanded).symm

section Decrease

variable (lib : List (String × Template)) (g : String → (String → Nat) → Nat) (mono : Monotone' g)
  (unfold : ∀ name t, lib.lookup name = some t → ∀ ρ, g name ρ = weigh g ρ t.body)

include mono unfold

mutual

private theorem weigh_step : ∀ {term next}, ExpandStep lib term next →
    weigh g (fun _ => 0) next < weigh g (fun _ => 0) term
  | .apply name bindings, _, step => by
    cases step with
    | call found expanded =>
      rw [expand_eq_subst expanded, weigh_subst, funext (boundWeight_toList g bindings)]
      simp only [weigh, unfold name _ found]
      omega
    | binding h =>
      have ⟨less, le⟩ := weighBinds_step h
      have := mono name _ _ le
      simp only [weigh]; omega
  | .node _ _, _, step | .array _ _, _, step => by
    cases step; rename_i h; simpa only [weigh] using weighList_step h
  | .faq .., _, step => by
    cases step <;> rename_i h <;> simp only [weigh]
    · have := weighRanges_step h; omega
    · have := weigh_step h; omega
    · have := weighList_step h; omega
  | .faqWhere .., _, step | .faqJoin .., _, step => by
    cases step <;> rename_i h <;> simp only [weigh]
    · have := weighRanges_step h; omega
    · have := weigh_step h; omega
    · have := weigh_step h; omega
    · have := weighList_step h; omega
  | .num .., _, step | .var _, _, step | .const _, _, step => by cases step

private theorem weighList_step : ∀ {args next}, ExpandStepList lib args next →
    weighList g (fun _ => 0) next < weighList g (fun _ => 0) args
  | [], _, step => by cases step
  | _ :: _, _, step => by
    cases step <;> rename_i h <;> simp only [weighList]
    · have := weigh_step h; omega
    · have := weighList_step h; omega

private theorem weighRanges_step : ∀ {ranges next}, ExpandStepRanges lib ranges next →
    weighRanges g (fun _ => 0) next < weighRanges g (fun _ => 0) ranges
  | .nil, _, step => by cases step
  | .cons .., _, step => by
    cases step <;> rename_i h <;> simp only [weighRanges]
    · have := weighList_step h; omega
    · have := weighRanges_step h; omega
  | .fromSet .., _, step | .fromRagged .., _, step => by
    cases step; rename_i h; simpa only [weighRanges] using weighRanges_step h

private theorem weighBinds_step : ∀ {bindings next}, ExpandStepBinds lib bindings next →
    weighBinds g (fun _ => 0) next < weighBinds g (fun _ => 0) bindings ∧
      ∀ s, weighAt g (fun _ => 0) next s ≤ weighAt g (fun _ => 0) bindings s
  | .nil, _, step => by cases step
  | .cons .., _, step => by
    cases step <;> rename_i h <;> simp only [weighBinds, weighAt]
    · have := weigh_step h
      exact ⟨by omega, fun s => by split <;> omega⟩
    · have ⟨less, le⟩ := weighBinds_step h
      exact ⟨by omega, fun s => by split; exacts [Nat.le_refl _, le s]⟩

end

end Decrease

/-- Every sequence of expansion steps terminates, from any tree, when no
definition reaches itself. References that are ill formed simply never step. -/
theorem expandStep_terminates (lib : List (String × Template)) (acyclic : AcyclicBodies lib) :
    WellFounded (fun next term => ExpandStep lib term next) := by
  obtain ⟨rank, bound, descending, bounded⟩ := ranked_of_acyclic lib acyclic
  have stable : bodyWeight lib (bound + 1) = bodyWeight lib bound :=
    funext fun name => (bodyWeight_stable lib rank descending bound name (bounded name)).symm
  refine Subrelation.wf ?_ (measure (weigh (bodyWeight lib bound) fun _ => 0)).wf
  intro next term step
  refine weigh_step lib _ (bodyWeight_mono lib bound) ?_ step
  intro name t found ρ
  rw [← congrFun (congrFun stable name) ρ, bodyWeight]
  simp only [found]

/-! ## Steps keep references well formed -/

private theorem toList_subst (σ : Bindings) : ∀ bindings : Binds,
    (substBinds σ bindings).toList = bindings.toList.map fun entry => (entry.1, subst σ entry.2)
  | .nil => rfl
  | .cons _ _ rest => by simp [substBinds, Binds.toList, toList_subst σ rest]

private theorem lookup_map (σ : Bindings) (name : String) : ∀ entries : Bindings,
    (entries.map fun entry => (entry.1, subst σ entry.2)).lookup name =
      (entries.lookup name).map (subst σ)
  | [] => rfl
  | (key, _) :: rest => by
    simp only [List.map, List.lookup, lookup_map σ name rest]
    cases name == key <;> rfl

mutual

/-- A property of calls holds after substitution when it holds for the bound
values' calls and for the tree's own calls with their bindings substituted. -/
private theorem calls_subst (σ : Bindings) (P : String → Binds → Prop)
    (values : ∀ name value, σ.lookup name = some value → ∀ c ∈ calls value, P c.1 c.2) :
    ∀ term, (∀ c ∈ calls term, P c.1 (substBinds σ c.2)) → ∀ c ∈ calls (subst σ term), P c.1 c.2
  | .num .., _ | .const .., _ => by simp [subst, calls]
  | .var name, _ => by
    rw [subst]
    split
    · rename_i value found; exact values name value found
    · simp [calls]
  | .node _ args, own | .array _ args, own => by
    simpa only [subst, calls] using callsList_subst σ P values args own
  | .faq _ _ ranges body args, own => by
    simp only [subst, calls, List.forall_mem_append] at own ⊢
    exact ⟨callsRanges_subst σ P values ranges own.1, calls_subst σ P values body own.2.1,
      callsList_subst σ P values args own.2.2⟩
  | .faqWhere _ _ ranges test body args, own | .faqJoin _ _ ranges _ test body args, own => by
    simp only [subst, calls, List.forall_mem_append] at own ⊢
    exact ⟨callsRanges_subst σ P values ranges own.1, calls_subst σ P values test own.2.1,
      calls_subst σ P values body own.2.2.1, callsList_subst σ P values args own.2.2.2⟩
  | .apply _ bindings, own => by
    simp only [subst, calls, List.forall_mem_cons] at own ⊢
    exact ⟨own.1, callsBinds_subst σ P values bindings own.2⟩

private theorem callsList_subst (σ : Bindings) (P : String → Binds → Prop)
    (values : ∀ name value, σ.lookup name = some value → ∀ c ∈ calls value, P c.1 c.2) :
    ∀ args, (∀ c ∈ callsList args, P c.1 (substBinds σ c.2)) →
      ∀ c ∈ callsList (substList σ args), P c.1 c.2
  | [], _ => by simp [substList, callsList]
  | a :: rest, own => by
    simp only [substList, callsList, List.forall_mem_append] at own ⊢
    exact ⟨calls_subst σ P values a own.1, callsList_subst σ P values rest own.2⟩

private theorem callsRanges_subst (σ : Bindings) (P : String → Binds → Prop)
    (values : ∀ name value, σ.lookup name = some value → ∀ c ∈ calls value, P c.1 c.2) :
    ∀ ranges, (∀ c ∈ callsRanges ranges, P c.1 (substBinds σ c.2)) →
      ∀ c ∈ callsRanges (substRanges σ ranges), P c.1 c.2
  | .nil, _ => by simp [substRanges, callsRanges]
  | .cons _ args rest, own => by
    simp only [substRanges, callsRanges, List.forall_mem_append] at own ⊢
    exact ⟨callsList_subst σ P values args own.1, callsRanges_subst σ P values rest own.2⟩
  | .fromSet _ _ rest, own | .fromRagged _ _ _ rest, own => by
    simpa only [substRanges, callsRanges] using callsRanges_subst σ P values rest own

private theorem callsBinds_subst (σ : Bindings) (P : String → Binds → Prop)
    (values : ∀ name value, σ.lookup name = some value → ∀ c ∈ calls value, P c.1 c.2) :
    ∀ bindings, (∀ c ∈ callsBinds bindings, P c.1 (substBinds σ c.2)) →
      ∀ c ∈ callsBinds (substBinds σ bindings), P c.1 c.2
  | .nil, _ => by simp [substBinds, callsBinds]
  | .cons _ value rest, own => by
    simp only [substBinds, callsBinds, List.forall_mem_append] at own ⊢
    exact ⟨calls_subst σ P values value own.1, callsBinds_subst σ P values rest own.2⟩

end

private theorem isReference_subst {σ : Bindings} {value : Ast} (reference : IsReference (subst σ value)) :
    IsReference value ∨ ∃ name bound, value = .var name ∧ σ.lookup name = some bound ∧ IsReference bound := by
  cases value with
  | apply => exact .inl trivial
  | var name =>
    rw [subst] at reference
    split at reference
    · rename_i bound found; exact .inr ⟨name, bound, rfl, found, reference⟩
    · exact reference.elim
  | _ => simp [subst, IsReference] at reference

/-- Substituting well-formed values into a definition's body leaves every
reference well formed. -/
private theorem callsFit_subst (lib : List (String × Template)) {name : String} {t : Template}
    (found : lib.lookup name = some t) (body : CallsFit lib t.body) (σ : Bindings)
    (values : ∀ param value, σ.lookup param = some value → CallsFit lib value)
    (fields : ∀ param value, σ.lookup param = some value → FillsField lib name param →
      ¬ IsReference value) : CallsFit lib (subst σ t.body) := by
  refine calls_subst σ (CallFits lib) values t.body fun c member => ?_
  obtain ⟨inner, innerFound, covers, literal⟩ := body c member
  have keys : (substBinds σ c.2).toList.map Prod.fst = c.2.toList.map Prod.fst := by
    simp [toList_subst, Function.comp_def]
  refine ⟨inner, innerFound, by simpa only [CoversParams, keys] using covers, ?_⟩
  intro target value bound fills reference
  rw [toList_subst, lookup_map] at bound
  obtain ⟨original, originalBound, rfl⟩ := Option.map_eq_some_iff.1 bound
  rcases isReference_subst reference with direct | ⟨param, supplied, rfl, suppliedBound, isRef⟩
  · exact literal target original originalBound fills direct
  · exact fields param supplied suppliedBound (.passed found member originalBound fills) isRef

private theorem callsFit_values (lib : List (String × Template)) : ∀ bindings : Binds,
    (∀ c ∈ callsBinds bindings, CallFits lib c.1 c.2) →
      ∀ param value, bindings.toList.lookup param = some value → CallsFit lib value
  | .nil, _, _, _, found => by simp [Binds.toList] at found
  | .cons _ head rest, fit, param, value, found => by
    simp only [callsBinds, List.forall_mem_append] at fit
    simp only [Binds.toList, List.lookup] at found
    split at found
    · exact Option.some.inj found ▸ fit.1
    · exact callsFit_values lib rest fit.2 param value found

private theorem binds_step (lib : List (String × Template)) : ∀ {bindings next : Binds},
    ExpandStepBinds lib bindings next →
      next.toList.map Prod.fst = bindings.toList.map Prod.fst ∧
        ∀ param value, next.toList.lookup param = some value →
          ∃ before, bindings.toList.lookup param = some before ∧
            (value = before ∨ ExpandStep lib before value)
  | .nil, _, step => by cases step
  | .cons param head rest, _, step => by
    cases step with
    | head h =>
      refine ⟨by simp [Binds.toList], fun name value found => ?_⟩
      simp only [Binds.toList, List.lookup] at found ⊢
      split at found
      · exact ⟨head, rfl, .inr (Option.some.inj found ▸ h)⟩
      · exact ⟨value, found, .inl rfl⟩
    | tail h =>
      have ⟨keys, relates⟩ := binds_step lib h
      refine ⟨by simp [Binds.toList, keys], fun name value found => ?_⟩
      simp only [Binds.toList, List.lookup] at found ⊢
      split at found
      · exact ⟨head, rfl, .inl (Option.some.inj found).symm⟩
      · exact relates name value found

private theorem notReference_step {lib : List (String × Template)} {value next : Ast}
    (plain : ¬ IsReference value) (step : ExpandStep lib value next) : ¬ IsReference next := by
  cases step <;> simp_all [IsReference]

section Fit

variable (lib : List (String × Template))
  (bodies : ∀ name t, lib.lookup name = some t → CallsFit lib t.body)

include bodies

mutual

private theorem calls_step : ∀ {term next}, ExpandStep lib term next →
    (∀ c ∈ calls term, CallFits lib c.1 c.2) → ∀ c ∈ calls next, CallFits lib c.1 c.2
  | .apply name bindings, _, step, fit => by
    simp only [calls, List.forall_mem_cons] at fit
    obtain ⟨⟨t, known, covers, literal⟩, inner⟩ := fit
    cases step with
    | call found expanded =>
      cases Option.some.inj (known.symm.trans found)
      rw [expand_eq_subst expanded]
      exact callsFit_subst lib found (bodies name _ found) _ (callsFit_values lib bindings inner) literal
    | binding h =>
      have ⟨keys, relates⟩ := binds_step lib h
      simp only [calls, List.forall_mem_cons]
      refine ⟨⟨t, known, by simpa only [CoversParams, keys] using covers, ?_⟩, callsBinds_step h inner⟩
      intro param value found fills
      obtain ⟨before, beforeFound, same | stepped⟩ := relates param value found
      · exact same ▸ literal param before beforeFound fills
      · exact notReference_step (literal param before beforeFound fills) stepped
  | .node _ _, _, step, fit | .array _ _, _, step, fit => by
    cases step; rename_i h; simpa only [calls] using callsList_step h fit
  | .faq .., _, step, fit => by
    simp only [calls, List.forall_mem_append] at fit
    cases step <;> rename_i h <;> simp only [calls, List.forall_mem_append]
    · exact ⟨callsRanges_step h fit.1, fit.2⟩
    · exact ⟨fit.1, calls_step h fit.2.1, fit.2.2⟩
    · exact ⟨fit.1, fit.2.1, callsList_step h fit.2.2⟩
  | .faqWhere .., _, step, fit | .faqJoin .., _, step, fit => by
    simp only [calls, List.forall_mem_append] at fit
    cases step <;> rename_i h <;> simp only [calls, List.forall_mem_append]
    · exact ⟨callsRanges_step h fit.1, fit.2⟩
    · exact ⟨fit.1, calls_step h fit.2.1, fit.2.2⟩
    · exact ⟨fit.1, fit.2.1, calls_step h fit.2.2.1, fit.2.2.2⟩
    · exact ⟨fit.1, fit.2.1, fit.2.2.1, callsList_step h fit.2.2.2⟩
  | .num .., _, step, _ | .var _, _, step, _ | .const _, _, step, _ => by cases step

private theorem callsList_step : ∀ {args next}, ExpandStepList lib args next →
    (∀ c ∈ callsList args, CallFits lib c.1 c.2) → ∀ c ∈ callsList next, CallFits lib c.1 c.2
  | [], _, step, _ => by cases step
  | _ :: _, _, step, fit => by
    simp only [callsList, List.forall_mem_append] at fit
    cases step <;> rename_i h <;> simp only [callsList, List.forall_mem_append]
    · exact ⟨calls_step h fit.1, fit.2⟩
    · exact ⟨fit.1, callsList_step h fit.2⟩

private theorem callsRanges_step : ∀ {ranges next}, ExpandStepRanges lib ranges next →
    (∀ c ∈ callsRanges ranges, CallFits lib c.1 c.2) → ∀ c ∈ callsRanges next, CallFits lib c.1 c.2
  | .nil, _, step, _ => by cases step
  | .cons .., _, step, fit => by
    simp only [callsRanges, List.forall_mem_append] at fit
    cases step <;> rename_i h <;> simp only [callsRanges, List.forall_mem_append]
    · exact ⟨callsList_step h fit.1, fit.2⟩
    · exact ⟨fit.1, callsRanges_step h fit.2⟩
  | .fromSet .., _, step, fit | .fromRagged .., _, step, fit => by
    cases step; rename_i h; simpa only [callsRanges] using callsRanges_step h fit

private theorem callsBinds_step : ∀ {bindings next}, ExpandStepBinds lib bindings next →
    (∀ c ∈ callsBinds bindings, CallFits lib c.1 c.2) → ∀ c ∈ callsBinds next, CallFits lib c.1 c.2
  | .nil, _, step, _ => by cases step
  | .cons .., _, step, fit => by
    simp only [callsBinds, List.forall_mem_append] at fit
    cases step <;> rename_i h <;> simp only [callsBinds, List.forall_mem_append]
    · exact ⟨calls_step h fit.1, fit.2⟩
    · exact ⟨fit.1, callsBinds_step h fit.2⟩

end

end Fit

/-! ## `expandRefs` succeeds on well-formed trees -/

mutual

private theorem referenceNames_eq_calls : ∀ term, referenceNames term = (calls term).map Prod.fst
  | .num .. | .var _ | .const _ => by simp [referenceNames, calls]
  | .node _ args | .array _ args => by simp only [referenceNames, calls, referenceNamesList_eq_calls args]
  | .faq _ _ ranges body args => by
    simp only [referenceNames, calls, List.map_append, referenceNamesRanges_eq_calls ranges,
      referenceNames_eq_calls body, referenceNamesList_eq_calls args]
  | .faqWhere _ _ ranges test body args | .faqJoin _ _ ranges _ test body args => by
    simp only [referenceNames, calls, List.map_append, referenceNamesRanges_eq_calls ranges,
      referenceNames_eq_calls test, referenceNames_eq_calls body, referenceNamesList_eq_calls args]
  | .apply _ bindings => by
    simp only [referenceNames, calls, List.map_cons, referenceNamesBinds_eq_calls bindings]

private theorem referenceNamesList_eq_calls :
    ∀ args, referenceNamesList args = (callsList args).map Prod.fst
  | [] => rfl
  | a :: rest => by
    simp only [referenceNamesList, callsList, List.map_append, referenceNames_eq_calls a,
      referenceNamesList_eq_calls rest]

private theorem referenceNamesRanges_eq_calls :
    ∀ ranges, referenceNamesRanges ranges = (callsRanges ranges).map Prod.fst
  | .nil => rfl
  | .cons _ args rest => by
    simp only [referenceNamesRanges, callsRanges, List.map_append, referenceNamesList_eq_calls args,
      referenceNamesRanges_eq_calls rest]
  | .fromSet _ _ rest | .fromRagged _ _ _ rest => by
    simp only [referenceNamesRanges, callsRanges, referenceNamesRanges_eq_calls rest]

private theorem referenceNamesBinds_eq_calls :
    ∀ bindings, referenceNamesBinds bindings = (callsBinds bindings).map Prod.fst
  | .nil => rfl
  | .cons _ value rest => by
    simp only [referenceNamesBinds, callsBinds, List.map_append, referenceNames_eq_calls value,
      referenceNamesBinds_eq_calls rest]

end

private theorem callsFit_of_free (lib : List (String × Template)) {term : Ast}
    (free : referenceNames term = []) : CallsFit lib term := by
  rw [referenceNames_eq_calls, List.map_eq_nil_iff] at free
  simp [CallsFit, free]

private theorem notReference_of_free {term : Ast} (free : referenceNames term = []) :
    ¬ IsReference term := by
  cases term <;> simp_all [IsReference, referenceNames]

private theorem bind_ok {α β : Type} {x : Except ExpandError α} {k : α → Except ExpandError β}
    {result : β} : (x >>= k) = .ok result ↔ ∃ value, x = .ok value ∧ k value = .ok result := by
  cases x <;> simp [bind, Except.bind]

private theorem pure_ok {α : Type} {value result : α} :
    (pure value : Except ExpandError α) = .ok result ↔ value = result := by
  simp [pure, Except.pure]

/-- The callback of `expandRefs` at each fuel. -/
private def onCall (lib : List (String × Template)) : Nat → String → Binds → Except ExpandError Ast
  | 0 => fun _ _ => .error .tooDeep
  | fuel + 1 => fun name bindings => match lib.lookup name with
    | none => .error (.unknownTemplate name)
    | some t => do expandRefs lib fuel (← expand t bindings.toList)

private theorem expandRefs_eq_walk (lib : List (String × Template)) (fuel : Nat) (term : Ast) :
    expandRefs lib fuel term = walkRefs (onCall lib fuel) term := by
  cases fuel <;> rfl

section Total

variable (f : String → Binds → Except ExpandError Ast)

/-- The callback answers a call, once its bindings are expanded, with a
reference-free tree. -/
private abbrev Answers (c : String × Binds) : Prop :=
  ∀ bindings, walkRefsBinds f c.2 = .ok bindings → referenceNamesBinds bindings = [] →
    ∃ result, f c.1 bindings = .ok result ∧ referenceNames result = []

mutual

private theorem walk_total : ∀ term, (∀ c ∈ calls term, Answers f c) →
    ∃ result, walkRefs f term = .ok result ∧ referenceNames result = []
  | .num .., _ | .var _, _ | .const _, _ => ⟨_, rfl, rfl⟩
  | .node _ args, answers | .array _ args, answers => by
    obtain ⟨args', runs, free⟩ := walkList_total args answers
    exact ⟨_, by simp only [walkRefs, bind_ok, pure_ok]; exact ⟨_, runs, rfl⟩,
      by simpa only [referenceNames] using free⟩
  | .faq _ _ ranges body args, answers => by
    simp only [calls, List.forall_mem_append] at answers
    obtain ⟨_, runs1, free1⟩ := walkRanges_total ranges answers.1
    obtain ⟨_, runs2, free2⟩ := walk_total body answers.2.1
    obtain ⟨_, runs3, free3⟩ := walkList_total args answers.2.2
    exact ⟨_, by simp only [walkRefs, bind_ok, pure_ok]; exact ⟨_, runs1, _, runs2, _, runs3, rfl⟩,
      by simp [referenceNames, free1, free2, free3]⟩
  | .faqWhere _ _ ranges test body args, answers | .faqJoin _ _ ranges _ test body args, answers => by
    simp only [calls, List.forall_mem_append] at answers
    obtain ⟨_, runs1, free1⟩ := walkRanges_total ranges answers.1
    obtain ⟨_, runs2, free2⟩ := walk_total test answers.2.1
    obtain ⟨_, runs3, free3⟩ := walk_total body answers.2.2.1
    obtain ⟨_, runs4, free4⟩ := walkList_total args answers.2.2.2
    exact ⟨_, by
      simp only [walkRefs, bind_ok, pure_ok]; exact ⟨_, runs1, _, runs2, _, runs3, _, runs4, rfl⟩,
      by simp [referenceNames, free1, free2, free3, free4]⟩
  | .apply name bindings, answers => by
    simp only [calls, List.forall_mem_cons] at answers
    obtain ⟨bindings', runs, free⟩ := walkBinds_total bindings answers.2
    obtain ⟨result, answer, resultFree⟩ := answers.1 bindings' runs free
    exact ⟨result, by simp only [walkRefs, bind_ok]; exact ⟨_, runs, answer⟩, resultFree⟩

private theorem walkList_total : ∀ args, (∀ c ∈ callsList args, Answers f c) →
    ∃ result, walkRefsList f args = .ok result ∧ referenceNamesList result = []
  | [], _ => ⟨_, rfl, rfl⟩
  | a :: rest, answers => by
    simp only [callsList, List.forall_mem_append] at answers
    obtain ⟨_, runs1, free1⟩ := walk_total a answers.1
    obtain ⟨_, runs2, free2⟩ := walkList_total rest answers.2
    exact ⟨_, by simp only [walkRefsList, bind_ok, pure_ok]; exact ⟨_, runs1, _, runs2, rfl⟩,
      by simp [referenceNamesList, free1, free2]⟩

private theorem walkRanges_total : ∀ ranges, (∀ c ∈ callsRanges ranges, Answers f c) →
    ∃ result, walkRefsRanges f ranges = .ok result ∧ referenceNamesRanges result = []
  | .nil, _ => ⟨_, rfl, rfl⟩
  | .cons _ args rest, answers => by
    simp only [callsRanges, List.forall_mem_append] at answers
    obtain ⟨_, runs1, free1⟩ := walkList_total args answers.1
    obtain ⟨_, runs2, free2⟩ := walkRanges_total rest answers.2
    exact ⟨_, by simp only [walkRefsRanges, bind_ok, pure_ok]; exact ⟨_, runs1, _, runs2, rfl⟩,
      by simp [referenceNamesRanges, free1, free2]⟩
  | .fromSet _ _ rest, answers | .fromRagged _ _ _ rest, answers => by
    obtain ⟨_, runs, free⟩ := walkRanges_total rest answers
    exact ⟨_, by simp only [walkRefsRanges, bind_ok, pure_ok]; exact ⟨_, runs, rfl⟩,
      by simpa only [referenceNamesRanges] using free⟩

private theorem walkBinds_total : ∀ bindings, (∀ c ∈ callsBinds bindings, Answers f c) →
    ∃ result, walkRefsBinds f bindings = .ok result ∧ referenceNamesBinds result = []
  | .nil, _ => ⟨_, rfl, rfl⟩
  | .cons _ value rest, answers => by
    simp only [callsBinds, List.forall_mem_append] at answers
    obtain ⟨_, runs1, free1⟩ := walk_total value answers.1
    obtain ⟨_, runs2, free2⟩ := walkBinds_total rest answers.2
    exact ⟨_, by simp only [walkRefsBinds, bind_ok, pure_ok]; exact ⟨_, runs1, _, runs2, rfl⟩,
      by simp [referenceNamesBinds, free1, free2]⟩

end

/-- Expanding the bindings keeps the keys and expands each value. -/
private theorem walkBinds_lookup : ∀ {bindings bindings' : Binds},
    walkRefsBinds f bindings = .ok bindings' →
      bindings'.toList.map Prod.fst = bindings.toList.map Prod.fst ∧
        ∀ name, (bindings.toList.lookup name = none ∧ bindings'.toList.lookup name = none) ∨
          ∃ value value', bindings.toList.lookup name = some value ∧
            bindings'.toList.lookup name = some value' ∧ walkRefs f value = .ok value'
  | .nil, _, runs => by
    cases Except.ok.inj runs
    exact ⟨rfl, fun _ => .inl ⟨rfl, rfl⟩⟩
  | .cons param value rest, _, runs => by
    simp only [walkRefsBinds, bind_ok, pure_ok] at runs
    obtain ⟨value', valueRuns, rest', restRuns, rfl⟩ := runs
    have ⟨keys, relates⟩ := walkBinds_lookup restRuns
    refine ⟨by simp [Binds.toList, keys], fun name => ?_⟩
    simp only [Binds.toList, List.lookup]
    cases name == param with
    | true => exact .inr ⟨value, value', rfl, rfl, valueRuns⟩
    | false => exact relates name

end Total

private theorem expand_of_covers {t : Template} {bindings : Binds} (covers : CoversParams t bindings) :
    expand t bindings.toList = .ok (subst bindings.toList t.body) := by
  obtain ⟨nodup, same⟩ := covers
  unfold expand
  have complete : t.params.find? (fun p => !(bindings.toList.any (·.1 == p))) = none := by
    simp only [List.find?_eq_none, Bool.not_eq_true, Bool.not_eq_false', List.any_eq_true, beq_iff_eq]
    intro param member
    obtain ⟨entry, present, rfl⟩ := List.mem_map.1 ((same param).2 member)
    exact ⟨entry, present, rfl⟩
  have exact' : bindings.toList.find? (fun b => !(t.params.contains b.1) ||
      decide (bindings.toList.countP (·.1 == b.1) ≠ 1)) = none := by
    simp only [List.find?_eq_none, Bool.not_eq_true, Bool.or_eq_false_iff, Bool.not_eq_false',
      List.contains_iff_mem, decide_eq_false_iff_not, not_not]
    intro entry member
    have key := List.mem_map_of_mem (f := Prod.fst) member
    refine ⟨(same _).1 key, ?_⟩
    have := List.count_eq_one_of_mem nodup key
    simpa [List.count, List.countP_map, Function.comp_def] using this
  simp only [complete, exact']

/-- `expandRefs` succeeds on a well-formed tree once its fuel exceeds every
reference's rank. -/
private theorem expandRefs_total (lib : List (String × Template)) (rank : String → Nat)
    (descending : RankedTemplateBodies lib rank)
    (bodies : ∀ name t, lib.lookup name = some t → CallsFit lib t.body) (fuel : Nat) :
    ∀ term, CallsFit lib term → (∀ name ∈ referenceNames term, rank name < fuel) →
      ∃ result, expandRefs lib fuel term = .ok result ∧ referenceNames result = [] := by
  induction fuel with
  | zero =>
    intro term _ low
    rw [expandRefs_eq_walk]
    refine walk_total _ term fun c member => ?_
    exact (Nat.not_lt_zero _ (low c.1
      (referenceNames_eq_calls term ▸ List.mem_map_of_mem member))).elim
  | succ fuel ih =>
    intro term fit low
    rw [expandRefs_eq_walk]
    refine walk_total _ term fun c member bindings runs free => ?_
    obtain ⟨t, found, covers, _⟩ := fit c member
    have keys := (walkBinds_lookup _ runs).1
    have covers' : CoversParams t bindings := by simpa only [CoversParams, keys] using covers
    have valuesFree := referenceNames_of_binding bindings free
    obtain ⟨result, resultRuns, resultFree⟩ := ih (subst bindings.toList t.body)
      (callsFit_subst lib found (bodies c.1 t found) _
        (fun p v h => callsFit_of_free lib (valuesFree p v h))
        (fun p v h _ => notReference_of_free (valuesFree p v h)))
      (by
        rw [referenceNames_subst _ valuesFree]
        intro child present
        have := low c.1 (referenceNames_eq_calls term ▸ List.mem_map_of_mem member)
        have := descending c.1 t found child present
        omega)
    refine ⟨result, ?_, resultFree⟩
    simp only [onCall, found, expand_of_covers covers', bind, Except.bind]
    exact resultRuns

/-! ## Expanding the bindings first changes nothing

`subst` into an expanded body is a different tree: a nested definition's free
name would be captured. What holds is that the bound values may be expanded
before or after they are substituted, except in a scalar field. -/

mutual

private theorem walk_of_free (f : String → Binds → Except ExpandError Ast) :
    ∀ term, referenceNames term = [] → walkRefs f term = .ok term
  | .num .., _ | .var _, _ | .const _, _ => rfl
  | .node _ args, free | .array _ args, free => by
    simp only [walkRefs, walkList_of_free f args free]; rfl
  | .faq _ _ ranges body args, free => by
    simp only [referenceNames, List.append_eq_nil_iff] at free
    simp only [walkRefs, walkRanges_of_free f ranges free.1, walk_of_free f body free.2.1,
      walkList_of_free f args free.2.2]
    rfl
  | .faqWhere _ _ ranges test body args, free | .faqJoin _ _ ranges _ test body args, free => by
    simp only [referenceNames, List.append_eq_nil_iff] at free
    simp only [walkRefs, walkRanges_of_free f ranges free.1, walk_of_free f test free.2.1,
      walk_of_free f body free.2.2.1, walkList_of_free f args free.2.2.2]
    rfl
  | .apply .., free => by simp [referenceNames] at free

private theorem walkList_of_free (f : String → Binds → Except ExpandError Ast) :
    ∀ args, referenceNamesList args = [] → walkRefsList f args = .ok args
  | [], _ => rfl
  | a :: rest, free => by
    simp only [referenceNamesList, List.append_eq_nil_iff] at free
    simp only [walkRefsList, walk_of_free f a free.1, walkList_of_free f rest free.2]
    rfl

private theorem walkRanges_of_free (f : String → Binds → Except ExpandError Ast) :
    ∀ ranges, referenceNamesRanges ranges = [] → walkRefsRanges f ranges = .ok ranges
  | .nil, _ => rfl
  | .cons _ args rest, free => by
    simp only [referenceNamesRanges, List.append_eq_nil_iff] at free
    simp only [walkRefsRanges, walkList_of_free f args free.1, walkRanges_of_free f rest free.2]
    rfl
  | .fromSet _ _ rest, free | .fromRagged _ _ _ rest, free => by
    simp only [walkRefsRanges, walkRanges_of_free f rest free]; rfl

end

private theorem walkBinds_of_free (f : String → Binds → Except ExpandError Ast) :
    ∀ bindings, referenceNamesBinds bindings = [] → walkRefsBinds f bindings = .ok bindings
  | .nil, _ => rfl
  | .cons _ value rest, free => by
    simp only [referenceNamesBinds, List.append_eq_nil_iff] at free
    simp only [walkRefsBinds, walk_of_free f value free.1, walkBinds_of_free f rest free.2]
    rfl

/-- Two substitutions fill the scalar field holding `name` alike. -/
private def FieldAgrees (σ τ : Bindings) (name : String) : Prop :=
  fieldSub σ name = fieldSub τ name ∧ shapeSub σ (.inr name) = shapeSub τ (.inr name)

private theorem fieldAgrees_of_expanded (f : String → Binds → Except ExpandError Ast)
    {σ τ : Bindings} {name : String} {value value' : Ast} (left : σ.lookup name = some value)
    (right : τ.lookup name = some value') (runs : walkRefs f value = .ok value')
    (plain : ¬ IsReference value) : FieldAgrees σ τ name := by
  cases value <;> simp only [walkRefs, bind_ok, pure_ok, Except.ok.injEq] at runs
  case apply => exact (plain trivial).elim
  case num => subst runs; simp [FieldAgrees, fieldSub, shapeSub, left, right]
  case var => subst runs; simp [FieldAgrees, fieldSub, shapeSub, left, right]
  case const => subst runs; simp [FieldAgrees, fieldSub, shapeSub, left, right]
  case node => obtain ⟨_, _, rfl⟩ := runs; simp [FieldAgrees, fieldSub, shapeSub, left, right]
  case array => obtain ⟨_, _, rfl⟩ := runs; simp [FieldAgrees, fieldSub, shapeSub, left, right]
  case faq =>
    obtain ⟨_, _, _, _, _, _, rfl⟩ := runs; simp [FieldAgrees, fieldSub, shapeSub, left, right]
  case faqWhere =>
    obtain ⟨_, _, _, _, _, _, _, _, rfl⟩ := runs
    simp [FieldAgrees, fieldSub, shapeSub, left, right]
  case faqJoin =>
    obtain ⟨_, _, _, _, _, _, _, _, rfl⟩ := runs
    simp [FieldAgrees, fieldSub, shapeSub, left, right]

private theorem mapNames_congr {f g : String → String} (gate : JoinGate)
    (same : ∀ name ∈ gate.names, f name = g name) : gate.mapNames f = gate.mapNames g := by
  have envelope : ∀ source : EnvelopeSource, (∀ name ∈ source.names, f name = g name) →
      source.mapNames f = source.mapNames g := by
    intro source h
    cases source <;> simp_all [EnvelopeSource.names, EnvelopeSource.mapNames]
  rcases gate with ⟨⟨l, ls⟩, ⟨r, rs⟩⟩ | ⟨⟨s, sf⟩, ⟨t, tf⟩, m, e⟩
  · cases ls <;> cases rs <;>
      simp_all [JoinGate.names, JoinGate.names.sideNames, JoinGate.mapNames, JoinPair.mapNames]
  · simp only [JoinGate.names, List.forall_mem_append, List.forall_mem_cons] at same
    simp only [JoinGate.mapNames, same.1.1, same.2.1, envelope sf same.1.2, envelope tf same.2.2]

private theorem outputs_congr {f g : String → String} (out : List OutputIndex)
    (same : ∀ name ∈ outputNames out, f name = g name) :
    out.map (fun i => i.mapSymbol f) = out.map (fun i => i.mapSymbol g) := by
  refine List.map_congr_left fun index member => ?_
  cases index with
  | singleton => rfl
  | symbol name =>
    have : name ∈ outputNames out := by
      simp only [outputNames, List.mem_filterMap]
      exact ⟨_, member, rfl⟩
    simp [OutputIndex.mapSymbol, same name this]

section Commute

variable (f : String → Binds → Except ExpandError Ast) (σ τ : Bindings)
  (values : ∀ name, (σ.lookup name = none ∧ τ.lookup name = none) ∨
    ∃ value value', σ.lookup name = some value ∧ τ.lookup name = some value' ∧
      walkRefs f value = walkRefs f value')

include values

mutual

private theorem walk_subst : ∀ term, (∀ name ∈ fieldNames term, FieldAgrees σ τ name) →
    walkRefs f (subst σ term) = walkRefs f (subst τ term)
  | .num .., _ | .const _, _ => by simp [subst]
  | .var name, _ => by
    rcases values name with ⟨left, right⟩ | ⟨_, _, left, right, same⟩ <;>
      simp only [subst, left, right]
    exact same
  | .node _ args, agree => by simp only [subst, walkRefs, walkList_subst args agree]
  | .array op args, agree => by
    simp only [fieldNames, List.forall_mem_append] at agree
    simp only [subst, walkRefs, walkList_subst args agree.2]
    congr 1; funext args'; congr 2
    cases op with
    | reshape dims =>
      simp only [ShapeOp.reshape.injEq]
      refine List.map_congr_left fun dim member => ?_
      cases dim with
      | inl => rfl
      | inr name =>
        exact (agree.1 name (List.mem_filterMap.2 ⟨_, member, rfl⟩)).2
    | broadcast fn => simp only [(agree.1 fn (List.mem_singleton.2 rfl)).1]
    | _ => rfl
  | .faq out red ranges body args, agree => by
    simp only [fieldNames, List.forall_mem_append, List.forall_mem_cons] at agree
    simp only [subst, walkRefs, agree.1.1.1, outputs_congr out fun n h => (agree.1.2 n h).1,
      walkRanges_subst ranges agree.2.1, walk_subst body agree.2.2.1, walkList_subst args agree.2.2.2]
  | .faqWhere out red ranges test body args, agree => by
    simp only [fieldNames, List.forall_mem_append, List.forall_mem_cons] at agree
    simp only [subst, walkRefs, agree.1.1.1, outputs_congr out fun n h => (agree.1.2 n h).1,
      walkRanges_subst ranges agree.2.1, walk_subst test agree.2.2.1,
      walk_subst body agree.2.2.2.1, walkList_subst args agree.2.2.2.2]
  | .faqJoin out red ranges gates test body args, agree => by
    simp only [fieldNames, List.forall_mem_append, List.forall_mem_cons] at agree
    have gatesSame : gates.map (JoinGate.mapNames (fieldSub σ)) =
        gates.map (JoinGate.mapNames (fieldSub τ)) :=
      List.map_congr_left fun gate member => mapNames_congr gate fun name present =>
        (agree.2.1 name (List.mem_flatMap.2 ⟨gate, member, present⟩)).1
    simp only [subst, walkRefs, agree.1.1.1, outputs_congr out fun n h => (agree.1.2 n h).1,
      gatesSame, walkRanges_subst ranges agree.2.2.1, walk_subst test agree.2.2.2.1,
      walk_subst body agree.2.2.2.2.1, walkList_subst args agree.2.2.2.2.2]
  | .apply _ bindings, agree => by simp only [subst, walkRefs, walkBinds_subst bindings agree]

private theorem walkList_subst : ∀ args, (∀ name ∈ fieldNamesList args, FieldAgrees σ τ name) →
    walkRefsList f (substList σ args) = walkRefsList f (substList τ args)
  | [], _ => rfl
  | a :: rest, agree => by
    simp only [fieldNamesList, List.forall_mem_append] at agree
    simp only [substList, walkRefsList, walk_subst a agree.1, walkList_subst rest agree.2]

private theorem walkRanges_subst :
    ∀ ranges, (∀ name ∈ fieldNamesRanges ranges, FieldAgrees σ τ name) →
      walkRefsRanges f (substRanges σ ranges) = walkRefsRanges f (substRanges τ ranges)
  | .nil, _ => rfl
  | .cons _ args rest, agree => by
    simp only [fieldNamesRanges, List.forall_mem_append] at agree
    simp only [substRanges, walkRefsRanges, walkList_subst args agree.1, walkRanges_subst rest agree.2]
  | .fromSet _ set rest, agree => by
    simp only [fieldNamesRanges, List.forall_mem_cons] at agree
    simp only [substRanges, walkRefsRanges, agree.1.1, walkRanges_subst rest agree.2]
  | .fromRagged _ set parents rest, agree => by
    simp only [fieldNamesRanges, List.forall_mem_append, List.forall_mem_cons] at agree
    simp only [substRanges, walkRefsRanges, agree.1.1.1,
      List.map_congr_left fun name member => (agree.1.2 name member).1, walkRanges_subst rest agree.2]

private theorem walkBinds_subst :
    ∀ bindings, (∀ name ∈ fieldNamesBinds bindings, FieldAgrees σ τ name) →
      walkRefsBinds f (substBinds σ bindings) = walkRefsBinds f (substBinds τ bindings)
  | .nil, _ => rfl
  | .cons _ value rest, agree => by
    simp only [fieldNamesBinds, List.forall_mem_append] at agree
    simp only [substBinds, walkRefsBinds, walk_subst value agree.1, walkBinds_subst rest agree.2]

end

end Commute

/-! ## A step preserves the expansion -/

section Preserve

variable (lib : List (String × Template)) (rank : String → Nat)
  (descending : RankedTemplateBodies lib rank)
  (bodies : ∀ name t, lib.lookup name = some t → CallsFit lib t.body)
  (fuel : Nat) (enough : ∀ name, rank name < fuel)

include descending bodies enough

/-- Replacing a reference at the root keeps the expansion. -/
private theorem walk_call {name : String} {bindings : Binds} {t : Template} {result : Ast}
    (fit : CallsFit lib (.apply name bindings)) (found : lib.lookup name = some t)
    (expanded : expand t bindings.toList = .ok result) :
    walkRefs (onCall lib fuel) (.apply name bindings) = walkRefs (onCall lib fuel) result := by
  cases fuel with
  | zero => exact (Nat.not_lt_zero _ (enough name)).elim
  | succ fuel =>
  simp only [CallsFit, calls, List.forall_mem_cons] at fit
  obtain ⟨⟨t', known, covers, literal⟩, inner⟩ := fit
  cases Option.some.inj (known.symm.trans found)
  obtain ⟨bindings', runs, free⟩ := walkBinds_total (onCall lib (fuel + 1)) bindings fun c member => by
    intro supplied suppliedRuns suppliedFree
    obtain ⟨whole, wholeRuns, wholeFree⟩ := expandRefs_total lib rank descending bodies (fuel + 1)
      (.apply c.1 supplied) (by
        obtain ⟨u, uFound, uCovers, _⟩ := inner c member
        have keys := (walkBinds_lookup _ suppliedRuns).1
        have none : callsBinds supplied = [] := by
          simpa [referenceNamesBinds_eq_calls] using suppliedFree
        simp only [CallsFit, calls, none, List.forall_mem_cons]
        exact ⟨⟨u, uFound, by simpa only [CoversParams, keys] using uCovers, fun p v h _ =>
          notReference_of_free (referenceNames_of_binding supplied suppliedFree p v h)⟩, by simp⟩)
      (fun name _ => enough name)
    refine ⟨whole, ?_, wholeFree⟩
    rw [expandRefs_eq_walk, walkRefs, walkBinds_of_free _ supplied suppliedFree] at wholeRuns
    exact wholeRuns
  have ⟨keys, relates⟩ := walkBinds_lookup _ runs
  have covers' : CoversParams t bindings' := by simpa only [CoversParams, keys] using covers
  have valuesFree := referenceNames_of_binding bindings' free
  obtain ⟨final, finalRuns, _⟩ := expandRefs_total lib rank descending bodies fuel
    (subst bindings'.toList t.body)
    (callsFit_subst lib found (bodies name t found) _
      (fun p v h => callsFit_of_free lib (valuesFree p v h))
      (fun p v h _ => notReference_of_free (valuesFree p v h)))
    (by
      rw [referenceNames_subst _ valuesFree]
      intro child present
      have := descending name t found child present
      have := enough name
      omega)
  have left : walkRefs (onCall lib (fuel + 1)) (.apply name bindings) = .ok final := by
    rw [walkRefs, runs]
    simp only [onCall, found, expand_of_covers covers', bind, Except.bind]
    exact finalRuns
  have right := expandRefs_of_le lib fuel (fuel + 1) (Nat.le_succ _) _ final finalRuns
  rw [left, expand_eq_subst expanded, ← right, expandRefs_eq_walk]
  symm
  apply walk_subst
  · intro param
    rcases relates param with none | ⟨value, value', before, after, valueRuns⟩
    · exact .inl none
    · exact .inr ⟨value, value', before, after, by
        rw [valueRuns, walk_of_free _ value' (valuesFree param value' after)]⟩
  · intro param field
    rcases relates param with ⟨before, after⟩ | ⟨value, value', before, after, valueRuns⟩
    · simp [FieldAgrees, fieldSub, shapeSub, before, after]
    · exact fieldAgrees_of_expanded _ before after valueRuns
        (literal param value before (.direct found field))

mutual

private theorem walk_step : ∀ {term next}, ExpandStep lib term next → CallsFit lib term →
    walkRefs (onCall lib fuel) term = walkRefs (onCall lib fuel) next
  | .apply _ _, _, step, fit => by
    cases step with
    | call found expanded => exact walk_call lib rank descending bodies fuel enough fit found expanded
    | binding h =>
      simp only [CallsFit, calls, List.forall_mem_cons] at fit
      simp only [walkRefs, walkBinds_step h fit.2]
  | .node _ _, _, step, fit | .array _ _, _, step, fit => by
    cases step; rename_i h; simp only [walkRefs, walkList_step h fit]
  | .faq .., _, step, fit => by
    simp only [CallsFit, calls, List.forall_mem_append] at fit
    cases step <;> rename_i h <;> simp only [walkRefs]
    · rw [walkRanges_step h fit.1]
    · rw [walk_step h fit.2.1]
    · rw [walkList_step h fit.2.2]
  | .faqWhere .., _, step, fit | .faqJoin .., _, step, fit => by
    simp only [CallsFit, calls, List.forall_mem_append] at fit
    cases step <;> rename_i h <;> simp only [walkRefs]
    · rw [walkRanges_step h fit.1]
    · rw [walk_step h fit.2.1]
    · rw [walk_step h fit.2.2.1]
    · rw [walkList_step h fit.2.2.2]
  | .num .., _, step, _ | .var _, _, step, _ | .const _, _, step, _ => by cases step

private theorem walkList_step : ∀ {args next}, ExpandStepList lib args next →
    (∀ c ∈ callsList args, CallFits lib c.1 c.2) →
      walkRefsList (onCall lib fuel) args = walkRefsList (onCall lib fuel) next
  | [], _, step, _ => by cases step
  | _ :: _, _, step, fit => by
    simp only [callsList, List.forall_mem_append] at fit
    cases step <;> rename_i h <;> simp only [walkRefsList]
    · rw [walk_step h fit.1]
    · rw [walkList_step h fit.2]

private theorem walkRanges_step : ∀ {ranges next}, ExpandStepRanges lib ranges next →
    (∀ c ∈ callsRanges ranges, CallFits lib c.1 c.2) →
      walkRefsRanges (onCall lib fuel) ranges = walkRefsRanges (onCall lib fuel) next
  | .nil, _, step, _ => by cases step
  | .cons .., _, step, fit => by
    simp only [callsRanges, List.forall_mem_append] at fit
    cases step <;> rename_i h <;> simp only [walkRefsRanges]
    · rw [walkList_step h fit.1]
    · rw [walkRanges_step h fit.2]
  | .fromSet .., _, step, fit | .fromRagged .., _, step, fit => by
    cases step; rename_i h; simp only [walkRefsRanges, walkRanges_step h fit]

private theorem walkBinds_step : ∀ {bindings next}, ExpandStepBinds lib bindings next →
    (∀ c ∈ callsBinds bindings, CallFits lib c.1 c.2) →
      walkRefsBinds (onCall lib fuel) bindings = walkRefsBinds (onCall lib fuel) next
  | .nil, _, step, _ => by cases step
  | .cons .., _, step, fit => by
    simp only [callsBinds, List.forall_mem_append] at fit
    cases step <;> rename_i h <;> simp only [walkRefsBinds]
    · rw [walk_step h fit.1]
    · rw [walkBinds_step h fit.2]

end

end Preserve

/-! ## A tree without steps has no references -/

section Progress

variable (lib : List (String × Template))

mutual

private theorem step_or_free : ∀ term, CallsFit lib term →
    (∃ next, ExpandStep lib term next) ∨ referenceNames term = []
  | .num .., _ | .var _, _ | .const _, _ => .inr rfl
  | .node _ args, fit =>
    (stepList_or_free args fit).imp (fun ⟨_, h⟩ => ⟨_, .node h⟩) id
  | .array _ args, fit =>
    (stepList_or_free args fit).imp (fun ⟨_, h⟩ => ⟨_, .array h⟩) id
  | .faq _ _ ranges body args, fit => by
    simp only [CallsFit, calls, List.forall_mem_append] at fit
    rcases stepRanges_or_free ranges fit.1 with ⟨_, h⟩ | free1
    · exact .inl ⟨_, .faqRanges h⟩
    rcases step_or_free body fit.2.1 with ⟨_, h⟩ | free2
    · exact .inl ⟨_, .faqBody h⟩
    rcases stepList_or_free args fit.2.2 with ⟨_, h⟩ | free3
    · exact .inl ⟨_, .faqArgs h⟩
    exact .inr (by simp [referenceNames, free1, free2, free3])
  | .faqWhere _ _ ranges test body args, fit => by
    simp only [CallsFit, calls, List.forall_mem_append] at fit
    rcases stepRanges_or_free ranges fit.1 with ⟨_, h⟩ | free1
    · exact .inl ⟨_, .whereRanges h⟩
    rcases step_or_free test fit.2.1 with ⟨_, h⟩ | free2
    · exact .inl ⟨_, .whereTest h⟩
    rcases step_or_free body fit.2.2.1 with ⟨_, h⟩ | free3
    · exact .inl ⟨_, .whereBody h⟩
    rcases stepList_or_free args fit.2.2.2 with ⟨_, h⟩ | free4
    · exact .inl ⟨_, .whereArgs h⟩
    exact .inr (by simp [referenceNames, free1, free2, free3, free4])
  | .faqJoin _ _ ranges _ test body args, fit => by
    simp only [CallsFit, calls, List.forall_mem_append] at fit
    rcases stepRanges_or_free ranges fit.1 with ⟨_, h⟩ | free1
    · exact .inl ⟨_, .joinRanges h⟩
    rcases step_or_free test fit.2.1 with ⟨_, h⟩ | free2
    · exact .inl ⟨_, .joinTest h⟩
    rcases step_or_free body fit.2.2.1 with ⟨_, h⟩ | free3
    · exact .inl ⟨_, .joinBody h⟩
    rcases stepList_or_free args fit.2.2.2 with ⟨_, h⟩ | free4
    · exact .inl ⟨_, .joinArgs h⟩
    exact .inr (by simp [referenceNames, free1, free2, free3, free4])
  | .apply name bindings, fit => by
    obtain ⟨t, found, covers, _⟩ := fit (name, bindings) (by simp [calls])
    exact .inl ⟨_, .call found (expand_of_covers covers)⟩

private theorem stepList_or_free : ∀ args, (∀ c ∈ callsList args, CallFits lib c.1 c.2) →
    (∃ next, ExpandStepList lib args next) ∨ referenceNamesList args = []
  | [], _ => .inr rfl
  | a :: rest, fit => by
    simp only [callsList, List.forall_mem_append] at fit
    rcases step_or_free a fit.1 with ⟨_, h⟩ | free1
    · exact .inl ⟨_, .head h⟩
    rcases stepList_or_free rest fit.2 with ⟨_, h⟩ | free2
    · exact .inl ⟨_, .tail h⟩
    exact .inr (by simp [referenceNamesList, free1, free2])

private theorem stepRanges_or_free : ∀ ranges, (∀ c ∈ callsRanges ranges, CallFits lib c.1 c.2) →
    (∃ next, ExpandStepRanges lib ranges next) ∨ referenceNamesRanges ranges = []
  | .nil, _ => .inr rfl
  | .cons _ args rest, fit => by
    simp only [callsRanges, List.forall_mem_append] at fit
    rcases stepList_or_free args fit.1 with ⟨_, h⟩ | free1
    · exact .inl ⟨_, .tuple h⟩
    rcases stepRanges_or_free rest fit.2 with ⟨_, h⟩ | free2
    · exact .inl ⟨_, .tail h⟩
    exact .inr (by simp [referenceNamesRanges, free1, free2])
  | .fromSet _ _ rest, fit =>
    (stepRanges_or_free rest fit).imp (fun ⟨_, h⟩ => ⟨_, .fromSet h⟩) id
  | .fromRagged _ _ _ rest, fit =>
    (stepRanges_or_free rest fit).imp (fun ⟨_, h⟩ => ⟨_, .fromRagged h⟩) id

end

end Progress

/-! ## Order independence -/

private theorem steps_keep (lib : List (String × Template)) (rank : String → Nat)
    (descending : RankedTemplateBodies lib rank)
    (bodies : ∀ name t, lib.lookup name = some t → CallsFit lib t.body)
    (fuel : Nat) (enough : ∀ name, rank name < fuel) {term next : Ast} (fit : CallsFit lib term)
    (steps : ReflTransGen (ExpandStep lib) term next) :
    CallsFit lib next ∧ expandRefs lib fuel next = expandRefs lib fuel term := by
  induction steps with
  | refl => exact ⟨fit, rfl⟩
  | tail _ step ih =>
    refine ⟨calls_step lib bodies step ih.1, ?_⟩
    rw [← ih.2, expandRefs_eq_walk, expandRefs_eq_walk]
    exact (walk_step lib rank descending bodies fuel enough step ih.1).symm

private theorem reaches_free (lib : List (String × Template)) (library : ExpandableLibrary lib)
    (term : Ast) : CallsFit lib term →
      ∃ final, ReflTransGen (ExpandStep lib) term final ∧ referenceNames final = [] := by
  induction term using (expandStep_terminates lib library.acyclic).induction with
  | _ term ih =>
    intro fit
    rcases step_or_free lib term fit with ⟨next, step⟩ | free
    · obtain ⟨final, steps, free⟩ := ih next step (calls_step lib library.bodies step fit)
      exact ⟨final, .head step steps, free⟩
    · exact ⟨term, .refl, free⟩

/-- §9.6.4 rule 2: the result of expansion is order-independent. Given
`ExpandableLibrary lib` and `CallsFit lib term`, there is one reference-free tree which
`expandRefs` returns at every large enough fuel, which every sequence of steps
that can go no further ends in, and which every unfinished sequence still
reaches. Steps replace references of the document's own tree and never edit a
stored definition. -/
theorem expandRefs_order_independent (lib : List (String × Template))
    (library : ExpandableLibrary lib) (term : Ast) (fit : CallsFit lib term) :
    ∃ result, referenceNames result = [] ∧
      (∃ fuel, ∀ larger, fuel ≤ larger → expandRefs lib larger term = .ok result) ∧
      (∀ final, ReflTransGen (ExpandStep lib) term final →
        (∀ next, ¬ ExpandStep lib final next) → final = result) ∧
      ∀ middle, ReflTransGen (ExpandStep lib) term middle →
        ReflTransGen (ExpandStep lib) middle result := by
  obtain ⟨rank, bound, descending, bounded⟩ := ranked_of_acyclic lib library.acyclic
  obtain ⟨result, runs, free⟩ := expandRefs_total lib rank descending library.bodies bound term fit
    fun name _ => bounded name
  have ends : ∀ final, ReflTransGen (ExpandStep lib) term final → referenceNames final = [] →
      final = result := by
    intro final steps finalFree
    have kept := (steps_keep lib rank descending library.bodies bound bounded fit steps).2
    rw [runs, expandRefs_eq_walk, walk_of_free _ final finalFree] at kept
    exact Except.ok.inj kept
  refine ⟨result, free, ⟨bound, fun larger le => expandRefs_of_le lib bound larger le term result runs⟩,
    fun final steps stuck => ?_, fun middle steps => ?_⟩
  all_goals have fitNext := (steps_keep lib rank descending library.bodies bound bounded fit steps).1
  · rcases step_or_free lib final fitNext with ⟨next, step⟩ | finalFree
    · exact (stuck next step).elim
    · exact ends final steps finalFree
  · obtain ⟨final, more, finalFree⟩ := reaches_free lib library middle fitNext
    exact ends final (steps.trans more) finalFree ▸ more

/-- Any two partial expansions of one tree can be continued to a common tree. -/
theorem expandStep_confluent (lib : List (String × Template)) (library : ExpandableLibrary lib)
    (term left right : Ast) (fit : CallsFit lib term)
    (toLeft : ReflTransGen (ExpandStep lib) term left)
    (toRight : ReflTransGen (ExpandStep lib) term right) :
    Join (ReflTransGen (ExpandStep lib)) left right := by
  obtain ⟨result, _, _, _, reach⟩ := expandRefs_order_independent lib library term fit
  exact ⟨result, reach left toLeft, reach right toRight⟩

/-! ## Why the hypotheses are needed -/

/-- The literal requirement on scalar fields is needed. `outer(S)` ranges over
the index set `S`, and `inner()` is the bare name `set`. Binding `S` to
`inner()` gives the range `set` when `inner()` is expanded first. When `outer`
is expanded first the field receives a reference, which is no index-set name,
and the range has none. Both trees are reference-free. -/
theorem scalarField_reference_order_matters (outer inner set : String) (different : outer ≠ inner)
    (nonempty : set ≠ "") :
    let lib : List (String × Template) :=
      [(outer, ⟨["S"], .faq [] "+" (.fromSet "k" "S" .nil) (.num 1 0) []⟩), (inner, ⟨[], .var set⟩)]
    let term := Ast.apply outer (.cons "S" (.apply inner .nil) .nil)
    AcyclicBodies lib ∧ ∃ left right, ReflTransGen (ExpandStep lib) term left ∧
      ReflTransGen (ExpandStep lib) term right ∧ referenceNames left = [] ∧
      referenceNames right = [] ∧ left ≠ right := by
  intro lib term
  have innerFound : lib.lookup inner = some ⟨[], .var set⟩ := by
    simp [lib, List.lookup, beq_eq_false_iff_ne.2 different.symm]
  have outerFound : lib.lookup outer =
      some ⟨["S"], .faq [] "+" (.fromSet "k" "S" .nil) (.num 1 0) []⟩ := by
    simp [lib, List.lookup]
  refine ⟨acyclicBodies_of_ranked lib (fun _ => 0) ?_,
    .faq [] "+" (.fromSet "k" "" .nil) (.num 1 0) [],
    .faq [] "+" (.fromSet "k" set .nil) (.num 1 0) [], ?_, ?_, rfl, rfl, by simpa using nonempty.symm⟩
  · intro name t found child present
    have member := mem_of_lookup name t lib found
    simp only [lib, List.mem_cons, Prod.mk.injEq, List.not_mem_nil, or_false] at member
    rcases member with ⟨_, rfl⟩ | ⟨_, rfl⟩ <;>
      simp [referenceNames, referenceNamesRanges, referenceNamesList] at present
  · exact .single (.call outerFound rfl)
  · exact .head (.binding (.head (.call innerFound rfl))) (.single (.call outerFound rfl))

/-- The checks apply to a binding that the called body never reads. Here `outer`
drops its argument, a reference to no definition. Expanding `outer` first makes
the error vanish, while `expandRefs`, which expands bindings first, reports it. -/
theorem dropped_argument_order_matters (outer missing : String) (different : outer ≠ missing) :
    let lib : List (String × Template) := [(outer, ⟨["p"], .num 0 0⟩)]
    let term := Ast.apply outer (.cons "p" (.apply missing .nil) .nil)
    ExpandStep lib term (.num 0 0) ∧
      ∀ fuel, expandRefs lib (fuel + 1) term = .error (.unknownTemplate missing) := by
  intro lib term
  refine ⟨.call (t := ⟨["p"], .num 0 0⟩) (by simp [lib, List.lookup]) rfl, fun fuel => ?_⟩
  simp [lib, term, expandRefs, walkRefs, walkRefsBinds, List.lookup,
    beq_eq_false_iff_ne.2 different.symm, bind, Except.bind]

/-! ## An instance

`total(S, v)` sums `v` over the index set `S`, `square(q)` is `q * q`, and
`outer(p)` is `total("cells", square(p))`. In `outer(square(x))` references are
nested in a body and in a binding, `p` is used twice after expansion, and a
scalar field takes a parameter. -/

namespace ExpansionOrderExample

def lib : List (String × Template) :=
  [("total", ⟨["S", "v"], .faq [] "+" (.fromSet "k" "S" .nil) (.var "v") []⟩),
   ("square", ⟨["q"], .node "*" [.var "q", .var "q"]⟩),
   ("outer", ⟨["p"], .apply "total" (.cons "S" (.var "cells")
     (.cons "v" (.apply "square" (.cons "q" (.var "p") .nil)) .nil))⟩)]

def term : Ast := .apply "outer" (.cons "p" (.apply "square" (.cons "q" (.var "x") .nil)) .nil)

private def rank (name : String) : Nat := if name = "outer" then 1 else 0

private theorem known {name : String} {t : Template} (found : lib.lookup name = some t) :
    (name, t) ∈ lib := mem_of_lookup name t lib found

private theorem acyclic : AcyclicBodies lib := by
  refine acyclicBodies_of_ranked lib rank fun name t found child present => ?_
  have member := known found
  simp only [lib, List.mem_cons, Prod.mk.injEq, List.not_mem_nil, or_false] at member
  rcases member with ⟨rfl, rfl⟩ | ⟨rfl, rfl⟩ | ⟨rfl, rfl⟩ <;>
    simp [referenceNames, referenceNamesRanges, referenceNamesList, referenceNamesBinds] at present
  rcases present with rfl | rfl <;> decide

/-- Of the parameters, only `S` of `total` fills a scalar field. The other two
names are literals of the bodies. -/
private theorem fills {name param : String} (h : FillsField lib name param) :
    name = "total" ∧ param = "S" ∨ param = "+" ∨ param = "cells" := by
  induction h with
  | direct found field =>
    have member := known found
    simp only [lib, List.mem_cons, Prod.mk.injEq, List.not_mem_nil, or_false] at member
    rcases member with ⟨rfl, rfl⟩ | ⟨rfl, rfl⟩ | ⟨rfl, rfl⟩ <;>
      simp [fieldNames, fieldNamesRanges, fieldNamesList, fieldNamesBinds, outputNames] at field ⊢
    tauto
  | passed found call value _ ih =>
    have member := known found
    simp only [lib, List.mem_cons, Prod.mk.injEq, List.not_mem_nil, or_false] at member
    rcases member with ⟨rfl, rfl⟩ | ⟨rfl, rfl⟩ | ⟨rfl, rfl⟩ <;>
      simp [calls, callsRanges, callsList, callsBinds] at call
    rcases call with ⟨rfl, rfl⟩ | ⟨rfl, rfl⟩ <;> rcases ih with ⟨h, rfl⟩ | rfl | rfl <;>
      simp_all [Binds.toList, List.lookup]

private theorem square_fits (value : Ast) : CallFits lib "square" (.cons "q" value .nil) := by
  refine ⟨_, rfl, by simp [CoversParams, Binds.toList], fun param v bound h => ?_⟩
  rcases fills h with ⟨h, _⟩ | rfl | rfl <;> simp_all [Binds.toList, List.lookup]

theorem library : ExpandableLibrary lib := by
  refine ⟨acyclic, fun name t found => ?_⟩
  have member := known found
  simp only [lib, List.mem_cons, Prod.mk.injEq, List.not_mem_nil, or_false] at member
  rcases member with ⟨rfl, rfl⟩ | ⟨rfl, rfl⟩ | ⟨rfl, rfl⟩
  · simp [CallsFit, calls, callsRanges, callsList]
  · simp [CallsFit, calls, callsList]
  · simp only [CallsFit, calls, callsBinds, List.nil_append, List.append_nil, List.forall_mem_cons]
    refine ⟨⟨_, rfl, by simp [CoversParams, Binds.toList], fun param v bound h => ?_⟩,
      square_fits _, by simp⟩
    rcases fills h with ⟨_, rfl⟩ | rfl | rfl
    · cases bound; exact id
    all_goals simp [Binds.toList, List.lookup] at bound

theorem fit : CallsFit lib term := by
  simp only [CallsFit, term, calls, callsBinds, List.append_nil, List.forall_mem_cons]
  refine ⟨⟨_, rfl, by simp [CoversParams, Binds.toList], fun param v bound h => ?_⟩,
    square_fits _, by simp⟩
  rcases fills h with ⟨h, _⟩ | rfl | rfl <;> simp_all [Binds.toList, List.lookup]

/-- The two references of `term` can be replaced in either order. The trees
after one step differ, and both sequences end in the same reference-free tree. -/
theorem two_orders : ∃ left right result, ExpandStep lib term left ∧ ExpandStep lib term right ∧
    left ≠ right ∧ ReflTransGen (ExpandStep lib) left result ∧
    ReflTransGen (ExpandStep lib) right result ∧ referenceNames result = [] := by
  obtain ⟨result, free, _, _, reach⟩ := expandRefs_order_independent lib library term fit
  have outerFirst : ExpandStep lib term _ := .call rfl rfl
  have innerFirst : ExpandStep lib term _ := .binding (.head (.call rfl rfl))
  exact ⟨_, _, result, outerFirst, innerFirst, by simp [subst], reach _ (.single outerFirst),
    reach _ (.single innerFirst), free⟩

end ExpansionOrderExample

end Esm.Expr
