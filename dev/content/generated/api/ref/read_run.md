---
title: "read_run"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `ReadRun` | not exported | `ReadRun` | `ReadRun` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct ReadRun
ReadRun(lo::Int64, hi::Int64, kind::Symbol, at::Int64)
ReadRun(lo, hi, kind, at)
```

```julia
ReadRun
```

Output indices `lo:hi`, each reading one element along an axis: the output
index plus `at` when `kind` is `:offset`, element `at` when it is `:element`.
Runs may overlap: an output index then reads one element per run holding it.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/EarthSciAST.jl/src/range/element_reads.jl#L19)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this type.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class ReadRun
ReadRun(low: int, high: int, kind: Literal['offset', 'element'], at: int)
```

For the output indices `low` to `high`: the index plus `at`, or, when
`kind` is `"element"`, the element `at` for all of them.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-py/src/earthsci_ast/jax_compiler/element_reads.py#L29)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub struct ReadRun {
    pub lo: i64,
    pub hi: i64,
    pub at: ReadAt,
}
```

Output indices `lo..=hi`, each reading the element `at` names. Runs may
overlap: an output index then reads one element per run that holds it.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-rs/src/simulate_array/range/reads.rs#L66) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.ReadRun.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
