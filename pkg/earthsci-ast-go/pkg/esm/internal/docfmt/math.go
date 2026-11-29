package docfmt

// The math surfaces: LaTeX (Markdown documents) and Typst math. Port of
// formal/Esm/Document/Math/ (Rust: document/math/mod.rs); prefix `math`.
//
// One token type (Tok) serves both surfaces; mathPrint writes an expression's
// tokens under a symbol table, each surface renders and lexes its own
// spelling, and mathParseToks reads the tokens of either surface back.
//
//	math_expr.go     Expr.lean
//	math_token.go    Token.lean
//	math_surface.go  Surface.lean
//	math_print.go    Print.lean
//	math_parse.go    Parse.lean, parseToks of Induct.lean, need of RoundTrip.lean
//	math_latex.go    Latex.lean
//	math_typst.go    Typst.lean
//	math_units.go    Units/Typeset.lean

import "strings"

// mathPrint is `Math.print` (Print.lean): the tokens of an expression under
// the symbol table s.
func mathPrint(sf Sf, s *Sym, e Json) []Tok { return prPrint(sf, s, e) }

// mathParseToks is `Math.parseToks` (Induct.lean): read a token list back
// under the symbol table s; lim is the read's state (limits.go).
func mathParseToks(lim *Lim, sf Sf, s *Sym, toks []Tok) (Json, bool) {
	return psParseToks(lim, sf, s, toks)
}

// mathPrintLatex is `Math.printLatex` (RoundTripLatex.lean): an expression
// (an `==` at its top is a comparison and prints as any expression does).
func mathPrintLatex(s *Sym, e Json) string {
	return string(latexRender(prPa(Ctx{sf: SfLatex, s: s}, 1, e)))
}

// mathPrintLatexEqn is `Math.printLatexEqn`: an equation's expression,
// `==(lhs, rhs)`, in its defining form when it has one.
func mathPrintLatexEqn(s *Sym, e Json) string {
	return string(latexRender(mathPrint(SfLatex, s, e)))
}

// mathParseLatex is `Math.parseLatex` (RoundTripLatex.lean).
func mathParseLatex(lim *Lim, s *Sym, text string) (Json, bool) {
	toks, ok := latexLex([]rune(text))
	if !ok {
		return nil, false
	}
	return mathParseToks(lim, SfLatex, s, toks)
}

// mathPrintTypst is `Math.printTypst` (RoundTripTypst.lean): an expression
// (an `==` at its top is a comparison, as in an event's condition, and prints
// as any expression does).
func mathPrintTypst(s *Sym, e Json) string {
	return string(typRender(prPa(Ctx{sf: SfTypst, s: s}, 1, e)))
}

// mathPrintTypstEqn is `Math.printTypstEqn`: an equation's expression,
// `==(lhs, rhs)`, in its defining form when it has one.
func mathPrintTypstEqn(s *Sym, e Json) string {
	return string(typRender(mathPrint(SfTypst, s, e)))
}

// mathParseTypst is `Math.parseTypst`.
func mathParseTypst(lim *Lim, s *Sym, text string) (Json, bool) {
	toks, ok := typLex(lim, []rune(text))
	if !ok {
		return nil, false
	}
	return mathParseToks(lim, SfTypst, s, toks)
}

// ## A template body (RoundTripTypst.lean / RoundTripLatex.lean)
//
// A template's body prints in the defining form when it is a `faq` with
// output indices that has one (`_s := …, s ∈ S` after the template's head),
// otherwise as any expression; the printer writes the defining form only when
// the reader gives the body back.

// mathReplaceFirst is `Math.replaceFirst`: replace the first occurrence of
// pat by rep.
func mathReplaceFirst(pat, rep, s string) (string, bool) {
	i := strings.Index(s, pat)
	if i < 0 {
		return "", false
	}
	return s[:i] + rep + s[i+len(pat):], true
}

// mathDefEq is `Math.defEq`: the stand-in equation `y = b` a template body is
// printed through.
func mathDefEq(b Json) Json {
	return Obj{{"args", []Json{"y", b}}, {"op", "=="}}
}

// mathDefBody is `Math.defBody`: the body of a stand-in equation `y = b`.
func mathDefBody(j Json) (Json, bool) {
	o, ok := j.(Obj)
	if !ok || len(o) != 2 || o[0].K != "args" || o[1].K != "op" {
		return nil, false
	}
	if op, ok := o[1].V.(string); !ok || op != "==" {
		return nil, false
	}
	a, ok := o[0].V.([]Json)
	if !ok || len(a) != 2 {
		return nil, false
	}
	if y, ok := a[0].(string); !ok || y != "y" {
		return nil, false
	}
	return a[1], true
}

// mathDefText is `Math.defTypstText` / `Math.defLatexText`: the defining form
// of `y = b` without the `y`, with rep for the first `=`.
func mathDefText(printEqn func(*Sym, Json) string, rep string, s *Sym, b Json) (string, bool) {
	t := printEqn(s, mathDefEq(b))
	if !strings.HasPrefix(t, "y_") {
		return "", false
	}
	return mathReplaceFirst(" = ", " "+rep+" ", t[1:])
}

// mathParseBody is `Math.parseTypstBody` / `Math.parseLatexBody`: an
// expression, or the defining form.
func mathParseBody(parse func(*Lim, *Sym, string) (Json, bool), rep string, lim *Lim, s *Sym, text string) (Json, bool) {
	if v, ok := parse(lim, s, text); ok {
		return v, true
	}
	if !strings.HasPrefix(text, "_") {
		return nil, false
	}
	e, ok := mathReplaceFirst(" "+rep+" ", " = ", text)
	if !ok {
		return nil, false
	}
	v, ok := parse(lim, s, "y"+e)
	if !ok {
		return nil, false
	}
	return mathDefBody(v)
}

// mathPrintBody is `Math.printTypstBody` / `Math.printLatexBody`: in the
// defining form when it has one that reads back, otherwise as any
// expression.
func mathPrintBody(print func(*Sym, Json) string, printEqn func(*Sym, Json) string,
	parse func(*Lim, *Sym, string) (Json, bool), rep string, s *Sym, b Json) string {
	if t, ok := mathDefText(printEqn, rep, s, b); ok {
		if v, ok := mathParseBody(parse, rep, &Lim{}, s, t); ok && JsonEqual(v, b) {
			return t
		}
	}
	return print(s, b)
}

// mathPrintTypstBody is `Math.printTypstBody`: a template body, in the
// defining form (`_s := …, s ∈ S`) when it has one that reads back.
func mathPrintTypstBody(s *Sym, b Json) string {
	return mathPrintBody(mathPrintTypst, mathPrintTypstEqn, mathParseTypst, ":=", s, b)
}

// mathParseTypstBody is `Math.parseTypstBody`: a template body, an
// expression or the defining form.
func mathParseTypstBody(lim *Lim, s *Sym, text string) (Json, bool) {
	return mathParseBody(mathParseTypst, ":=", lim, s, text)
}

// mathPrintLatexBody is `Math.printLatexBody`: a template body, in the
// defining form (`_{s} \coloneqq …`) when it has one that reads back.
func mathPrintLatexBody(s *Sym, b Json) string {
	return mathPrintBody(mathPrintLatex, mathPrintLatexEqn, mathParseLatex, "\\coloneqq", s, b)
}

// mathParseLatexBody is `Math.parseLatexBody`.
func mathParseLatexBody(lim *Lim, s *Sym, text string) (Json, bool) {
	return mathParseBody(mathParseLatex, "\\coloneqq", lim, s, text)
}
