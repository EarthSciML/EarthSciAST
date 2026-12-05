---
title: "The Typst math round trip, at the string level"
type: lean
lean_module: "Esm.Document.Math.RoundTripTypst"
weight: 18
---

<p class="lean-meta">Lean module <code>Esm.Document.Math.RoundTripTypst</code>, <a href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripTypst.lean"><code>formal/Esm/Document/Math/RoundTripTypst.lean</code></a> at <code>dd8f188f6f84</code><br>Imports <a href="/generated/document-formats/esm-document-math-toktypst"><code>Esm.Document.Math.TokTypst</code></a></p>

Two printers: [`printTypst`](#Esm.Document.Math.printTypst) writes an expression (an `==` at its top is a comparison, as
in an event's condition, and prints as any expression does), and [`printTypstEqn`](#Esm.Document.Math.printTypstEqn) writes
the expression an equation is printed as ([`Source.eqExpr`](/generated/document-formats/esm-document-source-equation#Esm.Document.Source.eqExpr)), an equation `x = faq` with
output indices in its defining form `x_s = …, s ∈ S` ([`Math.print`](/generated/document-formats/esm-document-math-print#Esm.Document.Math.print)). The one reader
takes both back.

<div class="lean-decl" id="Esm.Document.Math.printTypst">
<div class="lean-decl-head"><span class="lean-kind">def</span> <a class="lean-name" href="#Esm.Document.Math.printTypst" title="Esm.Document.Math.printTypst"><code>printTypst</code></a> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripTypst.lean#L18-L19">source</a></div>

```lean
def printTypst (S : Sym) (e : Json) : String
```

The Typst math spelling of an expression under the symbol table `S`.

</div>

<div class="lean-decl" id="Esm.Document.Math.printTypstEqn">
<div class="lean-decl-head"><span class="lean-kind">def</span> <a class="lean-name" href="#Esm.Document.Math.printTypstEqn" title="Esm.Document.Math.printTypstEqn"><code>printTypstEqn</code></a> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripTypst.lean#L23-L24">source</a></div>

```lean
def printTypstEqn (S : Sym) (e : Json) : String
```

The Typst math spelling of an equation's expression (`==(lhs, rhs)`) under the symbol
table `S`: in its defining form when it has one.

</div>

<div class="lean-decl" id="Esm.Document.Math.parseTypst">
<div class="lean-decl-head"><span class="lean-kind">def</span> <a class="lean-name" href="#Esm.Document.Math.parseTypst" title="Esm.Document.Math.parseTypst"><code>parseTypst</code></a> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripTypst.lean#L27-L28">source</a></div>

```lean
def parseTypst (S : Sym) (s : String) : Option Json
```

Read Typst math under the symbol table `S`.

</div>

<div class="lean-decl lean-theorem" id="Esm.Document.Math.parseTypst_printTypst">
<div class="lean-decl-head"><span class="lean-kind">theorem</span> <a class="lean-name" href="#Esm.Document.Math.parseTypst_printTypst" title="Esm.Document.Math.parseTypst_printTypst"><code>parseTypst_printTypst</code></a> <span class="lean-badge lean-badge-proved" title="no sorry or admit in the proof or anywhere in the Lean package, and no axiom">proved</span> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripTypst.lean#L33-L38">source</a></div>

```lean
theorem parseTypst_printTypst (S : Sym) (e : Json) (he : isE e = true) :
    parseTypst S (printTypst S e) = some e
```

The Typst round trip: every well-formed expression reads back from its Typst
spelling, under every symbol table (collisions included: the printer switches the
names involved to the explicit form).

</div>

<div class="lean-decl lean-theorem" id="Esm.Document.Math.parseTypst_printTypstEqn">
<div class="lean-decl-head"><span class="lean-kind">theorem</span> <a class="lean-name" href="#Esm.Document.Math.parseTypst_printTypstEqn" title="Esm.Document.Math.parseTypst_printTypstEqn"><code>parseTypst_printTypstEqn</code></a> <span class="lean-badge lean-badge-proved" title="no sorry or admit in the proof or anywhere in the Lean package, and no axiom">proved</span> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripTypst.lean#L41-L46">source</a></div>

```lean
theorem parseTypst_printTypstEqn (S : Sym) (e : Json) (he : isE e = true) :
    parseTypst S (printTypstEqn S e) = some e
```

The Typst round trip of an equation's expression, its defining form included.

</div>

## A template body

A template's body prints in the defining form when it is a `faq` with output indices that
has one (`_s := …, s ∈ S` after the template's head), otherwise as any expression; the
printer writes the defining form only when the reader gives the body back.

<div class="lean-decl" id="Esm.Document.Math.defTypstText">
<div class="lean-decl-head"><span class="lean-kind">def</span> <a class="lean-name" href="#Esm.Document.Math.defTypstText" title="Esm.Document.Math.defTypstText"><code>defTypstText</code></a> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripTypst.lean#L56-L59">source</a></div>

```lean
def defTypstText (S : Sym) (b : Json) : Option (List Char)
```

The Typst text of a template body in its defining form: the defining form of the
stand-in equation `y = b` ([`defEq`](/generated/document-formats/esm-document-math-print#Esm.Document.Math.defEq)), without the `y`, with `:=` for `=`.

</div>

<div class="lean-decl" id="Esm.Document.Math.parseTypstBody">
<div class="lean-decl-head"><span class="lean-kind">def</span> <a class="lean-name" href="#Esm.Document.Math.parseTypstBody" title="Esm.Document.Math.parseTypstBody"><code>parseTypstBody</code></a> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripTypst.lean#L62-L71">source</a></div>

```lean
def parseTypstBody (S : Sym) (s : String) : Option Json
```

Read a template body: an expression, or the defining form (`_s := …, s ∈ S`).

</div>

<div class="lean-decl" id="Esm.Document.Math.printTypstBody">
<div class="lean-decl-head"><span class="lean-kind">def</span> <a class="lean-name" href="#Esm.Document.Math.printTypstBody" title="Esm.Document.Math.printTypstBody"><code>printTypstBody</code></a> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripTypst.lean#L75-L81">source</a></div>

```lean
def printTypstBody (S : Sym) (b : Json) : String
```

The Typst text of a template body: in the defining form when it has one that reads
back, otherwise as any expression.

</div>

<div class="lean-decl lean-theorem" id="Esm.Document.Math.parseTypstBody_printTypstBody">
<div class="lean-decl-head"><span class="lean-kind">theorem</span> <a class="lean-name" href="#Esm.Document.Math.parseTypstBody_printTypstBody" title="Esm.Document.Math.parseTypstBody_printTypstBody"><code>parseTypstBody_printTypstBody</code></a> <span class="lean-badge lean-badge-proved" title="no sorry or admit in the proof or anywhere in the Lean package, and no axiom">proved</span> <a class="lean-src" href="https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/formal/Esm/Document/Math/RoundTripTypst.lean#L84-L97">source</a></div>

```lean
theorem parseTypstBody_printTypstBody (S : Sym) (b : Json) (hb : isE b = true) :
    parseTypstBody S (printTypstBody S b) = some b
```

The round trip of a template body.

</div>
