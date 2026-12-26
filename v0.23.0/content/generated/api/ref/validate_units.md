---
title: "validate_units"
description: "Stable function · Units"
type: "api"
api_tabs: true
---


**Tier:** stable · **Kind:** function · **Topic:** [Units](/generated/api/topics/units)

| Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|
| not exported | `validateUnits` | `validate_units` | not exported | not exported |


<div class="api-tabs">

<div class="api-tab" data-lang="julia" data-label="Julia">
<p class="api-tab-label">Julia</p>

<p class="api-absent">Julia does not export this function.</p>

</div>

<div class="api-tab" data-lang="typescript" data-label="TypeScript">
<p class="api-tab-label">TypeScript</p>

```typescript
function validateUnits(file: EsmFile): UnitWarning[]
```

Validate dimensional consistency of equations in an ESM file.

SCOPE: every real inline component — each top-level model / reaction system
AND their inline `subsystems` (walked via `forEachComponent(..., {recurse:
true})`; reference-stub and data-loader subsystems are opaque leaves and are
skipped). For each, `forEachEquation` covers a model's dynamic `equations`
and a reaction system's `constraint_equations`; models additionally have
their `observed` variable expressions checked.

BINDINGS: each component is typed with its own declarations over the shared
top-level environment, plus its scoped references (`withOwnDeclarations`, `withScopedReferenceUnits`). An inline subsystem
is typed exactly as a top-level component is (esm-spec §4.8.4).

OPEN-TIER OPS: `integral` and any user op are ordinary open-tier rewrite-target ops with NO dimensional rule
(esm-spec §4.2 / §4.8.3 "any other op"): their dimension is UNDETERMINABLE
until a discretization rule lowers them to a `D` stencil, so `checkDimensions`
reports UNKNOWN and skips the enclosing check (§4.8.4). There is no coordinate
table and no op-name special case — the checker never divides an operand by a
coordinate's units. Unparseable variable-unit DECLARATIONS are still a defect;
`reportUnparseableVariableUnits` flags them per component (the only pass
that sees inline-subsystem variables).

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/earthsci-ast-ts/src/units.ts#L1560)

</div>

<div class="api-tab" data-lang="python" data-label="Python">
<p class="api-tab-label">Python</p>

```python
validate_units(target: EsmFile | Model | ReactionSystem) -> UnitValidationResult
```

Convenience function to validate units of an ESM structure.

**Parameters**

- `target` (`EsmFile | Model | ReactionSystem`) — The ESM file, model, or reaction system to validate

**Returns**

- `UnitValidationResult` — UnitValidationResult with validation status and issues

[Source](https://github.com/EarthSciML/EarthSciAST/blob/bb6913e81b3b281683b3c32f4d58e87960e4730e/pkg/earthsci-ast-py/src/earthsci_ast/units.py#L3396)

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
