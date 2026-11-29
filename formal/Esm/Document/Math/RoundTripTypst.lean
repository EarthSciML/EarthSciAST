import Esm.Document.Math.TokTypst

/-!
# The Typst math round trip, at the string level

Two printers: `printTypst` writes an expression (an `==` at its top is a comparison, as
in an event's condition, and prints as any expression does), and `printTypstEqn` writes
the expression an equation is printed as (`Source.eqExpr`), an equation `x = faq` with
output indices in its defining form `x_s = …, s ∈ S` (`Math.print`). The one reader
takes both back.
-/

namespace Esm.Document.Math

open Esm.Document

/-- The Typst math spelling of an expression under the symbol table `S`. -/
def printTypst (S : Sym) (e : Json) : String :=
  String.ofList (Typst.render (pa ⟨.typst, S⟩ 1 e))

/-- The Typst math spelling of an equation's expression (`==(lhs, rhs)`) under the symbol
table `S`: in its defining form when it has one. -/
def printTypstEqn (S : Sym) (e : Json) : String :=
  String.ofList (Typst.render (print .typst S e))

/-- Read Typst math under the symbol table `S`. -/
def parseTypst (S : Sym) (s : String) : Option Json :=
  (Typst.lex s.toList).bind (parseToks .typst S)

/-- The Typst round trip: every well-formed expression reads back from its Typst
spelling, under every symbol table (collisions included: the printer switches the
names involved to the explicit form). -/
theorem parseTypst_printTypst (S : Sym) (e : Json) (he : isE e = true) :
    parseTypst S (printTypst S e) = some e := by
  obtain ⟨h1, h2, h3⟩ := Typst.print_ok_pa S e he
  unfold parseTypst printTypst
  rw [String.toList_ofList, Typst.lex_render _ h1 h2 h3]
  exact parseToks_pa .typst S e he

/-- The Typst round trip of an equation's expression, its defining form included. -/
theorem parseTypst_printTypstEqn (S : Sym) (e : Json) (he : isE e = true) :
    parseTypst S (printTypstEqn S e) = some e := by
  obtain ⟨h1, h2, h3⟩ := Typst.print_ok S e he
  unfold parseTypst printTypstEqn
  rw [String.toList_ofList, Typst.lex_render _ h1 h2 h3]
  exact parseToks_print .typst S e he

/-! ## A template body

A template's body prints in the defining form when it is a `faq` with output indices that
has one (`_s := …, s ∈ S` after the template's head), otherwise as any expression; the
printer writes the defining form only when the reader gives the body back. -/

/-- The Typst text of a template body in its defining form: the defining form of the
stand-in equation `y = b` (`defEq`), without the `y`, with `:=` for `=`. -/
def defTypstText (S : Sym) (b : Json) : Option (List Char) :=
  match (printTypstEqn S (defEq b)).toList with
  | 'y' :: '_' :: r => replaceFirst " = ".toList " := ".toList ('_' :: r)
  | _ => none

/-- Read a template body: an expression, or the defining form (`_s := …, s ∈ S`). -/
def parseTypstBody (S : Sym) (s : String) : Option Json :=
  match parseTypst S s with
  | some v => some v
  | none =>
    match s.toList with
    | '_' :: r =>
      match replaceFirst " := ".toList " = ".toList ('_' :: r) with
      | some e => (parseTypst S (String.ofList ('y' :: e))).bind defBody
      | none => none
    | _ => none

/-- The Typst text of a template body: in the defining form when it has one that reads
back, otherwise as any expression. -/
def printTypstBody (S : Sym) (b : Json) : String :=
  match defTypstText S b with
  | some t =>
    match parseTypstBody S (String.ofList t) with
    | some v => if jbeq v b then String.ofList t else printTypst S b
    | none => printTypst S b
  | none => printTypst S b

/-- The round trip of a template body. -/
theorem parseTypstBody_printTypstBody (S : Sym) (b : Json) (hb : isE b = true) :
    parseTypstBody S (printTypstBody S b) = some b := by
  have hplain : parseTypstBody S (printTypst S b) = some b := by
    simp only [parseTypstBody, parseTypst_printTypst S b hb]
  unfold printTypstBody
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
