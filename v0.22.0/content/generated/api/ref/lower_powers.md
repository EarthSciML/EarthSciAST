---
title: "lower_powers"
description: "Stable function · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** function · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `lower_powers` | not exported | `lower_powers` | `lower_powers` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
lower_powers(doc)
```

```julia
lower_powers(doc) -> (rewritten, fired)
```

The power-lowering pass over a document's JSON (esm-libraries-spec §2.5.14,
"Power lowering"): every `^` node of `doc`, wherever it sits, whose exponent is
a literal the pass rewrites, replaced by its rewritten form, innermost first.
Returns the rewritten document and how many powers were rewritten. `doc` is
not changed; a document with nothing to rewrite comes back equal to it.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/32034b0573ec8adc30c7a8882fd8da445f941ecf/pkg/EarthSciAST.jl/src/power_lowering.jl#L118)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this function.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
lower_powers(doc: Any) -> tuple[Any, int]
```

The pass over a document's JSON: every `^` node of `doc`, wherever it
sits, whose exponent is a literal the pass rewrites, replaced by its
rewritten form, innermost first. Returns the rewritten document and how many
powers were rewritten. `doc` is not changed.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/32034b0573ec8adc30c7a8882fd8da445f941ecf/pkg/earthsci-ast-py/src/earthsci_ast/power_lowering.py#L142)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub fn lower_powers(doc: &Value) -> (Value, usize)
```

The pass over a document's JSON (esm-libraries-spec §2.5.14, "Power
lowering"): every `^` node of `doc`, wherever it sits — an equation, an
event, an operator definition's body, a call's bindings — with a literal
exponent the pass rewrites, replaced by its rewritten form, innermost
first. Returns the rewritten document and how many powers it rewrote. The
input is not changed. A document with nothing to rewrite comes back equal
to its input.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/32034b0573ec8adc30c7a8882fd8da445f941ecf/pkg/earthsci-ast-rs/src/power_lowering.rs#L223) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/fn.lower_powers.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this function.</p>

</div>

</div>
