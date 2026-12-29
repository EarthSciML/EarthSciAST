# Broadcast and Index Alignment (`broadcast_alignment`)

The gate for esm-spec §4.3.4's **name-based operand alignment** in an
array-level equation, for the scope boundary that rule has, and for the
one-operand `broadcast` node. Normative text is `CONFORMANCE_SPEC.md` §5.45.3;
the runner contract (manifest schema, adapter CLI, outcomes, golden format) is
`CONFORMANCE_SPEC.md` §5.45 and the shared
[`../README.md`](../README.md) adapter discipline.

This tier is one of the **inline-test** family: its fixtures are documents that
carry their own §6.6 `tests` blocks, and each binding runs them through its OWN
inline-test runner under a NAMED compiler. It is driven by
`scripts/run-inline-tests-conformance.py`.

## The rule, and the three ways it was got wrong

An operand of a bare array-level expression aligns to the result by **index-set
name**. It supplies the axes it is declared over, **replicates** along the ones
it is not, and **transposes** when its declaration order differs from the
result's. A `broadcast` node is governed by the same rule as the bare spelling.

An operand whose shape is **anonymous** — one that names no index sets, such
as a `makearray`, a shape op, a `const` array, or a `faq` whose output indices
range over inline intervals — stays **positional** (esm-spec §4.3.4 rule 2).
That is the rule's boundary, and it is a rule in its own right rather than an
omission. A `faq` whose output indices range `{"from": <index set>}` is not
anonymous: it names those index sets and is placed by them, like a declared
variable (`nested_producer_union`).

Every executing binding got the alignment half wrong, in its own vocabulary and
in **opposite directions** (EarthSciML/EarthSciAST#100):

* **Rust** flattened the operand into the result's linear layout, laying a
  rank-1 `[lat]` operand along `lon` and zero-filling the third `lon` cell.
* **Python** right-aligned, the way NumPy broadcasting does.
* Both produced fields that are finite, plausible and wrong — which is why a
  smoke test could not see it and a pinned value can.

Separately (#101) a **one-operand** `broadcast` dropped its `fn` and behaved as
the identity, turning a negated flux into an un-negated one: same magnitude,
wrong sign, still finite.

## Shape

| Comparison | Shape (see [`../README.md`](../README.md)) |
|---|---|
| each binding's `actual` vs the document's `expected`, by the runner's own §6.6.3 predicate, and the binding's `passed` agreeing with it | **reference-comparing** — the authored expectation is hand-computed from §4.3.4 and lives outside every binding |
| each binding's `actual` vs `golden/<id>.json` | **reference-comparing** — the golden is the Julia `interpreter`, which shares no code with the compiled or vectorized tiers it gates |
| Rust / Python `actual` vs the golden | additionally **cross-binding-agreeing** |

Gating both is the point. An assertion whose band is loose enough to admit two
different answers passes for both bindings and still reports the disagreement,
because the goldens do not move.

## Directory layout

```
tests/conformance/broadcast_alignment/
├── README.md                 # this file — the contract
├── manifest.json             # fixtures, tolerances, the `required` ledger, the exclusions
├── fixtures/<id>.esm         # the documents authored HERE
└── golden/<id>.json          # the Julia-interpreter actual for every assertion (none for a fault fixture)
```

Four of the fixtures are **referenced, not authored**:
`tests/valid/array_broadcast/*.esm` already carried the §4.3.4 documents and
their inline `tests` blocks, and copying them would have created a second place
to keep them in step. A fifth, `permuted_static_alias`, replays a saved
differential document from `tests/differential/shaped/`. The rest are
authored here because no shared document covered them:

| Fixture | What it holds | Migrated from |
|---|---|---|
| `bare_rank_lift` | a `[lat]` operand replicates along `lon` and `lev` | already shared |
| `bare_mixed_rank_product` | `[lon,lat]` × `[lev]` forms the outer product over the union | already shared |
| `bare_axis_permuted_operand` | an equal-rank operand declared `[lat,lon]` **transposes** | already shared |
| `broadcast_node_mixed_rank` | the `broadcast` spelling of `bare_mixed_rank_product`, cell for cell | already shared |
| `anonymous_shape_positional` | a `faq` over inline intervals names no index sets, so its axes are ANONYMOUS and stay positional, beside a named operand in the same document | `broadcast_alignment_test.jl` testset (j) |
| `unary_broadcast_fn` | `broadcast(fn: "-", [x])` ≡ the bare `-(x)`, both reaching `exp(0.3)` | the #101 arms of `broadcast_alignment_test.jl` and `test_broadcast_and_index_alignment.py` |
| `observed_expression_aligned` | alignment reaches THROUGH an observed's body | `test_observed_expression_is_aligned_too` (Python), `array_shaped_observed_broadcasts_by_name` (Rust) |
| `static_named_broadcast` | state-free: `[rows]` and `[cols]` parameters of unequal extents align by name into a `[cols, rows]` and a `[rows, cols]` result | authored here |
| `nested_producer_union` | state-free: an undeclared result spans the union of its operands' index sets, a `faq` over `{from: lat}` contributing `lat` as a whole definition, under `k *`, or as an operand of the result itself; declared and transposed results place it by name; a `faq` that is a declared result's whole definition transposes or replicates by name | authored here |
| `undeclared_operand_state` | a whole-array `D(x) = w + c` with `x` over `[lon, lat]` and `w` an undeclared observed spanning `[lat]` places `w` by name | authored here |
| `faq_producer_foreign_index_set` | **fault**: `k * faq` over `{from: lon}` in a result declared over `[lat]` only is `array_shape_mismatch`, as for a declared operand over `lon` | authored here |
| `faq_whole_rhs_foreign_index_set` | **fault**: the same with the `faq` the whole right-hand side | authored here |
| `unread_param_foreign_index_set` | **fault**: `double_b(a, b) = 2 b` applied with `w` over `[other]` bound to the unread `a` and `x` over `[lev]` to `b`, in a result declared over `[lev]`, is `array_shape_mismatch`: lifted for `b`, the application reads the unread binding at the cell (esm-spec §9.6.11), including in a binding that drops it with the expansion at load | authored here |
| `reference_axes_permuted` | a definition's array is placed by its index sets through the reference: whole, under a scalar operator on either side of it, through nested references, with its sets named by parameters, or with fewer axes than the result | authored here |
| `reference_foreign_index_set` | **fault**: a referenced definition whose `faq` is over `[sp]`, in a result declared over `[lev]`, is `array_shape_mismatch` | authored here |
| `definition_sides_by_position` | state-free: `faq{k}(v[k]) ~ faq{i}(…)` whose two sides name their axes differently, start them at different values, swap the names, or range over the index sets in another order. The right-hand side is an array of its own (esm-spec §4.3), so its p-th element goes to the p-th cell, and one over index sets is placed by their names | authored here |
| `derivative_sides_by_position` | the derivative form, `faq{k}(D(v[k])) ~ faq{i}(…)`, beside a contracted symbol and a filter as well: the right-hand side's output symbol is never summed over | authored here |
| `definition_short_array`, `derivative_short_array`, `operand_short_array` | **fault**: a `faq` over `[3, 5]` as the whole right-hand side of a definition or a derivative of five cells, or as an operand of one, is `array_shape_mismatch`: three elements do not align with five cells by position | authored here |
| `definition_empty_array` | **fault**: the same with the empty range `[5, 1]` | authored here |
| `derivative_sides_extents_differ` | **fault**: a derivative over the cells `[1, 5]` whose right-hand `faq` ranges over `[1, 3]` under the same symbol is `array_shape_mismatch` | authored here |
| `whole_rhs_broadcast`, `whole_rhs_broadcast_derivative` | an array without index sets that is the whole of `w ~ X` or `D(w) ~ X` broadcasts by position as the operand of `1 * X` does: one element, a stepped range of one value, one row, one column, one axis fewer | authored here |
| `derivative_transposed_array`, `derivative_reshaped_array` | whole-array derivatives that are or combine a `transpose` or a `reshape`, read at the cell by position | authored here |
| `indexed_rhs_broadcast`, `indexed_rhs_broadcast_derivative` | the same under an indexed left-hand side, onto the cells it names; in the derivative form also with two equations writing one state, dense and stepped | authored here |
| `indexed_rhs_operands_broadcast_derivative` | the derivative form with a sum of two such arrays, of the cells' extent or of one element | authored here |
| `indexed_rhs_named`, `indexed_rhs_named_derivative` | an array variable under an indexed left-hand side is read at the cell by index-set name: transposed, of fewer axes, and beside an array without index sets | authored here |
| `indexed_rhs_faq_by_name`, `indexed_rhs_faq_by_name_derivative` | a right-hand `faq` over index sets under an indexed left-hand side is placed by their names; one over inline ranges, on either side, names none | authored here |
| `indexed_rhs_foreign_whole`, `…_whole_same_symbol`, `…_operand`, each also `…_derivative` | **fault**: a right-hand `faq` over an index set of the same size that the variable is not over is `array_shape_mismatch`, whatever its loop symbol | authored here |
| `whole_rhs_extra_axis` | **fault**: a right-hand side of extents (5, 1) for five cells is `array_shape_mismatch`, one-element axis or not | authored here |
| `inline_faq_gather_outside` | state-free: a `faq` gathered inline outside its range reads 0 there (esm-spec §4.3.3) | authored here |
| `split_definition_offset_first`, `split_definition_offset_last`, `split_definition_interleaved` | state-free: two indexed definitions of one unknown over `[3, 5]` and `[1, 2]`, in both orders, and over `[1, 2, 5]` and `[2, 2, 4]`. They cover it once, so they are one array (esm-spec §6.3.1) | authored here |
| `split_definition_elements`, `split_definition_two_axes`, `split_definition_stepped` | state-free: literal elements, offset subscripts, boxes and stepped ranges that cover an array between them, and its readers | authored here |
| `split_definition_state` | pieces that read states, and derivative equations that read the assembled array | authored here |
| `split_definition_recurrence` | pieces that read other cells of the array: a base case and a step (esm-spec §4.3.1.1) | authored here |
| `split_definition_recurrence_shifted` | the same with a left-hand side renamed or shifted against the right-hand side: a self-read is measured from the cell written (esm-spec §4.3.1.1) | authored here |
| `split_definition_many_interleaved` | state-free: three and four pieces of one array over interleaved steps, with literal values, values computed from the cell, and pieces that read each other's earlier cells | authored here |
| `split_definition_repeated_set` | state-free: pieces of an array over one index set twice, whose right-hand arrays are over the same two sets: the axes are told apart by their order | authored here |
| `split_definition_recurrence_small_pieces` | the same with pieces of one cell each, and pieces over interleaved steps that read each other's cells | authored here |
| `split_definition_descending` | state-free: left-hand sides over descending ranges. The loop symbol names the cell written, so a value in terms of it does not depend on the direction; an array aligns with the cells in the order the range runs (esm-spec §6.3.1) | authored here |
| `indexed_rhs_reads_cell`, `indexed_rhs_reads_cell_derivative` | a right-hand side that is or combines an array and reads the left-hand side's symbol: the symbol names the cell inside the array too, unless a node there binds it (esm-spec §6.3.1) | authored here |
| `split_definition_recurrence_reads_cell` | the same where the right-hand array also reads the array being defined | authored here |
| `split_definition_recurrence_arrays`, `split_definition_recurrence_state` | recurrences forced by a whole array, or started from one (esm-spec §4.3.1.1), state-free, and with arrays that read `t`, a state or another definition | authored here |
| `split_definition_transpose`, `split_definition_concat` | state-free: pieces that are or combine a `transpose` or a `concat` (esm-spec §4.3.5), whose operands may be computed | authored here |
| `split_definition_scalar_operand`, `whole_rhs_scalar_operand`, `whole_rhs_scalar_operand_derivative` | a joined or transposed operand computed from a name without a declared `shape`: a parameter, an integrated unknown and one defined by a scalar are scalars, one defined by an array is an array (esm-spec §4.3.4), in pieces, whole definitions and derivatives | authored here |
| `split_definition_scalar_joined` | state-free: such a scalar as a direct operand of a `concat` is one element long | authored here |
| `split_definition_unknown_operand` | **fault**: a piece that joins a name without a declared `shape` that a literal array defines is `unsupported_construct`: its extents are not known, and it is not taken for a scalar | authored here |
| `whole_rhs_scalar_operand_extents` | **fault**: a joined array of five elements for four cells is `array_shape_mismatch` though one operand is computed from a scalar without a declared `shape` | authored here |
| `indexed_rhs_short_beside_symbol`, `indexed_rhs_foreign_beside_symbol` | **fault**: an array beside a read of the left-hand loop aligns as it would without that read, so too few elements, or an index set that is not the left-hand side's, is `array_shape_mismatch` (esm-spec §4.3.4), in a derivative as in a definition | authored here |
| `indexed_rhs_bare_array`, `split_definition_bare_array` | **fault**: a right-hand side that reads the left-hand loop is read at one cell, so a declared array beside it by its bare name is `faq_bare_array_operand` (esm-spec §4.3.1), in a piece as in a whole definition | authored here |
| `split_definition_gap`, `split_definition_overlap`, `split_definition_stepped_overlap` | **fault**: pieces that leave a cell unwritten, or write one twice, are `equation_count_mismatch` (esm-spec §4.9.4) | authored here |
| `body_array_same_axis`, `body_array_reads_outer`, `body_array_axes`, `body_array_positions` | state-free: an array in the body of a `faq` is read at the cell of that `faq`, by index-set name or by position; its own body may read the loops around it, and a contracted loop is no axis | authored here |
| `body_array_state`, `body_array_beside_recurrence`, `body_array_operator` | the same in a derivative and an initial value, beside a self-read (state-free), and where an applied definition is or holds the array (state-free) | authored here |
| `body_array_foreign_set`, `body_array_contracted_set`, `body_array_short`, `body_array_more_axes`, `body_array_operator_foreign_set` | **fault**: an array in the body of a `faq` that does not lie along its output axes is `array_shape_mismatch` | authored here |
| `body_array_in_reduction` | **fault**: an array in a `faq` without output axes is `faq_array_body` | authored here |
| `permuted_static_alias` | state-free: a bare alias whose declared axes reverse its operand's reads its cells in its own axis order | `tests/differential/shaped/` replay |

Each authored fixture with state integrates a **constant tendency from a zero
initial condition**, so `dp(t=1)` reads the array-level right-hand side back
cell by cell and no integrator stands between the rule and the number. The
exception is `unary_broadcast_fn`, which is a scalar exponential per cell so
that a dropped `fn` lands on `exp(-0.3)` instead of `exp(0.3)` — two numbers
4.5e-1 apart. The state-free fixtures assert their observeds at `t = 0`, and
are the ones the Lean model scores.

## Tolerances

`tolerances.golden_rtol` / `golden_atol` bound a producer's `actual` against the
Julia-interpreter golden. They are **separate from, and tighter than**, each
assertion's own §6.6.4 band: the assertion states what the PHYSICS is and is
gated at the document's tolerance — by the runner's own §6.6.3 predicate over
the reported `actual`, with the binding's `passed` required to agree — while the
golden band states how far two evaluations of the same arithmetic may drift.

## The two ledgers

Per fixture, `required` (binding → the compilers that MUST run THIS document)
and `named_exclusions` (binding + compiler → the refusal that is expected, with
its code) answer opposite questions and are never merged. A fixture that both
requires and excludes the same pair is a manifest error the self-test rejects.

A refusal is a **named exclusion** — reported with the binding, the compiler,
the fixture and the code, and green — or a **failure**. It is never a silent
skip and never a fallback. A Julia or Rust `native` refusal can be a named
exclusion only for a construct outside `native`'s scope
(`unsupported_construct`, `unlowered_operator`; `API_SPEC.md` §5.8); any other
is a failure. Python is exempt from that rule.

The ledger is **empty**. It first held two entries, measured on 2026-09-22:
Rust's strict `native` refused `broadcast_node_mixed_rank` and
`unary_broadcast_fn` with `compiler_refused_rule`, because its tape had no
wholesale lowering for the array-level `broadcast` node. The tape now lowers a
`broadcast` node as the bare `{op: fn, args}` node it means (issue #462), both
fixtures are required under `native`, and Rust's `tests/array_level_broadcast.rs`
no longer forces `Compiler::Interpreter`.

Everything is `required` for `interpreter` and `native` in all three executing
bindings.

The **fault** fixtures carry `expected_fault` instead of a golden: their
conforming outcome is the build refusing with the code they name, so a compiler
their `required` map names passes only by declining with that code, and an
answer to their assertions (the laundered read they pin) is red. For an index
set the result lacks, Julia's build spells the refusal
`E_TREEWALK_ARRAY_SHAPE_MISMATCH`, the build-time twin of `validate()`'s code,
and `expected_fault.binding_codes` records that spelling. The other fault
fixtures are declined with the same code in every binding.

## Running it

```bash
# The always-on guard: no binding needed.
python3 scripts/run-inline-tests-conformance.py \
    --manifest tests/conformance/broadcast_alignment/manifest.json --self-test

# Mint the goldens (reference only).
EARTHSCI_INLINE_TESTS_ADAPTER_JULIA="julia pkg/EarthSciAST.jl/scripts/inline_tests_adapter.jl" \
  python3 scripts/run-inline-tests-conformance.py \
    --manifest tests/conformance/broadcast_alignment/manifest.json \
    --write-golden --bindings julia --compiler interpreter
```

`scripts/test-conformance.sh` runs the self-test plus one producer stage per
binding per compiler, each naming its `--compiler` explicitly
(`CONFORMANCE_SPEC.md` §5.44.5).

## What did NOT move here, and why

`broadcast_alignment_test.jl`, `array_level_broadcast.rs` and
`test_broadcast_and_index_alignment.py` keep everything that is not a value
claim about a document:

* the `validate()` findings for an operand over an index set absent from the
  result, and for the `broadcast` `fn` contract (unknown / missing /
  non-scalar / arity). Those are diagnostics with a code, a JSON pointer and a
  `details` map — `tests/invalid/expected_errors.json` and each binding's
  structural-validation suite are where they belong, not an inline `tests`
  block, which can only carry a number.
* bit-identity between two spellings of the same document, which is a
  comparison of two runs and not a statement a document can make about itself.
* the internal predicates (`_is_scalar_op`, `_broadcast_fn_problem`,
  `is_elementwise_op`, `align_expression`) and the ModelingToolkit exporter's
  own `fn` vocabulary.
