import Esm.Closed.Relational.TemplateAst
import Esm.Lib.Geometry

/-!
# The planar overlap template of `lib/geometry.esm`

`Esm/Lib/Geometry.lean` holds the templates of `lib/geometry.esm` (generated,
checked current in CI). This file is about `overlap_area_planar`: the overlap
area of two convex polygons, cell `cell_a` of the `[cells, nv_a, 2]` ring
stack `ring_a` and cell `cell_b` of `ring_b`, by Green's theorem — each edge's
shoelace term about the first vertex of ring A, times the length of the
parameter interval inside the other ring. That length is 1 if the edge's end is
inside (a `min` over the other ring's lines), plus a signed crossing parameter
for every edge of the other ring it crosses (a `+` over the pairs of edges, which
adds what a crossing gives both edges). Sides are decided with ring
B displaced by a small common amount, so no test is a tie.

* `expand_planar`: the expansion is, by computation, the tree `planarA` built
  from the named shapes below (the same names as in the library's comments).
* `planar_template_eq`: at every scalar type with `RealNaN` and `ExprLaws`,
  the expansion evaluated on two rank-3 ring stacks is `planarRef`, a Lean
  transcription of the clip-area algorithm on the two vertex lists: the
  shoelace fans `fan`, the orientation signs `sgn`, the displacement `disp`, the
  side test `ins`, the crossing term `pair`, and the folds (`+` from `+0`,
  `min`, `max`) in the template's order.

Nothing here is a statement about areas in real arithmetic: the reference is
the algorithm, operation for operation, and the theorem is that the template
computes it. esm-spec §9.8.4 makes the overlap formulas real-valued definitions
(Q-126): this operation order, the shipped template's, is one admissible binary64
realization of them, not the only conforming one.
-/

namespace Esm.Closed.GeometryAst

open Esm.Expr Esm.Closed Esm.Closed.Template Esm.Closed.TemplateAst Esm.Closed.RelationalAst
open Scalar RealNaN

set_option linter.unusedSectionVars false

/-! ## The shapes -/

/-- A vertex as its two coordinate expressions. -/
abbrev P2 := Ast × Ast

def subA (a b : Ast) : Ast := .node "-" [a, b]
def mulA (a b : Ast) : Ast := .node "*" [a, b]
def addA (a b : Ast) : Ast := .node "+" [a, b]
def absA (a : Ast) : Ast := .node "abs" [a]
def iteA (c a b : Ast) : Ast := .node "ifelse" [c, a, b]

/-- `index(R, C, i, d)`. -/
def ixA3 (R C i : Ast) (d : ℤ) : Ast := .node "index" [R, C, i, .num d 0]
def vtx (R C i : Ast) : P2 := (ixA3 R C i 1, ixA3 R C i 2)
/-- The next vertex slot, `ifelse(k < nv, k + 1, 1)` (implicit closure). -/
def nxtA (k : String) (N : Ast) : Ast :=
  .node "ifelse" [.node "<" [.var k, N], .node "+" [.var k, .num 1 0], .num 1 0]

/-- `(Q1 − Q0) × (P − Q0)`: the side of `P` relative to the edge `Q0 → Q1`. -/
def crossA (Q0 Q1 P : P2) : Ast :=
  subA (mulA (subA Q1.1 Q0.1) (subA P.2 Q0.2)) (mulA (subA Q1.2 Q0.2) (subA P.1 Q0.1))

/-- The crossing parameter `c0 / (c0 − c1)` (`c0 / 1` when they are equal). -/
def ratioA (c0 c1 : Ast) : Ast :=
  .node "/" [c0, iteA (.node "==" [c0, c1]) (.num 1 0) (subA c0 c1)]

/-- `L1(Q1 − Q0)`. -/
def lenA (Q0 Q1 : P2) : Ast := addA (absA (subA Q1.1 Q0.1)) (absA (subA Q1.2 Q0.2))

/-- The slope of the displacement's direction `(1, slope)`. -/
def slopeA : Ast := .num 7310585786300049 16

/-- `1` when `P`, displaced by `h (1, slope)`, is on the inner side of the line of
`Q0 → Q1` of a ring of orientation `s`, or that edge is no longer than `|h|`; else `0`. -/
def insA (Q0 Q1 P : P2) (s h : Ast) : Ast :=
  iteA (.node "or" [.node "<=" [lenA Q0 Q1, absA h],
      .node ">=" [mulA s (addA (crossA Q0 Q1 P) (mulA h
        (subA (mulA (subA Q1.1 Q0.1) slopeA) (mulA (subA Q1.2 Q0.2) (.num 1 0))))), .num 0 0]])
    (.num 1 0) (.num 0 0)

/-- The crossing parameter when both pairs of end points are on opposite sides, else `0`. -/
def crossTA (io ac c0 c1 : Ast) : Ast :=
  iteA (.node "or" [.node "==" [io, .num 0 0], .node "==" [ac, .num 0 0]]) (.num 0 0)
    (ratioA c0 c1)

/-- What the crossing of edge `P0 → P1` of ring A and edge `Q0 → Q1` of ring B adds, for
both polygons. -/
def pairA (O P0 P1 Q0 Q1 : P2) (sA sB h : Ast) : Ast :=
  let io := subA (insA Q0 Q1 P0 sB (.node "-" [h])) (insA Q0 Q1 P1 sB (.node "-" [h]))
  let jo := subA (insA P0 P1 Q0 sA h) (insA P0 P1 Q1 sA h)
  addA (mulA io (.node "*" [sA, crossTA io jo (crossA Q0 Q1 P0) (crossA Q0 Q1 P1),
      crossA O P0 P1]))
    (mulA jo (.node "*" [sB, crossTA jo io (crossA P0 P1 Q0) (crossA P0 P1 Q1), crossA O Q0 Q1]))

def gargs : List Ast := [.var "RA", .var "RB"]

def sumA (k : String) (N body : Ast) : Ast := .faq [] "+" (.cons k [.num 1 0, N] .nil) body gargs
def minA (k : String) (N body : Ast) : Ast := .faq [] "min" (.cons k [.num 1 0, N] .nil) body gargs
def maxA (k : String) (N body : Ast) : Ast := .faq [] "max" (.cons k [.num 1 0, N] .nil) body gargs

/-- The signed shoelace fan of a ring about its first vertex. -/
def fanA (R C N : Ast) (k : String) : Ast :=
  sumA k N (crossA (vtx R C (.num 1 0)) (vtx R C (.var k)) (vtx R C (nxtA k N)))

/-- The orientation sign `ifelse(fan >= 0, 1, -1)`. -/
def sgnA (fan : Ast) : Ast := iteA (.node ">=" [fan, .num 0 0]) (.num 1 0) (.num (-1) 0)

def RA : Ast := .var "RA"
def CA : Ast := .var "CA"
def RB : Ast := .var "RB"
def CB : Ast := .var "CB"

def k1 : String := "k_overlap_area_planar_1"
def k2 : String := "k_overlap_area_planar_2"
def k3 : String := "k_overlap_area_planar_3"
def k4 : String := "k_overlap_area_planar_4"
def k5 : String := "k_overlap_area_planar_5"
def k6 : String := "k_overlap_area_planar_6"
def k7 : String := "k_overlap_area_planar_7"
def k8 : String := "k_overlap_area_planar_8"

def k9 : String := "k_overlap_area_planar_9"
def k10 : String := "k_overlap_area_planar_10"

/-- The largest L1 norm of a ring's vertex. -/
def scaleA (R C N : Ast) (k : String) : Ast :=
  maxA k N (addA (absA (ixA3 R C (.var k) 1)) (absA (ixA3 R C (.var k) 2)))

/-- The size of ring B's displacement. -/
def dispA (NA NB : Ast) : Ast :=
  mulA (.node "max" [scaleA RA CA NA k9, scaleA RB CB NB k10]) (.num 1 13)

/-- The term of an edge `P0 → P1` whose end is inside the ring `R`, `C` of `N` slots. -/
def wholeA (R C N : Ast) (ki : String) (sP sQ hP : Ast) (O P0 P1 : P2) : Ast :=
  .node "*" [sP, minA ki N (insA (vtx R C (.var ki)) (vtx R C (nxtA ki N)) P1 sQ hP),
    crossA O P0 P1]

/-- The template's expansion, with `NA`, `NB` the two vertex-slot counts. -/
def planarA (NA NB : Ast) : Ast :=
  let fA := fanA RA CA NA k1
  let fB := fanA RB CB NB k2
  let sA := sgnA fA
  let sB := sgnA fB
  let h := dispA NA NB
  let O := vtx RA CA (.num 1 0)
  iteA (.node "or" [.node "==" [fA, .num 0 0], .node "==" [fB, .num 0 0]]) (.num 0 0)
    (.node "max" [.num 0 0, mulA (.node "+" [
      sumA k3 NA (wholeA RB CB NB k4 sA sB (.node "-" [h]) O (vtx RA CA (.var k3))
        (vtx RA CA (nxtA k3 NA))),
      sumA k5 NB (wholeA RA CA NA k6 sB sA h O (vtx RB CB (.var k5))
        (vtx RB CB (nxtA k5 NB))),
      sumA k7 NA (sumA k8 NB (pairA O (vtx RA CA (.var k7)) (vtx RA CA (nxtA k7 NA))
        (vtx RB CB (.var k8)) (vtx RB CB (nxtA k8 NB)) sA sB h))]) (.num 5 1)])

def bindP (na nb : ℕ) : Bindings :=
  [("ring_a", RA), ("cell_a", CA), ("nv_a", .num (na : ℤ) 0),
   ("ring_b", RB), ("cell_b", CB), ("nv_b", .num (nb : ℤ) 0)]

set_option maxHeartbeats 4000000 in
theorem expand_planar (na nb : ℕ) :
    expandIn Esm.Lib.Geometry.lib 32 Esm.Lib.Geometry.overlap_area_planar (bindP na nb) =
      .ok (planarA (.num (na : ℤ) 0) (.num (nb : ℤ) 0)) := rfl

/-! ## The reference: the clip-area algorithm on two vertex lists -/

section Ref

variable {α : Type} [Scalar α] [Lits α] [Elem α]

/-- Coordinate `d` of vertex `i` of cell `c` (all 1-based), NaN when absent. -/
def crd (M : List (List (List α))) (c i d : ℕ) : α :=
  ((M.getD (c - 1) []).getD (i - 1) []).getD (d - 1) nan

/-- The next vertex slot (implicit closure). -/
def nxt (n i : ℕ) : ℕ := if i < n then i + 1 else 1

/-- A vertex. -/
abbrev V (α : Type) := α × α

def vat (M : List (List (List α))) (c i : ℕ) : V α := (crd M c i 1, crd M c i 2)

def crossR (q0 q1 p : V α) : α :=
  sub (mul (sub q1.1 q0.1) (sub p.2 q0.2)) (mul (sub q1.2 q0.2) (sub p.1 q0.1))

def eqR (a b : α) : Bool := le a b && le b a

def ratioR (c0 c1 : α) : α := div c0 (if eqR c0 c1 then one else sub c0 c1)

def lenR (q0 q1 : V α) : α :=
  add (Elem.abs (sub q1.1 q0.1)) (Elem.abs (sub q1.2 q0.2))

def slopeR : α := Lits.ofDec 7310585786300049 16

/-- The side test: `1` inside, `0` outside. -/
def insR (q0 q1 p : V α) (s h : α) : α :=
  if le (lenR q0 q1) (Elem.abs h) ||
      le zero (mul s (add (crossR q0 q1 p)
        (mul h (sub (mul (sub q1.1 q0.1) slopeR) (mul (sub q1.2 q0.2) one)))))
    then one else zero

def crossTR (io ac c0 c1 : α) : α :=
  if eqR io zero || eqR ac zero then zero else ratioR c0 c1

/-- What the crossing of edge `p0 → p1` of ring A and edge `q0 → q1` of ring B adds, for
both polygons. -/
def pairR (o p0 p1 q0 q1 : V α) (sA sB h : α) : α :=
  let io := sub (insR q0 q1 p0 sB (Elem.neg h)) (insR q0 q1 p1 sB (Elem.neg h))
  let jo := sub (insR p0 p1 q0 sA h) (insR p0 p1 q1 sA h)
  add (mul io (mul (mul sA (crossTR io jo (crossR q0 q1 p0) (crossR q0 q1 p1))) (crossR o p0 p1)))
    (mul jo (mul (mul sB (crossTR jo io (crossR p0 p1 q0) (crossR p0 p1 q1))) (crossR o q0 q1)))

/-- A `faq` `+` over `[1, n]` from the `+0` seed. -/
def sumR (g : ℕ → α) : ℕ → α
  | 0 => zero
  | n + 1 => add (sumR g n) (g (n + 1))

def fanR (M : List (List (List α))) (c n : ℕ) : α :=
  sumR (fun j => crossR (vat M c 1) (vat M c j) (vat M c (nxt n j))) n

def sgnR (f : α) : α := if le zero f then one else Lits.ofDec (-1) 0

/-- The largest L1 norm of a ring's vertex. -/
def scaleR (M : List (List (List α))) (c n : ℕ) : α :=
  foldR fmax (fun j => add (Elem.abs (vat M c j).1) (Elem.abs (vat M c j).2)) (n - 1)

/-- The size of ring B's displacement. -/
def dispR (MA : List (List (List α))) (ca na : ℕ) (MB : List (List (List α))) (cb nb : ℕ) : α :=
  mul (fmax (scaleR MA ca na) (scaleR MB cb nb)) (Lits.ofDec 1 13)

/-- The term of an edge `p0 → p1` whose end is inside ring `Q`. -/
def wholeR (Q : List (List (List α))) (cq nq : ℕ) (sP sQ hP : α) (O p0 p1 : V α) : α :=
  mul (mul sP (foldR fmin (fun j => insR (vat Q cq j) (vat Q cq (nxt nq j)) p1 sQ hP) (nq - 1)))
    (crossR O p0 p1)

/-- **The planar clip-area algorithm**, as `lib/geometry.esm` writes it:
`n ≥ 1` slots per ring. -/
def planarRef (MA : List (List (List α))) (ca na : ℕ) (MB : List (List (List α))) (cb nb : ℕ) :
    α :=
  let fA := fanR MA ca na
  let fB := fanR MB cb nb
  let sA := sgnR fA
  let sB := sgnR fB
  let h := dispR MA ca na MB cb nb
  let O := vat MA ca 1
  if eqR fA zero || eqR fB zero then zero else
    fmax zero (mul (add (add
      (sumR (fun i => wholeR MB cb nb sA sB (Elem.neg h) O (vat MA ca i) (vat MA ca (nxt na i))) na)
      (sumR (fun i => wholeR MA ca na sB sA h O (vat MB cb i) (vat MB cb (nxt nb i))) nb))
      (sumR (fun i => sumR (fun j => pairR O (vat MA ca i) (vat MA ca (nxt na i)) (vat MB cb j)
        (vat MB cb (nxt nb j)) sA sB h) nb) na)) (Lits.ofDec 5 1))

end Ref

/-! ## Evaluating the shapes -/

section Eval

variable {α : Type} [Scalar α] [RealNaN α] [Lits α] [Elem α] [ExprLaws α]

/-- `a` evaluates to the scalar `v`. -/
abbrev EV (env : Env α) (a : Ast) (v : α) : Prop := eval a env = .ok (.num v)

/-- `a` evaluates to the truth value `b`. -/
abbrev EB (env : Env α) (a : Ast) (b : Bool) : Prop := eval a env = .ok (.num (ofBool b : α))

theorem op_abs' : Op.ofString "abs" = .strict .abs := rfl
theorem op_lt' : Op.ofString "<" = .strict .lt := rfl
theorem op_eq'' : Op.ofString "==" = .strict .eq := rfl
theorem op_and'' : Op.ofString "and" = .strict .and := rfl
theorem op_or'' : Op.ofString "or" = .strict .or := rfl

variable {env : Env α}

theorem ev_un' {op : String} {o : StrictOp} (hop : Op.ofString op = .strict o) {a : Ast} {u : α}
    (ha : eval a env = .ok (.num u)) (notGather : o ≠ .index := by decide) :
    eval (.node op [a]) env = (applyStrict o [.num u]).map Val.num := by
  exact eval_strict_numbers env op [a] o [u] hop notGather
    (by simp [evalList, ha, bind, Except.bind, pure, Except.pure])

theorem ev_tri {op : String} {o : StrictOp} (hop : Op.ofString op = .strict o) {a b c : Ast}
    {u v w : α} (ha : EV env a u) (hb : EV env b v) (hc : EV env c w)
    (notGather : o ≠ .index := by decide) :
    eval (.node op [a, b, c]) env = (applyStrict o [.num u, .num v, .num w]).map Val.num := by
  exact eval_strict_numbers env op [a, b, c] o [u, v, w] hop notGather
    (by simp [evalList, ha, hb, hc, bind, Except.bind, pure, Except.pure])

theorem ev_quad {op : String} {o : StrictOp} (hop : Op.ofString op = .strict o) {a b c d : Ast}
    {u v w x : α} (ha : EV env a u) (hb : EV env b v) (hc : EV env c w) (hd : EV env d x)
    (notGather : o ≠ .index := by decide) :
    eval (.node op [a, b, c, d]) env =
      (applyStrict o [.num u, .num v, .num w, .num x]).map Val.num := by
  exact eval_strict_numbers env op [a, b, c, d] o [u, v, w, x] hop notGather
    (by simp [evalList, ha, hb, hc, hd, bind, Except.bind, pure, Except.pure])

theorem ev_lit (m : ℤ) (e : ℕ) : EV env (.num m e) (Lits.ofDec m e : α) := rfl

theorem ev_absA {a : Ast} {u : α} (ha : EV env a u) : EV env (absA a) (Elem.abs u) := by
  unfold EV absA; rw [ev_un' op_abs' ha]; rfl

theorem ev_negA {a : Ast} {u : α} (ha : EV env a u) : EV env (.node "-" [a]) (Elem.neg u) := by
  unfold EV; rw [ev_un' op_sub ha]; rfl

theorem ev_subA {a b : Ast} {u v : α} (ha : EV env a u) (hb : EV env b v) :
    EV env (subA a b) (sub u v) := ev_sub ha hb
theorem ev_mulA {a b : Ast} {u v : α} (ha : EV env a u) (hb : EV env b v) :
    EV env (mulA a b) (mul u v) := ev_mul ha hb
theorem ev_addA {a b : Ast} {u v : α} (ha : EV env a u) (hb : EV env b v) :
    EV env (addA a b) (add u v) := ev_add ha hb

theorem ev_mul3 {a b c : Ast} {u v w : α} (ha : EV env a u) (hb : EV env b v) (hc : EV env c w) :
    EV env (.node "*" [a, b, c]) (mul (mul u v) w) := by
  unfold EV; rw [ev_tri op_mul ha hb hc]; rfl

theorem ev_add3 {a b c : Ast} {u v w : α} (ha : EV env a u) (hb : EV env b v) (hc : EV env c w) :
    EV env (.node "+" [a, b, c]) (add (add u v) w) := by
  unfold EV; rw [ev_tri op_add ha hb hc]; rfl

theorem ev_mul4 {a b c d : Ast} {u v w x : α} (ha : EV env a u) (hb : EV env b v)
    (hc : EV env c w) (hd : EV env d x) :
    EV env (.node "*" [a, b, c, d]) (mul (mul (mul u v) w) x) := by
  unfold EV; rw [ev_quad op_mul ha hb hc hd]; rfl

theorem ev_maxA {a b : Ast} {u v : α} (ha : EV env a u) (hb : EV env b v) :
    EV env (.node "max" [a, b]) (fmax u v) := by
  unfold EV; rw [ev_bin op_max ha hb]; rfl

theorem ev_divA {a b : Ast} {u v : α} (ha : EV env a u) (hb : EV env b v) :
    EV env (.node "/" [a, b]) (div u v) := ev_div ha hb

theorem ev_leA {a b : Ast} {u v : α} (ha : EV env a u) (hb : EV env b v) :
    EB env (.node "<=" [a, b]) (le u v) := ev_le ha hb

theorem ev_geA {a b : Ast} {u v : α} (ha : EV env a u) (hb : EV env b v) :
    EB env (.node ">=" [a, b]) (le v u) := ev_ge ha hb

theorem ev_ltA {a b : Ast} {u v : α} (ha : EV env a u) (hb : EV env b v) :
    EB env (.node "<" [a, b]) (lt u v) := by
  unfold EB; rw [ev_bin op_lt' ha hb]; rfl

theorem ev_eqA {a b : Ast} {u v : α} (ha : EV env a u) (hb : EV env b v) :
    EB env (.node "==" [a, b]) (eqR u v) := by
  unfold EB; rw [ev_bin op_eq'' ha hb]; rfl

theorem ev_andA {a b : Ast} {p q : Bool} (ha : EB env a p) (hb : EB env b q) :
    EB env (.node "and" [a, b]) (p && q) := by
  unfold EB; rw [ev_bin op_and'' ha hb]
  simp [applyStrict, asNum, bind, Except.bind, pure, Except.pure, Except.map, truthy_ofBool]

theorem ev_orA {a b : Ast} {p q : Bool} (ha : EB env a p) (hb : EB env b q) :
    EB env (.node "or" [a, b]) (p || q) := by
  unfold EB; rw [ev_bin op_or'' ha hb]
  simp [applyStrict, asNum, bind, Except.bind, pure, Except.pure, Except.map, truthy_ofBool]

theorem ev_iteA {c a b : Ast} {p : Bool} {u v : α} (hc : EB env c p) (ha : EV env a u)
    (hb : EV env b v) : EV env (iteA c a b) (if p then u else v) := by
  unfold EV iteA; rw [ev_ifelse hc]; cases p <;> simpa

theorem ev_one' : EV env (.num 1 0) (one : α) := rfl
theorem ev_zero' : EV env (.num 0 0) (zero : α) := rfl

/-! ### Vertices -/

/-- The cell `c` of `M` has `n` vertex slots of two coordinates. -/
def Shape (M : List (List (List α))) (c n : ℕ) : Prop :=
  1 ≤ c ∧ c ≤ M.length ∧ n ≤ (M.getD (c - 1) []).length ∧
    ∀ i, 1 ≤ i → i ≤ n → 2 ≤ ((M.getD (c - 1) []).getD (i - 1) []).length

theorem ev_ix3 {R C i : Ast} {M : List (List (List α))} {c j n : ℕ} (dz : ℤ) (d : ℕ)
    (hdz : dz = d) (hd1 : 1 ≤ d) (hd2 : d ≤ 2) (hR : eval R env = .ok (.arr3 M))
    (hC : EV env C (fin (c : ℝ))) (hi : EV env i (fin (j : ℝ))) (hS : Shape M c n)
    (hj1 : 1 ≤ j) (hjn : j ≤ n) : EV env (ixA3 R C i dz) (crd M c j d) := by
  obtain ⟨c1, c2, cn, cv⟩ := hS
  have hv := cv j hj1 hjn
  subst hdz
  have hdl : (Lits.ofDec (d : ℤ) 0 : α) = fin (d : ℝ) := ofDec_nat' (by omega)
  have hc' : ((c : ℤ) - 1).toNat = c - 1 := by omega
  have hj' : ((j : ℤ) - 1).toNat = j - 1 := by omega
  have hd' : ((d : ℤ) - 1).toNat = d - 1 := by omega
  rw [List.getD_eq_getElem _ _ (show c - 1 < M.length by omega)] at cn hv
  rw [List.getD_eq_getElem _ _ (show j - 1 < M[c - 1].length by omega)] at hv
  rw [EV, ixA3, eval_index_materialized env R [C, i, .num (d : ℤ) 0]
    (literal_array_gather_barrier _ _ _ hR rfl)]
  simp only [evalList, eval, hR, hC, hi, bind, Except.bind, pure, Except.pure, hdl]
  simp [zeroGhostRead, applyWholeStrict, hasInf, applyStrict, asNum, asInt, toInt_nat, indexVal, crd, hc', hj', hd', c1, c2, hj1,
    hd1, bind, Except.bind, pure, Except.pure,
    List.getElem?_eq_getElem (show c - 1 < M.length by omega),
    List.getElem?_eq_getElem (show j - 1 < M[c - 1].length by omega),
    List.getElem?_eq_getElem (show d - 1 < M[c - 1][j - 1].length by omega),
    show (j : ℤ) ≤ (M[c - 1].length : ℤ) by omega, show (d : ℤ) ≤ (M[c - 1][j - 1].length : ℤ) by omega]

theorem ev_vtx {R C i : Ast} {M : List (List (List α))} {c j n : ℕ}
    (hR : eval R env = .ok (.arr3 M)) (hC : EV env C (fin (c : ℝ))) (hi : EV env i (fin (j : ℝ)))
    (hS : Shape M c n) (hj1 : 1 ≤ j) (hjn : j ≤ n) :
    EV env (vtx R C i).1 (vat M c j).1 ∧ EV env (vtx R C i).2 (vat M c j).2 :=
  ⟨ev_ix3 1 1 rfl le_rfl (by norm_num) hR hC hi hS hj1 hjn,
    ev_ix3 2 2 rfl (by norm_num) le_rfl hR hC hi hS hj1 hjn⟩

theorem ev_nxt {k : String} {n j : ℕ} (hn : n < 2 ^ 53) (hk : EV env (.var k) (fin (j : ℝ)))
    (hjn : j ≤ n) : EV env (nxtA k (.num (n : ℤ) 0)) (fin (nxt n j : ℝ)) := by
  have hN : EV env (.num (n : ℤ) 0) (fin (n : ℝ)) := ev_nat env hn.le
  have hc : EB env (.node "<" [.var k, .num (n : ℤ) 0]) (decide (j < n)) := by
    have := ev_ltA hk hN
    rwa [lt_fin, show decide ((j : ℝ) < n) = decide (j < n) by simp] at this
  have h1 : EV env (.num 1 0) (fin ((1 : ℕ) : ℝ)) := ev_lit1 env
  have hs : EV env (.node "+" [.var k, .num 1 0]) (fin ((j + 1 : ℕ) : ℝ)) := by
    unfold EV; rw [ev_add hk h1, add_nat (by omega)]
  have := ev_iteA hc hs h1
  by_cases h : j < n
  · simp only [h, decide_true, ↓reduceIte] at this
    simpa only [nxt, nxtA, iteA, h, ↓reduceIte] using this
  · simp only [h, decide_false, Bool.false_eq_true, ↓reduceIte] at this
    simpa only [nxt, nxtA, iteA, h, ↓reduceIte] using this

/-! ### Edge quantities -/

theorem ev_cross {Q0 Q1 P : P2} {q0 q1 p : V α}
    (h0 : EV env Q0.1 q0.1 ∧ EV env Q0.2 q0.2) (h1 : EV env Q1.1 q1.1 ∧ EV env Q1.2 q1.2)
    (hp : EV env P.1 p.1 ∧ EV env P.2 p.2) : EV env (crossA Q0 Q1 P) (crossR q0 q1 p) :=
  ev_subA (ev_mulA (ev_subA h1.1 h0.1) (ev_subA hp.2 h0.2))
    (ev_mulA (ev_subA h1.2 h0.2) (ev_subA hp.1 h0.1))

theorem ev_ratio {c0 c1 : Ast} {u v : α} (h0 : EV env c0 u) (h1 : EV env c1 v) :
    EV env (ratioA c0 c1) (ratioR u v) :=
  ev_divA h0 (ev_iteA (ev_eqA h0 h1) ev_one' (ev_subA h0 h1))

theorem ev_ins {Q0 Q1 P : P2} {s h : Ast} {q0 q1 p : V α} {sv hv : α}
    (h0 : EV env Q0.1 q0.1 ∧ EV env Q0.2 q0.2) (h1 : EV env Q1.1 q1.1 ∧ EV env Q1.2 q1.2)
    (hp : EV env P.1 p.1 ∧ EV env P.2 p.2) (hs : EV env s sv) (hh : EV env h hv) :
    EV env (insA Q0 Q1 P s h) (insR q0 q1 p sv hv) :=
  ev_iteA (ev_orA
    (ev_leA (ev_addA (ev_absA (ev_subA h1.1 h0.1)) (ev_absA (ev_subA h1.2 h0.2))) (ev_absA hh))
    (ev_geA (ev_mulA hs (ev_addA (ev_cross h0 h1 hp) (ev_mulA hh
      (ev_subA (ev_mulA (ev_subA h1.1 h0.1) (ev_lit 7310585786300049 16))
        (ev_mulA (ev_subA h1.2 h0.2) ev_one'))))) ev_zero')) ev_one' ev_zero'

theorem ev_pair {O P0 P1 Q0 Q1 : P2} {sA sB h : Ast} {o p0 p1 q0 q1 : V α} {sa sb hv : α}
    (ho : EV env O.1 o.1 ∧ EV env O.2 o.2)
    (h2 : EV env P0.1 p0.1 ∧ EV env P0.2 p0.2) (h3 : EV env P1.1 p1.1 ∧ EV env P1.2 p1.2)
    (h0 : EV env Q0.1 q0.1 ∧ EV env Q0.2 q0.2) (h1 : EV env Q1.1 q1.1 ∧ EV env Q1.2 q1.2)
    (hsA : EV env sA sa) (hsB : EV env sB sb) (hh : EV env h hv) :
    EV env (pairA O P0 P1 Q0 Q1 sA sB h) (pairR o p0 p1 q0 q1 sa sb hv) := by
  have hio := ev_subA (ev_ins h0 h1 h2 hsB (ev_negA hh)) (ev_ins h0 h1 h3 hsB (ev_negA hh))
  have hjo := ev_subA (ev_ins h2 h3 h0 hsA hh) (ev_ins h2 h3 h1 hsA hh)
  exact ev_addA
    (ev_mulA hio (ev_mul3 hsA (ev_iteA (ev_orA (ev_eqA hio ev_zero') (ev_eqA hjo ev_zero'))
      ev_zero' (ev_ratio (ev_cross h0 h1 h2) (ev_cross h0 h1 h3))) (ev_cross ho h2 h3)))
    (ev_mulA hjo (ev_mul3 hsB (ev_iteA (ev_orA (ev_eqA hjo ev_zero') (ev_eqA hio ev_zero'))
      ev_zero' (ev_ratio (ev_cross h2 h3 h0) (ev_cross h2 h3 h1))) (ev_cross ho h0 h1)))

/-! ### The `+` reduction -/

theorem foldlM_sumR (g : ℕ → α) (step : α → ℤ → Except EvalError α) (M : ℕ)
    (hstep : ∀ acc (i : ℕ), i < M → step acc ((1 : ℤ) + i) = .ok (add acc (g (i + 1)))) :
    ∀ m, m ≤ M → ((List.range m).map (fun i : ℕ => (1 : ℤ) + i)).foldlM step zero =
      .ok (sumR g m) := by
  intro m
  induction m with
  | zero => intro _; rfl
  | succ m ih =>
    intro hm
    have hs := hstep (sumR g m) m (by omega)
    rw [List.range_succ, List.map_append, List.foldlM_append, ih (by omega)]
    simp only [List.map_cons, List.map_nil, List.foldlM_cons, List.foldlM_nil, bind,
      Except.bind, hs, pure, Except.pure, sumR]

theorem ev_faq_sum {k : String} {body : Ast} {args : List Ast} {n : ℕ} (hn : n ≤ 2 ^ 53)
    (g : ℕ → α)
    (hb : ∀ j : ℕ, 1 ≤ j → j ≤ n → EV ((k, .num (fin (j : ℝ))) :: env) body (g j)) :
    EV env (.faq [] "+" (.cons k [.num 1 0, .num (n : ℤ) 0] .nil) body args) (sumR g n) := by
  have o1 : (Lits.ofDec (1 : ℤ) 0 : α) = fin 1 := by
    simpa using ofDec_nat' (α := α) (j := 1) (by norm_num)
  have t1 : Lits.toInt? (fin 1 : α) = some 1 := by
    simpa using toInt_nat (α := α) 1
  have hi : indices 1 (n : ℤ) = (List.range n).map (fun i : ℕ => (1 : ℤ) + (i : ℤ)) := by
    simp [indices]
  have hfold := foldlM_sumR (α := α) g (fun acc j => do
      faqStep acc (← eval body ((k, .num (Lits.ofDec j 0)) :: env))) n ?_ n le_rfl
  · simp only [EV, eval, asNum, asInt, o1, t1, toInt_n hn, bind, Except.bind, pure,
      Except.pure, Option.bind, hi] at hfold ⊢
    rw [hfold]
  · intro acc i hi'
    have e : (Lits.ofDec ((1 : ℤ) + (i : ℤ)) 0 : α) = fin (((i + 1 : ℕ)) : ℝ) := by
      rw [show (1 : ℤ) + (i : ℤ) = ((i + 1 : ℕ) : ℤ) by push_cast; ring]
      exact ofDec_nat' (by omega)
    have := hb (i + 1) (by omega) (by omega)
    unfold EV at this
    simp only [e, this, faqStep, bind, Except.bind, pure, Except.pure, asNum]

end Eval

/-! ## The template, evaluated -/

section Main

variable {α : Type} [Scalar α] [RealNaN α] [Lits α] [Elem α] [ExprLaws α]

/-- The environment binds the two ring stacks and the two cell indices. -/
def Good (MA : List (List (List α))) (ca : ℕ) (MB : List (List (List α))) (cb : ℕ)
    (env : Env α) : Prop :=
  env.lookup "RA" = some (.arr3 MA) ∧ env.lookup "CA" = some (.num (fin (ca : ℝ))) ∧
    env.lookup "RB" = some (.arr3 MB) ∧ env.lookup "CB" = some (.num (fin (cb : ℝ)))

theorem good_cons {MA MB : List (List (List α))} {ca cb : ℕ} {env : Env α} {kk : String}
    (v : Val α) (hk : kk ∈ [k1, k2, k3, k4, k5, k6, k7, k8, k9, k10]) (h : Good MA ca MB cb env) :
    Good MA ca MB cb ((kk, v) :: env) := by
  obtain ⟨h1, h2, h3, h4⟩ := h
  simp only [List.mem_cons, List.not_mem_nil, or_false] at hk
  rcases hk with rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl <;>
    exact ⟨by simpa [List.lookup, k1, k2, k3, k4, k5, k6, k7, k8, k9, k10] using h1,
      by simpa [List.lookup, k1, k2, k3, k4, k5, k6, k7, k8, k9, k10] using h2,
      by simpa [List.lookup, k1, k2, k3, k4, k5, k6, k7, k8, k9, k10] using h3,
      by simpa [List.lookup, k1, k2, k3, k4, k5, k6, k7, k8, k9, k10] using h4⟩

theorem lookup_head {env : Env α} {kk : String} {j : ℕ} :
    EV ((kk, .num (fin (j : ℝ))) :: env) (.var kk) (fin (j : ℝ)) :=
  ev_lookup _ (by simp)

theorem lookup_under {env : Env α} {kk kk' : String} {v : Val α} {j : ℕ} (hne : kk ≠ kk')
    (h : EV env (.var kk) (fin (j : ℝ))) : EV ((kk', v) :: env) (.var kk) (fin (j : ℝ)) := by
  have hb : (kk == kk') = false := by simp [hne]
  unfold EV at h ⊢
  simp only [eval] at h ⊢
  simp only [List.lookup, hb]
  exact h

variable {MA MB : List (List (List α))} {ca cb na nb : ℕ}

theorem ev_vA {env : Env α} (hG : Good MA ca MB cb env) (hS : Shape MA ca na) {i : Ast} {j : ℕ}
    (hi : EV env i (fin (j : ℝ))) (hj1 : 1 ≤ j) (hjn : j ≤ na) :
    EV env (vtx RA CA i).1 (vat MA ca j).1 ∧ EV env (vtx RA CA i).2 (vat MA ca j).2 :=
  ev_vtx (ev_lookup _ hG.1) (ev_lookup _ hG.2.1) hi hS hj1 hjn

theorem ev_vB {env : Env α} (hG : Good MA ca MB cb env) (hS : Shape MB cb nb) {i : Ast} {j : ℕ}
    (hi : EV env i (fin (j : ℝ))) (hj1 : 1 ≤ j) (hjn : j ≤ nb) :
    EV env (vtx RB CB i).1 (vat MB cb j).1 ∧ EV env (vtx RB CB i).2 (vat MB cb j).2 :=
  ev_vtx (ev_lookup _ hG.2.2.1) (ev_lookup _ hG.2.2.2) hi hS hj1 hjn

theorem nxt_mem {n j : ℕ} (h1 : 1 ≤ j) (h2 : j ≤ n) : 1 ≤ nxt n j ∧ nxt n j ≤ n := by
  unfold nxt; split <;> omega

theorem ev_fanRA {env : Env α} (hG : Good MA ca MB cb env) (hS : Shape MA ca na) (h1 : 1 ≤ na)
    (hn : na < 2 ^ 53) : EV env (fanA RA CA (.num (na : ℤ) 0) k1) (fanR MA ca na) := by
  refine ev_faq_sum hn.le _ (fun j j1 jn => ?_)
  have hG' := good_cons (.num (fin (j : ℝ))) (by simp) hG (kk := k1)
  have hx := nxt_mem j1 jn
  exact ev_cross (ev_vA hG' hS (ev_lit1 _) le_rfl h1) (ev_vA hG' hS lookup_head j1 jn)
    (ev_vA hG' hS (ev_nxt hn lookup_head jn) hx.1 hx.2)

theorem ev_fanRB {env : Env α} (hG : Good MA ca MB cb env) (hS : Shape MB cb nb) (h1 : 1 ≤ nb)
    (hn : nb < 2 ^ 53) : EV env (fanA RB CB (.num (nb : ℤ) 0) k2) (fanR MB cb nb) := by
  refine ev_faq_sum hn.le _ (fun j j1 jn => ?_)
  have hG' := good_cons (.num (fin (j : ℝ))) (by simp) hG (kk := k2)
  have hx := nxt_mem j1 jn
  exact ev_cross (ev_vB hG' hS (ev_lit1 _) le_rfl h1) (ev_vB hG' hS lookup_head j1 jn)
    (ev_vB hG' hS (ev_nxt hn lookup_head jn) hx.1 hx.2)

theorem ev_sgn {env : Env α} {f : Ast} {fv : α} (hf : EV env f fv) : EV env (sgnA f) (sgnR fv) :=
  ev_iteA (ev_geA hf ev_zero') ev_one' (ev_lit (-1) 0)

theorem ev_scaleA {env : Env α} (hG : Good MA ca MB cb env) (hS : Shape MA ca na) (h1 : 1 ≤ na)
    (hn : na < 2 ^ 53) : EV env (scaleA RA CA (.num (na : ℤ) 0) k9) (scaleR MA ca na) := by
  obtain ⟨m, rfl⟩ : ∃ m, na = m + 1 := ⟨na - 1, by omega⟩
  refine ev_faq_max (m := m) (by omega) _ (fun j j1 jn => ?_)
  have hv := ev_vA (good_cons (.num (fin (j : ℝ))) (by simp) hG (kk := k9)) hS lookup_head j1 jn
  exact ev_addA (ev_absA hv.1) (ev_absA hv.2)

theorem ev_scaleB {env : Env α} (hG : Good MA ca MB cb env) (hS : Shape MB cb nb) (h1 : 1 ≤ nb)
    (hn : nb < 2 ^ 53) : EV env (scaleA RB CB (.num (nb : ℤ) 0) k10) (scaleR MB cb nb) := by
  obtain ⟨m, rfl⟩ : ∃ m, nb = m + 1 := ⟨nb - 1, by omega⟩
  refine ev_faq_max (m := m) (by omega) _ (fun j j1 jn => ?_)
  have hv := ev_vB (good_cons (.num (fin (j : ℝ))) (by simp) hG (kk := k10)) hS lookup_head j1 jn
  exact ev_addA (ev_absA hv.1) (ev_absA hv.2)

/-- The term of an edge whose end is inside a ring `R`, `C` whose vertices evaluate (`hQ`). -/
theorem ev_whole {env : Env α} (hG : Good MA ca MB cb env) {R C : Ast}
    {Q : List (List (List α))} {cq nq : ℕ} (hn1 : 1 ≤ nq) (hnq : nq < 2 ^ 53)
    (hQ : ∀ env, Good MA ca MB cb env → ∀ (i : Ast) (j : ℕ), EV env i (fin (j : ℝ)) → 1 ≤ j →
      j ≤ nq → EV env (vtx R C i).1 (vat Q cq j).1 ∧ EV env (vtx R C i).2 (vat Q cq j).2)
    {ki : String} (hki : ki ∈ [k1, k2, k3, k4, k5, k6, k7, k8, k9, k10])
    {sP sQ hP : Ast} {sp sq hp : α}
    (hsP : EV env sP sp) (hsQ : ∀ env, Good MA ca MB cb env → EV env sQ sq)
    (hhP : ∀ env, Good MA ca MB cb env → EV env hP hp)
    {O P0 P1 : P2} {o p0 p1 : V α} (hO : EV env O.1 o.1 ∧ EV env O.2 o.2)
    (h0 : EV env P0.1 p0.1 ∧ EV env P0.2 p0.2) (h1 : EV env P1.1 p1.1 ∧ EV env P1.2 p1.2)
    (h1i : ∀ v, EV ((ki, v) :: env) P1.1 p1.1 ∧ EV ((ki, v) :: env) P1.2 p1.2) :
    EV env (wholeA R C (.num (nq : ℤ) 0) ki sP sQ hP O P0 P1)
      (wholeR Q cq nq sp sq hp o p0 p1) := by
  obtain ⟨m, rfl⟩ : ∃ m, nq = m + 1 := ⟨nq - 1, by omega⟩
  refine ev_mul3 hsP ?_ (ev_cross hO h0 h1)
  refine ev_faq_min (m := m) (by omega) _ (fun j j1 j2 => ?_)
  have hG' := good_cons (.num (fin (j : ℝ))) hki hG
  have hy := nxt_mem j1 j2
  exact ev_ins (hQ _ hG' _ _ lookup_head j1 j2)
    (hQ _ hG' _ _ (ev_nxt hnq lookup_head j2) hy.1 hy.2) (h1i _) (hsQ _ hG') (hhP _ hG')

/-- **The planar overlap template computes the clip-area algorithm.** For two
ring stacks with `na`, `nb` vertex slots (`1 ≤ n < 2^53`) of two coordinates
in the named cells, `overlap_area_planar` applied and evaluated is
`planarRef`, at every scalar type with `RealNaN` and `ExprLaws`; at `Bin64`
this is bit-for-bit. -/
theorem planar_template_eq (hSA : Shape MA ca na) (hSB : Shape MB cb nb) (ha1 : 1 ≤ na)
    (hb1 : 1 ≤ nb) (han : na < 2 ^ 53) (hbn : nb < 2 ^ 53) :
    evalApplyIn Esm.Lib.Geometry.lib 32 Esm.Lib.Geometry.overlap_area_planar (bindP na nb)
        [("RA", .arr3 MA), ("CA", .num (fin (ca : ℝ))), ("RB", .arr3 MB),
          ("CB", .num (fin (cb : ℝ)))] =
      .ok (.num (planarRef MA ca na MB cb nb)) := by
  set E0 : Env α := [("RA", .arr3 MA), ("CA", .num (fin (ca : ℝ))), ("RB", .arr3 MB),
    ("CB", .num (fin (cb : ℝ)))]
  have hG0 : Good MA ca MB cb E0 := ⟨rfl, rfl, rfl, rfl⟩
  suffices h : EV E0 (planarA (.num (na : ℤ) 0) (.num (nb : ℤ) 0)) (planarRef MA ca na MB cb nb) by
    unfold evalApplyIn; rw [expand_planar]; simp only []; rw [h]
  have hfA := fun env (hG : Good MA ca MB cb env) => ev_fanRA hG hSA ha1 han
  have hfB := fun env (hG : Good MA ca MB cb env) => ev_fanRB hG hSB hb1 hbn
  have hh : ∀ env, Good MA ca MB cb env →
      EV env (dispA (.num (na : ℤ) 0) (.num (nb : ℤ) 0)) (dispR MA ca na MB cb nb) :=
    fun env hG => ev_mulA (ev_maxA (ev_scaleA hG hSA ha1 han) (ev_scaleB hG hSB hb1 hbn))
      (ev_lit 1 13)
  have hvA : ∀ env, Good MA ca MB cb env → ∀ (k : String) (i : ℕ), EV env (.var k) (fin (i : ℝ)) →
      1 ≤ i → i ≤ na →
      (EV env (vtx RA CA (.var k)).1 (vat MA ca i).1 ∧
        EV env (vtx RA CA (.var k)).2 (vat MA ca i).2) ∧
      (EV env (vtx RA CA (nxtA k (.num (na : ℤ) 0))).1 (vat MA ca (nxt na i)).1 ∧
        EV env (vtx RA CA (nxtA k (.num (na : ℤ) 0))).2 (vat MA ca (nxt na i)).2) :=
    fun env hG k i hk i1 i2 => ⟨ev_vA hG hSA hk i1 i2,
      ev_vA hG hSA (ev_nxt han hk i2) (nxt_mem i1 i2).1 (nxt_mem i1 i2).2⟩
  have hvB : ∀ env, Good MA ca MB cb env → ∀ (k : String) (i : ℕ), EV env (.var k) (fin (i : ℝ)) →
      1 ≤ i → i ≤ nb →
      (EV env (vtx RB CB (.var k)).1 (vat MB cb i).1 ∧
        EV env (vtx RB CB (.var k)).2 (vat MB cb i).2) ∧
      (EV env (vtx RB CB (nxtA k (.num (nb : ℤ) 0))).1 (vat MB cb (nxt nb i)).1 ∧
        EV env (vtx RB CB (nxtA k (.num (nb : ℤ) 0))).2 (vat MB cb (nxt nb i)).2) :=
    fun env hG k i hk i1 i2 => ⟨ev_vB hG hSB hk i1 i2,
      ev_vB hG hSB (ev_nxt hbn hk i2) (nxt_mem i1 i2).1 (nxt_mem i1 i2).2⟩
  refine ev_iteA (ev_orA (ev_eqA (hfA E0 hG0) ev_zero') (ev_eqA (hfB E0 hG0) ev_zero')) ev_zero'
    (ev_maxA ev_zero' (ev_mulA (ev_add3 ?_ ?_ ?_) (ev_lit 5 1)))
  · -- A's edges whose end is inside ring B
    refine ev_faq_sum han.le _ (fun i i1 i2 => ?_)
    have hG3 : Good MA ca MB cb ((k3, .num (fin (i : ℝ))) :: E0) := good_cons _ (by simp) hG0
    have hv := hvA _ hG3 k3 i lookup_head i1 i2
    exact ev_whole hG3 hb1 hbn (fun env hG _ _ hi h1 h2 => ev_vB hG hSB hi h1 h2) (by simp)
      (ev_sgn (hfA _ hG3)) (fun env hG => ev_sgn (hfB env hG)) (fun env hG => ev_negA (hh env hG))
      (ev_vA hG3 hSA (ev_lit1 _) le_rfl ha1) hv.1 hv.2
      (fun v => (hvA _ (good_cons v (by simp) hG3) k3 i
        (lookup_under (by simp [k3, k4]) lookup_head) i1 i2).2)
  · -- B's edges whose end is inside ring A
    refine ev_faq_sum hbn.le _ (fun i i1 i2 => ?_)
    have hG5 : Good MA ca MB cb ((k5, .num (fin (i : ℝ))) :: E0) := good_cons _ (by simp) hG0
    have hv := hvB _ hG5 k5 i lookup_head i1 i2
    exact ev_whole hG5 ha1 han (fun env hG _ _ hi h1 h2 => ev_vA hG hSA hi h1 h2) (by simp)
      (ev_sgn (hfB _ hG5)) (fun env hG => ev_sgn (hfA env hG)) hh
      (ev_vA hG5 hSA (ev_lit1 _) le_rfl ha1) hv.1 hv.2
      (fun v => (hvB _ (good_cons v (by simp) hG5) k5 i
        (lookup_under (by simp [k5, k6]) lookup_head) i1 i2).2)
  · -- the crossings
    refine ev_faq_sum han.le _ (fun i i1 i2 => ?_)
    have hG7 : Good MA ca MB cb ((k7, .num (fin (i : ℝ))) :: E0) := good_cons _ (by simp) hG0
    refine ev_faq_sum hbn.le _ (fun j j1 j2 => ?_)
    have hG8 := good_cons (.num (fin (j : ℝ))) (kk := k8) (by simp) hG7
    have hp := hvA _ hG8 k7 i (lookup_under (by simp [k7, k8]) lookup_head) i1 i2
    have hq := hvB _ hG8 k8 j lookup_head j1 j2
    exact ev_pair (ev_vA hG8 hSA (ev_lit1 _) le_rfl ha1) hp.1 hp.2 hq.1 hq.2
      (ev_sgn (hfA _ hG8)) (ev_sgn (hfB _ hG8)) (hh _ hG8)

end Main

end Esm.Closed.GeometryAst
