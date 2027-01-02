---
title: "lane_block"
description: "Stable type · Other"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** type · **Topic:** [Other](/generated/api/topics/other)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| not exported | not exported | `LaneBlock` | `LaneBlock` | not exported |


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
class LaneBlock
LaneBlock(name: str, sets: tuple[str, ...], extents: tuple[int, ...], offset: int)
```

One variable: the index sets that are not lane sets, their extents, and the
offset, counted from zero in units of the number of lanes.

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-py/src/earthsci_ast/jax_compiler/lanes.py#L25)

</div>

<div class="api-tab" data-lang="rust" data-label="Rust">
<p class="api-tab-label">Rust</p>

```rust
pub struct LaneBlock {
    pub name: String,
    pub sets: Vec<String>,
    pub extents: Vec<usize>,
    pub offset: usize,
    pub share: bool,
}
```

One variable's block in a lane program's inputs (API_SPEC §5.8, "Lanes"):
its index sets outside the lane sets, their extents, and its offset in
units of lanes. Element `e` (1-based, column-major over `sets`) of lane `l`
is at slot `(offset + e - 1)·L + l` (`l` 0-based in Rust).

With `share`, the variable is a 0-d state whose rule is a total over the
cells, and its `du` at a lane is that cell's term of the total: a caller
adds the lanes' (`RhsProgram::lanes_with_shares`).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/b4d9c98dd6d82f32e14a9826a20d3daeca73e665/pkg/earthsci-ast-rs/src/simulate_array/range/mod.rs#L263) · [Rust docs](https://docs.rs/earthsci-ast/latest/earthsci_ast/struct.LaneBlock.html)

</div>

<div class="api-tab" data-lang="go" data-label="Go">
<p class="api-tab-label">Go</p>

<p class="api-absent">Go does not export this type.</p>

</div>

</div>
