# `join.on` key columns (`join_keys`)

Cross-binding conformance for the key-column rules of CONFORMANCE_SPEC §5.5.8
(and §5.5.1 rule 1). `manifest.json` lists the fixtures; Julia, Python and Rust
each run them through their inline-test runner.

| Fixture | Key column | Outcome |
|---|---|---|
| `declared_noninteger_key.esm` | a shaped parameter with inline data holding 2.5 | refused at build, `float_join_key`, naming `tbl_key` |
| `declared_const_noninteger_key.esm` | an unknown defined by a `const` equation holding 2.5 | refused at build, `float_join_key`, naming `tbl_key` |
| `computed_noninteger_key.esm` | two computed observeds holding halves (`k / 2`, `r / 2`) | admitted, compared by exact binary64 equality: each key matches one row |

A `refused` case has no actual value; its message carries the code and the
column. A `value` case carries the expected answer, compared at `1e-12`.

Runners: `pkg/EarthSciAST.jl/test/join_keys_conformance_test.jl`,
`pkg/earthsci-ast-py/tests/test_join_keys_conformance.py` and
`pkg/earthsci-ast-rs/tests/join_keys_conformance.rs`, each the same loop as the
binding's `value_invention_materialize` runner.
