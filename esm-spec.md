# ESM Format Specification

**EarthSciML Abstract Syntax Tree Format — Version 2.8.0**

## Where the rules are: this document and the Lean model

The specification of the ESM format is this document together with the Lean model in
[`formal/`](formal/README.md). Each rule is stated in one of the two:

- **A section with the line "Normative definition (Lean)" names Lean
  definitions, and those definitions are normative.** That includes their doc
  comments and every definition they use. A theorem named there is a proven
  consequence of them. The rest of the section, its examples included, only
  describes them. The one exception is text under "Also normative (not in
  Lean)", which states what the Lean model does not cover.
- **In every other section the prose is normative.**

**If a named Lean definition and any prose disagree, the Lean definition
holds**, whether the prose is in this document or in another one. The prose is
then a mistake to correct, and an implementation that follows it is wrong. If the
Lean definition is not what the format should do, change the Lean definition
first, with its proofs and the shared fixtures (`formal/README.md`, "Changing the
specification"). Until that change is made, the Lean definition holds. Where the
model answers `unsupported_construct` it defines nothing, and the prose holds.

> **2.8.0: the axes of `_var`.** An operator model MAY declare the index sets of
> `_var` in the object `placeholder` (§6.4, "Axes of `_var`"), so that a
> discretization rule applies to `_var` itself; a document declaring an earlier
> version that carries it is rejected with `placeholder_version_too_old`.
> Whatever version a document declares, an operator model applies to a state
> with more axes than it uses, and reads an intermediate of another operator
> model for the same state. See `MIGRATION.md`.

> **2.7.0: expression bounds, and refusals that were always meant.** A
> variable's `lb` or `ub` MAY be an Expression (§6.3.2, "Expression form"),
> read in the declaring component's scope; a document declaring an earlier
> version that writes one is rejected with `variable_bounds_version_too_old`.
> The rest of 2.7.0 refuses documents whose meaning was never defined: a
> dotted independent variable (`dotted_independent_variable`, §4.9.1.5), an
> empty declaration or subsystem key (`empty_declaration_key`, §4.9.1.6), an
> arrayed unknown whose region equations leave a gap or overlap
> (`equation_count_mismatch` at flatten, §4.9.4), a dotted reference whose
> first segment is a local subsystem key but which that subsystem does not
> declare (`unresolved_scoped_ref`, no fallback to the top level, §4.6), and
> an undeclared bare name in a subsystem's equation (`undefined_variable`,
> §4.6). These refusals are not version-switched: a loader applies them to
> every document it accepts. See `MIGRATION.md`, "esm 2.7.0".

> **2.4.0: `grad`, `div` and `laplacian` are ordinary names.** The JSON form
> does not change. The format no longer names `grad`, `div` and `laplacian` as
> rewrite-target sugar with a defined meaning (§4.2): they are ordinary
> open-tier operator names, exactly like any user op. A document using one
> still loads, a rewrite rule may still match one, and one that reaches
> evaluation unlowered is still rejected with `unlowered_operator`. What
> changes is that no binding treats them specially any more: no binding
> lowers `grad` itself (the Julia ModelingToolkit path used to turn it into a
> `Differential`). A spatial derivative is written with the operator `partial`
> (§4.2, §9.6.12; see "one operator type" below).
>
> 2.4.0 also drops the `"pde"` system kind (§6.3.1): the derived kinds are
> `"sde"`, `"nonlinear"` and `"ode"`, and a spatial derivative (`partial`,
> a spatial `D` read as `partial`, or any of the three names) no longer changes a model's kind. A model that
> declares `system_kind: "pde"` still loads, with the warning
> `deprecated_system_kind`; the value is ignored. See `MIGRATION.md`,
> "esm 2.4.0". Every 2.3.0 document is a valid 2.4.0 document.
>
> 2.4.0 also changes what an omitted `domain.element_type` means at a root
> (§11.3.3). From 2.4.0 a root that declares no precision, and every variable
> that declares none below it, has **unspecified** precision: built-in
> evaluators still use binary64, and an external consumer may choose another
> precision explicitly. Below 2.4.0 the omission declares `"Float64"`, as
> before. A document that needs binary64 semantics declares
> `"element_type": "Float64"` when it is raised to 2.4.0.

> **2.4.0 also stops inlining definition bodies (not additive: the behaviour differences are
> listed below).** No step of loading or flattening inlines a definition body. A firing
> `match` rule writes a reference to itself instead of its body (§9.6.3 constraint 7); rules
> apply inside definition bodies once per definition instance, replacing eager expansion
> (§9.6.4 rule 3); mounted leaves keep their references (§9.6.4 rule 1); and the elementwise
> lift keeps references, reading their bindings at the cell (§9.6.11). For a document in which
> no match spans a definition boundary and no rule matches inside the bindings of a reference
> 2.3.0 left unexpanded, `Expand(load(f))` is the same tree as under 2.3.0. This
> change's breaking differences are:
>
> 1. **A pattern no longer matches across a reference to a definition whose body holds a
>    rewrite-target op.** 2.3.0 expanded such a reference before the fixpoint, so a compound
>    pattern could match a node assembled partly from the call site and partly from the body;
>    now the reference is a leaf (§9.6.4 rule 4, case c).
> 2. **A compound pattern no longer matches around another rule's replacement**, because the
>    replacement is now a reference (§9.6.4 rule 4, case a).
> 3. **Inside a definition body, a pattern sees a parameter only through its kind and declared
>    shape**; a structured or ground pattern node at a parameter no longer matches what the
>    call site bound (§9.6.4 rule 4, case b).
> 4. **A rule now fires inside the `bindings` of a reference that survives load.** 2.3.0
>    treated a reference it did not expand eagerly as a leaf and never rewrote its bindings,
>    so a rule on a node a call site bound there (one built only from core ops, since a
>    rewrite-target op in a binding made the reference eager) did not fire, though it fired
>    on the same node anywhere else; now the walk descends into a reference's bindings
>    (§9.6.3 constraint 2), so the rule fires there as it does in the expansion (§9.6.4
>    rule 4, case d).
> 5. **The reference-preserving (emitted) form changes**: a lowered node is a reference to
>    its rule; a referenced rule is emitted as a match-less entry under its name; rewritten
>    definition bodies replace authored ones, and the registry gains `<name>.variant<k>` and
>    `<name>.cellwise<k>` entries. A consumer that reads a loaded or emitted document
>    expecting inlined stencils (e.g. one that counts zero `apply_operator` nodes)
>    must expand first.
> 6. **The flattened system's form changes**: elementwise-lifted equations and mounted leaves
>    keep references; a structural `D` inside a definition body is resolved in the body, adding
>    `p_dt` parameters and bindings and `<name>.ddt` derivative entries; the merged registry
>    carries them all; `Expand` of the flattened system is unchanged.
>
> `MAX_TEMPLATE_EXPANSION_DEPTH` rises from 32 to 64, equal to `MAX_REWRITE_PASSES`, so that
> a document's emitted form, whose body-reference chains are as deep as its deepest rewrite,
> always reloads (§9.7.3). This only accepts more documents.
>
> A definition body holding a structural time derivative is still accepted, and resolves to
> the same value its expansion did, though not always to the same tree: a zero term the
> expansion drops can stay in the body (§9.6.4 rule 3).
>
> **2.4.0 also introduces one operator type.** Expression templates are renamed
> **defined operators**: every entry of an `operators` block is a **definition** of one
> defined operator, with `params`, a `body`, optional `match`, `where` and `priority`, an
> optional unit expression (`units`), and the name of the defined operator it defines
> (`defines`). The closed §4.2 set is the **core operators** (core ops); a definition may not
> define a core op's name (`operator_defines_core_op`). Several definitions may share a
> defined operator's name, in one file and across imported files. A call `{"op": N, …}`
> collects the definitions of `N` in scope, picks one with the existing rules (`match` and
> `where`, then `priority`, then the nearest component, then declaration order) and becomes a reference to it; a name with
> no definition in scope is a legal placeholder, an error only if evaluated
> (`unlowered_operator`). The spatial derivative is spelled `partial`; `D` is only the time
> derivative. §9.6.12 states the model. Nothing an earlier document wrote is refused: the old
> names `expression_templates`, `expression_template_imports` and `apply_expression_template`
> are read as aliases with a deprecation warning, and a `D` whose `wrt` is neither `"t"` nor
> the document's own independent variable (or the spellings `δ` and `∂`) is read as
> `partial`, also with a warning; a `D` whose `wrt` names the independent variable is the
> time derivative (§4.2, "The derivative axis").
>
> Differences 1–4 change which rules fire, and so what a document means, wherever they apply;
> none of 1–4 applies anywhere in the 2026-11 corpus of real models. These semantics are not
> version-switched: a loader implementing them applies them to every document it accepts, as
> the reference-preserving load of 0.9.0 did.

> **2.3.0 is additive.** The JSON form does not change. The word spellings
> `neg` and `pow` are deprecated: a loader rewrites them to unary `-` and `^`
> and warns `deprecated_op` (§4.2, "Deprecated ops"). The canonical form writes
> every `units` string in one canonical spelling, and drops the units of a
> `const` whose units spell `1`, which can change its unit-check verdict;
> `canonicalize_document` applies the spelling to a whole document (§4.8.2). A document can also be written as a Markdown or
> Typst source document, specified by the Lean source in `formal/` (§1.2).
> Every 2.2.0 document is a valid 2.3.0 document.

> **2.1.0 is additive.** A variable MAY declare a lower bound `lb` and an upper
> bound `ub`, each a number or a reference to another variable of the model
> (§6.3.2). Bounds state physical facts and prescribe no solver behaviour. A
> document declaring an earlier version that carries either field is rejected
> with `variable_bounds_version_too_old`; every 2.0.0 document is a valid 2.1.0
> document.

> **2.0.0 is a break.** Every external function leaves the expression AST, so
> the format's core is the §4.2 core operators alone. Removed: the `fn` op and the
> closed function registry (every `datetime.*` and `interp.*` name); the
> `function_tables` block and the `table_lookup` op; the `skolem` and `rank`
> value-invention ops and the `argmin` / `argmax` ops; and the geometry leaves
> `intersect_polygon` and `polygon_intersection_area`, with their `manifold`
> field. Each is now a defined operator in the standard library, imported
> from `esm:std/<file>.esm` (§4.7, §9.7): `lib/calendar.esm` and
> `lib/interp.esm` for the closed functions and the tables, `lib/relational.esm`
> for keys, ranks and arg-witnesses, `lib/geometry.esm` for overlap areas
> (`intersect_polygon` has no replacement). The deprecated `aggregate` spelling
> of `faq` is removed too. A loader rejects a document using any of them with
> `removed_op`, whatever `esm` it declares. A 1.x document (1.0.0–1.3.0) that
> uses none of them still loads, on its own and as a mounted or referenced
> document of a 2.0.0 root, and the 1.x version gates still apply to it (§4.2,
> "Removed ops"). The 2.0.0 codemod rewrites a 1.x document that does use one;
> see `MIGRATION.md`. Also made with the 2.0.0 break: `records_per_sample` is
> deprecated and no longer obeyed, only checked; the number of records a
> data-fed parameter receives is said by its record shape, whose first axis is
> a record axis (`"records": true`) or not, so a document writing `2` over a
> plain size-2 first axis is now refused (§8.3, §8.5.1).

> **1.0.0 is a clean break.** The five declared variable types collapse to two:
> `unknown` (the solver solves for it; its behavior is stated by **equations**)
> and `parameter` (supplied to the solver; a value or a `distribution`, with an
> optional `update`). Everything finer is **derived**, not declared — see §6.3
> and the classification functions in §6.3.1. Removed with no deprecation path:
> `state`, `observed` and the variable `expression` field; `brownian` with
> `noise_kind`/`correlation_group`; `discrete` with `refresh`;
> `discrete_parameters` and the event `functional_affect`; and the
> `data_loaders` *component* kind, whose ingest configuration survives as the
> `data_sources` registry (§8). Rationale and the decisions behind it:
> `docs/content/rfcs/unified-variable-model.md`.

## 1. Overview

The ESM (`.esm`) format is a JSON-based serialization format for EarthSciML model components, their composition, and runtime configuration. It serves three primary use cases:

1. **Persistence** — Save and load model definitions to/from disk
2. **Interchange** — Transfer models between Julia, TypeScript/web frontends, Rust, Python, and other languages
3. **Version control** — Produce human-readable, diff-friendly model specifications

ESM is **language-agnostic**. Every model must be fully self-describing: all equations, variables, parameters, species, and reactions are specified in the format itself. A conforming parser in any language can reconstruct the complete mathematical system from the `.esm` file alone, without access to any particular software package.

Two things are excepted from full specification, both inherently runtime-specific: **data sources** (file I/O, format adapters, large external grids), which are described well enough to locate and decode but not reimplemented in-file; and **update handlers** (§5.5), referenced by `handler_id`. There is no registry of callable functions: every expression is a tree of the §4.2 core operators, and anything larger — calendar fields, interpolation, polygon overlap — is a defined operator (§9.6) from the standard library (`lib/*.esm`, imported as `esm:std/<file>.esm`), whose body is itself such a tree.

### 1.1 Authoring Policy: AST first, factoring second

The evaluable core of §4.2 is **closed**: there is no per-file declaration of new functions, no `handler_id` lookup inside an expression, and no out-of-band runtime registry. Adding a core operator requires a spec rev. A primitive that is not a core op — calendar decomposition, table interpolation, polygon overlap — is written as a finite tree of core ops and shipped as a standard-library definition (§9.7.1, `lib/*.esm`). A binding recovers the speed of a hand-written kernel by recognising the definition's expanded shape in its compiler, never by giving the definition a second, built-in meaning.

The full authoring stance, normatively:

> **AST first, factoring second.**
>
> 1. *AST first.* The closed AST op set in §4 is the only authoring surface. New mathematics MUST be expressible as a finite tree of existing ops.
> 2. *Factoring second.* An author MAY name a fixed Expression AST tree as an `operators` entry (§9.6) — declared within a component, or shared from an operator-library file and imported (§9.7) — and reference it elsewhere by name with parameter substitution. A definition body MAY reference other match-less definitions as a statically-checked acyclic DAG (§9.7.3); from `esm: 0.9.0` such references are preserved through load and round-trip and denote their expansion (§9.6.4). Factoring is **not** programming: bodies are fixed AST trees, parameters are pure-syntactic substitution slots, no recursion, no metaprogramming.
>
> Mechanisms that require any capability beyond fixed-tree parameter substitution (conditional includes, generated definitions, computed bindings) are out of scope and require a separate RFC that revisits §1.1.

**File extension:** `.esm`  
**MIME type:** `application/vnd.earthsciml+json`  
**Encoding:** UTF-8

### 1.2 Document source formats

An ESM document can also be written as a Markdown (`.md`, with LaTeX math) or
Typst (`.typ`) source document. Those source formats are not specified here.
Their specification is the commented Lean source in `formal/`, published as the
chapter [Document formats](https://earthsci.dev/ast/generated/document-formats/)
on earthsci.dev. The Lean modules are the authority for the source formats:

- `Esm.Document.Notation` (`formal/Esm/Document/Notation.lean`): the notation
  tables (operator tiers, precedence, name rules, where each field lives in a
  document, accepted variants);
- `Esm.Document.Math.*`: the LaTeX and Typst math grammars, their printers and
  parsers, and the round-trip theorems;
- `Esm.Document.Json`, `Esm.Document.Yaml` and `Esm.Document.TypstDict`, with
  `Esm.Document.Number` and `Esm.Document.Strings`: the value codecs;
- every other module under `formal/Esm/Document/`, such as the document
  containers;
- `Esm.Units.Canonical` and `Esm.Units.Typeset`: the unit spellings a source
  document uses, built on the §4.8 model in `Esm.Units`.

What a document means is still the `.esm` JSON form this document specifies; a
source document is a lossless spelling of it.

A source reader accepts `e` or `E` in a number token after either an integer or
a fractional mantissa. An exponent accepts an optional `+` or `-` and requires
digits. For example, `8e-11`, `1.6E-11`, and `1.6e+1` are accepted input spellings.
The canonical printer still uses the formats' existing number notation.

**Operators in the source formats (esm 2.4.0, normative).** Each surface writes an operator in its own native form, and reading
either surface back gives the same node:

| Node | LaTeX (Markdown documents) | Typst |
|---|---|---|
| time derivative `D(N; wrt: t)` | `\frac{\mathrm{d} N}{\mathrm{d} t}`; compound operand `\frac{\mathrm{d}}{\mathrm{d} t}\left(…\right)` (unchanged) | `(dif N)/(dif t)` (unchanged) |
| `partial(u; wrt: x)` | `\frac{\partial u}{\partial x}`; compound operand `\frac{\partial}{\partial x}\left(…\right)` | `(partial u)/(partial x)` |
| `partial(u, a, b; wrt: x)` (trailing operands) | `\partial_{x}(u, a, b)` | `partial_(x)(u, a, b)` |
| `grad(f)`, `div(F)`, `laplacian(u)`, `curl(F)` with one operand and no field | `\nabla f`, `\nabla \cdot F`, `\nabla^{2} u`, `\nabla \times F` | `nabla f`, `nabla dot F`, `nabla^2 u`, `nabla times F` |
| any other operator call, and those four otherwise | `\operatorname{name}(args; fields)` (unchanged) | `op("name")(args; fields)` (unchanged) |
| `apply_operator` reference | `\operatorname{key}(args)`, positional when the definition's `params` are known (unchanged) | `op("key")(args)` (unchanged) |

The time derivative and the spatial one are told apart by their differential: `\mathrm{d}` /
`dif` reads back as `D` with `wrt: "t"`, `\partial` / `partial` as `partial` with the `wrt`
the denominator names (which is never `t`, §4.2). Both renderings show ∂ for `partial`; there
is no third spelling. The four `\nabla` forms are told apart by what follows `\nabla` / `nabla`: nothing (`grad`),
`\cdot` / `dot` (`div`), `^{2}` / `^2` (`laplacian`), `\times` / `times` (`curl`). They are
trees, not identities: `\nabla \cdot \nabla u` reads back as `div(grad(u))`, a different tree
from `laplacian(u)`, which prints `\nabla^{2} u`; both round-trip. The `\nabla` forms are notation only: the format gives `grad`, `div`,
`laplacian` and `curl` no meaning (§4.2), and a node outside the row's shape prints in the call
form. The operand of a `\nabla` form, and of `\partial_{x}`, is printed at the level of a power
base (parenthesized unless atomic), so `\nabla f \cdot g` reads as `grad(f)·g`. `\Delta` is not
used for the Laplacian, because `Delta` is a Greek variable name. Read on input and never
printed: `\operatorname{D}_{x}(u, a, b)` / `op("D")_(x)(u, a, b)` (the earlier trailing-operand
form) as `partial`. A call whose operator name is also the key of a definition with known
`params` would print like a reference to that definition; it prints in the escape form instead
(`\esm{…}` / `esm.node(…)`) so that it reads back as the call. `integral` keeps the call form;
a native `\int` form is not specified here.

#### 1.2.1 Loading a source document from a file (normative)

A loader that reads a document from a path or a URL picks its format by the
file extension of that path, or of the URL's path, alone: a name ending in
`.md` is a Markdown source document, a name ending in `.typ` a Typst source
document, and every other name, `.esm` among them, JSON. The comparison is
exact and case-sensitive. The format is never guessed from the content, so a
file named `.typ` that holds JSON text is read as Typst and refused.

The rule holds wherever a document is read from a file: the root of a load from
a path, and every ref site, which are subsystem mounts at both forms (§4.7),
definition imports (§9.7.2) and coupling imports (§10.10). A source document read
this way is the document its reader returns, and everything after the read
(version gates, schema validation, migration, resolution of its own refs) is
the same as for the JSON document it spells. Its own relative refs resolve
against its own directory, whatever their extensions. So a library can be
converted one file at a time: a `.esm` document can import a `.typ` operator
library or mount a `.md` model, and the reverse.

A source document its reader refuses as malformed fails where JSON text that
does not parse fails: `parse_error` at the root, and the mechanism's unresolved
diagnostic at a ref site (`unresolved_subsystem_ref`,
`operator_import_unresolved`, `coupling_import_unresolved`). A source document's
refusal of a removed operator keeps its code, `removed_op`, wherever it
happens. The standard library
(`esm:std/<file>.esm`, §4.7) is JSON. Writing a document is unchanged: a
binding's save writes JSON; printing a source document is `print_markdown` /
`print_typst`. Current bindings: all five. `tests/conformance/source_documents/`
pins the rule (CONFORMANCE_SPEC §5.61).

---

## 2. Top-Level Structure

```json
{
  "esm": "2.4.0",
  "metadata": { ... },
  "models": { ... },
  "reaction_systems": { ... },
  "data_sources": { ... },
  "enums": { ... },
  "coupling": [ ... ],
  "domain": { ... },
  "index_sets": { ... },
  "coordinates": { ... },
  "operators": { ... },
  "operator_imports": [ ... ],
  "metaparameters": { ... },
  "solver": { ... }
}
```

| Field | Required | Description |
|---|---|---|
| `esm` | ✓ | Format version string (semver) |
| `metadata` | ✓ | Authorship, provenance, description |
| `models` | | ODE-based model components (fully specified) |
| `reaction_systems` | | Reaction network components (fully specified) |
| `data_sources` | | External data-source ingest configuration, drawn from by a parameter's `update` (see Section 8). A registry, not a component. |
| `enums` | | File-local symbol → integer mappings used by the `enum` op to make categorical lookups cross-binding-portable (see Section 9.3) |
| `coupling` | | Composition and coupling rules |
| `domain` | | The single temporal domain shared by all components (see Section 11) |
| `index_sets` | | Document-scoped registry of named iteration domains (grid axes, categorical dimensions, data-derived sets) referenced by `faq` ranges (RFC semiring-faq-unified-ir §5.2) |
| `coordinates` | | Document-scoped, **optional** registry marking existing data arrays (or inline literal vectors) as physical coordinates and attaching CF metadata (`standard_name`/`units`/`axis`). Purely additive — a document without it validates and emits bare integer axes (§2.1; RFC streaming-output-sinks §8) |
| `operators` | | Top-level rewrite rules / definitions — the payload of an **operator-library file** (§9.7.1). Only valid in a library file; component-local definitions stay inside their `model` / `reaction_system` (§9.6.1) |
| `operator_imports` | | Ordered imports of operator-library files (§9.7.2) — at top level, only valid in a library file layering on other libraries; inside a `model` / `reaction_system` (§9.7.2); or, as **scope-directed injection** into another component's scope, on a §4.7 subsystem-ref edge, a §10 coupling entry, or a §6.6 / §6.7 test / analysis (§9.7.10) |
| `metaparameters` | | Document-scoped named integers bound at load (import/subsystem edges, loader API, or defaults) and admissible in `index_sets` sizes, `faq` dense ranges, and `makearray` regions (§9.7.6) |
| `solver` | | Document-scoped, **optional**, purely **advisory** solver hints — stiffness, integration tolerances, and a splitting hint the document knows about itself, plus a reference to an external run-configuration document (`external`, esm 1.3.0; §2.2.6) and the interval the document is meant to be simulated over (`time_span`, esm 1.3.0; §2.2.7) (§2.2). Purely additive: a document without it validates, flattens and emits exactly as before. Arrives at esm 1.1.0 |

Spatial grid geometry is **not** a special top-level concept. Coordinates, extents, spacing, CRS parameters, connectivity, and metric arrays are ordinary data — loaded through a `data_sources` entry or declared as unknowns/parameters — and grid topology and metrics are constructed declaratively with the `faq` Functional Aggregate Query op (RFC semiring-faq-unified-ir). The `registered_functions`, `grids`, `staggering_rules`, and `discretizations` blocks present in earlier drafts are **removed**, as was a pre-0.8.0 `operators` block, which is unrelated to the `operators` block of §9.6.12 (operator definitions, the former `expression_templates`).

At least one of `models`, `reaction_systems`, `data_sources`, or `operators` must be present. A `data_sources`-only document is a valid **source-catalog file**: it declares ingest configuration that other documents draw from, but it is not a component and is not referenceable as a subsystem (§4.7). A document whose payload is top-level `operators` is an **operator-library file** (§9.7.1) — importable via `operator_imports`, and the carrier format of the [EarthSciDiscretizations](https://github.com/EarthSciML/EarthSciDiscretizations) standard library.

### 2.1 Coordinate registry (`coordinates`)

The `coordinates` block is a **document-scoped, optional** registry that marks
existing data arrays (or inline literal vectors) as physical **coordinates** and
attaches CF metadata to them. It is the annotation layer that lets a run's output
be self-describing — real lon/lat/level values with `standard_name`/`units`,
rather than bare `0..N` integer axes — without reintroducing the coordinate-space
grid descriptors removed in v0.8.0. It is **purely additive**: a document without
`coordinates` validates and emits exactly as before (§8.5 keeps grid geometry as
ordinary data), and adding it changes only the metadata a streaming writer emits
(RFC streaming-output-sinks §8), never the dynamics or the flattened system.

Each entry is keyed by a coordinate name and has exactly one of:

- **`source`** — the name of an existing data array (a model unknown or
  parameter, including one fed from a `data_sources` entry), referenced by name
  exactly as a `ragged` `IndexSet`
  references its `offsets`/`values` factors. The coordinate's **shape is read from
  that array's declared `shape`** (its ordered index-set dimensions).
- **`values`** — an inline literal 1-D vector of finite floats, for the simple
  rectilinear case (mirrors `FunctionTableAxis.values`).

plus optional CF attributes: `standard_name`, `units`, and `axis` (one of
`X`/`Y`/`Z`/`T`).

**One rule spans all grid topologies**, because CF role follows the coordinate's
source shape, not a per-axis attachment:

| Grid | Coordinate source shape | CF role | `axis` |
|---|---|---|---|
| rectilinear | 1-D, monotonic, over one interval axis (e.g. `grid_lat[lat]`) | **dimension** coordinate | set (`X`/`Y`/`Z`) |
| unstructured | 1-D over a shared dimension (e.g. `cell_lat[cells]`, `cell_lon[cells]`, non-monotonic) | **auxiliary** coordinate | omit |
| curvilinear | 2-D spanning two axes (e.g. `lat[y,x]`, `lon[y,x]`) | **auxiliary** coordinate | omit |

Set `axis` **only** for a 1-D monotonic dimension coordinate; omit it for
auxiliary coordinates, which have no single axis. A consumer (streaming writer or
reader) derives each data variable's CF `coordinates` attribute mechanically:
**every coordinate whose source dimensions — matched by dimension identity, not by
length — are a subset of the data variable's dimensions applies to it.** Matching
by identity (not length) is required so that two distinct same-length axes (e.g.
`atm_lat` and `ocn_lat` in a coupled run) never cross-attach.

```jsonc
"index_sets": { "lon": {"kind":"interval","size":4}, "lat": {"kind":"interval","size":3},
                "lev": {"kind":"interval","size":2}, "cells": {"kind":"interval","size":5} },
"coordinates": {
  "grid_lon": { "values": [-100.0,-99.0,-98.0,-97.0], "standard_name":"longitude", "units":"degrees_east", "axis":"X" },
  "grid_lat": { "values": [30.0,31.0,32.0],            "standard_name":"latitude",  "units":"degrees_north","axis":"Y" },
  "level":    { "source": "lev_pressure", "standard_name":"air_pressure", "units":"Pa", "axis":"Z" },
  "cell_lat": { "source": "mesh_lat", "standard_name":"latitude",  "units":"degrees_north" },  // auxiliary: 1-D over `cells`, no axis
  "cell_lon": { "source": "mesh_lon", "standard_name":"longitude", "units":"degrees_east"  }   // auxiliary
}
```

See `tests/valid/coordinates_registry.esm` for the complete worked fixture. Mesh
**topology** (connectivity, node/edge/face location) is unchanged and already
expressible: connectivity is a `ragged`/`derived` `IndexSet`, and mesh location is
`ModelVariable.location` — so UGRID-compliant output is a mapping choice over
existing constructs, with plain-CF auxiliary coordinates the default emission
(RFC streaming-output-sinks §8.4).

### 2.2 Solver hints (`solver`)

The `solver` block is a **document-scoped, optional** record of numerics the
document knows about **itself** — facts about the model that every binding
independently needs and none can derive cheaply. Like `coordinates` (§2.1) it is
**purely additive**: a document without it validates, flattens and emits exactly
as before, and adding it changes no dynamics and no flattened system.

```json
{
  "esm": "1.1.0",
  "solver": {
    "stiffness": "high",
    "abstol": 1e-8,
    "reltol": 1e-6,
    "splitting": "strang"
  }
}
```

| Field | Type | Description |
|---|---|---|
| `stiffness` | `"low"` \| `"moderate"` \| `"high"` | The author's declaration of the system's stiffness. A binding MAY select an implicit / BDF-family integrator on `"high"`. |
| `abstol` | number > 0 | Absolute **integration** tolerance the document asks for. |
| `reltol` | number > 0 | Relative **integration** tolerance the document asks for. |
| `splitting` | `"none"` \| `"lie"` \| `"strang"` | Advisory: the system tolerates or benefits from this operator-splitting convention. Carries **no** prescribed substep structure. |
| `external` | non-empty string | A reference to a run-configuration document for this document: the schedule, the algorithm per operator, per-operator tolerances and the other settings this document deliberately does not hold. Resolved by §2.2.6. Advisory for every EarthSciAST binding, which never opens it. Arrives at esm 1.3.0. |
| `time_span` | `{start, end}` | The interval the document is meant to be simulated over. Each bound is a number in the document's time units or an RFC 3339 UTC timestamp; `end` is after `start`. Resolved by §2.2.7. Arrives at esm 1.3.0. |

Every field is optional, and so is the block itself.

```json
{
  "esm": "1.3.0",
  "solver": {
    "stiffness": "high",
    "reltol": 1e-4,
    "external": "reseact.run.json",
    "time_span": {"start": "2019-07-01T00:00:00Z", "end": "2019-07-03T00:00:00Z"}
  }
}
```

The referenced document's format belongs to its consumer, not to this
specification; it identifies its own format by its contents. EarthSciAST's job
is small and fully normative: parse and validate the field, reject it under
`esm` < 1.3.0, round-trip it verbatim, resolve it to a location on request
(§2.2.6), and never open, fetch or interpret the referenced file.

**An empty block normalizes to absence.** `"solver": {}` is legal and means
exactly what omitting the block means. A binding MUST normalize it away **at
load**, so the typed document never holds a block with nothing set and the
block does not survive `parse → emit`. This is the one exception to the
verbatim round-trip of §2.2.4, and it is deliberate: the alternative — making
`{}` a validation error — would make `solver` the only optional top-level
container in the format that rejects an empty object (`coordinates`,
`index_sets`, `metaparameters` and `coupling_roles` all admit one), a lone rule
a reader would have to learn for no gain, and a trap for any tool that builds
the block from optional inputs that all happened to be absent. A block holding
only `external`, or only `time_span`, is not empty.

**Absence is not a default value.** A document with no `solver` block, or with no
`stiffness` key, has *not declared* its stiffness — it does not thereby declare
`"low"`. A binding MUST NOT read absence as an assertion about the system.

#### 2.2.1 Advisory: the mechanism, never the outcome

Every field in the block is **advisory**. A conforming binding MAY ignore any or
all of them, and MAY reach a conforming result by any route — its default
integrator, its own stiffness detection, or by acting on `stiffness`.

What advisory does **not** mean is that the answer is optional. The requirement
to integrate the document successfully and to agree with the other bindings
within the stated error band is CONFORMANCE_SPEC §5.9, it is judged on a
**different** tolerance from `abstol`/`reltol` (the agreement band, not the
integrator's step control), and it is neither created nor weakened by this block.
A binding that ignores `stiffness` and converges anyway is conforming; a binding
that ignores it and hangs, overflows, or lands outside the band is not — and it
fails against §5.9, which applied before this section existed.

So the block carries information that helps a binding **choose a method that
converges**. It hands no binding an excuse for not converging.

The one consequence worth stating: because the hint may be ignored, two
conforming bindings may select different integrators for the same document and
differ in the last bits of the trajectory. That is already true of every
simulation the format describes, and §5.9 already governs it.

#### 2.2.2 `abstol` / `reltol` are not the assertion `tolerance`

The `tolerance` object on a model, reaction system, test, or assertion (§6.6.4)
is the tolerance an assertion result is **compared at**. The `solver` block's
`abstol` / `reltol` are the tolerances the **integrator** is asked to hold. They
are different quantities, they resolve independently, and neither substitutes for
the other. The distinct spellings — `{abs, rel}` against `abstol`/`reltol`, the
latter exactly the keyword names the integration entry points take — are
deliberate, so that a reader can tell at a glance which is meant.

**Resolution order for `abstol` / `reltol`**, most-specific first:

1. An explicit argument at the call site — it always wins.
2. Otherwise, the document's `solver.abstol` / `solver.reltol`.
3. Otherwise, the binding default (`reltol` `1e-4`, `abstol` `1e-6`).

**The chain resolves wherever a document is integrated, not at one named
function.** A binding MUST run it at *every* entry point that hands a document
to an integrator: `solve()`, and equally the stepping lifecycle's `init()` —
whose integrator then carries the resolved tolerances through `step!` and
`solve!` (`esm-libraries-spec.md` §2.5.6). Resolving only at `solve()` makes one
document integrate to two different accuracies depending on which door the
caller came through, which is exactly what a document-scoped declaration exists
to prevent. A binding that ships no integrator has nothing to resolve here.

Two properties follow from level 1 being *an explicit argument* rather than *a
value*. First, a binding MUST be able to tell "the caller named no tolerance"
apart from "the caller passed the binding default"; an entry point whose
signature defaults to a concrete number cannot, and the document could then
never win. Second, resolving an already-resolved pair is a no-op, so a stepping
implementation whose `step!` re-enters `solve()` per segment MAY run the chain
again without the second pass displacing the document.

An inline-test runner's own default tolerances (§6.6) sit at level 3: they are
binding defaults, and a document that declares `solver.reltol` displaces them.
This is deliberate — it means every binding runs a given document's inline tests
at one integration tolerance rather than at five different runner defaults.

#### 2.2.3 What the block is not for

A container named `solver` invites accretion, so the boundary is stated up front.
It is **not** for:

- **Algorithm names.** `"BDF"` and `"LSODA"` are scipy identifiers; Julia would
  want `Rosenbrock23`. A document carrying one would not be portable, which is
  why there is deliberately no `alg` field.
- **A schedule, inline.** `external` (§2.2.6) is a **location**, not an
  algorithm and not a vocabulary. The algorithm per operator, the splitting
  schedule and per-operator tolerances live in the referenced run-configuration
  document, whose schema and version are its consumer's. Inlining that content
  here would put algorithm names and a foreign schema into the `.esm` and tie
  the run configuration's version to the format's.
- **Binding-specific compile knobs.** `cse` is a `sympy.lambdify` concern with no
  meaning outside one binding; it belongs in that binding's harness.
- **A DAE declaration.** `system_kind` / system class is **derived** from the
  equation set (§6.3.1); a declared field could only agree with the derivation or
  contradict it.
- **Anything in the flattened IR.** Flattening (§10.7) does not consume,
  transform, or namespace the block. It is document-level configuration riding
  alongside the flat system, never an input to building it.

#### 2.2.4 Normative requirements

Advisory as the fields are, six things are **required** of every binding:

1. **Parse and validate.** An unknown key, an unknown enum member, a
   non-positive tolerance, or a wrong JSON type is a validation failure. This is
   schema conformance, not behavior, and is not excused by the block being
   advisory. `external` MUST be a string of length at least 1 (a schema rule),
   and MUST NOT contain `${`, which is refused at load with
   `solver_external_unresolved` (§2.2.6). `time_span` MUST carry both `start`
   and `end`, each a number or an RFC 3339 UTC timestamp (schema rules), and
   `end` MUST be after `start`, which is refused at load with
   `solver_time_span_invalid` (§2.2.7).
2. **Round-trip verbatim**, with one exception. `solver` survives
   `parse → emit` unchanged: it is authored configuration — a peer of
   `tolerance` and `parameter_overrides` — not a load-time construct like
   `operator_imports` (§9.7.6), which is consumed and gone by emit
   time. The exception is the empty block: `"solver": {}` normalizes to absence
   at load (§2.2) and therefore does not round-trip, because it carries nothing
   to preserve. `external` round-trips as authored: its resolved location
   (§2.2.6) is exposed by an accessor and is never written back. So does
   `time_span`: a timestamp stays a timestamp and a number stays the number
   written, and its value in seconds (§2.2.7) is likewise an accessor's.
3. **Change nothing.** Presence of `solver` MUST NOT alter equations, variable
   classification, namespacing, or the flattened system. That includes
   `external` and `time_span`: flatten reads neither.
4. **Gate on version.** A document declaring `esm` below `1.1.0` and carrying a
   `solver` block MUST be rejected with `solver_version_too_old`. A document
   declaring `esm` below `1.3.0` whose `solver` block carries `external` MUST be
   rejected with `solver_external_version_too_old`, before schema validation,
   at pointer `/solver/external`; one whose `solver` block carries `time_span`
   MUST be rejected with `solver_time_span_version_too_old`, before schema
   validation, at pointer `/solver/time_span`. A 1.1.0 or 1.2.0 document with a
   `solver` block and neither field stays valid.
5. **Never open the referenced document.** A binding MUST NOT open, read,
   fetch or validate the document `external` names. A missing file is its
   consumer's error, not a load error.
6. **Resolve on request** by §2.2.6.

#### 2.2.5 Diagnostics

| Code | Meaning |
|---|---|
| `solver_version_too_old` | File declares `esm` < 1.1.0 but carries a top-level `solver` block (§2.2.4). |
| `solver_external_version_too_old` | File declares `esm` < 1.3.0 but `solver` carries `external` (§2.2.4). |
| `solver_external_unresolved` | `solver.external` contains `${` (§2.2.6). |
| `solver_time_span_version_too_old` | File declares `esm` < 1.3.0 but `solver` carries `time_span` (§2.2.4). |
| `solver_time_span_invalid` | `solver.time_span` does not describe an interval: `end` is not after `start`, a timestamp names no calendar day, or the time origin a timestamp needs cannot be read (§2.2.7). |
| `timestamp_malformed` | A timestamp handed to a binding's clock accessor is not in the `time_span` bound form (§2.2.7). Raised by the accessor (API_SPEC §5.8), never at load. |
| `timestamp_no_calendar_day` | A timestamp handed to a binding's clock accessor is in the bound form but names no calendar day (§2.2.7). Raised by the accessor, never at load. |
| `time_origin_invalid` | The time origin a binding's clock accessor reads is present but cannot be read, or the raw `domain` handed to the accessor is not an object (§2.2.7). Raised by the accessor, never at load; a load reports the same fault as `solver_time_span_invalid`. |

#### 2.2.6 `external`: resolving the run-configuration reference

Let *D* be the directory of the file the document was read from. For a document
loaded from a string or built in memory, *D* is the process working directory,
as §8.2.1 already rules for a relative `ref`. A caller MAY pass an explicit base
instead, which then replaces *D*.

| Form | Test on the string | Resolved location |
|---|---|---|
| URL | matches `^[A-Za-z][A-Za-z0-9+.-]*://` | unchanged |
| Absolute path | begins with `/`, or with a drive letter: `^[A-Za-z]:[/\\]` | dot segments removed, percent-encoded, prefixed `file://` |
| Relative path | anything else | joined onto *D*, dot segments removed, percent-encoded, prefixed `file://` |

This is the §8.2.1 table without its substitution-led row: there are no
substitutions here, and `{` has no meaning.

- Dot-segment removal is **lexical** (RFC 3986 §5.2.4: `.` dropped, `..`
  removes the preceding segment, a `..` at the root dropped), never `realpath`.
  This is the rule of §8.2.1.
- **Percent-encoding.** The input is a path, not a URL, so a location built
  from it is encoded: each byte of the path's UTF-8 encoding outside the set
  `A`–`Z` `a`–`z` `0`–`9` `-` `.` `_` `~` `/` `:` is written `%XX`, with
  uppercase hex. `%` itself becomes `%25`; `runs/case #2.json` resolves to
  `file://`*D*`/runs/case%20%232.json`. A URL is returned exactly as authored,
  never encoded or decoded.
- **Drive-letter paths.** A path beginning with a drive letter, `C:/` or `C:\`,
  is absolute, whichever operating system resolves it; the same holds for *D*.
  Every `\` in such a path is read as `/`, the drive segment is a root that a
  `..` does not climb above, and the location carries a third slash before the
  drive: `C:\proj\runs\x.json` resolves to `file:///C:/proj/runs/x.json`.
- A string containing `${` is refused at load with `solver_external_unresolved`,
  before schema validation and right after the `solver_external_version_too_old`
  gate. The message MUST name `/solver/external` and quote the string exactly as
  authored, between plain double quotes with nothing escaped. A run
  configuration chosen by the environment is not reproducible, for the reason
  §8.2.1 gives; a deployment-chosen run configuration is a call-site argument.
- Resolution never touches the filesystem or the network. A location that does
  not exist resolves normally.

**The resolved location is kept beside the document, not in it.** *D* is
recorded at load, outside the wire form, and the accessor computes the location
from it on request. The authored string is what `emit` writes, so an emitted
document does not differ by machine — the pattern of a `coupling_import` ref
(§10.10), not of a `url_template`, which §8.2.1 resolves into the document. The
accessor returns no location (`nothing` / `None` / `null` / a nil) when the
document has no `external`.

A tool that writes a document to a different directory than it read it from
must rewrite a relative `external`, as it must a verbatim `coupling_import` ref.

**Mounting.** `external` describes one run of one assembly. Like the rest of a
referenced document's `solver` block, it does not cross a mount edge (§4.7):
only the root document's `solver` block is consulted, and a root that declares
no `external` has none, whatever the documents it mounts declare. The two
load-time checks on `external` are therefore checks on the root alone: a
mounted document's `external` is not refused for carrying `${`, nor for
appearing below esm 1.3.0, at either mount form. The schema still applies to it
(a mounted document must be a valid ESM file), so an empty or non-string
`external` in a mounted document is a schema error as anywhere else.

**Coexistence with the other fields.**

- A binding's built-in `solve()` / `init()` ignores `external`. It applies
  `abstol` / `reltol` by the §2.2.2 chain exactly as it would without it. It
  MAY emit an informational note that the document names a run configuration
  it does not read. It MUST NOT fail because of `external`, and it MUST NOT
  change its choice of integrator because `external` is present.
- A consumer that acts on `external` SHOULD treat the referenced document as
  more specific than the four hints. The recommended order for such a consumer
  is: call-site argument, then an explicit run-configuration value, then the
  document hint, then the consumer's default.
- No combination is invalid, and there is no cross-validation: a binding cannot
  see the run configuration, so it cannot check agreement. `splitting: "none"`
  beside a run configuration that splits is not an EarthSciAST error; a
  consumer MAY warn.

#### 2.2.7 `time_span`: the run interval a document asks for

```json
{
  "esm": "1.3.0",
  "solver": {
    "reltol": 1e-4,
    "time_span": {"start": "2019-07-01T00:00:00Z", "end": "2019-07-03T00:00:00Z"}
  }
}
```

`time_span` is the interval the document's author means it to be simulated
over. It is a fact about the model's intended use in the sense that `abstol`
and `reltol` are: a forcing-driven chemistry case or a spin-up only makes sense
over a particular period, and without the field every runner restates it. It
reuses the `{start, end}` shape of `tests[].time_span` (§6.6.2) on purpose, so
the pair means one thing across the format.

**Bounds.** Each of `start` and `end` is one of:

- **A number**, in the document's time units: seconds of the independent
  variable (§11.3), whose dimension is time and whose unit is `s` (§4.9.1).
  This is what `tests[].time_span` already holds.
- **A timestamp**, a string matching
  `^YYYY-MM-DDThh:mm:ss(.f+)?Z$` with each field in its calendar range (the
  schema's pattern): RFC 3339 in UTC, the `Z` required and no other offset
  admitted. It means the number of seconds from the document's **time origin**
  to that instant, counted without leap seconds, as POSIX time counts them.
  `23:59:60` is not admitted.

The **time origin** is the instant at which the independent variable is `0`.
It is, first match wins:

1. `domain.temporal.reference_time`, when the document carries the key;
2. otherwise `domain.temporal.start`, when it carries that key;
3. otherwise the POSIX epoch, `1970-01-01T00:00:00Z`.

A key that is present selects its field whatever its value: a `reference_time`
that cannot be read is an error (below), never a reason to fall back to
`start`. A `null` value is present, and is not a date-time.

When the document's `domain.temporal` carries a non-empty `reference_time` or
`start`, this is the clock the data loaders run on (§8.3): a loader refresh at
simulation time `t` reads data for the instant origin + `t` seconds. A
timestamp in `time_span` then lands on the same clock as the data the document
reads, and a document whose `domain.temporal.start` equals its
`time_span.start` timestamp begins at `t = 0`. Without such an anchor the two
clocks are not shared: a timestamp bound counts from the POSIX epoch, while a
loader anchors `t = 0` by its own rules (§8.3), which may be its own
`temporal.start` or run window. A document that pairs timestamp bounds with
data loaders SHOULD therefore declare `domain.temporal.reference_time` or
`domain.temporal.start`. (An empty-string `reference_time` is not a date-time:
the load-time check below refuses it when a bound is a timestamp; the loaders
skip it.) The origin fields are RFC 3339
date-times, read as `YYYY-MM-DD`, `T` or `t`, `hh:mm:ss`, an optional
fraction, then `Z`, `z` or a `±hh:mm` offset (hours `00`–`23`, minutes
`00`–`59`), and nothing after it — in particular no trailing newline, which a
regular expression ending in `$` admits in PCRE and Python but not in RE2 or
JavaScript; a binding reads one only when a bound is a timestamp. As for a
bound, the seconds field is `00`–`59`: a leap second `:60`, which RFC 3339
admits, has no POSIX count and makes the field unreadable.

A document MAY mix the two forms, `{"start": 0, "end": "2019-07-03T00:00:00Z"}`;
both convert to seconds on the same clock.

**Conversion is exact arithmetic on the fields.** A binding MUST NOT route a
timestamp through a host date library whose range, leap-second or time-zone
handling it does not control. Write a date-time's **whole part** *W* for the
integer count of seconds from the POSIX epoch to it, by the proleptic Gregorian
calendar, its offset subtracted, and its **fraction** *f* for the correctly
rounded binary64 value of `0.` followed by the digits after the decimal point
(`0` when there are none; enough nines round it to `1`, and that is the
value). For a timestamp (*W*, *f*) and an origin (*W₀*, *f₀*) the value is
`(W − W₀) + (f − f₀)`: `W − W₀` in integers, converted to binary64, then added
to `f − f₀` taken in binary64. A number bound is its value. Every binding
reaches the same binary64 value.

**Load-time checks.** After the `solver_time_span_version_too_old` gate,
before schema validation, and on the root document alone (see Mounting below),
a binding converts both bounds and refuses the document with
`solver_time_span_invalid`, naming `/solver/time_span`, when:

- `end` is not after `start` (an empty or reversed interval);
- a number bound is not finite in binary64 (a literal such as `1e400`, or an
  integer of hundreds of digits). A binding whose JSON reader refuses such a
  literal while parsing (Julia, Rust) refuses the document there instead; no
  binding loads it;
- a timestamp matches the pattern but names no calendar day (`2019-02-30`,
  `2019-04-31`, or `02-29` outside a leap year); or
- a bound is a timestamp and the origin field that applies is not an RFC 3339
  date-time in the form above, or names no calendar day. The message then
  names that field's pointer as well (`/domain/temporal/reference_time` or
  `/domain/temporal/start`).

The check runs only when both bounds have a schema-valid form (a number, or a
string matching the pattern). Anything else is the schema's to report, and
the load-time check skips it rather than reporting the same fault twice.

**Advisory.** Like every `solver` field, a binding MAY ignore `time_span`. A
binding that honours it MUST let an explicit interval at the call site
override it, with the resolution order of §2.2.2:

1. An explicit interval at the call site — it always wins, both bounds.
2. Otherwise, the document's `solver.time_span`, converted to seconds.
3. Otherwise, no interval.

The most specific source that gives an interval gives all of it: a caller who
names only an end does not inherit the document's start. Level 3 is "no
interval", not a default one; an entry point that needs an interval and finds
none raises as it does today.

**The accessor.** Every binding exposes the chain as `resolve_time_span`
(`resolveTimeSpan` in TypeScript, `ResolveTimeSpan` in Go): given the document
and an optional call-site interval, it returns the call-site interval when one
is given, else the document's interval as a pair of binary64 seconds, else no
interval (`nothing` / `None` / `null` / a nil). The typed document keeps what
was authored; `emit` writes the authored bounds back unchanged, and a
converted value is never written into the document.

**Current bindings.** All five parse, validate, gate, round-trip and convert
`time_span` and expose the accessor. None reads it in its own integration
entry points, whose interval argument is required (`esm_problem(input, tspan)`
and its peers, API_SPEC §4); a caller that wants the document's interval asks
the accessor for it.

**Mounting.** `time_span` describes one run of one assembly. Like the rest of
a referenced document's `solver` block (§2.2.6, Mounting), it does not cross a
mount edge (§4.7): only the root document's `time_span` survives, and the
interval belongs to the run, not to a component. The load-time checks on it
are checks on the root alone; a mounted document's `time_span` is not refused
for its order, its calendar or for appearing below esm 1.3.0. The schema still
applies to it. The time origin is likewise the root's: a document has one
`domain` (§11).

**Coexistence.** A consumer that also reads a run configuration (`external`,
§2.2.6) SHOULD treat an interval there as more specific than this field, in
the order §2.2.6 recommends: call-site argument, then the run configuration,
then `time_span`, then none.

---

## 3. Metadata

```json
{
  "metadata": {
    "name": "FullChemistry_NorthAmerica",
    "description": "Coupled gas-phase chemistry with advection and meteorology over North America",
    "authors": ["Chris Tessum"],
    "license": "MIT",
    "created": "2026-02-11T00:00:00Z",
    "modified": "2026-02-11T00:00:00Z",
    "tags": ["atmospheric-chemistry", "advection", "north-america"],
    "references": [
      {
        "doi": "10.5194/acp-8-6365-2008",
        "citation": "Cameron-Smith et al., 2008. A new reduced mechanism for gas-phase chemistry.",
        "url": "https://doi.org/10.5194/acp-8-6365-2008"
      }
    ]
  }
}
```

**Extension point — `x_esd`.** The `metadata` object is closed (`additionalProperties: false` in the schema) with one reserved escape hatch: the optional `x_esd` property, a free-form JSON object set aside for **downstream-catalog machine-readable metadata** (e.g. the EarthSciDiscretizations rule-library catalog). The schema validates only that `x_esd` is an object. The core spec **never** interprets its contents: core tooling MUST NOT assign meaning to anything inside it, MUST NOT validate or transform it, and MUST preserve it across `parse → emit` like any other metadata field. Downstream catalogs define — and version — their own conventions within it.

---

## 4. Expression AST

Mathematical expressions are the foundation of the format. They are represented as a JSON tree that is unambiguous and parseable in any language without a math parser.

### 4.1 Grammar

```
Expr := number | string | ExprNode
ExprNode := { "op": string, "args": [Expr, ...], ...optional_fields }
```

- **Numbers** are JSON numbers: `3.14`, `-1`, `1.8e-12`
- **Strings** are variable/parameter references: `"O3"`, `"k1"`
- **Op names and variable names are distinct namespaces.** An operator is named
  only by an ExprNode's `op` field; a bare string is ALWAYS a variable
  reference, even when it spells an op name. `"gamma"` is the variable `gamma`
  and `{"op": "gamma", "args": ["x"]}` is the function, so a model may declare a
  variable `gamma` and write `gamma * gamma(x)`. A checker resolves such a
  string like any other (it is `undefined_variable` when nothing declares it)
  and counts it in every dependency it computes.
- **ExprNodes** are operations

#### 4.1.1 Expressions as text

An `.esm` document always carries the JSON tree above; that tree is the format.
An expression is written as text only as math in a document source format
(§1.2): LaTeX math in Markdown, Typst math in Typst. The math grammars, their
precedence and their printers and parsers are the Lean modules
`Esm.Document.Math.*`, and every binding exposes them for one expression
through `print_math` and `parse_math` (API_SPEC.md §5.1). There is no other
normative text surface for expressions.

### 4.2 Operators

Every `op` string belongs to one of **two tiers**. *Terminology:* the closed set listed here
is the **core operators** (core ops); every other operator is a **defined operator**, given by
the definitions in scope (§9.6.12). The definition block keeps the name `operators`.

- **Evaluable core (closed).** The core operators listed in this section — arithmetic,
  comparisons/booleans, elementary functions, `ifelse`, the calculus form-ops `D`/`ic`, and
  the array/query ops (§4.3) — are implemented directly by every binding's evaluator. This
  set is closed: adding one is a spec change, and each binding pins it as its evaluator's op
  registry.
- **Defined operators (open).** Any other `op` identifier names a **defined operator**
  (§9.6.12): the spatial derivative `partial`, `integral`, `grad`, or a name such as
  `godunov_hamiltonian`. `partial` and `integral` are defined operators, not core ops: their
  call shapes and unit expressions are fixed below, and those hold with no definition in scope,
  but this format gives them no evaluator and ships no definition of them. A call of a defined
  operator is resolved at load to a reference to one of its **definitions** in scope (§9.6); a
  name with no definition in scope is a **placeholder**. A core op's name is never a defined
  operator: a definition that would define one is a load error (`operator_defines_core_op`,
  §9.6.12).
  A call has **no** evaluator of its own; one that reaches evaluation unresolved — a
  placeholder, or a call no definition was eligible for — is rejected. The rest of this
  specification also calls an unresolved call a *rewrite-target*. Loading is permissive — a file MAY load with
  rewrite-target ops still present (e.g. a coupling or scoping example that never simulates)
  — but one that reaches evaluation/compilation without having been lowered is rejected with
  `unlowered_operator` (§9.6.6). The `op` schema `pattern` only
  rejects malformed strings — the open tier is otherwise unconstrained, so a custom op
  carries its scheme parameters in the `attrs` object rather than in dedicated schema
  fields.

**Removed ops (`removed_op`, normative).** A short list of `op` spellings is neither
core nor open: they were removed from the format, and a loader MUST reject a document
carrying one **BY NAME**, with the hard error `removed_op`, at the wire boundary
(§4.2, "The `faq` tag") — ahead of the version gates and schema validation, and on
every document a load touches. Each is a
well-formed identifier, so without the by-name check the open tier would admit it and
the document would fail much later as `unlowered_operator`, or never. The list:

| Removed | At | Replacement |
|---|---|---|
| `arrayop` | 0.8.0 | `faq` |
| `aggregate` | 2.0.0 | `faq` (the same node; the tag is renamed) |
| `fn` (every `datetime.*` and `interp.*` name) | 2.0.0 | the `lib/calendar.esm` and `lib/interp.esm` definitions (§9.7.1) |
| `table_lookup`, and the top-level `function_tables` block | 2.0.0 | the `linear` / `bilinear` definitions of `lib/interp.esm` over the table's data |
| `skolem`, `rank` | 2.0.0 | `pair_key` / `edge_key` keys on a `distinct` `faq`, then `rank_of` / `rank_of_set` (`lib/relational.esm`) |
| `argmin`, `argmax` | 2.0.0 | the `argmin` / `argmax` / `argmin_where` / `argmax_where` definitions (`lib/relational.esm`) |
| `polygon_intersection_area` | 2.0.0 | `overlap_area_planar` / `overlap_area_spherical` (`lib/geometry.esm`, §8.6.1) |
| `intersect_polygon` | 2.0.0 | none |

The `function_tables` block is a field, not an op, and is rejected with the same code.
The diagnostic names the op or field and the path of the first node carrying it, and
for a 2.0.0 removal it names the 2.0.0 codemod (`MIGRATION.md`), which rewrites a 1.x
document into the replacement column. A loader carries no rewrite of its own: it never
loads a removed op by translating it.

**1.x documents (normative).** A binding implementing 2.0.0 MUST load a document
declaring `esm` 1.0.0 through 1.3.0 that uses no removed op or field, both on its own
and as a mounted (§4.7) or imported (§9.7.2, §10.10) document of a 2.0.0 root; it
MUST NOT refuse a document because its major version is 1. A removed op or field
anywhere in such a document is `removed_op`, as in a 2.0.0 one. The version gates
of the 1.x releases stay live — `faq_version_too_old`, `solver_version_too_old`,
`solver_external_version_too_old`, `solver_time_span_version_too_old`,
`const_units_version_too_old` and the rest — and each file is held to its own
declared version (§4.7).

#### Arithmetic

| Op | Arity | Example | Meaning |
|---|---|---|---|
| `+` | n-ary | `{"op": "+", "args": ["a", "b", "c"]}` | a + b + c |
| `-` | n-ary | `{"op": "-", "args": ["a", "b", "c"]}`, `{"op": "-", "args": ["a"]}` | (a − b) − c; one operand: −a |
| `*` | n-ary | `{"op": "*", "args": ["k", "A", "B"]}` | k·A·B |
| `/` | binary | `{"op": "/", "args": ["a", "b"]}` | a / b |
| `^` | binary | `{"op": "^", "args": ["x", 2]}` | x² (a build evaluates a literal exponent that is a multiple of one half between −4 and 4 by the products and square root of esm-libraries-spec §2.5.14, "Power lowering") |
| `pow` | binary | `{"op": "pow", "args": ["x", 2]}` | **Deprecated** (below): the word spelling of `^`, rewritten to `^` on load |
| `neg` | unary | `{"op": "neg", "args": ["a"]}` | **Deprecated** (below): the word spelling of unary `-`, rewritten to `-` on load |

**Order of an n-ary `+`, `-` and `*` (normative).** An n-ary `+`, `-` or `*` is the
left fold of the binary operation over `args`, in the order written:
`{"op": "+", "args": [a₁, a₂, a₃, …, aₙ]}` is `((a₁ + a₂) + a₃) + … + aₙ`, and `*`
likewise; `{"op": "-", "args": [a₁, a₂, a₃, …, aₙ]}` is `((a₁ − a₂) − a₃) − … − aₙ`,
the first operand minus each of the others in turn. A one-operand `+` or `*` is its
operand; a one-operand `-` is negation, not a fold. Floating-point addition and
multiplication are not associative, so the order is part of the value: with
`a = 1e16`, `b = -1e16`, `c = 1`, `+(a, b, c)` is `1` while `+(a, c, b)`, `+(b, c, a)`
and `a + (b + c)` are all `0`; and `-(a, a, c)` is `-1` while `-(a, c, a)` is `0`
(`1e16 − 1` rounds back to `1e16`). Every executing binding — its interpreter and its native
compiled path alike — MUST reach the bits of this fold. It may get there however it
likes (one loop over `args`, a chain of statements that each add the next run of
terms to an accumulator), but it MUST NOT seed the fold with an identity (`0 + a₁`
is `+0.0` when `a₁` is `-0.0`), sum pairwise, in blocks, in parallel or in a sorted
order, or contract a product and a sum into a fused multiply-add the fold does not
perform. Nesting is association: `+(+(a, b), c)` and `+(a, b, c)` are one
computation, as are `-(-(a, b), c)` and `-(a, b, c)`, but `+(a, +(b, c))` and
`-(a, -(b, c))` are others. A producer that writes a long sum
therefore writes it as one flat node in the order it wants, never as a deep nest of
two-operand nodes, which pins nothing more and makes the document as deep as the
sum is long.

The same rule binds every transform whose output is evaluated: loading, flattening,
template expansion, discretization, simplification, common-subexpression sharing and
compilation. Such a transform MUST NOT reorder or regroup the operands of a `+`, `-`
or `*`, and MUST NOT share one computed value between two subexpressions unless they are
the same tree as written. It MAY merge a FIRST operand of the same op into its parent
(`+(+(a, b), c)` → `+(a, b, c)`, and `-(-(a, b), c)` → `-(a, b, c)` when the inner `-`
has two or more operands), which is the same fold, and it MAY replace a leading
run of numeric literals by their fold, computed as the evaluator would. It MUST NOT
combine literals the fold does not combine first: `+(x, 1e16, 1)` is not
`+(x, 1e16)` (at `x = -1e16` the first is `1`, the second `0`). Dropping a literal `0`
from a sum, and replacing a product that has a literal `0` factor by `0`, change no
finite nonzero value, but they do change a zero's sign (`-0.0 + 0` is `+0.0`) and lose a NaN or an
infinity (`Inf · 0` is NaN). The canonical form of
`docs/content/rfcs/discretization.md` §5.4, which sorts and flattens `+` and `*` and
makes those identity folds, is a key for comparing and hashing expressions: a binding
MUST NOT evaluate it in place of the expression it was computed from. Export and
lowering paths that hand the expression to a foreign system (the `mtk` and `sympy`
compilers) and the XLA-class `xla` compiler are bound by the terms but not by their
association, as for a scan (§4.3.1), and are held to the tolerance classes of
CONFORMANCE_SPEC.md §5.38.2 rather than to bit identity. The `jax` compiler is
bound by the terms and by their association: the program it emits performs the
fold's operations in the fold's order. It is not bound to the bits, because a
product and a sum in that program may still be contracted into a fused
multiply-add, so it is held to the same tolerance classes. Fixture:
`tests/conformance/scalar_operator_semantics/fixtures/nary_fold_order.esm`.

**Deprecated ops (`deprecated_op`, normative).** Two core spellings are redundant
and are **deprecated**: `neg`, the word spelling of unary `-`, and `pow`, the word
spelling of `^`. Each means exactly what its replacement means. They are still
loaded, but a loader rewrites them at the wire boundary, on every document a load
touches and in the same pass as the `removed_op` check above:

| Deprecated | Rewritten to |
|---|---|
| `{"op": "neg", "args": [x]}` | `{"op": "-", "args": [x]}` (unary minus) |
| `{"op": "pow", "args": [x, n]}` | `{"op": "^", "args": [x, n]}` |
| `{"op": "broadcast", "fn": "neg", …}` | the same node with `"fn": "-"` |

Only the `op` (or the `broadcast` `fn`) changes; every other field of the node is
kept. A node with the wrong number of operands for its spelling (`neg` with other
than one, `pow` with other than two, a `broadcast` of `neg` with other than one) is
NOT rewritten, so it is refused with the arity error it would always have had. A
document that spelled either one loads with one **warning** per document,
`deprecated_op`, naming every rewritten node as its RFC 6901 JSON pointer followed by
the spelling it had: `<pointer> (neg)`, `<pointer> (pow)` or `<pointer> (broadcast fn
neg)`. It is not an error and changes no value. The rewrite applies on every path that
reads a document, the reference-preserving emit path included. After the rewrite neither
spelling survives in the loaded document, so a binding that emits the document
writes `-` and `^`, and the canonical form (`docs/content/rfcs/discretization.md`
§5.4.7) never contains `neg` or `pow`. A binding's evaluator MAY still accept a
`neg` or `pow` node built in code. Both spellings are scheduled for removal in a
later major version, when they join the `removed_op` list. Fixtures:
`tests/conformance/scalar_operator_semantics/fixtures/pow_alias.esm` and the
`negated` observed of `scalar_operator_semantics.esm` (each evaluates to the value
of its replacement), and the `fn: "neg"` broadcast of
`tests/fixtures/faq/27_broadcast_unary.esm`.

#### Calculus

| Op | Additional fields | Meaning |
|---|---|---|
| `D` | `"wrt": "t"` | The **time derivative** of `args[0]`. `wrt` is absent or `"t"` (an absent `wrt` means `"t"`; see "The derivative axis" below). `D` is **structural** and **strictly unary**: on an equation LHS it is consumed by system assembly; in a right-hand side it denotes the **total time derivative** of `args[0]` and is resolved during flattening from the equations already in the system (see "A right-hand-side structural `D`" below). A right-hand-side `D` that resolution cannot answer is a rewrite-target. The spatial derivative is the defined operator `partial` (below); a `D` whose `wrt` names a spatial axis, as earlier documents wrote one, is read as `partial` ("Reading earlier documents", below). |
| `ic` | — | The **value at `t0`** (the start of the run) of `args[0]`, an unknown: a variable reference, bare or scoped (§11.4), or `D` of one, which is that unknown's tendency at the starting values (§11.4.2). Any other argument — `ic(index(u, i))`, `ic(a + b)` — is malformed and rejected at load with `ic_invalid_argument`; an element of `ic(u)` is written `index(ic(u), i…)`. So is an argument that names a declared parameter, bare or scoped (`ic(k)`, `ic(D(k))`): a parameter has no starting value of its own, and its value is read as `k`. (A document declaring esm below 2.5.0 that sets a parameter with `ic(k) ~ v` is migrated instead, §11.4.4.) *(esm 2.5.0.)* `ic(u)` may appear anywhere in an equation, not only as its whole left-hand side: `ic(u) ~ <initial field>` sets `u`'s starting value, and `ic(x) + ic(y) ~ total` constrains two of them. Every equation that mentions `ic` is an **initialization equation** and holds at `t0` only (§11.4.3). `ic(u)` of an array unknown is the whole array, and `index(ic(u), i…)` reads one element. *(Before 2.5.0, `ic` was allowed only as an equation's whole left-hand side.)* |

Example: `{"op": "D", "args": ["O3"], "wrt": "t"}` represents ∂O₃/∂t.

**The spatial derivative is the operator `partial` (normative).**
`{"op": "partial", "args": [f, b₁, …], "wrt": "x"}` is ∂f/∂x along the coordinate `wrt`,
which is any axis name, never the literal `"t"`. It is a defined operator, not a core op (§9.6.12), with no
evaluator and no definition in this format: a discretization library supplies its definitions
(§9.6.8), and with none in scope it is a placeholder. Its call shape is fixed here: `args[0]`
is the differentiated operand; `args[1..]` are any number of trailing operands (boundary data
for a definition to bind, below, "Arity of `D` and `partial`"); `wrt` names the axis. `D` is only the time
derivative: strictly unary, `wrt` absent or `"t"`. How each source format writes the two is
§1.2, "Operators in the source formats".

**The unit expressions of `partial` and `integral` are fixed here too (normative).** They are part of the call shape, not entries of any `operators` block, so they
hold whether or not a definition is in scope:

| Call | Unit expression (an Expression tree, §9.6.1 `units`) |
|---|---|
| `partial(f, b₁, …; wrt: x)` | `{"op": "/", "args": ["f", "wrt"]}`: the unit of `args[0]` over the unit of the coordinate `wrt` names; trailing operands never enter it |
| `integral(f; var: v, lower: a, upper: b)` | `{"op": "*", "args": ["f", "var"]}`: the unit of `args[0]` times the unit of the coordinate `var` names |

So an unresolved `partial` or `integral` has a determinable unit whenever its operand's and its
axis's units are determinable. Every definition of either MUST agree at each call it resolves:
its own unit expression, if it has one, and its body's unit, when that is determinable, are
compared with the fixed expression, and a disagreement is `definition_unit_mismatch` as an
**error**; a body whose unit is undeterminable gives the same code as a warning (§9.6.12).

*Reading earlier documents (no refusal).* At the wire boundary, in the pass that rewrites
`neg` and `pow` ("Deprecated ops", below), a loader rewrites every `D` whose `wrt` is present
and is neither the literal `"t"` nor the name of the document's own
`domain.independent_variable` (below, "The derivative axis") — in equations, definition bodies
and `match` patterns alike — to
the same node with `op` `partial` (all `args` and `wrt` kept), and the spellings `δ` and `∂` to
`partial`, and warns `deprecated_op`. A `D` whose `wrt` is a definition parameter is decided
per definition instance (§9.6.4 rule 3): where the instance binds it to `"t"` it is the time
derivative, otherwise it reads as `partial` in that instance. Patterns and calls are rewritten
by the same rule, so a document and a library written at different versions still meet.

**The derivative axis (normative).** `wrt` is matched against the literal string `"t"`, and an
absent `wrt` MEANS the literal `"t"`. It is **not** resolved against
`domain.independent_variable`: a document that renames its independent variable does not
thereby retarget every `D` that spells `wrt:"t"`. *(Since 2.4.0.)* One more spelling is the time derivative: a `D`
whose `wrt` names the document's own `domain.independent_variable` (when that is declared and is
not `"t"`) is also the **time derivative**, not a `partial`. A loader reads it at the wire
boundary, in the pass of "Reading earlier documents" above, as the same node with `wrt: "t"`, so
every consumer still reads the axis by the literal rule — classification (§6.3.1), the
dimensional rule (§4.8), display, flattening, and any differential-algebraic analysis a binding
performs — and an emitted document writes `wrt: "t"`. The rename is not deprecated and draws no
warning. The document is the one being read: a mounted or imported document is judged by its own
`domain`, and one that declares none renames nothing.

The rule is a literal one because the two readings are not interchangeable once the name is
freed. §11.3 lets a document rename its independent variable precisely so that `t` becomes an
ordinary declarable name — `tests/valid/independent_variable_renamed.esm` renames it to `s` and
then declares `t` as air temperature, the ordinary ERA5 short name. Resolving `wrt:"t"` against
the independent variable in that document would silently reinterpret ∂x/∂t as a derivative with
respect to `s`; it does not, and `D(x, wrt: "s")` there is the same time derivative as
`D(x, wrt: "t")`. A spatial derivative is a `partial`, whose `wrt` is never `"t"` nor the
independent variable.

**A right-hand-side structural `D` is a total time derivative, resolved by substitution
(normative).** A `D` with `wrt:"t"` (or no `wrt`) appearing in a right-hand side denotes the
**total derivative with respect to `t`** of its operand. It is **resolved during flattening**
(`esm-libraries-spec.md` §4.7.5 step 3a, which fixes where in the flattening order it runs) — the resolved expression replaces
the `D` node in the canonical flattened form — so no evaluator ever meets one, and every
consumer of the flattened system answers alike without knowing the rule. Resolution is defined
by structural recursion, and by nothing else:

| Operand | Resolves to |
|---|---|
| a name carrying a differential equation `D(x)/dt ~ f` (a **state**) | `f`, with any `D` inside `f` resolved in turn |
| a name carrying a defining equation `y ~ g` (an **observed** or algebraic unknown) | the resolution of `g` — the **chain rule**, applied by substituting the definition |
| a name that does not vary with `t` (a **parameter**) | `0` |
| a numeric **literal** | `0` |
| n-ary `+`, unary and n-ary `-`, n-ary `*`, binary `/` | the operands' resolutions combined by the sum, product and quotient rules |
| anything else | **nothing** — see the refusal rule below |

Two consequences are worth stating. Resolution **recurses**: a tendency may itself name another
state's derivative (`D(lai)/dt ~ sla · D(biomass)/dt`), and an observed's definition may name a
further observed. And it is a **rewrite, not a solver**: it substitutes what the equations
already say and never deduces a value from an equation as a whole.

This is what makes the **instantaneous-derivative test shape** (§6.6.2) expressible against a
mechanism: an observed `dO3dt ~ D(Chem.O3, t)` in a wrapping model asserts a species tendency
at `t = 0` against the mass-action ODE §7.4 generates, with no evaluator learning anything
about reactions. The value is not a runtime's to invent: every quantity it needs is already
defined by an equation in the same system.

**A `D` the resolution cannot answer MUST be refused (normative).** Resolution answers nothing
for an operand outside the table above — an operator with no rule there (`^`, an elementary
function, a reduction, a nested `D`), or a name that carries neither equation and is not
time-invariant — and it answers nothing for a **cyclic** chain, which it MUST detect and stop
rather than expand without end (`D(x)/dt ~ k · D(x, t)`; an observed whose definition reaches
its own derivative). In each case the node remains as authored and is a rewrite-target: an
implementation MUST NOT invent a value for it (in particular **not `0`**, which is a wrong
answer rather than a missing one), and the `unlowered_operator` gate (§9.6.3 constraint 6)
rejects it before evaluation exactly as it rejects an undiscretized `partial`. That is the
code an author sees, because the gate runs at build time, ahead of every evaluator; an
evaluator that additionally refuses `D` by name (§9.6.6 `unevaluable_operator`) is a
defence-in-depth backstop for a pipeline bug, not the diagnostic for an under-lowered
document.

The boundary is deliberate. The format defines **no symbolic differentiation**: what the table
gives is substitution of the system's own equations, plus the three algebraic identities needed
to push a derivative through the arithmetic those substitutions produce. Extending it to `^` or
to elementary functions would be a differentiation engine, which this format does not have.
Nothing here changes the LHS: a `D` on an equation's left-hand side is what makes that equation
differential and is never rewritten.

**Arity of `D` and `partial` — trailing auxiliary operands (normative).** `args[0]` is always the
differentiated operand, so every `D` and every `partial` has arity ≥ 1. Beyond that the two
differ:

- **`D`, the structural time derivative (`wrt:"t"`, or `wrt` absent — which means `t`)** is **strictly unary**:
  `args` MUST have exactly one entry. It is evaluable-core and is consumed by system
  assembly, which has no place to put a second operand. A `wrt:"t"` node with more than one
  operand is rejected at load by the schema (`maxItems` on the `D`/`wrt:"t"` clause); a
  binding that also carries a structural arity check reports it as `operator_arity`.
- **`partial`, the spatial derivative (a `wrt` other than `"t"`, i.e. a spatial axis)** MAY carry
  **one or more additional operands** after `args[0]`. The count is **unbounded** — the
  format fixes no upper limit, because how many auxiliary fields a scheme needs is a property
  of the scheme, not of the format (two lateral faces on one axis, four on a corner-coupled
  closure, an extra prescribed flux, …). These trailing operands are **auxiliary data for the
  discretization rule** — canonically the per-face boundary/halo values of a Dirichlet or
  open-inflow closure — and they carry **no evaluator semantics of any kind**, because
  `partial` is never evaluated directly: a discretization rule lowers it to a stencil
  (§9.6.8). Nothing may attribute a mathematical meaning to them: they do not change
  the derivative's value, its dimension, or its lowering eligibility. They exist so that the
  operands a rule consumes are written where the rule can bind them. Concretely, a dimensional
  checker applies the unit expression of `partial` (above, §4.8.3) to `args[0]` alone and **ignores** `args[1..]`
  entirely — it MUST NOT report a trailing operand as an arity defect, and MUST NOT let one
  participate in, or invalidate, the derivative's dimension. Carrying boundary data therefore
  never changes what a file's dimensional check says.

Trailing operands are **ordinary operands for matching purposes**: a rule's `match` binds
`args[1..]` by exactly the rules §9.6.1 states for any `args` position — a parameter name is a
wildcard that binds the matched sub-AST, a non-parameter string is a literal per-variable
selector — and pattern/node `args` must be equal in length, so a rule written for a bare
`partial(f, wrt:x)` does **not** fire on a `partial` carrying trailing operands, and vice versa. That is
the intended behaviour: the closure is part of the rule's identity, and a rule that does not
consume the boundary data must not silently discard it. If no rule matches, the node survives
the fixpoint and the ordinary `unlowered_operator` gate rejects it (§9.6.3, §9.6.8).

**Ordering is positional and rule-defined; the format imposes no normative convention.**
`args[1..]` are matched by position, so their meaning is fixed entirely by the `match` pattern
of the rule that consumes them — the format assigns no per-position role and a binding MUST
NOT infer one (no "args[1] is the low face"). Authors and rule libraries SHOULD, by convention,
list per-face operands in **ascending order along the differentiated axis** (low/west/south
face before high/east/north face), which is what the EarthSciDiscretizations lateral-inflow
rules do; this is a readability convention only and is never enforced.

A **`match` pattern** is subject to exactly the same rule: a pattern
`{"op":"D","args":[...],"wrt":"t"}` is a structural time derivative and must be unary, while a
`partial` pattern (a spatial `wrt`), or a pattern with a parameter-valued `wrt`, may carry
trailing wildcards.

`partial`, `integral`, `grad`, `div`, `laplacian`, `curl` and every other non-core name are
**ordinary defined-operator names** (§9.6.12): none is built in, none has a defined meaning in this
format, and a binding MUST NOT single any of them out. Each is resolved by the definitions in
scope, matched and checked by the same machinery. A call's unit is its definition's unit
expression (§4.8.3); a placeholder's unit is UNDETERMINABLE, so a checker reports it as
`unknown` and skips the enclosing check (§4.8.4), never inventing a coordinate-divided unit.
Axis-naming scalar fields (`wrt`, `dim`, `var`) are resolved **structurally by field, not by op
name** (§4.9.1); system dimensionality and independent variables are derived from variable
shapes over `index_sets` (§11.2). This format ships **no** definitions of any of them — the
discretization library lives in
[EarthSciDiscretizations](https://github.com/EarthSciML/EarthSciDiscretizations). See §9.6.8.

The `integral` op encodes a spatial partial integral for use in partial integro-differential equations (PIDEs).
`args[0]` is the integrand expression; `var` names the spatial dimension variable being integrated over;
`lower` and `upper` are `Expression` values giving the integration bounds.

Two modes:
- **Partial / cumulative**: `"upper": "x"` (the spatial variable itself) — produces a field cumulative up to the current
  grid point, e.g. ∫ₓₘᵢₙˣ u(t, x′) dx′.
- **Whole-domain**: both bounds are constants (e.g. `"lower": 0, "upper": 1`) — produces a spatially uniform value;
  consumed via an auxiliary variable plus boundary extraction.

Reference lowering target: MethodOfLines.jl `Integral(x in DomainSets.ClosedInterval(lower, upper))`.
See https://docs.sciml.ai/MethodOfLines/stable/tutorials/PIDE/ for the auxiliary-variable PIDE idiom.
Discretization of the resulting integral term is handled by EarthSciDiscretizations (tracked in esd-yfj).

**`integral` carries no in-repo lowering — a file using it loads but cannot simulate.**
Like every open-tier op, `integral` has no evaluator, and this format ships **no** rewrite
rule that eliminates it. A document containing one round-trips, pretty-prints, and passes
validation, and then fails at evaluation/compilation with `unlowered_operator` (§9.6.6) unless
the author supplies a rewrite rule or imports one from EarthSciDiscretizations. This is the
op's designed status, not a defect, and it is pinned by a conformance fixture
(`tests/conformance/expression_templates/unlowered_integral/`) so it is asserted rather than
discovered at run time. Two consequences follow from the open tier and are worth stating explicitly:
`integral` has **no dimensional rule**, so a checker reports its dimension as `unknown` and
skips the enclosing check (§4.8.3, §4.8.4) — dimensional analysis does not propagate through
one; and its bounds carry **no measure**, because the format has none (§6.6.5 convention 2).

**Do not reach for `integral` to write a discrete cumulative sum.** If what you want is a
prefix reduction over an index set — a running total, a cumulative distribution, a
column-integrated burden on a discretized axis — that is an ordinary `faq` with a
monotone `filter`, it is in the evaluable core, and every executing binding runs it today.
See §4.3.1 "Cumulative (prefix) reductions", which also gives the measure-weighted Riemann-sum
form that is the discrete counterpart of ∫ₓₘᵢₙˣ u dx′.

#### Elementary Functions

`exp`, `log`, `log10`, `sqrt`, `abs`, `sign`, `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `sinh`, `cosh`, `tanh`, `asinh`, `acosh`, `atanh`, `gamma`, `loggamma`, `erf`, `erfc`, `min`, `max`, `floor`, `ceil`

All take their standard mathematical arguments in `args`. Most are unary (one
scalar argument) except `atan2` (binary) and `min`/`max`, which are **n-ary
with arity ≥ 2** and return the element-wise extremum across all arguments
(left-fold of the binary operator). Conforming bindings MUST reject `min`/`max`
nodes with fewer than two arguments. **NaN propagates:** if any argument is NaN
the result is NaN, whatever its position — the IEEE 754-2019 `maximum` /
`minimum` operations, not 2008's `maxNum` / `minNum`, which return the other
operand. A language's native min/max that drops NaN (Rust's `f64::max`, C's
`fmax`, Python's built-in `max` in one argument order) MUST NOT be used as is.
The same holds for the `max`/`min` ⊕ of a `faq` reduction (§4.3, CONFORMANCE
§5.6): one NaN term makes the reduction NaN. `min`/`max` are the canonical, AST-level
encoding of clamp / clip / limiter primitives — `clamp(x, lo, hi)` is
`{"op": "min", "args": [hi, {"op": "max", "args": [lo, "x"]}]}`.

**Accuracy (normative).** In binary64, `+ - * /` and `sqrt` are correctly
rounded, as IEEE 754 requires, and `abs`, `sign`, `floor`, `ceil`, `min` and
`max` are exact. Every other function in the list above MUST be within one
ulp of the correctly rounded result: where the result is finite and the
function is defined at its operands, a binding MUST return the correctly
rounded result or one of the binary64 values one step (one ulp) above or below
it. Two conforming bindings' results for these functions can therefore differ
by up to two ulps, the sum of their bounds.

`^` MUST be within 10 ulps of the correctly rounded result, a looser bound
that admits exponents spelled as products, reciprocals and square roots
(for example `x^-2` as `(1/x)*(1/x)`). Between two implementations of `^`, as
for the other functions, the allowed difference is the sum of their own
bounds, measured in binary64 steps.
The Rust XLA CPU backend is exempt from the `^` accuracy bound for subnormal
operands or correctly rounded subnormal results, since that backend can
flush subnormals to zero (CONFORMANCE_SPEC.md §5.5.8).

The `jax` compiler (API_SPEC.md §5.8) is exempt from the one-ulp bound, since
JAX evaluates these functions with approximations of its own. On a CPU, where the
operands and the result are finite and normal, its results are
instead within these distances of the true value, in ulps of the precision the
function is evaluated in:

| Function | Bound in binary64 | Bound in binary32 |
|---|---|---|
| `sqrt` | correctly rounded | correctly rounded |
| `atan`, `acosh` | 8 ulps | 8 ulps |
| `^` | 10 ulps, the bound above | 4 ulps |
| `tanh`, `erfc` | 16 ulps | 16 ulps |
| `erf` | 4 ulps | 16 ulps |
| every other function in the list above | 4 ulps | 4 ulps |

`log10` is exact at the whole powers of ten that the precision holds exactly
(`10^0` to `10^22` in binary64, to `10^10` in binary32), so that
`floor(log10(x))` counts digits correctly there. The
compiler may contract a product and a sum into a fused multiply-add, which
rounds once where the two operations round twice. A quotient whose exact value
is a number of the precision comes out as that number. No bound is stated yet for
another device.

On a CPU it may treat a subnormal operand of any operation as a zero of the same
sign, and may return a zero for a subnormal result, in either precision; binary32
is subnormal below 2⁻¹²⁶, about `1.2e-38`. A subnormal value is computed with,
compared and converted to the other precision as zero. An operation that only
moves a value (a read, a negation, the taken branch of an `ifelse`) keeps it. A
comparison compiled together with the conversion of its operand may see the
value from before the conversion: for a binary64 `x` that is subnormal in
binary32, `x` rounded to binary32 may compare greater than 0 and equal to 0 in
two comparisons of one program.

A cross-binding comparison of these results allows exactly these differences
(CONFORMANCE_SPEC.md §5.5.8, §5.7.7). Under `"Float32"` the same rules hold in
binary32 (CONFORMANCE_SPEC.md §5.18.1), with the bounds of the table for `jax`. Poles, overflow and out-of-domain
operands are outside this rule; their values are fixed by the next paragraph.

**Poles, overflow and the domain (normative).** At a pole, on overflow and
outside its real domain, `/`, `exp`, `log`, `log10`, `sqrt`, `sin`, `cos`,
`tan` and `^` MUST return the IEEE 754 value, as C99 Annex F gives it, and MUST
NOT raise an error: `1/0` is `+∞` and `0/0` NaN, `log(0)` is `−∞` and `log(−1)`
NaN, `sqrt(−1)` is NaN and `sqrt(−0)` is `−0`, `sin(∞)` is NaN, `exp(1000)` is
`+∞`. For `^` that includes `0^−1 = +∞`, `(−0)^−1 = −∞`, `(−0)^3 = −0`,
`(−1)^0.5 = NaN`, `(−∞)^0.5 = +∞`, `(−1)^±∞ = 1`, `1^y = 1` and `x^±0 = 1` for
every `y` and `x`, NaN included. A binding MAY offer a non-default switch that
trades these values for speed (the Julia binding's `ieee_math = false`); a
build with it is not conformant where the values differ.
The Julia ModelingToolkit runner (`compiler = :mtk`) is exempt from this
special-value requirement. Its symbolic lowering uses Julia's native
operators, so it may raise a domain error for an expression such as
`sqrt(-1)`.
The Rust XLA CPU backend may also treat subnormal `^` operands as signed zeros
when applying these special-value rules (CONFORMANCE_SPEC.md §5.5.8), and the
`jax` compiler on a CPU may do so for the operands of every operation.
The power-lowering pass may return NaN for a base of `−∞` and a literal
exponent of the form `n + 1/2` with integer `n`, as specified in
esm-libraries-spec §2.5.14.

**`sign` (normative).** `sign(x)` is `-1` for `x < 0` and `+1` for `x > 0`.
`sign` MUST return a zero or NaN argument unchanged, so `sign(-0.0)` is `-0.0`,
`sign(+0.0)` is `+0.0` and `sign(NaN)` is NaN.

The hyperbolic family `sinh`, `cosh`, `tanh` and their inverses `asinh`,
`acosh`, `atanh` are unary, elementwise transcendentals evaluated exactly like
the trigonometric family — no new control primitive. They map to each binding's
standard-library hyperbolic functions (`sinh`/`asinh`/… ≡ Julia `Base`, NumPy
`np.sinh`/`np.arcsinh`/…, Rust `f64`, Go `math`, JS `Math`). Their real-valued
domains follow the usual conventions: `acosh` requires `x ≥ 1` and `atanh`
requires `|x| < 1` (paralleling the `[-1, 1]` domain of `asin`/`acos`). As with
the trigonometric inverses, behavior on out-of-domain inputs is binding-defined
(most bindings propagate their native `NaN`; some raise) and is not constrained
by this spec.

`gamma` is Γ(x), the gamma function, and `loggamma` is ln|Γ(x)|, its
natural-log-of-absolute-value. Both are unary, elementwise, and map to each
binding's standard-library gamma / log-gamma (`SpecialFunctions.gamma` /
`loggamma` in Julia, `math.gamma` / `math.lgamma` on scalars and
`scipy.special.gamma` / `gammaln` on arrays in Python, `libm::tgamma` / `lgamma` in Rust, `math.Gamma` /
`math.Lgamma` in Go, and the `@stdlib/math-base-special-{gamma,gammaln}`
packages in TypeScript). They are NOT the `gamma` / `loggamma` "reduction"
spellings some model codes use for a sum over an axis — this format's
reductions are the `faq` nodes of §4.3.1 — and they are never vector-valued.
`loggamma` is the numerically safe spelling of a ratio of gammas:
Γ(x + a) / Γ(x) = exp(loggamma(x + a) − loggamma(x)) in exact arithmetic, and
in floating point the left-hand side overflows or underflows where the
right-hand side is well-behaved (the CAM MG2 microphysics evaluates its
gamma-ratio term exactly this way). The real-valued domains follow the library
convention: both are defined for `x > 0`, and `loggamma`'s absolute value
extends it to every real `x` that is not a pole. At a non-positive integer
(`0`, `-1`, `-2`, …) both functions have a pole: Γ diverges, so the result is
binding-defined (most bindings propagate their native `±Inf` or `NaN`; some
raise), exactly like the out-of-domain behavior of `acosh`/`atanh`. At other
`x < 0` the library value is used where the binding's library provides one —
Γ(x) is finite and sign-alternating there, and `loggamma(x) = ln|Γ(x)|` is
finite — but a binding whose library refuses negative arguments may return
`NaN` or raise (Julia's `SpecialFunctions.loggamma` throws a `DomainError`
where Γ(x) < 0, as its own documentation says), and a conforming document
SHOULD keep gamma arguments positive.

`erf` is the error function, erf(x) = (2/√π)∫₀ˣ e^(−t²) dt, and `erfc` is the
complementary error function, erfc(x) = 1 − erf(x) = (2/√π)∫ₓ^∞ e^(−t²) dt.
Both are unary, elementwise, odd/even-complementary (erf(−x) = −erf(x),
erfc(−x) = 2 − erfc(x)), and defined for EVERY real argument — unlike `gamma`
they have no poles and no binding-defined x ≤ 0 behavior; a conforming
document may use them on any real. The result is in (−1, 1) for `erf` and in
(0, 2) for `erfc`, approached monotonically: erf(x) → ±1 and erfc(x) → 0 as
|x| → ∞. `erfc` is the numerically safe spelling of the tail: the identity
erf(x) = 1 − erfc(x) loses the tail entirely to rounding once erfc(x) is below
half an ulp of 1 (erfc(6) ≈ 2.2e−17, erfc(10) ≈ 2.1e−45), while `erfc` itself
stays accurate until it underflows (erfc(27) ≈ 5e−318, the last representable
value). Both map to each binding's standard-library error functions
(`SpecialFunctions.erf` / `erfc` in Julia, `math.erf` / `math.erfc` on
scalars and `scipy.special.erf` / `erfc` on arrays in Python, `libm::erf` /
`erfc` in Rust, `math.Erf` / `math.Erfc` in Go, and the
`@stdlib/math-base-special-erf` / `erfc` packages in TypeScript).

**Version gate.** `gamma`, `loggamma`, `erf` and `erfc` arrive at esm 2.6.0. A
document declaring `esm` below `2.6.0` in which any expression node's `op` is
one of the four is rejected at load with `special_function_version_too_old`,
naming the first such node's pointer (pre-order). Like `faq_version_too_old`,
the gate reads each file's OWN declared version (§4.7) and applies to every
document a load reads — the root, a mounted file, an operator library, a
coupling library — and the four ops carry a save-time version floor of 2.6.0
(§4.7 "Save-time version floors"). A document written before 2.6.0 that
defines its own operator named `gamma`, `loggamma`, `erf` or `erfc` does not
keep its old meaning: the definition is refused with `operator_defines_core_op`
(§9.6.12 "Core names are reserved"), whatever version the document declares.

| Code | Trigger |
|---|---|
| `special_function_version_too_old` | File declares `esm` < 2.6.0 but an expression node's `op` is `gamma`, `loggamma`, `erf` or `erfc` (§4.2). |

#### Conditionals

| Op | Args | Meaning |
|---|---|---|
| `ifelse` | `[condition, then_expr, else_expr]` | Ternary conditional |
| `>`, `<`, `>=`, `<=`, `==`, `!=` | `[lhs, rhs]` | Comparison (returns boolean) |
| `and`, `or`, `not` | `[a, b]` or `[a]` | Logical operators |

#### Event-specific

| Op | Args | Meaning |
|---|---|---|
| `Pre` | `[var]` | Value of variable immediately before an event fires (see Section 5) |

#### Enum Resolution

| Op | Required extra fields | Meaning |
|---|---|---|
| `enum` | — | Resolve a file-local symbolic name to its declared integer (any integer: negative, zero or positive). `args` is `[enum_name, symbol]`, both string literals; lowering happens at load time. See Section 4.5 and the `enums` top-level block (Section 9.3). |

#### Inline Constants

| Op | Required extra fields | Meaning |
|---|---|---|
| `const` | `value`, optional `units` | Inline literal value embedded in the expression tree. `value` is any JSON value (number, integer, or nested array of numbers/integers); `args` MUST be empty `[]`. The optional `units` (esm 1.2.0) declares the unit `value` is in, which gives the constant a dimension and exact scale in dimensional analysis (§4.8.5). Used to carry small inline tables that participate in `index` lookups, the `lib/interp.esm` interpolation definitions (§9.7.1), and other AST positions where a JSON array is needed but a bare scalar number won't do. Large arrays belong in a `data_sources` entry. |

#### Array / Tensor

| Op | Required extra fields | Meaning |
|---|---|---|
| `faq` | `output_idx`, `expr` | Functional Aggregate Query node: a semiring reduction of a product of factors over named index sets. Specializes to Einstein-notation tensor contraction with implicit reductions over non-output indices; its full surface (`semiring`, `from`/`of` ranges, `join`, `distinct`, `key`, `filter`) is specified in RFC semiring-faq-unified-ir. Its `expr` is also the one place a causal SELF-REFERENCE is admitted — the format's only spelling for a recurrence over an index axis (§4.3.1.1). See Section 4.3.1. |
| `makearray` | `regions`, `values` | Block assembly of an array from overlapping sub-region assignments. Later regions overwrite earlier ones. See Section 4.3.2. |
| `index` | — | Element or sub-array access. `args[0]` is the array; `args[1..]` are the index expressions. See Section 4.3.3. |
| `broadcast` | `fn` | Element-wise application of scalar operator `fn` to one or more broadcast-compatible operands; means what `{op: fn, args}` means, applied element-wise (so a ONE-operand `broadcast` applies `fn` unarily). `fn` MUST name a scalar operator, applied at an arity that operator admits, else `invalid_broadcast_fn`. See Section 4.3.4. |
| `reshape` | `shape` | Reshape `args[0]` to the given target shape. See Section 4.3.5. |
| `transpose` | — (optional `perm`) | Axis permutation of `args[0]`. See Section 4.3.5. |
| `concat` | `axis` | Concatenate the operand arrays along the given axis. See Section 4.3.5. |

##### The `faq` tag

`faq` — Functional Aggregate Query — is the canonical tag from esm **1.1.0**.
The node is named for what it is rather than for one of its specializations:
it reduces over a semiring, but it also joins (`join`), filters (`filter`),
and under `bool_and_or` with `distinct` produces an INDEX SET rather than an
array, reducing nothing at all.

Its two earlier spellings are **NOT accepted**. `arrayop` (before 0.8.0) was
removed at 0.8.0, and `aggregate` (before 1.1.0, then a deprecated alias) was
removed at 2.0.0. Both are rejected **BY NAME**, with the hard error
`removed_op` (§4.2, "Removed ops"); the 2.0.0 codemod renames `aggregate` to
`faq`. A document that spells the node `faq` declares `esm: 1.1.0` or later,
the same rule the top-level `solver` block follows (§2.2.4), enforced with the
hard error `faq_version_too_old`.

The by-name rejection happens at ONE wire boundary per binding, applied to
EVERY document a load touches — the root, a `{ref}`-loaded child, a definition
library, a coupling library. Doing it per call site is what let `arrayop`
survive its own 0.8.0 removal.

In document math (§1.2) the big operator is chosen from `semiring` /
`reduce`, not from the node's name.

See `docs/content/rfcs/faq-node-rename.md`.

#### Boolean literals and value invention (FAQ companions)

These accompany `faq` in Functional Aggregate Query expressions (RFC semiring-faq-unified-ir §5). Value invention — minting the members of a data-derived index set — is a `faq` with `distinct: true` and a scalar integer `key` (§4.3.1), run at build/setup time; keys, ranks, arg-witnesses and polygon overlap areas are standard-library definitions over the core ops (below, and §8.6.1).

**Constant factors for value invention (normative).** Because value invention runs at build time, every column a `distinct` producer's `key` or `join.on` clause reads MUST be build-time data. A **constant factor** is any of: an array supplied to the build (a loader- or caller-provided factor), a shaped parameter carrying inline data (§6.3), or an **unknown whose defining equation's right-hand side is an array `const` node** (`x ~ const([…])`). The last is build-time data exactly as the first two are, so a binding MUST accept it as a key column. A column that is none of these (a shaped parameter with no data, or anything reading a state) cannot be materialized. A `kind: "derived"` index set whose producer reads one is refused with `derived_index_set_unmaterialized` (§9.6.6) no later than the build of any expression that ranges over it; a binding MAY refuse it as soon as the producer fails, even if nothing ranges over the set. A state-reading producer is refused with `relational_node_in_continuous` instead, by structural validation at load or at build.

| Op | Fields | Meaning |
|---|---|---|
| `true` | — (`args: []`) | Nullary boolean-literal constant — e.g. an always-true join / `filter` predicate. |
| `false` | — (`args: []`) | Nullary boolean-literal constant, the counterpart of `true`. In a numeric position the literals are `1` and `0`, the encoding every comparison produces. |

**Arg-witnesses: `argmin` / `argmax` definitions.** `lib/relational.esm` is an operator-library file (§9.7.1) whose match-less definitions `argmin(f, n)` and `argmax(f, n)` take the candidate value `f`, written over the definition's loop symbol (`k_argmin_1`, `k_argmax_1`), and the candidate count `n` as a `ranges` bound (§9.6.1). Each body is two `faq` reductions, `m = min_k f(k)` (`max` for `argmax`) and then `min_k ifelse(f(k) == m or (f(k) != f(k) and m != m), k, n + 1)`, so the result is the smallest index attaining the extremum (RFC semiring-faq-unified-ir §5.7 rule 6). Because a NaN term makes a `min`/`max` reduction NaN (§4.2, Elementary Functions), a NaN candidate wins at its first occurrence. The definitions return `+Inf` for `n = 0`. They are ordinary `faq` reductions, so an arg-witness over state-dependent candidates is allowed in a continuous equation; only a `distinct` producer or a value-invention `join` is held to build-time data (below). `argmin_where(f, p, n)` / `argmax_where(f, p, n)` restrict the candidates to those passing the predicate `p` (the `filter` of both reductions) and return `n + 1` when none passes, which is the form of an arg-witness gated by a `join`.

**Keys and ranks.** A composite key is a scalar integer: `pair_key(a, b, lo_a, lo_b, n_a, n_b) = (a − lo_a)·n_b + (b − lo_b)` for `a ∈ [lo_a, lo_a + n_a)` and `b ∈ [lo_b, lo_b + n_b)`, NaN otherwise (or for a non-integral component), exact while `n_a·n_b ≤ 2^53`; it keeps equality and the lexicographic order of the pairs, so a `distinct` over these keys yields the pairs in lexicographic order. `edge_key(u, v, lo, n)` is `pair_key` of `(min(u, v), max(u, v))`, the undirected key. A key read only as a `join.on` column is written instead as one integer column per component, with one `on` pair per component. `rank_of(x, members, n) = 1 + Σ_k ifelse(members[k] ≥ x, 0, 1)` is the 1-based rank of a key among `n` ascending members, `rank_of_set(x, members, S)` the same over the index set `S` (`{"from": S}`, §9.6.1) — a derived set's `member_factor` array, whose size is known only after value invention — and the rank of a set's own member is its loop index. A value-invention layer accepts a `distinct` `key` that is any integer-valued expression and a `join.on` column that is a plain observed over constant factors; a NaN in either is `value_invention_key_out_of_range` (§9.6.6). A derived set's range is not itself a `join.on` key: a key that names it directly — its loop symbol, or the set's name — is refused with `join_key_kind` (CONFORMANCE_SPEC §5.5.8). The member comparison is written with the set's `member_factor` column as the key, which compares its stored values, or as a `filter`, `index(member_factor, d) == j`.

### 4.3 Array / Tensor Semantics

Earth-system models frequently need to serialize operations on arrays and tensors — discretized PDEs, matrix multiplies, stencils, index contractions, block assemblies. The array ops listed in Section 4.2 cover these cases. Their data model mirrors [`SymbolicUtils.jl`](https://github.com/JuliaSymbolics/SymbolicUtils.jl)'s `ArrayOp` and `ArrayMaker` (see `src/types.jl`, `src/arrayop.jl`, `src/arraymaker.jl`).

**Implicit dimensions.** Array ops use an *implicit* dimension model: there is no per-variable `dimensions` field on schema variables. Index symbols are local to the enclosing `faq` node, and lengths are resolved at runtime from the declared `index_sets` and the shapes of the operand arrays. A given string can be a variable reference in most contexts but serves as an index symbol inside `faq.output_idx`, `faq.expr`, and `faq.ranges` keys. Callers must not rely on cross-node scoping of index symbols. **Shadowing (normative).** A name a node binds as a loop symbol — an `output_idx` entry, a `ranges` key, or an `integral`'s `var` — denotes that loop index everywhere inside the node's children (`expr`, `filter`, `key`, range bounds, an integrand and any nested node), whatever the node's `op` (`faq`, `integral`, …), even when the component holding the expression declares a variable, parameter or species of the same name: the binder shadows the declaration there. A nested node that rebinds the name shadows it again, and outside the binding node the name keeps its ordinary meaning. Only a bare name is shadowed: a dotted reference such as `j.x` is never a loop index, so its first segment still resolves against the component's declarations (a subsystem `j`) inside a node that binds `j`. So in a model declaring a parameter `j`, the `j` in `faq(output_idx: ["j"], expr: index(u, j))` is the loop index and the `j` in a sibling term `-j * y` is the parameter. A `faq` that is the left-hand side of an equation (`faq{j}(index(y, j)) ~ rhs`, or `faq{j}(D(index(y, j))) ~ rhs`) binds its `output_idx` symbols over the whole equation: a bare `j` in `rhs` is that loop index too, wherever a number may stand, and the binder MUST shadow a declaration of the same name there as it does inside a node. `rhs` therefore means `faq{j}(rhs)` over the ranges the left-hand side gives. Such a symbol has the meaning it has inside a `faq` body, so an array read by its bare name beside it is `faq_bare_array_operand` (§4.3.1). Every transform that resolves names against a component's declarations MUST honor this, flattening's dot-namespacing (esm-libraries-spec §4.7.5 step 2) in particular: it prefixes the parameter reference and leaves the bound occurrence as written. (`tests/scoping/index_symbol_shadows_variable.esm`, pinned by the flatten conformance corpus.)

#### 4.3.1 `faq`

A `faq` node represents a generalized Einstein-notation expression — the `sum_product` specialization of the Functional Aggregate Query (RFC semiring-faq-unified-ir).

Fields:
- `output_idx`: array. Each entry is either a string (a symbolic index variable) or the integer literal `1` (a singleton dimension that can be inserted for reshape/broadcast, mirroring `@arrayop (i, 1, j, 1) ...`). The symbols within one `output_idx` MUST be distinct: a symbol names one loop, so a repeated one would give two axes one index. A repeated symbol is refused with `repeated_output_index` (§9.6.6). The integer literal `1` may repeat, and different `faq` nodes may use the same symbol. Where a `faq` is the whole right-hand side of a definition, a `D(u)` equation or an `ic(u)` equation, a `1` stands on the axis of the declared shape at its position, and the values repeat along that axis.
- `expr`: a sub-expression. This is the scalar body evaluated at each index point. It may reference any index symbol appearing in `output_idx` plus additional "contracted" index symbols that are reduced away. An array in it is read at the cell, or refused when `output_idx` is empty ("Arrays inside a `faq`" below).
- `reduce`: optional string, one of `"+"`, `"*"`, `"max"`, `"min"`. Default `"+"`. Applied to index symbols that appear in `expr` but not in `output_idx`.
- `ranges`: optional object mapping an index symbol name to either a 2-element array `[start, stop]` (unit step) or a 3-element array `[start, step, stop]`. Every symbol a `faq` loops over needs an entry; nothing is inferred from the shapes of the operands. Each symbol of `output_idx` MUST have one, or the document is refused with `output_index_without_range` (§9.6.6). The exception is a node with a `key` or with `distinct`, whose output axis is over the values it finds. The symbol of a 3-element range takes `start`, `start + step`, `start + 2·step`, … for as long as the value has not passed `stop`, so a `stop` the steps do not land on is not taken: `[1, 2, 6]` is 1, 3, 5. A negative `step` descends, and a `stop` already passed at `start` leaves the range empty. The `step` of a range MUST NOT be 0. An output axis over a range has one element per value, numbered `1..n` in that order, while the body reads the value; a `join.on` key that names the symbol compares values.
- `args`: the input array operands that `expr` references. These are included so that a serializer can attach the operand list without walking `expr`; at runtime they must match the arrays referenced in `expr`.

**Semantics.** Let `O = output_idx` and let `C` be the set of index symbols that occur in `expr` but not in `O`. Then

```
result[O] = reduce over C of expr
```

evaluated with each index taking every value in its range. A `+` reduction is a fold seeded from `+0.0`: `0 + t_1 + t_2 + …` in the term order this section fixes, so a non-empty `+` reduction whose terms are all `-0.0` is `+0.0`; the seed changes no other `+` result.

**Ragged ranges (normative).** A `ranges` entry MAY instead reference a declared index set, `{"from": <name>}` or `{"from": <name>, "of": [<parent symbols>]}` (RFC semiring-faq-unified-ir §5.2). When the named set is `kind: "ragged"`, its `offsets` factor gives the per-parent LENGTH `offsets[i]` — not a cumulative offset — and its `values` factor is a PADDED `[parent, max length]` array whose row `i` holds parent `i`'s members in positions `1..offsets[i]`; entries past `offsets[i]` are padding and are never read. The range symbol `k` of `{"from": <ragged set>, "of": ["i"]}` binds the **position** `k ∈ 1..offsets[i]`, never a member. A body that needs the member gathers it explicitly — `index(values, i, k)`, e.g. `index(dvEdge, index(edgesOnCell, i, k))` for MPAS. A `faq` whose range iterates a ragged set but whose body (`expr` and `filter`) never reads that set's `values` array MUST be rejected by `validate()` with `ragged_values_not_gathered` (§9.6.6): such a body reads positions where members were meant, which yields a plausible wrong number rather than a failure. The body can read the factor by its local name, its full qualified path, or a direct observed alias in the enclosing component. A bare factor name without a local declaration may also match a scoped reference ending in that name. A body that holds an `apply_operator` reference is checked as it reads through the referenced definitions (§9.6.9). The check is deferred for a set the document does not declare itself (a §9.7.10 agnostic leaf, whose registry arrives by injection). The reduction over a ragged range visits the positions `k = 1, 2, …, offsets[i]` in increasing order, the left fold `((t_1 ⊕ t_2) ⊕ t_3) ⊕ …` of each row's own terms, as every other contraction does; a row with `offsets[i] = 0` reduces over the empty set and takes the semiring's additive identity, not an error. A binding may run each row over its own length (no dense padded box is implied) and must reach the same bits. For the same reason a ragged range is never a `join.on` key: a key that names it directly — its loop symbol, or the set's name — is refused with `join_key_kind` (CONFORMANCE_SPEC §5.5.8); the equality is written as a `filter` on the gathered member, `index(values, i, k) == j`.

**The one exception is value invention.** In a value-invention `faq` — one with `distinct: true` (RFC semiring-faq-unified-ir §5.5) — a range over a ragged set binds the member `values[i, k]` itself, so a symbol over `face_vertices` binds the vertex ids of its parent face. No gather is authored there and `ragged_values_not_gathered` does not apply. Positive control: `tests/valid/faq/ragged_member_gather.esm`; rejection: `tests/invalid/faq/ragged_values_not_gathered.esm`.

**Shaped variables inside a `faq` are read through `index` (normative).** A `faq` names its axes by its range symbols, and its `expr` and `filter` are evaluated once per index tuple. A variable declared with a non-empty `shape` therefore has no meaning there as a whole array in an ELEMENTWISE position — an operand of an arithmetic, elementary, comparison, logical or conditional operator, or of a `broadcast` (the operators §4.3.4's alignment rule descends through) — because nothing says which of the node's symbols each of its axes is. The read MUST say so, `index(a_val, i)`; a bare `a_val` there MUST be rejected with `faq_bare_array_operand` (§9.6.6), by `validate()` in every binding at the containing expression field, and by every evaluating binding at build. `validate()` decides it on the equations as authored, from declared shapes, in every model and inline subsystem. The build decides it on the flattened system after definition expansion and after the elementwise lift of §9.6.11, against the shape the build gives each variable — its declared `shape`, or, for a variable declared without one, the array shape its defining equation evaluates to — so a bare name a definition binding delivers is refused too, unless the lift has given the application its per-element meaning. The rule reads declarations only: a name the node, or an enclosing node, binds as a loop symbol shadows the declaration and is not a variable read; an operand an op consumes whole under its own contract (an `index` base, a nested `faq`, a shape op, a closed-function or geometry argument) is not an elementwise read; a nested `faq` is checked against its own symbols; a definition application (`apply_operator`) is opaque to `validate()`, so an array bound to one of its arguments is not a bare read there, and a binding that expands definitions at load decides the rule on the authored form (it keeps, with each expansion, the fact that it came from an application, §9.6.11); and a variable an observed or recurrence definition's left-hand side names is not checked here, because a bare read of the variable being defined is a self-reference that `recurrence_not_wellfounded` (§4.3.1.1) or `observed_cycle` already reports. A derivative's left-hand side exempts nothing: no other rule reports the bare `y` in `D(y) ~ faq(…, expr: index(K, i, k) * y)`. A document that has to name the index it means cannot silently mean the wrong one (`tests/invalid/faq/bare_array_operand_filter.esm`, `…_derivative.esm`, `…_subsystem.esm`, `…_beside_template.esm`; positive control `tests/conformance/faq_pointwise_filter/fixtures/indexed_filter_two_outputs.esm`).

**Arrays inside a `faq` are read at the cell (normative; ruling 2026-12-27).** The `expr` and `filter` of a `faq` have one value per index tuple. Where one of them has a computed or literal array in an elementwise position (as above) — a nested `faq` with output indices, a `makearray`, a `reshape`, `transpose` or `concat`, a `const` literal array, or a definition application whose expansion is one — two rules apply:

- **With no output index the array is refused.** A `faq` whose `output_idx` is absent or empty reduces its body to one number, and nothing says which element of the array an index tuple reads. Every evaluating binding MUST refuse it at build with `faq_array_body` (§9.6.6), an array of one element included. Write the element that is meant: `faq{j}(index(A, j) * index(x, j))`, never `faq{j}(A * index(x, j))`.
- **With output indices the array stands for its element at the cell they name.** The output indices are the result's axes, and the array aligns with them as an operand does (§4.3.4). An array over index sets is aligned by name: it is read at the output index over each of its sets, and repeats along the output axes it does not have. Any other array is aligned by position: along each output axis in turn it is read at the position of the cell among that index's values, counted from 1, or at its one element where it has one, and it repeats along trailing output axes it does not have. An array the output indices do not identify an element of — over an index set that no output index, or more than one, ranges over, or of an extent that does not fit — MUST be refused at build with `array_shape_mismatch`.

Only the output indices identify the element. A **contracted** index names no cell of the result, so one that ranges over the same index set as the array changes nothing, and neither does any symbol's name, because index symbols are local to the `faq` that binds them (§4.3). With `x` over `lev`, `faq{i, contracting j}(faq{k}(2*x[k]) * x[j])` is `2*x[i] * Σ_j x[j]` whether the inner symbol is spelled `k`, `i` or `j`. A nested `faq` that rebinds the outer index name is thus the ordinary spelling of an operation on whole columns at each cell: `faq{k}(faq{k}(a[k]) + b[k])` is `a[k] + b[k]`. An array that is an operand of an operator that takes it whole (an `index` base, a shape op, a closed-function or geometry argument) is not read at the cell. An array bound to a parameter of an application that the lift of §9.6.11 evaluates per element is read per element by that rule. An application inside a `faq`'s body denotes its expansion (§9.6.11), so one that reduces its array parameter with no output index is refused there. Read the array at the cell in the argument: `total(index(A, k))`, not `total(A)`.

`validate()` need not report either refusal: which operands are arrays is known once definitions are expanded and index sets have their sizes. Conformance: the `faq_body_array_*` fixtures of `tests/conformance/array_expression_forms/`, and the `*_reduction_body`, `*_reduction_filter` and `body_*` fixtures of `tests/conformance/build_refusals/`.

**Example — matrix multiply `C = A · B`:**

```json
{
  "op": "faq",
  "output_idx": ["i", "j"],
  "expr": {
    "op": "*",
    "args": [
      { "op": "index", "args": ["A", "i", "k"] },
      { "op": "index", "args": ["B", "k", "j"] }
    ]
  },
  "ranges": { "i": { "from": "row" }, "j": { "from": "col" }, "k": { "from": "inner" } },
  "args": ["A", "B"]
}
```

Here `k` is contracted (reduced with the default `+`) while `i` and `j` form the output.

**Example — 2D 5-point Laplacian stencil on `u`:**

```json
{
  "op": "faq",
  "output_idx": ["i", "j"],
  "expr": {
    "op": "+",
    "args": [
      { "op": "index", "args": ["u", { "op": "+", "args": ["i", 1] }, "j"] },
      { "op": "index", "args": ["u", { "op": "-", "args": ["i", 1] }, "j"] },
      { "op": "index", "args": ["u", "i", { "op": "+", "args": ["j", 1] }] },
      { "op": "index", "args": ["u", "i", { "op": "-", "args": ["j", 1] }] },
      { "op": "*", "args": [-4, { "op": "index", "args": ["u", "i", "j"] }] }
    ]
  },
  "ranges": {
    "i": [2, 3],
    "j": [2, 3]
  },
  "args": ["u"]
}
```

The `ranges` entries use the form `[start, stop]` to say that the interior points start at `2` and stop one short of the last index in each direction. More complex offsets are permitted in `expr`; for non-affine offsets the author should declare `ranges` explicitly (see `SymbolicUtils/src/arrayop.jl` § "Axis offsets").

**Example — column-sum reduction:**

```json
{
  "op": "faq",
  "output_idx": ["j"],
  "expr": { "op": "index", "args": ["A", "i", "j"] },
  "reduce": "+",
  "ranges": { "i": { "from": "row" }, "j": { "from": "col" } },
  "args": ["A"]
}
```

Here `i` is contracted with `+`, yielding `result[j] = Σᵢ A[i, j]`.

**Cumulative (prefix) reductions — normative.** A cumulative sum, running maximum, or any
other prefix reduction over an index set is expressed as an ordinary `faq` whose
`filter` compares the contracted index symbol against an output index symbol. This is the
**canonical spelling**; the format ships no separate `cumsum` / `scan` operator, and a
binding MUST NOT introduce one under a private op name. The `integral` op (§4.2) is *not* the
discrete cumulative form — it is an unlowered rewrite target (see the note there).

```json
{
  "op": "faq",
  "output_idx": ["i"],
  "reduce": "+",
  "ranges": { "i": { "from": "x" }, "j": { "from": "x" } },
  "filter": { "op": "<=", "args": ["j", "i"] },
  "expr": { "op": "index", "args": ["u", "j"] },
  "args": ["u"]
}
```

yielding `result[i] = Σ_{j ≤ i} u[j]`. The four monotone comparisons select the four
variants, exactly as the general `filter` rule (RFC semiring-faq-unified-ir §5.3) already
implies — a combination for which the predicate is false contributes the additive identity,
so no special case is introduced:

| `filter` | Variant | Result |
|---|---|---|
| `{"op": "<=", "args": ["j", "i"]}` | inclusive forward scan | `result[i] = ⊕_{j ≤ i} body` |
| `{"op": "<",  "args": ["j", "i"]}` | exclusive forward scan | `result[i] = ⊕_{j < i} body` |
| `{"op": ">=", "args": ["j", "i"]}` | inclusive reverse scan | `result[i] = ⊕_{j ≥ i} body` |
| `{"op": ">",  "args": ["j", "i"]}` | exclusive reverse scan | `result[i] = ⊕_{j > i} body` |

An exclusive variant's first (respectively last) output element reduces over the empty set
and therefore takes the semiring's **additive identity** — `0` under `sum_product`, `−∞`
under `max_sum`, and so on per the closed semiring registry (RFC semiring-faq-unified-ir
§5.1, mirrored in the schema's `semiring` description). It is not an error.

**The same two-ranges-over-one-index-set shape takes a value-equality gate, and that
is a self-join.** The prefix reduction above pairs `i` with `j` through an inequality
`filter`; replacing the `filter` with a `join.on` over two key COLUMNS of the one
relation pairs each row with a *particular* other row instead of with a window — a row
with its predecessor, or NONROAD's county row with the state row of the same table.
Because both key columns then live on the same axis, the pair `[left, right]` cannot
say which range symbol each is read at; the side assignment, the `syms` spelling that
overrides it, and the refusal when three ranges draw one index set are normative in
**CONFORMANCE_SPEC.md §5.5.8**. The shared fixture is
`tests/valid/faq/join_on_self_join.esm`; the rationale is
`docs/content/rfcs/self-join-two-ranges-over-one-index-set.md`.

**Accumulation order is normative: a forward scan folds up, a reverse scan folds down.** A
`filter` selects *which* combinations contribute; the direction of the fold is fixed by the
variant, so that consecutive output cells always share a partial result:

- A **forward** scan (`<=` / `<`, the window a prefix ending at `i`) visits the contracted index
  in **increasing** order. Under `sum_product` the result is the left fold
  `((u_a ⊕ u_{a+1}) ⊕ u_{a+2}) ⊕ …` over the admitted window, lowest admitted `j` first.
- A **reverse** scan (`>=` / `>`, the window a suffix starting at `i`) visits the contracted
  index in **decreasing** order. The result is the left fold
  `((u_b ⊕ u_{b−1}) ⊕ u_{b−2}) ⊕ …` over the admitted window, **highest** admitted `j` first
  (`b` the last element of the range), ending at `j = i` (inclusive) or `j = i + 1`
  (exclusive). A to-top column integral therefore accumulates from the top of the column
  down, exactly as a person computing it with one running sum would.

Floating-point `+` is not associative, so this order is what a scan's low bits mean. A variant
is classified by the comparison between the contracted index and the output index, not by the
operator's spelling: the mirrored spellings `i >= j` / `i > j` are forward scans and `i <= j` /
`i < j` are reverse scans. The direction rule applies to a node whose `filter` is exactly one
such comparison and which contracts that one index; every other contraction, a filtered one
included, visits its contracted indices in increasing order. A conjunction is not exactly one
comparison: a node whose filter pairs such a comparison with an equality conjunct on an output
index (the one-pass scatter below) is not a scan, and it folds ascending. The output index must be the node's
**own**: a rank-0 `faq` nested in an array body whose filter compares its contracted `j` with
the *enclosing* body's index (`sum_{j ≥ i} …` inside a body over `i`) is not a reverse scan — it
has no output index, so its window is fixed for each cell and is folded ascending — and neither
is a filter that compares `j` with a constant.

That order is pinned **bit-identical across the executing bindings** in both directions: each
evaluates a scan with the sequential accumulator licensed below, in its interpreter and in its
compiled path alike. The guarantee covers the **executing** bindings — the ones that evaluate a
scan numerically. An
**export/lowering** path, which re-expresses a document in a foreign system rather than
evaluating it (Julia's ModelingToolkit lowering is the one that exists today), is bound by
the *window* — which `j` values contribute — but NOT by the association order, and is not
expected to be. Handing the admitted terms to a symbolic algebra means that algebra owns
their order, and the difference is not confined to the last ulp: over `u = [1e16, 1, -1e16,
1]` the normative fold gives `⊕_{j ≤ i} u = [1e16, 1e16, 0, 1]` while a reassociating sum
gives `[1e16, 1e16, 1, 2]`. Exactly-representable, non-cancelling data hides this, so
agreement on such a case is not evidence of order preservation. A document whose low bits
matter must be run through an executing binding.

**The `O(N)` running-accumulation optimization is licensed in both directions.** A binding MAY
evaluate a scan with a single running accumulator instead of the `O(N²)` triangular double
loop, because the accumulator reproduces the fold above *exactly* — same order, same
association, bit-identical result: for a forward scan `accᵢ = accᵢ₋₁ ⊕ bodyᵢ`, swept from the
low end up, and for a reverse scan `accᵢ = accᵢ₊₁ ⊕ bodyᵢ`, swept from the high end down (an
exclusive variant publishes each cell's accumulator before folding in its own term). An
evaluator that does not keep a running accumulator — a per-cell triangular fold, say — MUST
still fold each cell's window in the variant's direction, so it reaches the same bits. No
binding may use a reassociating scan (pairwise, blocked, or parallel-prefix) for an inexact ⊕
in either direction. A reverse window folds from the top under **every** ⊕, `max` and `min`
included, though for those two the direction does not change the result's value: a NaN term
makes the reduction NaN wherever it is in the window (§4.2), and on numbers the extremum is
the same in either order. The direction matters for `+` and `*`, whose low bits depend on the
association.

**One-pass scatter for an equality filter — licensed.** Consider a `faq` node whose `filter` is a
conjunction (an `and`, or a single conjunct) that contains, for one or more output indices
`j_d`, a conjunct `j_d == e_d` or `e_d == j_d` in which `e_d` reads none of the node's output
indices. Evaluated as written, such a node tests its filter at every point of the output box
times the box of the non-output range keys. But every point of the second box contributes to
at most one output cell along the pinned indices, so one pass over it is enough. A binding MAY
evaluate the node as follows, and a binding used for production SHOULD:

1. Iterate the output indices that have no such conjunct as usual, as outer loops.
2. Make **one pass** over the box of the non-output range keys, in exactly the order the
   binding's naive evaluation visits it, each key increasing. A node with an equality conjunct
   is never a scan (see below), so it folds ascending.
3. At each point where the remaining conjuncts hold, evaluate each `e_d`. If any value is not an
   integer inside `j_d`'s range, skip the point. Otherwise fold the body, with each `j_d` bound
   to `e_d`, into output cell `(e_1, …)` with the node's ⊕.
4. An output cell that receives no term takes the semiring's additive identity, as the naive
   fold gives it (`+0.0` under `+`, the seed above).

The contracted set is unchanged: the pass runs over every non-output range key, whether or not
the body reads it. Each output cell receives exactly the terms the naive evaluation admits, in
the same order and the same association, so the result is **bit-identical** to the naive fold
under every ⊕, `max` and `min` included (a NaN term makes the cell NaN wherever it falls in
the cell's terms, §4.2, and the scatter admits exactly the naive NaN terms). Folding the identity for a point
the remaining conjuncts exclude, instead of skipping it, reaches the same bits, because folding
the identity changes no accumulator: a `+` accumulator seeded with `+0.0` is never `-0.0`,
`x * 1 == x`, and a `max` / `min` identity never beats the accumulator. A reassociating or
parallel scatter (atomic updates, per-thread partial accumulators combined afterwards) is NOT
licensed for an inexact ⊕. Threading over the unpinned output indices is licensed. Threading the
pinned pass is licensed only when each thread owns a disjoint set of output cells and visits
each cell's terms in the naive order, for example after partitioning the points by output cell
with a build-time sort that is stable in visit order.

When every `e_d` reads only index names, literals, folded metaparameters and `const` gathers, the
map from points to cells is a function of the box alone, and a binding MAY compute it once at
build time and reuse it on every call. When an `e_d` reads a run-time value (a state, a
parameter, `t`), the rule still applies, but the map is evaluated on every call.

The edge cases are fixed as follows:

- **A scan comparison beside an equality conjunct.** The direction rule above applies only to a
  filter that is exactly one comparison. A node whose filter also has an equality conjunct on an
  output index, such as `and(j == e, r <= i)`, is not a scan, and it folds ascending even though
  `r <= i` alone would make it a reverse scan in `r`.
- **One output index pinned twice** (`j == e1` and `j == e2`). The first such conjunct in the
  filter's argument order pins `j`. The second is an ordinary remaining conjunct, tested at each
  point with `j` bound to `e1`. Two different output indices each pinned once are both pinned,
  and the cell is `(e_1, e_2)`.
- **A nested rank-0 `faq`.** A rank-0 node has no output index, so the rule never applies to it,
  whatever its filter compares (an equality on the enclosing body's index included). The rule
  applies only to an enclosing node that is itself such a `faq`. A nested node in the body of a
  scattered node is evaluated at each point with the pinned indices bound to their `e_d`, as the
  naive evaluation binds them.
- **Ragged ranges.** A `{"from": <ragged set>, "of": [...]}` range among the non-output keys is
  visited row by row over its own length (`k = 1 … offsets[parent]`), as the naive evaluation
  visits it. An `e_d` may read the position symbol, or a member gathered at it, like any other
  non-output symbol. When a ragged range's parent is an unpinned output index, the pass runs once
  per value of that index. The rule does not apply to a node in which a non-output range's
  bounds depend on a pinned output index, because the box of the non-output range keys would
  then depend on the cell being filled.

Julia's and Rust's `native` compilers take this path (issue #613). Their interpreters keep the
naive evaluation and remain the oracle. The fixtures in `tests/conformance/faq_equality_scatter/`
pin the bits, against goldens from an independent naive loop, under `+` with cancelling data,
`max` and `min` with a NaN, two pinned indices, a free index, a non-integer and an out-of-range
`e`, a scan comparison, a doubly pinned index, the nested and ragged cases and a run-time `e`.
The scaling tier's `band_transpose` family (`tests/conformance/scaling/`), a tridiagonal `Jᵀλ`
up to `N = 10⁶`, checks the cost.

**A cumulative sum is not a cumulative integral.** The body is summed with no measure
weighting — the format carries no measure concept (§6.6.5 convention 2). A Riemann-sum
cumulative integral `F(xᵢ) = ∫ u dx′` is spelled by multiplying the per-cell measure into the
body as an ordinary factor, which the author declares as an ordinary variable or loads from a
`data_sources` entry like any other grid geometry:

```json
{
  "op": "faq",
  "output_idx": ["i"],
  "reduce": "+",
  "ranges": { "i": { "from": "x" }, "j": { "from": "x" } },
  "filter": { "op": "<=", "args": ["j", "i"] },
  "expr": { "op": "*", "args": [
    { "op": "index", "args": ["u",  "j"] },
    { "op": "index", "args": ["dx", "j"] }
  ] },
  "args": ["u", "dx"]
}
```

Written this way the node also carries the right dimension: the ⊗-product of the integrand
and the measure, checked by the ordinary rules of §4.8.3. Nothing infers or supplies `dx` —
omitting it silently yields an unweighted sum, which is the correct behaviour for a genuine
prefix sum and an authoring error for an integral.

##### 4.3.1.1 Causal self-reference (recurrence) along one axis — normative

The prefix reduction above covers every fold whose *terms* are independent of the
result. A fold whose next term is a function of the previous **answer** — a
recurrence — is expressed by letting the defining `faq`'s body read the array
being defined, at a strictly earlier position along one of the `faq`'s own
output axes:

```json
{
  "lhs": "s",
  "rhs": {
    "op": "faq", "args": [], "output_idx": ["k"],
    "ranges": { "k": { "from": "steps" } },
    "expr": { "op": "ifelse", "args": [
      { "op": "<=", "args": ["k", 1] },
      1.0,
      { "op": "*", "args": [
        { "op": "index", "args": ["s", { "op": "-", "args": ["k", 1] }] },
        2.0
      ] }
    ] }
  }
}
```

which is `s[1] = 1`, `s[k] = 2·s[k−1]`, i.e. `[1, 2, 4, 8]` over a 4-element `steps`.
This is the **canonical spelling**; as with the prefix reduction, the format ships no
separate `scan` / `fold` / `recur` operator and a binding MUST NOT introduce one
under a private op name. The rationale and the alternatives considered are in
`docs/content/rfcs/causal-self-reference-recurrence.md`.

**Recognition.** An equation is a **recurrence definition** of the unknown `V` when
its LHS names `V` — bare (`V ~ …`) or through the §4.3 indexed-`faq` LHS form
(`faq{expr: V[k…]} ~ …`) — and its RHS contains at least one `index(V, …)`
read. Each such read is a **causal self-read**. The `faq`'s `output_idx` symbols
and their `ranges` are the **cell frame** `(k₁ … k_r)` with bounds `R₁ … R_r`.
Nothing is declared: the recurrence, its axis and its lag are all read off the
document, and a binding MUST reject a self-read it cannot justify rather than
guessing at one (see *Rejections* below).

**Admitted lag.** A causal self-read must be strictly earlier along exactly one
axis. Write `lag = k_d − <index argument at axis d>`, where `k_d` is the cell being
written along axis `d` of `V`. Under an indexed left-hand side `lag` MUST be measured
from the cell the left-hand side names, in the terms of the right-hand element that
aligns with it (§4.3.4), whatever symbol or offset either side uses:
`faq{k}(V[k+1]) ~ 2·V[k]` reads one cell earlier and
`faq{k in 2..5}(V[k]) ~ faq{i in 1..4}(V[i])` does too, while `V[k+1]` in the first
and `V[i+1]` in the second name the cell being written. Every index argument must be
**affine in its own frame symbol with coefficient 1** — `k_d`, `k_d − 1`,
`k_d − a`, `k_d − a − 2` — because that is what makes *which* axis the recurrence
folds along, and in *which direction*, decidable at all. The bounds of `lag` are
then computed from integer literals and the resolved ranges of the index symbols
in scope, and:

| `lag` bounds | Meaning | Outcome |
|---|---|---|
| exactly `[0, 0]` | the read stays on this axis's own cell | this axis is not the recurrence axis |
| `hi(lag) ≤ 0` | provably the same cell, or a later one, for every value | **rejected**: `recurrence_not_wellfounded` |
| `lo(lag) ≥ 1` | provably strictly earlier for every value | admitted; this is the recurrence axis |
| straddling (`lo(lag) ≤ 0 < hi(lag)`) | earlier for some values of an index symbol, not for others | admitted; the cells where it is not earlier **fault** at evaluation (below) |
| **not provable at all** | the offset involves a parameter, or a symbol whose range the checker cannot resolve | admitted, on the same footing as straddling |

The proof obligation is therefore split, and the split is normative. The
**coefficient** of the frame symbol MUST be provably 1: without it the read names
no position relative to the cell being written, and which axis the recurrence
folds along — and in which direction — is undecidable. So an index argument that
is not affine in its frame symbol with coefficient 1 (a bare constant, `2·k_d`,
another axis's symbol) is `recurrence_not_wellfounded`. The **sign of the lag**
need NOT be provable, and a checker MUST NOT reject a lag merely because it could
not bound it: a self-read resolves only against cells the sweep has already
published, so an ill-founded read cannot return a number — it faults (point 5
below).

**The coefficient walk (normative).** "Provably 1" is decided by one syntactic
procedure, and every validator and every evaluator MUST decide it by exactly this
procedure, neither a stronger nor a weaker one. The index argument is
first put in its canonical form (`docs/content/rfcs/discretization.md` §5.4: nested
`+` and `*` flattened, a literal `0` addend and a literal `1` factor dropped, a
product with a literal `0` factor replaced by `0`, a double negation collapsed and a
negated literal folded; a `-` of three or more operands is kept as written). An index
argument whose canonical form is refused (a non-finite literal, `0/0`) is not affine.
The walk then gives every node of the canonical form a **coefficient**, the integer
multiple of the frame symbol `k_d` it carries, and integer **bounds** for the rest,
which may be unknown:

- an integer literal `n`, or a float literal with the integral value `n`: coefficient
  0, bounds `[n, n]`;
- `k_d` itself: coefficient 1, bounds `[0, 0]`;
- any other bare name: coefficient 0, and the bounds of its range when it is an index
  symbol in scope whose range the checker resolves to integers, else unknown (a
  parameter's bounds are always unknown);
- `+` over any number of operands: the sum of the operands' coefficients and of
  their bounds;
- `-` over one operand: the operand's coefficient and bounds negated; `-` over two or
  more: the first operand minus each of the others, coefficients and bounds alike;
- `*` over any number of operands, when every operand but at most one is **pinned**
  (coefficient 0, bounds `[v, v]`): the remaining operand, or the literal `1` when
  every operand is pinned, scaled by the product of the pinned values;
- anything else (another op, a product with two operands that are not pinned, a
  non-integral literal) is **not affine**.

Every coefficient and bound is a signed 64-bit integer, and so is every partial result
inside one node. The operands are taken in the order the canonical form gives them, which
sorts those of `+` and `*`. The running sum or difference starts from the first operand;
the running product is that of the pinned values, by which the remaining operand is then
scaled. If any of these, partial or final, is outside the signed 64-bit range, the index
argument is not affine and a checker MUST NOT admit it, even when the final value is back
inside the range: `k − 2^62 − 2^62 − 1 + 2^62 + 2^62` is refused although its lag is 1.

The read's index argument has coefficient 1 exactly when the walk reaches its root
with coefficient 1, and the bounds of `lag` in the table above are then the root's
bounds negated. Hence `1·k`, `(k + k) − k`, `+(k, −1, 0)`, `−(−(k))` and `−(k, 1, 0)`
all carry `k` with coefficient 1, while `p·k` with `p` a parameter (whatever its
value), `−k` and `2·k` do not. The canonical form is only the input of the walk:
the read itself is evaluated as written (§4.2). `tests/valid/recurrence_index_canonical_forms.esm`
pins the admitted spellings, and `tests/conformance/recurrence/rejections.json`
(`scaled_by_parameter`, `negated_frame_symbol`, `partial_sum_outside_int64`,
`partial_sum_in_canonical_order`, `partial_product_outside_int64`) the refused ones.

That asymmetry is what keeps a binding's validator and its evaluator from
disagreeing. A validator sees `ranges` before they are resolved against the
`index_sets` registry and so proves strictly less than the evaluator does; a
validator that treated "unproven" as "illegal" would reject documents its own
evaluator accepts, which is the one divergence between the two that is never
defensible.

The **straddling** row is not a loophole; it is what lets a bounded-lag fold be
written without enumerating its terms. The natural spelling of a fold with an
additive non-recurrent term is one `faq` whose contracted index runs from `0`,
the `0` term carrying the non-recurrent part and the rest carrying
`f(V[k−a])` under a guard:

```json
"ranges": { "y": { "from": "years" }, "a": [0, 50] },
"expr": { "op": "ifelse", "args": [ {"op": "==", "args": ["a", 0]},
                                    <the non-recurrent term>,
                                    <a term reading index(V, y − a)> ] }
```

Here `lag = a` straddles zero, and the `a = 0` cell is never evaluated because the
guard selects the other branch — which is sound *without* the static proof, because
a self-read of a cell the sweep has not published cannot return a value at all
(point 6 below). Requiring `lo(lag) ≥ 1` statically would have rejected this and
forced the terms to be written out one per lag. The derived maximum lag is reported
by a binding's build inspection, together with whether it was *proved* or is
runtime-guarded; **no evaluation rule depends on either**, so neither is authored.

**The frame's ranges (normative).** A recurrence definition MUST declare a range for every
symbol of its `output_idx` (§4.3.1): the order of the sweep is read off those ranges. The
range of the recurrence axis MUST be
an ascending unit-step interval that starts at 1. A self-read `index(V, k_d − 1)` names a
position of `V`, counted from 1, and only on an axis that starts at 1 is `k_d` the
position being written. A definition that breaks either rule is `recurrence_not_wellfounded`.
The other axes of the frame may start elsewhere, as those of any `faq` may: a self-read's
index there is the axis's own symbol, so it names the cell being written wherever the range
starts. A checker judges what the document states. An index set that is not declared, or a
start or step that is not yet an integer, it leaves to the build.

**Evaluation order.** The order is the point of the construct, so it is fixed:

1. Cells of `V` are visited with axis `d` as the **outermost loop, ascending** over
   `R_d`; the remaining axes iterate inside it, ascending, in `output_idx` order.
2. At each cell the RHS is evaluated **restricted to that cell**: the frame symbols
   are bound to the cell's coordinates and the `faq`'s own contraction, `filter`
   and `reduce` apply at that cell exactly as §4.3.1 specifies for a non-recurrent
   `faq` — including §4.3.1's ascending accumulation order. The body's
   arithmetic is not special-cased, which is what lets a recurrence compose with a
   contraction, a banded `filter`, or a `reduce: "*"` fold.
3. The cell's value is **published before the sweep advances**, so a later cell's
   self-read observes it.
4. A recurrence definition MUST NOT be evaluated through any whole-array,
   vectorized, fused, tiled, kernel-merged or otherwise reordered path (the
   *Slices* paragraph below is the one batching that reorders nothing). The cells
   are not independent, so there is no equivalence to appeal to: a reordering is a
   different computation, and a reassociation of the body is a different number.

   **Slices.** The cells of `V` that share one coordinate on the recurrence axis
   form a *slice*. The admitted-lag rule gives every self-read a lag of exactly 0
   on every other axis, so no cell reads another cell of its own slice. A binding
   MAY evaluate a slice's cells together (vectorized, kernel-merged, or as one
   tensor operation) provided that:
   (a) slices are completed in ascending order, each before any cell of the next
   is evaluated;
   (b) each cell's value is computed by the same sequence of operations the
   sequential sweep performs, with no reassociation, no fused multiply-add the
   sequential sweep does not perform, and §4.3.1's ascending in-body accumulation
   order; and
   (c) a self-read of the cell's own slice, or of a later one, faults as in
   point 6.

   Everything else in this point stands: within those conditions a batched slice
   computes exactly the values the sequential sweep computes, and outside them it
   is a reordered path (`tests/fixtures/recurrence/10_recurrence_slice_batch.esm`
   pins the fused multiply-add case).
5. A binding MUST evaluate a recurrence identically on **every route it has**
   for materializing an observed — a per-step route and a build-time route are
   both routes — and MUST do so with one shared implementation of the sweep
   rather than one per route (CONFORMANCE_SPEC §5.19.3b).
6. A self-read of a position outside `R_d`, or of a cell not yet published, is a
   **fault** (`E_TREEWALK_RECUR_UNAVAILABLE`) and is never resolved to a value. In
   particular the homogeneous-Dirichlet **zero ghost** that §4.3.3 gives an
   out-of-range state/observed gather is **never** applied to a causal self-read,
   for the reason CONFORMANCE_SPEC §5.5.5 gives for const-array gathers, only
   sharper: a recurrence feeds itself, so one substituted zero propagates along the
   whole axis, and a clamp such as `max(x, 0)` in the body would launder even a NaN
   sentinel into a plausible number.

Because of (6) a base case is written as a **guard inside the body**, as in the
example above, and not left to fall off the end of the axis. Within a recurrence
body an `ifelse` whose condition evaluates to a scalar selects its branch **before**
evaluating it, and only the selected branch is evaluated; this is required, not
incidental, since it is what keeps the guarded self-read from being evaluated at the
first cell.

Points 1–3 make the result a fully determined function of the document, which is
what licenses the **bit-identical** cross-binding requirement (CONFORMANCE_SPEC
§5.2, §5.19) — the same argument §4.3.1 makes for the forward prefix scan, applied
to a fold whose terms read the fold's own output.

**Working precision.** The recurrence introduces no accumulator of its own: the
value a later cell reads at a lag is a **cell of the variable being defined**, so
it carries that variable's `element_type` (§11.3.1) and nothing new has to be said
about mixing. Two consequences a `Float32` document depends on. The carried value is
rounded to the working precision **at every step of the fold**, not only when the
finished array is read — a binding that folds in binary64 and narrows at the end is
running a different computation from the `real*4` reference it is being checked
against, and §11.3.1's "an equation stores at its left-hand side's precision" is
per store, of which a recurrence performs one per cell. And a self-read is a read of
the variable itself, so it can never be the *source* of a `mixed_element_type`
error: any mixing in a recurrence body comes from the other operands, and is
diagnosed by §11.3.1's ordinary rules with no special case.

**Rejections.** A self-read that is not a well-founded causal read is a structural
error, not a boundary case, and every binding MUST reject it:

| Situation | Code |
|---|---|
| A self-read provably at the same cell or a later one on its axis (`k`, `k+c`) | `recurrence_not_wellfounded` |
| An index argument not affine in its frame symbol with coefficient 1 by the coefficient walk (a bare constant, `2·k`, `−k`, `p·k` with `p` a parameter, another axis's symbol) | `recurrence_not_wellfounded` |
| Self-reads on two different axes, or two self-reads that disagree on the axis | `recurrence_not_wellfounded` |
| A non-identity index at a non-recurrence axis (`index(V, k−1, j+1)`) | `recurrence_not_wellfounded` |
| Bare `V` (not through `index`) anywhere in `V`'s own RHS | `recurrence_not_wellfounded` |
| Recurrence axis whose range is ragged, derived, or not a unit-step ascending interval that starts at 1 | `recurrence_not_wellfounded` |
| An output index of the frame with no declared range | `recurrence_not_wellfounded` |
| A self-read reachable only through a construct that cannot be restricted to one cell — a `makearray` region value, a `reshape` / `transpose` / `concat` operand | `recurrence_unsupported_form` |
| RHS that is not a `faq` over `V`'s frame, or whose output ranges are not statically resolvable | `recurrence_unsupported_form` |

The `makearray` row is worth stating explicitly, because §4.3.2's overlap rule
("later entries overwrite earlier ones") reads like a licence to define position `k`
from position `k−1`. It is not one: the region order fixes which **write wins**, not
the order in which cells are **evaluated**, and a region's value expression is
evaluated once for the whole region. Write the recurrence as one `faq` with the
base case as a guard instead.

A binding that has to exempt the self-edge from an existing cycle check MUST gate
that exemption on the equation being a **candidate** — an array-shaped unknown
with at least one `index` self-read in its own RHS — and NOT on the
well-foundedness verdict. Gating on the verdict means an ill-founded read is not
exempt, so the cycle check fires and the `recurrence_*` diagnosis above is never
reached; the construct exists to replace a silent failure with a named one, and
that gives the name back. See CONFORMANCE_SPEC §5.19.5.

A recurrence definition is **not** a cyclic algebraic system and does not relax the
rule that cycles are rejected. The self-edge `V → V` is dropped from the observed
dependency graph — every binding already drops it — precisely because a well-founded
causal self-read is an *ordering* within one variable rather than a dependency
between two. An edge between two **distinct** variables still closes a cycle and is
still rejected — except inside a recurrence **group** (§4.3.1.2), where the same
argument applies to reads that are strictly earlier along one axis the members
share — and a self-read that fails the table above is rejected too, so the
`tests/conformance/simulate_cycles` fail-fast contract is untouched.

##### 4.3.1.2 Recurrence groups: several variables along one axis — normative

§4.3.1.1 admits a recurrence on **one** variable. A sweep that carries a **state
vector** along an axis — two or more arrays, each cell of each a function of the
previous cells of all of them — is just as well founded when every read between
them is strictly earlier, and it has no spelling there: the reads between the
variables close a cycle of `observed_cycle`, whatever their lag. The canonical case
is a convective updraught, whose parcel energy and humidity at level `k` each come
from both at `k − 1` through a nonlinear saturation adjustment; the same structure
appears in every mass-flux scheme and in a radiative-transfer pass carrying a flux
pair. The three ways out that sometimes exist — unrolling a sweep whose terms are
the original data into a prefix reduction, recognising a linear sweep as a lowering
rule, and partitioning a conserved sum into single-variable recurrences — fail as
soon as a nonlinear map sits between the steps.

So several equations may define a **recurrence group**. There is no new operator and
nothing is declared, exactly as for one variable: each member is written as its own
recurrence definition, and reads its peers through `index` at earlier positions:

```json
{ "lhs": "a", "rhs": { "op": "faq", "args": [], "output_idx": ["k"],
    "ranges": { "k": { "from": "lev" } },
    "expr": { "op": "ifelse", "args": [ { "op": "<=", "args": ["k", 1] }, 1.0,
      { "op": "+", "args": [ { "op": "index", "args": ["a", { "op": "-", "args": ["k", 1] }] },
                             { "op": "index", "args": ["b", { "op": "-", "args": ["k", 1] }] } ] } ] } } },
{ "lhs": "b", "rhs": { "op": "faq", "args": [], "output_idx": ["k"],
    "ranges": { "k": { "from": "lev" } },
    "expr": { "op": "ifelse", "args": [ { "op": "<=", "args": ["k", 1] }, 2.0,
      { "op": "*", "args": [ { "op": "index", "args": ["a", { "op": "-", "args": ["k", 1] }] },
                             { "op": "index", "args": ["b", { "op": "-", "args": ["k", 1] }] } ] } ] } } }
```

which is `a = [1, 3, 5, 11]`, `b = [2, 2, 6, 30]` over a 4-element `lev`.

**Recognition.** Take the observed dependency graph of §4.9.6 with every §4.3.1.1
candidate's self-edge already dropped. A **strongly connected component** of two or
more observeds is a **recurrence group candidate** when every member is an
array-shaped unknown, every edge between two members is carried by at least one
`index` read of the member it points to, and at least one `index` read of a member by
a member, its reads of itself included, has an index argument that is not a bare name —
a read that can be offset along an axis.
A cycle closed by same-cell gathers alone (`index(x, i)` everywhere) has no axis to
fold along, exactly as a bare `s ~ s + 1` has none, and is still an `observed_cycle`
(`tests/invalid/observed_cycle_array_elementwise.esm`). Every edge between two members of a
candidate is dropped from the graph before `observed_cycle` is decided — the same
exemption the self-edge gets, and gated the same way, on **candidacy** and never on
the well-foundedness verdict (CONFORMANCE_SPEC §5.19.5), so that an ill-founded group
reaches the named `recurrence_*` diagnosis below instead of collapsing to a cycle.
A component with a scalar member, one whose members depend on each other only
through bare reads, or one held together only by plain same-cell gathers, is no
candidate and is still an `observed_cycle`.

**Well-foundedness.** Each member `V` is checked exactly as a §4.3.1.1 recurrence
definition, with the reads of **every** member of its group — `V` itself and each
peer `W` — counted as its causal reads: the same cell frame, the same affinity and
coefficient rules, one recurrence axis, identity on every other axis, no bare read
of any member. Two rules are added:

1. **A peer read is strictly earlier, or exactly the cell being written, acyclically.**
   A read of `W ≠ V` is either provably strictly earlier on the recurrence axis
   (`lo(lag) ≥ 1` for every value), or reads `W` at **exactly** the cell being
   written — a lag of exactly 0 on every axis by the coefficient walk, whether the index
   is the bare frame symbol or another spelling of it such as `k + 0`. The second kind is an
   ordering *within* the cell, and the same-cell reads between members must be
   **acyclic**; a cycle of them (`a` reads `b[k]`, `b` reads `a[k]`) is
   `recurrence_not_wellfounded`, reported at the first member on the cycle in
   equation order. The straddling and unprovable rows of §4.3.1.1's lag table, which a
   self-read may use, are `recurrence_not_wellfounded` for a peer: the cell a
   non-causal self-read names is never published, so it faults whatever order the
   sweep takes, but a peer's cell at an *unproven* position may or may not have been
   published depending on the member order, and the answer would depend on it.
   Same-cell reads are what let a scheme's per-level step be written with its
   intermediates as members of their own (`T_mix[k]` from `dh_mix[k]` from
   `dh[k−1]`) instead of one expression inlining the whole step.
2. **One frame and one axis.** Every member's defining `faq` has the same
   `output_idx` (the same symbols, in the same order), the same ranges for them, and
   the same recurrence axis. Ranges are compared as the bounds they resolve to, so
   `{"from": "lev"}` and `[1, 4]` over a 4-element `lev` are one frame; a member in
   the indexed-`faq` LHS form declares its frame on that LHS. The frame of reference
   is the group's first member, in equation order, that **has** a recurrence axis —
   a member whose every causal read is a same-cell peer read has none to compare. A
   member that differs from it is `recurrence_group_axis_mismatch`, reported at the
   first such member in equation order.

**Evaluation.** A group is the §4.3.1.1 recurrence of the members **stacked** along a
trailing member axis: with members `V₁ … V_M` in **within-cell order** — a member that
another reads at the cell being written comes before it, ties in equation order — it
is evaluated as the
single recurrence `S[k…, m]` over the shared frame extended by `m ∈ 1 … M`, whose cell
body at `m = p` is `V_p`'s cell body with every read `index(V_q, i…)` of a member
rewritten to `index(S, i…, q)`; then `V_p[k…] = S[k…, p]`. Everything §4.3.1.1 says
about the order, publication, fail-closed reads, working precision and the
single-implementation requirement applies to `S` unchanged; the member axis is the
**one** axis on which a constant index is admitted, and it exists only in this
reduction — it is never authored. Concretely: the recurrence axis is outermost and
ascending, the other frame axes inside it in `output_idx` order, the members fastest;
each cell is published before the next. A same-cell peer read therefore reads a
member already published at that cell, every other peer read is provably earlier,
and a self-read of the cell being written is unpublished — so the value is a fully
determined function of the document, and the bit-identical cross-binding requirement
holds as it does for one variable.

**Rejections**, in addition to §4.3.1.1's (whose every row applies to every member):

| Situation | Code |
|---|---|
| A read of a peer whose lag is neither provably `≥ 1` nor exactly the cell being written (straddling, unprovable, forward) | `recurrence_not_wellfounded` |
| Same-cell reads between members that form a cycle | `recurrence_not_wellfounded` |
| A bare read of any member inside a member's RHS | `recurrence_not_wellfounded` |
| Members whose `output_idx`, ranges, or recurrence axis differ | `recurrence_group_axis_mismatch` |

#### 4.3.2 `makearray`

A `makearray` node assembles an output array from a sequence of sub-region assignments. It corresponds to `SymbolicUtils.ArrayMaker` / `@makearray`.

Fields:
- `regions`: array of regions. Each region is an array of `[start, stop]` integer pairs, one per output dimension (both endpoints inclusive, following SymbolicUtils convention).
- `values`: array of expressions, same length as `regions`. Each entry fills the corresponding region. A scalar expression is broadcast across the region; an array-valued expression must match the region's shape (excluding singleton dimensions).
- `args`: conventionally `[]` for `makearray` — the operands are carried inside `values`.

**Free loop symbols.** The `values` of an operator's `makearray` may address the cell being written by name. A bare name in a subscript of an `index` inside `values` that no node binds and the component does not declare, such as the `i` of `index(u, i)`, is a loop symbol of the `makearray`; the pointwise lift (§10.5) binds it by giving the `makearray` an `output_idx`. Flattening MUST leave such a loop symbol as written. The loop of the lift goes around the whole right-hand side, so the same name read outside the `makearray`, as in `makearray(…) + index(A, i)`, is that loop symbol too. A name the component declares is that variable, and is prefixed as usual.

**Overlap semantics.** Regions may overlap. When they do, **later entries overwrite earlier ones**. This matches `@makearray`'s documented behavior and is useful for expressing "default fill, then override" patterns.

**Empty and inverted bounds.** A region bound pair `[start, stop]` with `stop == start − 1` is the canonical **empty** bound: the region covers no elements along that dimension, so the whole region contributes nothing to the assembled array and its `values` entry is never consulted. This is a legal, load-clean spelling — it is exactly what a metaparameter-folded interior region (§9.6.8) produces at the minimum admissible extent (`[2, N−1]` at `N = 2` folds to `[2, 1]`, leaving the boundary-face regions to cover the whole axis). A pair with `stop < start − 1` is **inverted** and MUST be rejected at load time with `makearray_region_inverted` (§9.6.6): a further-inverted bound is almost always an authoring error — an interior stencil instantiated below its scheme's minimum extent (`[2, N−1]` at `N = 1` folds to `[2, 0]`) — and silently treating it as empty would hide the defect. The check runs on the expanded, metaparameter-folded form (§9.6.4); bound pairs still carrying open metaparameter expressions inside an operator-library body are not checked until they fold at a binding site (§9.7.6). Positions are 1-based (below), so a **non-empty** region whose `start` is below 1 on any axis names positions the assembled array does not have, and MUST be rejected with `makearray_region_out_of_range` (§9.6.6), in the same place and at the same stage as the inverted check: on the expanded, metaparameter-folded form, with a still-open bound checked once it folds. A pair that is inverted is reported as `makearray_region_inverted`. An empty region whose `start` is below 1 (`[0, -1]`) contributes nothing and is not rejected. When a `makearray` has more than one such region, the code reported MUST be that of the first one in `regions` order; within one region an inverted pair is reported before a start below 1 (`tests/invalid/template_imports/makearray_region_defect_order.esm`).

**Extent and positions.** Region bounds are absolute, 1-based positions in the assembled array. The assembled array has the rank of its regions, which all give the same number of bound pairs, and on each axis it MUST run from position 1 to the largest `stop` on that axis among the **non-empty** regions. A region is empty when any of its bound pairs is the empty spelling above; an empty region does not count toward the extent on any axis, so the whole of an empty region contributes nothing, its bounds included. A position no non-empty region covers holds 0. So `regions: [[[2, 3]]]` with `values: [5]` assembles the three elements `[0, 5, 5]`, the first uncovered; and `regions: [[[1, 3]], [[101, 100]]]` assembles three elements, not 100, because the second region is empty. When every region is empty, the extent is 0 on every axis: the result is an array of the regions' rank with no elements. `tests/conformance/array_expression_forms/fixtures/makearray_extent.esm` pins both examples and the all-empty case.

**Example — 3×3 block-diagonal with corner cells:**

```json
{
  "op": "makearray",
  "regions": [
    [[1, 1], [1, 3]],
    [[2, 2], [1, 3]],
    [[3, 3], [1, 1]],
    [[3, 3], [2, 2]],
    [[3, 3], [3, 3]]
  ],
  "values": [
    "x_row",
    {
      "op": "faq",
      "output_idx": [1, "i"],
      "expr": {
        "op": "+",
        "args": [
          { "op": "index", "args": ["y", "i"] },
          { "op": "index", "args": ["z", "i"] }
        ]
      },
      "args": ["y", "z"]
    },
    1,
    { "op": "index", "args": ["z", 1] },
    {
      "op": "faq",
      "output_idx": [],
      "expr": {
        "op": "*",
        "args": [
          { "op": "index", "args": ["z", "i"] },
          { "op": "index", "args": ["z", "i"] }
        ]
      },
      "args": ["z"]
    }
  ],
  "args": []
}
```

This mirrors the `@makearray` example in `SymbolicUtils/src/arraymaker.jl`.

#### 4.3.3 `index`

`index` performs array element or sub-array access.

- `args[0]`: the array expression to index.
- `args[1..]`: one index expression per dimension. Each index is an `Expression`, so it may be an integer literal, a symbolic index variable (as a string, when inside an `aggregate.expr`), or a composite expression (e.g. `{ "op": "+", "args": ["i", 1] }` for an offset stencil point).

Non-affine index expressions are legal; it is the author's responsibility to ensure runtime access is in-bounds (cf. `SymbolicUtils/src/arrayop.jl` § "Axis offsets"). Sparsity and other structured-array optimizations are runtime concerns and are not represented in the schema.

A stencil gather of a **const array** (a pre-computed factor: Fornberg weights, mesh connectivity, or a per-cell metric / geometry array) at an out-of-range index resolves per a declared **per-dimension boundary policy** — `periodic` (wrap, `mod1`), `clamp` (edge-extend), or the `error` default (raise `E_TREEWALK_CONSTARRAY_OOB`). This mirrors the grid periodicity honored by a state-variable gather and is normative across bindings; see `CONFORMANCE_SPEC.md` §5.5.5.

The `index` base is a const array in the following cases.

- A `const` node is written inline (`index({"op": "const", "value": [...]}, k)`) or defines the named base.
- The base is a shaped parameter bound to its declared array value or a scalar value broadcast over its shape (§6.3).
- The base is a fixed problem input. This includes arrays supplied through `const_arrays` and fields materialized from a loader or provider for the whole run. Aliases of a fixed input carry the same boundary policy.

An inline literal has no declared boundary policy, so an out-of-range index raises `E_TREEWALK_CONSTARRAY_OOB`. States, computed array expressions, and fields refreshed during integration use the ordinary gather rules. In particular, a complete gather of a computed array expression (a `makearray`, a shape operator, a `broadcast` or other elementwise expression, a `faq`, or a gather from one of these) at a position outside its extent MUST read the zero ghost, `0`, as a state or observed gather does (`CONFORMANCE_SPEC.md` §5.5.5); it never raises `E_TREEWALK_CONSTARRAY_OOB`. `tests/conformance/array_expression_forms/fixtures/makearray_past_extent.esm` pins a read above and below a `makearray`'s extent, and `computed_array_past_extent.esm` beside it reads of other computed arrays. Each index is checked against its own dimension, so `index(A, 4, 1)` on a 3×2 const array is out of range even when its flattened offset is inside the array.

*Only a read that happens can fault (normative).* An out-of-range const-array read raises `E_TREEWALK_CONSTARRAY_OOB` only for a cell whose evaluation actually takes it. A read in the branch of an `ifelse` that the condition does not select for that cell, or in a `faq` term that the node's `filter` excludes, is never performed and never faults, under every compiler. The same read in a branch or term that IS taken raises the error exactly as an unguarded read does. The guard is how a document says "this neighbour does not exist here" (`ifelse(i > 1, c[i-1], 0)`), so a binding that evaluates both branches eagerly, or every term before filtering, rejects a correct document. See `CONFORMANCE_SPEC.md` §5.5.5.

*An arrayed observed's reads happen over its whole range (normative).* An arrayed observed materializes into a buffer its consumers index (§6.3.1), so it is evaluated at every element of its range, and the reads in its definition happen for every element whether or not a consumer reads it. A guard protects only the reads in the branch it selects within its own expression: a guard in a consumer of a separately defined arrayed observed does not protect the observed's own reads, and an out-of-range read there raises `E_TREEWALK_CONSTARRAY_OOB` exactly as an unguarded one. The same holds for an operation whose out-of-domain behavior is binding-defined (`acosh`, `atanh`, `asin`, `acos`, `gamma`, `loggamma`, §4.2): a binding that raises for it raises for every element of the observed's range. A document that wants a read protected writes the guard in the observed's own definition. This does not depend on how the definition is written: an elementwise one (`a = q * tbl[n]`, with `q` a whole array, §4.3.4) is evaluated over the whole declared shape, as an aggregation is. `tests/conformance/const_array_gather_bounds/fixtures/guard_in_consumer_data.esm`, `guard_in_consumer_shifted.esm` and `guard_in_consumer_elementwise.esm` pin the fault, and `guard_in_definition_data.esm` the guarded definition.

#### 4.3.4 `broadcast`

`broadcast` applies a scalar operator element-wise to one or more broadcast-compatible arrays. The operator is named in the `fn` field; the operands are in `args`.

```json
{
  "op": "broadcast",
  "fn": "+",
  "args": ["A", "B"]
}
```

**Meaning.** `{ "op": "broadcast", "fn": F, "args": A }` denotes exactly what `{ "op": F, "args": A }` denotes, applied element-wise over the broadcast operands. That equivalence is the whole definition, and it settles the ONE-OPERAND case: a `broadcast` with a single operand applies `fn` **unarily**. `broadcast(fn: "-", [x])` is `-x`, `broadcast(fn: "log", [x])` is `log(x)`, and `broadcast(fn: "+", [x])` is `x` — for the same reason the bare `{"op": "+", "args": [x]}` node is `x`, because `+` is n-ary from one operand. A one-operand `broadcast` MUST NOT be treated as the identity on its operand: that discards `fn`, and a binding that folds `args` through a binary kernel degenerates to exactly that on a single-element list.

The `fn` value must name a **scalar operator** — one whose meaning is a pointwise map from scalar operands to a scalar result: the §4.2 arithmetic (`+ - * / ^`; a single-operand `-` is unary negation, and the deprecated `neg` is rewritten to `-` on load), elementary functions (`exp log log10 sqrt abs sign floor ceil`, the trigonometric and hyperbolic families, `gamma loggamma erf erfc`, `atan2`, `min`, `max`), comparisons (`== != < <= > >=`), logical connectives (`and or not`), and `ifelse`. It may NOT name an op whose meaning is not pointwise — the array/tensor ops (`faq`, `makearray`, `index`, `reshape`, `transpose`, `concat`, and `broadcast` itself) or the form ops (`D`, `ic`, `Pre`, `const`, `true`, `false`, `enum`, `apply_operator`).

**Validation.** A schema-valid `broadcast` node must carry an `fn` naming a scalar operator as defined above, applied to a number of `args` that operator admits under its §4.2 arity (so `broadcast(fn: "min", [x])` and `broadcast(fn: "sin", [a, b])` are rejected for exactly the reason the bare `min(x)` and `sin(a, b)` nodes are). Bindings **MUST emit an `invalid_broadcast_fn` error** when this invariant is violated — including when `fn` is absent, for which there is no default; **loading MUST fail**. An operator name that no binding can resolve must never reach an evaluator, because the failure is otherwise silent.

Broadcasts do not fuse: a nested expression of broadcasts decomposes into primitive broadcast nodes. Runtimes are free to apply their own fusion.

**Broadcast compatibility.** The same rule governs every **array-level expression** — an elementwise operator (arithmetic, elementary function, conditional, comparison) whose operands are arrays, whether spelled with an explicit `broadcast` node or written bare (`{"op": "*", "args": ["w2", "z1"]}`). Two regimes apply, chosen by whether the operands carry **declared index sets**:

1. **Named operands align by index-set NAME.** An operand that is a reference to a variable with a declared `shape` (Section 6.3 — an ordered list of index-set names) carries a *name* for each of its axes, and so does the expression's result: the unknown the array-level equation defines. Alignment is then by name, never by position:

   - The result's index sets are those of the equation's target. An operand whose declared index sets are a **subset** of the result's is broadcast-compatible: it supplies the axes it declares and **replicates** along every result axis it does not. A `["lat"]` operand in a `["lon","lat","lev"]` result contributes the same value to all `lon` and all `lev` positions.
   - **Axis order is immaterial.** A `["lat","lon"]` operand in a `["lon","lat","lev"]` result aligns `lat` to `lat` and `lon` to `lon` — i.e. it transposes. It is never reinterpreted positionally.
   - An operand carrying an index set that is **not** among the result's is **not** broadcast-compatible. It has no axis to align to, so bindings MUST reject the document with the structural diagnostic `array_shape_mismatch` (Section 7). Both shapes are declared, so this is decidable statically and MUST be decided at validation time — it is not a runtime concern and not a warning.

   - **An undeclared result takes the union.** Where the result declares no index sets — a variable declared without a `shape` and defined by a bare equation, or an elementwise subexpression of a larger expression — its index sets are the **union** of its named operands' index sets, in order of first appearance. Operands over disjoint sets give the outer product: with `a: ["lon"]` and `b: ["lat"]`, `k = a + b` spans `["lon", "lat"]` and `k[i, j] = a[i] + b[j]`. Named operands never conflict with each other under this rule; an operand conflicts only with a declared result, by the bullet above. Shape promotion, the elementwise definition lift and the pointwise lift (esm-libraries-spec §4.7.5) all read an expression's index sets by this one rule.

   The name-aligned result is by construction identical, element for element, to the explicit `faq` spelling of the same expression over the result's axes: `{"op":"*","args":["w2","z1"]}` with `w2: ["lon","lat"]`, `z1: ["lev"]` and a `["lon","lat","lev"]` result denotes exactly `sum_{i,j,k} index(w2,i,j) * index(z1,k)` (a full map, contracting nothing). The two spellings MUST agree bit for bit. Positionally flattening the operands into the result's linear layout — padding the shorter one — is **not** conforming: it produces finite, plausible, wrong values.

2. **Anonymous operands align positionally.** An operand with no index sets — the result of a `reshape`, `transpose`, `concat`, or `makearray`, a `faq` whose output indices range over inline intervals, a `const` literal array, or a variable declared without a `shape` that has no index sets by these rules either (a data-fed parameter shaped only by its data, §8.5.1) — names no axes, so there is nothing to align by. Such operands broadcast **positionally**, left-aligned, with the lower-rank operand padded on the **trailing** axes with singletons (the `SymbolicUtils.jl` / Julia convention, not the NumPy one): a `(3,)` operand against a `(1,3)` operand pads to `(3,1)` and the pair broadcasts to `(3,3)`, so `broadcast(+, a, reshape(b,[1,3]))[i,j] = a[i] + b[j]`. Two operands whose extents disagree on an axis where neither is 1 are incompatible. **The rule holds for a whole right-hand side just as for an operand** (ruling 2026-12-23): an array without index sets that is the whole right-hand side of a definition or a derivative broadcasts by position onto the cells the left-hand side writes, so `w ~ X` and `w ~ 1 * X` give the same values. An axis of `X` with one element repeats, whatever its index (`w ~ faq{i in [3,3]}(i)` on five cells is 3 in every cell, and a stepped range of one value is one element too), and trailing axes `X` lacks are padded. Those cells are the whole of `w` under `w ~ …` and `D(w) ~ …`, and the cells its `faq` ranges over, in `output_idx` order, under an indexed left-hand side. An extent that is neither 1 nor the cells' own, or an axis beyond theirs, MUST be refused with `array_shape_mismatch`. (An initial condition sets only the cells it covers, §11.4.3.) A `faq` whose output indices range `{"from": <index set>}` is not anonymous: it names those index sets, in `output_idx` order, and aligns by them under rule 1 like a declared variable, wherever it sits on the value path; so does a variable declared without a `shape` whose bare definition spans index sets ("An undeclared result takes the union" above). Under an indexed left-hand side the axes to align with are those its `faq` writes, each over the index set its range names, else the one the variable declares for that axis; a right-hand `faq` over an index set that is not among them MUST be refused with `array_shape_mismatch`, even where the two sets have one size and both sides use one loop symbol. A `faq` that mixes the two, some output indices over index sets and some over inline intervals, is placed positionally as a whole: an axis over an inline interval is positional even when the others are named, so an interval of one value repeats along its axis, and one of any other length than the result's extent there is refused with `array_shape_mismatch` (as the whole of an initial condition it may set fewer cells, §11.4.3). To put values at chosen cells only, use a `makearray` with `regions` (§4.3.2).

An expression mixing the two regimes aligns each operand under its own: a named operand is placed by name, an anonymous one positionally.

**A scalar declares no index sets**, so it is a subset of every result's and replicates along all of them. That holds for a whole right-hand side too: an equation defining a shaped variable whose right-hand side is a scalar — a literal, a scalar parameter, or an expression that evaluates to a scalar, such as an `ifelse` whose predicate is constant and whose taken branch is scalar — gives that value to every element of the variable's declared shape. A binding MUST NOT let the value's rank replace the declared shape: the variable still has every one of its elements, to readers and to test assertions alike. The same holds for a variable declared **without** a `shape` (the field absent; `shape: []` declares a scalar, which cannot hold an array branch) whose defining expression is elementwise down to an `ifelse` with a scalar condition, one branch an array and the other a scalar: the variable has the array branch's shape whichever branch the condition takes, and the scalar branch gives its value to every element. `X = ifelse(lev < 2, F * 2, 0.0)` with `F: ["cell"]` is a `cell`-shaped array of zeros when `lev >= 2`, not a scalar `0.0`; its rank MUST NOT follow the branch taken (`tests/conformance/native_model_shapes/fixtures/ifelse_mixed_whole_*.esm`). A binding decides that shape at build, before it evaluates anything, from the shapes of the operands on the expression's value path (the elementwise operators and the operands they reach): a variable declared with a `shape` has that shape; a variable declared without one and defined by a bare equation has the shape its defining expression has by these same rules; an `index` whose subscripts are all scalars, and a `faq` with no output indices, are scalars whatever they read, so a table lookup — `days_in_month = index(const [31, 28, 31], m)`, or an `interp.linear` expansion — is a scalar operand (`tests/conformance/native_model_shapes/fixtures/ifelse_gathered_scalar_*.esm`); a number is a scalar however it is written, as a literal or as a `const` node whose value is a number (a unit-bearing constant, §4.8.5), and so are `true` and `false`, so a calendar field such as `hour(t)` or `month(t)` from `esm:std/calendar.esm`, whose body compares against such constants, is a scalar operand (`tests/conformance/native_model_shapes/fixtures/ifelse_calendar_scalar_*.esm`); and a data-fed parameter declared without a `shape` and given none by a `param_to_var` target (§8.5.1) has the shape of the data bound to it, which the build reads from that data, so `X = ifelse(lev < 2, F * 2, 0.25)` with such an `F` whose data has three elements is a three-element array of `0.25` when `lev >= 2`. The variable's shape is that of the arrays on the value path, the union of their index sets when they differ (the bullet "An undeclared result takes the union" above). Where the value path passes through any other operator, which consumes its operand whole (a gather with an array subscript, a `faq` with output indices, a shape op), the rule does not apply.

These rules apply only where element correspondence is what the expression *means* — that is, under the elementwise operators. Every other op consumes its operands whole under its own contract: `faq` and `makearray` name their axes, `index` gathers, the shape ops of Section 4.3.5 restructure, and the relational and geometry ops (Section 4.2) may return a result of an entirely unrelated shape.

#### 4.3.5 `reshape`, `transpose`, `concat`

**`reshape`.** `args[0]` is the array; `shape` is the target shape. Each entry of `shape` is an integer (concrete length) or a string (a symbolic length reference — resolved at runtime against the domain or operand shapes). The total number of elements must be preserved.

```json
{ "op": "reshape", "args": ["A"], "shape": [1, 9] }
```

**`transpose`.** `args[0]` is the array. The optional `perm` field gives the axis permutation as a list of 0-based axis indices. If `perm` is omitted, the convention is to reverse the axes (classic matrix transpose for 2D).

```json
{ "op": "transpose", "args": ["A"], "perm": [1, 0] }
```

**`concat`.** Concatenates the operand arrays along `axis` (0-based). All operands must have identical shape on every axis other than `axis`.

```json
{ "op": "concat", "args": ["A", "B"], "axis": 0 }
```

#### 4.3.6 Out of Scope

The following are intentionally *not* represented in the schema:

- Custom user-defined reduction operators (only `+`, `*`, `max`, `min` are supported).
- Sparsity patterns and structured-array metadata — these are runtime concerns.
- Broadcast fusion — handled by the runtime, not the serialization.
- The `term` optimization hint on `SymbolicUtils.ArrayOp` (a pre-computed array-valued form used to short-circuit codegen). It is an optimization cache, not part of the mathematical semantics, and is recomputed at load time.

### 4.4 (Removed at 2.0.0: closed function invocation)

The `fn` op and its closed function registry are removed (§4.2, "Removed ops"). A
calendar field or an interpolation is a standard-library definition (§9.7.1), imported
into the component and applied by name:

```json
"operator_imports": [{ "ref": "esm:std/calendar.esm", "only": ["day_of_year"] }],
...
{ "op": "apply_operator", "args": [], "name": "day_of_year", "bindings": { "t": "t_utc" } }
```

### 4.5 Enum References (`enum`)

The `enum` op resolves a file-local symbolic name to its declared integer. It is the spec's mechanism for cross-binding-portable categorical lookups: authors keep human-readable names in the source file (`"summer"`, `"deciduous_forest"`), while bindings only ever see the resolved integers downstream of load.

Fields:

- `op`: `"enum"`.
- `args`: a 2-element array `[enum_name, symbol]`, both JSON string literals (not sub-expressions). `enum_name` MUST match a key in the top-level `enums` block (Section 9.3); `symbol` MUST match a key declared under that enum.

**Semantics.** Lowered at load time to the corresponding integer constant — any integer, negative, zero or positive — equivalent to a `{"op": "const", "value": <integer>}` node. Bindings MUST reject references to undeclared enums or undeclared symbols within an enum at load time, with diagnostic codes `unknown_enum` and `unknown_enum_symbol` respectively.

**Example — categorical index into a tabulated coefficient array:**

```json
{
  "op": "index",
  "args": [
    "r_c_table",
    { "op": "enum", "args": ["land_use_class", "deciduous_forest"] },
    { "op": "enum", "args": ["season", "summer"] }
  ]
}
```

After load this lowers to `{"op": "index", "args": ["r_c_table", 3, 3]}` — the bindings see only integers and never need to know the symbolic vocabulary.

### 4.6 Scoped References

Variables are referenced across systems using **hierarchical dot notation**. Systems can contain subsystems to arbitrary depth, and the dot-separated path walks the hierarchy from the top-level system down to the variable:

```
"System.variable"              →  variable in a top-level system
"System.Subsystem.variable"    →  variable in a subsystem of a top-level system
"A.B.C.variable"               →  variable in A → B → C (nested subsystems)
```

The **last** segment is always the variable (or species/parameter) name. All preceding segments are system names forming a path through the subsystem hierarchy. For example:

| Reference | Meaning |
|---|---|
| `"SuperFast.O3"` | Variable `O3` in top-level model `SuperFast` |
| `"SuperFast.GasPhase.O3"` | Variable `O3` in subsystem `GasPhase` of model `SuperFast` |
| `"Atmosphere.Chemistry.FastChem.NO2"` | Variable `NO2` in `Atmosphere` → `Chemistry` → `FastChem` |

**Resolution algorithm:** Given a scoped reference string, split on `"."` to produce segments `[s₁, s₂, …, sₙ]`. The final segment `sₙ` is the variable name. The preceding segments `[s₁, …, sₙ₋₁]` form a path: `s₁` must match a key in the top-level `models` or `reaction_systems` section — the two maps share one namespace, so a model and a reaction system never share a key (§4.9.1.4) — (a `data_sources` entry is not a component and never appears in a scoped reference), and each subsequent segment must match a key in the parent system's `subsystems` map. The one exception is the instance scope of an operator model (§6.4, "Intermediate equations"), which only the flattened system has. There is **no depth limit**, and a resolver MUST walk every segment — see §4.9.2 for the two-segment shortcut this rules out.

**References inside a component.** A reference written in any expression a component carries is read by its **first segment**, and the rest of the document is never consulted to choose the reading. This covers its equations, its variables' `update` expressions (`when`, `expression`, `unit_conversion`) and bounds (`lb`, `ub`, §6.3.2), its events and its `guesses` (Q-150 ruling 2026-12-21): every one of them is read in the scope of the component that carries it, which for a variable's own fields is the component that declares the variable:

- A **bare reference** (no dot) names a variable the component itself declares.
- A dotted reference whose first segment is a key of the component's own `subsystems` map is **relative to the component**: the walk starts at that subsystem, and the reference names a variable of it or of its subsystems. When the rest of the path is not declared there, the reference does not resolve (`unresolved_scoped_ref`), even if the same dotted path read from the top level would.
- Any other dotted reference walks from the top level, as above.

A resolver MUST NOT fall back to the top level for a reference whose first segment is a local subsystem key. So in a model `A` with a subsystem `B` declaring `m`, next to a top-level model `B` declaring `k`, the reference `B.k` written in `A` is `A.B.k`, which is undeclared: it does not fall back to the top-level `B.k`. To reach the top-level `B` from inside `A`, rename one of the two. `tests/invalid/scoped_ref_local_head_no_fallback.esm` pins the rule (`unresolved_scoped_ref` at the equation side, `/models/A/equations/0/rhs`).

In coupling entries, all references must be fully qualified from the top-level system name.

### 4.7 Subsystem Inclusion by Reference

Subsystems can be defined inline (as described in Sections 6 and 7) or included by reference from an external ESM file. A reference is an object with a `ref` field containing a local file path or URL, and optionally a `bindings` field closing the referenced document's metaparameters (§9.7.6):

```json
{
  "subsystems": {
    "Atmosphere": { "ref": "./atmosphere.esm" },
    "Ocean": { "ref": "https://example.com/models/ocean.esm" },
    "Land": {
      "variables": { ... },
      "equations": [ ... ]
    }
  }
}
```

In the example above, `Atmosphere` and `Ocean` are included by reference while `Land` is defined inline. Both forms can be freely mixed within the same `subsystems` map.

A subsystem may be a child **model** or a child **reaction system**. A `data_sources` entry is NOT a subsystem: it is ingest configuration rather than a component, and a model reaches it through a parameter whose `update` names it (§5.4, §8). Reprojection and regridding of a data-fed parameter remain the owning model's concern, expressed as ordinary coupling expressions (§8.6).

**Reference format:**

| Form | Example | Resolution |
|---|---|---|
| Relative path | `"./atmosphere.esm"` | Resolved relative to the directory of the referencing file |
| Absolute path | `"/models/atmosphere.esm"` | Used as-is |
| HTTP/HTTPS URL | `"https://example.com/models/atmosphere.esm"` | Fetched from the network |
| Standard library | `"esm:std/solar.esm"` | The binding's bundled copy of the standard library (below) |

A referenced file may be a Markdown (`.md`) or Typst (`.typ`) source document as well as JSON; its extension says which (§1.2.1).

A ref MAY contain `${VAR}` tokens (e.g. `"${ESD_ROOT}/grids/cartesian_uniform_1d/stencils/upwind1_D_interior.esm"`), expanded from the loader's environment **before** the resolution above — the mechanism for referencing a sibling library repository checked out at a deployment-chosen path. Expansion is an **OPTIONAL** capability, on the same footing as URL refs: only the braced `${VAR}` form is expanded (not bare `$VAR`); an **unset** variable is left literal, so the ref fails to resolve with the ordinary unresolved diagnostic (`operator_import_unresolved` / `coupling_import_unresolved` / the subsystem-ref error) rather than misresolving; and a binding without the capability treats `${VAR}` as a literal path segment, i.e. the same clean unresolved failure. The variable name is a C-identifier (`[A-Za-z_][A-Za-z0-9_]*`); a `${...}` whose contents are not one is an ordinary path segment, like a bare `$VAR`. Expansion applies equally to subsystem refs, template-import refs (§9.7.2) and coupling-import refs (§10.10). Current bindings: **Julia**, **Python**, **Rust**, **TypeScript** and **Go** all expand `${VAR}` in all three mechanisms. Because expansion feeds resolution, an expanded relative ref anchors against the referencing file's directory and an expanded absolute/URL ref is used as-is. A `data_sources` entry's `source.url_template` reuses this section's *path* resolution rule but **not** its `${VAR}` capability: §8.2.1 makes relative resolution REQUIRED of every binding and refuses `${VAR}` outright, because an optional capability there would decide where a document's data comes from differently in different bindings.

**Standard-library references (normative).** A ref of the form `esm:std/<file>.esm` names a file of the **standard library**, the top-level `lib/` directory of this specification's repository (`docs/content/standard_library.md`). It resolves, at load, to the copy of that file the binding bundles inside its own published package. Each binding release bundles the `lib/` of the specification revision it implements, so the library a document reaches this way is the one that ships with the format version the binding implements; a library file declares its own `esm` and is held to it like any referenced file (below). Unlike URL refs and `${VAR}` expansion, the form is a **REQUIRED** capability of every binding, at every site that accepts a §4.7 ref: subsystem refs at both mount forms, definition imports (§9.7.2) and coupling imports (§10.10). It needs no network access and does not depend on where the referencing file lives, so a document anywhere on disk, or one loaded from a string with no base, can write `{"ref": "esm:std/interp.esm"}`. The rules:

1. **The `esm:` scheme is reserved.** A ref that begins with `esm:` is a standard-library ref. It is never resolved as a relative path, an absolute path or a URL, whatever the referencing document's own location (a URL-loaded document included).
2. **Names.** `<file>` is a single path segment naming a file of the bundled library. A name the bundle does not contain (`esm:std/nope.esm`), and every other spelling under the scheme (`esm:std/sub/x.esm`, `esm:std/../x.esm`, `esm:other/x.esm`, `esm:interp.esm`), fails with the mechanism's ordinary unresolved diagnostic: `operator_import_unresolved` for a definition import, `coupling_import_unresolved` for a coupling import, and the subsystem-ref resolution error (`unresolved_subsystem_ref`) for a mount.
3. **No `${VAR}` expansion inside the form.** The standard-library test is applied to the ref as authored, and expansion never runs on a ref that passes it: `esm:std/${LIB}.esm` names the file `${LIB}.esm`, which the bundle does not contain, so it is unresolved. A ref that does not begin with `esm:` is expanded as above; if the expansion begins with `esm:`, the result is a standard-library ref too, since the scheme is never a path.
4. **Identity.** For cycle detection the identity of a bundled file is its `esm:std/<file>` string. A bundled file is never the same file as an on-disk one, including the `lib/` directory of a repository checkout.
5. **Refs inside a bundled file resolve among the bundled files.** A relative ref in a bundled file (`calendar.esm`, `./calendar.esm`) names its sibling `esm:std/calendar.esm`, so a library file importing `calendar.esm` works from the bundle exactly as it does in the repository (`lib/solar.esm` writes the import as `esm:std/calendar.esm`). A relative ref that leaves the library directory or names a file the bundle does not contain is unresolved. An `esm:` ref inside a bundled file resolves as anywhere else.

The authored `ref` round-trips verbatim; the bundle location is loader state, never a wire field. Current bindings: all five bundle `lib/` and resolve the form in all three mechanisms (Julia `pkg/EarthSciAST.jl/data/lib/`, Python `earthsci_ast/data/lib/`, Rust `src/stdlib/` via `include_str!`, TypeScript a generated module `src/stdlib-bundle.ts`, Go `pkg/esm/stdlib/` via `embed`); `scripts/sync-lib.sh` writes every copy from `lib/` and its `--check` mode fails CI when one drifts. `tests/conformance/stdlib_refs/` pins the form.

**URL (remote) references are an OPTIONAL binding capability.** Fetching `http(s)` refs is not required for conformance. A binding without remote support MUST reject a URL ref **cleanly** with the existing unresolved diagnostics — `operator_import_unresolved` for a definition import (§9.7.2), the subsystem-ref resolution error here — never by silently skipping or misresolving it. A binding that does support URLs MUST treat a URL-loaded document as the base for that document's own relative refs: they resolve by URL joining against the document's URL directory (RFC 3986 relative resolution over the forms above), and cycle detection treats URL identity **canonically** (dot segments removed, relative spellings joined against the base before comparison). Current bindings: **Julia** supports URL refs for both subsystem refs and template imports, including URL-base joining of nested relative refs and canonical-URL cycle detection; **TypeScript** fetches remote subsystem refs and URL-base joins the relative mount refs inside a URL-loaded document, with canonical-URL cycle detection, but rejects remote template-library imports (and a relative template import inside a URL-loaded document) with `operator_import_unresolved`; **Rust** rejects remote refs in both mechanisms; **Python** fetches both and URL-base joins the relative mount refs inside a URL-loaded document, but not yet its relative template imports; **Go** fetches both, but does not yet URL-base join relative refs inside a URL-loaded document (such refs fail as unresolved).

**Referenced file requirements (model or reaction-system subsystems):**

- The referenced file must be a valid ESM file (with `esm` version and `metadata` fields).
- **Each file is held to its OWN declared `esm` version.** Every version gate in this specification (`const_units_version_too_old`, `faq_version_too_old`, `solver_version_too_old`, …) applies to the file that contains the gated construct, judged against that file's own `esm`, before or apart from resolution. Mounting a file that declares a newer version is fine: a 1.0.0 document may mount a 1.2.0 subsystem whose expressions carry unit-bearing `const` nodes, and neither file is rejected. A gate MUST NOT be applied to the resolved document against the mounting file's version, which would make a valid file invalid only because something mounted it. `tests/valid/version_gate_older_mounts_newer.esm` (1.0.0) mounting `tests/valid/version_gate_newer_leaf.esm` (1.2.0) pins this. An operator library imported by `operator_imports` is such a file too: a 1.1.0 library whose definition body carries a unit-bearing `const` is rejected with `const_units_version_too_old` whatever the importing document declares (`tests/invalid/version_gate_library_older_const_units.esm`). The converse holds too: a newer file does not make an older file it mounts legal, so a 1.1.0 or 1.2.0 document mounting a 1.0.0 file that carries a unit-bearing `const`, or a top-level `solver` block, is rejected (`tests/invalid/version_gate_newer_mounts_older_const_units.esm`, `tests/invalid/version_gate_newer_mounts_older_solver.esm`). A file's own version is its declared `esm` as raised by the `aggregate` normalization (§4.3.1, the 1.1.0 floor): every gate other than `faq_version_too_old` reads the raised version, in every binding and whether or not the file mounts anything. Two gates are checks on the root alone and are not applied to a mounted file: `solver_external_version_too_old` and `solver_time_span_version_too_old` (§2.2.6, §2.2.7 "Mounting"). A mounted file's `solver` block is still held to `solver_version_too_old` against that file's own version, although the block itself does not cross the mount edge.
- It must contain exactly one top-level model or reaction system and must NOT carry a `"kind"` field (absence of `"kind"` identifies a subsystem file). That single component is used as the subsystem definition. Because the file is single-component, no fragment selector is required.
- A file whose sole top-level component is `data_sources` is a valid ESM document — a **source-catalog file** — but it is NOT referenceable as a subsystem: a data source is ingest configuration, not a component. Sharing one across documents is a matter of the catalog file being read, not of it being mounted.
- The subsystem key in the parent file determines the subsystem's name, not any name in the referenced file.

**Save-time version floors (normative).** Mounting lets a loaded document contain a construct its own declared `esm` does not admit: once the 1.2.0 leaf above is inlined, the 1.0.0 document that mounts it carries a unit-bearing `const`, and writing it out as 1.0.0 would produce a file `const_units_version_too_old` rejects. When an implementation saves a document that contains a construct in this table and declares an `esm` below that construct's floor, it MUST write `esm` as the floor:

| Construct in the saved document | Floor | Gate it satisfies |
|---|---|---|
| a `faq` node | 1.1.0 | `faq_version_too_old` (§4.3.1) |
| `units` on an expression node (a unit-bearing `const`) | 1.2.0 | `const_units_version_too_old` (§4.8.5) |
| `lb` or `ub` on a variable | 2.1.0 | `variable_bounds_version_too_old` (§6.3.2) |
| a `gamma`, `loggamma`, `erf` or `erfc` node | 2.6.0 | `special_function_version_too_old` (§4.2) |
| an `lb` or `ub` in the expression form (an object) | 2.7.0 | `variable_bounds_version_too_old` (§6.3.2) |
| `placeholder` on a model | 2.8.0 | `placeholder_version_too_old` (§6.4) |

When more than one applies, the highest wins. The version is never lowered: a document that already declares a version at or above every floor that applies is saved with its declared version. The floors apply to what is saved, not to what is loaded, so loading need not raise the declared version; a binding that reports the authored version after load and one that reports the raised version are both conformant. The §9.6.4 rule 8 definition stamp (0.9.0) is a floor of the same kind. Current bindings: all five apply all six floors on save. `tests/conformance/round_trip/manifest.json` pins them with each fixture's `saved_esm`: `tests/valid/version_gate_older_mounts_newer.esm` saves as 1.2.0.

**Two mount forms, one mechanism.** A `ref` object is admissible at two attachment points: a `subsystems.<k>` entry (above), and a **top-level `models.<k>` / `reaction_systems.<k>` entry** — the schema gives each of those blocks `oneOf [<component>, SubsystemRef]`. The second form mounts the referenced component as a *top-level system* of the assembling document, under the map key, which is what lets a coupled document name its components by file and have its `coupling` endpoints (`<key>.<var>`) resolve with no rewriting. **The two forms differ only in where the mounted component lands.** Everything else this section states applies to both identically: the reference formats and `${VAR}` expansion, the single-component requirement and the `model` / `reaction_system` selector, `bindings` (§9.7.6 site 3), the §9.7.10 edge injection, the resolution-timing rule — **and the index-set merge below**. Two mount forms that merged different things would make an assembly's meaning depend on which attachment point the author happened to pick; a binding MUST NOT make them differ. Current bindings: all five mount a top-level `models.<k>` ref, and all five run the edge pipeline below at both forms, closing and folding the leaf at the mount. All five also mount the top-level `reaction_systems.<k>` form. Its entry is a `{ref}` stub when it carries a `ref` and no `species`, and its selector, for a leaf declaring several reaction systems, is `reaction_system`. It runs the same edge pipeline as `models.<k>`, closing and folding the leaf at the mount, merging its `index_sets` and applying `index_set_rename`. A leaf with no reaction system, a leaf with several and no selector, and a selector naming a reaction system the leaf does not declare are each `unresolved_subsystem_ref` at `/reaction_systems/<k>`. `tests/conformance/toplevel_reaction_system_ref/` pins the form. A binding that does not implement a mount form MUST refuse the entry with `mount_form_unsupported` (§9.6.6) at its pointer rather than load it as an empty or unresolved component; no current binding leaves a form unimplemented. A `size` naming something the leaf does not declare **merges symbolically** and is closed by the mounting document's own §9.7.6 close. A mount edge is not the last scope that could close the name: the leaf's `index_sets` merge into the mounting registry immediately afterwards, so an axis this leaf cannot size travels up rather than failing at the edge — §9.7.6 site 5's "a metaparameter an edge leaves unbound ... is closed at some enclosing document's close", applied to the axis the name sizes. This holds whatever §9.7 machinery the leaf carries. It MUST NOT depend on whether the leaf happens to declare `metaparameters`, or to import an operator library: a component's shape is not allowed to stop resolving because a shared expression was factored into a library it imports and never calls. A ROOT document has no enclosing scope, so there a still-open `size` is `metaparameter_unbound` as before. One binding cannot yet carry the symbolic half: **Julia** at a `subsystems.<k>` mount merges on its TYPED registry, whose `IndexSet.size` is `Union{Int,Nothing}`, so a still-symbolic axis aborts that mount with a raw language-level error rather than a diagnostic (**Go**'s typed registry, which had the same defect at both forms, now carries an unfolded `size` verbatim through parse → emit).

**The loader-API bindings reach the leaf at BOTH mount forms.** As part of closing the referenced document (§9.7.6 site 3), a mount edge seeds the leaf's close with the loader-API bindings (site 4) **filtered to the names the leaf DECLARES**; explicit edge `bindings` win over that backfill. The filter is load-bearing in both directions. Forwarding a name the leaf does not declare would raise `operator_import_unknown_name` against a leaf that never asked for it; forwarding the mounting document's own declared **defaults** — which are its site-5 close, not a binding on anything it mounts — would let an assembler's unrelated metaparameter silently resize a leaf axis the edge never bound, and would give a different answer from the one the same leaf gets at the other mount form. A binding that applies the backfill at one attachment point and not the other makes a discovered `extent` (§8.9.4) size a top-level-mounted leaf from the data and a subsystem-mounted leaf from its placeholder default, which is a silent wrong answer rather than a diagnostic, and is exactly what "a binding MUST NOT make them differ" forbids. The backfill travels with the whole mount walk, so a leaf mounted several edges down, at either form, gets the same site-4 seeding — filtered to what IT declares — that the first edge got.

**Mounting an assembly (normative).** A mounted document may itself be an *assembly* — one whose own `models.<k>` entries are `{ref}` mount edges. The top-level form lands its component as a top-level system of the assembling document, and a top-level system is exactly what that form mounts, so **the mount forms compose**: a referenced document's own mount edges MUST be resolved, in that document's directory and against that document's own registry, before its single top-level system is extracted and before its `index_sets` merge upward. This is required at BOTH attachment points, because which point mounted a file cannot change what that file *is*; a binding that resolves only one level deep extracts the leaf's unresolved `{ref}` edge and splices it in where a component belongs, which is a silently malformed document rather than an error. Chains of any depth compose. Cycle detection MUST be path-scoped — pushed when an edge is entered and popped when it is left — so the same component file may be mounted under several keys, and only a cycle along the current resolution path is an error; the diagnostic MUST name the cycle rather than recursing without bound. Current bindings: all five compose at both forms, over local refs. A remote (`http(s)://`) reference to an assembly is out of scope for **Julia**, whose top-level inliner reads its targets from the filesystem.

**Index-set merge (mirrors §9.7.5).** A referenced subsystem file's top-level `index_sets` merge into the importing **document's** document-scoped registry at resolution time — **at either mount form**, a `subsystems.<k>` ref or a top-level `models.<k>` ref — after the referenced document's metaparameters are closed and folded (a subsystem edge's `bindings` bind first, then defaults — §9.7.6 site 3). Deep equality covers every field of the declaration, an interval's `records` flag (§8.5.1) included: `"records": true` against an absent or `false` `records` is `subsystem_index_set_conflict`, while `"records": false` and an absent `records` are one declaration and merge. The same holds at the §9.7.5 operator-import merge (`operator_import_index_set_conflict`).

*When the merge happens, and what folds (normative).* The merge runs **after the MOUNTING document's own §9.7.6 close** — §9.7.6 site 3's "the mounting document closes its own metaparameters before its refs resolve", and "Ordering within load"'s "subsystem refs resolve post-close". A binding MUST NOT merge before that close. Two steps follow from it, and both are REQUIRED. First, the incoming contribution is **folded against the mounting document's already-closed metaparameter environment** before it is compared: a `size` the leaf could not close names something the mounting document declares, and §9.7.6 site 5 closes it there, so by the time it lands "the mounted form is fully concrete when it splices in". A `size` whose free names that environment does not supply either stays symbolic rather than being an error — an enclosing scope is not obliged to close a name the assembly never declared. Second, the deep-equal comparison happens **on the folded forms, not the authored ones**. Comparing an unfolded contribution against a registry the close has already folded rejects two declarations that say the same thing: an assembly and the leaf it mounts that both declare `NLEV: 40` and `lev: {size: "NLEV"}` would collide with themselves, and restating a leaf's axis with the concrete number it folds to would be an error while restating it verbatim was idempotent — the more concrete spelling refused. Folding first removes both.

*Which environment it folds against (normative).* **A merge folds against the closed metaparameter environment of whatever registry it lands in.** That registry is not always the root's. A mounted leaf resolves as a complete document at its own edge, so the axes ITS own nested mounts contribute land in the LEAF's registry and fold against the LEAF's closed environment — its declared `default`s overlaid with that edge's `bindings` (§9.7.6 site 3), read before its `metaparameters` block is consumed. Only what merges into the mounting document's own registry folds against the mounting document's environment. The rule matters wherever the same metaparameter NAME is declared at two depths: an assembly that declares `n_lev: 9` for its own use, mounting a leaf that declares `n_lev: 4` and mounts a component sizing an axis `"n_lev"`, gets that axis at **4** — the leaf owns the mount that contributed it, so the leaf's close is the one that speaks. Folding it against the assembly's environment instead would let an unrelated same-named metaparameter one level up silently resize an axis the leaf owns, which is the same failure §9.7.6 site 4's declared-names filter exists to prevent for `bindings`. The two environments coincide only at depth zero, and getting it wrong is SILENT: a nested axis sized by a name only the leaf declares stays symbolic when it is folded against the root's environment instead, and then either travels up unfolded or is closed at the wrong value by a same-named metaparameter the assembler happens to declare.

*Names travel differently from sizes, and deliberately so.* An enclosing mount edge's `index_set_rename` MUST NOT rename an axis contributed only by a component the LEAF itself mounts ("Mount-edge index-set renaming" below), yet the enclosing scope DOES close such an axis's `size`, by the paragraph above. That asymmetry is intended: a name is authored vocabulary and belongs to whoever wrote it, so an outer edge renaming a nested contribution would rewrite a word the outer author never chose; a `size` is a value, and §9.7.6 site 5 explicitly chains an unbound one upward to "some enclosing document's close". The two are different kinds of thing reaching across the same edge, and only one of them is the enclosing document's to decide. Deep-equal redeclaration is idempotent; a non-equal collision — the same name reaching the registry with a different definition, e.g. a mounted mesh file whose `cells` size disagrees with the importer's declaration — is a load-time error, `subsystem_index_set_conflict` (§9.6.6). This is what makes the mounted-mesh pattern sound: the importing model's variables may be shaped over the mesh file's axes without redeclaring them, the mesh file stays the source of truth for its own sizes, and a disagreement between an importer's declaration (or another mounted file's) and the mesh fails loudly at load instead of silently resolving against whichever declaration the binding happened to keep. The merge composes transitively: a mounted file's registry already contains whatever its own refs — of either form — merged in. One diagnostic serves both forms: a collision at a top-level `models.<k>` mount is `subsystem_index_set_conflict` too, not a second code.

**Mount-edge index-set renaming (`index_set_rename`).** Because the registry is document-scoped, two mounts that independently use the same axis name at different lengths — a 59-layer atmospheric column and a 4-layer soil column both over a `lev` axis — collide, and no leaf-side edit can express *one* component mounted twice at two resolutions. A mount edge therefore carries an OPTIONAL `index_set_rename` map, index-set name → importer-visible name, that translates the mounted document's axes into the mounting document's vocabulary at load. It is the §9.7.7 renaming mechanism at a component-mount edge, restricted to index sets — the only declaration kind that crosses a mount into document scope (definitions are component-local, §9.6.3 constraint 4; metaparameters are closed at the mount by `bindings`, §9.7.6 site 3; variables are namespaced by the mount key, §4.6). Design history: `docs/content/rfcs/mount-edge-index-set-renaming.md`.

*Edge pipeline (normative).* For one mount edge, in order: (1) the referenced document resolves in its OWN scope — **its own nested `{ref}` mounts first** (each running this same pipeline at its own edge, so the fixpoint below sees the components the leaf mounts, exactly as a standalone load of that file would), then its `operator_imports` (with *their* §9.7.7 renames), this edge's `bindings` and §9.7.10 injection, its metaparameter close and fold, its §9.7.5 index-set merge, and the §9.6.3 fixpoint — i.e. §9.7.6 site 3's "resolved as a complete document at the mount", verbatim; (2) `index_set_rename` applies to that resolved document as ONE simultaneous substitution (swaps are well-defined; chains do not cascade), over the axes the referenced document itself declares and imports — naming one that reached its registry only through one of the nested mounts in step (1) is `subsystem_index_set_rename_unknown_name`, per the per-edge rule below; (3) the renamed `index_sets` merge into the mounting document's registry under their post-rename names, deep-equal-or-error exactly as above, and the component splices in. Consequently the map's KEYS speak the **mounted document's own post-resolution vocabulary** — the axis names a standalone load of that file would show — exactly as §9.7.7's `rename` speaks the target's export vocabulary. A leaf that itself imported a grid library under `prefix: "g"` is mounted with `{"g.lev": "soil.lev"}`. Renaming is **per edge**: step 2 covers what THIS referenced document declares and imports, and an axis reaching the registry through a mount *nested inside* the referenced document is renamed (or not) at that nested edge, by its own `index_set_rename`. Renames therefore compose down the reference DAG by composition, never by cascade, and no binding has to decide whether a nested contribution belongs to the inner or the outer edge.

*Vocabulary and reach are different questions (normative).* The per-edge rule above settles which names this edge **may** rename. It does not settle how far a rename it does make **reaches**, and the two must not be collapsed into one test.

- **Vocabulary** is decided by where the name comes from. Only the axes the referenced document declares itself or brings in through its own `operator_imports` are in this edge's map. A name that reached the referenced document's registry ONLY through a mount nested inside it is not, however shallow that nested mount is, and naming it here is `subsystem_index_set_rename_unknown_name` — it is the nested edge's to rename.
- **Reach** is decided by the merge. A rename rewrites the WHOLE resolved document, nested content included, because step (3) of each nested edge has already merged a nested contribution with a deep-equal axis of the same name into ONE registry entry. So a leaf that declares `lev` and mounts a component that also declares a deep-equal `lev` is, after its own pipeline, a document with one `lev`; an enclosing edge renaming it to `soil_lev` leaves one registry entry under the new name, and every `shape`, `wrt`, `dim`, `{"from"}` and `coords` key in the mounted subtree speaks it. Renaming only the half the leaf spelled itself would leave the mounted subtree naming an axis its own registry no longer holds.

The two cases are told apart by name, not by position: a name in both the referenced document's own vocabulary and a nested mount's is the second case (one axis, renamed everywhere); a name in the nested mount's alone is the first (not this edge's to rename). A nested contribution that is NOT deep-equal to a same-named axis of the document that mounts it never reaches either case — it is `subsystem_index_set_conflict` at the nested edge's own merge.

*Transitivity (normative occurrence sites).* A mount-edge rename rewrites the declaration key AND every reference to the old name inside the mounted document. The list is §9.7.7's — `index_sets` registry key; `of` parent lists of ragged/derived definitions; `{"from": <name>}` references; the axis-naming scalar fields `wrt`, `dim` and `integral`'s `var`, plus an `integral` `lower`/`upper` bound that is a **bare string naming a renamed index set**; `where` `shape` constraint entries (§9.6.1); and a `faq` `join` clause's `on` key-column entries, each rewritten **iff** it is a key of this edge's map (a loop symbol or a data column is left as spelled) — plus the three sites that exist only because a mount carries a whole component rather than a set of declarations: **`ModelVariable` / `Parameter` `shape` entries**, **`Assertion.coords` KEYS** (§6.6.5), and **`DataSourceSelectAxis.gated_by`** (§8.9.2). Never rewritten: `from_faq` and expression-node `id` (node identities, not axis names); a ragged set's `offsets` / `values` / `member_factor` (keyed-factor variable names — §9.7.7's `rebind` domain); `faq` `output_idx` entries, `ranges` KEYS and a `join` clause's `syms` (bound index symbols, never index-set names); `coordinates.<k>.source` (a data-array name); and the §9.7.7 protected structural scalars.

*Checks.* A key MUST name an index set of the resolved mounted document, else `subsystem_index_set_rename_unknown_name` — renames never invent names, matching §9.7.7. Targets MUST be dotted identifiers (§9.7.7 grammar), else `operator_import_rename_invalid`; post-rename names MUST be distinct within the edge, else `operator_import_rename_collision`. Identity entries are no-ops; an absent or empty map leaves resolution exactly as it was. The map need not be total — an axis the mount does not name passes through unrenamed, which is what keeps a *deliberately shared* axis (a common mesh, a common vertical coordinate) merging deep-equal across two mounts.

*Where it applies (normative at both mount forms).* `index_set_rename` is a `SubsystemRef` property, so by "Two mount forms, one mechanism" above it is normative at BOTH attachment points — the `subsystems.<k>` edge and a top-level `models.<k>` / `reaction_systems.<k>` `{ref}` — with the same meaning and the same pipeline. That section's rule that a binding MUST NOT make the two forms differ is what makes silence unacceptable here: a binding that cannot yet APPLY the field at a form MUST REFUSE that edge with `subsystem_index_set_rename_unsupported_mount_form` (§9.6.6) rather than mount the leaf under its pre-rename axis names, which is the exact failure this field exists to prevent and would surface later as an unrelated shape or `undefined_index_set` error. Status: every binding applies it at both the `subsystems.<k>` edge and the top-level `models.<k>` `{ref}` — each runs one edge pipeline at both forms, closing and folding the leaf at the mount, so there is a resolved mounted document to rename. Every binding also applies it at the top-level `reaction_systems.<k>` `{ref}`, through the same edge pipeline, so no binding currently raises the refusal code. Every binding defines the code, because the code table is cross-language uniform.

*Round trip.* `index_set_rename` rides on a mount edge, and a mount edge is consumed at load ("after resolution, the in-memory representation is identical to a file with all subsystems defined inline"). Like `bindings` and the §9.7.10 injection on the same edge, it does **not** survive `parse → emit`: the emitted document carries the inlined component with its axes already spelled under the post-rename names, and `emit ∘ load` stays a byte-wise fixed point because the second load has no edge left to rename.

**Lifting a mounted component over index sets (`lift_over`).** A component written over its own axes — a column scheme over `lev` — is mounted into a host whose fields run over more index sets (`[x, y, lev]`) by naming the extra ones on the mount edge: `"lift_over": ["x", "y"]`. The mounted component is then evaluated independently in every cell of the named index sets, which is how column physics runs in a 3-D model. The §10.5 pointwise lift does this for a 0-D component and is triggered by a coupling; `lift_over` is the rank-n generalization and is triggered only by the edge, so the extra axes and their order come from the document, never from the first coupling a binding meets, and a mis-shaped coupling stays `array_shape_mismatch` instead of lifting silently. Design history: issue #865.

*What it denotes (normative).* Let `H` be the edge's `lift_over` list, in order, and `S` a variable's own shape. After the lift:

1. **Variables.** Every variable of the mounted component and of its subsystems, of every type, has the shape `H ++ S`; a scalar has the shape `H`. The `shape` of a `placeholder` (§6.4) becomes `H ++ S` too. A variable declared without a `shape` takes `H` followed by the index sets its definition spans (§4.3.4). A scalar `default` gives its value to every cell. An array `default` over `S` is replicated over `H` when the mounting document declares each lift axis with a size that folds to an integer, and is refused with `lift_over_unsupported` otherwise.
2. **Equations.** Every equation is read at the cell. Its right-hand side becomes a `faq` whose `output_idx` is fresh loop symbols over `H` (each `{"from": <set>}`) followed by the variable's own loop symbols — the right-hand side's own output loops when it is already a `faq` with an output, fresh ones over `S` otherwise. Inside it, every read of a variable of the component is read at the cell: `index(v, s…)` becomes `index(v, q…, s…)`, a bare scalar `v` becomes `index(v, q…)`, and a bare shaped `v` is gathered by index-set name at the cell's loops (§4.3.4). An array-valued `faq` in a value position is gathered at the cell; a reduction (`faq` with no output index) keeps its loops. An `index(E, s…)` whose base `E` is an expression that reads the component is `E` with the cell's inputs, indexed by `s…` on `E`'s own axes: `E` is read as an array at the cell, a variable `v` as `index(v, q…, s…)`, an array-valued `faq` keeping its output loops with its body read at the cell, a `makearray` keeping its regions with each value read at the cell, and any other elementwise operation (arithmetic, `ifelse`) keeping its op, with each array operand read as an array at the cell and each scalar one read at the cell. An elementwise operation may be read operand by operand without building an array at the cell, provided the rewrite preserves operand alignment, singleton broadcasting, and the computed result's zero ghost (§4.3.3). Reductions, gathers and causal recurrences (§4.3.1.1) over the component's own axes therefore stay inside one column, and a recurrence's self-read has lag 0 on every lift axis. A `D(x)` equation takes the pointwise lift's form (esm-libraries-spec §4.7.5): the derivative of `index(x, q…, ℓ…)` inside the same `faq`. A `makearray` that is a whole right-hand side gains the region `[1, size]` for each lift axis in front of each of its regions, and each region value is read at the cell; a scalar region value (a reduction, say) is lifted there only over a region that is one element on each of the variable's own axes. An array-valued region value is placed by §4.3.2's rule, the same one an evaluator places it by: a value of the region's rank covers its axes in order, a literal output index (`1`) counting as an axis, and a value of lower rank covers the region's non-singleton axes in order; a literal or an omitted axis is the region's one position there. A value that fits neither way is refused with `lift_over_unsupported`. A `makearray` nested inside a larger expression is anonymous, so it is read positionally at the result's own loops: the element at the cell is the value of the last region containing it (§4.3.2's overwrite rule), a region value `faq` read at the cell's offset within its region, an element no region covers 0. (An implementation may spell that as a chain of `ifelse` on region membership; every element is computed by the same arithmetic as before the lift.)
3. **References.** The mounted component is lifted with its definition references expanded (§9.6.4 rule 2: a reference denotes its expansion), so that a definition body's `index` of an array-role parameter reads the column of the lifted array. An application the leaf relied on §9.6.11 to make elementwise expands to a bare shaped read in a value position, which item 2 gathers at the cell — the elementwise meaning. This fixes what a lifted reference *denotes*, not that the lift must write the expansion: an implementation MAY keep a reference as a call of a *lifted twin*, a definition it adds to the component's `operators` block whose parameters are the original ones followed by the cell's lift coordinates (and, for an array-valued body read in a value position, the element's own coordinates), and whose body is the original body read at those coordinates by item 2. A twin denotes exactly the lift of the expansion, so the two forms are interchangeable, and keeping the definition graph keeps a large rule (a sedimentation flux, say) one compiled body instead of one copy per region and per call site. A reference whose body the twin cannot read that way is expanded.
4. **Couplings.** A coupling to or from a lifted variable binds the `H ++ S` field like any other: a `variable_map` into a lifted parameter takes a source over `H ++ S` (a source over fewer index sets is written through an `H ++ S` variable of the host, which replicates it by §4.3.4), and a host reading `C.x` reads the `H ++ S` array.
5. **Tests.** The mounted component's own `tests` and `examples` do not cross a lifting edge at either mount form: they assert column shapes.

*Pipeline and checks.* The lift is the last step of the edge pipeline above: after the leaf resolves in its own scope, after `index_set_rename` (so `H` must avoid the leaf's post-rename axes), on the component extracted for the edge. Both mount forms apply it. `lift_over` MUST be a non-empty array of distinct index-set names, none of which the mounted component itself runs over; otherwise `lift_over_invalid`. A construct the lift cannot read per cell — an event, a nested `makearray` whose rank is not the result's, a `reshape`/`transpose`/`concat` of a component variable, an array constant in a value position, a whole array of a component that is not lifted read by its bare name, a reaction system's `reactions` — is refused at load with `lift_over_unsupported`. The lift axes must be index sets of the mounting document; an undeclared one is `undefined_index_set` where the lifted shapes are first read, as for any shape. Rust, Julia, Python, TypeScript and Go implement `lift_over`. A binding that does not implement it MUST refuse an edge carrying it with `lift_over_unsupported`.

*Sibling reads (normative).* An equation of a mounted component may name a variable of another top-level component directly. The lift reads such a name by what that component is:

- a component lifted over the same axes in the same order is read at the same cell, as the component's own variables are;
- a component that is not lifted gives every cell the same value, on the variable's own shape. A variable of it that runs over a lift axis is read through a coupling to a parameter (item 4) and not by name;
- a component lifted over other axes, or over the same ones in another order, is refused with `lift_over_unsupported`.

A binding whose rewrite cannot read a name this way MUST refuse the document with `lift_over_unsupported`, and MUST refuse to emit it. It MUST NOT leave the read on the subscripts of one column, which name no element of the lifted variable.

*Evaluation per cell (normative).* Items 1 to 5 say what a lift denotes. They do not require a binding to build the lifted equations before it evaluates. A binding MAY keep the component as its author wrote it, record the lift axes, and evaluate the component once for each cell of `H`, provided that:

- **Every value and every fault is the one the lifted equations denote.** The lifted equations define each observed over the whole of `H ++ S`, so in every cell an arrayed observed is evaluated over its whole range `S` and a fault at any element of it is raised, whether or not a consumer reads that element or guards its read (§4.3.3, "An arrayed observed's reads happen over its whole range").
- **Couplings, outputs and the host see the shapes of item 1.** Every variable of the component still has the shape `H ++ S` to whatever reads it from outside.

A parameter of the component that nothing supplies per cell (one that keeps its `default`, or takes a source over `S` alone) has one value for all cells, and such a binding MAY hold it once.

*A model composed onto a component evaluated per cell.* An `operator_compose` entry MAY put a model that is not lifted, such as a transport over the whole field, onto the lifted component: `"systems": [lifted, model]`. The model's terms belong to the lifted variables, whose shape is `H ++ S`, and one cell does not hold what they read. Such a binding evaluates the lifted component's own terms in each cell and the model's terms over the whole field; the tendency of a state is the sum of the two, and every value and every fault is the one the lifted equations denote. Likewise a component that is not lifted MAY give a lifted ODE state its start value, by an `ic` equation (§11.4) over the lifted shape; each cell starts from its part of it. Where the model is written for the placeholder `_var` (§6.4), the binding MAY keep its equations once, with the list of the states they apply to, and evaluate them for each of these states, provided that every name and every refusal is the one §6.4 gives the equations written out for each state.

*References in a component evaluated per cell.* Item 3 fixes what a reference denotes after the lift, and lets a rewrite expand it or call a lifted twin. A binding that evaluates per cell needs neither. It MUST keep every operator and template reference of the component as the reference its author wrote, and evaluate that definition at the cell. The definition's parameters and free names are then the column's own arrays, which is what item 3's expansion reads at that cell.

*Constructs only an evaluation per cell accepts.* The rewrite must say in the format's expressions what one cell computes, and it cannot for some constructs. A binding that evaluates per cell MAY accept these:

- an equation whose left side is an expression, such as the algebraic constraint `0 = f(x)`;
- a `reshape`, `transpose` or `concat` of a component variable;
- an array constant (a `const` whose value is an array) in a value position, such as `[1, 2, 3] * a`. One element of the lifted equation reads one element of the constant, and a constant names no index sets to say which. An array constant that an operator reads whole, such as the base of an `index`, is written as it stands.
- a whole array of a component that is not lifted, read by its bare name in a value position, such as `a * Shared.prof`. One element of the lifted equation reads one element of the array, and the rewrite sees one component, so it cannot say which. A read through `index`, and an array that an operator reads whole, are written as they stand.
- a reaction system that has `reactions`, mounted by a top-level `reaction_systems` edge. The cell holds the system as its author wrote it and its equations are those of §7.4, so an `operator_compose` with a model lifted over the same axes is applied inside the cell, as it is between the two unlifted. To whatever reads them from outside, its species and parameters have the shapes of item 1.

Two refusals hold in every binding. An event is not lifted, and a region value that fits neither placement of §4.3.2 (item 2) is wrong before any lift. A binding that only rewrites MUST refuse a document that uses one of the listed constructs with `lift_over_unsupported`, so such a document is not portable across bindings. Emitting it is refused with the same code in every binding, because the emitted document carries the lifted equations and there are none to write.

*Round trip.* Like `index_set_rename`, `lift_over` is consumed at the mount and does not survive `parse → emit`: the emitted document carries the lifted component, with its `H ++ S` shapes and per-cell equations, and the second load has no edge left to lift. A binding that keeps the component as authored writes the lift when it emits, so its emitted document is the same one. Fixtures: `tests/conformance/lift_over/`.

**`from_faq` resolves at DOCUMENT scope, and `id` is unique per document.**
A `kind: "derived"` index set names its producing node via `from_faq`. Since
`index_sets` is a **document-scoped** registry (§2 field table), an entry in it
that could only name a node inside one model would be incoherent: the same
registry entry is visible to, and usable by, every model in the document.
Therefore `from_faq` MUST be resolved against the expression nodes of the
**whole document**, not of one model, and an expression-node `id` MUST be unique
across the document rather than merely within its model. A duplicate `id`
anywhere in a document is the load-time error `duplicate_node_id`, reported at
the pointer of every node that carries the duplicated `id` (so no traversal order
decides which occurrence is the duplicate); a `from_faq` naming no node in the
document is `unknown_faq_node`.

This is a phase-6 correction. Every binding previously resolved `from_faq`
within a single model, which made a cross-model derived index set unresolvable —
`tests/valid/wildfire_atmosphere_ocean.esm`, where the atmosphere model consumes
a candidate-pair set produced by the ocean model, could not resolve in any
binding. No fixture in `tests/` reuses an `id` across models, so widening the
uniqueness requirement invalidates nothing that exists.

**Working precision crosses a mount (normative).** `domain.element_type` (§11.3.1) is a property of the document that DECLARES it, and mounting a document does not change what its variables are declared to be. The mounted document's `domain` does not merge into the mounting document — a document has one domain (§11) — so, at either mount form, the edge carries the leaf's working precision onto the component it splices in, through the one per-component carrier the format has: `ModelVariable.element_type` (§6.3). Define a document's **effective precision** as its own `domain.element_type` when it declares one, else the effective precision of the document mounting it, and the precision determined by the root's format version when the root declares none (§11.3.3). Unspecified is a distinct effective precision for this comparison, including against an explicit `"Float64"`. Then, at each mount edge:

* A mounted document that declares `domain.element_type` = *P*, where *P* differs from the mounting document's effective precision, gives every `ModelVariable` of the spliced component — its own `variables` and those of every subsystem it carries, at any depth — that does not declare its own `element_type` the field `element_type: P`. A variable that declares one keeps it: a per-variable override still overrides, so the ten-digit key a `"Float32"` leaf declares `"Float64"` stays binary64 after the mount.
* A mounted document whose *P* equals the mounting document's effective precision needs nothing written, and nothing is.
* A mounted document that declares no `domain.element_type` declares no precision. Its variables adopt the mounting document's, as a numeric literal adopts its context (§11.3.1); this is what lets one precision-agnostic component be mounted into a `"Float32"` assembly and a `"Float64"` one alike, or into an assembly with unspecified precision. Reading an undeclared leaf as a `"Float64"` declaration would make every existing leaf binary64 inside every `"Float32"` assembly, and every coupling to one a `mixed_element_type` error.

The effective precision is computed top-down, and it is the mounting document's that each edge compares against: an assembly that declares nothing, mounted into a `"Float32"` root, is itself `"Float32"`, so the `"Float32"` leaf it mounts needs nothing written, while the same assembly loaded as a root has either unspecified or legacy `"Float64"` precision, and the leaf's variables carry `"Float32"`. Both spellings evaluate identically. The written fields are exactly the overrides an author writing the resolved assembly inline would have had to write, so the resolution-timing rule below ("identical to a file with all subsystems defined inline") holds, `emit ∘ load` stays a fixed point, and an evaluator needs no mount-specific path: everything §11.3.1 says about per-variable precision — propagation, the comparison rule, `mixed_element_type` — applies to a mounted leaf unchanged. In particular an equation or a coupling that combines a mounted binary32 variable with a binary64 variable of the mounting document is `mixed_element_type`, never a silent widening; the author states the intended precision with a variable that declares it.

A component that cannot carry the field MUST be refused at load, not evaluated in the mounting document's precision. A reaction system's species and parameters have no `element_type`, so a mounted document whose *P* must be written onto a component that is, or carries, a reaction system is `element_type_uncarried` (§9.6.6), naming the edge and the reaction system. This includes a leaf that declares `"Float64"` mounted below a root whose precision is unspecified (§11.3.3): unspecified differs from a declaration, and a reaction system has nowhere to keep the leaf's. The refusal says that the mounting document's precision is unspecified and that declaring `domain.element_type` on it resolves the conflict. Below esm 2.4.0 an undeclared root declares `"Float64"`, so the same mount writes nothing and loads. The same code is how a binding that cannot carry a written `element_type` to evaluation at some construct refuses it (§11.3.1: an error naming the construct, never another precision). Current bindings: all five write the field at every mount form they implement (both model forms, in all five) and refuse the reaction-system case at load, at whichever reaction-system mount form they implement. **Rust** evaluates the written precision at both mount forms, a `subsystems.<k>` component's variables included at any depth: a mounted variable carries its declared `element_type` under its model-local path (`Sub.var`) and its full path (`Model.Sub.var`) alike. So does **Python** under `compiler = jax`. **Julia**, and Python under its other compilers, do not evaluate binary32 (CONFORMANCE_SPEC §5.18) and refuse a binary32 variable at build (`float32_unsupported`; Python keeps the recurrence carry it implements); **TypeScript** and **Go** have no evaluator. In every binding the written field survives `load → emit`, so the declaration reaches an evaluator that does honour it.

**Scoped references** work identically for referenced subsystems as for inline subsystems. After resolution, `"Parent.RefSubsystem.variable"` works the same regardless of whether `RefSubsystem` was defined inline or loaded from a reference. That includes its **units**: a mounted variable's declared `units` cross the mount edge with it, at both mount forms, and the mounting document's expressions are dimension-checked against them (§4.8.4 "A scoped reference carries its target's units").

**Resolution timing:** Libraries must resolve all references at load time, before validation or any other processing. After resolution, the in-memory representation is identical to a file with all subsystems defined inline. A component mounted at the **top level** by `{ref}` (a `models` / `reaction_systems` entry, resolved the same way) is spliced in with one deliberate exception: its `tests` are dropped, because inline tests do not cross a mount edge (§6.6). A *subsystem*'s `tests` need no such handling — a test targets a top-level component, so they are never run by the mounting document either. A referenced document's top-level `solver` block, `external` included (§2.2.6), does not cross a mount edge at either form: only the root document's `solver` block is consulted. The block is still version-gated in the file that carries it (`solver_version_too_old`, above).

**Relation to definition imports (§9.7):** `operator_imports` reuses this section's reference formats and resolution-timing rule but is a distinct mechanism with a distinct target kind. A subsystem `ref` MUST NOT target an operator-library file (`subsystem_ref_is_operator_library`), and a definition import MUST NOT target a subsystem/component file (`operator_import_not_library`).

**Injecting a discretization at the mount (§9.7.10).** A subsystem-ref object MAY additionally carry an `operator_imports` array — an ordered `TemplateImport[]` (§9.7.2 shape) registered into the **referenced** component's own definition scope, so an assembler can choose the discretization for a mounted, discretization-agnostic PDE leaf without editing that leaf's file. The target is implicit (this edge mounts exactly one component); no selector is needed or allowed. It composes with the edge's other fields: `bindings` still closes the *referenced document's* metaparameters (site 3 above), while `operator_imports[k].bindings` closes the *imported library's* metaparameters (e.g. the stencil's grid size), and the injected list appends to the referenced component's own imports in the §9.7.10 merge order. Load-time only, consumed by the §9.6.3 fixpoint before the mounted form is finalized; it does not survive `parse → emit`. The injected `ref` MUST resolve to an operator-library file (`operator_import_not_library` otherwise); the subsystem `ref` itself still MUST resolve to a component file. The injected entries are written by the document that carries the edge, so a relative injected `ref` resolves against THAT document's directory (the referencing file, table above), never against the mounted leaf's, at both mount forms (`tests/conformance/expression_templates/inject_mounting_directory/`).

**Binding a data source's location at the mount (`url_substitutions`).** A mount edge MAY carry a `url_substitutions` object mapping a placeholder name to a string. It binds the bare `{name}` substitutions (§8.2) in the `url_template` and every `mirrors` entry of the **referenced** document's `data_sources`, so one shared catalogue — a document whose `data_sources` name their files through a placeholder, e.g. `"../snapshots/{snapshot}/tables/t.parquet"` — can be pointed at a different data directory by each document that mounts it, without a copy per directory. It is a `SubsystemRef` property and so applies identically at both mount forms ("Two mount forms, one mechanism" above):

```json
"models": {
  "Snapshot": { "ref": "./catalogue.esm", "url_substitutions": { "snapshot": "process-tirewear" } }
}
```

*What it binds (normative).* A placeholder is a brace pair enclosing a C identifier (`[A-Za-z_][A-Za-z0-9_]*`) and nothing else; a formatted substitution such as `{date:%Y%m%d}` is never one, so an edge cannot rewrite the runtime's own date expansion. Every occurrence of a bound placeholder in every location of the referenced document's `data_sources` is replaced — the document's own entries and those its own mounts have already hoisted into it, i.e. the referenced document as resolved at this edge (§4.7 "Edge pipeline" step 1). A key that names no placeholder of any of those locations is `url_substitution_unknown_name` (§9.6.6), raised at load at the edge that authored it: like `bindings` and `index_set_rename`, the edge never invents a name. A value is text — a string carrying no `{` or `}`, so a substitution never introduces another one and `${…}` cannot be smuggled into a location (§8.2.1), and no `?` or `#`, because a value names a directory or a path segment and a query or fragment never names a file (a `#` would be dropped when the location is read) — and a value that is not is `data_source_url_unresolved`.

*Which directory a bound value resolves against (normative).* §8.2.1 anchors a location on the file whose author wrote it, and the rule here is that one applied to a location two authors share. A placeholder that **leads** a template (§8.2.1's substitution-led form) supplies the whole location, and the edge's author wrote that location: the bound value is resolved by §8.2.1's own forms against the directory of the **mounting** document — a URL or absolute path is used as-is, a relative path is joined onto the mounting document's directory — and the rest of the template is appended. When the mounting document was itself loaded from a URL, its directory is that URL's, and a relative value joins onto it by RFC 3986 §5.2 (dot segments removed), exactly as that document's own relative refs do ("URL (remote) references" above). A placeholder **anywhere else** is a segment of a location the referenced document wrote: the value is spliced in as text and the result resolves against the **referenced** document's directory exactly as an unsubstituted template would, dot segments removed after the splice. That holds whatever the location's scheme: a location that already carries one (a `file://` location, or an `http(s)://` one, e.g. a catalogue loaded from a URL whose relative templates were joined onto its URL directory) has the dot segments of its path removed after the splice (RFC 3986 §5.2.4), its query and fragment untouched, so a spliced `..` never survives into a location in one scheme and is removed in another. So `"{data}/t.parquet"` bound to `"./runs/a"` reads `runs/a/t.parquet` beside the mounting document, while `"../snapshots/{snapshot}/t.parquet"` bound to `"a"` reads `../snapshots/a/t.parquet` beside the catalogue. Anchoring a leading value on the catalogue instead would make a shared catalogue in a library checkout unable to point at data beside the document that mounts it, which is the case the field exists for; anchoring a mid-template segment on the mounting document would make the same catalogue read a different directory depending on where its importer lives.

*An unbound placeholder, and nesting (normative).* A placeholder the edge does not bind is left as written, which is §8.2's existing pass-through of an unrecognized substitution: a document that never binds `{snapshot}` still loads, and a read of the location fails as an unresolved file, not at load. Because an unbound placeholder survives the edge, it travels up with the entry when the mounting document hoists it, and an **enclosing** edge may bind it — the same flow §9.7.6 site 2 gives an unbound metaparameter. Substitution happens at the edge, before the referenced document's own §8.2.1 resolution, so each edge's leading values anchor on the document that carries that edge. There is no declaration and no default: a catalogue that wants to load standalone writes a concrete location, and one that wants to be pointed elsewhere writes a placeholder and is mounted.

*Round trip.* Like `bindings`, `index_set_rename` and the §9.7.10 injection, `url_substitutions` is consumed at load and does **not** survive `parse → emit`: the emitted document carries the substituted, resolved locations, and `emit ∘ load` stays a fixed point. Current bindings: all five apply the field at every mount edge they resolve and refuse an unknown key, at both model mount forms (Julia also at the top-level `reaction_systems.<k>` form it alone implements), and all five merge the substituted sources into the mounting document as the next paragraph requires.

**A mounted document's data sources (normative).** A referenced document's `data_sources` merge into the document that mounts it, at **both** mount forms — a `subsystems.<k>` edge exactly as a top-level `models.<k>` / `reaction_systems.<k>` edge — because a data source is a document-scoped registry entry (§8) and a mounted component reads it by name: a leaf that declares the sources its own parameters read would otherwise be unreadable once mounted as a subsystem. At each edge, in this order and after the edge pipeline above has resolved the referenced document (its own nested mounts first, so it already carries what THEY merged into it): (1) the edge's `url_substitutions` apply; (2) every location still relative resolves by §8.2.1 against the **referenced** document's directory, the file that wrote it (for a document loaded from a URL, its URL directory, joined by RFC 3986 §5.2 as its own relative refs are); (3) the entries merge into the mounting document's `data_sources`. On a name clash the mounting document's **own** entry wins over anything it mounts — the rule the top-level form has always applied, and the way a document overrides a source it mounts. Two **mounts** of one document (siblings at either form, at any depth of its inline subsystems) that contribute the same name MUST contribute **identical** entries, and those merge once — a diamond, one catalogue reached twice at one binding, is legal. Identical means the two entries, each taken after its edge's `url_substitutions` and §8.2.1 resolution, are structurally equal JSON values: the resolved `source.url_template` and `mirrors`, and every other field of the entry (`kind`, `temporal`, `determinism`, `reader_options`, `select`, `record_filter`, `extent`, `reference`, `metadata`, …), compared recursively — object members by name regardless of order, arrays element by element, numbers by value. Entries that are not identical, and that the mounting document does not itself declare, are a load-time error, `data_source_merge_conflict` (§9.6.6), whose message MUST name the source and both contributing edges: neither may silently win, since which bytes a model reads would then depend on mount order. A document that wants both gives them different names (e.g. two catalogues with different keys); one that wants one declares the name itself. The merge composes: an entry travels up one edge at a time, so a root carries every source any document in its mount tree declares, each already located relative to the file that declared it, and a placeholder no edge on the way bound is still a placeholder.

**Bindings reach through an assembly (normative).** An edge's `bindings` (§9.7.6 site 3) may name a metaparameter that the referenced document does not declare but a document it **mounts** does, at any depth. Such a binding is forwarded down the referenced document's own mount edges as that document's loader-API bindings are (§9.7.6 site 4, "filtered to the names the leaf DECLARES"): each nested edge closes the names its own leaf declares, its own explicit `bindings` winning. This is what lets one catalogue that mounts a domain model be mounted with the run's sizes — `{"ref": "catalogue.esm", "url_substitutions": {...}, "bindings": {"n_rows": 4}}` closes `n_rows` in the model the catalogue mounts. A name no document in the referenced document's mount tree declares is still `operator_import_unknown_name` at the edge that wrote it. A binding the referenced document DOES declare closes it there and is not forwarded: a nested document that declares the same name is closed by its own edge, as before. The same holds for a forwarded binding: it stops at the first document on each mount path that declares the name, which it closes, and is not forwarded below it. So a binding reaching a document through an assembly closes exactly what it would close had the edge mounted that document directly, and a document further down that declares the name again keeps its own edge's binding or its default.

### 4.8 Units and Dimensional Analysis

Every `units` string in a document (unknowns, parameters, species) is resolved against **one shared registry** with **one grammar**, and every dimensional judgement follows **one severity contract**. This section is normative. Before it existed, each binding invented its own answers and the five silently diverged — the units subsystem was broken in four of the five bindings, in four different ways, and no cross-binding test could see it because nothing was written down.

#### 4.8.1 The unit registry

**The eight canonical dimension axes.** A dimension is a vector of rational exponents over **exactly these eight axes and no others**:

```
m    kg    s    mol    K    A    cd    rad
```

A binding MUST NOT introduce a ninth axis, and MUST NOT map a registry symbol onto an axis the table below does not give it. This is pinned because it has been violated: one binding delegated the registry to a general-purpose units library, which typed the count noun `molec` as an *amount of substance* (`mol`) and the count noun `units` as **micro-nit — a luminance** — so a clinical concentration `units/L` resolved to `cd·m⁻⁵`. A general-purpose units library MAY be used as the arithmetic engine, but it MUST be constrained to this table and these axes.

**The registry is a flat table**: a symbol is either in it, exactly as spelled, or the unit string does not resolve. There is deliberately **no SI-prefix mechanism** — `mm` is a table entry, not `m` composed with `milli-`. A prefix rule would silently accept nonsense (`kmolec`, `nppb`), make the set of legal unit strings unbounded and un-pinnable across five languages, and reintroduce the prefix collisions the flat table avoids (`T` = tesla or tera? `M` = molar or mega?). The cost is that a new prefixed unit must be added to the table; that is a one-line change and a deliberate one. A binding whose underlying units library *does* have a prefix mechanism (pint, uom, Unitful) MUST disable it or gate lookups on this table.

| Group | Symbols |
|---|---|
| SI base | `m` `kg` `s` `mol` `K` `A` `cd` `rad` |
| Mass | `g` `mg` `ug` `ng` `lb` `short_ton` `tonne` |
| Length | `dm` `cm` `mm` `um` `nm` `km` `ft` `mi` |
| Time | `ms` `us` `ns` `min` `h` `hr` `day` `yr` `year` (`yr` = `year` = the **Julian** year, `31557600` s exactly = 365.25 × 86400 — pinned because one binding shipped a 365-day year, 0.0685% short, and a scale error is invisible to dimensional analysis) |
| Volume | `L` `l` `mL` `gal` |
| Amount | `kmol` `mmol` `umol` `nmol` `M` |
| Derived | `Hz` `N` `mN` `dyn` `Pa` `J` `kJ` `MJ` `cal` `kcal` `W` `kW` `MW` `hp` |
| Pressure | `atm` `uatm` `bar` `hPa` `kPa` `mbar` `Torr` `mmHg` `inHg` `psi` |
| Energy | `erg` `BTU` `Wh` `kWh` |
| Electromagnetic | `C` `V` `Ohm` `F` `T` |
| Temperature / angle | `degC` `degF` `deg` |
| Solid angle | `sr` (steradian — `rad²`) |
| Mixing ratios (dimensionless) | `ppm` `ppb` `ppt` `ppmv` `ppbv` `pptv` (`ppt` is parts per **trillion**; scales below) |
| Fractions (dimensionless) | `%` (scale 0.01) · `psu` (scale 1 — practical salinity is a pure number by definition) |
| Counts (dimensionless) | `molec` `molecule` `individuals` `vehicles` `units` `count` |
| Column amount | `Dobson` `DU` |
| Long-form aliases | `meter` `meters` → `m` · `hour` → `h` · `Celsius` → `degC` · `percent` → `%` · `degree` `degrees` → `deg` |
| Dimensionless spellings | `""` · `"1"` · `"dimensionless"` |

**The US customary entries are in the table because US emission inventories are written in them.** The EPA FF10 point-source format — the input every US air-quality model reads — stores stack height and stack diameter in **feet**, stack velocity in **feet per second**, and the annual emission total in **short tons per year**. EPA MOVES, the onroad and nonroad inventory model, stores link length in **miles** and link speed in **mi/h**, bins its nonroad model on engine ratings in **horsepower**, tabulates every emission rate in **g/(hp·h)** and brake-specific fuel consumption in **lb/(hp·h)**, and stores fuel density and its refuelling and dioxin rates per **US gallon**. A format for air-quality models that cannot spell the units its own input files use forces every such column to be declared in a unit it is not stored in, and that lie is invisible to a dimensional checker: `ft` declared as `m` is dimensionally perfect and numerically wrong by 3.28.

Every one of these is **exact by definition** (`inHg`, by convention), and the **scale** — not only the dimension — is normative, because a scale error is invisible to dimensional analysis. The table also pins the calorie and the mixing ratios, whose names alone leave the scale open:

| Symbol | Scale | Exact because |
|---|---|---|
| `ft` | `0.3048` m | the international foot, 1959 agreement |
| `mi` | `1609.344` m | exactly `5280 × ft`, same agreement |
| `lb` | `0.45359237` kg | the international avoirdupois pound, 1959 — and exactly `short_ton / 2000` |
| `hp` | `745.6998715822702` W | 550 ft·lbf/s = `550 × ft × lb × 9.80665`, folded LEFT TO RIGHT — this product of rounded literals lands on different doubles under different fold orders, and its exact value is not a double, so the fold order is what makes every binding land on the same double (proven in `formal/Esm/Units/Identities.lean`); NIST SP 811 App. B gives 7.456 999 E+02 W |
| `gal` | `0.003785411784` m³ | 231 in³, the US **liquid** gallon; NIST SP 811 App. B |
| `inHg` | `3386.388640341` Pa | exactly `25.4 × mmHg`, the conventional value; NIST SP 811 |
| `Torr` | `101325/760` Pa | exactly `atm / 760`, by definition — NOT the same as `mmHg` (133.322387415 Pa), and NOT a rounded decimal |
| `psi` | `0.45359237 × 9.80665 / 0.0254²` Pa (≈ `6894.757293168361`) | lbf/in²: the international pound, standard gravity and the international inch, all exact |
| `degF` | `5/9` K | the Fahrenheit degree; its affine offset is not modelled (below) |
| `BTU` | `1055.05585262` J | the International Table BTU, exact by definition — NOT the rounded `1055.06` some units libraries carry |
| `cal` | `4.184` J | the **thermochemical** calorie, exact by definition — NOT the International Table calorie (`4.1868` J) |
| `kcal` | `4184` J | exactly `1000 × cal` |
| `ppm` `ppmv` | `1e-6` | parts per million |
| `ppb` `ppbv` | `1e-9` | parts per billion (10⁹) |
| `ppt` `pptv` | `1e-12` | parts per **trillion** (10¹²) — never parts per thousand |

`hp` and `gal` are why the scale is normative and not merely recommended: the **metric** horsepower (PS) is 735.49875 W and the **imperial** gallon is 4.54609 L. Each shares its dimension with the entry above — 1.4% and 20% away respectively — so a binding that picks the other convention passes every dimensional check and mis-scales every rate in the file. A binding MUST use the values above.

**Scales are EXACT.** Every scale in this registry is an exact rational number — or, for `deg` (`π/180` rad), an exact rational times a power of π. `mi` is `201168/125` m, `hp` is `550 × 0.3048 × 0.45359237 × 9.80665` W, `Torr` is `20265/152` Pa. A conforming checker MUST decide every scale agreement (§4.8.3) **exactly**, never by comparing floating-point numbers within a tolerance: rounding would make a verdict depend on the order a binding multiplied its factors in, and the five tables would stop agreeing at the last bit. The recommended representation is a map from **prime factor** (and the symbol `π`) to a **rational exponent** — `mi` is `2⁴ · 3² · 5⁻³ · 11 · 127` m. Multiplying units adds exponents, dividing subtracts them, and a rational power multiplies them, so a composite unit's scale stays exact without big integers, and `sqrt(km)` is still exact. A binding MAY keep a floating-point scale for NUMERIC unit conversion (loaders, coupling transforms), but that float MUST NOT decide a dimensional verdict. Before this rule the five tables disagreed on four entries and nothing could see it: `degF` was 1 in one binding and 5/9 in the rest, `Torr` was a rounded decimal in one, `psi` was rounded to 13 significant figures in three, and `BTU` was a library's rounded `1055.06` J in one.

**The imperial family is symbol-only, and the table grows only by demonstrated need.** `in` and `yd` are absent because no corpus column is stored in them. The long forms `foot`, `feet`, `mile`, `miles` are not aliases, and the fused spelling `mph` is not a name — `mi/h` composes from the table and is exactly `0.44704` m/s, the constant MOVES's own SQL writes. All five are pinned as REJECTS by `tests/conformance/unit_registry`, so the membership of this family is a stated fact rather than an accident of what happened to get filed. MOVES's own `g/hp-hr` spelling does not resolve either: `-` is not an operator (§4.8.2), so it reads as a dangling minus; the ESM spelling is `g/(hp*h)`.

**There is deliberately no `ton` and no `t`.** A bare `ton` is three different masses — short (907.18474 kg, = 2000 international pounds), metric (1000 kg), long (1016.0469088 kg) — and a table whose entire purpose is to make a declared unit mean ONE thing cannot hold a name that means three. Both tons are therefore spelled in full: **`short_ton`** (exactly `2000 * lb`, i.e. `907.18474` kg — this is what a US emissions inventory means by "tons", and exactly InMAP's `907184740000` µg-per-short-ton emission-conversion constant) and **`tonne`** (the metric ton, 1000 kg). `t` is excluded for the same reason `d` is: a one-letter mass symbol reads as the tera- prefix to half its readers. A document that means short tons MUST write `short_ton`; there is no spelling under which it can be mistaken.

**Unit strings carry DIMENSIONS ONLY — never species tags.** A trailing chemical species is NOT part of a unit. `"kg C/m^2"` for "kilograms of carbon per square metre" is ILLEGAL: whitespace is multiplication (§4.8.2), so it parses as kg·coulomb·m⁻², a *silently wrong dimension* rather than an error, and no checker can catch it. The same trap holds for `"kg N/ha"`, `"mg C/m^3/d"`, `"ug S/m^3"`. **The species belongs in the variable's name or `description`; the unit is `"kg/m^2"`.**

```json
{ "carbon_pool": { "type": "unknown", "units": "kg/m^2",
                   "description": "Total soil carbon pool (kilograms of CARBON per m^2)" } }
```

**The steradian is `sr = rad²`** — the SI unit of SOLID ANGLE. `rad` is one of the eight axes, so a solid angle is `rad^2` and NOT a ninth axis, exactly as an area is `m^2` and not a new axis. This is what lets a spherical-mesh cell area declared `"units": "sr"` (a patch of the unit sphere, e.g. an MPAS Voronoi cell or a Girard triangle) parse and stay commensurate with itself; a binding whose underlying library types `sr` as dimensionless (Unitful models both `rad` and `sr` as `NoDims`) is admissible so long as `sr` resolves and matches `rad^2`.

**Counts are DIMENSIONLESS.** `molec`, `molecule`, `count`, `individuals`, `vehicles`, `units` carry NO dimension — not `mol`, not `cd`. A count is a pure number; `molec/cm^3` is a number density with dimension `m^-3`, and `cm^3/(molec*s)` is the second-order rate constant that pairs with it.

**`C` is the COULOMB**, per SI — never Celsius. Celsius has its own unambiguous spellings (`degC`, `°C`, `Celsius`); binding `C` to Celsius silently injects a temperature dimension into every electromagnetic expression, so that charge × field comes out as `kg*m*K/(s^3*A)` instead of a newton.

**The Dobson unit is `2.6867e20 molec/m^2`** — with counts dimensionless, `DU` has **dimension `m^-2`** and **scale exactly `2.6867e20`**. It is a column thickness of 10 µm of pure ozone at STP, so its magnitude is the Loschmidt constant (2.6867811e25 m⁻³ at 273.15 K, 101325 Pa) times 10⁻⁵ m. `Dobson` is a spelling of the same entry. The value is pinned to five significant figures because two bindings shipped *different* roundings (2.6867e20 and 2.69e20) and one of them then compared conversions to a 1e-9 tolerance — so the same file produced a unit error in one binding and not in the other. A binding MUST use `2.6867e20`.

**Affine offsets are not modelled, and NOT CHECKED.** `degC` and `degF` carry the Kelvin *dimension* and their *scale* (1 and 5/9); their zero offset is not represented. A checker therefore accepts `T_c [degC] = T_k [K] - 273.15` — `degC` and `K` agree in dimension and in scale — and nothing verifies the `273.15`: an equation with a wrong offset, or with none, is accepted just the same. A unit conversion that needs the offset is a `unit_conversion` expression (§8), not a dimensional judgement.

#### 4.8.2 Unit-string grammar

**Unicode normalisation is MANDATORY and happens BEFORE parsing.** These spellings are ordinary in the literature and in real model metadata (`W/m²`, `J/(kg·K)`, `µg/m^3`, `°C`), and they currently fail in every binding. A conforming parser rewrites the string first, then applies the grammar:

| From | To | Example |
|---|---|---|
| Superscript digits `⁰¹²³⁴⁵⁶⁷⁸⁹` | `^n` | `m²` → `m^2`, `cm³` → `cm^3` |
| Superscript minus `⁻` | `^-` (with the following superscript digits) | `s⁻¹` → `s^-1` |
| Middot `·` (U+00B7) and dot operator `⋅` (U+22C5) | `*` | `J/(kg·K)` → `J/(kg*K)`, `kg⋅m/s` → `kg*m/s` |
| Micro sign `µ` (U+00B5) and Greek mu `μ` (U+03BC) | `u` | `µg/m^3` → `ug/m^3` |
| `°C` | `degC` | `°C/min` → `degC/min` |
| `°F` | `degF` | |
| Ohm sign `Ω` (U+2126) and Greek omega `Ω` (U+03A9) | `Ohm` | `Ω*m` → `Ohm*m` |

Superscripts normalise **positionally**: a run of `⁻`? followed by superscript digits becomes `^` + the ASCII transliteration of that run.

The table is the whole rewrite. In particular a degree sign is rewritten only as part of `°C` or `°F`: a bare `°` (and `°K`) is not rewritten, so it stays an unexpected character and the string does not resolve. The angle is spelled `deg`.

**The grammar**, applied to the normalised string:

```
unit     := term (('*' | '/')? term)*
term     := atom (('^' | '**') exponent)?
exponent := '-'? (integer | decimal) | '(' '-'? integer '/' '-'? integer ')'
atom     := '1' | symbol | '(' unit ')'
integer  := digit+
decimal  := digit+ '.' digit+
```

**Tokens.** The normalised string is read as a sequence of tokens: the operators `*`, `**` (one token, never two `*`), `/`, `^`, `-`, the parentheses `(` `)`, the one-character symbol `%`, and **runs**. A run is a maximal sequence of the identifier characters `A`–`Z`, `a`–`z`, `0`–`9` and `_`. A run of digits alone — optionally followed by `.` and a second run of digits alone — is a NUMBER; every other run is a SYMBOL. Whitespace (space, tab, carriage return, line feed) separates tokens and is otherwise ignored, except that whitespace between two terms is multiplication (below). Any other character — `+`, `,`, a `.` that is not inside a number, a bare `°`, a non-ASCII letter left after normalisation — makes the string unresolvable.

A conforming parser MUST resolve exactly the strings this grammar and these token rules derive, and MUST NOT resolve any other string. The consequences that are easy to get wrong:

- **Only `""` is the empty unit.** A whitespace-only string (`" "`, `"\t"`) has no tokens, so it derives no `unit` and does not resolve; it is not a spelling of dimensionless. The dimensionless spellings are the three §4.8.1 lists: `""`, `"1"`, `"dimensionless"`.
- **An exponent has no `+` sign and no exponent notation.** `m^+2` does not resolve (`+` is not a token; a positive exponent is unsigned). `m^1e3` does not resolve: `1e3` is one run containing a letter, so it is a symbol, not a number, and a symbol is not an exponent.
- **Whitespace may stand between any two tokens**, so `m ^ 2`, `kg * m / s ^ 2`, `m^- 1` and `(m/s)^( -1 / 3 )` resolve exactly as their unspaced spellings do. Only between two TERMS does whitespace carry meaning (multiplication).
- **`%` is a token on its own, whatever is adjacent.** `%h` is `%`·`h` and `%/h` is `%`/`h`, exactly as `% h` is.

- **A numeric atom is legal ONLY when it is spelled exactly `1`.** The leading `1` of `"1/s"` is the whole reason `atom` admits a number at all; any OTHER number is a **scaling factor**, and a unit string denotes a *unit*, not a *quantity*. `"1000/s"` and `"0.5 m"` are hard errors, and so are `"01/s"` and `"1.0/s"`: the atom is the literal `1`, not a number whose value is one, and those two get the same scaling-factor diagnostic as `"2/s"`. This is pinned because the alternative produced three different answers for one string: an author writing `"(m/s)^-1/3"` — reaching for a rational exponent — gets `((m/s)^-1)/3` under this grammar, and the bindings variously **dropped** the 1/3 (leaving `s/m`), **retained** it (leaving `s/m` scaled by 1/3), or **rejected** the whole string. None of the three is what the author meant. With the scaling factor illegal, `"(m/s)^(-1/3)"` is the only spelling of that unit and the mistake is a diagnostic instead of a silently wrong dimension. The diagnostic MUST say that a number other than 1 is a scaling factor and that a rational exponent is spelled `^(p/q)`.
- **Exponents are RATIONAL, not integer.** `2`, `-1`, `0.5`, `1.5`, `(1/2)` are all admissible. An integer-only grammar cannot express `1/s^0.5` — the intensity of a Wiener noise term, which is the unit of every `wiener`-updated parameter in an SDE (`tests/fixtures/sde/*.esm`) — and under the §4.8.4 hard-error severity an integer-only parser would FALSELY REJECT every conforming SDE file in the corpus. A *symbolic* exponent in a unit string remains inadmissible; a symbolic exponent in an *expression* is a different case (§4.8.4).
- **Whitespace between terms means MULTIPLICATION**, as in pint and UDUNITS — `"ppb^-1 s^-1"` is `ppb⁻¹·s⁻¹`. This is what makes a species tag (§4.8.1) illegal rather than merely discouraged.
- **`*` and `/` are ONE precedence level, evaluated LEFT to RIGHT.** `"J/mol*K"` is `(J/mol)*K` = `J·mol⁻¹·K`, NOT `J/(mol·K)`. A parser that gives `*` a higher precedence than `/` silently negates the exponent of every symbol after the first `/` — it read `J/mol*K` as `J·mol⁻¹·K⁻¹` — and, because the result is a *plausible* dimension, nothing downstream can detect it. Likewise `"kg/m*s"` is `kg·m⁻¹·s`, and `"L/mol/s"` is `L·mol⁻¹·s⁻¹`.
- **Parentheses are REQUIRED for a compound denominator**: `"J/(mol*K)"`, `"cm^3/(molec*s)"`. A parser that cannot handle parentheses reads `J/(mol*K)` as dimensionless and silently disables every check downstream of it.
- A `symbol` is a whole run (the token rules above), and it resolves only when the WHOLE run is a §4.8.1 table key. A run is never split into a table-key prefix and a remainder: `s1`, `kgm`, `1s` and `mil` are each one symbol, none is a table key, and none resolves — `s1` is not `s`·`1`, `kgm` is not `kg`·`m`. Table keys are alphanumeric, plus `_` (as in `short_ton`), with two further exceptions — `%` and the empty string — so a lexer MUST admit `%` as a symbol token (`"%"`, `"%/h"`).
- A digit run that is NOT separated from a symbol by `^`/`**` is part of the same run, so it makes a *different symbol*, not an implicit exponent: `"cm3"` and `"m/s2"` do not resolve (`cm3` is not a table key). Write `"cm^3"`, `"m/s^2"`.

**Canonical spelling.** One unit has many spellings: `m*h/(mi*s)`, `m h/(mi s)` and `m·h/(mi·s)` are the same string to the grammar. The canonical form of a document writes EVERY units string in ONE of them, built from the parsed string: the `units` and `default_units` of every variable, species, parameter and coordinate, and the `units` of every `const` node (§4.8.5), wherever they sit — nested subsystems, definition bodies, tests, coupling entries. Free-form objects (`metadata`, `x_esd`, `attrs`, `config`, `reader_options`) are not part of it.

1. Parse the normalised string with the grammar above and flatten it to factors (a symbol and a rational exponent): `*` and juxtaposition concatenate, `/` negates the exponents of its right operand, `^q` multiplies every exponent below it by `q`. The atom `1` and the symbol `dimensionless` contribute no factor.
2. The **numerator** is the factors with a positive exponent and the **denominator** the factors with a negative one. Within each side, each symbol appears once with its exponents summed, a symbol whose sum is 0 is dropped, and the symbols are sorted in codepoint order (so uppercase before lowercase: `J/(K*mol)`).
3. **Nothing cancels across the fraction bar.** A symbol on both sides stays on both: `mol/mol` stays `mol/mol`, `mol/mol/s` is `mol/(mol*s)`, `m m^-1` is `m/m`. Summing happens only within a side: `m*m/m` is `m^2/m`, `m^2/m^-1` is `m^3`.
4. A factor is written as its symbol, then nothing when the exponent's absolute value is 1, `^n` when it is an integer, and `^(p/q)` in lowest terms otherwise (`1/s^0.5` is `1/s^(1/2)`, `m^(4/2)` is `m^2`). Factors are joined by `*` with no spaces; denominator factors are written with the absolute value of their exponent.
5. The spelling is the numerator alone, or `numerator/factor` when the denominator has one factor, or `numerator/(factor*factor*…)` when it has more: there is at most one `/`. An empty numerator is `1` (`ppb^-1 s^-1` is `1/(ppb*s)`).

So `""`, `"1"` and `"dimensionless"` all canonicalize to `"1"`. **A `const` node is the exception: when its `units` spell `1` the canonical form drops them** (ruling of 2026-11-14) — a scalar `const` becomes the bare literal, and an array `const` stays a `const` without `units`. Its dimension is then a bare literal's (§4.8.4, §4.8.6), so this changes meaning wherever the two differ, and validating the canonical form can give a different verdict than validating the document. While bare literals are undeterminable (the §4.8.6 warning stage) that holds for **every value**: `x [m] + const(5, units "1")` is a mismatch, but its canonical form `x [m] + 5` passes with only `units_dimensionless_literal_mismatch`, and `L [m] = const(2, units "1") * y [kg]` is a mismatch whose canonical form is skipped as undeterminable. Once nonzero literals are dimensionless (§4.8.6, "A future version"), only zero still differs: a zero is neutral in a sum, and the rest of the canonical form applies to the literal (`x + const(0, units "dimensionless")` canonicalizes to `x`). A variable, species or parameter keeps `units: "1"`. Symbols are kept as written: the spelling is syntactic, not a reduction to SI, so `km` stays `km`, `ppm` stays `ppm`, and an unknown symbol is spelled like any other (`foo/foo`). A string the spelling leaves **unchanged** is one that does not lex or parse (`"g/hp-hr"`, `"1000/s"`, `" "`), one whose spelling would have to write a symbol containing `.` (`"1.5m"`), and one that drops a zero-exponent symbol that is not a §4.8.1 table key (`"bogus^0*s"`), so a string that does not resolve keeps failing to resolve. Canonicalization never changes the unit a string denotes: the canonical spelling resolves exactly when the original does, to the same dimension and exact scale.

A binding's canonicalizer MUST write every `units` string of the canonical form in this spelling, byte for byte. Two entry points apply it: `canonicalize_document` (API_SPEC.md §5.4) takes a decoded document and respells all of its units strings, and also rewrites the deprecated `neg` and `pow` (§4.2), drops the default fields of a `faq` node (`reduce: "+"` and `semiring: "sum_product"`, §4.3.1; both are kept when either is anything else, since a semiring other than `sum_product` decides the reduction itself) and writes every number, free-form objects included, in canonical form (CONFORMANCE_SPEC.md §5.5.3.1), changing nothing else; and the expression canonicalizer `canonicalize` (discretization RFC §5.4.10) respells the `units` of each `const` node it visits. The authority is the Lean definition `Esm.Units.canon` in `formal/Esm/Units/Canonical.lean`, with its theorems (idempotent, same unit, spellings with one normal form spell alike) there and its worked examples in `formal/Esm/Units/CanonicalExamples.lean`; where this prose and the Lean definition differ, the Lean definition holds. The cross-binding fixtures are `tests/conformance/canonical/unit_spelling.json` (expressions) and `tests/conformance/canonical_document/units.json` and `ops_and_numbers.json` (documents).

#### 4.8.3 Dimensional rules for operators

| Op | Rule |
|---|---|
| `+` `-` (n-ary) | All operands MUST share a dimension **and a scale**; the result is that unit. `x [m] + y [km]` is an ERROR — both are lengths, but the numbers being added are in different units. Only operands whose unit is determinable are compared. **An UNDETERMINABLE operand (§4.8.4) is skipped, and the result is the unit of the determinable ones:** `x [m] + 0.5 * y [m]` has unit `m` although `0.5 * y` is undeterminable, so equating it with a quantity in `kg` is an ERROR. A bare numeric literal is undeterminable, so it is neutral in this position and adopts its siblings' dimension and scale. **A unary `+` or `-` carries its operand's unit unchanged:** `+(x)` has the unit of `x`, and a negated literal (`{"op": "-", "args": [273.15]}`, negated any number of times) is as neutral as the literal, so `T_k + -(273.15)` adopts the unit of `T_k` exactly as `T_k + -273.15` does. **If NO operand is determinable, the result is UNDETERMINABLE (§4.8.4), not dimensionless:** `1 + 2`, `-(1) + -(2)` and `+(2)` all have an undeterminable unit, so `L [m] = 1 + 2` is accepted with its check skipped. |
| `*` `/` | Dimensions multiply / divide, and so do scales. |
| `^` | The exponent MUST be dimensionless. With a **literal integer or rational** exponent the base dimension and scale are raised to it (`L^2` with `L` in `km` is `km^2`). An exponent that is a **constant expression** is folded to its exact rational value and used exactly as that literal would be (`T^(3/2)`, written `{"op": "^", "args": ["T", {"op": "/", "args": [3, 2]}]}`, is `K^(3/2)` with `T` in `K`). A constant expression is: a numeric literal; a `const` that declares no `units`, or a unit that is dimensionless **at scale 1** (`"1"`, `""`, `"dimensionless"`); or `+` or `*` over one or more constant expressions, `-` over one (negation) or more (a left fold), or `/` over exactly two with a nonzero divisor — nested to any depth. With any other exponent — a variable, an expression containing one, a `const` whose unit is dimensionless at a scale other than 1 (`const(50, units "%")`, whose value and whose quantity disagree), any other op — the exponent is **symbolic** and the result is UNDETERMINABLE (§4.8.4) — not dimensionless. |
| `sqrt` | **HALVES** every exponent of the operand's dimension and scale — `sqrt(x)` with `x` in `m^2/s^2` is `m/s`. `sqrt` is NOT a transcendental and MUST NOT be given the dimensionless-argument rule; a checker that lists it with `log`/`exp` rejects the ordinary spelling of a wave speed or an RMS. |
| `D` (`wrt: t`) | `d(X)/dt` has dimension `[X]/[t]` and scale `scale(X)/scale(t)`. |
| `ic` | CARRIES its operand's unit: `ic(X)` has the dimension and scale of `X`, so the initial-condition equation `ic(T [K]) = p0 [Pa]` is a mismatch, and `ic(T [K]) = 288.0` is a check like `T = 288.0`. |
| `min` `max` `abs` `ifelse` `Pre` | PRESERVE the operand unit (all value operands must agree in dimension and scale); they are not dimensionless. `min` and `max` treat undeterminable operands exactly as `+` `-` do: `min(x [m], 0.5 * y [m])` has unit `m`, and `min(1, 2)` is undeterminable. `ifelse(cond, a, b)` applies the same rule to its two branches: when both are determinable they must agree, when only one is the result is its unit (`ifelse(c > 0, x [m], 0.5 * y [m])` has unit `m`, whichever branch is the determinable one), and when neither is (`ifelse(c > 0, 1, 2)`) the result is undeterminable. The condition is not part of the result unit and need not be dimensionless, but it is still checked: `ifelse(x [m] > z [kg], a, b)` is an ERROR. |
| comparisons `>` `<` `>=` `<=` `==` `!=` | The operands whose unit is determinable MUST share a dimension and a scale, and an undeterminable operand is skipped exactly as in `+` `-`: `x [m] > z [kg]` is an ERROR, while `x [m] > 0` and `x [m] > 0.5 * y [m]` have nothing that can disagree. The result is dimensionless (a boolean) whatever the operands are, including when none of them is determinable (`1 > 2`). |
| `sign` | The result is dimensionless (`-1`, `0` or `+1`) whatever its argument's unit, so `sign(x [m]) * L [m]` has unit `m`, not `m^2`. The argument carries no unit requirement of its own, but it is checked for the findings inside it, so `sign(exp(T [K]))` is an ERROR. |
| `and` `or` `not` | The result is dimensionless (a boolean). The operands carry no unit requirement of their own — `and(x [m], z [kg])` is not an error — but each operand is checked for the findings inside it, so `not(x [m] > z [kg])` and `and(x [m] > z [kg], c > 0)` are ERRORS. |
| `index` `reshape` `transpose` | The unit of the source array `args[0]` — an array's `units` are the unit of every element (§6). The subscripts of `index`, the `shape` of `reshape` and the `perm` of `transpose` are not part of the unit. With no operand the result is UNDETERMINABLE. |
| `concat` | Its operands follow the `+` rule: every determinable operand MUST share a dimension and a scale (`concat(a [m], b [kg])` is an ERROR), an undeterminable operand is skipped, the result is the shared unit, and with no determinable operand it is UNDETERMINABLE. |
| `makearray` | Its region `values` follow the `+` rule: determinable values MUST share a dimension and a scale (`'makearray' regions must share units`), an undeterminable value — a bare literal, a product with one — is skipped, the result is the shared unit, and with no determinable value (or no `values`) it is UNDETERMINABLE. |
| `broadcast` | The unit of `{"op": <fn>, "args": <args>}` under the rules of this table — `broadcast(fn: "+", [a [m], b [kg]])` is an ERROR and `broadcast(fn: "*", [a [m], a [m]])` has unit `m^2`. A missing `fn` is UNDETERMINABLE. |
| `faq` | The checker walks the node's `expr` body AND its `filter` with the rules of this table and reports every provable mismatch inside either: a `filter` is a boolean expression over the node's ranges like any other, so `filter: x [m] <= z [kg]` is an ERROR exactly as the same comparison under an `ifelse` in the body is. The filter's value never contributes to the node's unit. The node's unit is fixed by its ⊕ — `semiring` if present, else `reduce` (default `"+"`). The ⊗ is written by the author inside `expr`, so it is already typed by this table, and `join` clauses are key equalities that contribute no factor. **⊕ = `+`, `max` or `min`** (`sum_product`, `max_product`, `min_sum`, `max_sum`; `reduce` `"+"`, `"max"`, `"min"`): the unit of `expr` — a sum or an extremum of quantities in one unit is in that unit. **⊕ = `*`** (`reduce: "*"`): the unit of `expr` when `expr` is dimensionless at scale 1, otherwise UNDETERMINABLE, because the power is the length of the contracted range. **`bool_and_or`**: dimensionless (a boolean). **Value invention** — `distinct: true`, or a `key` — UNDETERMINABLE: the result is ids or an index set, not a quantity. No `expr`, or a ⊕ spelling outside the registry (rejected elsewhere): UNDETERMINABLE. |
| **Circular trig** — `sin` `cos` `tan` | The argument MUST be a **plane angle** (`rad`, or `deg`, which carries the `rad` dimension to the FIRST power) **or dimensionless at scale 1**. The result is dimensionless. A plane angle is admitted at **any scale**, and an implementation MUST **CONVERT** it to radians before evaluating: `sin(θ)` with `θ` declared `deg` and valued 90 is `1`, not `sin(90 radians)` = 0.8939966636005579. The conversion is exact (`deg` is `π/180` rad, §4.8.1) and has exactly ONE reading, which is why an angle is converted where a dimensionless-but-scaled argument is refused (below). `sr` is `rad²` and is NOT a plane angle: no conversion turns a solid angle into a plane one. |
| **Inverse circular trig** — `asin` `acos` `atan` | The argument MUST be **dimensionless at scale 1**. The result is an **angle** (`rad`). |
| `atan2` (2-ary) | The two operands MUST be **COMMENSURATE with each other** — same dimension and same scale, but ANY dimension, not necessarily dimensionless. The result is an **angle** (`rad`). `atan2` is the ONE inverse-trig op that does not take a dimensionless argument: it takes a *ratio not yet formed*, so `atan2(dy_m, dx_m)` is the ordinary spelling of a bearing and MUST be admitted. A checker that gives `atan2` the `asin`/`acos`/`atan` dimensionless-argument rule rejects it. `atan2(dy_m, dx_s)` remains an ERROR — the operands are not commensurate. |
| **Strict transcendentals** | The argument MUST be **dimensionless at scale 1** — a PURE NUMBER — and the result is dimensionless. The set is EXACTLY: `log` `log10` `exp` `sinh` `cosh` `tanh` `asinh` `acosh` `atanh` `gamma` `loggamma` `erf` `erfc` — thirteen ops, and no others. `gamma` and `loggamma` belong here for the same reason `exp`/`log` do: Γ(x) = ∫₀^∞ t^(x−1) e^(−t) dt is built from powers and exponentials of its argument, so a dimensioned argument is dimensionally meaningless — a checker that gave them the `sqrt` rule would accept `gamma(L [m])` as a quantity in a nonsensical unit, and one that gave them no rule would silently skip the check. `erf` and `erfc` belong here for the same reason: the integrand e^(−t²) is built from powers and exponentials of the argument, so erf(L [m]) is as meaningless as exp(L [m]) — the error functions ARE the integral of a Gaussian, and a dimensioned upper limit is dimensionally impossible. (`ln` is not an operator: the natural logarithm is `log`, §4.2, and an `ln` node is a rewrite-target like any other unknown op.) It is a CLOSED list, not a category to be extended by intuition: `sqrt`, `abs`, `min`, `max` are not members and have their own rules above. |
| a reference (`apply_operator`), and so a resolved call of a defined operator | The referenced definition's **unit expression** (§9.6.12), evaluated by this table with each parameter standing for the unit of what the reference binds to it (a parameter bound to an axis name stands for that coordinate's unit); trailing operands that no parameter of the expression names do not enter it. A definition without a unit expression has the unit of its body, inferred by this table per instance without evaluating anything. |
| a call of `partial` or `integral`, resolved or not | The fixed unit expression of §4.2 ("The unit expressions of `partial` and `integral`"): `args[0]` over the `wrt` coordinate, `args[0]` times the `var` coordinate. A definition that resolves the call must agree with it (§9.6.12). |
| any other unresolved call of a defined operator (a placeholder) | UNDETERMINABLE (§4.8.4). |
| any other op | No dimensional rule ⇒ the result is UNDETERMINABLE (§4.8.4). It is **not** dimensionless. |

**Angles are the ONE exception to the dimensionless-argument rule, and they must be.** `rad` is one of the eight axes (§4.8.1), so an angle is NOT dimensionless — which means a rule that demanded a dimensionless argument for *every* transcendental would make `cos(θ)` illegal, and `cos(θ)` is the single most common operation in earth science. It would reject the shipped standard library (`lib/solar.esm`: `cos_zenith = sin φ · sin δ + cos φ · cos δ · cos ω`) and `tests/valid/lib_solar_subsystem_inclusion.esm` (`cos(Solar.solar_zenith_angle)`) along with it. The circular functions map an angle to a pure ratio and their inverses map a ratio back to an angle; the hyperbolic and logarithmic/exponential functions do not, and keep the strict rule. This is the only place where tracking `rad` as an axis costs anything, and it is what tracking it buys: a latitude in `deg` stays distinguishable from a bare number.

**And an angle is CONVERTED, not merely admitted.** Admitting `deg` without applying its scale is worse than rejecting it: `sin(θ)` with `θ` declared `deg` and valued 90 returned 0.8939966636005579 — `sin(90 radians)` — in a CONFORMING document, with no diagnostic. An implementation MUST apply the declared scale to reach radians before evaluating a circular function, in every binding. The conversion belongs on the EVALUATION path (the flattened form, §4.7.5 step 4), NOT on the checking path: rewriting `sin(θ [deg])` into `sin(θ * 0.01745…)` where the checker can see it makes the product undeterminable (§4.8.4, a bare literal factor) and silently disables the very rule this paragraph states. `tests/simulation/angle_units_degrees.esm` pins the numbers — `sin(90 deg) = 1`, `cos(180 deg) = -1`, `tan(45 deg) = 1` — and pins a `rad` control beside them, which is what distinguishes "the scale is applied" from "the scale is applied twice". **An array element is converted too.** The conversion reads the argument's unit by the rules above, and those include the array operators: `index`, `reshape` and `transpose` have their source array's unit, `concat` the unit its operands share, an `faq` the unit its ⊕ gives its body, a `makearray` the unit its value regions share, and a `broadcast` the unit of its `fn` applied to its operands. So `cos(index(lat, i))` with `lat` declared `deg` is converted exactly as `cos(lat)` is, and so is `sin(index(lat, j))` inside an `faq` body. Before the checker modelled these operators, reading the argument with the checker's rules left every array element unconverted: `cos(index(lat, 2))` with `lat[2] = 60` returned `cos(60 radians)` = −0.9524129804151563 where 0.5 is right. The checker and the evaluation path now read array units by ONE set of rules, so the conversion and the verdict cannot disagree. `tests/conformance/scalar_operator_semantics/fixtures/angle_array_element.esm` pins the numbers, with a `rad` control.

**An angle meets a pure number.** `rad` is an axis so that angles stay distinguishable from bare numbers in a declaration (above), but where an angle and a pure number meet in a formula, `rad` counts as dimensionless, as in SI, where 1 rad = 1 m/m. A **pure angle** is a unit whose dimension is a nonzero power of `[angle]` and nothing else (`rad`, `deg`, `sr` = `rad²`, `1/rad`); a **pure number** is a unit of empty dimension (`1`, `%`, `ppm`, and, under the §4.8.6 rule, a nonzero bare literal). Wherever this section compares a pure angle with a pure number, the `[angle]` axis is removed from the pure angle and the two are then compared by the ordinary rule, **dimension and exact scale**. The places are: the operands of `+` and `-` (n-ary), of `min` and `max`, the two branches of `ifelse`, the two operands of a comparison, the two sides of an equation (and an observed variable's defining expression against its declared units), and the argument of an op that requires a pure number (the thirteen strict transcendentals and `asin` `acos` `atan`). **Removing the axis keeps the scale**: `rad`ⁿ has scale 1, so it agrees with a pure number at scale 1; `deg` has scale π/180 (§4.8.1), so `θ [deg] + 1`, `ψ [1] = θ [deg]` and `exp(θ [deg])` are scale mismatches exactly as `x [%] + 1` and `exp(x [%])` are, and `θ [rad] + x [%]` is a scale mismatch too. The result of an agreeing `+` `-` `min` `max` or `ifelse` has the pure number's unit: the angle cancels. So `2 * atan(x) + 1.5707963267948966` and `ψ [1] = 1.5707963267948966 - 2 * atan(x)` (with `x` a pure number) check as written under both literal rules (§4.8.6). The rule does NOT reach: two units that both carry `[angle]` (`rad` against `sr` is still a mismatch), a unit that mixes `[angle]` with another axis (`m*rad` against `m`), the operands of `atan2`, `concat` and `makearray`, a `^` exponent (read by value, below), the circular functions (whose argument rule is above), and the undeclared-time derivative comparison of §4.8.4, which compares dimensions alone. Angle CONVERSION is unchanged: a `deg` argument of `sin` `cos` `tan` is still converted to radians before evaluation, and the rule changes no number in any evaluation, only which checks pass. `tests/valid/units_angle_meets_pure_number.esm` pins the accepted forms and `tests/invalid/units_angle_deg_meets_pure_number.esm` the scale refusal.

**Agreement means dimension AND scale.** Wherever the table above requires operands to agree — `+`, `-`, `min`, `max`, `ifelse` branches, comparisons, `atan2` — and wherever a checker compares the two sides of an equation, or an observed variable's defining expression with its declared units, the two units MUST have the same dimension and the same exact scale (§4.8.1). `speed_ms [m/s] = speed_mph [mi/h]` is an ERROR: the dimensions agree and the numbers do not. Scales that multiply to agreement are fine — `speed_mph [mi/h] * c [m*h/(mi*s)]` has the scale of `m/s` exactly — so a conversion is written with a quantity whose declared units carry it. **This reaches a function's argument too.** Wherever the table above requires an argument to be "dimensionless" — the thirteen strict transcendentals, the three inverse circular functions, and the non-angle reading of `sin`/`cos`/`tan` — it means **dimensionless at scale 1**. `exp(x)` with `x` in `%`, and `log(x)` with `x` in `ppm`, are ERRORS, not silent passes: see "A dimensionless argument means scale 1" below.

What is NOT checked: the numeric VALUE of any literal or constant (`speed_mph * 0.4470` is not caught — a bare literal is undeterminable, §4.8.4), an affine offset (§4.8.1), the scale of a `^` EXPONENT (`x^(n [%])`, where the exponent is read by value rather than as a quantity), and the scale of a reaction rate against its stoichiometric order (§7.4 compares dimensions only).

**Transcendentals require a dimensionless argument.** `log(V)` with `V` in `m³` is an ERROR, not a warning and not a silent pass: the Taylor series of a transcendental adds powers of its argument, so an argument with a dimension is dimensionally meaningless. The physics is always written against a reference: the ideal-gas entropy is `n*R*log(V/V0)`, and Arrhenius is `exp(-Ea/(R*T))` — never `exp(-1000/T)` with a bare literal standing in for an activation temperature. `tests/invalid/units_invalid_logarithm.esm` pins the error; `tests/valid/units_dimensional_analysis.esm` and `tests/valid/expr_graphs_variable_deps.esm` pin the well-formed spellings.

**A dimensionless argument means scale 1.** `ppm` is dimensionless at `1e-6` and `percent` at `1/100`, so both satisfy a dimension-only test — which is how `log(x)` with `x` in `ppm` was accepted and evaluated as the natural log of the ppm NUMBER, with no diagnostic. The two readings, the log of the ppm number and the log of the mole fraction, differ by `ln(1e-6) = 13.8155…`, and both are perfectly plausible: EPA MOVES computes `x^p` as `exp(p·log x)` on a sulfur level stored in ppm, because MariaDB has no `pow`. Nothing in the document says which was meant, so a conforming checker **REFUSES** rather than picking one, and the diagnostic MUST name the **repair**, not only the refusal:

```
Argument to 'log' must be dimensionless at scale 1, but is dimensionless at scale 1/1000000 (ppm);
divide by 1 ppm, or by the scale you mean, to state which reading is intended
```

The author then writes `log(x / one_ppm)` with `one_ppm` declared `ppm`, which costs one node, reaches scale 1 exactly (§4.8.1 scales divide), and records the decision in the document. A checker MUST NOT silently normalize instead: normalizing changes the numbers of every existing document that passes a `percent` or a `ppm` into `exp`/`log`, and does it invisibly, since a dimensional report cannot show a scale. This is the same rule as "agreement means dimension AND scale" above, reaching the last place that did not honour it. `tests/invalid/units_discriminator_transcendental_scaled_argument.esm` pins the refusal and `tests/valid/units_transcendental_scaled_argument_repair.esm` pins the repair.

#### 4.8.4 Severity contract

Three outcomes, and only three. The distinction that matters is between *"the file is wrong"* and *"the checker cannot tell"* — collapsing the two is what let the bindings diverge.

| Outcome | Severity | Code | When |
|---|---|---|---|
| **Provable dimensional mismatch** | **hard error** (`is_valid: false`) | `unit_dimension_mismatch` (emitted as `unit_inconsistency` by the structural layer) | Every operand dimension is known and the §4.8.3 rule is violated: adding metres to kilograms, adding metres to kilometres or equating `m/s` with `mi/h` (a scale disagreement), a derivative whose two sides cannot be reconciled by any time unit, a transcendental with a dimensional argument or with a dimensionless argument at a scale other than 1 (§4.8.3 "A dimensionless argument means scale 1"), an unknown whose declared units disagree with its defining equation, a reaction rate that does not match its stoichiometric order (§7.4). |
| **Unresolvable unit string** | **hard error** (`is_valid: false`) | `unit_parse_error` | The declared string does not parse under §4.8.2, or names a symbol absent from the §4.8.1 registry — `"not_a_unit"`, `"1/time"` (`time` is a DIMENSION name, not a unit), `"m/s2"`. This is a defect in the file, not a limit of the checker. |
| **Undeterminable dimension** | **warning**; report `unknown` and SKIP the enclosing check | — | The checker genuinely cannot compute a dimension: a **symbolic exponent** (`k * x^alpha` — a fitted reaction order is ordinary chemistry; an exponent that is a constant expression such as `3/2` is NOT symbolic, §4.8.3 `^`), an **op with no dimensional rule**, an operand naming an **undeclared or out-of-scope** variable (a scoped reference that resolves, §4.9.2, is in scope and has its target's declared units — below), a **bare numeric literal** or a product with one as a factor (`0.5 * y`), a **`+` `-` `min` `max` none of whose operands is determinable** (`1 + 2`, `+(2)`), or an **`ifelse` neither of whose branches is** (`ifelse(c > 0, 1, 2)`, §4.8.3). A sum or `ifelse` with at least one determinable operand or branch is NOT undeterminable: it has that operand's unit (§4.8.3). A check that a bare literal leaves undeterminable or neutral is also evaluated with literals read as dimensionless, which can yield the warning `units_dimensionless_literal_mismatch` (§4.8.6). |

**A scoped reference carries its target's units, across a mount edge too.** An operand `<path>.<name>` that resolves (§4.9.2) — into one of the component's own subsystems (`Leaf.p`, `Atmos.Chem.O3`) or into a top-level model or reaction system of the document (`Leaf.p` naming the top-level `Leaf`) — has the dimension and exact scale of the `units` its target declares, exactly as a bare local name does. This holds whether the target was written inline or mounted by `{ref}` at either mount form (§4.7): after resolution a mounted component is identical to an inline one, so its declared units cross the edge with it. `probe [kg] = Leaf.p_kpa` with `p_kpa` declared `kPa` in a mounted leaf is a provable mismatch, and so is `probe [Pa] = Leaf.p_kpa` (a scale disagreement, §4.8.3). Resolution is §4.6's ("References inside a component"): a bare name is the component's own, a dotted name whose first segment is one of its own subsystem keys is relative to it, and any other dotted name is a top-level system path. A target with no `units` is undeterminable, as any undeclared operand is. Before this was written down every binding typed only the component's own names, so every equation that read a mounted variable was skipped silently, dimension and scale alike (EarthSciAST#414). `tests/invalid/units_mount_{subsystem,toplevel}_{wrong_dimension,scale_mismatch}.esm` pin the refusals and `tests/valid/units_mount_{subsystem,toplevel}_consistent.esm` the agreeing forms.

Two consequences follow, and both have been violated in this repository:

1. **An undeterminable dimension MUST NOT be reported as dimensionless.** Returning "dimensionless" for an op the checker does not model manufactures *false* mismatches against real, well-formed files — every structural op the checker has no rule for (a rewrite-target op, …) would poison the equation containing it. Return "unknown" and skip. The array operators `index`, `reshape`, `transpose`, `concat`, `makearray`, `broadcast` and `faq` are NOT in this class: they have rules (§4.8.3), and where a rule has nothing to read a unit from — an `index` with no operand, a `makearray` with no determinable region, an `faq` whose ⊕ is `*` over a dimensional body — the answer is "unknown", never dimensionless.
2. **An incomplete registry MUST NOT be papered over by downgrading the severity.** If a binding cannot parse `J/(mol*K)` or does not know `V`, the fix is the parser and the registry — *not* re-classifying an unresolvable unit as a warning, and not coercing it to dimensionless. Both of those turn a missing feature into a silently-disabled check across every file in the corpus.

An error is reported at the **JSON Pointer of the node that carries the defect** — `/models/<M>/equations/<i>` for an equation, `/models/<M>/variables/<v>` for a declaration, `/reaction_systems/<S>/reactions/<i>` for a rate.

#### 4.8.5 Declared units on a constant

A bare numeric literal has an undeterminable dimension (§4.8.4): nothing says whether `0.44704` is a pure number or a conversion from mi/h to m/s, so a product containing one is not checked. From **esm 1.2.0** a `const` node MAY declare the unit its `value` is in:

```json
{ "lhs": "speed_ms",
  "rhs": { "op": "*", "args": [
    "speed_mph",
    { "op": "const", "args": [], "value": 0.44704, "units": "m*h/(mi*s)" } ] } }
```

With `speed_ms` declared `m/s` and `speed_mph` declared `mi/h`, the right-hand side has the dimension and exact scale of `m/s` (§4.8.1, §4.8.3), so the equation is checked; declaring `speed_ms` as `kg`, or omitting the constant, is a provable mismatch.

1. **Only on `const`.** `units` is legal on a `const` node and on no other; the schema rejects it elsewhere.
2. **Resolved like a variable's units.** The string is resolved against the §4.8.1 registry with the §4.8.2 grammar. A string that does not resolve is `unit_parse_error`, reported at the **containing expression field** — `/models/<M>/equations/<i>/rhs` or `.../lhs` — the same pointer an undefined name in that expression is reported at. The canonical form (discretization RFC §5.4.10) writes the string in the canonical spelling (§4.8.2), so a `const` declared `m*h/(mi*s)` and one declared `m h/(mi s)` canonicalize alike. A `const` whose units spell `1` (`""`, `"1"`, `"dimensionless"`) loses them there: a scalar one canonicalizes to the bare literal, with a bare literal's dimension.
3. **The unit, not the number.** A unit-bearing `const` has the declared dimension and exact scale in every §4.8.3 rule. In particular it is NOT a neutral literal in a `+`/`-` position, and neither is its unary negation: `x [m] + const(1, units "kg")` and `x [m] + -(const(1, units "kg"))` are mismatches, while `x [m] + const(1)` stays neutral. Its numeric `value` is NEVER checked against its units: `const(0.4470, units "m*h/(mi*s)")` is accepted just as `const(0.44704, ...)` is.
4. **Nothing else changes.** A bare numeric literal, and a `const` without `units`, keep the undeterminable dimension of §4.8.4. §4.8.6 states the rule that will replace this in a future version of EarthSciAST, and the warning that announces it now.
5. **Definitions are checked through their expansion.** An `apply_operator` call has the dimension of its expansion (§9.6.4 rule 2), so a unit-bearing `const` inside a definition body makes every call of that definition checkable. A checker that sees an unexpanded call expands it before propagating dimensions.
6. **Version gate.** A document declaring `esm` below `1.2.0` that carries `units` on any expression node is rejected with `const_units_version_too_old`, naming the offending node's pointer. The gate reads the node's OWN file (§4.7 "Each file is held to its own declared `esm` version"): a unit-bearing `const` inside a mounted 1.2.0 file is legal even when the mounting file declares an older version.

| Code | Meaning |
|---|---|
| `const_units_version_too_old` | File declares `esm` < 1.2.0 but an expression node carries `units` (§4.8.5). |

#### 4.8.6 Bare literals become dimensionless: the warning stage

The neutral literal of §4.8.3–§4.8.5 skips exactly the checks that would catch a unit hidden in a number. `T [K] - 273.15` adopts kelvin, `P_atm [atm] = P_pa [Pa] / 101325.0` and `H [m/s] = 1.4 * phi [m]` are never compared, and `exp(-1370 / T)` has an undeterminable argument, so a document that writes a conversion factor or an activation temperature as a bare number is not checked where it most needs to be. The format is moving to a rule under which a bare numeric literal is a pure number, and a literal that carries a unit says so with a unit-bearing `const` (§4.8.5). This section is the first stage of that move. The new rule produces WARNINGS only.

**The dimensionless-literal rule.** It is the rule set of §4.8.3 and §4.8.4 with one change, the unit of a literal:

1. A bare numeric literal, a unary `+` or `-` of one (negated any number of times), and a `const` that declares no `units` are **dimensionless at scale 1**.
2. **Except zero.** A literal whose value is zero, in any spelling (`0`, `0.0`, `-0.0`, `{"op": "-", "args": [0]}`, a unit-less `const` of value 0), stays neutral exactly as every literal is under the current rule: it adopts its siblings' unit in `+` `-`, `min` `max`, the branches of `ifelse`, comparisons, `concat` operands and `makearray` values, and a product with it as a factor is undeterminable. So `max(x, 0)`, `ifelse(c, x, 0)`, `x > 0` and `ic(q) = 0.0` are fine under both rules.
3. **Nothing else changes.** A symbolic exponent, an undeclared or out-of-scope operand and an op with no dimensional rule stay UNDETERMINABLE (§4.8.4). A `^` exponent is still read by value, and a unit-bearing `const` still has its declared unit.

Under this rule `x [m] + 1` is a mismatch. `0.5 * y [m]` has unit `m`. `1 + 2` is dimensionless, so `L [m] = 1 + 2` is a mismatch. `T [K] - 273.15` is a mismatch and is written `T - const(273.15, units "K")`. `exp(-1370 / T)` has an argument of dimension 1/[temperature]. `P_atm [atm] = P_pa [Pa] / 101325.0` is a scale mismatch. `dx [m] = 1 / 64` equates a length with a pure number, and `H_ice [m] > 0.01` compares one with a pure number. `2 * 3.141592653589793 * f [1/s] * tau [s]` is dimensionless, as a phase should be. A nonzero literal is not undeterminable under this rule, so §4.8.4 consequence 1 does not apply to it.

**Check sites.** The two rules are compared site by site. The sites are every equation, initial-condition equation and reaction rate the units checker covers, in every top-level model and reaction system and in every inline subsystem at any depth (a `{ref}` mount once resolved, §4.7):

- each element of a model's `equations` and `initialization_equations`, and of a reaction system's `constraint_equations`, at its own pointer (`/models/<M>/equations/<i>`, `/models/<M>/initialization_equations/<i>`, `/reaction_systems/<S>/constraint_equations/<i>`, `/models/<M>/subsystems/<Sub>/equations/<i>`, …): every operator rule inside either side, and the comparison of the two sides in dimension and scale (§4.8.3). When the left-hand side is `D(x)` taken with respect to an undeclared independent variable, the derivative is undeterminable and the comparison is replaced by the §4.8.4 rule that no time unit can reconcile the two sides when `[x]` divided by the right-hand side's dimension has any axis other than time;
- each reaction `rate`, at `/reaction_systems/<S>/reactions/<i>` (or under `…/subsystems/<Sub>/`): every operator rule inside the rate expression, typed through its expansion when it is a surviving definition invocation (§9.6.4 rule 2). The rate is not compared with its stoichiometric order (§7.4) here.

The unit environment of a site is its component's own declarations plus the scoped references of §4.8.4, and the undeclared independent variable has the time dimension in seconds (§4.9.1). A site's verdict under a rule is FAIL when that rule finds a provable dimension or scale mismatch anywhere in the site, and PASS otherwise, including when the check is skipped as undeterminable.

**The warning.** Every binding evaluates every site under both rules. Where the dimensionless-literal rule gives FAIL and the current rule gives PASS, a binding MUST emit `units_dimensionless_literal_mismatch` at warning severity, once per site, as a unit warning whose `path` is the site's pointer. Its message names the site's pointer, the bare literals involved where they can be determined (at least the nonzero literals of the site), and the mismatch the dimensionless-literal rule found, which states the unit the check needed. It also points at the repair, `const(value, units "...")` (§4.8.5). A site that the current rule already FAILS gets no warning, because it is already an error.

**Validity is unchanged.** Errors and `is_valid` MUST be decided by the current rule alone: `units_dimensionless_literal_mismatch` never makes a document invalid, and no document changes validity at this stage.

**A future version of EarthSciAST makes the dimensionless-literal rule the rule.** These warnings then become `unit_dimension_mismatch` errors (§4.8.4), and items 1 and 2 above replace the neutral-literal text of §4.8.3–§4.8.5. An author clears a warning now by writing the unit the literal carries: `T - const(273.15, units "K")`, `P_pa / const(101325, units "Pa/atm")`, `exp(-const(1370, units "K") / T)`. Where a literal really is a pure number and the warning is for the quantity next to it (`dx [m] = 1 / 64`), the left-hand side's unit belongs on a `const` instead: `dx = const(0.015625, units "m")`.

**No version bump.** The warning adds a diagnostic and changes no document's shape or validity, so it applies to a document of any declared `esm` version and arrives without a version bump, as purely additive changes do. The rule change, when it arrives in a future version of EarthSciAST, is a breaking change and is announced as one.

`tests/conformance/dimensionless_literal/` pins the warning: one equation per pattern class above, controls that must not warn, and the exact warnings that the `tests/valid` files pinning today's neutral literal now carry.

| Code | Meaning |
|---|---|
| `units_dimensionless_literal_mismatch` | WARNING. A check site that the current neutral-literal rule passes or skips fails when bare numeric literals other than zero are dimensionless at scale 1 (§4.8.6). It becomes an error in a future version of EarthSciAST. |

### 4.9 Name Resolution: what a checker MUST NOT call undefined

`undefined_variable`, `undefined_parameter`, `event_var_undeclared` and `unresolved_scoped_ref` are hard errors, so every symbol this section declares to be **in scope** is a symbol a checker MUST resolve. Each rule below is pinned because a binding got it wrong and rejected a conforming file in the shared corpus.

#### 4.9.1 Implicitly-declared symbols

Three classes of symbol are in scope in a model's expressions **without appearing in its `variables` map**. None of them is an `undefined_variable`.

| Symbol | Where it comes from | Pinned by |
|---|---|---|
| **The independent variable** — `domain.independent_variable`, default `"t"` | §11.3. Every time-dependent model may write `t` in an equation, a condition, or an event affect; an analytic forcing `A*sin(omega*t)` is the ordinary spelling. Its dimension is the time dimension (`s`). | `tests/valid/cadence/pure_pointwise.esm` |
| **Spatial coordinate names** | §11.4. A coordinate expression's free symbols name spatial coordinates: `x`, `y`, `z`, `lon`, `lat`, `lev`. A checker resolves as a coordinate any free symbol that is (i) a key of `index_sets`, (ii) the value of a `dim` field on **any** Expression node, or the `wrt` of a `partial` node (the spatial derivative — §4.2; a `D` whose `wrt` names an axis other than the literal `t` and other than the document's own `domain.independent_variable` is read as `partial`, while one naming the independent variable is the time derivative and names no coordinate), anywhere in the document — these are axis-naming scalar fields, resolved **structurally by field, without regard to the enclosing `op`** (a `dim` on a user rewrite-target op names a coordinate exactly as a `dim` on `grad` does), or (iii) one of the conventional coordinate names `x`, `y`, `z`, `lon`, `lat`, `lev`, written free on either side of an initialization equation — any equation that mentions `ic` (§11.4.3), not only an explicit `ic(u) ~ …`, whose right-hand side §11.4 *defines* to be a coordinate expression — where it names no declared variable. So `ic(u) ~ 2·lon`, `2·ic(u) ~ 2·lon` and `ic(u) + lon ~ 0` all read `lon` as a coordinate. In such an equation an undeclared name is a coordinate only by (i), (ii) or (iii); any other undeclared name, `ic(y) ~ k·undefined_xyz` for instance, is `undefined_variable` (§4.9.5), and the independent variable is never a coordinate (an initialization equation reads `t` at the run's start, §11.4.2). Its dimension is the coordinate's; where undeclared, treat it as `unknown` (§4.8.4), never as an error. | `tests/valid/initial_conditions/expression_ignition_front_1d.esm`, `tests/spatial/*.esm` |
| **`_var`** | §6.4. The operator-model placeholder, substituted with each matching **ODE state** of the target system at `operator_compose` time — the set `ode_states` returns (§6.3.1), never the observed or algebraic unknowns. It is legal **wherever an ODE state is legal** — including an equation LHS/RHS, a continuous-event `affects` / `affect_neg` LHS, and a parameter update handler's `read_vars`. A checker MUST NOT emit `event_var_undeclared` for `_var` in a model that is operator-composed or that is a coupling target. | `tests/valid/full_coupled.esm` |

##### 4.9.1.1 A DECLARATION MUST NOT spell one of them (`reserved_variable_name`)

Two of those three symbols are **globally scoped**: the independent variable and
`_var` are in scope in every model, resolved **by name**, everywhere. A
declaration spelled with one of them therefore does not shadow the implicit
symbol — the implicit symbol shadows *it*, and the declaration becomes
unreachable. Declaring one is a **hard error** (`is_valid: false`), code
`reserved_variable_name`.

**The reserved set is `{ domain.independent_variable (default "t"), "_var" }`**,
and this section is its normative home: the sibling `reserved_index_symbol`
rule — which rejects a `faq` binder (a `ranges` key or an `output_idx`
entry, §4.3.1) spelled with one of these names, for the same reason and with the
same silent failure mode — uses **this** set, so the two cannot drift apart. It
follows the *document*: a file that renames its independent variable to `s`
reserves `s` and **frees** `t`, which is then an ordinary name like any other.
Spatial coordinate names are **not** in the set:
`x`, `y`, `lon` resolve as coordinates only in a coordinate position (§11.4), and
`tests/valid/units_dimensional_analysis.esm` declares `x` as an ordinary position
variable.

**The rule covers the three declaration maps**, and reports at the offending key:

| Site | Pointer |
|---|---|
| `models[M].variables` | `/models/<M>/variables/<name>` |
| an inline SUBSYSTEM's `variables`, at any depth | `/models/<M>/subsystems/<S>/variables/<name>` |
| `reaction_systems[S].species` | `/reaction_systems/<S>/species/<name>` |
| `reaction_systems[S].parameters` | `/reaction_systems/<S>/parameters/<name>` |

All three declare symbols of the assembled system — a species and a reaction
parameter become symbols of the derived ODE system exactly as a `variables` entry
does (§7.4) — so all three collide identically. A subsystem is a model (§4.7),
so its `variables` map is a declaration map like any other and a checker MUST
recurse into every inline subsystem — a MOUNTED subsystem is the shape issue
#200 was reported in, and a `ref` mount has been spliced in by the time
structural validation runs.

**Why a hard error and not a warning.** The three things this cost in practice
are the whole argument, and the third is why the severity is not negotiable
(reported as issue #200, from a WRF-Fire fuel-moisture component that declared
its fuel time-lag constant as `t`):

1. the document **validated**;
2. built bare, the model reported the observed as having *no defining
   expression* — a diagnostic about the wrong thing;
3. built with a subsystem mounted, every equation that read `t` **silently
   received the simulation time instead of the declared quantity**, so
   `log(t)` was `-inf` at `t = 0` and every number downstream was finite,
   plausible and wrong.

Silence is the failure mode §4.8.4 and §4.9.5 already refuse to accept elsewhere,
and it is deterministic and statically decidable here: the collision is visible in
the declaration map alone. Nothing an author wants is lost by rejecting — a
declared name is the author's free choice, so the fix is to spell it anything
else.

**Why the schema does not enforce it.** The reserved name is the *value of
another field* (`domain.independent_variable`), which JSON Schema cannot
express; a hard-coded `propertyNames: {not: {const: "t"}}` would reject a
conforming document that renames its independent variable, and would be silent
about the renamed one. A schema rejection would also pre-empt the check it
replaces: a schema-invalid file never reaches structural validation
(CONFORMANCE_SPEC §7.1.2), so the finding could not be pinned where it belongs.
The rule is a structural check in every binding, and the schema is unchanged.

Fixtures: `tests/invalid/reserved_variable_name_observed.esm` (the reported
shape), `…_parameter.esm` (both reserved names, including the ERA5 short name
`t` for air temperature — how this reaches a real document), `…_species.esm`
(the two reaction maps), `…_subsystem.esm` (an inline subsystem — the mounted
shape of #200), `…_renamed_independent.esm` and its valid twin
`tests/valid/independent_variable_renamed.esm` (the reserved name follows
`domain.independent_variable`; a binding that hard-codes `"t"` fails one of the
two).

##### 4.9.1.2 A declared name MUST NOT contain a control character

A key of a declaration map MUST NOT contain a NUL or any other C0 control
character (U+0000–U+001F) or DEL (U+007F). The declaration maps are the
top-level `models`, `reaction_systems`, `data_sources`, `enums`,
`index_sets`, `coordinates`, `operators` and
`coupling_roles`, each component's `variables`, `species`, `parameters`,
`subsystems` and `operators`, and a `metaparameters` block. Such a
name cannot be written in the expression syntax (§4.1). A reference to it is
just as unreadable, and a binding that interns names cannot represent a NUL at
all (Julia's `Symbol` rejects one). The schema enforces the rule through
`$defs/Identifier`, so a document carrying such a name fails schema validation
at load, in every binding, before any build sees it.
`tests/future/security/null_byte_injection.esm` exercises it.

##### 4.9.1.3 A component or variable key MUST NOT contain `.` (`dotted_declaration_key`)

A scoped reference is split on `"."` and walked one segment at a time (§4.6,
§4.9.2), so a segment can never contain a `.`. A key that does could not be
reached by the walk, and could collide with a path the walk does reach (a
top-level model `A.B` declaring `c` against model `A`'s subsystem `B` declaring
`c`). A key of a map whose keys are walked by scoped references MUST NOT
contain `.`: the top-level `models`, `reaction_systems` and `coupling_roles`,
and each component's `subsystems`, `variables`, `species` and `parameters`.
`validate()` reports each such key as `dotted_declaration_key` at the key's
pointer (`/models/A.B`, `/models/M/variables/x.y`), and a build refuses the
document with the same code. The schema enforces the rule as well, through
`$defs/ComponentKey`. The other declaration maps of §4.9.1.2 are not walked by
scoped references and keep their dotted names: an import's `prefix` writes
`coarse.x` into `index_sets` and `operators` (§9.7.7), and a mount writes
`Host.scale` into the flattened `operators` registry (§9.6.4).
`tests/invalid/dotted_declaration_key_model.esm` and
`tests/invalid/dotted_declaration_key_variable.esm` pin the two forms.

##### 4.9.1.4 A model and a reaction system MUST NOT share a key (`duplicate_component_key`)

The first segment of a scoped reference is looked up in the top-level `models`
map or the top-level `reaction_systems` map (§4.6), so the two maps form one
namespace. A key that appears in both MUST be refused at load: with model `X`
declaring `u` and reaction system `X` declaring `c`, the walk could not tell
which `X` the reference `X.c` starts from. `validate()` reports the collision
as `duplicate_component_key` at the reaction system's pointer
(`/reaction_systems/X`), and a build refuses the document with the same code.
Within one map the keys are distinct already, because a JSON object holds one
value per key; the same holds for each component's `subsystems` map, so with
this rule the keys the walk looks up are distinct at every level.
`tests/invalid/duplicate_component_key.esm` pins the rule.

##### 4.9.1.5 The independent variable MUST NOT contain `.` (`dotted_independent_variable`)

`domain.independent_variable` names the implicit time symbol every model reads
by name (§4.9.1, §4.9.1.1). Flattening names each declaration by its dotted
path (§10.7), so every flat name of a declared variable contains a `.`. An
independent variable spelled with a `.` could equal one of those flat names:
with `independent_variable: "A.x"` and model `A` declaring `x`, inside `A` the
name `x` is the variable and `A.x` is time, yet both flatten to `A.x`, and the
flattened system can no longer tell them apart. The independent variable is
therefore an identifier and MUST NOT contain `.`. A loader refuses such a
document, `validate()` reports it as `dotted_independent_variable` at
`/domain/independent_variable`, and a build or flatten refuses the document
with the same code. The schema enforces the rule as well, through a pattern on
`independent_variable`. `tests/invalid/dotted_independent_variable.esm` pins
the rule.

##### 4.9.1.6 A walked key MUST NOT be empty (`empty_declaration_key`)

A key of a map listed in §4.9.1.3 is a segment of a scoped path, and the empty
string is not a usable segment: a reference to a variable of a model keyed `""`
would have to begin with `.`, and a variable keyed `""` would make its owner's
path end in `.`. Such a key MUST NOT be empty. `validate()` reports each empty
key as `empty_declaration_key` at the key's pointer (`/models/`, whose last
reference token is the empty key), and a loader and a build refuse the document
with the same code. The schema enforces the rule as well, through
`$defs/ComponentKey`. `tests/invalid/empty_declaration_key.esm` pins the rule.

#### 4.9.2 Scoped references are ARBITRARY DEPTH

§4.6 defines a scoped reference as a dot path of unbounded length: `A.B.C.variable` walks `A` → `B` → `C`. A resolver MUST **walk** the path — take the last segment as the name and resolve the preceding segments one at a time against each parent's `subsystems` map.

A resolver MUST NOT split on `"."` and treat segment `[0]` as the system and segment `[1]` as the variable. That two-segment shortcut turns every three-or-more-segment reference in the corpus into a spurious `unresolved_scoped_ref` (`"Meteorology.Temperature.surface_temp"` is reported as *variable `Temperature.surface_temp` not found in system `Meteorology`*), and it is the single defect behind the scoped-reference rejections in `tests/valid/scoped_refs_coupling.esm`, `tests/scoping/deep_nesting_scoped_references.esm`, `tests/scoping/hierarchical_scoped_references.esm` and `tests/scoping/scoped_reference_resolution.esm`.

The same walk applies to the **system** position of a coupling entry (`systems`, `from`, `to`): `"EarthSystem.Atmosphere.Chemistry"` names a subsystem three levels down, not a nonexistent top-level system (`undefined_system`).

#### 4.9.3 Where a scoped reference may appear

Anywhere an expression may name a symbol. In particular a **reaction `rate` expression MAY contain scoped references** — a rate that depends on a coupled system's temperature or photolysis rate (`"MeteorologicalSystem.solar_intensity"`, `"AtmosphericChemistry.O3"`) is ordinary atmospheric chemistry, and is exactly what `tests/valid/events_cross_system.esm` exists to pin. A checker that resolves a rate's free symbols against the *local* reaction system's species and parameters only, and reports `undefined_parameter` for anything dotted, is wrong.

#### 4.9.4 Equation balance (`equation_count_mismatch`)

The check is **unknowns vs equations**, not *ODE states vs time-derivative equations*. Since 1.0.0 this is also the only thing it *could* be: `unknown` is the declared type, and ODE-state-ness is derived from the very equations being counted (§6.3.1).

- An equation is **credited** whichever form its LHS takes: a derivative LHS (`D(x)/dt ~ …`), a bare-variable LHS (`x ~ …`, an observed/algebraic equation), or an **expression LHS** (`H*H*SO4 ~ Ksp`, an implicit algebraic constraint). A checker that credits only a *bare-variable derivative* LHS undercounts every algebraic equation in the system.
- For `system_kind: "nonlinear"` (algebraic equilibrium — no time derivative at all) and for the algebraic block of a DAE, the balance is between the **unknowns** and the **equations**, of any form. `tests/valid/nonlinear_isorropia_shape.esm` declares two unknowns (`H`, `SO4`) and two algebraic equations (`H ~ …` and `H*H*SO4 ~ Ksp`) and is BALANCED; a checker that reports "1 ODE equation, 2 unknowns" has miscounted, not found a defect.
- An equation that mentions `ic` (§4.2) is an **initialization equation** (§11.4.3) and MUST NOT be counted into the main balance, whatever form its left-hand side takes. Initialization equations have their own balance, the initialization balance of §11.4.3, which a build checks. *(Before 2.5.0 the separate block was the `initialization_equations` field, §6.2; a loader moves its equations into `equations` as `ic` equations, §11.4.4, so they are counted the same way.)*


**Where the balance is checked (Q-134 ruling 2026-12-21).** The count is made at two layers, over two different systems.

1. **At validate, per model.** For each top-level model, `validate()` counts the unknowns the model declares, together with those its inline subsystems declare at every depth, against the non-`ic` equations the model and those subsystems hold. A subsystem is counted with its top-level model, not on its own, because a parent may write an equation for a subsystem's unknown (`D(Sub.x) ~ …`) and the two only balance together. An arrayed unknown (item 2) counts as one unknown, and all the equations that write it (a whole-variable equation, element equations, region equations) count as one equation between them, so an interior stencil written with one equation per boundary is not three equations' worth; whether they cover it exactly once is checked at flatten, where the extents are known. A reaction system, top-level or a subsystem, is not counted: the equations it lowers to are derived one per species it emits an equation for (esm-libraries-spec §4.6.1), so it contributes nothing to either side. An equation counts for the model that holds it, whichever model's unknown it defines, so an equation for another top-level model's unknown (`D(Other.x) ~ …`) is no finding here when the counts agree, and it is flatten (item 2) that refuses a system such an equation leaves with a conflict or without a balance. Two kinds of model are not checked here, because their equations only balance after composition: a model that a `coupling` entry names in `systems`, `from` or `to` (by its first segment), and an operator model (§6.4), one whose equations mention `_var`. A mismatch is reported as `equation_count_mismatch` at `/models/<M>`, with `details` `unknowns` (the unknowns as paths relative to the model, `x` or `Sub.x`, sorted), `equations` (the count) and, when some unknown is the target of no equation, `missing_equations_for` (sorted). Only those three fields exempt a model (Q-153 ruling 2026-12-21): a model named only by a `coupling_import` `bind`, a `callback`, an `operator_apply` or an event target is still checked, since none of those supplies equations for its unknowns.
2. **At flatten, over the whole flattened system.** Flattening (§10.7) checks the composed system once, after every coupling entry has been applied: the non-`ic` equations of the flattened system against its unknowns, where a reaction-system species that no flattened equation targets (by a `D(X)` or a bare `X` left-hand side) is not counted. Such a species is the inert or catalyst case of esm-libraries-spec §4.6.1: no equation is derived for it, the flattened system leaves it unconstrained on purpose, and the backend holds it (or refuses the system) as that section says, so it is not a balance defect. A flatten MUST refuse a mismatch with `equation_count_mismatch`, naming both counts and the unknowns no equation targets. A build that refuses the system for a more specific reason found in the same pass (an initialization equation that reads a state, `ic_reads_state`, §11.4.2, or an unknown defined twice, CONFORMANCE §5.52) reports that reason rather than the count, since the count's mismatch is then only its symptom; and a build that removes equations on purpose (`esm_problem`'s `strip`, API_SPEC.md §5.8) counts the document before stripping, not after. An unknown is **arrayed** here when it declares a `shape`, when the pointwise lift (§10.5) gave it one, or when some equation writes it element by element (a left-hand side containing `index` or `faq`), since a document may write an array without declaring its shape. An arrayed unknown counts as one unknown, and the equations that write it as one equation, **when their left-hand sides cover its index space exactly once** (Q-149 ruling 2026-12-21):

   - *The region an equation writes.* A whole-variable left-hand side (`u`, `D(u)`) writes every element. `index(u, k₁, …, kₙ)` (or its `D`) with every subscript an integer literal writes that one element. A `faq` whose `expr` is such a target writes a box: each subscript is an output index `s` of the `faq`, or `s + c` / `s - c` with `c` an integer literal, the output indices are distinct, and each ranges over `[start, stop]`, over `[start, step, stop]` with a nonzero step, or over a declared `interval` index set `{ "from": … }` without `of`, which is `[1, size]`. The bounds and the step are integers in a flattened document, so the elements written are known: along that axis, the subscript `s + c` writes the indices `start + c, start + step + c, …` as far as `stop + c`. A stepped range therefore writes only every `step`-th index of its extent (Q-149, amended 2026-12-23).
   - *The index space.* The variable's declared `shape`, when every index set in it has a known size (an `interval` with `size`), each axis being `[1, size]`. Otherwise the smallest box containing every element its equations write: on each axis, from the smallest index written to the largest (a document may index an undeclared array from an origin other than `1`, so the space does not start at `1` by default).
   - *The check.* The regions MUST NOT overlap, and together they MUST cover the index space; a whole-variable equation is one region covering all of it. A flatten MUST refuse a gap or an overlap with `equation_count_mismatch`, naming the unknown and one element left uncovered (`u[2]`) or one element written twice (`u[5]`, with the two equations' regions). Stepped ranges are checked like unit-step ones: `[1, 2, 9]` and `[2, 2, 10]` cover `[1, 10]` exactly, `[1, 2, 9]` alone leaves `u[2]` uncovered, and `[1, 2, 9]` beside `[1, 3, 10]` writes `u[1]` twice. An element written outside a declared index space is refused the same way, naming that element.
   - *Unanalysable regions.* When some equation writing the unknown has a left-hand side of any other form (a ragged `of` range, a subscript that is not one of the forms above), the cover of that unknown is not checked, and it still counts as one unknown with one equation. A binding MUST NOT refuse a system on the cover of such an unknown.
   - *At build.* A build that evaluates an observed array defined in pieces (§6.3.1) knows every cell each piece writes, one with a literal subscript in a `faq` (`faq{i}(w[i, 1])`) included, so it checks the cover of that array exactly. It MUST refuse a gap, an overlap or an element outside the index space with `equation_count_mismatch`, naming the unknown and one such element. The bullet above binds a flatten, which does not evaluate. An undeclared array whose smallest index written is not `1` is balanced, but a build MAY refuse it with `unsupported_construct`.
   - *Cost.* Checking a cover compares the number of elements the boxes hold with the space's volume and tests the boxes for overlap. Neither depends on how long a range is: a stepped range holds `(stop - start) / step + 1` indices, rounded down, and two stepped ranges share an index when their starts agree modulo the greatest common divisor of their steps and their first common index is inside both. An implementation SHOULD index boxes across their axes to prune overlap queries, including for strips that share a first-axis extent. To find a gap, it can use covered volume to narrow the search to a deficient part of the space without enumerating elements.

   An arrayed unknown no equation writes is a missing equation, as for a scalar.

For a document with no reaction systems and no coupling entries, a successful flatten preserves the sum of the per-model counts (the namespacing property `P-flatten-balance-is-per-model-sum` in `formal/`). The region-cover check can still refuse an uncoupled document whose counts agree, for example when its region equations leave a gap. The flatten-time count also catches imbalances introduced by composition.

#### 4.9.5 Reference integrity applies to EVERY expression-bearing field

A checker MUST resolve the free symbols of **every** Expression in the document, wherever it appears — not only the ones in `equations`. This is pinned because it was false in every binding: the reference-integrity walkers descended `models[*].equations` (and reaction `rate`) and **nothing else**, so an undefined name anywhere else in the document was invisible to all five. Thirteen fields carry an Expression; eleven of them were unchecked.

| Expression-bearing field | JSON Pointer of the defect | Code |
|---|---|---|
| `models[M].equations[i].{lhs,rhs}` | …`/equations/i/rhs` | `undefined_variable` |
| `models[M].variables[v].update.{when,expression}` | …`/variables/v/update/expression` | `undefined_variable` |
| `models[M].guesses[v]` | …`/guesses/v` | `undefined_variable` |
| `models[M].variables[v].{lb,ub}` (reference or expression form, §6.3.2; every free reference of an expression bound) | …`/variables/v/lb` | `undefined_variable` |
| `models[M].initialization_equations[i].{lhs,rhs}` | …`/initialization_equations/i/rhs` | `undefined_variable` |
| `models[M].continuous_events[i].conditions[j]` | …`/continuous_events/i/conditions/j` | `undefined_variable` |
| `models[M].continuous_events[i].{affects,affect_neg}[j].rhs` | …`/affects/j/rhs` | `undefined_variable` |
| `models[M].discrete_events[i].trigger.expression` | …`/discrete_events/i/trigger/expression` | `undefined_variable` |
| `models[M].discrete_events[i].affects[j].rhs` | …`/discrete_events/i/affects/j/rhs` | `undefined_variable` |
| `models[M].tests[i].assertions[j].reference` | …`/tests/i/assertions/j/reference` | `undefined_variable` |
| `reaction_systems[S].reactions[i].rate` | …`/reactions/i/rate` | `undefined_parameter` |
| `reaction_systems[S].constraint_equations[i].{lhs,rhs}` | …`/constraint_equations/i/rhs` | `undefined_variable` |
| `reaction_systems[S].{continuous_events,discrete_events}[i]` (every field the `models` rows above list) | …`/discrete_events/i/trigger/expression` | `undefined_variable` |
| `reaction_systems[S].tests[i].assertions[j].reference` | …`/tests/i/assertions/j/reference` | `undefined_variable` |
| `models[M].variables[v].update.from.unit_conversion` | …`/variables/v/update/from/unit_conversion` | `undefined_variable` |
| `coupling[i].connector.equations[j].expression` | …`/connector/equations/j/expression` | `unresolved_scoped_ref`; a bare name other than a loop symbol the expression binds or the independent variable: `undefined_variable` (§10.3) |
| `coupling[i].transform` (Expression form) | `/coupling/i/transform` | `unresolved_scoped_ref`; a bare name other than a loop symbol the transform binds or the independent variable: `undefined_variable` (§10.4) |

**The set of DECLARATION sites must be complete, or this rule turns into false REJECTS.** A name resolves if it is declared in `models[M].variables`, is a species of a reaction system, is bound by an enclosing construct (a `faq`/`integral` index or bound `var`, a `dim` name), **or is injected by a `callback` coupling entry — `coupling[i].config.callback_variables[j].name` IS a declaration site.** And there are **no bare/undeclared names**: a forcing field delivered by the host at runtime MUST still be declared — as a `parameter` carrying the `update` that supplies it (§5.4). An undeclared forcing name is indistinguishable from a typo — which is exactly the false negative this section closes — so the escape hatch cannot coexist with the rule.

**And within an Expression, the walk MUST descend every child field, not just `args`.** An `ExpressionNode` carries seven further Expression-valued children: `expr`, `filter`, `key` (`faq`), `lower`, `upper` (integral bounds), `values` (makearray) and `bindings` (apply_operator). A hand-rolled walker that recurses `args` alone misses an undefined name in any of them *even inside an equation*. (`ranges` and `regions` carry load-time metaparameter/index expressions rather than runtime variable references, and are a separate concern — §9.7.6.)

**`join` is the mixed case, and the distinction is load-bearing.** A `join` clause holds no Expression children at all — it is an object of plain strings — so the walk above has nothing to descend into there. But those strings are **not** structural metadata: an `overlap` clause's `src_env` / `tgt_env` name const-array **factor variables**, and an `on` key column MAY name a declared component-local buffer. They are variable references that merely happen to be *encoded as strings*; they resolve against the same variable registry every other reference does, and flattening therefore dot-namespaces them under a declared-local gate — normatively, **CONFORMANCE_SPEC §5.5.6**. What keeps them out of *this* section's undefined-name rule is not that they are non-references but that an `on` column is **polymorphic**: a loop symbol bound by the enclosing `ranges`, a document-scoped index set (§9.7.5), or a declared local variable — and only the last of the three lives in the variable namespace. Handing every join string to the free-symbol walk would therefore manufacture false rejects, which is precisely the failure mode this section exists to prevent. A binding MAY diagnose a join name that resolves nowhere, but it must do so against the variable **and** index-set registries under that gate, not through this walk.

The rule is one sentence — *resolve the free symbols of every Expression* — and the way to satisfy it is one shared traversal (a `mapChildren`/`forEachChild` combinator over the node's Expression-valued fields), used by every pass. Every binding that hand-rolled a per-pass walker grew this hole, and grew it in a different place. `tests/invalid/undefined_variable_in_*.esm` and `tests/invalid/unresolved_scoped_ref_in_*.esm` pin one fixture per field, container and sidecar alike.

**A site carries the same code on a reaction system as on a model.** A reaction system's constraint equations, events and inline-test references are the same sites as a model's, so an undefined name in one is `undefined_variable`, never `undefined_parameter`. Only a reaction `rate` reports `undefined_parameter`. `tests/invalid/undefined_variable_in_reaction_system_*.esm` pin the four reaction-system sites: a test reference, a constraint equation, a discrete event trigger and a continuous event condition.

**And the duty is the EVALUATOR's too, not only the validator's.** A binding that
resolves free symbols correctly in `validate` and then evaluates an unresolvable
name anyway has not satisfied this section — it has moved the failure from a
message to a number. An evaluator MUST NOT produce a value for a name bound in
none of the scopes available where it evaluates; it MUST fail closed, naming the
name. A NaN sentinel is specifically **not** enough. A sentinel is a number, so
nothing downstream can tell it from a NaN the model computed; and a sentinel only
poisons a result while every operation it meets propagates NaN, which is what
§4.2 requires of `min`/`max` but not what every language's native functions do
(Rust's `f64::max` returns the other operand). Under such a function,
`max(known, undeclaredFloor)` quietly evaluates as `max(known)` — the undeclared
operand does not poison the result, it *vanishes from it*, and every digit
downstream is finite and plausible. Where a binding has
more than one route from a document to a value (a per-step route and a build-time
pipeline are both routes), the check MUST be one shared implementation every
route invokes; this is normatively **CONFORMANCE_SPEC §5.23**, and it is stated
here because it was violated twice on the same route by two different names.

#### 4.9.6 An observed dependency cycle (`observed_cycle`)

An **observed** unknown is *defined* by the RHS of the equation whose LHS names it (§6.3.1), so a model's observed definitions induce a dependency graph over the observed names: `V → W` whenever `W` occurs free in `V`'s defining RHS and `W` is itself an observed of the same model. A **cycle** in that graph — `wscale → gamfac → hpbl → wscale` — means no evaluation order satisfies every definition. Every binding MUST reject it, with diagnostic `observed_cycle`, and the diagnostic MUST **name the observeds on the cycle**.

This is a **structural** check, not a build-time one: the graph is a function of the equations alone — no shapes, no values, no solver — so it is decided in `validate`, at the same layer as `undefined_variable` and `equation_count_mismatch`, and it is a **hard error** on the same grounds every other provable conflict in this section is (§4.8, "provable mismatch"). A binding MAY *additionally* fail its build; it MUST NOT rely on the build to be the only place this is caught.

**Naming the cycle is the requirement, not a nicety.** A binding whose build tolerates the cycle and proceeds will materialize the observeds in some order and then read one that has no value yet — and the name it reports is whichever the walk reached first, which is typically an observed that is declared, referenced and defined perfectly well. That is what this diagnostic replaces: a report against an innocent variable, from a stage that had already lost the information needed to say what was actually wrong.

**The recurrence self-edge is not one of these edges.** A §4.3.1.1 recurrence **candidate** — an array-shaped unknown with at least one `index` self-read in its own defining RHS — has its self-edge `V → V` dropped from this graph, because a causal self-read is an *ordering within* one variable rather than a dependency between two. The exemption is gated on **candidacy**, never on the well-foundedness verdict (CONFORMANCE_SPEC §5.19.5): gating on the verdict makes an ill-founded self-read non-exempt, so this check fires first and the `recurrence_not_wellfounded` / `recurrence_unsupported_form` diagnosis is never reached. Equally, it is gated on candidacy rather than on "is this a self-edge at all": a scalar `x ~ x + 1`, or a bare `s ~ s + 1` over an array, has no axis to fold along, can never be a recurrence, and IS a cycle of length one — `observed_cycle` names it.

**The two walks must see the same tree.** The edge set is built from the free symbols of the defining RHS, which §4.9.5 requires to descend *every* Expression-valued child field — `bindings` and `axes` included. A binding whose *candidacy* walk descends a smaller set than its *edge* walk has a self-read that is visible as an edge and invisible as a candidate, and it will reject a legal recurrence as a cycle of length one. This is reachable rather than theoretical: `apply_operator` carries its call-site arguments in `bindings`, and from `esm: 0.9.0` a reference survives to validation uninlined (§9.6.4 rule 2), so a self-read bound to a definition parameter (`twice(v = s[k−1])`) arrives still wrapped. The fix is to widen the *walk*, never the *rule* — the exemption stays "an array-shaped unknown with at least one `index` self-read in its own defining RHS", which is still narrower than "reads its own name". Narrowing the edge walk instead is wrong: a definition binding naming a *different* observed is a real dependency once the application expands.

**Recurrence groups are exempt the same way.** Every edge between two members of a §4.3.1.2 recurrence group **candidate** — a strongly connected component of two or more array-shaped observeds whose internal edges are all carried by `index` reads — is dropped from this graph, gated on candidacy for the same reason. A component with a scalar member, or one held together by bare reads, is no candidate and is reported here.

**Reporting.** The pinned pair is `(observed_cycle, /models/<M>)` — a cycle belongs to no single equation, so it pins at the model, exactly as `equation_count_mismatch` does. The `details` object carries `cycle`, the path in traversal order with the entry node repeated to close it (`["wscale", "gamfac", "hpbl", "wscale"]`); this is a **path**, not one of the §7.1.0 name lists, so it is ordered semantically rather than lexicographically. A binding reports **one** cycle per model. The traversal MUST be deterministic — sorted roots, sorted successors, both in Unicode code-point order as in §4.9.7 — so a binding names the same cycle on every run; `details.cycle` and the prose, as everywhere else, are not pinned across bindings (CONFORMANCE_SPEC §5.19.5).

A cycle among observeds is distinct from `circular_dependency` (§4.9.7), which is the same cycle when it crosses a model or subsystem boundary, and from `E_NONTRIVIAL_DAE`, which is what a trivial-DAE-only binding reports when residual algebraic equations survive symbolic factoring. `observed_cycle` fires earlier than either and says which names are involved.

#### 4.9.7 A cross-model dependency cycle (`circular_dependency`)

Models read each other's variables through scoped references (§4.6). Most such reads order nothing. A state's value is an input of every right-hand-side evaluation: it is known before anything is computed, so reading it never requires anything else to be evaluated first. A parameter's value is likewise given (by `default`, or by an `update` applied between evaluations). Only an **observed** unknown (§6.3.1) is computed during an evaluation, from its defining equation, so only a read inside an observed's definition can order two computations. `circular_dependency` is §4.9.6 extended across scope boundaries: the same graph, built over the whole document instead of one model.

**The graph.** The nodes are the observed unknowns (§6.3.1) of every model in the document, top-level models and their subsystems at every depth, each named by its full scoped name (`ModelA.a`, `ModelB.Sub.c`). There is an edge `V → W` whenever `W` occurs free in `V`'s defining RHS (the same walk as §4.9.6, descending every Expression-valued child field) and that reference resolves to an observed unknown. A reference resolves as §4.6 says ("References inside a component"), in `V`'s own model or subsystem: a bare name is its own, a dotted name whose first segment is one of its own subsystem keys is relative to it, and any other dotted name is a top-level system path. This applies equally to the scoped name under a `D(·, t)` that makes an unknown a state. Everything else is not a node, so a read of it is not an edge:

- **ODE states**: an unknown its own model's `ode_states` (§6.3.1) returns, and also one that an equation of another model puts under `D(·, t)` on its left-hand side through its scoped name.
- **Parameters**, and the species and parameters of a reaction system.
- **Algebraic unknowns** (§6.3.1). An algebraic unknown is constrained only implicitly, so it has no defining RHS and no order to impose; a loop through one is a coupled algebraic system, solved simultaneously, and a binding that cannot solve it reports `E_NONTRIVIAL_DAE`.
- An unknown with **no equation at all**, including one supplied through a coupling `variable_map` alias. A `variable_map` alias is not an edge.
- A reference that resolves to no declared variable (`unresolved_scoped_ref` reports that).

The recurrence self-edge is dropped exactly as in §4.9.6. Subsystems included by reference (§4.7) are part of the graph once resolved; the check runs over the resolved document.

**What is reported.** A cycle in this graph means the observeds on it are defined in terms of each other, so no order of evaluation computes them. A cycle whose nodes all lie in one model or one subsystem is that model's `observed_cycle` (§4.9.6). A cycle that crosses a scope boundary (two top-level models, or a model and one of its subsystems) is `circular_dependency`. Two models whose observeds read each other (`ModelA.a ~ 0.1 · ModelB.b`, `ModelB.b ~ 0.1 · ModelA.a`; `tests/invalid/circular_coupling.esm`) are refused. These are valid:

- two models whose state equations read each other's states (`tests/valid/cross_model_state_reads.esm`);
- a state equation that reads another model's observeds whose definitions read that state, the per-component shape a flattened model is written back as (`tests/valid/cross_model_mixing_observed_state_cycle.esm`);
- two models each of whose observeds read an observed of the other, where no chain of definitions closes (`tests/valid/cross_model_observed_reads_no_loop.esm`: `ModelM.c` reads `ModelN.d`, and `ModelN.b` reads `ModelM.a`, which reads only the state `ModelM.x`). The models depend on each other in both directions, but no variable does.

**Reporting.** The pinned pair is `(circular_dependency, /models)`. The `details` object carries `cycle`, the scoped names on the cycle in traversal order with the entry node repeated to close it (`["ModelA.a", "ModelB.b", "ModelA.a"]`). The traversal is pinned so that every binding names the same cycle: a depth-first search with roots in lexicographic order of scoped name and each node's successors in lexicographic order, comparing by Unicode code point (so `ModelN.Sub.c` sorts before `ModelN.a`), never locale-aware; the first back edge `V → W` closes the cycle from `W` along the search path to `V` and back to `W`. A back edge whose cycle lies in one scope is skipped (that cycle is the `observed_cycle` above) and the search continues. Skipping same-scope back edges can hide a cross-scope cycle that shares nodes with one: if `ModelA.a → ModelA.b → ModelA.a` closes first, `ModelA.a → ModelB.c → ModelA.b → ModelA.a` may then be reached only through edges the search has already finished. That is acceptable, because a back edge is skipped only when the document already has an `observed_cycle`, so it is refused either way. A document with no `observed_cycle` and a cycle in this graph always reports `circular_dependency`. A binding reports **one** `circular_dependency` per document. Each binding reports it in `validate`; a binding MAY also refuse such a document at load, as the Rust and Python bindings do.

## 5. Events

Events enable changes to system state or parameters when certain conditions are met, or detection of discontinuities during simulation. This section is designed to be compatible with ModelingToolkit.jl's `SymbolicContinuousCallback` and `SymbolicDiscreteCallback` semantics, while remaining language-agnostic.

Events are defined within `models` and `reaction_systems` via the `continuous_events` and `discrete_events` fields. They can also be attached at the coupling level for cross-system events.

### 5.1 Core Semantics: `Pre` and Affect Equations

Event affects (the state changes that occur when an event fires) use a **pre/post** convention for distinguishing values before and after the event:

- The **left-hand side** of an affect equation is the value *after* the event
- `Pre(var)` refers to the value *before* the event
- A variable that does not appear on the LHS of any affect equation is free to be modified by the runtime to maintain algebraic consistency (e.g., in DAE systems)

For example, to increment `x` by 1 when the event fires:

```json
{ "lhs": "x", "rhs": { "op": "+", "args": [{ "op": "Pre", "args": ["x"] }, 1] } }
```

The `Pre` operator is added to the expression AST:

| Op | Args | Meaning |
|---|---|---|
| `Pre` | `[var]` | Value of `var` immediately before the event fired |

### 5.2 Continuous Events

Continuous events fire when a **condition expression crosses zero**. The runtime uses root-finding to locate the precise crossing time. This corresponds to MTK's `SymbolicContinuousCallback` and DifferentialEquations.jl's `ContinuousCallback`.

```json
{
  "continuous_events": [
    {
      "name": "ground_bounce",
      "conditions": [
        { "op": "-", "args": ["x", 0] }
      ],
      "affects": [
        {
          "lhs": "v",
          "rhs": { "op": "*", "args": [-0.9, { "op": "Pre", "args": ["v"] }] }
        }
      ],
      "affect_neg": null,
      "root_find": "left",
      "description": "Ball bounces off ground at x=0 with 0.9 coefficient of restitution"
    },

    {
      "name": "wall_bounce",
      "conditions": [
        { "op": "-", "args": ["y", -1.5] },
        { "op": "-", "args": ["y", 1.5] }
      ],
      "affects": [
        {
          "lhs": "vy",
          "rhs": { "op": "*", "args": [-1, { "op": "Pre", "args": ["vy"] }] }
        }
      ],
      "description": "Bounce off walls at y = ±1.5"
    },

    {
      "name": "discontinuity_detection",
      "conditions": [
        { "op": "-", "args": ["v", 0] }
      ],
      "affects": [],
      "description": "Detect velocity zero crossing for friction discontinuity (no state change)"
    }
  ]
}
```

#### Continuous Event Fields

| Field | Required | Description |
|---|---|---|
| `name` | | Human-readable identifier |
| `conditions` | ✓ | Array of expressions. Event fires when any expression crosses zero. |
| `affects` | ✓ | Array of `{lhs, rhs}` affect equations. Empty array `[]` for pure detection (no state change). |
| `affect_neg` | | Separate affects for negative-going zero crossings. If `null` or absent, `affects` is used for both directions. |
| `root_find` | | Which side of the root the event lands on: `"left"` (default) or `"right"`, mapped to DiffEq's `rootfind` option (`LeftRootFind` / `RightRootFind`). |
| `reinitialize` | | Boolean. Whether to reinitialize the system after the event (default: `false`). |
| `description` | | Human-readable description |

#### Direction-dependent Affects

When a continuous event needs different behavior for positive vs. negative zero crossings (e.g., hysteresis control, quadrature encoding), use `affect_neg`:

```json
{
  "name": "thermostat",
  "conditions": [
    { "op": "-", "args": ["T", "T_setpoint"] }
  ],
  "affects": [
    {
      "lhs": "heater_on",
      "rhs": 0
    }
  ],
  "affect_neg": [
    {
      "lhs": "heater_on",
      "rhs": 1
    }
  ],
  "description": "Turn heater on when T drops below setpoint, off when above"
}
```

- `affects` fires on **positive-going** crossings (condition goes from negative to positive)
- `affect_neg` fires on **negative-going** crossings (condition goes from positive to negative)

### 5.3 Discrete Events

Discrete events fire when a **boolean condition evaluates to true** at the end of an integration step. They can also be triggered at specific times or periodically. This corresponds to MTK's `SymbolicDiscreteCallback`.

```json
{
  "discrete_events": [
    {
      "name": "injection",
      "trigger": {
        "type": "condition",
        "expression": { "op": "==", "args": ["t", "t_inject"] }
      },
      "affects": [
        {
          "lhs": "N",
          "rhs": { "op": "+", "args": [{ "op": "Pre", "args": ["N"] }, "M"] }
        }
      ],
      "description": "Add M cells at time t_inject"
    },

    {
      "name": "quench",
      "trigger": {
        "type": "preset_times",
        "times": [3600.0, 7200.0]
      },
      "affects": [
        {
          "lhs": "N",
          "rhs": { "op": "*", "args": [{ "op": "Pre", "args": ["N"] }, 0.5] }
        }
      ],
      "description": "Halve the population at each sampling time"
    }
  ]
}
```

Every `lhs` above names an **unknown**. That is the only thing an event may
write. A parameter that changes during a run declares the change on itself, as
an `update` block (§5.4) — these three, which in earlier versions were discrete
events carrying a `discrete_parameters` list, are now:

```json
{
  "alpha": {
    "type": "parameter", "units": "1/s", "default": 1.0,
    "update": {
      "kind": "condition",
      "when": { "op": "==", "args": ["t", "t_kill"] },
      "expression": 0.0
    },
    "description": "Production rate, driven to zero at t_kill"
  },
  "emission_scale": {
    "type": "parameter", "units": "1", "shape": [], "default": 1.0,
    "update": {
      "kind": "schedule",
      "interval": 3600.0,
      "expression": { "op": "*", "args": [{ "op": "Pre", "args": ["emission_scale"] }, 0.95] }
    },
    "description": "Emission scaling factor, decaying 5% per hour"
  },
  "sample_flag": {
    "type": "parameter", "units": "1", "shape": [], "default": 0.0,
    "update": {
      "kind": "schedule",
      "times": [3600.0, 7200.0, 14400.0, 28800.0],
      "expression": { "op": "+", "args": [{ "op": "Pre", "args": ["sample_flag"] }, 1] }
    },
    "description": "Counter marking measurement times"
  }
}
```

`Pre` (§5.1) means the same thing in an update as in an affect: the value before
this firing. The `schedule` kind carries the trigger that the event used to
carry, so nothing about *when* these fire has changed — only where it is written.

#### Discrete Event Fields

| Field | Required | Description |
|---|---|---|
| `name` | | Human-readable identifier |
| `trigger` | ✓ | Trigger specification (see trigger types below) |
| `affects` | ✓ | Array of `{lhs, rhs}` affect equations. Every `lhs` MUST name an **unknown**; an event that writes a parameter is `event_affects_parameter`. |
| `reinitialize` | | Boolean. Whether to reinitialize the system after the event. |
| `description` | | Human-readable description |

#### Trigger Types

| Type | Fields | Description |
|---|---|---|
| `condition` | `expression` | Fires when the boolean expression is true at the end of a timestep |
| `periodic` | `interval`, `initial_offset` (optional) | Fires every `interval` time units |
| `preset_times` | `times` (array of numbers) | Fires at each specified time |

### 5.4 Parameter Updates

A parameter that changes during a run says so **on itself**, in an `update`
block, rather than being listed by an event that writes it. One mechanism
replaces three that earlier versions kept apart: the `discrete_parameters` lists,
the `brownian` variable type, and the `discrete` type's `refresh` trigger.

An update block answers two questions — **when** the parameter refreshes, and
**what** it refreshes from.

#### When: the six kinds

| `kind` | Fires | Replaces |
|---|---|---|
| `wiener` | every step, with √dt increment scaling | the `brownian` variable type |
| `schedule` | at preset `times` and/or on a periodic `interval` | `RefreshTrigger.schedule`; discrete events with `periodic` / `preset_times` triggers |
| `condition` | at the end of any step where the boolean `when` is true | discrete events with a `condition` trigger |
| `crossing` | when `when` crosses zero, located by root-finding | continuous events that wrote parameters |
| `data` | when the named `data_sources` entry advances a record | `RefreshTrigger.data_ingest`; the loader coupling edge |
| `remesh` | on a mesh-topology change | `RefreshTrigger.remesh` |

#### What: exactly one value form

Every kind except `wiener` carries **exactly one** of:

| Form | Meaning |
|---|---|
| `expression` | the new value, computed symbolically (§4) |
| `from` | the new value, read from the `data_sources` entry named by `update.source` (§8) |
| `handler` | the new value, computed by a registered handler (§5.5) |

A parameter may carry SEVERAL rules — see "Several rules on one parameter" below.

`wiener` carries none of them: it resamples the parameter's own `distribution`,
which *is* its value.

#### Several rules on one parameter

`update` is either a single rule or an **ordered array of two or more**.

The array form is not a convenience. Before 1.0.0 any number of events could
write one parameter, and collapsing parameter mutation onto the parameter must
not cost that expressiveness. A counter incremented on two different schedules, a
mode switch driven by two conditions, a seasonal modifier set by four transitions,
and a continuous event's `affects` / `affect_neg` pair are each **one** parameter
with several rules — the model's equations read one name. Splitting them into
several parameters would change the model rather than re-express it.

```json
{
  "seasonal_growth_modifier": {
    "type": "parameter", "units": "1", "shape": [], "default": 1.0,
    "update": [
      { "kind": "condition", "when": { "op": "==", "args": ["season", 1] }, "expression": "spring_modifier" },
      { "kind": "condition", "when": { "op": "==", "args": ["season", 2] }, "expression": "summer_modifier" },
      { "kind": "condition", "when": { "op": "==", "args": ["season", 3] }, "expression": "autumn_modifier" },
      { "kind": "condition", "when": { "op": "==", "args": ["season", 4] }, "expression": "winter_modifier" }
    ]
  }
}
```

Three rules govern the array form:

- **Order is declaration order.** Where more than one rule fires at the same
  point, they apply in the order written, so a later rule's `expression` sees the
  earlier rule's result. `Pre` still means the value before this firing *as a
  whole*, not before the preceding rule in the list.
- **A single rule MUST be the object form.** A one-element array is invalid, so
  every update set has exactly one spelling and the round-trip is stable.
- **`wiener` is object-form only.** A driving noise process IS the parameter's
  whole value; combining it with scheduled writes is incoherent, and a `wiener`
  entry inside an array is rejected.

The `shape` requirement below reads through the array: a parameter must
declare `shape` if **any** of its rules is `schedule` or `remesh`.

#### Cadence

An `update` is the sole seed of the **DISCRETE** cadence class in the
dependency-partition pass (RFC semiring-faq-unified-ir §6.1). Without it such an
input would be mis-seeded either as CONST (never refreshed) or as CONTINUOUS
(recomputed every step). This is why a `schedule` or `remesh` parameter
MUST declare its `shape`: it is a buffer whose extent is fixed at setup and
refilled on a discrete cadence, so the extent has to be known ahead of time. An
empty array is a valid (scalar) shape. A `data` parameter MAY leave `shape` out:
§8.5.1 says what such a parameter receives, and its source fixes that extent at
setup.

`condition` and `crossing` parameters carry no such requirement — they are
ordinary values that happen to change at events, which is exactly what
`discrete_parameters` used to declare.

### 5.5 Handler Updates (Registered)

Some updates are too complex for a symbolic expression — calling external code,
interpolating a lookup, implementing control logic. These reference a
**registered handler**.

Since ESM is language-agnostic, a handler cannot embed executable code; it
references a `handler_id` that the runtime resolves. Handlers are intentionally
kept out of expressions: they mutate simulator state at update time, while an
expression is a pure tree of §4.2 operators.
`handler_id` is the sole remaining registration mechanism in the format.

A handler needs no list of what it writes. It writes exactly one thing: the
parameter whose `update` carries it. (Before 1.0.0 a handler sat on an event and
declared `modified_params`; since that was its only write channel, moving it onto
the parameter removed the list rather than relocating it.)

```json
{
  "heater_power": {
    "type": "parameter",
    "units": "W",
    "default": 0.0,
    "update": {
      "kind": "schedule",
      "interval": 60.0,
      "handler": {
        "handler_id": "PIDController",
        "read_vars": ["T", "T_setpoint", "error_integral"],
        "read_params": ["Kp", "Ki", "Kd"],
        "config": {
          "anti_windup": true,
          "output_clamp": [0.0, 100.0]
        }
      }
    },
    "description": "PID temperature controller, updates heater power every 60s"
  }
}
```

#### Handler Fields

| Field | Required | Description |
|---|---|---|
| `handler_id` | ✓ | Registered identifier for the handler implementation |
| `read_vars` | | Unknowns accessed by the handler. Absent means none. |
| `read_params` | | Parameters accessed by the handler. Absent means none. |
| `config` | | Handler-specific configuration, passed through verbatim |

### 5.6 Cross-System Events

Events that involve variables from multiple coupled systems can be specified at the coupling level rather than within a single model:

```json
{
  "coupling": [
    {
      "type": "event",
      "event_type": "continuous",
      "conditions": [
        { "op": "-", "args": ["ChemModel.O3", 1e-7] }
      ],
      "affects": [
        {
          "lhs": "EmissionModel.NOx_burden",
          "rhs": { "op": "*", "args": [{ "op": "Pre", "args": ["EmissionModel.NOx_burden"] }, 0.5] }
        }
      ],
      "description": "Halve the accumulated NOx burden when O3 exceeds threshold"
    }
  ]
}
```

---

## 6. Models (ODE Systems)

Each model corresponds to an ODE system — a set of time-dependent equations with unknowns and parameters. Models are keyed by a unique identifier.

**All models must be fully specified.** Every equation, variable, and parameter must be present in the `.esm` file. This ensures any conforming parser can reconstruct the model without external dependencies.

### 6.1 Schema

```json
{
  "models": {
    "SuperFast": {

      "reference": {
        "doi": "10.5194/acp-8-6365-2008",
        "citation": "Cameron-Smith et al., 2008",
        "url": "https://doi.org/10.5194/acp-8-6365-2008",
        "notes": "Simplified tropospheric chemistry mechanism with 16 species"
      },

      "variables": {
        "O3": {
          "type": "unknown",
          "units": "mol/mol",
          "default": 1.0e-8,
          "description": "Ozone mixing ratio"
        },
        "NO": {
          "type": "unknown",
          "units": "mol/mol",
          "default": 1.0e-10,
          "description": "Nitric oxide mixing ratio"
        },
        "NO2": {
          "type": "unknown",
          "units": "mol/mol",
          "default": 1.0e-10,
          "description": "Nitrogen dioxide mixing ratio"
        },
        "jNO2": {
          "type": "parameter",
          "units": "1/s",
          "default": 0.0,
          "description": "NO2 photolysis rate"
        },
        "k_NO_O3": {
          "type": "parameter",
          "units": "cm^3/molec/s",
          "default": 1.8e-12,
          "description": "Rate constant for NO + O3 → NO2 + O2"
        },
        "T": {
          "type": "parameter",
          "units": "K",
          "default": 298.15,
          "description": "Temperature"
        },
        "M": {
          "type": "parameter",
          "units": "molec/cm^3",
          "default": 2.46e19,
          "description": "Number density of air"
        },
        "total_O3_loss": {
          "type": "unknown",
          "units": "mol/mol/s",
          "description": "Total ozone chemical loss rate, defined by its equation below"
        }
      },

      "equations": [
        {
          "lhs": { "op": "D", "args": ["O3"], "wrt": "t" },
          "rhs": {
            "op": "+",
            "args": [
              { "op": "*", "args": [
                  { "op": "-", "args": ["k_NO_O3"] },
                  "O3", "NO", "M"
              ]},
              { "op": "*", "args": ["jNO2", "NO2"] }
            ]
          }
        },
        {
          "lhs": { "op": "D", "args": ["NO2"], "wrt": "t" },
          "rhs": {
            "op": "+",
            "args": [
              { "op": "*", "args": ["k_NO_O3", "O3", "NO", "M"] },
              { "op": "*", "args": [
                  { "op": "-", "args": ["jNO2"] },
                  "NO2"
              ]}
            ]
          }
        },
        {
          "lhs": "total_O3_loss",
          "rhs": { "op": "*", "args": ["k_NO_O3", "O3", "NO", "M"] }
        }
      ],

      "discrete_events": [],
      "continuous_events": []
    }
  }
}
```

### 6.2 Model Fields

| Field | Required | Description |
|---|---|---|
| `reference` | | Academic citation: `doi`, `citation`, `url`, `notes` |
| `variables` | ✓ | All variables, keyed by name. Each is an `unknown` or a `parameter` (§6.3). |
| `equations` | ✓ | Array of `{lhs, rhs}` equation objects |
| `discrete_events` | | Discrete events (see Section 5.3) |
| `continuous_events` | | Continuous events (see Section 5.2) |
| `initialization_equations` | | **Deprecated (esm 2.5.0).** Equations that hold only at `t0`. A loader rewrites each one into an `ic` equation in `equations` and reports the warning `deprecated_field` (§11.4.4); write `ic` equations instead (§11.4.3). |
| `guesses` | | Starting points for the solve of the initialization system (§11.4.3), keyed by unknown name. Values are `Expression` graphs (numbers, strings, or nodes), evaluated in the start-of-run scope (§11.4.2). A guess is never a constraint: it changes where the solve starts, not what it must satisfy. |
| `placeholder` | | *(esm 2.8.0)* Of an operator model: the declaration of `_var`. An object with `shape`, the index sets of `_var` in order (required, non-empty), and optionally `description`, which has no meaning for the model. No other key is allowed. An operator model written for a field on `[x, y, lev]` says so here, and is then composed onto every state that has these axes, whatever others it has (§6.4, "Axes of `_var`"). |
| `system_kind` | | Discriminates the MTK system type: `"ode"` (default; time-stepped), `"nonlinear"` (algebraic-only equilibrium — no time derivative), `"sde"` (stochastic — at least one `wiener`-updated parameter). `"pde"` is **deprecated** (esm 2.4.0): a document declaring it still loads, with the warning `deprecated_system_kind`, and the value is ignored (the model is its derived kind, and no `system_kind_mismatch` is reported for it). Each binding's MTK integration uses the **kind** to select between `System`, `NonlinearSystem` and `SDESystem` constructors — the kind **derived** from the equations and parameter updates by §6.3.1, not this field. From 1.0.0 the field is a *declaration* of something the document already determines: a binding uses the derivation when the field is absent and reports `system_kind_mismatch` when a present field contradicts it (§6.3.1), so **declaring it never changes how a document runs**. Writing `"nonlinear"` on a model that already has no time-derivative equation is therefore correctly a no-op, and writing it on one that does is an error rather than a request. A `"nonlinear"` model has NO time-derivative equations at all; its equation balance is unknowns-vs-equations and every algebraic LHS counts (§4.9.4). |
| `subsystems` | | Named child models (subsystems), keyed by unique identifier. Each subsystem can be defined inline or included by reference (see Section 4.7). Enables hierarchical composition — variables in subsystems are referenced via dot notation (see Section 4.6). |
| `tolerance` | | Model-level default numerical tolerance used by tests (see Section 6.6). Object with optional `abs` and/or `rel` fields. |
| `tests` | | Inline validation tests that exercise this model in isolation (see Section 6.6). |
| `analyses` | | Inline illustrative analyses showing how to run this model (see Section 6.7). |

### 6.3 Variable Types

There are **two** declared types, and no third.

| Type | Description |
|---|---|
| `unknown` | A quantity the solver solves for. Its behavior is stated by the model's `equations` and **nowhere else** — there is no `expression` field on a variable. |
| `parameter` | A quantity supplied to the solver. Its value is `default` or a `distribution`, optionally refreshed by an `update` (§5.4). |

Everything else a solver needs to know is **derived**, not declared. Which
unknowns are ODE states follows from the equations; which parameters are
Brownian follows from their updates. A checker or binding MUST NOT reintroduce
the distinction as a declaration.

Parameter value fields:

| Field | Description |
|---|---|
| `default` | The parameter's constant value. Mutually exclusive with `distribution`. For a **shaped** variable (see `shape` below) it may instead be **inline array data** — see *Inline array data* under the arrayed-variable fields. |
| `distribution` | Draw the value from `normal`, `lognormal`, or `uniform` instead of fixing it. Univariate when the location parameter is a number, multivariate when it is an array — in which case `cov` gives the full covariance matrix and the parameter's `shape` must agree. With no `update`, the value is drawn **once at setup** (uncertainty quantification, ensembles); with `update.kind: "wiener"` it is redrawn **every step** with √dt scaling (a stochastic process). |
| `update` | When the parameter refreshes and what from (§5.4). |

Optional arrayed-variable fields:

| Field | Description |
|---|---|
| `shape` | Ordered list of index-set names (keys in the document-scoped `index_sets` registry) the variable is arrayed over. Omitted or null means the variable is scalar — unless its defining equation's right-hand side is a `faq` whose output indices range over explicit inline intervals (`ramp ~ faq(output_idx=[i], ranges={i: [1, 2]}, expr=u*i)`): such an unknown takes its shape, one axis per output index, from those ranges, since a 0-D declaration lifts when it meets an array. If a `shape` is declared as well, the ranges MUST fit its extents by position (§4.3.4 rule 2: an axis of one element repeats, and missing trailing axes are padded), and a mismatch is `array_shape_mismatch`. The same holds for the right-hand side of a `D(u)` equation, and for a `makearray` (its extents are §4.3.2's) or a literal array as the right-hand side of either. A `faq` over index sets is aligned by their names instead (§4.3.4 rule 1), so it may leave an axis out or name the axes in another order, and a singleton `1` repeats along its axis (§4.3.1); an initial condition may set only some of the elements (§11.4.3). Index expressions into the variable (`index`, `faq` ranges) resolve against these sets. The names are also what an **array-level expression** aligns its operands by: in `D(dp) ~ w2 * z1` the operands are matched to `dp`'s axes by index-set name and replicated along the axes they do not declare, and an operand carrying an index set `dp` is not shaped over is rejected (`array_shape_mismatch`). See Section 4.3.4. |
| `location` | Optional advisory placement tag for a staggered quantity (e.g., `"cell_center"`, `"edge_normal"`, `"x_face"`, `"vertex"`). Metadata only — the index set a quantity lives on is given by `shape`. Omitted means no explicit placement. |

**Inline array data.** A shaped variable's `default` is a **number**, or a
**row-major nested JSON array** carrying the whole field:

```json
"theta0": { "type": "parameter", "units": "K", "shape": ["lev"],
            "default": [300.0, 301.5, 303.2, 305.0] }
```

Each axis of the nesting is one axis of `shape`, outermost first, so
`data[i][j]` is the element at `(i, j)`. The array MUST match the declared
`shape` after metaparameter folding: every array at nesting depth `k` (the
value itself is at depth 0) holds exactly as many entries as axis `k + 1` has
extent, and every entry at depth `rank(shape)` is a number. A wrong extent, a wrong rank, or a ragged array (sibling axes of
different lengths) is the structural diagnostic `inline_array_shape_mismatch`,
reported at the offending value (here the `default`), the same convention
`from_file` reference data follows (§6.6.5 convention 3). The array is never
truncated, padded, or broadcast to fit. **When it is decided:** `validate()`
MUST report it whenever every axis of the declared shape has a **load-time
extent**, which is an `interval` set whose `size` is an integer after the
§9.7.6 close and is not sized by a metaparameter that a data source's `extent`
binds (§8.9.4), or a `categorical` set (its member count). Any other axis — a
`derived` or `ragged` set, or an `extent`-sized interval — has its extent only
at build, and the build MUST then refuse the mismatch with the same code. A
**scalar** on a shaped variable keeps its broadcast meaning — the one value
applies to every element — so nothing about existing documents changes.

Inline array data is **only** a shaped variable's value. On a variable that
declares no `shape` — omitted, `null`, or empty — there is nothing for the array
to fill and no scalar reading of it, so such a `default` MUST be rejected at load
with the structural diagnostic `array_default_without_shape`, reported at the
offending `default`. The rule covers both declared types and the variables of
every inline subsystem. A binding MUST NOT resolve it by dropping the variable
from scope or by substituting a number.

A shaped variable's value is **build-time constant data** — the whole union, the
broadcast scalar included: it is fixed at load, so a binding MAY bind it through
whatever channel it already uses for constant arrays rather than through its
scalar parameter vector. The **choice of channel is the binding's, but the
broadcast is not**: whichever channel carries the value, a scalar on a shaped
variable MUST be materialized over the variable's whole declared grid, so that
`p` and `index(p, k)` mean what §4.3.4 says they mean and the two spellings of
this union differ only in what they say. A binding that leaves a shaped
parameter's scalar in a one-slot parameter vector has not implemented the
broadcast — the value is then unindexable, and the failure surfaces far from the
declaration (a non-finite right-hand side, an out-of-rank gather, a refusal to
build) rather than as anything naming the variable.

Because the broadcast is materialized, its cost is the declared grid's, not the
scalar's: the whole grid is filled at build time whether or not anything reads
the array, so memory grows with the product of the declared extents. A shaped
parameter whose real values come from a data source and whose `default` is a
scalar placeholder should therefore be built with that data supplied. Supplied
data takes the place of the `default`, so no fill is made. Built without its
data at production extents, such a document allocates the full grid for every
such parameter and can exhaust memory before the build reports anything.

A test supplies the same union through `parameter_overrides` /
`initial_conditions` (§6.6.2), which is what lets a column-physics component
carry its profiles per regime without one generated document per regime.

Precision:

| Field | Description |
|---|---|
| `element_type` | The floating-point precision of **this variable and of the arithmetic over it** — `"Float32"` or `"Float64"` — overriding the document's `domain.element_type`. Not to be confused with `type`, which is the variable's semantic role. It exists for the split one document-wide precision cannot express: a model whose floating-point *quantities* are binary32 still has join keys binary32 cannot represent (a ten-digit category code is ≈ 2.26 × 10⁹, 135× above binary32's exact-integer limit of 2²⁴), so the keys declare `"Float64"` while the quantities follow the document. Precision propagates from an expression's leaves and an operator mixing two declared element types is an error naming both. Omitted means the document's — the document that declares the variable, which for a mounted component is the mounted file: a §4.7 mount writes the leaf's `domain.element_type` here when the mounting document's precision differs (§4.7 "Working precision crosses a mount"). The inherited precision may be unspecified (§11.3.3). |

Bounds:

| Field | Description |
|---|---|
| `lb`, `ub` | Optional lower and upper bound on the variable's value: a number in the variable's `units`, or a reference to another variable. Physical facts, not solver instructions. Any variable may carry them. Arrive at esm 2.1.0 (§6.3.2). |

#### 6.3.1 Classification: what the solver needs, derived

Because the format declares two types, every binding MUST expose the same
functions to recover the finer categories a solver needs. They are pure
functions of a model, spelled in each language's idiom (`ode_states` in Julia,
Python, Rust, and Go; `odeStates` in TypeScript).

**Unknowns.** These three sets **partition** the unknowns:

| Function | Returns |
|---|---|
| `ode_states(model)` | unknowns appearing under `D(·, t)` on some equation LHS |
| `observed_unknowns(model)` | unknowns **defined** by an equation whose LHS names them — a bare-variable LHS (`y ~ f(…)`) or an indexed-variable LHS (`y[i] ~ f(…)`, with `i` bound by a `faq`, which defines the whole array `y`) — eliminable, materializable |
| `algebraic_unknowns(model)` | unknowns constrained only implicitly — no equation names them on its LHS (`H*H*SO4 ~ Ksp`) |
| `is_ode_state(model, name)` | membership test for the first |

An unknown that is differentiated on some left-hand side is an ODE state even if
another equation also defines it by name, and `algebraic_unknowns` is the
complement of the other two, so it also holds an unknown that no equation's
left-hand side names. Whether such a document is valid is §4.9.4's question
(equation balance), not this table's.

The split between the last two is **semantic, not syntactic**: an unknown is
observed when some equation *defines* it and algebraic when it is only
*constrained*. The defining form is read through the LHS's **base name** — the
variable an `index` node indexes is the variable that LHS defines — so an
arrayed definition is observed exactly as its scalar counterpart is. Only a
genuine **expression LHS**, one that names no single variable (`H*H*SO4 ~ Ksp`),
is an implicit constraint. An indexed or differentiated broadcast has no
base name for classification. The broadcast computes a value from its operand.

Earlier drafts of this table wrote the observed criterion as "a bare-variable
LHS", which was written for scalar equations and contradicts the semantic
criterion in the arrayed case: `rg_src_bin[a] ~ …` fails a literal bare-variable
test yet is plainly eliminable and materializable and constrains nothing
implicitly. The semantic criterion governs. The distinction is load-bearing
beyond bookkeeping: `algebraic_unknowns` seeds the cadence partition
`CONTINUOUS` (CONFORMANCE_SPEC.md §5.7.2), whereas an observed unknown's cadence
resolves through its defining equation's RHS — so misclassifying an arrayed
definition as algebraic pushes build-time work (const-backed geometry and
regridding arrays) onto the per-timestep hot path.

**What a left-hand side may name.** An equation defines, or constrains, the
unknowns its left-hand side names; it never defines a **parameter**. An
equation whose left-hand side names a parameter — bare (`k ~ …`), indexed
(`k[i] ~ …`), wrapped in a `faq`, through a scoped reference into a
subsystem (`Top.sub.k ~ …`), or under a time derivative (`D(k) ~ …`, which
would give a parameter dynamics; a quantity that evolves is an `unknown`) — is
invalid, with the structural diagnostic `equation_defines_parameter`: a parameter's value comes from its `default`,
a `distribution`, an override, its `update` (§5.4) or a coupling, and a
binding that silently drops the equation, or silently lets it override the
parameter, reports an answer the document does not describe. A binding MUST
reject such a document in validation and MUST refuse to build it.

Likewise, an index symbol is local to the `faq` that binds it (§4.3). A string
subscript of an `index` on an equation's left-hand side that names no declared
variable or metaparameter MUST be bound by a `faq` enclosing it on that
left-hand side, or — for the bare-index definition `index(V, k) ~ faq{k}(…)` —
by the right-hand side's `faq` `output_idx`. That `output_idx` binds its
symbols wherever they occur in the left-hand side's subscripts, inside an
expression subscript too: the `k` of `w[k+1] ~ faq{k}(…)` is bound, so such a
document is valid and its build refuses it with
`indexed_definition_unsupported_form` (below). A free one (`index(D(u), i) ~ …`
with no `faq` binding `i`) makes the document invalid, with the structural
diagnostic `unbound_index_symbol`. So `D(index(w, k)) ~ faq{k}(…)` and
`index(D(w), k) ~ faq{k}(…)` are invalid: neither is a bare-index definition, and
the right-hand `output_idx` binds nothing on their left. A right-hand side that
calls an operator is read here as its expansion (§9.6.4 rule 2):
`index(w, k) ~ big(x)` is a bare-index definition when the expansion of `big(x)`
is a `faq` whose `output_idx` binds the subscripts, and is otherwise refused as
the written-out form is.

An equation is written pointwise by putting a `faq` on its left-hand side. The
`faq`'s output symbols are bound over the whole equation (§4.3 "Shadowing"), so
the right-hand side may read them directly, `faq{k}(y[k]) ~ 2*u[k] + k`, or
repeat the `faq`, `faq{k}(y[k]) ~ faq{k}(2*u[k] + k)`. The two are the same
equation. Flattening writes the second form (esm-libraries-spec §4.7.5 step 2).

Note that *eliminable* and *inlineable* are not the same thing. A scalar
observed is eliminated by substituting its definition into every consumer; an
arrayed observed materializes into a buffer its consumers index. Both are
observed. A binding that needs the strict `y ~ f(…)` form — for inlining
specifically — recovers it as a **narrower** set alongside `observed_unknowns`
(Python spells it `inlined_unknowns`); it does not narrow the partition.

**Running a bare-index definition.** Classification credits every indexed LHS;
*running* one also needs its index range. The shelled spelling
`faq{k…}(index(V, k…)) ~ rhs` carries that range in its `ranges`. A bare
`index(V, k…) ~ rhs` binds none of its subscripts, so a binding that simulates
it takes the range from the right-hand side, and runs the definition exactly
when all four hold:

1. the left side is the DIRECT gather `index(V, k…)` — `V` is named there, not
   reached through a further `index`;
2. every subscript is a plain symbol;
3. `rhs` is a `faq` whose `output_idx` names those symbols, in the same order;
4. if `V` declares a `shape`, the number of subscripts equals its rank.

That `rhs` already denotes the whole array, so the equation means `V ~ rhs`.
`V` need not declare a `shape`: the `faq` sizes it.

Every other bare-index equation with a subscript symbol, when it is the only
equation defining an observed, MUST be refused with
`indexed_definition_unsupported_form`, naming `V`, rather than run. That covers
a right-hand side with no `faq` (`w[k] ~ 5.0`), an offset or other non-identity
subscript (`y[i+1] ~ …`), subscripts the `faq` does not bind in order, a nested
gather (`index(index(V, j), k)`, which addresses a cell of a cell), and a rank
disagreement. In each of those nothing binds the range, and filling the array
from the declared shape, or writing a shifted window, would be a guess this
rule does not make. Value-invention outputs (a `distinct` producer) are
materialized by their own engine and are outside this rule. CONFORMANCE_SPEC.md §5.36.2 gates both halves.

**Running a definition in pieces** (ruling 2026-12-23). An observed array may be
defined by several equations, each writing some of its cells: `w[1] ~ a` beside
`faq{k in 2..5}(w[k]) ~ b`. A binding that simulates MUST run such a definition
when the equations cover the array exactly once (§4.9.4), and it then means one
array holding, at each cell, the right-hand side of the equation that writes that
cell. Each left-hand side is one of:

- `index(V, …)` with integer literal subscripts, which writes one element;
- `faq{k…}(index(V, …))`, each subscript an integer literal, an output index `s`,
  `s + c` or `s - c`, each output index used once; a range may be stepped;
- `index(V, …) ~ faq{k…}(…)`, the runnable bare-index form above, where the
  right-hand `faq` gives the range and a subscript may also be a literal.

The right-hand side is a value per cell, in which the left-hand side's symbols
name the cell, or an array, whose axes align with the left-hand `faq`'s
`output_idx` (§4.3.4: by index set, or by position, in the order the left-hand
side's ranges run). Those symbols name the cell written inside such an array too,
unless a node there binds them: `faq{k in 2..5}(w[k]) ~ faq{i in 1..4}(10*i + k)`
gives `w[k]` the value `10*(k - 1) + k`. One equation of the second
form that writes every cell of the array, in another axis order or from another
origin, runs by the same rule. The cells of a piece MAY read cells of `V` that other
cells define: the whole is then a recurrence (§4.3.1.1) and is well founded or
refused as one. Its recurrence axis is the array's, which starts at 1, whatever
range a piece writes. A left-hand side of any other form in a definition in pieces
MUST be refused with `unsupported_construct`, and pieces that do not cover the array
exactly once with `equation_count_mismatch`.

**Parameters.** These four sets **partition** the parameters:

| Function | Returns |
|---|---|
| `brownian_parameters(model)` | `update.kind == "wiener"` — the SDE noise sources |
| `discrete_parameters(model)` | any other `update` — piecewise-constant between refreshes |
| `sampled_parameters(model)` | a `distribution` and no `update` — drawn once at setup |
| `constant_parameters(model)` | neither — plain constants |

**System kind.** `system_kind(model)` derives what the `system_kind` field
declares, testing three conditions **in this order** and taking the first that
holds:

| # | Condition | Result |
|---|---|---|
| 1 | any parameter in `brownian_parameters` | `"sde"` |
| 2 | no time-derivative equation at all | `"nonlinear"` |
| 3 | otherwise | `"ode"` |

Spatial derivatives play no part: a model is spatial through its variables'
shapes (§11.2), and a `partial` is lowered by a discretization rule before
anything is assembled (§9.6.8). Until esm 2.4.0 a fourth kind, `"pde"`, was
derived from a spatial derivative in the equations; it is gone, because its only
consumer was a `PDESystem` constructor choice that the discretize-then-integrate
pipeline does not need.

A binding uses the derivation when the field is absent, and reports
`system_kind_mismatch` when a present field contradicts it. **A declared `"pde"`
is deprecated and ignored (normative):** a loader MUST NOT refuse it; it warns
once per document with `deprecated_system_kind`, naming every such model by the
JSON pointer of its `system_kind` field; the declared kind then reads as absent
(the model is its derived kind) and `system_kind_mismatch` is never reported for
it. The field is kept as written, so `emit` writes it back unchanged. Fixture:
`tests/conformance/classification/fixtures/system_kind_pde.esm`.

These functions are the *only* sanctioned way to ask these questions. A site
that used to branch on `variable.type == "state"` calls `is_ode_state`; one that
used to branch on `"observed"` calls `observed_unknowns`. Reading a declared type
to answer a derived question is precisely what 1.0.0 removes.

##### Worked example

```json
{
  "variables": {
    "c":     { "type": "unknown",   "units": "kg" },
    "v_dep": { "type": "unknown",   "units": "m/s" },
    "SO4":   { "type": "unknown",   "units": "mol" },
    "k":     { "type": "parameter", "units": "1/s", "default": 0.1 },
    "eps":   { "type": "parameter", "units": "1/s^0.5",
               "distribution": { "kind": "normal", "mean": 0.0, "std": 1.0 },
               "update": { "kind": "wiener" } }
  },
  "equations": [
    { "lhs": { "op": "D", "args": ["c"], "wrt": "t" },
      "rhs": { "op": "*", "args": ["k", "c", "eps"] } },
    { "lhs": "v_dep", "rhs": { "op": "/", "args": [1, "k"] } },
    { "lhs": { "op": "*", "args": ["SO4", "SO4"] }, "rhs": "k" }
  ]
}
```

`ode_states` → `["c"]`; `observed_unknowns` → `["v_dep"]`; `algebraic_unknowns`
→ `["SO4"]`; `brownian_parameters` → `["eps"]`; `constant_parameters` → `["k"]`;
`system_kind` → `"sde"`.

Adding an arrayed unknown `w` shaped over `bins` and the equation
`{"lhs": {"op": "index", "args": ["w", "i"]}, "rhs": {"op": "faq", "output_idx": ["i"], "ranges": {"i": {"from": "bins"}}, …}}`
puts `w` in `observed_unknowns`, not `algebraic_unknowns`: the LHS's base name
is `w`, so the equation defines it. (The right-hand `faq` is what binds `i`;
with `i` bound by nothing the document is `unbound_index_symbol`.)


#### 6.3.2 Bounds (`lb`, `ub`)

From **esm 2.1.0** a variable MAY declare a lower bound `lb` and an upper bound
`ub`. Each is optional, and each is a **number**, a **reference** to another
variable of the model, or (Q-151 ruling 2026-12-21) any **Expression** (§4.1)
over the model's variables and parameters:

```json
"variables": {
  "E_NaCl":     { "type": "unknown",   "units": "mol/m^3", "lb": 0, "ub": "E_NaCl_max",
                  "description": "Solid NaCl; zero when the salt is undersaturated" },
  "E_NaCl_max": { "type": "unknown",   "units": "mol/m^3",
                  "description": "The most NaCl the available ions allow" },
  "theta":      { "type": "parameter", "units": "1", "default": 0.5, "lb": 0, "ub": 1 }
}
```

**A bound is a physical fact, not an instruction.** `lb` and `ub` state the
range the variable's value lies in: `lb ≤ x ≤ ub`, elementwise for a shaped
variable. They do not say how that is to be achieved. What a consumer does with
a bound — impose it on a nonlinear solve, project onto it, check a result
against it, report a violation, or ignore it — is the consumer's decision, and
the format prescribes none of these. In particular a bound does not change the
equations, the classification of §6.3.1, the equation balance of §4.9.4, or the
flattened system's equations. A model whose equations only hold inside its
bounds (an equilibrium condition `0 ~ S_s - 1` that holds only for a salt that
is present, the undersaturated case being `E_s = 0`) states that fact here and
leaves the method to the consumer.

**Which variables.** Any variable of a model, at any subsystem depth, may carry
bounds: an ODE state, an observed or an algebraic unknown, or a parameter. The
fields live on the model's variable declaration (`ModelVariable`); a
reaction system's species and parameters do not carry them in this version.

**Number form.** A JSON number, in the variable's declared `units` (not its
`default_units`). Omitting a bound means the variable is unbounded on that side;
there is no spelling for an infinite bound. A number bound on a shaped variable
applies to every element.

**Reference form.** A string naming another variable, written exactly as a
variable reference in one of the model's expressions is written and resolved
exactly as one: a bare name is a variable of the same model (or subsystem); a
dotted name is a scoped reference read by its first segment in the scope of
the component that declares the bounded variable (§4.6, "References inside a
component"). It may name an unknown of any
kind, a parameter, or a reaction-system species. The bound's value is the
referenced variable's value, at the same time and (for a shaped bound) the same
element. A per-element bound on an arrayed variable is therefore written as a
reference to a shaped parameter whose `default` is inline array data (§6.3).
A referenced bound SHOULD declare the same `units` as the variable it bounds;
this version does not check it.

**Expression form.** A JSON object that is an Expression (§4.1), such as
`{"op": "*", "args": [0.9, "E_NaCl_max"]}` or `{"op": "-", "args": ["T_air", 5]}`.
Its free references are read like those of the declaring component's
equations (§4.6), and its value at a time (and, for a shaped bound, an
element) is the expression's value there, over the referenced variables'
values at the same time and element. It SHOULD carry the bounded variable's
`units`; this version does not check it. A string is always the reference
form, never an expression; a number is always the number form.

**Validity.** A document is invalid, and every binding's `validate` MUST report
it at the pointer of the offending field, when:

1. a reference does not resolve — `undefined_variable`, at
   `…/variables/<v>/lb` (or `/ub`), with `details.variable` the reference. In
   the expression form every free reference of the expression is checked, and
   the pointer is still the bound's field;
2. the referenced variable's shape (in the expression form, the shape of any
   variable the expression references) is neither scalar nor the bounded
   variable's shape — `variable_bound_shape_mismatch`. Shapes are compared as declared: a
   `shape` omitted, `null` or empty is scalar, and two shapes are equal when
   they list the same index-set names in the same order;
3. the bound (in the expression form, any reference in it) refers to the
   bounded variable itself, or to an observed unknown
   (§6.3.1) whose definition depends on it — `variable_bound_circular`. The
   dependence is transitive through observed definitions: from the referenced
   variable, follow every free symbol of an observed's defining right-hand side
   (the walk of §4.9.5, references resolved as in §4.9.7) to the observeds and
   variables it names, and so on; reaching the bounded variable is the error.
   The walk stops at an ODE state, a parameter, an algebraic unknown and a
   species, whose values a right-hand-side evaluation does not compute;
4. both bounds are numbers and `lb > ub` — `variable_bounds_inverted`, at
   `…/variables/<v>`. `lb == ub` is legal.

For rules 2 and 3, `details` carries `variable` (the bounded variable's name in
its own model), `bound` (`"lb"` or `"ub"`) and `reference` (the reference as
written; in the expression form, the offending reference inside it). Rule 1's `details` carries `variable`, the unresolved reference, as
for every `undefined_variable`, and `bound`. Rule 4's `details` carries
`variable` and the two numbers `lb` and `ub`. A bound is checked only when it
is schema-valid.

**Round-trip.** `lb` and `ub` survive `parse → emit` as authored: a number
stays the number written, a reference stays the string written, and an
expression stays the expression written (the round-trip of §4.1). A binding
does not write an absent bound.

**Flattening** (esm-libraries-spec §4.7.5). A flattened variable carries its
bounds. A number is unchanged. A reference, and every reference inside an
expression bound, is rewritten by exactly the renaming
flatten applies to a reference in the component's equations — dot-namespacing,
the merged-away renames of `operator_compose`, and a `variable_map`'s
replacement of a parameter — so it names the same quantity in the flattened
system (`"E_NaCl_max"` in model `MESA` becomes `"MESA.E_NaCl_max"`). Where a
`variable_map` replaces a referenced parameter with a scaled source, the
flattened bound is that replacement expression. A variable that flattening
removes (a `variable_map` target) takes its bounds with it; the target of an
expression-transform `variable_map` is not removed but kept as an observed of
the same name (§10.4), and keeps its own bounds. A merged variable's bounds come
from the same declaration its `units` and `default` come from.

**Version gate.** A document declaring `esm` below `2.1.0` that carries `lb` or
`ub` on any variable, or one declaring `esm` below `2.7.0` that writes a bound
in the expression form (an object), is rejected with
`variable_bounds_version_too_old`, before schema validation, at the pointer of
the first such field in document order (a model's own variables before its
subsystems', a variable's `lb` before its `ub`). The number and reference forms need only 2.1.0. The gate
reads each file's own declared version (§4.7 "Each file is held to its own
declared `esm` version"), and saving raises the version to the floor (§4.7,
"Save-time version floors").

| Code | Meaning |
|---|---|
| `variable_bounds_version_too_old` | File declares `esm` < 2.1.0 but a variable carries `lb` or `ub`, or `esm` < 2.7.0 and a bound is in the expression form (§6.3.2). |
| `variable_bound_shape_mismatch` | A referenced bound is neither scalar nor the bounded variable's shape (§6.3.2). |
| `variable_bound_circular` | A bound refers to the variable it bounds, or to an observed whose definition depends on it (§6.3.2). |
| `variable_bounds_inverted` | Both bounds are numbers and `lb > ub` (§6.3.2). |
| `undefined_variable` | (Also) a bound reference names no variable (§6.3.2). |

### 6.4 Advection Model Example

Advection is a model like any other — fully specified:

```json
{
  "Advection": {
    "reference": {
      "notes": "First-order upwind advection operator"
    },
    "variables": {
      "u_wind": { "type": "parameter", "units": "m/s", "default": 0.0, "description": "Eastward wind speed" },
      "v_wind": { "type": "parameter", "units": "m/s", "default": 0.0, "description": "Northward wind speed" }
    },
    "equations": [
      {
        "_comment": "Applied to each coupled ODE state via operator_compose",
        "lhs": { "op": "D", "args": ["_var"], "wrt": "t" },
        "rhs": {
          "op": "+",
          "args": [
            { "op": "*", "args": [
                { "op": "-", "args": ["u_wind"] },
                { "op": "grad", "args": ["_var"], "dim": "x" }
            ]},
            { "op": "*", "args": [
                { "op": "-", "args": ["v_wind"] },
                { "op": "grad", "args": ["_var"], "dim": "y" }
            ]}
          ]
        }
      }
    ]
  }
}
```

The special variable `"_var"` is a placeholder used in operator-style models. When coupled via `operator_compose`, it is substituted with each matching **ODE state** of the target system — `ode_states` (§6.3.1), never an observed or algebraic unknown. A species of a reaction system for which no equation is derived (esm-libraries-spec §4.6.1), which no other equation targets and no algebraic constraint reads, is matched too: what the operator model gives it is its whole tendency. Everything this section says of an ODE state of the target holds for it.

`_var` is legal **wherever an ODE state is legal** — not only on an equation LHS/RHS but also on the LHS of a continuous event's `affects` / `affect_neg`, and inside a parameter update handler's `read_vars` (a flux limiter that clamps whichever variable the operator is composed over is the ordinary use). It is implicitly declared (§4.9.1): a checker MUST NOT report it as `undefined_variable` or `event_var_undeclared`.

**Intermediate equations (normative).** An operator model may define intermediate quantities of `_var`, as a transport written with a flux does: `flux = u_wind * _var`, `D(_var, t) = -div(flux)`. Let `operator_compose` put the operator model B onto a system A whose ODE states are `x₁ … xₙ`. An unknown of B, or of a subsystem of B, **depends on `_var`** when an equation that defines it reads `_var`, itself or in the `bindings` of a reference, or reads another such unknown that depends on `_var`.

1. **One instance per state.** Every observed unknown of B (§6.3.1) that depends on `_var` exists once for each state of A, as B's equation for `D(_var, t)` does. The instance for `x` has the authored declaration and the authored equations, with `x` for `_var` and, for every unknown that depends on `_var`, its instance for `x`. The clone of `D(_var, t)`, or of `ic(_var)`, for `x` reads the instances for `x`. The authored variable is not in the flattened system. When no `operator_compose` entry finds B a state, there are no instances: B's equations for `_var` match nothing, which esm-libraries-spec §4.7.1 step 5 reports, and where that leaves the document legal they, the unknowns that depend on `_var` and those unknowns' equations are absent. An unknown of B that does not depend on `_var` exists once, and all instances read it.
2. **Name.** B has one **instance scope** for each state `x`, whose path is the name of B followed by the flattened name of `x`. In it stand the unknowns that depend on `_var`, by the paths they have within B. For the state `Chemistry.O3`, the instance of `Advection.flux` is `Advection.Chemistry.O3.flux`, and the instance of `Advection.Limiter.ratio`, declared in the subsystem `Limiter` of `Advection`, is `Advection.Chemistry.O3.Limiter.ratio`. The last segment is the variable's name, as in every flattened name (§10.7). The name does not depend on how many states A has, so adding a species renames nothing. The states of A are those it has when the entry is applied: a state that an earlier `operator_compose` entry merged away (esm-libraries-spec §4.7.1 step 4) is no state of A. When a later entry merges `x` away, the scope is renamed with it, so it always carries the name `x` has in the flattened system; the merged-away name of an instance resolves to the instance, as that of the state does.
3. **The scope exists in the flattened system only.** No `subsystems` map has it as a key. A subsystem of B whose key is the first segment of the name of a state of A (`Chemistry` here), before or after a merge renames it, would make its paths ambiguous, so an entry whose B has both that subsystem and an unknown that depends on `_var` is refused with `placeholder_scope_name_taken`.
4. **Order.** Instances stand where the authored variable, or the authored equation, stood: for each of them in document order, one per state, in the order of A's states (`ode_states`, §6.3.1; document order).
5. **Reading an instance.** A scoped reference may give an instance's full name. The walk of §4.6 then goes from B through the instance scope to the path within B; `validate()` MUST NOT report such a reference as unresolved, and flatten resolves it, for a reference in a coupling entry, in another component, in a test, and in B itself, wherever the `operator_compose` entry stands in `coupling`. Flatten raises the refusals of this section; `validate()` may leave them to it. The authored name (`Advection.flux`) names the instance when A has exactly one state. When A has several, it is refused with `placeholder_instance_ambiguous`, whose message lists the instances; when there is no instance, with `unresolved_scoped_ref`. A consumer that takes a list of variables may read the authored name as all of its instances, in the order of point 4; its own specification says whether it does.
6. **Matching.** Instances take no part in the matching of `operator_compose`: they are not added to an equation of A, by a bare name or otherwise, and are neither counted nor reported as unmatched (esm-libraries-spec §4.7.1 step 5). The same holds for the authored unknown they replace, in every `operator_compose` entry of the document, before this one and after it, whichever of its two systems B is. A `translate` key or value that names an unknown that depends on `_var` is refused with `unresolved_scoped_ref`.
7. **Not repeated.** An unknown of B that depends on `_var` and is not an observed, that is an ODE state of B's own or an unknown an algebraic constraint determines, has no instances. When A has one state it is a single unknown under its authored name. When A has several it is refused with `placeholder_unknown_not_repeated`. The same code refuses an event of B, or a parameter update handler of B, that reads or sets an unknown with several instances by its authored name.
8. **Not defined yet.** An operator model may be composed onto another operator model, whose `D(_var, t)` its own then merges into, and that one onto states. When the first has an intermediate that depends on `_var`, this specification gives the result no meaning yet, and the document is refused with `unresolved_scoped_ref`.

**Another operator model's intermediate (normative).** Let operator models B and C both be composed onto the system A. In an equation of B, a reference to an unknown of C that depends on `_var` means C's instance for the state B's equation is written for: a limiter that reads `Mixing.tendency` gets the mixing's tendency of the same species. Such a reference makes the unknown it defines depend on `_var`, by the same rule as a read of `_var`, so the unknowns of B and C are found together. It is the same reference when it arrives through a `variable_map` (§10.4) whose target is a parameter of B: the dependence is found after the parameter is replaced, and a target that an Expression transform turns into an observed is then an intermediate of B itself, with its own instances. The order of the entries in `coupling` has no effect. Where C has no instance for a state that B is composed onto, the reference is refused with `unresolved_scoped_ref`, and the message names the instance that is missing. A reader that is not an operator model composed onto A reads C's intermediate by point 5: by its authored name while there is one instance, and by the full name of an instance otherwise.

**Axes of `_var` (normative).** An operator model B is written for a field on certain axes and applies to every state that has them. A transport written on `[x, y, lev]` carries a gas on `[x, y, lev]` and an aerosol on `[x, y, lev, bin]`, each size on its own.

1. **Declaring them (`placeholder`, from `esm: 2.8.0`).** A model MAY declare the index sets of `_var`, as `"placeholder": {"shape": ["x", "y", "lev"], "description": "the transported field"}`. `shape` and `description` mean what they mean on a variable, but `_var` is no variable of the model: it is not counted as an unknown (§4.9.1.1). A document that declares an earlier `esm` and carries the field is rejected at load with `placeholder_version_too_old`. In that model, and in a subsystem of it that declares none of its own, `_var` then has that shape wherever a declared shape is asked for: in the `where` of a definition (§9.6.1), so a discretization rule applies to `partial(_var)` itself; in the alignment of §4.3.4; and in a gather `index(_var, i, j, k)`, which has one subscript for each index set, in the declared order. Every entry MUST be a declared index set (`undefined_index_set`), and an index-set rename (§4.7, §9.7.7) rewrites this `shape` with those of the model's variables. In a model without the field `_var` has no declared shape.
2. **The added axes of a state.** An index set is **used** by B when it is in the `shape` of its `placeholder` or in the declared shape of a variable of B, or when a loop of an equation of B runs over it, in the equations as they stand after §9.6.3's rewriting, with the definitions they reference. A rule that applied nowhere uses nothing. The **added axes** of a state `x` of A are the index sets of its shape that B does not use, in the order of that shape. A loop with literal bounds and a region of a `makearray` name no index set, so a model without a `placeholder` can give `_var` more axes than it names. The number it gives is the largest of these: the number of subscripts of a gather `index(_var, …)` in an equation of B; the number of output indices of a `faq`, or of bound pairs in a region of a `makearray`, that is the right side of its `D(_var, t)` or an operand there under elementwise operators only. If that is more than the number of index sets of `x` that B uses, `x` has no added axes, and B's equations are evaluated for `x` as authored. An author who wants the added axes in such a model declares `placeholder`.
3. **What an instance is.** B's equations for `x` are evaluated independently in every cell of the added axes of `x`, as those of a component mounted with `lift_over` are (§4.7 "Lifting a mounted component over index sets", items 1 to 3), `_var` standing for `x` at that cell. The added axes denote an evaluation per cell, so §4.7's "Evaluation per cell" and "Constructs only an evaluation per cell accepts" hold for B's equations as for a lifted component's, refusals and `lift_over_unsupported` included. Only one construct listed there is accepted here by every binding: a whole array of another component, read by its bare name, is read by index-set name (§4.3.4), so an axis it shares with the added axes of `x` is read at the cell. The rewrite of one mounted component does not have the declarations of the other components, and flatten has them all. An unknown of B that depends on `_var` keeps its own declared axes and gains the added axes of `x` **after** them: `flux` declared on `[x_stag, y, lev]` has, for a state on `[x, y, lev, bin]`, an instance on `[x_stag, y, lev, bin]`. The instance then lies in memory as its state does, so reading the state beside it needs no reordering. This differs from `lift_over`, which puts its index sets in front. An unknown of B that does not depend on `_var`, and a parameter of B, keeps its shape and has one value for all cells. The clone of `D(_var, t)` defines `x` on the shape and in the axis order of `x`. A state without added axes gets B's equations as authored.
4. **A state that lacks an axis.** When the `shape` of the `placeholder` names an index set that the shape of a matched state does not have, the entry is refused with `placeholder_axis_missing`, and the message names the state and the index set. The order of the axes need not agree: they are matched by name. A scalar state is not refused. It is a 0-D system, which the operator may lift onto a grid, and the grid is the one §10.5 gives. The declaration does not choose it, so the two can disagree, and a state that is lifted onto a grid without a declared index set is refused with the same code. Without the declaration nothing is refused here: `index(_var, …)` then has one subscript for each axis of `x` that is not an added one, in the order of `x`, and the shape checks that hold for every equation apply to the instances.

In everything else an instance is an ordinary observed unknown, as if the author of B had declared it under that name. *Reason:* without this rule every clone defines the same variable, so an operator model could have an intermediate equation only while one state was matched. A binding MAY hold B's equations once, with the list of states, instead of writing the instances out, if every value, name and refusal is the same, except the constructs §4.7 says only an evaluation per cell accepts.

### 6.5 Dry Deposition Model Example

A model that computes deposition velocities from surface resistance parameters. `v_dep_O3` is an ordinary **unknown** whose bare-variable-LHS equation defines it — the shape every derived quantity takes in 1.0.0, and what `observed_unknowns` (§6.3.1) recovers. Note that the model's `equations` array is no longer empty: the definition moved there from the variable. This model is coupled to a chemistry system via `couple` to provide deposition loss terms; grid-level application of those losses is expressed via `grad`/`div`/`laplacian` PDE operators in the model equations, lowered by discretization rewrite rules (§9.6.8), not as an opaque registered operator.

```json
{
  "DryDeposition": {
    "reference": {
      "doi": "10.1016/0004-6981(89)90153-4",
      "citation": "Wesely, 1989. Parameterization of surface resistances to gaseous dry deposition.",
      "notes": "Resistance-based model: v_dep = 1 / (r_a + r_b + r_c)"
    },
    "variables": {
      "r_a": {
        "type": "parameter",
        "units": "s/m",
        "default": 100.0,
        "description": "Aerodynamic resistance"
      },
      "r_b": {
        "type": "parameter",
        "units": "s/m",
        "default": 50.0,
        "description": "Quasi-laminar sublayer resistance"
      },
      "r_c_O3": {
        "type": "parameter",
        "units": "s/m",
        "default": 200.0,
        "description": "Surface resistance for O3"
      },
      "v_dep_O3": {
        "type": "unknown",
        "units": "m/s",
        "description": "Dry deposition velocity for O3"
      }
    },
    "equations": [
      {
        "lhs": "v_dep_O3",
        "rhs": {
          "op": "/",
          "args": [
            1,
            { "op": "+", "args": ["r_a", "r_b", "r_c_O3"] }
          ]
        }
      }
    ]
  }
}
```

### 6.6 Tests

A model may carry an array of **inline tests**. Each test pins down a specific run configuration for the enclosing model and declares the scalar values that must hold at specific (variable, time) points. Tests travel with the model in the `.esm` document — they are not stored in a parallel filesystem hierarchy.

Tests are **per-component** by design: they exercise one model (or one reaction system) in isolation. They do not reach across coupled systems. Integrated / coupled / cross-system testing is a separate concern.

Because a test lives inside its parent component, there is no `model_ref` field: the target is implicit from document location.

**Tests do not cross a mount edge (normative).** When a document mounts a component by reference — a top-level `models` / `reaction_systems` entry that is a `{ref}` mount object (§4.7, §9.7.10) — the mounted component's `tests` array MUST be **dropped at load**: it is not part of the mounting document, and a runner whose test target is that document MUST NOT run it. A component's inline tests are assertions about that component under its **own** standalone conditions, and a mounting document may legitimately change those conditions — a `variable_map` entry replaces one of its parameters with another component's state (§10), a mount-edge `operator_imports` lowers it under a different discretization (§9.7.10), a mount-edge `bindings` closes a metaparameter at another value (§9.7.6). Re-running the leaf's assertions there checks a claim its author never made, and reports a component that is correct as broken. They run when the mounted component's own file is the test target — which a directory-wide test run reaches anyway, so nothing goes unasserted.

A `subsystems` `{ref}` mount (§4.7) needs no separate rule: a test's target is the **top-level** component it lives in, so the `tests` of a component mounted as a *subsystem* are not run by the mounting document either.

A runner that prints a per-file summary SHOULD name the mount edges it found, so the components it did not assert on are visible rather than silently absent.

An assembly that needs an assertion about the **coupled** system declares that test on a component the assembly document itself declares. Such a test is built from the document it lives in, coupling and all (§6.6.5 build-time evaluation scope) — which is exactly why a leaf's own assertions cannot be reused there.

#### 6.6.1 Test Schema

```json
{
  "tests": [
    {
      "id": "photostationary_approach",
      "description": "Starting from NO=10, NO2=20, O3=50 ppbv, the system approaches photostationary state.",
      "parameter_overrides": {
        "j_NO2": 0.008,
        "k_NO_O3": 1.8e-5
      },
      "time_span": { "start": 0.0, "end": 3600.0 },
      "tolerance": { "abs": 1e-6, "rel": 1e-5 },
      "assertions": [
        { "variable": "NO",  "time":    0.0, "expected": 10.0 },
        { "variable": "NO",  "time": 1140.0, "expected": 26.114863 },
        { "variable": "O3",  "time": 3600.0, "expected": 66.115137,
          "tolerance": { "abs": 1e-4 } }
      ]
    }
  ]
}
```

#### 6.6.2 Test Fields

| Field | Required | Description |
|---|---|---|
| `id` | ✓ | Identifier unique within this component's `tests` array. |
| `description` | | Human-readable description of what this test verifies. |
| `initial_conditions` | | Initial-value overrides for unknowns, keyed by local variable name. Variables not listed fall back to their declared `default`. A **shaped** unknown's value may be inline array data (see below). |
| `parameter_overrides` | | Parameter value overrides, keyed by local parameter name. A **shaped** parameter's value may be inline array data (see below). |
| `time_span` | ✓ | `{start, end}` — simulation time interval in the component's time units. |
| `tolerance` | | Test-level default tolerance; see Section 6.6.4. |
| `operator_imports` | | Ordered `TemplateImport[]` (§9.7.2 shape) registered into the enclosing component's definition scope **for this run only** — the discretization under which this test runs (§6.6.6, §9.7.10). |
| `assertions` | ✓ | Array of scalar checks; must contain at least one. |

**Shaped values.** An `initial_conditions` or `parameter_overrides` value is a **number**, or — for a variable whose `shape` is non-empty — a **row-major nested JSON array** carrying the whole field. The array MUST match the variable's declared `shape` after metaparameter folding, and a mismatch (a wrong extent, a wrong rank, a ragged array) is `inline_array_shape_mismatch`, reported at the override key (`…/tests/i/parameter_overrides/<key>` or `…/tests/i/initial_conditions/<key>`) and decided when §6.3 decides it for a `default`: by `validate()` when every axis of the target's shape has a load-time extent, and otherwise by the build, with the same code. This is the same convention `from_file` reference data already follows (§6.6.5 convention 3). A **scalar** on a shaped variable keeps its broadcast meaning: the one value applies to every element. A validator refuses inline array data on an override targeting a variable without a non-empty `shape` with `array_override_without_shape`. The same union applies to a shaped variable's declared `default` (§6.3). A scalar override of a shaped variable is therefore a value of that variable's full shape, and MUST be honoured on whatever channel the binding uses for that shape (§6.3) — never silently dropped because the scalar override channel has no room for a field.

This is what lets a column-physics test supply its inputs. The inputs of such a component *are* columns — θ, q_v, u, v, p, dz, K profiles — and the instantaneous-derivative test shape (observed tendencies asserted at `time: 0`) needs them as `parameter_overrides` / `initial_conditions` of one shared model, per regime, not as one generated document per regime.

```json
{
  "id": "stable_regime",
  "time_span": { "start": 0, "end": 1 },
  "parameter_overrides": { "theta0": [300.0, 301.5, 303.2, 305.0] },
  "initial_conditions":  { "u":      [  2.0,   3.5,   4.1,   4.4] },
  "assertions": [
    { "variable": "u", "time": 0, "coords": { "lev": 1 }, "expected": 2.0 }
  ]
}
```

**Override-key resolution.** `parameter_overrides` and `initial_conditions` are keyed by **local** name, and so are an analysis's `parameters`, its `initial_state` and the `parameter` of each of its sweep dimensions (§6.7). A runtime resolves all of them against a **flattened** system, in which every variable has been renamed after its owning component (`M.pert_amp`). A binding MUST resolve each key against the flattened names by this precedence, stopping at the first rule that applies:

1. **Exact hit** — the key is a flattened name.
2. **Dotted key, shorter target** — the key contains a `.` and one of its dotted suffixes (the key with one or more leading segments dropped) is itself a flattened name; the **longest** such suffix wins, the trailing segment being the last one tried. Every leading segment dropped along the way MUST name a **component or subsystem the document declares** — the dropped prefix is a §4.6 qualifier, not filler — so a key whose qualifier names nothing (`Doc.Left.solo` where there is no `Doc`, `Missng.M.pert_amp` where the component is `M`) does NOT resolve under this rule. (What the rule is for: one authored test running against both a single-model system whose names are bare and its composed, qualified form. `M.A` binds a bare `A`, and the §4.6 fully-qualified `M.sub.A` binds a mounted subsystem parameter a single-model build carries as `sub.A` — in both, `M` names the model and `sub` the subsystem.)
3. **Dotted-suffix key, unique target** — the key is a **dotted suffix** of exactly **one** flattened name: that name ends with `.` followed by the key. A **bare** key is the ordinary case — `A` against the flattened `M.A` — and is the spelling this section mandates; a **dotted** key is the same rule one segment deeper, `sub.g` against the flattened `P.sub.g`, which is how an author spells a mounted subsystem's parameter when the build a *single-model* run produces carries it as `sub.g` outright. (Rules 2 and 3 are the two directions of one relationship, and one authored test must resolve under whichever of them the build in hand calls for: rule 2 covers a key **longer** than the name — `P.sub.g` against a build carrying `sub.g` — and rule 3 a key **shorter** than it — `sub.g` against a build carrying `P.sub.g`.) A key carried as a suffix by two or more flattened names is **ambiguous**, never tie-broken — see below.

A key that reaches none of the three is **unrecognized** and MUST be rejected — see below. Neither rule 2 nor rule 3 ever discards a qualifier: rule 2 drops leading segments **of the key** and validates every one of them against the components and subsystems the document declares, while rule 3 matches the key against the **tail** of a name and drops nothing. So a qualified key naming a component that does not exist (`Missing.pert_amp` where the parameter is `M.pert_amp`) is unrecognized under both — rule 2 rejects the segment `Missing`, and `Missing.pert_amp` is the dotted suffix of no flattened name — rather than being silently re-pointed at `M.pert_amp` by its trailing segment.

**Unrecognized override keys.** A `parameter_overrides` or `initial_conditions` key — or an analysis `parameters`, `initial_state` or sweep-dimension key — that resolves to no variable under the rules above is an **error**. Before checking for collisions, discard all rule-2 and rule-3 claims on each variable with an exact hit (rule 1). Two or more remaining claims on one variable in the same map are an **error**. A conforming runtime MUST reject the run rather than ignore the key or pick a winner. Three cases are distinguished, because the author's remedy differs and so must the diagnostic:

| Case | Condition | Diagnostic MUST |
|---|---|---|
| **unknown** | The key matches no flattened name under any rule. | Name the offending key. Reporting the names the system does declare is RECOMMENDED. |
| **ambiguous** | The key is a dotted suffix of **two or more** flattened names (rule 3) — the same local, or partially qualified, name in two mounted components: `gain` where the system carries `Left.gain` and `Right.gain`, `sub.g` where it carries `Left.sub.g` and `Right.sub.g`. | Name the offending key **and every candidate**, so the author can qualify it further. It MUST be distinguishable from the unknown case; binding one candidate arbitrarily is NOT conforming. |
| **colliding keys** | **Two or more** keys resolve under rule 2 or 3 to the **one** flattened name, with no exact hit on that name — a bare spelling beside a more-qualified one (`solo` and `Doc.Left.solo` both reaching `Left.solo`), or two more-qualified ones (`A.M.g` and `B.M.g` both reaching `M.g`). | Name the resolved variable **and every colliding key**. Only one of the overrides can take effect, so choosing between them — by insertion order, or by ranking the rules — produces a wrong answer rather than a missing one, and is NOT conforming. |

An **exact hit (rule 1) wins** over every rule-2 or rule-3 claim on its variable. For example, `Left.solo`, `solo`, and `Left.Left.solo` can all reach `Left.solo`. The two aliases are discarded without a diagnostic, and the exact override takes effect.

Silently ignoring an unrecognized key is specifically non-conforming. It produces a *wrong answer rather than a missing one*: the author writes an override, nothing happens, the run proceeds on the declared defaults, and — for a key inside an inline `test` — the runner still reports a pass/fail verdict for a configuration that was never actually exercised. Inside an analysis it is worse: a mistyped sweep parameter gives N successful, identical runs, a flat heatmap that looks like a finding. For an analysis the error is the analysis's (§6.7.6). The error type is language-idiomatic (an exception, a `Result` error, a returned diagnostic); the **classification** of each key is the cross-binding contract, gated by the `override_key_diagnostics` conformance category (CONFORMANCE_SPEC §5.15).

**Unknown keys are also a validation error.** Whether a key matches any name at all does not depend on the build, so a validator MUST also reject an unknown key, with `unknown_override_key` at the key's pointer (`…/tests/i/parameter_overrides/<key>` or `…/tests/i/initial_conditions/<key>`, the key escaped as a JSON Pointer token). The names a validator resolves keys against are the document's declared names, qualified the way a flatten qualifies them. Each top-level component's variables, species and parameters are `<component>.<name>`, and each inline subsystem's are `<component>.<subsystem>.<name>`, at any depth. The component and subsystem names are the qualifiers rule 2 checks. A trailing element suffix (`u[1]`) is removed from the key first, because a runtime addresses the elements of a shaped state by it. The validator reports only a key that matches no name under rules 1-3. Ambiguous keys and colliding keys depend on the names the build carries (a single-model build carries bare names), so they remain runtime diagnostics. A document that still holds an unresolved `{ref}` mount skips the check, because a key may name a declaration inside the mount.

#### 6.6.3 Assertion Semantics

Each assertion checks a variable or a scalar expression at one sampled time
against a scalar expected value:

| Field | Required | Description |
|---|---|---|
| `variable` | One of `variable` or `expression` | Variable or species name. Local names (e.g., `"O3"`) or scoped references (e.g., `"inner.X"`) are both allowed. A scoped reference resolves by the rule the component's own equations use: a dotted name whose head is a subsystem key of the asserting component is relative to it (`inner.X` there is `<component>.inner.X`), and any other dotted name is document-absolute (§4.6). The assertion then reads the component that owns the name — its trajectory row, its field, and the declared shape a `coords` map is checked against — and never another component's, even when only that other component's same-named field was materialized. |
| `expression` | One of `variable` or `expression` | Scalar expression over samples at the assertion time. Each name resolves as it would in a scalar `variable` assertion, with `t` bound to the sample time. `coords`, `reduce` and `reference` apply only to variable assertions. |
| `time` | ✓ | Simulation time at which to evaluate the assertion; must lie in `[time_span.start, time_span.end]`. |
| `expected` | ✓ | Expected scalar value (compared within `tolerance`). |
| `tolerance` | | Per-assertion tolerance override. |
| `coords` | | PDE only: spatial-point sample. Map from spatial index-set (dimension) name to a **1-based, fractional index-space position** along that interval index set — not a physical coordinate (§6.6.5 convention 1). Mutually exclusive with `reduce`. |
| `reduce` | | PDE only: collapse the spatial field to a scalar before comparison. One of `integral`, `mean`, `max`, `min`, `L2_error`, `Linf_error`. Mutually exclusive with `coords`. |

Assertions are stored **inline** only — there is no file-reference option. Tests should be small (a handful of assertion points), not full reference trajectories.

An expression can sample a conservation invariant without adding an observed
to the model. For example, use `{"op": "+", "args": ["A", "B"]}` with
`expected: 1` for a unit total. For an inequality, use
`{"op": "<", "args": ["A", 1e-6]}` with `expected: 1`, since a true
comparison evaluates to one. State each sample time where the invariant or
inequality is to be checked.

**A bare target must be declared.** A validator MUST reject an assertion whose `variable` is a bare name that the asserting component does not declare, with `undefined_variable` at `…/tests/i/assertions/j/variable`. A trailing element suffix (`u[1]`) is removed first. A model declares its `variables`; a reaction system declares its `species` and `parameters`. A dotted `variable` is not checked at validation: it names a declaration in a subsystem or another component, and resolves at run time as a scoped reference (§4.6).

An assertion passes when the computed value `actual` satisfies

```
|actual - expected| ≤ abs    OR    |actual - expected| ≤ rel · max(|actual|, |expected|)
```

equivalently, in the single-bound form the bindings implement:

```
|actual - expected| ≤ max(abs, rel · max(|actual|, |expected|))
```

for the resolved absolute and relative tolerances. If both bounds are given, passing either is sufficient — the standard numerical convention, and taking the `max` of the two bounds is the same statement.

**The relative bound is symmetric in `actual` and `expected`.** Its scale is `max(|actual|, |expected|)` — the larger of the two magnitudes — not `|expected|` alone. This is Julia `isapprox`, and it is what every executing binding implements. The distinction is invisible whenever `|actual| ≤ |expected|` and only shows on an overshoot: at `expected = 1.0`, `actual = 1.6`, `rel = 0.5`, `abs = 0` the symmetric bound is `0.6 ≤ 0.5 · 1.6 = 0.8` — a **PASS**, where an `|expected|`-only denominator would give `0.6 ≤ 0.5` and FAIL. A conforming runtime MUST use the symmetric scale; an asymmetric one is a divergence, not a rounding difference.

No `ε` floor is needed, and a conforming runtime MUST NOT introduce one: scaling by `rel · max(|actual|, |expected|, ε)` is a divergence. The bound is stated as a product rather than a quotient, so there is no division to protect — at `expected = 0` it reads `|actual| ≤ max(abs, rel · |actual|)`, which is well-defined for every `actual` (and trivially true at `actual = 0`, which the `actual == expected` clause below admits as well). A floor changes the answer exactly where it is least defensible: at `actual = 1e-320`, `expected = 0`, `rel = 0.5`, an `ε` of `1e-300` PASSES where the bound as stated FAILS, so a subnormal result would be graded differently by two runtimes that both claim to implement this section.

A nonzero `actual` against a zero `expected` therefore needs an `abs` bound to pass — which is the intended reading: a purely relative tolerance carries no information about how close to zero is close enough. Note that `rel ≥ 1` also admits it, but only by making the bound vacuous: `|a − e| ≤ max(|a|, |e|)` holds for **every** pair that shares a sign (or has a zero on either side), so such an assertion is green whatever the model computes. It is not a substitute for an `abs` bound.

**Finiteness is judged before tolerance.** The full pass predicate is

```
actual == expected    OR    (actual and expected are both finite AND the tolerance test above holds)
```

so an `actual` of `+∞`, `−∞`, or `NaN` **FAILS** against every finite `expected`, at every tolerance. This clause is not a corollary of the tolerance test — it contradicts it. With `actual = ±∞` and `rel > 0` both sides of the relative bound are infinite (`|∞ − expected| = ∞ ≤ rel · max(|∞|, |expected|) = ∞`), so a runtime applying the bound alone reports a **PASS for every expected value** (with `rel = 0`, `rel · ∞` is `NaN` and the outcome would depend on how a language's `max` treats `NaN`): an overflowed product, a division by a zero denominator, a `log(0)` — the ordinary ways a model produces an infinity — each turn a document that computes nothing meaningful into a green test run, and the assertion written to catch them says `ok`. `NaN` fails under the bound alone (every *ordered* comparison — `≤` included — with a `NaN` operand is false), so only the infinite case needs the guard; a conforming runtime MUST apply it, and MUST NOT let any `abs` or `rel` bound admit a non-finite `actual`.

The `actual == expected` clause preserves the one case a non-finite value legitimately matches: the **same** infinity, with the same sign. A `.esm` document cannot spell one — JSON has no infinite literal — so *within a document* the rule reduces to "a non-finite actual always fails"; the equality clause governs a host that supplies `expected` through an API. `−0.0 == 0.0` under IEEE-754, so a signed zero is unaffected either way.

The rule is pinned by the `assertion_nonfinite` conformance category (CONFORMANCE_SPEC §5.20), whose manifest declares each non-finite `actual` and the verdict on it: `±∞` and `NaN` are not JSON numbers, so they are written as the strings of CONFORMANCE_SPEC §5.45.7.

#### 6.6.4 Tolerance Resolution Order

Tolerance is resolved **per field**, most-specific first. `abs` and `rel` resolve *independently*: each takes its value from the innermost level that declares that field.

1. **Per-assertion** `tolerance` — its declared fields win.
2. Otherwise, for a field it does not declare, **per-test** `tolerance` — the test's default.
3. Otherwise, for a field neither declares, the enclosing component's **model-level** `tolerance` field.
4. Otherwise, for a field none of the three declares, an **implementation default**: conforming runtimes SHOULD use `rel = 1e-6` and no `abs` bound.

All four levels take part in the **same per-field merge**, and an absent field falls through to the next one independently. Specifying only `abs` at a more-specific level does not mask `rel` from a less-specific one — they are merged per-field. With a model-level `{rel: 1e-6}` and an assertion-level `{abs: 1e-9}`, the resolved pair is `(rel = 1e-6, abs = 1e-9)`; a runtime that returned the assertion's block whole would run that assertion with **no relative bound at all**, silently discarding a tolerance the author declared one level up.

**Level 4 is a merge level, not a fallback.** It is not consulted only when levels 1-3 are silent: it supplies whichever bound is *still* undeclared after them. An assertion that declares only `{abs: 1e-4}`, with no `rel` at any enclosing level, therefore resolves to `(rel = 1e-6, abs = 1e-4)` — the default's relative bound applies alongside the declared absolute one, and passing either bound is sufficient (§6.6.3). Because the default is a level rather than a fallback, **`rel: 0` is the only way a document can ask for an absolute-only comparison**, and correspondingly `abs` has no such spelling to need: the default declares no `abs` bound, so an unspecified `abs` resolves to `0` at level 4 regardless.

A validator MAY warn with `tolerance_abs_not_binding` when an assertion has a nonzero expectation, declares an absolute bound at any of levels 1–3, and inherits its relative bound from level 4. Write `rel: 0` to apply the absolute bound alone.

**What "absent" means.** A field is absent when its key is missing from the object, and only an absent field falls through. `abs` and `rel` are declared `number` in the schema, so a document carrying `null` fails schema validation. A tolerance object built in memory (not loaded from a document) whose field is null MUST be treated as if the field were absent. An explicit **`0` is a declaration, not an absence** — it says *"no bound of this kind"* — and it stops the fallthrough, the implementation default included:

| `tolerance` block | Resolved | Why |
|---|---|---|
| assertion `{abs: 1e-9}`, model `{rel: 1e-6}` | `rel = 1e-6`, `abs = 1e-9` | `rel` absent at the assertion, so it falls through to the model. |
| assertion `{abs: 1e-4}`, nothing else | `rel = 1e-6`, `abs = 1e-4` | `rel` falls through all three document levels to the default. |
| assertion `{rel: 0, abs: 1e-4}`, nothing else | `rel = 0`, `abs = 1e-4` | The explicit `0` stops the fallthrough at level 1: an `abs`-only comparison. |
| assertion `{rel: 0, abs: 1e-9}`, model `{rel: 1e-6}` | `rel = 0`, `abs = 1e-9` | Likewise — the `0` blocks the model's `rel`, not just the default's. |
| model `{rel: 0, abs: 0}`, nothing else | `rel = 0`, `abs = 0` | Exact equality — the only way to spell it, and the way the recurrence fixtures do (CONFORMANCE_SPEC §5.19). |
| assertion `{}`, nothing else | `rel = 1e-6`, `abs = 0` | An object declaring neither bound contributes nothing; both fields reach level 4. |
| nothing anywhere | `rel = 1e-6`, `abs = 0` | Both fields reach level 4. |

This resolution is pinned by the `tolerance_resolution` conformance category (CONFORMANCE_SPEC §5.21).

**This is not the integrator's tolerance.** The chain above resolves the tolerance an assertion result is **compared at**. The tolerance the **integrator** is asked to hold is the `solver` block's `abstol` / `reltol` (§2.2.2), which resolves on its own independent chain (call site → document → binding default). The two are different quantities and neither substitutes for the other: loosening `abstol` makes a trajectory less accurate and its assertions *more* likely to fail, while loosening `tolerance` makes the same trajectory easier to pass. The distinct spellings — `{abs, rel}` here, `abstol`/`reltol` there — are what keep the two legible at a glance. An inline-test runner's own default integration tolerances sit at the bottom of the §2.2.2 chain, so a document's `solver` block displaces them.

#### 6.6.5 PDE-Aware Assertions

A pointwise assertion (the default — neither `coords` nor `reduce`) reads one trajectory, indexed by time alone. That is a scalar variable, or one element of a shaped variable named by an element name (`u[1]`, `u[2,3]`). An assertion on a whole shaped field MUST select a scalar via either `coords` or `reduce`.

Whether an assertion must select a scalar is decided **per assertion**, from the declared `shape` of the variable it names. It is not decided from the component as a whole, because one component may declare scalar and shaped variables side by side. Validators MUST reject, with `assertion_rank_mismatch` at the assertion's pointer (`…/tests/i/assertions/j`):

- a pointwise assertion on a variable declared with a non-empty `shape`, unless its target is an element name; and
- an assertion with `coords` or `reduce` on a variable declared without a `shape`, or with an empty one.

The check applies to a target the asserting component declares by a bare name: a model variable, or a reaction system's parameter or species (a species has no `shape`). A target written as an element name is exempt from the second rule as well. A dotted target names a declaration elsewhere (§6.6.3) and is left to the runtime.

`coords` keys MUST match the spatial index-set names the field is shaped over. Three conventions, established by the cross-binding parity implementations, are **pinned** (determinism requires one answer; conforming runtimes MUST implement exactly these):

1. **`coords` are index-space positions.** `coords` values are positions in **index space** — 1-based, fractional allowed — along the named interval index sets, not physical coordinates. Sampling picks the **nearest grid index**, with exact half-way ties rounding **down** toward the lower index: `idx = ceil(c − 1/2)`. The resolved index MUST lie in `1..size`. (A plot's `pinned_coords` is the opposite: a **physical** coordinate, snapped by the same tie rule — §6.7.4.) `coords` may pin a strict subset of dimensions only when every remaining dimension resolves to a single sample (e.g., a field over `[x, y]` with `size(y) = 1` asserted with `{"x": 3}`); otherwise the assertion is ill-defined. All three requirements of this convention — every `coords` key is an index set of the field's `shape` (the requirement above the list), every resolved index lies in `1..size`, and every unpinned axis has extent 1 — are one diagnostic, `assertion_coords_invalid`, reported at the assertion's pointer (`…/tests/i/assertions/j`) for a target the `assertion_rank_mismatch` rule above checks (a variable the asserting component declares by a bare name). `validate()` MUST report an unknown key always, and an out-of-range index or an unpinned axis whenever that axis has a load-time extent (§6.3); for an axis whose extent is known only at build, the inline-test runner MUST refuse the assertion with the same code (no actual, and the assertion does not pass).

2. **`integral` measure.** `integral` is the uniform-cell Riemann sum under a **unit total domain measure per axis** — i.e. `Σ field / N_cells`, identical to `mean` over interval index sets. (These reduce over **space**. An analysis's `mean` and `integral` reduce over **time**, and there `integral` is not normalized, so `mean = integral / (end − start)` — §6.7.4. Neither convention should be made to look like the other.) Authors asserting over non-unit physical domains scale the expected value accordingly until the format grows a measure concept. This is exactly the measure convention under which the relative-L2 reduction is measure-free: the per-cell measure cancels between numerator and denominator.

3. **`from_file` resolution and format.** In a `{type: "from_file", path, format?}` reference, `path` resolves relative to the **`.esm` file's directory**. The default and only v1 `format` is `"json"`: a row-major nested JSON array exactly matching the field's shape. Implementations MUST validate the shape and reject mismatches.

`reduce` collapses the field over the entire spatial domain at the given `time`. The pure reductions (`integral`, `mean`, `max`, `min`) compare directly against `expected` (`integral` under convention 2 above). The error-norm reductions compare against a `reference` solution:

- `L2_error`: `expected ≈ ||u_actual − u_reference||_2 / ||u_reference||_2` (relative L2), evaluated as a domain integral.
- `Linf_error`: `expected ≈ max_x |u_actual(x) − u_reference(x)|` (uniform norm).

`reference` may be:

- an inline `Expression` whose free variables are the domain dimension names (e.g., `sin(π x)`), evaluated by the runtime over every grid point at the assertion `time`. For a field shaped over index sets (§5.2) the dimension names are the index-set names of the asserted variable's declared `shape`, each bound at every grid point to the **1-based position along that axis** — the same index space `coords` reads under convention 1 — so `index(table, lev)` reads a per-cell entry of a lookup array and `sin(π (x − ½) / N)` is the cell-centre analytic form, with no explicit gather. A reference that mentions a dimension name free is evaluated per cell exactly as if wrapped in a `faq` whose output indices are the dimension names in shape order; a reference that mentions none — a literal, a parameter expression, or a `faq` that already produces the whole field under its own loop symbols (including one that rebinds a dimension name as its own loop symbol) — is evaluated as written; or
- `{type: "from_file", path, format?}` pointing at a precomputed snapshot in the same shape as the field (resolved and validated per convention 3 above).

**Build-time evaluation scope.** Every reference resolved *before* the simulation runs — an inline `Expression` `reference` (above), the analytic materialization of a directly-asserted state-free array observed, and an `ic` right-hand side or other initialization equation (§11.4) — resolves the model's **parameters** as in-scope names, bound to their load-time constant values (`parameter_overrides`-or-default), in addition to the domain dimension names. Model **unknowns** that are states are NOT in scope (there is no trajectory value at build time); a build-time reference to one is an error. An `ic` right-hand side is evaluated in the **start-of-run scope** (§11.4.2): this scope, plus the independent variable bound to the run's start `t0`, every data-fed parameter at its value at `t0`, and every observed over those, and a state it reads is refused with `ic_reads_state`. Parameters are load-time constants, so binding them is deterministic and does not depend on the trajectory. This lets a parameter-dependent reference / observed / `ic` resolve directly — e.g. a free-name grid-geometry definition `x0 + (i − 1/2)·dx` whose `x0`/`dx` are parameters — without declaring those scalars as constant-backed unknowns.

*Spelling.* A build-time expression is authored **inside a component**, and it MUST read a parameter under the spelling that component's own **equations** use. A parameter is therefore in scope under three spellings, in decreasing precedence:

1. its **flattened** name (`M.sub.g`);
2. the **owner-relative** remainder of it — the flattened name with the owning component's path stripped (`sub.g`; `k` for `M.k`). The owner is the component the expression belongs to: the asserting component for a `reference` (the component a scoped `variable` names, §6.6.3), the declaring component for an `ic` or an observed. Flattened names are unique, so their owner-relative remainders are too — this spelling is never ambiguous, however many *sibling* components mount a subsystem of the same name, which is the ordinary shape of a coupling document;
3. every **globally unambiguous dotted suffix** of it — the alias set §6.6.2 rule 3 gives an override key, which is what lets an expression name a parameter its own component does not own.

The **mount-relative** spelling (`sub.g`) is the one a reusable component must be able to use, because it is the spelling that component's equations already use and the only one a mount edge rewrites: the model-qualified form is **not** rewritten, so a component whose `reference` names `M.sub.g` stops resolving the moment it is mounted under any key but `M`. A suffix that is neither the owner's own nor globally unique is **ambiguous**: it is none of the three spellings, so it binds nothing and is unbound (below) — the flattened name stays authoritative and such an expression MUST qualify further. A name that is none of the three is **unbound**, which is an error, so a mis-spelled reference is never silently a value.

The dimension names share that one scope with everything else in it, so a name MUST NOT be both. Where an inline `reference` mentions **free** a name that is both a dimension of the asserted field and a name the build-time scope **already binds**, binding the dimension name to the cell's 1-based position would shadow that other meaning: the same expression, a different number, and no diagnostic. One name meaning two things in one scope is an ill-formed document, and an implementation MUST reject it with an error naming the clashing name rather than silently choosing either meaning. A reference that does not mention the name is unaffected, as is a gather that rebinds it as its own loop symbol.

**The independent variable is NOT in that scope.** An inline `Expression` `reference` names the field's dimension names free and the model's parameters, and nothing else; `t` is neither. A reference is resolved by the build-time evaluation, which has no simulation time, so a reference that mentions `t` **free** does not fail there — it reads the independent variable as `0` and reports a plausible number for the wrong instant, the one outcome §6.6 exists to prevent. An implementation MUST therefore reject a reference that mentions `t` free with an error naming it, rather than evaluating it. A `faq` that rebinds `t` as its own loop symbol does not mention it free and is unaffected, and so is a field whose declared `shape` names an index set called `t`: there `t` IS a dimension name, and it binds to the cell's 1-based position like any other. An assertion whose expected value varies with time states that variation in its `expected`, at an assertion per `time`, or asserts an observed that carries it.

**The build-time clash scope** is *every* name the build-time evaluation binds before the dimension names are added to it — not the parameters alone:

- the resolved **scalar parameters**, under their flattened names, their owner-relative spellings and their unambiguous dotted-suffix aliases (the scope the paragraph above defines); and
- the build-time **array** names — a materialized state-free array observed, an inline `const` array, a shaped parameter's inline column, a provider- or loader-injected input field — likewise under their flattened names and their unambiguous bare aliases.

The array half is not decorative. A binding that puts build arrays in scope by name and checks only the parameter half silently rebinds an array named after a shape index set (an array `lev` over the index set `lev`) to the cell index, which is precisely the failure the parameter clause exists to prevent; and a binding that checked a *smaller* scope than the one it evaluates in would accept documents its siblings reject. The list is **normative**: the clash scope is exactly the parameters under the three spellings plus every variable of the four array kinds, whether or not a given binding's evaluator happens to read that kind by name, so the verdict depends on the document and its call-site inputs alone. Where a binding keeps each name is an implementation matter. See CONFORMANCE_SPEC §5.30.

Worked example — 1-D heat equation `u_t = α u_xx` on `x ∈ [0, 1]` with `u(x,0) = sin(π x)` and zero-Dirichlet BCs has analytic solution `u(x,t) = exp(−α π² t) · sin(π x)`. The corresponding L2-error assertion is:

```json
{
  "variable": "u",
  "time": 0.1,
  "expected": 0.0,
  "tolerance": { "abs": 1e-3 },
  "reduce": "L2_error",
  "reference": {
    "op": "*",
    "args": [
      { "op": "exp", "args": [{ "op": "*", "args": [-0.01, 9.8696, 0.1] }] },
      { "op": "sin", "args": [{ "op": "*", "args": [3.14159, "x"] }] }
    ]
  }
}
```

#### 6.6.6 Running a discretization-agnostic PDE component (test injection)

A reusable PDE leaf is written against `partial` (and other operators) and deliberately imports **no** discretization, so it can be composed under different schemes (§9.7.10). Such a component is un-runnable in isolation — its rewrite-targets have no `match` rule to lower them (`unlowered_operator`, §9.6.3 constraint 6) — so its inline tests could not run against any concrete scheme. A `Test` therefore MAY carry an `operator_imports` array (§9.7.2 shape) naming the discretization library to lower the enclosing component under, **for that test's run only**:

```json
{
  "id": "runoff_central_n64",
  "description": "Saint-Venant runoff under central differences at n = 64.",
  "time_span": { "start": 0.0, "end": 100.0 },
  "operator_imports": [
    { "ref": "esd://cartesian/central_grad_zero_grad_bc.esm",
      "bindings": { "NX": 64, "NY": 64 } }
  ],
  "assertions": [
    { "variable": "h", "time": 100.0, "expected": 0.0, "reduce": "L2_error",
      "reference": { "op": "sin", "args": [{ "op": "*", "args": [3.14159, "x"] }] },
      "tolerance": { "abs": 1e-3 } }
  ]
}
```

The target is implicit — the enclosing model/reaction system, exactly as the assertion target is (§6.6). The injected rule lowers the component's rewrite-targets in the **per-test ephemeral build** (§9.7.10 timing): the resulting spatial field is collapsed to a scalar via `coords` or `reduce` at the assertion `time` and checked by the §6.6.5 machinery. Because each test carries its own list and runs as an independent build, one suite may exercise the component under several schemes (central vs. upwind, a convergence sweep over `bindings`) with no conflict between tests and no edit to the component. `bindings` close the library's grid-size metaparameters, which must agree with the index-set sizes the component's variables are shaped over (an inconsistency is the ordinary `operator_import_index_set_conflict` / shape error at the build). Unlike the component's own `operator_imports` (§9.7.6), a test's list is authored per-run configuration and **does** survive `parse → emit` (§9.7.10 round-trip); the enclosing component round-trips with its operator sugar intact.

**Such a leaf declares no `index_sets` of its own.** The grid is what the injected library brings, so the leaf's variable `shape` entries and its `faq` `ranges` `{"from": NAME}` both name sets that reach the effective registry (§9.7.5) only once the component's definition scope closes (§9.7.4) — and a leaf that declared them locally could not be rebound to a second grid at all (`operator_import_index_set_conflict`), destroying the convergence sweep this section exists to allow. Loading or validating such a document standalone therefore MUST NOT reject an index-set name it does not declare: `undefined_index_set` is deferred exactly as §9.6.1 defers `operator_constraint_unknown_index_set` for a standalone library file. A name still unresolved after injection remains an error at the build, so a typo is still caught.

### 6.7 Analyses

A model may also carry an array of **inline analyses**. An analysis is an illustrative run (or family of runs) showing how the component is intended to be used. Analyses do not produce pass/fail outcomes — they produce trajectories and plots.

Like tests, analyses are per-component and travel with the model in the `.esm` document.

#### 6.7.1 Analysis Schema

```json
{
  "analyses": [
    {
      "id": "rate_constant_sweep",
      "description": "Sweep over photolysis rates to explore the NO-NO2-O3 partitioning.",
      "initial_state": { "NO": 10.0, "NO2": 20.0, "O3": 50.0 },
      "parameters": {
        "k_NO_O3": 1.8e-5
      },
      "time_span": { "start": 0.0, "end": 3600.0 },
      "parameter_sweep": {
        "type": "cartesian",
        "dimensions": [
          { "parameter": "j_NO2",
            "range": { "start": 0.001, "stop": 0.02, "count": 20, "scale": "linear" } },
          { "parameter": "k_NO_O3",
            "range": { "start": 1e-6,  "stop": 1e-4, "count": 10, "scale": "log" } }
        ]
      },
      "plots": [
        {
          "id": "o3_vs_rates",
          "type": "heatmap",
          "description": "Final O3 as a function of j_NO2 and k_NO_O3.",
          "x": { "variable": "j_NO2",   "label": "j_{NO2} (s^-1)" },
          "y": { "variable": "k_NO_O3", "label": "k_{NO+O3} (ppbv^-1 s^-1)" },
          "value": { "variable": "O3", "reduce": "final" }
        }
      ]
    }
  ]
}
```

#### 6.7.2 Analysis Fields

| Field | Required | Description |
|---|---|---|
| `id` | ✓ | Identifier unique within this component's `analyses` array. |
| `description` | | Human-readable description. |
| `initial_state` | | Initial-value overrides for this run, keyed by state-variable name: a flat map `{var: number}`, or the `{type: "per_variable", values: {var: number}}` form. A component's initial fields are declared with `ic` equations in the model (§11.4); this map overrides their values for this run only. Keys resolve by §6.6.2. |
| `parameters` | | Parameter overrides, keyed by local parameter name; keys resolve by §6.6.2. The baseline every run of a sweep starts from (§6.7.3). |
| `time_span` | ✓ | `{start, end}` in the component's time units. |
| `parameter_sweep` | | Optional parameter sweep; see Section 6.7.3. When present, the analysis represents a family of runs rather than a single trajectory. |
| `operator_imports` | | Ordered `TemplateImport[]` (§9.7.2 shape) registered into the enclosing component's definition scope **for this run only** — the discretization under which this analysis runs (§9.7.10). Semantics mirror a test's `operator_imports` (§6.6.6): implicit target, per-run ephemeral build, survives `parse → emit`. |
| `plots` | | Plot specifications derived from the run(s); see Section 6.7.4. |

#### 6.7.3 Parameter Sweeps

```json
{
  "parameter_sweep": {
    "type": "cartesian",
    "dimensions": [
      { "parameter": "T",       "values": [280, 290, 300, 310] },
      { "parameter": "k_NO_O3", "range":  { "start": 1e-6, "stop": 1e-4, "count": 10, "scale": "log" } }
    ]
  }
}
```

Sweeps are currently **Cartesian** only: the total run count is the product of the dimension lengths. Linked / zipped sweeps are deferred to a future extension.

Each dimension specifies one parameter and either:

- `values: [number, ...]` — an explicit enumeration, or
- `range: {start, stop, count, scale}` — a generated range, where `scale` is `"linear"` (default) or `"log"` (both `start` and `stop` must be strictly positive for log scale).

Exactly one of `values` or `range` must be given per dimension.

**Range values.** A `range` of `count` values (`count ≥ 2`) has, for `i` in `0 … count − 1`, multiplying before dividing:

- `linear`: `v_i = start + i · (stop − start) / (count − 1)`;
- `log`: `v_i = exp(log(start) + i · (log(stop) − log(start)) / (count − 1))`.

Both include their ends up to rounding. The two forms of the log range that are equal in exact arithmetic (this one, and `start · (stop/start)^(i/(count−1))`) differ in the last bit, so a runtime MUST use the one given.

**Run order.** The runs are the Cartesian product of the dimensions, enumerated **row-major** over `dimensions` in declaration order: the **last** dimension varies fastest. Run `n` has the grid index `(i₀, …, i_{k−1})` of the usual mixed-radix decomposition. Within a dimension, `values` are visited in their **authored** order, never sorted: an author may have ordered them deliberately, and sorting would reorder a plot's axis.

**A swept parameter overrides `parameters`.** `parameters` sets the baseline of every run; a sweep dimension varies its parameter away from it. Sweeping a parameter `parameters` also sets is not an error (the example in §6.7.1 does exactly that), and deleting `parameter_sweep` leaves a runnable single run at the baseline. A dimension's `parameter` resolves by §6.6.2; two dimensions that resolve to one parameter are an error.

#### 6.7.4 Plots

Plots describe how the run (or sweep) result is turned into a visualization. Only **structural** information is recorded: axes, series selection, and value reduction. Styling — colors, fonts, legend placement, themes — is the viewer's concern.

Five plot types are defined:

- `line` — one or more trajectories plotted as lines against a shared x axis.
- `scatter` — one or more trajectories as scatter points.
- `heatmap` — a 2-D grid over two swept parameters with a per-run color channel.
- `field_slice` — a 1-D cut through an N-D PDE field at fixed `at_time`. `x` names a dimension of the plotted field; `y` names the variable plotted as a function of that dimension. Every other dimension of the field MUST be pinned in `pinned_coords`.
- `field_snapshot` — a 2-D field at fixed `at_time` with the variable as a color channel. `value.variable` names the field, and `x` and `y` name two of its dimensions. Every other dimension of that field MUST be pinned in `pinned_coords`.

| Field | Required | Description |
|---|---|---|
| `id` | ✓ | Identifier unique within this analysis's `plots` array. |
| `type` | ✓ | `line`, `scatter`, `heatmap`, `field_slice`, or `field_snapshot`. |
| `description` | | Human-readable description. |
| `x` | ✓ | X-axis specification (`{variable, label?}`). For `line`/`scatter` plots `variable` may be `t`, any unknown, a parameter, or a swept parameter; for a `heatmap` it MUST name a swept parameter; for `field_slice` and `field_snapshot`, `x` MUST name a dimension (an index set of the `shape`) of the plotted field. |
| `y` | ✓ | Y-axis specification. May be a single `PlotAxis` (`{variable, label?}`) or, for `line`/`scatter` plots, an array of `PlotAxis` objects as an inline multi-series shorthand (see below). For a `heatmap`, `y` MUST be a single `PlotAxis` naming a swept parameter. For `field_slice`, `y` is a single `PlotAxis` naming the variable plotted; for `field_snapshot`, a single `PlotAxis` naming a second dimension of the plotted field. |
| `value` | heatmap, field_snapshot | Color channel for `heatmap` (a `PlotValue`) and for `field_snapshot` (only `value.variable` is used; `at_time` and `reduce` are ignored — the field is sampled at the plot-level `at_time`). |
| `series` | | For `line`/`scatter`: an array of `{name, variable}` pairs selecting multiple trajectories to overlay. Ignored for heatmap/field plots. |
| `at_time` | field_slice, field_snapshot | Required for field plots: simulation time at which to extract the spatial field. Must lie within the analysis's `time_span`. |
| `pinned_coords` | field plots, when the field has more dimensions than the plot uses | Map from each non-plotted dimension of the field to a **physical** coordinate along it (see below). Required when the plotted field has more dimensions than the plot uses (1 for `field_slice`, 2 for `field_snapshot`). |

**Plot axes are flexible — on `line` and `scatter` plots.** Any unknown, parameter, or swept-parameter name is allowed for their `x` and `y`, and for a heatmap's `value.variable`. The independent variable of the simulation is spelled `"t"`. A heatmap's axes are not flexible: they are the sweep's grid (below). A name is resolved like an assertion `variable` (§6.6.3); a name that names a parameter is matched against the swept parameters by §6.6.2.

**Inline multi-series shorthand for `y`.** For `line` and `scatter` plots, `y` may be an array of `PlotAxis` objects instead of a single object. The first entry is the canonical y-axis; each entry is projected onto the `series` list using `label` as the series name (falling back to `variable` when `label` is absent). Using `y: [a, b, c]` is equivalent to writing `y: a` with `series: [{name: a.label || a.variable, variable: a.variable}, {name: b.label || b.variable, variable: b.variable}, {name: c.label || c.variable, variable: c.variable}]` explicitly. If an explicit `series` array is also present, it takes precedence over the inline array.

```json
{
  "id": "concentrations",
  "type": "line",
  "x": { "variable": "t", "label": "Time (s)" },
  "y": [
    { "variable": "O3",  "label": "O3"  },
    { "variable": "NO",  "label": "NO"  },
    { "variable": "NO2", "label": "NO2" }
  ]
}
```

This is equivalent to specifying `y: {"variable": "O3", "label": "O3"}` and `series: [{"name": "O3", "variable": "O3"}, {"name": "NO", "variable": "NO"}, {"name": "NO2", "variable": "NO2"}]`.

**PlotValue** (required for heatmaps, optional otherwise) reduces the per-run trajectory of one variable to a scalar:

```json
{ "variable": "O3", "reduce": "final" }
{ "variable": "O3", "reduce": "max"   }
{ "variable": "O3", "at_time": 1800.0 }
```

Exactly one of `at_time` or `reduce` should be specified; if both are present, `at_time` wins, and with **neither**, the value is `reduce: "final"`. Supported `reduce` values are `max`, `min`, `mean`, `integral`, and `final`. The preferred idiom for "at the end of the run" is `"reduce": "final"` — it is robust to changes in `time_span.end`.

**What the reductions compute.** All of them read the run on its output grid `t_0 … t_100` (§6.7.5), with values `u_0 … u_100`:

- `final` is `u_100`, the value at `time_span.end`.
- `max` and `min` are taken over the 101 samples. A peak between two samples is missed: the contract is that every runtime gives the same number, not the exact extremum.
- `integral` is `∫ u dt` over `time_span` in the component's time units, by the trapezoid rule over the grid, **not normalized**: `Σ_{i=0}^{99} (t_{i+1} − t_i) · (u_i + u_{i+1}) / 2`, summed in order of `i`.
- `mean` is the time average `integral / (end − start)`.
- `at_time` is the linear interpolation between the two bracketing samples `t_j < at_time < t_{j+1}`: `u_j + w · (u_{j+1} − u_j)` with `w = (at_time − t_j) / (t_{j+1} − t_j)`, and the sample itself when `at_time` is a grid time. It interpolates on the grid rather than on the solver's dense output, so that the solver's interpolant does not reach the result. An `at_time` outside `time_span` is an error.

These reduce over **time**. The assertion reductions of §6.6.5 reduce over **space**, and their `integral` is normalized (`mean = integral` there, `mean = integral / (end − start)` here); the two are deliberately different.

**`line` and `scatter` under a sweep.** With `x` the independent variable or a model variable, a plot emits one series per declared series (after the `y`-array rewrite) **and** per run: the series loop is outermost, the runs innermost in run order (§6.7.3). Each series carries its run's swept values as data. How a viewer labels it is not specified: a label would have to pin float formatting, which differs between languages.

**`line` and `scatter` over a swept parameter.** When `x` names a swept parameter, the plot contributes one point per run: the swept value, and the value of the `y` variable at `time_span.end`. Under a sweep of several dimensions, each combination of the **other** dimensions' values gives one series (the combinations in run order, the declared series outermost), carrying those values as data. For a component with no states, the value at `time_span.end` is simply the evaluated value.

**`heatmap`.** A heatmap is defined over the sweep's grid, so it requires a `parameter_sweep` whose dimensions are exactly the two swept parameters its `x` and `y` name. A heatmap with no sweep, an axis that is not a swept parameter, or a sweep with a dimension neither axis names is refused: the plot has no data, and says why. (Pinning an extra sweep dimension, the way `pinned_coords` pins an extra spatial one, is a possible extension.) Each run's `value` fills the cell at its grid index.

**Field plots.** `field_slice` and `field_snapshot` read the field at the plot-level `at_time`, each cell interpolated in time as `at_time` is above. Their `x` (and, for a snapshot, `y`) name dimensions of the field; every other dimension of it MUST be pinned in `pinned_coords`. A dimension's **cell centers** are the `values` of the `coordinates` entry named after it (§2.1) when there is one, else the 1-based cell positions `1, 2, …, size`. A `pinned_coords` value is a **physical** coordinate on that axis — unlike an assertion's `coords`, which is an index-space position (§6.6.5 convention 1) — and is snapped to the **nearest cell center**, an exact tie going to the lower index. A coordinate outside the dimension's extent is an error, which refuses the plot. The extent reaches half a cell beyond each outer center — half the distance from that center to its neighbour — and a dimension of a single cell spans 0.5 either side of its center (so `0.5 … 1.5` when its center is the cell position `1`). Space is snapped while time is interpolated because a field plot shows the discrete solution: a slice through a field is a row of cells, and interpolating between cells would need a geometry the plot does not carry.

#### 6.7.5 The Output Grid

Every run of an analysis is reported on one **uniform grid of 101 times** over `time_span`, both ends included: `t_i = start + i · (end − start) / 100` for `i` in `0 … 99`, multiplying before dividing, and `t_100 = end`. The grid is obtained by evaluating the run at those times — not by reporting the steps an integrator took, which differ between integrators. Line plots over time have one point per grid time, and every reduction of §6.7.4 reads the grid; `integral` and `mean` converge as the grid is refined, so the number 101 sets plot resolution and little else. (An optional `saveat` property to change the grid is a possible extension.)

#### 6.7.6 Running an Analysis: Results and Failures

An analysis's result is a **value**: a runtime returns it from a library call, and a command-line tool writes it as JSON. Its shape is given in Appendix A; field names and their order are part of it, and how results are laid out on disk is not.

An analysis has no integration tolerances of its own. They resolve by the chain of §2.2.2: a tolerance the caller names, else the document's `solver.reltol` / `solver.abstol`, else the integrator's own defaults (a planner's, for an integrator that plans the run).

- **A failed run inside a sweep is a hole.** A run *fails* when its integration fails; one that cannot be built or planned is an error of the whole analysis (below), sweep or not. The other runs continue; every number the failed run would have supplied is `null` (never NaN), its status is `failed` with its error, and the analysis lists its position in `failures`, so a result that ran clean can be told from one with holes. Finding where a model breaks is often the point of a sweep.
- **A failed single run is an error** for the analysis: without a sweep there is nothing to salvage, and an empty plot would look like a flat one.
- **Errors of the whole analysis**: an override key that resolves to nothing (§6.6.2), any run — of a sweep or not — that cannot be built or planned before integrating (its problem fails to build, its planner refuses the configuration, or its run configuration is missing), and a failed single run. One analysis failing does not stop the others in a document.
- **Errors of one plot**: a plot whose variable does not resolve, a heatmap refused under §6.7.4, or a field plot whose `pinned_coords` is refused, has no data and carries an `error`; the analysis's other plots are unaffected.

#### 6.7.7 Worked Example: Heatmap Over a Sweep

A heatmap of the maximum O3 concentration over a 20 × 10 sweep of `j_NO2` and `k_NO_O3`, using the box-model ozone model:

```json
{
  "id": "o3_max_heatmap",
  "type": "heatmap",
  "x": { "variable": "j_NO2" },
  "y": { "variable": "k_NO_O3" },
  "value": { "variable": "O3", "reduce": "max" }
}
```

For each Cartesian combination of `(j_NO2, k_NO_O3)`, the runtime simulates once, takes the maximum O3 over the 101 samples of the output grid, and places that scalar at the cell of the run's grid index (Appendix A: `z[j][i]` is row `j` of `k_NO_O3`, column `i` of `j_NO2`).

#### 6.7.8 Worked Example: Field Plots for a 1-D Heat Equation

A 1-D field slice and (for a 2-D companion model) a 2-D field snapshot at `t = 0.1`:

```json
[
  {
    "id": "u_at_t_0_1",
    "type": "field_slice",
    "description": "u(x, t=0.1) along the spatial axis.",
    "x": { "variable": "x", "label": "x" },
    "y": { "variable": "u", "label": "u(x, 0.1)" },
    "at_time": 0.1
  },
  {
    "id": "u_xy_at_t_0_1",
    "type": "field_snapshot",
    "x": { "variable": "x" },
    "y": { "variable": "y" },
    "value": { "variable": "u" },
    "at_time": 0.1
  }
]
```

If the plotted field has more dimensions than the plot uses, the extras MUST be pinned (§6.7.4), e.g. `"pinned_coords": { "z": 0.0 }` — a physical coordinate, snapped to the nearest cell center along `z` (§6.7.4); with no `coordinates` entry for `z` its cell centers are `1 … size`, and `0.0` lies outside them.

---

## 7. Reaction Systems

Reaction systems provide a declarative representation of chemical or biological reaction networks. They are an alternative to writing raw ODEs — the ODE form is derived automatically from the reaction stoichiometry and rate laws.

This section maps to Catalyst.jl's `ReactionSystem` but is fully self-contained.

### 7.1 Schema

```json
{
  "reaction_systems": {
    "SuperFastReactions": {

      "reference": {
        "doi": "10.5194/acp-8-6365-2008",
        "citation": "Cameron-Smith et al., 2008"
      },

      "species": {
        "O3":  { "units": "mol/mol", "default": 1.0e-8,  "description": "Ozone" },
        "NO":  { "units": "mol/mol", "default": 1.0e-10, "description": "Nitric oxide" },
        "NO2": { "units": "mol/mol", "default": 1.0e-10, "description": "Nitrogen dioxide" },
        "HO2": { "units": "mol/mol", "default": 1.0e-12, "description": "Hydroperoxyl radical" },
        "OH":  { "units": "mol/mol", "default": 1.0e-12, "description": "Hydroxyl radical" },
        "CO":  { "units": "mol/mol", "default": 1.0e-7,  "description": "Carbon monoxide" },
        "CO2": { "units": "mol/mol", "default": 4.0e-4,  "description": "Carbon dioxide" },
        "CH4": { "units": "mol/mol", "default": 1.8e-6,  "description": "Methane" },
        "CH2O":{ "units": "mol/mol", "default": 1.0e-10, "description": "Formaldehyde" },
        "H2O2":{ "units": "mol/mol", "default": 1.0e-10, "description": "Hydrogen peroxide" }
      },

      "parameters": {
        "T":    { "units": "K",          "default": 298.15,  "description": "Temperature" },
        "M":    { "units": "molec/cm^3", "default": 2.46e19, "description": "Air number density" },
        "jNO2": { "units": "1/s",        "default": 0.005,   "description": "NO2 photolysis rate" },
        "jH2O2":{ "units": "1/s",        "default": 5.0e-6,  "description": "H2O2 photolysis rate" },
        "jCH2O":{ "units": "1/s",        "default": 2.0e-5,  "description": "CH2O photolysis rate" },
        "emission_rate_NO": { "units": "mol/mol/s", "default": 0.0, "description": "NO emission rate" }
      },

      "reactions": [
        {
          "id": "R1",
          "name": "NO_O3",
          "substrates": [
            { "species": "NO", "stoichiometry": 1 },
            { "species": "O3", "stoichiometry": 1 }
          ],
          "products": [
            { "species": "NO2", "stoichiometry": 1 }
          ],
          "rate": {
            "op": "*",
            "args": [
              1.8e-12,
              { "op": "exp", "args": [
                  { "op": "/", "args": [-1370, "T"] }
              ]},
              "M"
            ]
          },
          "reference": { "notes": "JPL 2015 recommendation. Rate includes M factor for mixing-ratio species." }
        },
        {
          "id": "R2",
          "name": "NO2_photolysis",
          "substrates": [
            { "species": "NO2", "stoichiometry": 1 }
          ],
          "products": [
            { "species": "NO", "stoichiometry": 1 },
            { "species": "O3", "stoichiometry": 1 }
          ],
          "rate": "jNO2",
          "reference": { "notes": "NO2 + hν → NO + O(³P); O(³P) + O2 + M → O3" }
        },
        {
          "id": "R3",
          "name": "CO_OH",
          "substrates": [
            { "species": "CO", "stoichiometry": 1 },
            { "species": "OH", "stoichiometry": 1 }
          ],
          "products": [
            { "species": "CO2", "stoichiometry": 1 },
            { "species": "HO2", "stoichiometry": 1 }
          ],
          "rate": {
            "op": "*",
            "args": [
              { "op": "+",
                "args": [
                  1.44e-13,
                  { "op": "/", "args": ["M", 3.43e11] }
                ]
              },
              "M"
            ]
          }
        },
        {
          "id": "R4",
          "name": "H2O2_photolysis",
          "substrates": [
            { "species": "H2O2", "stoichiometry": 1 }
          ],
          "products": [
            { "species": "OH", "stoichiometry": 2 }
          ],
          "rate": "jH2O2"
        },
        {
          "id": "R5",
          "name": "HO2_self",
          "substrates": [
            { "species": "HO2", "stoichiometry": 2 }
          ],
          "products": [
            { "species": "H2O2", "stoichiometry": 1 }
          ],
          "rate": {
            "op": "*",
            "args": [
              2.2e-13,
              { "op": "exp", "args": [
                  { "op": "/", "args": [600, "T"] }
              ]},
              "M"
            ]
          }
        },
        {
          "id": "R6",
          "name": "CH4_OH",
          "substrates": [
            { "species": "CH4", "stoichiometry": 1 },
            { "species": "OH", "stoichiometry": 1 }
          ],
          "products": [
            { "species": "CH2O", "stoichiometry": 1 },
            { "species": "HO2", "stoichiometry": 1 }
          ],
          "rate": {
            "op": "*",
            "args": [
              1.85e-12,
              { "op": "exp", "args": [
                  { "op": "/", "args": [-1690, "T"] }
              ]},
              "M"
            ]
          }
        },
        {
          "id": "R7",
          "name": "CH2O_photolysis",
          "substrates": [
            { "species": "CH2O", "stoichiometry": 1 }
          ],
          "products": [
            { "species": "CO", "stoichiometry": 1 },
            { "species": "HO2", "stoichiometry": 2 }
          ],
          "rate": "jCH2O"
        },
        {
          "id": "R8",
          "name": "emission_NO",
          "substrates": null,
          "products": [
            { "species": "NO", "stoichiometry": 1 }
          ],
          "rate": "emission_rate_NO",
          "reference": { "notes": "Source term from emissions data" }
        }
      ],

      "constraint_equations": [],

      "discrete_events": [],
      "continuous_events": []
    }
  }
}
```

### 7.2 Reaction System Fields

| Field | Required | Description |
|---|---|---|
| `reference` | | Academic citation |
| `species` | ✓ | Named reactive species with units, defaults, descriptions. Each species may set `constant: true` to declare a **reservoir species** whose concentration is held fixed (no ODE integration) while it still participates in reactions as a substrate or product (see §7.4). |
| `parameters` | ✓ | Named parameters (rate constants, temperature, photolysis rates, etc.) |
| `reactions` | ✓ | Array of reaction definitions |
| `constraint_equations` | | Additional algebraic or ODE constraints (in expression AST form) |
| `discrete_events` | | Discrete events (see Section 5.3) |
| `continuous_events` | | Continuous events (see Section 5.2) |
| `subsystems` | | Named child reaction systems (subsystems), keyed by unique identifier. Each subsystem can be defined inline or included by reference (see Section 4.7). Enables hierarchical composition — variables in subsystems are referenced via dot notation (see Section 4.6). |
| `tolerance` | | System-level default numerical tolerance for tests. Same semantics as Section 6.6.4. |
| `tests` | | Inline validation tests for this reaction system. Semantics, field shape, and tolerance resolution are identical to Section 6.6. Assertion `variable` names refer to species or derived quantities of this reaction system. |
| `analyses` | | Inline illustrative analyses. Semantics, field shape, and plot/sweep rules are identical to Section 6.7. |

### 7.3 Reaction Fields

| Field | Required | Description |
|---|---|---|
| `id` | ✓ | Unique reaction identifier (e.g., `"R1"`) |
| `name` | | Human-readable name |
| `substrates` | ✓ | Array of `{species, stoichiometry}` or `null` for source reactions (∅ → X) |
| `products` | ✓ | Array of `{species, stoichiometry}` or `null` for sink reactions (X → ∅) |
| `rate` | ✓ | Rate expression: a string (parameter ref), number, or expression AST. It MAY name **scoped references** into other systems (`"MeteorologicalSystem.solar_intensity"`) — see §4.9.3; resolving a rate's symbols against the local reaction system only is a checker defect, not a file defect. |
| `reference` | | Per-reaction citation or notes |

### 7.3a Stoichiometric Coefficients

`stoichiometry` is a **positive finite number**. Integer coefficients (the only form accepted in v0.1.x) remain valid; fractional coefficients are accepted in v0.2.x so reaction mechanisms whose product yields are non-integer (e.g. `CH3O2 + CH3O2 → 2.0 CH2O + 0.8 HO2`, `ISOP + O3 → 0.87 CH2O + 1.86 CH3O2 + 0.06 HO2 + 0.05 CO`) can be expressed directly rather than encoded as multiple shadow reactions. NaN and ±Infinity are rejected at parse time.

Integer fixtures and fractional fixtures share one on-disk representation: the JSON number. Implementations SHOULD emit integer-valued coefficients without a decimal point so existing integer-only files round-trip byte-identically.

### 7.4 ODE Generation from Reactions

A conforming implementation generates ODEs from the reaction list using standard mass action kinetics. For a reaction with rate `k`, substrates `{S_i}` with stoichiometries `{n_i}`, and products `{P_j}` with stoichiometries `{m_j}`:

**Rate law:**
```
v = k · ∏ᵢ Sᵢ^nᵢ
```

**ODE contribution** for species X:
```
dX/dt += (net_stoich_X) · v
```

where `net_stoich_X = (stoich as product) − (stoich as substrate)`.

**Exact form.** The expression tree these formulas lower to (operand order, how a loss of 1 or a coefficient of 2 is written, integer literals for integral coefficients, one n-ary sum per species) is fixed by Library Specification §4.6.2, so every binding lowers a reaction network to the same bytes.

**Unit convention:** The `rate` field in each reaction must be the **effective rate** for the species units used — i.e., mass action applied to the rate and species values must produce the correct ODE tendency in the declared species units. When species are in mixing ratios (e.g., `mol/mol`) but rate constants are in concentration units (e.g., `cm³/molec/s`), the rate expression must include the appropriate number density factor(s) `M` to convert. For a reaction of total substrate order `n`, the rate should include `M^(n−1)`.

**Reservoir species (`constant: true`).** A species declared with `constant: true` is a *reservoir*: it appears in rate laws as a concentration but no `dX/dt` equation is generated for it. Bindings that target Catalyst emit it as a parameter with `isconstantspecies=true` metadata; other bindings skip the ODE for that species while still evaluating mass-action contributions from it. Typical use: O₂, CH₄, H₂O in tropospheric chemistry where the species participates in many reactions but its concentration is effectively unchanged on the simulation timescale.

**Initial conditions.** A species' initial value is its scalar `species.default` (overridable per run via `test.initial_conditions` / `analysis.initial_state`). A reaction system has no `equations` field and hosts no `ic` equations of its own; a non-constant, coordinate-dependent, or loaded-field species IC — for example once the reaction system is spatially lifted onto a grid (§10.5) — is declared with a scoped-reference `ic` equation in a model, `ic(Sys.species) ~ <field>` (§11.4.1), not inside the reaction system.

---

## 8. Data Sources

A `data_sources` entry is a generic, runtime-agnostic description of an external
dataset, reduced to a single responsibility: **locate, read, decode, slice, and
filter** bytes on disk. The schema carries enough to locate files and map
timestamps to them — **not** just a pointer at a runtime handler. A source
performs **no** reprojection and **no** regridding: transferring its native
fields onto a consuming model's target grid (and the choice of method) is a
**model** concern, expressed as an ordinary coupling expression (§8.6).

**A data source is a registry entry, not a component.** This is the 1.0.0 change.
It exposes no variables of its own; it cannot be a coupling endpoint, a
subsystem, or a scoped-name path root. A model consumes one by declaring a
**parameter** whose `update` names the source and binds one of its file variables
(§5.4, §8.5):

```json
{
  "variables": {
    "T_air": {
      "type": "parameter",
      "units": "K",
      "shape": ["cells"],
      "update": {
        "kind": "data",
        "source": "GEOSFP",
        "from": { "file_variable": "T2M" }
      }
    }
  }
}
```

The parameter *is* the loaded field. What used to be a loader variable plus a
coupling edge that wired it into a model is now one declaration in the model that
uses it.

The shape is loosely modeled on a STAC catalog: it is usable for any gridded or point dataset (reanalysis, emissions inventories, static fields), not tied to any specific runtime or library.

Authentication, credential management, and per-variable temporal availability constraints are **out of scope** for the schema. Those are runtime concerns.

### 8.1 Data Source Fields

| Field | Required | Description |
|---|---|---|
| `kind` | ✓ | Structural kind: `"grid"` (gridded array source), `"points"` (scattered point/station source), or `"static"` (time-invariant source). Any grid geometry the source reads — coordinates, connectivity, metric arrays — arrives as ordinary parameters bound to its file variables and is consumed downstream by `faq` nodes; it needs no special descriptor. Scientific role (emissions, meteorology, elevation, …) is **not** schema-validated and belongs in `metadata.tags`. |
| `source` | ✓ | File discovery object (see §8.2). |
| `temporal` | | Temporal coverage and record layout (see §8.3). |
| `determinism` | | Reproducibility contract for binary formats — endian / float format / integer width. A binding that cannot honor the declared layout MUST reject the file at load rather than reinterpret bytes. |
| `reader_options` | | Format-specific **decode** options handed to the format reader (see §8.9). |
| `select` | | Per-axis selection of what the source delivers, default for every parameter drawing from it (see §8.9.2). |
| `record_filter` | | Which records of a `points` source survive (see §8.9.3). |
| `extent` | | Binds the delivered record count to a metaparameter (see §8.9.4). |
| `reference` | | Data source citation. |
| `metadata` | | Free-form metadata. The `tags` array is conventional for scientific role; `esio_format` names the reader (§8.1.1). |

#### Why the shared spec stays here

`select`, `record_filter`, and `extent` sit on the source rather than on each
consuming parameter because their guarantees are **source-wide** and cannot be
stated per-parameter:

- `record_filter` computes the surviving-record mask **once** for the source and
  applies it to every parameter drawing from it. That is what makes it impossible
  for two columns of one points table to fall out of alignment.
- `extent` binds **one** metaparameter from that single shared record count.

A per-parameter spelling of either would let two columns of the same table
disagree about which rows are real.

#### 8.1.1 `metadata.esio_format` — the reader format

`metadata` is free-form, with two conventional keys: `tags` (scientific role)
and `esio_format`, the name of the format reader that decodes the source's
files, as EarthSciIO's format registry spells it: `"netcdf"`, `"zarr"`,
`"ff10"`, `"csv"`, `"geotiff"`, `"parquet"`, … The set of names is the reader's,
not this format's, so the schema checks only that the value is a non-empty
string.

```json
"metadata": { "tags": ["meteorology"], "esio_format": "netcdf" }
```

The key is OPTIONAL in the document and changes nothing in it: load, validation,
`flatten` and the flattened system read it nowhere, and a source without it is
valid. It is what a runtime that reads the source needs. A binding's
document-driven provider construction (`providers_from_document`) takes the
source's reader from `esio_format` when it is a non-empty string, whatever
the location's extension says. Otherwise it infers the reader from the extension of
the source's `url_template`, by the table below, and from nothing else. When
neither gives a reader it MUST refuse, naming the source, to build a provider
for a source it was asked to build.

| Extension | Reader |
|---|---|
| `.nc` | `netcdf` |
| `.tif`, `.tiff` | `geotiff` |
| `.csv` | `csv` |

The extension is read from the `url_template` after mount-edge
`url_substitutions` and location resolution (§4.7), before per-read template
expansion (§8.2).

1. The template is cut at its first `?` or `#`, dropping a query string and a
   fragment.
2. The extension is the text after the last `.` of what remains. When that
   text contains a `/`, `{` or `}`, or there is no `.`, the template has no
   extension. So a placeholder may stand anywhere before the extension
   (`{var}.{date:%Y}.nc` is `netcdf`). An unresolved extension placeholder
   (`data.{ext}`) names no reader. If a mount edge binds `ext` to `nc`, the
   resulting `data.nc` names the `netcdf` reader.
3. The extension is compared ignoring ASCII case (`.NC` is `netcdf`). Only the
   last extension counts: `.csv.gz` and `.nc.zip` have the extensions `gz` and
   `zip`, which name no reader, since none of these readers decompresses.

`mirrors` and a caller's replacement location (`url_overrides`) are not read:
they are other copies of the same files. A query parameter is not read either,
so an image service that takes `format=tiff` declares `esio_format`. Every
binding that builds providers infers the same reader, so a document whose
sources all have an inferable extension needs no `esio_format`; any other
document declares it.

A source is asked to be built when the caller names it in `loaders`, or, when
the caller names no loaders, when a parameter of the document reads it (§8.5); a
source no parameter reads has nothing to provide and is passed over unless
named. The refusal is the build error `data_source_reader_unresolved`. Such a
source is never skipped: its consumers would then run on their `default`
(§6.3), which a consumer cannot tell from data, the reason §8.2.1 stops a read
that fails. A caller that means to leave a source unread names the sources it
does read in `loaders`; the consumers of the others are then parameters nothing
bound (§9.6.6 `data_source_unbound`).

### 8.2 `source` — file discovery

```
source:
  url_template: string    # required
  mirrors: [string]       # optional, ordered fallback list
```

`url_template` is a Jinja-style template with substitutions that runtimes resolve at load time. The following substitutions are supported:

| Substitution | Meaning |
|---|---|
| `{date:<strftime>}` | Date/time formatted with a strftime pattern. Example: `{date:%Y%m%d}` → `20240501`, `{date:%Y-%m-%dT%H%M}` → `2024-05-01T0000`. |
| `{var}` | Variable name (for datasets that split variables across files). |
| `{sector}` | User-defined sector key (for emissions inventories). |
| `{species}` | User-defined species key. |

Custom substitutions are allowed. Runtimes **must** accept and pass through unrecognized substitutions rather than rejecting them, so that domain-specific keys (e.g. `{grid_res}`, `{ensemble_member}`) can be added without schema changes.

A document that **mounts** this one may bind a custom substitution at load, through the mount edge's `url_substitutions` (§4.7 "Binding a data source's location at the mount"). That is the format's only load-time expansion of a `url_template`; every other substitution is expanded by the runtime when the source is read. A mounted document's `data_sources` merge into the mounting document at either mount form, located relative to the file that declared them (§4.7 "A mounted document's data sources", §8.2.1).

`mirrors` is an optional ordered list of fallback templates following the same grammar. If present, runtimes try `url_template` first, then each mirror in order.

#### 8.2.1 Location resolution — the portable form

A `url_template` need not be an absolute URL. It is resolved to one at **load time**, before schema validation and before any other processing — the same resolution-timing rule §4.7 fixes for a `ref` — and the same rule applies to `url_template` and to every entry of `mirrors`. This is **REQUIRED** of every binding: it is what makes a document that names its own inputs portable between checkouts, so a binding that does not resolve is non-conforming rather than reduced in capability.

Let *D* be the directory of the file the entry was read from — for a `data_sources` block hoisted out of a referenced component file (§4.7), the directory of **that** file, not the importer's. For a document loaded from a string or an in-memory value rather than a path, *D* is the process working directory, exactly as it is for a relative `ref` in the same situation.

| Form | Test, applied to the template text | Resolution |
|---|---|---|
| URL | matches `^[A-Za-z][A-Za-z0-9+.-]*://` | used unchanged |
| Substitution-led | first character is `{` | used unchanged — the author's substitution supplies the location |
| Absolute path | begins with `/` | dot segments removed, then prefixed with `file://` |
| Relative path | anything else | joined onto *D*, dot segments removed, then prefixed with `file://` |

Dot-segment removal is **lexical** (RFC 3986 §5.2.4: `.` dropped, `..` removes the preceding segment, a `..` at the root dropped), never a filesystem `realpath`: a template carrying a `{date:…}` substitution names a file that need not exist at load time, and resolving symlinks here would make the resolved URL depend on the filesystem rather than on the document. `{…}` substitutions are carried through the join unexpanded and are expanded later, when the source is read.

Resolution is **idempotent**: its output is scheme-led, so a second pass leaves it unchanged. That is what keeps `parse → emit → parse` stable, and it means every spelling that was already an absolute URL — including `file:///absolute/path` — is unaffected.

The resolved form is what the document carries after load, so it is what `emit` writes. The authored relative form stays in the source file.

**Environment variables are NOT expanded**, and a template that needs one is **refused**. §4.7 permits `${VAR}` in a `ref` as an optional capability; §8.2 does not permit it at all. A `url_template` or `mirrors` entry whose text contains a `${` sequence is a load-time error, `data_source_url_unresolved`, whose message MUST name the offending data source and template. The reasons are that a document reading `${…}` from the ambient environment does not say what it reads and so is not reproducible; that the expanded value is spliced into a URL which is then fetched, where a `://`, `@`, `?`, `#` or `..` arriving from an environment variable redirects the fetch without changing a byte of the document; and that an optional expansion capability would make the same document resolve under one binding and not another, which is the non-portability this section exists to remove. A deployment-chosen data location is expressed by a symlink at the relative location, or by the binding's ingest-time URL override, both of which keep the choice visible.

The same diagnostic, `data_source_url_unresolved`, is raised when a resolved filesystem path contains a `?` or a `#`, which would silently change the meaning of the URL the path is spliced into. Percent-encoding of the path is otherwise not performed.

A source whose location cannot be resolved by the rules above MUST fail at load with this diagnostic. A resolved location whose file is absent or unreadable when the source is read is a read failure, reported by the ingest layer, not this diagnostic. Either failure MUST stop the read: it MUST NOT be skipped, and it MUST NOT deliver an empty read or a consuming parameter's `default`, which a consumer cannot distinguish from real data.

### 8.3 `temporal` — coverage and records

```
temporal:
  start: ISO8601 datetime      # first timestamp available
  end:   ISO8601 datetime      # last timestamp available
  file_period: ISO8601 duration   # how much time one file covers, e.g. "P1D", "P1M", "PT3H"
  frequency:   ISO8601 duration   # spacing between samples within a file
  records_per_file: integer | "auto"
  time_variable: string        # name of the time coord inside the file
  records_per_sample: 1 | 2    # DEPRECATED, removed at esm 3.0.0 (§8.5.1)
```

Both **static declaration** (`records_per_file` + `frequency`) and **runtime discovery** (`time_variable`) are allowed. If both are present, the static declaration wins and `time_variable` acts as a fallback. `records_per_file: "auto"` explicitly defers to runtime discovery.

`records_per_sample` is **deprecated** and is removed at esm 3.0.0. How many
records a parameter drawing from the source receives at each query time is
said by the parameter's record shape: two when its first axis is a record axis,
one otherwise (§8.5.1). The field no longer decides anything. It is still
parsed, with the warning `deprecated_records_per_sample`, as the source-wide
default of the parameter's own (also deprecated) `from.records_per_sample`, and
a value other than the count received by every parameter of the source that
writes no value of its own is `records_per_sample_invalid` (§8.5.1). This is a
breaking change, made with the esm 2.0.0 break: a source written with `2` whose
parameters are shaped over a plain size-2 first axis is now invalid. It is a
different count from `records_per_file`, which counts the records stored in one
file.

### 8.4 (Reserved)

The former native-grid descriptor was removed in v0.8.0: grid geometry a source reads (coordinates, connectivity, metric arrays) arrives as ordinary parameters (§8.5), consumed downstream by `faq` nodes. The subsection number is retained so §8.5–§8.8 references stay stable.

### 8.5 Binding a parameter to a source

A parameter draws from a source through the `from` value form of a `data`
update. This replaces the loader's `variables` map: the binding lives on the
consumer, and the units are declared once — on the parameter — instead of twice.

```
<param_name>:
  type: parameter
  units: string                    # required; units as seen by the model
  shape: [index_set, ...]          # required for a data update (§5.4)
  update:
    kind: data
    source: string                 # required; a data_sources key
    from:
      file_variable: string        # required; name in the source file
      unit_conversion: number | Expression   # optional
      codes: DataSourceCodes       # optional; text column -> numbers (§8.9.1)
      select: DataSourceSelect     # optional; overrides the source default (§8.9.2)
      records_per_sample: 1 | 2    # DEPRECATED, removed at esm 3.0.0; checked against the shape (§8.5.1)
      description: string
      reference: Reference
```

`file_variable` lets the parameter name differ from the on-disk name.
`unit_conversion` is either a plain multiplicative factor or a full `Expression`
AST (§4); the runtime applies it when producing values in the parameter's
declared `units`.

Two parameters of one source MAY name the **same** `file_variable` under
different `select`s — that is how a full-grid field and a prefix of it are both
declared, rather than one of them being sliced by the caller after the fact.

`update.source` MUST resolve to a `data_sources` key (`data_source_undefined`
otherwise).

#### 8.5.1 Record axes — one record, or the two that bracket the time

A time-varying source holds records at discrete times. A data-fed parameter
receives, at a query time $t$, either one of them or two, and its **record
shape** says which:

| The record shape's first entry | The parameter receives |
|---|---|
| a **record axis** | the record at or before $t$ and the record after it, in that order, stacked along that first axis. The rest of the record shape is the file variable's shape without its record axis. |
| anything else, or the record shape is empty | the record at or before $t$: the latest record whose time is $\le t$. The record shape is the file variable's shape without its record axis. |

A **record axis** is an `interval` index set that carries `"records": true`.
Its `size` MUST be 2 (after metaparameter folding, §9.7.6). The flag is legal
only on an `interval` (the schema refuses it on any other kind), and
`"records": false` is the same as leaving it out: the two are one declaration
everywhere, so they compare equal at every index-set merge (§4.7, §9.7.5) and
never conflict, and no rule reads them differently; `emit` keeps the spelling
it was given. `"records": true` is a different declaration from either, so a
mount that brings `rec` with the flag into a document that declares `rec`
without it (or the reverse) is `subsystem_index_set_conflict`. The number of
records is therefore said once, by the shape, and nowhere else.

```json
{
  "index_sets": { "rec": { "kind": "interval", "size": 2, "records": true },
                  "cells": { "kind": "interval", "size": 100 } },
  "variables": {
    "F_PBLH": { "type": "parameter", "units": "m", "shape": ["rec", "cells"],
                "update": { "kind": "data", "source": "GEOSFP_A1",
                            "from": { "file_variable": "PBLH" } } }
  }
}
```

(`index_sets` is document-scoped and `variables` sits in a model; they are shown
together for brevity.) `F_PBLH[1, c]` is the record at or before $t$ and
`F_PBLH[2, c]` the next one. An `interval` of size 2 without the flag is an
ordinary axis, and a parameter shaped over it first receives one record.

The source does not interpolate. With two records the model blends them itself,
in an ordinary expression, with a weight it computes from `t` and the record
spacing (for example $w = \mathrm{frac}((t - t_0)/\Delta t)$ and
$(1 - w)\,F[1, \ldots] + w\,F[2, \ldots]$). That keeps the blend in the model,
where it is visible, differentiable and the same in every binding, and keeps the
source pure I/O. The value of a two-record parameter changes when the source
advances a record, exactly as a one-record parameter's does: the pair is
refreshed together, so a model that blends reads a value continuous in $t$ while
its inputs stay piecewise constant.

Apart from deciding how many records a data-fed parameter receives, a record
axis is an ordinary `interval` of size 2: it is indexed, ranged over by `faq`,
discretized, merged at a mount and carried by `flatten` exactly like any other,
and it may appear in the shape of any variable. The flag survives
`parse → emit` and `flatten`.

**The record shape.** The record shape is the parameter's declared `shape`
when it declares one, an empty `shape` (a scalar buffer) included.
A parameter that declares no `shape` and is the `from` of a
`variable_map` entry with `transform: "param_to_var"` takes, in the flattened
system, the shape of the parameter it replaces (esm-libraries-spec §4.7.3), and
its record shape is that target's declared `shape`. When it is the `from` of
several such entries, **every** target's declared `shape` is a record shape of
the parameter (flattening further requires them to be the same shape,
esm-libraries-spec §4.7.3). A parameter that declares no `shape` and is the
`from` of no such entry has an empty record shape and receives one record. This
is how a data component declares a field once, with no shape, and a consumer
gives it the record axis and the grid:

```json
"coupling": [
  { "type": "variable_map", "from": "GEOSFP.PBLH", "to": "Transport3D.F_PBLH", "transform": "param_to_var" }
]
```

with `GEOSFP.PBLH` declared with no `shape` (an explicit `"shape": []` would
declare a scalar, whose record shape is empty) and
`"from": {"file_variable": "PBLH"}`, and `Transport3D.F_PBLH` declared
`"shape": ["gf_t", "gf_lat", "gf_lon"]` with
`"gf_t": {"kind": "interval", "size": 2, "records": true}`. Every other
parameter of the source keeps receiving one record; nothing about the source
changes.

**Validation.** A document is invalid when:

1. an index set carries `"records": true` and its `size` is not 2:
   `record_axis_invalid`, at `/index_sets/<name>`;
2. a record shape of a data-fed parameter names a record axis anywhere but in
   its first entry, or the parameter has several record shapes and some begin
   with a record axis while others do not: `record_axis_misplaced`;
3. a record shape of a data-fed parameter begins with a record axis and the
   parameter's source declares no `temporal` block, or a `temporal` block with
   no `start` (a source without a temporal start is time-invariant: it has a
   single record and no successor, so there is no pair to deliver):
   `record_axis_time_invariant_source`.

Rules 2 and 3 apply to every `data` rule of a data-fed parameter at any depth:
a model variable (a top-level model's or a subsystem's, at
`/models/<M>[/subsystems/<S>…]/variables/<v>`) and a reaction-system parameter
alike (`/reaction_systems/<R>[/subsystems/<S>…]/parameters/<p>`), which is
data-fed exactly as a model parameter is and receives the same checks. Their
pointer is the rule's: the parameter's `/update` when `update` is a single
rule, and `/update/<i>` (the rule's 0-based position) when it is an array of
rules. A record axis in the
shape of a variable that is not a data-fed parameter, at any position, is not
an error.
When rule 2 holds for a parameter, rule 3 and the `records_per_sample`
agreement below are not checked for it (its count is not defined); otherwise
rule 3 and that agreement are independent, and a rule that breaks both reports
both.

**When rules 2 and 3 are checked.** Structural validation checks them against
every record shape it can see in the loaded document: the parameter's own
`shape`, and the declared `shape` of each `param_to_var` target named by an
inline `variable_map` whose declaration resolves in the loaded document (a
target inside a subsystem mounted by `ref` resolves once the ref is mounted,
§4.7). A binding that validates before mounting refs MUST treat what a
not-yet-mounted `{ref}` could still change as not decidable, never as an error
and never as empty: a `param_to_var` target it cannot yet reach, and a record
shape whose first entry names an index set the document does not declare while
any `{ref}` remains unmounted (the mounted file's `index_sets` merge into the
document's, §4.7, and may declare it a record axis). It skips those and judges
everything it can decide: when some of a parameter's targets are reachable and
others are not, the reachable ones are judged (a misplaced record axis among
them, a disagreement between them, and the count they give against a written
value), and the rest are left to later. A record shape validation could not
decide is checked by `flatten`, after `coupling_import` expansion (§10.10),
against the `param_to_var` edges of the expanded coupling sequence, and refused
there with the same code and pointer. This is the same split as for a
mis-bound import (§10.10.3): a bad edge is caught by validating it where it
first exists.

**`records_per_sample` (deprecated; a breaking change).** Before the record
axis, the count was written separately, as `from.records_per_sample` on the
rule or `temporal.records_per_sample` on the source (§8.3), each `1` or `2`,
and it was obeyed: a `2` over any first axis of exactly two members delivered
the pair. Both fields are now **deprecated** and are **removed at esm 3.0.0**,
and they are **no longer obeyed**. This is a breaking change, made together
with the esm 2.0.0 break, and there is no compatibility reading of an older
document: the record shape alone decides the count. Until removal a document
that carries either field is still parsed, with one warning per document,
`deprecated_records_per_sample`, naming every place it is written (each
pointer above, `/data_sources/<S>/temporal/records_per_sample` for a source),
and a written value is a CHECK: a parameter's written value (its own
`from.records_per_sample`, else its source's `temporal.records_per_sample`)
MUST equal the number of records its record shape gives it. `2` therefore
requires a record shape that begins with a record axis, and `1` forbids one. A
document is invalid, `records_per_sample_invalid`, at the rule's pointer, when:

1. a rule whose `kind` is not `data` carries `from.records_per_sample` (only a
   `data` rule names a source to read records from). This is a finding of
   structural validation only: `flatten` never reports it, and flattens such a
   document as it would without the field; or
2. a data-fed parameter's written value disagrees with its record shape. This
   is checked at the same two points as rules 2 and 3 above, and for every
   data-fed parameter they cover, a reaction system's included; a parameter
   whose written value is `2` and which declares no `shape` and is the `from`
   of no `param_to_var` entry is refused by validation only when the
   document's `coupling` holds no `coupling_import` entry (one could still
   bring a target), and otherwise by `flatten`.

So a document written before the record axis, with `records_per_sample: 2` and
a plain size-2 first axis, which used to deliver the pair, is now refused with
`records_per_sample_invalid`. It migrates by adding `"records": true` to that
axis and deleting the `records_per_sample` fields (which, kept, are only
checked, until their removal at esm 3.0.0). `temporal.records_per_sample: 2` applies
to every parameter of the source that writes no value of its own, so it is
only ever agreeable when every such parameter is shaped over a record axis
first; that is why the flag sits on the consumer's shape instead.

`flatten` carries `from.records_per_sample` as written on the flattened
parameter's `update`, and every binding's `loader_fields` entry reports the
number of records the parameter receives (esm-libraries-spec §4.7.5,
`tests/conformance/records_per_sample/`).

A binding's document-driven provider construction (`providers_from_document`,
§8.1.1) reads the record shape from the document it is given, without
expanding `coupling_import` entries or mounting refs it was not given mounted.
When a parameter's record shape depends on a `param_to_var` target that
document does not show (the parameter declares no `shape` and either no inline
entry maps it while a `coupling_import` could, or every target it maps to is
unreachable), the count is unknown there: a written deprecated
`records_per_sample` then stands in (`flatten` checks it against the shape),
and with none written the provider MUST refuse the parameter, naming it,
rather than assume one record.

### 8.6 Regridding — a coupling expression

A data source is pure I/O and performs no regridding. There is no `regridding`
block on the source and no `Model.regrid` map: transferring a loaded field onto a
consuming variable's grid is expressed like any other coupling, as an ordinary
expression in the coupling relationship between the two variables (§10). Because
the numeric core of every standard regridder is a Functional Aggregate Query —
the overlap-area `sum_product` apply, the normalization group-by, and the
temporal-interpolation blend are all `faq` nodes (RFC
semiring-faq-unified-ir §A.8) — a regridding coupling is just a `faq`
expression over the source field and the (FAQ-constructed or loaded) overlap
weights. The kernels map cleanly:

- **conservative** (area-weighted, mass-conserving): the per-pair overlap area
  `A_ij = area(src_i ∩ tgt_j)`, then a `sum_product` apply normalized by a
  group-by row-sum. `A_ij` is a standard-library overlap-area definition applied
  in a dense `faq` over candidate pairs (§8.6.1).
- **B-spline / bilinear** (interpolating): a `sum_product` over an interpolation
  stencil whose weights are an ordinary FAQ of the source coordinates.
- **cell-averaging** (scattered points → cells): a bin-key spatial join
  followed by a `sum_product` mean, with a `missing_value` fill expressed as an
  `ifelse` over the per-cell contributor count.

None of this needs schema support beyond `faq` and operator definitions: a
regridding rule is a normal
coupling expression, authored inline or referenced as an ESD subsystem. The
carrier is the `variable_map` entry's `transform` field, which admits a full
Expression alongside the legacy named transforms (§10.4 defines the evaluation
contract; §10.5 shows the spelling — typically an `apply_operator`
invocation of an imported overlap-weight library, expanded at load per §9.6.4).

#### 8.6.1 Evaluating the overlap weights: the overlap-area definitions

A conservative regrid has two phases. The **broad phase** finds which
`(src_i, tgt_j)` pairs can overlap — a bin spatial join (`floor(coord/dx)` →
integer bin key (`pair_key`, §4.2) → `distinct` → `join.on` shared bin) that
produces a sparse `candidate_pairs` index set. This phase is required in
production: it keeps the regrid `O(#overlaps)` rather than `O(N_src·N_tgt)`. It
is **build-time value invention** (§4.3.1), run once when the regridder is
constructed.

The **narrow phase** computes the overlap area of each candidate pair with a
standard-library definition. `lib/geometry.esm` is an operator-library file (§9.7.1)
whose match-less definitions
`overlap_area_planar(ring_a, cell_a, nv_a, ring_b, cell_b, nv_b)` and
`overlap_area_spherical(ring_a, cell_a, nv_a, ring_b, cell_b, nv_b)` return the
overlap area of two convex cells with straight edges in the coordinate plane
(squared coordinate units) and with great-circle edges on the unit sphere
(steradians). Each operand is cell `cell` of a ring stack (`[cells, nv, 2]`
lon-lat or x-y on the plane, `[cells, nv, 3]` unit vectors on the sphere, built
once per cell with the library's `lonlat_to_unit(ring, cell, vert, comp)`, which
takes lon-lat in degrees), and the vertex-slot count `nv` is an integer used as a
`faq` `ranges` bound (§9.6.1). A definition call therefore sits directly in the
dense narrow-phase `faq` over candidate pairs:

```
A_ij[i, j] = overlap_area_spherical(src_ring, i, NV_SRC, tgt_ring, j, NV_TGT)     // over candidate_pairs
```

carrying no ragged intermediate. The whole regrid — build-time candidate set,
dense narrow-phase `A_ij`, group-by row-sum `A_j`, and the `sum_product` apply
`F_tgt[j] = Σ_i (A_ij / A_j)·F_src[i]` — is evaluable end to end, with only
the candidate-set construction living in the build-time value-invention layer.
Under the spherical definition every edge, including a lon-lat edge running along
a parallel (a small circle), is a great-circle arc.

**Rings.** Rings close implicitly (edge `n → 1`), may run either way round, and
may carry exactly repeated vertices: an explicit closing duplicate, or the
rectangular-storage padding a mixed-valence mesh needs (an MPAS pentagon stored
in a hexagon-shaped `[cells, NVERT, 2]` stack repeats its last vertex to fill the
fixed `NVERT` slots). A repeated vertex makes a zero-length edge, which
contributes exactly zero and bounds nothing, so a padded ring gives the bits of
its unpadded form. The definitions take convex cells; non-convex input is outside
their contract and is not rejected, and a ring of no extent (every vertex on one
line or point) gives `0`.

**Definition (informative).** By Green's theorem the overlap is the sum over
every edge of each polygon of its boundary contribution restricted to the part
inside the other polygon, which for convex cells is one chord-parameter
interval:

```jsonc
// in(v, f) = 1 if vertex v is on the inner side of edge f of the other polygon, else 0
// e crosses f when e's ends are on different sides of f and f's ends on different sides of e,
//   at the chord parameter t(e, f) = g0 / (g0 - g1), g0 and g1 the sides of e's start and end
// planar:    A = Σ_e s · ½ · (min_f in(end of e, f) + Σ_f ± t(e, f)) · ((P_e − O) × (Q_e − O))
// spherical: A = Σ_e s · (min_f in(end of e, f) · F_e(1) + Σ_f ± F_e(t(e, f))), F_e(t) the
//            signed Van Oosterom–Strackee area of the spherical triangle (O, P_e, X_e(t))
// ± is + where e leaves the other polygon through f, − where it enters, and 0 where they do not cross
// s = the edge's polygon's orientation sign, O = the first vertex of ring_a
```

Every `in` is decided with the vertices of polygon B moved by one common
displacement, `1e-13` of the largest vertex on the plane and `1e-13` on the unit
sphere, and every `t` with the vertices as given. No test is then a tie, and since
all the tests are about one pair of polygons they agree with one another. The
value is the overlap area of the cells as given, and its derivative with respect to
any vertex is that of the area, also where a vertex of one cell lies on an edge or a
vertex of the other. Where the area itself has a kink (edges of the two cells
collinear over a length) the derivative is the one-sided one for polygon B moved in
the displacement's direction. An edge shared by both cells counts once when the two
run the same way and not at all when they run opposite ways, so for cells of one
grid identical cells come out exact and touching cells `0`, to rounding.

### 8.7 Out of scope

- **Authentication / credentials.** Env vars, API keys, S3 credentials, CDS API tokens — all runtime-side. The schema stores **no** credential information.
- **Per-variable temporal availability windows** (e.g. "CEDS covers 1750–2023 for NOx but 1850–2023 for CH4"). Runtime validation concern.
- **Reprojection and regridding.** A source describes its native grid only; transforming onto a target grid is a model concern (§8.6).

### 8.8 Worked examples

#### GEOSFP reanalysis (gridded meteorology, 3-hourly, one file per timestep)

```json
{
  "GEOSFP_A1": {
    "kind": "grid",
    "source": {
      "url_template": "https://portal.nccs.nasa.gov/datashare/gmao/geos-fp/das/Y{date:%Y}/M{date:%m}/D{date:%d}/GEOS.fp.asm.tavg1_2d_slv_Nx.{date:%Y%m%d_%H%M}.V01.nc4"
    },
    "temporal": {
      "start": "2014-01-01T00:00:00Z",
      "end":   "2099-12-31T23:59:59Z",
      "file_period": "PT1H",
      "frequency":   "PT1H",
      "records_per_file": 1
    },
    "reference": {
      "citation": "Global Modeling and Assimilation Office (GMAO), NASA GSFC",
      "url": "https://gmao.gsfc.nasa.gov/GEOS_systems/",
      "doi": "10.5067/8D5L8QSF2Y6L"
    },
    "metadata": { "tags": ["meteorology", "reanalysis", "hourly"] }
  }
}
```

The source says only where the bytes are. The model that wants them declares
parameters bound to its file variables, each refreshing when GEOSFP advances a
record:

```json
{
  "variables": {
    "u":    { "type": "parameter", "units": "m/s", "shape": ["cells"],
              "update": { "kind": "data", "source": "GEOSFP_A1",
                          "from": { "file_variable": "U10M" } },
              "description": "10-m eastward wind" },
    "v":    { "type": "parameter", "units": "m/s", "shape": ["cells"],
              "update": { "kind": "data", "source": "GEOSFP_A1",
                          "from": { "file_variable": "V10M" } },
              "description": "10-m northward wind" },
    "T":    { "type": "parameter", "units": "K", "shape": ["cells"],
              "update": { "kind": "data", "source": "GEOSFP_A1",
                          "from": { "file_variable": "T2M" } },
              "description": "2-m temperature" },
    "PBLH": { "type": "parameter", "units": "m", "shape": ["cells"],
              "update": { "kind": "data", "source": "GEOSFP_A1",
                          "from": { "file_variable": "PBLH" } },
              "description": "PBL height" }
  }
}
```

The remaining examples show sources only; each is consumed the same way.

#### CEDS emissions (per-species monthly files, multi-decade)

```json
{
  "CEDS_anthro": {
    "kind": "grid",
    "source": {
      "url_template": "https://data.pnnl.gov/ceds/v2021/{species}-em-anthro_input4MIPs_emissions_CMIP_CEDS-2021-04-21-supplemental-data_gn_{date:%Y}01-{date:%Y}12.nc",
      "mirrors": [
        "s3://ceds-mirror/v2021/{species}-em-anthro_{date:%Y}.nc"
      ]
    },
    "temporal": {
      "start": "1750-01-01T00:00:00Z",
      "end":   "2023-12-31T00:00:00Z",
      "file_period": "P1Y",
      "frequency":   "P1M",
      "records_per_file": 12,
      "time_variable": "time"
    },
    "reference": {
      "citation": "Hoesly et al. (2018), CEDS historical emissions",
      "doi": "10.5194/gmd-11-369-2018"
    },
    "metadata": { "tags": ["emissions", "anthropogenic", "monthly"] }
  }
}
```

#### ERA5 pressure-level reanalysis (multi-variable monthly files)

```json
{
  "ERA5_PL": {
    "kind": "grid",
    "source": {
      "url_template": "cds://reanalysis-era5-pressure-levels/{date:%Y%m}.nc"
    },
    "temporal": {
      "start": "1979-01-01T00:00:00Z",
      "end":   "2099-12-31T23:59:59Z",
      "file_period": "P1M",
      "frequency":   "PT1H",
      "records_per_file": "auto",
      "time_variable": "time"
    },
    "reference": {
      "citation": "Hersbach et al. (2020), ERA5",
      "doi": "10.1002/qj.3803"
    },
    "metadata": { "tags": ["meteorology", "reanalysis", "pressure-levels"] }
  }
}
```

*Note: the CDS API requires credentials. Those are runtime-side and intentionally absent from the schema.*

#### USGS 3DEP elevation (static, single file)

```json
{
  "USGS_3DEP": {
    "kind": "static",
    "source": {
      "url_template": "s3://prd-tnm/StagedProducts/Elevation/1/TIFF/USGS_Seamless_DEM_1.tif"
    },
    "reference": {
      "citation": "USGS 3D Elevation Program (3DEP)",
      "url": "https://www.usgs.gov/3d-elevation-program"
    },
    "metadata": { "tags": ["elevation", "static", "topography"] }
  }
}
```

### 8.9 Ingest: `reader_options`, `select`, `codes`, `record_filter`, `extent`

A source is pure I/O, but "pure I/O" still has to be **complete**: if the
document cannot say how its bytes decode, which rows are real, and how many
there are, then a caller supplies that imperatively and the document is not
self-sufficient — a general-purpose runner cannot run the model, only a runner
that knows this model can. The five fields below close that gap. All of them
describe the source; none of them is model math.

The **order** is fixed, because two of them can move rows:

```
   bytes ──[reader_options]──▶ native columns ──[codes]──▶ numbers
        ──[record_filter]──▶ surviving records ──[select]──▶ delivered array
                                     │
                                     └────────────────────▶ extent → metaparameter
```

#### 8.9.1 `reader_options` and `codes` — decoding

`reader_options` is a free-form object handed to the **format reader** verbatim
(EarthSciIO calls the same thing `reader_kwargs`): the zip `member_glob` and
`skip_header_row` of an FF10 point inventory, a GeoTIFF band naming. It says how
bytes become an array and nothing about what the array means. A key the bound
reader does not recognise **MUST** be an error, not an ignored key — a
mis-spelled option that silently decodes something else is discovered much later,
as wrong numbers. The error is raised when the source is bound to its reader (the
reader's own diagnostic; EarthSciIO's registry error), not by validation: which
keys a reader recognises is the reader's, not the document's.

`codes` maps a **text** column to numbers on one variable:

```
codes:
  map: {VOC: 1, NOX: 36, SO2: 41, ...}   # required
  case_insensitive: bool                  # default false; whitespace always trimmed
  unmapped: "drop" | "error" | number     # default "error"
```

A model forcing must be numeric, so without `codes` a text column is a hard
error at the ingest boundary rather than a silent drop. `unmapped: "drop"`
removes the whole **record** — from every parameter drawing on the source — which is why
it composes with `record_filter` rather than being a per-column concern.

#### 8.9.2 `select` — what the source delivers

```
select:
  axes: [ "all"
        | {fixed: i}                       # take index i, DROP the axis
        | {range: {start?, stop, step?}}   # half-open [start, stop) by step
        | {gated_by: "<derived index set>"} ]
```

One entry per **native** array dimension, in native dims order. Declared on the
source (the default for every parameter drawing from it) or on a single parameter's `from`
binding (overriding it).

- `range` bounds may be integers **or** the name of a `metaparameters` entry,
  resolving to its default — so a prefix is declared in the model's own terms
  (`W[0:N_SRC]`), not as a literal that can drift from the index set sized by the
  same metaparameter.
- `gated_by` defers the whole fetch until value-invention has materialised that
  derived set, then delivers only its members in canonical order
  (CONFORMANCE_SPEC §5.5, Hook 2). It is the same per-axis vocabulary the
  projection-pushdown record uses, which is the point: one spelling, whether the
  author wrote the gate or the pushdown rewrite generated it.

The selection is over the axis the source **delivers**, so it follows
`record_filter`: `range 0..200` on a filtered table is the first 200 *surviving*
records. On a time-varying source (a `temporal` block with a `start`) the
entries cover the file variable's native dimensions other than its time
dimension, in native order; when the parameter receives two records (its
record shape begins with a record axis, §8.5.1) the leading record axis it
receives is not selected.
Whether a binding pushes the selection down to the reader (fetching only
what it keeps) or applies it after the read is an optimization — the two **MUST**
agree exactly.

#### 8.9.3 `record_filter` — which records are real

```
record_filter:
  require_finite: [<file_variable names>]
```

A record is dropped when any `require_finite` variable is non-finite at it, or
when a `codes` map with `unmapped: "drop"` does not recognise its value. The
surviving mask is computed **once for the source** and applied to every parameter
drawing from it, so its columns cannot fall out of alignment — the reason this is a source-level
field and not a per-variable one. A point with no coordinate cannot be placed and
a row with no annual total cannot be weighted; saying so here is a statement
about the source, where a NaN travelling into the model to surface as an empty
result later is not.

#### 8.9.4 `extent` — a source that discovers its own size

```
extent:
  metaparameter: "N_REC"
```

For a source whose size is not knowable until it is read. A binding samples such
a source **before** it closes metaparameters (§9.7.6 site 4), so an index set
declared `size: "N_REC"` is sized by the data itself. Declare the metaparameter
with a `default` (conventionally 0) so the document still validates and loads
standalone. Every parameter drawing from the source must agree on the count; that agreement
is also the alignment check, and disagreement is an error naming both variables.

**Where the discovered count binds.** The sampled length enters as a §9.7.6
site-4 loader-API binding, and that site reaches **any document in the assembly
that declares the name** — this document, or one it mounts at either §4.7 mount
form. So the metaparameter and the index set it sizes MAY live in the mounted
leaf that owns the axis while the `data_sources` entry lives in the assembly
that owns the data, which is the ordinary shape when one shared component is
mounted against many per-case inputs. The mounting document does **not** have to
restate the leaf's declaration, and a leaf mounted at either form is sized from
the data identically (§4.7 "Two mount forms, one mechanism").

**The name must be declared by someone, and that is checked statically.** An
`extent` whose `metaparameter` no document in the assembly declares is
`operator_import_unknown_name` (§9.6.6) **at load**, not when the source is
finally read. The condition is decidable from the documents alone, and deferring
it to the sample reported a typo as a loader-API failure at build time on a
document that had validated clean.

*When the check is evaluated (normative).* Against the metaparameter names **collected from the AUTHORED tree** — the document as written, and the documents it mounts as written. That is a requirement on what the check SEES, not on where in a binding's code it is called, and the distinction is load-bearing: a binding (or a caller) that splices a document's §4.7 mounts in BEFORE handing it to the function that runs this check has already consumed each mounted leaf's `metaparameters` at its edge (§9.7.6 site 3), so recomputing the accepted set from the text that function receives refuses every conforming `extent` that names a mounted leaf's metaparameter. Placing the check "inside the loader" or "before the loader" satisfies nothing by itself; the collection must be made from the authored documents, before any inlining, and handed to the check wherever the check runs. Resolving refs ahead of the root's own §9.7 machinery is a legitimate thing for a binding to do — a rewrite target inside a mounted component only lowers if the content is spliced in first — so a binding that does it MUST collect first and inline second. Nor is "after the close" an alternative: the close folds this document's own `index_sets` sizes to integers, which satisfies the resolved-shape exemption below for any document that mounts nothing, and the purest typo of all — a single file whose `extent` misspells a metaparameter the file itself declares — would stop being caught.

*What counts as declared, and the two cases this check MUST NOT refuse.* The
check exists to catch a typo, and refusing anything §9.7.6 site 4 would have
accepted is a false positive, so the accepted set is exactly the set site 4
binds over — read off the AUTHORED documents, because that is when this runs:
this document's own `metaparameters`; the names a document it MOUNTS declares,
at either §4.7 mount form, transitively; **and** the names an operator library it
IMPORTS declares and the import edge leaves unbound, which §9.7.6 site 2
re-exports into this document's own scope (transitively, and at a
`subsystems.<k>` scope as well as the document and component ones). Second, the
check is an AUTHORING check and MUST be idempotent: a §4.7 mount CONSUMES the
leaf's `metaparameters` (§9.7.6 site 3), so a resolved document declares a name
only its leaf declared NOWHERE while still carrying the `extent` that named it
and having already folded the axis. A binding that re-loads its own resolved
document — the build path does — must not be told that document is invalid, so
the check is SKIPPED for a document in resolved shape: no unresolved `{ref}`
mount left, and a non-empty `index_sets` registry in which every interval `size`
is already a concrete integer. (A mount-free file whose sizes are all literal
also has this shape, so an `extent` typo in it is reported at build, by §9.7.6's
unknown-name rule, rather than at load.) Both exemptions are REQUIRED of every
binding, since
a binding that refuses either case refuses a document the others load.

Without `extent` the count has to reach the engine some other way, and the only
other way is a caller that reads the file first and passes a number in — which is
the model-shaped runner code this field exists to delete.

## 9. Enums and Operators

This section defines the `enums` block (§9.3), operator definitions (§9.6), definition
libraries (§9.7) and what the standard-library definitions compute (§9.8). §9.1, §9.2, §9.4 and §9.5 held the closed function registry and
function tables, removed at 2.0.0; their numbers are kept so that references to the later
subsections stay valid.

### 9.1 (Removed at 2.0.0: closed-set principle)

There is no registry of callable functions (§1.1). A primitive that is not a §4.2 core op
is a standard-library definition.

### 9.2 (Removed at 2.0.0: v1 closed function set)

Each closed function has a standard-library definition of the same field, imported with
`operator_imports` from the `esm:std/<file>.esm` form (§4.7) and applied with
`apply_operator` (§9.6.2). The definition bodies are their definitions;
§9.8 states what each computes.

| Removed `fn` name | Definition | Library |
|---|---|---|
| `datetime.year`, `.month`, `.day`, `.hour`, `.minute`, `.second`, `.day_of_year`, `.julian_day`, `.is_leap_year` | `year(t)`, `month(t)`, `day(t)`, `hour(t)`, `minute(t)`, `second(t)`, `day_of_year(t)`, `julian_day(t)`, `is_leap_year(t)` | `lib/calendar.esm` |
| `interp.searchsorted(x, xs)` | `searchsorted(x, xs, n)` | `lib/interp.esm` |
| `interp.linear(table, axis, x)` | `linear(table, axis, x, n)` | `lib/interp.esm` |
| `interp.bilinear(table, axis_x, axis_y, x, y)` | `bilinear(table, axis_x, axis_y, x, y, nx, ny)` | `lib/interp.esm` |

The calendar definitions take `t` in UTC seconds since 1970-01-01T00:00:00Z (binary64,
proleptic Gregorian, no leap seconds) and are exact for finite `|t| < 2^52` s; outside that
domain, and for a NaN or infinite `t`, they return NaN. Under `"Float32"` (§11.3.1) they
evaluate in binary32 like any other expression, so their exactness claim does not
hold there: binary32 represents integers exactly only up to 2²⁴, and a Unix time
in seconds is far above it, so the calendar fields of a present-day `t` lose
precision (`julian_day` most visibly). The interpolation definitions take
each axis length as an explicit integer parameter, and do no load-time argument checking:
the caller supplies a strictly increasing axis (non-decreasing for `searchsorted`).

### 9.3 The `enums` block

The `enums` top-level block declares file-local symbol → integer mappings used by the `enum` op (§4.5). The block's purpose is to keep human-readable categorical labels in the source file while ensuring bindings only see resolved integers downstream of load — no per-binding string-to-int convention is required.

```json
{
  "enums": {
    "land_use_class": {
      "urban": 1,
      "agricultural": 2,
      "deciduous_forest": 3,
      "coniferous_forest": 4,
      "mixed_forest": 5,
      "shrubland": 6,
      "grassland": 7,
      "wetland": 8,
      "water": 9,
      "barren": 10,
      "snow_ice": 11
    },
    "season": {
      "winter": 1,
      "spring": 2,
      "summer": 3,
      "autumn": 4
    }
  }
}
```

**Schema:**

- `enums` is a JSON object. Keys are enum names (strings); values are objects mapping **string** keys (the symbolic names) to **integers** (the resolved values). The value domain is the **whole integer range** — negative, zero and positive. An enum member is a categorical CODE, not a position: it lowers to a `const` number used in arithmetic and in `join.on` key comparisons, where `0` and `-1` are ordinary values (a source table whose `opModeID` is `0` or whose `polProcessID` is `-1` is naming a real category, not an absence). Bindings MUST NOT reject a zero or negative member.
- The two 1-based constructs in this format — `index`-op / index-set coordinates (§4.3.3, §5.2) and `makearray` regions (§4.3.2) — are separate and carry their own bounds validation. Using an enum member as an `index` argument (the §4.5 example) is an authoring choice that the `index` op bounds-checks like any other operand; it does not constrain what an `enums` block may declare.
- Within a single enum, integer values MUST be unique — `0` is a value like any other, so two symbols MUST NOT both map to `0`. Bindings MUST reject an enum in which two symbols map to the same integer at load time with diagnostic `enum_duplicate_value`, whether or not any `enum` op names either symbol. Across enums, values MAY collide (each enum defines its own namespace).
- Two `.esm` files may declare an enum of the same name with different mappings: enums are file-local and never merged across files. A component mounted by a §4.7 `ref` resolves its `enum` ops against the enums declared in the *referenced* file, not the enclosing one (next bullet).
- **Mounted files (§4.7).** An `enum` op in a file mounted at either mount form — a `subsystems.<k>` `{ref}` or a top-level `models.<k>` / `reaction_systems.<k>` `{ref}` — resolves against **the mounted file's** `enums` block. It is lowered at the mount edge, once the mounted document has resolved in its own scope (§4.7 "Edge pipeline", step 1; its own nested mounts were lowered at their own edges) and before its component splices in. The mounted file's `enums` block does not merge into the mounting document. So two mounted files that declare the same enum name with different mappings each keep their own values; a mounting document that declares an enum of the same name, with the same or a different mapping, changes neither; and the mounting document's own `enum` ops resolve against its own block only, so naming an enum that only a mounted file declares is `unknown_enum`. An op spelled by one of a definition's `params` is decided by the call that binds that parameter, as at an operator-library import edge (next bullet); a mounting document cannot call a mounted file's component-local definitions, so every such call is the mounted file's own, and the edge expands it before lowering. The op therefore resolves against the mounted file's block too, whether or not that file carries §9.7 import machinery. The one exception is the top-level `reaction_systems.<k>` form, which only Julia mounts and which is still the raw pre-pass "Two mount forms, one mechanism" (§4.7) names as the remaining gap: it defers the mounted reaction system's definition resolution to the mounting document, so an op spelled by a parameter there still resolves against the mounting document's block, and closes when that gap does. A mounted file naming an enum or symbol it does not declare is `unknown_enum` / `unknown_enum_symbol` at the edge, exactly as when that file loads on its own. Fixtures: `tests/conformance/mount_enums/`.
- **Operator libraries (§9.7).** An `enum` op written in an operator-library file's definition `body` resolves against **that library's** `enums` block, never the importer's. It is lowered at the import edge, while the library resolves in its own scope (§9.7.7 edge pipeline, step 1), so the definitions reach the importer with the op already a `const` (§9.7.5). An importer therefore needs no copy of a library's enums, and an importer that declares an enum of the same name, with the same or a different mapping, does not change what the library's definitions compute. An op whose enum-name or symbol argument is spelled by one of the definition's `params` is decided by the file that binds that parameter: parameter substitution is position-blind (§9.6.3 constraint 5), so the binding decides what the op spells. **The library's own calls resolve in the library.** When a library definition body calls a definition in the library's scope (its own or one it imports) and that call binds the parameter, the edge lowers the called definition's body against the library's block for that call's instance (§9.6.4 rule 3: the instance includes the symbols the call binds), without expanding the call. **Only parameters the importer binds resolve in the importer.** An op still spelled with a parameter after that step (because the importer calls the definition directly, or because the calling library definition forwards one of its own `params` into the call) stays as written and resolves with the importing document's enums after expansion. An op whose arguments are not two strings is left to the document-wide pass. A library body naming an enum or symbol the library does not declare, directly or through a symbol it binds in its own call, is `unknown_enum` / `unknown_enum_symbol` at load, reported against the library and the definition, even when the importer declares that name.

**Lowering contract:**

- The `enum` op (§4.5) MUST resolve at load time, before any expression evaluation. After lowering, no `enum`-op nodes remain in the in-memory representation; each is replaced by a `{"op": "const", "value": <integer>}` node. Bindings MUST NOT propagate enum strings into evaluated expressions.
- An `enum` op that names an undeclared enum (`unknown_enum`) or a symbol not declared under that enum (`unknown_enum_symbol`) MUST be rejected at load time. Loading MUST fail.
- A duplicate value within one enum (`enum_duplicate_value`, above) is a defect of the `enums` block itself, and is reported against the block, before any `enum` op is resolved.

**Use with the `index` op:** the canonical use of `enums` is to keep categorical lookups portable. Tables are encoded as `const` arrays; categorical keys are written as `enum` ops; the existing `index` op (§4.3.3) does the actual lookup — the portable form of, e.g., a Wesely-style canopy resistance lookup (`enum` keys indexing a `const` resistance table, as in §4.5).

### 9.4 (Removed at 2.0.0: closed-function conformance contract)

The standard library is held to the `tests/valid/` standard (CONFORMANCE_SPEC §2.2.1), and
its definitions are checked by the definition conformance tiers.

### 9.5 (Removed at 2.0.0: function tables)

The `function_tables` block and the `table_lookup` op are removed (§4.2, "Removed ops"). A
table's data is an ordinary array (a `const` node or a parameter carrying inline data, §6.3)
read by the `linear` / `bilinear` definitions of `lib/interp.esm` (§9.2).

### 9.6 Operators: definitions, calls and rewrite rules

An `operators` entry is a **rewrite rule**: a set of metavariable `params`, an Expression `body` (the replacement), and an optional `match` pattern. It is the **single** structural-substitution mechanism in the format, covering three cases with one engine:

| Case | `match` | Applied by |
|---|---|---|
| **Variable substitution** | a bare metavariable | binding a name → AST |
| **Operator call** | *absent* | a call `{op: N, args}` of the defined operator `N` the definition defines (§9.6.12), or an explicit `apply_operator` reference to the definition |
| **Pattern definition** (e.g. a stencil for `partial`, a Hamilton–Jacobi norm) | a pattern like `{op:"partial", args:["f"], wrt:"d"}` or a compound one | auto-applied wherever the pattern matches |

The mechanism is purely structural — no evaluation, no metaprogramming. **PDE-operator discretization — including its boundary conditions — is not special schema machinery; it is an ordinary definition** that lowers a call (a `partial` on a right-hand side, a `div`, any defined operator, §4.2) into a `faq` + `makearray` stencil with the boundary treatment baked into the `makearray` (§9.6.8). There is no separate boundary-condition declaration anywhere in the format. See `docs/content/rfcs/ast-expression-templates.md` for motivation; this section pins the normative load-time behavior.

**No step of this mechanism inlines a body.** A firing rule replaces the matched node with a *reference* to the rule, bound to what the match captured (§9.6.3 constraint 7); rules apply inside definition bodies once per definition instance, not by expanding references into the tree (§9.6.4 rule 3). A reference denotes its expansion (§9.6.4 rule 2), so what a document means is unchanged by this; what changes is that one discretization rule applied at many sites is one body, shared, in the loaded and the emitted document.

#### 9.6.1 The `operators` block

`operators` is declared **inside a single `model` or `reaction_system`**, or at the top level of an **operator-library file** shared across components and files via `operator_imports` (§9.7). It is a JSON object whose keys are **definition names** (registry keys, unique within a scope) and whose values are operator definitions. *(Before 2.4.0 the block was called `expression_templates`, which a loader still reads as an alias of `operators` with the warning `deprecated_field`; §9.6.12.)*

```json
"operators": {
  "arrhenius": {
    "params": ["A_pre", "Ea"],
    "body": {
      "op": "*",
      "args": [
        "A_pre",
        {"op": "exp", "args": [{"op": "/", "args": [{"op": "-", "args": ["Ea"]}, "T"]}]},
        "num_density"
      ]
    }
  }
}
```

Required fields:

- `params`: ordered array of unique non-empty parameter (metavariable) names (strings). MAY be empty — a zero-parameter definition is a named constant fragment (common in library files, e.g. a grid-spacing expression).
- `body`: a normal Expression AST (the replacement). Parameter occurrences appear as bare parameter-name strings in any variable-reference position, **and in scalar-field position**: a parameter name appearing as the string value of a scalar (non-`args`, non-Expression-valued) Expression-node field in `body` (e.g. `dim`, `side`, `wrt`) is a substitution site — the exact mirror of the match-side scalar-field binding rule below. The value bound to a scalar-field parameter MUST be a literal admissible for that field; substitution itself never checks this (it is pure-syntactic, §9.6.3 constraint 5) — validity is discharged on the expanded-equivalent form (§9.6.4 rule 6, §9.6.9), so an inadmissible substituted value (e.g. `semiring: "bogus"`) is rejected by the field's own validation, reported at the offending call site. A call or any other expression node bound to such a parameter is refused whatever its value (§9.6.3 constraint 5, "Calls in scalar fields"). A `faq` dense `ranges` tuple entry (§4.3.1) is a substitution site too, so a definition can take a loop bound such as an axis length as a parameter: `"ranges": {"k": [1, "n"]}` instantiated with `"n": 5` becomes `[1, 5]`. The bound value MUST be one a `ranges` tuple entry admits (an integer literal or a §9.7.6 metaparameter expression); as for a scalar field, substitution does not check it (`tests/conformance/expression_templates/ranges_param/`). Likewise the `from` of a `ranges` entry `{"from": <name>}` (§4.3.1) is a substitution site, so a definition can range over an index set the caller names, a `kind: "derived"` one included: `"ranges": {"k": {"from": "S"}}` instantiated with `"S": "edges"` becomes `{"from": "edges"}`. The bound value MUST be a string naming an index set; substitution does not check it, and an expanded `from` that names no declared index set is `undefined_index_set` (§9.6.6), reported at the call site exactly as for a hand-written range (`tests/conformance/expression_templates/ranges_from_param/`, `tests/invalid/faq/template_from_param_undeclared.esm`). A string bound to such a parameter is therefore an index-set name, not a variable reference, wherever the body uses the parameter only as a `from`. **Params shadow literals**: inside `body`, a declared parameter name shadows any coincident literal string — every string value equal to a declared parameter name is a substitution site — so an author SHOULD NOT name a parameter after a field literal its body means literally (e.g. a parameter named `sum_product` over a body that pins `semiring: "sum_product"`), nor after an index symbol the body uses. Such a body means its substituted form: bindings MAY surface a lint-grade diagnostic for such a collision but MUST still substitute. A body MAY reference other **match-less** in-scope definitions via `apply_operator` nodes; these are checked at registration time as a statically-checked acyclic DAG (§9.7.3) and, from `esm: 0.9.0`, preserved uninlined (§9.6.4).

**A parameter the body never names.** A parameter of a definition without `match` whose name is no string anywhere in the `body` — no variable reference, no scalar field, no `ranges` entry, no binding of a nested reference — and no key of its `where` is bound at every call and never read: its binding is dead. This is legal, and an application binding an array to it stays well-formed (the elementwise lift reads that binding at the cell, §9.6.11), but it is almost always an authoring slip, so `validate()` reports each such parameter with the warning `operator_param_unread` (§9.6.6). A `match` rule's parameters are pattern captures, which a rule may drop (`pick(u, v) → u`), and a `reference_only` entry is usually one an engine or emit wrote (§9.6.4 rule 5), so neither is judged.

Optional fields:

- `defines` *(esm 2.4.0)*: the name of the defined operator this entry is a definition of (§9.6.12). Absent, it is the `op` of the `match` pattern's root when that is not a core op (§4.2), and otherwise the entry's key. A definition with a compound `match` rooted at a core op (`sqrt`, `+`) defines no callable name; its `defines`, if written, is provenance only. Any other definition whose `defines`, written or inferred, is a core op's name (an entry keyed `exp` with no `match`, or one writing `"defines": "exp"`) is rejected at load with `operator_defines_core_op` (§9.6.12, "Core names are reserved").
- `units` *(esm 2.4.0)*: the definition's **unit expression**, an Expression tree over the entry's `params` built from `*`, `/` and `^` (with a constant exponent), names and unit-bearing `const` nodes (§4.8.5): `{"op": "/", "args": ["f", "d"]}` for a derivative whose axis parameter is `d`, `{"op": "*", "args": ["f", "v"]}` for an integral, `{"op": "/", "args": ["F", {"op": "const", "args": [], "value": 1, "units": "m"}]}`. A parameter stands for the unit of what a call binds to it: an operand's unit, or, for a parameter bound to an axis name in a scalar field (`wrt`, `var`, `dim`), that coordinate's unit. Any other name stands for its own declared unit, as in any expression (§4.8.4): a rule that matches the literal axis `wrt: "lon"` writes `{"op": "/", "args": ["f", "lon"]}`. It is evaluated without evaluating the body (§4.8.3, §9.6.12).
- `reference_only` *(esm 2.4.0)*: `true` marks a definition reachable **only** through an explicit `apply_operator` reference. It is never eligible at a call by name (§9.6.3 constraint 2), counts for no operator's arity (§9.6.12), and its `defines` is provenance only, so `operator_defines_core_op` does not apply to it. Emit writes it on every `match` rule it materializes without its `match`, and on every entry an engine generates (§9.6.4 rule 5), which is what makes emit → load → emit exact: the materialized rule keeps the name its references use and its `defines`, but does not become a callable definition of its operator on reload. An author may write it too. `false` and absent are the same.
- `match`: a pattern Expression that makes the entry an **auto-applied rewrite rule**. Parameter names appearing as bare strings in `match` are wildcards: a parameter in an operand/`args` position binds to the matched sub-AST; a parameter in a scalar field (e.g. `dim`, `side`) binds to the matched literal. A **non-parameter** string in an operand/`args` position is a **literal**: it matches only that exact bare variable reference (numbers and booleans likewise match literally; arrays match elementwise at equal length; an object pattern constrains exactly the fields it names, extra node fields are permitted). A ground `args` entry is the sanctioned **per-variable selector** — `{"op": "partial", "args": ["u"], "wrt": "x"}` with `u` not in `params` fires only on the derivative of `u`, so mixed schemes on one axis (upwind for `u`, central for `v`) are two rules with ground patterns, ranked by explicit `priority` (§9.6.8). The rule fires wherever `match` structurally matches a node and its `where` constraints (below), if any, are satisfied — in a component's expression positions and inside the bodies of the definitions they reference (§9.6.4 rule 3) — and replaces the node with a reference to itself (§9.6.3 constraint 7). When `match` is absent the entry is applied only by explicit `apply_operator` invocation (§9.6.2).

- `where`: **static match-scoping constraints** on the captured parameters — on a definition with a `match`, on what the match captured; on a definition without one, on the operands a call binds to its `params` in order (§9.6.3 constraint 2), so a definition of an operator can be scoped to the shapes it applies to (§9.6.8). A JSON object whose keys are declared `params` (a non-param key is `operator_invalid_definition`) and whose values are constraint objects. The v1 constraint vocabulary is exactly one kind:
  - `shape`: a non-empty ordered array of index-set names. The constraint on parameter `p` is satisfied iff the sub-AST bound to `p` by the structural match is a **bare variable-reference string** naming a declaration of the component or subsystem where the matched node stands (§9.6.3 constraint 4) whose declared `shape` (§6, the ordered list of index-set names; for `_var`, the `shape` of the `placeholder` in force there, §6.4) equals the constraint's list exactly — same names, same order. Anything else fails the constraint: a compound sub-AST, a numeric literal, a scalar-field-bound literal, a scoped (`System.var`) reference, a bare name that an enclosing node, the matched one included, binds as a loop symbol (it is that loop index, whatever the component declares; §4.3, "Shadowing"), an undeclared name, a scalar (shapeless) variable, or a parameter that never bound (`tests/conformance/expression_templates/shadowed_match_scope/`). The judgment is deliberately **syntactic and conservative** — no shape inference over compound expressions — so eligibility depends only on *declarations* visible at lowering time, never on runtime values, and the §9.6.3 determinism contract (priority order, declaration-order tie-break, bounded fixpoint, byte-identical results) is untouched.

  Constraint evaluation is part of **match eligibility**: a rule whose pattern structurally matches a node but whose `where` constraints are not satisfied there is treated exactly like a non-matching rule at that node — it is filtered **before** the §9.6.3 priority/declaration-order selection, and the next candidate is considered. A constrained rule that never fires anywhere is **not** an error; if no rule remains for a rewrite-target op, the op simply survives lowering and the ordinary pre-evaluation `unlowered_operator` gate applies (§9.6.3 constraint 6, §9.6.8).

  Index-set names in a `shape` constraint resolve against the **consuming document's** merged `index_sets` registry (§9.7.5) at rule **registration** — the point where the rule enters a component's effective sequence (§9.7.4). A constraint naming an index set the registry does not declare is rejected with `operator_constraint_unknown_index_set` (§9.6.6); a library file that constrains against index sets it declares itself passes when imported, because its `index_sets` merge into the consumer's registry before registration. Loading or validating a library file standalone does not run this check (no component registers its rules). Because resolution happens in the consuming registry, the mechanism composes with import-edge **index-set renaming**: a rename applied at an `operator_imports` edge MUST rewrite the imported definitions' `where.*.shape` entries together with the imported `index_sets` and range references, so a renamed grid instance arrives with its rules constrained to the renamed sets. `where` is a structural field: metaparameter substitution (§9.7.6) never rewrites its contents.

  This is the scoping mechanism for discretization rules shared across meshes: an MPAS-style finite-volume divergence rule declares `"where": {"F": {"shape": ["edges"]}}` so it fires only on divergences of edge-fields of *its* mesh, and a second mesh's rule — constrained to `["edges_b"]` — coexists in the same component without priority games (§9.6.8).

#### 9.6.2 The `apply_operator` reference and the operator call

Reactions and any other expression positions within the same component reference definitions via:

```json
"rate": {
  "op": "apply_operator",
  "args": [],
  "name": "arrhenius",
  "bindings": {"A_pre": 1.8e-12, "Ea": 1500}
}
```

Required fields:

- `name`: id of an `operators` entry declared in the same component or imported into it via `operator_imports` (§9.7.2). Only match-less entries are invocable by name; a `match` rule is a rewrite step, not a named fragment. The one exception is the reference the §9.6.3 engine writes when a rule fires (§9.6.3 constraint 7): it names the rule. Emit materializes such a rule as a match-less entry (§9.6.4 rule 5), so a reloaded document again names only match-less entries.
- `bindings`: object mapping each parameter in the referenced definition's `params` to a value. Values MAY be numeric literals, variable name references, or arbitrary Expression ASTs (full subtrees). An array bound to a parameter the body reads as a scalar makes the application elementwise (§9.6.11).
- `args`: MUST be an empty array (schema-enforced, `maxItems: 0`, so a violation is `schema_validation_failed`).

*(Since 2.4.0.)* `apply_operator` is the former `apply_expression_template`, which a loader still
reads, rewriting it to `apply_operator` with the warning `deprecated_op`. `name` names a
**definition** (a registry key), never an operator name. A **call** `{"op": N,
"args": [...], …}` names a defined operator; the §9.6.3 fixpoint replaces it with a reference to the
definition of `N` it selects (§9.6.12), so a reference is what survives load.

#### 9.6.3 Constraints (normative)

1. **AST → AST only.** Rules take Expression args and produce an Expression. No string interpolation, no schema-level substitution, no metaprogramming.
2. **Outermost-first, priority-ordered, bounded fixpoint.** Rule application is a sequence of **passes**; one pass is a single **pre-order (outermost-first)** walk of the expression tree. At each node visited, the engine considers every definition **eligible** at that node — a definition with a `match` whose pattern structurally matches the node, or a definition without `match` and not `reference_only` (§9.6.1) whose operator (its `defines`, §9.6.1) is the node's `op`, when the node carries exactly as many `args` as the definition has `params` (bound in order) and no scalar field — **and whose `where` constraints (§9.6.1), if any, are satisfied by the resulting bindings** — constraint filtering is part of match *eligibility* and therefore happens **before** the priority/declaration-order selection: a constraint-excluded rule is a non-matching rule at this node, exactly as if its pattern had failed structurally (in particular, a high-`priority` constraint-excluded rule never shadows a lower-priority rule that does fire). From the eligible set the engine selects the winner **deterministically**: highest `priority` (integer, default `0`); then the **nearest owner** — a definition of the subsystem where the node stands before one of the component around it, and so on outwards (constraint 4); then a definition carrying a `where` before one without (so a definition scoped to a grid overrides an unscoped one without a `priority`); then **declaration order** (earliest wins). Constraint evaluation reads only declared variable shapes (§9.6.1) — static, load-time information — so eligibility, and with it the fixpoint, remains byte-identical across bindings. The node is replaced by a **reference to the winner** (constraint 7), and the engine does **not** descend into the freshly-produced reference during the current pass; if no rule matches a node, the walk descends into its children. At a reference — authored, or written by an earlier pass — no pattern matches inside it (§9.6.4 rule 4), but the walk descends into the values of its `bindings`, which are expressions of the call site, in the order of the referenced definition's `params`; the referenced definition's body is rewritten separately, once per instance (§9.6.4 rule 3). Passes repeat until a pass performs **zero** rewrites (the fixpoint) or until `MAX_REWRITE_PASSES = 64` passes have run without converging, in which case the file is rejected with diagnostic `rewrite_rule_nonterminating` (naming the last-rewritten node). The bound applies to the **rewrite depth** of §9.6.4 rule 3, which counts on through the bodies of referenced definitions, so a rewrite inside a rule's body counts the passes that led to the rule firing. The pass bound is the authoritative termination guard — a self-reintroducing rule simply fails to converge. "Declaration order" is the **effective sequence** of §9.7.4 (imports depth-first post-order, then local declarations); without imports it degenerates to file order as before. A `body`'s `apply_operator` references are checked at registration time (§9.7.3) as a statically-checked acyclic DAG — cyclic reference is `operator_recursive_body`; from `esm: 0.9.0` bodies are **not** inlined, references denote their expansion (§9.6.4 rule 2), and the engine treats references as leaves for matching (§9.6.4 rule 4); `match` patterns MUST NOT contain `apply_operator` nodes (`operator_invalid_definition`). Because selection and traversal are fully deterministic, all five bindings MUST produce byte-identical fixpoints (or the same non-convergence rejection). **Compound precedence:** a rule matching a *compound* term (e.g. a Godunov Hamiltonian `sqrt(add(pow(partial(u,x),2), pow(partial(u,y),2)))`) declares a higher `priority` than the plain per-derivative rule, so under outermost-first selection it fires on the whole compound **before** the inner `partial(u,x)` is lowered. The engine never *infers* specificity; precedence is the author's explicit, portable choice.
3. **Typed signatures (positional-by-name).** Bindings MUST cover every entry of the definition's `params` exactly — no missing keys, no extras.
4. **Component-local scope.** Definitions declared inside — or imported into (§9.7.2) — one `model` / `reaction_system` are visible only within that component's expression positions, which include those of its subsystems. An inline subsystem's own definitions, declared or imported there, are visible in that subsystem and below it: a `match` rule of the subsystem fires there and nowhere else.
   - *Definitions at several levels.* At equal `priority` the nearest owner's definition MUST be selected, at every depth, whichever carries a `where`. A definition never hides another one, not even one of the same name: a definition of an enclosing component with a higher `priority` wins over the subsystem's own. A reference by name (`apply_operator`) has no priority to compare and names the nearest definition of that name; in a definition's body it is read from the component that owns the definition.
   - *An enclosing component's definition used in a subsystem.* It MUST be read in the scope where it is used. Its `where` reads the declarations of the subsystem where the node stands, and the calls in its body are resolved with the definitions in scope there: the subsystem's, then those of the components around it. One definition used in two scopes can therefore have two rewritten bodies (§9.6.4 rule 3).
   - *Mounted components.* The definitions of a component mounted by `{ref}` are applied in its own file (§4.7), before those of the components that mount it (§9.7.10). They take no part in the body of a definition of a component that mounts it. The `where` of such a definition reads the mounted component's declarations.
5. **Pure syntactic substitution.** Every parameter occurrence in `body` — a bare parameter-name string in a variable-reference position, or the string value of a scalar Expression-node field (§9.6.1) — is replaced by the bound argument's AST in source order. Substitution is position-blind and purely syntactic: a declared parameter name shadows any coincident field literal or index symbol inside `body`, no evaluation occurs, and no field-specific admissibility is checked at substitution time — a value substituted into a scalar-field position MUST be a literal admissible for that field, enforced by the §9.6.9 validation discharge, never by the substitution engine. Expansion MUST NOT depend on argument evaluation. Parameter substitution applies inside the `bindings` values of nested `apply_operator` references exactly as in any other Expression position; the `name` field is never a substitution site; params shadow as above. Substitution is what `Expand` does (§9.6.4 rule 2) and what a reference denotes; the rewrite engine never substitutes a rule's body into the tree (constraint 7).
   - *Captured names.* A free name of a body is one that is neither a parameter nor a loop symbol the body binds around it; a dotted name is not one. It is read in the scope of the component that owns the call, the subsystem where the call stands (§9.6.4 rule 1). A call of a definition whose body spells a free name that the component owning the call declares MUST be refused with `operator_free_name_captured` when a loop around the call binds that name. The expansion would put the loop index where the body names the variable. A call here is a reference by name, a call written as an operator, or a reference that a `match` rule writes when it fires. The loops around it are those of the nodes around it (§4.3), of a `faq` on the left-hand side of its equation, and, for a call in the body of another definition, also those around the call of that definition. A binding value in a body is spelled by that body; what a call passes for a parameter is not, and is read where the call stands. For the `transform` of a coupling entry, the scope is that of the component or subsystem that owns the entry's `to` (§10.4). The refusal is made at load; for the edges of a coupling library, which have an owner only once bound (§10.10), at flatten.
   - A free name that the component does not declare is the loop index of the caller. That is legal: a body can read `kn`, say, and be called inside a loop over `kn`.
   - *Captured arguments.* A call whose argument reads a variable, species or parameter of the component that owns the call MUST be refused with `operator_argument_captured` when the expansion of the call puts that read inside a loop of a called body that binds the variable's name. The expansion would read the loop index where the call names the variable: with a variable `k` and `f(p) = faq{k}(p * k)`, the call `f(k)` would sum `k * k`. The calls, the component that owns one, the loops around one, and when the refusal is made are those of "Captured names".
     - A name that a loop around the call binds is not the variable there, even when the component declares one of that name: it is the loop index (§4.3, "Shadowing"), and a call may pass it. Inside the called body it is the index of the body's own loop when that has the same name.
     - What an argument reads is what its expansion reads. That includes a name in the body of a call in the argument, and leaves out a name that the argument binds itself, a dotted name, and a name passed for a parameter that fills a scalar field (below), such as a range's `from`. A `join` column is the exception: it can name a variable (§4.9.5), so it is a read.
     - The read counts only where the expansion holds it inside the loop: in the `expr`, `filter`, `key`, `join` or range bounds of a `faq`, or in the operands or bounds of an `integral`, also when the body passes its parameter on to another definition. A parameter that the body reads only beside the loop, or not at all, captures nothing. Every call in an expression of the component is judged by its own expansion, also one in an argument that is never read.
     - A parameter that gives a loop its name, as `v` does in `integral(2 * v, var: v)`, is that loop's index inside the loop. Passing `k` for it names the loop and is legal, whatever the component declares. A call that names a loop this way may also spell the name in an argument that lands in that loop, where it is the index: with `over(p, v) = integral(p, var: v)`, the call `over(3 * k, k)` integrates `3 * k` over `k`. A read of the variable `k` that the call does not spell, such as one in the body of a call in the argument, is captured, and so is a `k` passed into a loop that a body around the call names `k`.
   - *Calls in scalar fields.* A parameter **fills a scalar field** when the body spells it in a field that holds no Expression (a range's `from`, `wrt`, `semiring`, a `reshape` size, an output index, a `join` column) or as an argument of an `enum` op (§9.3), or passes it on, as a bare name, to a parameter of a nested call that fills one. A call or any other expression node bound to such a parameter MUST be refused with `operator_field_bound_to_call`, even when it expands or evaluates to a value the field admits: the field takes a literal, and a node is none. So `3 + 3` and a `const` node are refused as a `reshape` size, which takes the number 6; a metaparameter expression (§9.7.6) is no exception, since a scalar field is none of its sites. A call here is a reference by name, or one that a call written as an operator or a `match` rule became. A definition whose body is a single leaf leaves no reference when it is called as an operator (constraint 7), so its leaf is what the field gets. An operand position and a bound of a dense `ranges` entry (§4.3.1) are not scalar fields. The refusal is made at load, also for a call in the body of a component's definition that nothing uses; for the edges of a coupling library, at flatten. In a body, a node whose op has a definition with a bare name or number for a `body` is judged only where the definition around it is used, since whether it becomes that leaf can depend on the arguments there. Any other inadmissible value is left to the §9.6.9 validation discharge.
6. **Rewrite-target operator gate (before evaluation).** Loading is permissive: a file MAY load with rewrite-target ops still present, so fixtures that merely carry `grad`/`div`/`laplacian`/`partial` as content (coupling, scoping, units examples that never simulate) are unaffected. But before a component is EVALUATED or COMPILED for simulation, its expression trees are walked; any node whose `op` is not in the evaluable-core set (§4.2) — including `partial`, and a right-hand-side structural `D` that §4.2's total-derivative resolution left standing (an operand outside its closed set, a name it cannot resolve, or a cyclic chain) — is rejected with diagnostic `unlowered_operator` (naming the op and node path). The walk also covers the body of every definition a reachable reference names, as §9.6.4 rule 3 rewrote it, once per definition instance; an op left standing there is rejected the same way, naming the op, the definition, and the first call site in document order that reaches it. Substitution introduces no op that is not in a body or in a call site's `bindings`, so this walk sees every op `Expand(tree)` contains without expanding anything. This is the sole guarantee that a rewrite-target op cannot reach evaluation. Parse/validate-only tooling that never builds an evaluator need not run the gate.
7. **A firing rule writes a reference, never its body.** When rule `R` fires at a node, the engine replaces the node with `{"op": "apply_operator", "args": [], "name": N, "bindings": B}`, where `N` is `R`'s registered name in the component (post-rename, §9.7.7) and `B` maps each entry of `R`'s `params` to what the match bound to it: the matched sub-AST for a parameter in an operand position, the matched literal for one in a scalar-field position (§9.6.1). A parameter that occurs nowhere in `R`'s `match` is bound to its own name, so the reference expands to `R`'s body exactly as written there. `Expand` of the reference is `R`'s body with `B` substituted (constraint 5) — the replacement the engine used to write in place — so this constraint changes the reference-preserving form, and with it the emitted document (§9.6.4 rule 5), but not `Expand(load(f))` wherever no match would span a reference boundary and none lies inside the bindings of a reference the in-place engine left unexpanded (§9.6.4 rule 4): every existing `expanded*.esm` golden of §9.6.7 stands. The written reference is an ordinary reference from then on: later passes rewrite inside its `bindings` (constraint 2), no pattern sees into it (§9.6.4 rule 4), and `R`'s body is rewritten once per instance (§9.6.4 rule 3). A rule whose `body` is a single leaf — a number, a boolean, or a bare string — writes the leaf (for a string that is one of `R`'s `params`, what that parameter bound): there is no body to share, and the reference would be larger than what it stands for.

#### 9.6.4 Round-trip — Option B (reference-preserving)

The round-trip model from `esm: 0.9.0` is **Option B: reference preservation**. Option A
(always-expanded — expansion at load, expanded emit) is the historical model implemented by
pre-0.9.0 loaders. **There is no version-switched dual pipeline:** an Option B loader applies
Option B load semantics to every document it accepts (any declared `esm` ≥ 0.4.0 carrying
definition constructs). Rule 4's pattern-opacity is the only observable divergence from Option A
on older documents — audited unobservable on the entire current corpus (RFC
`out-of-line-expression-templates.md` §7.3; `tools/opacity_audit.py`) — and a loader MUST NOT
special-case older versions to recover Option A matching. Motivation and measurements:
`docs/content/rfcs/out-of-line-expression-templates.md`.

1. **Load resolves; it does not expand.** Loaders resolve imports, renames, and
   metaparameters and run the §9.6.3 fixpoint as before, but MUST NOT expand
   `apply_operator` nodes. (An earlier revision required the eager expansion of
   target-bearing references here; rule 3 now rewrites inside definition bodies instead.)
   This holds at a §4.7 mount edge too: a mounted leaf is lowered in its own file, its
   references survive the mount, and the registries of its components travel with the
   mounted components into the mounting document, materialized as rule 5 states, exactly as
   a component's own registry does. The references of a component include those in the
   coupling transforms it receives from the mounting document (§10.4), and a component that
   a `coupling_import` there binds keeps every definition, because the transforms it will
   receive are known only at flatten (§10.10.3). A definition that no reference reaches is
   dropped. They join the registry of the mounting top-level component by the merge of rule
   7, each subsystem path below the component an owner (an authored subsystem that declares
   or imports its own definitions joins the same way, once its `match` rules have fired in
   it). The bodies keep the **mounted model's own
   names**: a body's free names (the names it reads that are not its `params` or loop
   symbols it binds) are read in the scope of the subsystem that owns the reference,
   exactly as an authored body's are at its call site (rule 2: the expansion substitutes
   the body into that subsystem's expression). So a leaf mounted twice, at `Sub1` and
   `Sub2`, brings one copy of each of its definitions, not one per mount: its free name `k`
   denotes `Sub1.k` at a reference inside `Sub1` and `Sub2.k` at one inside `Sub2`.
   Different definitions under one name still collide and are renamed by rule 7. A mounted
   entry also collides with a `match` rule of the mounting component that has its name: the
   typical case is a rule file both import, which a mounted leaf brings as the rule's
   materialized, `reference_only` copy. The rule stays the component's, under its own name,
   so it still fires at the component's own positions. The mounted entry and definitions
   that reference it are renamed together with the other collisions by rule 7 (EarthSciAST
   #1040). The mounting component and a subsystem are distinct owners even if their paths
   have the same spelling. (A binding that still expands — rule 2 says it SHOULD NOT —
   keeps with each expansion the provenance §9.6.11 "Applications" requires.)
   Definition references survive
   load; downstream code MAY recognise them (that is the point), but MUST give them the
   semantics of rule 2.
2. **A reference denotes its expansion.** `Expand(tree)` — full pure substitution to the
   acyclic fixpoint (the §9.7.3 DAG is acyclic and substitution is confluent, so the result is
   order-independent; this relies on no expression node being bound to a parameter that fills a scalar field,
   §9.6.3 constraint 5) — is deterministic: two expansions of the same `(template, bindings)`
   pair MUST produce structurally identical ASTs with bit-equal constants; caching MUST NOT be
   observable. All observable behavior MUST be as if evaluated on `Expand(tree)`; numeric
   results MUST be bit-identical to it. Builders, evaluators and analyses SHOULD NOT expand
   references: they SHOULD analyse and compile each definition once — memoized per definition and
   binding shape — and reuse the result at every use, so that cost follows the size of the
   definition DAG rather than the size of `Expand(tree)`. A consumer that does expand, wholly or
   per node, still meets this rule if its behavior is as stated above. Explicit expansion
   utilities (for tools and interchange) remain permitted; they are not the build or analysis
   path.
3. **Rewriting inside definition bodies.** A component's §9.6.3 rules, and its load-time
   `enum` lowering (§9.3), apply inside the bodies of the definitions its references name —
   including the rules a firing wrote a reference to (§9.6.3 constraint 7) — without
   expanding any reference. They apply once per **definition instance**, not once per call
   site.

   - *Instance.* The instance of a reference is its definition together with the scope where
     the reference stands (§9.6.3 constraint 4) and, for each of the definition's `params`: the literal bound to it, when the parameter occurs in a scalar-field
     position, a `ranges` bound or `from` (§9.6.1), or an argument of an `enum` op (§9.3);
     otherwise the **kind** of what is bound — a bare variable name together with its
     declared `shape` (§6; a loop symbol bound where the reference stands has none, §4.3), a
     literal, or any other expression. A reference inside a body
     being rewritten binds its parameters in terms of that body's own parameters; its
     instance takes, for each, the entry of the enclosing instance that it forwards. Two
     references with the same instance rewrite identically, so the rewriting is done once.
   - *How a body is rewritten.* For each instance that a reachable reference names — from a
     component's expression positions, from a coupling transform it receives (§10.4), or from
     a body being rewritten — the engine runs the §9.6.3 fixpoint on the definition's body
     with the definitions in scope at the reference (§9.6.3 constraint 4). A parameter in an operand position is a **leaf**: a pattern
     metavariable captures it whole; it satisfies a `where` `shape` constraint iff the
     instance binds it to a bare variable whose declared `shape` equals the constraint's
     list; it never matches a structured or a ground pattern node. A parameter in a
     scalar-field or structural position reads as the literal the instance binds to it. A
     firing rule writes a reference (§9.6.3 constraint 7) whose `bindings` are expressions
     of the body's own parameters, and the references in the body are rewritten in their own
     instances, recursively along the §9.7.3 DAG.
   - *Where the result lives.* When every reachable instance of a definition rewrites to the
     same body, that body replaces the definition's body in the component's registry, under the
     same name. Otherwise each distinct rewritten body is registered as its own entry named
     `<name>.variant<k>`, with `k = 1, 2, …` taken in the order of the bodies' canonical
     serialization (CONFORMANCE_SPEC §5.5.3) and `_` appended to the name until it names no
     other entry, and each reference is re-pointed to the entry of its instance. A body in
     which nothing fires is left unchanged, and a definition that no reference reaches is not
     rewritten. A definition's body is replaced in place only if no match-less registry entry
     that keeps its authored body (one no reference reaches, or one whose instances took
     variants) references the definition, directly or through such entries, and, for a
     match-less definition, only if no instance was rewritten in a subsystem that adds
     definitions to those its owner reads, because a coupling transform into the owner still
     reads the authored body; otherwise the one rewritten body is registered as `<name>.variant1` and the reached references are
     re-pointed to it, so that a reference reaching the definition through that entry — in
     this document, or in one that mounts or flattens it — expands the authored body, which
     was never rewritten for that reference's instance.
   - *Rewrite depth.* A rewrite made in pass `p` of the fixpoint on a component's
     expression positions has depth `p`. A rewrite made in pass `q` of the fixpoint on an
     instance's body has depth `d + q`, where `d` is the depth of the rewrite that wrote the
     reference naming the instance (`0` for a reference the author wrote). A rewrite whose
     depth would exceed `MAX_REWRITE_PASSES`, and an instance whose rewriting needs the same
     instance again (a rule that reintroduces its own pattern), reject the document with
     `rewrite_rule_nonterminating`, naming the rule and the definition. The depth of a rewrite
     is the pass in which an engine that substituted every rule's body in place would have
     made it, so the bound accepts and rejects the same documents as that engine did; a
     binding computes it once per instance (the instance's own pass count plus the deepest
     instance it writes), not once per call site.
   - *Time derivatives.* A definition body — match-less, or a `match` rule's — MAY hold a
     structural time derivative: a `D` whose `wrt` is `"t"` or absent, or, in an instance
     whose `wrt` parameter is bound to `"t"`, a `D` whose `wrt` is that parameter (the bound
     literal is part of the instance, so such a `D` is structural in that instance and
     spatial in another). It is resolved in flatten step 3a (esm-libraries-spec §4.7.5) by
     §4.2's table, **without expanding**, as follows. Resolving inside a body follows the
     table's structural recursion unchanged, except at three kinds of leaf:
     - a **parameter** `p` resolves to a fresh parameter `p_dt` (`_dt` appended to `p`, then
       `_` until it names no parameter of the definition and no name its body reads), which each
       reference binds to §4.2's resolution of `D(b)` for the `b` it binds to `p`, computed at
       the reference like any right-hand-side `D`;
     - a **reference** `R` to definition `S` resolves to a reference to `S`'s **derivative
       entry** (the resolution of `S`'s whole body, by this same rule, registered once per
       definition as `<S>.ddt`, named like rule 3's variants), bound to `R`'s bindings plus a
       `q_dt` binding for each of `S`'s parameters `q` that the derivative entry needs;
     - every other name and every literal resolves exactly as at a call site: a state to its
       tendency, an observed by the chain rule, a time-invariant name to `0`.

     The body with its `D`s resolved replaces the definition's body in the flattened registry,
     with the `p_dt` parameters appended to its `params`, and every reference to it gains the
     `p_dt` bindings. This depends on the definition alone (which parameters sit under a
     structural `D` is read from the body), plus the `wrt` literal where `wrt` is a
     parameter, so it is done once per definition instance. **It equals the expansion's
     resolution in value**: §4.2's recursion is structural, so resolving `D(e[p := b])`
     visits the nodes of `e` as resolving `D(e)` in the body does and, at each place `b` was
     substituted, yields the resolution of `D(b)` — which is what `p_dt` is bound to. The
     two are equal in value, not always node for node. A binding drops a term that is `0`
     and a factor that is `1` as it combines resolutions, and it keeps doing so here; but in
     the body a parameter's derivative is the parameter `p_dt`, not the `0` or `1` it is
     bound to, so a term the expansion drops can stay in the body. Take a body `D(p*q)`
     referenced with `p` bound to a parameter `k` and `q` to a state `x` whose tendency is
     `f`. The expansion resolves `D(k*x)` to `0*x + k*f` and drops the zero term, leaving
     `k*f`. The body resolves to `p_dt*q + p*q_dt`, and the reference binds `p_dt` to `0` and
     `q_dt` to `f`, so it denotes `0*x + k*f` with the zero term kept. Both evaluate to the
     same number everywhere, which is what this rule promises; the folding itself is not
     changed, and a check of the rule compares values, not trees.
     Free names in the body are flatten-scoped names of the system (§10.7), resolved against
     the same equations; cycles are detected over names exactly as at a call site.

     When the table answers nothing — an operator outside it inside the body, or a `D(b)` at
     a reference that answers nothing — the expansion would leave its `D` standing, and so
     does this rule: a `D` the body's own recursion cannot answer stays in the body, and a
     reference for which some `p_dt` cannot be resolved keeps pointing at the unresolved body
     (registered as `<name>.unresolved` when other references resolve). Either way the
     `unlowered_operator` gate (§9.6.3 constraint 6) rejects the build exactly as it would
     reject the expansion, naming the `D`, the definition and the reference. A structural `D`
     on a reference written at a call site (`D(ref(T, b), t)`) resolves to a reference to
     `<T>.ddt` the same way.

     Order and the lifts: step 3a runs where esm-libraries-spec §4.7.5 puts it, after the
     pointwise lift (step 3b) and before the elementwise lift (§9.6.11). Each of the three
     treats a parameter by its role exactly as it treats the binding substituted for it in the
     expansion — a `D` operand is an array position (§9.6.11), so a lift leaves a binding read
     only under `D` whole, as it leaves the substituted operand whole — and so the composite
     equals the expansion's. Roles that the elementwise lift reads after step 3a are read
     from the resolved body, where `p_dt` stands where `D(p)` stood. A `match` rule MAY match
     a structural `D` like any node; it fires at load, inside bodies per this rule, before
     flatten resolves what is left. Structural `D` is strictly unary (§4.2), so an instance
     whose `wrt` parameter is bound to `"t"` on a `D` with trailing operands is rejected at
     that reference with `operator_arity`.
   - *Equivalence.* Wherever no match would span a reference boundary, and none lies inside
     the bindings of a reference the in-place engine left unexpanded (rule 4), `Expand` of
     the result equals the tree that substituting each firing rule's body in place, and
     continuing the fixpoint on the substituted tree, would produce. Where one would, the two
     differ, and this rule and rule 4 define the result; the
     `expanded*.esm` goldens of §9.6.7 pin this rule's result in both cases. No existing
     golden contains such a match, so every existing one is unchanged; the
     `opacity_rule_replacement/` fixture pins the cases that differ.

   This rule replaces the eager expansion that earlier revisions required (every reference to
   a definition whose body could hold a rewrite-target or `enum` op was expanded before the
   fixpoint). The `unlowered_operator` gate stays sound without it by walking each reachable
   rewritten body once (§9.6.3 constraint 6, §9.6.9).
4. **Patterns do not see across a reference boundary.** The rewrite engine treats a
   reference — authored, or written by a firing rule (§9.6.3 constraint 7) — as a **leaf** of
   the tree around it: patterns match it only whole (via a metavariable), never inside it; it
   does not satisfy a `where` `shape` constraint (a reference is not a bare variable name).
   Inside a body being rewritten (rule 3), a parameter occurrence is the same kind of leaf,
   seen only through its instance. No match is therefore ever assembled partly from a call
   site and partly from a body. Instantiation (§9.6.3 constraint 5) substitutes parameters
   through nested references' `bindings`; the `name` field is never a substitution site.

   **What this changes from in-place rewriting.** An engine that substituted rule bodies in
   place, and expanded references to definitions whose bodies held rewrite-target ops, could
   match across the boundaries this rule closes, and never rewrote inside a reference it left
   unexpanded. Four cases now differ, deliberately: (a) a compound pattern whose inner node
   would only exist as part of another rule's replacement (a pattern on `sqrt(partial(u,x)^2 + …)`
   around a node that an alias rule rewrites to `partial`); (b) inside a definition body, a pattern
   that needs more of a parameter's binding than its kind and declared shape — a structured or
   ground pattern node at a parameter; (c) a compound pattern that would have matched a node
   assembled partly from a call site and partly from the body of a reference that eager
   expansion used to inline; and (d) a rule on a node inside the `bindings` of a reference
   that survives load — a reference to a definition whose body holds no rewrite-target op, whose
   bindings hold none either, so the node is built from core ops alone — which the in-place
   engine treated as a leaf and never rewrote, though the rule fired on the same node anywhere
   else. Cases (a)–(c) no longer fire; case (d) now fires, because the walk descends into a
   reference's bindings (§9.6.3 constraint 2), so `Expand` of the result is the tree the rule
   produces on the expansion. None of (a)–(d) occurs in the 2026-11 corpus of real models
   (EarthSciDiscretizations, EarthSciModels, EqESM, EqIce, EqWeFiC, reseact.esm and others) —
   for (d), no rule there has a pattern built from core ops alone — or in an existing
   conformance golden; the audit is recorded with this revision's design notes, and
   `opacity_rule_replacement/` (§9.6.7) pins all four. A pattern
   that needs one of (a)–(c) SHOULD be written against the replacement itself, or the definition
   SHOULD take the inner operand as its own parameter.

   **Scope of this rule.** Rule 4 governs the §9.6.3 **rewrite-rule engine** and nothing else:
   the `match`-pattern matcher, whose opacity keeps the fixpoint deterministic and
   byte-identical across bindings. It does **not** govern other consumers of the loaded tree —
   analyses, lowerings, evaluators and pre-build model transforms are governed by **rule 2**,
   under which a reference denotes its expansion and such consumers SHOULD NOT expand it. A
   consumer whose *decisions* depend on the shape of an expression MUST therefore reach
   those decisions as it would on `Expand(tree)`, not on the reference-preserving tree read as
   if a reference were a leaf, or its behavior
   becomes a function of the author's factoring — which rule 2 forbids ("all observable
   behavior MUST be as if evaluated on `Expand(tree)`"). The projection-pushdown desugar
   (CONFORMANCE_SPEC §5.5.7) is the worked example: **whether the pushdown fires MUST NOT
   depend on whether the author factored the binning body through a definition.** The way to
   reach such a decision without expanding is to analyse the referenced definition's body once
   per binding shape (memoized) and combine that result with the call site's `bindings`. A
   transform MAY then edit the reference-preserving tree (a call site's `bindings`), which is
   how a consumer stays rule-2-correct without giving up the single lowering Option B exists
   for. A consumer that instead matches on an expanded view is still conformant, but is not
   the recommended path.
5. **Round-trip emits the reference-preserving, self-contained form.** Surviving call sites
   emit verbatim (post-substitution; post-fold on an **instantiating load** — see "Two load
   modes" below). Each component materializes into its own
   `operators` block the transitive closure of definitions its surviving references
   name — the references in the coupling `variable_map` transforms it receives count as its
   own (§10.4) — as **registered instances**: post-`only`, post-`rename`/`rebind`,
   post-metaparameter-fold, checked but uninlined, with bodies as rule 3 rewrote them — with
   authored entries first in authored order, then materialized entries in lexicographic
   (UTF-8 byte) name order; all five
   bindings MUST emit this exact order. **Canonical serialization:** every JSON object's keys
   emit sorted (UTF-8 byte order) EXCEPT an `operators` block, whose entries emit
   in the order this rule defines — that exception is part of the cross-binding byte-identity
   contract. Registry keys admit dotted identifiers (renamed imports materialize under their
   post-rename names, and rule 3's variants under `<name>.variant<k>`). A `match` rule that a
   firing wrote a reference to (§9.6.3 constraint 7) materializes like any referenced
   definition, **without** its `match`, `where` and `priority` and **with**
   `"reference_only": true` (§9.6.1): in the emitted document it is a match-less entry under the
   same name, holding its body as rule 3 rewrote it (an authored rule keeps its authored
   position), reachable by its references and by no call, so reloading the emitted document
   resolves exactly the calls the original did and emits it again byte for byte. Every
   entry an engine generates rather than an author writing it carries the marker too: rule 3's
   `<name>.variant<k>` entries, the lift's `<name>.cellwise<k>` entries (§9.6.11) and the
   `<name>.ddt` derivative entries of rule 3 "Time derivatives"; each is reached only by the
   references the engine wrote to it. A **component-level** authored `match` rule that
   nothing references — consumed by the fixpoint, invocable by nothing — is dropped from the
   emitted component; component-level authored **match-less** entries survive (they remain
   referenceable), verbatim unless rule 3 rewrote their bodies.
   `operator_imports` is consumed as before (§9.7.6). Top-level authored
   declarations survive verbatim **including their `match` rules** — a top-level
   `operators` registry and a top-level `metaparameters` block are *declarations*,
   peers of `index_sets`.

   **Two load modes.** Whether emit is folded depends on how the document was loaded, and a
   **operator-library file** (§9.7.1) is the only file kind with a choice:

   - **Generic load** — the root document is an operator-library file (§9.7.1) **and** the
     load supplies an **empty** set of loader-API metaparameter bindings (§9.7.6 site 4).
     Empty and absent are the same signal: a binding MUST treat a missing argument, a null
     argument, and an empty map identically, so `load(lib)` and `load(lib, metaparameters={})`
     select the same mode in every binding. Only a **non-empty** binding set instantiates.
     (Bindings whose language makes absent and empty hard to distinguish therefore need not
     distinguish them, and a caller cannot freeze a library by passing an empty map.) The
     document's own
     metaparameters are **not** closed. They stay open; every §9.7.6 admissible structural
     site whose metaparameter expression still names one of them (an
     `index_sets.<name>.size`, a `faq` dense `ranges` entry, a `makearray` `regions`
     bound) stays **symbolic exactly as authored**; a metaparameter name in an expression
     position stays a bare string. §9.7.6 site 5 ("Defaults, last") does **not** run on this
     path, and an open metaparameter here is **not** `metaparameter_unbound` — with or
     without a `default`. Consequently an **import-free** operator-library file
     round-trips to **itself**: `emit(load(f))` MUST parse deep-equal to `f` — nothing
     dropped, nothing added, nothing folded — which is identity modulo the canonical
     serialization above (key order and whitespace), and is **stronger** than the
     serializer-idempotence contract of `tests/conformance/README.md`, which compares two
     emits to each other and would not notice a fold.
     (`tests/valid/template_import_lib.esm`, `tests/valid/template_import_rename_lib.esm`
     pin the shape.) A library that itself
     imports round-trips to its self-contained form (the edge consumed, the imported
     declarations merged in — §9.7.6 "Ordering within load"), which is an import-free
     library file and round-trips to itself. This is the standalone carve-out §9.6.1
     already applies to `where`/`shape` constraint registration ("Loading or validating a
     library file standalone does not run this check (no component registers its rules)"),
     for the same reason: standalone, a library has no component, so nothing has yet reached
     the binding site at which its genericity is meant to be spent. For the same reason the
     §9.6.3 fixpoint has nothing to run on here (a library declares no component expression
     positions), so "the §9.6.3 fixpoint on fully-concrete trees" (§9.7.6 "Ordering within
     load") is not violated by the surviving symbols; §9.7.3 registration-time body checking
     does run, being purely structural. Any check the spec states **on the folded form** —
     `makearray_region_inverted` and `makearray_region_out_of_range` (§4.3.2),
     `index_set_size_negative` for a size that names a metaparameter (§9.7.6), and the fold-time exact-division/overflow half of
     `metaparameter_type_error` (§9.7.6) — has no folded form to run on and is discharged at
     instantiation instead, at the binding site that supplied the values.
   - **Instantiating load** — every other load: one that supplies a **non-empty** set of
     loader-API bindings (§9.7.6 site 4), one that reaches the document through an
     `operator_imports` edge (site 1) or a §4.7 subsystem edge (site 3), and any
     load of a file that is not an operator-library file. Metaparameters close in the §9.7.6
     site order, defaults apply, a still-open defaultless metaparameter at the root
     document's close is `metaparameter_unbound`, every structural site folds to a concrete
     integer, and emit is concrete. A document carrying components is never a library file
     (§9.7.1), so a component's materialized registry is always post-fold as stated above.
     **Instantiation is all-or-nothing.** A binding set need not name every metaparameter —
     the unnamed ones take their `default` by site 5 — but a metaparameter that is neither
     bound nor defaulted is `metaparameter_unbound` at the root close, exactly as at an
     import edge. A partial binding therefore either instantiates the whole document or
     fails; it never yields a half-folded file, which would be the mixed mode forbidden
     below. A binding MAY expose an explicit instantiate-with-defaults entry point for a
     library root — a distinct call, not an empty binding set, which selects the generic
     mode; no conformance fixture depends on such an entry point.

   The modes MUST NOT be mixed. Emitting the folded form from a generic load silently
   destroys the library's genericity: the emitted file still carries `metaparameters` and so
   still *looks* generic, while its index-set sizes have been frozen at their defaults, and a
   later import binding `N = 16` is then ignored with no diagnostic.

   **Why an index-set size in a library is §9.7 machinery.** An `index_sets.<name>.size`
   that is a metaparameter expression is not a resolved size wearing a symbol; it is an open
   §9.7.6 site whose **binding site is the import edge**, and §9.7.6 site 1 already
   "leaves an open index-set size symbolic until its binding site". Folding it at a
   standalone emit resolves it against a binding site that has not happened.

   **Load preservation.** `emit(load(f))` MUST reproduce `f`. Preservation is **full value
   equality**, not mere key presence: every member `f` authors — every object key, at every
   depth — MUST be present in the emitted document *with an equal value*, because a field
   that survives as a key while losing its content is dropped just as surely as one that
   disappears. The only differences this rule admits are

   1. the **canonical serialization** defined above — object key order and whitespace, and
      the number spelling of §5.5.3.1;
   2. the **omission of a field carrying no information the format distinguishes** — an
      empty collection, or a written-out value identical to the schema default (an absent
      `discrete_events` and `"discrete_events": []` are the same document, as are an absent
      `domain.independent_variable` and an explicit `"t"`); and
   3. the **load-time rewrites this specification REQUIRES**, each of which replaces an
      authored construct by its defined meaning: `enum` lowering (§9.3), subsystem `ref`
      resolution (§4.7 "Resolution timing"), metaparameter folding on an *instantiating*
      load (§9.7.6), the §9.6.3 fixpoint's rewrites (each writes a reference, §9.6.3
      constraint 7), rule 3's rewriting of definition bodies and its variants, the
      materialization of a referenced `match` rule without its `match`, `where` and
      `priority`, the component-level `match`-only registry drop stated above, the
      registry entries this rule materializes, the consumption of `operator_imports`
      edges (§9.7.6) and of composition-form injections (§9.7.10), the version stamp of
      rule 8, and the wire-boundary rewrite of every deprecated spelling to its
      replacement (§4.2 "Deprecated ops", §9.6.2, `deprecated_field`, §11.4.4). A
      rewrite this specification
      merely **permits** — §6.7.4 states the inline multi-series `y` shorthand and its
      desugared `y` + `series` spelling are *equivalent*, so a binding may emit either — is
      not a licence to drop anything else: a binding applying one MUST still preserve every
      field outside the construct it rewrote.

   Anything else missing from `emit(load(f))` is a **defect, not a normalization**. It is
   also a defect that idempotence structurally cannot report: the second emit forgets the
   field exactly as the first did, so the fixed-point equation below holds perfectly over a
   document that has already lost it. Load preservation and idempotence are therefore both
   normative and neither implies the other, and a conformance harness MUST assert the
   round-trip against the **original document** — not against a second emit — for this half
   of the contract to be tested at all (`tests/conformance/round_trip/`).

   **Idempotence.** Both modes MUST be idempotent. `emit ∘ load` MUST be a byte-wise fixed
   point within a mode: `emit(load(emit(load(f)))) == emit(load(f))`, both loads taken in the
   same mode.
6. **Validators discharge validity per §9.6.9.** A document is valid iff `Expand(document)`
   is valid; bindings MUST discharge this via registration-time, call-site, and memoized
   per-instantiation checks (§9.6.9), not by materializing the full expansion.
7. **Flatten carries registries** (§10.7; esm-libraries-spec §4.7.5). A body's free names
   are read at each reference's site (rules 1–2), and one definition may serve several
   scopes, so flatten makes them explicit: every carried body's free names become trailing
   `params` (sorted by UTF-8 bytes, a nested reference binding its callee's to the same
   names), and every reference binds each to its own name, which the component-scoping map
   then scopes with the rest of the site (`k` becomes `Host.Sub1.k` at a reference inside
   `Host.Sub1`). Component registries merge into the flattened document with deep-equal
   dedup at first occurrence; on a non-deep-equal collision every distinct definition is
   renamed `<ComponentPath>.<name>` after the first owner (document order) that carries it —
   owners whose entries are deep-equal once their nested references are renamed share that
   one entry. Reserve the keys that stay in the registry, including active rules at a mount,
   before allocating collision keys. Allocate in first-occurrence order, visiting a
   declaration's colliding callees first in UTF-8 order. If a key is already taken, append
   the first available suffix `_2`, `_3`, and so on. Collisions propagate along the reference
   DAG to every declaration that reaches a colliding name. References are rewritten in lockstep,
   a nested one with the entry it names (§9.6.3 constraint 4), which can be that of a component
   around the body's owner. Declaration order (§9.6.3 constraint 2) stays that of each owner's
   own block, wherever the merge puts its entries. The rewriting covers every reference,
   including a coupling transform's references with those of its receiving component (§10.4). A binding that expands every reference at
   load carries no registry into flatten and has nothing to close (§10.7, "Applicability
   across bindings").
8. **Version stamping.** An emitted document that carries any surviving
   `apply_operator` call site or any **materialized** registry entry MUST declare
   `esm: 0.9.0` or later, regardless of the source document's declared version — the bump
   happens at the first emit. An emitted document carrying neither (no definitions at all, or
   only authored declarations surviving verbatim per rule 5) keeps the source's declared
   version. Pre-0.9.0 loaders therefore reject reference-preserving documents at their
   ordinary version gate — loudly — instead of accepting them, expanding at load, and
   silently re-emitting the de-factored form.

#### 9.6.5 Spec-version gate

`operators` and `apply_operator` arrive at `esm: 0.4.0`. Files declaring `esm: 0.3.x` or earlier MUST be rejected by all five bindings if they carry either construct, with diagnostic `operator_version_too_old`.

`operator_imports`, top-level `operators` (operator-library files), and `metaparameters` arrive at `esm: 0.8.0`. Files declaring an earlier version MUST be rejected by all five bindings if they carry any of these constructs, with diagnostic `operator_import_version_too_old`.

The names `operators`, `operator_imports` and `apply_operator`, and the definition fields `defines` and `units`, arrive at `esm: 2.4.0`; the gates above apply to the old and the new spellings alike, and the old spellings are read at any version as aliases (§9.6.12). An emitted document writes the new names and so declares 2.4.0 or later.

Reference-preserving emit, dotted registry keys, materialized registries, and the §9.6.4-rule-8 version stamp arrive at `esm: 0.9.0` (Option B round-trip, §9.6.4). Option B **load** semantics are not version-switched: a 0.9.0-capable loader applies them to every document it accepts (§9.6.4 preamble).

#### 9.6.6 Diagnostics

Bindings MUST emit the following stable diagnostic codes (cross-language uniform; see RFC §1).

| Code | Meaning |
|---|---|
| `operator_version_too_old` | File declares `esm` < 0.4.0 but uses `operators` or `apply_operator`. |
| `operator_unknown_definition` | `apply_operator.name` references a definition not declared in the enclosing component. |
| `operator_bindings_mismatch` | `bindings` does not exactly match the definition's `params` (missing or extra keys). |
| `operator_recursive_body` | A definition-body reference cycle (self or mutual) in the §9.7.3 registration-time DAG. (Redefined by the operator-library RFC: acyclic body references are legal — checked at registration and, from `esm: 0.9.0`, preserved uninlined, §9.6.4/§9.7.3.) |
| `operator_invalid_definition` | `params` is missing/empty/duplicates entries, `body` is missing, a malformed `where` block (§9.6.1: a key that is not a declared param, an unknown constraint kind — v1 admits exactly `shape` — or an empty/non-string `shape` list), a `match` pattern containing an `apply_operator` node (§9.6.3 constraint 2, §9.7.3), or other structural defects. |
| `rewrite_rule_nonterminating` | The rewrite fixpoint did not converge within `MAX_REWRITE_PASSES` (64) passes (§9.6.3), counted as rewrite depth through definition bodies, or a definition instance's rewriting needs the same instance again (§9.6.4 rule 3). |
| `derived_index_set_unmaterialized` | An expression ranges over a `kind: "derived"` index set whose producer could not be materialized at build — a `distinct` producer whose key column is not a constant factor (§4.2), or a producer no stage evaluated. Raised when the model is built for evaluation, naming the index set and its `from_faq` producer. The evaluator MUST NOT contract the range as empty: an empty range folds to the semiring's additive identity, and a `0` indistinguishable from a real count is exactly the silent wrong answer this code exists to prevent. |
| `value_invention_key_out_of_range` | A `distinct` producer's `key`, or a column a value-invention `join.on` clause reads, evaluates to NaN at build. The key definitions of `lib/relational.esm` (`pair_key`, `edge_key`) return NaN for a component that is outside its declared range, non-integral or NaN, so that a key can never collide silently with another; this code is how that reaches the author. Raised when value invention runs, naming the column (the producer whose `key` it is, or the join column) and the loop indices at which it was NaN. Takes precedence over `derived_index_set_unmaterialized`: the producer ran, and the column, not the data, is wrong. Fixture: `tests/conformance/value_invention_materialize/fixtures/key_out_of_range.esm`. |
| `operator_arity_mismatch` | *(esm 2.4.0.)* At load: a call of a defined operator whose definitions in scope all take another number of operands (§9.6.12). |
| `operator_free_name_captured` | At load, or at flatten for an edge of a coupling library: the body of a definition spells the name of a variable, species or parameter of the component that owns a call of it, and a loop around the call binds that name (§9.6.3 constraint 5, "Captured names"). The message names the definition, the variable and the loop. Rename the loop, or pass the variable as a parameter. |
| `operator_argument_captured` | At load, or at flatten for an edge of a coupling library: a call passes a variable, species or parameter of the component that owns it for a parameter that the called body, or one it passes the parameter on to, reads inside a loop of the same name (§9.6.3 constraint 5, "Captured arguments"). The message names the definition, the variable, the parameter and the loop. Rename the loop or the variable. |
| `operator_field_bound_to_call` | At load, or at flatten for an edge of a coupling library: a call or any other expression node is bound to a parameter that fills a scalar field of the called definition's body, directly or through a nested call (§9.6.3 constraint 5, "Calls in scalar fields"). The message names the call or the node's op, the parameter and the definition. Write the literal in its place. |
| `operator_param_unread` | *(warning.)* `validate()`: a definition without `match` and not `reference_only` has a parameter its `body` never names: the name is no string anywhere in the body (a variable reference, a scalar field, a `ranges` entry, a nested reference's binding) and no key of its `where` (§9.6.1, "A parameter the body never names"). Reported once per such parameter on the validation result's non-unit `warnings`, with `path` the pointer of the `params` entry (`/models/<M>/operators/<name>/params/<i>`, `/reaction_systems/<R>/operators/…`, `/operators/…` for an operator-library file), in the top-level block and in each block of a component of `models` or `reaction_systems`, as loaded. A warning, never an error: `is_valid` is unchanged, and an application that binds an array to such a parameter is well-formed (§9.6.11). Fixture: `tests/conformance/operator_param_unread/`. |
| `operator_defines_core_op` | *(esm 2.4.0.)* At load: a definition whose `defines`, written or inferred, is the name of a core op (§4.2) — an entry keyed `exp` with no `match`, or one writing `"defines": "exp"`. A rule whose `match` is rooted at a core op is exempt: its `defines` is provenance only (§9.6.1, §9.6.12 "Core names are reserved"). |
| `deprecated_field` | *(esm 2.4.0, warning.)* A document spells `expression_templates` or `expression_template_imports`; the loader reads it as `operators` or `operator_imports`. Neither old spelling survives into the loaded or emitted document. *(esm 2.5.0.)* Also a model's `initialization_equations`: the loader rewrites each into an `ic` equation in the model's `equations`, or into a `guesses` entry for a model with no time derivative (§11.4.4), and the field does not survive into the loaded or emitted document: the canonical form and the Markdown and Typst printers (§1.2) apply the same rewrite, so a printed document never carries it. An error, not a warning, for an initialization equation of a model with no time derivative that has no `guesses` reading (§11.4.4). |
| `ic_system_unbalanced` | *(esm 2.5.0.)* At build: the initialization system (§11.4.3) has more equations than unknowns, or fewer, or no assignment of one equation to each unknown exists. MUST name the direction, the unknowns no equation determines and the equations no unknown is left for. |
| `ic_invalid_argument` | *(esm 2.5.0.)* At load: the argument of an `ic` is neither a variable reference (bare or scoped) nor `D` of one, e.g. `ic(index(u, i))` or `ic(a + b)`, or it names a declared parameter, e.g. `ic(k)` (§4.2). An element of an array unknown's starting value is written `index(ic(u), i…)`. MUST name the node's location. |
| `ic_system_unsolved` | *(esm 2.5.0.)* At build: the solve of the initialization system (§11.4.3) did not converge, or converged to a non-finite value. MUST name the equations whose residual stayed above tolerance and the guesses the solve started from. |
| `definition_unit_mismatch` | *(esm 2.4.0.)* At a call, a definition's body has a determinable unit that disagrees with its unit expression: an **error**. When the body's unit is undeterminable the same finding is a **warning** (§9.6.12). |
| `unlowered_operator` | A rewrite-target op (§4.2) reached evaluation/compilation without being lowered — no rule eliminated it. *(Since 2.4.0, also a call of a defined operator no definition resolved, or a placeholder. The message MUST name the defined operator and the call, and list each definition of it in scope with the reason it was not eligible there — its `match` did not match, its `where` failed (naming the constraint and the operand's declared shape), or its arity differed.)* Fires before evaluation, not necessarily at load (loading is permissive). One uniform code superseding the former per-language spatial-op errors (`E_TREEWALK_UNREACHABLE_SPATIAL_OP` / `UnreachableSpatialOperatorError` / `UnsupportedDimensionalityError`). |
| `unevaluable_operator` | An op that IS in the evaluable-core set (§4.2) reached an evaluator that has no evaluation rule for it. The complement of `unlowered_operator`, and the two are distinguished by which side of §4.2 the op falls on: `unlowered_operator` means the op is OUTSIDE evaluable-core and no rewrite rule eliminated it (the document is under-lowered), whereas `unevaluable_operator` means the op is INSIDE evaluable-core but *this* evaluator cannot produce a value for it — because an earlier pipeline stage (value invention, or a lowering pass) should have eliminated it, or because the document was built for a different runtime (a binding may legitimately offer more than one evaluator, e.g. a scalar ODE interpreter alongside a whole-array one, with different rule sets). The check MUST precede evaluation: the evaluator walks the whole expression (or, where it has a build step, every expression it builds) and refuses up front, so no part of an expression carrying such an op is evaluated — an op in the untaken branch of an `ifelse` is refused too. Raising only when evaluation happens to reach the node does not satisfy this. The diagnostic MUST name the offending op, and the evaluator MUST NOT evaluate the op to a sentinel value (NaN, zero, or any other number): a sentinel is indistinguishable from a legitimate numerical result and would propagate into the solution. Binding-local spellings of this condition (`E_TREEWALK_UNSUPPORTED_OP`, `unsupported_operator`, an uncoded interpreter error) are superseded by this code; the shared fixture is `tests/conformance/unevaluable_operator/`. |
| `unsupported_construct` | A model construct reached an evaluator that cannot run it: a **continuous event** (`continuous_events`), a **discrete event** (`discrete_events`), an **implicit equation** — one whose LHS is an expression rather than an unknown (bare or indexed) or a time derivative of one, and so constrains its operands without defining any of them; an initialization equation (one that mentions `ic`, §11.4.3) is not one — a **truly implicit initialization system** (§11.4.3) in a binding without a nonlinear solver, or **Wiener noise**, a parameter whose `update.kind` is `wiener`, which makes the document an SDE (§6.3.1) that an ODE evaluator would otherwise run with the noise read as a constant. Fires at BUILD, before evaluation, and MUST name the construct and the evaluator. It is reported rather than skipped: an evaluator that runs the model without the event, or without solving the residual, reports an answer the document does not describe. An evaluator that does run the construct (e.g. a ModelingToolkit export) never raises it. A caller that runs the construct itself asks for it to be removed and handed back instead, per construct class, with `esm_problem`'s `strip` (API_SPEC.md §5.8, "Strip and expose"); a construct the caller did not name is still refused with this code, and Wiener noise is never strippable. |
| `callback_unregistered` | An equation reads a variable that a `callback` coupling entry injects (`coupling[i].config.callback_variables[j].name`, a declaration site per §4.9), and no callback supplying it is registered at construction. The value is the host's to supply, and no binding has a seam to register one before the build. So a build that went ahead would read a placeholder (zero, NaN, or an unset forcing slot) the document does not describe. It fires at BUILD, before evaluation, and names the variable, the reading system and the `callback_id`. Loading and validation are unaffected: the variable IS declared. |
| `data_source_unbound` | **Reserved.** A **data-fed parameter** — one whose `update` is `kind: "data"` (§5.4, §8.5) — that reaches a build with **nothing bound to it** (no provider object, no array loaded, no caller-supplied `p` value) is answered by the rules that follow, which cover every case a document can state. A declared `default` is such a parameter's value (§6.3), so it builds; one with no `default` is missing data (§10.10), refused at construction as `E_TREEWALK_MISSING_DATA`, naming the parameter and the data source that feeds it; a `data_sources` key that resolves to nothing is the validator's `data_source_undefined`, refused at the front door (esm-libraries-spec §2.5.2). This code stays registered as the cross-binding name for a binding-internal state those rules cannot reach (for example a pre-flattened system with no document); no fixture pins it. A parameter the caller pins with `p` IS bound, MUST build, and the pin MUST reach the right-hand side. The answer is identical under every `compiler` value. |
| `compiler_unknown` | An `esm_problem` **`compiler`** option (API_SPEC.md §5.8) named a value outside the closed vocabulary — `interpreter`, `native`, `xla`, `mtk`, `sympy`, `jax`. Fires at construction, before anything is built, and MUST name the offending value. |
| `compiler_unavailable` | A `compiler` value that IS in the vocabulary, but that this binding, this build, or this process cannot provide: a compiler the binding does not implement, a build feature not compiled in, an optional package not loaded. The message MUST name what would have to be loaded or built. A binding MUST NOT answer by selecting a different compiler — the whole point of naming one is that the caller knows which one ran. |
| `compiler_refused_rule` | The chosen compiler cannot run this document. Fires at BUILD, and MUST name the compiler, the **rule** — the equation or observed it refused, component-qualified — and the reason. It is a refusal, never a fallback: a compiler that quietly ran the rule on a slower or different path would report a number under a label that does not describe how it was produced. |
| `range_halo_insufficient` | A tile restriction (API_SPEC.md §5.8, "Range-restricted right-hand sides") reads an in-domain cell that lies outside the tile's storage box and has no periodic image in it. Fires when the tile is built, and MUST name the rule, the variable, the axis and the missing cells. Never answered with a ghost zero: a silent zero at an interior tile edge is the failure the tile contract exists to prevent. |
| `range_global_locality` | A tile restriction or halo report meets an operator with `global` locality along a decomposed axis: a write to a 0-d state, or a contraction, scan or data-dependent gather along a cut axis. Names the rule and, where there is one, the axis. |
| `range_selection_writes_incomplete` | An operator selection's `writes` omits a variable that one of the selected contributions writes. Names the variable and the contribution's origins (§4.7.5 of esm-libraries-spec). |
| `range_box_invalid` | A decomposition or tile box is malformed: an owned box outside `1..N` or not inside its storage box, an unknown index set, a face set declared against an axis the decomposition does not cut, a period that is not the axis's extent, or lane sets that do not match the lane kind. Names the index set. A lane program also raises it for a state that does not fit its lanes but that a rule reads, or whose own rows are not zero (a state no rule reads with zero rows is carried, left out of the lane layout: API_SPEC §5.8, "Lanes"); that error names the state and the rule. |
| `stripped_problem_not_solvable` | `solve` or `init` was called on a Problem built with `strip` (API_SPEC.md §5.8, "Strip and expose") from which at least one construct was actually removed. Fires at the call, before any integration, and MUST name the removed constructs' classes. Running such a Problem would be the silent drop `unsupported_construct` exists to prevent; its right-hand side is served by its kernels instead (`compile_kernels`). A Problem built with `strip` from which nothing was removed is not stripped, and solves. |
| `kernel_output_unresolved` | A kernel spec passed to `compile_kernels` (API_SPEC.md §5.8, "Strip and expose") names something the Problem does not have: an observed, variable, residual, event, condition index or updated parameter that does not resolve against the stripped flattened system, a `dt_params` entry that is not a scalar parameter, an `assign` or `affect` target that is not an unknown of the `u` layout, a map spec that mixes map and non-map outputs, or an output whose shape cannot be decided. Fires at `compile_kernels`, and MUST name the kernel and the output. |
| `affect_reads_post_value` | An event affect compiled as a kernel output reads, by bare name, a variable that the same event also assigns (API_SPEC.md §5.8, "Strip and expose"). A bare read of an assigned variable is its POST-event value, which makes the affect an implicit system rather than a map; the pre-event value is spelled `Pre(x)`. Fires at `compile_kernels`, and MUST name the event and the variable. |
| `indexed_definition_unsupported_form` | A bare-index definition of an observed, `index(V, k…) ~ rhs`, is not the runnable form of §6.3.1: `rhs` is not a `faq` whose `output_idx` names the subscripts in order, a subscript is not a plain symbol, the gather is nested rather than naming `V` directly, or the subscript count disagrees with `V`'s declared rank. Raised when the model is built for simulation, naming `V`; running it would fill the array from a range nothing binds. |
| `operator_import_version_too_old` | File declares `esm` < 0.8.0 but carries `operator_imports`, top-level `operators`, or `metaparameters` (§9.6.5). |
| `operator_import_unresolved` | An import `ref` failed to load or parse (reports path/URL and cause) (§9.7.2). |
| `operator_import_not_library` | Import target is not a pure operator-library file (§9.7.1). |
| `subsystem_ref_is_operator_library` | A §4.7 subsystem `ref` targets an operator-library file. |
| `operator_library_illegal_payload` | A document carries top-level `operators` beside `models`, `reaction_systems`, `data_sources`, `coupling`, or `domain` (§9.7.1). Rewrite rules are component-local (§9.6.3 constraint 4), so the block would be visible to no component; loading MUST fail rather than leave the definitions silently inert. The message MUST name the offending keys. The import-edge form of the same purity rule is `operator_import_not_library`. |
| `operator_inject_target_unknown` | A `CouplingEntry.expression_template_imports` key (§9.7.10) names no system referenced by that entry. |
| `operator_inject_target_not_component` | A coupling-entry injection key (§9.7.10) resolves to something that is neither a model nor a reaction system. |
| `subsystem_index_set_conflict` | A §4.7 ref mount's merged top-level `index_sets` name collides with a non-deep-equal definition in the importing document's registry — at **either** mount form, a `subsystems.<k>` ref or a top-level `models.<k>` ref (§4.7 "Two mount forms, one mechanism" / "Index-set merge"; the subsystem-edge mirror of `operator_import_index_set_conflict`). The message MUST name both contributors, both definitions, and the `index_set_rename` remedy. |
| `subsystem_index_set_rename_unknown_name` | A mount edge's `index_set_rename` key names an index set the RESOLVED mounted document does not declare (§4.7 "Mount-edge index-set renaming"). The mount-edge mirror of `operator_import_rename_unknown_name`. |
| `lift_over_invalid` | A mount edge's `lift_over` is not a non-empty array of distinct index-set names, or names an index set the mounted component itself runs over (§4.7 "Lifting a mounted component over index sets"). |
| `lift_over_unsupported` | A component mounted with `lift_over` carries a construct the lift cannot read per cell (an event, a nested `makearray` whose rank differs from the result’s, a whole-array shape op of a component variable, an array constant in a value position, a variable of another lifted component read by name, a whole array of a component that is not lifted read by its bare name, `reactions`, an array default over a lift axis whose size does not fold), or a binding that does not implement `lift_over` meets the field (§4.7). |
| `subsystem_index_set_rename_unsupported_mount_form` | A mount edge carries `index_set_rename` at a mount form this binding cannot apply it at (§4.7 "Mount-edge index-set renaming", "Where it applies"). Refusing is REQUIRED: mounting the leaf under its pre-rename axis names would be silently wrong. |
| `url_substitution_unknown_name` | A mount edge's `url_substitutions` key names no bare `{name}` placeholder of any `url_template` or `mirrors` entry of the referenced document's `data_sources` (§4.7 "Binding a data source's location at the mount"). |
| `data_source_merge_conflict` | Two mounts contribute the same `data_sources` name to one mounting document with entries that are not identical after `url_substitutions` and §8.2.1 resolution, and the mounting document does not declare that name itself (§4.7 "A mounted document's data sources"). The message names the source and both edges. |
| `data_source_reader_unresolved` | At provider construction from the document (`providers_from_document`, §8.1.1): a source the call builds, one the caller named in `loaders` or, when it named none, one a parameter reads, declares no `metadata.esio_format`, and no reader is inferred from its `url_template`'s extension (§8.1.1). The message names the source. Never answered by skipping the source, which would leave its consumers on their `default`. Raised by the bindings that build providers (Julia, Python, Rust); Go and TypeScript register it. |
| `precision_choice_conflict` | An external working precision request mixes precisions within an operator or equation or has no eligible variable to affect (§11.3.3 P4). |
| `key_precision_unspecified` | An unspecified variable is used directly as an equality or join key (§11.3.3 P8). Refuse a binary32 evaluation request and warn during validation. |
| `key_precision_insufficient` | A binary32 variable whose value reaches an equality or join key (an `==`/`!=` operand, through arithmetic included, or a `join.on` column) holds a build-time value binary32 cannot represent exactly (§11.3.3 P8). Refused at build, naming the variable and the value. |
| `tolerance_below_working_precision` | The resolved relative tolerance is below 2⁻²² for a Float32 state (§11.3.2), or for binary32 state storage chosen by an external consumer (§11.3.3 P7). The diagnostic identifies the source of the tolerance; for an external choice it also names the request. |
| `element_type_uncarried` | A declared working precision reaches a construct that cannot carry it (§4.7 "Working precision crosses a mount", §11.3.1). At load: a mounted document whose `domain.element_type` must be written onto its component (it differs from the mounting document's effective precision) where the component is, or carries, a reaction system, whose species and parameters have no per-variable `element_type`. At build: an evaluator that cannot carry a declared `element_type` at some construct. MUST name the edge or construct. Refusing is REQUIRED: evaluating the construct in another precision is the silent change of precision §11.3.1 forbids. |
| `mount_form_unsupported` | A §4.7 `{ref}` mount appears at a mount form this binding does not implement — no current binding leaves a §4.7 mount form unimplemented, so none raises it today (§4.7 "Two mount forms, one mechanism"). Refusing is REQUIRED, at the entry's pointer (for example `/reaction_systems/<k>`): loading the entry as an empty or unresolved component would be silently wrong. Distinct from `subsystem_index_set_rename_unsupported_mount_form`, which refuses one field at a form the binding does mount. |
| `operator_import_cycle` | Import-graph cycle over canonical paths (§9.7.2). |
| `operator_import_name_conflict` | Same definition or metaparameter name reaches one scope with non-deep-equal definitions (§9.7.4). |
| `operator_import_unknown_name` | `only` names a definition the target does not declare (§9.7.2); or a metaparameter binding — at an import edge, a subsystem edge, or the loader API — names a metaparameter the target document neither declares nor re-exports (§9.7.6). At the **loader API** the declared set also includes the names the target's MOUNTED documents declare (§4.7, either mount form, transitively), since the mount edge forwards such a name into the leaf's own close; a name no document in the assembly declares is still refused. Also raised, at LOAD, for a `data_sources.<k>.extent.metaparameter` (§8.9.4) no document in the assembly declares — the same condition, decided off the documents instead of deferred to the sample. |
| `operator_import_index_set_conflict` | Merged `index_sets` name collides with a non-deep-equal definition (§9.7.5). |
| `operator_import_rename_unknown_name` | An import edge's `rename` names a name the target does not export at that edge — the surviving exports are definitions after `only`, index sets, and metaparameters left open by the edge's `bindings` (§9.7.7). |
| `operator_import_rebind_unknown_name` | An import edge's `rebind` names a name that does not occur free in the imported declarations — including a key that names a *declared* name, which is a rename, not a rebind (§9.7.7). |
| `operator_import_rename_collision` | Renaming/rebinding produced a collision: two names of one namespace mapped onto one target, or a renamed/rebound name collides with a name still in use inside the imported declarations (a remaining free name, bound index symbol, definition param, or another target) (§9.7.7). |
| `operator_import_rename_invalid` | A `prefix` or rename/rebind target is not a valid dotted identifier, a rename/rebind map is malformed, or a `rebind` key addresses a bound index symbol (§9.7.7). |
| `operator_body_expansion_too_deep` | Body-reference chain exceeds `MAX_TEMPLATE_EXPANSION_DEPTH` (64, equal to `MAX_REWRITE_PASSES`) (§9.7.3). |
| `metaparameter_unbound` | A metaparameter is still open at the root document's close, after edge bindings, API bindings, and defaults (§9.7.6). NOT raised on the §9.6.4-rule-5 *generic load* — an operator-library file (§9.7.1) loaded as the root with no loader-API bindings — where metaparameters stay open by design; nor at an import/subsystem edge that simply leaves a name unbound (it re-exports upward, §9.7.6 site 2). |
| `metaparameter_type_error` | A metaparameter binding is not an integer; a fold divides inexactly or overflows 64-bit; or a metaparameter expression uses an op outside `+ - * /` (§9.7.6). |
| `metaparameter_name_conflict` | A metaparameter name collides with a visible variable/parameter/species/index-set name, or with a loop symbol (§9.7.6). |
| `index_set_size_negative` | An `interval` index set's `size` is a negative integer, written or folded from metaparameters, in any registry the load builds (§9.7.6 "Index-set size"). A size of 0 is legal. A size still carrying an open metaparameter is not checked until it folds at a binding site. |
| `makearray_region_inverted` | A `makearray` region bound pair on the expanded, metaparameter-folded form has `stop < start − 1` (§4.3.2). The empty spelling `stop == start − 1` is legal and contributes no elements; anything further inverted is rejected — typically a §9.6.8 interior region instantiated below the scheme’s minimum extent. Bounds still carrying open metaparameter expressions — a library body on a §9.6.4-rule-5 generic load — are not checked until they fold at a binding site (§4.3.2). |
| `makearray_region_out_of_range` | A non-empty `makearray` region on the expanded, metaparameter-folded form has `start < 1` on some axis (§4.3.2): positions are absolute and 1-based, so the region names positions the assembled array does not have. Checked where and when `makearray_region_inverted` is, with the same discharge for bounds still carrying open metaparameter expressions; an inverted pair is reported as `makearray_region_inverted`, and an empty region is not checked. |
| `invalid_broadcast_fn` | A `broadcast` node's `fn` is absent, does not name a scalar operator, or is applied to an argument count that operator's §4.2 arity does not admit (§4.3.4). `broadcast` is the one op whose OPERATOR is carried as data, so no `op`-keyed check reaches it, and an unchecked `fn` is discarded silently rather than failing. Loading MUST fail. |
| `join_key_kind` | A `join.on` key that names a range over a `kind: "ragged"` or `kind: "derived"` index set directly — the range symbol, or the index set's name (CONFORMANCE_SPEC §5.5.8). A ragged position repeats across parent rows and a derived position is not its member, so neither has one agreed key value per position. A declared data column over such a range, such as a derived set's `member_factor`, is not refused: it compares its stored values. Reported by `validate()` in every binding at the containing expression field; an evaluating binding's build refuses the same document with the same code. Fixtures: `tests/invalid/faq/build_time/join_key_kind_*.esm`. |
| `ragged_values_not_gathered` | A `faq` that is not a value-invention node ranges over a `kind: "ragged"` index set, but its body (`expr` / `filter`) never reads that set's `values` array (§4.3.1 "Ragged ranges"). The range binds the position `k ∈ 1..offsets[parent]`, not a member, so the body reads positions where members were meant. Reported by `validate()` in every binding at the containing expression field. Not decided for a body holding an `apply_operator` reference, nor for a set the document does not declare. |
| `duplicate_node_id` | Two or more expression nodes in one document carry the same `id` (§4.7: `id` is unique per document, because `from_faq` resolves at document scope). A load-time error reported by `validate()` in every binding at the pointer of every node carrying the duplicated `id`, with the `id` in the details. Fixture: `tests/invalid/duplicate_node_id.esm`. |
| `faq_bare_array_operand` | A `faq`'s `expr` or `filter` reads a variable declared with a non-empty `shape` by bare name in an elementwise position (§4.3.1 "Shaped variables inside a `faq` are read through `index`"). The node names its axes by its range symbols, so the read must be `index(v, i, …)`. Reported by `validate()` in every binding at the containing expression field, on the authored equations of every model and inline subsystem, where a definition application is opaque; refused at build by every evaluating binding on the flattened, definition-expanded system after the §9.6.11 elementwise lift, against declared and inferred shapes. A loop symbol of the node or an enclosing node shadows the declaration; an observed or recurrence definition's own variable is left to `recurrence_not_wellfounded` / `observed_cycle`, a derivative's is not. |
| `faq_array_body` | A `faq` with no output index has an array in an elementwise position of its `expr` or `filter`: a computed or literal array, of one element included, or a definition application that is one (§4.3.1 "Arrays inside a `faq` are read at the cell"). Nothing says which element an index tuple reads, so the read must be `index(array, i, …)`. Refused at build by every evaluating binding on the definition-expanded system; `validate()` need not report it. A shaped variable read by bare name is `faq_bare_array_operand`. |
| `output_index_without_range` | A `faq`'s `output_idx` names a symbol with no `ranges` entry (§4.3.1), and the node has neither a `key` nor `distinct`, which make an axis of the values they find. Nothing is inferred from the operands. Reported where `repeated_output_index` is. |
| `repeated_output_index` | A `faq`'s `output_idx` names one symbol more than once (§4.3.1). A symbol names one loop, so two axes would share one index. The integer literal `1` is not a symbol and may repeat. Reported by `validate()` in every binding at the containing expression field, and refused at flatten by every binding, a referenced definition's body included. |
| `operator_constraint_unknown_index_set` | A `where` `shape` constraint (§9.6.1) names an index set the consuming document's merged `index_sets` registry (§9.7.5) does not declare. Raised at rule registration in the consuming component — a loud typo failure, mirroring `operator_import_unknown_name`. A constrained rule that merely never fires is NOT an error. |

**Renamed codes (esm 2.4.0).** The codes named after templates are renamed; each old code is
an **alias** of its new one: a binding reports the new code, and a harness, test or tool that
matches the old spelling MUST treat it as the new one.

| Old code | New code |
|---|---|
| `apply_expression_template_version_too_old` | `operator_version_too_old` |
| `apply_expression_template_unknown_template` | `operator_unknown_definition` |
| `apply_expression_template_bindings_mismatch` | `operator_bindings_mismatch` |
| `apply_expression_template_recursive_body` | `operator_recursive_body` |
| `apply_expression_template_invalid_declaration` | `operator_invalid_definition` |
| `template_import_unknown_name`, `template_import_not_library`, `template_import_index_set_conflict`, `template_import_unresolved`, `template_import_rename_unknown_name`, `template_import_rename_invalid`, `template_import_rename_collision`, `template_import_name_conflict`, `template_import_version_too_old`, `template_import_rebind_unknown_name`, `template_import_cycle`, `template_import_is_coupling_library` | the same with `operator_import_` in place of `template_import_` |
| `template_constraint_unknown_index_set` | `operator_constraint_unknown_index_set` |
| `template_body_expansion_too_deep` | `operator_body_expansion_too_deep` |
| `template_library_illegal_payload` | `operator_library_illegal_payload` |
| `subsystem_ref_is_template_library` | `subsystem_ref_is_operator_library` |
| `template_inject_target_unknown`, `template_inject_target_not_component` | `operator_inject_target_unknown`, `operator_inject_target_not_component` |
| `template_body_references_coupling_rewritten_variable`, `template_body_references_pushdown_rewritten_variable` | the same with `operator_body_` in place of `template_body_` |

#### 9.6.7 Conformance fixtures

Conformance fixtures live under `tests/conformance/expression_templates/`. From `esm: 0.9.0`, every `expanded*.esm` golden is the pinned oracle for `Expand` (§9.6.4 rule 2): each fixture asserts `Expand(load(fixture))` is structurally equal to its golden (pre-0.9.0 loaders asserted the same equality directly on `load(fixture)`). The v1 set:

- `arrhenius_smoke/fixture.esm` — a 2-parameter `arrhenius` definition applied across three reactions with different scalar bindings.
- `arrhenius_smoke/expanded.esm` — the canonical post-expansion form. All five bindings (Julia, Python, Rust, TypeScript, Go) MUST produce a structurally-equal `reactions` array under the `Expand ∘ load` oracle (above).
- `scalar_field_param/` — the §9.6.1 scalar-field substitution site: one definition parameterized on a scalar field of an Expression node, instantiated twice with different values, plus the Julia-generated `expanded.esm`. All five bindings MUST produce structurally-equal post-substitution nodes; an inadmissible bound value is rejected on the expanded-equivalent form (§9.6.9).
- `ranges_param/` — the §9.6.1 `ranges` substitution site: two definitions whose `faq` dense `ranges` tuples carry parameters (a 2-element `[1, "n"]` and a 3-element `["lo", "s", "n"]`), instantiated three times, plus the Julia-generated `expanded.esm`. All five bindings MUST produce structurally-equal expanded `ranges` tuples.

The operator-library RFC adds (see `docs/content/rfcs/template-library-imports.md` §11):

- `import_smoke/` — the §9.7 four-file layering (grid → interior stencil → BC rule → consuming model) plus `expanded.esm`.
- `import_diamond/` — diamond import with deep-equal dedup.
- `import_order_determinism/` — equal-priority rules from two libraries: winner pinned by import order, then flipped by explicit `priority`.
- `metaparameter_resolutions/` — one problem file instantiated at two sizes via subsystem-ref `bindings` → two goldens.

The import-renaming RFC adds (see `docs/content/rfcs/template-import-renaming.md` §7):

- `import_rename_two_instances/` — one grid-family library imported twice under prefixes `fine`/`coarse` at N = 16/8; transitive rename through index sets, ranges, and match `wrt` (§9.7.7).
- `import_rebind_keyed_factors/` — an MPAS-style ragged keyed-factor rule with its factor contract rebound to the consumer's `meshA_*` arrays (§9.7.7).
- `import_rename_diamond/` — identical renamed edges dedupe; a differently-renamed edge registers distinctly; the equal-priority tie between two axis-less rule instances is pinned by the §9.7.4 order (§9.7.7).
- `import_rename_integral_axis/` — one cumulative-`integral` rule library instantiated twice (prefix `col`/`row`, rename `x` → `lev`/`lat`, N = 4/3); transitive rename through the match's `var` and bare-axis-name `upper` bound, so each instance fires only on its own axis (§9.7.7).
- `import_library_enum/` — a library that declares an enum, names it in its own definition body, and binds a symbol into a parameter-spelled `enum` op in its own call: the importer loads without the enum (`expanded.esm`), and an importer redeclaring the enum with different values does not change the library's constants (its own `enum` op and its own call), while every symbol the importer spells, including one it binds directly or through a forwarded parameter, resolves against the importer's block (`expanded_importer_redeclares.esm`) (§9.3). In that golden a symbol the importer binds into a library definition's parameter-spelled `enum` op (directly or through a forwarded parameter) is already lowered to the importer's constant, because rule 3 lowers it once per definition instance at load (§9.6.4 rule 3); an `enum` op the importer writes whole, in an equation or as a binding, stays an `enum` op, lowered at typed load.
- `import_library_enum_undeclared/` — invalid: a library body naming an enum the library does not declare → `unknown_enum` at load, reported against the library and the definition, whether or not the importer declares that enum (§9.3).

The match-scoping RFC adds (see `docs/content/rfcs/match-pattern-scoping-constraints.md`):

- `constrained_match_scope/` — one document, one shape-constrained `div` rule, two shaped variables: only the conforming variable's `div` is rewritten; the other survives lowering intact (positive + negative in one expanded golden).
- `two_div_two_meshes/` — two equal-priority `div` rules, each `where`-scoped to its own mesh's edge set: each `div` lowers by its own mesh's rule, with no `priority` games (the pre-`where` engine would have sent both to the first-declared rule).
- `per_variable_scheme_literal_args/` — the sanctioned ground-pattern per-variable selector: an upwind rule matching literal `u` (priority 10) and a generic central rule capturing everything else, mixed schemes on one axis.
- `constraint_unknown_index_set/` — invalid: a `shape` constraint naming an undeclared index set → `operator_constraint_unknown_index_set` at load.

The Option B RFC adds (see `docs/content/rfcs/out-of-line-expression-templates.md` §9.2); each of these also gains an `emitted.esm` golden, the canonical reference-preserving emit, byte-identical across all five bindings:

- `emit_materialized_registry/` — `import_smoke`'s consuming model, emitted: imports gone, referenced stencils materialized, call sites intact; plus the §9.6.4-rule-5 idempotency assertion.
- `emit_rename_dotted_keys/` — `import_rename_two_instances`, emitted: dotted registry keys on disk.
- `rewrite_in_template_body/` (formerly `eager_target_bearing/`) — one match-less definition whose body carries a `D`, one that doesn't. Both references survive load; the first definition's body is rewritten in place to a reference to the `central` rule, which materializes match-less (§9.6.4 rules 3 and 5); the second is unchanged. Its `expanded.esm` is the fully lowered tree the eager-expansion engine produced, and stays the `Expand` oracle.

The rules-as-references revision (§9.6.3 constraint 7, §9.6.4 rule 3) adds the following, each with an `emitted.esm` golden and, where a rule fires, an `expanded.esm` golden of `Expand(load(fixture))` under this revision's semantics. That golden equals the tree the in-place engine produced except in `opacity_rule_replacement/`, whose cases are exactly the ones where the two differ:

- `rule_writes_reference/` — one rule fired at three sites with different operands: three references to the rule, one materialized body; a leaf-bodied rule writes its leaf.
- `template_instance_variants/` — one definition whose body holds a `D`, called with two variables of different declared shapes, and two `where`-scoped rules: two variants `<name>.variant1` / `.variant2`, numbered by canonical serialization, each call site re-pointed.
- `rewrite_shared_by_unreached_entry/` — one definition whose body holds a `D`, reached by a single instance, and referenced by an authored match-less entry that nothing in the component references; and the same through a chain of two reached definitions: each reached definition keeps its authored body and the rewritten body is registered as `<name>.variant1`, each call site re-pointed (§9.6.4 rule 3, "Where the result lives"). Its `expanded.esm` is written under this revision's semantics; no fixture of this revision needs the in-place engine for it, because the expansion is the same either way.
- `rewrite_depth_through_bodies/` — invalid: a rule whose body reintroduces its own pattern under the same instance → `rewrite_rule_nonterminating`, naming the rule and the definition; and a chain that converges at depth 64 exactly (accepted) beside one at depth 65 (rejected). The accepted chain's `emitted_chain_depth_64.esm` holds a 64-definition body-reference chain; every binding loads it and re-emits it byte for byte (emit then load is a fixed point), which holds because `MAX_TEMPLATE_EXPANSION_DEPTH` equals `MAX_REWRITE_PASSES` (§9.7.3).
- `unlowered_in_template_body/` — invalid at build: a definition body holding a `D` that no rule matches → `unlowered_operator`, naming the op, the definition and the first call site.
- `opacity_rule_replacement/` — the cases where this revision and the in-place engine differ, each pinned the way this revision decides it: (a) a compound pattern whose inner node only exists in another rule's replacement does not fire, (b) a structured and a ground pattern node at a definition parameter do not match what the call site bound, (c) a compound pattern that would have assembled across an eagerly expanded reference to a definition whose body holds a rewrite-target op does not fire, and (d) a rule on a core-op node inside the bindings of an authored reference that survives load (a match-less definition whose body, like the binding, holds no rewrite-target op) fires there, writing a reference into the binding, where the in-place engine left the binding unrewritten. Its `expanded.esm` is written under this revision's semantics, and the in-place engine would fail it; its description records, case by case, what the in-place engine produced instead.

Every `emitted.esm` golden of a fixture in which a rule fires changes under this revision (the lowered node becomes a reference and the rule materializes); every existing `expanded*.esm` golden is unchanged except `import_library_enum/expanded_importer_redeclares.esm` (see above: an importer-bound `enum` op is now lowered per instance at load), because no existing fixture contains a match that spans a reference boundary or lies inside the bindings of a reference the in-place engine left unexpanded (checked: `godunov_beats_inner_deriv`, `fixpoint_nested_deriv`, `eager_target_bearing`, `opacity_negative` and `opacity_priority_shadowing` match within one side of every boundary).
- `opacity_negative/` — a compound `match` pattern whose shape only assembles across a surviving-reference boundary: MUST NOT fire (§9.6.4 rule 4's pinned divergence).
- `opacity_priority_shadowing/` — the silent form of the divergence: a high-priority compound rule whose structural fragment is hidden in a target-free reference, plus a lower-priority generic rule; the golden pins that the compound rule does NOT fire and the generic rule DOES (binding the surviving reference whole).
- `per_instantiation_validation/` — a definition parameterized on a scalar field, two call sites, one inadmissible: rejected on the expanded-equivalent check (§9.6.9), naming the offending call site.
- `flatten_registry_merge/` — two components referencing one stencil (dedup) and a forced non-equal collision (deterministic owner-path rename).
- *(esm 2.4.0, one operator type, §9.6.12.)* `operator_call_by_name/` — calls of defined operators resolved to match-less definitions: a `where` before none at equal priority, `priority`, declaration order, a placeholder, an explicit reference (emitted + expanded). `operator_arity_mismatch/` — invalid at load. `placeholder_call/` — `partial` and `input_T()` with no definition load and round-trip; refused only if evaluated. `partial_wrt_param_instance/` — a `D` whose `wrt` is a parameter, decided per instance (two variants; emitted + expanded). `old_names/` — the old spellings emit exactly as the new ones (`warnings.json`). `definition_units/` — a definition's unit expression types its calls; `definition_unit_mismatch` as error and as warning (`expected.json`). `reference_only_round_trip/` — emit → load → emit is exact for a referenced rule with a `where` and for a compound rule keyed after a core operator, both emitted `reference_only` (§9.6.1). `independent_variable_wrt/` — `D(y, wrt: "s")` in a document whose independent variable is `s` is the time derivative (§4.2). `vector_calculus_import/` — importing the empty documentation library `esm:std/vector_calculus.esm` leaves `grad` a placeholder.
- `operator_defines_core_op/` *(esm 2.4.0)* — invalid at load: an entry keyed `exp` with no `match` (`defines` inferred as the key), and, as a second document, an entry writing `"defines": "exp"` → `operator_defines_core_op`, naming the definition and the core op; a third document, valid, holds a compound rule whose `match` is rooted at `sqrt` and whose key is `exp`, which is exempt (§9.6.12 "Core names are reserved"); and a fourth, invalid, an esm 2.5.0 entry keyed `gamma` (a core op from 2.6.0) → `operator_defines_core_op`.
- `captured_free_name/` — a call inside a loop that binds a variable its definition's body reads → `operator_free_name_captured` (§9.6.3 constraint 5): a call by name, one written as an operator, one a rule writes, one through a nested definition, a loop on the left-hand side, a subsystem, a mounted component and coupling transforms; and the valid use, a body that reads the loop index of its caller (`expected.json` lists which documents are refused at load, refused at flatten, and valid).
- `captured_argument/` — a call that passes a variable for a parameter which the called body reads inside a loop of that name → `operator_argument_captured` (§9.6.3 constraint 5): a call by name, one written as an operator, one a rule writes, one in a reaction rate, through nested definitions, in a body and in an argument; a loop of a `faq`, of an `integral` and one named by a parameter; a read in a filter, a key, a `join` column and a range bound; a subsystem, a mounted component and coupling transforms; and the valid uses (`expected.json`, as for `captured_free_name/`).
- `call_in_scalar_field/` — a call or another expression passed for a parameter that fills a scalar field → `operator_field_bound_to_call` (§9.6.3 constraint 5): the parameter names an index set, a `wrt`, an `enum` member or a `reshape` size; the call is passed directly, on through a nested definition, inside a body, used or not, in a subsystem, a mounted component, a reference a rule writes and coupling transforms; and the valid uses, a literal, and a call or an expression for an operand or for the bound of a dense range (`expected.json`, as for `captured_free_name/`).
- Property over **all** fixtures, all five bindings: `emit ∘ load` idempotent byte-wise.

#### 9.6.8 Discretizing spatial derivatives (definitions of `partial`)

A spatial derivative — a `partial` call (§4.2; a `D` with a spatial `wrt` in earlier documents) — is a **rewrite-target** (§4.2): it has no evaluator and MUST be eliminated by a definition (§9.6) before evaluation, or the build refuses it with `unlowered_operator` (§9.6.3 constraint 6). A finite-domain discretization is conventionally a rule whose body is a `makearray` with a stencil `faq` for its interior region. There is **no** discretization block and **no** boundary-condition declaration anywhere in the format. A discretized derivative over a finite domain is inseparable from its boundary treatment, so **the boundary conditions are part of the rewrite rule itself**: the rule body is a single `makearray` whose interior region is the stencil `faq` and whose boundary-face regions encode the BC (later regions overwrite earlier, §4.3.2). Boundary conditions cannot be — and must not be — specified anywhere else.

**This format ships no discretization rules.** The standard library of finite-difference / finite-volume rules (central, upwind, WENO, Godunov, the BC variants) and its conformance golden live in [EarthSciDiscretizations](https://github.com/EarthSciML/EarthSciDiscretizations). A `.esm` file obtains discretization either by declaring in-file `operators` with a `match` on `partial`, or by importing a rule from that library via `operator_imports` (§9.7). The library is layered — a grid file (index sets + geometry metaparameters), an interior-stencil file importing it, and a BC file importing *that* and wrapping the stencil into the complete `match` rule — so one rule file serves every resolution through metaparameter bindings (§9.7.6).

A discretization rule names its scheme and BC in its identity. `central_D_lon_zero_grad_bc` matches `partial(f, wrt: "lon")` and builds a `makearray` from the interior central-difference `faq` plus two one-sided boundary faces for the zero-gradient condition (here over a grid with `lon` size 144, `lat` size 91):

```json
"central_D_lon_zero_grad_bc": {
  "params": ["f"],
  "match": { "op": "partial", "args": ["f"], "wrt": "lon" },
  "body": {
    "op": "makearray",
    "regions": [ [[2, 143], [1, 91]], [[1, 1], [1, 91]], [[144, 144], [1, 91]] ],
    "values": [
      { "op": "faq", "output_idx": ["i", "j"], "args": ["f"],
        "ranges": { "i": [2, 143], "j": { "from": "lat" } },
        "expr": { "op": "/", "args": [
          { "op": "-", "args": [
            { "op": "index", "args": ["f", { "op": "+", "args": ["i", 1] }, "j"] },
            { "op": "index", "args": ["f", { "op": "-", "args": ["i", 1] }, "j"] } ] },
          { "op": "*", "args": [2, "dx"] } ] } },
      { "op": "faq", "output_idx": ["j"], "args": ["f"],
        "ranges": { "j": { "from": "lat" } },
        "expr": { "op": "/", "args": [
          { "op": "-", "args": [ { "op": "index", "args": ["f", 2, "j"] },
                                 { "op": "index", "args": ["f", 1, "j"] } ] }, "dx" ] } },
      { "op": "faq", "output_idx": ["j"], "args": ["f"],
        "ranges": { "j": { "from": "lat" } },
        "expr": { "op": "/", "args": [
          { "op": "-", "args": [ { "op": "index", "args": ["f", 144, "j"] },
                                 { "op": "index", "args": ["f", 143, "j"] } ] }, "dx" ] } }
    ]
  }
}
```

The first region fills the interior columns (`i ∈ [2,143]`) with the centered difference; the two single-cell faces (`i=1`, `i=144`) hold the one-sided (zero-gradient) difference. The three regions tile the axis, so the discretized derivative is fully defined with its BC and there is nowhere else a boundary condition could live. At the scheme's **minimum admissible extent** the interior region folds **empty** — a metaparameterized `[2, N−1]` (§9.7.6) at `N = 2` folds to `[2, 1]`, contributing no cells while the two faces still tile the axis; this loads cleanly (§4.3.2). Binding **below** the minimum extent folds the region **inverted** (`[2, N−1]` at `N = 1` → `[2, 0]`) and is rejected at load with `makearray_region_inverted` (§4.3.2, §9.6.6) — the rule's stencil cannot exist on that grid, and failing loudly at the binding site is what surfaces the mis-sized instantiation.

**Choosing a scheme = choosing a rule** (central, upwind, WENO, a specific BC). A periodic-BC rule gathers with the `periodic` boundary policy (CONFORMANCE_SPEC §5.5.5) and needs no face overrides; a Dirichlet rule overwrites the faces with the fixed value; a Robin rule overwrites with the solved boundary expression; a rule for a seam shared with another variable overwrites the face with an `index` into that variable. A **compound** scheme (Godunov / WENO / flux-limited) out-ranks the plain per-derivative rule via `priority` (§9.6.3), so it fires on the whole compound before the inner `partial`s are lowered.

**Carrying boundary DATA into the rule: trailing operands on `partial`** (§4.2 "Arity of `D` and `partial`"). Choosing the *rule* fixes the boundary *treatment*, but a Dirichlet / open-inflow closure also needs boundary *values*, and those are per-problem fields, not part of the rule. A `partial` call therefore MAY carry additional operands after `args[0]`:

```json
{ "op": "partial",
  "args": [ { "op": "*", "args": ["Mx", "q"] }, "qbc_w", "qbc_e" ],
  "wrt": "lon" }
```

matched by a rule that binds them as ordinary `args` wildcards and consumes them in its faces:

```json
"ppm_flux_D_lon_mono_inflow_bc": {
  "params": ["q", "U", "qbc_w", "qbc_e"],
  "match": { "op": "partial", "args": [{"op": "*", "args": ["U", "q"]}, "qbc_w", "qbc_e"],
             "wrt": "lon" },
  "body":  { "op": "makearray", "regions": [ /* interior + the two lateral faces */ ],
             "values":  [ /* the faces read `qbc_w` / `qbc_e` */ ] }
}
```

This is still "no boundary-condition declaration anywhere in the format": the closure lives in the rule, and the trailing operands are only the *data* the rule reads, written at the site the derivative is taken so that the rule can bind them structurally. They have no evaluator semantics (`partial` is never evaluated), their count is unbounded, and their meaning is positional and defined solely by the consuming `match`. Because `args` arrays match elementwise at equal length (§9.6.1), a rule written for the bare `partial(U*q, wrt:"lon")` does not fire on the three-operand node and the closed-boundary rule does not fire on the bare one — the closure is part of the rule's identity, and an unmatched node is caught by the ordinary `unlowered_operator` gate rather than silently losing its boundary data. The **structural** time derivative (`wrt:"t"`) admits none of this and stays strictly unary.

**Scoping a rule = constraining or grounding its match** (§9.6.1). A rule that matches only on `(op, wrt)` — or, like a finite-volume `div` rule, on the bare op — fires on *every* such node in the importing component, so two grids each contributing a `div` scheme, or two different schemes on one axis, would otherwise collide. Two orthogonal, fully static selectors close this:

- **Mesh/shape scoping (`where`)**: the rule declares which index sets its operand must be declared over — e.g. an MPAS finite-volume divergence adds `"where": {"F": {"shape": ["edges"]}}`, so it lowers `div` only of edge-fields of its own mesh; a second mesh's rule, constrained to its own (possibly import-renamed) edge set, coexists in the same component with no `priority` arbitration. An unrelated consumer variable that merely reuses an axis *name* from some other grid is not captured unless it is literally declared over that registry entry.
- **Per-variable selection (ground `args`)**: a non-parameter string in an `args` position matches only that exact variable reference, so `{"op": "partial", "args": ["u"], "wrt": "x"}` is the upwind-for-`u` rule and a generic `{"op": "partial", "args": ["f"], "wrt": "x"}` rule (declared alongside, out-ranked via `priority`) carries every other variable — mixed schemes on one axis without touching the engine.

Both selectors filter **before** the §9.6.3 priority/declaration-order selection, and both compose with the `unlowered_operator` gate unchanged: if the only candidate rule for a `partial`/`div` is constraint-excluded (or ground-mismatched), the node is simply not rewritten, the fixpoint converges with the rewrite-target intact, and the pre-evaluation gate rejects it exactly as if no rule had been imported at all. An unsatisfied constraint is never itself an error.

**Continuous operators, discrete definitions** *(esm 2.4.0)*. A finite-volume, finite-element
or finite-difference divergence is a **definition of `div`**, not a different operator; a
one-shot Laplace–Beltrami stencil is a definition of `laplacian`. Which definition applies is
chosen by `where` on the declared shapes of the operands — the grid they are declared on and,
for staggered fields, the staggered index set they live on:

```json
"fv_divergence_cell": {
  "params": ["F"],
  "defines": "div",
  "where": { "F": { "shape": ["edges"] } },
  "body":  { "op": "faq", "...": "sum over the cell's edges of sign * F * dvEdge / areaCell" }
}
```

**Staggered fields live on their own index sets.** A face-centred field is declared over a face
index set, not over the cell set with an advisory tag. Along a **bounded** axis of N cells the
face set has **N+1** points: every cell's flux divergence needs both of its faces, and the two
boundary faces are where the boundary condition acts (a wall's zero normal velocity, an open
boundary's inflow). Along a **periodic** axis it has **N** points: face N+1 is face 1. So
`shape` alone selects the definition: a flux divergence
is `where U: ["i_face", "j"]`, a cell-centred gradient `where f: ["i", "j"]`. The `location`
field of §6 stays advisory and is not read by matching.

**Determinism.** Lowering is the outermost-first, priority-ordered, bounded-fixpoint rewrite of §9.6.3. Two bindings lowering the same file MUST produce byte-identical post-lowering documents — the references firings wrote, the rewritten definition bodies and the names of their variants (§9.6.3 constraint 7, §9.6.4 rule 3) — and therefore byte-identical expansions (or the same non-convergence / `unlowered_operator` rejection).

**A discretization is one body, however often it applies.** A rule that fires at every tracer's `partial(U*q, wrt: "lon")` writes one reference per tracer to the same rule, each binding that tracer's operands; the stencil body exists once in the component's registry and once in the emitted document. A derivative inside a definition body is lowered inside that body, once per instance (§9.6.4 rule 3): a definition applied to many columns lowers its `partial` once.

#### 9.6.9 Validation discharge (reference-preserving)

A document is valid iff `Expand(document)` (§9.6.4 rule 2) is valid. Bindings MUST discharge this **without materializing the full expansion**, re-homing each Option A "run on the expanded form" check as follows. No new diagnostic codes.

| Check / diagnostic | Option A home (pre-0.9.0) | Option B home |
|---|---|---|
| Schema validation | expanded document | the reference-preserving document (references are legal in every Expression position; registry keys are unconstrained in the schema, so dotted names validate — binding resolvers MUST accept them) |
| `operator_unknown_definition`, `operator_bindings_mismatch` | call site, at load | unchanged |
| `operator_recursive_body`, `operator_body_expansion_too_deep` | §9.7.3 registration (then inlined) | §9.7.3 registration (check-only); same codes |
| `makearray_region_inverted`, `makearray_region_out_of_range` | expanded, folded form | registration, on the composed folded body — on a §9.6.4-rule-5 *generic load* of an operator-library file there is no folded body, so bounds still carrying open metaparameter expressions are not checked until they fold at a binding site (§4.3.2, §9.7.6). Sound because region bounds cannot contain definition params — params substitute only in variable-reference and scalar-field positions (§9.6.1), and region bounds are metaparameter expressions (§9.7.6), not strings — so the check is instantiation-independent |
| `index_set_size_negative` | folded index-set registry | unchanged — on a §9.6.4-rule-5 *generic load* of an operator-library file a size still carrying an open metaparameter is not checked until it folds at a binding site (§9.7.6) |
| Units and shape checks | expanded form | per-instantiation, memoized on `(template id, scalar-field values, per-param unit+shape signature)` |
| `unlowered_operator` | pre-evaluation walk of the expanded tree | the same walk on the reference-preserving tree plus each reachable definition body as §9.6.4 rule 3 rewrote it, once per instance; sound because substitution introduces no op that is not in a body or a call site's `bindings` (§9.6.3 constraint 6) |
| `rewrite_rule_nonterminating` | fixpoint | the same bound, applied to the rewrite depth of §9.6.4 rule 3 (counted through bodies, once per instance) |

#### 9.6.10 Authoring for whole-array evaluation (non-normative)

Nothing in this subsection changes what a document *means*. Two spellings of the same discretization always produce the same numbers — that is what §9.6.3's determinism contract requires. They can nonetheless differ enormously in what they *cost*, because a binding is free to evaluate a rule either as whole-array kernels (work proportional to the grid, once per RHS call) or by walking the rule body once per grid cell. The guidance below keeps a rule on the first path.

**Prefer naming a discretization operator as the whole expression of an observed.**

```json
"dqdlon": { "type": "unknown", "shape": ["lon","lat","lev"],
            "expression": { "op": "partial", "wrt": "lon", "args": ["q"] } }
```

and then read `dqdlon` where the derivative is needed, rather than writing the `partial` inline inside a `faq` body and indexing it per cell. A named observed is materialized once over its own box; the inline form asks for a sub-array *per cell of the enclosing `faq`*, which a binding must recognize as loop-invariant before it can hoist it.

**Prefer array-level definition bodies.** A definition whose `body` is array-level arithmetic composes cleanly at every call site. A definition whose body is a per-cell `faq` wrapping an operator re-creates the nested shape one layer down at each site, even where every application is correctly named.

**Why this is guidance and not a requirement.** A nested `faq` whose own `output_idx` (or contracted index) *rebinds* an enclosing index symbol only shadows it: inside the nested body that name denotes the nested `faq`'s own index, so the node does not depend on the enclosing loop and a binding may materialize it once. Bindings are expected to recognize that case, and the common collision — a discretization definition keyed on the grid's index names, inlined inside an equation body keyed on the same names — is exactly it. What remains genuinely per-cell is a nested body that reads an enclosing index it does **not** rebind, e.g. `aggregate[j](u[j] · i)` inside `aggregate[i](…)`: its value differs for every enclosing cell, so it cannot be hoisted at all, and no spelling rule can rescue it.

Bindings that compile rules ahead of evaluation SHOULD report, per solve, which rules they could not compile and why, so that a costly spelling is diagnosable rather than merely slow. In this repository's Rust binding such a rule is not run on a slower evaluator at all: the solve refuses with `compiler_refused_rule`, naming the rule and the reason. The `tape_report` wasm entry point answers which rules the tape cannot compile without integrating, and `cargo run --release --example tape_report -- <model.esm>` does so natively.

#### 9.6.11 Elementwise application over array arguments (normative)

**Positions and roles.** Each occurrence of a parameter in a match-less definition's `body` is in a **value position** or an **array position**. The value positions are those reached from the body's root through: the operands of an elementwise operator (the arithmetic, elementary, comparison, logical and conditional operators and `broadcast`, the operators §4.3.4's alignment rule descends through); the `expr` and `filter` of a `faq` with no output index; and the subscripts of an `index` node (`args[1:]`). The root itself is a value position. Every other operand position is an array position:

- the array operand of an `index` node (`args[0]`);
- every operand of a shape operator (`reshape`, `transpose`, `concat`), of `makearray`, of a `faq` with an output index, and of every other operator not listed above.

A parameter bound into a referenced definition (§9.7.3) occupies the positions of that definition's parameter in its body. A parameter that fills a scalar field or a `ranges` bound (the axis lengths `n`, `nx`, `ny` of `lib/interp.esm`) occupies no operand position and is bound to a literal (§9.6.3 rule 5). A parameter with an occurrence in an array position is **array-role**; every other parameter is **scalar-role**. That includes a parameter the body never names, other than as a binding of a referenced definition's parameter that is itself never named (`a` in `double_b(a, b) = 2 b`, and `c` in `outer(c, d) = 1 + double_b(c, d)`): an array bound to it does not make an application elementwise, because nothing reads it, but when the application is lifted for another argument its binding is read at the cell like every scalar-role binding, so the lifted `faq` body holds no whole array (§4.3.1). Its index sets must then be among the result's, as for an argument read in a value position, or the build rejects it with `array_shape_mismatch`, whether or not the binding expands the reference before the lift. A parameter the body names only in a scalar field or a `ranges` entry (`S` in `"ranges": {"k": {"from": "S"}}`) keeps its binding as written: substitution places it there verbatim, so the lift never reads it at the cell. `validate()` warns about such a parameter when the body names it nowhere (`operator_param_unread`, §9.6.1). Roles are read from the body alone, never from a call site. In `lib/interp.esm`, `table`, `axis`, `axis_x`, `axis_y` and `xs` are array-role, and `x` and `y` are scalar-role. In `lib/geometry.esm`, `ring_a` and `ring_b` are array-role: the definitions read the ring stacks through `index`, so binding arrays to them is not an elementwise application.

**Applications.** This section applies to an `apply_operator` application and to nothing else. Whether an application is elementwise is decided on the application, never on the shape of what it expands to. A shaped variable an author reads by bare name in a `faq` body or an `index` subscript, with no definition application at that site, is not an application and is never given an elementwise meaning here. A binding that expands definition references at load (§9.6.4), at the root or at a mount (§4.7), keeps with each expansion the fact that it came from an application, and decides this section on it exactly as on the reference.

An application whose array-valued arguments are read only in array positions denotes its expansion (§9.6.4 rule 2). When it reads an **array-valued** argument in a value position, the application is **elementwise**. It denotes the array whose element at each index tuple is the expansion with that argument read at that tuple in each of its value positions. In its array positions an argument is passed whole, and a scalar argument is passed unchanged. Each element is evaluated exactly as the scalar application at that element's argument values, reductions and gathers in the body's own order, so it is bit-identical to it. `linear(table, axis, lev, n)` with `lev` over `[lev]` is therefore `linear(table, axis, lev[k], n)` at each `k`, bit for bit.

Whether an argument is array-valued is decided on the **flattened** system (§10.7), after coupling. A parameter the component declares as a scalar that a `variable_map` binds to a shaped variable is array-valued there. An application that reads it is elementwise even though the component, read alone, applies the definition to a scalar. This is the case of a 0-D physics component (a scavenging rate, a photolysis lookup) coupled to a gridded host.

**Several array arguments.** The array-valued arguments read in value positions, together with every other array operand of the elementwise expression the application sits in, follow §4.3.4 broadcast compatibility over their declared index sets:

- The result's index sets are those of the equation's target when the target declares a `shape`. Otherwise they are the union of the operands' index sets, in order of first appearance (§4.3.4, "An undeclared result takes the union").
- Each argument supplies the axes it names and replicates along the rest. A `[lev]` column argument and a `[lon, lat, lev]` field therefore agree, the column replicating over `lon` and `lat`, and `bilinear` with `x` and `y` over the same index sets reads both at the same element.
- Arguments on disjoint index sets (`[x]` and `[y]`) give the outer product over the union. An argument naming an index set the target's declared shape lacks, or one whose index sets would put one name on two axes, has no elementwise result and MUST be rejected with `array_shape_mismatch`.

**When the shape checks run.** An argument's shape is known only on the flattened system, so `array_shape_mismatch` for an elementwise application MUST be decided at build, by every evaluating binding, on the flattened system. This is an explicit exception to §4.3.4's rule that a shape mismatch is decided at validation time: `validate()` reads a component alone, where a coupled argument still has its declared scalar shape, and does not decide it.

**Anonymous arrays.** An argument read in a value position MUST be a scalar or an array over declared index sets: a variable whose `shape` is declared, inferred (§4.3.4) or given by coupling, a `faq` whose every output index ranges a declared index set, or an elementwise expression of these. Such a `faq` names its index sets (§4.3.4 rule 2), so it is an array-valued argument exactly as a variable declared over them is: giving the array a name first changes nothing, and the application that reads it is elementwise. This includes a `faq` that an argument's own definition computes, as `arr(v)` does in `half(arr(v))`. An anonymous array (a `const` array literal, a `reshape` result, a `faq` with an output index over an inline interval) read in a value position of an application has no index sets, so nothing says which element each cell reads; every evaluating binding MUST reject it at build with `array_shape_mismatch`. A `faq` over an inline interval is anonymous whatever the interval holds: all of an index set (`[1, 3]` where `lev` has three elements), part of it (`[1, 2]`), or every other element (`[1, 2, 3]`), and also when its other output indices do range index sets (§4.3.4 rule 2). Ranging the index over the set, `{"from": "lev"}`, makes it an array argument. A literal array that the definition's own body holds is not an argument: the application denotes its expansion, so for a `prof` with no parameters and the body `[[7]]`, `2 * prof()` means `2 * [[7]]`, whose operand is placed by position and repeats (§4.3.4 rule 2). Nor is a `faq` that the body itself computes: it does not make the application elementwise. When the equation is lifted for another reason, that `faq` is an array operand like any other and is read at the cell, because the lifted body is a scalar at each cell (§4.3.1).

**Realization (normative for evaluating bindings).** A binding evaluates an elementwise application at build, after flatten, by **lifting** the equation `x = rhs` that holds it, where the application sits in elementwise position of `rhs`: `rhs` itself, or an operand reached from it through elementwise operators and closed-function arguments taken per element. `rhs` becomes a `faq` whose `output_idx` ranges over the result's index sets (`{"from": <set>}`). Its body is `rhs` read at the cell, and **the lift never writes an expansion**: every bare shaped read in elementwise position of `rhs` is gathered at the cell, aligned by index-set name (`index(lev, ℓ)`), and every application keeps its reference, with each binding read at the cell by its parameter's role. A binding for a scalar-role parameter is read at the cell — its bare shaped reads in value positions gathered, `{"x": "lev"}` becoming `{"x": index(lev, ℓ)}` — and a binding for an array-role parameter stays whole. Because a reference denotes its expansion and substitution puts the gathered binding at each of the parameter's value positions, `Expand` of the lifted equation is the lift as earlier revisions wrote it, with each array-valued argument gathered in each of its value positions and passed whole in its array positions; the `flatten_wire` goldens, which are compared after `Expand`, are unchanged. **A mixed parameter** — one the body reads in a value position and also in an array position (eleven definitions in the 2026-11 corpus) — bound to an array-valued argument cannot be gathered and whole in one binding. The lift then re-points the reference to the definition's **cellwise variant** for the set of such parameters: an entry named `<name>.cellwise<k>`, numbered and named like the variants of §9.6.4 rule 3, whose `params` are the definition's plus, for each such parameter `p`, a fresh parameter `p_cell` (`_` appended until it names no parameter of the definition and no name its body reads), which replaces `p` in each of `p`'s value positions, through the references the body makes (each re-pointed to its own cellwise variant); the reference binds `p` whole and `p_cell` read at the cell. **An array the definition computes**, a `faq` over declared index sets in a value position of its body, is read at the cell too (§4.3.4 rule 1). A reference whose value is such an array is gathered as a whole, `index(arr(v), ℓ)`. Where the body combines the array with something else, as `x + faq[l](…)` does, the cellwise variant reads it: after the `p_cell` parameters it takes one fresh parameter `<set>_at` (made fresh as `p_cell` is) for each index set of those arrays, in name order, reads each array at the parameters of its index sets, and the reference binds each to the loop over that set. Whether an application is elementwise, and each parameter's role, are decided once per definition instance from the body (§9.6.4 rule 3), never by expanding it. A variable declared without a `shape` that the lift defines takes the result's index sets. An equation with no elementwise application in elementwise position is left as written; an application elsewhere (inside a `faq` body or an `index` subscript the author wrote) denotes its expansion. Any check that refuses a bare shaped read inside a `faq` body runs after this lift, on the lifted equations. A differential equation `D(x) = rhs` is lifted as a definition is, over the index sets the state `x` declares, so `D(u) = half(u)` with `u` over `[x]` is evaluated once per element. A state with no declared `shape` gets none from this lift; whether it is spread over a grid is the pointwise lift's decision (esm-libraries-spec §4.7.5). Fixtures: `tests/conformance/template_array_args/` (inline tests, every element against the scalar application at tolerance 0); `tests/conformance/template_array_args/coupled/` (the coupled case).

**A flattened system keeps its applications' meaning on the wire (normative).** A consumer that splits a flattened system into derived documents writes its equations out and reads them back through `load`. It SHOULD write surviving references as references, carrying into each derived document the entries of the flattened registry its references reach (esm-libraries-spec §4.7.5), so that nothing is inlined on the wire either. A consumer that expands them instead reads back expansions that are no longer applications: whether one came from an application is load provenance, and no document carries it. Unlifted, such an expansion would read the array by bare name inside the definition's `faq` body, which is `faq_bare_array_operand` (§4.3.1). Every binding's flatten MUST therefore write the lift above into the flattened equations themselves, after coupling, so that the flattened system and its wire form denote the same system and the build's lift finds nothing left to do. A field initial condition `ic(x) = rhs` (§11.4.1) and a differential equation `D(x) = rhs` are lifted the same way, over the index sets `x` declares. A variable declared `shape: []` is a scalar (§4.3.1) and its equation is never lifted. The lifted body keeps every reference, as above; nothing is expanded. The loop symbols are `_p0, _p1, …` in the order of the result's index sets, each prefixed with one more `_` until none is a name the expanded right-hand side reads or binds, in any field: a variable it reads, a loop symbol, `ranges` key, `of` parent, integral `var`, `wrt`, `dim`, `arg`, or `table_lookup` axis name. A binding computes that set without expanding: the names the right-hand side reads or binds outside references, including inside `bindings`, plus, for each definition the right-hand side reaches, the names its body reads or binds other than its `params` (memoized per definition). This is exactly the set of names of the expansion, so the loop symbols, and with them the bytes of the lifted equation, are the same in every binding and the same as under earlier revisions. The lift changes no declaration (esm-libraries-spec §4.7.5): a variable declared without a `shape` keeps none, and the build gives it the index sets its `faq` definition ranges over, as it does any variable so defined. A lifted equation's contributions collapse into the one `faq`, their origins united. When the lift refuses any right-hand side, flatten leaves every equation and initial condition as written, for the build to refuse with `array_shape_mismatch`. Fixtures: `tests/conformance/flatten_wire/` (the flattened, serialized form, byte for byte).

#### 9.6.12 One operator type (normative)

> **New at 2.4.0.** This subsection replaces three earlier notions — the open
> rewrite-target tier with its user ops, the rewrite-target sugar, and expression templates —
> with one: the **defined operator**, given by its **definitions**. Terminology: earlier revisions
> called a definition an *expression template*, its block `expression_templates` and its
> reference `apply_expression_template`; this text says *definition*, `operators` and
> `apply_operator` throughout. A *rule* is a definition with a `match`; a *rewrite-target* is
> an unresolved call of a defined operator.

**Terminology: core operators and defined operators.** The two kinds of `op` are named apart.
A **core operator** (core op) is one of the closed set §4.2 lists — arithmetic, comparisons,
elementary functions, `ifelse`, `D`, `ic`, the array and query ops — which every binding's
evaluator implements and which only a spec revision changes. A **defined operator** is every
other operator: it has no evaluator and means what its definitions in scope say. `partial` and
`integral` are defined operators whose call shapes and unit expressions §4.2 fixes. The block
that holds definitions keeps the name `operators`; its entries define defined operators, never
core ones. Where this specification says "operator" without qualification in the context of
definitions, calls and placeholders, it means a defined operator.

**Defined operators and definitions.** Every `op` string that is not a core op (§4.2) and not
removed names a **defined operator**. Every entry of an `operators` block (§9.6.1) — in a
component, or in an operator-library file the component imports (§9.7) — is a **definition**
of exactly one defined operator, the one its `defines` field names (§9.6.1; inferred when absent, so every entry an
earlier document wrote keeps its meaning). A definition carries `params` and a `body`, and
optionally `match`, `where`, `priority` and a unit expression `units`. **Several definitions may
share a defined operator's name**, in one file (under distinct keys) and across the files a
component imports; there is no separate declaration of a defined operator and no distinction
between one with definitions and an "abstract" one.

**Core names are reserved.** A definition whose `defines` — written, or inferred as §9.6.1
states — is the name of a core op is rejected at load with `operator_defines_core_op`, naming
the definition and the core op: an entry keyed `exp` with no `match`, and an entry writing
`"defines": "exp"`, are both refused, wherever they are declared (a component, or an
operator-library file the component imports). A core op's meaning is fixed by §4.2 and cannot be
overridden, and a call of a core op is never resolved to a definition. The one exception is
unchanged: a rule whose `match` is rooted at a core op (a compound pattern such as
`sqrt(… + …)`) defines no callable name, and its `defines`, written or inferred, is provenance
only, so it is not checked; nor is a `reference_only` definition (§9.6.1), which no call
reaches. Because of this rule, a later revision of this specification that
adds a core op turns every existing definition of that name into a loud load error, never into a
silent change of meaning.

**Calls.** A call `{"op": N, "args": [...], …}` of a defined operator is resolved by the §9.6.3
fixpoint: at the call the engine collects the definitions eligible there (§9.6.3 constraint 2 —
a `match` that matches the call, or no `match` and the call's operands bound to `params` in
order), keeps those whose `where` holds, and selects one by `priority`, then the nearest owner,
then a `where` before none, then declaration order (§9.7.4). The call is replaced by a reference to the selected
definition (§9.6.3 constraint 7). Nothing is inlined: after load every resolved call is an
`apply_operator` reference to a definition, rewritten inside its body once per instance (§9.6.4
rule 3), and an evaluator meets nothing else.

**Overriding** is one more definition: one whose `where` is narrower (it is preferred at equal
`priority` to an unscoped one) or whose `priority` is higher. A model overrides a library's
definition of a defined operator for its own grid by adding a definition, never by editing the
library.

**Compound patterns.** A definition whose `match` is built from several operators, core or defined, — a
Hamilton–Jacobi norm `sqrt(partial(u, wrt: x)^2 + partial(u, wrt: y)^2)`, a sum of two
derivatives — fires on that whole shape, as before; outermost-first selection gives it the
shape before the inner calls are resolved. Such a definition defines no callable name (§9.6.1
`defines`).

**Arity (an error at load).** When definitions of `N` are in scope and none of them takes the
number of operands a call of `N` carries — a definition's count is its `params` when it has no
`match`, and the operand count of its pattern's root otherwise; a `reference_only` definition
(§9.6.1) counts for no operator — the call is
`operator_arity_mismatch` at load, naming the call and the counts in scope. With no definition of
`N` in scope the call is a placeholder (below), whatever its arity. The check runs wherever the
fixpoint runs, with the scope it runs with: a component loaded on its own sees its own and its
imported definitions, not those a test or an assembly injects (§9.7.10).

**Placeholders.** A call of a name with no definition in scope is legal. It loads, validates
and round-trips unchanged — the discretization-agnostic component of §6.6.6, the test input
`input_T()` that an injected library defines per test (§9.7.10). Its unit is UNDETERMINABLE
(§4.8.3). It is an error only if evaluated: `unlowered_operator` (§9.6.3 constraint 6), whose
message lists every definition of the defined operator in scope and why it was not eligible.
The definitions in scope at evaluation are those the evaluated document still holds: emit and
flatten keep only the definitions a reference reaches (§9.6.4 rules 5 and 7), so after either a
definition no reference reached — a rule its `where` excluded at every call, say — is no longer
there to list. The message then lists the definitions that survive and says that unreferenced
definitions were removed; it is not an error that it cannot name them.

**Units.** A call's unit is the unit expression of the definition it resolves to, evaluated
from the units of what the call binds, without evaluating the body (§4.8.3, §9.6.1 `units`).
Selection is static (§9.6.3: patterns, declared shapes, `priority`, declaration order), so which
definition a call resolves to, and with it the call's unit, is always known at load. A call that
no definition in scope matches has no unit to give and is an error if evaluated
(`unlowered_operator`); a placeholder — a name with no definitions in scope — has an
UNDETERMINABLE unit. A
definition without a unit expression has its body's unit, inferred statically per instance. When
a definition has both and they disagree at a call, a checker reports `definition_unit_mismatch`:
an **error** when the body's unit is determinable, a **warning** when it is not (a stencil whose
spacing is built from bare-integer metaparameters). A call carries no `units` of its own.
`partial` and `integral` are the exception that needs no definition: §4.2 fixes their unit
expressions with their call shapes, so their calls have a unit even unresolved, and every
definition of them is checked against it. Any other call with no definition in scope has an
UNDETERMINABLE unit.

**The spatial derivative and the standard names.** `partial` (§4.2) and `integral` are
defined operators, not core ops: names whose call shapes and unit expressions this specification fixes — `partial`'s axis field
`wrt`, its trailing operands and `[f]/[wrt]`; `integral`'s `var`, `lower`, `upper` and
`[f]·[var]` — and for which it ships no definition (nor any entry without a body: the fixed facts
are part of §4.2, not of an `operators` block).
`grad`, `div`, `laplacian` and `curl` are names whose meaning a library documents (§9.8.5); this
format fixes nothing about them. All six are placeholders until a definition is in scope.

**Provenance.** A definition records the defined operator it defines (`defines`); emit writes it
on every materialized definition, so a consumer of a loaded, emitted or flattened document can
say which defined operator each reference resolved (a term is "`partial` along `lev`"), however the
definition's key was renamed on import.

**Old names (no refusal).** A loader reads `expression_templates` as `operators` and
`expression_template_imports` as `operator_imports` (warning `deprecated_field`), and the op
`apply_expression_template` as `apply_operator` (warning `deprecated_op`), at the wire boundary
on every document a load touches. Emit writes only the new names. Diagnostic codes named after templates are renamed, and
each old code is an alias of its new one (§9.6.6, "Renamed codes").

### 9.7 Operator libraries, cross-file imports, and metaparameters

This section makes `operators` shareable across files and components, and makes structurally integer sites (index-set sizes, dense ranges, region bounds) parameterizable at load. All resolution happens at load, before validation and before the §9.6.3 fixpoint — the engine, its determinism contract, and the `unlowered_operator` gate are untouched. Motivation and design history: `docs/content/rfcs/template-library-imports.md`.

#### 9.7.1 Operator-library files

An **operator-library file** is a valid ESM document (`esm`, `metadata`) whose payload is top-level `operators` (required; since 2.4.0 it MAY be empty — a documentation library such as `lib/vector_calculus.esm` (§9.8.5) defines nothing and imports as a no-op), plus optionally top-level `index_sets`, `metaparameters` (§9.7.6), and `operator_imports` (libraries may layer on other libraries). It MUST NOT declare `models`, `reaction_systems`, `data_sources`, `coupling`, or `domain`; a document that carries top-level `operators` beside any of these is rejected at load with `operator_library_illegal_payload` — the block would be visible to no component (§9.6.3 constraint 4), so it is refused rather than silently ignored. Purity keeps the two reference mechanisms disjoint: a §4.7 subsystem file is never importable as a library (`operator_import_not_library`), and a library file is never includable as a subsystem (`subsystem_ref_is_operator_library`). This file kind is also the one that selects the **generic** load mode of §9.6.4 rule 5: a library loaded as the root with no loader-API metaparameter bindings (an empty binding set and an absent one being the same signal — §9.6.4 rule 5) keeps its metaparameters open and its structural integer sites symbolic, and round-trips to itself; loaded through an import edge, or with a non-empty binding set, it instantiates and folds like any other document.

#### 9.7.2 The `operator_imports` field

An **ordered array** appearing (i) inside a `model` or `reaction_system`, or (ii) at the top level of a library file. An inline subsystem, at any depth, is a `model` or `reaction_system` for this purpose: its `operator_imports` MUST resolve exactly as a component's do, and are visible in that subsystem and below it (§9.6.3 constraint 4), and its imported `index_sets` and open metaparameters join the document's registries. On a `{ref}` entry the field is an injection instead (§9.7.10). Each entry:

| Field | Required | Meaning |
|---|---|---|
| `ref` | ✓ | Path, URL or standard-library ref (`esm:std/<file>.esm`, §4.7) of an operator-library file. Reference format and resolution timing are §4.7's, verbatim: relative paths resolve against the referencing file's directory — for a URL-loaded library, against its URL directory by URL joining; resolution happens at load, before validation; cycle detection over canonical paths, with URL identity canonicalized (dot segments removed, relative spellings joined) (`operator_import_cycle`). A `ref` that fails to load or parse is `operator_import_unresolved`. A standard-library ref resolves to the binding's bundled copy of `lib/` in every binding, its cycle identity is its `esm:std/<file>` string, and an unknown name under the `esm:` scheme is `operator_import_unresolved`. URL refs are an OPTIONAL binding capability (§4.7): a binding without remote support MUST reject them with `operator_import_unresolved`. |
| `only` | | Array of definition names to import; absent = all. Naming a definition the target does not declare is `operator_import_unknown_name`. `only` filters visibility for the importer — the target file's own internal wiring resolves in its own scope first. From `esm: 0.9.0` (uninlined bodies, §9.7.3), the kept definitions' transitive body-reference closure is **carried** with them into the importer's registry — required so surviving references resolve (§9.6.4) — and carried entries participate in §9.7.4 dedup/conflict checks exactly like ordinary imports. |
| `bindings` | | Object binding the target document's open metaparameters to integers (§9.7.6). Binding a name the target neither declares nor re-exports is `operator_import_unknown_name` (§9.7.6). |
| `prefix` | | Namespace prefix (§9.7.7): every surviving exported name — definitions after `only`, index sets, metaparameters still open after this edge's `bindings` — without an explicit `rename` entry is renamed to `<prefix>.<name>`, transitively through the imported declarations. Grammar: dotted identifier, else `operator_import_rename_invalid`. |
| `rename` | | Explicit per-name renames, exported name → importer-visible name; entries override `prefix` (§9.7.7). A key that names nothing the target exports at this edge is `operator_import_rename_unknown_name`; targets are dotted identifiers; post-rename collisions are `operator_import_rename_collision`. |
| `rebind` | | Free-name rebinding map, free name → replacement variable name (§9.7.7): rewrites free variable names occurring in the imported definition bodies/matches and in ragged index-set `offsets`/`values` keyed factors (e.g. `areaCell` → `meshA.areaCell`). A key that does not occur free in the surviving declarations is `operator_import_rebind_unknown_name`. |

#### 9.7.3 Registration-time body checking

A definition `body` MAY contain `apply_operator` nodes referencing other definitions that are **in scope** (declared locally or imported) and **match-less**. After the effective sequence (§9.7.4) is fixed and before the §9.6.3 fixpoint runs, the loader builds the body-reference graph, rejects cycles (`operator_recursive_body`), and chains deeper than `MAX_TEMPLATE_EXPANSION_DEPTH = 64` templates (`operator_body_expansion_too_deep`). The bound equals `MAX_REWRITE_PASSES` (§9.6.3) on purpose: there is one nesting limit. A rewrite of depth `d` (§9.6.4 rule 3) leaves a body-reference chain `d` templates deep, so every document the rewriter accepts also reloads once emitted with its references; with a smaller body bound, a document could load and then fail to load from its own emitted form. Bodies are **not** inlined (from `esm: 0.9.0`; pre-0.9.0 loaders inlined here in topological order — substitution is confluent, so the result was order-independent). Because nothing inlines at a library boundary anymore, the depth bound is measured on the **full merged cross-file reference graph**: a chain deeper than 64 across files is rejected even though each file's local chain is shallow (under Option A each library's own composition closed its bodies at its edge, resetting the count — a deliberate, corner-case-only behavioral change of 0.9.0). A reference in a body denotes its expansion exactly as at any other site (§9.6.4 rule 2). `match` patterns MUST NOT contain `apply_operator` nodes (`operator_invalid_definition`).

#### 9.7.4 Effective declaration order

The §9.6.3 tie-break order with imports is the **depth-first post-order over the import DAG**: the effective sequence of a component (or library file) is, for each entry of its `operator_imports` in array order, the imported file's effective sequence; then its own declarations in declaration order. Deep-equal duplicates arriving via diamond imports deduplicate at first occurrence; a same-name collision with non-deep-equal definitions — import/import or import/local — is `operator_import_name_conflict`. The engine never infers precedence across libraries: inter-library precedence is stated with explicit `priority`; the effective sequence only breaks exact ties.

Renaming (§9.7.7) applies per edge **before** this merge, so the effective sequence and its dedup/conflict checks operate on post-rename names and post-rebind definitions: the same file imported under different renames contributes **distinct registrations** (there is no deep-equal dedup *across* renames — that is the point; two instances of one library coexist), each entering the sequence at its own edge's position; edges identical in `ref`, instantiation, and renames/rebinds still produce deep-equal definitions and dedupe at first occurrence as before. A renamed `match`-rule instance keeps its authored `priority`; when two instances' patterns still match the same node (a pattern that mentions no renamed name), the earlier edge wins exact ties by this order (§9.7.7).

#### 9.7.5 `index_sets` merge

An imported file's top-level `index_sets` merge into the importing **document's** document-scoped registry, after metaparameter instantiation and after any edge renaming (§9.7.7) — i.e. under their **post-rename** names, with any rebound keyed factors already rewritten. This lets a grid library file own its axes: a consuming model's variables are shaped over the merged names without redeclaring them — and lets two instances of one grid family coexist as, e.g., `fine.x` and `coarse.x`. Deep-equal redeclaration is idempotent; a non-equal collision is `operator_import_index_set_conflict`. A §4.7 subsystem reference edge merges the referenced file's top-level `index_sets` the same way, with its own diagnostic (`subsystem_index_set_conflict`, §4.7) and its own edge-level renaming field (`index_set_rename`, §4.7 "Mount-edge index-set renaming") — the mount-edge counterpart of this section's `prefix`/`rename`, restricted to index sets because they are the only declaration kind a mount contributes to the document registry.

An imported file's `enums` block does **not** merge (§9.3). The library resolves its own `enum` ops before its definitions cross the edge: each `enum` op in one of the library's own definition bodies is lowered against the library's block, and for each call those bodies make to a definition that can still produce an `enum` op, the called definition's body is lowered against the same block for that call's instance (§9.6.4 rule 3), without expanding the call. An op still spelled with one of the calling definition's `params` resolves at the importer's call site. What reaches the importer is the definitions, not the enums they used. A library definition whose own call was lowered this way reaches the importer with that call re-pointed to the lowered body (in place, or as a `<name>.variant<k>` entry), and the importer's references to it survive load uninlined (§9.6.4 rules 1–3).

#### 9.7.6 Load-time metaparameters

A top-level `metaparameters` object declares document-scoped named integers:

```json
"metaparameters": {
  "NLON": { "type": "integer", "default": 144, "description": "zonal cell count" },
  "NLAT": { "type": "integer", "default": 91 }
}
```

`type` is required and MUST be `"integer"` (the only kind). A metaparameter name MUST NOT collide with any variable, parameter, species, or index-set name visible in the document, nor with any **loop symbol** in it — a `ranges` key or `output_idx` entry of any Expression node (the §4.9.1.1 binder definition `reserved_index_symbol` uses), in the document's expressions, its own definitions, and imported definitions (`metaparameter_name_conflict`); there is no shadowing. Loop symbols are covered because a field rule cannot protect them: inside the node that binds `i`, a bare `"i"` in the body is both the loop symbol and the spelling of a metaparameter `i`, and substitution would silently turn the loop into a constant index. An imported library is checked in its own scope, before an edge's `bindings` instantiate it, so closing the name at the edge does not bypass the check.

**Admissible sites.** A *metaparameter expression* is an integer literal, a declared metaparameter name, or `{"op": <"+"|"-"|"*"|"/">, "args": [...]}` over metaparameter expressions (unary `-` allowed). Metaparameter expressions are admissible wherever the schema previously required a bare integer in a structural position: `index_sets.<name>.size` (interval kind), `faq` dense `ranges` tuple entries, `makearray` `regions` bound pairs, **and as an import-edge / subsystem-edge binding VALUE** (`operator_imports[k].bindings` / a §4.7 subsystem-ref `bindings`, below). A `data`-update `select` axis `range` bound (`start`, `stop`, `step`, §8.9) MAY also be a bare string naming a metaparameter: it is substituted with the metaparameter's closed value, exactly like an expression position, so a prefix such as `W[0:N_SRC]` follows a loader-API or edge binding of `N_SRC` rather than only its `default`. These sites fold to concrete integers at load with exact **signed** 64-bit integer arithmetic (range −2⁶³ … 2⁶³−1); `/` MUST divide exactly, and overflow is an error (`metaparameter_type_error`): an operand or intermediate result outside that range, `-(−2⁶³)` included, is overflow. A binding value's free names resolve in the **importing** document's metaparameter scope, so a child metaparameter may be *derived* from the importer's — e.g. a regridder mounted with `{"NTGT": {"op": "*", "args": ["NX", "NY"]}}` closes its target-cell count from the fire grid's `NX`/`NY` in one edge, which import renaming (name→name, §9.7.7) cannot express. In ordinary **expression positions**, a metaparameter name appears as a bare string (the variable-reference surface syntax) and is substituted as an integer literal at load; no folding happens in expression positions — `{"op": "/", "args": [360, "NLON"]}` becomes `{"op": "/", "args": [360, 144]}` and stays an AST division.

**Index-set size (normative).** The `size` of an `interval` index set, written or folded, MUST NOT be negative: a negative integer is rejected at load with `index_set_size_negative`, reported at the JSON Pointer of the `size` (`/index_sets/<name>/size`). A size of 0 is legal: the set has no members, an array over it has no elements, and a `faq` ranging over it contributes nothing. The rule holds for every registry a load builds, so it covers an imported library's or a mounted document's index sets under the values its edge binds. A size that still carries an open metaparameter — on a §9.6.4-rule-5 generic load, or in a mounted document whose axis the mounting document closes (§4.7) — MUST NOT be refused before it folds at a binding site. A document with several negative sizes reports one of them.

**What is NOT an expression position (normative).** Substitution is per-FIELD, not per-node: a structural string field of an Expression node holds a *name*, not a reference to a value, and MUST be copied verbatim even when a bound metaparameter spells it exactly. Four families of field are structural in this sense. (i) The **axis-naming scalars** — `wrt`, `dim` (§4.9.1), and `integral`'s integration variable `var` (§4.2), the same three the §9.7.7 rename walk rewrites through the index-set rename map — name a spatial coordinate, so with `x` bound to 3 the node `{"op": "grad", "args": ["x"], "dim": "x"}` MUST become `{"op": "grad", "args": [3], "dim": "x"}`: the `args` occurrence folds and the `dim` occurrence does not. (ii) The **node-header fields** `op`, `id` and `expect_cadence` describe the node itself rather than parameterizing whatever operator it carries; an operator NAME is not an expression position, so with `max` bound to 3 the node `{"op": "max", "args": ["k", "max"]}` MUST become `{"op": "max", "args": ["k", 3]}` — substituting the `op` slot yields a document that is not an Expression at all. (iii) The **op-parameterizing registry fields** — `reduce`, `semiring`, `fn`, `side`, `attrs`, `members` and `from_faq` — are closed-registry ids, literal enums, or (for `attrs`) named scalar attributes of an open rewrite-target op mirroring the fixed `dim`/`side`/`wrt`/`var` slots. They too hold names rather than values, so `{"op": "faq", "reduce": "max", …}` MUST keep `"reduce": "max"` while any `"max"` in its `expr` folds to 3. A `where` match-scoping block is likewise structural (§9.6.1). (iv) The **loop-symbol, reference, enum, unit and free-text fields** hold names or text wherever they appear: the loop symbols and bound index names of a `faq` node (`on`, `syms`, `output_idx`, and a dependent range's `of`), ids (`id`, `handler_id`), references to files, components, data sources and data columns (`ref`, `model`, `reaction_system`, `source`, `file_variable`, `path`, and the import-edge vocabulary `only`, `prefix`, `rename`, `rebind`, `index_set_rename`, `lift_over`), closed enums (`type`, `kind`, `system_kind`, `direction`, `hook`, `root_find`, `element_type`, `scale`, `format`, `unmapped`), units (`units`, `default_units` — unit symbols such as `m`, `s` and `K` are valid identifiers), free text (`name`, `description`, `label`, `location`, `notes`, `citation`, `doi`, `url`, `_comment`), and the declaration vocabulary of definitions and documents (`defines`, `params`, `metaparameters`, `operator_imports`, `url_substitutions`, `metadata`). With `row_id` bound to 22 — a data-column name, which the collision check does not cover — the join clause `{"on": [["row_id", "row_id"]], "syms": ["i", "j"]}` MUST stay as written; substituting it yields `{"on": [[22, 22]], "syms": ["i", "j"]}`, which is not schema-valid. (A metaparameter cannot spell a loop symbol in `syms`, `arg` or `output_idx` at all, by the collision rule above; those fields are structural regardless.) The one structural-looking field that IS an expression position is an `integral` `lower`/`upper` bound (§4.2), which substitutes like any other. This asymmetry is easy to miss because a metaparameter may not collide with a visible variable, parameter, species, or index-set name — but a `dim` value names a coordinate *structurally* (§4.9.1 clause ii), with no `index_sets` entry required, and an operator name, a reduction/semiring id, a loop symbol, a unit symbol or an enum value is in no namespace the collision check covers at all, so all four rules are reachable in a legal document.

**The structural key set is derived, not hand-maintained (normative).** A binding decides structural-ness by an object key's NAME, so the set it holds MUST equal `skip_keys` in `tests/metaparameter_substitution/field_classification.json`. The file is authoritative: the four families above describe it and do not define it. That file classifies every string-capable property of `esm-schema.json` as substituted or structural; a key is structural when some property under it that substitution can reach is structural and none is a live substitution site (a property naming a variable, parameter, species or index set counts as neither, since the collision check makes substituting it a no-op). `scripts/check-metaparameter-substitution-fields.py` fails when a schema property is unclassified, so a field added to the schema cannot be substituted by default. **A map key is a declared name, not a field.** In an object keyed by author-chosen names — the `name_keyed_map_keys` of the same file: `variables`, `species`, `parameters`, `guesses`, `subsystems`, `operators`, `ranges`, `axes`, `bindings`, `config`, `coords`, `initial_conditions`, `parameter_overrides`, `pinned_coords`, `map` — the entry names are never compared against the structural key set, so a variable named `source` or `type` has its `guesses` entry substituted like any other expression, and a definition parameter named `label` has its `bindings` value substituted. A key that is both (`where`, `rename`, `rebind`, `index_set_rename`) is structural and copied whole. The §9.7.7 import-edge rename walk, and the free-name inventory a `rebind` key is checked against, follow the same rule: a `ranges` entry spelled `dim` still has its `from` renamed, and an apply-node `bindings` entry spelled `units` is a variable-reference position like any other entry.

**Binding sites and value flow.** Bindings flow down the reference DAG; open metaparameters flow up:

1. **Import edge** — `operator_imports[k].bindings` closes the named metaparameters of the imported document; the imported subtree is instantiated with those values before its definitions and index sets enter the importer's scope. A binding value is a metaparameter expression (above); because the importer's own metaparameters are not yet closed at edge time (innermost-first, "Ordering within load" below), a value carrying open importer names is substituted **symbolically** into the child and **folds when the importing document closes** — the same deferred fold that leaves an open index-set size symbolic until its binding site.
2. **Re-export** — metaparameters left unbound at an edge are inherited into the importing document's own metaparameter scope (deep-equal declarations dedupe; conflicts are `operator_import_name_conflict`), so binding once at the top of a chain reaches the grid file at the bottom.
3. **Subsystem edge** — a §4.7 `{"ref": …}` reference MAY carry the same `bindings` field, closing the referenced document's metaparameters (e.g. a convergence wrapper instantiating a problem file at a given size, or a regridder deriving `NTGT` from the mount's `NX`/`NY`). A subsystem ref is resolved as a **complete document at the mount**, so — unlike an import edge — its binding VALUES cannot be carried symbolically: each folds **immediately** against the mounting document's already-closed metaparameter environment (the mounting document closes its own metaparameters before its refs resolve, "Ordering within load"). Consequently a subsystem-edge binding value's free names MUST already be closed in the mounting scope. What that edge close makes concrete is every structural site the leaf can close — i.e. every name the leaf DECLARES or re-exports, closed by this edge's `bindings`, then the loader-API backfill, then the leaf's own defaults; a name the leaf declares that is still open after all three is `metaparameter_unbound`, raised at this edge, since nothing upstream may close it. A structural site naming something the leaf has no way to bind is **not** an error at the edge: it stays symbolic and is closed by the mounting document, which is site 5's re-export rule applied to the site rather than to the name (§4.7 "Index-set merge").
4. **Loader API** — hosts MAY bind, at load, a metaparameter the root document declares or re-exports, **or one declared by a document the root MOUNTS** (§4.7, at either mount form, transitively through the mount DAG). The second case is what a discovered `extent` (§8.9.4) needs: the axis and the metaparameter sizing it belong to the leaf that owns the logic, while the `data_sources` entry belongs to the assembly that owns the data, and those are routinely different files. A name of this second kind is CONSUMED at the root — it closes nothing in the root's own scope, because the mount edge forwards it into the leaf's close (site 3) for the names the leaf declares. Requiring the root to RESTATE such a name instead would make every assembly carry a second, identical `metaparameters` block that configures nothing.
5. **Defaults, last** — at the **root document's** metaparameter close, after API bindings, a still-open metaparameter takes its `default`; one with no default is `metaparameter_unbound`. An edge binding need not be total: a metaparameter an edge (site 1) leaves unbound is not an error at that edge — it re-exports upward by site 2 and is closed at some enclosing document's close, by the loader API, or here. **This site does not run on the §9.6.4-rule-5 *generic load*** — an operator-library file (§9.7.1) loaded as the root with no loader-API bindings — where the metaparameters stay open by design and an open one is not `metaparameter_unbound`, whether or not it declares a `default`. A library MAY therefore declare a metaparameter with **no** `default`: it loads and round-trips standalone with the name still open, and is closed by whoever imports it (or by an importer further up the chain, site 2). Only if it is still open at a *non-library* root document's close is it `metaparameter_unbound`.

**Binding an unknown name is an error.** At every binding site that names metaparameters — an import edge's `bindings` (site 1), a subsystem edge's `bindings` (site 3), or the loader API (site 4) — naming a metaparameter the target document neither declares nor re-exports raises `operator_import_unknown_name` (§9.6.6). At the loader API the target's declared set includes the names its mounted documents declare, per site 4 above; everywhere else it is the target document's own. The widening is exactly that, and no more: a name NO document in the assembly declares is still refused. The same diagnostic covers a binding VALUE whose metaparameter expression references a **free name absent from the importing document's scope** (a mount-edge typo): the failure is reported at the edge that authored the expression, not deferred to a downstream size mismatch. Bindings never invent metaparameters; a typo fails loudly instead of silently binding nothing.

Because instantiation happens per edge, a diamond whose two paths bind the same file differently produces non-deep-equal definitions and is rejected by the existing conflict diagnostics.

**Ordering within load.** Per document, innermost-first: resolve imports (recursively, instantiating at each edge) → merge index sets → close and fold this document's metaparameters (**except on the §9.6.4-rule-5 generic-load path**, below) → §9.7.3 body checking (no inlining) → the §9.6.3 fixpoint on fully-concrete trees, with §9.6.4 rule 3 rewriting inside the bodies of the definitions its references reach. An import-edge binding expression carrying open importer names is substituted at the edge but only **folds at the "close and fold this document's metaparameters" step**, once those names are bound — so a child index-set size derived from an importer metaparameter (`NTGT = NX*NY`) becomes concrete together with the importer's own sizes, not before. Because a §4.7 subsystem ref is resolved as its own complete document only **after** the mounting document has closed its metaparameters (subsystem refs resolve post-close), its binding expressions fold against that closed environment and the mounted form is fully concrete when it splices in — the load stays deterministic and byte-identical across bindings. Validators discharge on the folded, reference-preserving form (§9.6.9). Round-trip emits the reference-preserving form — **folded on an instantiating load, symbolic on a generic load** (§9.6.4 rule 5). **The import EDGE is expanded away; the DECLARATIONS survive** (§9.6.4 rule 5). `operator_imports` is a call site — the fixpoint consumes it and it does **not** survive `parse → emit`. A top-level `operators` registry and a top-level `metaparameters` block are *declarations*, peers of `index_sets`: they **do** survive `parse → emit` verbatim. Source files remain the source of truth for the consumed constructs (import edges). (An earlier revision said all three declaration kinds were stripped, which contradicted rule 5 and made a conforming library file unrepresentable — legal on disk, illegal the moment it was loaded and re-emitted.)

**The generic-load exception (§9.6.4 rule 5).** When the root document is an operator-library file (§9.7.1) and the load supplies no loader-API metaparameter bindings (site 4) — an empty binding set and an absent one being the same signal, so only a non-empty set instantiates — the "close and fold this document's metaparameters" step **does not run**: the document's metaparameters stay open, its structural integer sites stay symbolic exactly as authored, and site 5 does not apply, so an open metaparameter is not `metaparameter_unbound`. An **import-free** library file therefore round-trips to **itself**; a library that imports round-trips to its self-contained form, which is import-free and round-trips to itself. Everything upstream of that step is unchanged — the library's own import edges are still resolved and instantiated innermost-first, and their `bindings` still close the metaparameters they name — so what stays open is exactly the set this file leaves open to its future importer, which is what §9.7.6 site 2 (re-export) requires in order to reach the grid file at the bottom of a chain. Every other load, including a load of this same file through an import edge or with loader-API bindings, closes and folds as stated above. (An earlier revision folded unconditionally, which contradicted rule 5's round-trip requirement and silently froze a library's sizes at their defaults on re-emit while the file still carried `metaparameters` and still looked generic.)

#### 9.7.7 Import renaming, namespacing, and free-name rebinding

A library's declared names are generic by design — a grid family declares index set `x` and metaparameter `N`, not `x_fine_run3` — and the no-edit bar of §9.7.1 forbids copying-and-renaming library files. Deep-equal merging (§9.7.4/§9.7.5) makes name collisions loud but, alone, leaves no way to instantiate one library twice (two grids of one family at different sizes, two regrid pairs, two meshes) or to import a library whose names collide with the consumer's own. Import edges therefore carry three OPTIONAL renaming fields — `prefix`, `rename`, `rebind` (§9.7.2) — that translate the imported names into the importer's vocabulary at load. Renaming is **pure load-time substitution**: it runs before the §9.7.4 merge, before §9.7.3 body composition in the consumer's scope, and before the root document's metaparameter close, and it has no effect on canonical bytes, on §9.6.3 selection/tie-breaking (beyond the names themselves), or on `MAX_TEMPLATE_EXPANSION_DEPTH`.

**Edge pipeline (normative).** For one `operator_imports` entry, in order: (1) the target resolves in its OWN scope — its own imports (with *their* renames), its own declarations, §9.7.3 body composition — under its authored names; (2) `bindings` instantiate (§9.7.6 site 1); (3) `only` filters definition visibility; (4) `prefix`/`rename`/`rebind` apply to everything that survives; (5) the result merges (§9.7.4/§9.7.5). Consequently `only`, `bindings`, `rename`, and `rebind` all speak the **target's export vocabulary** — post the target's own internal renames, pre this edge's. At a deeper edge the already-renamed name IS the export name: a library that mounted a grid under `prefix: "g"` re-exports the still-open metaparameter as `g.N`, and its importer binds `{"g.N": 16}` (or the loader API binds `l.g.N` after another prefix). Prefixes nest.

**Rename domain and targets.** The *surviving export set* of an edge is: definitions after `only`; all index sets; metaparameters still open after this edge's `bindings`. A `rename` key MUST name a member of that set — renaming a metaparameter the same edge just closed, a definition `only` filtered out, or a misspelled name is `operator_import_rename_unknown_name`; renames never invent names. `prefix` renames every surviving name without an explicit `rename` entry to `<prefix>.<name>`; `rename` entries override the prefix. Targets (and `prefix`) MUST be dotted identifiers — segments `[A-Za-z_][A-Za-z0-9_]*` joined by single dots — else `operator_import_rename_invalid`. Identity renames are no-ops. Within each namespace (definitions, index sets, metaparameters) the post-rename names MUST be distinct, else `operator_import_rename_collision`.

**Transitivity (normative occurrence sites).** A rename rewrites the declaration key AND every reference to the old name inside the surviving imported declarations:

- *index set*: registry key; the index-set names in a definition's `where.<param>.shape` lists (§9.6.1); `of` parent lists of ragged/derived index-set definitions; `{"from": <name>}` references wherever the form is admitted; and the axis-naming scalar fields of Expression nodes in definition `body` **and `match`** — `wrt`, `dim`, and `integral`'s integration variable `var` (§4.2), plus an `integral` `lower`/`upper` bound whose value is a **bare string naming a renamed index set** (the cumulative form `"upper": "x"`; a bound that is a literal, a parameter reference, or any other expression is an ordinary expression position and is left to the metaparameter/rebind substitution); and a `faq` `join` clause's `on` key-column entries (§4.9.5), each rewritten **iff** it is a key of this edge's index-set rename map — an `on` name resolves as a loop symbol, then the index set one of the node's ranges draws `{from}`, then a data column (CONFORMANCE_SPEC §5.5.8), and only the middle class is an axis occurrence, so a loop symbol or a data-column name is left to the rebind/metaparameter substitution exactly as before. A clause's `syms` are bound index symbols and are never rewritten. So a rule matching `partial(f, wrt: "x")` imported under `prefix: "fine"` becomes an instance matching `partial(f, wrt: "fine.x")`, firing only on its own axis — and, identically, a rule matching `integral(f, var: "x", lower: 0, upper: "x")` imported under `rename: {"x": "lev"}` becomes an instance matching `integral(f, var: "lev", lower: 0, upper: "lev")`, so a discretization library that ships an `integral` rule family is instantiable per axis exactly as a `D` rule family is. Definition `params` shadow coincident names exactly as in §9.6.1.
- *metaparameter*: declaration key; every bare-string occurrence in expression positions of definition bodies/matches (the §9.7.6 variable-reference surface syntax, param-shadowed); and names inside metaparameter expressions in the structural integer sites (index-set `size`, `faq` dense `ranges`, `makearray` `regions`). Later binding sites (deeper edges, loader API, defaults) close the metaparameter under its new name.
- *definition*: scope key; and the `name` of every `apply_operator` reference in the surviving bodies (bodies are not inlined from `esm: 0.9.0`, §9.7.3, so every binding MUST rewrite them).

**Free-name rebinding.** `rebind` maps *free* names — names the target does not declare: strings in variable-reference positions of definition bodies/matches (including `faq` `args` entries and `index` gathers) and the `offsets`/`values` keyed factors of ragged index sets — to replacement variable names. This is the mechanism that (a) lets two instances of a keyed-factor rule family (the MPAS pattern: `areaCell`, `dvEdge`, `nEdgesOnCell`, `edgesOnCell`, `edgeSignOnCell`) coexist by pointing each instance at its own mesh's arrays, and (b) un-reserves the library's factor names in the consumer, which may then use them for unrelated variables. A dotted target is an ordinary §4.6 scoped reference (e.g. `meshA.areaCell` into a mounted subsystem) — exactly the alias the bare-name-observed-alias pattern builds by hand. A `rebind` key MUST occur free in the surviving declarations: a key that occurs nowhere, or that names a *declared* name (use `rename`), is `operator_import_rebind_unknown_name`; a key that addresses a bound index symbol (`output_idx` entry or `ranges` key) is `operator_import_rename_invalid`. Targets MUST be fresh — colliding with a remaining free name, a bound index symbol, a definition param, or another rename/rebind target would silently merge or capture and is `operator_import_rename_collision`. Rebinds and renames apply as ONE simultaneous substitution (swaps are well-defined; chains do not cascade).

**Two instances, dedup, and diamonds.** Because renaming precedes the merge, §9.7.4/§9.7.5 need no new machinery: different renames of the same file yield differently-named, independently-registered definitions; identical edges (same `ref`, instantiation, renames, rebinds) yield deep-equal definitions that dedupe at first occurrence. There is deliberately no dedup *across* renames.

**Match-rule instances.** An imported `match` rule registers once per (renamed) import, each instance at its edge's §9.7.4 position, with its authored `priority`. Renaming distinguishes instances only through the renamed names the pattern mentions: an axis-carrying pattern (`wrt`/`dim` naming a library index set) becomes instance-specific under rename, while a pattern of bare op + wildcards (e.g. `{op: "div", args: ["F"]}`) is identical across instances — both register, both match the same nodes, and the earlier edge wins every exact tie. Library authors who intend per-grid instantiation of auto-applied rules SHOULD carry the grid's identity in the pattern via a scalar field naming a library index set.

**Version gate.** The three fields ride on `operator_imports` and are gated with it: a pre-0.8.0 file carrying them is rejected as `operator_import_version_too_old` (§9.6.5).

#### 9.7.8 Worked example

The conformance fixture `tests/conformance/expression_templates/import_smoke/` is the normative four-file layering — `grid_latlon.esm` (metaparameters NLON/NLAT, index sets, a zero-parameter `dlon_deg` definition), `central_D_lon_interior.esm` (interior stencil importing the grid), `central_D_lon_zero_grad_bc.esm` (the complete `match` rule on `partial(f, wrt: lon)`: a `makearray` whose interior region invokes the imported stencil and whose two face regions encode the zero-gradient condition), and a consuming model binding `{"NLON": 288, "NLAT": 181}` at its import edge. The full listing appears in `docs/content/rfcs/template-library-imports.md` §6. The same four files serve a convergence sweep by re-binding at the edge — no generated fixtures. For §9.7.7, `tests/conformance/expression_templates/import_rename_two_instances/` is the normative two-instance example — one grid-family library imported under `prefix: "fine"` (N = 16) and `prefix: "coarse"` (N = 8) into one model — with the full listing in `docs/content/rfcs/template-import-renaming.md` §5; `import_rebind_keyed_factors/` is the keyed-factor rebinding example.

#### 9.7.9 Diagnostics

The §9.7 diagnostic codes are listed in the §9.6.6 table (`template_import_*` — including the §9.7.7 `template_import_rename_*` / `template_import_rebind_*` codes — `operator_body_expansion_too_deep`, `metaparameter_*`, `subsystem_ref_is_operator_library`, `operator_library_illegal_payload`).

#### 9.7.10 Scope-directed definition injection

§9.6.3 constraint 4 makes rewrite rules **component-local**: a rule declared in — or imported into (§9.7.2) — one `model` / `reaction_system` is visible only within *that* component's expression positions. A discretization is a `match` rule (§9.6.8), so this welds a reusable PDE leaf to whatever discretization its own file imports. To keep a leaf discretization-agnostic while still lowering its `grad`/`div`/`partial`, the **consuming surface** — a composing document, or an inline test — MAY register an `operator_imports` list into a *target component's* scope, at three attachment points:

- **§4.7 subsystem-ref edge** — `SubsystemRef.expression_template_imports`, an ordered `TemplateImport[]`; target **implicit** (the one component the edge mounts).
- **§10 coupling entry** — `CouplingEntry.expression_template_imports`, a **map** `{ <target-system>: TemplateImport[] }`; target **explicit** (an entry references two-plus systems).
- **§6.6 / §6.7 inline test / analysis** — `Test.expression_template_imports` / `Analysis.expression_template_imports`, an ordered `TemplateImport[]`; target **implicit** (the enclosing component).

Each entry uses the §9.7.2 `TemplateImport` shape verbatim (`ref`, `only?`, `bindings?`, `prefix?`, `rename?`, `rebind?`); the injected `ref` MUST resolve to an operator-library file (§9.7.1) — `operator_import_not_library` otherwise, exactly as an ordinary import.

**The shared operation.** All three forms compile to the same load operation: **extend a target component's effective definition scope (§9.7.4) with an appended `TemplateImport[]`**, as if the target had added those entries to the *end* of its own `operator_imports`. Component-local scope is **preserved, not escaped**: the injected rules become part of the target's own scope and do not leak to its parent or siblings; the only new capability is *who may write into that scope* — now also the consuming surface. A rule injected into a component still fires only on that component's expression positions — which include the positions of the components that component **itself mounts**: §4.7 resolves a `{ref}` "before validation or any other processing", so a mounted subsystem is part of the document the §9.6.3 fixpoint walks, and this clause says the injected list is appended to the target's own `operator_imports`, which lower its subsystems' rewrite-targets. The two halves of that sentence must agree, and the target's own scope is what fixes both. What remains deferred is **targeting**: the consuming surface names exactly one target (implicitly at a mount edge, explicitly by system name in the coupling map) and cannot address a component deeper in the tree to hand it a discretization its own parent did not — so an edge discretizes the subtree it mounts, exactly as the mounted document would itself, and never a sibling or a parent. Determinism (§9.6.3) is untouched: injection only widens the rule set handed to the already-deterministic engine.

**Merge order.** When one target receives imports from more than one source, they concatenate into its §9.7.4 effective declaration order in this fixed, structure-determined order: (1) the target's own `operator_imports`; (2) its subsystem-ref edge's injection, if mounted by ref; (3) coupling-entry injections in `coupling`-array order; (4) for a test/analysis run, that test's injection. The concatenation then feeds §9.7.4 unchanged — depth-first post-order, deep-equal diamond dedup at first occurrence, non-deep-equal same-name collision `operator_import_name_conflict`. Forms (2)/(3) and form (4) never mix in one build: (2)/(3) build the assembled document, (4) builds an ephemeral per-test instance of a leaf.

**Timing — two regimes.** *Composition forms (subsystem-ref, coupling-entry) resolve at load and are consumed by the fixpoint.* §4.7 resolution mounts the target "before validation or any other processing"; injection rides that step — the resolver extends the mounted/target component's scope with its edge injection (merge steps 2–3) **before** the §9.6.3 fixpoint (within-load order §9.7.6: resolve imports → merge index sets → close metaparameters → body composition → fixpoint). Coupling-entry injections are collected after all `coupling`-named systems resolve, so an entry may target an inline-declared system as well as a referenced one. The fixpoint then lowers the target's rewrite-targets; the `unlowered_operator` gate (§9.6.3 constraint 6) never trips on it. A composition that mounts a PDE component **without** injecting (and where the component imports nothing itself) still fails cleanly at evaluation with `unlowered_operator` naming the surviving op — the same failure as today, now with an obvious fix. *The test/analysis form resolves at execution time, in an ephemeral build.* A test's injection MUST NOT run at component load — doing so would lower the enclosing component's `grad` in the canonical document and prevent a sibling test from choosing a different scheme. Instead the inline runner (§6.6) constructs, per test, an ephemeral instance of the enclosing component with that test's imports appended to its scope (merge steps 1 + 4), runs the §9.6.3 fixpoint on *that* instance, and evaluates. The persisted component is never mutated. This is what makes **one suite, many schemes** sound: a single component's tests may exercise it under central vs. upwind, or across a convergence sweep, by varying the injected `ref`/`bindings` per test.

**Round-trip.** Injection fields share the round-trip fate of their timing regime. *Composition forms do not survive `parse → emit`.* Like a component's own `operator_imports` (§9.7.6), they are load-time constructs consumed by the fixpoint; the canonical emitted form is the assembled document with the mounted/target component's operators already lowered (reference-preserving from `esm: 0.9.0`, §9.6.4 rule 5 — the injected rules' surviving stencil references materialize into the target component's registry), the injection field subsumed into that component's now-lowered scope and gone. *The test/analysis form survives `parse → emit` verbatim.* A `Test`/`Analysis` injection is authored per-run configuration, a peer of `parameter_overrides`, `initial_conditions`, and `tolerance`. The enclosing component round-trips with its rewrite-targets **intact** (§9.6.3 constraint 6), and the test's `operator_imports` is preserved so the runner can rebuild the ephemeral instance on the next run. Source files remain the source of truth in both regimes.

**Index sets and metaparameters.** In every form the injected library's `index_sets` merge into the **document's** registry as a §9.7.5 import would (deep-equal idempotent; non-equal collision `operator_import_index_set_conflict`), so the stencil's axes and the target component's variable shapes resolve against one registry; the library's metaparameters close via `operator_imports[k].bindings` at the injection edge (left-open names re-export per §9.7.6 site 2). One rule file therefore serves every resolution — the assembler (or the test) binds the grid size at the edge, and re-binding serves a convergence sweep. An injected grid size inconsistent with the index-set sizes the target's variables are shaped over surfaces at the (ephemeral, for a test) build as the ordinary `operator_import_index_set_conflict` / shape error.

---

### 9.8 Standard-library contracts (normative)

The files of `lib/` (§4.7, "Standard-library references") are operator-library files
(§9.7.1) whose bodies are trees of §4.2 operators. A body is the definition of its
definition: an application denotes its expansion (§9.6.4) and is evaluated like any other
expression. The clauses below state what those bodies compute, so that a binding, a
compiler rewrite or the Lean model can be checked against a stated contract rather than
against another implementation. Each clause carries a stable identifier in brackets.
Values are stated under binary64 evaluation (§11.3.1). Under `"Float32"` the same
expansion evaluates in binary32, and a statement that a value is exact does not carry
over. An index, count or rank is a number with an integer value, as every `faq` count
is. Definition parameters that are lengths (`n`, `nx`, `ny`, `nv_a`, `nv_b`) are `ranges`
bounds (§9.6.1) and are bound to integers.

#### 9.8.1 Search and interpolation (`lib/interp.esm`)

**[spec.9.8.1.searchsorted-least-index]** For an array `xs` of `n` entries, `n` below
2^53, `searchsorted(x, xs, n)` MUST evaluate to 1 plus the number of `k` in `[1, n]`
for which `xs[k] >= x` is false. When `xs` is non-decreasing this is the least index
`i` with `xs[i] >= x`, or `n + 1` when there is none: a NaN `x` satisfies no
comparison, so it gives `n + 1`, and `n = 0` gives 1.

**[spec.9.8.1.linear-contract]** For `table` and `axis` of `n >= 2` entries each, `axis`
strictly increasing, `linear(table, axis, x, n)` MUST evaluate to `table[1]` when
`x <= axis[1]`, to `table[n]` when `x >= axis[n]`, and otherwise to
`table[i] + ((x - axis[i]) / (axis[i+1] - axis[i])) * (table[i+1] - table[i])`, each
operation rounded once in that order, where `i` is the number of `k` in `[1, n]` with
`axis[k] <= x`, held to `[1, n - 1]`. Outside the axis the result is the edge value;
the definition never extrapolates. A NaN `x` gives NaN.

**[spec.9.8.1.bilinear-contract]** For a row-major `table` of `nx` rows of `ny` entries
and strictly increasing axes `axis_x` (`nx >= 2`) and `axis_y` (`ny >= 2`),
`bilinear(table, axis_x, axis_y, x, y, nx, ny)` MUST first clamp each query to its
axis: `cx` is `axis_x[1]` when `x <= axis_x[1]`, `axis_x[nx]` when `x >= axis_x[nx]`,
and `x` otherwise, and `cy` likewise from `y`. With `i` the number of `k` in
`[1, nx]` with `axis_x[k] <= cx` held to `[1, nx - 1]`, `j` the same on the y axis,
`wx = (cx - axis_x[i]) / (axis_x[i+1] - axis_x[i])`, `wy` likewise,
`r0 = table[i, j] + wx * (table[i+1, j] - table[i, j])` and
`r1 = table[i, j+1] + wx * (table[i+1, j+1] - table[i, j+1])`, the value is
`r0 + wy * (r1 - r0)`, each operation rounded once in that order. A query on an
interior knot `k` selects cell `k`, and outside an axis the result is the value at its
edge. A NaN in either query gives NaN.

On the domains above the three definitions give the same binary64 result as the reference
definitions in `formal/` (`Esm.Closed.searchsorted`, `linear`, `bilinear`), which also
admit equal adjacent knots.

#### 9.8.2 Calendar fields (`lib/calendar.esm`)

Each calendar definition takes `t`, UTC seconds since 1970-01-01T00:00:00Z on the proleptic
Gregorian calendar with no leap seconds, and splits it exactly into the day number
`d = floor(floor(t) / 86400)` and the whole second of the day `s = floor(t) - 86400 d`,
so a fractional `t` floors toward minus infinity.

**[spec.9.8.2.calendar-domain]** Each public definition of `lib/calendar.esm` (`year`,
`month`, `day`, `hour`, `minute`, `second`, `day_of_year`, `julian_day`, `is_leap_year`,
`seconds_since_midnight`) MUST evaluate to NaN for a NaN or infinite `t` and for a finite
`t` with `|t| >= 2^52` s.

**[spec.9.8.2.calendar-fields]** For finite `t` with `|t| < 2^52` s, the integer
definitions MUST evaluate exactly, in binary64, to the field of the UTC instant `t`:
`year` the proleptic-Gregorian year in astronomical numbering (0 is 1 BC); `month` in
1..12 (1 is January); `day` the day of the month in 1..31; `hour` in 0..23; `minute` in
0..59; `second` in 0..59 (no leap-second slot); `day_of_year` in 1..366 (1 is January 1);
`is_leap_year` 1 when the year is divisible by 4 and not by 100 unless by 400, else 0;
and `seconds_since_midnight` the whole second of the day `s`, in 0..86399, in seconds.

**[spec.9.8.2.julian-day-formula]** For finite `t` with `|t| < 2^52` s, `julian_day(t)`
MUST evaluate to `(d + 2440588) + ((s - 43200) + (t - floor(t))) / 86400`, each
operation rounded once in that order: the Julian Date of `t`, including the fraction of
the day.

The bodies run Howard Hinnant's `civil_from_days` with every integer division written
`floor(a / b)`; on the domain every intermediate is an integer below 2^53, so every
floor is exact. The second-valued constants carry `units: "s"` (§4.8.5), so `t` is read
in seconds; the fields are dimensionless except `seconds_since_midnight`.

#### 9.8.3 Arg-witnesses, keys and ranks (`lib/relational.esm`)

In `argmin(f, n)` and its relatives the candidate value `f` is an expression over the
definition's loop symbol (`k_argmin_1`, `k_argmax_1`, `k_argmin_where_1`,
`k_argmax_where_1`), which the definition binds to each candidate index `k` in `[1, n]`;
`v_k` below is `f` at `k`.

**[spec.9.8.3.argmin-contract]** For `n >= 1`, `argmin(f, n)` MUST evaluate to the
index of the first NaN candidate when some `v_k` is NaN, and otherwise to the least `k`
at which `v_k` equals the minimum of the candidates. `argmax(f, n)` MUST evaluate the
same way with the maximum. For `n = 0` both evaluate to `+Inf`, the identity of the
`min` reduction that selects the index.

**[spec.9.8.3.argmin-where-contract]** `argmin_where(f, p, n)` MUST evaluate to `n + 1`
when no `k` in `[1, n]` satisfies the predicate `p` (so `n = 0` gives 1), and otherwise
to `argmin` over the candidates that do: the first such `k` whose `v_k` is NaN when one
is NaN, else the least such `k` at which `v_k` equals their minimum.
`argmax_where(f, p, n)` MUST evaluate the same way with the maximum. A candidate that
fails `p` never competes.

**[spec.9.8.3.pair-key-contract]** `pair_key(a, b, lo_a, lo_b, n_a, n_b)` MUST evaluate
to `(a - lo_a) * n_b + (b - lo_b)` when `a` and `b` are integers with
`lo_a <= a < lo_a + n_a` and `lo_b <= b < lo_b + n_b`, and to NaN (`0 / 0`) otherwise,
including when either is NaN. When `a`, `b`, `lo_a`, `lo_b`, `n_a` and `n_b` all have
magnitude at most 2^25 the value is exact in binary64. In range, equal pairs give equal
keys and the keys order the pairs lexicographically, so a `distinct` over them yields
the pairs in that order.

**[spec.9.8.3.edge-key-contract]** `edge_key(u, v, lo, n)` MUST evaluate to
`pair_key(min(u, v), max(u, v), lo, lo, n, n)`, so it gives the same value with `u`
and `v` swapped, NaN included.

**[spec.9.8.3.rank-of-contract]** `rank_of(x, members, n)` MUST evaluate to 1 plus the
number of `k` in `[1, n]` for which `members[k] >= x` is false, and
`rank_of_set(x, members, S)` to the same count over the positions of the index set `S`
in place of `[1, n]`. For ascending members of length below 2^53 this is
`searchsorted(x, members, n)` (§9.8.1): a member's own position, the position a
non-member would be inserted at, and `n + 1` for a NaN `x`.

#### 9.8.4 Polygon overlap areas (`lib/geometry.esm`)

`overlap_area_planar(ring_a, cell_a, nv_a, ring_b, cell_b, nv_b)` reads polygon A as the
`nv_a` vertices `ring_a[cell_a, v, 1:2]` of a `[cells, nv_a, 2]` stack (x-y, or lon-lat
taken as planar coordinates), and polygon B likewise. `overlap_area_spherical` takes
`[cells, nv, 3]` stacks of unit vectors. A ring closes implicitly (edge `nv -> 1`) and
may run either way round.

Unlike §9.8.1 and §9.8.2, the overlap formulas below are **real-valued definitions**:
they say what is computed, not the binary64 order of the operations. The bodies of
`lib/geometry.esm` are one admissible binary64 realization (its displacement of B,
for example, multiplies by `1e-13` last), and a binding or compiler rewrite that
evaluates the same formulas in another order still conforms. The overlap areas it
produces are held to the geometry tolerance contract of CONFORMANCE_SPEC §5.8 (a
relative plus absolute band with a sliver floor, §5.8.2), not to bit identity; the
candidate overlap-pair set and the conservation and partition-of-unity invariants stay
exact there. The padding clause below compares two rings under one realization.

**[spec.9.8.4.overlap-convex-only]** The overlap definitions MUST be applied to convex
polygons, and on the sphere to polygons that each lie within a hemisphere. A definition
does not check this: for other input its value is the evaluation of its body and no
area is claimed for it.

**[spec.9.8.4.overlap-planar-definition]** `overlap_area_planar` MUST evaluate to 0 when
the orientation fan sum of either ring is exactly 0, and otherwise to the sum, over every
edge `p -> q` of each polygon, of `s · l · ((p - o) × (q - o)) / 2`, where
`o` is the first vertex of A, `s` is the sign of the edge's polygon's fan sum (+1 when
it is `>= 0`), `(u × w)` is `u_x w_y - u_y w_x`, and `l` is the length of the part of
the edge's chord-parameter interval `[0, 1]` inside the other polygon: 1 when `q` is
inside every edge of that polygon, else 0, plus the parameter `t` of each edge of that
polygon through which the edge leaves it, minus the `t` of each through which it enters.
A sum below 0, which only rounding can give, is 0.
For two convex polygons this is the area of their intersection, in squared coordinate
units.

**[spec.9.8.4.overlap-planar-tolerance]** In the planar definition every test of a vertex
against an edge MUST be decided with the vertices of B displaced by
`h · (1, 0.7310585786300049)`, where `h` is `1e-13` times the largest `L1` norm (sum of
absolute coordinates) of a vertex of either ring, while every parameter `t` is that of
the undisplaced vertices. An edge `p -> q` crosses an edge `a -> b` when `p` and `q` are on
different sides of `a -> b` and `a` and `b` on different sides of `p -> q`; the parameter is
then `g(p) / (g(p) - g(q))` with `g(v) = (b - a) × (v - a)`, and a vertex exactly on a
displaced line is inside. An edge with `L1(b - a) <= h` has every vertex inside. The
derivative of the definition with respect to a vertex coordinate is that of these
parameters and cross products, the tests held fixed; it is the derivative of the
intersection area wherever that area is differentiable, a vertex on the other polygon's
edge or vertex included, and a one-sided derivative where edges of the two polygons are
collinear over a length. Edges that run the same way along one line count once and
edges that run opposite ways not at all.

**[spec.9.8.4.overlap-spherical-definition]** `overlap_area_spherical` MUST evaluate the
same construction on the unit sphere, with great-circle edges: 0 when either fan sum is
exactly 0; the side of a point `p` against edge `a -> b` is `(a × b) · p`, decided with the
vertices of B displaced by `1e-13 · (0.5736, 0.6281, 0.5259)`; an edge with
`L1(b - a) <= 1e-13` has every vertex inside; and an edge `a -> q` contributes
`s · F(1)` when `q` is inside the other polygon, plus `s · F(t)` at each crossing where it
leaves that polygon and minus `s · F(t)` at each where it enters, where
`F(t)` is the signed solid angle, `2 · atan2(...)` in the Van Oosterom-Strackee form, of
the spherical triangle with corners `o`, `a` and the chord point `a + t (q - a)`. For two
convex polygons each within a hemisphere this is the area of their intersection in
steradians; every edge, a lon-lat edge along a parallel included, is a great-circle
arc.

**[spec.9.8.4.overlap-padding]** A vertex repeated exactly (an explicit closing
duplicate, or the rectangular-storage padding of a cell with fewer vertices than its
stack has slots) makes a zero-length edge, which contributes exactly zero and bounds
nothing. For finite coordinates `overlap_area_planar` MUST therefore give the same
binary64 value on a padded ring as on the unpadded one. Vertices that differ by
no more than the displacement (the same point computed twice) bound nothing either, and
the area is then that of the ring without the repetition, to rounding.

**[spec.9.8.4.lonlat-to-unit]** `lonlat_to_unit(ring, cell, vert, comp)` MUST evaluate,
with `lon = ring[cell, vert, 1]` and `lat = ring[cell, vert, 2]` in degrees and `c` the
binary64 constant `0.017453292519943295` (π/180), to `cos(lat · c) · cos(lon · c)` for
`comp = 1`, `cos(lat · c) · sin(lon · c)` for `comp = 2`, and `sin(lat · c)` for any
other `comp`. Applied in a `faq` over cells, vertex slots and a three-entry component
axis it builds the `[cells, verts, 3]` stack `overlap_area_spherical` takes.
`sin` and `cos` are §4.2 elementary functions, so this value is held to the
elementary-function agreement of CONFORMANCE_SPEC §5.2 rather than to bit identity.

#### 9.8.5 Vector-calculus names (`lib/vector_calculus.esm`) *(esm 2.4.0)*

[std.vector_calculus] `lib/vector_calculus.esm` documents the operator names `grad(f)`,
`div(F)`, `laplacian(u)` and `curl(F)`: one operand each, the continuous operator of that name,
no scalar fields. It ships **no definitions** and no unit expression (on a mesh whose metrics
are in radians and steradians, and on a grid in metres, the same operator has different units,
which only a definition knows). A discretization library defines them per grid, selected by
`where` on the operand's shape (§9.6.8); until one is in scope each is a placeholder (§9.6.12).
It is not part of any prelude: nothing is in scope without an import. Its `operators` block is empty (§9.7.1 allows that for a documentation library), so importing it is a no-op.

## 10. Coupling

The coupling section defines how models and reaction systems connect to form a `CoupledSystem`. A `data_sources` entry is not a component and never appears as an endpoint; external data reaches a model through a parameter's `update` (§5.4). Each entry maps to an EarthSciML composition mechanism.

```json
{
  "coupling": [
    {
      "type": "operator_compose",
      "systems": ["SuperFastReactions", "Advection"],
      "description": "Add advection terms to all ODE states in chemistry system"
    },

    {
      "type": "couple",
      "systems": ["SuperFastReactions", "DryDeposition"],
      "connector": {
        "equations": [
          {
            "from": "DryDeposition.v_dep_O3",
            "to": "SuperFastReactions.O3",
            "transform": "additive",
            "expression": {
              "op": "*",
              "args": [
                { "op": "-", "args": ["DryDeposition.v_dep_O3"] },
                "SuperFastReactions.O3"
              ]
            }
          }
        ]
      },
      "description": "Bi-directional: deposition velocities computed from chemistry state"
    },

    {
      "type": "variable_map",
      "from": "GEOSFP.T",
      "to": "SuperFastReactions.T",
      "transform": "param_to_var",
      "description": "Replace constant temperature with GEOS-FP field"
    },

    {
      "type": "variable_map",
      "from": "GEOSFP.u",
      "to": "Advection.u_wind",
      "transform": "param_to_var"
    },

    {
      "type": "variable_map",
      "from": "GEOSFP.v",
      "to": "Advection.v_wind",
      "transform": "param_to_var"
    },

    {
      "type": "variable_map",
      "from": "NEI_Emissions.emission_rate_NO",
      "to": "SuperFastReactions.emission_rate_NO",
      "transform": "param_to_var"
    }
  ]
}
```

Grid-level loss processes (dry deposition, below-cloud scavenging) that earlier drafts expressed as `operator_apply` coupling entries are now expressed as `partial` terms (or other operator calls) in the model equations, lowered by discretization rewrite rules (§9.6.8).

### 10.1 Coupling Types

| Type | EarthSciML Mechanism | Description |
|---|---|---|
| `operator_compose` | `operator_compose(a, b)` | Match LHS time derivatives and add RHS terms together |
| `couple` | `couple(a, b, connector)` | Bi-directional coupling via explicit `ConnectorSystem` equations. The `connector` field specifies the equations that link the two systems. |
| `variable_map` | `param_to_var` + connection | Replace a parameter in one system with a variable from another, or with an expression computed from it (§10.4) |
| `callback` | `init_callback` | Register a callback for simulation events |
| `event` | Cross-system event | Continuous or discrete event involving multiple coupled systems (see Section 5.6) |
| `coupling_import` | Reuse a coupling library | Import a coupling-library file (§10.9) and bind its declared roles to local components; expands at flatten into concrete `variable_map` / `couple` / `operator_compose` / `event` edges (§10.10). |

### 10.2 The `translate` Field

For `operator_compose`, `translate` specifies variable mappings when LHS variables don't have matching names. Keys and values use scoped references (`"System.var"`). Note that the `_var` placeholder (Section 6.4) is automatically expanded to all ODE states in the target system (§6.3.1), so `translate` is only needed when two non-placeholder systems have differently-named variables representing the same quantity:

```json
"translate": {
  "ChemModel.ozone": "PhotolysisModel.O3"
}
```

Optionally with a conversion factor:

```json
"translate": {
  "ChemModel.ozone": { "var": "PhotolysisModel.O3", "factor": 1e-9 }
}
```

**Direction.** For `"systems": [A, B]`, every KEY names a variable of `A` (`systems[0]`) and every
VALUE names a variable of `B` (`systems[1]`), as both examples above show. `esm-libraries-spec.md`
§4.7.1 step 2 makes this normative and explains why it matters: the matching loop walks `B`'s
equations, so an implementation that looks up `B`'s dependent variable in a map keyed by `A`'s names
consults it backwards, and a correctly spelled `translate` map then matches nothing at all.

**A `translate` value of `"_var"` or `"B._var"` is redundant, and must stay harmless.** Here `B` is
`systems[1]`; these two are the only spellings of the placeholder in a `translate` map. Placeholder
expansion (§6.4) is automatic, so naming `_var` explicitly asks for something that already happens.
Writing it MUST produce the same flattened system as omitting it — see `esm-libraries-spec.md`
§4.7.1 step 3, where expansion runs before matching and a direct match takes precedence over a
translation. Any other name ending in `._var`, such as `A._var` or `Other._var`, is not the
placeholder: it is an ordinary scoped reference, and since `_var` is reserved (§6.4) and declared
by no component, it names no variable and is refused as below.

**Either name form is admitted, and both mean the scoped name.** An endpoint may be written bare
(`"O3"`) or fully scoped (`"ChemistrySystem.O3"`); §10.10.2 lists both key and value as
scoped-reference sites. A bare endpoint is resolved against the system it belongs to under the
direction rule above — a key against `systems[0]`, a value against `systems[1]` — so the two
spellings denote the same variable and MUST produce the same flattened system. An endpoint that
already contains a `.` is taken as written. A bare `_var`, a global sentinel (§6.4), is never
namespaced in either position; as a key it names no variable and is refused below.

**Every endpoint names a variable.** Once qualified, each key and each value names a variable a
component of the document declares (§4.6); the only exemption is a value of `"_var"` or `"B._var"`.
An endpoint that names no variable — a misspelling, say, or `A._var` — MUST be refused with
`unresolved_scoped_ref` naming the endpoint, by validation and by flatten. Ignored, it would make an
entry that matches nothing indistinguishable from one that was never written.

**"The same flattened system" means the same equations and declarations.** Both invariants above
compare the flattened system's equations (with their contributions) and its variable declarations.
`metadata.coupling_rules` records each coupling entry as authored, `translate` spelling included,
so it is excluded from the comparison: two spellings of one map produce the same flattened system
and may produce different `coupling_rules` text.

**A translation match consumes the merged-away name.** Because a `translate` pair names one physical
quantity under two spellings, only `A`'s spelling survives the composition: `B`'s declaration of the
translated variable is removed from the flattened system and every remaining reference to it —
anywhere in the document, not only inside `B` — is retargeted at `A`'s name. See
`esm-libraries-spec.md` §4.7.1 step 4.

### 10.3 The `connector` Field

For `couple`, `connector` defines the `ConnectorSystem` — the set of equations that link two systems. Each equation is explicitly provided by the user and specifies which variable is affected and how:

| Transform | Description |
|---|---|
| `additive` | Add expression as a source/sink term to the tendency of `to`. `to` MUST already have one — see below |
| `multiplicative` | Multiply existing tendency by expression. `to` MUST already have one — see below |
| `replacement` | Replace the algebraic value of `to`: its last defining equation, bare (`to ~ g`) or indexed (`to[i] ~ g`, §6.3.1), becomes `to ~ expression`, or `to ~ expression` is added when it has none. `to` MUST be an unknown with no tendency — see below |

`additive` and `multiplicative` are defined against an **existing** tendency, the right-hand side of
the last `D(to)` equation in the flattened system. When `to` names something with no `D(to)`
equation — a parameter, an observed, an algebraic unknown, or an undefined name — there is no
tendency to add to or to multiply, and a library MUST raise `couple_additive_no_tendency` or
`couple_multiplicative_no_tendency` respectively, naming the target, rather than silently dropping
the connector equation or creating a tendency for it (`esm-libraries-spec.md` §4.7.2).

`replacement` is defined against the **algebraic value** of `to`. When `to` has a `D(to)` equation
(its value is the integrator's, not an expression's), is a parameter, names nothing, or occurs in an
implicit equation, a library MUST raise `couple_replacement_not_algebraic` naming the target.
An **implicit equation** is one whose left-hand side is not a bare name, `D(…)`, `ic(…)`, an
`index(…)` element or a `faq` definition — `0 ~ f(to)` or `g(to) ~ h(to)`, say. `to` occurs in one when either side mentions `to` anywhere. Such an
equation may be the one that determines `to`, and which unknown an implicit equation determines
cannot be read from its syntax, so a new `to ~ expression` could determine `to` twice. An unknown
with no defining equation, occurring in no implicit equation, takes `to ~ expression` as its
definition.

**Names in a connector expression.** A connector equation's `expression` reads
the coupled systems by fully-scoped reference (`System.var`, §4.6), exactly as a
`variable_map` Expression transform does (§10.4), with the same two exemptions
that are never namespaced: a loop symbol the expression itself binds (§4.3
"Shadowing") and the independent variable (`domain.independent_variable`), so
`A.u * sin(t)` is a valid expression. Any other bare name, such as `k` meaning
`A.k`, is `undefined_variable` at the expression's pointer
(`/coupling/<i>/connector/equations/<j>/expression`); a scoped reference that
does not resolve is `unresolved_scoped_ref` there.

### 10.4 The `variable_map` Transforms

For `variable_map` coupling entries, `transform` specifies how the source variable maps to the target. It is **either** one of the named transform strings below **or** an Expression AST (§4) evaluated on the source value(s):

| Transform | Description |
|---|---|
| `param_to_var` | Replace a constant parameter with a time-varying variable from another system. Takes no `factor`. The source keeps its own declaration, `update` included; a data-fed source that declares no `shape` takes a shaped target's, and one that declares a `shape` must declare the target's (Library Specification §4.7.3). |
| `identity` | Replacement with no change of type: `target := source`. Takes no `factor`. |
| `additive` | Scaled replacement: `target := factor · source`. (To *add* a source/sink term to an existing tendency, use a `couple` `additive` equation — §10.3.) |
| `multiplicative` | Scaled replacement: `target := factor · source`. (To *scale* an existing tendency by a source, use a `couple` `multiplicative` equation — §10.3.) |
| `conversion_factor` | Scaled replacement applying a unit conversion: `target := factor · source`. |
| *Expression* (object) | Computed replacement: `target := transform-expression`, an ordinary Expression AST evaluated in the flattened coupled system's scope. This is the regridding form of §8.6/§10.5, and the general spelling any of the string transforms desugar to. Takes no `factor` — fold scaling into the expression. |

Every `variable_map` transform performs a **replacement**: the target is bound to the source, optionally scaled by `factor`. `factor` is a scaling coefficient valid only on the scaling transforms (`additive`, `multiplicative`, `conversion_factor`); a `factor` on `param_to_var` or `identity` — which have nothing to scale — or alongside an Expression transform — which spells its own arithmetic — is rejected at load. The three scaling transforms are equivalent in effect for a `variable_map` and differ only in documented intent. Genuine additive/multiplicative **term composition** (adding a source/sink term, or multiplying a tendency in place) is a `couple`/ConnectorSystem concern (§10.3), not a `variable_map`.

**Expression-transform evaluation contract.** When `transform` is an Expression — always an **operator node** (the degenerate bare-reference and literal Expression spellings are not admissible in this slot: bare replacement is what the named transforms already provide, and the string space is reserved for their names) — the entry binds the target to a **derived value**: flattening (§10.7) removes the `to` parameter and introduces in its place a derived (observed) variable — same name, units, and shape — whose defining expression is the transform, so every reference to the target evaluates the expression's value exactly as an authored observed would. The expression's free variables follow the connector-equation convention (§10.3, §4.6): every variable reference MUST be a fully-scoped reference (`System.var`) resolvable in the flattened coupled system, with two exemptions that are never namespaced — a loop symbol the transform itself binds (§4.3 "Shadowing") and the independent variable (`domain.independent_variable`, reserved by §4.9.1.1), so `Src.F * sin(t)` is a valid transform. Any other bare name is `undefined_variable` at the transform's pointer (`/coupling/<i>/transform`): `validate()` reports it for an authored entry, and flattening refuses with the same code, which also covers an entry a `coupling_import` expands. The expression MUST reference the entry's `from` variable — it is the data-flow edge the entry declares — in the reference-preserving tree, where an `apply_operator`'s `bindings` values count as part of the expression (they are expressions of the call site, §9.6.3); otherwise flattening fails with `variable_map_transform_missing_from`. It MAY reference any other variable, parameter, or observed in scope of the flattened system (this is what the §8.6 regridding form relies on: the receiving component's build-once overlap weights, normalization row-sums, and sliver tolerance appear alongside the source field). The expression's value must be shaped like the target (its units are the target's declared units; validators MAY check consistency as for `identity`). Definition invocations (`apply_operator`) are legal anywhere in the transform: they resolve at load, before validation and flattening, against the definition registry of the component that owns the `to` target — the receiving component — which is where a regridding library import (§9.7) naturally lives. **A mounted receiver resolves them as an inline one does.** When the receiving component is a §4.7 mount, its definitions are those its own file declares and imports, whether or not anything else in that file uses them, and its rules rewrite the transform too: a loader MUST keep them until the coupling transforms the component receives are resolved, and drops the ones no reference reaches only then (§9.6.4 rule 1). A name that is still not found is `operator_unknown_definition`. The receiving component's rules rewrite the transform as they rewrite its own expression positions (§9.6.3; a firing writes a reference, constraint 7), and §9.6.4 rule 3 rewrites the bodies the transform's references reach. The references stay references — at load, at emit and at flatten — and denote their expansion (§9.6.4 rule 2); only an explicit expansion utility expands them. They are the receiving component's references: its emitted `operators` block materializes the definitions they name exactly as it does for its own (§9.6.4 rule 5), and flattening scopes and renames them in lockstep with that component's registry entries (§9.6.4 rule 7) — on a registry collision a transform's reference follows the receiving component's `<ComponentPath>.<name>` rename — so the observed that replaces the `to` parameter is defined by an expression carrying the references, like any other equation of the flattened system. **One carve-out for coupling-library edges (§10.9).** When a `variable_map` edge arrives via a `coupling_import` expansion (§10.10) rather than being authored inline, its `to` owner is a role and is not known until binding, so its transform cannot resolve at load. For such an edge, resolution is deferred to the flatten-time expansion step (§10.10, `esm-libraries-spec.md` §4.7.5): immediately after role substitution, the transform's references resolve against the *bound* `to` owner's registry and stay references, owned by that component exactly as an inline edge's are. Because this is *after* the §9.6.3 fixpoint, no rule rewrites a library edge's transform, so the definitions it references MUST already be lowered (a regridding `faq`/`index` carries no rewrite-target operator); a transform whose references reach a definition that would introduce `grad` / `div` / `partial` is rejected with `coupling_library_illegal_payload`.

### 10.5 Coupling across grids and dimensionality

Coupled components may live on different index sets (resolutions), or differ in dimensionality (a 0-D box model feeding a spatial PDE), or carry a data-fed parameter whose native grid differs from the model's. The coupling entry handles the mismatch in one of two ways: a **regridding expression** (different grids/resolutions) or **lifting** (0-D ↔ spatial).

#### Regridding

When a variable is mapped between two components on different index sets — or from a data-fed parameter's native grid onto a model's grid — the coupling entry's `transform` is a **regridding expression**: an ordinary `faq` (FAQ) that maps the source field onto the target grid (overlap-area weighting, interpolation, or slicing a higher-dimensional field at a fixed level are all just `faq` index expressions; §8.6, RFC semiring-faq-unified-ir §A.8). There is no separate geometric-relationship declaration. This is the Expression form of `transform` (§10.4): the target parameter becomes a derived variable defined by the expression, whose scoped references reach the source field and the receiving component's build-once weight arrays. The expression is authored inline, or — the usual factoring — invokes overlap-weight definitions imported from a regridding library (§9.7), resolved at load per §9.6.4 against the receiving component and kept as references (§10.4):

```json
{
  "type": "variable_map",
  "from": "GEOSFP.u",
  "to": "Advection.u_wind",
  "transform": {
    "op": "apply_operator",
    "name": "conservative_overlap_apply",
    "args": [],
    "bindings": { "A_ij": "Advection.A_ij", "A_j": "Advection.A_j", "F_src": "GEOSFP.u", "atol": "Advection.atol" }
  },
  "description": "Eastward wind conservatively regridded onto the model grid via the imported overlap-weight definitions"
}
```

#### The `lifting` Field

For coupling between a 0-D (scalar-shaped) system and a spatially-resolved system, the `lifting` field specifies how the 0-D system's inputs and outputs map to the spatial grid.

```json
{
  "type": "variable_map",
  "from": "FireSpreadCalculator.spread_rate",
  "to": "WildfirePropagation.spread_rate",
  "transform": "param_to_var",
  "lifting": "pointwise",
  "description": "Wind-computed spread rate feeds the wildfire PDE at each grid point"
}
```

| Lifting | Description |
|---|---|
| `pointwise` | **(Default.)** The 0-D system is evaluated independently at each grid point. This is how 0-D physics parameterizations work in climate models; a component that already has a shape (a column over `lev`) is lifted over the host's other index sets by its mount edge's `lift_over` instead (§4.7 "Lifting a mounted component over index sets"). |
| `broadcast` | A single scalar output from the 0-D system is applied uniformly to all grid points. |
| `mean` | *(Reserved.)* Inputs to the 0-D system are the spatial mean of the source fields; output is scalar. |
| `integral` | *(Reserved.)* Inputs to the 0-D system are the spatial integral of the source fields; output is scalar. |

`mean` and `integral` are reserved: no binding evaluates the reduction yet, and flatten substitutes such a `variable_map`'s source unreduced. A document using them stays valid and flattens, but a binding that builds a runnable problem MUST refuse a `variable_map` whose `lifting` is `mean` or `integral` at build, with `unsupported_construct` naming the edge and the lifting kind, until this section specifies the reduction. `broadcast` is not reserved.

When `lifting` is omitted and one side has scalar-shaped (0-D) variables, pointwise lifting is assumed.

**What a pointwise lift lifts (from `esm: 2.2.0`).** A 0-D system is evaluated independently at each grid point however the grid reaches it, not only through an `operator_compose`. After the coupling rules are applied, a scalar state (one declared with no `shape`, or with `shape: []`) is lifted when either of these holds:

- its merged equation carries an operator `makearray` (an `operator_compose` merged a spatial operator into it), or
- its merged right-hand side is an array under the shape rules of §4.3.4: it reads, through elementwise operators, a variable with a declared `shape`, a variable declared without one whose definition is such an array (a rate fed a grid field by a `variable_map`), or a state already lifted.

The unit of lifting is the whole top-level component. When any state of a top-level model or reaction system (its subsystems included) is lifted, every scalar state of that component is lifted onto the same grid, including a species no coupling touches. Lifting a component can make the right-hand sides of other components arrays, and they are lifted in turn, until nothing changes. The grid is the one the operator `makearray` gives, or else the index sets of the array operands the right-hand side reads. A component whose states would land on two different grids MUST be refused with the binding's dimension-promotion error. A scalar `default` or scalar initial condition of a lifted state gives its value to every cell, and an array initial condition on one sets each cell. Library Specification §4.7.5, "Pointwise lift: which states are lifted", gives the full rules.

Only pointwise lifting does this. A coupling entry that sets `lifting` to `broadcast`, `mean` or `integral` does not trigger it: the source of such a `variable_map` is read as a scalar when deciding whether its target's component is lifted, and the components of such an `operator_compose` are not lifted through its operator. A component that one of these entries feeds is still lifted when a pointwise route also reaches it.

This rule changes what a document that loaded before `esm: 2.2.0` means when a grid reaches one of its 0-D systems other than through an `operator_compose` with an operator `makearray`. Before, bindings lifted only that route, and evaluated the scalar state of any other route at one element of its array right-hand side.

#### Combining regridding and lifting

A coupling chain may need both a regridding expression and lifting; express each as a separate coupling entry — e.g. loaded winds regridded onto the model grid, then a 0-D fire-spread calculator lifted pointwise into a spatial wildfire model.

### 10.6 Coupling Rules

1. **Same-grid coupling** needs neither a regridding transform nor `lifting` (§10.1–10.4).
2. **Different grids / resolutions** → a regridding `transform` expression (a `faq`).
3. **0-D ↔ spatial coupling** → a `lifting` strategy (default `pointwise`).
4. **0-D ↔ 0-D coupling** → standard scalar coupling.
5. **0-D intermediary between two spatial components** → separate entries (regrid in, lift out).
6. **`operator_compose` across grids** → evaluated on the target grid; the regridding transform maps the source fields onto it first.

### 10.7 Coupled System Flattening

The coupling section defines relationships between component systems, but simulation and analysis require a single unified equation system. **Flattening** is the process of resolving all coupling rules and producing a single flat system with dot-namespaced variables.

**Dot-namespaced variables:** In the flattened system, every variable, parameter, and species is prefixed with its owning system's name using dot notation. For nested subsystems, each level is included:

```
SimpleOzone.O3            # species O3 from the SimpleOzone reaction system
Advection.u_wind          # parameter u_wind from the Advection model
Atmosphere.Chemistry.NO2  # species NO2 from a nested subsystem
```

The last dot-separated segment is always the variable name; all preceding segments form the system path. This convention is consistent with the scoped reference notation used in coupling entries (Section 4.6) — the difference is that in the flattened system, **all** variable references are fully qualified, not just cross-system references.

**Flattening is a core operation.** All libraries (not just simulation-tier) must be able to flatten a coupled system. The flattened representation is the input to:

- **Graph construction** — the expression graph (Section 4.8.2 of the library spec) operates on the flattened system to produce cross-system dependency edges.
- **Coupled system validation** — checking that all coupling references resolve, no variables are orphaned, and equation–unknown balance holds across the full system (§4.9.4, the flatten-time count).
- **Simulation** — Julia libraries might convert the flattened system to a single MTK `ODESystem` (after any spatial derivatives have been discretized), using MTK's native namespace separator (`₊`) in place of dots.
- **Export and display** — pretty-printing the full coupled system as a single set of equations.

**Definition registries flatten with their components** (from `esm: 0.9.0`, §9.6.4 rule 7). A carried definition body's free variable references (names it reads that are neither its `params` nor loop symbols it binds) are read at each reference's site, in the scope of the (sub)system that owns the reference (§9.6.4 rules 1–2), and one definition may serve references in several scopes — a leaf mounted twice, or a component's definition referenced from one of its subsystems. Flatten therefore **closes** every carried body before the merge: its free names become trailing `params`, sorted by UTF-8 bytes, a nested reference in a body binding its callee's added parameters to the same names; and every surviving reference binds each added parameter to its own name, which the variable-renaming map flatten applies to the reference's site then scopes with the rest of the site's expression (definition `params` shadow, exactly as in §9.6.1). A body `k * x` with `params: ["x"]`, referenced from `Host.Sub1` and from `Host.Sub2`, flattens to ONE entry with `params: ["x", "k"]`, bound `k: "Host.Sub1.k"` at the first site and `k: "Host.Sub2.k"` at the second. Component registries then merge into the flattened document: deep-equal same-name entries dedupe at first occurrence — the common case, two components importing one stencil; on a non-deep-equal same-name collision each distinct definition is renamed deterministically to `<ComponentPath>.<name>` after the first owner, in document order, that carries it (owners whose entries are deep-equal once their own nested references are renamed share that one entry), rewriting every owner's references in lockstep. **Collisions propagate along the reference DAG:** a declaration whose body references a colliding name is itself treated as colliding, in every component that carries it, and is renamed as above too — otherwise a byte-identical wrapper over per-component leaves would dedupe under its bare name and its single surviving body would reference a name the merged registry no longer holds. Equivalently: a name that survives under its bare spelling never reaches a renamed one. The rename is total and deterministic; there is no new diagnostic. The flattened representation carries the merged registry as a first-class field, and downstream consumers (graph construction, simulation backends, emit) resolve surviving references against it.

**Closing is a precondition of the merge, not a part of it.** The closing above runs on each component's carried bodies **before** the union is taken, and the deep-equal dedup compares closed bodies. A closed body reads nothing from any scope, so deduplicating it is sound: two components that import one library and each supply their own `inv_dx` carry one entry, whose `inv_dx` parameter each component's references bind to its own variable. Scoping a body to one component instead (prefixing its free names) is unsound wherever a reference sits in a subsystem of that component, and it splits one definition into a copy per scope. A binding MUST bind the added parameters at the reference sites in the same pass that namespaces the component's equations, so bodies and reference sites move in lockstep, and merge afterwards.

**Applicability across bindings.** The obligation binds any binding whose flattened representation carries a surviving registry. A binding that expands every reference at load (§9.6.4 rule 2 — the Expand-at-build pipeline) reaches flatten with no surviving reference and no registry to close, so the obligation is vacuous for it; it is inherited in full the moment that binding grows a reference-preserving flatten path. A binding MAY additionally expose the union half alone as a function over the **un-namespaced** component view — this is what the cross-binding `flatten_template_registries` conformance surface is. That surface implements the merge only: it dedupes and collision-renames exactly as above, on whatever bodies it is given, and its result is self-consistent with the un-namespaced document it returns. A caller that goes on to namespace MUST compose it with the closing; conformance therefore pins both halves — the merge in every binding, and the closing∘merge composition in every binding that carries a registry through flatten.

**Per-term provenance is a property of the flattened system, not of the document.** Flattening sums `operator_compose` and `couple` contributions into one right-hand side per equation. The flattened representation keeps, beside each equation, the ordered list of those contributions, each with its author: the dotted path of the component whose equation contained it, or the index of the coupling entry that wrote it (a `couple` connector's expression, a `variable_map` Expression transform's definition). The right-hand side is the left-fold sum of the list. Authorship survives every rewrite flatten applies (`translate` renames, `variable_map` substitution, the pointwise lift), because those change a term's inputs, not who wrote it. Nothing in a document carries the list and no format version gates it; a consumer that splits a right-hand side into operators reads it to select terms by author. Library Specification §4.7.5, "Per-term provenance", specifies how each flattening step fills it.

**A pointwise-lifted state lives on named index sets.** The pointwise lift (§10.5) makes a scalar state an array over a grid: the grid of the operator it is composed with, or the index sets of the arrays its right-hand side reads. The flattened system gives that state a `shape` naming the index sets of the grid, and ranges the lifted `faq` over the same index sets (`{"from": <name>}`), so a consumer reads the state's shape as it reads any declared one. Under an operator, each index set is the one an operand gathered at the lift's loops is declared on, else the only declared index set of the dimension's size, else a synthetic interval `_liftdim<d>_<extent>` that the flattened `index_sets` gains. Otherwise the index sets are those the array operands declare. Library Specification §4.7.5, "Pointwise lift: index sets", specifies the choice.

The flattening algorithm is specified in detail in the ESM Library Specification (Section 4.7.5).

### 10.8 Choosing a discretization while wiring (coupling-entry injection)

A coupling entry mounts PDE components into an assembly, and — like a §4.7 subsystem-ref edge (§9.7.10) — it MAY choose the discretization for a mounted, discretization-agnostic component without editing that component's file. Every coupling entry (`operator_compose`, `couple`, `variable_map`, `callback`, `event`) MAY carry an `operator_imports` field: a **map** from a target system name to an ordered `TemplateImport[]` (§9.7.2 shape) registered into that system's own definition scope (§9.7.10).

```json
{
  "type": "operator_compose",
  "systems": ["SimpleOzone", "Advection"],
  "operator_imports": {
    "Advection": [
      { "ref": "esd://latlon/central_grad_zero_grad_bc.esm",
        "bindings": { "NLON": 144, "NLAT": 91 } }
    ]
  },
  "description": "Compose chemistry onto advection; lower Advection's grad with central differences."
}
```

Reads as: *compose these two, and discretize `Advection` with central differences.* The 0-D chemistry system `SimpleOzone` names no key and receives nothing. Unlike the subsystem-ref form the target is **explicit**, because a coupling entry references two or more systems and not every referenced node can host rules.

**Target resolution.** Each map key MUST name a system **referenced by that entry**: `operator_compose`/`couple` → a member of `systems`; `variable_map`/`callback`/`event` → a system named by that entry's reference fields (`variable_map` `from`/`to`; an `event`'s `conditions`/`affects` variable scopes). A key naming no such system is `operator_inject_target_unknown` (§9.6.6). A key resolving to neither a model nor a reaction system is `operator_inject_target_not_component`. Resolution follows §4.6 scoped-reference rules, so a subsystem path (`"Parent.RefSubsystem"`) is a valid key when the entry references a nested system.

**Timing and round-trip** are the load-time-composition regime of §9.7.10: coupling-entry injections are collected after all `coupling`-named systems resolve (so an entry may target an inline-declared system as well as a referenced one), appended to the target's scope in the §9.7.10 merge order, and consumed by the §9.6.3 fixpoint before flattening; they do **not** survive `parse → emit`. Hanging the discretization on the entry that mounts a PDE component keeps the choice next to the wiring that makes it necessary and needs no new top-level section.

### 10.9 Coupling-library files

Coupling is the one part of an assembly that could not, until now, be factored and reused: the
`coupling` array of `variable_map` / `couple` edges could only be authored inline in the assembling
document. A **coupling-library file** lifts a *recurring* wiring pattern into a referenceable,
role-parameterized document, exactly as an operator-library file (§9.7.1) does for rewrite rules.

A coupling-library file is a valid ESM document (`esm`, `metadata`) whose payload is:

- **`coupling_roles`** (required, non-empty) — a map from role name to a role descriptor. A role is
  the library's *formal component parameter*: a name, not a type or shape. A descriptor carries a
  single optional `description` (documentation only; it never affects binding or expansion and
  round-trips verbatim). There is deliberately **no** structural contract — no interface, no
  variable-name list — because the library's edges already spell which variables each role must
  expose, and after binding the ordinary flatten-time scoped-reference resolution
  (`unresolved_scoped_ref`) checks that the bound component exposes them.
- **`coupling`** (required, non-empty) — an array of §10.1 coupling entries whose system-naming
  fields are written against **role names** as their top-level system segment (§10.10.2 enumerates
  every such site).

An empty `coupling_roles` map or an empty `coupling` array is `coupling_library_illegal_payload`.
This payload check comes before the role checks below, so an empty `coupling` is not also reported
as `coupling_role_unused`, nor an edge under an empty `coupling_roles` as
`coupling_edge_unknown_role`.

A coupling-library file **MUST NOT** declare `models`, `reaction_systems`, `data_sources`,
`domain`, `index_sets`, `metaparameters`, or `operators` (`coupling_library_illegal_payload`).
Purity keeps the three reference mechanisms disjoint: a §4.7 subsystem file is not importable as a
coupling library, an operator-library file is not importable as a coupling library, and a
coupling-library file is includable **only** through `coupling_import` — never as a subsystem
(`subsystem_ref_is_coupling_library`) or a definition import (`operator_import_is_coupling_library`).
**Presence of top-level `coupling_roles` is the sole positive identifier of the file kind:** a
document carrying both `coupling_roles` and a forbidden payload is classified as a *malformed
coupling library* (`coupling_library_illegal_payload`), never as an assembly with a stray
`coupling_roles`.

**Permitted edge types.** The role-bearing entry types a library MAY contain are exactly
`variable_map`, `couple`, `operator_compose`, and `event`. It MUST NOT contain a `callback` entry,
and no library edge may carry an `operator_imports` map (both
`coupling_library_illegal_payload`). A `callback` exposes only a registered id and an opaque
`config` bag with no structured system-reference field, so a role reference inside it could be
neither located nor rewritten; and an `operator_imports` map is a §9.7.10/§10.8
*pre-fixpoint* injection, consumed by the §9.6.3 fixpoint **before** flattening, whereas a
`coupling_import` expands **at** flatten — strictly after the fixpoint — so such a map on a library
edge could never reach the engine that consumes it. Both are therefore forbidden rather than
silently dropped. An implementation MAY further restrict the permitted set (e.g. `variable_map` +
`couple` only), enforcing the narrowing with `coupling_library_illegal_payload`.

A coupling-library file **MUST NOT** itself contain a `coupling_import` entry
(`coupling_library_nested_import`); layering coupling libraries on coupling libraries is deferred.

**No discretization inside a library edge, and no rewrite-target transform definitions.** A regridding
`transform` (§10.4) references the *receiving* component's build-once weight arrays and index sets;
after binding, the `to` target is a real component whose registry is in scope, so the library needs
no `index_sets` or definitions of its own. Because a library edge's transform references resolve at
flatten (§10.4 carve-out, §10.10.3) — after the §9.6.3 fixpoint — the definitions a library transform
references MUST already be lowered; a transform whose references reach a definition that would
introduce a rewrite-target operator (`grad` / `div` / `partial`) is rejected with
`coupling_library_illegal_payload`.

**Role-scoped reference resolution.** In an ordinary document a coupling edge's top-level segment
must resolve to a top-level `models` / `reaction_systems` key (§4.6). A library
file has no such systems, so that resolution is **suspended** when a coupling-library file is
validated on its own: at every role-occurrence site (§10.10.2) the top-level segment must instead
name a declared role (`coupling_edge_unknown_role` otherwise), and a role that appears in
`coupling_roles` but at no occurrence site is `coupling_role_unused`. Ordinary §4.6 resolution
applies only *after* binding, when each role segment has been rewritten to a real component.

```json
{
  "esm": "0.8.0",
  "metadata": { "name": "RothermelFuelCoupling",
    "description": "Anderson-13 fuel properties → Rothermel (1972) spread inputs." },
  "coupling_roles": {
    "Fuel":   { "description": "fuel-property source" },
    "Spread": { "description": "Rothermel spread model" }
  },
  "coupling": [
    { "type": "variable_map", "from": "Fuel.sigma", "to": "Spread.sigma", "transform": "param_to_var" },
    { "type": "variable_map", "from": "Fuel.w_0",   "to": "Spread.w0",    "transform": "param_to_var" },
    { "type": "variable_map", "from": "Fuel.delta", "to": "Spread.delta", "transform": "param_to_var" }
  ]
}
```

### 10.10 Coupling imports and role binding

An assembly reuses a coupling library with a `coupling_import` entry in its ordinary `coupling`
array:

```json
{
  "type": "coupling_import",
  "ref":  "../earthscimodels/couplings/rothermel_fuel.esm",
  "bind": { "Fuel": "FuelModelLookup", "Spread": "RothermelFireSpread" },
  "description": "Optional; documentation only, round-trips verbatim."
}
```

`ref` resolves by the §4.7 reference formats (relative path, absolute path, URL, `${VAR}`, and the
REQUIRED standard-library form `esm:std/<file>.esm`), with the same per-binding capability rules as a
definition import; a `ref` that fails to load or parse is
`coupling_import_unresolved`, and a `ref` that targets a document without top-level `coupling_roles`
is `coupling_import_not_library`.

**Which directory a relative `ref` is relative to.** §4.7 resolves a relative path "relative to the
directory of the referencing file", and the referencing file is the importing document — not the
process working directory, and not whatever directory flatten happens to be handed. A document the
loader read from a known location (a path load, or a string/in-memory load the caller gave a base
for) therefore resolves its imports against THAT location, whatever base the flatten call passes.
A document with no location of its own — built in memory, or parsed from text with no base — has no
referencing directory, and only then does the base supplied at flatten apply; with neither, the ref
is relative to the working directory. The authored `ref` is never rewritten by this: §10.10.3
requires the entry to round-trip verbatim, so the resolution base is loader state kept beside the
document, never a wire field.

#### 10.10.1 Binding — total and checked by name

For a `coupling_import` referencing a library that declares roles `R₁ … Rₙ`, binding is a **total,
explicit map** — there is no search, no inference, no auto-binding:

1. **Every role MUST have a `bind` entry.** A declared role absent from `bind` is
   `coupling_import_role_unbound`.
2. **Every `bind` key MUST name a declared role.** A key that is not one of `R₁ … Rₙ` is
   `coupling_import_unknown_role`.
3. **Every `bind` value MUST resolve to a component.** A value that does not resolve to a top-level
   or nested `models` / `reaction_systems` component is
   `coupling_import_bind_not_a_component`.

**Component-reference resolution (distinct from §4.6).** A `bind` value names a *component* all the
way down, not a variable: split the value on `"."` into segments `[s₁, …, sₖ]`; `s₁` MUST name a
top-level `models` / `reaction_systems` key, and each subsequent `sᵢ` MUST name a
key in the preceding system's `subsystems` map. The whole path MUST terminate on a system
node — a path that bottoms out at (or passes through) a variable, parameter, or species is
`coupling_import_bind_not_a_component`. A `data_sources` entry is NOT bindable: it is not a
component and §10 no longer treats it as a coupling endpoint. This is the
§4.6 hierarchy walk stopped one segment short of a variable.

Because binding is total and explicit, it is unambiguous by construction: two components of the same
kind that must couple differently (two fuel sources feeding two spread models) are disambiguated
simply by writing two different `bind` values — the case a type-dispatch mechanism could not
express. A `bind` whose keys are all correct but whose value names a component that does not expose
a variable the library's edges reference is **not** caught here; it surfaces at flatten as
`unresolved_scoped_ref` (§10.10.3), the same diagnostic a hand-authored edge to a nonexistent
variable produces.

#### 10.10.2 Expansion and the role-substitution occurrence surface

Once every role is bound, each edge in the library's `coupling` array is emitted into the assembly's
effective coupling sequence with **every role-named top-level segment rewritten to its bound
actual**, as **one simultaneous substitution** (all roles at once). A role bound to a dotted path
replaces the single role segment with the full path, so `Fuel.w_0` under `bind: { "Fuel":
"Parent.Child" }` becomes `Parent.Child.w_0` (a well-formed §4.6 reference). A role name occurs, and
is rewritten, at exactly these sites of a library edge:

| Entry field | Occurrence of a role name | In |
|---|---|---|
| `from`, `to` | top-level segment of the scoped reference | `variable_map` |
| `systems[]` | each array element (a bare system name) | `couple`, `operator_compose` |
| `connector.equations[].from` / `.to` | top-level segment of the scoped reference | `couple` |
| `connector.equations[].expression` | top-level segment of every scoped reference in the Expression | `couple` |
| `transform` (Expression form) | top-level segment of every scoped reference in the Expression | `variable_map` |
| `apply_operator` node `bindings` **values** | top-level segment of each bound scoped reference; occurs inside **any** Expression above — a `transform`, a `connector` expression, or any `event` Expression | `variable_map`, `couple`, `event` |
| `translate` map | top-level segment of each **scoped** key and each **scoped** value; a bare endpoint (no `.`, §10.2) and `_var` are not occurrences | `operator_compose` |
| `conditions[]` | top-level segment of every scoped reference in each condition Expression | `event` |
| `affects[]`, `affect_neg[]` | top-level segment of a scoped `.lhs` (a bare left side, `_var` included, is not an occurrence) and of every scoped reference in `.rhs` | `event` |
| `trigger.expression` | top-level segment of every scoped reference in the Expression (`condition` trigger form only) | `event` |

Only scoped references carry a role. A bare `translate` endpoint is resolved against its own system
after binding (§10.2), `_var` is the global placeholder (§6.4), and any other bare name in an
Expression or on an affect's left side is not a system reference. None of them names a role: none is
checked against `coupling_roles` (`coupling_edge_unknown_role`), counted as a use of a role
(`coupling_role_unused`), or rewritten.

Non-reference fields (`transform` string values, `factor`, `lifting`, `description`, `event_type`,
`name`, `handler_id`, `root_find`, `reinitialize`, literal Expression operands) copy unchanged. An
opaque `config` bag (a parameter update handler's `config`) is copied verbatim and is **not** a
substitution surface — a library MUST NOT hide a component reference there. `callback` entries and
edge-level `operator_imports` never appear because §10.9 forbids them.

#### 10.10.3 Timing, ordering, and round-trip

`coupling_import` expands **at flatten time**, as a new sub-step of the §4.7.5 flattening algorithm
inserted after variable-namespacing (§4.7.5 step 2) and before the coupling-rule step (§4.7.5 step
3). Subsystem mounting and operator-import resolution happen earlier, at load (§2.1b / §2.1c), so
every `bind` target and every expanded edge resolves against fully-mounted components. Expanded
edges are spliced into the coupling sequence **in the position of the import entry**, preserving
`coupling`-array order; two import entries never interleave. This is expressly **not** the §9.7.10
pre-fixpoint injection regime.

Because expansion is a flatten-time step, the **source document round-trips with the
`coupling_import` entry intact** — `{ type, ref, bind }` survives `parse → emit`, exactly like every
other coupling entry, while the *flattened* system contains the expanded edges. An assembly that
inlines the library's edges by hand and an assembly that imports them flatten to the **same** system
(the same equations *and* the same §4.7.5 "coupling rules applied" metadata, which records the
expanded edges in both builds, never the `coupling_import` indirection), because both resolve at the
same §4.7.5 step.

Two consequences of expanding inside flatten are normative:

- **A mis-bind is caught by validating the expanded edges, exactly as any bad edge is.** The
  structural `unresolved_scoped_ref` check (§ libraries-spec 4.7.5, §3) resolves a coupling edge's
  scoped references against the coupled system. It runs at load on the pre-flatten representation,
  where a `coupling_import` is still `{ type, ref, bind }` and the expanded edges do not yet exist —
  so a bad binding cannot be seen there. A conforming implementation therefore MUST apply the
  coupled-system reference validation to the **expanded** coupling (the edges produced by §10.10.2),
  not the source `coupling` array; a bound component that resolves but lacks a referenced variable
  then fails with `unresolved_scoped_ref` naming the missing `Component.var` — the same diagnostic,
  over the same expanded edge, that a hand-authored edge to a nonexistent variable produces. Whether
  that validation is folded into the flatten pass or run as a separate coupled-system check over the
  flattened form is a binding-implementation choice; the requirement is only that it sees the
  expanded edges. An implementation that also reports the mis-bind from `validate` on the **source**
  document MUST report it at the pointer of the `coupling_import` entry (`/coupling/<i>`) rather than
  at a pointer inside an expanded edge, because the import round-trips verbatim and the expanded edge
  is not an entry of the document's own `coupling` array. Such a check reads the library from disk,
  so it runs only for a document whose location the loader recorded (§4.7); a document with no
  location of its own leaves the mis-bind to flatten rather than resolving the `ref` against the
  process working directory.
- **A library-edge transform's references resolve at flatten** against the bound `to` owner's
  registry (§10.4 carve-out) and stay references, owned by that component; the definitions they
  reference are already lowered.

Two independent import edges referencing the same library with *different* `bind` maps expand to two
independent edge sets. A double-driven `param_to_var` target (two edges, imported or inline, whose
targets collide on one parameter) is neither created nor specially diagnosed by imports: it is
handled exactly as two inline edges doing the same, and the flattening algorithm is commutative
(libraries-spec §4.7), so no order-dependent outcome is asserted. Authors should route each role to
its own target rather than share one.

**Making an import required.** A coupling-target parameter that a library edge is meant to fill SHOULD
be declared **without a `default`**. `default` is optional (§6.3), and a parameter with neither a
default nor a supplied value is an error when a problem is built from the document (a run-time
`parameter_overrides` value, §6.6.2, or an API parameter still satisfies it). So if the
`coupling_import` that fills it is omitted — or its `bind` points the role elsewhere — the omission
fails loudly at build instead of silently running with a placeholder value. A target that does
carry a `default` is, by that declaration, optional: omitting its import is not an error. `validate`
cannot reject an uncoupled default-less parameter on its own, because the value may legitimately
arrive at run time. This holds for a SCALAR parameter exactly as for a shaped one: the check runs at problem construction, after the caller's `p`, any provider and any `distribution` are applied, and a parameter nothing supplies is refused with `E_TREEWALK_MISSING_DATA` naming it. A binding MUST NOT substitute `0.0` (or any other value it chose) for the missing one, and MUST NOT defer the failure to the solve.

### 10.11 Coupling-import diagnostics

| Code | Raised when |
|---|---|
| `coupling_import_unresolved` | A `coupling_import` `ref` failed to load or parse. |
| `coupling_import_not_library` | A `coupling_import` `ref` targets a document that is not a coupling-library file (no top-level `coupling_roles`). |
| `subsystem_ref_is_coupling_library` | A §4.7 subsystem `ref` targets a coupling-library file. |
| `operator_import_is_coupling_library` | A §9.7.2 definition import targets a coupling-library file. |
| `coupling_library_illegal_payload` | A coupling-library file declares `models` / `reaction_systems` / `data_sources` / `domain` / `index_sets` / `metaparameters` / `operators`; **or** contains a `callback` entry or a library edge carrying `operator_imports`; **or** carries a library edge whose transform references a definition that would introduce a rewrite-target operator; **or** (if the binding narrows the entry set) an entry type it does not permit. |
| `coupling_library_nested_import` | A coupling-library file contains a `coupling_import` entry. |
| `coupling_edge_unknown_role` | A library edge's top-level system segment, at any occurrence site, is not a declared role. |
| `coupling_role_unused` | A declared role appears at no occurrence site in any library edge. |
| `coupling_import_unknown_role` | A `bind` key names a role the referenced library does not declare. |
| `coupling_import_role_unbound` | A role the referenced library declares has no `bind` entry. |
| `coupling_import_bind_not_a_component` | A `bind` value does not resolve to a top-level or subsystem component in the assembly. |

A bound component that resolves but lacks a referenced variable is **not** a new code: it surfaces
at flatten as the existing `unresolved_scoped_ref`.

---

## 11. Domain

The `domain` is a **single** object giving the temporal extent and numeric representation shared by every component in the document. A mounted document's `domain` does not merge into the mounting one; its `element_type` travels on the mounted variables instead (§4.7 "Working precision crosses a mount"). A document has at most one domain: all spatial models live on it, and a 0-D model simply has scalar-shaped variables (§11.2). There is no `domains` collection and no per-model domain selector.

A domain does **not** carry spatial-grid geometry. The spatial axes a PDE iterates over are entries in the document-scoped `index_sets` registry (RFC semiring-faq-unified-ir §5.2); their physical coordinates, spacing, and CRS parameters are ordinary data — loaded through a `data_sources` entry or declared as unknowns/parameters. Initial conditions are `ic` equations (§11.4) and boundary conditions are baked into discretization rewrite rules (§9.6.8); neither is a domain field.

### 11.1 Schema

```json
{
  "index_sets": {
    "lon": { "kind": "interval", "size": 50 },
    "lat": { "kind": "interval", "size": 30 },
    "lev": { "kind": "interval", "size": 40 }
  },
  "domain": {
    "independent_variable": "t",
    "temporal": {
      "start": "2024-07-15T00:00:00Z",
      "end": "2024-07-16T00:00:00Z",
      "reference_time": "2024-07-15T00:00:00Z"
    },
    "element_type": "Float64",
    "array_type": "Array"
  }
}
```

The spatial axes a model iterates over (here `lon`, `lat`, `lev`) are `index_sets` entries; each unknown names them in its `shape`. Their coordinate arrays, spacing, and any CRS parameters are bound from a data-fed parameter or a coordinate expression — not from the domain.

### 11.2 Model Dimensionality

A model's dimensionality is the number of spatial `index_sets` its unknowns are shaped over (via each variable's `shape`) — it is a property of the model, not the domain:

| Dimensionality | Spatial index sets in variable `shape` | Example use cases |
|---|---|---|
| **0D** | none (scalar variables) | Box models, point-source chemistry, algebraic parameterizations |
| **1D** | 1 | Column models, vertical profiles, transect models |
| **2D** | 2 | Surface fire spread, sea-ice extent, land surface models |
| **3D** | 3 | Atmospheric dynamics, ocean circulation, subsurface flow |

Models whose unknowns carry no (or empty) `shape` are 0D. A 0D model has no spatial axes; when coupled to a spatial system, the lifting strategy (Section 10.5) determines how it maps onto the spatial index sets.

### 11.3 Domain Fields

The `domain` supports the following fields:

| Field | Required | Description |
|---|---|---|
| `independent_variable` | | Name of the time variable (default: `"t"`). It is **implicitly declared** in every model's expression scope — writing `t` in an equation, an event condition or an affect is never `undefined_variable` (§4.9.1) — and it is correspondingly **reserved**: no `variables` key, species, or reaction parameter may be spelled with it (`reserved_variable_name`), and no `faq` binder may bind it (`reserved_index_symbol`). Both rules read their reserved set from §4.9.1.1, so renaming the independent variable moves both onto the new name and frees `t`. |
| `temporal` | | Temporal extent: `start`, `end`, `reference_time` (ISO 8601) |
| `element_type` | | Declared working precision, `"Float64"` or `"Float32"` (§11.3.1). Omission leaves precision unspecified from esm 2.4.0 onward (§11.3.3); below 2.4.0 it declares `"Float64"`. Built-in evaluation uses binary64 for unspecified precision. |
| `array_type` | | Array implementation type (e.g., `"Array"`) |

#### 11.3.1 `element_type` is the working precision

`"Float32"` means the evaluator computes in **IEEE binary32, rounding once per
operation**. It does *not* mean "store as f32 and compute in f64", and the
difference is not cosmetic — it decides answers:

```
100 * ((100 - 73.5) / 100) / (100 - 73.5)
  = 1.0          exactly, in binary64
  = 0.99999994   in binary32
```

A model whose output rows are gated on a residual comparison can emit a
different NUMBER of rows in the two precisions, so a document that declares
`"Float32"` and is evaluated in binary64 is being given a wrong answer, not a
more accurate one.

Every arithmetic, comparison and logical operator rounds; so does a reduction's
⊕, per accumulation step (an N-term sum rounds N times, not once at the end).
Literals, parameter values, initial conditions and host-supplied arrays round
where they enter the evaluation, and build-time constant folding rounds
identically to run-time evaluation. Index expressions keep integer semantics.

A runtime that cannot honour the declaration for some construct MUST **error
naming that construct** rather than evaluate it in another precision silently.
The normative clauses, including which constructs are refused, are
CONFORMANCE_SPEC §5.18.

**A variable MAY override it.** `ModelVariable.element_type` (§6.3) declares the
precision of THAT variable and of the arithmetic over it, overriding
`domain.element_type`; absent, it is the document's. It exists for the split one
document-wide precision cannot express. Binary32 represents every integer only
up to 2²⁴ = 16 777 216, and a relational model's keys are routinely far above
it: a ten-digit category code is ≈ 2.26 × 10⁹, 135× beyond, so under a document-wide
`"Float32"` `2265007010` and `2265007015` would both round to `2265007104`, and a
`join.on` over them would merge two unrelated rows. A binary32 key whose
build-time values binary32 cannot all represent is therefore refused rather
than narrowed (§11.3.3 P8, `key_precision_insufficient`). The reference implementations
such models port are `real*4` in their floating-point QUANTITIES while their
keys stay `INTEGER` — declaring the key columns `"Float64"` while the quantities
follow the document is how a document says that.

Precision then propagates from the leaves of an expression, statically:

* a **numeric literal** has no precision of its own and adopts its context, as
  an unsuffixed constant does in C;
* a **variable** carries its declared `element_type`, or the document's — the
  document that DECLARES it. A mounted component's variables are declared by
  the mounted file, and §4.7 ("Working precision crosses a mount") carries
  that file's `domain.element_type` across the edge onto them. Where neither declaration applies, see §11.3.3;
* a name that is not a model variable — a loop symbol, `t`, a metaparameter —
  is likewise context-adopting;
* an **operator** evaluates at its operands' precision;
* a **comparison or logical operator** returns an exact 0/1 flag, representable
  in every precision, so it is context-adopting *to its parent* while its own
  operands must still agree with each other — which is what lets
  `sum(quant[i] * (key[i] == k))` be legal with `quant` binary32 and `key`
  binary64: the predicate is evaluated in binary64 and hands the arithmetic a
  flag, not a key;
* an **equation** stores at its left-hand side's precision.

An operator whose operands carry **different** declared element types, or an
equation whose right-hand side disagrees with its left-hand side, MUST be an
error (`mixed_element_type`) naming the operator (or the equation), both element
types, and for each type one variable that supplies it. If an equation side uses
the document default because no variable supplies its precision, identifying
that side and its element type suffices. Neither resolution is
available to a runtime: widening makes a quantity declared binary32 come out
binary64 with nothing in the result to say so, and narrowing destroys the
binary64 operand — which is the corruption the field exists to prevent. Nor
can the author route the mixed step through a variable of either precision:
the format has no conversion operator, and an equation storing a binary64
right-hand side into a binary32 left-hand side is itself `mixed_element_type`.
A calculation that needs a quantity binary32 cannot hold (a Unix time, a
ten-digit code) uses `"Float64"` for its operands and destination, including
any explicit variable declarations that override the document default.
Unrelated arithmetic may still use `"Float32"`. A comparison of binary64
quantities also requires matching operand types and yields an exact 0/1 flag
usable at either precision.

Exempting a variable only where its data ENTERS is not sufficient and MUST NOT
be offered as an implementation of this field: the first expression over the
value undoes it. `floor(scc/1000)*1000` — the fallback ladder that widens a key
to its category — is `2260007000` in binary64 and `2260006912` in binary32.

#### 11.3.2 Time integration and working precision

A variable's effective `element_type` governs the values the model evaluates
and stores during integration. The integrator chooses the arithmetic of its
clock, step-size controller, error norms, tolerances and linear algebra. A
binding MUST report the precisions it uses for state, time, norms and linear
algebra in solution metadata.

- Every model evaluation follows §11.3.1, including the right-hand side,
  observed equations, event conditions and affects, and initial conditions.
  Parameters and forcing values supplied during a run round on ingress.
- Each accepted state value MUST be stored at the variable's precision.
  Stage values and Newton iterates MUST be rounded by the time the model
  reads them. Carrying wider accepted states across steps and rounding only
  the output does not satisfy this rule.
- Time crosses the public right-hand-side interface as binary64. An
  expression reads time at the expression's working precision. This
  applies even when the expression consists of the time symbol alone.
- A relative tolerance below 2⁻²² for a Float32 state MUST be refused with
  `tolerance_below_working_precision`, identifying its source (call site,
  `solver.reltol`, or binding default) after resolving §2.2.2. Validation
  SHOULD warn when the document's own tolerance is below that floor.
- A binding unable to meet these requirements MUST refuse the integration
  with `float32_unsupported`, naming the unsupported construct.

A single-scalar integrator may refuse a state vector containing both Float32
and Float64 variables. An external integrator can support that vector by
rounding each slot at its declared precision. Float64 parameters and observed
variables are legal alongside a Float32 state under §11.3.1's expression rules.

#### 11.3.3 Declared and unspecified precision

A variable's precision source is its own `element_type` (including a field
written by a §4.7 mount), then the root's `domain.element_type`. If both are
omitted, it is unspecified for a root declaring esm 2.4.0 or later. An
older root with both fields omitted has declared `"Float64"` semantics.
Reaction species and parameters inherit document precision. Omission is the
wire spelling for unspecified precision and survives load and emit.

1. **P1.** A declaration binds every evaluator and consumer to §11.3.1.
2. **P2.** Unspecified precision evaluates in binary64 by default, including
   in every built-in evaluator, golden fixture, and inline-test runner.
3. **P3.** An external consumer MAY explicitly choose `Float32` or
   `Float64` evaluation per group of equations and storage per unspecified
   variable. The choice comes from a run configuration named by
   `solver.external` (§2.2.6) or supplied at the call site. The consumer MUST
   use binary64 for an automatic or omitted choice.
4. **P4.** All unspecified variables in an evaluation group use that group's
   working precision, including a group used for observed output.
   Declared operands retain their own precision. A choice that introduces a
   precision mismatch under §11.3.1 MUST fail with
   `precision_choice_conflict`, naming the variables, declaration and request.
   A binary32 request with no eligible variable that the group reads or writes
   also MUST fail with that code.
5. **P5.** Convert only between groups or between storage and evaluation.
   Widening is exact and narrowing uses IEEE round-to-nearest-even.
   Initial values, parameters, forcing reads and literals round on entry to
   evaluation as in §11.3.1. Time crosses group boundaries in binary64 and
   rounds where it is read.
6. **P6.** The consumer owns time, step size, error estimates and norms,
   tolerances, controller state, Jacobian and W storage, factorizations,
   preconditioners, and stored forcing and data-source tables. Where the
   configuration chooses table storage precision, the consumer widens the
   stored value and rounds it to the working precision of the read.
7. **P7.** For binary32 state storage, a resolved relative tolerance below
   2⁻²² MUST fail with `tolerance_below_working_precision`, naming the
   tolerance's source and the request. A consumer evaluating in binary32
   with binary64 state SHOULD warn below this floor. The choice MUST preserve
   integration and assertion tolerances. An inline assertion failure is a
   failed run and includes the precision record.
8. **P8.** A consumer MUST refuse binary32 evaluation of an unspecified
   variable directly used as an operand of `==` or `!=`, or as a `join.on`
   key, with `key_precision_unspecified` naming the variable and expression.
   An indexed variable read is a variable for this rule. Loop indices,
   literals and arithmetic results are outside this rule. Validators SHOULD
   warn about unspecified variables in these positions in any run, on the
   validation result's non-unit `warnings` list. A
   comparison between declared binary64 keys can supply its exact flag to
   binary32 arithmetic under §11.3.1. A consumer MUST also refuse, at build,
   a variable whose precision is binary32 (declared, or the document's
   `"Float32"`) whose value reaches a key when its build-time values are not
   all exactly representable in binary32, with `key_precision_insufficient`
   naming the variable (the key column) and a value binary32 cannot hold.
   Narrowing such a key would merge distinct keys silently (§11.3.1). A
   variable's value reaches a key when it is a `join.on` column, or is read
   anywhere in an operand of `==` or `!=` (directly, indexed, or through
   arithmetic, so `(a + 0) == b` covers `a`), except inside a comparison or
   logical operator nested in that operand (which hands the operand an exact
   0/1 flag) and except a name a node in the operand binds (a loop index).
   Variables are matched by their fully scoped name (§4.6): a same-named
   variable of another model is a different variable. Build-time values are
   those the build reads: inline data, parameter values and overrides,
   `const` definitions, and caller- or source-supplied data; a variable
   without them (a state) is outside this rule.
9. **P9.** Every result produced by a consumer acting on a run configuration,
   including trajectories, output files, observed reads and inline-test
   verdicts, MUST carry the precision record below.
10. **P10.** Built-in solve, initialization, observed and test entry points
    use P2.

A precision record uses canonical JSON with sorted object keys. It has
`esm_precision_record: "1.0"` and these maps:

- `variables` lists every variable read or written, by its fully qualified
  name. An entry contains either `precision: "declared"` and `element_type`,
  or `precision: "unspecified"` and `between_groups` for its storage precision
  between groups.
- `groups` lists every evaluation group, each with `evaluation` and a
  `state` map when the group stores state. The state map gives each state
  variable's storage precision in that group.
- `integrator` records the consumer's choices for the quantities in P6,
  including any chosen table storage precision.

### 11.4 Initial conditions (the `ic` op)

`ic(u)` — `{op: "ic", args: [<variable>]}` — denotes the value of the unknown `u` at `t0`, the start of the run (§11.4.2). An **initialization equation** is an equation that mentions `ic` anywhere in either side (*esm 2.5.0*; before it, `ic` was allowed only as an equation's whole left-hand side). It holds at `t0` only. The commonest is an **explicit initial condition**, whose left-hand side is `ic(u)` and whose right-hand side mentions no `ic`: it sets `u`'s starting value to its right-hand side. The others (§11.4.3) constrain starting values jointly: `ic(x) + ic(y) ~ total`, `0 ~ g(ic(x), ic(y))`. There is **no** `initial_conditions` field on domains and no initial-condition type: initialization equations live in a model's `equations` array alongside its dynamics, exactly like `D(u)/dt ~ …`:

```json
{ "lhs": { "op": "ic", "args": ["u"] },
  "rhs": { "op": "sin", "args": [{ "op": "*", "args": [3.141592653589793, "x"] }] } }
```

The RHS is an ordinary Expression:

- **uniform value** → a constant: `ic(u) ~ 0.0`.
- **closed-form field** → a coordinate expression whose free symbols are **spatial coordinate names** (`x`, `y`, `z`, `lon`, `lat`, `lev` — not necessarily the index-set key, which may be a bare index like `i`): `ic(u) ~ 0.2 * x`, evaluated at every grid point. Those symbols are implicitly declared and MUST NOT be reported as `undefined_variable` (§4.9.1); so are index-set names and named axes, while any other undeclared name in an initialization equation is `undefined_variable` (§4.9.1 clause (iii)).
- **externally-supplied field** → a reference to a loaded variable.
- **state-free observed** → a reference to an observed whose defining expression reads no state (§11.4.2): it may read parameters (scalar or shaped), inline `const` data, data-fed parameters, the independent variable `t`, and other such observeds. `ic(u) ~ theta0`, where `theta0` is a `const` gather or a shaped parameter's inline column (§6.3), is the column-physics case: the initial profile is data the document carries, not a closed-form function of the coordinates. `ic(m) ~ dp`, where `dp = dA[k] + dB[k]·PS` is a hydrostatic layer thickness built from shaped hybrid-coefficient parameters and a surface pressure blended between two data records with a weight computed from `t`, is the case that reads time-varying data: the initial field is the observed's value at the start of the run.
- **any expression over the above** → `ic(s) ~ q * t`, `ic(u) ~ 2 * theta0 + x`.

A 0-D component's `ic` RHS is a scalar; a PDE component's may be a coordinate expression. An array unknown's explicit initial condition may have a right-hand side of lower rank, which aligns by index-set name and repeats along the axes it does not carry (§4.3.4 rule 1): `ic(aw) ~ aw0`, with `aw` over `[lev, bin]` and `aw0` over `[lev]`, gives `aw[k, b] = aw0[k]`. A right-hand side that is a `faq` over some of the target's cells sets those cells only (§11.4.3, "Precedence"). Every ODE state SHOULD get its starting value from exactly one initialization equation; a state none determines takes its declared `default`.

Every initialization equation is evaluated or solved **once, at the start of the run**, in the start-of-run scope of §11.4.2.

**No starting value is an error.** An unknown that needs a starting value — an ODE state or an algebraic unknown, not an observed one — and gets none from its declared `default`, an initialization equation (an `ic` equation, alone or in the initialization system, §11.4.3), a run-time override, or the caller's `u0` at problem construction, is an error when the problem is built, reported with `E_TREEWALK_MISSING_INITIAL_VALUE` naming the unknown. The check runs at construction, after the caller's values are applied; a binding MUST NOT start such an unknown at `0.0` (or any other value it chose), and MUST NOT defer the failure to the solve.

**Run-time overrides.** A test or analysis MAY override the initial value of an unknown for one run via `test.initial_conditions` / `analysis.initial_state` (§6.6 / §6.7) — this overrides the value an initialization equation would give it for that run without changing the model (§11.4.3, "Precedence"). The value is a number, or — for a **shaped** unknown — a row-major nested JSON array matching its declared `shape` (§6.6.2).

#### 11.4.1 Scoped-reference ICs (reaction-system species and cross-component ICs)

The `ic` argument MAY be a **scoped reference** (§4.6) to any unknown or species elsewhere in the document — `ic(Chemistry.O3) ~ …` — not only a variable of the enclosing model. The equation still lives in a **model's** `equations` array (ICs are model-hosted): a model whose sole purpose is to declare ICs for other components MAY have an empty `variables` map and carry only `ic` equations (a *dedicated IC model*).

This is how a **reaction system** gets a non-scalar initial condition. A reaction system has no `equations` field, so it cannot host an `ic` equation of its own; a species' initial value is otherwise the scalar `species.default` (§7). When a species needs a coordinate-dependent, loaded-field, or otherwise non-constant IC — most commonly once the reaction system is spatially **lifted** onto a grid through coupling (§10.5) — declare it with a scoped-reference `ic` equation in a model: `ic(Chemistry.O3) ~ InitialFields.O3_field`.

**Resolution timing.** A scoped-reference `ic` equation is resolved on the **flattened** system (§10.7), after the target's owning system is composed and, where the target is spatially lifted, **after the lift** — so the target is the spatially-arrayed variable and the RHS may be a coordinate expression evaluated per grid point, or a reference to a loaded field. Before lifting, a 0-D reaction system's species is scalar and a coordinate-expression IC for it is meaningless.

An `ic` equation MUST NOT be placed inside a reaction system's `constraint_equations` (or anywhere but a model's `equations`); bindings reject it with diagnostic `ic_in_reaction_system`.

#### 11.4.2 What an initialization equation reads, and when it is evaluated

Throughout this subsection "an `ic` right-hand side" means any initialization equation (§11.4.3): both sides of it, wherever its `ic` terms sit.

**When.** An `ic` right-hand side is evaluated **once, at `t0`, the start of the run**: the first element of the integration interval the Problem is built with (`tspan[0]`; an inline test's `time_span.start`, §6.6; an analysis's start, §6.7). `t0` is the problem's start time, not the literal `0`: a run over `[5400 s, 9000 s]` evaluates its `ic` right-hand sides at `t = 5400 s`. A Problem whose interval changes (`remake` with a new `tspan`, esm-libraries-spec §2.5.5) evaluates them at the new start. The value an `ic` gives is the state's value at `t0` and does not move afterwards: the right-hand side is not re-evaluated when its inputs change during the run.

**What it may read** — the **start-of-run scope**. Every name in the build-time evaluation scope of §6.6.5, under the spellings §6.6.5 gives, plus three additions. In full:

1. **literals and constants**, including inline `const` data;
2. **spatial coordinate names** and the dimension names of the target's shape, as §11.4 and §6.6.5 define them;
3. **the independent variable** (`domain.independent_variable`, default `t`), bound to `t0`. In an `ic` right-hand side `t` is always the independent variable (§4.9.1), never a coordinate;
4. **every parameter, scalar or shaped**, at its value for this Problem: its override, else its `default` (§6.3); a shaped parameter is its whole array — inline data, or a scalar `default` broadcast over its `shape` — and is read with `index` like any other array;
5. **every data-fed parameter** — a parameter whose value comes from data, through its own `update: {kind: "data"}` (§6.3) or through a coupling that feeds it from one (§10) — at **its value at `t0`**: the value its provider gives at `t0`, which is exactly the value the solve's first refresh writes at `t0` (esm-libraries-spec §2.5.3). A provider with no record in effect at `t0` gives the parameter's declared `default`, as it does at a solve's start; a data-fed parameter with neither is refused as it is at construction (§10.10). The construction option `sample_time` (esm-libraries-spec §2.5.2) does not change this: it chooses the record construction samples for the Problem's forcing, while an `ic` reads the record at `t0`, whatever `sample_time` is;
6. **every caller-supplied array** (a binding's `const_arrays`, esm-libraries-spec §2.5.2);
7. **every observed whose defining expression reads only the names above and other such observeds**, scalar or array-valued, evaluated at `t0` with the values above. An observed that reads `t` or a data-fed parameter is such an observed; it is evaluated at `t0`;
8. *(esm 2.5.0.)* **every starting value `ic(w)`**, of any unknown `w`: the value §11.4.3 gives it ("Precedence"). `ic(y)` of an observed `y` is `y`'s defining expression with each unknown `w` it reads replaced by `ic(w)`. `ic(D(x))` is `x`'s tendency — the right-hand side of its `D(x)` equation — with each unknown `w` in it replaced by `ic(w)`, so `ic(D(x)) ~ 0` asks for a steady start. Reading `ic(w)` is never a read of the state `w`.

**What it may not read: state.** A state here is an ODE state or an algebraic unknown — any unknown that is not an observed (§6.3.1) — of the flattened system. Its trajectory value — the bare name `w`, or `D(w)`, outside any `ic` — has no meaning in an equation that holds at `t0` only; its starting value is `ic(w)` (item 8). So an equation that mixes the two, such as `D(x) ~ -(x - ic(x))/tau`, is refused: it mentions `ic` and is therefore an initialization equation, and it reads `x` and `D(x)` outside `ic`. An initialization equation that reads a state's trajectory value, directly or through any chain of observeds, has no value at `t0` (no unknown has a value before the initial state exists), so it is an error. A build MUST refuse it at construction with the diagnostic code **`ic_reads_state`**, naming the `ic` target, the state read, and the chain of observeds that reaches it, if any (`ic(v) reads 'g', which reads 'u', a state`). A build MUST NOT evaluate such a right-hand side with the state at a placeholder value (`0`, its `default`, or anything else). An `ic` whose right-hand side resolves to an expression over a state — `ic(y) ~ D(x, t)` with `x`'s tendency reading `x` (§4.2) — reads that state. The refusal is a construction error, not a `validate` finding: whether an unknown is a state or an observed is derived from the equations of the flattened system (§6.3.1), which the build has and the document-level validators do not. `validate` therefore reports nothing new for an `ic` right-hand side: it never rejected one for reading `t`, a data-fed parameter or an observed, and it does not reject one for reading a state.

**One evaluation.** The start-of-run scope is evaluated by the same evaluator a build uses for its other construction-time fields (§6.6.5 build-time evaluation scope), under the compiler the Problem names (esm-libraries-spec §2.5.10): a strict compiler that could only walk an `ic` right-hand side cell by cell refuses it as it refuses any rule.

**Which scope reads what.** The additions of items 3, 5, 7 and 8 — `t`, a data-fed parameter's value, an observed over them, and the starting values `ic(w)` — belong to the start-of-run scope of an initialization equation only. The build-time evaluation scope of §6.6.5 is otherwise unchanged: an inline-test `reference` still MUST NOT mention `t` free.

Pinned by `tests/conformance/ic_at_start/` (CONFORMANCE_SPEC §5.56).

#### 11.4.3 The initialization system (esm 2.5.0)

A build collects every initialization equation of the flattened system (§10.7) — every equation that mentions `ic` — and gives each unknown that needs a starting value (§11.4) its value at `t0` from them.

**Explicit initial conditions.** An equation `ic(u) ~ e`, `u` an unknown that is not an observed, whose right-hand side `e` mentions no `ic` is evaluated directly in the start-of-run scope, exactly as before 2.5.0: `u`'s starting value is `e`. The mirrored spelling `e ~ ic(u)` is the same explicit initial condition. More generally, an equation one of whose sides is exactly `ic(u)`, `u` an unknown that is not an observed, while the other side does not mention `ic(u)`, is in **solved form** for `u`, whichever side `ic(u)` is on. A `faq` right-hand side over some of `u`'s cells sets those cells, as does a `makearray` or a literal array shorter than `u`'s shape (a cell `u` does not have is refused with `array_shape_mismatch`); a `faq` over a range, stepped or not, sets the cells its values name, so one over `[1, 2, 3]` sets cells 1 and 3 (the numbering `1..n` of §4.3.1 is that of the axes of the array a `faq` produces, and does not say which cells an initial condition sets); each other cell is an unknown the rest of this subsection still has to give a value. Two explicit initial conditions of one unknown that set the same cell are a conflict, refused with `conflicting_derivative` (`ConflictingDerivativeError`, esm-libraries-spec §4.7.5); two that set disjoint cells, such as `faq` right-hand sides over `i ∈ [1, 1]` and `i ∈ [2, 3]`, are not. `ic(y) ~ e` with `y` an observed is not an explicit initial condition: it is an equation of the initialization system (below).

**The initialization system.** Every other initialization equation is an equation of one system, solved at `t0`. Its equations are:

1. every initialization equation that is not an explicit initial condition: an `ic` equation whose right-hand side reads another starting value (`ic(z) ~ ic(x) + 1`), an equation whose left-hand side is an expression over starting values (`ic(x) + ic(y) ~ total`, `0 ~ g(ic(x), ic(y))`), or an `ic(y) ~ e` whose target `y` is an observed (a constraint on the starting values of the unknowns `y` reads, item 8 of §11.4.2);
2. *for a DAE,* every equation of the main system that constrains an algebraic unknown (§6.3.1: an expression-left-hand-side equation, `H*H*SO4 ~ Ksp`), with every unknown `w` in it replaced by `ic(w)`: the algebraic equations hold at `t0` too, so the starting state is **consistent**. Observeds need no such equation: an observed's starting value is its definition at the starting values (item 8 of §11.4.2).

Its **unknowns** are the starting values `ic(w)` its equations mention that nothing else gives: not set by an explicit initial condition, a run-time override or the caller's `u0` (see "Precedence"), and for a DAE the starting value of every algebraic unknown. An array unknown contributes one unknown per element.

*Declared defaults.* The declared `default` of an ODE state is that state's **known** starting value, read by every equation of the system that mentions it, unless an equation of the system is in solved form for that state: then the default yields, and the state's starting value is an unknown the equation determines. For an arrayed state this holds element by element: the default yields at the elements the solved-form equation covers, and every other element keeps the default as its known starting value. So `ic(w) ~ 2*ic(u)`, `u` a state with a default and no other initial condition, gives `w` twice `u`'s default; and `ic(x) + ic(y) ~ total` with both `x` and `y` carrying defaults has no unknown and is over-determined. A state the system has to solve for, other than through a solved-form equation, is declared without a `default` (with a `guesses` entry, §6.2, as its starting point). A default yields only to the system: an explicit initial condition and a supplied value of an ODE state are never overridden. The default of an algebraic unknown is not a known: it is a starting guess ("Solving").

**Which systems a binding must solve.** Every simulating binding MUST solve a system that is **triangular**: one whose equations can be ordered so that each, in turn, is explicit in one unknown not yet determined (`ic(z) ~ ic(x) + 1` after `ic(x) ~ 2`, `ic(b) ~ total - ic(a)` with `ic(a)` known). "Explicit in one unknown" means solved form: one side is exactly `ic(u)` and the other does not mention `ic(u)`. An equation that would have to be rearranged first is not explicit, even when it is linear and every other starting value in it is known: `ic(a) + ic(b) ~ total` with `ic(a)` known is part of the truly implicit system. `ic(D(x))` in an equation of the system is `x`'s tendency at the starting values (§11.4.2); a binding MAY support it only where `x` has a single whole-variable `D(x)` equation, and refuses any other use with `unsupported_construct`. An equation in solved form whose target is already known — set by an explicit initial condition or by a supplied value of an ODE state — is not explicit in an undetermined unknown: it is an equation of the truly implicit part (or, if every starting value it mentions is known, a surplus equation the balance refuses). An equation that reads one element, `index(ic(u), k) ~ e`, is not in solved form either; it is one scalar equation. It solves such a system by substitution, in that order. A system with a part that is **truly implicit** — a set of equations that has to be solved simultaneously, or one equation not explicit in its unknown (`0 ~ g(ic(x), ic(y))`, `ic(H)*ic(H)*ic(SO4) ~ Ksp`) — MAY be solved by a binding that has a nonlinear solver. A binding that has none MUST refuse it at build with `unsupported_construct` naming the initialization system and the equations of its implicit part, and MUST NOT start the run from the guesses. A caller that solves the implicit part itself asks for it with `esm_problem`'s `strip` class `initialization` (API_SPEC.md §5.8). An equation in solved form that reads a starting value the implicit part determines belongs to the implicit part as well: it is refused with it, or stripped with it, and never evaluated from a guess. The implicit part determines only the starting values its own equations leave undetermined: a value an equation in solved form has already given, in the order above, is a known of the implicit part, neither one of its unknowns nor a reason to remove an equation that reads it. When the algebraic equations of a DAE are stripped (`strip` class `algebraic`, API_SPEC.md §5.8), the starting value of an algebraic unknown that no explicit initial condition sets is the caller's to find: an initialization equation that reads it belongs to the implicit part.

**Balance.** Each unknown of the system must be determined exactly once: the system has as many scalar equations as scalar unknowns, and its incidence (which unknowns each equation mentions) admits an assignment of a distinct equation to every unknown. A build checks this before it evaluates anything and refuses a system that fails it with **`ic_system_unbalanced`**, naming whether it is over- or under-determined, the unknowns no equation is left to determine, and the equations no unknown is left for. Two explicit initial conditions that set one cell are a conflict (`conflicting_derivative`, above). A binding MAY check the assignment per variable, with each variable's and each equation's element count as its capacity, rather than per element; a per-element matching may replace that check in a later version.

**What `validate` reports.** Whether the system balances depends on supplied values and on the classification of the flattened system, which only a build has. `validate` reports `ic_system_unbalanced` only for over-determination the document shows by itself, before any supplied value: the initialization equations of one model that are not explicit initial conditions, counted in scalar equations, outnumber the cells of the starting values they mention that are not set by an explicit initial condition. In this count an equation one of whose sides is a `faq` with output indices has one scalar equation per cell of that `faq`'s ranges, and any other equation has one; a starting value counts all its cells unless an explicit initial condition of the same model sets every one of them, so an explicit `faq` over some of its cells removes none. `validate` reads every `ic(y)` of the document as a starting value, whether or not `y` turns out to be an observed, and makes no finding on a model whose count needs an extent it cannot read (an index set without a size, a scoped name, `ic(D(x))`). Everything else in the balance is checked at build.

**Solving.** The system is solved at `t0` in the start-of-run scope. Each unknown starts from its supplied value if it is an algebraic unknown ("Precedence"), else its `guesses` entry (§6.2), else its declared `default`, else `0`. A solve that does not converge, or converges to a non-finite value, is refused with **`ic_system_unsolved`**, naming the equations whose residual stayed above the tolerance and the guesses it started from; a build MUST NOT start the run from the guesses instead.

**Arrays.** An initialization equation over arrays is elementwise, aligned by index-set name (§4.3.4 rule 1). The result's index sets are those of the `ic` target for an explicit initial condition; for any other equation they are the union of its named operands' (§4.3.4, "An undeclared result takes the union"). Each element is one scalar equation of the system. MOSAIC's Kelvin document writes `ic(aw) ~ aw0` with `aw` over `[lev, bin]` and `aw0` over `[lev]`: an explicit initial condition whose right-hand side repeats along `bin`. An operand with an index set the result does not have is refused with `array_shape_mismatch` (§4.3.4), as in any equation.

**Precedence.** A **supplied value** is the caller's `u0` entry at problem construction (API_SPEC.md §5.8), else a run-time override (`test.initial_conditions`, `analysis.initial_state`). What it does depends on the unknown:

- For an **ODE state** (a differential state, §6.3.1), a supplied value is that element's starting value. It is a **known** of the initialization system, not an unknown: equations that mention it read the supplied value. If that leaves the system over-determined, the build refuses it with `ic_system_unbalanced`, naming the supplied value.
- For an **algebraic unknown** — of a DAE, or of a model with no time derivative — a supplied value is a **starting guess** for the solve, never a constraint. It replaces the unknown's `guesses` entry. The element's starting value is the one the initialization system gives it, and the supplied value is that only where no initialization equation reaches the element. This is how a consistent-initialization solver treats a full `u0`: the differential states are fixed and the algebraic unknowns are adjusted until the algebraic equations hold. An algebraic unknown is determined by the algebraic equations at `t0`, so fixing it as well would over-determine every DAE. **A full `u0` passed to a DAE is therefore never refused for including its algebraic unknowns.**

Per element, a starting value then comes from the first of:

1. a supplied value of an ODE state;
2. an initialization equation: an explicit initial condition, or the solve of the initialization system;
3. a supplied value of an algebraic unknown that no initialization equation reaches;
4. the declared `default`.

A `default` is never an equation of the system. The default of an ODE state is a known of the system, which yields only to an equation in solved form for that state ("Declared defaults", above); the default of an algebraic unknown is a starting point for the solve after the supplied value and the `guesses` entry; and either is the value of an element nothing else reaches.

**Diagnostics.** `ic_reads_state` (§11.4.2) for a trajectory read, including an equation that mixes `ic` values with trajectory values; `ic_system_unbalanced` and `ic_system_unsolved` above; `unsupported_construct` for a truly implicit system a binding cannot solve; `array_shape_mismatch` for an operand that cannot align, or a right-hand side that sets a cell the target does not have; `E_TREEWALK_MISSING_INITIAL_VALUE` (§11.4) for an unknown that still has no starting value.

#### 11.4.4 Migration from `initialization_equations` (esm 2.5.0)

`initialization_equations` (§6.2) is deprecated. A loader reading a model that carries it rewrites each of its equations by replacing every reference to an unknown `w` — bare, scoped or indexed (`index(w, i)` becomes `index(ic(w), i)`), wherever it sits in the expression, the arguments an operator call binds (§9.6.12) included — with `ic(w)`, and every time derivative `D(w)` with `ic(D(w))` (not `D(ic(w))`: the derivative of a constant is zero), appends the result to the model's `equations` in the field's order, removes the field, and reports the warning `deprecated_field` (§9.6.6), as it does for `expression_templates` (§9.6.12). Parameters, `t` and coordinate names are not rewritten. The old field does not survive into the loaded or emitted document.

So `x ~ x0` becomes the explicit initial condition `ic(x) ~ x0`; `u ~ faq(i: A*i + index(v, i))` becomes `ic(u) ~ faq(i: A*i + index(ic(v), i))`; `H*H*SO4 ~ Ksp` becomes `ic(H)*ic(H)*ic(SO4) ~ Ksp`, an equation of the initialization system; and the steady-state condition `D(x) ~ 0` becomes `ic(D(x)) ~ 0`, `x`'s tendency at the starting values.

**An initial condition of a parameter.** A parameter has no starting value, but documents written before 2.5.0 set one this way, for a parameter an event later changes. The rewrite moves each such equation into the parameter's declaration instead: an equation of `initialization_equations` whose left-hand side is a declared parameter `k` of the model (bare, or `ic(k)`), and, in a document declaring esm below 2.5.0, an equation of `equations` whose left-hand side is exactly `ic(k)`, becomes `k`'s `default`, the equation is removed, and the loader reports `deprecated_field`. Its right-hand side must be a number; any other is refused with `ic_invalid_argument`. The value replaces a `default` `k` already declares. In a document declaring esm 2.5.0 or later, `ic(k)` of a parameter is refused (§4.2).

**A model with no time derivative.** A model none of whose equations has a `D` left-hand side (`system_kind` `"nonlinear"`, §6.3.1) has no run to start: its unknowns are solved for by its own equations, and its initialization equations were only ever starting points for that solve. For such a model the loader moves each initialization equation `v ~ e`, whose left-hand side is a bare unknown, into `guesses` as `guesses[v] = e` instead, and reports `deprecated_field`; an entry `guesses` already has for `v` is kept and the equation dropped. Any other initialization equation of such a model has no meaning as a starting point, and the loader rejects the document with `deprecated_field` reported as an error, naming the equation. `tests/valid/nonlinear_isorropia_shape.esm`'s `SO4 ~ T_SO4` and `H ~ …` become `guesses` entries.

**Balance.** The separate balance that §4.9.4 gave the old block is the initialization balance of §11.4.3. The rewritten equations mention `ic`, so they stay out of the main balance as before.

**ModelingToolkit export.** An exporter maps an explicit initial condition `ic(u) ~ e` to `u`'s initial value (`u => e` in the problem's `u0` or the system's defaults), every other initialization equation to `initialization_eqs` with each `ic(w)` written as `w`, and `guesses` to the system's guesses. The algebraic equations of a DAE are not exported a second time: ModelingToolkit's own consistent initialization adds them.

### 11.5 Boundary conditions

Boundary conditions are **not** a declarable construct — there is no `boundary_conditions` field and no boundary-condition op. A discretized spatial operator over a finite domain is inseparable from its boundary treatment, so the boundary condition lives **inside the discretization rewrite rule** that lowers a `partial` (or any other operator call) to a `faq` + `makearray` stencil: the interior region is the stencil, and the boundary-face `makearray` regions encode the BC (Dirichlet → fixed value; Neumann/zero-gradient → one-sided difference; Robin → the solved boundary expression; a seam shared with another variable → an `index` into that variable; periodic → the gather's periodic policy, no override). See §9.6.8. A boundary condition therefore cannot be specified anywhere outside its discretization rule.

**BCs from data.** The boundary-face value may be an `index` into a **data-fed parameter** (one whose `update` draws from a `data_sources` entry) exactly as it may index any other variable — so a Dirichlet or seam boundary value can be supplied from data (`index(O3_boundary, …)` in the boundary region). This is the same index-into-another-variable mechanism; it needs no special construct.

---

## 12. (Reserved)

The former **Interfaces** section was removed in v0.8.0. Cross-grid coupling between components on different domains is now expressed as ordinary regridding expressions in the coupling relationship between two variables (§8.6, §10.5) — a `faq` (FAQ) over index sets, not a separate interface construct. The section number is retained so §13–§15 references stay stable.

---

## 13. Complete Examples

### 13.1 Atmospheric Chemistry with Advection

A minimal but complete `.esm` file representing atmospheric chemistry with advection:

```json
{
  "esm": "1.0.0",
  "metadata": {
    "name": "MinimalChemAdvection",
    "description": "O3-NO-NO2 chemistry with advection over a lon-lat grid and external meteorology",
    "authors": ["Chris Tessum"],
    "created": "2026-06-30T00:00:00Z"
  },

  "index_sets": {
    "lon": { "kind": "interval", "size": 144 },
    "lat": { "kind": "interval", "size": 91 }
  },

  "reaction_systems": {
    "SimpleOzone": {
      "reference": { "notes": "Minimal O3-NOx photochemical cycle" },
      "species": {
        "O3":  { "units": "mol/mol", "default": 40e-9,  "description": "Ozone" },
        "NO":  { "units": "mol/mol", "default": 0.1e-9, "description": "Nitric oxide" },
        "NO2": { "units": "mol/mol", "default": 1.0e-9, "description": "Nitrogen dioxide" }
      },
      "parameters": {
        "T":    { "units": "K", "shape": [],
                  "update": { "kind": "data", "source": "GEOSFP",
                              "from": { "file_variable": "T2M" } },
                  "description": "Temperature, from reanalysis" },
        "M":    { "units": "molec/cm^3", "default": 2.46e19, "description": "Air number density" },
        "jNO2": { "units": "1/s", "default": 0.005, "description": "NO2 photolysis rate" }
      },
      "reactions": [
        {
          "id": "R1",
          "name": "NO_O3",
          "substrates": [
            { "species": "NO", "stoichiometry": 1 },
            { "species": "O3", "stoichiometry": 1 }
          ],
          "products": [
            { "species": "NO2", "stoichiometry": 1 }
          ],
          "rate": { "op": "*", "args": [1.8e-12, { "op": "exp", "args": [{ "op": "/", "args": [-1370, "T"] }] }, "M"] }
        },
        {
          "id": "R2",
          "name": "NO2_photolysis",
          "substrates": [ { "species": "NO2", "stoichiometry": 1 } ],
          "products": [
            { "species": "NO", "stoichiometry": 1 },
            { "species": "O3", "stoichiometry": 1 }
          ],
          "rate": "jNO2"
        }
      ]
    }
  },

  "models": {
    "Advection": {
      "reference": { "notes": "First-order advection of each transported field over the lon-lat grid" },
      "variables": {
        "u_wind": { "type": "parameter", "units": "m/s", "shape": ["lon", "lat"],
                     "update": { "kind": "data", "source": "GEOSFP",
                                 "from": { "file_variable": "U10M" } } },
        "v_wind": { "type": "parameter", "units": "m/s", "shape": ["lon", "lat"],
                     "update": { "kind": "data", "source": "GEOSFP",
                                 "from": { "file_variable": "V10M" } } },
        "dx": { "type": "parameter", "units": "m", "default": 27750.0, "description": "Eastward grid spacing" },
        "dy": { "type": "parameter", "units": "m", "default": 27750.0, "description": "Northward grid spacing" }
      },
      "operators": {
        "central_grad_lon_zero_grad_bc": {
          "params": ["f"],
          "match": { "op": "grad", "args": ["f"], "dim": "lon" },
          "body": {
            "op": "makearray",
            "regions": [ [[2, 143], [1, 91]], [[1, 1], [1, 91]], [[144, 144], [1, 91]] ],
            "values": [
              { "op": "faq", "output_idx": ["i", "j"], "args": ["f"],
                "ranges": { "i": [2, 143], "j": { "from": "lat" } },
                "expr": { "op": "/", "args": [
                  { "op": "-", "args": [
                    { "op": "index", "args": ["f", { "op": "+", "args": ["i", 1] }, "j"] },
                    { "op": "index", "args": ["f", { "op": "-", "args": ["i", 1] }, "j"] } ] },
                  { "op": "*", "args": [2, "dx"] } ] } },
              { "op": "faq", "output_idx": ["j"], "args": ["f"], "ranges": { "j": { "from": "lat" } },
                "expr": { "op": "/", "args": [
                  { "op": "-", "args": [ { "op": "index", "args": ["f", 2, "j"] }, { "op": "index", "args": ["f", 1, "j"] } ] }, "dx" ] } },
              { "op": "faq", "output_idx": ["j"], "args": ["f"], "ranges": { "j": { "from": "lat" } },
                "expr": { "op": "/", "args": [
                  { "op": "-", "args": [ { "op": "index", "args": ["f", 144, "j"] }, { "op": "index", "args": ["f", 143, "j"] } ] }, "dx" ] } }
            ]
          }
        },
        "central_grad_lat_zero_grad_bc": {
          "params": ["f"],
          "match": { "op": "grad", "args": ["f"], "dim": "lat" },
          "body": {
            "op": "makearray",
            "regions": [ [[1, 144], [2, 90]], [[1, 144], [1, 1]], [[1, 144], [91, 91]] ],
            "values": [
              { "op": "faq", "output_idx": ["i", "j"], "args": ["f"],
                "ranges": { "i": { "from": "lon" }, "j": [2, 90] },
                "expr": { "op": "/", "args": [
                  { "op": "-", "args": [
                    { "op": "index", "args": ["f", "i", { "op": "+", "args": ["j", 1] }] },
                    { "op": "index", "args": ["f", "i", { "op": "-", "args": ["j", 1] }] } ] },
                  { "op": "*", "args": [2, "dy"] } ] } },
              { "op": "faq", "output_idx": ["i"], "args": ["f"], "ranges": { "i": { "from": "lon" } },
                "expr": { "op": "/", "args": [
                  { "op": "-", "args": [ { "op": "index", "args": ["f", "i", 2] }, { "op": "index", "args": ["f", "i", 1] } ] }, "dy" ] } },
              { "op": "faq", "output_idx": ["i"], "args": ["f"], "ranges": { "i": { "from": "lon" } },
                "expr": { "op": "/", "args": [
                  { "op": "-", "args": [ { "op": "index", "args": ["f", "i", 91] }, { "op": "index", "args": ["f", "i", 90] } ] }, "dy" ] } }
            ]
          }
        }
      },
      "equations": [
        {
          "lhs": { "op": "D", "args": ["_var"], "wrt": "t" },
          "rhs": {
            "op": "+", "args": [
              { "op": "*", "args": [{ "op": "-", "args": ["u_wind"] }, { "op": "grad", "args": ["_var"], "dim": "lon" }] },
              { "op": "*", "args": [{ "op": "-", "args": ["v_wind"] }, { "op": "grad", "args": ["_var"], "dim": "lat" }] }
            ]
          }
        },
        {
          "lhs": { "op": "ic", "args": ["_var"] },
          "rhs": 1.0e-9
        }
      ]
    }
  },

  "data_sources": {
    "GEOSFP": {
      "kind": "grid",
      "source": {
        "url_template": "https://portal.nccs.nasa.gov/datashare/gmao/geos-fp/das/Y{date:%Y}/M{date:%m}/D{date:%d}/GEOS.fp.asm.tavg1_2d_slv_Nx.{date:%Y%m%d_%H%M}.V01.nc4"
      },
      "temporal": {
        "start": "2014-01-01T00:00:00Z",
        "end":   "2099-12-31T23:59:59Z",
        "file_period": "PT1H",
        "frequency":   "PT1H",
        "records_per_file": 1
      },
      "metadata": { "tags": ["meteorology", "reanalysis"] }
    }
  },

  "coupling": [
    { "type": "operator_compose", "systems": ["SimpleOzone", "Advection"] }
  ],

  "domain": {
    "temporal": { "start": "2024-05-01T00:00:00Z", "end": "2024-05-03T00:00:00Z" },
    "element_type": "Float32"
  }
}
```

The spatial axes (`lon`, `lat`) are `index_sets`; the `Advection` model's variables are shaped over them, and `grad` is lowered by the in-file `central_grad_*_zero_grad_bc` rewrite rules (§9.6.8) — each a `makearray` that combines the interior central-difference `faq` with the two boundary-face regions encoding the zero-gradient condition. The boundary conditions live **inside** the discretization rule; there is no separate boundary-condition declaration. Wind and temperature come from the `GEOSFP` source as ordinary data-fed parameters — declared on the models that use them, with a `data` update naming the source. Note what is *absent* from the `coupling` block as a result: the three `variable_map` edges that used to wire loader fields into the two models are gone, because the parameter now *is* the loaded field.

**Note:** Every component shares the single `domain`; there is no per-model domain field. A model is spatial if its variables are shaped over index sets, 0-D otherwise.

## 14. Design Principles

### Full specification is mandatory for models and reactions

Every equation, species, reaction, parameter, and variable must be present in the `.esm` file. This guarantees:

- A parser in **any language** can reconstruct the mathematical system
- Models are **reproducible** without access to specific software versions
- The format is **archival** — it remains meaningful years later even if packages change
- **Diffs are meaningful** — every change to the science is visible in version control

### Registration is confined to I/O and update handlers

Two things are runtime-specific and cannot be meaningfully serialized as math:
**data sources**, which involve I/O, format adapters, and large external grids;
and **update handlers** (§5.5), which run control logic at update time. (A source
is pure I/O — it does not regrid; transferring its fields onto a model's target
grid is a model concern, §8.) The `.esm` file declares *what* they provide and
*what* they need, but delegates *how* to the runtime. Everything else is math in
the file. State-mutating numerical schemes (advection, diffusion stencils, deposition algorithms) are **not** an externally-registered mechanism: they are expressed as `partial` terms (or other operator calls) in model equations, lowered by discretization rewrite rules (§9.6.8). Pure callables embedded inside expressions are **not** an externally-registered mechanism either: they are operator definitions (§9.6), most from the standard library (§9.7.1), whose bodies are trees of §4.2 operators.

### Expression AST over string math

String-based math (LaTeX, Mathematica, sympy) requires building a parser for every target language. The JSON AST is immediately parseable everywhere and supports programmatic transformation.

### Reaction systems are distinct from ODE models

Reaction networks are a higher-level, more constrained representation. Keeping them separate from raw ODE models:

- Preserves **chemical meaning** (stoichiometry, mass action semantics)
- Enables **analysis** (conservation laws, stoichiometric matrices, deficiency theory) without equation manipulation
- Maps naturally to **multiple simulation types** (ODE, SDE, jump/Gillespie) from the same declaration
- Avoids the error-prone manual derivation of ODEs from reaction networks

### Coupling is first-class

The composition rules are arguably more important than the individual models, since they capture the scientific decisions about how processes interact. Making coupling explicit and inspectable is essential for understanding and reproducing complex Earth system models.

### Coupling across grids is a regridding expression

Coupling between components on different grids (or from a data-fed parameter's native grid onto a model's) carries its geometry in the coupling entry's `transform` — a `faq` regridding expression that maps the source field onto the target grid (slicing, overlap-area weighting, interpolation). There is no separate interface or geometry-relationship construct; the regridding is an ordinary FAQ over index sets, the same algebra as everything else in the format. This means:

- Grid transfer is expressed with the same `faq` machinery as discretization and reductions — one mechanism, not a special geometry layer.
- A reusable regridding rule can be factored as an `operators` rewrite rule and shared across coupling entries.

### 0D systems are first-class coupling intermediaries

Many physical parameterizations are algebraic or ODE systems with no intrinsic spatial dimensions — they compute pointwise relationships (e.g., wind speed → fire spread rate, bulk surface fluxes). Rather than embedding these calculations in the spatial model's equations, they are declared as separate 0D models with explicit coupling. This preserves modularity: the same 0D parameterization can be swapped, tested independently, or coupled to different spatial domains.

### Coupled systems flatten to a single equation system

The composition of multiple models and reaction systems resolves to a **single flat equation system** with dot-namespaced variables (`Atmosphere.Chemistry.O3`). This is not merely a convenience — it is the canonical intermediate representation that all downstream operations (simulation, validation, graph construction) consume. Dot-namespacing preserves provenance (you can always trace a variable back to its originating component) while producing a system that maps directly to a single solver object (an MTK `ODESystem` in Julia, a single ODE integrator call in Python). The separation between modular component definitions (in the `.esm` file) and the unified flat system (produced by flattening) mirrors the distinction between source code and compiled output: the file is for humans and version control, the flattened system is for machines and solvers.

---

## 15. Future Considerations

- **Formal JSON Schema** — A `.json` schema file for automated validation
- **Binary variant** — MessagePack or CBOR for large mechanisms (hundreds of species/reactions)
- **Semantic diffing** — CLI tools that understand `.esm` structure for meaningful diffs
- **Stoichiometric matrix export** — Direct computation of substrate/product/net stoichiometry matrices from the reaction system section
- **Unit validation** — Tooling for dimensional analysis across coupled systems
- **Provenance hashing** — Content-addressable hashing of model components for reproducibility
- **SBML interop** — Import/export to Systems Biology Markup Language for broader compatibility
- **Web editor** — Visual model composition interface producing `.esm` files

---

## Appendix A. Analysis Result Shape

The value an analysis run produces (§6.7.6), as its canonical JSON. Field names and their order are part of the contract. A number that does not exist — a hole left by a failed run (§6.7.6), or a value that is not finite — is JSON `null`, never NaN. A document's results are an array of these objects in document order: components in the order the document declares them (models, then reaction systems), and each component's analyses in array order.

```jsonc
{
  "component": "Model",                   // the component's name
  "analysis": "rate_sweep",               // the analysis id
  "times": [0.0, 36.0, /* … 101 values */ 3600.0],   // the output grid, §6.7.5
  "sweep": null | { "dimensions": [ { "parameter": "k", "values": [/* after §6.7.3 */] } ] },
  "runs": [                               // run order, §6.7.3; exactly one entry without a sweep
    { "index": [0, 3],                    // grid index; [] without a sweep
      "parameters": { "k": 0.001, "j": 2.0 },   // this run's swept values; {} without a sweep
      "status": "success",                // or "failed"
      "error": null }                     // the message, when failed
  ],
  "failures": [5, 17],                    // positions in `runs` that failed
  "plots": [
    // every plot carries "id", "type", "error" (null, or why it has no data);
    // a plot with an error has no other fields
    // line / scatter, x = t or a model variable: series outermost, runs innermost
    { "id": "p", "type": "line", "error": null,
      "series": [ { "name": "O3", "variable": "O3", "parameters": { "k": 0.001 },
                    "x": [/* per time */], "y": [/* per time */] } ] },
    // line / scatter, x = a swept parameter: one series per declared series and
    // combination of the other dimensions; "parameters" holds those dimensions' values
    { "id": "q", "type": "line", "error": null,
      "series": [ { "name": "O3", "variable": "O3", "parameters": {},
                    "x": [/* sweep values of x */], "y": [/* values at time_span.end */] } ] },
    // heatmap: z[j][i] = row j over the y values, column i over the x values
    { "id": "h", "type": "heatmap", "error": null,
      "x": { "variable": "j", "values": [...] }, "y": { "variable": "k", "values": [...] },
      "value": { "variable": "O3", "reduce": "final", "at_time": null },
      "z": [[...], ...] },
    // field_slice: one entry per run; x = cell centers of the plotted dimension
    { "id": "s", "type": "field_slice", "error": null, "at_time": 0.1,
      "pinned_coords": { "z": 0.05 },     // each snapped to its cell center
      "slices": [ { "parameters": {}, "x": [...], "y": [...] } ] },
    // field_snapshot: one entry per run; z[j][i] as for a heatmap
    { "id": "f", "type": "field_snapshot", "error": null, "at_time": 0.1,
      "pinned_coords": {},
      "snapshots": [ { "parameters": {}, "x": [...], "y": [...], "z": [[...]] } ] }
  ]
}
```

- **Series names.** A series is named by its `series` entry's `name`; under the `y`-array shorthand, and for a single `y`, by the axis `label`, else its `variable` (§6.7.4).
- **A heatmap's `value`** is the reduction applied: `reduce` is the given or default reduction and `at_time` is `null`, or, when the plot reads `at_time`, `reduce` is `null` and `at_time` the time.
- **`pinned_coords`** lists the pinned dimensions in the order of the field's `shape`.
- **A failed run** supplies no numbers. A line series over time of a failed run is all `null`s, `x` and `y`; over a swept parameter its point keeps its swept `x` and has a `null` `y`. Its heatmap cell is `null`. Its field slice or snapshot keeps the cell centers and has `null` values.
- **An analysis that fails as a whole** (§6.7.6) is reported in its place in the array as `{"component": …, "analysis": …, "error": "…"}`.

