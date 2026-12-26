---
title: "axis_read"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `AxisRead` | not exported | not exported | `AxisRead` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct AxisRead
AxisRead(kind::Symbol, axis::Int64, runs::Vector{ReadRun}, ranges::Vector{UnitRange{Int64}})
AxisRead(kind, axis, runs, ranges)
```

```julia
AxisRead
```

The elements read along one axis of a variable. `kind` is `:runs` (a function
of the output's index along its axis `axis`, as `runs`), `:fixed` (the same
elements, `ranges`, for every output index) or `:every` (every element: the
subscript is not resolved when the program is built).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/EarthSciAST.jl/src/range/element_reads.jl#L35)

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
pub enum AxisRead {
    Runs { axis: usize, runs: Vec<ReadRun> },
    Fixed(Vec<(i64, i64)>),
    Every,
}
```

The elements read along one axis of a variable.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/earthsci-ast-rs/src/simulate_array/range/reads.rs#L74) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/enum.AxisRead.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
