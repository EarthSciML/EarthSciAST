---
title: "optimization_passes"
description: "Stable function · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** function · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `optimization_passes` | not exported | `optimization_passes` | `optimization_passes` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
optimization_passes()
```

```julia
optimization_passes() -> Tuple{Vararg{PassInfo}}
```

The optimization passes of this binding, in the order a build runs them
(esm-libraries-spec §2.5.14): the document passes, then the native compiler's
backend passes.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/EarthSciAST.jl/src/passes.jl#L127)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this function.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
optimization_passes() -> tuple[PassInfo, ...]
```

The optimization passes of this binding, in the order a build runs them.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/earthsci-ast-py/src/earthsci_ast/passes.py#L89)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub fn optimization_passes() -> &'static [PassInfo]
```

The passes of this binding, in the order a build runs them.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/earthsci-ast-rs/src/passes.rs#L361) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/fn.optimization_passes.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this function.</p>

</div>

</div>
