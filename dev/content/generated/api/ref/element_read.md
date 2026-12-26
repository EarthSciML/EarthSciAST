---
title: "element_read"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `ElementRead` | not exported | not exported | `ElementRead` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct ElementRead
ElementRead(output::String, cells::Vector{Vector{UnitRange{Int64}}}, variable::String, kind::Symbol, axes::Vector{AxisRead}, exact::Bool, indexes::Vector{Vector{Int64}})
ElementRead(output, cells, variable, kind, axes, exact, indexes)
ElementRead(output, cells, variable, kind, axes, exact)
```

```julia
ElementRead
```

One read (API_SPEC §5.8, "Element reads"): the elements `output` reads of
`variable` (`kind`: `:state` or `:parameter`), for the output elements in
`cells`, which gives the index ranges per axis of `output`. An output element
reads the product of what `axes`, one [`AxisRead`](/generated/api/ref/axis_read) per axis of
`variable`, give at its indices. `exact` says whether these are exactly the
elements the definition names; when `false` some of them may not be read, and
none that is read is missing. A read is a value: do not change the vectors it
holds, because [`reads_at_cells`](/generated/api/ref/reads_at_cells) looks runs up in an index built with
it. A report's own `reads` may be filtered.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/46859c29d8bf5ddd8c9382245c9bb5267d1d47c6/pkg/EarthSciAST.jl/src/range/element_reads.jl#L55)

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
pub struct ElementRead {
    pub output: String,
    pub cells: Vec<Vec<(i64, i64)>>,
    pub variable: String,
    pub kind: ReadKind,
    pub exact: bool,
    /* private fields */
}

impl ElementRead { pub fn axes(&self) -> &[AxisRead] }
```

One read (API_SPEC §5.8, "Element reads"): the elements `output` reads of
`variable`, for the output elements in `cells`. An output element reads the
product of what `axes` give at its indices.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/46859c29d8bf5ddd8c9382245c9bb5267d1d47c6/pkg/earthsci-ast-rs/src/simulate_array/range/reads.rs#L88) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.ElementRead.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
