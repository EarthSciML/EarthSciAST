---
title: "cell_program (type)"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| not exported | not exported | `CellProgram` | `CellProgram` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

<p class="api-absent">Julia does not export this type.</p>

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this type.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class CellProgram(Program)
CellProgram(op: RhsProgram, axes: LaneAxes, target: LaneTarget, extents: Sequence[int])
CellProgram.fragment_with(*, fold: Literal['sequential', 'tree', 'device'] = 'sequential') -> Fragment
CellProgram.__call__(u: Any, aux: Any, p: Any, t: Any, forcing: ForcingSet, cells: Any, du: Any = None) -> Any
```

An operator at a list of cells, on buffers over the whole domain.

The fragment is `f(du, u, aux, p, t, forcing, cells, count)` and returns
`du` with the listed cells replaced. `cells` is `int32[number of cell sets, capacity]`, of which the first `count` are evaluated.

**Members**

- `fragment_with` — `fragment` with another order of its reductions.
- `__call__` — A copy of `du`, or of zeros, with the derivative at each of `cells`, an integer array of any number of columns. Raises the first check that fails.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-py/src/earthsci_ast/jax_compiler/lane_programs.py#L91)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub struct CellProgram {
    /* private fields */
}

impl CellProgram { pub fn passes(&self) -> &[PassRecord] }

impl CellProgram { pub fn sets(&self) -> &[String] }

impl CellProgram { pub fn capacity(&self) -> usize }

impl CellProgram { pub fn tape_census(&self) -> TapeCensus }

impl CellProgram { pub fn select_census(&self, u: &[f64], aux: &[f64], p: &[f64], t: f64, forcing: &ForcingSet, cells: &[i32], du: &mut [f64], ws: &mut CellWorkspace) -> Result<SelectCensus, RhsError> }

impl CellProgram { pub fn new_workspace(&self) -> CellWorkspace }

impl CellProgram { pub fn eval_cells_into(&self, u: &[f64], aux: &[f64], p: &[f64], t: f64, forcing: &ForcingSet, cells: &[i32], du: &mut [f64], ws: &mut CellWorkspace) -> Result<(), RhsError> }

impl CellProgram { pub fn lane_slots(&self, batch: &[i32]) -> Result<LaneSlots, RhsError> }

impl CellProgram { pub fn lane_slots_into(&self, batch: &[i32], out: &mut LaneSlots) -> Result<(), RhsError> }

impl CellProgram { pub fn eval_batch_filled(&self, batch: &[i32], p: &[f64], t: f64, forcing: &ForcingSet, du: &mut [f64], ws: &mut CellWorkspace, fill: impl FnOnce(&mut [f64], &mut [f64])) -> Result<(), RhsError> }
```

A program evaluated at a run-time list of cells (`RhsProgram::cell_program`).
`Send + Sync + Clone`; it reads the forcing sets of the program it was
built from.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-rs/src/simulate_array/range/cells.rs#L94) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.CellProgram.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
