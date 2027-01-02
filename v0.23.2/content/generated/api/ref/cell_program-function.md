---
title: "cell_program (function)"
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
cell_program(op::EarthSciAST.RhsProgram, sets; chunk, inputs)
```

```julia
cell_program(op::RhsProgram, sets; chunk = 64, inputs = String[]) -> CellProgram
```

The program `op` at a run-time list of cells of the index sets `sets` (API_SPEC
§5.8, "Evaluation at cells"), evaluated `chunk` cells at a time. A rule that
reads another cell of a state along a cell set raises `compiler_refused_rule`;
a set that is not an index set of the program, or a state that lacks a cell
set and that the program reads or writes rows other than zero,
`range_box_invalid`. `inputs` names scalar parameters each cell of a call may
have its own value of, as in [`lanes`](/generated/api/ref/lanes).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/EarthSciAST.jl/src/range/cells.jl#L166)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this function.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
cell_program(op: RhsProgram, sets: Sequence[str], *, capacity: int = 64) -> CellProgram
```

`op` at a run-time list of cells, in its own layout.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-py/src/earthsci_ast/range_restricted.py#L182)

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
