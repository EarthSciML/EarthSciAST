---
title: "initial_state"
description: "Stable function · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** function · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| not exported | not exported | `initial_state` | `initial_state` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

<p class="api-absent">Julia does not export this function.</p>

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this function.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
initial_state(prob: Any) -> np.ndarray
```

The state the Problem integrates from, in the order of its element names.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-py/src/earthsci_ast/range_restricted.py#L87)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub fn initial_state(prob: &EsmProblem) -> Result<Vec<f64>, SimulateError>
```

The initial state `prob` integrates from, one value per state element,
aligned with `EsmProblem::state_variable_names`.

This is the state every solve of `prob` starts from at `tspan.0`, built
the same way: per element, the first of the Problem's `u0` override
(`ProblemOptions::u0`), an initialization equation (esm-spec §6.2), an
`ic` equation or field initial condition (§11.4, §11.4.1; a scoped or
coordinate-expression `ic` included), and the variable's declared
`default`, with the Problem's parameters (`ProblemOptions::p`, else
their defaults) bound in every initial condition's scope (§6.6.5).
`crate::RhsProgram::default_state` is the declared defaults alone.

Nothing is integrated, and the result does not depend on any solver
option. An `ic` right-hand side reads each data-fed field at `tspan.0`
(esm-spec §11.4.2): the providers of the discrete-cadence fields it reads
are sampled there into a buffer of their own, without writing the
Problem's forcing, so calling this before or after a solve gives the same
state, and a solve after it still starts from the record in effect at its
start. Julia's equivalent is the `prob.u0` field, indexed through
`prob.var_map`.

**Errors**

`SimulateError::NotDynamic` for a Problem with no right-hand side to
integrate, and every error building the initial state raises in a solve:
`SimulateError::InvalidInitialCondition` for an element none of the four
sources values, and the error of an initial condition that cannot be
evaluated.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-rs/src/problem/solve.rs#L242) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/fn.initial_state.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this function.</p>

</div>

</div>
