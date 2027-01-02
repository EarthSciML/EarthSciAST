# Stepped `faq` Ranges (`faq_stepped_ranges`)

What a `faq` range written with three integers iterates. Normative text is
esm-spec §4.3.1 (`ranges`: `[start, step, stop]`); the runner contract is
`CONFORMANCE_SPEC.md` §5.45 and the shared [`../README.md`](../README.md)
adapter discipline.

This tier is one of the **inline-test** family: its fixtures are documents that
carry their own §6.6 `tests` blocks, and each binding runs them through its OWN
inline-test runner under a NAMED compiler. It is driven by
`scripts/run-inline-tests-conformance.py`.

## Why it exists

The three integers are `start`, `step`, `stop`, in that order. Rust read them as
`start`, `stop`, `step` and then iterated every integer from the first to the
second, so the sum of `k` over `[1, 2, 5]` was 3 instead of 9, with no
diagnostic. No shared fixture evaluated a stepped range.

## What is pinned

* **The values.** The symbol takes `start`, `start + step`, … and never passes
  `stop`: `[1, 2, 6]` is 1, 3, 5. A negative step descends. A stop on the wrong
  side of the start leaves no value, and the reduction is its identity.
* **The body.** Every read of the symbol in `expr`, in `filter`, in a subscript
  and in a nested `faq` is the stepped value. A nested `faq` that rebinds the
  symbol has its own.
* **The output axis.** An output axis over a stepped range has one element per
  value, numbered `1..n`; the body still reads the value.
* **The join key.** A `join.on` key naming the symbol compares its values.
* **A derivative's indexed left-hand side.** `D(index(w, k))` writes the cells
  `k` names.

A step of 0 names no sequence. Julia, Python and Rust each refuse it at build,
with different errors, so it is not pinned here.

## Shape

| Comparison | Shape (see [`../README.md`](../README.md)) |
|---|---|
| each binding's `actual` vs the document's `expected`, by the runner's own §6.6.3 predicate | **reference-comparing**: the authored values are sums and products of small integers, computed outside every binding |
| each binding's `actual` vs `golden/<id>.json` | **reference-comparing**: the golden is the Lean model's, and the Julia `interpreter`'s for `stepped_derivative_lhs`, which integrates in time |
| Rust / Python `actual` vs the golden | additionally **cross-binding-agreeing** |

## The fixtures

| Fixture | Position |
|---|---|
| `stepped_reductions` | contracted symbols: the body, a gather, a filter, two symbols, a nested `faq` that reads or rebinds the symbol |
| `stepped_output_axes` | output axes, one and two, ascending and descending, beside a stepped contraction, and read inline through `index` |
| `stepped_join_keys` | `join.on` keys: one side stepped, both, descending, negative values, against an index set |
| `stepped_derivative_lhs` | two derivative equations over interleaved stepped ranges |
| `stepped_definition_body` | a definition whose parameters are the step and the stop |
| `stepped_ragged_parent` | a stepped symbol that is the parent (`of`) of a ragged range |

## Named exclusions

* `stepped_ragged_parent` in Rust, both compilers: refused with
  `unsupported_construct`. Rust lowers a stepped range to its positions and
  rewrites each read of the symbol, and a ragged range's `of` holds a name, not
  an expression.
* `stepped_derivative_lhs` in the Lean model, which does not integrate, and
  `stepped_definition_body`, whose model declares `operators`.

## Running it

```bash
python3 scripts/run-inline-tests-conformance.py \
    --manifest tests/conformance/faq_stepped_ranges/manifest.json --self-test

EARTHSCI_INLINE_TESTS_ADAPTER_JULIA="julia pkg/EarthSciAST.jl/scripts/inline_tests_adapter.jl" \
  python3 scripts/run-inline-tests-conformance.py \
    --manifest tests/conformance/faq_stepped_ranges/manifest.json \
    --bindings julia --compiler native
```
