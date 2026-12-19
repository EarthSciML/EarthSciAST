# Power-lowering conformance corpus

The power-lowering document pass (esm-libraries-spec §2.5.14, "Power
lowering") replaces a power whose exponent is a numeric literal `c`, with `2c`
an integer and `1 <= |2c| <= 8`, by multiplications, a division, a square
root and an absolute value, in one fixed form per exponent. Every binding
exposes the rewrite over a document's JSON as `lower_powers(doc)`, which
returns the rewritten document and how many powers it rewrote. This corpus
pins that function, so every binding rewrites every power the same way and
compiles the same tree.

## Contract

For each entry of `manifest.json`:

- A fixture with a `golden` key: `lower_powers(input)` deep-equals the golden
  (dictionary key order free, numbers by value) and its count equals
  `fired`. Lowering the golden again returns it unchanged with a count of 0
  (the pass is idempotent), and the input document is not mutated.
- A fixture with `"fires": false`: `lower_powers(input)` returns the input
  unchanged with a count of 0.

`forms.esm` holds every exponent the pass rewrites (±1/2 to ±4, and `2.0`
spelled as a float), every exponent it keeps (`0.25`, `4.5`, `-4.5`, `5`, `0`,
a quotient, a negation, a parameter, an array read, a `const` node), a
computed base, powers nested in a base and in an exponent, a power in an
operator call's bindings and in the operator's body, in an `faq` body and
under an `ifelse`. `array_gather.esm` indexes an inline constant array raised
to the first power at an out-of-bounds subscript. `keeps.esm` holds only powers
the pass keeps.

Runners: Rust `pkg/earthsci-ast-rs/tests/power_lowering_conformance.rs`,
Julia `pkg/EarthSciAST.jl/test/conformance_power_lowering_test.jl`, Python
`pkg/earthsci-ast-py/tests/test_conformance_power_lowering.py`.
