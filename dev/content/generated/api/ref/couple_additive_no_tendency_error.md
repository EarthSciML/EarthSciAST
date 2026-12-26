---
title: "couple_additive_no_tendency_error"
description: "Stable error · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** error · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `CoupleAdditiveNoTendencyError` | `CoupleAdditiveNoTendencyError` | `CoupleAdditiveNoTendencyError` | not exported | `CoupleAdditiveNoTendencyError` |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct CoupleAdditiveNoTendencyError <: FlattenError
CoupleAdditiveNoTendencyError(code::String, target::String)
CoupleAdditiveNoTendencyError(code, target)
CoupleAdditiveNoTendencyError(target::AbstractString)
```

```julia
CoupleAdditiveNoTendencyError
```

Raised when a `couple` connector equation applies the `additive` transform (the
default when `transform` is empty) to a variable with no tendency `D(to)` to add
to: a parameter, an observed, an algebraic unknown, an unknown with no equation
or an undeclared name (esm-spec §10.3, esm-libraries-spec §4.7.2). The term
neither creates a tendency nor is dropped.

Fields: `code` (`couple_additive_no_tendency`) and `target`, the connector's
`to`.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/46859c29d8bf5ddd8c9382245c9bb5267d1d47c6/pkg/EarthSciAST.jl/src/flatten_errors.jl#L69)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

```typescript
class CoupleAdditiveNoTendencyError extends FlattenError
new CoupleAdditiveNoTendencyError(message: string): CoupleAdditiveNoTendencyError
```

A `couple` connector equation with `transform: "additive"` (or no transform)
targets something with no tendency to add to.

esm-spec §10.3 and esm-libraries-spec §4.7.2 define `additive` against the
target's EXISTING ODE right-hand side, exactly as `multiplicative`: a
parameter, an observed, an algebraic unknown or an undefined name has no
`D(to)` to add to, and the term neither creates one nor is dropped.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/46859c29d8bf5ddd8c9382245c9bb5267d1d47c6/pkg/earthsci-ast-ts/src/flatten.ts#L249)

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class CoupleAdditiveNoTendencyError(FlattenError)
```

An `additive` connector transform targets something with no tendency.

esm-spec §10.3 and esm-libraries-spec §4.7.2 define `additive` against the
target's EXISTING ODE right-hand side, exactly as `multiplicative`: a
parameter, an observed, an algebraic unknown or an undefined name has no
`D(to)` to add to, and the term neither creates one nor is dropped.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/46859c29d8bf5ddd8c9382245c9bb5267d1d47c6/pkg/earthsci-ast-py/src/earthsci_ast/flatten.py#L158)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

<p class="api-absent">Rust does not export this error.</p>

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

```go
type CoupleAdditiveNoTendencyError struct {
	// Target is the connector equation's `to` scoped reference.
	Target  string
	Message string
}

func (e *CoupleAdditiveNoTendencyError) DiagnosticCode() string

func (e *CoupleAdditiveNoTendencyError) Error() string
```

CoupleAdditiveNoTendencyError reports that a `couple` connector equation applies the `additive` transform (the default) to a target with no `D(to)` equation in the flattened system (esm-spec §10.3, esm-libraries-spec §4.7.2).

Both sections define `additive`, exactly as `multiplicative`, against the target's EXISTING ODE right-hand side: a parameter, an observed, an algebraic unknown or an undeclared name has no `D(to)` to add to, and the term neither creates one nor is dropped.

**Methods**

```go
func (e *CoupleAdditiveNoTendencyError) DiagnosticCode() string
```

DiagnosticCode returns the stable diagnostic code (DiagnosticError).

```go
func (e *CoupleAdditiveNoTendencyError) Error() string
```

[Source](https://github.com/EarthSciML/EarthSciAST/blob/46859c29d8bf5ddd8c9382245c9bb5267d1d47c6/pkg/earthsci-ast-go/pkg/esm/flatten.go#L166) · [Go docs](https://pkg.go.dev/github.com/EarthSciML/EarthSciAST/pkg/earthsci-ast-go/pkg/esm#CoupleAdditiveNoTendencyError)

</div>

</div>
