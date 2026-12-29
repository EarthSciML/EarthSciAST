# `build_refusals`: documents every simulating binding declines

This tier holds documents that have no answer. Each one is loaded, and the
build or the run declines it with a coded diagnostic (CONFORMANCE_SPEC §5.45.3,
"A fault fixture"). It belongs here when the refusal can be seen from the
document alone: a refusal of a misused binding call, of a caller's array or of
an internal function has no document and stays in that binding's own tests.

## What a fixture holds

The documents are under `invalid/`, which the native coverage census leaves out
(`../native_coverage/README.md`): a compiler that declines one has no gap.

`expected_fault.code` is Julia's code, and `binding_codes` the spelling of a
binding that declines the same thing under another name. `reason` says which rule
the document breaks. There is no golden. The inline test's assertions hold a
value that a binding which missed the fault could plausibly answer, so an answer
is red even where the assertion passes. An assertion at `t = 1` is there because
a build may accept the document and the right-hand side must run to show it.

Related documents live elsewhere: the axis mismatches of esm-spec §4.3.4 in
`broadcast_alignment`, a recurrence read outside its axis in `recurrence`,
subscripts outside a constant array in `const_array_gather_bounds`, the balance
of the initialization system in `ic_system`, state reads in an `ic` equation in
`ic_at_start`, declared join key columns in `join_keys`, and the constructs no
tree-walk compiler has in `unsupported_construct`.

## The fixtures

"same" is the Julia code. Both compilers are meant unless one is named.

| Fixture | Julia | Python | Rust |
|---|---|---|---|
| `unlowered_div_in_dead_observed` | `unlowered_operator` | same | same |
| `unlowered_godunov_hamiltonian_in_dead_observed` | `unlowered_operator` | same | same |
| `unlowered_operator_in_dead_elementwise_array` | `unlowered_operator` | same | same |
| `unlowered_operator_in_dead_array` | `unlowered_operator` | same | same |
| `unlowered_operator_in_ic` | `unlowered_operator` | same | same |
| `array_observed_cycle_through_scalar` | `E_TREEWALK_OBSERVED_CYCLE` | `observed_cycle` | `observed_cycle` |
| `scalar_observed_cycle` | `E_TREEWALK_OBSERVED_CYCLE` | `observed_cycle` | `observed_cycle` |
| `array_bool_and_or_contraction_in_derivative` | `E_TREEWALK_ARRAYOP_UNSUPPORTED_SEMIRING` | excluded | excluded |
| `gather_with_too_many_subscripts` | `E_TREEWALK_INDEX_NDIM` | excluded | excluded (interpreter); excluded (native) |
| `index_of_a_gathered_number` | `E_TREEWALK_UNSUPPORTED_OP` | `E_TREEWALK_INDEX_ON_SCALAR`; excluded (jax) | `E_TREEWALK_INDEX_ON_SCALAR` |
| `index_of_a_loop_symbol` | `E_TREEWALK_UNSUPPORTED_OP` | `E_TREEWALK_INDEX_ON_SCALAR`; excluded (jax) | `E_TREEWALK_INDEX_ON_SCALAR` |
| `producer_operands_of_different_extent` | `array_shape_mismatch` | same | same |
| `array_in_reduction_body` | `faq_array_body` | same | same |
| `array_in_reduction_filter` | `faq_array_body` | same | same |
| `literal_array_in_reduction_body` | `faq_array_body` | same | same |
| `one_element_array_in_reduction_body` | `faq_array_body` | same | same |
| `array_in_nested_reduction_body` | `faq_array_body` | same | same |
| `definition_computes_array_in_reduction_body` | `faq_array_body` | same | same |
| `definition_reduces_array_argument` | `faq_array_body` | same | same |
| `body_array_on_inline_range` | `array_shape_mismatch` | same | same |
| `body_array_over_other_index_set` | `array_shape_mismatch` | same | same |
| `body_array_axis_named_twice` | `array_shape_mismatch` | same | same |
| `body_literal_of_other_extent` | `array_shape_mismatch` | same | same |
| `field_ic_reads_coordinate_over_empty_set` | `E_TREEWALK_UNSUPPORTED_EQUATION` | excluded | `E_TREEWALK_MISSING_INITIAL_VALUE` |
| `missing_initial_value` | `E_TREEWALK_MISSING_INITIAL_VALUE` | same | same |
| `field_ic_over_empty_set` | `E_TREEWALK_UNSUPPORTED_EQUATION` | `E_TREEWALK_MISSING_INITIAL_VALUE` | `E_TREEWALK_MISSING_INITIAL_VALUE` |
| `self_reading_initialization_equation` | `unsupported_construct` | same | same |
| `divide_with_three_operands` | `E_TREEWALK_ARITY` | `operator_arity` | `invalid_operator_arity` |
| `power_with_three_operands` | `E_TREEWALK_ARITY` | `operator_arity` | `invalid_operator_arity` |
| `atan2_with_three_operands` | `E_TREEWALK_ARITY` | `operator_arity` | `invalid_operator_arity` |
| `template_guard_does_not_protect_argument` | `E_TREEWALK_CONSTARRAY_OOB` | same | same |
| `join_key_names_nothing` | `E_TREEWALK_JOIN_UNKNOWN_KEY` | excluded | excluded |
| `join_key_set_bound_twice` | `E_TREEWALK_JOIN_AMBIGUOUS_KEY` | `join_side_ambiguous` | excluded |
| `join_keys_of_different_types` | `E_TREEWALK_JOIN_KEY_TYPE` | excluded | excluded |
| `join_key_float_members` | `float_join_key` | `join_key_invalid_type` | excluded |
| `undeclared_index_set` | `E_TREEWALK_UNDECLARED_INDEX_SET` | excluded | excluded |
| `undeclared_name_in_ic` | `undefined_variable` | same | same |
| `equation_defines_parameter` | `equation_defines_parameter` | same | same |
| `equation_defines_subsystem_parameter` | `equation_defines_parameter` | same | same |
| `inline_range_defines_declared_axis` | `array_shape_mismatch` | same | same |
| `inline_range_defines_declared_scalar` | `array_shape_mismatch` | excluded | excluded |
| `definition_rearranged_extents` | `array_shape_mismatch` | same | same |
| `definition_flattened_array`, `derivative_flattened_array` | `array_shape_mismatch` | same | same |

## The exclusions

A named exclusion records a compiler that does not give the fault, and what it
does instead; the runner holds the compiler to that. The entries are defects or
missing codes to fix, not licensed differences. They are of three kinds:

* **`"outcome": "evaluated"`: the document is evaluated.** Rust answers
  `join_key_names_nothing` (the join clause is dropped) and
  `join_keys_of_different_types` (no pair matches). Its `interpreter` answers
  `gather_with_too_many_subscripts` (the read is 0).
* **`"outcome": "uncoded_failure"`: every assertion fails with neither a value
  nor a code.** The message that declines the document has no code, or the
  failure comes later from an unrelated check.
* **`"code"`: the document is declined with a code for something else.** Rust's
  `native` reports `compiler_refused_rule`, which says that the compiler cannot
  run a legal document.

## Running it

```bash
# The always-on guard: no binding needed.
python3 scripts/run-inline-tests-conformance.py \
    --manifest tests/conformance/build_refusals/manifest.json --self-test

# One binding under one compiler; EARTHSCI_INLINE_TESTS_ADAPTER_<BINDING>
# names its adapter command.
python3 scripts/run-inline-tests-conformance.py \
    --manifest tests/conformance/build_refusals/manifest.json \
    --bindings julia --compiler native --output /path/to/report.json
```
