---
title: "placeholder_scope_name_taken_error"
description: "Stable error · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** error · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `PlaceholderScopeNameTakenError` | `PlaceholderScopeNameTakenError` | `PlaceholderScopeNameTakenError` | not exported | `PlaceholderScopeNameTakenError` |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct PlaceholderScopeNameTakenError <: FlattenError
PlaceholderScopeNameTakenError(code::String, details::String)
PlaceholderScopeNameTakenError(code, details)
PlaceholderScopeNameTakenError(details)
```

```julia
PlaceholderScopeNameTakenError
```

Raised when an operator model has both an unknown that depends on `_var` and a
subsystem whose key is the first segment of a matched state's name, so a path
below that key could mean the subsystem or an instance scope (esm-spec §6.4,
"Intermediate equations", point 3).

Fields:
- `details::String`: the subsystem's path and the unknown.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/EarthSciAST.jl/src/flatten_errors.jl#L255)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

```typescript
class PlaceholderScopeNameTakenError extends FlattenError
new PlaceholderScopeNameTakenError(message: string): PlaceholderScopeNameTakenError
```

An operator model has an unknown that depends on `_var`, and a subsystem whose
key is the first segment of a matched state's name (esm-spec §6.4,
"Intermediate equations", point 3): a path below that key could mean the
subsystem or the instances' scope.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-ts/src/flatten.ts#L368)

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class PlaceholderScopeNameTakenError(FlattenError)
```

An operator model has both an unknown that depends on `_var` and a
subsystem whose key is the first segment of a matched state's name, so a path
below that key could mean the subsystem or an instance scope (esm-spec §6.4,
"Intermediate equations", point 3).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-py/src/earthsci_ast/flatten.py#L262)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

<p class="api-absent">Rust does not export this error.</p>

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

```go
type PlaceholderScopeNameTakenError struct{ Message string }
func (e *PlaceholderScopeNameTakenError) DiagnosticCode() string
func (e *PlaceholderScopeNameTakenError) Error() string
```

PlaceholderScopeNameTakenError reports that an operator model has both an unknown that depends on `_var` and a subsystem whose key is the first segment of a matched state's name, so a path below that key could mean the subsystem or the instances' scope (esm-spec §6.4, "Intermediate equations", point 3).

**Methods**

```go
func (e *PlaceholderScopeNameTakenError) DiagnosticCode() string
```

DiagnosticCode returns the stable diagnostic code (DiagnosticError).

```go
func (e *PlaceholderScopeNameTakenError) Error() string
```

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-go/pkg/esm/placeholder_instances.go#L29) · [Go docs](https://pkg.go.dev/github.com/EarthSciML/EarthSciAST/pkg/earthsci-ast-go/pkg/esm#PlaceholderScopeNameTakenError)

</div>

</div>
