import Esm.Closed.Geometry.TemplateAst

/-!
# Padding a ring with a repeated vertex does not change the planar overlap

A polygon ring may carry an explicit closing duplicate or consecutive
duplicate vertices. `lib/geometry.esm` has no deduplication step:
it relies on a zero-length edge contributing exactly nothing. This file proves
that in binary64 (`Bin64`), for the algorithm `planarRef` that the template
computes (`planar_template_eq`):

* `planar_pad_A`, `planar_pad_B`: inserting a zero-length edge into ring A
  (resp. B) — any one position of the edge sequence, the rest of the edges kept
  in order and the first vertex kept — leaves `planarRef` bit-for-bit unchanged,
  for finite coordinates;
* `pad_dup_edges`, `pad_close_edges`: a consecutive duplicate (vertex `j`
  repeated after itself) and an explicit closing duplicate (vertex 1 appended)
  are such insertions;
* `planar_template_pad_A`, `planar_template_pad_B`: the same, about the
  evaluated template.

Why it holds, operation by operation: a zero-length edge's shoelace term is
`(a·b − b·a)·… = 0` exactly, and adding `+0` to a double changes nothing; its
L1 length `0` is at most the size of ring B's displacement, so every point is
inside its line (`ins_zero_edge`), which leaves the `min` over values in
`{0, 1}` unchanged and makes its crossing term `(1 − 1)·… = 0`; the displacement is a `max`
over the vertices, which a repeated vertex does not change (`scale_pad`); and the
orientation fans are unchanged for the same reason as the shoelace terms.
-/

namespace Esm.Closed.GeometryAst

open Esm.Expr Esm.Closed Esm.Closed.Template Esm.Closed.TemplateAst Esm.Closed.RelationalAst
open Esm.F64 Scalar RealNaN

set_option linter.unusedSectionVars false

/-! ## Binary64 arithmetic facts -/

abbrev B := Bin64

theorem b_add (a b : ℝ) : (add (Bin64.fin a) (Bin64.fin b) : B) = Bin64.fin (fadd a b) := rfl
theorem b_sub (a b : ℝ) : (sub (Bin64.fin a) (Bin64.fin b) : B) = Bin64.fin (fsub a b) := rfl
theorem b_mul (a b : ℝ) : (mul (Bin64.fin a) (Bin64.fin b) : B) = Bin64.fin (fmul a b) := rfl
theorem b_div (a b : ℝ) : (div (Bin64.fin a) (Bin64.fin b) : B) = Bin64.fin (fdiv a b) := rfl
theorem b_abs (a : ℝ) : (Elem.abs (Bin64.fin a) : B) = Bin64.fin |a| := rfl
theorem b_neg (a : ℝ) : (Elem.neg (Bin64.fin a) : B) = Bin64.fin (-a) := rfl
theorem b_le (a b : ℝ) : (le (Bin64.fin a) (Bin64.fin b) : Bool) = decide (a ≤ b) := rfl
theorem b_lt (a b : ℝ) : (lt (Bin64.fin a) (Bin64.fin b) : Bool) = decide (a < b) := rfl

theorem b_lit (m : ℤ) (h : |m| ≤ 2 ^ 53) : (Lits.ofDec m 0 : B) = Bin64.fin m :=
  ExprLaws.ofDec_int (α := Bin64) m h

theorem b_zero : (zero : B) = Bin64.fin 0 := by
  have := b_lit 0 (by norm_num); simpa [zero] using this
theorem b_one : (one : B) = Bin64.fin 1 := by
  have := b_lit 1 (by norm_num); simpa [one] using this
theorem b_mone : (Lits.ofDec (-1) 0 : B) = Bin64.fin (-1) := by
  have := b_lit (-1) (by norm_num); simpa using this

theorem rn_zero' : rn (0 : ℝ) = 0 := rn_of_repr repr_zero
theorem rn_one' : rn (1 : ℝ) = 1 := rn_of_repr (by simpa using repr_intCast (K := ℝ) (n := 1) (by norm_num))

theorem fsub_self (a : ℝ) : fsub a a = 0 := by simp [fsub]
theorem fmul_zero' (a : ℝ) : fmul a 0 = 0 := by simp [fmul]
theorem zero_fmul' (a : ℝ) : fmul 0 a = 0 := by simp [fmul]
theorem fmul_comm' (a b : ℝ) : fmul a b = fmul b a := by simp [fmul, mul_comm]
theorem fadd_zero_of_repr {a : ℝ} (h : Repr a) : fadd a 0 = a := by simp [fadd, rn_of_repr h]
theorem fmul_one_of_repr {a : ℝ} (h : Repr a) : fmul 1 a = a := by simp [fmul, rn_of_repr h]
theorem fmul_mone_of_repr {a : ℝ} (h : Repr a) : fmul (-1) a = -a := by
  simp [fmul, rn_of_repr (repr_neg h)]

/-! ## Finite values -/

/-- A finite binary64-model value. -/
def IsF (v : B) : Prop := ∃ r, v = Bin64.fin r

/-- A vertex with finite coordinates. -/
def VF (v : V B) : Prop := IsF v.1 ∧ IsF v.2

theorem isF_fin (r : ℝ) : IsF (Bin64.fin r) := ⟨r, rfl⟩
theorem isF_add {a b : B} (ha : IsF a) (hb : IsF b) : IsF (add a b) := by
  obtain ⟨x, rfl⟩ := ha; obtain ⟨y, rfl⟩ := hb; exact ⟨_, rfl⟩
theorem isF_sub {a b : B} (ha : IsF a) (hb : IsF b) : IsF (sub a b) := by
  obtain ⟨x, rfl⟩ := ha; obtain ⟨y, rfl⟩ := hb; exact ⟨_, rfl⟩
theorem isF_mul {a b : B} (ha : IsF a) (hb : IsF b) : IsF (mul a b) := by
  obtain ⟨x, rfl⟩ := ha; obtain ⟨y, rfl⟩ := hb; exact ⟨_, rfl⟩
theorem isF_div {a b : B} (ha : IsF a) (hb : IsF b) : IsF (div a b) := by
  obtain ⟨x, rfl⟩ := ha; obtain ⟨y, rfl⟩ := hb; exact ⟨_, rfl⟩
theorem isF_abs {a : B} (ha : IsF a) : IsF (Elem.abs a) := by
  obtain ⟨x, rfl⟩ := ha; exact ⟨_, rfl⟩
theorem isF_fmin {a b : B} (ha : IsF a) (hb : IsF b) : IsF (fmin a b) := by
  obtain ⟨x, rfl⟩ := ha; obtain ⟨y, rfl⟩ := hb; rw [show (Bin64.fin x : B) = fin x from rfl,
    show (Bin64.fin y : B) = fin y from rfl, fmin_fin]; exact ⟨_, rfl⟩
theorem isF_fmax {a b : B} (ha : IsF a) (hb : IsF b) : IsF (fmax a b) := by
  obtain ⟨x, rfl⟩ := ha; obtain ⟨y, rfl⟩ := hb; rw [show (Bin64.fin x : B) = fin x from rfl,
    show (Bin64.fin y : B) = fin y from rfl, fmax_fin]; exact ⟨_, rfl⟩
theorem isF_ite {p : Bool} {a b : B} (ha : IsF a) (hb : IsF b) : IsF (if p then a else b) := by
  cases p <;> simpa
theorem isF_zero : IsF (zero : B) := by rw [b_zero]; exact isF_fin _
theorem isF_one : IsF (one : B) := by rw [b_one]; exact isF_fin _
theorem isF_lit (m : ℤ) (e : ℕ) : IsF (Lits.ofDec m e : B) := ⟨_, rfl⟩

theorem isF_foldR (f : B → B → B) (hf : ∀ a b, IsF a → IsF b → IsF (f a b)) (g : ℕ → B)
    (hg : ∀ i, IsF (g i)) : ∀ m, IsF (foldR f g m) := by
  intro m; induction m with
  | zero => exact hg 1
  | succ m ih => exact hf _ _ ih (hg _)

theorem isF_sumR (g : ℕ → B) (hg : ∀ i, IsF (g i)) : ∀ m, IsF (sumR g m) := by
  intro m; induction m with
  | zero => exact isF_zero
  | succ m ih => exact isF_add ih (hg _)

theorem isF_cross {q0 q1 p : V B} (h0 : VF q0) (h1 : VF q1) (hp : VF p) : IsF (crossR q0 q1 p) :=
  isF_sub (isF_mul (isF_sub h1.1 h0.1) (isF_sub hp.2 h0.2))
    (isF_mul (isF_sub h1.2 h0.2) (isF_sub hp.1 h0.1))

theorem isF_ratio {a b : B} (ha : IsF a) (hb : IsF b) : IsF (ratioR a b) :=
  isF_div ha (isF_ite isF_one (isF_sub ha hb))

theorem isF_len {q0 q1 : V B} (h0 : VF q0) (h1 : VF q1) : IsF (lenR q0 q1) :=
  isF_add (isF_abs (isF_sub h1.1 h0.1)) (isF_abs (isF_sub h1.2 h0.2))

theorem isF_ins (q0 q1 p : V B) (s h : B) : IsF (insR q0 q1 p s h) := by
  unfold insR; exact isF_ite isF_one isF_zero

theorem isF_pair {o p0 p1 q0 q1 : V B} (ho : VF o) (h0 : VF p0) (h1 : VF p1) (h2 : VF q0)
    (h3 : VF q1) {sA sB : B} (ha : IsF sA) (hb : IsF sB) (h : B) :
    IsF (pairR o p0 p1 q0 q1 sA sB h) := by
  unfold pairR crossTR
  exact isF_add
    (isF_mul (isF_sub (isF_ins _ _ _ _ _) (isF_ins _ _ _ _ _)) (isF_mul (isF_mul ha
      (isF_ite isF_zero (isF_ratio (isF_cross h2 h3 h0) (isF_cross h2 h3 h1)))) (isF_cross ho h0 h1)))
    (isF_mul (isF_sub (isF_ins _ _ _ _ _) (isF_ins _ _ _ _ _)) (isF_mul (isF_mul hb
      (isF_ite isF_zero (isF_ratio (isF_cross h0 h1 h2) (isF_cross h0 h1 h3)))) (isF_cross ho h2 h3)))

theorem isF_sgn (f : B) : IsF (sgnR f) := by
  unfold sgnR; exact isF_ite isF_one (isF_lit _ _)

/-! ## A zero-length edge -/

theorem cross_end_twice {o u : V B} (ho : VF o) (hu : VF u) : crossR o u u = Bin64.fin 0 := by
  obtain ⟨⟨x, hx⟩, ⟨y, hy⟩⟩ := ho
  obtain ⟨⟨a, ha⟩, ⟨b, hb⟩⟩ := hu
  obtain ⟨o1, o2⟩ := o; obtain ⟨u1, u2⟩ := u
  simp only at hx hy ha hb; subst hx hy ha hb
  simp only [crossR, b_sub, b_mul]
  rw [fmul_comm' (fsub a x) (fsub b y), fsub_self]

/-- Every point is inside the line of a zero-length edge. -/
theorem ins_zero_edge {q : V B} (hq : VF q) (p : V B) (s : B) {h : B} (hh : IsF h) :
    insR q q p s h = one := by
  obtain ⟨⟨x, hx⟩, ⟨y, hy⟩⟩ := hq
  obtain ⟨r, rfl⟩ := hh
  obtain ⟨q1, q2⟩ := q
  simp only at hx hy; subst hx hy
  have hl : lenR ((Bin64.fin x, Bin64.fin y) : V B) (Bin64.fin x, Bin64.fin y) = Bin64.fin 0 := by
    simp only [lenR, b_sub, b_abs, b_add, fsub_self, abs_zero, fadd, add_zero, rn_zero']
  unfold insR
  rw [hl, b_abs, b_le]
  simp

/-- A crossing parameter is finite. -/
theorem crossTR_isF {α0 : B × B} {c0 c1 : B} (h0 : IsF c0) (h1 : IsF c1) :
    IsF (crossTR α0.1 α0.2 c0 c1) := by
  unfold crossTR; exact isF_ite isF_zero (isF_ratio h0 h1)

/-- A zero-length edge of ring B adds no crossing. -/
theorem pair_zero_edge_B {o p0 p1 q : V B} (ho : VF o) (h0 : VF p0) (h1 : VF p1) (hq : VF q)
    {sA sB h : B} (ha : IsF sA) (hb : IsF sB) (hh : IsF h) :
    pairR o p0 p1 q q sA sB h = Bin64.fin 0 := by
  have hn : IsF (Elem.neg h) := by obtain ⟨x, rfl⟩ := hh; exact ⟨_, rfl⟩
  have h1' := fun t => crossTR_isF (α0 := t) (isF_cross hq hq h0) (isF_cross hq hq h1)
  have h2' := fun t => crossTR_isF (α0 := t) (isF_cross h0 h1 hq) (isF_cross h0 h1 hq)
  have hio : sub (insR q q p0 sB (Elem.neg h)) (insR q q p1 sB (Elem.neg h)) = Bin64.fin 0 := by
    rw [ins_zero_edge hq _ _ hn, ins_zero_edge hq _ _ hn, b_one, b_sub, fsub_self]
  have hjo : sub (insR p0 p1 q sA h) (insR p0 p1 q sA h) = Bin64.fin 0 := by
    obtain ⟨x, hx⟩ := isF_ins p0 p1 q sA h; rw [hx, b_sub, fsub_self]
  unfold pairR
  simp only [hio, hjo]
  obtain ⟨x, hx⟩ := isF_mul (isF_mul ha (h1' (Bin64.fin 0, Bin64.fin 0))) (isF_cross ho h0 h1)
  obtain ⟨y, hy⟩ := isF_mul (isF_mul hb (h2' (Bin64.fin 0, Bin64.fin 0))) (isF_cross ho hq hq)
  rw [hx, hy, b_mul, b_mul, zero_fmul', zero_fmul', b_add]
  simp [fadd]

/-- A zero-length edge of ring A adds no crossing. -/
theorem pair_zero_edge_A {o p q0 q1 : V B} (ho : VF o) (hp : VF p) (h0 : VF q0) (h1 : VF q1)
    {sA sB h : B} (ha : IsF sA) (hb : IsF sB) (hh : IsF h) :
    pairR o p p q0 q1 sA sB h = Bin64.fin 0 := by
  have h1' := fun t => crossTR_isF (α0 := t) (isF_cross h0 h1 hp) (isF_cross h0 h1 hp)
  have h2' := fun t => crossTR_isF (α0 := t) (isF_cross hp hp h0) (isF_cross hp hp h1)
  have hio : sub (insR q0 q1 p sB (Elem.neg h)) (insR q0 q1 p sB (Elem.neg h)) = Bin64.fin 0 := by
    obtain ⟨x, hx⟩ := isF_ins q0 q1 p sB (Elem.neg h); rw [hx, b_sub, fsub_self]
  have hjo : sub (insR p p q0 sA h) (insR p p q1 sA h) = Bin64.fin 0 := by
    rw [ins_zero_edge hp _ _ hh, ins_zero_edge hp _ _ hh, b_one, b_sub, fsub_self]
  unfold pairR
  simp only [hio, hjo]
  obtain ⟨x, hx⟩ := isF_mul (isF_mul ha (h1' (Bin64.fin 0, Bin64.fin 0))) (isF_cross ho hp hp)
  obtain ⟨y, hy⟩ := isF_mul (isF_mul hb (h2' (Bin64.fin 0, Bin64.fin 0))) (isF_cross ho h0 h1)
  rw [hx, hy, b_mul, b_mul, zero_fmul', zero_fmul', b_add]
  simp [fadd]

/-- A side test is at most `1`. -/
theorem ins_le_one (q0 q1 p : V B) (s h : B) :
    ∃ r, insR q0 q1 p s h = Bin64.fin r ∧ r ≤ 1 := by
  unfold insR; split
  · exact ⟨1, b_one, le_rfl⟩
  · exact ⟨0, b_zero, by norm_num⟩

/-! ## Folds with a neutral element inserted -/

/-- `g'` is `g` with `w` inserted at position `p` (positions `1 … N` of `g'`). -/
def Ins (g g' : ℕ → B) (p N : ℕ) (w : B) : Prop :=
  (∀ i, 1 ≤ i → i < p → g' i = g i) ∧ g' p = w ∧ ∀ i, p < i → i ≤ N → g' i = g (i - 1)

theorem sumR_repr (g : ℕ → B) (n : ℕ) (hg : ∀ i, 1 ≤ i → i ≤ n → IsF (g i)) :
    ∃ r, sumR g n = Bin64.fin r ∧ Repr r := by
  induction n with
  | zero => exact ⟨0, b_zero, repr_zero⟩
  | succ n ih =>
    obtain ⟨r, hr, -⟩ := ih (fun i h1 h2 => hg i h1 (by omega))
    obtain ⟨x, hx⟩ := hg (n + 1) (by omega) le_rfl
    exact ⟨rn (r + x), by rw [sumR, hr, hx, b_add]; rfl, repr_rn _⟩

theorem sumR_ins {g g' : ℕ → B} {p n : ℕ} (hp1 : 1 ≤ p) (hp2 : p ≤ n + 1)
    (hg : ∀ i, 1 ≤ i → i ≤ n → IsF (g i)) (hI : Ins g g' p (n + 1) (Bin64.fin 0)) :
    sumR g' (n + 1) = sumR g n := by
  obtain ⟨hlo, hmid, hhi⟩ := hI
  have hpre : ∀ k, k < p → sumR g' k = sumR g k := by
    intro k
    induction k with
    | zero => intro _; rfl
    | succ k ih => intro hk; rw [sumR, sumR, ih (by omega), hlo (k + 1) (by omega) hk]
  obtain ⟨q, rfl⟩ : ∃ q, p = q + 1 := ⟨p - 1, by omega⟩
  have hat : sumR g' (q + 1) = sumR g q := by
    obtain ⟨r, hr, hrr⟩ := sumR_repr g q (fun i h1 h2 => hg i h1 (by omega))
    rw [sumR, hpre q (by omega), hmid, hr, b_add, fadd_zero_of_repr hrr]
  have hpost : ∀ d, q + 1 + d ≤ n + 1 → sumR g' (q + 1 + d) = sumR g (q + d) := by
    intro d
    induction d with
    | zero => intro _; simpa using hat
    | succ d ih =>
      intro hd
      rw [show q + 1 + (d + 1) = (q + 1 + d) + 1 by ring, sumR, ih (by omega),
        hhi _ (by omega) (by omega), show q + 1 + d + 1 - 1 = q + d + 1 by omega, ← sumR]
      rfl
  have := hpost (n - q) (by omega)
  rwa [show q + 1 + (n - q) = n + 1 by omega, show q + (n - q) = n by omega] at this

/-- The `min` fold is unchanged by inserting `1` among finite values at most `1`. -/
theorem foldR_min_ins {g g' : ℕ → B} {p m : ℕ} (hp1 : 1 ≤ p) (hp2 : p ≤ m + 2)
    (hg : ∀ i, 1 ≤ i → i ≤ m + 1 → ∃ r, g i = Bin64.fin r ∧ r ≤ 1)
    (hI : Ins g g' p (m + 2) (Bin64.fin 1)) : foldR fmin g' (m + 1) = foldR fmin g m := by
  obtain ⟨hlo, hmid, hhi⟩ := hI
  choose! r hr hr1 using hg
  obtain ⟨j0, j01, j02, hj0, hmin⟩ := foldR_min (α := Bin64) g r m hr
  let r' : ℕ → ℝ := fun i => if i < p then r i else if i = p then 1 else r (i - 1)
  have hr' : ∀ i, 1 ≤ i → i ≤ m + 1 + 1 → g' i = fin (r' i) := by
    intro i h1 h2
    simp only [r']
    split_ifs with h3 h4
    · rw [hlo i h1 h3]; exact hr i h1 (by omega)
    · subst h4; exact hmid
    · rw [hhi i (by omega) (by omega)]; exact hr (i - 1) (by omega) (by omega)
  obtain ⟨j1, j11, j12, hj1, hmin'⟩ := foldR_min (α := Bin64) g' r' (m + 1) hr'
  rw [hj1, hj0]
  congr 1
  apply le_antisymm
  · -- the new fold is at most the old minimum, which still occurs
    by_cases h : j0 < p
    · have := hmin' j0 j01 (by omega); simpa [r', h] using this
    · have := hmin' (j0 + 1) (by omega) (by omega)
      simpa [r', show ¬ (j0 + 1 < p) by omega, show j0 + 1 ≠ p by omega] using this
  · simp only [r']
    split_ifs with h3 h4
    · exact hmin j1 j11 (by omega)
    · exact hr1 j0 j01 j02
    · exact hmin (j1 - 1) (by omega) (by omega)

/-- The `max` fold is unchanged by inserting a value already among the others. -/
theorem foldR_max_ins {g g' : ℕ → B} {p m j : ℕ} {w : B} (hp1 : 1 ≤ p) (hp2 : p ≤ m + 2)
    (hg : ∀ i, 1 ≤ i → i ≤ m + 1 → IsF (g i)) (hj1 : 1 ≤ j) (hj2 : j ≤ m + 1) (hw : g j = w)
    (hI : Ins g g' p (m + 2) w) : foldR fmax g' (m + 1) = foldR fmax g m := by
  obtain ⟨hlo, hmid, hhi⟩ := hI
  choose! r hr using hg
  obtain ⟨j0, j01, j02, hj0, hmax⟩ := foldR_max (α := Bin64) g r m hr
  let r' : ℕ → ℝ := fun i => if i < p then r i else if i = p then r j else r (i - 1)
  have hr' : ∀ i, 1 ≤ i → i ≤ m + 1 + 1 → g' i = fin (r' i) := by
    intro i h1 h2
    simp only [r']
    split_ifs with h3 h4
    · rw [hlo i h1 h3]; exact hr i h1 (by omega)
    · subst h4; rw [hmid, ← hw]; exact hr j hj1 hj2
    · rw [hhi i (by omega) (by omega)]; exact hr (i - 1) (by omega) (by omega)
  obtain ⟨j1, j11, j12, hj1', hmax'⟩ := foldR_max (α := Bin64) g' r' (m + 1) hr'
  rw [hj1', hj0]
  congr 1
  apply le_antisymm
  · simp only [r']
    split_ifs with h3 h4
    · exact hmax j1 j11 (by omega)
    · exact hmax j hj1 hj2
    · exact hmax (j1 - 1) (by omega) (by omega)
  · by_cases h : j0 < p
    · have := hmax' j0 j01 (by omega); simpa [r', h] using this
    · have := hmax' (j0 + 1) (by omega) (by omega)
      simpa [r', show ¬ (j0 + 1 < p) by omega, show j0 + 1 ≠ p by omega] using this

/-! ## Padding a ring -/

/-- `M'` (with `n + 1` slots) is ring `M` (`n` slots) of the same cell with a
zero-length edge inserted at edge position `p`: the first vertex is kept, edge
`p` of `M'` has equal endpoints, and every other edge of `M'` is the matching
edge of `M`, in order. -/
def PadAt (M M' : List (List (List B))) (c n p : ℕ) : Prop :=
  1 ≤ p ∧ p ≤ n + 1 ∧ vat M' c 1 = vat M c 1 ∧ vat M' c (nxt (n + 1) p) = vat M' c p ∧
    ∀ i, 1 ≤ i → i ≤ n + 1 → i ≠ p →
      vat M' c i = vat M c (if i < p then i else i - 1) ∧
        vat M' c (nxt (n + 1) i) = vat M c (nxt n (if i < p then i else i - 1))

/-- Every vertex slot of the cell has finite coordinates. -/
def AllF (M : List (List (List B))) (c n : ℕ) : Prop := ∀ i, 1 ≤ i → i ≤ n → VF (vat M c i)

theorem nxt_mem' {n j : ℕ} (h1 : 1 ≤ j) (h2 : j ≤ n) : 1 ≤ nxt n j ∧ nxt n j ≤ n := by
  unfold nxt; split <;> omega

theorem pad_r_mem {n p i : ℕ} (hp : 1 ≤ p) (hp2 : p ≤ n + 1) (h1 : 1 ≤ i) (h2 : i ≤ n + 1) (hi : i ≠ p) :
    1 ≤ (if i < p then i else i - 1) ∧ (if i < p then i else i - 1) ≤ n := by
  split <;> omega

/-- The fan of a padded ring is the fan of the ring. -/
theorem fan_pad {M M' : List (List (List B))} {c n p : ℕ} (hn : 1 ≤ n) (hP : PadAt M M' c n p)
    (hF : AllF M c n) (hF' : AllF M' c (n + 1)) : fanR M' c (n + 1) = fanR M c n := by
  obtain ⟨hp1, hp2, hO, hz, he⟩ := hP
  unfold fanR
  refine sumR_ins hp1 hp2 (fun i h1 h2 => ?_) ⟨fun i h1 h2 => ?_, ?_, fun i h h2 => ?_⟩
  · have := nxt_mem' h1 h2
    exact isF_cross (hF 1 le_rfl hn) (hF i h1 h2) (hF _ this.1 this.2)
  · obtain ⟨e1, e2⟩ := he i h1 (by omega) (by omega)
    simp only [h2, ↓reduceIte] at e1 e2
    dsimp only
    rw [hO, e1, e2]
  · dsimp only
    rw [hz, hO]; exact cross_end_twice (hF 1 le_rfl hn) (hF' p hp1 hp2)
  · obtain ⟨e1, e2⟩ := he i (by omega) h2 (by omega)
    simp only [show ¬ i < p by omega, ↓reduceIte] at e1 e2
    dsimp only
    rw [hO, e1, e2]

theorem isF_foldR' (f : B → B → B) (hf : ∀ a b, IsF a → IsF b → IsF (f a b)) (g : ℕ → B) :
    ∀ m, (∀ i, 1 ≤ i → i ≤ m + 1 → IsF (g i)) → IsF (foldR f g m) := by
  intro m; induction m with
  | zero => intro hg; exact hg 1 le_rfl le_rfl
  | succ m ih => intro hg; exact hf _ _ (ih (fun i h1 h2 => hg i h1 (by omega))) (hg _ (by omega) le_rfl)

theorem sumR_congr {g g' : ℕ → B} {n : ℕ} (h : ∀ i, 1 ≤ i → i ≤ n → g i = g' i) :
    sumR g n = sumR g' n := by
  induction n with
  | zero => rfl
  | succ n ih => rw [sumR, sumR, ih (fun i h1 h2 => h i h1 (by omega)), h (n + 1) (by omega) le_rfl]

theorem isF_vat_edge {M : List (List (List B))} {c n i : ℕ} (hF : AllF M c n) (h1 : 1 ≤ i)
    (h2 : i ≤ n) : VF (vat M c i) ∧ VF (vat M c (nxt n i)) :=
  ⟨hF i h1 h2, hF _ (nxt_mem' h1 h2).1 (nxt_mem' h1 h2).2⟩

theorem isF_scale {M : List (List (List B))} {c n : ℕ} (hn : 1 ≤ n) (hF : AllF M c n) :
    IsF (scaleR M c n) := by
  unfold scaleR
  refine isF_foldR' _ (fun a b => isF_fmax) _ _ (fun j j1 j2 => ?_)
  have h := hF j j1 (by omega)
  exact isF_add (isF_abs h.1) (isF_abs h.2)

theorem isF_disp {MA MB : List (List (List B))} {ca na cb nb : ℕ} (ha : 1 ≤ na) (hb : 1 ≤ nb)
    (hFA : AllF MA ca na) (hFB : AllF MB cb nb) : IsF (dispR MA ca na MB cb nb) :=
  isF_mul (isF_fmax (isF_scale ha hFA) (isF_scale hb hFB)) (isF_lit _ _)

theorem isF_whole (Q : List (List (List B))) (cq nq : ℕ)
    {sP : B} (hs : IsF sP) (sQ hP : B) {O p0 p1 : V B} (hO : VF O) (h0 : VF p0) (h1 : VF p1) :
    IsF (wholeR Q cq nq sP sQ hP O p0 p1) := by
  unfold wholeR
  exact isF_mul (isF_mul hs (isF_foldR' _ (fun a b => isF_fmin) _ _ (fun j _ _ => isF_ins _ _ _ _ _)))
    (isF_cross hO h0 h1)

/-- The term of a zero-length edge is `0`. -/
theorem whole_zero_edge (Q : List (List (List B))) (cq nq : ℕ)
    {sP : B} (hs : IsF sP) (sQ hP : B) {O u : V B} (hO : VF O) (hu : VF u) :
    wholeR Q cq nq sP sQ hP O u u = Bin64.fin 0 := by
  unfold wholeR
  obtain ⟨x, hx⟩ := isF_mul hs (isF_foldR' (fmin : B → B → B) (fun a b => isF_fmin)
    (fun j => insR (vat Q cq j) (vat Q cq (nxt nq j)) u sQ hP) (nq - 1)
    (fun j _ _ => isF_ins _ _ _ _ _))
  rw [hx, cross_end_twice hO hu, b_mul, fmul_zero']

/-- The largest L1 norm of a padded ring's vertex is the ring's. -/
theorem scale_pad {M M' : List (List (List B))} {c n p : ℕ} (hn : 1 ≤ n) (hP : PadAt M M' c n p)
    (hF : AllF M c n) : scaleR M' c (n + 1) = scaleR M c n := by
  obtain ⟨hp1, hp2, hO, hz, he⟩ := hP
  obtain ⟨m, rfl⟩ : ∃ m, n = m + 1 := ⟨n - 1, by omega⟩
  -- the next slot of `p` holds the same vertex, and is a slot of the ring
  have hq := nxt_mem' hp1 hp2
  have hqp : nxt (m + 1 + 1) p ≠ p := by unfold nxt; split <;> omega
  have hr := pad_r_mem hp1 hp2 hq.1 hq.2 hqp
  have hv := (he _ hq.1 hq.2 hqp).1
  unfold scaleR
  simp only [Nat.add_sub_cancel]
  refine foldR_max_ins hp1 (by omega) (fun i h1 h2 => ?_) hr.1 hr.2 rfl
    ⟨fun i h1 h2 => ?_, ?_, fun i h h2 => ?_⟩
  · have h := hF i h1 h2
    exact isF_add (isF_abs h.1) (isF_abs h.2)
  · have e1 := (he i h1 (by omega) (by omega)).1
    simp only [h2, ↓reduceIte] at e1
    dsimp only; rw [e1]
  · dsimp only; rw [← hz, hv]
  · have e1 := (he i (by omega) (by omega) (by omega)).1
    simp only [show ¬ i < p by omega, ↓reduceIte] at e1
    dsimp only; rw [e1]

/-- An edge's term against a padded ring is its term against the ring. -/
theorem whole_pad {M M' : List (List (List B))} {c n p : ℕ} (hn : 1 ≤ n) (hP : PadAt M M' c n p)
    (hF' : AllF M' c (n + 1)) (sP sQ : B) {hp : B} (hhp : IsF hp) (O p0 p1 : V B) :
    wholeR M' c (n + 1) sP sQ hp O p0 p1 = wholeR M c n sP sQ hp O p0 p1 := by
  obtain ⟨hp1, hp2, hO, hz, he⟩ := hP
  have hu := hF' p hp1 hp2
  have hmin : foldR fmin (fun j => insR (vat M' c j) (vat M' c (nxt (n + 1) j)) p1 sQ hp)
      (n + 1 - 1) = foldR fmin (fun j => insR (vat M c j) (vat M c (nxt n j)) p1 sQ hp) (n - 1) := by
    obtain ⟨m, rfl⟩ : ∃ m, n = m + 1 := ⟨n - 1, by omega⟩
    simp only [Nat.add_sub_cancel]
    refine foldR_min_ins hp1 (by omega) (fun j _ _ => ins_le_one _ _ _ _ _)
      ⟨fun i i1 i2 => ?_, ?_, fun i i1 i2 => ?_⟩
    · obtain ⟨e1, e2⟩ := he i i1 (by omega) (by omega)
      simp only [i2, ↓reduceIte] at e1 e2
      dsimp only; rw [e1, e2]
    · dsimp only; rw [hz, ins_zero_edge hu _ _ hhp, b_one]
    · obtain ⟨e1, e2⟩ := he i (by omega) (by omega) (by omega)
      simp only [show ¬ i < p by omega, ↓reduceIte] at e1 e2
      dsimp only; rw [e1, e2]
  unfold wholeR
  rw [hmin]

/-- A sum over a padded ring's edges, of terms that are `0` for a zero-length edge, is the
sum over the ring's. -/
theorem sum_edges_pad {M M' : List (List (List B))} {c n p : ℕ} (hP : PadAt M M' c n p)
    (hF : AllF M c n) (hF' : AllF M' c (n + 1)) (g : V B → V B → B)
    (hg : ∀ u v, VF u → VF v → IsF (g u v)) (hg0 : ∀ u, VF u → g u u = Bin64.fin 0) :
    sumR (fun i => g (vat M' c i) (vat M' c (nxt (n + 1) i))) (n + 1) =
      sumR (fun i => g (vat M c i) (vat M c (nxt n i))) n := by
  obtain ⟨hp1, hp2, -, hz, he⟩ := hP
  refine sumR_ins hp1 hp2 (fun i h1 h2 => ?_) ⟨fun i h1 h2 => ?_, ?_, fun i h h2 => ?_⟩
  · obtain ⟨e0, e1⟩ := isF_vat_edge hF h1 h2
    exact hg _ _ e0 e1
  · obtain ⟨e1, e2⟩ := he i h1 (by omega) (by omega)
    simp only [h2, ↓reduceIte] at e1 e2
    dsimp only; rw [e1, e2]
  · dsimp only; rw [hz]; exact hg0 _ (hF' p hp1 hp2)
  · obtain ⟨e1, e2⟩ := he i (by omega) h2 (by omega)
    simp only [show ¬ i < p by omega, ↓reduceIte] at e1 e2
    dsimp only; rw [e1, e2]

theorem isF_sumR' {g : ℕ → B} {n : ℕ} (hg : ∀ j, 1 ≤ j → j ≤ n → IsF (g j)) :
    IsF (sumR g n) := by
  obtain ⟨r, hr, -⟩ := sumR_repr g n hg
  exact ⟨r, hr⟩

theorem sumR_zero {n : ℕ} {g : ℕ → B} (hg : ∀ j, 1 ≤ j → j ≤ n → g j = Bin64.fin 0) :
    sumR g n = Bin64.fin 0 := by
  induction n with
  | zero => exact b_zero
  | succ n ih =>
    rw [sumR, ih (fun j h1 h2 => hg j h1 (by omega)), hg (n + 1) (by omega) le_rfl, b_add]
    simp [fadd]

theorem isF_neg {a : B} (ha : IsF a) : IsF (Elem.neg a) := by
  obtain ⟨x, rfl⟩ := ha; exact ⟨_, rfl⟩

/-- **Padding ring A does not change the planar overlap.** In binary64, for
finite coordinates, a ring A' that is ring A with one zero-length edge
inserted (`PadAt`) gives bit-for-bit the same `planarRef`. -/
theorem planar_pad_A {MA MA' MB : List (List (List B))} {ca na cb nb p : ℕ} (ha : 1 ≤ na)
    (hb : 1 ≤ nb) (hP : PadAt MA MA' ca na p) (hFA : AllF MA ca na)
    (hFA' : AllF MA' ca (na + 1)) (hFB : AllF MB cb nb) :
    planarRef MA' ca (na + 1) MB cb nb = planarRef MA ca na MB cb nb := by
  have hfan := fan_pad ha hP hFA hFA'
  have hd : dispR MA' ca (na + 1) MB cb nb = dispR MA ca na MB cb nb := by
    unfold dispR; rw [scale_pad ha hP hFA]
  have hdF := isF_disp ha hb hFA hFB
  have hO' := hFA 1 le_rfl ha
  have hO : vat MA' ca 1 = vat MA ca 1 := hP.2.2.1
  unfold planarRef
  simp only [hfan, hd, hO]
  rw [sum_edges_pad hP hFA hFA' (fun u v => wholeR MB cb nb _ _ _ _ u v)
      (fun u v hu hv => isF_whole _ _ _ (isF_sgn _) _ _ hO' hu hv)
      (fun u hu => whole_zero_edge _ _ _ (isF_sgn _) _ _ hO' hu),
    sumR_congr (fun i _ _ => whole_pad ha hP hFA' _ _ hdF _ _ _),
    sum_edges_pad hP hFA hFA' (fun u v => sumR (fun j => pairR _ u v (vat MB cb j)
        (vat MB cb (nxt nb j)) _ _ _) nb)
      (fun u v hu hv => isF_sumR' (fun j j1 j2 => isF_pair hO' hu hv (isF_vat_edge hFB j1 j2).1
        (isF_vat_edge hFB j1 j2).2 (isF_sgn _) (isF_sgn _) _))
      (fun u hu => sumR_zero (fun j j1 j2 => pair_zero_edge_A hO' hu (isF_vat_edge hFB j1 j2).1
        (isF_vat_edge hFB j1 j2).2 (isF_sgn _) (isF_sgn _) hdF))]

/-- **Padding ring B does not change the planar overlap.** -/
theorem planar_pad_B {MA MB MB' : List (List (List B))} {ca na cb nb p : ℕ} (ha : 1 ≤ na)
    (hb : 1 ≤ nb) (hP : PadAt MB MB' cb nb p) (hFA : AllF MA ca na) (hFB : AllF MB cb nb)
    (hFB' : AllF MB' cb (nb + 1)) :
    planarRef MA ca na MB' cb (nb + 1) = planarRef MA ca na MB cb nb := by
  have hfan := fan_pad hb hP hFB hFB'
  have hd : dispR MA ca na MB' cb (nb + 1) = dispR MA ca na MB cb nb := by
    unfold dispR; rw [scale_pad hb hP hFB]
  have hdF := isF_disp ha hb hFA hFB
  have hO' := hFA 1 le_rfl ha
  unfold planarRef
  simp only [hfan, hd]
  rw [sumR_congr (fun i _ _ => whole_pad hb hP hFB' _ _ (isF_neg hdF) _ _ _),
    sum_edges_pad hP hFB hFB' (fun u v => wholeR MA ca na _ _ _ _ u v)
      (fun u v hu hv => isF_whole _ _ _ (isF_sgn _) _ _ hO' hu hv)
      (fun u hu => whole_zero_edge _ _ _ (isF_sgn _) _ _ hO' hu),
    sumR_congr (fun i i1 i2 => sum_edges_pad hP hFB hFB' (fun u v => pairR _ _ _ u v _ _ _)
      (fun u v hu hv => isF_pair hO' (isF_vat_edge hFA i1 i2).1 (isF_vat_edge hFA i1 i2).2 hu hv
        (isF_sgn _) (isF_sgn _) _)
      (fun u hu => pair_zero_edge_B hO' (isF_vat_edge hFA i1 i2).1 (isF_vat_edge hFA i1 i2).2 hu
        (isF_sgn _) (isF_sgn _) hdF))]

/-! ## Repeated vertices are zero-length edges -/

/-- Vertex `j` repeated after itself (a consecutive duplicate). -/
theorem pad_dup_edges {M M' : List (List (List B))} {c n j : ℕ} (hj1 : 1 ≤ j) (hjn : j ≤ n)
    (h : ∀ i, 1 ≤ i → i ≤ n + 1 → vat M' c i = vat M c (if i ≤ j then i else i - 1)) :
    PadAt M M' c n j := by
  refine ⟨hj1, by omega, by rw [h 1 le_rfl (by omega)]; simp [show 1 ≤ j from hj1], ?_,
    fun i h1 h2 hi => ⟨?_, ?_⟩⟩
  · unfold nxt
    simp only [show j < n + 1 by omega, ↓reduceIte]
    rw [h (j + 1) (by omega) (by omega), h j hj1 (by omega)]
    simp [show ¬ (j + 1 ≤ j) by omega]
  · rw [h i h1 h2]; congr 1; split_ifs <;> omega
  · unfold nxt
    by_cases hin : i < n + 1
    · simp only [hin, ↓reduceIte]
      rw [h (i + 1) (by omega) (by omega)]
      congr 1
      split_ifs <;> omega
    · simp only [hin, ↓reduceIte]
      rw [h 1 le_rfl (by omega)]
      congr 1
      split_ifs <;> omega

/-- Vertex 1 appended after the last (an explicit closing duplicate). -/
theorem pad_close_edges {M M' : List (List (List B))} {c n : ℕ} (hn : 1 ≤ n)
    (h : ∀ i, 1 ≤ i → i ≤ n + 1 → vat M' c i = vat M c (if i ≤ n then i else 1)) :
    PadAt M M' c n (n + 1) := by
  refine ⟨by omega, le_rfl, by rw [h 1 le_rfl (by omega)]; simp [hn], ?_,
    fun i h1 h2 hi => ⟨?_, ?_⟩⟩
  · unfold nxt
    simp only [lt_irrefl, ↓reduceIte]
    rw [h 1 le_rfl (by omega), h (n + 1) (by omega) le_rfl]
    simp [hn]
  · rw [h i h1 h2]; congr 1; split_ifs <;> omega
  · unfold nxt
    simp only [show i < n + 1 by omega, ↓reduceIte]
    rw [h (i + 1) (by omega) (by omega)]
    congr 1

/-! ## About the evaluated template -/

/-- The environment of `planar_template_eq`. -/
noncomputable abbrev envP (MA : List (List (List B))) (ca : ℕ) (MB : List (List (List B))) (cb : ℕ) : Env B :=
  [("RA", .arr3 MA), ("CA", .num (fin (ca : ℝ))), ("RB", .arr3 MB), ("CB", .num (fin (cb : ℝ)))]

/-- **The padded ring A gives the same template value**, bit for bit, in
binary64: `overlap_area_planar` on ring A' (A with a zero-length edge
inserted, `na + 1` slots) equals it on ring A (`na` slots). -/
theorem planar_template_pad_A {MA MA' MB : List (List (List B))} {ca na cb nb p : ℕ}
    (hSA : Shape MA ca na) (hSA' : Shape MA' ca (na + 1)) (hSB : Shape MB cb nb) (ha : 1 ≤ na)
    (hb : 1 ≤ nb) (han : na + 1 < 2 ^ 53) (hbn : nb < 2 ^ 53) (hP : PadAt MA MA' ca na p)
    (hFA : AllF MA ca na) (hFA' : AllF MA' ca (na + 1)) (hFB : AllF MB cb nb) :
    evalApplyIn Esm.Lib.Geometry.lib 32 Esm.Lib.Geometry.overlap_area_planar (bindP (na + 1) nb) (envP MA' ca MB cb) =
      evalApplyIn Esm.Lib.Geometry.lib 32 Esm.Lib.Geometry.overlap_area_planar (bindP na nb) (envP MA ca MB cb) := by
  rw [planar_template_eq hSA' hSB (by omega) hb han hbn,
    planar_template_eq hSA hSB ha hb (by omega) hbn, planar_pad_A ha hb hP hFA hFA' hFB]

/-- **The padded ring B gives the same template value**, bit for bit. -/
theorem planar_template_pad_B {MA MB MB' : List (List (List B))} {ca na cb nb p : ℕ}
    (hSA : Shape MA ca na) (hSB : Shape MB cb nb) (hSB' : Shape MB' cb (nb + 1)) (ha : 1 ≤ na)
    (hb : 1 ≤ nb) (han : na < 2 ^ 53) (hbn : nb + 1 < 2 ^ 53) (hP : PadAt MB MB' cb nb p)
    (hFA : AllF MA ca na) (hFB : AllF MB cb nb) (hFB' : AllF MB' cb (nb + 1)) :
    evalApplyIn Esm.Lib.Geometry.lib 32 Esm.Lib.Geometry.overlap_area_planar (bindP na (nb + 1)) (envP MA ca MB' cb) =
      evalApplyIn Esm.Lib.Geometry.lib 32 Esm.Lib.Geometry.overlap_area_planar (bindP na nb) (envP MA ca MB cb) := by
  rw [planar_template_eq hSA hSB' ha (by omega) han hbn,
    planar_template_eq hSA hSB ha hb han (by omega), planar_pad_B ha hb hP hFA hFB hFB']

end Esm.Closed.GeometryAst
