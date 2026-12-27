# Recurrence Conformance Fixtures — causal self-reference along one index axis

Cross-port fixtures for **esm-spec §4.3.1.1** / **CONFORMANCE_SPEC §5.19**: an
equation defining an array-shaped unknown `V` whose defining `faq` body
reads `index(V, …)` at a strictly earlier position along one of that faq's
output axes. The array is then materialized cell by cell, that axis outermost and
ascending, each cell published before the axis advances.

This is the **only** construct in the format whose output cells are not
independent, and that is what the fixture set is shaped around.

## Why these fixtures pin ORDER, not just values

§5.19.3 requires it, and the reason is concrete. The construct's textbook example
is `s[1] = 1`, `s[k] = 2·s[k−1]` → `[1, 2, 4, 8]`, and pinning `[1, 2, 4, 8]`
proves almost nothing: every value is exactly representable, and several *wrong*
orders still terminate on a power of two. A fixture set that stopped there would
pass on a binding that batched the cells, reassociated the body, or carried
binary64 partials through a `Float32` fold.

So each fixture below either pins an order-sensitive value **to the bit** or
covers a shape a cheaper implementation cannot express at all.

| Fixture | What it pins | What fails it |
|---|---|---|
| `01_recurrence_doubling` | the minimal construct: `[1, 2, 4, 8]`, base case as an `ifelse` guard in the body | a binding with no recurrence at all (before this feature the variable never materialized) |
| `02_recurrence_cancellation_ladder` | **the order pin.** `s[k] = s[k−1] + u[k]` over `u = [1e16, 1, −1e16, 1]`: the ascending left fold is `[1e16, 1e16, 0, 1]` | any reassociation or reordering, which reaches `[1e16, 1e16, 1, 2]` |
| `03_recurrence_multi_lag` | two **literal** lags in one body (Fibonacci) | a single-step `acc[i] = f(acc[i−1], body[i])` accumulator, which cannot express it |
| `04_recurrence_banded_lag_fold` | a **symbol-valued** lag under a banded `filter`, with a clamp inside the fold; the in-body reduction order to the bit (`r[3] = −1.0` ascending, `−1.0000000000000002` from the high end) | a pairwise or reverse contraction; a binding admitting only literal lags |
| `05_recurrence_two_axes` | a rank-2 recurrence folding along ONE axis: the carried state is a whole column, so **array-valued** accumulator state needs no extra machinery. Also the sweep order (recurrence axis outermost) | a binding that folds the wrong axis, or iterates the free axis outside the recurrence axis |
| `06_recurrence_float32_state` | the carried value is rounded to the variable's `element_type` **at every cell**: the binary32 fold reaches `s[10] = 1.0000001192092896` | a binding that carries binary64 partials and narrows once at the end, reaching `0.9999999999999999` — a *better* answer than the `real*4` reference, and the hardest kind of wrong to notice |
| `07_recurrence_thirty_eight_lags` | the real lag scale: **38 distinct lags with 38 distinct weights in one node**, clamp firing at 19 of 40 cells and altering 38 of the 40 values. Expected values from an independent ascending fold, not from running the document | a literal-lag-only primitive (would need 38 authored terms); any single carried accumulator (the weights all differ); any linear closed form (the clamp) |
| `08_recurrence_parameter_valued_lag` | a lag **nothing static can bound** (`s[k] = 3·s[k−n]`, `n` a parameter) is ADMITTED | a validator that treats "unproven" as "illegal" — it would reject a document its own evaluator accepts |
| `09_recurrence_through_expression_template` | a self-read reached through an `apply_expression_template` **binding** is still recognized — template applications expand at load (§9.6.4), so the construct composes with templates rather than being evaded by them | a binding that defers template expansion past recognition, where the self-read would be evaluated as a gather on a name nothing binds |
| `10_recurrence_slice_batch` | **the slice pin** (§5.19.2, esm-spec §4.3.1.1 point 4): 64 independent cells by 6 positions along the recurrence axis, `V[j,k] = a[j]·V[j,k−1] + b[j]`. A binding MAY evaluate one slice's cells together; `a`, `b`, `c` are chosen so a fused multiply-add changes the last bit at 128 of the 384 cells | a batched path that contracts the multiply-add into an FMA, or starts a slice before the previous one is complete |
| `11_recurrence_fault_under_clamp` | **the fail-closed pin** (§5.19.4): `s[k] = max(s[k−1], 0) + 1` with no guard, so the first cell reads outside the axis. Every required compiler must decline with `E_TREEWALK_RECUR_UNAVAILABLE` (`expected_fault`) | a binding that resolves the read to the zero ghost or a NaN the clamp launders: it returns the plausible `[1, 2, 3, 4]` the assertions pin, and is red for answering at all |
| `12_recurrence_fault_parameter_guard` | the same fault behind an `ifelse` guard whose bound is a **parameter**, so no build can fold it and the fault is decided at evaluation, through the lazy guard | a binding that resolves the read to a value, or that faults only on reads it can see statically |
| `13_recurrence_group_two_variables` | the minimal recurrence **group** (esm-spec §4.3.1.2): `a[k] = a[k−1] + b[k−1]`, `b[k] = a[k−1]·b[k−1]` | a binding that reports the reads between members as an `observed_cycle`, or resolves a peer read to the wrong member or lag |
| `14_recurrence_group_order_pin` | the group order pin: a cancellation the left fold loses, a peer read at lag 2, an independent axis beside the recurrence axis | a reassociated sweep, or a member axis confused with a frame axis |
| `15_recurrence_group_same_cell_order` | a same-cell read between members (§4.3.1.2 rule 1), declared in the opposite order | a member order taken from equation order rather than the same-cell reads |
| `16_recurrence_group_contracting_member` | a member whose own `faq` contracts over `j ∈ 1..3` | a binding that carries the contracted range onto the stacked recurrence or the slices, summing every member three more times |
| `17_recurrence_group_frame_spellings` | one frame spelled `{from: lev}` and `[1, 4]`, the second member in the indexed-`faq` LHS form | a build that compares authored range specs instead of resolved bounds, or accepts only bare-LHS members |
| `18_recurrence_group_same_cell_spellings` | same-cell reads between members spelled `k + 0` and `k + 1 − 1`, every reader declared before what it reads | a member order that recognizes a same-cell read by its spelling instead of its lag (§4.3.1.1's coefficient walk) |
| `19_recurrence_step_of_one` | 01 with its axis spelled `[1, 1, 4]`, that is start 1, step 1, stop 4 (esm-spec §4.3.1): the same recurrence, `[1, 2, 4, 8]` | a binding that reads the three integers as a range with a hole, or refuses every three-integer axis |

`11` and `12` carry `expected_fault` instead of a golden: their conforming outcome is the fault, so the runner passes a compiler their `required` map names only when it declines with that code, and an answer to their assertions — even the authored one — is red. A compiler the map leaves out is not held to the fault: what it did is reported, and gates nothing. The authored `expected` values are the laundered answer, so a binding that produced it would otherwise vouch for itself.

Every assertion in every fixture is at **zero tolerance** (`rel: 0.0, abs: 0.0`).
That is not strictness for its own sake: §5.19.1 argues the value is a fully
determined function of the document, in the same sense a left fold is, so there is
no reassociation left for a binding to choose and a divergence is a defect rather
than a floating-point fact.

## How the tier runs, and its ledgers

This is an **inline-test** tier (CONFORMANCE_SPEC §5.45): `manifest.json`
declares `"runner": "inline_tests"`, and `scripts/run-inline-tests-conformance.py`
drives each executing binding's OWN inline-test runner over the documents in
`tests/fixtures/recurrence/` (plus `tests/valid/recurrence_causal_self_reference.esm`)
under a NAMED compiler. Each stage gates two things: the binding's verdict on
every authored assertion, and its actual value against `golden/<id>.json`, the
Julia `interpreter`'s, at a **zero** golden band — §5.19.1's bit-identity, so a
cross-binding drift in the last bit is red.

Each fixture's `required` map names the compilers that MUST run it, and its
`named_exclusions` the refusals that are expected, each with its code. A refusal
is one or the other, never a silent skip. In Julia and Rust `native` is
required for every fixture (`API_SPEC.md` §5.8): a `native` exclusion there
must carry an out-of-scope code (`unsupported_construct`, `unlowered_operator`)
or exclude the interpreter too, as `06`'s does. Python is exempt, and its
`native` gaps are named exclusions with `compiler_refused_rule`. As of this writing:

| Binding | `interpreter` | `native` | `jax` |
|---|---|---|---|
| Julia | all but `06` | all but `06` — an emitted ordered sweep, bit for bit with the interpreter's walk | — |
| Python | all | all but `04`, `07`, `16` and the `tests/valid` document, whose cell body is a reduction: each a named exclusion (Python is exempt from the native rule) | all — a loop over the slices in order, held to the compiler's tolerance floor (CONFORMANCE_SPEC §5.38.2) rather than to the bit |
| Rust | all | all — an ordered `Sweep` on the tape whose cell body runs one cell at a time, bit for bit with the interpreter's walk (`06` included, rounded to binary32 at every cell) | — |

"Runs" `11` and `12` means declining them with `E_TREEWALK_RECUR_UNAVAILABLE`, in
every binding and under every compiler. The code may come from the build, from
`solve` or from the assertion's own evaluation.

`04`, `07`, `16` and the `tests/valid` document are where Python's `jax` answers
and its `native` refuses. `jax` is right: esm-spec §4.3.1.1 gives a cell body
that is a reduction one value, by an ordered sweep whose body folds in ascending
order, and CONFORMANCE_SPEC §5.19.2 forbids only paths that reorder. The refusal
is a gap in `native` and not a statement that the document has no answer.

`06` (binary32) is refused by Julia under both compilers: Julia evaluates in
binary64 only, and §5.19.3a forbids folding a `Float32` recurrence in binary64.
It therefore has no golden (`golden_absent_reason`); its assertions are still
gated against the document's own binary32 values in the bindings that run it.

TypeScript and Go have no array numeric executor and are `scope_excluded`: a
non-executing port MUST still **validate** every fixture here, and must reject
the malformed shapes in `rejections.json` (§5.19.5 rejection parity), which is
the whole of its duty for this construct. Rejection parity cuts both ways: a
binding whose cycle detector or trivial-DAE factoring treats a self-read as a
cycle *rejects a legal document*, which is the same defect as admitting an
illegal one.

`rejections.json` beside this file is the negative half: malformed
self-references, each pinned on its `(code, path)` pair and driven by **all
five** bindings. It pins no message prose, deliberately — see its `pinned` block.
Its `accepted` list holds valid neighbours of the rejected cases, for which
validation reports nothing.

```bash
EARTHSCI_INLINE_TESTS_ADAPTER_JULIA="julia pkg/EarthSciAST.jl/scripts/inline_tests_adapter.jl" \
  python3 scripts/run-inline-tests-conformance.py \
    --manifest tests/conformance/recurrence/manifest.json \
    --bindings julia --compiler native
```

## Exercise every evaluation route (§5.19.3b)

These fixtures are not a checklist to run once. A binding usually has more than
one way to materialize an observed — a per-step route while integrating, and a
build-time route that materializes a relational document's whole observed graph
up front — and **each fixture must be re-checked on each route against the same
pinned value.**

The reason is recorded rather than asserted: the Rust binding shipped this
construct implemented on its per-step route only. It was correct under
`esm test` and silently dead wherever the build pipeline was taken — any
document that ingests one column the recurrence never reads, and every document
under `esm simulate`. All nine fixtures below were green the whole time, because
all nine drove one route. The self-read resolved to `NaN` and the body's
`max(x, 0)` laundered it to `0.0`, so the answer was finite, plausible and
wrong.

So: one shared sweep implementation, and per-route assertions on values. This tier drives each binding's output-time route (its inline-test runner); the per-step route is re-checked against the same values in each binding's own suite (Julia: `pkg/EarthSciAST.jl/test/recurrence_sweep_test.jl`, which asserts the right-hand side's fill level against `observed_field` to the bit). "Both
routes produced something plausible" is the state that persisted here.

## What a binding must NOT do

§5.19.2 forbids evaluating a recurrence through any whole-array, vectorized,
fused, tiled, kernel-merged, parallel-prefix or otherwise reordered path, and
there is no equivalence to appeal to: the cells are not independent, so a
reordering computes something else. The one batching it allows is a *slice*:
the cells that share a position on the recurrence axis read none of one another,
so they may be evaluated together, slices in ascending order, each cell by the
sequential sweep's own operations (no reassociation, no fused multiply-add) —
`10` pins it. `O(N)` running accumulation — which §4.3.1
*does* license for a forward prefix scan — is **not** available here as a rewrite
either, because a recurrence's per-lag weights differ and no single carried value
summarizes the history. The sequential sweep is the implementation.
