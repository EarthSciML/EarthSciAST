# Phase 3 audit: arrays and `faq` clauses without a property

Audit of 2026-12-17. Before it, the inventory had 91 `semantic` clauses in
phase 3 (arrays 70, diagnostics 17, determinism 4). Ten were linked to a
proven property; this file covers the other 81.

## What counts as scored

`.github/workflows/formal.yml` scores the model, through `esm-lean`, on:

- the inline-test tiers `faq_pointwise_filter`, `array_expression_forms`,
  `broadcast_alignment` and `static_array_semantics` (plus the scalar tiers
  `scalar_operator_semantics` and `bool_and_or_reductions`), through
  `scripts/run-lean-inline-tests.py` and `scripts/run-inline-tests-conformance.py`.
  Assertions on integrated states are excluded;
- `formal/scripts/test_static_array_assertions.py`, which also runs the
  `const_array_gather_bounds`, `shaped_observed_scalar_broadcast` and
  `pde_inline_observed_indexed_lhs` tiers (passing fixtures only) and the
  shaped replays under `tests/differential/shaped/`;
- `formal/scripts/test_ragged_faq.py`;
- the `recurrence` tier, with `formal/scripts/test_recurrences.py` for its
  expected faults, rejections and pinned inspection (added 2026-12-22);
- the determinism tier (`edge_enumeration`, `directed_arcs`, `group_by_sum`),
  the standard-library template tiers, and the generated scalar and shaped
  differential sweep, where Lean is the reference.

Not scored against Lean: `join_keys`, `pde_inline_array_overrides`,
`pde_inline_reference_dimension_names`, the geometry regridding tier, and `tests/invalid`.

## Status groups

| Group | Meaning | Clauses |
|---|---|---|
| 1 | The model implements it and a scored check exercises it | 41 |
| 2 | The model implements it, but no scored check exercises it | 12 (2 with no proof: see the bin-key rows) |
| 3 | The model does not implement it, or implements it differently | 24 (3 of them fixed here) |
| 4 | Misclassified: moved to phase 5 in the inventory | 8 |

New properties are named in the evidence column as "Now proven". They are
in `properties/array-shape.json`, `properties/array-faq.json` and
`properties/determinism.json`. The theorems are in
`Esm/Expr/ShapeConformance.lean`, except the one that reuses
`Esm.Expr.faqFold_unmatched_right`.

A review of the first version of this audit narrowed several claims; the
rows below say where a proof covers only part of a clause. The review also
found one more divergence, in a group 2 row: an empty literal `[]` on a
shape whose first extent is 0 (see `conf.5.28.4.shape-mismatch-rejected`).

## Clauses

| Clause | Requirement | Group | Evidence |
|---|---|---|---|
| `conf.5.5.1.scvt-follows-rule-5` | A grouped reduction keyed on an arg-witness buffer is an ordinary value-equality group-by under rule 5. | 1 | Rule 5's ordered exact group-by is `Esm.Determinism.groupBySum` (registry: sorted, permutation-invariant). The determinism tier scores Lean on the `group_by_sum` fixture. The arg-witness buffer itself is not modelled. |
| `conf.5.5.6.envelope-factors-build-time` | Overlap envelope factors are build-time constant data. | 2 | `Esm/Expr/JoinResolve.lean` `overlapSide` refuses a factor that reads state or the independent variable; derived envelopes are materialized first (`Adapter/ValueInvention.lean`). Scored overlap fixtures exercise only accepted factors; nothing checks the refusal. |
| `conf.5.5.7.pushdown-identity-idempotent-pure` | The pushdown returns an unrecognised document unchanged and is idempotent and pure. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.7.two-predicate-shapes` | Point-in-rectangle and envelope-overlap predicates are recognised and told apart. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.7.pair-by-first-appearance` | Envelope axes pair by order of first appearance, never by factor names. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.7.symmetric-orientation-from-context` | A symmetric predicate's orientation comes from the mat-vec context, not parse order. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.7.both-subscripts-same-gather` | Full and partial cell-axis subscripts are rewritten to the same gather. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.7.gather-rank-preserving` | The generated cell gather keeps the array's trailing axes. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.7.generated-symbols-no-capture` | Generated symbols cannot capture authored ones. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.7.no-bounds-only-rewrite` | The rewrite is not emitted while a cell-axis read still indexes the full grid. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.7.non-cell-reads-not-gathered` | Non-cell arrays and reads without the cell symbol are not gathered. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.7.computed-cell-position-rejected` | A read at a computed cell position is a hard error. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.7.mirrored-gate-only` | A mirrored binning faq gains only the overlap clause. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.7.residual-no-silent-decline` | A join-shaped faq whose predicate cannot be read is reported, not silently declined. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.7.residual-diagnostic-emitted` | The residual diagnostic names the variable and the consequence. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.7.not-a-join-vs-unreadable` | "Not a join" and "a join I could not read" are kept apart. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.7.non-additive-untouched` | A binning faq outside the additive semiring is left untouched. | 3 | The gated-select pushdown desugar is not modelled. |
| `conf.5.5.8.key-column-polymorphic` | An `on` key is a loop symbol, an index set or a build-time data column. | 1 | `Esm/Expr/JoinResolve.lean` resolves keys; `Esm.Expr.joinPartners` and `driveJoinRanges` (`Esm/Expr/Core.lean`) evaluate. Scored fixtures `static_join_single_axis`, `static_join_categorical`, `join_on_parameter_key_static`, `join_on_computed_key_static` (static_array_semantics). |
| `conf.5.5.8.three-candidates-rejected` | A data-column key drawable by three or more ranges without `syms` is `join_side_ambiguous`. | 1 | `Joins.chooseRange`; `test_join_side_diagnostics` in `formal/scripts/test_static_array_assertions.py` (`self_join_three_ranges_ambiguous`). |
| `conf.5.5.8.syms-name-ranges` | Each `syms` entry names a range of the node. | 1 | `Joins.resolveOn` (`join_syms_unknown_symbol`); `test_join_side_diagnostics` (`self_join_syms_unknown_symbol`). |
| `conf.5.5.8.join-refusals-in-validate` | The two join refusals are validation-time verdicts. | 1 | Both codes are scored as above when the equation is requested. The model has no separate `validate()`, so the timing itself is not modelled. |
| `conf.5.5.8.driver-choice-result-neutral` | With several gates the result does not depend on which drives or the clause order. | 1 | `driveJoinRanges` intersects partner lists in range order; scored fixture `static_join_composite`. |
| `conf.5.5.8.on-identity-fill` | An output with no matching pair reads 0̄. | 1 | `faqFold_unmatched_right` (registry: P-join-on-unmatched-output-uses-fold-identity, new link) proves the driven fold returns its seed unchanged. That the seed is the reduction's identity is read from `evalFaq` (which calls `faqIdentity`), not proven: `evalFaq` is a long private definition and a lemma about its seed was not cheap. Replays `join_both_outputs`, `join_fold_order` in `test_join_replays`. |
| `conf.5.5.8.on-fallback-same-answer` | Full product plus equality test gives the same answer as the driven evaluation. | 1 | The model has one evaluation path, the driven fold, which is the reference; `test_join_replays` (`join_fold_order`, `join_extra_range_fold_order`) score its accumulation order against the goldens. |
| `conf.5.5.8.non-consulting-paths-apply-equality` | Every path that does not consult the gate applies the key equality. | 1 | Gates whose two sides are both bound go through `joinGateMatches` in the filter (`evalFaq`); replay `join_both_outputs`. |
| `conf.5.5.8.on-not-gate-alone` | An `on` clause is never resolved into an ungated product. | 1 | Same evidence as the two rows above; every scored join fixture would fail on an ungated product. |
| `conf.5.5.8.computed-key-column-accepted` | A const-cadence computed observed is admitted as a key column. | 1 | `Joins.side` admits computed columns not in `nonconstantColumns`; scored fixture `join_on_computed_key_static`. |
| `conf.5.5.8.float-data-not-key` | A declared data key column with a non-integral or infinite value is `float_join_key`. | 2 | `joinRows` (`Esm/Expr/Core.lean`) raises `float_join_key`. The only scored case (`test_join_rejects_rounded_declared_integer_keys`) is the inexact-integer refusal; the `join_keys` tier that pins `float_join_key` is not scored against Lean. |
| `conf.5.5.8.computed-key-exact-equality` | Computed keys compare by binary64 `==` (+0 = −0, NaN matches nothing). | 2 | `joinRows` drops NaN keys and keeps ±∞ as their own keys; `JoinPartners.ofKeys` groups by `le` both ways. No scored fixture has signed zeros, NaN or infinities in a computed key. |
| `conf.5.6.4.ragged-values-must-be-gathered` | A ragged range whose values array the body never reads is `ragged_values_not_gathered`. | 1 | `checkRaggedUses` / `readsRaggedValues` (`Esm/Expr/Core.lean`); `test_position_cannot_stand_in_for_member` in `formal/scripts/test_ragged_faq.py`. Raised at evaluation; there is no separate `validate()`. |
| `conf.5.6.4.faq-bare-array-operand` | A bare shaped name in an elementwise faq position is `faq_bare_array_operand`. | 3 | Divergence in the code only: the model rejects such a body when it evaluates the term (`faq: expected a scalar body` or `expected a scalar`), not with `faq_bare_array_operand`. |
| `conf.5.6.4.no-undefined-index-set-without-registry` | `validate()` reports `undefined_index_set` only when the document declares a registry. | 3 | The model has no `validate()` and does not emit `undefined_index_set`. |
| `conf.5.8.5.candidate-set-byte-identical` | The bin-key candidate pair set is sorted and byte-identical across bindings. | 2 | Not proven. `Esm.Determinism.equalityMatches` is proven sorted and permutation-invariant, but no evaluator or adapter calls it: the model's join candidates come from `JoinPartners.ofKeys` (`Esm/Expr/Join.lean`), which sorts with a private order and groups into hash maps, and is not proven equal to `equalityMatches`. The two properties the first version of this audit added for this clause were withdrawn. No scored tier feeds Lean a regridding candidate set. |
| `conf.5.8.5.bin-key-integer` | Bin keys are integers derived reproducibly, never by float comparison. | 3 | How bins are derived from cell geometry is not modelled; `equalityMatches` takes the keys as given. |
| `conf.5.8.6.permuted-variant-collapses` | The permuted-input variant yields the identical candidate set. | 2 | Not proven, as above: the withdrawn property was about `equalityMatches`, not what the model runs. Not scored. |
| `conf.5.19.2.no-reordering-path` | A recurrence is evaluated only by the ordered sequential sweep. | 1 | `Esm/Expr/Recurrence/Sweep.lean` is the only evaluator of a recurrence, and publishes per cell. Scored bit for bit on the `recurrence` manifest. Proven for the readable subset: the result is the unique solution (P-recurrence-unique-solution), and slice-by-slice orders agree (P-recurrence-slices-agree). |
| `conf.5.19.4.unavailable-read-not-a-number` | An out-of-range or unpublished self-read is `E_TREEWALK_RECUR_UNAVAILABLE`, never a number. | 1 | `readSweep` in `Core.lean`. Fixtures 11 and 12 and `test_unpublished_and_out_of_axis_reads_fault`. Proven (P-recurrence-unavailable-read-faults, P-recurrence-value-ignores-unavailable). |
| `conf.5.19.4.fault-fails-run` | An unavailable self-read fails the run. | 1 | Fixtures 11 and 12: no assertion gets a value. Proven for a cell that contracts nothing outside its frame (P-recurrence-fault-fails-run). |
| `conf.5.19.5.reject-ill-founded` | A self-read that is not well-founded is rejected with a `recurrence_*` code. | 1 | `Esm/Expr/Recurrence/Admission.lean` `checkGroup`; all cases of `rejections.json`, by code and path. |
| `conf.5.19.5.exemption-gated-on-candidacy` | The cycle-check exemption is gated on candidacy, not on well-foundedness. | 1 | `closesCycle` decides `observed_cycle` before any well-foundedness check. `test_cycles_no_candidate_owns`, `test_exemption_is_gated_on_candidacy`. Proven (P-recurrence-cycle-gated-on-candidacy). See Q-162. |
| `conf.5.28.4.shape-mismatch-rejected` | Inline array data whose extents, rank or nesting disagree with the shape is rejected, never fitted. | 2 | `Esm.Expr.conformDims` (new, `Esm/Expr/ShapeConformance.lean`), applied by `Adapter/Static.lean` to defaults and overrides; now proven (P-inline-array-exact-extents, P-inline-array-mismatch-names-extents, P-ragged-array-fills-no-shape, P-empty-literal-fits-zero-first-axis). Review fix: an empty literal `[]` declared with shape [0, n] was read as extents [0, 0] and refused; `conformDims` now accepts `[]` for any shape whose first extent is 0, since it contains no arrays whose extents could disagree (new check `test_empty_literal_fits_zero_first_axis`). The `pde_inline_array_overrides` tier and the `tests/invalid/inline_array_shape_mismatch_*` fixtures are not scored against Lean. Initial conditions are out of the static model. |
| `conf.5.28.4.derived-axis-build-refusal` | Over a derived axis, `validate()` accepts and the build refuses a mismatched default. | 2 | `Static.environment` checks parameters again with the materialized derived extents. Nothing scored exercises it, and there is no separate `validate()`. |
| `conf.5.30.bind-dimension-names` | A reference mentioning a dimension name evaluates as a faq over the field's shape. | 4 | Reclassified to phase 5: the clause scopes the inline-test `reference` field (§6.6). The model does not implement `reference`. |
| `conf.5.30.capture-aware-no-double-wrap` | A dimension name already bound inside the reference is not wrapped again. | 4 | Reclassified to phase 5: the clause scopes the inline-test `reference` field (§6.6). The model does not implement `reference`. |
| `conf.5.30.wrt-not-free-mention` | A `wrt` target is not a free mention. | 4 | Reclassified to phase 5: the clause scopes the inline-test `reference` field (§6.6). The model does not implement `reference`. |
| `conf.5.30.dimension-name-clash-fault` | A name that is both a dimension and a build-time binding is an error. | 4 | Reclassified to phase 5: the clause scopes the inline-test `reference` field (§6.6). The model does not implement `reference`. |
| `conf.5.30.clash-scope-every-array-kind` | The clash scope covers all four build-time array kinds. | 4 | Reclassified to phase 5: the clause scopes the inline-test `reference` field (§6.6). The model does not implement `reference`. |
| `conf.5.30.1.clash-refusal-fixtures` | Each per-kind clash fixture is refused at its assertion. | 4 | Reclassified to phase 5: the clause scopes the inline-test `reference` field (§6.6). The model does not implement `reference`. |
| `conf.5.32.3.scalar-override-broadcasts` | A scalar override of a shaped parameter broadcasts and beats the default. | 1 | `conformDims` via `Static.conformShape`; `test_shape_operators_and_parameter_overrides` (`M.q: 12` over an array default). The broadcast half is proven (P-scalar-fills-declared-shape); the precedence half (the override beats the default) is in `Static.environment` and is scored but not proven. |
| `conf.5.36.1.distinct-absent-equals-false` | An absent and a false `distinct` are the same node. | 3 (fixed) | Divergence fixed: `Adapter/Templates.lean` `mapFaq` skipped any faq carrying a `distinct` field, so `distinct: false` was skipped in templates mode while the absent form was evaluated. It now skips only `distinct: true`. Review fix: the node parser `Templates.astOf` (used by both modes) still declined any faq carrying `distinct`, so a scalar `bool_and_or` faq or a faq nested in a larger expression with `distinct: false` was still declined; it now accepts `distinct: false`. New checks `test_distinct_false_is_absent` (array and scalar, templates mode) and `test_nested_distinct_false_is_absent` (static mode). |
| `conf.5.41.rank-does-not-replace-shape` | A shaped observed with a scalar RHS has every element equal to the scalar. | 1 | `conformDims`; `shaped_observed_scalar_broadcast` tier via `test_shaped_observations`. Now proven (P-scalar-fills-declared-shape). |
| `spec.4.2.broadcast-fn-scalar-op-table` | A broadcast `fn` must be a scalar operator at an admitted arity, else `invalid_broadcast_fn`. | 3 (fixed) | Divergence fixed: `broadcastArity` rejected `gamma`, `loggamma`, `erf` and `erfc`, which §4.3.4 lists as scalar operators; they now pass the check and evaluation refuses them as unsupported. Now proven against the §4.3.4 lists (P-broadcast-fn-excludes-non-pointwise-ops, P-broadcast-fn-unary-functions, P-broadcast-fn-binary-operators); `test_shape_operators_and_parameter_overrides` scores `fn: reshape`. |
| `spec.4.3.1.ragged-values-not-gathered` | Same rule as conf.5.6.4.ragged-values-must-be-gathered. | 1 | As conf.5.6.4.ragged-values-must-be-gathered. |
| `spec.4.3.1.faq-bare-array-operand` | Same rule as conf.5.6.4.faq-bare-array-operand. | 3 | As conf.5.6.4.faq-bare-array-operand: rejected, but with a type error instead of `faq_bare_array_operand`. |
| `spec.4.3.1.1.reject-unjustified-self-read` | A self-read the lag rules cannot justify is rejected, never reinterpreted. | 1 | `admitRead`; `rejections.json` and `test_admission_table`. Proven that the table's row is true of every in-range lag, and that a proven lag never faults in range (P-recurrence-lag-table-sound, P-recurrence-proven-lag-never-faults). |
| `spec.4.3.1.1.recurrence-coefficient-one` | The frame symbol's coefficient must be provably 1. | 1 | `Lag.ofAffine`; `rejections.json` (`non_affine_self_index`, `scaled_by_parameter`, `negated_frame_symbol`). Soundness proven (P-recurrence-walk-sound). |
| `spec.4.3.1.1.recurrence-coefficient-walk` | Coefficient 1 is decided by exactly the syntactic walk. | 1 | `Esm/Expr/Recurrence/Affine.lean` `walk`, over the canonical form of `Canonical/Typed.lean`; `recurrence_index_canonical_forms.esm` and `test_admission_table`, including the 64-bit limits (Q-160). Soundness proven for integer arithmetic (P-recurrence-walk-sound). |
| `spec.4.3.1.1.recurrence-walk-partials-fit` | A partial sum, difference or pinned product outside signed 64 bits is not affine. | 1 | `Affine.running` and `Affine.pinnedProduct`; the three `partial_*` cases of `rejections.json` and `test_admission_table`. Proven (P-recurrence-walk-partial-sums-fit). |
| `spec.4.3.1.1.recurrence-frame-ranges-declared` | Every output index of a recurrence declares its range. | 1 | `checkRanges`; `axis_range_omitted` and `off_axis_range_omitted`. Proven (P-recurrence-frame-ranges). |
| `spec.4.3.1.1.recurrence-axis-starts-at-one` | The recurrence axis starts at 1. | 1 | `checkRanges`; `axis_starts_at_two`, `axis_starts_at_zero` and `group_axis_starts_at_two`. Proven (P-recurrence-frame-ranges). |
| `spec.4.3.1.1.recurrence-unproven-lag-admitted` | A lag that cannot be bounded is admitted; only a provably non-positive lag is rejected. | 1 | `Lag.unproven`; fixtures 04, 08 and 12 and the pinned `inspection` of each recurrence. |
| `spec.4.3.1.1.recurrence-no-reordered-path` | No vectorized, fused or reordered evaluation of a recurrence. | 1 | As conf.5.19.2.no-reordering-path. The slice batching the clause allows is proven to give the same cells (P-recurrence-slices-agree, P-recurrence-slice-batches-admissible). |
| `spec.4.3.1.1.recurrence-rejections-table` | Each rejection situation yields its listed code. | 1 | `rejections.json`, and `test_rows_without_a_shared_case` for the rows it has no case for. |
| `spec.4.3.1.1.cycle-exemption-gated-on-candidacy` | An ill-founded self-read in a candidate is a `recurrence_*` code, never `observed_cycle`. | 1 | As conf.5.19.5.exemption-gated-on-candidacy. |
| `spec.4.3.2.makearray-region-inverted` | A region with stop < start − 1 is `makearray_region_inverted`; stop = start − 1 is empty. | 1 | `eval`/`evalCell` check `ArrayData.regionDefect` first; `evalRegions` skips empty regions. The empty case is scored by `with_empty_region` in `test_shape_operators_and_parameter_overrides`, and the inverted refusal by `scripts/run-lean-rewrite-conformance.py` on `tests/invalid/template_imports/makearray_region_inverted.esm`. Now proven (P-makearray-assembly-refuses-inverted, P-makearray-region-defect-faults-before-values, P-makearray-region-defect-faults-per-cell, P-makearray-region-defect-first-region, P-makearray-empty-region-value-unread). The assembled extent is the next clause (Q-118, ruled). Open: the load-time half ("loading MUST fail") is the templates parser's `makearray_region_inverted` check in `Templates.astOf`, which is scored but not proven. |
| `spec.4.3.2.makearray-extent` | The assembled array runs from position 1 to the largest `stop` among the non-empty regions on each axis; an uncovered position is 0 and an empty region does not count. | 1 | `ArrayData.makearray` assembles over `regionDims` (`axisExtent` per axis). Scored by the `makearray_extent` fixture of `array_expression_forms` (a first region starting at 2, an empty region with bound `[101, 100]`). Now proven (P-makearray-extent, P-makearray-axis-extent-covers-stops, P-makearray-axis-extent-attained, P-makearray-empty-region-unchanged; the worked examples `makearray_starts_at_one`, `makearray_empty_bound_ignored` and `makearray_all_empty` are checked by `rfl`). |
| `spec.4.3.2.makearray-region-out-of-range` | A non-empty region with start < 1 on some axis is `makearray_region_out_of_range`. | 1 | `Metaparameters.foldRegion` on the folded document, and `Templates` and `eval`/`evalCell` through `ArrayData.regionDefect` (first defective region; inverted before below 1 within a region). Now proven (P-makearray-region-defect-faults-before-values, P-makearray-region-defect-first-region). Scored by `scripts/run-lean-rewrite-conformance.py` on `tests/invalid/template_imports/makearray_region_out_of_range.esm`. |
| `spec.4.3.2.makearray-region-defect-order` | Among several defective regions the first in regions order decides; inverted before below 1 within a region. | 1 | `ArrayData.regionDefect` (`findSome?` over the regions) in `Templates` and `eval`/`evalCell`; `Metaparameters.foldRegion` folds regions in order. Now proven (P-makearray-region-defect-first-region). Scored by `scripts/run-lean-rewrite-conformance.py` on `tests/invalid/template_imports/makearray_region_defect_order.esm`. |
| `spec.4.3.3.computed-gather-zero-ghost` | A complete gather of a computed array expression outside its extent reads 0; inline `const` literals keep `E_TREEWALK_CONSTARRAY_OOB`. | 1 | `evalIndex` (whole-array and, through it, per-cell) returns `zero` when `computedGatherBase` holds and the subscripts leave the extent. Proven (P-full-elementwise-gather-outside-reads-zero, P-computed-gather-outside-reads-zero). Scored by `tests/conformance/array_expression_forms` `makearray_past_extent`. Ruled Q-122. |
| `spec.4.3.4.invalid-broadcast-fn-load-fails` | An absent, non-scalar or wrong-arity `fn` fails with `invalid_broadcast_fn`. | 1 | Absent `fn`: `Templates.astOf`; otherwise `eval`/`evalCell`. Scored by `test_shape_operators_and_parameter_overrides`. Now proven (P-broadcast-invalid-fn-faults-before-operands, P-broadcast-invalid-fn-faults-per-cell). Open: the load-time half is the templates parser's `invalid_broadcast_fn` check in `Templates.astOf`, which is not proven. |
| `spec.4.3.4.named-operand-not-subset-rejected` | An operand whose index sets are not a subset of the result's is `array_shape_mismatch`. | 1 | `Static.alignNamed`; `test_shape_operators_and_parameter_overrides` (`named_broadcast` declared over `rows` only). Reported when the equation is evaluated; the model has no separate `validate()`. |
| `spec.4.3.4.named-broadcast-equals-faq` | A bare elementwise expression over named operands equals the pointwise faq bit for bit. | 1 | `Static.alignNamed` rewrites named operands into the pointwise faq itself; scored fixtures `static_named_broadcast`, `bare_axis_permuted_operand`, `permuted_static_alias` (broadcast_alignment). `alignNamed` is a `partial` adapter function, so no theorem. |
| `spec.4.3.4.scalar-rhs-keeps-declared-shape` | A shaped variable with a scalar RHS gets the scalar in every element. | 1 | As conf.5.41.rank-does-not-replace-shape; now proven (P-scalar-fills-declared-shape). |
| `spec.4.3.4.unshaped-mixed-ifelse-takes-array-shape` | A mixed array/scalar `ifelse` has the array shape whichever branch is taken. | 1 | `test_array_conditionals` (`replicated`, `shaped`). Proven for the pointwise broadcast node `broadcast(fn: "ifelse")` (P-mixed-ifelse-keeps-array-extents, and a literal scalar branch in either position: P-mixed-ifelse-scalar-branch-fills, P-mixed-ifelse-scalar-then-branch-fills). A plain `ifelse` node, the spec's own example, reaches that node only through the static adapter's `alignNamed` rewrite (`Adapter/Static.lean`), which is `partial` and not proven. Templates mode does not apply the rewrite, so there a plain mixed `ifelse` is evaluated by the scalar path. |
| `spec.4.7.from-faq-document-scope` | `from_faq` resolves against every node id of the document. | 4 | Reclassified to phase 5 (document-wide name resolution, §4.7). |
| `spec.4.7.node-id-unique-per-document` | A duplicated node id is `duplicate_node_id`. | 4 | Reclassified to phase 5 (document-wide name resolution, §4.7). |
| `spec.6.3.shape-equals-faq-ranges` | A declared shape must equal a faq definition's range extents, else `array_shape_mismatch`. | 2 | `Static.resolve` applies `conformDims` to every computed observed; now proven (P-inline-array-exact-extents). No scored fixture has a mismatching declaration. |
| `spec.6.3.inline-default-matches-shape` | Inline array data must match the folded shape exactly, else `inline_array_shape_mismatch`. | 2 | As conf.5.28.4.shape-mismatch-rejected. |
| `spec.6.3.inline-array-shape-mismatch-at-load` | `validate()` reports the mismatch exactly when every axis has a load-time extent. | 3 | The timing is not modelled: the model has no `validate()` and checks every default when the model's values are built. |
| `spec.6.3.inline-array-shape-mismatch-at-build` | Axes with build-time extents: the build refuses with the same code. | 2 | As conf.5.28.4.derived-axis-build-refusal. |
| `spec.6.3.array-default-without-shape` | An array default on an unshaped variable is `array_default_without_shape`. | 3 (fixed) | Divergence fixed: `Static.conformShape` returned the array unchanged when no shape was declared. `readModel` now refuses it for parameters and unknowns; new check `test_array_default_without_shape`. Review fix: templates mode still bound such a default; it now refuses the document with the same code (new check `test_template_mode_array_default_without_shape`). |
| `spec.6.3.scalar-default-broadcast` | A scalar default on a shaped variable fills the whole grid. | 1 | `conformDims`; fixture `shaped_parameter_defaults` (static_array_semantics) and `bound[2]` in `test_shape_operators_and_parameter_overrides`. Now proven (P-scalar-fills-declared-shape). |
| `spec.6.3.1.unbound-index-symbol` | An LHS subscript naming nothing must be bound by a faq, else `unbound_index_symbol`. | 3 | The bound forms are modelled (`Static.staticDefinition`; `lhs_shell` in `test_shape_operators_and_parameter_overrides`), but an unbound subscript is reported as an unsupported form, not `unbound_index_symbol`. |
| `spec.6.3.1.bare-index-unsupported-form` | Other bare-index definitions are `indexed_definition_unsupported_form`. | 2 | `Static.staticDefinition`. `test_shaped_observations` runs the tier's passing fixtures only, not its `refusals` list. |
| `spec.6.6.2.override-array-matches-shape` | An array override must match the folded shape. | 2 | As conf.5.28.4.shape-mismatch-rejected. |
| `spec.6.6.2.scalar-override-broadcast` | A scalar override sets every element. | 1 | As conf.5.32.3.scalar-override-broadcasts. |
| `spec.9.6.6.derived-index-set-not-empty` | A range over an unmaterialized derived set is an error, never an empty contraction. | 1 | `test_missing_backing_factor_is_not_an_empty_derived_set` in `test_ragged_faq.py` scores the `derived_index_set_unmaterialized` refusal, which the adapter's value-invention step raises (`Adapter/ValueInvention.lean`, not proven). Proven only that the evaluator never returns the identity for such a range: `setSize` declines it as unsupported (P-faq-unsized-set-not-empty). |
| `spec.9.6.6.invalid-broadcast-fn` | Same as spec.4.3.4.invalid-broadcast-fn-load-fails. | 1 | As spec.4.3.4.invalid-broadcast-fn-load-fails and spec.4.2.broadcast-fn-scalar-op-table. |

## What remains

- **Not modelled (group 3).** The gated-select pushdown (CONFORMANCE §5.5.7,
  15 clauses) is the one large gap.
- **Recurrences, open.** A `join` on a recurrence, and a frame range other than
  `1 … n` off the recurrence axis, are refused as unsupported. A Float32 recurrence is evaluated only when it
  exchanges no values with other variables. The sweep theorems do not cover
  array operators or nested array-valued queries in a recurrence body.
- **Wrong diagnostic codes (group 3).** A bare shaped name in a faq body is
  rejected with a type error rather than `faq_bare_array_operand`. An unbound
  LHS subscript is reported as an unsupported form rather than
  `unbound_index_symbol`.
- **Validate-time verdicts.** The model has no `validate()`, so the clauses
  that distinguish load-time from build-time refusals
  (`spec.6.3.inline-array-shape-mismatch-at-load`,
  `conf.5.6.4.no-undefined-index-set-without-registry`) cannot be stated.
- **Group 2, checks to add.** Scoring Lean on `pde_inline_array_overrides`,
  `join_keys` and the `refusals` list of `pde_inline_observed_indexed_lhs`
  would move `conf.5.28.4.*`, `spec.6.3.inline-default-matches-shape`,
  `spec.6.6.2.override-array-matches-shape`,
  `spec.6.3.1.bare-index-unsupported-form`,
  `conf.5.5.8.float-data-not-key` and `conf.5.5.8.computed-key-exact-equality`
  to group 1.
- **Proofs not attempted.** The ragged-values check (`checkRaggedUses`), the
  driven join fold against the full product with the key equality in the
  filter, `JoinPartners.ofKeys` equality on binary64 keys, and the
  named-operand alignment (`alignNamed` is a `partial` adapter function).
- **Load-time refusals.** The templates parser's `makearray_region_inverted`
  and `invalid_broadcast_fn` checks (`Templates.astOf`) are scored but not
  proven; the proofs cover the evaluator's refusals only.
- **Bin-key candidates.** `JoinPartners.ofKeys` against
  `Esm.Determinism.equalityMatches` (`conf.5.8.5.candidate-set-byte-identical`,
  `conf.5.8.6.permuted-variant-collapses`).
- **Plain `ifelse` in templates mode.** Not rewritten to the pointwise
  broadcast node, so a mixed array/scalar plain `ifelse` takes the scalar
  path there.
- **Ruled question.** Q-118, the extent of an assembled `makearray`, was ruled
  2026-12-17 (`1 … max stop` over the non-empty regions) and is now the clause
  `spec.4.3.2.makearray-extent`.
