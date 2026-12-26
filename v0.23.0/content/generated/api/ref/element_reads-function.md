---
title: "element_reads (function)"
description: "Stable function · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** function · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `element_reads` | not exported | `element_reads` | not exported | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
element_reads(op::EarthSciAST.RhsProgram)
```

```julia
element_reads(op::RhsProgram) -> ElementReads
```

Which elements of each state and of each array parameter an element of the
right-hand side reads (API_SPEC §5.8, "Element reads"), as rules in the
output's own indices. Never refuses a rule: a subscript that is not resolved
when the program is built reads every element of its axis. The cost is that of
evaluating each subscript along one axis, whatever the number of cells.
[`reads_at_cells`](/generated/api/ref/reads_at_cells) lists the elements a set of cells reads.

Raises `compiler_unavailable` unless the program was built with `compiler =
:native`.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/EarthSciAST.jl/src/range/element_reads.jl#L1120)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this function.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
element_reads(op: Any) -> Any
```

The elements each output element reads. Raises `compiler_unavailable`.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/earthsci-ast-py/src/earthsci_ast/range_restricted.py#L64)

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
