---
title: "cell_elements"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `CellElements` | not exported | not exported | `CellElements` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct CellElements
CellElements(at::Union{Nothing, Vector{Int64}}, exact::Bool)
CellElements(at, exact)
```

```julia
CellElements
```

The elements of one variable a list of cells reads ([`reads_at_cells`](/generated/api/ref/reads_at_cells)):
`at`, ascending 1-based column-major positions within the variable, or
`nothing` for every element; and whether each read they come from is `exact`.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/EarthSciAST.jl/src/range/element_reads.jl#L97)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this type.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

<p class="api-absent">Python does not export this type.</p>

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub struct CellElements {
    pub at: Option<Vec<usize>>,
    pub exact: bool,
}
```

The elements of one variable a list of cells reads.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/earthsci-ast-rs/src/simulate_array/range/reads.rs#L122) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.CellElements.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
