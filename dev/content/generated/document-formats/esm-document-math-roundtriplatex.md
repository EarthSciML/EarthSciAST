---
title: "The LaTeX math round trip, at the string level"
type: lean
lean_module: "Esm.Document.Math.RoundTripLatex"
weight: 17
---

<p class="lean-meta">Lean module <code>Esm.Document.Math.RoundTripLatex</code>, <a href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripLatex.lean"><code>formal/Esm/Document/Math/RoundTripLatex.lean</code></a> at <code>dd8f188f6f84</code><br>Imports <a href="/generated/document-formats/esm-document-math-toklatex"><code>Esm.Document.Math.TokLatex</code></a></p>

Two printers, as for Typst: [`printLatex`](#Esm.Document.Math.printLatex) writes an expression (an `==` at its top is a
comparison and prints as any expression does), [`printLatexEqn`](#Esm.Document.Math.printLatexEqn) an equation's expression,
in its defining form when it has one ([`Math.print`](/generated/document-formats/esm-document-math-print#Esm.Document.Math.print)).

<div class="lean-decl" id="Esm.Document.Math.printLatex">
<div class="lean-decl-head"><span class="lean-kind">def</span> <a class="lean-name" href="#Esm.Document.Math.printLatex" title="Esm.Document.Math.printLatex"><code>printLatex</code></a> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripLatex.lean#L16-L17">source</a></div>

```lean
def printLatex (S : Sym) (e : Json) : String
```

The LaTeX math spelling of an expression under the symbol table `S`.

</div>

<div class="lean-decl" id="Esm.Document.Math.printLatexEqn">
<div class="lean-decl-head"><span class="lean-kind">def</span> <a class="lean-name" href="#Esm.Document.Math.printLatexEqn" title="Esm.Document.Math.printLatexEqn"><code>printLatexEqn</code></a> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripLatex.lean#L21-L22">source</a></div>

```lean
def printLatexEqn (S : Sym) (e : Json) : String
```

The LaTeX math spelling of an equation's expression (`==(lhs, rhs)`) under the symbol
table `S`: in its defining form when it has one.

</div>

<div class="lean-decl" id="Esm.Document.Math.parseLatex">
<div class="lean-decl-head"><span class="lean-kind">def</span> <a class="lean-name" href="#Esm.Document.Math.parseLatex" title="Esm.Document.Math.parseLatex"><code>parseLatex</code></a> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripLatex.lean#L25-L26">source</a></div>

```lean
def parseLatex (S : Sym) (s : String) : Option Json
```

Read LaTeX math under the symbol table `S`.

</div>

<div class="lean-decl lean-theorem" id="Esm.Document.Math.parseLatex_printLatex">
<div class="lean-decl-head"><span class="lean-kind">theorem</span> <a class="lean-name" href="#Esm.Document.Math.parseLatex_printLatex" title="Esm.Document.Math.parseLatex_printLatex"><code>parseLatex_printLatex</code></a> <span class="lean-badge lean-badge-proved" title="no sorry or admit in the proof or anywhere in the Lean package, and no axiom">proved</span> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripLatex.lean#L31-L35">source</a></div>

```lean
theorem parseLatex_printLatex (S : Sym) (e : Json) (he : isE e = true) :
    parseLatex S (printLatex S e) = some e
```

The LaTeX round trip: every well-formed expression reads back from its LaTeX
spelling, under every symbol table (collisions included: the printer switches the
names involved to the explicit form).

</div>

<div class="lean-decl lean-theorem" id="Esm.Document.Math.parseLatex_printLatexEqn">
<div class="lean-decl-head"><span class="lean-kind">theorem</span> <a class="lean-name" href="#Esm.Document.Math.parseLatex_printLatexEqn" title="Esm.Document.Math.parseLatex_printLatexEqn"><code>parseLatex_printLatexEqn</code></a> <span class="lean-badge lean-badge-proved" title="no sorry or admit in the proof or anywhere in the Lean package, and no axiom">proved</span> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripLatex.lean#L38-L42">source</a></div>

```lean
theorem parseLatex_printLatexEqn (S : Sym) (e : Json) (he : isE e = true) :
    parseLatex S (printLatexEqn S e) = some e
```

The LaTeX round trip of an equation's expression, its defining form included.

</div>

## A template body

A template's body prints in the defining form when it is a `faq` with output indices that
has one (`_s \coloneqq …, s ∈ S` after the template's head), otherwise as any expression; the
printer writes the defining form only when the reader gives the body back.

<div class="lean-decl" id="Esm.Document.Math.defLatexText">
<div class="lean-decl-head"><span class="lean-kind">def</span> <a class="lean-name" href="#Esm.Document.Math.defLatexText" title="Esm.Document.Math.defLatexText"><code>defLatexText</code></a> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripLatex.lean#L52-L55">source</a></div>

```lean
def defLatexText (S : Sym) (b : Json) : Option (List Char)
```

The Latex text of a template body in its defining form: the defining form of the
stand-in equation `y = b` ([`defEq`](/generated/document-formats/esm-document-math-print#Esm.Document.Math.defEq)), without the `y`, with `\coloneqq` for `=`.

</div>

<div class="lean-decl" id="Esm.Document.Math.parseLatexBody">
<div class="lean-decl-head"><span class="lean-kind">def</span> <a class="lean-name" href="#Esm.Document.Math.parseLatexBody" title="Esm.Document.Math.parseLatexBody"><code>parseLatexBody</code></a> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripLatex.lean#L58-L67">source</a></div>

```lean
def parseLatexBody (S : Sym) (s : String) : Option Json
```

Read a template body: an expression, or the defining form (`_s \coloneqq …, s ∈ S`).

</div>

<div class="lean-decl" id="Esm.Document.Math.printLatexBody">
<div class="lean-decl-head"><span class="lean-kind">def</span> <a class="lean-name" href="#Esm.Document.Math.printLatexBody" title="Esm.Document.Math.printLatexBody"><code>printLatexBody</code></a> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripLatex.lean#L71-L77">source</a></div>

```lean
def printLatexBody (S : Sym) (b : Json) : String
```

The Latex text of a template body: in the defining form when it has one that reads
back, otherwise as any expression.

</div>

<div class="lean-decl lean-theorem" id="Esm.Document.Math.parseLatexBody_printLatexBody">
<div class="lean-decl-head"><span class="lean-kind">theorem</span> <a class="lean-name" href="#Esm.Document.Math.parseLatexBody_printLatexBody" title="Esm.Document.Math.parseLatexBody_printLatexBody"><code>parseLatexBody_printLatexBody</code></a> <span class="lean-badge lean-badge-proved" title="no sorry or admit in the proof or anywhere in the Lean package, and no axiom">proved</span> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripLatex.lean#L80-L93">source</a></div>

```lean
theorem parseLatexBody_printLatexBody (S : Sym) (b : Json) (hb : isE b = true) :
    parseLatexBody S (printLatexBody S b) = some b
```

The round trip of a template body.

</div>
