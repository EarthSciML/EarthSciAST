---
title: "rhs_program (type)"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| not exported | not exported | `RhsProgram` | `RhsProgram` | not exported |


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
class RhsProgram(Program)
RhsProgram.from_problem_state(state: Any) -> np.ndarray
```

The right-hand side of a Problem over its whole domain, or the part of it
that [`select`](/generated/api/ref/select) kept.

The fragment is `f(u, aux, p, t, forcing)` and returns the derivative of
`u`.

**Members**

- `from_problem_state` — `u` from a state in the Problem's element order, which is that of `initial_state` and of a solution's rows.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-py/src/earthsci_ast/jax_compiler/programs.py#L213)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub struct RhsProgram {
    /* private fields */
}

impl RhsProgram { pub fn cell_program(&self, sets: &[String], capacity: usize) -> Result<CellProgram, SimulateError> }

impl RhsProgram { pub fn tape_census(&self) -> Option<TapeCensus> }

impl RhsProgram { pub fn column_tile_capacity(&self) -> Option<usize> }

impl RhsProgram { pub fn passes(&self) -> &[PassRecord] }

impl RhsProgram { pub fn whole_domain_passes(&self) -> &[PassRecord] }

impl RhsProgram { pub fn compiler(&self) -> Compiler }

impl RhsProgram { pub fn writes(&self) -> &[String] }

impl RhsProgram { pub fn aux(&self) -> &[String] }

impl RhsProgram { pub fn layout(&self) -> &TileLayout }

impl RhsProgram { pub fn n_states(&self) -> usize }

impl RhsProgram { pub fn state_layout(&self) -> &[StateBlock] }

impl RhsProgram { pub fn state_reads(&self) -> Option<Vec<(usize, usize)>> }

impl RhsProgram { pub fn parameter_reads(&self) -> Option<Vec<usize>> }

impl RhsProgram { pub fn precision(&self) -> Precision }

impl RhsProgram { pub fn state_precisions(&self) -> &[Precision] }

impl RhsProgram { pub fn round_state(&self, u: &mut [f64]) -> Result<(), RhsError> }

impl RhsProgram { pub fn parameters(&self) -> &[ParamSlot] }

impl RhsProgram { pub fn parameter_vector(&self, overrides: &HashMap<String, f64>) -> Result<Vec<f64>, SimulateError> }

impl RhsProgram { pub fn forcing_slots(&self) -> &[ForcingSlot] }

impl RhsProgram { pub fn default_forcing(&self) -> ForcingSet }

impl RhsProgram { pub fn default_state(&self) -> (Vec<f64>, Vec<f64>) }

impl RhsProgram { pub fn precision_sources(&self) -> &[PrecisionSource] }

impl RhsProgram { pub fn flattened(&self) -> &FlattenedSystem }

impl RhsProgram { pub fn select(&self, sel: &RhsSelection) -> Result<RhsProgram, SimulateError> }

impl RhsProgram { pub fn halo(&self, dec: &Decomposition) -> Result<HaloReport, SimulateError> }

impl RhsProgram { pub fn element_reads(&self) -> Result<ElementReads, SimulateError> }

impl RhsProgram { pub fn tile(&self, dec: &Decomposition, bx: &TileBox) -> Result<TileProgram, SimulateError> }

impl RhsProgram { pub fn lanes(&self, kind: LaneKind, capacity: usize) -> Result<LaneProgram, SimulateError> }

impl RhsProgram { pub fn lanes_with_arrays(&self, kind: LaneKind, capacity: usize, arrays: &[String]) -> Result<LaneProgram, SimulateError> }

impl RhsProgram { pub fn lanes_with_inputs(&self, kind: LaneKind, capacity: usize, inputs: &[String]) -> Result<LaneProgram, SimulateError> }

impl RhsProgram { pub fn lanes_with_scalars(&self, kind: LaneKind, capacity: usize, inputs: &[String], scalars: &[String]) -> Result<LaneProgram, SimulateError> }

impl RhsProgram { pub fn lanes_with_shares(&self, kind: LaneKind, capacity: usize) -> Result<LaneProgram, SimulateError> }

impl RhsProgram { pub fn lanes_holding(&self, kind: LaneKind, capacity: usize, arrays: &[String], scalars: &[String]) -> Result<LaneProgram, SimulateError> }

impl RhsProgram { pub fn new_workspace(&self) -> RhsWorkspace }

impl RhsProgram { pub fn new_workspace_threaded(&self, threads: NonZeroUsize) -> RhsWorkspace }

impl RhsProgram { pub fn eval_into<T: StateScalar>(&self, u: &[T], aux: &[f64], p: &[f64], t: f64, forcing: &ForcingSet, du: &mut [T], ws: &mut RhsWorkspace) -> Result<(), RhsError> }
```

A compiled right-hand side, possibly restricted to one operator's terms
and writes (API_SPEC §5.8). Made by [`rhs_program`](/generated/api/ref/rhs_program-function).

Built once and immutable: `Send + Sync`, and cheap to clone (every clone
shares one program). Evaluate it concurrently with one [`RhsWorkspace`](/generated/api/extension/rust#x-rhsworkspace)
per thread; a call never starts a thread of its own.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-rs/src/simulate_array/range/mod.rs#L590) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.RhsProgram.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
