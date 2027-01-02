---
title: "forcing_slot"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `ForcingSlot` | not exported | `ForcingSlot` | `ForcingSlot` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct ForcingSlot
ForcingSlot(name::String, shape::Vector{Int64}, kind::Symbol)
ForcingSlot(name, shape, kind)
```

```julia
ForcingSlot
```

One buffer of a [`ForcingSet`](/generated/api/ref/forcing_set-type) ([`forcing_slots`](/generated/api/extension/julia#x-forcing_slots)): the flattened
`name`, its resolved `shape` (empty for a 0-d input) and its `kind`: `:forcing`
(an externally fed parameter: its `update` takes its value from a data source or
a handler) or `:array_parameter` (any other parameter the program reads as a
run-time array: a shaped parameter with a value under
`esm_problem(…; runtime_array_parameters = true)`, or one whose buffer the
caller bound through `param_arrays`).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/EarthSciAST.jl/src/rhs_program.jl#L49)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this type.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class ForcingSlot
ForcingSlot(name: str, kind: str, shape: Shape, element_type: ElementType = 'float64', exact: bool = False)
```

A buffer. Its `kind` is `"forcing"` for a parameter that data feeds and
`"array_parameter"` for one whose value a caller may replace.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-py/src/earthsci_ast/array_program/nodes.py#L470)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub struct ForcingSlot {
    pub name: String,
    pub shape: Vec<usize>,
    pub kind: SlotKind,
}

impl ForcingSlot { pub fn len(&self) -> usize }

impl ForcingSlot { pub fn is_empty(&self) -> bool }
```

One buffer of a [`ForcingSet`](/generated/api/ref/forcing_set-type): the variable it serves, its shape, and its
kind. The buffer holds `shape`'s element count (one for a 0-d slot),
column-major, first index fastest.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-rs/src/simulate_array/range/forcing.rs#L166) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.ForcingSlot.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
