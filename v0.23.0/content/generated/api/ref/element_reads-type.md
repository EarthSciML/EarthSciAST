---
title: "element_reads (type)"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `ElementReads` | not exported | not exported | `ElementReads` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct ElementReads
ElementReads(reads::Vector{ElementRead}, evaluations::Int64, output_sets::Dict{String, Vector{String}}, output_extents::Dict{String, Vector{UnitRange{Int64}}}, extents::Dict{String, Vector{UnitRange{Int64}}})
ElementReads(reads, evaluations, output_sets, output_extents, extents)
```

```julia
ElementReads
```

The report of [`element_reads`](/generated/api/ref/element_reads-function): `reads`, a vector of
[`ElementRead`](/generated/api/ref/element_read), and `evaluations`, the number of subscript evaluations
it took, which is what its cost is measured by.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/EarthSciAST.jl/src/range/element_reads.jl#L82)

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
pub struct ElementReads {
    pub reads: Vec<ElementRead>,
    /* private fields */
}

impl ElementReads { pub fn evaluations(&self) -> u64 }

impl ElementReads { pub fn at_cells(&self, sets: &[String], cells: &[i32]) -> BTreeMap<String, CellElements> }
```

The report of `RhsProgram::element_reads`.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/earthsci-ast-rs/src/simulate_array/range/reads.rs#L138) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.ElementReads.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
