---
title: "tile_block"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| not exported | not exported | `TileBlock` | `TileBlock` | not exported |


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
class TileBlock
TileBlock(name: str, sets: tuple[str, ...], storage: tuple[Range, ...], owned: tuple[Range, ...], base: int, strides: tuple[int, ...])
```

One variable in a buffer: `storage` and `owned` give one range for each
of its index sets, and `strides` are in elements. `owned` is empty for a
variable that is only read.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-py/src/earthsci_ast/jax_compiler/tiles.py#L38)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub struct TileBlock {
    pub name: String,
    pub sets: Vec<String>,
    pub storage: Vec<(i64, i64)>,
    pub owned: Vec<(i64, i64)>,
    pub base: usize,
    pub strides: Vec<usize>,
}

impl TileBlock { pub fn slot(&self, g: &[i64]) -> Option<usize> }

impl TileBlock { pub fn len(&self) -> usize }

impl TileBlock { pub fn is_empty(&self) -> bool }
```

One variable's block in a tile's (or a whole-domain program's) inputs
(API_SPEC §5.8, "Tile layout"): a column-major block over its storage box,
first index fastest.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-rs/src/simulate_array/range/mod.rs#L192) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.TileBlock.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
