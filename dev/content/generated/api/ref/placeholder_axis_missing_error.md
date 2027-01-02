---
title: "placeholder_axis_missing_error"
description: "Stable error · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** error · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `PlaceholderAxisMissingError` | `PlaceholderAxisMissingError` | `PlaceholderAxisMissingError` | not exported | `PlaceholderAxisMissingError` |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct PlaceholderAxisMissingError <: FlattenError
PlaceholderAxisMissingError(code::String, operator::String, state::String, shape::Vector{String}, missing_axis::String)
PlaceholderAxisMissingError(code, operator, state, shape, missing_axis)
PlaceholderAxisMissingError(operator, state, shape, missing_axis)
```

```julia
PlaceholderAxisMissingError
```

Raised when a state that an operator model is composed onto lacks an index set
that the model's `placeholder` declares for `_var` (esm-spec §6.4, "Axes of
`_var`").

Fields:
- `operator::String`, `state::String`: the operator model and the state.
- `shape::Vector{String}`: the shape of the state.
- `missing_axis::String`: the index set it lacks.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/EarthSciAST.jl/src/flatten_errors.jl#L316)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

```typescript
class PlaceholderAxisMissingError extends FlattenError
new PlaceholderAxisMissingError(operator: string, state: string, shape: readonly string[], missing: string): PlaceholderAxisMissingError
```

A state an operator model is composed onto lacks an index set that the model's
`placeholder` declares (esm-spec §6.4, "Axes of `_var`").

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-ts/src/flatten.ts#L390)

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class PlaceholderAxisMissingError(FlattenError)
PlaceholderAxisMissingError(operator: str, state: str, shape: Iterable[str], missing: str)
```

A state an operator model is composed onto lacks an index set that the
model's `placeholder` declares (esm-spec §6.4, "Axes of `_var`").

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-py/src/earthsci_ast/flatten.py#L271)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

<p class="api-absent">Rust does not export this error.</p>

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

```go
type PlaceholderAxisMissingError struct {
	Operator, State string
	Shape           []string
	Missing         string
}

func (e *PlaceholderAxisMissingError) DiagnosticCode() string

func (e *PlaceholderAxisMissingError) Error() string
```

PlaceholderAxisMissingError reports that a state an operator model is composed onto lacks an index set that the model's `placeholder` declares (esm-spec §6.4, "Axes of `_var`").

**Methods**

```go
func (e *PlaceholderAxisMissingError) DiagnosticCode() string
```

DiagnosticCode returns the stable diagnostic code (DiagnosticError).

```go
func (e *PlaceholderAxisMissingError) Error() string
```

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-go/pkg/esm/placeholder_axes.go#L31) · [Go docs](https://pkg.go.dev/github.com/EarthSciML/EarthSciAST/pkg/earthsci-ast-go/pkg/esm#PlaceholderAxisMissingError)

</div>

</div>
