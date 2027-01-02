# Seeded differential testing

Build `formal/.lake/build/bin/esm-lean` with `lake build`, then run from the
repository root in a Python environment with the binding and Hypothesis.

```sh
python -m pip install './pkg/earthsci-ast-py[simulate]' hypothesis==6.170.17
python scripts/difftest/scalar.py --seed 20261026 --cases 200
```

Each scalar case is an ESM document with one static observation. Lean calls the
same AST evaluator as `static-assertions`, and Python calls its public inline
test runner using the native compiler. The optional Julia and Rust participants
also use their native compilers. TypeScript and Go have no simulator, so their
participants evaluate the observed variable's defining equation with the
binding's public scalar evaluator. The driver compares actual results
and ignores the inline assertion's placeholder expectation. Arithmetic,
comparisons, logical operations, extrema, conditionals and `sqrt` use bit
comparison. Two NaNs agree for propagation checks, with any sign or payload.

The scalar generator varies tree shape, arity, and parameters. Its inputs include
subnormals, zero, values near integer and binary64 boundaries, and moderate
values at which the elementary functions are finite and inexact. Unary
negation constructs negative zero from integer zero, so the result survives
the canonical number rule that normalizes integral-valued input floats.
Arithmetic can produce infinities and NaNs from finite inputs. The sweep
reports operation and edge coverage. Agreement here covers
the generated static slice. Angle conversion and validator diagnostics have
separate test surfaces.

## Outcomes

`scalar.py` compares the values of valid, simple documents. `outcome.py` draws
documents of other kinds, valid and invalid, and compares what each participant
makes of them:

- whether it accepts the document when it loads, validates and flattens it,
- the error codes, and the path and variable each error names,
- the document it saves,
- the values of the inline tests, where it can run them, and
- whether it answers within the time limit.

```sh
python scripts/difftest/outcome.py --cases 300 \
  --adapter 'julia=julia --project=formal/.lake/difftest-julia scripts/difftest/outcome_julia.jl' \
  --adapter 'rust=pkg/earthsci-ast-rs/target/debug/earthsci-outcome-adapter-rust' \
  --adapter 'typescript=node scripts/difftest/outcome_typescript.mjs' \
  --adapter 'go=formal/.lake/esm-outcome-difftest'
```

`outcome_cases.py` holds the generators, one family for each part of the spec.
`--family NAME` runs one of them. Lean is the reference where it models the
document, and the most common answer elsewhere. Comparing participants cannot
show a mistake that they all make, so a family also states whether a document is
valid where the spec plainly decides it.

A difference has a signature such as `cycles/accepts:go:observed_cycle`: the
family, the kind of difference, the participant, and the codes concerned.
Any difference fails the run. `known_disagreements.json` lists the signatures of
those already found, with a summary and a document that shows them, and the run
reports them apart from new ones. It writes the new ones, shrunk, to
`conformance-results/outcomes.json`. It also names a known one that its document
no longer shows: remove that signature with the fix, and add a shared fixture.

**Do not narrow a generator to avoid a known difference.** List it instead. To
list every new difference of a run, pass `--record` and then write their
summaries. The list need not be complete: the nightly workflow draws other
documents each time, and finding what is missing is its purpose.

## Elementary functions

The generator also draws `exp`, `log`, `log10`, `sin`, `cos`, `tan`, `atan2`,
`^` (with computed exponents or parameters holding small exponents) and
`sqrt`, the functions the Lean evaluator computes with the platform math
library. The power-lowering conformance fixtures cover the separate rewrite
of small literal exponents. Only `sqrt` is
correctly rounded. The others are within one ulp of the correctly rounded
result, so two bindings' results may differ (esm-spec §4.2 "Accuracy"), and
they cannot be compared bit for bit. A bound on the final result does not work either: one step in `exp`
feeding `exp(a) - b` can change the result by any relative amount.

Each application therefore defines its own variable (`lib_1 = exp(a)`,
`result = lib_1 - b`), and every variable is an assertion. The comparison runs
in two parts:

1. If a participant's values of these variables equal Lean's, every value must
   equal Lean's bit for bit.
2. Otherwise Lean evaluates the document again with that participant's values
   substituted for each reference to a function variable. Each function variable
   keeps its own equation, so Lean computes the function at the participant's
   operands. The participant's function results must then be within the
   allowed number of binary64 steps of those values. Every other variable must
   agree bit for bit with Lean's re-evaluation.

The exact operations are thus checked bit for bit on the participant's own
function results, however badly conditioned they are. Only the function
results get a tolerance. The driver refuses a document that places a
function anywhere else.

The allowed number of steps is `0` for `sqrt`, `POW_STEPS` (12) for `^` and
`LIBM_STEPS` (one) for the others. The spec lets each binding's result of
these functions be one step from the correctly rounded value (esm-spec §4.2
"Accuracy", ruled under `formal/QUESTIONS.md` Q-119), so two bindings may be
two steps apart, and `^` 10 steps, so 20 between two bindings. The driver's
bounds are tighter and cover the paths measured instead: every difference
seen between a participant and glibc in the other functions has been one
step, and for `^` the Rust XLA lane's spelled-out powers reach 8, glibc 1 and
Julia 2. A sweep that trips the one-step bound without breaking the spec's
two would show up as a disagreement to look at, not a conformance failure.

Go's `math.Pow`, `math.Sin`, `math.Cos` and `math.Tan` are exempt from these
bounds (CONFORMANCE §5.5.8, Q-123: the Go binding validates documents and is
not meant to run models): `math.Pow` is up to 128 steps off,
and the circular functions reduce their argument too imprecisely (`sin(π)` is
7 steps off, `tan(1e22)` 2). A document that uses `^`, `sin`, `cos` or `tan`
is not sent to a participant named `go` (`EXEMPT` in `scalar.py`), in a
sweep and in a replay alike; the summary counts those documents. The Go
binding's own `exp`, `log`, `log10` and `atan2` replace the standard
library's, which were wrong at subnormal arguments, near overflow and in the
sign of `atan2`.
The Lean model's `Bin64` instance rounds the real function once, which is an
idealisation, and the executable evaluator calls glibc. A NaN against a
number never agrees. Infinities and signed zeros must match exactly when
compared with another infinity or zero, respectively, and infinity never
agrees with a finite value.

At a pole, on overflow and outside their real domain these functions return
the IEEE 754 / C99 Annex F values (esm-spec §4.2, ruled under Q-120), so the
generator draws operands anywhere and every participant's values are
compared; an error from a participant is a disagreement. The sweep reports
`re-evaluated` for each group of assertions at a common test and sample time
that Lean evaluated again with a participant's function results.

`sign` is drawn with the exact operations: a zero returns itself and NaN
stays NaN (esm-spec §4.2, Q-121).

Pass `--shaped` to generate documents with static arrays. The shaped sweep
allocates cases across seven families and compares every cell of the result.
It covers filtered `faq` reductions with `+`, `*`, `min` and `max`, indirect
gathers, transpose, reshape, concat, scalar broadcast of `+`, `-`, `*`, `min`
and `max`, and overlapping `makearray` regions. Cases vary interval extents
from one to four. Transpose is tested as a bare array definition, including
singleton axes. The reshape and concat cases start at extent two and observe
each transformed cell through a literal gather. The shaped results compare
exactly in binary64, including the sign of zero.

Array cells are small integers or edge values: NaN, both infinities, negative
zero, the smallest subnormals and normals of both signs, and the largest
double. JSON cannot spell the first four, so an array holding one of them is
the `broadcast` of `/` over a numerator array and a denominator array
(`0/0`, `±1/0`, `0/-1`). The filters (`>`, `<=`, `!=`) and reductions see these
cells, so NaN is excluded by some filters and admitted by `!=`. Transposes,
reshapes and concatenations carry them through.

Each participant stays alive for the sweep. Use `--adapter NAME=COMMAND` to
add a participant. `--timeout` bounds each complete request and response.
Each input line is a JSON object with `document` and
`requests` fields. Requests identify inline assertions by `test_id` and
one-based `assertion_idx`. The response line has `values` in request order,
encoded as decimal strings containing the unsigned binary64 bits, or an
`error` string. Write diagnostics to standard error.

For an additional Julia comparison, use an environment containing the local
`EarthSciAST` package, `JSON3`, and `OrdinaryDiffEqTsit5`.

```sh
julia --project=formal/.lake/difftest-julia -e \
  'using Pkg; Pkg.develop(path="pkg/EarthSciAST.jl"); Pkg.add(["JSON3", "OrdinaryDiffEqTsit5"])'
python scripts/difftest/scalar.py --timeout 300 \
  --adapter 'julia=julia --project=formal/.lake/difftest-julia scripts/difftest/scalar_julia.jl'
```

For Rust, use the `--jsonl` mode of the inline-test conformance adapter.

```sh
cargo build --locked --manifest-path pkg/earthsci-ast-rs/Cargo.toml \
  --features conformance-adapters --bin earthsci-inline-tests-adapter-rust
python scripts/difftest/scalar.py \
  --adapter 'rust=pkg/earthsci-ast-rs/target/debug/earthsci-inline-tests-adapter-rust --jsonl'
```

TypeScript and Go take part in scalar cases only. Add them with
`--scalar-adapter NAME=COMMAND`. The driver does not send shaped documents to
these participants, so they neither agree nor disagree on them. A document is
shaped when it declares `index_sets`, a non-empty variable `shape`, assertion `coords`,
an array `const`, or an array operator such as `index` or `faq`. Each sweep
and replay prints the participants it compared. An `error` reply to a scalar
case is a disagreement, as for any participant. Both adapters also reply with
an `error` if they receive a shaped observation.

```sh
npm ci --prefix pkg/earthsci-ast-ts && npm run build --prefix pkg/earthsci-ast-ts
(cd pkg/earthsci-ast-go && go build -o ../../formal/.lake/esm-scalar-difftest ./cmd/esm-scalar-difftest)
python scripts/difftest/scalar.py \
  --scalar-adapter 'typescript=node scripts/difftest/scalar_typescript.mjs' \
  --scalar-adapter 'go=formal/.lake/esm-scalar-difftest'
```

A disagreement exits with status 1 and Hypothesis shrinks it to an ordinary ESM
document at `conformance-results/scalar-difftest.esm` or
`conformance-results/shaped-difftest.esm`. Use `--reproducer PATH` to choose
another location or `--fixture PATH` to replay that document. The driver prints
the test ID and assertion number for the first differing cell.

On a pull request and on `main`, formal CI replays the recorded disagreements
under `tests/differential/` and draws nothing. The nightly and manual runs search:
they draw 1,200 scalar cases, 700 shaped ones and 1,500 documents for
`outcome.py`, with the GitHub run ID as the seed, so a rerun uses the same cases.
Both compare Lean with the native compilers of Python, Julia and Rust and, for
scalar cases, with the TypeScript and Go evaluators. They fail on disagreement
and upload the shrunk reproducer.

When a nightly run fails, for this or another reason,
`scripts/report-nightly-failure.sh` opens an issue with the failed steps and the
reproducer, or comments on the one that is still open.

The 1,200-case sweep with seed 20261026 shrank one disagreement to
`min(+0, -0)`. The model returned positive zero and Python returned negative
zero. The Lean model now returns negative zero for both operand orders.
Replay `tests/differential/scalar/negative_zero_min.esm` to check those bits.

The nightly-size shaped sweeps found that Python's array `min` and `max`
returned either zero for a `-0`/`+0` tie: element-wise in `broadcast`, and as a
`faq` reduction, which kept the first zero. Lean, Julia and Rust follow IEEE
754-2019 `minimum` and `maximum`, which esm-spec §4.2 names and which order
`-0` below `+0`. Python now does too. The replays are
`tests/differential/shaped/broadcast_min_signed_zero.esm`,
`faq_min_signed_zero.esm` and `faq_max_signed_zero.esm`.

`tests/differential/scalar/tan_large_argument.esm` subtracts glibc's value
of `tan(1e22)` from `tan(1e22)`. Julia's value is one step away, so its replay
takes the re-evaluation path. `pow_zero_negative_exponent.esm` computes
`0^-1`, which Python once refused (Q-120). `pow_negative_two_julia.esm` is
`c^-2`, where Julia's integer power is two steps from glibc's value.
`sign_zero_and_nan.esm` checks
`sign(-0)`, `sign(+0)` and `sign(NaN)`, where Python and Rust returned `+0`
for `-0` and Rust returned `+0` for NaN.

The first TypeScript and Go sweep shrank a disagreement to `-0 / -0`. Both
evaluators raised an error for a zero denominator, where the other participants
return NaN. Both now divide in IEEE binary64. Constant folding in Go still
leaves `1/0` unfolded because no literal can hold the result.
`tests/differential/scalar/division_by_zero.esm` checks `1/+0`, `1/-0` and
`-0/-0`.

The 1×1 bare transpose in `tests/differential/shaped/bare_transpose_1x1.esm`
preserves both axes of a one-cell const array and returns positive zero.
`tests/differential/shaped/permuted_static_alias.esm` checks a state-free alias
that reverses its operand's declared axes and returns `3` for the saved cell.

Pass `--fixture` more than once to replay several documents with one set of
adapters. Add `--shaped-cases N` to run a scalar sweep and then an N-case shaped
sweep with the same adapters.

`tests/differential/shaped/lazy_cell_gather.esm` reads the first cell of a
conditional broadcast and returns `7`. `lazy_cell_gather_parameter_index.esm`
selects that cell through a computed subscript using a parameter override.
The companion
`tests/conformance/const_array_gather_bounds/fixtures/lazy_cell_gather_selected_fault.esm`
selects the second cell and requires `E_TREEWALK_CONSTARRAY_OOB`.

The shaped join replays pin the contracted fold order with and without an
extra range, the distinction between explicit `syms` and default side order,
and the semiring identity at unmatched cells when both axes are outputs.

```sh
python scripts/difftest/scalar.py --timeout 300 \
  --fixture tests/differential/shaped/bare_transpose_1x1.esm \
  --fixture tests/differential/shaped/permuted_static_alias.esm \
  --adapter 'julia=julia --project=formal/.lake/difftest-julia scripts/difftest/scalar_julia.jl'
```
