---
title: "axis_read"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `AxisRead` | not exported | `AxisRead` | `AxisRead` | not exported |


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

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/EarthSciAST.jl/src/range/element_reads.jl#L35)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this type.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class AxisRead
AxisRead(kind: Literal['runs', 'fixed', 'every'], axis: int | None = None, runs: tuple[ReadRun, ...] = (), ranges: tuple[Range, ...] = ())
```

What is read along one axis of a variable: `runs` that follow the output
axis `axis`, counted from zero, the same `ranges` for every output element,
or every element.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-py/src/earthsci_ast/jax_compiler/element_reads.py#L40)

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

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-rs/src/simulate_array/range/reads.rs#L74) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/enum.AxisRead.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
