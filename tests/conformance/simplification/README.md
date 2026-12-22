# Simplification conformance corpus

The simplification document pass (esm-libraries-spec §2.5.14,
"Simplification") rewrites expressions by a fixed table of exact rules: every
rewritten expression evaluates to the bits the expression as written evaluates
to, except that a NaN may have another sign or payload. Every binding exposes
the rewrite over a document's JSON as `simplify_expressions(doc)`, which
returns the rewritten document and how many times a rule applied. This corpus
pins that function, so every binding rewrites every expression the same way.

## Contract

For each entry of `manifest.json`:

- A fixture with a `golden` key: `simplify_expressions(input)` deep-equals the
  golden (dictionary key order free, numbers by value) and its count equals
  `fired`. Simplifying the golden again returns it unchanged with a count of 0
  (the pass is idempotent), and the input document is not mutated.
- A fixture with `"fires": false`: `simplify_expressions(input)` returns the
  input unchanged with a count of 0.
- Every fixture builds with the pass on and with it off, and the two builds
  give the same bits for every result that is not NaN.

`forms.esm` holds every rule (one equation per case, named for it, its
description saying what the rule makes of it), the cases each rule leaves as
written (an inexact literal fold, an `ifelse` on the value path, a dropped
branch holding an `id`, a condition that can fault), an operator call whose
binding and whose definition's body are simplified, and an expression template
whose `match` pattern is left as written. `keeps.esm` holds rewrites the pass
does not make because they would change a value at some input (`x + 0`,
`x * 0`, `x - x`, a negation moved out of a sum), regroup a fold, or need a
shape.

Runners: Rust `pkg/earthsci-ast-rs/tests/simplification_conformance.rs`,
Julia `pkg/EarthSciAST.jl/test/conformance_simplification_test.jl`, Python
`pkg/earthsci-ast-py/tests/test_conformance_simplification.py`.
