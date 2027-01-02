---
title: "reads_at_cells"
description: "Stable function · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** function · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `reads_at_cells` | not exported | `reads_at_cells` | not exported | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
reads_at_cells(r::ElementReads, sets, cells::AbstractMatrix{<:Integer})
```

```julia
reads_at_cells(r::ElementReads, sets, cells) -> Dict{String, CellElements}
```

The elements the outputs at `cells` read, per state and array parameter.
`cells` holds one 1-based index per set of `sets` and per cell (`length(sets)`
rows), as [`lanes`](/generated/api/ref/lanes) programs take them. An output lies on a cell when its
index along each set of `sets` it carries is the cell's; one that lacks a set,
or has one element along it, lies on every cell. An output that carries a set
twice is matched on its first axis over it.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/EarthSciAST.jl/src/range/element_reads.jl#L1167)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this function.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
reads_at_cells(reads: ElementReads, sets: Sequence[str], cells: Any) -> dict[str, CellElements]
```

The elements a list of cells reads, by variable.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-py/src/earthsci_ast/range_restricted.py#L139)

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
