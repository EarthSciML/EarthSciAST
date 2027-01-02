---
title: "kernel_set"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| `KernelSet` | not exported | `KernelSet` | `KernelSet` | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

```julia
struct KernelSet
KernelSet(kernels::OrderedCollections.OrderedDict{String, Kernel}, rhs::EarthSciAST.RhsProgram)
KernelSet(kernels, rhs)
```

```julia
KernelSet
```

The kernels of one [`compile_kernels`](/generated/api/ref/compile_kernels) call: `ks["name"]`, with one
`u` layout ([`state_layout`](/generated/api/extension/julia#x-state_layout)), one `z` layout ([`z_layout`](/generated/api/extension/julia#x-z_layout)), one
parameter vector ([`parameters`](/generated/api/ref/parameters), [`parameter_vector`](/generated/api/ref/parameter_vector)) and one
forcing signature ([`forcing_slots`](/generated/api/extension/julia#x-forcing_slots), [`default_forcing_set`](/generated/api/ref/default_forcing_set)).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/EarthSciAST.jl/src/strip_expose.jl#L784)

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

<p class="api-absent">TypeScript does not export this type.</p>

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
class KernelSet(Mapping[str, Kernel])
KernelSet(kernels: Mapping[str, Kernel], rhs: RhsProgram, z_layout: tuple[StateBlock, ...])
KernelSet.n_states: int  # property
KernelSet.state_layout: tuple[StateBlock, ...]  # property
KernelSet.parameters: tuple[ParameterSlot, ...]  # property
KernelSet.forcing_slots: tuple[ForcingSlot, ...]  # property
KernelSet.source: ProgramSource  # property
KernelSet.__getitem__(name: str) -> Kernel
KernelSet.__iter__() -> Iterator[str]
KernelSet.__len__() -> int
```

The kernels of one call, by name. They take the same `u`, `z`, `p` and
forcing set: those of `rhs`, the right-hand side without what `strip`
removed, and the unknowns of `z_layout`.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-py/src/earthsci_ast/jax_compiler/kernel_programs.py#L92)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub struct KernelSet {
    /* private fields */
}

impl KernelSet { pub fn get(&self, name: &str) -> Option<&Kernel> }

impl KernelSet { pub fn names(&self) -> Vec<&str> }

impl KernelSet { pub fn state_layout(&self) -> &[StateBlock] }

impl KernelSet { pub fn z_layout(&self) -> &[StateBlock] }

impl KernelSet { pub fn n_states(&self) -> usize }

impl KernelSet { pub fn n_z(&self) -> usize }

impl KernelSet { pub fn parameters(&self) -> &[ParamSlot] }

impl KernelSet { pub fn parameter_vector(&self, overrides: &HashMap<String, f64>) -> Result<Vec<f64>, SimulateError> }

impl KernelSet { pub fn forcing_slots(&self) -> &[ForcingSlot] }

impl KernelSet { pub fn default_forcing(&self) -> ForcingSet }
```

The kernels of one [`compile_kernels`](/generated/api/ref/compile_kernels) call, sharing one `u` / `z` layout,
one parameter vector and one forcing signature.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-rs/src/simulate_array/range/kernels.rs#L395) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.KernelSet.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
