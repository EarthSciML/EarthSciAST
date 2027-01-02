# Scalar Operator Semantics (`scalar_operator_semantics`)

What each **scalar operator** of esm-spec §9.2's evaluable core COMPUTES,
pinned once for every binding. Normative text is `CONFORMANCE_SPEC.md` §5.45.4;
the runner contract is `CONFORMANCE_SPEC.md` §5.45 and the shared
[`../README.md`](../README.md) adapter discipline.

This tier is one of the **inline-test** family: its fixtures are documents that
carry their own §6.6 `tests` blocks, and each binding runs them through its OWN
inline-test runner under a NAMED compiler. It is driven by
`scripts/run-inline-tests-conformance.py`.

## Why it exists

The operator VOCABULARY is named in esm-spec §9.2 and its tier membership is
gated by the registry corpus. What nothing shared said is what any of it is
**worth**. `sign(0)` is `0`, not `+1`. `7/2` is `3.5`, not `3`. A false
comparison is `0.0`, not the second operand. `atan2`'s argument order is
`(y, x)`. `log` is natural. Each binding pinned all of that privately, against
its own evaluator, in its own vocabulary:

| Binding | Where it was pinned | Against what |
|---|---|---|
| Julia | `test/tree_walk_test.jl` testsets 1–5 | `build_evaluator` over hand-built AST nodes |
| Rust | `tests/interpret.rs` | `interpret()` over a `ResolvedExpr` tree |
| Python | `tests/test_simulation_scalar_ops.py` | `_expr_to_sympy` unit conversions |

Three private op tables and no cross-binding gate is exactly the shape in which
two bindings disagree for a year and nothing notices. Authoring the rules as ONE
document that every binding evaluates is what closes it — and it found three real
divergences on its first run (see **Named exclusions** below).

## Shape

| Comparison | Shape (see [`../README.md`](../README.md)) |
|---|---|
| each binding's `actual` vs the document's `expected`, by the runner's own §6.6.3 predicate, and the binding's `passed` agreeing with it | **reference-comparing** — the authored value is arithmetic, computed outside every binding |
| each binding's `actual` vs `golden/<id>.json` | **reference-comparing** — the golden is the Julia `interpreter`'s, and the Lean model's for `nan_extrema` |
| Rust / Python `actual` vs the golden | additionally **cross-binding-agreeing** |

## The fixture, and why it is algebraic

`scalar_operator_semantics.esm` declares one **observed** per operator, whose
operands are declared **parameters** rather than folded literals, and asserts
every one at a single static evaluation (`CONFORMANCE_SPEC.md` §5.43). There is
one integrated state, `probe`, so that a trajectory harness has a trajectory;
nothing else in the document carries an integrator's error, which is why the
golden band here is the `algebraic` class (`§5.38.2`) rather than a trajectory
tier's.

Non-vacuity is structural, in three places:

* every operand is a **parameter**, and a second test
  (`operator_values_under_overrides`) re-asserts a subset under
  `parameter_overrides`. A binding that folded the declared defaults at build
  time and ignored the overrides lands on the first test's numbers and fails.
* `time_value` asserts the bare name `t` at **3.5**, not at the span start, so
  a runner that evaluates every assertion at `t0` cannot pass it (§5.43).
* `arctangent_quadrant` asserts `atan2(1, -3)`, whose value separates the
  argument order that `atan2(1, 1)` cannot.

## The angle fixture

`angle_array_element.esm` pins the array-element half of esm-spec §4.8.3's
angle conversion: a circular function whose argument is an element of an array
declared in `deg` receives that element in radians, exactly as it would a bare
`deg` variable. Julia, Python, Go and TypeScript read the argument's unit with
the checker's rules, which have none for `index` or `faq` (§4.8.4), so their
flatten pass left `cos(index(lat, i))` unconverted, and Julia and Python
evaluated cos(60 radians) = −0.952 where 0.5 is right. The fixture asserts, per
cell and against the arithmetic rather than a binding:

* `cos` of an element of a `deg` parameter, over [0, 60, 90]°;
* `sin` of an element of an observed that an `faq` defines in `deg`;
* `sin` of each element inside a reducing `faq` body, summed (1 + √3/2);
* the `rad` control, the same angles declared in radians, which must NOT be
  converted: it tells "the scale is applied" apart from "applied twice".

The scalar half is `tests/simulation/angle_units_degrees.esm`, pinned by each
binding's own transcendental-scale tests.

## The fold-order fixture

`nary_fold_order.esm` pins esm-spec §4.2's order of an n-ary `+` and `*`: the
left fold of the operands in the order written. Its values are chosen so that no
other order or grouping reaches the expected bits, and it asserts at zero
tolerance:

* `+(1e16, -1e16, 1)` over parameters is `1`, and `0` in every other order;
  the parameter names sort in a different order from the one written;
* `0.1 + 0.2 + 0.3` and `0.1 * 3 * 0.3` each differ in the last bit from the
  other groupings, and a second test swaps the outer operands by override;
* a sum of literals, and literals after a variable, which a simplifier may not
  fold out of turn;
* `(a + b) + c` and `a + (b + c)`, which are one canonical expression with two
  values: a binding that shares one computed value between them, or evaluates
  the sorted canonical form, fails one of them.

## The exact-quotient fixture

`exact_quotient.esm` pins operations with a jump at a quotient that binary64
holds exactly: `floor`, `ceil`, `>=`, `==` and a subscript, each of
`x / 3600000` at 2000 whole hours in milliseconds, and `floor(log10(x))` at
whole powers of ten. A compiler that rewrites `x / c` to `x * (1/c)` gives a
number just below or above the whole one for many of them, and the operation
then answers one out, an error no tolerance should admit. The assertions are
counts of wrong answers, so every one is known without a division.

## NaN, infinities and signed zeros

Three fixtures have answers a document's `expected` cannot state. Their
manifest entries declare each value and verdict in `cases`
(`CONFORMANCE_SPEC.md` §5.45.7), so most of their assertions fail by design:

* `ieee_special_values.esm`: the poles, overflows and out-of-domain operands of
  `log`, `log10`, `sqrt`, `sin`, `cos`, `tan` and `^`, whose results are IEEE
  754 / C99 Annex F's (esm-spec §4.2);
* `signed_zero_literals.esm`: a `-0.0` literal, alone and as an element of an
  inline table, keeps its sign, and `1/(p * -0.0)` and `1/(p * 0.0)` are two
  values in one document;
* `empty_reduction_identities.esm`: a scalar `faq` over no term is its
  semiring's additive identity, over an empty range and over a join no pair of
  members satisfies.

Each also integrates `count`, whose tendency is the number of those values the
right-hand side reads as declared, so a binding that evaluates an observed one
way for the assertion and another way inside the right-hand side fails there.

## Named exclusions

The tier found **three disagreements on its first run**, and each contested
operator was split into a fixture of its own so that an exclusion cost the
sibling fixture's 84 assertions — 70 operators, plus the `t` row, the override
arm and the integrated state — nothing.

| Fixture | Binding / compilers | What it was | Fixed by |
|---|---|---|---|
| `boolean_literal_false` | julia / `interpreter`, `native` | Julia's tree-walk evaluator carried a rule for the `true` literal op and **none** for `false` (`unevaluable_operator`) | issue #460 |
| `boolean_literal_false` | rust / `interpreter`, `native` | Rust classed `false` as a REWRITE TARGET and refused it before evaluation (`unlowered_operator`) | issue #461 |
| `pow_alias` | rust / `interpreter`, `native` | Rust classed `pow` as a rewrite target; Julia and Python evaluated it, to the same number `^` gives (`unlowered_operator`) | issue #461 |
| `boolean_literal_true` | rust / `native` | Rust's strict `native` had no wholesale lowering for the `true` leaf; its `interpreter` ran it (`compiler_refused_rule`) | issue #462 |

All three are fixed, so the ledger is **empty** for those bindings and every
fixture is required under `interpreter` and `native` in all three, and under
`jax` in Python.
`boolean_literal_false` carries a golden minted from the Julia `interpreter`
like the others. `esm-spec.md` §4.2 lists both literals and both power
spellings, so the vocabulary the bindings now agree on is the one the spec
states. The split fixtures stay: `pow_alias` beside the sibling fixture's
`^(2, 3) = 8` is what pins that the two spellings agree.

`pow` and `neg` are now **deprecated** (esm-spec §4.2 "Deprecated ops"): a
loader rewrites `pow` to `^` and `neg` to unary `-`, with the warning
`deprecated_op`. The rest of the corpus was migrated off both spellings;
`pow_alias.esm` and the `negated` observed of `scalar_operator_semantics.esm`
are kept on purpose, as the documents that pin that a deprecated spelling still
loads and evaluates to its replacement's value.

The manifest records a refusal as a **named exclusion**: it is reported with
the binding, the compiler and the code on every run, and it is green only
because the ledger names it. If a binding gains the rule, the runner prints a
"stale exclusion" note rather than failing the binding that got better, and the
entry is then trimmed by hand and `required` widened — exclusions only go away.
A Julia or Rust `native` exclusion must carry an out-of-scope code (`unsupported_construct`,
`unlowered_operator`; `API_SPEC.md` §5.8) or exclude the interpreter too; any
other is a manifest error.

## Running it

```bash
python3 scripts/run-inline-tests-conformance.py \
    --manifest tests/conformance/scalar_operator_semantics/manifest.json --self-test

EARTHSCI_INLINE_TESTS_ADAPTER_JULIA="julia pkg/EarthSciAST.jl/scripts/inline_tests_adapter.jl" \
  python3 scripts/run-inline-tests-conformance.py \
    --manifest tests/conformance/scalar_operator_semantics/manifest.json \
    --write-golden --bindings julia --compiler interpreter
```

## What did NOT move here, and why

The per-binding op-table tests keep everything that is not a value claim a
document can make:

* the **refusals**: `grad` is refused before evaluation,
  `unevaluable_operator` names the op, a structural `D` handed to a
  single-expression evaluation is refused rather than answered `0`. Those are
  diagnostics with a code, and `tests/conformance/unevaluable_operator/` and
  `unsupported_construct/` are where they belong. (Rust:
  `tests/evaluate_leaf_ops.rs`, through the public `evaluate`.)
* the inverse-trigonometric and hyperbolic leaves, already gated by
  `tests/conformance/inverse_trig/`, and the SCALAR degree/radian scale rule,
  already pinned by each binding's transcendental-scale tests against
  `tests/simulation/angle_units_degrees.esm`. This tier does not duplicate
  them; `angle_array_element` covers only the array-element half (above).
