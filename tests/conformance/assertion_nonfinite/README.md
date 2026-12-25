# Non-Finite Assertion Actuals (`assertion_nonfinite`)

What an inline assertion's verdict is when the value it computed is NaN or an
infinity. The rule is esm-spec §6.6.3's: finiteness is judged before tolerance,
so such a value fails against every finite `expected`. Normative text is
`CONFORMANCE_SPEC.md` §5.20.

This is one of the **inline-test** tiers (`CONFORMANCE_SPEC.md` §5.45): each
binding runs the fixture's own `tests` block through its own inline-test runner
under a named compiler, and `scripts/run-inline-tests-conformance.py` grades
the report. It differs from its siblings in that most of its assertions are
meant to fail. The manifest's `cases` (§5.45.7) declare, for each of those, the
value every binding must compute and `passed: false`.

## The fixture

`nonfinite_actual.esm` squares, negates and zeroes a const array of `1e200`:

| Variable | Value | Assertions |
|---|---|---|
| `pos` | +Infinity | 1–4: asserted to be 42, 0, 1e308, and 0 within `abs: 1e300`. They contradict each other, so a binding that passes several compares nothing |
| `neg` | -Infinity | 5: the sign agrees with `expected` and the verdict is still a failure |
| `nanv` | NaN | 6 |
| `fin` | 1e200 | 7 passes and 8 fails, so a binding that failed (or passed) every assertion is red |

Assertion 7 is an ordinary one: it is held to the document and the golden and
needs no case.

A document cannot write an infinite `expected`. That boundary, where the same
infinity matches and the opposite one does not, is `assertion_tolerance`'s
(§5.37) and each binding's own predicate test's.

## Running it

```bash
python3 scripts/run-inline-tests-conformance.py \
    --manifest tests/conformance/assertion_nonfinite/manifest.json --self-test

EARTHSCI_INLINE_TESTS_ADAPTER_JULIA="julia pkg/EarthSciAST.jl/scripts/inline_tests_adapter.jl" \
  python3 scripts/run-inline-tests-conformance.py \
    --manifest tests/conformance/assertion_nonfinite/manifest.json \
    --bindings julia --compiler native
```
