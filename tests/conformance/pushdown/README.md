# Pushdown-rewrite conformance fixtures

Golden documents for the automatic projection-pushdown desugar
(`desugar_pushdown` — Julia `pkg/EarthSciAST.jl/src/pushdown_rewrite.jl`,
Python `earthsci_ast/pushdown_rewrite.py`). Every binding that implements the
rewrite must produce, from the same input document, a rewritten document that
is **deep-equal as parsed JSON** to the committed golden.

## Fixtures

- `fixtures/pushdown_l1.esm` — the 9-cell isrm-shaped L1 document (the exact
  document `pkg/EarthSciAST.jl/test/prepare_pushdown_record_gate_test.jl`
  builds: data_loaders + `variable_map` coupling + a clean model with in-model
  LCC projection observeds, frozen numerics).
- `fixtures/pushdown_gated_dense.esm` — the MINIMAL forward document (one SR
  array, one binning `E[c]`, one `conc[rcv]`). Its golden is the readable
  reference for the `join.overlap` clause the rewrite attaches to the
  **rewritten binning faq**: `src_env` the record point coordinates,
  `tgt_env` the generated `pd_cell__*` gathers — the envelopes on the COMPACT
  derived axis the faq now ranges over, not the full-grid rects.
- `fixtures/pushdown_mirror.esm` — the same document plus two MIRRORED
  per-record binning faq nodes (`plume_top[r]`, `in_grid[r]`), the orientation
  plume rise needs. Its golden pins the second detector arm: the mirrors get
  ONLY a gate, over the document's own full-grid rect factors; no second derived
  set, producer, member factor or `gated_select` entry is emitted for them, and
  their `shape` / `output_idx` / `ranges` are untouched.
- `fixtures/pushdown_envelope_overlap.esm` — the SECOND containment shape. The
  record has EXTENT rather than a position, so the predicate is the 2-D AABB
  overlap test between the cell rectangle and the record's own bounding box
  (`src_W[c] <= rec_xmax[r] ∧ rec_xmin[r] <= src_E[c] ∧ …`) — what a polygon or
  line record needs, with the exact clipped area or length left to the
  faq's own narrow phase. Its golden pins that `src_env` is the record's
  FOUR bounds `[rec_xmin, rec_ymin, rec_xmax, rec_ymax]` while everything
  downstream of the parse emits exactly as in `pushdown_gated_dense` — the
  derived set, producer, member factor, cell gathers and `gated_select` are
  arity-agnostic. It also carries a mirror (`overlapping_cells[r]`), because an
  envelope predicate is SYMMETRIC — it parses with either symbol taken as the
  cell — and so, unlike the point shape, cannot decide the orientation on its
  own: that must come from the mat-vec's first axis forward, and from the
  already-fixed `C`/`R` for a mirror.
- `fixtures/pushdown_polygon_area.esm` — the POLYGON-ALLOCATION shape, and the
  fixture that pins the RANK-PRESERVING gather. Its binning weight is an
  intersection area rather than a constant: the record polygon is clipped
  against the CELL polygon and the clipped area, normalised by the cell's own
  area, is the allocation fraction. So the body reads two more arrays on the
  cell axis besides the four envelope bounds — `cell_ring`, a rank-3
  `[src_cells, ring_vertex, xy]` stack, and `cell_area` — and neither is an
  envelope factor. Its golden pins that EVERY cell-axis array the body reads is
  gathered, not just the bounds; that the gather keeps the array's rank, so
  `pd_cell__src_cells__cell_ring` is `[pd_support__src_cells, ring_vertex, xy]`
  and the sliced polygon-operand spelling `index(cell_ring, c)` survives the
  substitution of the name unchanged; and that the trailing axes are iterated by
  GENERATED symbols (`pd_t0`, `pd_t1`) that cannot capture an authored one.
  Gathering only the envelopes leaves the rest pointing at the full grid while
  the axis is compact — full-grid values read at support positions, wrong
  numbers with no diagnostic anywhere. Its mirror (`overlapping_cells[r]`,
  inherited from `pushdown_envelope_overlap`) is untouched, because a per-record
  faq keeps the full cell axis and so needs no gathers even though it too
  reads cell factors.
- `fixtures/pushdown_template_body.esm` — the SAME math as
  `pushdown_gated_dense`, but the binning body is factored through an
  `expression_templates` entry with the four rect factors and the two point
  coordinates passed as **bindings**. Under esm-spec §9.6.4 Option B that
  reference SURVIVES load and reaches `desugar_pushdown` unexpanded. Its golden
  pins the invariant that whether the pushdown fires MUST NOT depend on how the
  author factored the body: the derived set, producer, member factor, cell
  gathers, gate and `gated_select` record are IDENTICAL to the longhand golden —
  the two goldens differ in `E_PM25`, the producer's `filter` and the template
  block, and nothing else — while the authored template **body is
  byte-identical to the input's**. The rewrite re-points the CALL SITE's
  `bindings` onto the generated `pd_cell__*` gathers, never the shared body, so
  Option B's single lowering survives the rewrite. The generated producer
  `filter` keeps the FULL-GRID rect references without expanding the body: it
  is a reference to the derived template `bin_into_cell__pd_filter` (the
  body's four comparisons as a `*`, over the six parameters they read), bound
  to `src_W`/`src_S`/`src_E`/`src_N`/`px`/`py` as the call site was before it
  was re-pointed (CONFORMANCE_SPEC §5.5.7).
- `fixtures/pushdown_unreadable_join.esm` — a `fires: false` fixture: `E_PM25`
  bins records into `src_cells` with a THREE-dimensional box containment and
  feeds the provider-backed `SR_PM25`, so it is unmistakably in the join
  position, but the recogniser handles 2-D geometry only — three coordinates
  each carrying a min and a max match neither the 2-factor point shape nor the
  4-factor envelope one. The rewrite MUST
  leave the document unchanged AND MUST report why — its golden is the
  `pushdown_diagnostics` list, not a rewritten document.
- `fixtures/pushdown_computed_cell_position.esm` — an `error` fixture: the
  polygon-allocation body reads the cell-axis array `cell_area` at `c + 1`,
  a computed cell position the compact derived axis cannot re-point. The
  rewrite MUST refuse it with `pushdown_computed_cell_position`, naming the
  array (CONFORMANCE_SPEC §5.5.7).
- `fixtures/isrm.esm` — the real `isrm.esm` (from the isrm.esm repo), loaded
  with its metaparameter defaults and re-emitted via `serialize_esm_file` so
  the committed input is self-contained (no open metaparameters), at REDUCED
  GRID EXTENTS: `src_cells` and `rcv_cells` carry 64 rather than 52,411, and
  `pop_cells` 96 rather than 596,444, with every other spelling of those
  extents — the metaparameter defaults, the data-source array shapes and
  chunk sizes, and every count named in a description — reduced with them.
  No number in the document is left at production scale: the `x_esd` chunking
  of the source axis came down 100 → 16 so no chunk is wider than the axis it
  chunks, and the `gated_select._DRAFT` fold size came down 330 GB → 480 KiB
  (it is quadratic in the extent).
  The rewrite this corpus pins is structural, so the extents were never what
  it tests, and at the real ones the document cannot be carried here at all:
  the Julia corpus sweeps build EVERY fixture in this tree, and the five
  `SR_*` parameters declare `shape: [src_cells, rcv_cells]` with a scalar
  `default`. esm-spec §6.3 broadcasts such a default over the declared shape
  before anything classifies the model, so each one is a 52,411 x 52,411
  `Float64` fill — 2.7e9 cells, 20.5 GiB — five times over, which exhausts
  the allocator. It is that broadcast and not the source-receptor contraction:
  the allocation failure is raised from `fill` inside
  `_register_inline_array_parameters`. `generate-pushdown-goldens.jl` refuses
  to run at all — on the committed input as well as on an `ISRM_ESM_REFRESH=1`
  re-cut — once any index set here declares more than 1024 members, so neither
  a re-cut nor a hand edit puts production extents back silently.
  FROZEN otherwise: see the re-emission note below.
- `golden/<id>.rewritten.json` — `desugar_pushdown(input)` from the Julia
  reference implementation.

## What the goldens pin about the gate

Two containment SHAPES are recognised — point-in-rectangle (`src_env` arity 2)
and envelope overlap (arity 4) — and both ORIENTATIONS of the binning join
(CONFORMANCE_SPEC.md §5.5.7). Shape and orientation are independent: the shape
decides only `src_env`'s arity, and everything below is per-orientation. The
gate is the SAME clause either way — only which axis the faq
outputs differs, and the enumeration driver is orientation-agnostic:

| | forward `E[c] = Σ_r […]` | mirrored `P[r] = Σ_c […]` |
|---|---|---|
| output axis | the compact `pd_support__*` set | the FULL record set (unchanged) |
| gate `tgt_env` | the generated `pd_cell__*` gathers | the document's own rect factors |
| derived set / producer / member factor | emitted | **not** emitted |
| provider `gated_select` | applies | does not apply |

A mirrored faq wants every record to keep a value — a record outside the
grid must reduce to the semiring identity `0` — so there is nothing to compact
and a mirrored value-invention would derive a support set nobody reads.

## Adapter contract

For each manifest fixture, a binding adapter MUST:

1. Parse the `input` document (plain JSON parse; the rewrite is a raw
   document→document transform).
2. Run its `desugar_pushdown` (passing `model_name` when the manifest sets
   one; `null` means single-model auto-selection).
3. When the fixture carries a `golden` (the default — `fires` absent or true):
   assert the output **deep-equals** the parsed `golden` — comparison on
   parsed JSON values: object key order is free, numbers compare by value
   (`0` == `0.0`), lists compare element-wise in order — and assert
   **idempotency**: running `desugar_pushdown` on the golden returns it
   UNCHANGED (the provenance-record guard; no `pd_support__pd_support__…`
   second layer).
   When the fixture declares `"fires": false`: assert the rewrite returned the
   input document UNCHANGED (same object / borrowed, per the binding's
   convention).
4. When the fixture carries an `error` code instead: assert `desugar_pushdown`
   raises an error whose code is that value (or whose message carries it) and
   whose message names the fixture's `names` array. No golden is compared.
5. When the fixture carries a `diagnostics` path: assert the binding's
   `pushdown_diagnostics` returns a list deep-equal to that golden. Records
   carry `code`, `variable`, `consumer`, `array`, `index_set`, `reason`
   (`predicate_unparsed` | `surviving_template_reference`), `template` (the
   template name, or `null`) and `consequence`, sorted by
   `(variable, consumer, array)`. The human-readable warning text a binding
   also emits is NOT part of the contract; this record set is.
6. Assert **input purity**: the input document is not mutated by the rewrite
   (the rewrite returns a fresh document).

New fixtures need no adapter code: the manifest drives the loop, and the two
optional keys above (`fires`, `error`, `diagnostics`) are the whole vocabulary.

Byte-level equality is deliberately NOT asserted across bindings — the
committed files are canonical JSON (recursively sorted keys, 2-space indent,
shortest-round-trip float encoding) so that *re-emission is byte-stable and
diffs stay reviewable*, not so that every binding's serializer must agree on
bytes (the round_trip category's rationale applies here too).

Determinism note: every list the rewrite emits is document-order-determined
except `metadata.x_esd.pushdown.gated_select.applies_to`, which is
**sorted** by the rewrite (its consumers are membership-based) so bindings
with different map-iteration orders agree.

## Re-emission

```
julia --project=<env with EarthSciAST> scripts/generate-pushdown-goldens.jl
```

The `isrm` pair regenerates its GOLDEN from the committed `fixtures/isrm.esm`,
not from a sibling checkout: upstream `isrm.esm` keeps evolving, and the frozen
fixture — not whatever the checkout currently holds — is the cross-binding
contract. Set `ISRM_ESM_REFRESH=1` (with `ISRM_ESM` pointing at the document,
default a sibling `isrm.esm` checkout) to deliberately re-cut the INPUT fixture;
that is a corpus change in its own right and should not ride another change.

Re-emitting must otherwise be a no-op diff unless the rewrite itself changed; a
changed golden is a cross-binding-visible behavior change and needs the other
bindings' adapters re-run.
