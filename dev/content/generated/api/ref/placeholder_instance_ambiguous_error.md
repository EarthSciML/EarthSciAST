---
title: "placeholder_instance_ambiguous_error"
description: "Stable error · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** error · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `PlaceholderInstanceAmbiguousError` | `PlaceholderInstanceAmbiguousError` | `PlaceholderInstanceAmbiguousError` | not exported | `PlaceholderInstanceAmbiguousError` |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct PlaceholderInstanceAmbiguousError <: FlattenError
PlaceholderInstanceAmbiguousError(code::String, name::String, instances::Vector{String}, reader::String)
PlaceholderInstanceAmbiguousError(code, name, instances, reader)
PlaceholderInstanceAmbiguousError(name, instances, reader)
```

```julia
PlaceholderInstanceAmbiguousError
```

Raised when a reference gives the authored name of an intermediate of an
operator model that has several instances (esm-spec §6.4, "Intermediate
equations", point 5).

Fields:
- `name::String`: the authored name.
- `instances::Vector{String}`: its instances, in the order of the states.
- `reader::String`: what gives the name.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/EarthSciAST.jl/src/flatten_errors.jl#L273)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

```typescript
class PlaceholderInstanceAmbiguousError extends FlattenError
new PlaceholderInstanceAmbiguousError(message: string): PlaceholderInstanceAmbiguousError
```

A reference gives the authored name of an operator model's intermediate that
has several instances (esm-spec §6.4, "Intermediate equations", point 5).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-ts/src/flatten.ts#L379)

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class PlaceholderInstanceAmbiguousError(FlattenError)
PlaceholderInstanceAmbiguousError(name: str, instances: Iterable[str], where: str)
```

A reference gives the authored name of an intermediate of an operator model
that has several instances (esm-spec §6.4, point 5). The message lists them.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-py/src/earthsci_ast/flatten.py#L292)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

<p class="api-absent">Rust does not export this error.</p>

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

```go
type PlaceholderInstanceAmbiguousError struct {
	// Name is the authored name, and Instances what it could mean.
	Name      string
	Instances []string
	// Reader is what gives the name.
	Reader string
}

func (e *PlaceholderInstanceAmbiguousError) DiagnosticCode() string

func (e *PlaceholderInstanceAmbiguousError) Error() string
```

PlaceholderInstanceAmbiguousError reports a reference that gives the authored name of an operator model's intermediate that has several instances (esm-spec §6.4, "Intermediate equations", point 5).

**Methods**

```go
func (e *PlaceholderInstanceAmbiguousError) DiagnosticCode() string
```

DiagnosticCode returns the stable diagnostic code (DiagnosticError).

```go
func (e *PlaceholderInstanceAmbiguousError) Error() string
```

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-go/pkg/esm/placeholder_instances.go#L43) · [Go docs](https://pkg.go.dev/github.com/EarthSciML/EarthSciAST/pkg/earthsci-ast-go/pkg/esm#PlaceholderInstanceAmbiguousError)

</div>

</div>
