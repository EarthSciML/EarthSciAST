# Run-time providers and the forcing they give (`provider_forcing`)

What a Problem built with run-time data providers (`providers`, the
construction option of `esm_problem`) reads for a data-fed parameter, and what
`rhs_program` takes from it as the default forcing set. API_SPEC.md §5.8,
"Forcing sets" ("Default"), is the surface; esm-libraries-spec.md §2.5.2 says
providers are sampled at construction.

There is one document, `fixtures/provider_forcing.esm`: a model `Fed` whose
right-hand side `D(u[i]) = s E[i, 2] - k u[i]` reads a gridded `E[x, y]` and a
scalar `s`, both fed by the data source `met` and both with scalar defaults.
Every value a provider delivers is a dyadic rational, so the right-hand side at
`u = 1` is exact and `du_default` can be written down.

## Who runs it

| Binding | Test file |
|---|---|
| Julia | `pkg/EarthSciAST.jl/test/conformance_provider_forcing_test.jl` |
| Rust | `pkg/earthsci-ast-rs/tests/provider_forcing_conformance.rs` |
| Python | `pkg/earthsci-ast-py/tests/test_provider_forcing_program.py`, gated by `scripts/run-program-surface-conformance.py` |

Python runs the cases under `compiler="jax"`, the only one of its compilers with an
`rhs_program`, and compares checks 3 and 4 at the algebraic tolerance class of
CONFORMANCE_SPEC.md §5.38.2 instead of bitwise. TypeScript and Go have no
simulator.

## Providers

Each entry of a case's `providers` is passed under its `key`. It delivers one
field, keyed by `key`, whose value at time `t` is `base + slope * t`
elementwise. `base` is nested row-major (outer list = first index) over
`shape`; a 0-d field is one number. An empty `refresh_times` makes it a const
provider, and otherwise it is discrete with those refresh times.

- Julia: `provider_sample(p, t)` returns `Dict(key => field)` (a 0-d field as a
  one-element vector) and `provider_refresh_times(p)` the times.
- Rust: a `DataProvider` whose `sample()` returns the field (const
  providers only, `slope = 0`), whose `refresh(t)` returns `Some` of the field
  at `t`, and whose `refresh_times()` returns the times.
- Python: `sample(t)` returns the field at `t`; a discrete provider also has
  `refresh(when)` and `refresh_times()`.

Every Problem is built with the binding's compiler (`compilers`) and the manifest's `tspan`, and
with `sample_time` when a case gives one.

## Checks every case runs

1. `forcing_slots(prog)` equals `forcing_slots` (name, shape and kind, in
   order).
2. Each buffer of `default_forcing_set(prog)` / `prog.default_forcing()` equals
   `default_forcing[slot]`, column-major, bitwise.
3. The program's right-hand side at the default state (`u = 1`), the default
   parameter vector, `t = tspan[0]` and the default forcing set equals
   `du_default` bitwise.
4. The Problem's own right-hand side (Julia `prob.f!`; Rust
   `EsmProblem::debug_solve_rhs`, the taped right-hand side the solve integrates)
   at its initial state, its parameters and `t = tspan[0]` equals `du_default`
   bitwise.

## Reads outside the extent

`reads_outside_extent` in the manifest has a document of its own,
`fixtures/refreshed_reads_outside_extent.esm`, and check 4 alone
(`problem_du`), under each compiler it lists. `D(w[i]) = E[i - 2] + 8 E[i - 1 -
w[i]]` runs over more cells than the refreshed field `E` has, so both terms read
it before its start and past its end, the second at a subscript known only at
run time. A field refreshed during the run reads 0 there (esm-spec §4.3.3,
CONFORMANCE_SPEC §5.5.5). Python's `interpreter` and `native` run it too: it
needs no `rhs_program`. Julia is not listed: it refuses such a read with
`E_TREEWALK_PGATHER_OOB`, a known divergence from the rule.

## Cases

| Case | What it pins |
|---|---|
| `no_providers` | the control: each declared default is the value |
| `const_qualified_keys` | const providers keyed by the qualified names `Fed.E`, `Fed.s` on a document with one model |
| `const_bare_keys` | the same const providers keyed by the bare names `E`, `s` |
| `discrete_at_tspan_start` | discrete providers are sampled at construction, at `sample_time`, which defaults to `tspan[0]` |
| `discrete_at_sample_time` | the same providers sampled at an explicit `sample_time = 0.25` |
| `discrete_bare_keys` | the discrete providers of `discrete_at_tspan_start` keyed by the bare names `E`, `s` |
| `exact_key_shadows_bare_key` | providers keyed `Fed.s` and `s`: the exact key wins and the bare key's provider is not read |
