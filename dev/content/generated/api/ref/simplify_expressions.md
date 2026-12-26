---
title: "simplify_expressions"
description: "Stable function · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** function · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `simplify_expressions` | not exported | `simplify_expressions` | `simplify_expressions` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
simplify_expressions(doc)
```

```julia
simplify_expressions(doc) -> (rewritten, fired)
```

Simplify resolved document JSON or a standalone expression. Documents with
unresolved component mounts, match rules, operator imports, or pending calls
by name are returned unchanged to preserve load-time matching and substitution.
Returns the rewritten value and rule count.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/46859c29d8bf5ddd8c9382245c9bb5267d1d47c6/pkg/EarthSciAST.jl/src/simplification.jl#L538)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this function.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
simplify_expressions(doc: Any) -> tuple[Any, int]
```

Simplify resolved document JSON or a standalone expression.

Documents with unresolved component mounts, match rules, operator imports,
or pending calls by name are returned unchanged to preserve load-time
matching and substitution.
Returns the rewritten value and rule count.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/46859c29d8bf5ddd8c9382245c9bb5267d1d47c6/pkg/earthsci-ast-py/src/earthsci_ast/simplification.py#L608)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub fn simplify_expressions(doc: &Value) -> (Value, usize)
```

Simplify resolved document JSON or a standalone expression and return the
rewritten value and rule count. Documents with unresolved component mounts,
match rules, operator imports, or pending calls by name are returned
unchanged to preserve load-time matching and substitution.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/46859c29d8bf5ddd8c9382245c9bb5267d1d47c6/pkg/earthsci-ast-rs/src/simplification.rs#L1141) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/fn.simplify_expressions.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this function.</p>

</div>

</div>
