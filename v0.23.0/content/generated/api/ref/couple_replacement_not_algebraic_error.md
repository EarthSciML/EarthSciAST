---
title: "couple_replacement_not_algebraic_error"
description: "Stable error · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** error · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `CoupleReplacementNotAlgebraicError` | `CoupleReplacementNotAlgebraicError` | `CoupleReplacementNotAlgebraicError` | not exported | `CoupleReplacementNotAlgebraicError` |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct CoupleReplacementNotAlgebraicError <: FlattenError
CoupleReplacementNotAlgebraicError(code::String, target::String)
CoupleReplacementNotAlgebraicError(code, target)
CoupleReplacementNotAlgebraicError(target::AbstractString)
```

```julia
CoupleReplacementNotAlgebraicError
```

Raised when a `couple` connector equation applies the `replacement` transform to
a variable with no algebraic value to replace: one with a tendency `D(to)`
(its value is the integrator's), a parameter, a name no component declares
as an unknown, or an unknown that occurs in an implicit equation (one whose
left-hand side is not a bare name, `D`, `ic`, `index` or `faq`), which may
already determine it (esm-spec §10.3, esm-libraries-spec §4.7.2).

Fields: `code` (`couple_replacement_not_algebraic`) and `target`, the
connector's `to`.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/EarthSciAST.jl/src/flatten_errors.jl#L93)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

```typescript
class CoupleReplacementNotAlgebraicError extends FlattenError
new CoupleReplacementNotAlgebraicError(message: string): CoupleReplacementNotAlgebraicError
```

A `couple` connector equation with `transform: "replacement"` targets
something that is not algebraic.

`replacement` replaces the algebraic value of `to` (esm-spec §10.3,
esm-libraries-spec §4.7.2). A target with a `D(to)` equation, a parameter, or
an undefined name has no algebraic value to replace, and one an implicit
equation mentions may already be determined by it.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/earthsci-ast-ts/src/flatten.ts#L231)

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class CoupleReplacementNotAlgebraicError(FlattenError)
```

A `replacement` connector transform targets something that is not algebraic.

`replacement` replaces the algebraic value of `to` (esm-spec §10.3,
esm-libraries-spec §4.7.2). A target with a `D(to)` equation, a parameter,
or an undefined name has no algebraic value to replace.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/earthsci-ast-py/src/earthsci_ast/flatten.py#L157)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

<p class="api-absent">Rust does not export this error.</p>

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

```go
type CoupleReplacementNotAlgebraicError struct {
	// Target is the connector equation's `to` scoped reference.
	Target  string
	Message string
}

func (e *CoupleReplacementNotAlgebraicError) DiagnosticCode() string

func (e *CoupleReplacementNotAlgebraicError) Error() string
```

CoupleReplacementNotAlgebraicError reports that a `couple` connector equation applies the `replacement` transform to a target that is not algebraic (esm-spec §10.3, esm-libraries-spec §4.7.2).

`replacement` replaces the algebraic value of `to`, so `to` must be an unknown (a state or an observed) of some component with no `D(to)` equation. A target with a tendency, a parameter, or an undeclared name has no algebraic value to replace; a target that occurs in an implicit equation (`0 ~ f(to)`) may already be determined by it, so it is refused too.

**Methods**

```go
func (e *CoupleReplacementNotAlgebraicError) DiagnosticCode() string
```

DiagnosticCode returns the stable diagnostic code (DiagnosticError).

```go
func (e *CoupleReplacementNotAlgebraicError) Error() string
```

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/earthsci-ast-go/pkg/esm/flatten.go#L113) · [Go docs](https://pkg.go.dev/github.com/EarthSciML/EarthSciAST/pkg/earthsci-ast-go/pkg/esm#CoupleReplacementNotAlgebraicError)

</div>

</div>
