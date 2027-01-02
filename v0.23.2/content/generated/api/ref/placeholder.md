---
title: "placeholder"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| not exported | not exported | not exported | `Placeholder` | `Placeholder` |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

<p class="api-absent">Julia does not export this type.</p>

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
pub struct Placeholder {
    pub shape: Vec<String>,
    pub description: Option<String>,
}
```

The declaration of the placeholder `_var` in an operator model (esm-spec
§6.4, "Axes of `_var`"; esm 2.8.0).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-rs/src/types/model.rs#L389) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.Placeholder.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

```go
type Placeholder struct {
	// Shape is the index sets of `_var`, in order.
	Shape []string `json:"shape"`
	// Description has no meaning for the model.
	Description *string `json:"description,omitempty"`
}
```

Placeholder declares `_var`, the state an operator model's equations are written for (esm 2.8.0; esm-spec §6.4, "Axes of `_var`").

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-go/pkg/esm/placeholder_axes.go#L21) · [Go docs](https://pkg.go.dev/github.com/EarthSciML/EarthSciAST/pkg/earthsci-ast-go/pkg/esm#Placeholder)

</div>

</div>
