---
title: "pass_switches"
description: "Stable function · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** function · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `pass_switches` | not exported | `pass_switches` | not exported | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
pass_switches(passes)
```

```julia
pass_switches(passes) -> Dict{String, Bool}
```

Check a set of optimization-pass switches without building anything, and
return them as `esm_problem(…; passes)` takes them: a validated `name => on`
map. `passes` is a dictionary or named tuple of booleans, a vector of pairs, the
text form `"fuse=off,narrow=on"` (`on`/`off`, `true`/`false`, `1`/`0`), or
`nothing` (no switch). An unknown name, or a switch that is not on or off, is a
`SimulateError` with code `invalid_argument`, the refusal `esm_problem` raises
for the same switches.

```julia
pass_switches("count_fold=off")            # Dict("count_fold" => false)
pass_switches((; interning = false))       # Dict("interning" => false)
pass_switches("no_such_pass=off")          # throws SimulateError (invalid_argument)
```

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/EarthSciAST.jl/src/passes.jl#L157)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this function.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
pass_switches(passes: Any) -> dict[str, bool]
```

Check optimization-pass switches without building anything.

Returns `passes` as `esm_problem(..., passes=...)` takes it: a
validated `{name: on}` map. Accepts `None`, a mapping of booleans, or
the text form `"name=off,other=on"` (`on`/`off`, `true`/`false`,
`1`/`0`). An unknown name, or a switch that is not on or off, raises
the `ValueError` `esm_problem` raises for the same switches; it is
refused, never ignored.

```python
pass_switches("projection_pushdown=on")
# {'projection_pushdown': True}
```

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/earthsci-ast-py/src/earthsci_ast/passes.py#L98)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

<p class="api-absent">Rust does not export this function.</p>

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this function.</p>

</div>

</div>
