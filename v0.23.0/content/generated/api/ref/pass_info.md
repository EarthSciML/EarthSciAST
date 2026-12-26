---
title: "pass_info"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `PassInfo` | not exported | `PassInfo` | `PassInfo` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct PassInfo
PassInfo(name::String, level::Symbol, backends::Tuple{Vararg{Symbol}}, default_on::Bool, may_change::Symbol, summary::String, plan_field::Union{Nothing, Symbol})
PassInfo(name, level, backends, default_on, may_change, summary, plan_field)
```

```julia
PassInfo
```

One optimization pass ([`optimization_passes`]):

* `name` — the name a switch and a report use;
* `level` — `:document` (rewrites the document before any compiler) or
  `:backend` (changes how a backend executes, never a result);
* `backends` — the backends a backend pass exists for (`:native`, the in-place
  kernels; `:xla`, the out-of-place form the StableHLO emitter lowers); empty
  for a document pass, which every compiler consumes;
* `default_on` — whether it runs when no switch names it;
* `may_change` — `:nothing`, `:last_bits` (a document pass only), or
  `:nan_payload` (a NaN result may have another sign and payload; every other
  value keeps its bits);
* `summary` — what it does.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/EarthSciAST.jl/src/passes.jl#L28)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this type.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class PassInfo
PassInfo(name: str, level: str, backends: tuple[str, ...], default_on: bool, may_change: str, summary: str)
```

One optimization pass.

`level` is `"document"` or `"backend"`; `backends` the backends a
backend pass exists for (empty for a document pass, which every compiler
consumes); `may_change` is `"nothing"`, `"last_bits"` (a document
pass only) or `"nan_payload"` (a NaN may change sign and payload, and
every other value keeps its bits).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/earthsci-ast-py/src/earthsci_ast/passes.py#L22)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub struct PassInfo {
    pub name: &'static str,
    pub level: PassLevel,
    pub backends: &'static [&'static str],
    pub default_on: bool,
    pub may_change: PassEffect,
    pub summary: &'static str,
}
```

One pass: its name, level, default and what it may change.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/earthsci-ast-rs/src/passes.rs#L81) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.PassInfo.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
