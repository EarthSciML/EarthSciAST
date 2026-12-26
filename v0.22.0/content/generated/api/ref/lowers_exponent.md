---
title: "lowers_exponent"
description: "Stable function · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** function · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `lowers_exponent` | not exported | `lowers_exponent` | `lowers_exponent` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
lowers_exponent(c::Real)
```

```julia
lowers_exponent(c) -> Bool
```

Whether the power-lowering pass (esm-libraries-spec §2.5.14) rewrites a power
whose exponent is the literal `c`.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/32034b0573ec8adc30c7a8882fd8da445f941ecf/pkg/EarthSciAST.jl/src/power_lowering.jl#L44)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this function.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
lowers_exponent(c: float) -> bool
```

Whether the pass rewrites a power whose exponent is the literal `c`.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/32034b0573ec8adc30c7a8882fd8da445f941ecf/pkg/earthsci-ast-py/src/earthsci_ast/power_lowering.py#L53)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub fn lowers_exponent(c: f64) -> bool
```

Whether the pass rewrites a power with the literal exponent `c`.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/32034b0573ec8adc30c7a8882fd8da445f941ecf/pkg/earthsci-ast-rs/src/power_lowering.rs#L81) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/fn.lowers_exponent.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this function.</p>

</div>

</div>
