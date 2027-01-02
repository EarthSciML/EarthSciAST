---
title: "tile_program"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| not exported | not exported | `TileProgram` | `TileProgram` | not exported |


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
class TileProgram(Program)
TileProgram(op: RhsProgram, axes: CutAxes, cuts: tuple[TileCut, ...])
TileProgram.origin: np.ndarray  # property
TileProgram.__call__(u: Any, aux: Any, p: Any, t: Any, forcing: ForcingSet, origin: Sequence[int] | None = None) -> Any
```

An operator over an owned box, on buffers that cover a storage box.

The fragment is `f(u, aux, p, t, forcing, origin)`. `origin` is
`int64[number of cut axes]`: the zero-based global position of the first
storage cell along each, in the order of the decomposition. It returns a
vector in the layout of `u`, zero in the cells the tile does not own.

Tiles whose programs have the same :attr:`~earthsci_ast.array_program.
ArrayProgram.signature` share one compiled fragment and differ in the origin
only. All tiles of one shape away from the edges and seams of the domain do.

**Members**

- `origin` — The origin of the tile the program was made for.
- `__call__` — The derivative in the cells the tile owns, and zero in the others.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-py/src/earthsci_ast/jax_compiler/range_programs.py#L20)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub struct TileProgram {
    /* private fields */
}

impl TileProgram { pub fn passes(&self) -> &[PassRecord] }

impl TileProgram { pub fn layout(&self) -> &TileLayout }

impl TileProgram { pub fn forcing_slots(&self) -> &[ForcingSlot] }

impl TileProgram { pub fn new_workspace(&self) -> RhsWorkspace }

impl TileProgram { pub fn new_workspace_threaded(&self, threads: NonZeroUsize) -> RhsWorkspace }

impl TileProgram { pub fn eval_into(&self, u: &[f64], aux: &[f64], p: &[f64], t: f64, forcing: &ForcingSet, du: &mut [f64], ws: &mut RhsWorkspace) -> Result<(), RhsError> }
```

One tile of a [`RhsProgram`](/generated/api/ref/rhs_program-type) (RFC U3 §4): it reads `u` and `aux` over their
storage boxes and writes only the owned rows of `du`.

`Send + Sync + Clone`: it holds the program and plain layout data, so
tiles of one rank can share it across threads, each with its own
[`RhsWorkspace`](/generated/api/extension/rust#x-rhsworkspace). It reads the forcing sets of the program it was cut
from.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-rs/src/simulate_array/range/tile.rs#L42) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.TileProgram.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
