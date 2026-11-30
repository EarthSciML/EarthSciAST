import Esm.Document.Math.TokLatex

/-!
# The LaTeX math round trip, at the string level

Two printers, as for Typst: `printLatex` writes an expression (an `==` at its top is a
comparison and prints as any expression does), `printLatexEqn` an equation's expression,
in its defining form when it has one (`Math.print`).
-/

namespace Esm.Document.Math

open Esm.Document

/-- The LaTeX math spelling of an expression under the symbol table `S`. -/
def printLatex (S : Sym) (e : Json) : String :=
  String.ofList (Latex.render (pa ⟨.latex, S⟩ 1 e))

/-- The LaTeX math spelling of an equation's expression (`==(lhs, rhs)`) under the symbol
table `S`: in its defining form when it has one. -/
def printLatexEqn (S : Sym) (e : Json) : String :=
  String.ofList (Latex.render (print .latex S e))

/-- Read LaTeX math under the symbol table `S`. -/
def parseLatex (S : Sym) (s : String) : Option Json :=
  (Latex.lex s.toList).bind (parseToks .latex S)

/-- The LaTeX round trip: every well-formed expression reads back from its LaTeX
spelling, under every symbol table (collisions included: the printer switches the
names involved to the explicit form). -/
theorem parseLatex_printLatex (S : Sym) (e : Json) (he : isE e = true) :
    parseLatex S (printLatex S e) = some e := by
  unfold parseLatex printLatex
  rw [String.toList_ofList, Latex.lex_render _ (Latex.pa_tokL S e he)]
  exact parseToks_pa .latex S e he

/-- The LaTeX round trip of an equation's expression, its defining form included. -/
theorem parseLatex_printLatexEqn (S : Sym) (e : Json) (he : isE e = true) :
    parseLatex S (printLatexEqn S e) = some e := by
  unfold parseLatex printLatexEqn
  rw [String.toList_ofList, Latex.lex_render _ (Latex.print_tokL S e he)]
  exact parseToks_print .latex S e he

/-! ## A template body

A template's body prints in the defining form when it is a `faq` with output indices that
has one (`_s \coloneqq …, s ∈ S` after the template's head), otherwise as any expression; the
printer writes the defining form only when the reader gives the body back. -/

/-- The Latex text of a template body in its defining form: the defining form of the
stand-in equation `y = b` (`defEq`), without the `y`, with `\coloneqq` for `=`. -/
def defLatexText (S : Sym) (b : Json) : Option (List Char) :=
  match (printLatexEqn S (defEq b)).toList with
  | 'y' :: '_' :: r => replaceFirst " = ".toList " \\coloneqq ".toList ('_' :: r)
  | _ => none

/-- Read a template body: an expression, or the defining form (`_s \coloneqq …, s ∈ S`). -/
def parseLatexBody (S : Sym) (s : String) : Option Json :=
  match parseLatex S s with
  | some v => some v
  | none =>
    match s.toList with
    | '_' :: r =>
      match replaceFirst " \\coloneqq ".toList " = ".toList ('_' :: r) with
      | some e => (parseLatex S (String.ofList ('y' :: e))).bind defBody
      | none => none
    | _ => none

/-- The Latex text of a template body: in the defining form when it has one that reads
back, otherwise as any expression. -/
def printLatexBody (S : Sym) (b : Json) : String :=
  match defLatexText S b with
  | some t =>
    match parseLatexBody S (String.ofList t) with
    | some v => if jbeq v b then String.ofList t else printLatex S b
    | none => printLatex S b
  | none => printLatex S b

/-- The round trip of a template body. -/
theorem parseLatexBody_printLatexBody (S : Sym) (b : Json) (hb : isE b = true) :
    parseLatexBody S (printLatexBody S b) = some b := by
  have hplain : parseLatexBody S (printLatex S b) = some b := by
    simp only [parseLatexBody, parseLatex_printLatex S b hb]
  unfold printLatexBody
  split
  · rename_i t _
    split
    · rename_i v hv
      by_cases hj : jbeq v b = true
      · simp only [hj, ↓reduceIte]; rw [hv, jbeq_sound _ _ hj]
      · simp only [hj, Bool.false_eq_true, ↓reduceIte]; exact hplain
    · exact hplain
  · exact hplain

end Esm.Document.Math
