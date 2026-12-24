# Simplification conformance corpus

The simplification document pass (esm-libraries-spec §2.5.14,
"Simplification") rewrites expressions by a fixed table of exact rules: every
rewritten expression evaluates to the bits the expression as written evaluates
to, except that a NaN may have another sign or payload. Every binding exposes
the rewrite over resolved document JSON as `simplify_expressions(doc)`, which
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
- Entries in `fixtures` also build with the pass on and with it off, and the
  two builds give the same bits for every result that is not NaN.

`forms.esm` holds every rule (one equation per case, named for it, its
description saying what the rule makes of it), the cases each rule leaves as
written (an inexact literal fold, an `ifelse` in a shape-sensitive position, a
dropped branch holding an `id`, a condition that can fault), a conditional
in a gather's subscript, decided because every operand is a loop symbol or a
literal and kept when one is a name that could be an array, a quotient under
`floor` in a gather's subscript that keeps its negation (an integer subscript
reads `floor(a / b)` as one rounded division), a computed dividend over literal
1 under `floor` and `ceil`, which drops the division, and an operator
call whose definition body is simplified while its binding retains its
computed form. `rounded_range.esm` holds quotients under `floor` at the
edges of the signed 64-bit range: a fold applies only when its literal operands
and its result lie in [-2^63, 2^63). `keeps.esm` holds rewrites the pass
does not make because they would change a value at some input (`x + 0`,
`x * 0`, `x - x`, a negation moved out of a sum), regroup a fold, or need a
shape.

`pending_shape_overload.esm` uses `div(F * 1)` to select the fallback
overload. Its input is also its golden because the call must be resolved
before the JSON pass can simplify it. The build resolves the call before
running the pass.

`pending_mount.esm` is a JSON-only case. Its receiver supplies `read_cell`
through a file reference, so the pass must keep the computed argument intact
until mounting and resolution. Julia's tree-walk compiler rejects the computed
array binding in this transform. The flatten corpus pins how every binding
resolves the call (`transform_for_a_mounted_receiver`).

Runners: Rust `pkg/earthsci-ast-rs/tests/simplification_conformance.rs`,
Julia `pkg/EarthSciAST.jl/test/conformance_simplification_test.jl`, Python
`pkg/earthsci-ast-py/tests/test_conformance_simplification.py`.
