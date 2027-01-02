# Migration guide

This release harmonizes the EarthSciAST public API across all six bindings. It
carries three coordinated bodies of change:

- **Document I/O and version constants** — `load`, `save` and `VERSION` split
  into entry points that mean one thing each, in all five language bindings.
- **The simulation surface** — `simulate` is replaced by an `EsmProblem` you
  build and a `solve` you run, in Julia, Python and Rust.
- **The tidy-and-lock pass** — the reconciliations recorded in
  `API_SPEC.md` §8, plus Rust's encapsulation (H-3), Python's layering (H-4)
  and the one-CLI rule (H-5). After it, CI
  compares every pull request's public surface with its base's (`API_SPEC.md` §9).

It also carries changes to the **`.esm` document format** itself, which
affect your documents rather than your code: the **esm 2.0.0** break, which
removes every external function from the expression AST (next section), two
smaller changes in Part II, and **esm 2.4.0**, after which `grad`, `div`
and `laplacian` are ordinary operator names and the `"pde"` system kind is
gone (Part IV, "esm 2.4.0").

This guide is organised for someone with a working codebase who wants to know
what breaks and what to write instead. If you have five minutes, read Part I.

---

## How to read a row

Every row in this guide carries a kind:

| Kind | Meaning |
|---|---|
| `deleted` | The old spelling is **gone**. Your code stops compiling (or raises `AttributeError` / `MethodError` / `NameError`). The row gives the expression that replaces it. |
| `alias` | Renamed, with the old spelling kept as a **deprecated alias for one minor release** (`API_SPEC.md` §10). It still works today and is removed at the next major. CI reports the removal of either spelling, so neither can vanish silently. |
| `semantics` | **Same name, different behaviour.** Nothing fails to compile. These are the dangerous ones. |
| `packaging` | Affects how you install, depend on or import — not what the symbols are called. |
| `format` | Affects `.esm` **documents**, in every binding at once. |
| `new` | Pure addition. Nothing to migrate; listed because it is the replacement some `deleted` row points at. |

Where a deprecation alias exists, it disappears **at the next major release**.
Aliases are not a permanent compatibility layer; they exist so you can move at
your own pace inside one minor.

---

# esm 2.0.0 — the external functions leave the expression AST (`format`)

esm 2.0.0 removes every operator whose evaluation needed code outside the
expression AST. Each one is now an expression template in the standard library
(`lib/*.esm`), imported from `esm:std/<file>.esm` with
`expression_template_imports` and applied with `apply_expression_template`
(esm-spec §4.2 "Removed ops", §9.2, §8.6.1). A template body is ordinary AST, so
every binding evaluates it with the same core operators.

| Removed (1.x) | 2.0.0 replacement | Kind |
|---|---|---|
| `fn` with `datetime.year` … `datetime.is_leap_year` | the template of the same name in `esm:std/calendar.esm` | `format` |
| `fn` with `interp.searchsorted` / `interp.linear` / `interp.bilinear` | `searchsorted(x, xs, n)` / `linear(table, axis, x, n)` / `bilinear(table, axis_x, axis_y, x, y, nx, ny)` in `esm:std/interp.esm`; each axis length is now an explicit parameter | `format` |
| the `function_tables` block and `table_lookup` | the table's data and axes as `const` arrays, read by `linear` / `bilinear` | `format` |
| `skolem` | a scalar integer key: `pair_key` / `edge_key` in `esm:std/relational.esm`, or one integer column per component for a `join.on` key | `format` |
| `rank` | the member's loop index over the `distinct` set, or `rank_of` / `rank_of_set` | `format` |
| `argmin` / `argmax` | the `argmin` / `argmax` templates, or `argmin_where` / `argmax_where` when the candidates are filtered or joined | `format` |
| `polygon_intersection_area` (and its `manifold` field) | `overlap_area_planar`, or `overlap_area_spherical` over a `lonlat_to_unit` stack, in `esm:std/geometry.esm` | `format` |
| `intersect_polygon` | none | `format` |
| `aggregate`, the deprecated spelling of `faq` | `faq` (the same node); the `deprecated_op_alias` warning is gone with it | `format` |

**Loading.** A 2.0.0 binding rejects a document that uses any of these, whatever
`esm` it declares, with the hard error `removed_op`. The error names the
operator or field and the node path. No binding rewrites the document for you
at load. A 1.x document (1.0.0–1.3.0) that uses none of them loads unchanged,
on its own or mounted or imported into a 2.0.0 document; the 1.x version checks
(`faq_version_too_old`, the `solver_*` and `const_units` gates) still apply to
it, so you only need the codemod for documents that use a removed operator.

**`migrate()`.** Each binding's `migrate` / `can_migrate` relabels a 1.x
document as 2.0.0 when it uses none of the removed operators or fields. When it
uses one, `migrate` refuses with `removed_op` and points at the codemod.

**The codemod.** One reference implementation, in Python, rewrites a 1.x
document into 2.0.0: each removed node becomes its template call, the component
gains the matching `expression_template_imports` entry, `function_tables` data
moves inline, and `esm` becomes `2.0.0`.

```bash
python -m earthsci_ast.migrate model.esm                # rewrite in place
python -m earthsci_ast.migrate old.esm -o new.esm        # write elsewhere (one input)
python -m earthsci_ast.migrate *.esm --check             # write nothing; exit 1 if a file would change
```

From Python, call `earthsci_ast.migration.migrate_document(doc)`. A
multi-component `skolem` key needs the range of each component before it can
become a `pair_key`; pass them with `--key-bounds` (`key_bounds=` in Python).
The codemod refuses, naming the node, what has no replacement:
`intersect_polygon`, an `fn` outside `datetime.*` / `interp.*`, a table declaring
`out_of_bounds: "error"`, and `skolem` / `rank` shapes it cannot map.

**What changes numerically.** The calendar, interpolation, table and key
templates reproduce the removed operators' `binary64` results. Three things
differ:

- The overlap-area templates agree with the old geometry backends within the
  CONFORMANCE_SPEC §5.8.2 tolerance, not bit for bit. There is no `geodesic`
  model; a `geodesic` document becomes `overlap_area_spherical`, the same
  great-circle model the backends used.
- `argmin` / `argmax` templates let a NaN candidate win at its first occurrence;
  the operators skipped a NaN after the first candidate.
- The calendar templates return NaN for `|t| ≥ 2^52` s, where `datetime.*`
  answered or raised `closed_function_overflow`.

The removed operators' own diagnostics (`unknown_closed_function`, the
`interp_*`, `searchsorted_*`, `table_*`, `table_lookup_*` and
`closed_function_*` codes, `geometry_manifold_invalid`) are gone with them.

**Float32.** A template is an ordinary expression, so under `element_type:
"Float32"` it evaluates in binary32 (esm-spec §11.3.1); nothing refuses it. The
calendar templates lose precision there: a present-day Unix time in seconds is
far above binary32's exact-integer range (2²⁴), so `julian_day` and the other
fields are not exact.

---

# Part I — Start here: the changes that do not fail to compile

Everything below keeps its old name and its old call shape. Your build stays
green and your program does something different. Audit these first.

| Binding | Symbol | What changed | How it shows up |
|---|---|---|---|
| Python, Rust, Go | `lower_enums` / `LowerEnums` | Now **pure**. It returns the lowered document instead of writing through its argument. | Python: your document is silently **not lowered**, no error. Go and Rust: the signature moved with it, so the compiler catches you. |
| Julia | enum lowering | Raises `EnumLoweringError`, not `ParseError`. | A `catch e; e isa ParseError` stops matching and the error escapes your handler. |
| all five | `validate` | Takes a **typed document** only. Path and text moved to `validate_path` / `validate_text`. Python's sniff is gone. | Python and TypeScript raise `TypeError`; Julia raises `MethodError`. A compile error in Rust and Go. |
| Go | `Validate` | Returns the four-field `*ValidationResult`, not `*DetailedValidationResult`. | Compile error on `.Valid` / `.Messages` — but a caller that only nil-checked the pointer now reads a *different verdict shape*. |
| Go | `SystemKind`, `EffectiveSystemKind` | Lost the `domain` argument. | Compile error (arity). |
| Rust | `stoichiometric_matrix` | Species are in **declaration order**, no longer sorted by name. | Row order of the matrix changes. Indices you cached are wrong. |
| Go | `DeriveODEs`, `StoichiometricMatrix` | Same: declaration order, read from the authored JSON key order. | As above. |
| Rust | `derive_odes` | Now copies `system.parameters` into the derived model's `variables`. | The derived model *closes* where it previously had undeclared variables. Counts change. |
| Go | `Substitute` | Single-pass, no longer transitive. `Substitute("a", {a: b, b: c})` returns `"b"`, not `"c"`. | Chained renames that were silently mis-applied now apply correctly. Goldens change. |
| Julia, Python, Rust | `solve` default tolerances | `reltol = 1e-4`, `abstol = 1e-6` everywhere — **looser** than Rust's and Python's old defaults. | Trajectory assertions fail. |
| Julia, Python, Rust | a failed **build** | Raises instead of returning a failed result. | Code inspecting `result.success` for build failures never sees it; the exception propagates. |
| Julia | `derive_odes` / `flatten` on a reaction system | A species whose net stoichiometry is zero in every reaction gets **no equation**, where Julia used to emit `D(X, t) = 0`. The other four bindings already omitted it. | `equations`, `equation_count` and equation ORDER change; a `couple` `additive` edge onto such a species now BECOMES its tendency instead of summing onto a zero. Simulation results do not change — see the Julia section below. |
| Python | `UnitWarning.path` | Was the string `"unit_validation"` at every site; is now `""` (the document root). | A consumer matching on that literal stops matching. |
| Python | index-set merge | A model-nested `index_sets` now **merges over** the document-scoped registry instead of being invisible to it. | Different resolution verdicts on pre-0.8.0-shaped documents. |
| Julia | diagnostic pointers | A scalar `update: {...}` no longer reports a synthetic `/0` segment. | A consumer matching on diagnostic JSON Pointers sees a different path. |
| all five | `from_faq` | Resolves against the **whole document**, not one model. | Documents that used to be rejected now load; duplicate node ids that used to be legal now fail. |
| all five | inline-test `tolerance` | Resolves **per field** over four levels (esm-spec §6.6.4): `abs` and `rel` each come from the innermost of assertion / test / model / implementation default that declares that field. A level declaring only one bound no longer masks the other from an enclosing level. | An assertion that declares only `abs` now also carries whatever `rel` its test or model declared — or, if none does, the `1e-6` default. Write `rel: 0` for an absolute-only comparison. The resolved bound can only get LOOSER, so nothing that passes starts failing; 56 assertions in the shipped corpus change, and the 69 that would have picked up the default `rel` were given an explicit `rel: 0` instead, so their enforced bounds do not move. |
| Rust | `esm graph` CLI | Output changed in all three formats; `--level=expression` now works. | Any golden capturing CLI output. |

Each of these is expanded in the per-binding table it belongs to.

---

# Part II — The document format changed

These changes are `format`-kind: they apply to `.esm` documents in every
binding at once, whether or not you touch any API.

### `from_faq` resolves at DOCUMENT scope

`index_sets` is a **document-scoped** registry — `esm-schema.json` declares it
only at `/properties/index_sets`. But every binding resolved a
`kind: "derived"` entry's `from_faq` against the expression nodes of **one
model**. Those two facts cannot both be right: the same registry entry is
visible to every model in the document, so an entry that can only name one
model's nodes is incoherent.

`from_faq` now resolves against the whole document. A consuming model's
reference graph gains a real vertex for a producer in another model, at path
`models/<Model>/<local path>`, so the partition pass can walk
`index_set -> node` across the model boundary. A `from_faq` naming no node
**anywhere** is still `unknown_faq_node` / `E_REF_UNKNOWN_FAQ_NODE`, with the
message widened from "in model 'X'" to "in the document".

**This makes previously-rejected documents load.**
`tests/valid/wildfire_atmosphere_ocean.esm` — the atmosphere model consuming a
candidate-pair set produced by the ocean model — resolved in *no* binding
before, and its `from_faq` resolves now.

Public signatures are unchanged. `build_reference_graph(model, model_name, …)`
still takes one model and keeps the per-model check, because a direct caller
holds a model and no document; `resolve_references(document)` is the entry
point that has a document and threads the document-wide node map into every
build.

### An expression-node `id` must now be unique per DOCUMENT

This follows from the above and is the one genuinely **breaking** format
change: the schema required a node `id` to be unique "among the expression
nodes of its model". A cross-model `from_faq` would then be ambiguous, so
uniqueness widens to the document.

**A document that reused an `id` across two models was legal and is now
invalid.** The same id in two models is the load-time diagnostic
`duplicate_node_id` (formerly each binding's private `E_REF_DUPLICATE_NODE_ID`),
which `validate()` reports at every node carrying the id.

Verified against every `.esm` under `tests/`: **zero** fixtures reuse an id
across models, so widening the rule invalidates nothing that exists here. Check
your own documents if you author `id`s by hand.

### The index-set merge rule is now the same in all five

The optional trailing `index_sets` argument **merges** a pre-0.8.0
model-nested registry *on top of* the document-scoped one, so a model-level
entry wins a collision. Julia, TypeScript, Rust and Go already did this;
**Python alone was either/or** — supplying a document registry made the
model-nested key invisible. Measured before the change: a `ranges[*].from`
naming a model-nested-only set raised `undeclared_index_set` in Python and
resolved in Go and Rust; with the same name in both, Python took the *document*
entry where Go and Rust took the *model* one. Python now matches.

### An `operator_compose` entry that merges nothing is now REFUSED

`§4.7.1` step 5 preserves an equation that matched nothing, and used to preserve
it *silently*. That made **"merged everything"** and **"merged nothing"** the
same observable outcome: an entry that matches nothing is indistinguishable from
an entry that is not there — the operator integrates a private, decoupled system
from its own defaults, the other system receives no contribution, and the only
evidence is a state count one too high.

Three diagnostics now exist, and two of them are **refusals at flatten** (not at
`validate()` — such a document is schema-valid and structurally valid, and only
the merge knows the answer):

| Code | When | Severity |
|---|---|---|
| `operator_compose_no_merge` | zero of B's equations matched and `require_match` is **absent** | error |
| `operator_compose_partial_merge` | some matched, some did not | warning |
| `operator_compose_require_match_unmatched` | either, under `require_match: true` | error |

**`require_match` is tri-state, and absent is NOT `false`.** The schema
therefore declares no `default` for the property, and an explicit `false` is
emitted rather than dropped — it carries meaning a missing key does not.

| `require_match` | zero merged | some but not all | all merged |
|---|---|---|---|
| **absent** | error | warning | clean |
| **`true`** | error | error | clean |
| **`false`** | clean | clean | clean |

**What to write instead.** If your operator really does contribute only states
of its own — a transport operator whose one equation defines its own wind field,
say — declare it:

```json
{ "type": "operator_compose", "systems": ["Chem", "Transport"],
  "require_match": false }
```

`false` is a **declaration**, not a default: *this operator contributes only
states of its own; unmatched equations are expected.* An absent flag means the
author has not said, which is exactly why that is the case that errors. Seventeen
entries across ten documents in this repo's own corpus needed the annotation; the
diff is one line each.

### An ambiguous bare-name `operator_compose` match is now REFUSED

The bare-name fallback (`§4.7.1` step 3) binds `A.x` to `B.x` on a shared local
name alone, and the merge keeps one of the two. Where **both are states**, each
carries its own initial condition, so the choice decides what the flattened
system integrates from — and flipping the entry's `systems` order silently
changed the answer. That is now `operator_compose_ambiguous_bare_name`, an
error.

**Read this row as broad, not exotic. It refuses essentially every bare-name
*rename* between two components.** For a bare-name match to happen at all, both
sides must be namespaced dependent variables — and in practice both are then
states, which is the refused case. So as a way of binding two components'
same-named states, the fallback is now **closed**, and a document that relied on
it loaded clean before and does not load at all now. This is a deliberate
choice, not an edge case that happens to trip: the alternative is letting the
`systems` argument order silently pick which initial condition the flattened
system starts from.

The fallback still works wherever it renames *nothing* — a direct match, a
`_var` placeholder expansion — so an entry composing an operator over the
mechanism's own scoped names (`D(Chemistry.O3, t) = …`) is unaffected.

**How exposed are you?** Zero documents in this repo's corpus hit the refusal —
the bare-name fallback produced no renames anywhere in the shipped tree — so the
in-tree cost was two *tests* that had leaned on it, not any fixture. Your own
documents are the ones to check: grep for an `operator_compose` whose two systems
each declare the same local variable name with no `translate` between them.

**What to write instead.** Name the surviving spelling outright:

```json
{ "type": "operator_compose", "systems": ["Sink", "Chem"],
  "translate": { "Sink.O3": "Chem.O3" } }
```

or rename one of the two variables. The format will not infer which initial
condition wins from argument order, from declaration order, or from anything
else.

Where **exactly one** side is a state the match is *not* ambiguous and nothing
changes for you: the other name carries no initial condition, so the state owns
the quantity and the other name is retargeted onto it — **in either argument
order**, which is itself a fix for the old order-dependence.

### Inline-test `tolerance` merges PER FIELD

esm-spec §6.6.4 always said the `{abs?, rel?}` blocks at the assertion, test and
model levels merge **per field**. No binding did it: all three returned the
first block that was present *whole* and defaulted its missing bound to `0`. So

```json
"tolerance": { "rel": 1e-6 }          // on the model
"tolerance": { "abs": 1e-9 }          // on the assertion
```

resolved to `(rel = 0, abs = 1e-9)` — the assertion ran with **no relative
bound at all**, silently discarding a tolerance its author declared one level
up. It now resolves to `(rel = 1e-6, abs = 1e-9)`.

Two rules the section left implicit are now written down with it:

* An explicit **`0` is a declaration**, not an absence: `{"rel": 0}` means "no
  relative bound" and stops the fallthrough. Only a missing key (or a
  non-conforming JSON `null`) falls through. This is what
  `tests/fixtures/recurrence/*.esm` rely on to pin bit-exact comparison with a
  model-level `{rel: 0, abs: 0}`.
* The **implementation default (`rel = 1e-6`) is the fourth level** of the same
  per-field merge, not a fallback reached only when levels 1-3 are silent. It
  supplies whichever bound is still undeclared after them, so an assertion
  declaring only `{abs: 1e-4}` resolves to `(rel = 1e-6, abs = 1e-4)`.

**What to check in your documents.**

1. Any assertion or test block that spells one bound while an enclosing level
   spells the other: it now keeps both.
2. **Any `abs`-only block that was meant to be tight.** Under the old rule it
   compared with no relative bound; it now also admits `1e-6 · max(|a|, |e|)`.
   Write `rel: 0` to keep the old, absolute-only comparison — that is now the
   only spelling of it. Every such block in this repository's own corpus (63
   of them, governing 69 assertions) was given an explicit `rel: 0` in the same
   change, so no shipped fixture's enforced bound moved.

Nothing can flip pass → fail: the resolved bound is never tighter than it was.
One that was failing on a bound the old rule had thrown away may now pass.

Pinned by the `tolerance_resolution` conformance category (CONFORMANCE_SPEC
§5.21).

---

# Part III — Per-binding upgrade tables

Rows point at Part IV where a change is shared across bindings and the
reasoning is worth reading once rather than five times.

## Julia — `EarthSciAST.jl`

| Before | After | Kind |
|---|---|---|
| `load(path::String)` | `load_path(path)` | `deleted` |
| `load(io::IO)` | `load_string(io)` — and it now runs the full pipeline, see below | `deleted` |
| `load(doc::AbstractDict)` | `load_document(doc)` | `deleted` |
| `save(file, path::String)` | `write_path(file, path)` → `nothing` | `deleted` |
| `save(file, io::IO)` | `write(io, to_json(file))` | `deleted` |
| `ESM_FORMAT_VERSION` | `SCHEMA_VERSION` | `deleted` |
| — | `LIBRARY_VERSION` (the package version, from `pkgversion`) | `new` |
| `simulate(input, tspan; …)` | `solve(esm_problem(input, tspan; …), alg; …)` | `deleted` |
| `simulate(prep, tspan; …)` | `solve(prob, alg; …)` | `deleted` |
| `prepare(input; …)` → `PreparedModel` | `esm_problem(input, tspan; …)` → `EsmProblem` | `deleted` |
| `SimulateOptions` / `SimulationResult` / `SolverChoice` | gone; options are SciML's and a solution is a real `ODESolution` | `deleted` |
| `remake_parameters(prep, overrides)` | `remake(prob; p = overrides)` (`SciMLBase.remake`) | `semantics` |
| `observed_field(prep, insp::BuildInspection, name)` | `observed_field(prob, name)` | `semantics` |
| `unknown_names(model)` | `unknowns(model)` | `alias` — **kept, not going away**, see below |
| `parameter_names(model)` | `parameters(model)` | `alias` — as above |
| `declared_system_kind_mismatch(model)` | for the `nothing` case: `declared_system_kind(m) === nothing \|\| declared_system_kind(m) == system_kind(m)`; for the `(declared, derived)` tuple: `(declared_system_kind(m), system_kind(m))` | `deleted` |
| — | `declared_system_kind(model)` — reads the explicit field, `nothing` when absent | `new` |
| — | `effective_system_kind(model)` — `declared` if present, else derived | `new` |
| `validate(path::AbstractString)` | `validate_path(path)` (returns a verdict for a schema-invalid or malformed file, see below) | `deleted` |
| `validate(file)` | takes a **typed document** only; `validate(::String)` is now a `MethodError`, deliberately | `semantics` |
| — | `validate_text(text; base_path)` | `new` |
| `lower_enums!(file)` | `lower_enums(file)` is the **pure** canonical form (it deep-copies); `lower_enums!(file)` is the in-place twin. Both exported. | `semantics` |
| `catch e; e isa ParseError` around enum lowering | `catch e; e isa EnumLoweringError` | `semantics` |
| `to_json(graph)` | `to_json_graph(graph)` | `alias` |
| `to_unicode(container)` / `to_latex(container)` threw `ArgumentError` | returns the container summary | `semantics` |
| `build_reference_graph(model, name)` on a 1.0.0 document | takes an optional trailing `index_sets`; `resolve_references` threads it | `semantics` (bug fix) |
| diagnostic pointer `…/update/0/…` for a scalar `update` | `…/update/…` | `semantics` |
| `from_faq` / node `id` uniqueness | see [Part II](#part-ii--the-document-format-changed) | `format` |
| `build_evaluator(input; …)` (deprecated alias) | `esm_problem(input, tspan; …)`, then `prob.f!` / `prob.u0` / `prob.p` / `prob.var_map`; `compiler = :xla` for what `form = :oop` handed a compiled backend. The alias is removed (`API_SPEC.md` §8 item 23). | `deleted` |
| `insp.observed_defs`, `.derived_extents`, `.forcing_buffers`, `.forcing_buffer_index`, `.unvalued_slots`, `.ic_reseed`, `.program_seed`, `.observed_memo` and the other undocumented `BuildInspection` fields | gone from the record; `forcing_buffers(prob)` / `forcing_buffer_index(prob)` for the forcing buffers. A `BuildInspection` keeps `setup_arrays`, `const_arrays`, `observed_exprs`, `params`, `param_classes`, `recurrences`, `compiler_report`. | `deleted` |
| one `BuildInspection` passed to two `esm_problem` calls | raises `ArgumentError`; pass a fresh record to each | `semantics` |
| `EarthSciAST.notify_forcing_refresh!(buffer)` / `notify_forcing_refresh!()` after a direct write to a live forcing buffer | `EarthSciAST.notify_forcing_refresh!(prob)` or `notify_forcing_refresh!(prob, name)` (or the build's `DiscreteMaterializer`): the announcement goes to the build that reads the buffer, see below | `deleted` |
| `build_refresh_callback(; providers, buffers)` | `build_refresh_callback(; providers, buffers, owner = prob)`: `owner` is required, so each boundary's writes are announced to the build that reads them (`owner = nothing` opts out) | `semantics` |
| `sprint(showerror, e)` text of an `EarthSciAST` error | one rendering for every type: `TypeName [code]: message (at /pointer in file)`; read the parts with `error_code(e)`, `error_message(e)`, `error_path(e)`, `error_file(e)` | `semantics` |
| — | `error_code`, `error_message`, `error_path`, `error_file` | `new` |
| positional default constructor of `SimulateError`, `OutputError`, `MigrationError` (`code` was not the first field) | `code` is the first field of every exported error type; the documented constructors `SimulateError(msg, code = "")`, `OutputError(msg, code = "")` and `MigrationError(msg; code, path)` are unchanged | `semantics` |
| `EditError(msg)`, `RefreshError(msg)`, `InlineTestError(msg)`, `FloatKeyError(msg)`, `QualifiedReferenceError(msg, ref, path)`, `UnboundVariableError(name, msg)` | unchanged constructors; each type gained a leading `code` field (`EditError`, `RefreshError`, `InlineTestError` and `QualifiedReferenceError` take it as an optional last argument) | `semantics` |
| `catch e; e isa ArgumentError` around `flatten` | `catch e; e isa FlattenError` (exported; `CoupleMultiplicativeNoTendencyError` for a `multiplicative` connector with no tendency, otherwise read `error_code(e)`) | `semantics` |
| `catch e; e isa ArgumentError` around `ModelingToolkit.System(flat)` / `Catalyst.ReactionSystem(rsys)` for a construct they cannot lower | `catch e; e isa SimulateError` (`error_code(e)` is `unsupported_construct`, `undefined_variable`, `unlowered_operator`, …) | `semantics` |
| `ArgumentError` from `load_*` for a value a typed constructor refuses (a ragged inline array, a negative stoichiometry) | `ParseError` (the `ArgumentError` is its `original_error`) | `semantics` |
| `ArgumentError` from `esm_problem` for a `parameter_overrides` key fed by a live forcing buffer | `SimulateError` with code `override_key_conflict`; the ambiguous-key and two-keys-one-name refusals carry `override_key_ambiguous` / `override_key_conflict` | `semantics` |
| `ArgumentError` from `infer_array_shapes` | `SimulateError` (`array_shape_mismatch`, `unsupported_construct`) | `semantics` |

### A forcing write is announced to the build that reads it

The forcing epoch, which tells a build's memoized time-cadence values and
discrete-cadence caches that a live buffer changed in place, now belongs to the
build and is reached through its owner: `notify_forcing_refresh!(prob)`,
`notify_forcing_refresh!(prob, name)` (which also checks that `name` is one of
the Problem's forcing buffers), or `notify_forcing_refresh!(dm)` for the
`DiscreteMaterializer` the build filled. The raw-array form and the
process-wide no-argument form are gone with the process-wide table that served
them. Two consequences: a write is no longer announced to every build that
aliases the array, so tell each Problem you wrote under; and `_write_forcing!`
(the refresh callback's write) announces nothing by itself — the problem's own
refresh callback announces, and `build_refresh_callback` now takes a required
`owner` to announce to.

### `unknown_names` and `parameter_names` stay exported

They are aliases, but they are **not** on the one-minor clock — they are not
going away. The canonical bare names collide: after
`using EarthSciAST, ModelingToolkit`, a bare `unknowns(m)` is an ambiguity
error against `ModelingToolkit.unknowns` (and `parameters` against
`.parameters`). The collision was **measured** with
`using EarthSciAST, ModelingToolkit, Catalyst`, not assumed. Write
`EarthSciAST.unknowns(m)`, or keep using `unknown_names(m)`.

### `declared_system_kind_mismatch` is deleted with no alias

It was Julia-only — the sole 1-of-5 member of the family — and one line over
the two functions that replace it. The `system_kind_mismatch` **finding** is
unchanged: `validate` still reports it with the same code, path and `details`.

### `EnumLoweringError` carries a code

`EnumLoweringError <: EarthSciASTError` carries a structured `code`
(`enum_op_malformed` / `unknown_enum` / `unknown_enum_symbol`) instead of
interpolating it into the message. This was a real defect, not only a rename:
Julia raised `ParseError` where TypeScript, Python and Rust all raised
`EnumLoweringError`.

### `validate_path` returns a verdict on bad input, as `validate_text` does

Both render a schema-invalid document, a malformed-JSON parse failure and a
`(code, path)`-carrying rejection into the `ValidationResult`'s channels and
return the same error counts as Python on both bad inputs. `load_path` still
raises, for callers that want the exception.

### `update` diagnostic pointers lost a spurious `/0` (bug fix)

Julia's typed model normalizes a scalar `update: {...}` into a one-element
`Vector{ParameterUpdate}` at parse time. The three passes that walk update
rules interpolated that **synthetic** index into the JSON Pointer they report,
so a document writing the object form was told about

    /models/M/variables/v/update/0/from/unit_conversion

— a pointer that resolves to nothing in its own source. It is now

    /models/M/variables/v/update/from/unit_conversion

matching the corpus pin for `tests/invalid/undefined_variable_in_unit_conversion.esm`
and the TypeScript, Python and Go bindings. The array form is unchanged and
still carries its index (`/update/0/...`, `/update/1/...`), because there the
index is real.

Affected: `undefined_variable` (and any other reference finding) inside
`update[*].when`, `update[*].expression` and `update[*].from.unit_conversion`,
plus the `unit_inconsistency` `UnitFinding` subpaths for the same positions —
whose message also no longer says "update rule 0" for a document with one rule.
A consumer matching on diagnostic paths should expect the corrected pointer.

### `build_reference_graph` reads the 1.0.0 `index_sets` registry (bug fix)

`build_reference_graph(model, model_name)` read `model["index_sets"]` — the
**pre-0.8.0 nested** shape. Since v0.8.0 the registry is a sibling of `models`
at the top of the document, and `esm-schema.json` declares `index_sets` at
`/properties/index_sets` and nowhere else. So on any real 1.0.0 document Julia
saw an EMPTY registry: every `ranges[*].from` target looked undeclared and the
pass **threw** `E_REF_UNDECLARED_INDEX_SET`, where Python, Rust and Go all built
the graph — index-set vertices, `range_from` edges and `from_faq` edges
included.

`resolve_references(document)` now threads `document["index_sets"]` into every
model, and the registry is an optional **trailing** argument for direct callers:

```julia
build_reference_graph(model, "M", document["index_sets"])
```

Omitting it still falls back to a model-nested `index_sets` key, so pre-0.8.0
raw-model callers are unaffected. Regression coverage:
`pkg/EarthSciAST.jl/test/reference_graph_test.jl`, testset
`"index_sets at DOCUMENT scope (esm 1.0.0 flat shape)"`.

### `load(::IO)` skipped half the pipeline (bug fix)

`EarthSciAST.load(::IO)` skipped top-level `{ref}` inlining and
`resolve_subsystem_refs!`, which the path and dict methods both ran. A document
loaded from a stream therefore kept its subsystem refs as unresolved
`SubsystemRef`s — and `flatten` **silently skips** an unresolved `SubsystemRef`.
Same bytes, strictly smaller system, no error. All three entry points now share
one pipeline; the successor of `load(::IO)` is `load_string(::IO)`.

### A species in no reaction gets no equation (bug fix, silent)

`derive_odes` and `flatten` emitted `D(X, t) = 0` for a species whose net
stoichiometry is zero in every reaction — the empty sum. Python, Rust, Go and
TypeScript all omit the equation, so Julia was the 4–1 outlier; the rule is now
written down as **esm-libraries-spec §4.6.1** and Julia follows it.

Nothing raises. What changes is the **shape of the flattened system**:

| | Before | After |
|---|---|---|
| `equations` | carries `D(X, t) = 0` | no entry for `X` |
| `equation_count` | counts the inert species | does not |
| equation ORDER | an inert species that a later operator also touches kept the reaction system's position | it takes the operator's position instead |
| `X` in `state_variables` | yes, DIFFERENTIAL | yes, but in `algebraic_variables` too |
| a `couple` `additive` edge onto `X` | summed onto the zero (`D(X) = 0 + expr`) | **becomes** the tendency (`D(X) = expr`, §4.7.2) |
| a `couple` `multiplicative` edge onto `X` | multiplied the zero | raises `couple_multiplicative_no_tendency` — there is no tendency to multiply |

If you pin equation strings, counts, or order, expect those pins to move —
toward the shared `tests/conformance/flatten` corpus, which the other four
bindings already matched.

**Simulation is unchanged.** `ModelingToolkit.System(flat)` closes a state that
no equation mentions with `D(X, t) ~ 0` at the lowering (see
`ext/mtk_ext/systems.jl`), so such a species stays in `unknowns`, still binds an
initial condition, and is still held at its initial value in the solution —
the same trajectory as before, and the same one Python's SciPy backend
produces. The zero is a backend closure only; it is never written into
`flat.equations`.

## TypeScript — `@earthsciml/ast`

| Before | After | Kind |
|---|---|---|
| `load(input, opts?)` | `loadPath(path, opts?)` / `loadString(json, opts?)` / `loadDocument(obj, opts?)` | `deleted` |
| `save(file, opts?)` | `toJson(file, opts?)` | `deleted` |
| `SaveOptions` | `ToJsonOptions` | `deleted` |
| — | `toJsonCompact(file)`, `writePath(file, path)` | `new` |
| `VERSION` | `SCHEMA_VERSION` — ⚠ **not** `LIBRARY_VERSION`; TypeScript's `VERSION` was the *schema* version | `deleted` |
| — | `LIBRARY_VERSION` — a **different number** (the package version) | `new` |
| `deriveODEs(system)` | `deriveOdes(system)` | `alias` |
| `CLOSED_FUNCTION_NAMES` (constant array) | `closedFunctionNames()` (function) | `alias` |
| `getSupportedMigrationTargets(v)` | `supportedMigrationTargets(v)` | `alias` |
| `component_graph(file)` | `componentGraph(file)` | `deleted` |
| `ExpressionAnalyzer` | `analyzeExpression(expr)` — the single member it forwarded to | `deleted` |
| `EsmFormat` (deprecated type alias) | `EsmFile` — the canonical name; the generated type is `ESMFormat` | `deleted` |
| `validate(text \| object)` | `validate(document)`; JSON text goes to `validateText(text, { basePath })` | `semantics` |
| `canonical` option on `load` | applies to `loadPath` / `loadString` only | `semantics` |
| — | `effectiveSystemKind(model)` | `new` |
| — | `buildReferenceGraph`, `resolveReferences`, `ReferenceGraph`, `ReferenceVertex`, `ReferenceEdge`, `VertexKind`, `EdgeKind`, `ReferenceResolutionError` | `new` |
| `from_faq` / node `id` uniqueness | see [Part II](#part-ii--the-document-format-changed) | `format` |

### `validate` is typed, and there is deliberately no `validatePath`

`validate(document)` is typed, and **throws a `TypeError` naming `validateText`**
if handed a string at runtime — a JS caller has no compiler to stop them.

`@earthsciml/ast` targets the browser as well as Node and exposes no
synchronous filesystem read, so a `validatePath` here would be a Node-only stub
that breaks the bundle. Read the file yourself and call
`validateText(text, { basePath })`.

### `deriveODEs`, `CLOSED_FUNCTION_NAMES`, `getSupportedMigrationTargets`

All three old spellings are still exported for one minor and are bound to the
*same object* as the new one — asserted by a test in each case:

- `closedFunctionNames()` returns the same frozen array `CLOSED_FUNCTION_NAMES`
  names, **by identity**, so the two cannot drift. Note this is a **kind**
  change as well as a rename: a constant became a function, matching Julia,
  Rust and Go, so binding-agnostic code no longer has to special-case
  TypeScript. `api-surface.json` carries them as two entries because they are
  two kinds.
- `deriveODEs` was the last `API_SPEC.md` §2.1 violation in this binding, and
  an internally inconsistent one — the siblings were already `odeStates` and
  `isOdeState`.

After this release no TypeScript export carries a snake_case spelling.

### `toDot` / `toMermaid` / `toJsonGraph` did not change

Verified during phase 6 rather than changed: all three were already generic
over `Graph<N, E>` and dispatch on the graph kind, and
`tests/conformance/graph/cases.json` exercises them against both the component
and the expression graph of every corpus document. `lowerEnums` was likewise
already pure and already raised `EnumLoweringError`, and the display renderers
already accepted the full domain.

## Python — `earthsci-ast`

| Before | After | Kind |
|---|---|---|
| `load(path_or_string)` (sniffed on `os.path.exists`) | `load_path(path)` / `load_string(json)` / `load_document(dict)` | `deleted` |
| `save(file)` | `to_json(file)` | `deleted` |
| `save(file, path)` | `write_path(file, path)` → `None` | `deleted` |
| `parse._CURRENT_VERSION` (private `(major, minor, patch)` tuple) | `SCHEMA_VERSION` (public string) | `deleted` |
| `__version__` | `LIBRARY_VERSION` (`__version__` still works) | `alias` |
| `simulate(file, tspan, …)` | `solve(esm_problem(file, tspan, …))` | `deleted` |
| `prepare(input, …)` → `PreparedModel` | `esm_problem(input, tspan, …)` → `EsmProblem` | `deleted` |
| solver options `method` / `atol` / `rtol` | `alg` / `abstol` / `reltol` (SciML spelling) | `deleted` |
| 16 suffixed edit operations (`add_variable_to_model`, …) | the bare verbs (`add_variable`, …) — full table below | `alias` |
| `validate(path \| text \| dict \| document)` | `validate(document)`; `validate_path(path)`; `validate_text(text)` | `semantics` |
| `lower_enums(file)` mutated in place | `lower_enums(file)` is **pure**; `lower_enums_mut(file)` is the in-place twin | `semantics` |
| `to_json` on a `Graph` | `to_json_graph(graph)`; `to_json` is the **document** serializer | `deleted` |
| — | `effective_system_kind(model)` | `new` |
| — | `lower_enums`, `lower_enums_mut`, `EnumLoweringError` now in `__all__` | `new` |
| — | `ERROR_CODES`, `UnitFinding`, `UNIT_FINDING_DIMENSIONAL_MISMATCH` / `_UNPARSEABLE` / `_ANALYSIS` | `new` |
| `UnitWarning` with no `code`; `path == "unit_validation"` | `UnitWarning(path, code, message, lhs_units, rhs_units)`; `path == ""` where the raise site has no pointer | `semantics` |
| a model-nested `index_sets` invisible when a document registry was supplied | merged **over** the document registry, as in the other four | `semantics` |
| 29 `data_sources` loader names on `earthsci_ast` | `earthsci_ast.data_sources` — full table below | `packaging` |
| `xarray` / `netcdf4` in the base dependency set | the `data` extra | `packaging` |
| `earthsci-*-adapter-python` console scripts | `python3 -m …`; deps in the `conformance` extra | `packaging` |
| `from_faq` / node `id` uniqueness | see [Part II](#part-ii--the-document-format-changed) | `format` |

### The 16 edit operations dropped their container suffix

Python suffixed every edit with its container; Julia, TypeScript and Rust use
the bare verb, which is also what `API_SPEC.md` §2 transliterates the canonical
name to. All sixteen suffixed names survive as deprecated aliases that emit a
`DeprecationWarning` and forward, for one minor per §10. None of the sixteen
bare names collided with an existing export.

| Before | After |
|---|---|
| `add_variable_to_model` | `add_variable` |
| `rename_variable_in_model` | `rename_variable` |
| `remove_variable_from_model` | `remove_variable` |
| `add_equation_to_model` | `add_equation` |
| `remove_equation_from_model` | `remove_equation` |
| `add_reaction_to_system` | `add_reaction` |
| `remove_reaction_from_system` | `remove_reaction` |
| `add_species_to_system` | `add_species` |
| `remove_species_from_system` | `remove_species` |
| `add_continuous_event_to_model` | `add_continuous_event` |
| `add_discrete_event_to_model` | `add_discrete_event` |
| `remove_event_from_model` | `remove_event` |
| `add_coupling_to_file` | `add_coupling` |
| `remove_coupling_from_file` | `remove_coupling` |
| `merge_esm_files` | `merge` |
| `extract_component_from_file` | `extract` |

### `lower_enums` is pure — this one is silent

`lower_enums(file)` returns the lowered document and **does not write through
its argument**. Nothing in Python's signature changed, so a caller that ignored
the return value now gets an unlowered document with no error.

The in-place twin is `lower_enums_mut(file)`, which computes the pure result
and grafts it back into the original `EsmFile` *and* the nested `Model` /
`ReactionSystem` objects, so a caller holding a nested model sees the lowered
trees. A document that fails to lower is now left **untouched** rather than
half lowered, because lowering completes before any graft — a promise the
mutating version could not make.

The error contract is unchanged: an undeclared enum raises `EnumLoweringError`
with code `unknown_enum`, an undeclared symbol with `unknown_enum_symbol`, and
both still subclass `ValueError`.

### `validate` no longer sniffs

`validate()` sniffed a path, JSON text, a `dict` or a document out of one
argument — the exact defect `load` was split to remove. It is now typed-only
and raises `TypeError` naming the alternative:

```python
validate(document)                       # a typed EsmFile
validate_path(path)                      # a filesystem path
validate_text(text, base_path=base)      # JSON text
validate(load_document(data))            # an already-decoded dict
```

`validate_path` and `validate_text` share a `_validate_loaded` that carries the
old sniff's error-conversion clauses verbatim, so verdicts for malformed
documents are unchanged: both report a **load** failure as a
`ValidationResult` rather than raising.

Fixed in the same pass: `ESMEditor`'s post-edit validation of a bare `Model` or
`ReactionSystem` never worked — it crashed on `esm_file.models` and returned
`is_valid=False` with a `validation_error` at path `""`, reporting the *edit*
as invalid when nothing was wrong with it. Post-edit validation is
document-scoped, so it now runs only for an `EsmFile` target and records a
warning saying so otherwise.

### The `data_sources` loader stack is no longer re-exported at the top level

`earthsci_ast` is the **format** library: parse / validate / serialize /
display / canonicalize / graph / edit / flatten / classify. The runtime
data-loading tier now lives only in its own package, matching the Rust crate's
non-default `esio` feature and Julia's `EarthSciASTEarthSciIOExt` extension.

| Before | After |
|---|---|
| `from earthsci_ast import load_grid` | `from earthsci_ast.data_sources import load_grid` |
| `from earthsci_ast import load_points, load_static, load_data, resolve_files` | `from earthsci_ast.data_sources import load_points, load_static, load_data, resolve_files` |
| `from earthsci_ast import GridLoader, PointsLoader, StaticLoader` | `from earthsci_ast.data_sources import GridLoader, PointsLoader, StaticLoader` |
| `from earthsci_ast import expand_url_template, expand_with_mirrors, template_placeholders` | `from earthsci_ast.data_sources import ...` |
| `from earthsci_ast import parse_iso_duration, file_anchor_for_time, file_anchors_in_range, records_for_file` | `from earthsci_ast.data_sources import ...` |
| `from earthsci_ast import cache_path_for_url, cached_fetcher, cached_opener, resolve_data_dir, CacheMiss` | `from earthsci_ast.data_sources import ...` |
| `from earthsci_ast import open_with_fallback, apply_variable_mapping` | `from earthsci_ast.data_sources import ...` |
| `from earthsci_ast import UrlTemplateError, TimeResolutionError, MirrorFallbackError, GridLoaderError, PointsLoaderError, StaticLoaderError, DataSourceDispatchError` | `from earthsci_ast.data_sources import ...` |

29 spellings in total. **The functions did not move and did not change** — only
the namespace they are re-exported through. `earthsci_ast.data_sources` ships
in the base install, so no extra is needed just to import them. Python's
declared surface goes **272 → 243**; every spelling removed was `extension`
tier, so the manifest's `stable` count is unchanged at 272.

Nothing is aliased: the old top-level spelling raises `AttributeError`. It is a
*self-diagnosing* one, naming the import that works:

```
>>> earthsci_ast.load_grid
AttributeError: `earthsci_ast.load_grid` moved to the data-loading tier in
phase-6 H-4 and is no longer re-exported at the top level. Import it from its
own package instead:

    from earthsci_ast.data_sources import load_grid
```

**Three names deliberately stay** on the top level — `apply_unit_conversion`,
`parse_unit_conversion` and `UnitConversionError`. They are `stable`, not
`extension`: Julia exports them from core (`src/unit_conversion.jl`, not the
EarthSciIO extension) and TypeScript exports `UnitConversionError` from its
index. They are pure arithmetic over a declared conversion and open no file, so
they belong to the format library even though this binding files them under
`data_sources/`.

### `xarray` and `netcdf4` left the base dependency set

```
pip install earthsci-ast            # format library — no netCDF stack
pip install "earthsci-ast[data]"    # + xarray + netcdf4: the grid/static readers
```

Most of the loader tier needs **neither**, and keeps working on a base install:
URL-template expansion, ISO-8601 time resolution, mirror fallback, the cache
index, unit conversion, and the CSV/JSON `points` loader. Only the xarray-backed
`grid` / `static` openers do. Asking for one without the extra is an error that
names the extra rather than an `ImportError` from three frames down:

```
XarrayLoaderError: the default data-loader opener needs `xarray`, which is not
installed. This is an OPTIONAL dependency: install the data-loading extra with
`pip install "earthsci-ast[data]"`, or pass an explicit `opener=` to the loader.
```

A loader handed an explicit `opener=` never needed xarray in the first place and
is unaffected.

### `scipy`: no change to the dependency set, clearer message

`scipy` had **already** left the base set in an earlier round (the `simulate`
extra), which is what esm-libraries-spec §2.4 / §2.5.9 requires — a library must
not embed a solver as a runtime dependency. Two stale comments claiming it was
"a HARD dependency (declared unconditionally in pyproject.toml)" are corrected.
Behaviour is unchanged: `esm_problem(...)` builds without SciPy, and `solve`
returns `ReturnCode.Failure` rather than raising on import. The message now
names the extra:

```
SciPy is required to solve an EsmProblem but is not installed. SciPy is an
OPTIONAL dependency of earthsci-ast (a library must not embed a solver as a
runtime dependency; esm-libraries-spec §2.4). Install it with
`pip install "earthsci-ast[simulate]"`.
```

### The conformance adapters are no longer console scripts

`[project.scripts]` is deleted, so `earthsci-determinism-adapter-python`,
`earthsci-cadence-adapter-python` and `earthsci-pde-sim-adapter-python` are no
longer installed onto `PATH`. `esm` (Rust) is the only command-line tool this
project ships. The adapters keep their `python3 -m` entry points, and a new
`conformance` extra carries their runtime deps (`numpy`, and `scipy` for the
PDE-simulation trajectory integration). `scripts/test-conformance.sh` already
drove them through `$EARTHSCI_<SUITE>_ADAPTER_<BINDING>`, so nothing in the
conformance path changes.

## Rust — `earthsci-ast`

| Before | After | Kind |
|---|---|---|
| `load(&str)` — took **JSON text** | `load_string(s)`; `load_path(p)` is unchanged and still takes a path; `load_document(&Value)` is new | `deleted` |
| `load_with_options(&str, &o)` | `load_string_with_options`; `load_path_with_options` unchanged; `load_document_with_options` new | `deleted` |
| `save(&file)` | `to_json(&file)` | `deleted` |
| `save_compact(&file)` | `to_json_compact(&file)` | `deleted` |
| — | `write_path(&file, path)`, plus an `EsmError::FileWrite` variant | `new` |
| `VERSION` | `LIBRARY_VERSION` — ⚠ **not** `SCHEMA_VERSION`; Rust's `VERSION` was the *package* version | `deleted` |
| `simulate(&file, tspan, &p, &u0, &opts)` | `solve(&esm_problem(…)?, &opts)` | `deleted` |
| `prepare(…)` → `Prepared`, `PrepareOptions` | `esm_problem(…)` → `EsmProblem`, `ProblemOptions` | `deleted` |
| `Compiled::simulate` | `Compiled::solve` | `deleted` |
| wasm export `simulate` | `solve` | `deleted` |
| `SimulateOptions` fields `solver` / `output_times` / `max_steps` | `alg` / `saveat` / `maxiters` (SciML spelling) | `deleted` |
| `substitute_in_expression(expr, bindings)` | `substitute(expr, bindings)` | `deleted` |
| `ReferenceError` | `ReferenceResolutionError` | `alias` |
| `validate_complete(json, base_path)` | `validate_text(json, base_path)` | `alias` |
| `build_reference_graph_with_index_sets(model, name, sets)` | `build_reference_graph(model, name, sets)` — an optional trailing argument | `alias` |
| `get_supported_migration_targets(v)` | `supported_migration_targets(v)` | `alias` |
| `lower_enums(&mut Value)` — raw and mutating | `lower_enums(&EsmFile) -> EsmFile` — typed and **pure**; `lower_enums_mut` in place; `lower_enums_raw` the raw pass | `semantics` |
| `resolve_subsystem_refs(&mut Value)` | `resolve_subsystem_refs(&mut EsmFile)`; `resolve_subsystem_refs_raw` is the raw pass | `semantics` |
| `stoichiometric_matrix` sorted species by name | declaration order | `semantics` |
| `derive_odes` omitted `system.parameters` | copies each parameter in as a `VariableType::Parameter` | `semantics` |
| `to_unicode` / `to_latex` / `to_ascii` took expressions only | take the full domain via `display::TextRenderable` | `semantics` |
| `esm graph` / `esm stoich` output | routed through the library renderers; all three formats changed | `semantics` |
| — | `to_dot`, `to_mermaid`, `to_json_graph` as free functions generic over `Graph` | `new` |
| — | the `Graph` trait, re-exported at the crate root | `new` |
| — | `ERROR_CODES`, `error_code_names()` | `new` |
| `earthsci_ast::<module>::X` | the crate root, or `earthsci_ast::extension::<module>::X` | `packaging` |
| `diffsol` a hard dependency | behind the `solve` feature | `packaging` |
| conformance-adapter binaries in a default build | behind the non-default `conformance-adapters` feature | `packaging` |
| `from_faq` / node `id` uniqueness | see [Part II](#part-ii--the-document-format-changed) | `format` |
| `BuildProviderFactory` was `Fn() -> Result<…>` | `Fn(&HashSet<String>) -> Result<…>`: the argument names the parameters the build pins through `p` (an inline test's `parameter_overrides`), and a factory need not read a source whose every consumer is pinned; a factory that reads everything ignores it. Without the `esio` feature, `bind_data_sources` no longer refuses up front: its factory refuses a build that would read a source | `semantics` |

### Module paths: the crate is encapsulated now (H-3)

`src/lib.rs` declared **53 `pub mod`s**, so the crate's real public surface was
322 declared root spellings *plus* 514 module-qualified paths across 56
reachable modules — 181 of which were in no manifest at all and were never
meant to be API. Root `pub mod` is now **8**, and resolvable paths **514 → 122**.
The **declared** surface is unchanged.

If you import through a module path, repoint it:

```rust
// before
use earthsci_ast::graph::Graph;
use earthsci_ast::reference_resolution::{EdgeKind, resolve_references};

// after — these are root exports
use earthsci_ast::{Graph, EdgeKind, resolve_references};
```

Anything reachable-but-not-stable that has a demonstrated consumer lives in the
one deliberately-named tier-2 seam, `earthsci_ast::extension`, whose submodules
mirror the private module a symbol came from so provenance survives and generic
names (`expand`, `gather`) cannot collide:

```rust
// before
use earthsci_ast::error::MessageError;
use earthsci_ast::substitute::substitute_in_continuous_event;

// after
use earthsci_ast::extension::error::MessageError;
use earthsci_ast::extension::substitute::substitute_in_continuous_event;
```

Four seams keep their own top-level path and are documented as such:
`intern`, `performance` and `simulate_array` (all three named verbatim in
`API_SPEC.md` §3), `provider` (§7's Runtime I/O family), the feature-gated
`esio_provider` and `wasm` bridges, and the doc-hidden `adapter_support` (the
conformance-adapter binaries are separate crate targets and cannot see
`pub(crate)`).

The `Graph` trait re-export closes a hole H-3 opened: `to_dot`, `to_mermaid`
and `to_json_graph` are root-exported `stable` symbols generic over
`G: Graph`, but the trait itself was never re-exported — a public generic
function with a private bound. A caller could invoke them on a concrete graph
but could not write any generic function over graphs, or name the bound at all.

### `esm graph` output changed in all three formats

The CLI rendered graphs with its own private renderer instead of the library's
`to_dot` / `to_mermaid` / `to_json_graph`, and the two had drifted:

- **DOT**: the CLI wrote `[label="x", shape=y]`, the library writes
  `[label="x" shape=y]` — a byte diff on every node line.
- **DOT / Mermaid**: the CLI interpolated ids and labels raw, with no escaping,
  so a component name containing a quote or a backslash produced **malformed**
  DOT from the CLI and correct DOT from the library.
- **JSON**: an entirely different document. Node key `type` not
  `component_type`, edge keys `from`/`to`/`type` not `source`/`target`/`data`,
  no `metadata`, and **no `adjacency` map at all** — even though
  esm-libraries-spec §5.4.5 calls that output "JSON adjacency list".

Two consequences: `--level=expression` now **works** (it used to print "not yet
implemented" and exit 1), and `esm stoich` calls the library's
`stoichiometric_matrix` instead of hand-rolling one from a sorted species
order — which would have printed the rows of one matrix under the column labels
of another once species order became declaration order.

Nothing in this repository pinned the old CLI output. If you have a golden that
captures it, regenerate it.

### `resolve_template_machinery` did **not** change

Flagged as a raw-`Value` entry point to wrap, then refused with evidence: every
binding takes raw JSON here — Python `(raw: Any, …)`, Julia `(raw_data, …)`,
TypeScript `(rawData: unknown, …)`. A typed wrapper would have made Rust the
only non-conformant binding.
`resolve_subsystem_refs_with_metaparameters` likewise keeps its raw signature
and its name: it is a Rust-only extension seam with no cross-binding
counterpart, so renaming it buys no convergence.

## Go — `earthsci-ast-go`

| Before | After | Kind |
|---|---|---|
| `Load(path, opts...)` | `LoadPath(path, opts...)`; `LoadString(json, opts...)` unchanged; `LoadDocument(map, opts...)` new | `deleted` |
| `Serialize(file)` | `ToJSON(file)` | `deleted` |
| `SerializeCompact(file)` | `ToJSONCompact(file)` | `deleted` |
| `SaveToFile(file, path)` | `WritePath(file, path)` | `deleted` |
| `SaveCompactToFile(file, path)` | `WritePathCompact(file, path)` | `deleted` |
| — | `LibraryVersion` (`SchemaVersion` is unchanged) | `new` |
| `Validate(file) *DetailedValidationResult` | `Validate(file) *ValidationResult` — the four-field shape | `semantics` |
| `ValidateFile(file, jsonStr)` | `ValidateText(jsonStr, opts...)` | `deleted` |
| `SystemKind(model, domain)` | `SystemKind(model)` | `semantics` |
| `EffectiveSystemKind(model, domain)` | `EffectiveSystemKind(model)` | `semantics` |
| — | `DeclaredSystemKind(model) *string` | `new` |
| `LowerEnums(file) error` — in place | `LowerEnums(file) (*ESMFile, error)` — **pure**; `LowerEnumsMut(file) error` in place | `semantics` |
| `LowerEnumsError` | `EnumLoweringError` | `deleted` |
| `ExportComponentGraphDOT` / `ExportExpressionGraphDOT` | `ToDOT(Graph)` | `deleted` |
| `ExportComponentGraphMermaid` / `ExportExpressionGraphMermaid` | `ToMermaid(Graph)` | `deleted` |
| `ExportComponentGraphJSON` / `ExportExpressionGraphJSON` | `ToJSONGraph(Graph)` | `deleted` |
| `DOTExporter` / `MermaidExporter` / `JSONExporter` and `NewDOTExporter` / `NewMermaidExporter` / `NewJSONExporter` | the three functions above | `deleted` |
| `SubstituteWithScoped` | `SubstituteWithContext` | `deleted` |
| `SubstituteInModelWithScoped` | `SubstituteInModelWithContext` | `deleted` |
| `SubstituteInReactionSystemWithScoped` | `SubstituteInReactionSystemWithContext` | `deleted` |
| `SubstituteInFileWithScoped` | `SubstituteInFileWithContext` | `deleted` |
| `ErrorIcInReactionSystem` | `ErrorICInReactionSystem` | `deleted` |
| `ToAscii` | `ToASCII` | `deleted` |
| `FmtAscii` | `FmtASCII` | `deleted` |
| `UnitWarning.LhsUnits` / `.RhsUnits` (struct fields) | `.LHSUnits` / `.RHSUnits` | `deleted` |
| `Substitute` expanded replacements transitively | single-pass: `{a: b, b: c}` renames `a` to `b`, not to `c` | `semantics` |
| `DeriveODEs` / `StoichiometricMatrix` sorted species by name | authored declaration order, read from `ESMFile.keyOrders` | `semantics` |
| `ToUnicode` / `ToLatex` / `ToASCII` took expressions only | take the full domain | `semantics` |
| — | the `Graph` interface, `DeriveODEs`, `StoichiometricMatrix`, `LevelError`, `LevelWarning` | `new` |
| `main.go` — the `esm-go` CLI | **deleted**; use `esm` (Rust) | `packaging` |
| `from_faq` / node `id` uniqueness | see [Part II](#part-ii--the-document-format-changed) | `format` |

### `Validate` returns a different struct

Go answered the canonical name `validate` with the legacy message-oriented
`DetailedValidationResult` and put the four-field shape every other binding
returns on a *second* function, `ValidateFile`.

```go
// before
res := esm.Validate(file)          // *DetailedValidationResult{Valid, Messages}

// after
res := esm.Validate(file)          // *ValidationResult{SchemaErrors,
                                   //   StructuralErrors, UnitWarnings, IsValid}
```

`DetailedValidationResult` and `ValidationMessage` **still exist** and are
still exported (`extension` tier). If you want the legacy shape, call
`ValidateStructural(file)`, which is unchanged and is what `Validate`
delegated to.

`Validate`'s `SchemaErrors` is **always empty**, matching Rust's documented
behaviour: a `*ESMFile` can only exist by having come through `LoadString` /
`LoadPath` / `LoadDocument`, all of which schema-validate and refuse to return a
document that fails. Text is the only input that can carry schema errors, which
is why `ValidateFile`'s work went to `ValidateText(jsonStr, opts...)` — and the
typed argument `ValidateFile` took beside the text, one the schema half never
read, is gone.

`ValidatePath` is deliberately **not** added: Go has no path-validating library
entry point to rename, and the CLI's was in `main.go`, which H-5 removes.

### `SystemKind` lost its `domain` argument

Verified unread before removal: neither `SystemKind`'s nor
`EffectiveSystemKind`'s body referenced it, and `SystemKind`'s own doc comment
claimed it was "used only for the independent-variable name" — a claim its body
contradicted. The parameter was vestigial from the pre-v0.8.0 rule that read
`Domain.spatial`, which v0.8.0 deleted;
`tests/conformance/classification/manifest.json` already spelled the contract
`system_kind(model)`.

`DeclaredSystemKind` is the only member of the family that can answer "the
document did not say" — `SystemKind` always derives an answer and
`EffectiveSystemKind` always produces one.

### `LowerEnums` is pure

```go
// before
err := esm.LowerEnums(file)            // file mutated

// after
lowered, err := esm.LowerEnums(file)   // file untouched
err := esm.LowerEnumsMut(file)         // file mutated
```

The signature moved with the semantics, so the pure form *will* fail to
compile — this one is not silent in Go. The hazard is switching to
`LowerEnumsMut` mechanically without noticing why the pure form exists: the
pass writes as it walks and does not roll back, so an in-place failure leaves
the caller's document **partially lowered** with no way to tell. `LowerEnums`
returns a nil document alongside the error, so that value cannot exist.

Purity is achieved by copying exactly the containers the pass writes into — the
models / reaction-systems maps and the equation, event, reaction and coupling
slices inside them — and nothing else, so this is not a whole-document deep
copy.

The error type is renamed to join the cross-binding symbol Rust and TypeScript
already shared: `LowerEnumsError` → `EnumLoweringError`. It is `extension`
tier, so the rename is a minor under §10 and carries no alias.

### The six graph exporters became three

Go named the same three renderings as six functions, one per (format, graph
type) pair, plus three exported exporter objects reachable in parallel. The
union of the two graph types is now the exported `Graph` interface, whose only
method is **unexported** — no type outside package `esm` can satisfy it, which
is what makes the type switch inside each renderer total.

`ToJSONGraph`, not `ToJSON`: `to_json` is the document serializer and one name
cannot carry both meanings. The rendering bodies were moved, not edited — the
emitted DOT / Mermaid / JSON text is byte-identical, as
`tests/conformance/graph/cases.json` requires. All nine deleted names were
`extension` tier, so removing them is a minor under §10.

### `Substitute` is single-pass — and this one is silent

Go expanded replacements **transitively**, which (a) silently corrupted chained
renames — `Substitute("a", {a: b, b: c})` returned `"c"`, not `"b"`,
mis-applying every overlapping rename through `renameRawExpr` — and (b) made
cyclic binding sets non-terminating, which was then patched with cycle
detection instead of by removing the transitivity.

The other four bindings never looped: all four are single-pass, so a cyclic
binding set terminates on its own, exactly as `CONFORMANCE_SPEC.md` §2.2.3
rule 1 requires. Go was the sole non-conformant binding. `SubstitutionError`
and the `cyclic_substitution` code are removed as unnecessary; the `error`
return is retained for signature stability across the substitution family.
Pinned cross-binding by `tests/substitution/cyclic_bindings.json`.

**A binding map is now usable as a simultaneous rename map.** If you were
relying on transitive expansion, apply the map twice.

### Species order is authored order

`ReactionSystem.Species` is a `map[string]Species`, and by the time
`DeriveODEs` or `StoichiometricMatrix` runs, declaration order is gone — so
sorting really was the only deterministic option *at that call site*. It was
not the only option in the package: `ESMFile.keyOrders` records the authored
JSON key order of every object in the document, captured by `LoadString` from
the text before the template pass re-marshals. `ReactionSystem` now carries an
unexported, untagged `speciesOrder []string` that `LoadString` fills from it.
The field widens neither the API surface nor the wire.

Sorted-name order remains the fallback wherever no authored order exists — a
system built in code, or one reached through a subsystem mount — so those keep
today's behaviour and stay deterministic. Pinned by the new cross-binding
corpus `tests/conformance/reactions/species_order.json`.

### `LHSUnits` / `RHSUnits`: the wire contract is untouched

The `json:"lhs_units"` / `json:"rhs_units"` tags are unchanged — verified by a
marshal → unmarshal → marshal round trip that is byte-identical before and
after the rename — and the `"lhs_units"` / `"rhs_units"` keys
`promoteUnitFindings` writes into `StructuralError.Details` are likewise
unchanged. Only the Go field names moved, to match this package's own house
style: `FlattenedEquation.LHSString` / `.RHSString` already spelled the same
two initialisms uppercase, so these two fields were the outliers.

Struct fields are not manifest symbols, so `api-surface.json` does not move for
this row.

### There is no Go CLI any more

`pkg/earthsci-ast-go/main.go` is deleted. It was a second command-line tool,
`esm-go`, with six overlapping commands (parse / validate / pretty-print /
substitute / save / summary). Nothing under `scripts/`, no Makefile, no
conformance runner and no documentation invoked it — `grep -rn esm-go` over
`*.md` returns nothing. The conformance adapter is a different binary,
`cmd/esm-conformance`, which is untouched. `esm` (Rust) is the project's only
shipped CLI.

---

# Part IV — Cross-cutting changes, explained once

## Document I/O: `load` → `load_path` / `load_string` / `load_document`

`load(<string>)` meant a **file path** in Julia and Go and **JSON text** in
TypeScript and Rust. Python sniffed: `os.path.exists(s)` decided which. One
name, one argument type, opposite meanings, and no type error anywhere to
catch the difference — a program ported between bindings failed at runtime, or,
if the path happened to be valid JSON, did the wrong thing silently.

The old names are **deleted, not deprecated**: a compatibility shim would have
had to preserve the sniff, which is the defect.

| Was | Now — read a FILE | Now — parse JSON TEXT | Now — take a PARSED document |
|---|---|---|---|
| Julia `load(path::String)` | `load_path(path)` | `load_string(json)` | `load_document(dict)` |
| Julia `load(io::IO)` | – | `load_string(io)` | – |
| Julia `load(doc::AbstractDict)` | – | – | `load_document(doc)` |
| TypeScript `load(input, opts?)` | `loadPath(path, opts?)` | `loadString(json, opts?)` | `loadDocument(obj, opts?)` |
| Python `load(path_or_string)` | `load_path(path)` | `load_string(json)` | `load_document(dict)` |
| Rust `load(&str)` | `load_path(p)` *(unchanged)* | `load_string(s)` | `load_document(&Value)` |
| Rust `load_with_options(&str, &o)` | `load_path_with_options` *(unchanged)* | `load_string_with_options` | `load_document_with_options` |
| Go `Load(path, opts...)` | `LoadPath(path, opts...)` | `LoadString(json, opts...)` *(unchanged)* | `LoadDocument(map, opts...)` |

All three run the identical pipeline: top-level `{ref}` inlining, version
gates, schema validation, §9.7 template machinery, typed coercion, and nested
subsystem-ref resolution. `load_path` anchors relative refs at the file's own
directory; the other two take `base_path` (Go: `WithBasePath`).

Options move to the entry points they apply to. TypeScript's `canonical` (which
tags numeric literals during JSON DECODING) applies to `loadPath` and
`loadString` only — a `loadDocument` caller has already decoded, and should
run `losslessJsonParse` on the text itself if it wants tagged leaves.

Two sanctioned per-binding decorations:

- **Rust** keeps `*_with_options` twins; it has no default arguments.
- **Julia** gives `load_string` an `::IO` method beside `::AbstractString`. It
  reads the stream to a string and parses that — a method on the canonical
  entry point, not a fourth one.

**If you sniffed on purpose.** A few callers legitimately accept "a path or the
content" — a conformance harness holding fixture text rather than its path is
the usual case. Do the sniff yourself, at your own boundary, where it is
visible:

```python
if isinstance(x, dict):        doc = load_document(x, base_path=base)
elif os.path.exists(x):        doc = load_path(x, base_path=base)
else:                          doc = load_string(x, base_path=base)
```

Note that **`validate()` no longer does this for you**. The phase-2 split moved
the sniff out of `load`; the phase-6 pass moved it out of `validate` too, for
the same reason — see each binding's `validate` row.

## Serialization: `save` → `to_json` / `to_json_compact` / `write_path`

`save` was pure serialization in TypeScript and Rust, a disk write in Julia,
and both in Python (`path=None` decided). Go alone split them by name — and
used names no other binding used. **No function in this API both writes and
returns the payload any more.**

| Was | Now |
|---|---|
| Julia `save(file, path::String)` | `write_path(file, path)` → `nothing` |
| Julia `save(file, io::IO)` | `write(io, to_json(file))` |
| TypeScript `save(file, opts?)` | `toJson(file, opts?)` |
| TypeScript `SaveOptions` | `ToJsonOptions` |
| Python `save(file)` | `to_json(file)` |
| Python `save(file, path)` | `write_path(file, path)` → `None` |
| Rust `save(&file)` | `to_json(&file)` |
| Rust `save_compact(&file)` | `to_json_compact(&file)` |
| Go `Serialize(file)` | `ToJSON(file)` |
| Go `SerializeCompact(file)` | `ToJSONCompact(file)` |
| Go `SaveToFile(file, path)` | `WritePath(file, path)` |
| Go `SaveCompactToFile(file, path)` | `WritePathCompact(file, path)` |

`to_json_compact` exists in all five rather than being an option, because Rust
and Go have no default arguments and so cannot express `to_json(file,
indent=0)`. Python (`to_json(file, *, indent=2)`) and TypeScript
(`toJson(file, {indent, canonical})`) take the option as well, and their
`to_json_compact` is a one-line wrapper over it. `write_path` is present in all
five, TypeScript included.

**Julia takes no `indent`**, and its `to_json_compact` returns exactly what
`to_json` returns. The reason is a defect this rename surfaced rather than
introduced: `save` passed `indent=2` to `JSON3.write`, and JSON3 ignores that
keyword — so Julia has been emitting UNINDENTED JSON all along while claiming
otherwise. Rather than carry an option that does nothing, `to_json` takes
none and says so. (Byte-canonical output has always been a separate path:
`emit_esm_string`, esm-spec §9.6.4 rule 5.)

The COMPACT bytes now agree across bindings. Python's `json.dumps(indent=None)`
still emits `", "` / `": "` separators where serde_json, `encoding/json` and
`JSON.stringify` emit none, so `to_json_compact` pins `separators=(",", ":")`.

Rust gains an `EsmError::FileWrite` variant. `write_path`'s I/O failures used
to have to be reported through `FileRead`, whose message reads "failed to read
{path}" — the wrong sentence for a failed write.

**Name collision worth knowing about.** `to_json` was already the graph
serializer's name in Julia and Python (TypeScript and Rust had already moved
theirs to `toJsonGraph` / `to_json_graph`). Julia's two dispatch on argument
type and both keep the name — the `Graph` methods are a deprecated alias of
`to_json_graph` for one minor and render byte-identical output. Python's graph
serializer is now re-exported as `to_json_graph`:

```python
from earthsci_ast import to_json_graph   # was: to_json, on a Graph
from earthsci_ast import to_json         # now: the DOCUMENT serializer
```

## Version constants: `SCHEMA_VERSION` + `LIBRARY_VERSION`

`VERSION` meant the **schema** version in TypeScript and the **package**
version in Rust. Julia exported only `ESM_FORMAT_VERSION` (the schema version,
under a name nobody else used). Python kept the format version private, as
`parse._CURRENT_VERSION`, and as a `(major, minor, patch)` tuple rather than a
string. Go exposed neither.

Two public **string** constants everywhere:

| Was | Now |
|---|---|
| Julia `ESM_FORMAT_VERSION` | `SCHEMA_VERSION` |
| Julia *(none)* | `LIBRARY_VERSION` |
| TypeScript `SCHEMA_VERSION` | `SCHEMA_VERSION` *(unchanged)* |
| TypeScript `VERSION` *(alias of the above)* | `LIBRARY_VERSION` — a **different number** |
| Python `parse._CURRENT_VERSION` *(private tuple)* | `SCHEMA_VERSION` *(public string)* |
| Python `__version__` | `LIBRARY_VERSION` *(`__version__` still works)* |
| Rust `SCHEMA_VERSION` | `SCHEMA_VERSION` *(unchanged)* |
| Rust `VERSION` | `LIBRARY_VERSION` |
| Go `SchemaVersion` | `SchemaVersion` *(unchanged)* |
| Go *(none)* | `LibraryVersion` |

> **⚠ TypeScript callers reading `VERSION`:** it was the SCHEMA version. The
> replacement is `SCHEMA_VERSION`, not `LIBRARY_VERSION`.
>
> **⚠ Rust callers reading `VERSION`:** it was the PACKAGE version. The
> replacement is `LIBRARY_VERSION`, not `SCHEMA_VERSION`.

Python's `_CURRENT_VERSION` tuple still exists as an internal, now derived from
`SCHEMA_VERSION` rather than being the source of truth. `migration.SCHEMA_VERSION`
is re-exported from `parse` rather than computed a second time.

Each constant is derived from that binding's existing source of truth rather
than a second hand-kept copy: `SCHEMA_VERSION` from the bundled schema's `$id`
(TypeScript, Python, Go) or a literal pinned to it by a test (Julia, Rust);
`LIBRARY_VERSION` from `CARGO_PKG_VERSION` (Rust), `pkgversion` (Julia),
`importlib.metadata` (Python), and package.json pinned by a test (TypeScript).
Go's `LibraryVersion` is the exception, and says why at the constant: a Go
module carries no in-tree version manifest — its version is the git tag — so
there is nothing to derive from or pin against.

## The simulation surface: `EsmProblem` + `solve`

`simulate` is **deleted** in Julia, Python and Rust — not deprecated, not
aliased. So are `prepare`, `PreparedModel` / `Prepared`, `SimulateOptions`,
`SimulationResult` and `SolverChoice`. TypeScript and Go are unaffected: they
have no simulation surface and gain none.

The normative contract is `esm-libraries-spec.md` §2.5; the surface it implies is
`API_SPEC.md` §5.8.

### `simulate(...)` → `esm_problem(...)` + `solve(...)`

A run is now two steps, because their costs differ by orders of magnitude and
their inputs differ in kind. Construction is deterministic per *document* — it
rewrites, invents values, fetches gated provider data, and compiles the
right-hand side. `solve` varies only per-*run* knobs.

```
prob = esm_problem(input, tspan; p, u0, providers, ...)   # build once
sol  = solve(prob; alg, abstol, reltol, saveat, ...)      # run per knob-set
```

This is not a new idea being imposed: two of the three bindings had already grown
a second, `prepare`-shaped entry point beside `simulate` precisely because callers
needed the split. It was spelled differently in each, and took different
arguments. `prepare` is *replaced by* construction, not kept beside it.

| Was | Now |
|---|---|
| Julia `simulate(input, tspan; ...)` | `solve(esm_problem(input, tspan; ...), alg; ...)` |
| Julia `simulate(prep, tspan; ...)` | `solve(prob, alg; ...)` |
| Julia `prepare(input; ...)` → `PreparedModel` | `esm_problem(input, tspan; ...)` → `EsmProblem` |
| Julia `remake_parameters(prep, overrides)` | `remake(prob; p = overrides)` |
| Python `simulate(file, tspan, ...)` | `solve(esm_problem(file, tspan, ...))` |
| Python `prepare(input, ...)` → `PreparedModel` | `esm_problem(input, tspan, ...)` → `EsmProblem` |
| Rust `simulate(&file, tspan, &p, &u0, &opts)` | `solve(&esm_problem(...)?, &opts)` |
| Rust `prepare(...)` → `Prepared` | `esm_problem(...)` → `EsmProblem` |
| Rust `Compiled::simulate` | `Compiled::solve` |
| Rust wasm export `simulate` | `solve` |

The type is `EsmProblem` in all three, following `EsmFile` — which is prefixed in
every binding, including the ones with module namespacing.

Julia's `remake_parameters` still exists as an `extension`-tier helper, but it
now takes an `EsmProblem` and returns the swapped parameter vector; the
caller-facing operation is `SciMLBase.remake`, which
`EarthSciAST.remake(prob::EsmProblem; …)` is the same function as.

### Option names are SciML's everywhere

| Canonical | Julia was | Python was | Rust was |
|---|---|---|---|
| `alg` | `alg` | `method: str = "LSODA"` | `solver: SolverChoice` |
| `abstol` | `abstol` | `atol` | `abstol` |
| `reltol` | `reltol` | `rtol` | `reltol` |
| `saveat` | `saveat` | *(absent)* | `output_times` |
| `maxiters` | — | — | `max_steps` |

### Default tolerances changed, in the LOOSE direction

**`reltol = 1e-4`, `abstol = 1e-6`** in every binding — Julia's values.

All three previously differed, spanning six orders of magnitude (Julia
`1e-4`/`1e-6`, Rust `1e-6`/`1e-8`, Python `1e-10`/`1e-14`), so no two solved the
same document comparably without the caller naming a tolerance. A default is what
a document gets when its author has expressed no opinion about accuracy, so it is
the cheapest of the three rather than the most accurate.

**If you have a test that asserts a trajectory, give it an explicit tolerance.**
A test that relied on the old default was asserting something about the library's
default rather than about your model, and it will now fail. Widening the
assertion's own comparison threshold is the wrong repair. This is not
hypothetical: 21 tests in this repo were in exactly that position, and all 21
were fixed by passing the accuracy they actually needed.

### `success` + `message` → `retcode`

A solution carries `retcode` from the SciML `ReturnCode` vocabulary — at minimum
`Success`, `MaxIters`, `Unstable`, `Terminated`, and a solver-failure code. It
replaces a `success` boolean beside free-text `message`, and, in Rust, step and
eval counters that callers were reading as a proxy for whether the run finished.
Counters remain as informative statistics. A caller must be able to tell "ran to
the end of `tspan`" from "stopped early, here is why" without parsing prose.

Julia goes further: a solution is now a real `ODESolution`, and
`SciMLBase.__init` / `__solve` are specialized on `EsmProblem`, so the standard
SciML entry points work directly.

### A failed BUILD raises

An unlowerable operator, a cyclic observed graph, or an undiscretized spatial
operator is a *construction* error and is raised as one. `retcode` describes runs
that happened; a document that never became a Problem has no run to describe.
`simulate` used to report these as a failed result while `prepare` raised — that
split is gone. **Code that inspected `result.success` for build failures needs a
`try` / `except`, not a rename.**

### Callbacks: a `callback` argument REPLACES the Problem's set

Callbacks are declared on the Problem, because a callback that refreshes provider
buffers or writes an output stream belongs to the document, not to a particular
run's tolerances. A `callback` argument to `solve` **replaces** that set — it does
not append, merge, or wrap.

To extend rather than replace, read the set back and compose explicitly:

```
solve(prob; callback = compose(callbacks(prob), my_extra_callback))
```

Solver **stops are unioned, not replaced**: a Problem's refresh and output anchors
are `tstops` its callbacks need to be correct, and a refresh callback that is
never stopped at silently interpolates across a data boundary.

### Results are indexed by NAME

`sol["Chem.O3"]`, not `sol.u[3]`. Julia implements `SymbolicIndexingInterface`;
the others expose name-keyed accessors. The flattened state ordering is an
implementation detail that coupling can change, so positional access is no longer
the documented path.

### Also

- `observed_field(prob, name)` — two arguments in all three. Julia's took
  `(prep, insp::BuildInspection, name)` and required the caller to have threaded
  the same `BuildInspection` through `prepare`; Rust's was a method on `Prepared`.
- `init` / `step!` / `solve!` expose the stepping lifecycle. On this path **the
  caller owns the sink lifecycle** — `solve` brackets the run with sink
  open/close, and a caller stepping manually is outside that bracket.
- `EnsembleProblem` is the canonical form for sweeps and Monte Carlo.
- **Solvers are optional.** Constructing a Problem must not require the
  integrator. Rust's `diffsol` is now behind a `solve` feature; Python's SciPy is
  a `simulate` extra; Julia's solver stays a package extension.

> **Correction to an earlier draft of this guide.** A previous revision recorded
> that Go's `ParameterSweep` / `SweepRange` / `SweepDimension` were deleted as an
> orphaned sweep vocabulary. **They were not, and they should not be**: they are
> `.esm` **document** types for the `parameter_sweep` block of a component's
> `analyses`, not a simulation API, and Go round-trips them
> (`pkg/esm/tests_analyses_roundtrip_test.go`). All three are still exported and
> still in `api-surface.json`. Nothing to migrate.

## Packaging and distribution

| Binding | Change |
|---|---|
| Python | `xarray`, `netcdf4` → the `data` extra. `scipy` → the `simulate` extra (already true before this release; the stale comments claiming otherwise are corrected). `numpy` + `scipy` for the conformance adapters → the new `conformance` extra. |
| Python | 29 loader names left `__all__`; import them from `earthsci_ast.data_sources`. |
| Python | `[project.scripts]` deleted — the three `earthsci-*-adapter-python` console scripts are gone; use `python3 -m`. |
| Rust | Root `pub mod` 53 → 8. Rewrite `earthsci_ast::<module>::X` to the crate root or `earthsci_ast::extension::<module>::X`. |
| Rust | `diffsol` behind the `solve` feature; the three conformance-adapter binaries behind the non-default `conformance-adapters` feature, so a default `cargo build` / `install` / `publish` no longer produces them. |

> **`default-features = false` now silently costs you `solve`.** The `solve`
> feature is in `default`, so a plain dependency is unaffected — but a crate
> that opted out of default features for some unrelated reason (dropping the
> `cli`, say, back when `solve` was not yet a feature) loses the integrator
> without ever naming it. The failure does not read as a missing feature:
>
> ```
> error[E0432]: unresolved import `earthsci_ast::solve`
>   note: found an item that was configured out
> error[E0599]: no method named `solve` found for struct `ArrayCompiled`
> ```
>
> `esm_problem`, `ProblemOptions`, `Alg`, `SolveOptions`, `compile_array`,
> `load_path_with_options` and `ArrayCompiled` all resolve normally, so the
> crate looks migrated right up to the point it has to integrate. If you build
> with `default-features = false` and you solve, add `features = ["solve"]`.
> Found in `simpleclimate.esm/run-model-rs` while migrating it.

| Go | `main.go` deleted — no more `esm-go` binary. |
| all | **`esm` (Rust) is the only command-line tool this project ships.** |

---

## esm 1.1.0: the top-level `solver` block

| Kind | What |
|---|---|
| `format` | **New optional top-level `solver` block** (esm-spec §2.2), and with it the format version moves to **`esm: 1.1.0`**. |
| `new` | `Solver` type, `reject_solver_pre_v11`, `resolve_tolerances` in every binding. |
| `semantics` | **Rust only:** `SolveOptions::abstol` / `reltol` are now `Option<f64>`. |

**Nothing to migrate in your documents.** The block is optional and purely
additive: a document that does not carry one validates, flattens, emits and
integrates exactly as before. Existing documents keep declaring `esm: 1.0.0`
and stay valid — bindings gate on the MAJOR version, and 1.0.0 remains on the
additive line. You only need `esm: 1.1.0` if you want to write a `solver`
block; carrying one under a lower declared version is rejected with
`solver_version_too_old`.

**What it is.** Numerics the document knows about *itself* — `stiffness`,
`abstol`, `reltol`, `splitting` — which each binding maps to its own
integrator. Every field is advisory: a binding may ignore any of them and still
conform. Advisory governs the *mechanism*, never the *outcome*; the
CONFORMANCE_SPEC §5.9 requirement to integrate and agree within the error band
is untouched by this block. It is deliberately **not** a place for algorithm
names (`BDF`, `Rosenbrock23`), binding-specific compile knobs, or a DAE
declaration — see esm-spec §2.2.3.

**Do not confuse `solver.abstol` with `tolerance.abs`.** They are different
quantities on independent chains: `solver.abstol` is what the *integrator* is
asked to hold, `tolerance` (§6.6.4) is what an *assertion* is compared at.
Loosening the first makes assertions more likely to fail; loosening the second
makes them easier to pass.

### Rust: `SolveOptions` tolerances became `Option<f64>`

This is the one row that fails to compile.

```rust
// before
SolveOptions { abstol: 1e-8, reltol: 1e-6, ..Default::default() }
// after
SolveOptions { abstol: Some(1e-8), reltol: Some(1e-6), ..Default::default() }
```

`Default::default()` now leaves both `None`. That is the point: esm-spec §2.2.2
resolves tolerances caller → document → binding default, and a concrete `f64`
could not express "the caller has no opinion" — a caller who never touched the
field was indistinguishable from one who set it to exactly `1e-6`, so the
document could never win. The binding defaults are unchanged (`abstol` `1e-6`,
`reltol` `1e-4`); read the effective value with `abstol_or_default()` /
`reltol_or_default()`, or resolve the full chain with `resolve_tolerances`.

Python's `solve` made the same move without breaking callers, since its
`abstol=` / `reltol=` keywords simply default to `None` now. `init` /
`Integrator` did the same, for the same reason: §2.2.2 resolves wherever a
document is *integrated*, not at the `solve()` call site, so the stepping door
has to be able to say "the caller named no tolerance" too. No signature breaks —
but a stepping caller who relied on the old concrete defaults now gets the
document's declared tolerances when it declares any, which is the point.

### A bug this surfaced: the §9.6.4 rule-8 emit stamp

Python stamped the *current* schema version onto any document whose emit
carried a surviving template reference. Rule 8 says `esm: 0.9.0` **or later** —
a floor, not an assignment — and Julia, TypeScript, Go and Rust all implemented
the floor. The two readings agree only while the current version is the
document's own, so the divergence was invisible at 1.0.0 and appeared the
moment the format moved to 1.1.0: Python began stamping 1.0.0 documents up to
1.1.0 on re-emit. Python now applies the floor like the other four. If you
depended on the old behaviour to bump documents, do it explicitly.

---

## esm 1.3.0: `solver.external`

| Kind | What |
|---|---|
| `format` | **New optional `solver.external`** (esm-spec §2.2, §2.2.6): a non-empty string naming a run-configuration document, and with it the format version moves to **`esm: 1.3.0`**. |
| `new` | `solver_external_location` (Julia, Python, Rust), `solverExternalLocation` (TypeScript), `SolverExternalLocation` (Go): the resolved location of `solver.external`, or none. `reject_solver_external_pre_v13` beside `reject_solver_pre_v11`, and the codes `solver_external_version_too_old` and `solver_external_unresolved`. |

**Nothing to migrate in your documents.** The field is optional: a document
without it validates, flattens, emits and integrates exactly as before, and a
1.1.0 or 1.2.0 document with a `solver` block and no `external` stays valid.
You only need `esm: 1.3.0` if you want to write `external`; carrying it under a
lower declared version is rejected with `solver_external_version_too_old`, and
a value containing `${` is rejected with `solver_external_unresolved`.

**What it is.** A pointer to the document that holds what the `.esm`
deliberately does not: the splitting schedule, the algorithm per operator,
per-operator tolerances. Its format belongs to whoever reads it. No binding
opens it — each built-in `solve()` ignores it — and `emit` writes the string you
authored, never a resolved path. Ask the accessor for the location: a relative
value resolves against the directory of the file the document was read from
(the working directory for a string load, or a base you pass), lexically, like
a `url_template` (§8.2.1) but without substitutions. A leaf's `external` does
not cross a mount edge: only the root document's counts.

## esm 1.3.0: `solver.time_span`

| Kind | What |
|---|---|
| `format` | **New optional `solver.time_span`** (esm-spec §2.2, §2.2.7): `{start, end}`, each a number in seconds or an RFC 3339 UTC timestamp, the interval the document is meant to be simulated over. Same format version as `solver.external`. |
| `new` | `resolve_time_span` (Julia, Python, Rust), `resolveTimeSpan` (TypeScript), `ResolveTimeSpan` (Go): the call-site interval if given, else the document's interval in seconds, else none. `reject_solver_time_span_pre_v13` beside `reject_solver_external_pre_v13`, and the codes `solver_time_span_version_too_old` and `solver_time_span_invalid`. |

**Nothing to migrate.** The field is optional and advisory, and no binding's
`solve()` / `esm_problem` reads it: their interval argument stays required.
Carrying it under `esm` below 1.3.0 is rejected with
`solver_time_span_version_too_old`; an interval whose `end` is not after its
`start`, or a timestamp naming no calendar day, is rejected with
`solver_time_span_invalid`.

**Timestamps count from the document's time origin**: the
`domain.temporal.reference_time` if the document has one, else
`domain.temporal.start`, else 1970-01-01T00:00:00Z. That is the clock the data
loaders already use, so a timestamp in `time_span` and a loader's data agree on
what `t = 0` is. `emit` writes the bounds you authored, never the seconds.

## esm 2.1.0: variable bounds `lb` / `ub`

| Kind | What |
|---|---|
| `format` | **New optional `lb` and `ub` on a model variable** (esm-spec §6.3.2): each a number in the variable's `units`, or a reference to another variable of the model, written as a variable reference in an expression is. With them the format version moves to **`esm: 2.1.0`**. |
| `new` | The codes `variable_bounds_version_too_old`, `variable_bound_shape_mismatch`, `variable_bound_circular` and `variable_bounds_inverted`; an unresolved bound reference is `undefined_variable`. A flattened variable carries its bounds, with a reference renamed as the equations are. |

**Nothing to migrate.** The fields are optional: a 2.0.0 document is a valid
2.1.0 document and flattens and runs exactly as before. Carrying `lb` or `ub`
under a declared `esm` below 2.1.0 is rejected with
`variable_bounds_version_too_old`.

**A bound is a physical fact, not a solver setting.** `lb ≤ x ≤ ub` says where
the value lies. No binding's `solve()` or runner reads it, and the format does
not say what a consumer should do with it. A per-element bound on an arrayed
variable is a reference to a shaped parameter of the same shape.

## esm 2.2.0: the pointwise lift applies to every route

| Kind | What |
|---|---|
| `format` | **No on-disk change; a meaning change** (esm-spec §10.5). A scalar state whose merged right-hand side is an array (it reads a shaped variable, an observed defined over one, or a lifted state, through elementwise operators) is lifted onto that array's index sets, together with every scalar state of its top-level component, and the search repeats across components. The operator `makearray` route is unchanged. With this the format version moves to **`esm: 2.2.0`**. |
| `behaviour` | A document in which a grid reaches a 0-D system through a pointwise `variable_map`, an `operator_compose` whose operator is written elementwise, or a partial `translate` now flattens with that system's states shaped and its equations wrapped in a per-cell `faq`. Before, those states stayed scalar and every binding evaluated them at one element of the array right-hand side. |
| `new` | A component whose states would land on two different grids is refused with the binding's dimension-promotion error (`DimensionPromotionError`). |

**What to check.** A document that relied on such a state being scalar, for
example an inline-test assertion on `Mech.A` with no subscript, now addresses an
array: assert per cell (`Mech.A[2]`) or through a `reduce`. Per-cell
`initial_conditions` keys and array `ic` equations on the lifted state are now
accepted. A `variable_map` with `lifting: "mean"`, `"integral"` or
`"broadcast"` does not trigger the lift; those kinds are not implemented by any
binding.

## esm 2.3.0: deprecated `neg` / `pow`, canonical unit spelling, document source formats

| Kind | What |
|---|---|
| `format` | **No on-disk change; additive.** Every 2.2.0 document is a valid 2.3.0 document. With the three changes below the format version moves to **`esm: 2.3.0`**. |
| `format` | **Deprecated:** the word spellings `neg` (unary `-`) and `pow` (`^`), and a `broadcast` with `fn: "neg"` (esm-spec §4.2, "Deprecated ops"). A loader rewrites each to its replacement at the wire boundary and warns `deprecated_op` once per document, naming every rewritten node by its JSON pointer. They join `removed_op` in a later major. |
| `semantics` | The canonical form writes every `units` string in the canonical unit spelling (esm-spec §4.8.2; the Lean definition `Esm.Units.canon` is the authority), so `m h/(mi s)` and `m*h/(mi*s)` canonicalize alike. A `const` whose units spell `1` (`""`, `"1"`, `"dimensionless"`) loses them in the canonical form: a scalar one becomes the bare literal, with a bare literal's dimension. That changes the unit check: while bare literals are undeterminable, a mismatch on such a `const` of **any** value becomes a skipped check or a `units_dimensionless_literal_mismatch` warning in the canonical form; once nonzero literals are dimensionless, only a zero still differs. |
| `new` | `canonicalize_document` (`canonicalizeDocument` in TypeScript, `CanonicalizeDocument` in Go): respells every units string of a decoded document and changes nothing else. |
| `new` | A document can also be written as a Markdown (`.md`, LaTeX math) or Typst (`.typ`) source document (esm-spec §1.2). The Lean source under `formal/Esm/Document/` specifies both; the golden fixtures are `tests/conformance/document_format/` (CONFORMANCE_SPEC §5.58). |

**What to check.** A document that spells `neg` or `pow` still loads and means
the same thing; replace them with `-` and `^` to silence the warning. A
consumer that compares canonical forms byte for byte now sees units in the
canonical spelling and no `units` on a dimensionless `const`.

## esm 2.4.0: `grad`, `div` and `laplacian` are ordinary operator names; no `"pde"` system kind

| Kind | What |
|---|---|
| `format` | **No on-disk change.** Every 2.3.0 document is a valid 2.4.0 document. Two changes: `grad`, `div` and `laplacian` become ordinary operator names, and the `"pde"` system kind is dropped. The format no longer names `grad`, `div` and `laplacian` as rewrite-target sugar for sums of `D` (esm-spec §4.2): they are ordinary open-tier operator names, exactly like any operator you invent. |
| `semantics` | A document using one still loads; a rewrite rule may still match one; one that reaches evaluation unlowered is still refused with `unlowered_operator`. What changes is that no binding treats the three names specially: |
| `semantics` | **The `"pde"` system kind is dropped** (esm-spec §6.3.1). `system_kind` derives `"sde"`, `"nonlinear"` or `"ode"`, in that order; a spatial derivative (`partial`, a spatial `D` read as `partial`, or any of the three names) no longer makes a model `"pde"`. A transient model with spatial derivatives is now `"ode"`, a steady-state one (no time derivative) `"nonlinear"`. The `PDESystem` constructor choice is gone from the bindings. |
| `semantics` | **Go's `ApplyDAEContract` now runs on models with spatial derivatives.** It applies to `"ode"` models, and it used to skip a model that was `"pde"`. Such a model is now `"ode"` when it has a time derivative, so it is factored like any other. A spatial `D` on the right-hand side changes nothing. A spatial `D` on a **left-hand** side is not a time derivative, so that equation is algebraic and survives factoring as a residual: a boundary condition written as an equation, such as `D(u, wrt: x) ~ 0`, now raises `E_NONTRIVIAL_DAE` where Go used to return no error. Rust's `apply_dae_contract`, which never filtered by kind, already refused it. The format has no boundary-condition equation (esm-spec §9.6.8: the condition lives inside the discretization rule), and every binding's `validate` already reports `equation_count_mismatch` for such a document. |
| `semantics` | **A declared `system_kind: "pde"` is deprecated and ignored.** The document still loads, with one warning per document, `deprecated_system_kind`, naming each such model; the declared kind reads as absent, the model is its derived kind, and `system_kind_mismatch` is never reported for it. The schema keeps `"pde"` in the enum. |
| `semantics` | **Julia ModelingToolkit.** `grad` is no longer lowered to an MTK `Differential`; like any user op it must be rewritten first. |
| `deleted` | Name-based lists of the three in the bindings (Julia's op-registry rows and rewrite-target list, Python's `classification.SPATIAL_DERIVATIVE_OPS`, and the classification and implicit-equation lists of TypeScript, Go and Rust). |
| `format` | Unchanged by name: units (any open-tier op already had an undetermined dimension), independent-variable discovery (an axis named in any node's `dim` field is still collected), and import axis renaming of `dim`. |

**What to do.** Remove `system_kind: "pde"` declarations (or leave them; they
are ignored with a warning) and stop branching on a `"pde"` kind in code that
calls `system_kind`. Where a spatial derivative was written with one of the
three names expecting it to mean something, write the derivative with `partial`
(`grad(f, dim: x)` as `partial(f, wrt: x)`, a divergence as a sum of `partial` per axis, a
Laplacian as a sum of `partial(partial(u, wrt: x_i), wrt: x_i)`), or keep the name as an
operator lowered by your own rewrite rule.

---

## esm 2.4.0: one operator type, and the spatial derivative is `partial`

| Kind | What |
|---|---|
| `format` | **Old spellings are read, never refused.** A loader reads `expression_templates` as `operators` and `expression_template_imports` as `operator_imports` (warning `deprecated_field`), and `apply_expression_template` as `apply_operator` (warning `deprecated_op`). Emit writes only the new names, so an emitted document declares `esm: 2.4.0`. |
| `format` | **The spatial derivative is `partial`; `D` is only the time derivative** (esm-spec §4.2). A `D` whose `wrt` is neither `"t"` nor the document's own `domain.independent_variable`, and the spellings `δ` and `∂`, are read as `partial` with `deprecated_op`. A `D` whose `wrt` names the independent variable is read as `wrt: "t"`, with no warning. |
| `semantics` | **Every `operators` entry is a definition of one operator** (esm-spec §9.6.12), with the new optional fields `defines`, `units` (a unit expression) and `reference_only`. A plain call `{"op": N, "args": [...]}` now resolves to a match-less definition of `N` in scope. Before 2.4.0 only `match` rules fired on calls. Definitions are chosen by `priority`, then one with a `where` before one without, then declaration order. A name with no definition in scope is a placeholder. |
| `semantics` | **Rules write references.** A firing rule leaves a reference to itself, rules rewrite definition bodies once per instance, and nothing is inlined (esm-spec §9.6.3, §9.6.4). The four edge cases where this changes which rules fire are listed at the top of esm-spec.md. None of them occurs in the 2026-11 corpus of real models. |
| `new` | Load errors `operator_arity_mismatch` and `operator_defines_core_op`, and `definition_unit_mismatch` (an error when a definition's body unit is determinable and disagrees with its unit expression, a warning when it cannot be determined). |
| `semantics` | **Error codes named after templates are renamed** (`apply_expression_template_unknown_template` becomes `operator_unknown_definition`, `template_import_*` becomes `operator_import_*`, and so on: esm-spec §9.6.6, "Renamed codes"). A binding reports the new code. Code that matches the old spelling must accept the new one. |

**What to do.** Nothing, to keep loading your documents. To silence the
warnings, rename the three blocks and the node, and write a spatial derivative
as `{"op": "partial", "args": [f], "wrt": "x"}`. Any `esm convert` or binding
emit does this for you. Update any code that matches error codes by their
template-era names.

## esm 2.7.0

The format version moves to **`esm: 2.7.0`**. One change is new syntax and
needs the version; the rest refuse documents whose meaning was never defined,
whatever `esm` they declare. Each topic below is its own list.

**Expression bounds** (esm-spec §6.3.2):

- `format`: a variable's `lb` or `ub` MAY be an Expression, such as
  `{"op": "*", "args": [0.9, "E_NaCl_max"]}`, besides a number or a single
  name. Its free references are read in the scope of the component that
  declares the variable, and each is checked like a reference bound
  (`undefined_variable`, `variable_bound_shape_mismatch`,
  `variable_bound_circular`, reported at the bound's pointer).
- `format`: a document declaring `esm` below 2.7.0 that writes an expression
  bound is refused at load with `variable_bounds_version_too_old`. Saving a
  document that carries one raises its version to 2.7.0. Number and
  single-name bounds still need only 2.1.0.
- To migrate: nothing, unless you want an expression bound; then declare
  `esm: 2.7.0`.

**Names that cannot be a scoped path** (esm-spec §4.9.1):

- `format`: a dotted `domain.independent_variable` is refused with
  `dotted_independent_variable` (Q-133).
- `format`: an empty declaration key, subsystem key or component key is
  refused with `empty_declaration_key`.
- To migrate: rename the key or the independent variable.

**References inside a subsystem** (esm-spec §4.6):

- `semantics`: a dotted reference whose first segment is a key of its own
  component's `subsystems` is read below that component only. It no longer
  falls back to a top-level component of the same name; when the subsystem
  does not declare it, validate and flatten report `unresolved_scoped_ref`,
  at any nesting depth.
- `format`: a bare name in a subsystem's equation that the subsystem does not
  declare is `undefined_variable` at validate and at flatten. Flatten used to
  prefix it into a name nothing declares.
- `semantics`: a variable's `update` expressions, its bounds, its events and
  its guesses are read in the scope of the component that declares it, the
  same way as its equations.
- To reach a top-level component, use a path such as `Top.Sub.x` when `Top`
  is unshadowed. If a local subsystem has the same name, rename that
  subsystem and update its references. To read a local member, declare it
  in the subsystem.

**Equation balance of arrayed unknowns** (esm-spec §4.9.4):

- `semantics`: at validate, an arrayed unknown counts as one unknown, and all
  its region equations together count as one equation. Documents with an
  interior stencil plus one equation per boundary no longer report
  `equation_count_mismatch`.
- `format`: flatten checks that an arrayed unknown's region equations cover
  its index space exactly once. A gap or an overlap is refused with
  `equation_count_mismatch`, naming the unknown and the element. A region the
  check cannot read (a strided range, a `faq` with a filter or join) is not
  refused.
- To migrate: add the missing boundary equation, or narrow the overlapping
  range.

**Arrays defined in pieces, and whole right-hand sides** (esm-spec §6.3.1,
§4.3.4):

- `semantics`: several equations with indexed left sides that cover an array
  once now define that one array, stepped ranges and self-reads included. They
  used to be refused.
- `semantics`: a symbol of an indexed left side names the cell written inside a
  right-hand array too, unless a node there binds it. Such a right-hand side used
  to be refused or to fail.
- `semantics`: an array without index sets that is the whole right-hand side is
  placed by position as an operand is: an axis of one element repeats, and
  missing trailing axes repeat. It used to be refused with
  `array_shape_mismatch`.
- `format`: under an indexed left side, a right-hand side over an index set the
  array is not declared over is refused with `array_shape_mismatch`, whatever
  its size or loop symbol.
- To migrate: write the right-hand side over the array's own index set.

**Loops around the call of a definition** (esm-spec §9.6.3 constraint 5):

- `format`: a call is refused with `operator_free_name_captured` when the
  definition's body names a variable of the component without taking it as a
  parameter, and a loop around the call uses the same name as its index. The
  body used to read the loop index there, without a warning. With an array
  `z` and `f(p) = sin(z) + p`, a call `f(s)` inside `faq{z}(…)` is such a call.
- A body may still read the loop index of its caller when no variable of the
  component has that name.
- To migrate: rename the loop index, or pass the variable as a parameter.

**Variables passed into a loop of the same name** (esm-spec §9.6.3 constraint 5):

- `format`: a call is refused with `operator_argument_captured` when it passes a
  variable of the component for a parameter that the definition's body reads
  inside a loop whose index has the variable's name. The body used to read the
  loop index there, in most cases without a warning. With a variable `k` and
  `f(p)` the sum of `p * k` over `k`, the call `f(k)` is one.
- The index of a loop around the call may still be passed.
- To migrate: rename the loop index or the variable.

**Calls and expressions passed for a scalar field** (esm-spec §9.6.3 constraint 5):

- `format`: a call is refused with `operator_field_bound_to_call` when it is
  passed for a parameter that the definition's body uses in a scalar field, such
  as the index set of a range or the `wrt` of a derivative. With `total(v, S)`
  summing over the index set `S`, and `which()` a definition whose body is the
  name `cells`, the call `total(a, which())` is one. The spec already asked for a
  literal there, but Python, Go and TypeScript accepted the call.
- A call may still be passed for an operand, and for a bound of a dense range.
- Any other expression is refused there too, such as `3 + 3` or a `const` node
  for the size of a `reshape`. It may still be passed for an operand and for a
  bound of a dense range.
- To migrate: write the literal (here `cells`, or 6) in place of the call or the
  expression.

**A `faq` output index without a range** (esm-spec §4.3.1):

- `format`: a symbol in `output_idx` with no `ranges` entry is refused with
  `output_index_without_range`, unless the `faq` has a `key` or `distinct`. The
  spec used to say that such a range is inferred from the shapes of the operands,
  but the evaluators did not infer it.
- To migrate: add the range, such as `"i": {"from": "x"}` for an axis over the
  index set `x`.

# Part V — What did NOT change

Listed because knowing the boundary is what stops you over-migrating.

- **`to_json(file)` is the document serializer** in all five, and stays that
  way. The graph renderer is `to_json_graph`. Julia's two dispatch on argument
  type; Julia's `Graph` methods of `to_json` are the one deprecated alias.
- **`build_evaluator` survived this harmonization unchanged** as a documented
  `extension`-tier seam, on the strength of its downstream call sites. It has
  since been RETIRED by `API_SPEC.md` §8 item 23, once `compiler = :xla` gave
  the compiled right-hand side a Problem-shaped entry point: it is private
  behind `esm_problem`, its deprecated alias is removed, and the
  forcing-buffer seam and the build report re-hang on the Problem.
- **`load_path` (Rust) and `LoadString` (Go)** already meant what they now mean
  and are untouched.
- **`SCHEMA_VERSION` (TypeScript, Rust) and `SchemaVersion` (Go)** are
  unchanged.
- **The `system_kind_mismatch` finding** is unchanged — `validate` still reports
  it with the same code, path and `details`. Only Julia's
  `declared_system_kind_mismatch` *function* went away.
- **Graph rendering bytes** are unchanged in every binding. Go's six exporters
  became three functions by moving the bodies, not editing them, and Rust's
  three free functions forward to the inherent renderers. Pinned by
  `tests/conformance/graph/cases.json`. (The Rust **CLI**'s output did change —
  it had drifted from the library.)
- **Error code VALUES** are unchanged everywhere. Python's and Rust's new
  `ERROR_CODES` registries are built from the existing definitions rather than
  restating them, and are tested to resolve every name to its original string.
- **Go's `lhs_units` / `rhs_units` JSON keys** are unchanged; only the Go struct
  field names moved.
- **Go's `DetailedValidationResult`** still exists and is still exported;
  `ValidateStructural` returns it.
- **`resolve_template_machinery`** takes raw JSON in every binding and is
  untouched.
- **Go's `ParameterSweep` / `SweepRange` / `SweepDimension`** are `.esm`
  document types and are untouched.
- **TypeScript's `lowerEnums`, `toDot` / `toMermaid` / `toJsonGraph`, and the
  display renderers** were already conformant and were verified, not changed.
- **`Expression` and `Expr` (TypeScript) are deliberately not collapsed.** They
  are two different types; see the note at the top of `types.ts`.

---

# Part VI — After the harmonization release

Everything above describes one coordinated release. This part records the
breaking changes that landed **after** it, newest last. The row kinds are the
same ones [How to read a row](#how-to-read-a-row) defines.

## esm 2.4.0: declared and unspecified precision

| Change | Migration |
| --- | --- |
| Omitted `element_type` can mean unspecified (esm-spec §11.3.3) | When raising an older document to esm 2.4.0 or later, declare `"element_type": "Float64"` on the domain or the variables that require binary64 semantics. Older roots retain their implicit binary64 declaration. Built-in evaluation of an unspecified variable uses binary64. |

## The inline-test runner is no longer named for PDEs

`run_pde_tests` ran a document's esm-spec §6.6 inline tests — all of them. The
§6.6.5 spatial reductions are one assertion **form**, and the same runner had
always executed the plain pointwise assertions of an ODE document through the
same frame, so the name described something the code was not. It is now
`run_inline_tests`, and the "Pde" is gone from the result type, the error type
and the file names with it.

**No aliases.** These are `deleted` rows, not `alias` rows: keeping the old
spelling working keeps alive exactly the misreading the rename exists to
remove. Your code stops compiling (Rust), or raises `UndefVarError` /
`AttributeError` (Julia, Python), and the row tells you what to write instead.

### Julia — `EarthSciAST.jl`

| Before | After | Kind |
|---|---|---|
| `run_pde_tests(input; …)` | `run_inline_tests(inputs; …)` — and it now takes many documents, a directory, and an `options_for` callback | `deleted` |
| `PdeAssertionResult` | `AssertionResult` — it was only ever an alias of it, and both inline-test runners have always shared the one type | `deleted` |
| `PdeTestError` | `InlineTestError` (unexported; listed for anyone reaching in) | `deleted` |
| `src/pde_inline_tests.jl` | `src/inline_tests.jl` | `deleted` |
| — | `InlineTestOptions` — the per-document override record `options_for` returns | `new` |

### Python — `earthsci-ast`

| Before | After | Kind |
|---|---|---|
| `from earthsci_ast.pde_inline_tests import run_pde_tests` | `from earthsci_ast.inline_tests import run_inline_tests` | `deleted` |
| `PdeAssertionResult` | `AssertionResult` | `deleted` |
| `simulate_states(...)` | unchanged, plus a `cse: bool = True` keyword threaded to `esm_problem` | `new` |
| — | `InlineTestOptions` | `new` |

### Rust — `earthsci-ast`

| Before | After | Kind |
|---|---|---|
| `run_pde_tests` | `run_inline_tests` | `deleted` |
| `run_pde_tests_with_base_dir` | `run_inline_tests_with_base_dir` | `deleted` |
| `run_pde_tests_with_providers` | `run_inline_tests_with_providers` | `deleted` |
| `run_pde_tests_filtered` | `run_inline_tests_filtered` | `deleted` |
| `PdeAssertionResult` | `AssertionResult` — the same canonical name Julia exports | `deleted` |
| `src/pde_inline_tests.rs` | `src/inline_tests.rs` (crate-internal module path) | `deleted` |
| — | `InlineTestOptions` + `run_inline_tests_paths(paths, options_for)` — the corpus entry | `new` |

### Behaviour that changed without a rename

| Binding | Symbol | What changed | How it shows up |
|---|---|---|---|
| Julia, Python, Rust | the inline-test runner | Now runs **`reaction_systems`** as well as `models`. Both carry `tests` (esm-spec §6.6); only `models` were run before. | More result rows, from components that previously reported none. A gate counting rows sees the count rise — that is the bug being fixed, not a regression. |
| Julia, Python, Rust | the inline-test runner | A **batch** input (an iterable or a directory) records an unreadable document as one ERROR row instead of raising. A single-document call still raises. | A corpus run no longer aborts on one bad file. |

## 0.15.0: Rust modules, CLI subcommands and error variants removed

### Rust — `earthsci-ast`

The `performance` module is deleted with its five Cargo features. No
production path used it: it carried its own expression evaluator, separate from
the one every build runs, with different semantics. The optional dependencies
only it used (`wide`, `bumpalo`, `simd-json`, `bytemuck`) and the empty `cli`
feature go with it.

| Before | After | Kind |
|---|---|---|
| `earthsci_ast::performance::*` (`CompactExpr`, `PerformanceError`, `ParallelEvaluator`, `ModelAllocator`, `fast_parse`, `simd_math`) | — | `deleted` |
| `stoichiometric_matrix_parallel` (feature `parallel`) | `stoichiometric_matrix` | `deleted` |
| wasm export `create_compact_expression` | — | `deleted` |
| features `parallel`, `simd`, `zero_copy`, `custom_alloc`, `performance`, `cli` | — (the tape executor's threading needs no feature) | `deleted` |

### The `esm` command-line tool

Eight subcommands that printed fixed thresholds and canned recommendations
rather than anything the format defines are gone, with the library's
`extension::analysis` helpers that existed only to serve them.

| Before | After | Kind |
|---|---|---|
| `esm analyze`, `esm coupling-analysis`, `esm performance-profile`, `esm optimize` | `esm info`, `esm graph`, `esm units` for what the document declares | `deleted` |
| `esm compare` | `esm diff` | `deleted` |
| `esm init` | — | `deleted` |
| `esm benchmark` | — | `deleted` |
| `esm schema-check` | `esm validate` | `deleted` |
| `earthsci_ast::extension::analysis::*` | — | `deleted` |

### Never-constructed error variants and `ArrayCompiled::from_model`

| Before | After | Kind |
|---|---|---|
| `EsmError::ExpressionEvaluation`, `EsmError::UnitValidation`, `EsmError::Other` | — (nothing returned them) | `deleted` |
| `FlattenError::ContributionsOutOfStep`, `FlattenError::MalformedLoaderSubsystem` | — (nothing returned them) | `deleted` |
| `simulate_array::ArrayCompiled::from_model(model, index_sets)` | `ArrayCompiled::from_model_with_arrays(model, index_sets, None)` | `deleted` |

---

## The plain-text expression surface is retired

Expressions as text are now only the math of the document source formats
(esm-spec §1.2): LaTeX math for Markdown, Typst math for Typst. Every binding
loses its plain-text expression and equation parsers and its ASCII, Unicode and
old LaTeX renderers, and gains `parse_math` and `expression_names` beside the
existing `print_math` (API_SPEC §5.1). `.esm` documents do not change.

To show an expression `e`: `print_math(e, expression_names(e), format)`, with
format `typst` or `markdown` (LaTeX). To read one: `parse_math(text, names,
format)`, the exact inverse of `print_math` under the same names; text whose
top is `=` reads as an equation `{lhs, rhs}`. A run of letters is one name only
when `names` declares it (in LaTeX, `RT` undeclared is not read; with `R` and
`T` declared it is their product). `print_math` and `parse_math` take and return
the decoded JSON form of an expression, as the document functions do. A refusal
raises the binding's diagnostic error with code `parse_error` or `removed_op`.

| Binding | Removed | Replacement | Kind |
|---|---|---|---|
| all | `parse_expression` / `parse_equation` (`parseExpression` / `parseEquation`, `ParseExpression` / `ParseEquation`) and `ExpressionParseError` | `parse_math(text, names, format)`; errors are the diagnostic error with code `parse_error` or `removed_op` | `deleted` |
| all | `to_ascii`, `to_unicode`, `to_latex` (`toAscii` …, `ToASCII` …) on an expression or equation | `print_math(e, expression_names(e), format)` | `deleted` |
| all | `to_ascii` / `to_unicode` / `to_latex` on a model, reaction system or file (the text summary) | `print_markdown` / `print_typst` of the decoded document | `deleted` |
| all | — | `parse_math`, `expression_names` (`parseMath` / `expressionNames`, `ParseMath` / `ExpressionNames`) | `new` |
| all | a string display of an expression or equation (`show`, `__str__`, `Display`, `String()`) printed plain text | it prints Typst math, `print_math(e, expression_names(e), typst)`; so do error messages that quote an expression | `semantics` |
| all | DOT / Mermaid graph labels were chemical-subscripted (`O₃`) in Julia, Python and TypeScript | the name as written (`O3`), as in Rust | `semantics` |
| Julia | `format_expression_ascii`, `render_chemical_formula`, `format_node_label`; the `show` summaries of `Model`, `ReactionSystem` and `EsmFile`; the `text/latex` and `text/ascii` shows of an expression | `print_math` / `print_typst`; those types use Julia's default `show` | `deleted` |
| TypeScript | `parseReaction` (the reaction text syntax) | write the reaction in JSON, or in a Markdown or Typst document | `deleted` |
| TypeScript | `toMathML`, `formatChemicalName` | `printMath` (LaTeX or Typst) | `deleted` |
| Python | `FlattenedEquation.lhs_str` / `.rhs_str` | `print_math` of the side | `deleted` |
| Python | Jupyter `_repr_latex_` used the old LaTeX renderer | rebuilt on `print_math` (LaTeX) in `earthsci_ast.jupyter` | `semantics` |
| Rust | `TextRenderable`, `Expr::to_unicode`, `impl Display` for `Model` / `ReactionSystem` / `EsmFile` | `print_math`; `Display` for `Expr` and `Equation` prints Typst math | `deleted` |
| Rust (wasm) | the `to_ascii` / `to_unicode` / `to_latex` exports | `print_math(expr_json, format)` / `parse_math(text, names_json, format)` | `deleted` |
| Rust (`esm` CLI) | `esm pretty --format unicode\|latex\|ascii` | `--format typst` (default) or `markdown`; `esm convert --to markdown\|typst` writes the source formats | `deleted` |
| Rust (`earthsci-narrative`) | an `eq` element's plain-text `text` field | `math`, in Typst math; `::esm-example[…]` content is LaTeX math, multi-letter names declared with `{names="…"}` | `deleted` |
| Go | `ToUnicodeSpaced`, `ModelSummary`, the `FmtUnicode` / `FmtLatex` / `FmtASCII` / `FmtUnicodeSpaced` constants | `PrintMath` / `PrintTypst` | `deleted` |
| Go | `FlattenedEquation.LHSString` / `RHSString` printed plain text | they print Typst math | `semantics` |

**What to check.** Code that compared expressions by rendering them should
compare the expressions (their canonical JSON, `canonicalize_document`)
instead. A `D` with no `wrt` and one with `wrt: "t"` are different documents to
the lossless printer and print differently; the old renderers showed both as a
time derivative. A flattened name with a dot prints as a quoted name joined by
`"."` in Typst math.

---

## 0.15.0: Rust build route, providers and error types

### Rust — `earthsci-ast`

| Old | New | Kind |
|---|---|---|
| `Compile` (deprecated alias since 0.2.0) | `Rhs` | `deleted` |
| `ArrayCompiled::debug_eval_rhs(state, t, params, force_scalar)` | `debug_eval_rhs(state, t, params)`, always the per-cell oracle | `deleted` |
| `ArrayCompiled::debug_new_scratch()` and `ArrayCompiled::debug_cadence_partition(…)` (hidden test seams) | the per-cell oracle through the public program: `rhs_program` on a Problem built with `compiler: Some(Compiler::Interpreter)`, evaluated with `RhsProgram::new_workspace` and `RhsProgram::eval_into`; the cadence split is crate-internal | `deleted` |
| `EsmProblem::debug_array_compiled()` and `ArrayCompiled::debug_eval_rhs`, `debug_eval_rhs_into`, `debug_new_scratch_taped`, `debug_resolve_params`, `debug_precision_env`, `debug_build_tape_report`, `debug_tape_listing`, `debug_dump_fuse_stats` (hidden or diagnostic seams) | a right-hand side: `rhs_program` (`interpreter` for the per-cell oracle). The solve's own taped right-hand side, its positional parameter vector and its tape report, listing and fusion statistics: the hidden handle `EsmProblem::debug_solve_rhs()` / `simulate_array::SolveRhs::{new, oracle}` (`eval_into`, `params`, `tape_report`, `tape_listing`, `fuse_stats`), which arms the model's precision itself. `examples/fuse_stats.rs` prints what `debug_dump_fuse_stats` wrote to stderr | `deleted` |
| a `const` array mixing integer and float spellings (`[1, 2.5]`) held as JSON: `ConstValue::as_json()` is `Some`, `as_dense()` is `None` | held dense with each element's spelling: `as_dense()` is `Some`, `as_json()` is `None`; `to_json()` and the written bytes are unchanged | `changed` |
| `RhsStats::kernel_ops`, `vectorized_rules`, `obs_vectorized_rules` | none: the right-hand side no longer runs on the whole-array overlay | `deleted` |
| a field `ic`, initialization equation or build-pipeline observed with a `faq` reported as tier `"vectorized"` (the whole-array overlay) under `native`/`xla` | tier `"taped"`: what the reference evaluator would walk per cell runs as a standalone tape program, and a construct the tape declines is refused naming the tape's reason. `"vectorized"` now means the reference evaluator evaluated it over whole arrays with no cell walked; every such row is `"oracle"` under `interpreter`; `eval_expression*` keep their names and values | `changed` |
| a coded load refusal (a reference, template-import, version-gate or other diagnostic with a code) as `EsmError::SchemaValidation(String)` / `StructuralValidation(String)` | `EsmError::SchemaDiagnostic { code, message, findings }` / `StructuralDiagnostic { code, message, findings }`, rendering the same text; `EsmError::code()` and `EsmError::findings()` read them | `changed` |
| a load refused for an unresolvable coupling `from`, a cross-scope dependency cycle or an undeclared event variable: `StructuralValidation("Structural validation failed: coupling[0]/from: reference … to undefined system …")` | `StructuralDiagnostic` carrying `validate`'s own findings (`unresolved_scoped_ref`, `circular_dependency`, `event_var_undeclared` / `undefined_variable`), each rendered `[code] /pointer: message` | `changed` |
| — | `mount_edge_errors(document, base_dir)`: a document's own mount edges that do not resolve, as `(code, path)` findings | `added` |
| `Model::subsystems` / `ReactionSystem::subsystems: Option<IndexMap<String, serde_json::Value>>` | `Option<IndexMap<String, Subsystem<Model>>>` / `Option<IndexMap<String, Subsystem<ReactionSystem>>>`: each entry is `Subsystem::Inline(Box<…>)` or an unresolved `Subsystem::Reference(SubsystemRef)`; the `HasSubsystems` trait reads them (`inline_subsystems()`, `inline_subsystem(name)`, `inline_subsystem_at(path)`) | `changed` |
| a subsystem that does not decode as its component kind, read as JSON and skipped by validation, flattening, units and strip-and-expose | a load error, like any other component that does not decode | `changed` |
| a subsystem holding a whole referenced document (`{"esm": …, "models": {…}}`) in a document built in code | not accepted: the loader splices the component in, and a hand-built document writes the component itself | `deleted` |
| `precision::subsystem_component`, `precision::subsystem_component_mut` (unwrapped that whole-document form) | — | `deleted` |
| `run_inline_tests_with_base_dir`, `run_inline_tests_with_providers`, `run_inline_tests_filtered` | `run_inline_tests_with_options` with `InlineTestOptions { base_dir, providers, test_filter, .. }`; the provider factory is the new `InlineTestOptions::providers` field, which `run_inline_tests_paths` also honours | `deleted` |
| `PrepareProvider` (build time) and `provider::CadenceProvider` (run time), two traits for one parameter's data | `DataProvider`: one trait keyed by the parameter it feeds — `sample()`, `refresh(t)`, `refresh_times()`, `supports_selection()` / `sample_with_selection(sel)`, `gate_spec()`, `extent_metaparameter()`; `sample` and `refresh` deliver the parameter's array (`ArrayD<f64>`) rather than a map of `NativeField`s, and `is_const()` is `refresh_times().is_empty()` | `changed` |
| `ProblemOptions::build_providers` beside `ProblemOptions::providers` | one `providers` map of `Box<dyn DataProvider>`; when the build pipeline is asked for (`build_pipeline` or `pushdown_rewrite`), it consumes every CONST provider, and the run-time refresh executor consumes the rest (all of them when the pipeline runs only because of `const_arrays`). Supplying providers no longer turns the build pipeline on by itself: set `build_pipeline: true` | `changed` |
| `PrepareError(String)` | `ProviderError` (`ProviderError::new(msg)`; the message is read as `.0` as before) | `deleted` |
| `RefreshExecutor::new(model, doc, providers)` keyed by loader | keyed by the variable each provider feeds (its declared name, or that name under any prefix, `Box.src` for `src`); each array is written under its key | `changed` |
| `forcing_from_sample(&HashMap<String, NativeField>, &ForcingSlot)` | `forcing_from_sample(&ArrayD<f64>, &ForcingSlot)` | `changed` |
| `EsioProvider` as `CadenceProvider` (`materialize`, `refresh`) | `EsioProvider` as `DataProvider`; its whole field maps are `materialize_fields()` / `refresh_fields(t)` | `changed` |
| `SolutionMetadata::tape_fallbacks`, and `metadata.tapeFallbacks` in the wasm/JS `solve` result (always empty) | none: a rule the tape cannot compile refuses the solve with `compiler_refused_rule`; `compiler_report` and the `tape_report` entry point name such rules without solving | `deleted` |
| `PrepareError::is_cancelled`, `PrepareError::CANCELLED_PREFIX` | `SimulateError::is_cancelled` (a cancelled build is `SimulateError::Cancelled`, whose details no longer repeat the prefix) | `deleted` |
| a coded refusal raised inside the build pipeline as `CompileError::InterpreterBuildError` text | the typed error itself (`SimulateError::Compile(CompileError::ValueInventionRefused { .. })`, …), so its code survives | `changed` |
| — | `code()` on `CompileError`, `FlattenError` and `SimulateError`; `StructuralErrorCode::as_str()` | `added` |
| a `faq`-valued `initialization_equations` entry seeded the initial state only for a document of one model | `FlattenedSystem::initialization_faqs` carries them, namespaced, from every component and subsystem, and every build seeds them; a struct literal of `FlattenedSystem` names the new field | `added` |
| `run_inline_tests_with_options(file, opts, build_providers)` | `run_inline_tests_with_options(file, opts)`; the factory goes in `InlineTestOptions::providers` (an `Arc<BuildProviderFactory<'static>>`) | `changed` |
| `BuildProviderFactory`, exported only with the `solve` feature | exported in every build (it is `bind_data_sources`'s factory type) | `changed` |
| the `esm` tool's own data-source binding (sample the sources that measure their extent, re-load with those metaparameters closed, build the providers) | `bind_data_sources(file, cache_root, reload) -> Result<BoundDocument, ProviderError>`, which a build without the `esio` feature answers with a refusal naming the sources | `added` |
| the build refusals `E_TREEWALK_JOIN_OVERLAP`, `unbound_index_symbol`, `indexed_definition_unsupported_form`, `recurrence_unsupported_form` (and the other recurrence refusals), `equation_defines_parameter`, and a coded load refusal of the authored document, as `CompileError::InterpreterBuildError` with the code only in the text | `CompileError::CodedBuildError { code, details }`, rendering the same text; `code()` returns the code | `changed` |
| `ExpressionNode::value: Option<serde_json::Value>` | `Option<ConstValue>`: a rectangular all-float or all-integer array is held dense (`as_dense()`), any other literal as its JSON (`as_json()`); `to_json()` gives the JSON of either, `ConstValue::from_dense(shape, values)` builds one from data, and `From<serde_json::Value>` builds one from JSON (`Some(json!(…).into())`). The serialized form is unchanged | `changed` |
| `compile_array`, `ArrayCompiled::from_file` / `from_file_owned` / `from_model_with_arrays` compiled a one-model document's model as authored | every build flattens the document (for `from_file`, the document's one model alone) and compiles the flattened system; a one-model document's names are shown without its model's name (the public name lists, the rows and inspection of `ArrayCompiled::solve`, and errors), as before | `semantics` |
| `ArrayCompiled::forcing_handle()` of a one-model document from `compile_array` / `from_file` / `from_file_owned` was keyed by bare names (`k`) | keyed by the qualified name (`M.k`; `Model.k` from `from_model_with_arrays`), as it already was for a flattened system: an entry keyed `k` is not read | `changed` |
| `rhs_program` compiled the Problem's document a second time, without the Problem's `CompilerRewrites` | it copies the Problem's compiled model, rewrites included | `semantics` |
| `ProblemOptions::rewrites: CompilerRewrites` (`count_fold` its one flag), and the `esm` command line's hidden `--no-count-fold` | `ProblemOptions::passes: PassSwitches` (`PassSwitches::new().with("count_fold", false)?`) and `--passes count_fold=off`, which switch every named optimization pass (esm-libraries-spec §2.5.14); `optimization_passes()` lists them and `CompilerReport::passes()` says which ran | `deleted` |
| the build pipeline's whole-document build (several models, none selected) matched a `p`, `const_arrays` or provider key to every name it spells, refusing only a key several names end | the esm-spec §6.6.2 rules, as Julia and Python apply them: an exact key wins over every other spelling of its name, a dotted key's leading segments must name a component or subsystem, and two keys for one name are refused; a bare key two models' variables end is refused as `AmbiguousParameter` (`p`) or a provider error (arrays). A model built alone keeps its rule: a key reaches every name it spells | `semantics` |
| `remake` accepted a new `p` key that was a parameter's name or its last segment, and left an ambiguous key to the next solve | each new key designates one parameter by the §6.6.2 rules (`sub.k` for `M.sub.k` is accepted); an ambiguous key or two keys for one parameter are refused at `remake` | `semantics` |
| `materialize_value_invention(model_json, …)` walked the raw JSON, and found a producer in a `variables.<v>.expression` field as well as in `equations` | it reads `model_json` as a typed model (its `index_sets` beside `variables` and `equations`; an operator node written without `args` is given an empty one) and runs the same engine `run_value_invention` runs; a model that does not read as one is a `ValueInventionError`, and a producer is found in `equations` only, where esm 1.0.0 places it | `semantics` |
| a build through the build pipeline compiled its right-hand side after running value invention a second time, over the document's own `const` factors only (not the caller's or providers' arrays the pipeline read) | when the pipeline built the system the compile builds (the whole document, or a document that is one model and nothing else), the compile sizes the derived index sets and binds their `member_factor` columns from the pipeline's value invention, and compiles the pipeline's flattened system; a dynamic document whose producer reads provider or caller data now has its derived sets sized | `semantics` |
| the build pipeline's value invention read a scalar `p` key by exact name or by the parameter's last segment | by the pipeline's own key rule, as its build-time observeds read the same key | `semantics` |

`compile_array`, the `ArrayCompiled::from_*` constructors and the `debug_*`
right-hand-side seams build the `native` compiler, the default of
`esm_problem`: a solve of a model they built runs every rule, and every
observed pass, on the tape.

### Float32 state integrates in binary32 (esm-spec §11.3.2)

Rust now integrates Float32 state in binary32 through `solve` and `init`.
Previously accepted per-variable Float32 states now have binary32 trajectories
as well. Rust reports the arithmetic in `SolutionMetadata.integrator_precision`
and refuses mixed state precision, relative tolerances below 2⁻²², and
indistinguishable binary32 clock times. Python and Julia refuse Float32 dynamics
with `float32_unsupported`, including Julia's ModelingToolkit compiler.

| Binding | Old | New | Kind |
|---|---|---|---|
| Rust | `ValidationResult { schema_errors, structural_errors, unit_warnings, is_valid }` | a fourth list, `warnings: Vec<ValidationWarning>` (`code`, `path`, `message`), holds the advisory findings that are not unit findings, such as `tolerance_below_working_precision`; a struct literal of `ValidationResult` names the new field | `changed` |
| Rust | `SolutionMetadata` | a new field, `integrator_precision: Option<IntegratorPrecision>`, reports the precision of the state, clock, error norms and linear algebra of a run that integrated; a struct literal of `SolutionMetadata` names it or ends in `..Default::default()` | `changed` |
| Rust | `RhsProgram::eval_into(u: &[f64], …, du: &mut [f64], …)` | generic over the state scalar, `f64` or `f32` (`StateScalar`); each input slot is rounded to its variable's precision on entry, in tile and lane programs as well | `changed` |
| Rust | a Float32 document refused by `solve`, `init` and `initial_state` with `float32_unsupported` | integrated in binary32 | `semantics` |

---

## 2.7.0

Flatten refusals from the coupling track (PR #1129). Each topic below used to
flatten without a word and now fails; none of them changes what a document
that flattens means.

### Q-140: an `additive` connector needs a tendency

esm-spec §10.3 and esm-libraries-spec §4.7.2 now say which equation a `couple`
connector acts on. `additive` and `multiplicative` act on the last
`D(to) ~ …` equation.

- **What breaks.** An `additive` connector whose `to` has no tendency is
  refused with `couple_additive_no_tendency`: a parameter, an observed, an
  algebraic unknown, an unknown with no equation, or a name nothing declares.
  Before, one onto a parameter or an undeclared name was skipped silently, and
  one onto an observed added its expression to the observed's definition.
  (`multiplicative` already refused these, with
  `couple_multiplicative_no_tendency`.)
- **What to write instead.** Point the connector at a state (a variable with a
  `D(to)` equation). To feed a parameter, use a `variable_map` entry.
- **Pinned by** `tests/coupling/couple_additive_no_tendency.esm`,
  `couple_additive_unknown_no_tendency.esm` and the shared flatten case
  `term_provenance_couple_additive_tendency`.

### Q-141 and Q-148: a `replacement` needs an algebraic value to replace

A `replacement` connector acts on the last bare `to ~ …` equation, or adds a
new `to ~ e` for an unknown with none (which makes it an observed).

- **What breaks (Q-141).** A `replacement` is refused with
  `couple_replacement_not_algebraic` when `to` has a tendency, is a
  parameter, or names nothing. Before, it replaced whichever equation for
  `to` came last, a tendency included, and was skipped when `to` had none.
- **What breaks (Q-148).** It is also refused when `to` occurs, on either
  side, in an **implicit** equation: one whose left-hand side is not a bare
  name, `D(…)`, `ic(…)`, an `index(…)` element or a `faq` definition, such as
  `0 ~ f(to)`. Such an equation may be the one that determines `to`, and
  adding `to ~ e` next to it would define `to` twice. Before, the connector
  added `to ~ e` and kept the implicit equation.
- **What to write instead.** To set an algebraic value, give `to` a bare
  definition `to ~ g` (the connector then replaces it), or remove the implicit
  equation the connector is meant to supersede. To change a state, use
  `additive` or `multiplicative`.
- **Pinned by** `tests/coupling/couple_replacement_not_algebraic.esm`,
  `couple_replacement_implicit.esm` and the shared flatten case
  `term_provenance_couple_replacement`.

### Q-154: a `translate` endpoint must name a variable

- **What breaks.** Every `operator_compose` `translate` key and value, once
  qualified (a bare key against `systems[0]`, a bare value against
  `systems[1]`, a dotted one as written), must name a variable some component
  declares. The only exemption is a value of `"_var"` or `"B._var"`. Any other
  endpoint, a misspelling or `A._var` say, is refused with
  `unresolved_scoped_ref`, by `validate()` and by flatten. Before, such an
  entry was silently ignored, so the composition lacked the mapping its author
  wrote.
- **What to write instead.** Fix the misspelled name, or delete the entry if
  it never did anything. In this repository's own corpus, three such entries
  in two valid documents were removed. A `translate` value object must use
  the schema's `var` key; Rust no longer reads `to` or `target` there.
- **Pinned by** `tests/coupling/compose_translate_endpoint_unresolved.esm`.

### An operator model's intermediate equations have one instance per state

- **What changes.** An observed unknown of an operator model that depends on
  `_var` now exists once per state `operator_compose` matches (esm-spec §6.4).
  With several states such a document was refused, because the variable was
  written several times. With exactly one state it already flattened, and there
  the flattened name changes: `Advection.flux` becomes
  `Advection.Chemistry.O3.flux`. The equations' values do not change.
- **What to write instead.** Nothing in the document: with one state the
  authored name still names the instance. Code that looks a flattened variable
  up by name needs the new name.
- **Now refused.** An operator model with such an unknown and a subsystem whose
  key is the first segment of a matched state's name
  (`placeholder_scope_name_taken`); a `translate` key or value that names such an
  unknown (`unresolved_scoped_ref`).
- **Wrong values repaired.** An intermediate with the local name of a matched
  state was added to that state's tendency by the bare-name fallback, without an
  error. And `_var` stood, in some bindings, for more than §6.4 says: for an
  algebraic unknown, which was then refused as written twice, and for an arrayed
  observed, which silently became a state. It stands for the target's ODE states
  and for a reaction-system species that no equation determines.
- **Pinned by** `tests/conformance/placeholder_instances/`.

### An operator model applies to a state with more axes, and reads another one per species

- **What changes.** An operator model written on `[x, y, lev]` may be composed
  onto a state on `[x, y, lev, bin]`: its intermediates gain `bin` after their
  own axes (esm-spec §6.4, "Axes of `_var`"). Such a document was refused with
  `array_shape_mismatch`, except where the intermediates declared no shape. And
  an operator model may read an intermediate of another one composed onto the same
  system by its authored name, which was refused as ambiguous when there were
  several states: it now reads the instance for the same state.
- **New optional field** `placeholder` on a model (`esm: 2.8.0`):
  `{"shape": [...]}` declares the axes of `_var`. A discretization rule then applies to `partial(_var)` itself.
- **What to write instead.** Nothing has to change. A model that carries a
  variable only to give `_var` a shape (`q = _var`) can declare the axes and drop
  it.
- **Now refused.** A shaped state that lacks a declared axis
  (`placeholder_axis_missing`), only in a model that carries the new field.
- **Pinned by** `tests/conformance/placeholder_axes/`.

### Arrays in the body or filter of a `faq` (esm-spec §4.3.1)

- **What breaks.** A `faq` with no output index whose `expr` or `filter` has a
  computed or literal array in an elementwise position, one of a single element
  included, is refused at build with `faq_array_body`. The compilers used to give
  different numbers for it (NaN, a sum over all pairs) or fail without a code.
- **What to write instead.** Read the element that is meant:
  `faq{j}(index(A, j) * index(x, j))`. For an array passed to a definition, read
  it in the argument: inside a `faq` over `k`, `total(index(A, k))` and not
  `total(A)`. Rust used to evaluate `total(A)` there per element.
- **What changes value.** In a `faq` with output indices such an array is read at
  the cell in every compiler. Python `native` folded it to its sum when the `faq`
  also contracted an index over the same set; Julia refused that case when the
  inner symbol had another name; the Python interpreter and `jax` could not run
  the form at all. An array the output indices do not identify an element of is
  refused with `array_shape_mismatch` instead of a compiler's own code.
- **Pinned by** the `faq_body_array_*` fixtures of
  `tests/conformance/array_expression_forms/` and the `*_reduction_*` and `body_*`
  fixtures of `tests/conformance/build_refusals/`.

## Where the contract lives

- `API_SPEC.md` §8 — the reconciliation ledger;
  §10 — the change policy (what an alias means and how long it lives).
- `python3 scripts/gen-api-surface.py` — writes `api-surface.json`, every name each
  binding exports. A symbol carrying two spellings for one binding is a live
  deprecation alias.
- `python3 scripts/check-api-surface.py --base <ref>` — lists what changed since
  `<ref>`, and fails when a `stable` name broke without a mention in this file.
