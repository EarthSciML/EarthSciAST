---
title: "lane_program"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| not exported | not exported | `LaneProgram` | `LaneProgram` | not exported |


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
class LaneProgram(Program)
LaneProgram(op: RhsProgram, axes: LaneAxes, target: LaneTarget, extents: Sequence[int])
LaneProgram.__call__(u: Any, aux: Any, p: Any, t: Any, forcing: ForcingSet, cells: Any, active: Any = None) -> Any
LaneProgram.fault(checks: FaultRecord, cells: Any) -> ProgramFaultError | None
```

An operator over `capacity` lanes, each one cell or one column.

The fragment is `f(u, aux, p, t, forcing, cells, active)`. `cells` is
`int32[number of lane sets, capacity]`, global indices counted from one;
`t` is one time, or `[capacity]` with `times="per_lane"`. `active` is
`bool[capacity]` and may be left out where every lane is in use: a lane that
is not has the derivative zero and fails no check, whatever its cell and state
are. Every field of the record of checks has a leading lane axis.

What depends on the time is computed at each lane's own time. The buffers of the
forcing set are the same for every lane: an interpolation between two of them is
at the lane's time, and which two they are is the caller's choice.

**Members**

- `__call__` — The derivative of each lane in the layout of `u`. Raises the first check that a lane in use fails, naming the lane and its cell.
- `fault` — The error that a record of the fragment stands for, or `None`: that of the first lane with one, naming the lane and its cell. Runs on the host.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-py/src/earthsci_ast/jax_compiler/lane_programs.py#L25)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub struct LaneProgram {
    /* private fields */
}

impl LaneProgram { pub fn passes(&self) -> &[PassRecord] }

impl LaneProgram { pub fn layout(&self) -> &LaneLayout }

impl LaneProgram { pub fn capacity(&self) -> usize }

impl LaneProgram { pub fn n_lane_inputs(&self) -> usize }

impl LaneProgram { pub fn forcing_slots(&self) -> &[ForcingSlot] }

impl LaneProgram { pub fn forcing_set(&self, bufs: Vec<Arc<[f64]>>) -> Result<ForcingSet, RhsError> }

impl LaneProgram { pub fn tape_census(&self) -> TapeCensus }

impl LaneProgram { pub fn new_workspace(&self) -> RhsWorkspace }

impl LaneProgram { pub fn eval_into(&self, u: &[f64], aux: &[f64], p: &[f64], t: f64, forcing: &ForcingSet, cells: &[i32], n: usize, du: &mut [f64], ws: &mut RhsWorkspace) -> Result<(), RhsError> }

impl LaneProgram { pub fn eval_times_into(&self, u: &[f64], aux: &[f64], p: &[f64], ts: &[f64], forcing: &ForcingSet, cells: &[i32], n: usize, du: &mut [f64], ws: &mut RhsWorkspace) -> Result<(), RhsError> }

impl LaneProgram { pub fn lane_inputs(&self) -> LaneInputs }

impl LaneProgram { pub fn gather_lane_inputs(&self, inputs: &mut LaneInputs, p: &[f64], t: f64, forcing: &ForcingSet, cells: &[i32], n: usize) -> Result<(), RhsError> }

impl LaneProgram { pub fn copy_lane_inputs(&self, inputs: &mut LaneInputs, lane: usize, from: &LaneInputs, from_lane: usize) -> Result<(), RhsError> }

impl LaneProgram { pub fn eval_gathered_into(&self, u: &[f64], aux: &[f64], inputs: &LaneInputs, p: &[f64], t: f64, cells: &[i32], n: usize, du: &mut [f64], ws: &mut RhsWorkspace) -> Result<(), RhsError> }

impl LaneProgram { pub fn eval_gathered_times_into(&self, u: &[f64], aux: &[f64], inputs: &LaneInputs, p: &[f64], ts: &[f64], cells: &[i32], n: usize, du: &mut [f64], ws: &mut RhsWorkspace) -> Result<(), RhsError> }
```

A lane program (RFC U3 §6). `Send + Sync + Clone`; it reads the forcing
sets of the program it was built from.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/25a439ab3976d33cfb9ac1c9ab8665bfeece9c2e/pkg/earthsci-ast-rs/src/simulate_array/range/lanes.rs#L101) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.LaneProgram.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
