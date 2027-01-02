---
title: "cell_elements"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `CellElements` | not exported | `CellElements` | `CellElements` | not exported |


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

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/EarthSciAST.jl/src/range/element_reads.jl#L97)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this type.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class CellElements
CellElements(at: np.ndarray | None, exact: bool)
```

The elements of one variable that a list of cells reads: column-major
positions, or `None` for every element.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-py/src/earthsci_ast/jax_compiler/element_reads.py#L79)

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

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-rs/src/simulate_array/range/reads.rs#L122) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.CellElements.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
