---
title: "lanes"
description: "Stable function · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** function · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `lanes` | not exported | `lanes` | not exported | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
lanes(op::EarthSciAST.RhsProgram, kind::Symbol, sets; chunk, inputs, shares)
```

```julia
lanes(op::RhsProgram, kind::Symbol, sets; chunk = 64, inputs = String[], shares = false) -> LaneProgram
```

The operator over a run-time list of cells (`kind = :cells`, `sets` every index
set of the written variables' shape) or columns (`kind = :columns`, `sets` the
horizontal sets) (API_SPEC §5.8, "Lanes"). `sets` orders the rows of a call's
`cells` matrix. For every lane `l ≤ n` and written variable `v`,
`du_L[v, l]` equals the whole-domain evaluation at `cells[:, l]` bitwise.
`:cells` lanes over no index set (`sets` empty, `cells` an `[0, L]` matrix)
run a model of 0-d states: each lane is the whole model. These lanes share
`p` and reject nonempty `inputs` with an `ArgumentError`.

`inputs` names scalar parameters each lane has its own value of: a call gives
them as a matrix, a row per name and a column per lane, and lane `l` equals the
whole-domain evaluation at a parameter vector that holds column `l`. A name that
is no scalar parameter of the program is an `ArgumentError`.

`shares = true` admits 0-d states of the operator (API_SPEC §5.8, "Shares of a
total"), each one value per lane. One whose rule is a total over the lane sets
has a block of [`lane_layout`](/generated/api/ref/lane_layout-function) with `share` set: its `du` at a lane is that
cell's term of the total, so the sum over every cell is the whole program's
`du`. One that other rules read and whose own rows are zero has a block too: a
call is given its value for each lane. One of zero rows that no rule reads is
left out. Any other is `range_box_invalid`, naming the state and why its rule is
not a total.

A read that leaves the cell (or the column) raises `compiler_refused_rule`
naming the rule; lane sets that do not fit the program raise
`range_box_invalid`.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/EarthSciAST.jl/src/range/lanes.jl#L2380)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this function.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
lanes(op: RhsProgram, kind: LaneKind, sets: Sequence[str], *, capacity: int, times: LaneTimes = 'shared') -> LaneProgram
```

`op` over a run-time list of cells or columns, `capacity` of them.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-py/src/earthsci_ast/range_restricted.py#L169)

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
