---
title: "parameter_vector"
description: "Stable function · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** function · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `parameter_vector` | not exported | `parameter_vector` | not exported | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
parameter_vector(x)
parameter_vector(x, overrides::AbstractDict)
parameter_vector(ks::KernelSet)
parameter_vector(ks::KernelSet, overrides::AbstractDict)
```

```julia
parameter_vector(prog, overrides = Dict()) -> Vector{Float64}
```

The parameter vector of `prog` in [`parameters`](/generated/api/ref/parameters) order: each entry the
override named for it, else its default. Strict: an override naming no
parameter, or a parameter with neither, is an error naming it.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/EarthSciAST.jl/src/rhs_program.jl#L252)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this function.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
parameter_vector(prog: Program | KernelSet, overrides: Mapping[str, float] | None = None) -> np.ndarray
```

The parameter vector of `prog`: the declared defaults, and `overrides` by
flattened name. An unknown name, or a parameter with no value, is an error.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-py/src/earthsci_ast/range_restricted.py#L93)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

<p class="api-absent">Rust does not export this function.</p>

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this function.</p>

</div>

</div>
