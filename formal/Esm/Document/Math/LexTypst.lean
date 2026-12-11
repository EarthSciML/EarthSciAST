import Esm.Document.Math.Typst
import Esm.Document.Math.LexLatex

/-!
# The Typst lexer lemma

Every list of Typst tokens (`tokOK`) in which each call parenthesis follows a token
after which `(` is a call parenthesis (`CallOK`) reads back from its rendering. The
proof goes token by token, as for LaTeX; the one Typst-specific step is the
parenthesis: the lexer tells a call `(` from a grouping `(` by the character before
it, and the renderer writes a space before a grouping `(` exactly when that
character would make it a call.
-/

namespace Esm.Document.Math.Typst

open Esm.Document Esm.Document.Math

/-! ## Tokens -/

/-- Typst keywords: the ones with a Typst spelling, except `times`, which the printer
writes only before a bracket (`Adj`: after a number, `times 10^…` would be its scientific
tail). -/
def kwOK : Kw → Bool
  | .times | .rpg | .lb | .rb | .frac | .labs | .rabs | .lfloor | .rfloor
  | .lceil | .rceil | .dotacc | .bcases | .ecases | .bmat | .emat
  | .substack | .lbkg | .rbkg | .limitsL | .barr | .earr | .barrC _ => false
  | _ => true

/-- The Typst tokens: what the Typst printer writes. -/
def tokOK : Tok → Prop
  | .num n => n.WF
  | .letter c => isLetter c = true
  | .greek g => isGreek g.toList = true
  | .it _ | .opn _ => True
  | .ups ps => ps ≠ [] ∧ ∀ p ∈ ps, p.2 = "" ∨ (p.2.toList ≠ [] ∧ p.2.toList.all isDig = true)
  | .txt s => s ≠ "."
  | .code j => j.WF
  | .units l => l ≠ [] ∧ ∀ f ∈ l, Esm.Units.symOK f.1 = true ∧ f.2 ≠ 0
  | .kw k => kwOK k = true
  | .word s => s = "delim" ∨ s = "augment"
  | .rm _ | .jstr _ | .esc _ => False

def isNum : Tok → Bool
  | .num _ => true
  | _ => false

def isUnits : Tok → Bool
  | .units _ => true
  | _ => false

/-- What may follow the spelling of `t`: nothing that extends it. -/
def Sep (t : Tok) (X : List Char) : Prop :=
  (∀ c ∈ X.head?, merges t c = false) ∧ (isNum t = true → sciExp X = none) ∧
    (isUnits t = true → X.dropPrefix? Esm.Units.thinSep = none) ∧ (∀ c ∈ X.head?, c ≠ '.')

/-! ## Characters -/

theorem isIdC_letter {c : Char} (h : isLetter c = true) : isIdC c = true := by simp [isIdC, h]
theorem isIdC_dig {c : Char} (h : isDig c = true) : isIdC c = true := by simp [isIdC, h]

theorem letter_ne {c : Char} (h : isLetter c = true) :
    c ≠ '(' ∧ c ≠ '"' ∧ c ≠ '#' ∧ c ≠ '<' ∧ c ≠ '>' ∧ c ≠ '!' ∧ c ≠ '-' ∧ c ≠ ' ' ∧ c ≠ '\n' ∧
      c ≠ '\t' ∧ c ≠ '\r' := by
  have hr := Latex.letter_range h
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩ <;> refine Latex.ne_of_toNat ?_
  · have : ('(').toNat = 40 := rfl
    omega
  · have : ('"').toNat = 34 := rfl
    omega
  · have : ('#').toNat = 35 := rfl
    omega
  · have : ('<').toNat = 60 := rfl
    omega
  · have : ('>').toNat = 62 := rfl
    omega
  · have : ('!').toNat = 33 := rfl
    omega
  · have : ('-').toNat = 45 := rfl
    omega
  · have : (' ').toNat = 32 := rfl
    omega
  · have : ('\n').toNat = 10 := rfl
    omega
  · have : ('\t').toNat = 9 := rfl
    omega
  · have : ('\r').toNat = 13 := rfl
    omega

theorem dig_ne {c : Char} (h : isDig c = true) :
    c ≠ '(' ∧ c ≠ '"' ∧ c ≠ '#' ∧ c ≠ '<' ∧ c ≠ '>' ∧ c ≠ '!' ∧ c ≠ ' ' ∧ c ≠ '\n' ∧
      c ≠ '\t' ∧ c ≠ '\r' ∧ isLetter c = false := by
  have hr := Latex.dig_range h
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, (Latex.dig_facts h).1⟩ <;> refine Latex.ne_of_toNat ?_
  · have : ('(').toNat = 40 := rfl
    omega
  · have : ('"').toNat = 34 := rfl
    omega
  · have : ('#').toNat = 35 := rfl
    omega
  · have : ('<').toNat = 60 := rfl
    omega
  · have : ('>').toNat = 62 := rfl
    omega
  · have : ('!').toNat = 33 := rfl
    omega
  · have : (' ').toNat = 32 := rfl
    omega
  · have : ('\n').toNat = 10 := rfl
    omega
  · have : ('\t').toNat = 9 := rfl
    omega
  · have : ('\r').toNat = 13 := rfl
    omega

theorem idRun_append (cs X : List Char) (hc : ∀ c ∈ cs, isIdC c = true)
    (hX : ∀ c ∈ X.head?, isIdC c = false) : idRun (cs ++ X) = (cs, X) := by
  induction cs with
  | nil =>
    cases X with
    | nil => rfl
    | cons c r => simp [idRun, hX c rfl]
  | cons c cs ih =>
    simp only [List.mem_cons, forall_eq_or_imp] at hc
    simp [idRun, hc.1, ih hc.2]

theorem digRun_append (cs X : List Char) (hc : ∀ c ∈ cs, isDig c = true)
    (hX : ∀ c ∈ X.head?, isDig c = false) : digRun (cs ++ X) = (cs, X) := by
  induction cs with
  | nil =>
    cases X with
    | nil => rfl
    | cons c r => simp [digRun, hX c rfl]
  | cons c cs ih =>
    simp only [List.mem_cons, forall_eq_or_imp] at hc
    simp [digRun, hc.1, ih hc.2]

/-! ## Dispatch -/

theorem lexOne_letter (prev : Option Char) (c : Char) (r : List Char) (hc : isLetter c = true) :
    lexOne prev (c :: r) = lexIdent (c :: r) := by
  obtain ⟨h1, h2, h3, h4, h5, h6, h7, -⟩ := letter_ne hc
  rw [lexOne.eq_8 _ _ _ h1 h2 h3 (fun _ e _ => h4 e) (fun _ e _ => h5 e) (fun _ e _ => h6 e)]
  have hd := (Latex.letter_facts hc).1
  simp [hd, h7, hc]

theorem lexOne_numStart (prev : Option Char) (c : Char) (r : List Char)
    (hc : isDig c = true ∨ (c = '-' ∧ ∃ d r', r = d :: r' ∧ isDig d = true)) :
    lexOne prev (c :: r) = lexSigned sciExp (c :: r) := by
  have hn : c ≠ '(' ∧ c ≠ '"' ∧ c ≠ '#' ∧ c ≠ '<' ∧ c ≠ '>' ∧ c ≠ '!' := by
    rcases hc with h | ⟨rfl, -⟩
    · obtain ⟨h1, h2, h3, h4, h5, h6, -⟩ := dig_ne h; exact ⟨h1, h2, h3, h4, h5, h6⟩
    · decide
  obtain ⟨h1, h2, h3, h4, h5, h6⟩ := hn
  rw [lexOne.eq_8 _ _ _ h1 h2 h3 (fun _ e _ => h4 e) (fun _ e _ => h5 e) (fun _ e _ => h6 e)]
  have : (isDig c || c == '-' && (r.head?.map isDig).getD false) = true := by
    rcases hc with h | ⟨rfl, d, r', rfl, hd⟩
    · simp [h]
    · simp [hd]
  simp only [this, ↓reduceIte]

theorem lexOne_punct (prev : Option Char) (c : Char) (k : Kw) (X : List Char) (hp : punct c = some k)
    (h1 : c ≠ '(') (h2 : c ≠ '"') (h3 : c ≠ '#') (h4 : c = '<' → ∀ d ∈ X.head?, d ≠ '=')
    (h5 : c = '>' → ∀ d ∈ X.head?, d ≠ '=') (h6 : c ≠ '!') (h7 : isDig c = false)
    (h8 : isLetter c = false) (hm : c = '-' → ∀ d ∈ X.head?, isDig d = false) :
    lexOne prev (c :: X) = some (.kw k, X) := by
  rw [lexOne.eq_8 _ _ _ h1 h2 h3 (fun r e e' => h4 e '=' (by rw [e']; rfl) rfl)
    (fun r e e' => h5 e '=' (by rw [e']; rfl) rfl) (fun _ e _ => h6 e)]
  have hc : (isDig c || c == '-' && (X.head?.map isDig).getD false) = false := by
    rw [h7, Bool.false_or]
    by_cases hm' : c = '-'
    · cases X with
      | nil => simp
      | cons d r => have := hm hm' d rfl; simp [hm', this]
    · simp [hm']
  simp only [hc, h8, Bool.false_eq_true, ↓reduceIte, hp, Option.map_some]

theorem lexOne_kw (prev : Option Char) (k : Kw) (hk : kwOK k = true) (hlp : k ≠ .lp) (hlpg : k ≠ .lpg)
    (X : List Char) (hX : ∀ c ∈ X.head?, merges (.kw k) c = false) :
    lexOne prev (kwChars k ++ X) = some (.kw k, X) := by
  cases k
  case plus =>
    exact lexOne_punct prev '+' .plus X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case minus =>
    exact lexOne_punct prev '-' .minus X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (fun _ d hd => by have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this.2)
  case eq =>
    exact lexOne_punct prev '=' .eq X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case ne => rfl
  case lt =>
    exact lexOne_punct prev '<' .lt X rfl (by decide) (by decide) (by decide)
      (fun _ d hd e => by have := hX d hd; subst e; simp [merges, tokChars, kwChars] at this) (fun _ d hd e => by have := hX d hd; subst e; simp [merges, tokChars, kwChars] at this)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case gt =>
    exact lexOne_punct prev '>' .gt X rfl (by decide) (by decide) (by decide)
      (fun _ d hd e => by have := hX d hd; subst e; simp [merges, tokChars, kwChars] at this) (fun _ d hd e => by have := hX d hd; subst e; simp [merges, tokChars, kwChars] at this)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case le => rfl
  case ge => rfl
  case land =>
    have hc : kwChars .land = "and".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "and".toList ++ X = 'a' :: ("nd".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "and".toList ++ X = 'a' :: ("nd".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case lor =>
    have hc : kwChars .lor = "or".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "or".toList ++ X = 'o' :: ("r".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "or".toList ++ X = 'o' :: ("r".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case lnot =>
    have hc : kwChars .lnot = "not".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "not".toList ++ X = 'n' :: ("ot".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "not".toList ++ X = 'n' :: ("ot".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case cdot =>
    have hc : kwChars .cdot = "dot".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "dot".toList ++ X = 'd' :: ("ot".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "dot".toList ++ X = 'd' :: ("ot".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case times => exact absurd hk (by decide)
  case slash =>
    exact lexOne_punct prev '/' .slash X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case caret =>
    exact lexOne_punct prev '^' .caret X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case us =>
    exact lexOne_punct prev '_' .us X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case lp => exact absurd rfl hlp
  case rp =>
    exact lexOne_punct prev ')' .rp X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case lpg => exact absurd rfl hlpg
  case rpg => exact absurd hk (by decide)
  case lb => exact absurd hk (by decide)
  case rb => exact absurd hk (by decide)
  case lbk =>
    exact lexOne_punct prev '[' .lbk X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case rbk =>
    exact lexOne_punct prev ']' .rbk X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case comma =>
    exact lexOne_punct prev ',' .comma X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case semi =>
    exact lexOne_punct prev ';' .semi X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case colon =>
    exact lexOne_punct prev ':' .colon X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case amp =>
    exact lexOne_punct prev '&' .amp X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case nl =>
    exact lexOne_punct prev '\\' .nl X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case sdot =>
    simp only [kwChars, List.cons_append, List.nil_append]
    rw [lexOne.eq_3]
    have h : Strings.parseQuoted true ('"' :: '.' :: '"' :: X) = some (".", X) := by
      simp [Strings.parseQuoted, Strings.unquoteBody]
    rw [h]; rfl
  case frac => exact absurd hk (by decide)
  case sqrt =>
    have hc : kwChars .sqrt = "sqrt".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "sqrt".toList ++ X = 's' :: ("qrt".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "sqrt".toList ++ X = 's' :: ("qrt".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case exp =>
    have hc : kwChars .exp = "exp".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "exp".toList ++ X = 'e' :: ("xp".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "exp".toList ++ X = 'e' :: ("xp".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case ln =>
    have hc : kwChars .ln = "ln".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "ln".toList ++ X = 'l' :: ("n".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "ln".toList ++ X = 'l' :: ("n".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case log =>
    have hc : kwChars .log = "log".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "log".toList ++ X = 'l' :: ("og".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "log".toList ++ X = 'l' :: ("og".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case sin =>
    have hc : kwChars .sin = "sin".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "sin".toList ++ X = 's' :: ("in".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "sin".toList ++ X = 's' :: ("in".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case cos =>
    have hc : kwChars .cos = "cos".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "cos".toList ++ X = 'c' :: ("os".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "cos".toList ++ X = 'c' :: ("os".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case tan =>
    have hc : kwChars .tan = "tan".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "tan".toList ++ X = 't' :: ("an".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "tan".toList ++ X = 't' :: ("an".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case asin =>
    have hc : kwChars .asin = "arcsin".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "arcsin".toList ++ X = 'a' :: ("rcsin".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "arcsin".toList ++ X = 'a' :: ("rcsin".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case acos =>
    have hc : kwChars .acos = "arccos".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "arccos".toList ++ X = 'a' :: ("rccos".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "arccos".toList ++ X = 'a' :: ("rccos".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case atan =>
    have hc : kwChars .atan = "arctan".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "arctan".toList ++ X = 'a' :: ("rctan".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "arctan".toList ++ X = 'a' :: ("rctan".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case sinh =>
    have hc : kwChars .sinh = "sinh".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "sinh".toList ++ X = 's' :: ("inh".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "sinh".toList ++ X = 's' :: ("inh".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case cosh =>
    have hc : kwChars .cosh = "cosh".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "cosh".toList ++ X = 'c' :: ("osh".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "cosh".toList ++ X = 'c' :: ("osh".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case tanh =>
    have hc : kwChars .tanh = "tanh".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "tanh".toList ++ X = 't' :: ("anh".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "tanh".toList ++ X = 't' :: ("anh".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case min =>
    have hc : kwChars .min = "min".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "min".toList ++ X = 'm' :: ("in".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "min".toList ++ X = 'm' :: ("in".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case max =>
    have hc : kwChars .max = "max".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "max".toList ++ X = 'm' :: ("ax".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "max".toList ++ X = 'm' :: ("ax".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case labs => exact absurd hk (by decide)
  case rabs => exact absurd hk (by decide)
  case lfloor => exact absurd hk (by decide)
  case rfloor => exact absurd hk (by decide)
  case lceil => exact absurd hk (by decide)
  case rceil => exact absurd hk (by decide)
  case abs =>
    have hc : kwChars .abs = "abs".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "abs".toList ++ X = 'a' :: ("bs".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "abs".toList ++ X = 'a' :: ("bs".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case floor =>
    have hc : kwChars .floor = "floor".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "floor".toList ++ X = 'f' :: ("loor".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "floor".toList ++ X = 'f' :: ("loor".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case ceil =>
    have hc : kwChars .ceil = "ceil".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "ceil".toList ++ X = 'c' :: ("eil".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "ceil".toList ++ X = 'c' :: ("eil".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case pdiff =>
    have hc : kwChars .pdiff = "partial".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "partial".toList ++ X = 'p' :: ("artial".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "partial".toList ++ X = 'p' :: ("artial".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case nabla =>
    have hc : kwChars .nabla = "nabla".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "nabla".toList ++ X = 'n' :: ("abla".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "nabla".toList ++ X = 'n' :: ("abla".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case dif =>
    have hc : kwChars .dif = "dif".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "dif".toList ++ X = 'd' :: ("if".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "dif".toList ++ X = 'd' :: ("if".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case dotacc => exact absurd hk (by decide)
  case bcases => exact absurd hk (by decide)
  case ecases => exact absurd hk (by decide)
  case cases =>
    have hc : kwChars .cases = "cases".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "cases".toList ++ X = 'c' :: ("ases".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "cases".toList ++ X = 'c' :: ("ases".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case esmnode =>
    have hc : kwChars .esmnode = "esm".toList ++ ".node".toList := by decide
    rw [hc, List.append_assoc, show "esm".toList ++ (".node".toList ++ X) = 'e' :: ("sm".toList ++ (".node".toList ++ X)) by simp,
      lexOne_letter _ _ _ (by decide)]
    unfold lexIdent
    rw [show 'e' :: ("sm".toList ++ (".node".toList ++ X)) = "esm".toList ++ (".node".toList ++ X) by simp,
      idRun_append _ _ (by decide) (by simp; decide)]
    simp; rfl
  case vec =>
    have hc : kwChars .vec = "vec".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "vec".toList ++ X = 'v' :: ("ec".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "vec".toList ++ X = 'v' :: ("ec".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case mat =>
    have hc : kwChars .mat = "mat".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "mat".toList ++ X = 'm' :: ("at".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "mat".toList ++ X = 'm' :: ("at".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case bmat => exact absurd hk (by decide)
  case emat => exact absurd hk (by decide)
  case substack => exact absurd hk (by decide)
  case lbkg => exact absurd hk (by decide)
  case rbkg => exact absurd hk (by decide)
  case sum =>
    have hc : kwChars .sum = "sum".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "sum".toList ++ X = 's' :: ("um".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "sum".toList ++ X = 's' :: ("um".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case prod =>
    have hc : kwChars .prod = "product".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "product".toList ++ X = 'p' :: ("roduct".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "product".toList ++ X = 'p' :: ("roduct".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case inn =>
    have hc : kwChars .inn = "in".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "in".toList ++ X = 'i' :: ("n".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "in".toList ++ X = 'i' :: ("n".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case limits =>
    have hc : kwChars .limits = "limits".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "limits".toList ++ X = 'l' :: ("imits".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "limits".toList ++ X = 'l' :: ("imits".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case lr =>
    have hc : kwChars .lr = "lr".toList := by decide
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
    rw [hc, show "lr".toList ++ X = 'l' :: ("r".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "lr".toList ++ X = 'l' :: ("r".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX']
    rfl
  case limitsL => exact absurd hk (by decide)
  case lset =>
    exact lexOne_punct prev '{' .lset X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case rset =>
    exact lexOne_punct prev '}' .rset X rfl (by decide) (by decide) (by decide) (by intro h; cases h) (by intro h; cases h)
      (by decide) (by decide) (by decide) (by intro h; cases h)
  case barr => exact absurd hk (by decide)
  case earr => exact absurd hk (by decide)
  case barrC => simp [kwOK] at hk

/-- An identifier the lexer reads as one word: the named arguments of the `makearray`
table head. -/
theorem lexOne_word (prev : Option Char) (s : String) (hs : s = "delim" ∨ s = "augment") (X : List Char)
    (hX : ∀ c ∈ X.head?, isIdC c = false) : lexOne prev (s.toList ++ X) = some (.word s, X) := by
  rcases hs with rfl | rfl
  · rw [show "delim".toList ++ X = 'd' :: ("elim".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "delim".toList ++ X = 'd' :: ("elim".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX]
    rfl
  · rw [show "augment".toList ++ X = 'a' :: ("ugment".toList ++ X) by simp,
      lexOne_letter _ _ _ (by decide), ← show "augment".toList ++ X = 'a' :: ("ugment".toList ++ X) by simp]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) hX]
    rfl

/-- `times`: read as the keyword (the printer writes it before a bracket). -/
theorem lexOne_times (prev : Option Char) (X : List Char) (hX : ∀ c ∈ X.head?, merges (.kw .times) c = false) :
    lexOne prev (tokChars (.kw .times) ++ X) = some (.kw .times, X) := by
  have hX' : ∀ c ∈ X.head?, isIdC c = false := by
    intro d hd; have := hX d hd; simp [merges, tokChars, kwChars] at this; exact this (by decide)
  rw [show tokChars (.kw .times) ++ X = 't' :: ("imes".toList ++ X) by simp [tokChars, kwChars],
    lexOne_letter _ _ _ (by decide), ← show "times".toList ++ X = 't' :: ("imes".toList ++ X) by simp]
  unfold lexIdent
  rw [idRun_append _ _ (by decide) hX']
  rfl

/-! ## Numbers -/

theorem sciExp_space (Z : List Char) : sciExp (' ' :: Z) = sciExp Z := by
  unfold sciExp; rw [List.dropWhile_cons_of_pos (by decide)]

/-- No scientific tail where `times` does not come first. -/
theorem sciExp_head (c : Char) (r : List Char) (h1 : isWsT c = false) (h2 : c ≠ 't') :
    sciExp (c :: r) = none := by
  unfold sciExp; rw [List.dropWhile_cons_of_neg (by simp [h1])]; simp [dropP, Ne.symm h2]

theorem sciExp_t (Z : List Char) (h : ∀ c ∈ Z.head?, c ≠ 'i') : sciExp ('t' :: Z) = none := by
  unfold sciExp; rw [List.dropWhile_cons_of_neg (by decide)]
  cases Z with
  | nil => rfl
  | cons c Z' => have := h c rfl; simp [dropP, Ne.symm this]

/-- The printed scientific tail reads back as its exponent. -/
theorem sciExp_tail (e : Int) (X : List Char) (hX : Number.NumStop X) :
    sciExp (timesTen ++ ((if e < 0 then '(' :: Number.printInt e ++ [')'] else Number.printInt e) ++ X)) =
      some (e, X) := by
  have hT : timesTen ++ ((if e < 0 then '(' :: Number.printInt e ++ [')'] else Number.printInt e) ++ X) =
      ' ' :: 't' :: 'i' :: 'm' :: 'e' :: 's' :: ' ' :: '1' :: '0' :: '^' ::
        ((if e < 0 then '(' :: Number.printInt e ++ [')'] else Number.printInt e) ++ X) := rfl
  rw [hT]
  unfold sciExp
  rw [List.dropWhile_cons_of_pos (by decide), List.dropWhile_cons_of_neg (by decide),
    show "times".toList = ['t', 'i', 'm', 'e', 's'] from rfl, show "10".toList = ['1', '0'] from rfl]
  simp only [dropP, ↓reduceIte, List.head?_cons, Option.map_some, Option.getD_some,
    show isIdC ' ' = false from rfl, Bool.false_eq_true]
  rw [List.dropWhile_cons_of_pos (by decide), List.dropWhile_cons_of_neg (by decide)]
  simp only [dropP, ↓reduceIte]
  rw [List.dropWhile_cons_of_neg (by decide)]
  simp only
  by_cases hneg : e < 0
  · obtain ⟨t, ht⟩ : ∃ t, Number.printInt e = '-' :: t :=
      ⟨Number.printNat e.natAbs, by simp [Number.printInt, hneg]⟩
    have hE : (if e < 0 then '(' :: Number.printInt e ++ [')'] else Number.printInt e) ++ X =
        '(' :: (Number.printInt e ++ ')' :: X) := by simp [hneg]
    rw [hE, List.dropWhile_cons_of_neg (by decide)]
    simp only
    have hd : List.dropWhile isWsT (Number.printInt e ++ ')' :: X) = Number.printInt e ++ ')' :: X := by
      rw [ht, List.cons_append, List.dropWhile_cons_of_neg (by decide)]
    rw [hd, Number.parseInt_print e _ (fun c hc => by simp at hc; subst hc; decide)]
    simp only
    rw [List.dropWhile_cons_of_neg (by decide)]
    rfl
  · obtain ⟨c, t, he, hc, -⟩ := Number.printNat_head e.natAbs
    have hpi : Number.printInt e = c :: t := by simp [Number.printInt, hneg, he]
    have hcw : ¬(isWsT c = true) := by
      intro h
      simp only [isWsT, Bool.or_eq_true, decide_eq_true_eq] at h
      rcases h with ((rfl | rfl) | rfl) | rfl <;> exact absurd hc (by decide)
    have hc' : c ≠ '(' := by intro h; subst h; exact absurd hc (by decide)
    have hE : (if e < 0 then '(' :: Number.printInt e ++ [')'] else Number.printInt e) ++ X =
        c :: (t ++ X) := by simp [hneg, hpi]
    rw [hE, List.dropWhile_cons_of_neg hcw]
    split
    · rename_i r4 heq; simp at heq; exact absurd heq.1 hc'
    · rw [← List.cons_append, ← hpi, Number.parseInt_print e _ hX.noDigit]

def NumSep (X : List Char) : Prop := Number.NumStop X ∧ sciExp X = none

theorem lexNum_num (n : JNum) (hn : n.WF) (X : List Char) (hX : NumSep X) :
    lexNum sciExp (numChars n ++ X) = some (.num n, X) := by
  unfold numChars
  split
  · rename_i m e hs
    rw [List.append_assoc, List.append_assoc]
    exact lexNum_sci sciExp n hn m e hs _ X (sciExp_tail e X hX.1) (by simp [timesTen])
  · exact lexNum_plain sciExp n hn X hX.1 hX.2

theorem numChars_neg (n : JNum) (hn : n.WF) (r : List Char) (h : numChars n = '-' :: r) :
    negNum n = true := by
  unfold numChars at h
  split at h
  · rename_i m e hs
    exact sciSplit_neg hn hs
      (T := timesTen ++ (if e < 0 then '(' :: Number.printInt e ++ [')'] else Number.printInt e))
      (by rw [← h]; simp)
  · exact print_neg hn h

theorem lexSigned_num (n : JNum) (hn : n.WF) (X : List Char)
    (h : lexNum sciExp (numChars n ++ X) = some (.num n, X)) :
    lexSigned sciExp (numChars n ++ X) = some (.num n, X) := by
  refine lexSigned_of sciExp _ X n ?_ (numChars_neg n hn) h
  unfold numChars; split
  · simp [timesTen]
  · obtain ⟨c, t, he, -⟩ := Number.print_head n hn; rw [he]; simp

theorem numChars_head (n : JNum) (hn : n.WF) : ∃ c r, numChars n = c :: r ∧
    (isDig c = true ∨ (c = '-' ∧ ∃ d r', r = d :: r' ∧ isDig d = true)) := by
  unfold numChars
  split
  · rename_i m e hs
    unfold sciSplit at hs
    split at hs
    · rename_i neg d fp e10
      split at hs
      · simp only [Option.some.injEq, Prod.mk.injEq] at hs
        obtain ⟨rfl, rfl⟩ := hs
        obtain ⟨-, hlt, -⟩ := hn
        have hd := (Number.digitChar_spec (hlt d (by simp))).1
        rw [← Latex.isDig_eq] at hd
        cases neg
        · exact ⟨_, _, rfl, Or.inl hd⟩
        · exact ⟨_, _, rfl, Or.inr ⟨rfl, _, _, rfl, hd⟩⟩
      · cases hs
    · cases hs
  · obtain ⟨c, t, he, hh⟩ := Number.print_head n hn
    rw [he]
    rcases hh with rfl | ⟨d, hd, rfl⟩
    · obtain ⟨d, t', hd, rfl⟩ := Number.print_neg_head n hn t he
      have := (Number.digitChar_spec hd).1
      rw [← Latex.isDig_eq] at this
      exact ⟨_, _, rfl, Or.inr ⟨rfl, _, _, rfl, this⟩⟩
    · have := (Number.digitChar_spec hd).1
      rw [← Latex.isDig_eq] at this
      exact ⟨_, _, rfl, Or.inl this⟩

/-! ## Identifier tokens -/

theorem lookup_none {β : Type} (a : String) : ∀ (l : List (String × β)), (∀ p ∈ l, a ≠ p.1) →
    l.lookup a = none
  | [], _ => rfl
  | p :: l, h => by
    have h1 := h p (by simp)
    have : (a == p.1) = false := by simpa using h1
    simp only [List.lookup, this]
    exact lookup_none a l (fun q hq => h q (by simp [hq]))

theorem ofList_single_ne (c : Char) (s : String) (hs : 2 ≤ s.toList.length) : String.ofList [c] ≠ s := by
  intro e; rw [← e, String.toList_ofList] at hs; simp at hs

theorem quotedArg_quote (s : String) (r : List Char) :
    quotedArg ('(' :: (Strings.quote true s ++ ')' :: r)) = some (s, r) := by
  unfold quotedArg
  simp only
  rw [Strings.parseQuoted_quote]
  rfl

theorem lexIdent_letter (c : Char) (hc : isLetter c = true) (X : List Char)
    (hX : ∀ d ∈ X.head?, isIdC d = false) : lexIdent (c :: X) = some (.letter c, X) := by
  unfold lexIdent
  rw [show c :: X = [c] ++ X from rfl, idRun_append [c] X (by simp [isIdC_letter hc]) hX]
  have h1 := ofList_single_ne c "upright" (by decide)
  have h2 := ofList_single_ne c "italic" (by decide)
  have h3 := ofList_single_ne c "op" (by decide)
  have h4 := ofList_single_ne c "thin" (by decide)
  have h5 := ofList_single_ne c "esm" (by decide)
  have h6 := ofList_single_ne c "times" (by decide)
  have hk : identKw.lookup (String.ofList [c]) = none :=
    lookup_none _ _ (fun p hp => ofList_single_ne c p.1 (by
      have : ∀ q ∈ identKw, 2 ≤ q.1.toList.length := by decide
      exact this p hp))
  have hg : isGreek [c] = false := by
    unfold isGreek
    rw [Bool.eq_false_iff]
    intro h
    have hm := List.contains_iff_mem.1 h
    have : ∀ g ∈ greek, 2 ≤ g.toList.length := by decide
    exact ofList_single_ne c _ (this _ hm) rfl
  simp only [h1, h2, h3, h4, h5, hk, hg, ↓reduceIte, Bool.false_eq_true]

theorem greek_lex (g : String) (hg : isGreek g.toList = true) :
    (∀ c ∈ g.toList, isLetter c = true) ∧ (∃ c0 r, g.toList = c0 :: r) ∧
      ∀ X, (∀ d ∈ X.head?, isIdC d = false) → lexIdent (g.toList ++ X) = some (.greek g, X) := by
  have hm : g ∈ greek := by
    simpa [isGreek, String.ofList_toList] using hg
  simp only [greek, List.mem_cons, List.not_mem_nil, or_false] at hm
  rcases hm with rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl <;>
    refine ⟨by decide, ⟨_, _, rfl⟩, fun X hX => ?_⟩ <;>
    (unfold lexIdent; rw [idRun_append _ _ (by decide) hX]; rfl)

/-! ## Upright pieces -/

theorem pieceChars_eq (p : String × String) :
    pieceChars p = "upright".toList ++ ('(' :: (Strings.quote true p.1 ++ ')' ::
      (if p.2 = "" then [] else '_' :: p.2.toList))) := by
  simp [pieceChars]

def PieceOK (p : String × String) : Prop :=
  p.2 = "" ∨ (p.2.toList ≠ [] ∧ p.2.toList.all isDig = true)

theorem pieces_read (X : List Char) (hX : ∀ c ∈ X.head?, c ≠ 'u' ∧ c ≠ '_' ∧ isDig c = false) :
    ∀ (ps : List (String × String)) (f : Nat), (∀ p ∈ ps, PieceOK p) → ps.length < f →
      pieces f (ps.flatMap pieceChars ++ X) = (ps, X)
  | [], f, _, hf => by
    obtain ⟨g, rfl⟩ : ∃ g, f = g + 1 := ⟨f - 1, by simp at hf; omega⟩
    rw [pieces.eq_2]
    simp only [List.flatMap_nil, List.nil_append]
    have : dropP "upright".toList X = none := by
      cases X with
      | nil => rfl
      | cons c r =>
        have := (hX c rfl).1
        simp [dropP, Ne.symm this]
    rw [this]
  | p :: ps, f, hok, hf => by
    obtain ⟨g, rfl⟩ : ∃ g, f = g + 1 := ⟨f - 1, by simp at hf; omega⟩
    have ih := pieces_read X hX ps g (fun q hq => hok q (by simp [hq])) (by simp at hf; omega)
    -- what follows this piece's subscript
    have hR : ∀ c ∈ (ps.flatMap pieceChars ++ X).head?, c ≠ '_' ∧ isDig c = false := by
      cases ps with
      | nil => intro c hc; simp at hc; exact ⟨(hX c hc).2.1, (hX c hc).2.2⟩
      | cons q qs =>
        intro c hc
        simp only [List.flatMap_cons, pieceChars_eq, List.append_assoc] at hc
        simp at hc; subst hc; exact ⟨by decide, by decide⟩
    rw [pieces.eq_2]
    simp only [List.flatMap_cons, List.append_assoc]
    rw [pieceChars_eq, List.append_assoc, dropP_append]
    simp only [List.cons_append, List.append_assoc]
    rw [quotedArg_quote]
    simp only
    have hp := hok p (by simp)
    rcases hp with h0 | ⟨hne, hdig⟩
    · simp only [h0, ↓reduceIte, List.nil_append]
      split
      · rename_i r2 heq
        exfalso
        have := (hR '_' (by rw [heq]; rfl)).1
        exact this rfl
      · simp only [String.ofList_nil]
        rw [ih]
        simp [← h0]
    · have h0 : p.2 ≠ "" := by
        intro e; rw [e] at hne; exact hne rfl
      simp only [h0, ↓reduceIte, List.cons_append]
      have hd : digRun (p.2.toList ++ (ps.flatMap pieceChars ++ X)) = (p.2.toList, ps.flatMap pieceChars ++ X) :=
        digRun_append _ _ (List.all_eq_true.1 hdig) (fun c hc => (hR c hc).2)
      simp only [hd, hne, ↓reduceIte]
      rw [ih]
      simp [String.ofList_toList]

/-! ## One token -/

theorem lexOne_tok (prev : Option Char) (t : Tok) (ht : tokOK t) (hl : t ≠ .kw .lp)
    (hlg : t ≠ .kw .lpg) (X : List Char) (hX : Sep t X) :
    lexOne prev (tokChars t ++ X) = some (t, X) := by
  cases t with
  | num n =>
    obtain ⟨c, r, he, hc⟩ := numChars_head n ht
    have hns : NumSep X := by
      refine ⟨fun d hd => ?_, hX.2.1 rfl⟩
      have h := hX.1 d hd
      have h1 : isDig d = false := by
        cases hd' : isDig d
        · rfl
        · simp [merges, isIdC, hd'] at h
      have h2 : d ≠ '.' := by rintro rfl; simp [merges] at h
      have h3 : d ≠ 'e' := by rintro rfl; simp (config := {decide := true}) [merges, isIdC] at h
      have h4 : d ≠ 'E' := by rintro rfl; simp (config := {decide := true}) [merges, isIdC] at h
      exact ⟨by rw [← Latex.isDig_eq]; exact h1, h2, h3, h4⟩
    have hl := lexSigned_num n ht X (lexNum_num n ht X hns)
    simp only [tokChars] at hl ⊢
    rw [he] at hl ⊢
    simp only [List.cons_append] at hl ⊢
    rw [lexOne_numStart _ _ _ (by
      rcases hc with h | ⟨rfl, d, r', rfl, hd⟩
      · exact Or.inl h
      · exact Or.inr ⟨rfl, d, r' ++ X, rfl, hd⟩)]
    exact hl
  | letter c =>
    have hc : isLetter c = true := ht
    have hX' : ∀ d ∈ X.head?, isIdC d = false := by
      intro d hd; have := hX.1 d hd; simpa [merges, tokChars, hc] using this
    simp only [tokChars, List.cons_append, List.nil_append]
    rw [lexOne_letter _ _ _ hc, lexIdent_letter c hc X hX']
  | greek g =>
    obtain ⟨hl, ⟨c0, r, he⟩, hlex⟩ := greek_lex g ht
    have hX' : ∀ d ∈ X.head?, isIdC d = false := by
      intro d hd; have := hX.1 d hd
      have hlast : ∃ e, g.toList.getLast? = some e ∧ isLetter e = true := by
        have hgl : g.toList.getLast? ≠ none := by rw [he]; simp
        obtain ⟨e, he'⟩ := Option.ne_none_iff_exists'.1 hgl
        exact ⟨e, he', hl e (List.mem_of_getLast? he')⟩
      obtain ⟨e, he1, he2⟩ := hlast
      simp only [merges, tokChars, he1, he2, Bool.true_and] at this
      simpa using this
    simp only [tokChars]
    rw [he, List.cons_append, lexOne_letter _ _ _ (hl c0 (by simp [he])), ← List.cons_append, ← he,
      hlex X hX']
  | it s =>
    simp only [tokChars]
    rw [show "italic(".toList ++ Strings.quote true s ++ [')'] ++ X =
        'i' :: ("talic".toList ++ ('(' :: (Strings.quote true s ++ ')' :: X))) by simp,
      lexOne_letter _ _ _ (by decide)]
    unfold lexIdent
    rw [show 'i' :: ("talic".toList ++ ('(' :: (Strings.quote true s ++ ')' :: X))) =
        "italic".toList ++ ('(' :: (Strings.quote true s ++ ')' :: X)) by simp,
      idRun_append _ _ (by decide) (by simp; decide)]
    simp [quotedArg_quote]
  | opn s =>
    simp only [tokChars]
    rw [show "op(".toList ++ Strings.quote true s ++ [')'] ++ X =
        'o' :: ("p".toList ++ ('(' :: (Strings.quote true s ++ ')' :: X))) by simp,
      lexOne_letter _ _ _ (by decide)]
    unfold lexIdent
    rw [show 'o' :: ("p".toList ++ ('(' :: (Strings.quote true s ++ ')' :: X))) =
        "op".toList ++ ('(' :: (Strings.quote true s ++ ')' :: X)) by simp,
      idRun_append _ _ (by decide) (by simp; decide)]
    simp [quotedArg_quote]
  | ups ps =>
    obtain ⟨hne, hok⟩ := (show ps ≠ [] ∧ ∀ p ∈ ps, PieceOK p from ht)
    have hX' : ∀ c ∈ X.head?, c ≠ 'u' ∧ c ≠ '_' ∧ isDig c = false := by
      intro c hc; have := hX.1 c hc
      refine ⟨?_, ?_, ?_⟩
      · rintro rfl; simp [merges] at this
      · rintro rfl; simp [merges] at this
      · cases hd : isDig c
        · rfl
        · simp [merges, hd] at this
    obtain ⟨p, ps', rfl⟩ := List.exists_cons_of_ne_nil hne
    have hform : (p :: ps').flatMap pieceChars ++ X = "upright".toList ++ ('(' ::
        (Strings.quote true p.1 ++ ')' :: ((if p.2 = "" then [] else '_' :: p.2.toList) ++
          (ps'.flatMap pieceChars ++ X)))) := by
      simp [pieceChars_eq]
    have hu : ∀ W : List Char, "upright".toList ++ ('(' :: W) = 'u' :: ("pright".toList ++ ('(' :: W)) := by
      intro W; simp
    simp only [tokChars]
    rw [hform, hu, lexOne_letter _ _ _ (by decide), ← hu]
    unfold lexIdent
    rw [idRun_append _ _ (by decide) (by simp; decide)]
    simp only [String.ofList_toList, ↓reduceIte]
    rw [show uprightE ('(' :: (Strings.quote true p.1 ++ ')' :: ((if p.2 = "" then [] else '_' :: p.2.toList) ++
        (ps'.flatMap pieceChars ++ X)))) = none by simp [uprightE, Strings.quote]]
    simp only
    rw [← hform]
    have hlen : ∀ qs : List (String × String), qs.length ≤ (qs.flatMap pieceChars).length := by
      intro qs
      induction qs with
      | nil => simp
      | cons q qs ih =>
        simp only [List.flatMap_cons, List.length_cons, List.length_append, pieceChars_eq] at ih ⊢
        omega
    have hrd := pieces_read X hX' (p :: ps') ((p :: ps').flatMap pieceChars ++ X).length hok (by
      have := hlen ps'
      simp only [List.flatMap_cons, List.length_cons, List.length_append, pieceChars_eq] at this ⊢
      omega)
    rw [hrd]
  | txt s =>
    have hs : s ≠ "." := ht
    simp only [tokChars]
    rw [show Strings.quote true s ++ X = '"' :: (Strings.escape true s.toList ++ '"' :: X) by
      simp [Strings.quote]]
    rw [lexOne.eq_3, ← show Strings.quote true s ++ X = '"' :: (Strings.escape true s.toList ++ '"' :: X) by
      simp [Strings.quote], Strings.parseQuoted_quote]
    simp [hs]
  | code j =>
    have hj : j.WF := ht
    simp only [tokChars, List.cons_append]
    rw [lexOne.eq_4]
    have hstop : Number.NumStop X := by
      intro d hd
      have h := hX.1 d hd
      refine ⟨?_, ?_, ?_, ?_⟩
      · cases hd' : d.isDigit
        · rfl
        · rw [← Latex.isDig_eq] at hd'; simp [merges, isIdC, hd'] at h
      · exact hX.2.2.2 d hd
      · rintro rfl; simp (config := {decide := true}) [merges, isIdC] at h
      · rintro rfl; simp (config := {decide := true}) [merges, isIdC] at h
    have := TypstDict.pVal_enc 0 j (3 * ((TypstDict.encode j ++ X).length + 1)) X (Json.WF.wfm hj) hstop (by
      have := TypstDict.size_le 0 j; simp [TypstDict.encode]; omega)
    simp only [TypstDict.encode] at this ⊢
    rw [this]; rfl
  | units l =>
    obtain ⟨hne, hfs⟩ := (show l ≠ [] ∧ ∀ f ∈ l, Esm.Units.symOK f.1 = true ∧ f.2 ≠ 0 from ht)
    obtain ⟨f, fs, rfl⟩ := List.exists_cons_of_ne_nil hne
    have hts : Esm.Units.TStop X := by
      refine ⟨fun r e => ?_, fun c r e => ?_⟩
      · have := hX.1 '^' (by rw [e]; rfl); simp [merges] at this
      · have := hX.1 c (by rw [e]; rfl)
        show isDig c = false
        cases hd : isDig c
        · rfl
        · simp [merges, hd] at this
    have hlen := Esm.Units.length_joinWith Esm.Units.typstFactor Esm.Units.thinSep (f :: fs)
      (fun g _ => by simp [Esm.Units.typstFactor, Esm.Units.uprightOpen])
    have hp := Esm.Units.pSepBy_joinWith Esm.Units.pTFactor Esm.Units.typstFactor Esm.Units.thinSep
      (fun g => Esm.Units.symOK g.1 = true ∧ g.2 ≠ 0) Esm.Units.TStop
      (fun g hg rest hr => Esm.Units.pTFactor_typstFactor g hg.1 hg.2 rest hr) Esm.Units.tStop_sep fs f X
      hfs hts (hX.2.2.1 rfl) (Esm.Units.joinWith Esm.Units.typstFactor Esm.Units.thinSep (f :: fs) ++ X).length
      (by simp only [List.length_append, List.length_cons] at hlen ⊢; omega)
    simp only [tokChars, unitChars]
    rw [show "thin ".toList ++ Esm.Units.joinWith Esm.Units.typstFactor Esm.Units.thinSep (f :: fs) ++ X =
        't' :: ("hin".toList ++ (' ' :: (Esm.Units.joinWith Esm.Units.typstFactor Esm.Units.thinSep (f :: fs) ++ X)))
        by simp,
      lexOne_letter _ _ _ (by decide)]
    unfold lexIdent
    rw [show 't' :: ("hin".toList ++ (' ' :: (Esm.Units.joinWith Esm.Units.typstFactor Esm.Units.thinSep (f :: fs) ++ X))) =
        "thin".toList ++ (' ' :: (Esm.Units.joinWith Esm.Units.typstFactor Esm.Units.thinSep (f :: fs) ++ X)) by simp,
      idRun_append _ _ (by decide) (by simp; decide)]
    simp only [String.ofList_toList]
    rw [hp]
    rfl
  | kw k => exact lexOne_kw prev k ht (fun e => hl (by rw [e])) (fun e => hlg (by rw [e])) X hX.1
  | word s =>
    have hX' : ∀ c ∈ X.head?, isIdC c = false := by
      intro d hd; have := hX.1 d hd
      rcases ht with rfl | rfl <;> simp [merges, tokChars] at this <;> exact this (by decide)
    exact lexOne_word prev s ht X hX'
  | rm _ => exact absurd ht id
  | jstr _ => exact absurd ht id
  | esc _ => exact absurd ht id

/-! ## Heads -/

def callChar (d : Char) : Bool := isIdC d || d == ')' || d == '"'

theorem tok_head (t : Tok) (ht : tokOK t) :
    tokChars t ≠ [] ∧ ∀ c ∈ (tokChars t).head?, isWsT c = false ∧ c ≠ '.' := by
  cases t with
  | num n =>
    obtain ⟨c, r, he, hc⟩ := numChars_head n ht
    simp only [tokChars, he]
    refine ⟨by simp, fun c' hc' => ?_⟩
    simp at hc'; subst hc'
    rcases hc with h | ⟨rfl, -⟩
    · obtain ⟨-, -, -, -, -, -, h7, h8, h9, h10, -⟩ := dig_ne h
      refine ⟨by simp [isWsT, h7, h8, h9, h10], ?_⟩
      intro e; subst e; simp [isDig] at h
    · decide
  | letter c =>
    obtain ⟨-, -, -, -, -, -, -, h8, h9, h10, h11⟩ := letter_ne (show isLetter c = true from ht)
    refine ⟨by simp [tokChars], fun c' hc' => ?_⟩
    simp [tokChars] at hc'; subst hc'
    refine ⟨by simp [isWsT, h8, h9, h10, h11], ?_⟩
    intro e; subst e; exact absurd (show isLetter '.' = true from ht) (by decide)
  | greek g =>
    obtain ⟨hl, ⟨c0, r, he⟩, -⟩ := greek_lex g ht
    obtain ⟨-, -, -, -, -, -, -, h8, h9, h10, h11⟩ := letter_ne (hl c0 (by simp [he]))
    refine ⟨by simp [tokChars, he], fun c' hc' => ?_⟩
    simp [tokChars, he] at hc'; subst hc'
    refine ⟨by simp [isWsT, h8, h9, h10, h11], ?_⟩
    intro e; subst e; exact absurd (hl '.' (by simp [he])) (by decide)
  | it s => exact ⟨by simp [tokChars], fun c hc => by simp [tokChars] at hc; subst hc; decide⟩
  | opn s => exact ⟨by simp [tokChars], fun c hc => by simp [tokChars] at hc; subst hc; decide⟩
  | ups ps =>
    obtain ⟨hne, -⟩ := (show ps ≠ [] ∧ ∀ p ∈ ps, PieceOK p from ht)
    obtain ⟨p, ps', rfl⟩ := List.exists_cons_of_ne_nil hne
    exact ⟨by simp [tokChars, pieceChars_eq],
      fun c hc => by simp [tokChars, pieceChars_eq] at hc; subst hc; decide⟩
  | txt s => exact ⟨by simp [tokChars, Strings.quote],
      fun c hc => by simp [tokChars, Strings.quote] at hc; subst hc; decide⟩
  | code j => exact ⟨by simp [tokChars], fun c hc => by simp [tokChars] at hc; subst hc; decide⟩
  | units l => exact ⟨by simp [tokChars, unitChars],
      fun c hc => by simp [tokChars, unitChars] at hc; subst hc; decide⟩
  | kw k =>
    have hk : kwOK k = true := ht
    refine ⟨?_, ?_⟩
    · simp only [tokChars]; cases k <;> first | (exfalso; simp [kwOK] at hk; done) | decide
    · simp only [tokChars]; cases k <;> first | (exfalso; simp [kwOK] at hk; done) | (intro c hc; cases hc; decide)
  | word s =>
    rcases ht with rfl | rfl <;>
      exact ⟨by simp [tokChars], fun c hc => by simp [tokChars] at hc; subst hc; decide⟩
  | rm _ => exact absurd ht id
  | jstr _ => exact absurd ht id
  | esc _ => exact absurd ht id

/-! ## What may follow a number or a unit block -/

theorem sciNone (t : Tok) (ht : tokOK t) (hlt : t ≠ .letter 't') (Y : List Char) :
    sciExp (tokChars t ++ Y) = none := by
  obtain ⟨hne, hh⟩ := tok_head t ht
  cases t with
  | num n =>
    obtain ⟨c, r, he, hc⟩ := numChars_head n ht
    have hct : c ≠ 't' := by
      rcases hc with h | ⟨rfl, -⟩
      · intro e; subst e; exact absurd h (by decide)
      · decide
    have hw := (hh c (by simp [tokChars, he])).1
    simp only [tokChars, he, List.cons_append]
    exact sciExp_head _ _ hw hct
  | letter c =>
    have hct : c ≠ 't' := fun e => hlt (by rw [e])
    have hw := (hh c (by simp [tokChars])).1
    simp only [tokChars, List.cons_append, List.nil_append]
    exact sciExp_head _ _ hw hct
  | greek g =>
    have hm : g ∈ greek := by simpa [isGreek, String.ofList_toList] using (show isGreek g.toList = true from ht)
    simp only [greek, List.mem_cons, List.not_mem_nil, or_false] at hm
    rcases hm with rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl <;>
      simp [tokChars, sciExp, isWsT, dropP]
  | it s => simp [tokChars, sciExp, isWsT, dropP]
  | opn s => simp [tokChars, sciExp, isWsT, dropP]
  | ups ps =>
    obtain ⟨hne, -⟩ := (show ps ≠ [] ∧ ∀ p ∈ ps, PieceOK p from ht)
    obtain ⟨p, ps', rfl⟩ := List.exists_cons_of_ne_nil hne
    simp [tokChars, pieceChars_eq, sciExp, isWsT, dropP]
  | txt s => simp [tokChars, Strings.quote, sciExp, isWsT, dropP]
  | code j => simp [tokChars, sciExp, isWsT, dropP]
  | units l => simp [tokChars, unitChars, sciExp, isWsT, dropP]
  | kw k =>
    have hk : kwOK k = true := ht
    cases k <;> first | (exfalso; simp [kwOK] at hk; done) | simp [tokChars, kwChars, sciExp, isWsT, dropP]
  | word s => rcases ht with rfl | rfl <;> simp [tokChars, sciExp, isWsT, dropP]
  | rm _ => exact absurd ht id
  | jstr _ => exact absurd ht id
  | esc _ => exact absurd ht id

theorem noGlue (t : Tok) (ht : tokOK t) (hlt : t ≠ .letter 't') (Y : List Char) :
    sciExp (tokChars t ++ Y) = none ∧
      (isUnits t = false → (' ' :: (tokChars t ++ Y)).dropPrefix? Esm.Units.thinSep = none) := by
  refine ⟨sciNone t ht hlt Y, ?_⟩
  cases t with
  | num n =>
    obtain ⟨c, r, he, hc⟩ := numChars_head n ht
    have hct : c ≠ 't' := by
      rcases hc with h | ⟨rfl, -⟩
      · intro e; subst e; exact absurd h (by decide)
      · decide
    simp only [tokChars, he, List.cons_append]
    exact fun _ => by simp [Esm.Units.thinSep, List.dropPrefix?, hct]
  | letter c =>
    have hct : c ≠ 't' := fun e => hlt (by rw [e])
    simp only [tokChars, List.cons_append, List.nil_append]
    exact fun _ => by simp [Esm.Units.thinSep, List.dropPrefix?, hct]
  | greek g =>
    have hm : g ∈ greek := by simpa [isGreek, String.ofList_toList] using (show isGreek g.toList = true from ht)
    simp only [greek, List.mem_cons, List.not_mem_nil, or_false] at hm
    rcases hm with rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl <;>
      exact fun _ => by simp [tokChars, Esm.Units.thinSep, List.dropPrefix?]
  | it s => exact fun _ => by simp [tokChars, Esm.Units.thinSep, List.dropPrefix?]
  | opn s => exact fun _ => by simp [tokChars, Esm.Units.thinSep, List.dropPrefix?]
  | ups ps =>
    obtain ⟨hne, -⟩ := (show ps ≠ [] ∧ ∀ p ∈ ps, PieceOK p from ht)
    obtain ⟨p, ps', rfl⟩ := List.exists_cons_of_ne_nil hne
    exact fun _ => by simp [tokChars, pieceChars_eq, Esm.Units.thinSep, List.dropPrefix?]
  | txt s => exact fun _ => by simp [tokChars, Strings.quote, Esm.Units.thinSep, List.dropPrefix?]
  | code j => exact fun _ => by simp [tokChars, Esm.Units.thinSep, List.dropPrefix?]
  | units l => exact fun h => by simp [isUnits] at h
  | kw k =>
    have hk : kwOK k = true := ht
    cases k <;> first | (exfalso; simp [kwOK] at hk; done) |
      exact fun _ => by simp [tokChars, kwChars, Esm.Units.thinSep, List.dropPrefix?]
  | word s =>
    rcases ht with rfl | rfl <;> exact fun _ => by simp [tokChars, Esm.Units.thinSep, List.dropPrefix?]
  | rm _ => exact absurd ht id
  | jstr _ => exact absurd ht id
  | esc _ => exact absurd ht id

theorem merges_space (t : Tok) : merges t ' ' = false := by
  unfold merges
  simp [show isIdC ' ' = false from rfl, show isDig ' ' = false from rfl]
  split <;> rfl

theorem merges_lparen (t : Tok) : merges t '(' = false := by
  unfold merges
  simp [show isIdC '(' = false from rfl, show isDig '(' = false from rfl]
  split <;> rfl

/-! ## Token lists -/

/-- Neighbouring tokens: a call parenthesis follows a token after which `(` is a call
parenthesis, and a unit block never follows a unit block. -/
def Adj : List Tok → Prop
  | t1 :: t2 :: r => (t2 = .kw .lp → callEnd t1 = true) ∧
      (isUnits t1 = true → isUnits t2 = false) ∧ (t1 = .kw .times → startsNum [t2] = false) ∧ Adj (t2 :: r)
  | [t] => t ≠ .kw .times
  | [] => True

theorem tok_ne_times {t : Tok} (h : tokOK t) : t ≠ .kw .times := by
  rintro rfl; have h' : kwOK .times = true := h; exact absurd h' (by decide)

theorem tok_headL (t : Tok) (ht : tokOK t ∨ t = .kw .times) :
    tokChars t ≠ [] ∧ ∀ c ∈ (tokChars t).head?, isWsT c = false ∧ c ≠ '.' := by
  rcases ht with ht | rfl
  · exact tok_head t ht
  · exact ⟨by simp [tokChars, kwChars], fun c hc => by simp [tokChars, kwChars] at hc; subst hc; decide⟩

/-- A token that is not a number does not start with `10`. -/
theorem noTenT (u : Tok) (hu : tokOK u ∨ u = .kw .times) (hn : startsNum [u] = false) (Y : List Char) :
    dropP "10".toList (tokChars u ++ Y) = none := by
  rcases hu with hu | rfl
  swap
  · simp [tokChars, kwChars, dropP]
  cases u with
  | num _ => simp [startsNum] at hn
  | letter c =>
    have : c ≠ '1' := by intro e; subst e; exact absurd (show isLetter '1' = true from hu) (by decide)
    simp [tokChars, dropP, Ne.symm this]
  | greek g =>
    have hm : g ∈ greek := by simpa [isGreek, String.ofList_toList] using (show isGreek g.toList = true from hu)
    simp only [greek, List.mem_cons, List.not_mem_nil, or_false] at hm
    rcases hm with rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl <;>
      simp [tokChars, dropP]
  | it s => simp [tokChars, dropP]
  | opn s => simp [tokChars, dropP]
  | ups ps =>
    obtain ⟨hne, -⟩ := (show ps ≠ [] ∧ ∀ p ∈ ps, PieceOK p from hu)
    obtain ⟨p, ps', rfl⟩ := List.exists_cons_of_ne_nil hne
    simp [tokChars, pieceChars_eq, dropP]
  | txt s => simp [tokChars, Strings.quote, dropP]
  | code j => simp [tokChars, dropP]
  | units l => simp [tokChars, unitChars, dropP]
  | kw k =>
    have hk : kwOK k = true := hu
    cases k <;> first | (exfalso; simp [kwOK] at hk; done) | simp [tokChars, kwChars, dropP]
  | word s => rcases hu with rfl | rfl <;> simp [tokChars, dropP]
  | rm _ => exact absurd hu id
  | jstr _ => exact absurd hu id
  | esc _ => exact absurd hu id

/-- `times` before a token that is not a number: no scientific tail, no unit separator. -/
theorem noGlue_times_tok (S : List Char) (hS : S = [] ∨ S = [' ']) (u : Tok)
    (hu : tokOK u ∨ u = .kw .times) (hn : startsNum [u] = false) (W : List Char) :
    sciExp (tokChars (.kw .times) ++ (S ++ (tokChars u ++ W))) = none ∧
      (' ' :: (tokChars (.kw .times) ++ (S ++ (tokChars u ++ W)))).dropPrefix? Esm.Units.thinSep = none := by
  obtain ⟨hne, hh⟩ := tok_headL u hu
  obtain ⟨c, r, he⟩ := List.exists_cons_of_ne_nil hne
  have hcw : isWsT c = false := (hh c (by rw [he]; rfl)).1
  have h10 := noTenT u hu hn W
  rw [he] at h10
  refine ⟨?_, ?_⟩
  · rw [he, List.cons_append]
    have hT : tokChars (.kw .times) ++ (S ++ (c :: (r ++ W))) = "times".toList ++ (S ++ (c :: (r ++ W))) := rfl
    have hX : (S ++ c :: (r ++ W)).dropWhile isWsT = c :: (r ++ W) := by
      rcases hS with rfl | rfl
      · rw [List.nil_append, List.dropWhile_cons_of_neg (by simp [hcw])]
      · rw [List.singleton_append, List.dropWhile_cons_of_pos (by decide),
          List.dropWhile_cons_of_neg (by simp [hcw])]
    rw [hT]
    unfold sciExp
    rw [show ("times".toList ++ (S ++ c :: (r ++ W))).dropWhile isWsT = "times".toList ++ (S ++ c :: (r ++ W))
      from List.dropWhile_cons_of_neg (by decide), dropP_append]
    simp only [hX]
    rw [List.cons_append] at h10
    rw [h10]
    split <;> rfl
  · simp (config := {decide := true}) [tokChars, kwChars, Esm.Units.thinSep, List.dropPrefix?]

/-- `times` before a bracket: no scientific tail, no unit separator. -/
theorem noGlue_times (S W : List Char) (hS : S = [] ∨ S = [' ']) :
    sciExp (tokChars (.kw .times) ++ (S ++ '[' :: W)) = none ∧
      (' ' :: (tokChars (.kw .times) ++ (S ++ '[' :: W))).dropPrefix? Esm.Units.thinSep = none := by
  rcases hS with rfl | rfl <;>
    simp (config := {decide := true}) [tokChars, kwChars, sciExp, isWsT, dropP, isIdC,
      Esm.Units.thinSep, List.dropPrefix?]

/-- What the lexer needs to tell the first token's parenthesis right. -/
def HC (t : Tok) (S : List Char) (prev : Option Char) : Prop :=
  (t = .kw .lp → S = [] ∧ ∃ d, prev = some d ∧ callChar d = true) ∧
  (t = .kw .lpg → S = [' '] ∨ prev = none ∨ ∃ d, prev = some d ∧ callChar d = false)

theorem needSpace_false {t1 t2 : Tok} (h : needSpace t1 t2 = false) (c : Char)
    (hc : (tokChars t2).head? = some c) : merges t1 c = false := by
  unfold needSpace at h
  split at h
  · simp [tokChars, kwChars] at hc; subst hc; exact merges_lparen t1
  · simp [tokChars, kwChars] at hc; subst hc; exact merges_lparen t1
  · rw [hc] at h; exact h

theorem lexOne_first (prev : Option Char) (t : Tok) (ht : tokOK t ∨ t = .kw .times) (S : List Char)
    (hS : S = [] ∨ S = [' ']) (hc : HC t S prev) (X : List Char) (hX : Sep t X) :
    lexOne (if S = [] then prev else none) (tokChars t ++ X) = some (t, X) := by
  rcases ht with ht | rfl
  swap
  · exact lexOne_times _ X hX.1
  by_cases hlp : t = .kw .lp
  · subst hlp
    obtain ⟨rfl, d, rfl, hd⟩ := hc.1 rfl
    simp only [↓reduceIte, tokChars, kwChars, List.cons_append, List.nil_append]
    rw [lexOne.eq_1]; simp only [callChar] at hd; simp [hd]
  by_cases hlpg : t = .kw .lpg
  · subst hlpg
    simp only [tokChars, kwChars, List.cons_append, List.nil_append]
    rcases hc.2 rfl with rfl | rfl | ⟨d, rfl, hd⟩
    · simp only [List.cons_ne_nil, ↓reduceIte]; rw [lexOne.eq_2]
    · rcases hS with rfl | rfl
      · simp only [↓reduceIte]; rw [lexOne.eq_2]
      · simp only [List.cons_ne_nil, ↓reduceIte]; rw [lexOne.eq_2]
    · rcases hS with rfl | rfl
      · simp only [↓reduceIte]; rw [lexOne.eq_1]; simp only [callChar] at hd; simp [hd]
      · simp only [List.cons_ne_nil, ↓reduceIte]; rw [lexOne.eq_2]
  · exact lexOne_tok _ t ht hlp hlpg X hX

theorem step (f : Nat) (prev : Option Char) (S : List Char) (hS : S = [] ∨ S = [' ']) (t : Tok)
    (ht : tokOK t ∨ t = .kw .times) (hc : HC t S prev) (X : List Char) (hX : Sep t X) :
    lexAux (f + 1) prev (S ++ (tokChars t ++ X)) = (lexAux f (tokChars t).getLast? X).map (t :: ·) := by
  obtain ⟨hne, hh⟩ := tok_headL t ht
  obtain ⟨c, r, he⟩ := List.exists_cons_of_ne_nil hne
  have hcw : isWsT c = false := (hh c (by rw [he]; rfl)).1
  have hd : (S ++ (tokChars t ++ X)).dropWhile isWsT = tokChars t ++ X := by
    rw [he]
    rcases hS with rfl | rfl
    · rw [List.nil_append, List.cons_append, List.dropWhile_cons_of_neg (by simp [hcw])]
    · rw [List.singleton_append, List.dropWhile_cons_of_pos (by decide), List.cons_append,
        List.dropWhile_cons_of_neg (by simp [hcw])]
  have hprev : (if (((S ++ (tokChars t ++ X)).head?).map isWsT).getD false then none else prev) =
      (if S = [] then prev else none) := by
    rcases hS with rfl | rfl
    · rw [he]; simp [hcw]
    · simp [isWsT]
  rw [lexAux.eq_2]
  simp only [hd, hprev]
  split
  · rename_i heq; rw [he] at heq; simp at heq
  · rw [lexOne_first prev t ht S hS hc X hX]

theorem renderAux_head (p : Option Tok) (t : Tok) (r : List Tok) :
    ∃ Y, renderAux p (t :: r) = tokChars t ++ Y := by
  cases r with
  | nil => exact ⟨[], by simp [renderAux]⟩
  | cons t2 r =>
    exact ⟨(if sp p t t2 then [' '] else []) ++ renderAux (some t) (t2 :: r),
      by simp only [renderAux, List.append_assoc]⟩

theorem after_t (p : Option Tok) (r : List Tok) (hok : ∀ t ∈ r, tokOK t ∨ t = .kw .times) :
    ∃ Z, renderAux p (.letter 't' :: r) = 't' :: Z ∧ ∀ c ∈ Z.head?, c = ' ' ∨ isIdC c = false := by
  cases r with
  | nil => exact ⟨[], by simp [renderAux, tokChars], by simp⟩
  | cons t3 r' =>
    refine ⟨(if sp p (.letter 't') t3 then [' '] else []) ++ renderAux (some (.letter 't')) (t3 :: r'),
      by simp [renderAux, tokChars], ?_⟩
    intro c hc
    split at hc
    · simp at hc; exact Or.inl hc.symm
    · rename_i hsp
      right
      have hn : needSpace (.letter 't') t3 = false := by
        simp only [sp, Bool.or_eq_true, not_or] at hsp; simpa using hsp.1
      obtain ⟨Y, hY⟩ := renderAux_head (some (.letter 't')) t3 r'
      obtain ⟨hne, -⟩ := tok_headL t3 (hok t3 (by simp))
      obtain ⟨c3, r3, he3⟩ := List.exists_cons_of_ne_nil hne
      rw [List.nil_append, hY, he3] at hc
      simp at hc; subst hc
      have hm := needSpace_false hn _ (by rw [he3]; rfl)
      simp [merges, tokChars] at hm; exact hm (by decide)

theorem not_i_h {Z : List Char} (hZ : ∀ c ∈ Z.head?, c = ' ' ∨ isIdC c = false) :
    sciExp ('t' :: Z) = none ∧ (' ' :: 't' :: Z).dropPrefix? Esm.Units.thinSep = none := by
  cases Z with
  | nil => exact ⟨sciExp_t [] (by simp), rfl⟩
  | cons c Z' =>
    have hc := hZ c rfl
    have hi : c ≠ 'i' := by
      rcases hc with rfl | h
      · decide
      · intro e; subst e; exact absurd h (by decide)
    have hh : c ≠ 'h' := by
      rcases hc with rfl | h
      · decide
      · intro e; subst e; exact absurd h (by decide)
    exact ⟨sciExp_t _ (fun d hd => by simp at hd; subst hd; exact hi),
      by simp [Esm.Units.thinSep, List.dropPrefix?, hh]⟩

theorem lexAux_render : ∀ (ts : List Tok), (∀ t ∈ ts, tokOK t ∨ t = .kw .times) → Adj ts → ∀ (p : Option Tok)
    (prev : Option Char) (S : List Char), (S = [] ∨ S = [' ']) → (∀ t r, ts = t :: r → HC t S prev) →
    ∀ f, ts.length < f → lexAux f prev (S ++ renderAux p ts) = some ts
  | [], _, _, p, prev, S, hS, _, f, hf => by
    obtain ⟨g, rfl⟩ : ∃ g, f = g + 1 := ⟨f - 1, by simp at hf; omega⟩
    rw [lexAux.eq_2]
    rcases hS with rfl | rfl
    · rfl
    · simp [renderAux, isWsT]
  | [t], hok, _, p, prev, S, hS, hc, f, hf => by
    obtain ⟨g, rfl⟩ : ∃ g, f = g + 2 := ⟨f - 2, by simp at hf; omega⟩
    have ht := hok t (by simp)
    have hs := step (g + 1) prev S hS t ht (hc t [] rfl) [] ⟨by simp, fun _ => rfl, fun _ => rfl, by simp⟩
    simp only [List.append_nil] at hs
    simp only [renderAux]
    rw [hs, lexAux.eq_2]
    rfl
  | t1 :: t2 :: r, hok, hadj, p, prev, S, hS, hc, f, hf => by
    obtain ⟨g, rfl⟩ : ∃ g, f = g + 1 := ⟨f - 1, by simp at hf; omega⟩
    have ht1 := hok t1 (by simp)
    have ht2 := hok t2 (by simp)
    obtain ⟨hlp, hun, -, hadj'⟩ := hadj
    obtain ⟨hne2, hh2⟩ := tok_headL t2 ht2
    obtain ⟨c2, r2, he2⟩ := List.exists_cons_of_ne_nil hne2
    have hc2 := hh2 c2 (by rw [he2]; rfl)
    obtain ⟨Y, hY⟩ := renderAux_head (some t1) t2 r
    let S' : List Char := if sp p t1 t2 then [' '] else []
    have hS' : S' = [] ∨ S' = [' '] := by
      simp only [S']; split
      · exact Or.inr rfl
      · exact Or.inl rfl
    have hc2sp : c2 ≠ ' ' := by intro e; subst e; simp [isWsT] at hc2
    -- the separation after `t1`
    -- `times` comes before a bracket
    have htimes : t2 = .kw .times → ∃ u S W, (S = [] ∨ S = [' ']) ∧ (tokOK u ∨ u = .kw .times) ∧
        startsNum [u] = false ∧
        renderAux (some t1) (t2 :: r) = tokChars (.kw .times) ++ (S ++ (tokChars u ++ W)) := by
      intro e; subst e
      cases r with
      | nil => exact absurd rfl hadj'
      | cons u r' =>
        have hu : startsNum [u] = false := hadj'.2.2.1 rfl
        obtain ⟨W', hW'⟩ := renderAux_head (some (.kw .times)) u r'
        refine ⟨u, if sp (some t1) (.kw .times) u then [' '] else [], W', by split <;> simp,
          hok u (by simp), hu, ?_⟩
        rw [renderAux.eq_3, hW', List.append_assoc]
    have hsci : sciExp (renderAux (some t1) (t2 :: r)) = none := by
      by_cases ht : t2 = .letter 't'
      · subst ht
        obtain ⟨Z, hZ, hZh⟩ := after_t (some t1) r (fun t htm => hok t (by simp [htm]))
        rw [hZ]; exact (not_i_h hZh).1
      · rcases ht2 with ht2 | rfl
        · rw [hY]; exact (noGlue t2 ht2 ht Y).1
        · obtain ⟨u, S2, W, hS2, huok, hu, he⟩ := htimes rfl
          rw [he]; exact (noGlue_times_tok S2 hS2 u huok hu W).1
    have hglue : S' = [' '] → sciExp (S' ++ renderAux (some t1) (t2 :: r)) = none ∧
        (isUnits t2 = false →
          (S' ++ renderAux (some t1) (t2 :: r)).dropPrefix? Esm.Units.thinSep = none) := by
      intro h; rw [h]
      refine ⟨by rw [List.singleton_append, sciExp_space]; exact hsci, ?_⟩
      by_cases ht : t2 = .letter 't'
      · subst ht
        obtain ⟨Z, hZ, hZh⟩ := after_t (some t1) r (fun t htm => hok t (by simp [htm]))
        rw [List.singleton_append, hZ]
        exact fun _ => (not_i_h hZh).2
      · rcases ht2 with ht2 | rfl
        · rw [List.singleton_append, hY]
          exact (noGlue t2 ht2 ht Y).2
        · obtain ⟨u, S2, W, hS2, huok, hu, he⟩ := htimes rfl
          rw [List.singleton_append, he]; exact fun _ => (noGlue_times_tok S2 hS2 u huok hu W).2
    have hnosp : S' = [] → ∀ c ∈ (S' ++ renderAux (some t1) (t2 :: r)).head?, c = c2 := by
      intro h c hc; rw [h, List.nil_append, hY, he2] at hc; simp at hc; exact hc.symm
    have hsep : Sep t1 (S' ++ renderAux (some t1) (t2 :: r)) := by
      rcases hS' with h | h
      · have hn : needSpace t1 t2 = false := by
          have : sp p t1 t2 = false := by
            by_contra hsp; simp only [S', Bool.not_eq_false] at h hsp; simp [hsp] at h
          simp only [sp, Bool.or_eq_false_iff] at this; exact this.1
        refine ⟨fun c hc => ?_, fun _ => ?_, fun _ => ?_, fun c hc => ?_⟩
        · rw [hnosp h c hc]; exact needSpace_false hn c2 (by rw [he2]; rfl)
        · rw [h, List.nil_append]; exact hsci
        · rw [h, List.nil_append, hY, he2]; simp [Esm.Units.thinSep, List.dropPrefix?, hc2sp]
        · rw [hnosp h c hc]; exact hc2.2
      · refine ⟨fun c hc => ?_, fun _ => (hglue h).1, fun hu => (hglue h).2 (hun hu), fun c hc => ?_⟩
        · rw [h] at hc; simp at hc; subst hc; exact merges_space t1
        · rw [h] at hc; simp at hc; subst hc; decide
    -- the first token of the rest
    have hc' : ∀ t r', t2 :: r = t :: r' → HC t S' (tokChars t1).getLast? := by
      intro t r' e
      simp only [List.cons.injEq] at e; obtain ⟨rfl, rfl⟩ := e
      obtain ⟨hne1, -⟩ := tok_headL t1 ht1
      obtain ⟨d, hd⟩ : ∃ d, (tokChars t1).getLast? = some d := by
        cases h : (tokChars t1).getLast? with
        | none => simp at h; exact absurd h hne1
        | some d => exact ⟨d, rfl⟩
      refine ⟨fun e => ?_, fun e => ?_⟩
      · subst e
        have hce := hlp rfl
        refine ⟨?_, d, hd, ?_⟩
        · have : sp p t1 (.kw .lp) = false := by simp [sp, needSpace]
          simp only [S', this]; rfl
        · unfold callEnd at hce; rw [hd] at hce; simpa [callChar] using hce
      · subst e
        by_cases hsp : sp p t1 (.kw .lpg) = true
        · left; simp only [S', hsp]; rfl
        · right; right
          refine ⟨d, hd, ?_⟩
          have hn : needSpace t1 (.kw .lpg) = false := by
            simp only [sp, Bool.or_eq_true, not_or] at hsp; simpa using hsp.1
          simp only [needSpace, callEnd, hd] at hn
          simpa [callChar] using hn
    have hrend : renderAux p (t1 :: t2 :: r) = tokChars t1 ++ (S' ++ renderAux (some t1) (t2 :: r)) := by
      simp only [renderAux, S', List.append_assoc]
    rw [hrend, step g prev S hS t1 ht1 (hc t1 _ rfl) _ hsep]
    have ih := lexAux_render (t2 :: r) (fun t htm => hok t (by simp [htm])) hadj' (some t1)
      (tokChars t1).getLast? S' hS' hc' g (by simp at hf ⊢; omega)
    rw [ih]; rfl

theorem length_renderAux : ∀ (ts : List Tok), (∀ t ∈ ts, tokOK t ∨ t = .kw .times) → ∀ p,
    ts.length ≤ (renderAux p ts).length
  | [], _, _ => by simp
  | [t], hok, p => by
    obtain ⟨hne, -⟩ := tok_headL t (hok t (by simp))
    obtain ⟨c, r, he⟩ := List.exists_cons_of_ne_nil hne
    simp [renderAux, he]
  | t1 :: t2 :: r, hok, p => by
    obtain ⟨hne, -⟩ := tok_headL t1 (hok t1 (by simp))
    obtain ⟨c, r1, he⟩ := List.exists_cons_of_ne_nil hne
    have := length_renderAux (t2 :: r) (fun t ht => hok t (by simp [ht])) (some t1)
    simp only [renderAux, List.length_append, he, List.length_cons] at this ⊢
    omega

/-- The Typst lexer lemma: a list of Typst tokens (and `times` before a bracket) whose
call parentheses each follow a name-like token, and whose unit blocks are not adjacent,
reads back from its rendering. -/
theorem lex_render (ts : List Tok) (h : ∀ t ∈ ts, tokOK t ∨ t = .kw .times) (ha : Adj ts)
    (hfirst : ∀ r, ts ≠ .kw .lp :: r) : lex (render ts) = some ts := by
  unfold lex render
  have := lexAux_render ts h ha none none [] (Or.inl rfl)
    (fun t r e => ⟨fun hl => absurd (by rw [e, hl]) (hfirst r), fun _ => Or.inr (Or.inl rfl)⟩)
    ((renderAux none ts).length + 1) (by have := length_renderAux ts h none; omega)
  simpa using this

end Esm.Document.Math.Typst
