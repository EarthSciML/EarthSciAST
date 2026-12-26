---
title: "pass_record"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `PassRecord` | not exported | `PassRecord` | `PassRecord` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct PassRecord
PassRecord(name::String, level::Symbol, backend::Union{Nothing, Symbol}, ran::Bool, fired::Int64)
PassRecord(name, level, backend, ran, fired)
```

```julia
PassRecord
```

What one pass did in one build: `name`, `level` (`:document` or `:backend`),
`backend` (the backend a backend pass ran for, `:native` or `:xla`; `nothing`
for a document pass), `ran` (whether it ran; a pass that ran may have found
nothing to do) and `fired` (how often it changed something, in the pass's own
unit: models rewritten, powers rewritten, simplification rules applied,
sub-trees merged, folds emitted, conditionals emitted to evaluate only their
taken operand, prelude values tiered or shared, kernels merged away).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/46859c29d8bf5ddd8c9382245c9bb5267d1d47c6/pkg/EarthSciAST.jl/src/passes.jl#L138)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this type.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class PassRecord
PassRecord(name: str, level: str, backend: str | None, ran: bool, fired: int)
```

What one pass did in one build: whether it ran and how often it fired
(for `projection_pushdown`, 1 when the desugar matched; for
`power_lowering`, the powers rewritten; for `simplification`, the rule
applications). `backend` is
the backend a backend pass ran for, `None` for a document pass.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/46859c29d8bf5ddd8c9382245c9bb5267d1d47c6/pkg/earthsci-ast-py/src/earthsci_ast/passes.py#L41)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub struct PassRecord {
    pub name: &'static str,
    pub level: PassLevel,
    pub backend: Option<&'static str>,
    pub ran: bool,
    pub fired: u64,
}
```

What one pass did in one build.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/46859c29d8bf5ddd8c9382245c9bb5267d1d47c6/pkg/earthsci-ast-rs/src/passes.rs#L612) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.PassRecord.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
