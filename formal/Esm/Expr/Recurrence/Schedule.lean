import Esm.Expr.Recurrence.Sweep

/-!
# Schedules of a sweep

What a sweep computes, for any cell evaluator that only depends on the published
cells it reads. A schedule is a list of batches. The cells of a batch are all
computed from the earlier batches; the sequential sweep is the schedule of
one-cell batches.
-/

namespace Esm.Expr.Recurrence

variable {β ε : Type}

/-- The cells of `cells` in `published`, and those of `start` elsewhere. -/
def Store.within (start cells : Store β) (published : List Position) : Store β :=
  fun q => if q ∈ published then cells q else start q

/-- Nothing published. -/
def Store.empty : Store β := fun _ => none

private theorem batch_ok_iff (value : Store β → Position → Except ε β) (start after : Store β) :
    ∀ (batch : List Position) (acc : Store β), batch.Nodup →
      (runBatch value start acc batch = .ok after ↔
        (∀ p ∈ batch, ∃ v, after p = some v ∧ value start p = .ok v) ∧ ∀ q ∉ batch, after q = acc q)
  | [], acc, _ => by
    have empty : runBatch value start acc [] = .ok acc := rfl
    rw [empty]
    simp only [Except.ok.injEq, List.not_mem_nil, false_implies, implies_true, true_and,
      not_false_eq_true, forall_const]
    exact ⟨fun h q => by rw [h], fun h => (funext h).symm⟩
  | p :: rest, acc, nodup => by
    obtain ⟨fresh, nodup⟩ := List.nodup_cons.mp nodup
    cases computed : value start p with
    | error e =>
      constructor
      · intro h
        simp [runBatch, List.mapM_cons, computed, bind, Except.bind] at h
      · intro h
        obtain ⟨v, _, h⟩ := h.1 p (by simp)
        rw [computed] at h
        cases h
    | ok v =>
      have ih := batch_ok_iff value start after rest (acc.publish p v) nodup
      have step : runBatch value start acc (p :: rest) =
          runBatch value start (acc.publish p v) rest := by
        rw [runBatch, runBatch, List.mapM_cons, computed]
        generalize (rest.mapM fun p => do return (p, ← value start p) :
          Except ε (List (Position × β))) = tail
        cases tail <;> rfl
      rw [step, ih]
      constructor
      · rintro ⟨values, others⟩
        have here : after p = some v := by rw [others p fresh]; simp [Store.publish]
        refine ⟨?_, fun q h => ?_⟩
        · intro q h
          rcases List.mem_cons.mp h with rfl | h
          · exact ⟨v, here, computed⟩
          · exact values q h
        · simp only [List.mem_cons, not_or] at h
          rw [others q h.2]
          simp [Store.publish, h.1]
      · rintro ⟨values, others⟩
        refine ⟨fun q h => values q (by simp [h]), fun q h => ?_⟩
        by_cases eq : q = p
        · subst eq
          obtain ⟨w, stored, h⟩ := values q (by simp)
          rw [computed] at h
          cases h
          simp [Store.publish, stored]
        · simp [Store.publish, eq, others q (by simp [eq, h])]

/-- A schedule succeeds with `after` exactly when every scheduled cell of `after`
is what its evaluator gives on the cells of the earlier batches. -/
theorem sweepBatches_ok_iff (value : Store β → Position → Except ε β) (after : Store β) :
    ∀ (batches : List (List Position)) (start : Store β), batches.flatten.Nodup →
      (sweepBatches value batches start = .ok after ↔
        (∀ q ∉ batches.flatten, after q = start q) ∧
          ∀ before batch rest, batches = before ++ batch :: rest → ∀ p ∈ batch,
            ∃ v, after p = some v ∧ value (start.within after before.flatten) p = .ok v)
  | [], start, _ => by
    simp only [sweepBatches, Except.ok.injEq, List.flatten_nil, List.not_mem_nil, not_false_eq_true,
      forall_const, List.nil_eq, List.append_eq_nil_iff, reduceCtorEq, and_false, false_implies,
      and_true]
    exact ⟨fun h q => by rw [h], fun h => (funext h).symm⟩
  | first :: rest, start, nodup => by
    rw [List.flatten_cons, List.nodup_append] at nodup
    obtain ⟨firstNodup, restNodup, disjoint⟩ := nodup
    rw [sweepBatches]
    constructor
    · intro h
      cases middle : runBatch value start start first with
      | error e => rw [middle] at h; cases h
      | ok mid =>
        rw [middle] at h
        obtain ⟨values, others⟩ := (batch_ok_iff value start mid first start firstNodup).mp middle
        obtain ⟨kept, later⟩ := (sweepBatches_ok_iff value after rest mid restNodup).mp h
        have keptFirst : ∀ q ∈ first, after q = mid q := fun q h =>
          kept q fun h' => disjoint q h q h' rfl
        refine ⟨fun q h => ?_, ?_⟩
        · simp only [List.flatten_cons, List.mem_append, not_or] at h
          rw [kept q h.2, others q h.1]
        · intro before batch tail split p member
          cases before with
          | nil =>
            obtain ⟨rfl, rfl⟩ := List.cons.inj split
            obtain ⟨v, stored, computed⟩ := values p member
            refine ⟨v, (keptFirst p member).trans stored, ?_⟩
            have eq : start.within after [].flatten = start := by funext q; simp [Store.within]
            rwa [eq]
          | cons head before =>
            obtain ⟨rfl, tailSplit⟩ := List.cons.inj split
            obtain ⟨v, stored, computed⟩ := later before batch tail tailSplit p member
            refine ⟨v, stored, ?_⟩
            have eq : start.within after (first :: before).flatten = mid.within after before.flatten := by
              funext q
              simp only [Store.within, List.flatten_cons, List.mem_append]
              by_cases inBefore : q ∈ before.flatten
              · simp [inBefore]
              · by_cases inFirst : q ∈ first
                · simp [inBefore, inFirst, keptFirst q inFirst]
                · simp [inBefore, inFirst, others q inFirst]
            rwa [eq]
    · rintro ⟨kept, values⟩
      have middle := (batch_ok_iff value start (start.within after first) first start firstNodup).mpr
        ⟨fun p h => by
          obtain ⟨v, stored, computed⟩ := values [] first rest rfl p h
          refine ⟨v, by simp [Store.within, h, stored], ?_⟩
          have eq : start.within after [].flatten = start := by funext q; simp [Store.within]
          rwa [eq] at computed,
        fun q h => by simp [Store.within, h]⟩
      rw [middle]
      refine (sweepBatches_ok_iff value after rest _ restNodup).mpr ⟨fun q h => ?_, ?_⟩
      · by_cases inFirst : q ∈ first
        · simp [Store.within, inFirst]
        · simp only [Store.within, inFirst, ite_false]
          exact kept q (by simp [inFirst, h])
      · intro before batch tail split p member
        obtain ⟨v, stored, computed⟩ := values (first :: before) batch tail (by simp [split]) p member
        refine ⟨v, stored, ?_⟩
        have eq : (start.within after first).within after before.flatten =
            start.within after (first :: before).flatten := by
          funext q
          simp only [Store.within, List.flatten_cons, List.mem_append]
          by_cases inBefore : q ∈ before.flatten <;> by_cases inFirst : q ∈ first <;>
            simp [inBefore, inFirst]
        rwa [eq]

/-- The sequential sweep is the schedule of one-cell batches. -/
theorem sweep_eq_batches (value : Store β → Position → Except ε β) :
    ∀ (order : List Position) (start : Store β),
      sweep value order start = sweepBatches value (order.map ([·])) start
  | [], _ => rfl
  | p :: rest, start => by
    simp only [sweep, List.map_cons, sweepBatches, runBatch, List.mapM_cons, List.mapM_nil]
    cases h : value start p with
    | error e => simp [bind, Except.bind]
    | ok v =>
      simp only [bind, Except.bind, pure, Except.pure, List.foldl_cons, List.foldl_nil]
      exact sweep_eq_batches value rest _

private theorem flatten_singletons (order : List Position) : (order.map ([·])).flatten = order := by
  induction order with
  | nil => rfl
  | cons p rest ih => simp [ih]

/-- The evaluator of a cell `p` depends only on the published cells that `reads p`
relates to it: more cells there never change a value already obtained. -/
def Local (value : Store β → Position → Except ε β) (reads : Position → Position → Prop) : Prop :=
  ∀ p (cells more : Store β), (∀ q c, reads p q → cells q = some c → more q = some c) →
    ∀ v, value cells p = .ok v → value more p = .ok v

/-- Two schedules of the same cells give the same values when each cell that one
of them has published where a later cell may read is also published in time by
the other. -/
theorem sweepBatches_transfer {value : Store β → Position → Except ε β}
    {reads : Position → Position → Prop} (localValue : Local value reads)
    {one two : List (List Position)} (nodupOne : one.flatten.Nodup) (nodupTwo : two.flatten.Nodup)
    (same : ∀ q, q ∈ one.flatten ↔ q ∈ two.flatten)
    (inTime : ∀ before batch rest before' batch' rest', one = before ++ batch :: rest →
      two = before' ++ batch' :: rest' → ∀ p ∈ batch, p ∈ batch' → ∀ q, reads p q →
        q ∈ before.flatten → q ∈ before'.flatten)
    {after : Store β} (ok : sweepBatches value one Store.empty = .ok after) :
    sweepBatches value two Store.empty = .ok after := by
  obtain ⟨kept, values⟩ := (sweepBatches_ok_iff value after one _ nodupOne).mp ok
  refine (sweepBatches_ok_iff value after two _ nodupTwo).mpr ⟨fun q h => kept q ((same q).not.mpr h), ?_⟩
  intro before' batch' rest' split' p member'
  have scheduled : p ∈ one.flatten := (same p).mpr (by rw [split']; simp [member'])
  obtain ⟨batch, inOne, member⟩ := List.mem_flatten.mp scheduled
  obtain ⟨before, rest, split⟩ := List.append_of_mem inOne
  obtain ⟨v, stored, computed⟩ := values before batch rest split p member
  refine ⟨v, stored, localValue p _ _ (fun q c related published => ?_) v computed⟩
  simp only [Store.within] at published ⊢
  split at published
  · rename_i early
    rw [ite_eq_left (inTime _ _ _ _ _ _ split split' p member member' q related early)]
    exact published
  · cases published

/-- What the values of a finished sweep satisfy. `equation p` is the defining
equation's right-hand side at `p` with every member bound to a finished array
whose cells are `solution`; `lift` says that it agrees with the sweep's evaluator
wherever that one already has a value. -/
theorem sweep_solves {value : Store β → Position → Except ε β} {order : List Position} {after : Store β}
    (nodup : order.Nodup) (ok : sweep value order Store.empty = .ok after)
    {solution : Position → Option β} {equation : Position → Except ε β}
    (lift : ∀ p ∈ order, ∀ cells : Store β, (∀ q c, cells q = some c → solution q = some c) →
      ∀ v, value cells p = .ok v → equation p = .ok v)
    (finished : ∀ q ∈ order, solution q = after q) :
    ∀ p ∈ order, ∃ v, after p = some v ∧ equation p = .ok v := by
  rw [sweep_eq_batches] at ok
  obtain ⟨_, values⟩ := (sweepBatches_ok_iff value after _ _ (by rwa [flatten_singletons])).mp ok
  intro p member
  obtain ⟨before, rest, split⟩ := List.append_of_mem member
  obtain ⟨v, stored, computed⟩ := values (before.map ([·])) [p] (rest.map ([·])) (by simp [split]) p (by simp)
  refine ⟨v, stored, lift p member _ (fun q c published => ?_) v computed⟩
  rw [flatten_singletons] at published
  simp only [Store.within] at published
  split at published
  · rename_i early
    rw [finished q (by simp [split, early])]
    exact published
  · cases published

/-- Any solution of the defining equation is the finished sweep. -/
theorem sweep_unique {value : Store β → Position → Except ε β} {order : List Position} {after : Store β}
    (nodup : order.Nodup) (ok : sweep value order Store.empty = .ok after)
    {solution : Position → Option β} {equation : Position → Except ε β}
    (lift : ∀ p ∈ order, ∀ cells : Store β, (∀ q c, cells q = some c → solution q = some c) →
      ∀ v, value cells p = .ok v → equation p = .ok v)
    (solves : ∀ p ∈ order, ∃ v, solution p = some v ∧ equation p = .ok v) :
    ∀ p ∈ order, after p = solution p := by
  rw [sweep_eq_batches] at ok
  obtain ⟨_, values⟩ := (sweepBatches_ok_iff value after _ _ (by rwa [flatten_singletons])).mp ok
  have prefixes : ∀ before rest, order = before ++ rest → ∀ q ∈ before, after q = solution q := by
    intro before
    induction before using List.reverseRecOn with
    | nil => simp
    | append_singleton before p ih =>
      intro rest split q member
      have earlier := ih (p :: rest) (by simp [split])
      rcases List.mem_append.mp member with member | member
      · exact earlier q member
      · obtain rfl : q = p := by simpa using member
        obtain ⟨v, stored, computed⟩ :=
          values (before.map ([·])) [q] (rest.map ([·])) (by simp [split]) q (by simp)
        obtain ⟨w, solved, equal⟩ := solves q (by simp [split])
        have lifted := lift q (by simp [split]) _ (fun r c published => by
          rw [flatten_singletons] at published
          simp only [Store.within] at published
          split at published
          · rename_i early
            rw [← earlier r early]
            exact published
          · cases published) v computed
        rw [equal] at lifted
        cases lifted
        rw [stored, solved]
  exact prefixes order [] (by simp)

/-- A cell whose evaluation fails fails the sweep: if the sweep has published the
cells before `p` and `p` then has no value, the run has none. -/
theorem sweep_fault {value : Store β → Position → Except ε β} {order before rest : List Position}
    {p : Position} {start mid : Store β} {error : ε} (split : order = before ++ p :: rest)
    (reached : sweep value before start = .ok mid) (fault : value mid p = .error error) :
    sweep value order start = .error error := by
  subst split
  induction before generalizing start with
  | nil =>
    cases reached
    simp [sweep, fault, bind, Except.bind]
  | cons q before ih =>
    simp only [List.cons_append, sweep] at reached ⊢
    cases h : value start q with
    | error e => rw [h] at reached; cases reached
    | ok v =>
      rw [h] at reached
      exact ih reached

end Esm.Expr.Recurrence
