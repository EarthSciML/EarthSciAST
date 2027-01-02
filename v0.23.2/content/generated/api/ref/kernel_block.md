---
title: "kernel_block"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `KernelBlock` | not exported | `KernelBlock` | `KernelBlock` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct KernelBlock
KernelBlock(label::String, offset::Int64, shape::Vector{Int64})
KernelBlock(label, offset, shape)
```

```julia
KernelBlock(label, offset, shape)
```

One output's block of a kernel's `out` (`offset` 1-based).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/EarthSciAST.jl/src/strip_expose.jl#L740)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this type.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class KernelBlock
KernelBlock(label: str, offset: int, shape: tuple[int, ...])
```

One output of a kernel: its label, its offset counted from zero and its
shape. The block is column-major.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-py/src/earthsci_ast/jax_compiler/kernels.py#L30)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub struct KernelBlock {
    pub label: String,
    pub offset: usize,
    pub shape: Vec<usize>,
}
```

One output's block of a kernel's `out` (0-based `offset`).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-rs/src/simulate_array/range/kernels.rs#L216) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.KernelBlock.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
