---
title: "cell_program"
description: "Stable function · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** function · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `cell_program` | not exported | `cell_program` | not exported | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
cell_program(op::EarthSciAST.RhsProgram, sets; chunk)
```

```julia
cell_program(op::RhsProgram, sets; chunk = 64) -> CellProgram
```

The program `op` at a run-time list of cells of the index sets `sets` (API_SPEC
§5.8, "Evaluation at cells"), evaluated `chunk` cells at a time. A rule that
reads another cell of a state along a cell set raises `compiler_refused_rule`;
a set that is not an index set of the program, or a state that lacks a cell
set and that the program reads or writes rows other than zero,
`range_box_invalid`.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/pkg/EarthSciAST.jl/src/range/cells.jl#L97)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this function.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
cell_program(op: Any, sets: Any) -> Any
```

`op` at a run-time list of cells, in its own layout. Raises `compiler_unavailable`.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/dd8f188f6f84b45018330618da06c5639d513add/pkg/earthsci-ast-py/src/earthsci_ast/range_restricted.py#L72)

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
