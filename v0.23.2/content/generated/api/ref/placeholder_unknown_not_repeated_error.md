---
title: "placeholder_unknown_not_repeated_error"
description: "Stable error · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** error · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `PlaceholderUnknownNotRepeatedError` | `PlaceholderUnknownNotRepeatedError` | `PlaceholderUnknownNotRepeatedError` | not exported | `PlaceholderUnknownNotRepeatedError` |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct PlaceholderUnknownNotRepeatedError <: FlattenError
PlaceholderUnknownNotRepeatedError(code::String, details::String)
PlaceholderUnknownNotRepeatedError(code, details)
PlaceholderUnknownNotRepeatedError(details)
```

```julia
PlaceholderUnknownNotRepeatedError
```

Raised when an operator model composed onto several states has an unknown that
depends on `_var` and is no observed, or an event or update handler that reads
or sets an intermediate with several instances (esm-spec §6.4, "Intermediate
equations", point 7).

Fields:
- `details::String`: the unknown, and what is not repeated.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/EarthSciAST.jl/src/flatten_errors.jl#L298)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

```typescript
class PlaceholderUnknownNotRepeatedError extends FlattenError
new PlaceholderUnknownNotRepeatedError(message: string): PlaceholderUnknownNotRepeatedError
```

An operator model composed onto several states has an unknown that depends on
`_var` and is no observed, or an event or update handler that reads or sets
an intermediate with several instances (esm-spec §6.4, "Intermediate
equations", point 7).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-ts/src/flatten.ts#L408)

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class PlaceholderUnknownNotRepeatedError(FlattenError)
```

An operator model composed onto several states has an unknown that depends
on `_var` and is no observed, or an event or update handler that reads or
sets an intermediate with several instances (esm-spec §6.4, point 7).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-py/src/earthsci_ast/flatten.py#L308)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

<p class="api-absent">Rust does not export this error.</p>

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

```go
type PlaceholderUnknownNotRepeatedError struct{ Message string }
func (e *PlaceholderUnknownNotRepeatedError) DiagnosticCode() string
func (e *PlaceholderUnknownNotRepeatedError) Error() string
```

PlaceholderUnknownNotRepeatedError reports that an operator model composed onto several states has an unknown that depends on `_var` and is no observed, or an event or update handler that reads or sets an intermediate with several instances (esm-spec §6.4, "Intermediate equations", point 7).

**Methods**

```go
func (e *PlaceholderUnknownNotRepeatedError) DiagnosticCode() string
```

DiagnosticCode returns the stable diagnostic code (DiagnosticError).

```go
func (e *PlaceholderUnknownNotRepeatedError) Error() string
```

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-go/pkg/esm/placeholder_instances.go#L66) · [Go docs](https://pkg.go.dev/github.com/EarthSciML/EarthSciAST/pkg/earthsci-ast-go/pkg/esm#PlaceholderUnknownNotRepeatedError)

</div>

</div>
