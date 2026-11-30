import Esm.Document.Source.Reaction
import Esm.Document.Source.Equation

/-!
# The Typst container

An ESM document in Typst is markup plus the functions of an `esm` Typst package:

```
#import "@preview/esm:0.1.0": *
#show: esm-document.with(esm: "2.4.0", name: "Decay")

#description[First-order radioactive decay.]

#model("Decay")

#var($N$, default: 100, units: "mol")

$ (dif N)/(dif t) = -lambda N $
```

The constructs (`Esm.Document.Source.RItem`), and where they may appear:

* the header: the `#import` line, then `#show: esm-document.with(…)` with the
  front-matter entries as named arguments (values in the Typst value syntax,
  `Esm.Document.TypstDict`);
* at the start of a line: `#description[…]` (the text verbatim, as Typst markup, when
  that is safe to typeset, `verbOK`) or `#description("…")` (the text as a Typst string),
  `#esm-block("key", value)` (a path block), `#model("Name")`
  or `#reaction-system("Name")`, and a display equation `$ … $` (optionally followed by
  a label `<eq-x>`, which is discarded);
* at the start of a line: a reaction, `#ce[…] <id>` on one line, in typsium
  (`Esm.Document.Source.Reaction`) with the rate as Typst math over the arrow,
  `->[$k$]`, and the reaction's `id` as the label; a reaction with other fields is
  wrapped as `#reaction(key: value, …)[#ce[…]] <id>`;
* at the start of a line: `#initialization[$ … $]` or `#constraints[$ … $]`, an
  initialization equation or a constraint;
* at the start of a line: `#subsystem("Name", ref: "…", …)`, a subsystem included by
  reference;
* at the start of a line: a template, `$ op("f")(a, b) := body $` (wrapped as
  `#operator(key: value, …)[$ … $]` with other fields; the old spelling `#template(` is
  still read), or a rule,
  `#rule("r", $lhs$, $rhs$, key: value, …)`;
* at the start of a line: `#plot(key: value, …)`, an analysis with exactly one plot: the
  analysis's fields, the plot as the argument `plot`;
* anywhere: a declaration `#var($N$, …)`, `#param(…)` or `#species(…)`, the name in
  Typst math and the attributes as named arguments.

Everything else is prose, which the parser skips, so the parse depends only on the
sequence of constructs (`lex_render`). Prose may not contain a declaration opener
(`#var(`, `#param(`, `#species(`), nor start a line with a block opener; in particular
a line starting with `$ ` is always a model equation, so outside a model it rejects the
file. Conversely a model equation must start its line: display math `$ … $` after other
text on a line is prose (Typst typesets it, but it is not part of the model). Raw text
(`` `…` ``) is not skipped whole: a declaration opener inside it is still read.

The reader first drops a leading byte-order mark and, when the first line ends in CRLF,
reads every CRLF as LF (`decodeText`).
-/

namespace Esm.Document.Source.Typ

open Esm.Document Esm.Document.Math Esm.Document.Source Esm.Document.Strings

/-! ## Spellings -/

def oDesc : List Char := "#description".toList
def oBlock : List Char := "#esm-block(".toList
def oModel : List Char := "#model(".toList
def oRs : List Char := "#reaction-system(".toList
def oEq : List Char := "$ ".toList
def oVar : List Char := "#var(".toList
def oParam : List Char := "#param(".toList
def oSpecies : List Char := "#species(".toList
def oCe : List Char := "#ce[".toList
def oRxn : List Char := "#reaction(".toList
def oInit : List Char := "#initialization[".toList
def oCons : List Char := "#constraints[".toList
def oPlot : List Char := "#plot(".toList
def oSub : List Char := "#subsystem(".toList
def oTmpl : List Char := "#operator(".toList
/-- The spelling of `oTmpl` before esm 2.4.0 renamed expression templates to defined
operators (decided 2026-11-29): still read, never printed. -/
def oTmplOld : List Char := "#template(".toList
def oRule : List Char := "#rule(".toList

theorem oCe_l : oCe = ['#', 'c', 'e', '['] := rfl
theorem oRxn_l : oRxn = ['#', 'r', 'e', 'a', 'c', 't', 'i', 'o', 'n', '('] := rfl
theorem oInit_l : oInit = ['#', 'i', 'n', 'i', 't', 'i', 'a', 'l', 'i', 'z', 'a', 't', 'i', 'o', 'n', '['] := rfl
theorem oCons_l : oCons = ['#', 'c', 'o', 'n', 's', 't', 'r', 'a', 'i', 'n', 't', 's', '['] := rfl
theorem oPlot_l : oPlot = ['#', 'p', 'l', 'o', 't', '('] := rfl
theorem oSub_l : oSub = ['#', 's', 'u', 'b', 's', 'y', 's', 't', 'e', 'm', '('] := rfl
theorem oTmpl_l : oTmpl = ['#', 'o', 'p', 'e', 'r', 'a', 't', 'o', 'r', '('] := rfl
theorem oTmplOld_l : oTmplOld = ['#', 't', 'e', 'm', 'p', 'l', 'a', 't', 'e', '('] := rfl
theorem oRule_l : oRule = ['#', 'r', 'u', 'l', 'e', '('] := rfl

/-- The opener of the equation container of a role. -/
def oRole : Role → List Char
  | .init => oInit
  | .cons => oCons
  | .eqn => oEq
/-- The header's first line and the start of its second. -/
def header : List Char := "#import \"@preview/esm:0.1.0\": *\n#show: esm-document.with(".toList

/-! ## Description text

A description is written verbatim, as Typst markup in a content block
(`#description[…]`), when that markup is safe to typeset (`verbOK`); otherwise it is a
Typst string, `#description("…")`, which typesets as plain text. So a description
written for Typst (backticks for code, a `-` list) keeps its markup, and one written as
plain text with `a * b` or `$5` in it still compiles. "Safe" is a syntactic test that
every description of the corpus it holds for compiles (decided 2026-11-25): none of
`#`, `$`, `@`, `\`, `<`, `*`, `~`, none of `//`, `/*` (a comment) or `--`, `-?`, `...`
(shorthands that typeset differently from the text), every `_` between two ASCII
letters or digits, balanced brackets outside backtick raw spans and none inside one,
and every raw span closed.

The reader reads a content block as Typst does: inside a backtick raw span every
character is literal; outside one a backslash escapes the character after it
(`\u{…}` is a code point) and brackets nest. So an earlier document, which wrote every
description with its markup characters escaped (`First\-order`), reads as it did. -/

/-- An ASCII letter or digit. -/
def alnumA (c : Char) : Bool := c.isAlphanum && c.toNat < 128

/-- No `//` or `/*` (a Typst comment), and none of the shorthands `--`, `-?` and `...`. -/
def noSeq : List Char → Bool
  | '/' :: '/' :: _ => false
  | '/' :: '*' :: _ => false
  | '-' :: '-' :: _ => false
  | '-' :: '?' :: _ => false
  | '.' :: '.' :: '.' :: _ => false
  | _ :: r => noSeq r
  | [] => true

/-- Every `_` between two ASCII letters or digits (`p`: the character before). -/
def usOK : Option Char → List Char → Bool
  | _, [] => true
  | p, '_' :: r => p.any alnumA && r.head?.any alnumA && usOK (some '_') r
  | _, c :: r => usOK (some c) r

/-- The brackets balance outside backtick raw spans, from depth `d` (`raw`: inside a raw
span, which every backtick opens or closes); no bracket is inside a raw span, and the
last raw span closes. -/
def bal : Nat → Bool → List Char → Bool
  | d, raw, [] => d == 0 && !raw
  | d, raw, '`' :: r => bal d (!raw) r
  | _, true, '[' :: _ => false
  | _, true, ']' :: _ => false
  | d, true, _ :: r => bal d true r
  | 0, false, ']' :: _ => false
  | d + 1, false, ']' :: r => bal d false r
  | d, false, '[' :: r => bal (d + 1) false r
  | d, false, _ :: r => bal d false r

/-- Whether a description is written verbatim (above). -/
def verbOK (s : List Char) : Bool :=
  s.all (fun c => !(['#', '$', '@', '\\', '<', '*', '~'].contains c)) && noSeq s &&
    usOK none s && bal 0 false s

mutual
/-- The text of a content block from depth `d` (`raw`: inside a backtick raw span) up to
the `]` that closes it: a raw span's characters as they are, and outside one each
backslash escape read as the character it escapes. -/
def readVerb : Nat → Bool → List Char → Option (List Char × List Char)
  | _, _, [] => none
  | d, raw, '`' :: r => (readVerb d (!raw) r).map (fun p => ('`' :: p.1, p.2))
  | d, true, c :: r => (readVerb d true r).map (fun p => (c :: p.1, p.2))
  | 0, false, ']' :: r => some ([], r)
  | d + 1, false, ']' :: r => (readVerb d false r).map (fun p => (']' :: p.1, p.2))
  | d, false, '[' :: r => (readVerb (d + 1) false r).map (fun p => ('[' :: p.1, p.2))
  | d, false, '\\' :: 'u' :: '{' :: r => readUni d none r
  | d, false, '\\' :: c :: r => (readVerb d false r).map (fun p => (c :: p.1, p.2))
  | _, false, ['\\'] => none
  | d, false, c :: r => (readVerb d false r).map (fun p => (c :: p.1, p.2))

/-- A content block after `\u{` (`n`: the value of the hex digits so far): one or more
hex digits, then `}`, a Unicode scalar value. -/
def readUni : Nat → Option Nat → List Char → Option (List Char × List Char)
  | _, _, [] => none
  | d, some n, '}' :: r =>
    if n.isValidChar then (readVerb d false r).map (fun p => (Char.ofNat n :: p.1, p.2))
    else none
  | d, n, c :: r => (hexVal c).bind (fun v => readUni d (some (16 * n.getD 0 + v)) r)
end

theorem readVerb_bal (r : List Char) : ∀ (s : List Char) (d : Nat) (raw : Bool),
    s.all (· != '\\') = true → bal d raw s = true → readVerb d raw (s ++ ']' :: r) = some (s, r)
  | [], d, raw, _, hb => by
    simp only [bal, Bool.and_eq_true, beq_iff_eq, Bool.not_eq_true'] at hb
    obtain ⟨rfl, rfl⟩ := hb; simp [readVerb]
  | c :: s, d, raw, hs, hb => by
    simp only [List.all_cons, Bool.and_eq_true, bne_iff_ne, ne_eq] at hs
    have hs' : s.all (· != '\\') = true := by simpa using hs.2
    by_cases h0 : c = '`'
    · subst h0
      simp only [bal] at hb
      simp [readVerb, readVerb_bal r s d (!raw) hs' hb]
    cases raw with
    | true =>
      have h1 : c ≠ ']' := by rintro rfl; simp [bal] at hb
      have h2 : c ≠ '[' := by rintro rfl; simp [bal] at hb
      have hb' : bal d true s = true := by rw [bal] at hb <;> simp_all
      have ih := readVerb_bal r s d true hs' hb'
      rw [List.cons_append, readVerb] <;> simp_all
    | false =>
      by_cases h1 : c = ']'
      · subst h1
        cases d with
        | zero => simp [bal] at hb
        | succ d =>
          simp only [bal] at hb
          simp [readVerb, readVerb_bal r s d false hs' hb]
      · by_cases h2 : c = '['
        · subst h2
          simp only [bal] at hb
          simp [readVerb, readVerb_bal r s (d + 1) false hs' hb]
        · have hb' : bal d false s = true := by
            cases d <;> (rw [bal] at hb <;> simp_all)
          have ih := readVerb_bal r s d false hs' hb'
          rw [List.cons_append, readVerb] <;> simp_all

/-! ## Named arguments -/

/-- `key: value`. -/
def argT (a : String × Json) : List Char := a.1.toList ++ ':' :: ' ' :: TypstDict.encode a.2

/-- One named argument at its key. -/
def pArg (F : Nat) (s : List Char) : Option ((String × Json) × List Char) :=
  if isIdent (readIdent s).1 && !TypstDict.reserved (String.ofList (readIdent s).1) then
    match (readIdent s).2 with
    | ':' :: ' ' :: u => (TypstDict.pVal F u).map (fun p => ((String.ofList (readIdent s).1, p.1), p.2))
    | _ => none
  else none

/-- `, key: value` repeated, up to `)`. -/
def pArgsMore (F : Nat) : Nat → List Char → Option (List (String × Json) × List Char)
  | 0, _ => none
  | _ + 1, ')' :: r => some ([], r)
  | f + 1, ',' :: ' ' :: r => (pArg F r).bind (fun p => (pArgsMore F f p.2).map (fun q => (p.1 :: q.1, q.2)))
  | _ + 1, _ => none

/-- Arguments directly after `(`. -/
def pArgsFirst (F f : Nat) : List Char → Option (List (String × Json) × List Char)
  | ')' :: r => some ([], r)
  | s => (pArg F s).bind (fun p => (pArgsMore F f p.2).map (fun q => (p.1 :: q.1, q.2)))

/-- Arguments after a first positional one: each `, key: value`. -/
def argsMoreT (as : List (String × Json)) : List Char := as.flatMap (fun a => ',' :: ' ' :: argT a)

/-- Arguments directly after `(`. -/
def argsFirstT : List (String × Json) → List Char
  | [] => []
  | a :: as => argT a ++ argsMoreT as

/-- A named argument Typst can carry: an identifier key that is not a keyword. -/
def argOK (a : String × Json) : Bool := bareKey TypstDict.reserved a.1 && jwf a.2

/-! ## Constructs -/

def nameTyp (n : String) : List Char := (printTypst {} (.str n)).toList

def dkw : DKind → List Char
  | .var => oVar
  | .param => oParam
  | .species => oSpecies
  | .sub => oSub

/-- `#var($N$, default: 100)`. -/
def declT (d : Decl) : List Char := dkw d.kind ++ '$' :: nameTyp d.name ++ '$' :: argsMoreT d.attrs ++ [')']

/-- The rest of a construct's line must be blank. -/
def lineEnd (t : List Char) : Option (List Char) :=
  if (splitLine t).1.all (· == ' ') then some (splitLine t).2 else none

/-! ## Reactions -/

/-- The math surface of reaction sides: Typst math under the empty symbol table. -/
def typR : RSurf := ⟨parseTypst {}, fun j => (printTypst {} j).toList, "emptyset".toList⟩

def arrowL : List Char := " ->[$".toList
def arrowR : List Char := "] ".toList

/-- The chemistry of a reaction: the sides and the rate over the arrow. -/
def coreT (x : Rxn String) : List Char :=
  sideTxt typR x.subs ++ arrowL ++ x.rate.toList ++ '$' :: arrowR ++ sideTxt typR x.prods

/-- A reaction line: `#ce[…] <id>`, or `#reaction(…)[#ce[…]] <id>` with its other
fields. -/
def rxnT (x : Rxn String) : List Char :=
  match x.attrs with
  | [] => oCe ++ coreT x ++ ']' :: ' ' :: '<' :: x.id.toList ++ ['>', '\n']
  | as => oRxn ++ argsFirstT as ++ ")[#ce[".toList ++ coreT x ++ ']' :: ']' :: ' ' :: '<' ::
      x.id.toList ++ ['>', '\n']

/-- The chemistry of a reaction: subs, rate, prods, and the text after the products. -/
def coreAt (F : Nat) (u : List Char) :
    Option (Option (List Term) × List Char × Option (List Term) × List Char) :=
  match pSide typR F u with
  | some (subs, u1) =>
    match after arrowL u1 with
    | some u2 =>
      match pPiece u2 with
      | some (rate, u2') =>
        match after arrowR u2' with
        | some u3 =>
          match pSide typR F u3 with
          | some (prods, u4) => some (subs, rate, prods, u4)
          | none => none
        | none => none
      | none => none
    | none => none
  | none => none

/-- The label `<id>` and the end of the line. -/
def labelAt (u : List Char) : Option (String × List Char) :=
  match u with
  | '<' :: v =>
    match v.drop (v.takeWhile idChar).length with
    | '>' :: w =>
      if (v.takeWhile idChar).isEmpty then none
      else (lineEnd w).map (fun r => (String.ofList (v.takeWhile idChar), r))
    | _ => none
  | _ => none

/-- A reaction after `#ce[`. -/
def ceAt (F : Nat) (u : List Char) : Option (RItem × List Char) :=
  match coreAt F u with
  | some (subs, rate, prods, u4) =>
    match after "] ".toList u4 with
    | some u5 => (labelAt u5).map (fun p => (.rxn ⟨p.1, subs, prods, String.ofList rate, []⟩, p.2))
    | none => none
  | none => none

/-- A reaction after `#reaction(`. -/
def rxnAtT (F : Nat) (u : List Char) : Option (RItem × List Char) :=
  match pArgsFirst F F u with
  | some (as, u1) =>
    match after "[#ce[".toList u1 with
    | some u2 =>
      match coreAt F u2 with
      | some (subs, rate, prods, u4) =>
        match after "]] ".toList u4 with
        | some u5 => (labelAt u5).map (fun p => (.rxn ⟨p.1, subs, prods, String.ofList rate, as⟩, p.2))
        | none => none
      | none => none
    | none => none
  | none => none

/-! ## Templates and rules

A template is a display whose math starts with its header, `$ op("f")(a, b) := body $`;
with other fields it is wrapped, `#operator(key: value, …)[$ op("f")(a, b) := body $]`
(the old spelling `#template(…)[…]` reads the same, and is never printed). A
rule is `#rule("r", $lhs$, $rhs$, key: value, …)`. The header (the name, the parameters
as names under the empty symbol table) is read here, by the lexer; only the body and
the left-hand side are math. -/

def tmOp : List Char := "op(".toList
def tmPar : List Char := ")(".toList
def tmDefT : List Char := ") := ".toList
def sepD : List Char := ", $".toList

def paramsT : List String → List Char
  | [] => []
  | p :: ps => nameTyp p ++ ps.flatMap (fun q => ',' :: ' ' :: nameTyp q)

/-- What follows a template's parameters: `) := ` and the body, or `)` and a body in the
defining form, which starts with its output subscript (`_s := …`, `Math.printTypstBody`). -/
def tmTailT (b : List Char) : List Char :=
  match b with
  | '_' :: _ => ')' :: b
  | _ => tmDefT ++ b

/-- The length of a defining form's output subscript after its `_`: up to the first space
outside parentheses and string literals (`s`, `(s, t)`, `italic("ab")`). `d` is the
parenthesis depth, `q` whether inside a string. -/
def subLenT : Nat → Bool → List Char → Nat
  | _, _, [] => 0
  | d, true, c :: r =>
    if c == '\\' then
      match r with
      | _ :: r' => 2 + subLenT d true r'
      | [] => 1
    else 1 + subLenT d (c != '"') r
  | d, false, c :: r =>
    if c == '"' then 1 + subLenT d true r
    else if c == '(' then 1 + subLenT (d + 1) false r
    else if c == ')' then 1 + subLenT (d - 1) false r
    else if c == ' ' && d == 0 then 0
    else 1 + subLenT d false r

/-- The end of a template's parameters: `) := `, or `)` before a defining form's head
`_<subscript> := ` (`_s := …`, `_(s, t) := …`): an output subscript, then the defining
` := `. Any other `)_` is not a template's head, so a display such as
`op("f")(x)_s = y` stays an equation. -/
def defEndT (s : List Char) : Option (List Char) :=
  match after tmDefT s with
  | some r => some r
  | none =>
    match s with
    | ')' :: '_' :: r =>
      if subLenT 0 false r != 0 && pre tmDefT.tail (r.drop (subLenT 0 false r)) then
        some ('_' :: r)
      else none
    | _ => none

/-- The math text of a template display (one line). -/
def tmRawT (t : Tm String) : List Char :=
  tmOp ++ quote true t.name ++ tmPar ++ paramsT t.params ++ tmTailT t.body.toList

/-- The length of a parameter name's Typst math: up to the first `,` or `)` outside
parentheses and string literals, since a name prints with both (`italic("Ea")`,
`A_(upright("pre"))`). `d` is the parenthesis depth, `q` whether inside a string. -/
def nameLenT : Nat → Bool → List Char → Nat
  | _, _, [] => 0
  | d, true, c :: r =>
    if c == '\\' then
      match r with
      | _ :: r' => 2 + nameLenT d true r'
      | [] => 1
    else 1 + nameLenT d (c != '"') r
  | d, false, c :: r =>
    if c == '"' then 1 + nameLenT d true r
    else if c == '(' then 1 + nameLenT (d + 1) false r
    else if c == ')' then
      match d with
      | 0 => 0
      | d' + 1 => 1 + nameLenT d' false r
    else if c == ',' && d == 0 then 0
    else 1 + nameLenT d false r

/-- A parameter name in a template header, read as Typst math. -/
def pNameT (s : List Char) : Option (String × List Char) :=
  match parseTypst {} (String.ofList (s.take (nameLenT 0 false s))) with
  | some (.str n) => some (n, s.drop (nameLenT 0 false s))
  | _ => none

def pParamsT : Nat → List Char → Option (List String × List Char)
  | 0, _ => none
  | f + 1, s =>
    match defEndT s with
    | some r => some ([], r)
    | none =>
      match pNameT s with
      | some (n, r) =>
        match defEndT r with
        | some r' => some ([n], r')
        | none =>
          match r with
          | ',' :: ' ' :: r' => (pParamsT f r').map (fun q => (n :: q.1, q.2))
          | _ => none
      | none => none

/-- Read the math text of a display as a template: its name, parameters and body text. -/
def tmLexT (raw : List Char) : Option (String × List String × List Char) :=
  match after tmOp raw with
  | some u =>
    match parseQuoted true u with
    | some (n, u1) =>
      match after tmPar u1 with
      | some u2 => (pParamsT (u2.length + 1) u2).map (fun p => (n, p.1, p.2))
      | none => none
    | none => none
  | none => none

/-- A description after `#description`: verbatim in a content block when `verbOK`,
else a Typst string in parentheses. -/
def descBody (s : String) : List Char :=
  if verbOK s.toList then '[' :: (s.toList ++ [']', '\n'])
  else '(' :: (quote true s ++ [')', '\n'])

/-- The text of a construct. -/
def itemT : RItem → List Char
  | .desc s => oDesc ++ descBody s
  | .block k v => oBlock ++ quote true k ++ ',' :: ' ' :: TypstDict.encode v ++ [')', '\n']
  | .comp .model n => oModel ++ quote true n ++ [')', '\n']
  | .comp .rs n => oRs ++ quote true n ++ [')', '\n']
  | .decl d => if d.kind = .sub then oSub ++ quote true d.name ++ argsMoreT d.attrs ++ [')', '\n']
    else declT d
  | .eqn raw => oEq ++ raw.toList ++ [' ', '$', '\n']
  | .eqx r raw => oRole r ++ oEq ++ raw.toList ++ [' ', '$', ']', '\n']
  | .rxn x => rxnT x
  | .plot a => oPlot ++ argsFirstT a ++ [')', '\n']
  | .tm t =>
    match t.lhs with
    | some l => oRule ++ quote true t.name ++ sepD ++ l.toList ++ '$' :: sepD ++ t.body.toList ++ '$' ::
        argsMoreT t.attrs ++ [')', '\n']
    | none =>
      match t.attrs with
      | [] => oEq ++ tmRawT t ++ [' ', '$', '\n']
      | as => oTmpl ++ argsFirstT as ++ ')' :: '[' :: oEq ++ tmRawT t ++ [' ', '$', ']', '\n']

/-- A display equation with a label after it (` <eq-x>`). -/
def eqnLabeled (raw : String) (label : List Char) : List Char :=
  oEq ++ raw.toList ++ ' ' :: '$' :: label ++ ['\n']

/-- A label after a display equation: nothing, or `<id>`, with spaces around. -/
def labelOK (sl : List Char) : Bool :=
  match sl.dropWhile (· == ' ') with
  | [] => true
  | '<' :: r => r.getLast? == some '>' && !(r.dropLast.contains '>') && !(r.dropLast.contains '<')
  | _ => false

/-! ## The lexer -/

/-- A description opener, `#description[` or `#description(` (a line such as
`#description-note[…]` is prose). -/
def descOpen (s : List Char) : Bool := pre (oDesc ++ ['[']) s || pre (oDesc ++ ['(']) s

def blockOpen (s : List Char) : Bool :=
  descOpen s || pre oBlock s || pre oModel s || pre oRs s || pre oEq s || pre oCe s || pre oRxn s ||
    pre oInit s || pre oCons s || pre oPlot s || pre oSub s || pre oTmpl s || pre oTmplOld s || pre oRule s

def declOpen (s : List Char) : Bool := pre oVar s || pre oParam s || pre oSpecies s


/-- A description after `#description`: a content block, or a string in parentheses. -/
def descAt : List Char → Option (RItem × List Char)
  | '[' :: u => (readVerb 0 false u).bind (fun p => (lineEnd p.2).map (fun r => (.desc (String.ofList p.1), r)))
  | '(' :: u =>
    match parseQuoted true u with
    | some (s, ')' :: r) => (lineEnd r).map (fun r' => (.desc s, r'))
    | _ => none
  | _ => none

def blockAtT (F : Nat) (u : List Char) : Option (RItem × List Char) :=
  match parseQuoted true u with
  | some (k, ',' :: ' ' :: w) =>
    match TypstDict.pVal F w with
    | some (v, ')' :: r) => (lineEnd r).map (fun r' => (.block k v, r'))
    | _ => none
  | _ => none

def compAt (K : Kind) (u : List Char) : Option (RItem × List Char) :=
  match parseQuoted true u with
  | some (n, ')' :: r) => (lineEnd r).map (fun r' => (.comp K n, r'))
  | _ => none

/-- A display's construct from its math text: a template when it reads as one, else an
equation. -/
def dispItem (raw : List Char) : RItem :=
  match tmLexT raw with
  | some (n, ps, b) => .tm ⟨n, ps, none, String.ofList b, []⟩
  | none => .eqn (String.ofList raw)

def eqAt (u : List Char) : Option (RItem × List Char) :=
  match u.drop (u.takeWhile (· != '$')).length with
  | '$' :: r =>
    if (u.takeWhile (· != '$')).getLast? == some ' ' && labelOK (splitLine r).1 then
      some (dispItem (u.takeWhile (· != '$')).dropLast, (splitLine r).2)
    else none
  | _ => none

/-- A template with other fields, after `#operator(` (or the old `#template(`). -/
def tmplAtT (F : Nat) (u : List Char) : Option (RItem × List Char) :=
  match pArgsFirst F F u with
  | some (as, u1) =>
    match after ['[', '$', ' '] u1 with
    | some u2 =>
      match pPiece u2 with
      | some (body, ']' :: r) =>
        if body.getLast? == some ' ' then
          match tmLexT body.dropLast with
          | some (n, ps, b) => (lineEnd r).map (fun r' => (.tm ⟨n, ps, none, String.ofList b, as⟩, r'))
          | none => none
        else none
      | _ => none
    | none => none
  | none => none

/-- A rule, after `#rule(`. -/
def ruleAtT (F : Nat) (u : List Char) : Option (RItem × List Char) :=
  match parseQuoted true u with
  | some (n, r) =>
    match after sepD r with
    | some r1 =>
      match pPiece r1 with
      | some (l, r2) =>
        match after sepD r2 with
        | some r3 =>
          match pPiece r3 with
          | some (b, r4) =>
            match pArgsMore F F r4 with
            | some (as, r5) =>
              (lineEnd r5).map (fun r6 => (.tm ⟨n, [], some (String.ofList l), String.ofList b, as⟩, r6))
            | none => none
          | none => none
        | none => none
      | none => none
    | none => none
  | none => none

/-- An equation in a container after its opener: `$ … $]`. -/
def eqxAt (ro : Role) (u : List Char) : Option (RItem × List Char) :=
  match after oEq u with
  | some v =>
    match pPiece v with
    | some (body, ']' :: r) =>
      if body.getLast? == some ' ' then (lineEnd r).map (fun r' => (.eqx ro (String.ofList body.dropLast), r'))
      else none
    | _ => none
  | none => none

/-- A subsystem directive after `#subsystem(`. -/
def subAtT (F : Nat) (u : List Char) : Option (RItem × List Char) :=
  match parseQuoted true u with
  | some (n, r) =>
    match pArgsMore F F r with
    | some (a, r') => (lineEnd r').map (fun r'' => (.decl ⟨.sub, n, a⟩, r''))
    | none => none
  | none => none

/-- A plot directive after `#plot(`. -/
def plotAtT (F : Nat) (u : List Char) : Option (RItem × List Char) :=
  match pArgsFirst F F u with
  | some (a, r) => (lineEnd r).map (fun r' => (.plot a, r'))
  | none => none

def blockAt (F : Nat) (s : List Char) : Option (RItem × List Char) :=
  if pre oDesc s then descAt (s.drop oDesc.length)
  else if pre oBlock s then blockAtT F (s.drop oBlock.length)
  else if pre oModel s then compAt .model (s.drop oModel.length)
  else if pre oRs s then compAt .rs (s.drop oRs.length)
  else if pre oCe s then ceAt F (s.drop oCe.length)
  else if pre oRxn s then rxnAtT F (s.drop oRxn.length)
  else if pre oInit s then eqxAt .init (s.drop oInit.length)
  else if pre oCons s then eqxAt .cons (s.drop oCons.length)
  else if pre oPlot s then plotAtT F (s.drop oPlot.length)
  else if pre oSub s then subAtT F (s.drop oSub.length)
  else if pre oTmpl s then tmplAtT F (s.drop oTmpl.length)
  else if pre oTmplOld s then tmplAtT F (s.drop oTmplOld.length)
  else if pre oRule s then ruleAtT F (s.drop oRule.length)
  else eqAt (s.drop oEq.length)

def declBody (F f : Nat) (k : DKind) : List Char → Option (RItem × List Char)
  | '$' :: t =>
    match t.drop (t.takeWhile (· != '$')).length with
    | '$' :: u =>
      match parseTypst {} (String.ofList (t.takeWhile (· != '$'))) with
      | some (.str n) => (pArgsMore F f u).map (fun p => (.decl ⟨k, n, p.1⟩, p.2))
      | _ => none
    | _ => none
  | _ => none

def declAt (F f : Nat) (s : List Char) : Option (RItem × List Char) :=
  if pre oVar s then declBody F f .var (s.drop oVar.length)
  else if pre oParam s then declBody F f .param (s.drop oParam.length)
  else declBody F f .species (s.drop oSpecies.length)

/-- **The Typst lexer**: the constructs of a text, skipping prose one character at a
time. -/
def lex : Nat → Bool → List Char → Option (List RItem)
  | 0, _, _ => none
  | _ + 1, _, [] => some []
  | f + 1, bol, c :: r =>
    if bol && blockOpen (c :: r) then
      (blockAt (3 * f + 3) (c :: r)).bind (fun p => (lex f true p.2).map (p.1 :: ·))
    else if declOpen (c :: r) then
      (declAt (3 * f + 3) f (c :: r)).bind (fun p => (lex f false p.2).map (p.1 :: ·))
    else lex f (c == '\n') r

/-! ## Reading back the pieces -/

theorem numStop_of {rest : List Char} (h : rest.head? = some ',' ∨ rest.head? = some ')') :
    Number.NumStop rest := by
  intro c hc
  rcases h with h | h <;> rw [h] at hc <;> cases hc <;> decide

theorem pArg_argT (F : Nat) (a : String × Json) (ha : argOK a = true) (rest : List Char)
    (hr : rest.head? = some ',' ∨ rest.head? = some ')') (hF : 3 * a.2.size ≤ F) :
    pArg F (argT a ++ rest) = some (a, rest) := by
  obtain ⟨k, v⟩ := a
  simp only [argOK, bareKey, Bool.and_eq_true, Bool.not_eq_true'] at ha
  obtain ⟨⟨hk, hres⟩, hw⟩ := ha
  have hrd : readIdent (argT (k, v) ++ rest) = (k.toList, ':' :: ' ' :: (TypstDict.encode v ++ rest)) := by
    simp only [argT, List.append_assoc, List.cons_append]
    exact readIdent_append _ _ (isIdent_all hk) (by simp [isIdentChar])
  unfold pArg
  rw [hrd]
  simp only [String.ofList_toList, hk, hres, Bool.not_false, Bool.and_self, ite_true]
  rw [TypstDict.encode, TypstDict.pVal_enc 0 v F rest (Json.WF.wfm (jwf_sound v hw)) (numStop_of hr) hF]
  rfl

/-- The fuel the value reader needs, bounded by the text. -/
theorem size_le_argT (a : String × Json) : a.2.size ≤ (argT a).length := by
  have := TypstDict.size_le 0 a.2
  simp [argT, TypstDict.encode]; omega

theorem pArgsMore_argsMoreT (F : Nat) (as : List (String × Json)) (ha : ∀ a ∈ as, argOK a = true)
    (hF : ∀ a ∈ as, 3 * a.2.size ≤ F) (t : List Char) :
    ∀ f, as.length < f → pArgsMore F f (argsMoreT as ++ ')' :: t) = some (as, t) := by
  induction as with
  | nil => intro f hf; obtain ⟨g, rfl⟩ : ∃ g, f = g + 1 := ⟨f - 1, by omega⟩; rfl
  | cons a as ih =>
    intro f hf
    obtain ⟨g, rfl⟩ : ∃ g, f = g + 1 := ⟨f - 1, by omega⟩
    simp only [argsMoreT, List.flatMap_cons, List.cons_append, List.append_assoc, pArgsMore]
    have hr : (argsMoreT as ++ ')' :: t).head? = some ',' ∨ (argsMoreT as ++ ')' :: t).head? = some ')' := by
      cases as <;> simp [argsMoreT]
    rw [show as.flatMap (fun a => ',' :: ' ' :: argT a) = argsMoreT as from rfl,
      pArg_argT F a (ha a List.mem_cons_self) _ hr (hF a List.mem_cons_self)]
    simp only [Option.bind_some]
    rw [ih (fun b hb => ha b (List.mem_cons_of_mem _ hb)) (fun b hb => hF b (List.mem_cons_of_mem _ hb))
      g (by simp at hf; omega)]
    rfl

theorem pArgsFirst_argsFirstT (F : Nat) (as : List (String × Json)) (ha : ∀ a ∈ as, argOK a = true)
    (hF : ∀ a ∈ as, 3 * a.2.size ≤ F) (t : List Char) (f : Nat) (hf : as.length < f) :
    pArgsFirst F f (argsFirstT as ++ ')' :: t) = some (as, t) := by
  cases as with
  | nil => rfl
  | cons a as =>
    have hk : (argT a).head? ≠ some ')' := by
      obtain ⟨k, v⟩ := a
      have := ha (k, v) List.mem_cons_self
      simp only [argOK, bareKey, Bool.and_eq_true] at this
      cases hk : k.toList with
      | nil => rw [hk] at this; simp [isIdent] at this
      | cons c r =>
        rw [hk] at this
        simp only [isIdent, Bool.and_eq_true] at this
        simp only [argT, hk, List.cons_append, List.head?_cons, ne_eq, Option.some.injEq]
        intro e; subst e; simp [isIdentStart] at this
    have hpa : pArgsFirst F f (argsFirstT (a :: as) ++ ')' :: t) =
        (pArg F (argsFirstT (a :: as) ++ ')' :: t)).bind
          (fun p => (pArgsMore F f p.2).map (fun q => (p.1 :: q.1, q.2))) := by
      unfold pArgsFirst
      split
      · rename_i r hr
        exfalso; apply hk
        simp only [argsFirstT, List.append_assoc] at hr
        cases hm : argT a with
        | nil => simp [argT] at hm
        | cons x y => rw [hm] at hr; simp at hr; rw [hr.1]; rfl
      · rfl
    rw [hpa]
    simp only [argsFirstT, List.append_assoc]
    have hr : (argsMoreT as ++ ')' :: t).head? = some ',' ∨ (argsMoreT as ++ ')' :: t).head? = some ')' := by
      cases as <;> simp [argsMoreT]
    rw [pArg_argT F a (ha a List.mem_cons_self) _ hr (hF a List.mem_cons_self)]
    simp only [Option.bind_some]
    rw [pArgsMore_argsMoreT F as (fun b hb => ha b (List.mem_cons_of_mem _ hb))
      (fun b hb => hF b (List.mem_cons_of_mem _ hb)) t f (by simp at hf; omega)]
    rfl

/-- What typsium and the Typst parser read as written inside `#ce[…]`: no `//` or `/*`,
which would open a comment and swallow the rest of the line. -/
def typsiumOK (x : Rxn String) : Bool :=
  let t := sideTxt typR x.subs ++ x.rate.toList ++ sideTxt typR x.prods
  !hasSub ['/', '/'] t && !hasSub ['/', '*'] t

/-- A reaction the Typst syntax can hold: sides the side syntax holds, a rate on one line
without `$`, an id label, named arguments Typst can carry, and nothing typsium misreads. -/
def rxnOK (x : Rxn String) : Bool :=
  sideOK typR x.subs && sideOK typR x.prods && !x.rate.toList.contains '$' &&
    !x.rate.toList.contains '\n' && idOK x.id && x.attrs.all argOK && typsiumOK x

/-- A declaration the Typst syntax can hold. -/
def declOK (d : Decl) : Bool := nameOK d.name && !(nameTyp d.name).contains '$' && d.attrs.all argOK

theorem takeWhile_noDollar (x y : List Char) (hx : x.contains '$' = false) :
    (x ++ '$' :: y).takeWhile (· != '$') = x := by
  induction x with
  | nil => simp
  | cons c x ih =>
    simp only [List.contains_cons, Bool.or_eq_false_iff, beq_eq_false_iff_ne, ne_eq] at hx
    simp [Ne.symm hx.1, ih hx.2]

theorem argsMoreT_len (as : List (String × Json)) : as.length ≤ (argsMoreT as).length := by
  induction as with
  | nil => simp [argsMoreT]
  | cons a as ih => simp [argsMoreT, List.flatMap_cons] at ih ⊢; omega

theorem argsMoreT_size (as : List (String × Json)) : ∀ a ∈ as, a.2.size ≤ (argsMoreT as).length := by
  intro a ha
  induction as with
  | nil => cases ha
  | cons b bs ih =>
    have h1 := size_le_argT b
    simp only [argsMoreT, List.flatMap_cons, List.length_append, List.length_cons] at ih ⊢
    rcases List.mem_cons.mp ha with rfl | h
    · omega
    · have := ih h; omega

theorem declBody_declT (F f : Nat) (d : Decl) (hd : declOK d = true) (t : List Char)
    (hf : d.attrs.length < f) (hF : ∀ a ∈ d.attrs, 3 * a.2.size ≤ F) :
    declBody F f d.kind ('$' :: nameTyp d.name ++ '$' :: argsMoreT d.attrs ++ ')' :: t) =
      some (.decl d, t) := by
  obtain ⟨k, n, as⟩ := d
  simp only [declOK, Bool.and_eq_true, Bool.not_eq_true'] at hd
  obtain ⟨⟨hn, hdol⟩, has⟩ := hd
  simp only at hn hdol has hf hF ⊢
  simp only [List.cons_append, declBody, List.append_assoc]
  simp only [takeWhile_noDollar _ _ hdol, List.drop_left]
  have hp : parseTypst {} (String.ofList (nameTyp n)) = some (.str n) := by
    simp only [nameTyp, String.ofList_toList]
    exact parseTypst_printTypst {} (.str n) (by simpa [isE] using hn)
  rw [hp]
  simp only
  rw [pArgsMore_argsMoreT F as (fun a ha => List.all_eq_true.mp has a ha) hF t f hf]
  rfl

/-! ## Documents, prose and validity -/

/-- A piece of a Typst document: a construct, a labelled equation, or prose. -/
inductive Seg where
  | item (it : RItem)
  | labeled (raw : String) (label : List Char)
  | prose (p : List Char)

def segText : Seg → List Char
  | .item it => itemT it
  | .labeled raw l => eqnLabeled raw l
  | .prose p => p

def render (segs : List Seg) : List Char := segs.flatMap segText

def segItems : List Seg → List RItem
  | [] => []
  | .item it :: r => it :: segItems r
  | .labeled raw _ :: r => .eqn raw :: segItems r
  | .prose _ :: r => segItems r

def isBlock : RItem → Bool
  | .decl d => d.kind == .sub
  | _ => true

/-- What each construct's content must satisfy for its text to read back. -/
def itemOK : RItem → Bool
  | .desc _ => true
  | .block _ v => v.wfmb
  | .comp _ _ => true
  | .decl d => if d.kind = .sub then d.attrs.all argOK else declOK d
  | .eqn raw => !raw.toList.contains '$' && (tmLexT raw.toList).isNone
  | .eqx r raw => r != .eqn && !raw.toList.contains '$'
  | .rxn x => rxnOK x
  | .plot a => a.all argOK
  | .tm t => t.attrs.all argOK &&
    match t.lhs with
    | some l => !l.toList.contains '$' && !t.body.toList.contains '$' && t.params.isEmpty
    | none => !(tmRawT t).contains '$' && tmLexT (tmRawT t) == some (t.name, t.params, t.body.toList)

/-- Prose that the lexer skips. -/
def Inert : Bool → List Char → List Char → Prop
  | _, [], _ => True
  | bol, c :: p, t =>
    (bol && blockOpen (c :: p ++ t)) = false ∧ declOpen (c :: p ++ t) = false ∧ Inert (c == '\n') p t

def Valid : Bool → List Seg → Prop
  | _, [] => True
  | bol, .item it :: rest => itemOK it = true ∧ (isBlock it = true → bol = true) ∧ Valid (isBlock it) rest
  | bol, .labeled raw l :: rest =>
    bol = true ∧ itemOK (.eqn raw) = true ∧ labelOK l = true ∧ '\n' ∉ l ∧ Valid true rest
  | bol, .prose p :: rest => Inert bol p (render rest) ∧ Valid (endBol bol p) rest

/-! ## Lexing, construct by construct -/

theorem lex_prose : ∀ (p t : List Char) (bol : Bool), Inert bol p t →
    ∀ f, p.length + t.length < f → lex f bol (p ++ t) = lex (f - p.length) (endBol bol p) t
  | [], t, bol, _, f, _ => by simp [endBol]
  | c :: p, t, bol, ⟨h1, h2, h3⟩, f, hf => by
    obtain ⟨g, rfl⟩ : ∃ g, f = g + 1 := ⟨f - 1, by simp at hf; omega⟩
    simp only [List.cons_append, lex]
    simp only [List.cons_append] at h1 h2
    rw [h1, h2]
    simp only [Bool.false_eq_true, ite_false]
    rw [lex_prose p t _ h3 g (by simp at hf; omega), endBol_cons]
    congr 1
    simp

theorem lex_block_step (g : Nat) (bol : Bool) (x t : List Char) (it : RItem) (hx : x ≠ [])
    (ho : blockOpen (x ++ t) = true) (hbol : bol = true)
    (hb : blockAt (3 * g + 3) (x ++ t) = some (it, t)) :
    lex (g + 1) bol (x ++ t) = (lex g true t).map (it :: ·) := by
  obtain ⟨c, r, hcr⟩ : ∃ c r, x ++ t = c :: r := by
    cases x with
    | nil => exact absurd rfl hx
    | cons c r => exact ⟨c, r ++ t, rfl⟩
  rw [hcr] at ho hb ⊢
  simp only [lex, hbol, ho, Bool.and_self, ite_true, hb, Option.bind_some]

theorem lex_decl_step (g : Nat) (bol : Bool) (x t : List Char) (it : RItem) (hx : x ≠ [])
    (hb1 : blockOpen (x ++ t) = false) (ho : declOpen (x ++ t) = true)
    (hd : declAt (3 * g + 3) g (x ++ t) = some (it, t)) :
    lex (g + 1) bol (x ++ t) = (lex g false t).map (it :: ·) := by
  obtain ⟨c, r, hcr⟩ : ∃ c r, x ++ t = c :: r := by
    cases x with
    | nil => exact absurd rfl hx
    | cons c r => exact ⟨c, r ++ t, rfl⟩
  rw [hcr] at hb1 hd ho ⊢
  simp only [lex, hb1, Bool.and_false, Bool.false_eq_true, ite_false, ho, ite_true, hd,
    Option.bind_some]

theorem lineEnd_nl (t : List Char) : lineEnd ('\n' :: t) = some t := by simp [lineEnd, splitLine]

theorem pre_desc_block (X : List Char) : pre oDesc (oBlock ++ X) = false := by simp [oDesc, oBlock, pre]
theorem pre_desc_model (X : List Char) : pre oDesc (oModel ++ X) = false := by simp [oDesc, oModel, pre]
theorem pre_block_model (X : List Char) : pre oBlock (oModel ++ X) = false := by simp [oBlock, oModel, pre]
theorem pre_desc_rs (X : List Char) : pre oDesc (oRs ++ X) = false := by simp [oDesc, oRs, pre]
theorem pre_block_rs (X : List Char) : pre oBlock (oRs ++ X) = false := by simp [oBlock, oRs, pre]
theorem pre_model_rs (X : List Char) : pre oModel (oRs ++ X) = false := by simp [oModel, oRs, pre]
theorem pre_desc_eq (X : List Char) : pre oDesc (oEq ++ X) = false := by simp [oDesc, oEq, pre]
theorem pre_block_eq (X : List Char) : pre oBlock (oEq ++ X) = false := by simp [oBlock, oEq, pre]
theorem pre_model_eq (X : List Char) : pre oModel (oEq ++ X) = false := by simp [oModel, oEq, pre]
theorem pre_rs_eq (X : List Char) : pre oRs (oEq ++ X) = false := by simp [oRs, oEq, pre]
theorem pre_new_eq (X : List Char) :
    pre oCe (oEq ++ X) = false ∧ pre oRxn (oEq ++ X) = false ∧ pre oInit (oEq ++ X) = false ∧
      pre oCons (oEq ++ X) = false ∧ pre oPlot (oEq ++ X) = false ∧ pre oSub (oEq ++ X) = false := by
  simp [oCe_l, oRxn_l, oInit_l, oCons_l, oPlot_l, oSub_l, oEq, pre]

theorem pre_tm_eq (X : List Char) : pre oTmpl (oEq ++ X) = false ∧ pre oRule (oEq ++ X) = false := by
  simp [oTmpl_l, oRule_l, oEq, pre]

theorem pre_tmOld_eq (X : List Char) : pre oTmplOld (oEq ++ X) = false := by
  simp [oTmplOld_l, oEq, pre]

theorem descAt_body (s : String) (t : List Char) :
    descAt (descBody s ++ t) = some (.desc s, t) := by
  unfold descBody
  split
  · rename_i hv
    simp only [verbOK, Bool.and_eq_true] at hv
    have hs : s.toList.all (· != '\\') = true := by
      have h1 := hv.1.1.1
      rw [List.all_eq_true] at h1 ⊢
      intro c hc
      have := h1 c hc
      revert this
      by_cases h : c = '\\' <;> simp [h]
    simp only [List.cons_append, List.append_assoc, List.nil_append, descAt,
      readVerb_bal ('\n' :: t) s.toList 0 false hs hv.2, Option.bind_some, lineEnd_nl,
      String.ofList_toList, Option.map_some]
  · simp only [List.cons_append, List.append_assoc, List.nil_append, descAt, parseQuoted_quote,
      lineEnd_nl, Option.map_some]

theorem descOpen_body (s : String) (t : List Char) :
    descOpen (oDesc ++ descBody s ++ t) = true := by
  unfold descBody descOpen
  split
  · have h := pre_append (oDesc ++ ['[']) (s.toList ++ ']' :: '\n' :: t)
    simp only [List.append_assoc, List.cons_append, List.nil_append] at h ⊢
    simp [h]
  · have h := pre_append (oDesc ++ ['(']) (quote true s ++ ')' :: '\n' :: t)
    simp only [List.append_assoc, List.cons_append, List.nil_append] at h ⊢
    simp [h]

theorem lex_desc (s : String) (bol : Bool) (hbol : bol = true) (t : List Char) (g : Nat) :
    lex (g + 1) bol (itemT (.desc s) ++ t) = (lex g true t).map (.desc s :: ·) := by
  apply lex_block_step g bol _ t _ (by simp [itemT, oDesc]) _ hbol
  · simp only [itemT, List.append_assoc, blockAt, pre_append, ite_true, List.drop_left, descAt_body]
  · simp only [itemT, blockOpen, descOpen_body, Bool.true_or]

theorem lex_block (k : String) (v : Json) (hv : itemOK (.block k v) = true) (bol : Bool)
    (hbol : bol = true) (t : List Char) (g : Nat)
    (hg : (itemT (.block k v)).length + t.length < g + 1) :
    lex (g + 1) bol (itemT (.block k v) ++ t) = (lex g true t).map (.block k v :: ·) := by
  apply lex_block_step g bol _ t _ (by simp [itemT, oBlock]) _ hbol
  · simp only [itemT, List.append_assoc, blockAt, pre_desc_block, pre_append, Bool.false_eq_true,
      ite_false, ite_true, List.drop_left, List.cons_append, List.nil_append]
    unfold blockAtT
    rw [parseQuoted_quote]
    simp only
    have hs := TypstDict.size_le 0 v
    rw [TypstDict.encode, TypstDict.pVal_enc 0 v _ _ ((Json.wfmb_iff v).mp hv) (by intro c hc; cases hc; decide)
      (by simp [itemT, TypstDict.encode] at hg; omega)]
    simp [lineEnd_nl]
  · simp [itemT, blockOpen, pre_append]

theorem lex_comp (K : Kind) (n : String) (bol : Bool) (hbol : bol = true) (t : List Char) (g : Nat) :
    lex (g + 1) bol (itemT (.comp K n) ++ t) = (lex g true t).map (.comp K n :: ·) := by
  cases K with
  | model =>
    apply lex_block_step g bol _ t _ (by simp [itemT, oModel]) _ hbol
    · simp only [itemT, List.append_assoc, blockAt, pre_desc_model, pre_block_model, pre_append,
        Bool.false_eq_true, ite_false, ite_true, List.drop_left, List.cons_append, List.nil_append]
      simp [compAt, parseQuoted_quote, lineEnd_nl]
    · simp [itemT, blockOpen, pre_append]
  | rs =>
    apply lex_block_step g bol _ t _ (by simp [itemT, oRs]) _ hbol
    · simp only [itemT, List.append_assoc, blockAt, pre_desc_rs, pre_block_rs, pre_model_rs,
        pre_append, Bool.false_eq_true, ite_false, ite_true, List.drop_left, List.cons_append,
        List.nil_append]
      simp [compAt, parseQuoted_quote, lineEnd_nl]
    · simp [itemT, blockOpen, pre_append]

theorem lex_eqnL (raw : String) (l : List Char) (hr : itemOK (.eqn raw) = true)
    (hl : labelOK l = true) (hln : '\n' ∉ l) (bol : Bool) (hbol : bol = true) (t : List Char)
    (g : Nat) :
    lex (g + 1) bol (eqnLabeled raw l ++ t) = (lex g true t).map (.eqn raw :: ·) := by
  simp only [itemOK, Bool.and_eq_true, Bool.not_eq_true', Option.isNone_iff_eq_none] at hr
  obtain ⟨hr, htm⟩ := hr
  apply lex_block_step g bol _ t _ (by simp [eqnLabeled, oEq]) _ hbol
  · simp only [eqnLabeled, List.append_assoc, blockAt, pre_desc_eq, pre_block_eq, pre_model_eq,
      pre_rs_eq, (pre_new_eq _).1, (pre_new_eq _).2.1, (pre_new_eq _).2.2.1, (pre_new_eq _).2.2.2.1,
      (pre_new_eq _).2.2.2.2.1, (pre_new_eq _).2.2.2.2.2, (pre_tm_eq _).1, (pre_tm_eq _).2, pre_tmOld_eq,
      Bool.false_eq_true, ite_false, List.drop_left, List.cons_append]
    unfold eqAt
    have htw : (raw.toList ++ ' ' :: '$' :: (l ++ '\n' :: t)).takeWhile (· != '$') =
        raw.toList ++ [' '] := by
      rw [show raw.toList ++ ' ' :: '$' :: (l ++ '\n' :: t) =
        (raw.toList ++ [' ']) ++ '$' :: (l ++ '\n' :: t) by simp]
      exact takeWhile_noDollar _ _ (by simpa using hr)
    simp only [List.nil_append, htw]
    rw [show raw.toList ++ ' ' :: '$' :: (l ++ '\n' :: t) =
      (raw.toList ++ [' ']) ++ '$' :: (l ++ '\n' :: t) by simp, List.drop_left]
    simp [splitLine_line l t hln, hl, dispItem, htm]
  · simp [eqnLabeled, blockOpen, descOpen, oDesc, oBlock, oModel, oRs, oEq, pre]

theorem lex_decl (d : Decl) (hk : d.kind ≠ .sub) (hd : itemOK (.decl d) = true) (bol : Bool)
    (t : List Char) (g : Nat) (hg : (itemT (.decl d)).length + t.length < g + 1) :
    lex (g + 1) bol (itemT (.decl d) ++ t) = (lex g false t).map (.decl d :: ·) := by
  simp only [itemOK, hk, ite_false] at hd
  simp only [itemT, hk, ite_false] at hg ⊢
  have hlen := argsMoreT_len d.attrs
  have hsz := argsMoreT_size d.attrs
  obtain ⟨k, n, as⟩ := d
  simp only at hk
  have hg' : (dkw k).length + (nameTyp n).length + (argsMoreT as).length + t.length + 3 < g + 1 := by
    simp [declT, List.length_append] at hg; omega
  have hb := declBody_declT (3 * g + 3) g ⟨k, n, as⟩ hd t
    (by simp at hlen ⊢; omega)
    (by intro a ha; have := hsz a ha; simp at this; omega)
  simp only [List.cons_append, List.append_assoc] at hb
  have eV : oVar = ['#', 'v', 'a', 'r', '('] := rfl
  have eP : oParam = ['#', 'p', 'a', 'r', 'a', 'm', '('] := rfl
  have eS : oSpecies = ['#', 's', 'p', 'e', 'c', 'i', 'e', 's', '('] := rfl
  apply lex_decl_step g bol _ t _ (by cases k <;> simp [declT, dkw, oVar, oParam, oSpecies, oSub_l])
  · cases k <;> simp [declT, dkw, blockOpen, descOpen, oVar, oParam, oSpecies, oDesc, oBlock, oModel,
      oRs, oEq, oCe_l, oRxn_l, oInit_l, oCons_l, oPlot_l, oSub_l, oTmpl_l, oTmplOld_l, oRule_l, pre] at hk ⊢
  · cases k <;> simp [declT, dkw, declOpen, oVar, oParam, oSpecies, pre] at hk ⊢
  · cases k
    all_goals first
      | exact absurd rfl hk
      | simpa [declT, dkw, declAt, eV, eP, eS, pre] using hb

theorem itemT_eqn (raw : String) : itemT (.eqn raw) = eqnLabeled raw [] := by
  simp [itemT, eqnLabeled]

/-! ### Containers -/

theorem lex_eqx (r : Role) (raw : String) (hr : itemOK (.eqx r raw) = true) (bol : Bool)
    (hbol : bol = true) (t : List Char) (g : Nat) :
    lex (g + 1) bol (itemT (.eqx r raw) ++ t) = (lex g true t).map (.eqx r raw :: ·) := by
  simp only [itemOK, Bool.and_eq_true, bne_iff_ne, ne_eq, Bool.not_eq_true'] at hr
  have hea : eqxAt r (oEq ++ raw.toList ++ [' ', '$', ']', '\n'] ++ t) = some (.eqx r raw, t) := by
    simp only [eqxAt, List.append_assoc, after_app]
    rw [show raw.toList ++ ([' ', '$', ']', '\n'] ++ t) = (raw.toList ++ [' ']) ++ '$' :: ']' :: '\n' :: t by
      simp, pPiece_app _ _ (by simpa using hr.2)]
    simp [lineEnd_nl]
  cases r with
  | eqn => exact absurd rfl hr.1
  | init =>
    apply lex_block_step g bol _ t _ (by simp [itemT, oRole, oInit_l]) _ hbol
    · simp only [itemT, oRole, List.append_assoc, blockAt]
      simp (disch := decide) only [pre_app_of_pre, pre_app_false, ite_true, ite_false,
        Bool.false_eq_true, List.drop_left]
      simpa using hea
    · simp [itemT, oRole, blockOpen, pre_append]
  | cons =>
    apply lex_block_step g bol _ t _ (by simp [itemT, oRole, oCons_l]) _ hbol
    · simp only [itemT, oRole, List.append_assoc, blockAt]
      simp (disch := decide) only [pre_app_of_pre, pre_app_false, ite_true, ite_false,
        Bool.false_eq_true, List.drop_left]
      simpa using hea
    · simp [itemT, oRole, blockOpen, pre_append]

/-! ### Subsystems -/

theorem lex_sub (d : Decl) (hk : d.kind = .sub) (hd : itemOK (.decl d) = true) (bol : Bool)
    (hbol : bol = true) (t : List Char) (g : Nat)
    (hg : (itemT (.decl d)).length + t.length < g + 1) :
    lex (g + 1) bol (itemT (.decl d) ++ t) = (lex g true t).map (.decl d :: ·) := by
  obtain ⟨k, n, as⟩ := d
  simp only at hk
  subst hk
  simp only [itemOK, ite_true] at hd
  have hlen := argsMoreT_len as
  have hsz := argsMoreT_size as
  simp only [itemT, ite_true] at hg ⊢
  apply lex_block_step g bol _ t _ (by simp [oSub_l]) _ hbol
  · simp only [List.append_assoc, blockAt]
    simp (disch := decide) only [pre_app_of_pre, pre_app_false, ite_true, ite_false,
      Bool.false_eq_true, List.drop_left, subAtT]
    rw [parseQuoted_quote]
    simp only
    rw [show argsMoreT as ++ ([')', '\n'] ++ t) = argsMoreT as ++ ')' :: ('\n' :: t) by simp,
      pArgsMore_argsMoreT _ as (fun b hb => List.all_eq_true.mp hd b hb)
        (fun b hb => by have := hsz b hb; simp at hg; omega) _ _ (by simp at hg; omega)]
    simp [lineEnd_nl]
  · simp [blockOpen, pre_append]

/-! ### Plots -/

theorem lex_plot (a : List (String × Json)) (ha : itemOK (.plot a) = true) (bol : Bool)
    (hbol : bol = true) (t : List Char) (g : Nat)
    (hg : (itemT (.plot a)).length + t.length < g + 1) :
    lex (g + 1) bol (itemT (.plot a) ++ t) = (lex g true t).map (.plot a :: ·) := by
  have hlen : a.length ≤ (argsFirstT a).length := by
    cases a with
    | nil => simp [argsFirstT]
    | cons b bs =>
      have := argsMoreT_len bs
      have h1 : 1 ≤ (argT b).length := by simp [argT]; omega
      simp [argsFirstT]; omega
  have hsz : ∀ b ∈ a, b.2.size ≤ (argsFirstT a).length := by
    intro b hb
    cases a with
    | nil => cases hb
    | cons c cs =>
      simp only [argsFirstT, List.length_append]
      rcases List.mem_cons.mp hb with rfl | h
      · have := size_le_argT b; omega
      · have := argsMoreT_size cs b h; omega
  apply lex_block_step g bol _ t _ (by simp [itemT, oPlot_l]) _ hbol
  · simp only [itemT, List.append_assoc, blockAt]
    simp (disch := decide) only [pre_app_of_pre, pre_app_false, ite_true, ite_false,
      Bool.false_eq_true, List.drop_left, plotAtT]
    rw [show [')', '\n'] ++ t = ')' :: ('\n' :: t) from rfl,
      pArgsFirst_argsFirstT _ a (fun b hb => List.all_eq_true.mp ha b hb)
        (fun b hb => by have := hsz b hb; simp [itemT] at hg; omega) _ _
        (by simp [itemT] at hg; omega)]
    simp [lineEnd_nl]
  · simp [itemT, blockOpen, pre_append]

/-! ### Templates and rules -/

theorem argsFirstT_bounds (a : List (String × Json)) :
    a.length ≤ (argsFirstT a).length ∧ ∀ b ∈ a, b.2.size ≤ (argsFirstT a).length := by
  constructor
  · cases a with
    | nil => simp [argsFirstT]
    | cons b bs =>
      have := argsMoreT_len bs
      have h1 : 1 ≤ (argT b).length := by simp [argT]; omega
      simp [argsFirstT]; omega
  · intro b hb
    cases a with
    | nil => cases hb
    | cons c cs =>
      simp only [argsFirstT, List.length_append]
      rcases List.mem_cons.mp hb with rfl | h
      · have := size_le_argT b; omega
      · have := argsMoreT_size cs b h; omega

theorem lex_tm (t : Tm String) (ht : itemOK (.tm t) = true) (bol : Bool) (hbol : bol = true)
    (rest : List Char) (g : Nat) (hg : (itemT (.tm t)).length + rest.length < g + 1) :
    lex (g + 1) bol (itemT (.tm t) ++ rest) = (lex g true rest).map (.tm t :: ·) := by
  obtain ⟨n, ps, lhs, b, as⟩ := t
  simp only [itemOK, Bool.and_eq_true] at ht
  obtain ⟨hat, ht⟩ := ht
  cases lhs with
  | some l =>
    simp only [Bool.and_eq_true, Bool.not_eq_true', List.isEmpty_iff] at ht
    obtain ⟨⟨hl, hb⟩, rfl⟩ := ht
    have hlen := argsMoreT_len as
    have hsz := argsMoreT_size as
    simp only [itemT] at hg ⊢
    apply lex_block_step g bol _ rest _ (by simp [oRule_l]) _ hbol
    · simp only [List.append_assoc, blockAt]
      simp (disch := decide) only [pre_app_of_pre, pre_app_false, ite_true, ite_false,
        Bool.false_eq_true, List.drop_left, ruleAtT]
      rw [parseQuoted_quote]
      simp only [after_app, List.cons_append]
      rw [pPiece_app _ _ hl]
      simp only [after_app]
      rw [pPiece_app _ _ hb]
      simp only
      simp only [List.nil_append]
      rw [pArgsMore_argsMoreT _ as (fun c hc => List.all_eq_true.mp hat c hc)
          (fun c hc => by have := hsz c hc; simp at hg; omega) _ _ (by simp at hg; omega)]
      simp [lineEnd_nl]
    · simp [blockOpen, pre_append]
  | none =>
    simp only [Bool.and_eq_true, Bool.not_eq_true', beq_iff_eq] at ht
    obtain ⟨hd, hlex⟩ := ht
    have hd' : '$' ∉ tmRawT ⟨n, ps, none, b, as⟩ := by
      intro h; have := List.contains_iff_mem.mpr h; simp_all
    cases as with
    | nil =>
      simp only [itemT]
      apply lex_block_step g bol _ rest _ (by simp [oEq]) _ hbol
      · simp only [List.append_assoc, blockAt, pre_desc_eq, pre_block_eq, pre_model_eq,
          pre_rs_eq, (pre_new_eq _).1, (pre_new_eq _).2.1, (pre_new_eq _).2.2.1, (pre_new_eq _).2.2.2.1,
          (pre_new_eq _).2.2.2.2.1, (pre_new_eq _).2.2.2.2.2, (pre_tm_eq _).1, (pre_tm_eq _).2, pre_tmOld_eq,
          Bool.false_eq_true, ite_false, List.drop_left, List.cons_append]
        unfold eqAt
        have e : tmRawT ⟨n, ps, none, b, []⟩ ++ ' ' :: '$' :: '\n' :: ([] ++ rest) =
            (tmRawT ⟨n, ps, none, b, []⟩ ++ [' ']) ++ '$' :: '\n' :: rest := by simp
        rw [e, takeWhile_noDollar _ _ (by simpa using hd'), List.drop_left]
        simp [splitLine, labelOK, dispItem, hlex]
      · simp [blockOpen, descOpen, oDesc, oBlock, oModel, oRs, oEq, pre]
    | cons a as' =>
      obtain ⟨hlen, hsz⟩ := argsFirstT_bounds (a :: as')
      simp only [itemT] at hg ⊢
      apply lex_block_step g bol _ rest _ (by simp [oTmpl_l]) _ hbol
      · simp only [List.append_assoc, blockAt]
        simp (disch := decide) only [pre_app_of_pre, pre_app_false, ite_true, ite_false,
          Bool.false_eq_true, List.drop_left, tmplAtT]
        rw [show ')' :: '[' :: oEq ++ (tmRawT ⟨n, ps, none, b, a :: as'⟩ ++ ([' ', '$', ']', '\n'] ++ rest)) =
          ')' :: ('[' :: oEq ++ (tmRawT ⟨n, ps, none, b, a :: as'⟩ ++ ([' ', '$', ']', '\n'] ++ rest))) from rfl]
        rw [pArgsFirst_argsFirstT _ (a :: as') (fun c hc => List.all_eq_true.mp hat c hc)
          (fun c hc => by have := hsz c hc; simp at hg; omega) _ _ (by simp at hg; omega)]
        simp only
        rw [show '[' :: oEq ++ (tmRawT ⟨n, ps, none, b, a :: as'⟩ ++ ([' ', '$', ']', '\n'] ++ rest)) =
          ['[', '$', ' '] ++ ((tmRawT ⟨n, ps, none, b, a :: as'⟩ ++ [' ']) ++ '$' :: ']' :: '\n' :: rest) by
            simp [oEq],
          after_app]
        simp only
        rw [pPiece_app _ _ (by simpa using hd')]
        simp [lineEnd_nl, hlex]
      · simp [blockOpen, pre_append]

/-! ### Reactions -/

theorem typR_ok : typR.OK := by
  intro j hj
  simp only [typR, String.ofList_toList]
  exact parseTypst_printTypst {} j hj

theorem coreAt_coreT (F : Nat) (x : Rxn String) (hx : rxnOK x = true) (R : List Char) (hR : StopOK R)
    (hF : sideLen x.subs < F ∧ sideLen x.prods < F) :
    coreAt F (coreT x ++ R) = some (x.subs, x.rate.toList, x.prods, R) := by
  obtain ⟨i, subs, prods, rate, attrs⟩ := x
  simp only [rxnOK, Bool.and_eq_true, Bool.not_eq_true'] at hx
  obtain ⟨⟨⟨⟨⟨⟨hs, hp⟩, hrd⟩, hrn⟩, hid⟩, ha⟩, -⟩ := hx
  have hE : typR.empty.contains '$' = false := by decide
  unfold coreAt
  simp only [coreT, List.append_assoc]
  rw [pSide_txt typR typR_ok subs hs hE _ (by simp [StopOK, arrowL, pre]) F hF.1]
  simp only
  rw [after_app]
  simp only [List.cons_append]
  rw [pPiece_app _ _ hrd]
  simp only
  rw [after_app]
  simp only
  rw [pSide_txt typR typR_ok prods hp hE _ hR F hF.2]

theorem labelAt_id (i : String) (hi : idOK i = true) (t : List Char) :
    labelAt ('<' :: (i.toList ++ '>' :: '\n' :: t)) = some (i, t) := by
  simp only [idOK, Bool.and_eq_true, Bool.not_eq_true', List.isEmpty_eq_false_iff] at hi
  simp only [labelAt]
  rw [takeWhile_id _ _ hi.2 '>' (by decide), List.drop_left]
  simp [List.isEmpty_iff, hi.1, lineEnd_nl]

theorem sideLen_le (s : Option (List Term)) : sideLen s ≤ (sideTxt typR s).length := by
  cases s with
  | none => simp [sideLen]
  | some ts =>
    simp only [sideLen, sideTxt]
    induction ts with
    | nil => simp
    | cons t ts ih =>
      have h1 : 1 ≤ (termTxt typR t).length := List.length_pos_of_ne_nil (termTxt_ne typR t)
      have h2 : ts.length ≤ (ts.flatMap (fun u => ' ' :: '+' :: ' ' :: termTxt typR u)).length := by
        clear h1 ih
        induction ts with
        | nil => simp
        | cons u us ih => simp [List.flatMap_cons] at ih ⊢; omega
      simp only [termsTxt, List.length_append, List.length_cons]
      omega

theorem lex_rxn (x : Rxn String) (hx : itemOK (.rxn x) = true) (bol : Bool) (hbol : bol = true)
    (t : List Char) (g : Nat) (hg : (itemT (.rxn x)).length + t.length < g + 1) :
    lex (g + 1) bol (itemT (.rxn x) ++ t) = (lex g true t).map (.rxn x :: ·) := by
  have hx' := hx
  simp only [itemOK] at hx
  have hid : idOK x.id = true := by
    simp only [rxnOK, Bool.and_eq_true] at hx; exact hx.1.1.2
  obtain ⟨i, subs, prods, rate, attrs⟩ := x
  have hl1 := sideLen_le subs
  have hl2 := sideLen_le prods
  have hcl : ∀ as, (coreT ⟨i, subs, prods, rate, as⟩).length ≥
      (sideTxt typR subs).length + (sideTxt typR prods).length := by
    intro as; simp [coreT]; omega
  cases attrs with
  | nil =>
    have hcore := coreAt_coreT (3 * g + 3) ⟨i, subs, prods, rate, []⟩ hx
      (']' :: ' ' :: '<' :: (i.toList ++ '>' :: '\n' :: t)) (by simp [StopOK, pre])
      (by
        have := hcl []
        show sideLen subs < _ ∧ sideLen prods < _
        simp only [itemT, rxnT, List.length_append, List.length_cons] at hg
        exact ⟨by omega, by omega⟩)
    apply lex_block_step g bol _ t _ (by simp [itemT, rxnT, oCe_l]) _ hbol
    · simp only [itemT, rxnT, List.append_assoc, blockAt]
      simp (disch := decide) only [pre_app_of_pre, pre_app_false, ite_true, ite_false,
        Bool.false_eq_true, List.drop_left, ceAt]
      simp only [List.cons_append, List.nil_append] at hcore ⊢
      rw [hcore]
      simp only
      rw [show ']' :: ' ' :: '<' :: (i.toList ++ '>' :: '\n' :: t) =
        "] ".toList ++ ('<' :: (i.toList ++ '>' :: '\n' :: t)) from rfl, after_app]
      simp only
      rw [labelAt_id i hid t]
      simp
    · simp [itemT, rxnT, blockOpen, pre_append]
  | cons a as =>
    simp only [rxnOK, Bool.and_eq_true, List.all_eq_true] at hx
    have ha := hx.1.2
    have hcore := coreAt_coreT (3 * g + 3) ⟨i, subs, prods, rate, a :: as⟩ hx'
      (']' :: ']' :: ' ' :: '<' :: (i.toList ++ '>' :: '\n' :: t)) (by simp [StopOK, pre])
      (by
        have := hcl (a :: as)
        show sideLen subs < _ ∧ sideLen prods < _
        simp only [itemT, rxnT, List.length_append, List.length_cons] at hg
        exact ⟨by omega, by omega⟩)
    have hargs : ∀ b ∈ a :: as, b.2.size ≤ (argsFirstT (a :: as)).length := by
      intro b hb
      have h1 := size_le_argT b
      rcases List.mem_cons.mp hb with rfl | hb
      · simp [argsFirstT]; omega
      · have := argsMoreT_size as b hb
        simp [argsFirstT]; omega
    have hlen : (a :: as).length ≤ (argsFirstT (a :: as)).length := by
      have := argsMoreT_len as
      have h1 : 1 ≤ (argT a).length := by simp [argT]; omega
      simp [argsFirstT]; omega
    apply lex_block_step g bol _ t _ (by simp [itemT, rxnT, oRxn_l]) _ hbol
    · simp only [itemT, rxnT, List.append_assoc, blockAt]
      simp (disch := decide) only [pre_app_of_pre, pre_app_false, ite_true, ite_false,
        Bool.false_eq_true, List.drop_left, rxnAtT]
      simp only [List.cons_append, List.nil_append]
      rw [show ")[#ce[".toList ++ (coreT ⟨i, subs, prods, rate, a :: as⟩ ++ ']' :: ']' :: ' ' :: '<' ::
          (i.toList ++ '>' :: '\n' :: t)) =
        ')' :: ("[#ce[".toList ++ (coreT ⟨i, subs, prods, rate, a :: as⟩ ++ ']' :: ']' :: ' ' :: '<' ::
          (i.toList ++ '>' :: '\n' :: t))) from rfl]
      rw [pArgsFirst_argsFirstT _ (a :: as) (fun b hb => ha b hb)
        (fun b hb => by have := hargs b hb; simp [itemT, rxnT] at hg; omega) _ _
        (by simp [itemT, rxnT] at hg; omega)]
      simp only
      rw [after_app]
      simp only at hcore ⊢
      rw [hcore]
      simp only
      rw [show ']' :: ']' :: ' ' :: '<' :: (i.toList ++ '>' :: '\n' :: t) =
        "]] ".toList ++ ('<' :: (i.toList ++ '>' :: '\n' :: t)) from rfl, after_app]
      simp only
      rw [labelAt_id i hid t]
      simp
    · simp [itemT, rxnT, blockOpen, pre_append]

/-- **The Typst lexer reads back every valid document body**: exactly its constructs,
whatever prose surrounds them and whatever labels the equations carry. -/
theorem lex_render : ∀ (segs : List Seg) (bol : Bool), Valid bol segs →
    ∀ f, (render segs).length < f → lex f bol (render segs) = some (segItems segs)
  | [], bol, _, f, hf => by
    obtain ⟨g, rfl⟩ : ∃ g, f = g + 1 := ⟨f - 1, by simp [render] at hf; omega⟩
    rfl
  | .prose p :: rest, bol, ⟨hi, hv⟩, f, hf => by
    rw [show render (.prose p :: rest) = p ++ render rest from rfl] at hf ⊢
    rw [lex_prose p _ bol hi f (by simpa using hf)]
    exact lex_render rest _ hv _ (by simp at hf ⊢; omega)
  | .labeled raw l :: rest, bol, ⟨hb, hr, hl, hln, hv⟩, f, hf => by
    obtain ⟨g, rfl⟩ : ∃ g, f = g + 1 := ⟨f - 1, by simp [render] at hf; omega⟩
    rw [show render (.labeled raw l :: rest) = eqnLabeled raw l ++ render rest from rfl] at hf ⊢
    rw [lex_eqnL raw l hr hl hln bol hb _ g]
    rw [lex_render rest true hv g (by simp [eqnLabeled] at hf ⊢; omega)]
    rfl
  | .item it :: rest, bol, ⟨hok, hb, hv⟩, f, hf => by
    obtain ⟨g, rfl⟩ : ∃ g, f = g + 1 := ⟨f - 1, by simp [render] at hf; omega⟩
    rw [show render (.item it :: rest) = itemT it ++ render rest from rfl] at hf ⊢
    have hlen : ∀ x : List Char, x ≠ [] → (x ++ render rest).length < g + 1 →
        (render rest).length < g := by
      intro x hx h
      have : 1 ≤ x.length := List.length_pos_of_ne_nil hx
      simp at h; omega
    have hf' := hf
    rw [List.length_append] at hf'
    cases it with
    | desc s =>
      rw [lex_desc s bol (hb rfl) _ g,
        lex_render rest true hv g (hlen _ (by simp [itemT, oDesc]) hf)]
      rfl
    | block k v =>
      rw [lex_block k v hok bol (hb rfl) _ g hf',
        lex_render rest true hv g (hlen _ (by simp [itemT, oBlock]) hf)]
      rfl
    | comp K n =>
      rw [lex_comp K n bol (hb rfl) _ g,
        lex_render rest true hv g (hlen _ (by cases K <;> simp [itemT, oModel, oRs]) hf)]
      rfl
    | decl d =>
      by_cases hk : d.kind = .sub
      · have hb' : isBlock (.decl d) = true := by simp [isBlock, hk]
        rw [lex_sub d hk hok bol (hb hb') _ g hf']
        simp only [isBlock, hk, beq_self_eq_true] at hv
        rw [lex_render rest true hv g (hlen _ (by simp [itemT, hk]) hf)]
        rfl
      · have hbf : isBlock (.decl d) = false := by simp [isBlock, hk]
        rw [lex_decl d hk hok bol _ g hf']
        rw [hbf] at hv
        rw [lex_render rest false hv g (hlen _ (by simp [itemT, hk, declT]) hf)]
        rfl
    | eqn raw =>
      rw [itemT_eqn] at hf ⊢
      rw [lex_eqnL raw [] hok rfl (by simp) bol (hb rfl) _ g,
        lex_render rest true hv g (hlen _ (by simp [eqnLabeled, oEq]) hf)]
      rfl
    | eqx r raw =>
      rw [lex_eqx r raw hok bol (hb rfl) _ g,
        lex_render rest true hv g (hlen _ (by simp [itemT]) hf)]
      rfl
    | rxn x =>
      rw [lex_rxn x hok bol (hb rfl) _ g hf',
        lex_render rest true hv g (hlen _ (by simp only [itemT, rxnT]; split <;> simp) hf)]
      rfl
    | tm t =>
      rw [lex_tm t hok bol (hb rfl) _ g hf',
        lex_render rest true hv g (hlen _ (by
          obtain ⟨n, ps, lhs, b, as⟩ := t
          cases lhs with
          | some l => simp [itemT, oRule_l]
          | none => cases as <;> simp [itemT, oEq, oTmpl_l]) hf)]
      rfl
    | plot a =>
      rw [lex_plot a hok bol (hb rfl) _ g hf',
        lex_render rest true hv g (hlen _ (by simp [itemT, oPlot_l]) hf)]
      rfl

end Esm.Document.Source.Typ
