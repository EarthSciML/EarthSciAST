# Run-time gather subscripts (`runtime_gather_rounding`)

esm-spec §4.3.3, CONFORMANCE_SPEC §5.5.5: a gather whose subscript is known
only at run time (computed from a state, a parameter or an observed) reads the
element at the nearest integer, with a half rounded AWAY from zero, which is
Rust's `f64::round`: 0.5 is 1, 2.5 is 3, -2.5 is -3. A subscript that is not
finite lies outside the array: `+Inf` past its end, `-Inf` before its start,
`NaN` at no position, so the gather's own out-of-range rule applies. For a state
gather that is the zero ghost.

## What it closed

Julia rounded a run-time subscript to EVEN (`round(Int, x)`), so 2.5 read
element 2 and 0.5 read nothing, and `round(Int, Inf)` threw `InexactError` out
of the right-hand side, where Rust read 0. Julia now reads every run-time
subscript through one rule, `_runtime_sub` (`src/tree_walk/node.jl`): the
walk, the emitted kernels, the out-of-place subscripts and the run-time
`makearray` region choice.

## Fixture

`fixtures/runtime_gather_rounding.esm`: `v = [10, 20, 30, 40]` is a state, and
each subscript is a scalar STATE with no tendency, so no build folds it. The
assertions read `v` at 0.5, 1.5, 2.5 and 4.5 (10, 20, 30 and the zero ghost;
rounding to even gives 0, 20, 20 and 40), at `1/0`, `-1/0` and `0/0` (each the
zero ghost), and an inline `const` table at 2.5 (its third element). The four reads outside the array are
integrated (`D(rate_x) = g_x` from 0, asserted at t = 1), so each is read by
the right-hand side's run-time gather rather than by the assertion's own
evaluation of an observed at a sampled state. Julia and Rust run it under
`interpreter` and `native`, and Python under `jax`; the golden is the Julia
interpreter's.

Negative halves land outside every array under either rule, so no gather can
tell them apart. Each binding pins them in its own unit tests (Julia:
`test/runtime_gather_rounding_test.jl`).

## Scope

Python's `interpreter` and `native` compilers are scope-excluded: their run-time
gather rounds a half to even and lets NumPy wrap a subscript of 0 or below to
the far end of the axis. That is a known divergence, not a refusal, and is
recorded in the manifest until that gather takes the same rule. Python's `jax`
compiler follows the rule and is required. Lean excludes the fixture because shaped variables
are outside its scalar model.
