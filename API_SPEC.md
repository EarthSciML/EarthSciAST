# EarthSciAST API Surface Contract

**Status:** phase 1 of API harmonization — the contract and its enforcement.
**Companion manifest:** [`api-surface.json`](api-surface.json) (machine-readable).
**Format spec:** [`esm-spec.md`](esm-spec.md) / [`esm-schema.json`](esm-schema.json).

`esm-schema.json` is language-neutral: it says what an ESM *document* is, once,
and every binding conforms to that one statement. Nothing played the same role
for the *API*. Five bindings implement one format, each documented separately in
[`esm-libraries-spec.md`](esm-libraries-spec.md) §5 in prose that has gone stale,
and nothing anywhere pinned the public surface. So the bindings drifted: the same
capability acquired different names, the same name acquired different meanings,
and neither could fail a test.

This document is the API's `esm-schema.json`. It names every public operation
**once**, in canonical `snake_case`, and gives a mechanical rule for deriving
each binding's spelling from that one name. `api-surface.json` carries the same
content for machines, and five surface tests hold every binding to it.

---

## 1. Scope, and how to read this

Five packages are in scope:

| Binding | Package | Surface declaration |
|---|---|---|
| Julia | `EarthSciAST.jl` | the `export` block of `src/EarthSciAST.jl` |
| TypeScript | `@earthsciml/ast` | named re-exports of `src/index.ts` |
| Python | `earthsci-ast` | `__all__` of `src/earthsci_ast/__init__.py` |
| Rust | `earthsci-ast` | root `pub use` / `pub const` of `src/lib.rs` |
| Go | `.../pkg/esm` | package-level exported identifiers |

The canonical name is always `snake_case`, for every kind of symbol. A symbol's
identity is the pair **(canonical name, kind)**, where kind is one of
`function`, `type`, `error`, `constant`. That pair — not the spelling — is what
two bindings must agree on to be talking about the same thing. It is also why
`system_kind` appears twice below: TypeScript's `systemKind` function and its
`SystemKind` type are genuinely two symbols.

`api-surface.json` is **bootstrapped from what the bindings export today**, not
from where this document wants them to end up. Every assertion in it is true of
the current tree, so the surface tests are green on `main`. Everything this
document wants changed is in §8, *Planned reconciliations*, which nothing
asserts. A red suite on `main` would be worse than an incomplete manifest.

---

## 2. The transliteration rule

One canonical name mechanically determines the name in every binding. Given a
canonical `snake_case` name and its kind:

| Kind | Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|---|
| `function` | verbatim | `lowerCamelCase` | verbatim | verbatim | `PascalCase` |
| `type` | `PascalCase` | `PascalCase` | `PascalCase` | `PascalCase` | `PascalCase` |
| `error` | `PascalCase` | `PascalCase` | `PascalCase` | `PascalCase` | `PascalCase` |
| `constant` | `SCREAMING_SNAKE` | `SCREAMING_SNAKE` | `SCREAMING_SNAKE` | `SCREAMING_SNAKE` | `PascalCase` |

Worked examples:

| Canonical | Kind | Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|---|---|
| `ode_states` | function | `ode_states` | `odeStates` | `ode_states` | `ode_states` | `ODEStates` |
| `to_json` | function | `to_json` | `toJson` | `to_json` | `to_json` | `ToJSON` |
| `esm_file` | type | `EsmFile` | `EsmFile` | `EsmFile` | `EsmFile` | `ESMFile` |
| `dae_info` | type | `DaeInfo` | `DaeInfo` | `DaeInfo` | `DaeInfo` | `DAEInfo` |
| `schema_version` | constant | `SCHEMA_VERSION` | `SCHEMA_VERSION` | `SCHEMA_VERSION` | `SCHEMA_VERSION` | `SchemaVersion` |

### 2.1 Initialisms

Go **must** uppercase an initialism wherever one appears, per Go's own naming
convention: `ODEStates`, `ToJSON`, `ESMFile`, `DAEInfo`, `IsODEState`. The
recognised set is:

> `esm` `ode` `dae` `pde` `sde` `ast` `json` `xml` `url` `uri` `id` `io` `dot`
> `cf` `ic` `rhs` `lhs` `cse` `faq` `api` `http` `https` `uuid` `csv` `ascii`
> `html` `cli` `mtk` `ml` `db` `os` `ip` `tls`

A plural initialism uppercases the stem and keeps the trailing `s` lowercase,
as in `DeriveODEs` and `URLs`.

Every other binding **may** uppercase an embedded initialism but is not required
to: `AstExpr` and `ASTExpr` are both conforming Julia, `EsmFile` and `ESMFile`
both conforming Python. Pick one per binding and stay consistent. TypeScript's
`deriveODEs` survives only as a deprecated alias of `deriveOdes` (§8 item 5).

### 2.2 Sanctioned per-binding decorations

Two spelling details are binding-idiom, not divergence, and neither creates a
new canonical symbol:

- **Julia's mutating `!`.** A Julia function that mutates its argument may append
  `!` (`resolve_subsystem_refs!`, `lower_enums!`). It may also export both twins
  under one canonical name, as `apply_unit_conversion` does.
- **Go's error-value prefix.** A sentinel `var ErrX` is kind `error`, not
  `constant`.

### 2.3 What the rule is *not*

It does not settle argument lists, argument order, keyword-vs-positional,
mutation, or error channel. Those are §4 and §5. A binding can satisfy §2
perfectly and still be wildly incompatible — `load` was, until §5.1 split it.

---

## 3. Surface tiers

Every exported symbol belongs to exactly one tier.

### stable API

Harmonized across bindings, surface-tested, **breaks only at a major version**.
A `stable` symbol may not be renamed, removed, or have its kind changed in a
minor release. Adding one is a minor.

Today's rule for membership, applied mechanically by
`scripts/gen-api-surface.py`: a `(name, kind)` exported by **two or more**
bindings is `stable`. Two independent implementations agreeing on a name is the
best available evidence that the name is load-bearing rather than incidental.

`api-surface.json` carries the current count (`counts.by_tier`), and §6 lists
every member, grouped by how many bindings export it.

### extension seam

Named and documented, **may differ between bindings, may break at a minor**.
This is where a binding is allowed to be itself: a Julia build seam that has no
Rust counterpart, a Rust performance knob that has no reason to exist in
TypeScript. Being in this tier is not a demerit — it is a promise that the
symbol is *reachable and documented*, and a warning that it is not portable.

Counted in `api-surface.json` (`counts.by_tier`). Known members, called out by
name:

- **Julia's build/inspection seam** — `BuildInspection` (and the
  `RecurrenceInfo` records its `recurrences` field holds), `evaluate_expr`,
  `expanded_model`, `expand_flattened_refs`, `param_map`, `parameter_classes`,
  `remake_parameters`. `build_evaluator` is removed (§8 item 23).
- **Julia's forcing-buffer surface** (the live forcing buffers of a **Problem**,
  and the hook that mirrors a host refresh into a compiled program's argument
  arrays) — `forcing_buffers`, `forcing_buffer_index`, `sync_forcing!`.
- **Rust's `intern` / `simulate_array` internals** — `compile_array`, and the
  module paths `earthsci_ast::intern::*`, `::simulate_array::*`.
- **Host/runtime integration seams** — the callback constructors
  (`build_refresh_callback`, `build_output_callback`,
  `build_checkpoint_callback`), the sink protocol (`AbstractSink`,
  `build_zarr_sink`, `zarr_restart_state`), the provider constructors
  (`providers_from_document`, `DataProvider`), and Rust's binding of a
  document's `data_sources` to readers (`bind_data_sources`, returning a
  `BoundDocument`: the document re-loaded with every metaparameter a source's
  `extent` measured closed, esm-spec §8.9.4, and a `BuildProviderFactory`
  that reads only the sources with a consumer the build does not pin; a build
  without the `esio` feature refuses a build that would read a source).
- **Julia's EarthSciIntegrator algorithm** — `EarthSciIntegratorAlg`, the
  `alg` that runs `run_inline_tests` on EarthSciIntegrator instead of a SciML
  ODE solver (package extension `EarthSciASTEarthSciIntegratorExt`, active
  when EarthSciIntegrator is loaded). The type lives in the core package so it
  can be named before the extension loads; without it, a test run with it is
  an error row that names the package to load. Rust's counterpart is the
  extension-tier `InlineTestOptions::external_solve` callback that
  `esm test --backend integrator` fills; Julia keeps one `alg` field and lets
  the algorithm's type pick the integrator, as it does for SciML's.
- **Python's `solve` backend** — `solve(prob, backend=...)`, which hands the run
  to an integrator other than SciPy. `backend` is a function, or the name of an
  installed package that provides one called `solve_problem`. It is called as
  `solve_problem(prob, *, alg, abstol, reltol, saveat, maxiters)` and returns a
  `Solution`: the tolerances are already resolved (esm-spec §2.2.2), `saveat` is
  the ascending output times or `None` for the backend's own choice, and `alg`
  is `None` unless the caller named one, so that a backend applies its own
  default. (`solve`'s `alg` defaults to `None` for that reason; without a
  backend it means `"LSODA"`.) The Problem has to be built with
  `compiler="jax"`. Another compiler, a package that is not installed, and one
  with no `solve_problem` are each `compiler_unavailable`. A backend runs no
  callbacks, so naming a callback beside one is an error. The protocol is
  `earthsci_ast.solver_backend.SolveBackend`.
- **Julia's inline-analysis runner** — `run_inline_analyses`, which runs a
  document's inline analyses (esm-spec §6.7) on EarthSciIntegrator through the
  same extension, the result type `AnalysisResult` it returns, and
  `write_analysis_json`, which writes those results as the JSON the `esm` CLI
  writes for analyses. The entry point lives in the core package and, without
  the extension, raises an error that names the package to load. Its result's
  fields and their JSON are the esm-spec §6.7 output contract. The entry
  point's name is Rust's too, as `run_inline_tests` is; its keywords follow
  Julia's `run_inline_tests` (`model_name` picks one component).
- **Rust's external-integrator seam** — `InlineTestOptions::external_solve`
  (an `ExternalSolve` callback handed an `ExternalSolveRequest` per run, whose
  `ExternalRun` says which test or analysis it is for and which returns an
  `ExternalSolveError` that tells a refused run from a failed one), which
  lets an integrator other than diffsol run the inline tests, and
  `solution_from_states`, which appends to a state trajectory produced
  elsewhere the observed rows `solve` would. `InlineTestOptions` is `stable` by
  name only: its fields are not harmonized (§2.3), and Julia's counterpart of
  this field is the `alg` selected by its inline-test runner.
- **Rust's inline-analysis runner** — `run_inline_analyses`, which runs a document's
  inline analyses (esm-spec §6.7) through the same `ExternalSolve` callback
  (`esm analyze` fills it with EarthSciIntegrator), its options
  `InlineAnalysisOptions`, and the result types it returns (`AnalysisReport`,
  `AnalysisResult`, `AnalysisError`, `AnalysisRun`, `RunStatus`, `SweepAxes`,
  `SweepAxis`, `PlotResult`, `PlotData`, `PlotSeriesData`, `HeatmapAxis`,
  `HeatmapValue`, `FieldSlice`, `FieldSnapshot`). Their serde JSON is the
  esm-spec Appendix A output contract, which Julia's `run_inline_analyses`
  also writes. The entry point shares Julia's name; the options follow
  `InlineTestOptions` (`model_name` picks one component), and the Rust type
  names are this crate's.

Rust's `pub mod` list is pinned at module granularity only: a module's interior
is an extension seam, and `api-surface.json` records the module list rather than
each module's members.

### private

Everything else — and genuinely unreachable. **A symbol absent from
`api-surface.json` must not be exported.** That is not a convention; it is what
the five surface tests assert. There is no private section of the manifest,
because privacy is expressed by absence.

### Capability profiles

Not every capability belongs in every binding, and "absent" must be
distinguishable from "drifted away".

| Profile | Bindings | Covers |
|---|---|---|
| core | Julia, TS, Python, Rust, Go | parse / serialize / validate / display / canonicalize / graph / edit / flatten |
| classification | Julia, TS, Python, Rust, Go | esm-spec §6.3.1 derived variable classification |
| simulation | Julia, Python, Rust | build an RHS and integrate it |
| runtime I/O | Julia, Python, Rust | data-source providers, refresh cadence, output sinks, checkpoints |

**TypeScript and Go are deliberately non-simulating.** They read, write,
analyse, and transform documents; they do not integrate them. A `simulate`
missing from Go is conformance, not a gap. This matches the tier labels in
`esm-libraries-spec.md` §5, which give TypeScript and Go "Core + Analysis" and
no Simulation tier.

---

## 4. SciML vocabulary is canonical

Where a concept comes from the SciML common interface, **the SciML spelling is
the canonical one**, in every binding, regardless of what that language's own
numerical ecosystem calls it:

| Canonical | Means | Not |
|---|---|---|
| `abstol` | absolute solver tolerance | `atol` |
| `reltol` | relative solver tolerance | `rtol` |
| `saveat` | output times / output step | `output_times`, `t_eval` |
| `tspan` | `(t0, t1)` integration interval | `t_span`, `time_range` |
| `u0` | initial state vector | `y0`, `x0` |
| `p` | parameter vector | `params`, `args` |
| `alg` | solver algorithm | `method`, `solver` |
| `retcode` | solver return code | `status`, `success` |
| `remake` | rebuild a problem with substitutions | `update`, `with_` |
| `solve` | run to completion | — |
| `init` | build a stepping iterator | — |

So **Python's `solve` takes `abstol` / `reltol` / `alg`, not scipy's `atol` /
`rtol` / `method`**, and Rust's `SolveOptions` fields are `alg` and `saveat`,
not `solver` and `output_times`.

The rationale is that these names travel with the *problem*, not the *solver*.
A user who writes an ESM document and runs it from Julia, then from Python,
should be tuning the same knob under the same name. Deferring to each
language's local numerical convention is how three bindings end up spelling one
knob three ways.

---

## 5. Core stable operations

Argument roles, return type, and error type for the operations that carry the
format. Each entry gives the **canonical contract**, then what each binding does
**today**, then any divergence that §8 will close. Where a divergence is listed,
the canonical contract is the target, not a description of current behaviour.

### 5.1 Document I/O

#### `load_path` / `load_string` / `load_document` — read a document

**Canonical, and landed.** Three entry points, one per input shape, each
saying which it is:

| Canonical | Takes | Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|---|---|
| `load_path` | a filesystem path | `load_path` | `loadPath` | `load_path` | `load_path` | `LoadPath` |
| `load_string` | JSON text | `load_string` | `loadString` | `load_string` | `load_string` | `LoadString` |
| `load_document` | an already-parsed native document | `load_document` | `loadDocument` | `load_document` | `load_document` | `LoadDocument` |

All three raise `ParseError` on malformed input, `SchemaValidationError` on a
schema violation, and `SubsystemRefError` on an unresolvable `{ref}`, and all
three run the SAME pipeline — top-level `{ref}` inlining, version gates, schema
validation, §9.7 template machinery, typed coercion, and nested subsystem-ref
resolution. `load_path` anchors relative refs at the file's own directory; the
other two take `base_path`.

In Julia the load errors `ParseError`, `ExpressionTemplateError`,
`SubsystemRefError`, `EnumLoweringError` and `SchemaValidationError` lead with
the same fields, in this order: `code`, `message`, `path` (an RFC 6901 pointer
into the document the error is about, `""` if none), `file` (that document's
canonical path or URL, `""` for the root document) and `details`; each type's
own fields follow (`ParseError.original_error`; `SubsystemRefError.ref`,
`.subsystem`, `.parent_model`; `SchemaValidationError.errors`).
`SubsystemRefError` takes its `code` as a required keyword.

**One error shape in Julia.** Every exported error type subtypes
`EarthSciASTError` and stores its diagnostic code in its FIRST field, `code`
(`""` when the failure has none). Four accessors read any of them:
`error_code(e)`, `error_message(e)` (the text alone, which is what the
conformance corpus pins), `error_path(e)` and `error_file(e)` (`""` when the
type carries no location). All of them print through one `showerror`:
`TypeName [code]: message (at /pointer in file)`, the bracket left out for an
empty code and the parenthesis for an error with no location. The codes are
`ERROR_CODES` values, or for the Julia evaluators' own failures an
`E_TREEWALK_*`, `E_CANONICAL_*`, `E_REF_*` or `E_DIRECT_*` code, which are
binding-local. An `ArgumentError` means the caller misused a Julia API (a wrong
keyword value, an object made for another program, a typed constructor called
with a bad value); a refusal of the document's content is always a package
error: a value a typed constructor refuses while a document is read is a
`ParseError`, a `flatten` refusal is a `FlattenError`, and a document construct
the ModelingToolkit or Catalyst constructors cannot lower is a
`SimulateError`.

Options ride on the entry points they apply to: `metaparameters` and
`base_path` on all three; TypeScript's `canonical` (tagged numeric literals,
decided during JSON DECODING) on `loadPath` and `loadString` only. A
`loadDocument` caller has already decoded the JSON, so the option has nothing
to act on there; a caller who wants tagged literals passes the text to
`loadString` with `canonical: true`.

Per-binding decorations, sanctioned under §2.2:

- **Rust** keeps its `*_with_options` twins — `load_string_with_options`,
  `load_document_with_options`, `load_path_with_options` — because it has no
  default arguments.
- **Julia** gives `load_string` an `::IO` method alongside `::AbstractString`;
  it reads the stream to a string and parses that. This is a method on the
  canonical entry point, not a fourth one — `JSON3.read` and `read` accept both
  shapes too.

**What it replaced — `load`, which meant two different things:**

| Binding | Old signature | A `String` argument was |
|---|---|---|
| Julia | `load(path::String; …)`, plus `::IO` and `::AbstractDict` methods | **a path** |
| Go | `Load(path string, opts ...LoadOption)`; `LoadString(json string, …)` | **a path** |
| TypeScript | `load(input: string \| object, options?: LoadOptions)` | **JSON text** |
| Rust | `load(json_str: &str)`; `load_path(path)`, `load_with_options` | **JSON text** |
| Python | `load(path_or_string: str \| Path \| dict, *, …)` | **either — it sniffed** |

> **⚠ This was the most dangerous divergence in the surface.** One name, one
> argument type, opposite meanings, and no type error anywhere to catch it. A
> user who ported `load(s)` from Julia to TypeScript got a parse error on a
> path string — or, if the path happened to be valid JSON, silence. Python's
> sniff was worse still: `os.path.exists(s)` decided, so the same program could
> change meaning when a file appeared or vanished.
>
> `load` is **deleted**, not deprecated, in all five. A deprecation shim would
> have to keep the sniff, which is the defect.

#### `to_json` / `write_path` — serialize and write a document

**Canonical, and landed.** `to_json(file, opts) -> string` is PURE and never
touches disk. `write_path(file, path)` writes and returns nothing (or the
binding's idiomatic empty/error result). **No function in this API both writes
and returns the payload.**

| Canonical | Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|---|
| `to_json` | `to_json` | `toJson` | `to_json` | `to_json` | `ToJSON` |
| `to_json_compact` | `to_json_compact` | `toJsonCompact` | `to_json_compact` | `to_json_compact` | `ToJSONCompact` |
| `write_path` | `write_path` | `writePath` | `write_path` | `write_path` | `WritePath` |

`to_json_compact` exists in all five rather than being an option, because Rust
and Go have no default arguments and so cannot express `to_json(file,
indent=0)`. Python (`to_json(file, *, indent=2)`) and TypeScript
(`toJson(file, {indent, canonical})`) also take the option, and their
`to_json_compact` wraps it. Julia takes no `indent`: `JSON3.write` ignores the
keyword, and an option that does nothing is worse than none. Go additionally
exports `WritePathCompact` (extension tier).

The COMPACT form is byte-identical across bindings: Python pins
`separators=(",", ":")`, since `json.dumps(indent=None)` otherwise emits
`", "` / `": "` where serde_json, `encoding/json` and `JSON.stringify` emit
nothing.

The graph serializer is `to_json_graph` in all five (§8 item 8). Julia's
`to_json` also keeps `Graph` methods, a deprecated alias of `to_json_graph`
that dispatches on argument type and renders byte-identical output.

**What it replaced:**

| Binding | Old signature | Wrote to disk? |
|---|---|---|
| TypeScript | `save(file: EsmFile, options?: SaveOptions): string` | no |
| Rust | `save(&EsmFile) -> Result<String, EsmError>`; `save_compact` | no |
| Julia | `save(file::EsmFile, path::String)`; `save(file::EsmFile, io::IO)` | **yes** |
| Python | `save(esm_file, path=None) -> str` | **optionally** |
| Go | `Serialize`; `SerializeCompact`; `SaveToFile`; `SaveCompactToFile` | split by name |

> **⚠ `save` was a side-effecting write in two bindings and a pure function in
> two others.** Go was the only binding whose *names* made the distinction —
> and the only binding whose names matched nobody else's.

#### `SCHEMA_VERSION` / `LIBRARY_VERSION` — the two version constants

**Canonical, and landed.** Two public **string** constants in every binding:

| Canonical | Meaning | Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|---|---|
| `schema_version` | the `.esm` FORMAT version | `SCHEMA_VERSION` | `SCHEMA_VERSION` | `SCHEMA_VERSION` | `SCHEMA_VERSION` | `SchemaVersion` |
| `library_version` | the package's OWN version | `LIBRARY_VERSION` | `LIBRARY_VERSION` | `LIBRARY_VERSION` | `LIBRARY_VERSION` | `LibraryVersion` |

Each is derived from that binding's existing source of truth, never a second
hand-kept copy: `SCHEMA_VERSION` comes from the bundled schema's `$id` in
TypeScript, Python and Go, and is a literal pinned to that `$id` by a test in
Julia and Rust. `LIBRARY_VERSION` comes from `CARGO_PKG_VERSION` (Rust),
`pkgversion` (Julia), `importlib.metadata` (Python), and package.json pinned by
a test (TypeScript). Go has no in-tree version manifest — a module's version is
its git tag — so `LibraryVersion` is a maintained constant with nothing to
derive from or pin against; that is documented at the constant.

**What it replaced:** `VERSION` meant the SCHEMA version in TypeScript and the
PACKAGE version in Rust — one name, two meanings. Julia exported only
`ESM_FORMAT_VERSION` (the schema version, under a name nobody else used).
Python kept the format version PRIVATE as `parse._CURRENT_VERSION`, and as a
`(major, minor, patch)` TUPLE rather than a string. Go exposed neither
publicly. `VERSION` is **deleted** in TypeScript and Rust.

#### `print_markdown` / `parse_markdown` / `print_typst` / `parse_typst` — documents as source text

**Canonical, and landed in all five.** A document can be written as Markdown
(LaTeX math, remark directives, YAML front matter) or as Typst, and printed
and read back losslessly (esm-spec §1.2, CONFORMANCE_SPEC §5.58). The
printers and readers are ports of the Lean model in `formal/Esm/Document/`;
`tests/conformance/document_format/` is the golden set every binding
reproduces byte for byte.

| Canonical | Contract | Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|---|---|
| `print_markdown` | document → Markdown text | `print_markdown` | `printMarkdown` | `print_markdown` | `print_markdown` | `PrintMarkdown` |
| `print_typst` | document → Typst text | `print_typst` | `printTypst` | `print_typst` | `print_typst` | `PrintTypst` |
| `print_document` | either, by format | `print_document` | `printDocument` | `print_document` | `print_document` | `PrintDocument` |
| `parse_markdown` | Markdown text → document | `parse_markdown` | `parseMarkdown` | `parse_markdown` | `parse_markdown` | `ParseMarkdown` |
| `parse_typst` | Typst text → document | `parse_typst` | `parseTypst` | `parse_typst` | `parse_typst` | `ParseTypst` |
| `parse_document` | either, by format | `parse_document` | `parseDocument` | `parse_document` | `parse_document` | `ParseDocument` |
| `print_math` | one expression or equation → LaTeX or Typst math | `print_math` | `printMath` | `print_math` | `print_math` | `PrintMath` |
| `parse_math` | LaTeX or Typst math → one expression or equation | `parse_math` | `parseMath` | `parse_math` | `parse_math` | `ParseMath` |
| `expression_names` | the names an expression uses, in order of first use | `expression_names` | `expressionNames` | `expression_names` | `expression_names` | `ExpressionNames` |
| `document_format` | the format selector | `:markdown` / `:typst` | `'markdown' \| 'typst'` | `DocumentFormat` (or the string) | `DocumentFormat` | `DocumentMarkdown` / `DocumentTypst` |

Like `canonicalize_document`, these take and return the decoded JSON document,
not a typed file. A printer puts the document in canonical form first, so
`parse_markdown(print_markdown(d)) == canonicalize_document(d)`, and a reader's
result is in canonical form.

`print_math(expr, names, format)` prints one expression, or one equation (an
object with `lhs` and `rhs`), as the math a document display holds, without its
delimiters: LaTeX for `markdown`, Typst math for `typst`. An equation prints as
in a document: its two sides around `=`, except that an equation `x = faq`
whose `faq` has output indices prints in its defining form when that reads back
as exactly the equation, the output indices on the left side and their ranges
after the right side (Typst `y_j = sum_(i in S) w_(i, j), j in C`). An
expression whose top is `==` is a comparison and prints as any expression does,
never in the defining form. `names` plays the part of the names a component declares
(its variables, species and parameters, and the document's index sets): a name
in it prints in its declared shape and the printer avoids spellings that would
collide with it. No template is in scope. The golden set's `math` field is
`print_math` of the case's equation under its model's names. Julia's
`print_math` and `expression_names` also take a typed expression or equation,
which they read through its serialized form.

`parse_math(text, names, format)` is its inverse:
`parse_math(print_math(e, names, f), names, f) == canonicalize_document(e)`. It
reads one expression, or one equation, with the document readers' math parser
(`Math.parseLatex` / `Math.parseTypst`) under the same declared names, no
template in scope, and inside the same reader bounds as a document read. Text
whose top is `=` reads as an equation (`{lhs, rhs}`), as a display does, and
so does an equation in its defining form (`y_j = …, j in C`), whose right side
reads as the `faq` with output indices it writes; any other text reads as an
expression. It refuses as the document readers do, with
`removed_op` or `parse_error` (below). `expression_names(expr)` lists the
names an expression or equation uses (its string leaves under `lhs`, `rhs` and
`args`), in order of first use: the `names` to show an expression on its own.

These replace the plain-text expression surface (`parse_expression`,
`parse_equation`, `to_ascii`, `to_unicode`, `to_latex`), which is removed from
every binding. A binding that quotes an expression in a message, or shows one
as a string, prints it with `print_math(e, expression_names(e), typst)`.

A text a reader refuses raises the binding's diagnostic error with one of two
codes:

- `removed_op`: the document's math writes an operator removed from the
  format (esm-spec §4.2) in the call or escape form; it is refused by name,
  never read as an open operator (CONFORMANCE_SPEC §7.1). The operator's
  name elsewhere in the text is not this refusal.
- `parse_error`: any other text that is not a document in that format, and a
  text past one of the readers' bounds, which the Lean model leaves unbounded:
  - nesting too deep: more than 128 constructs open at once across the
    readers (a math bracket, fraction, prefix `-` or `\lnot`, `cases` row or
    escape-node JSON value; a Typst value; a YAML block or flow collection),
    or a result that nests more than 127 arrays and objects (the depth
    `serde_json` reads, so whatever a reader returns can be written as JSON
    and read back). A left-nested chain such as `a - b - c - …` or
    `a / b / c` counts toward the second bound as it grows, though it does
    not nest the reader. Either bound is refused as `parse_error` even when
    the math also writes a removed operator.
  - a decimal outside the binary64 range (`1.0e400`), which no JSON document
    can hold. A decimal too small to represent (`1.0e-400`) is not refused;
    it reads as the integer `0`.

  A name nothing declares is not a parse error; an undeclared reference is
  the validator's finding.

The error is `ParseError` with a `code` field in Julia and Python,
`EsmDiagnosticError` in TypeScript, `DiagnosticError` in Rust, and
`*DocumentFormatError` (whose `DiagnosticCode()` is the code) in Go.

Per-binding decorations, sanctioned under §2.2:

- **TypeScript** readers take `ParseDocumentOptions` (extension tier) with
  `canonical`, as `loadString` does: every number comes back as a
  `NumericLiteral`, so an integer and a decimal keep their kinds, except an
  integer past 2^53, which comes back as a `bigint` of its exact value (the
  printers write it exactly). Without it numbers are plain `number`s and an
  integer past 2^53 is its nearest binary64, as `JSON.parse` gives it.
- **Go** readers return `any` in the representation `CanonicalizeDocument`
  returns (`int64` for an integer, `float64` for a decimal); a printer accepts
  numbers as `float64`, `int64` or `json.Number`. Decode with `UseNumber` to
  keep an integer token past 2^53. `DocumentFormatError`, `DocumentMarkdown`,
  `DocumentTypst` and `CodeParseError` are extension tier.
- **Julia** selects the format with a `Symbol` and has no format type.

### 5.2 Validation

#### `validate`

**Canonical.** `validate(file) -> ValidationResult`, where `ValidationResult`
carries `schema_errors`, `structural_errors`, `unit_warnings`, `warnings`, and
`is_valid`. `warnings` holds advisory `ValidationWarning` records (`code`,
`path`, `message`) that are not about units, such as
`key_precision_unspecified` (esm-spec §11.3.3 P8) and `operator_param_unread`
(esm-spec §9.6.1); like `unit_warnings` they
never change `is_valid`. Total: it reports, it does not raise.

**Today:** all five export it, all five take only a **typed (loaded)
document**, all five return the five-field result, and none raises on an
invalid document. Go and Rust omit an empty `warnings` list when the result is
serialized to JSON. JSON text goes through the separate `validate_text`, which
also reports a load failure (malformed JSON, a schema violation, an
unresolvable mount) as a `ValidationResult` instead of raising. Julia and
Python also have `validate_path` for a file (§8 item 13). Rust also reports a low `solver.reltol` for Float32 integration on `warnings`.

| Binding | `validate` | `validate_text` | `validate_path` |
|---|---|---|---|
| Julia | `validate(file::EsmFile)` | `validate_text(text; base_path)` | `validate_path(path)` |
| TypeScript | `validate(document, { basePath })` — a loaded `EsmFile`, or a plain object of the same shape; a string throws a `TypeError` naming `validateText` | `validateText(text, { basePath })` | — |
| Python | `validate(esm_file, *, base_path=None)` — anything but an `EsmFile` raises `TypeError` | `validate_text(text, *, base_path=None)` | `validate_path(path, *, base_path=None)` |
| Rust | `validate(&EsmFile)` | `validate_text(json_str, base_path: Option<&Path>)`; `validate_complete` is its deprecated alias | — |
| Go | `Validate(*ESMFile)` | `ValidateText(jsonStr, opts ...LoadOption)` | — |

One divergence remains, in **schema errors**. Julia's `validate` re-runs the
schema check over the re-serialized document, and TypeScript's runs it over
whatever object it is handed, so either can report `schema_errors`. Python's,
Rust's and Go's `validate` run **no schema check at all**: their
`schema_errors` is empty by construction, because a typed document can only
exist by having already passed the schema at load. In all five the schema
check on text belongs to `validate_text`.

Go's `ValidateStructural` (see below) still returns the legacy
`*DetailedValidationResult` shape (`Valid` + a flat `Messages` list).

#### `validate_schema`

`validate_schema(data) -> [SchemaError]` — Julia and TypeScript export it and
return one structured `SchemaError{path, keyword, message}` per violation,
matching AJV's `allErrors`. Python, Rust and Go do not export it; their schema
check is reached through the `load_*` entry points and `validate_text`.

#### `validate_structural`

`validate_structural(file) -> [StructuralError]`. Julia returns coded
`StructuralError{path, message, error_type}` records with 0-based JSON Pointer
paths. Go's `ValidateStructural` returns prose `ValidationMessage`s and excludes
unit checks; its coded twin is `ValidateStructuralWithCodes`.

> Note the kind: Julia's `SchemaError` and `StructuralError`, and TypeScript's
> and Python's `ValidationError`, are **diagnostic records, not throwables**.
> The manifest records them as `type`, and the Julia and Python surface tests
> assert they are not `Exception` subtypes.

### 5.3 Classification (esm-spec §6.3.1)

esm 1.0.0 declares two variable types and derives everything else, so these
functions are the only sanctioned way to ask what a variable *is*. All five
bindings export the family; all are total and return sorted names.

| Canonical | Contract |
|---|---|
| `ode_states(model) -> [str]` | unknowns with a time derivative |
| `observed_unknowns(model) -> [str]` | unknowns defined by an explicit equation |
| `algebraic_unknowns(model) -> [str]` | unknowns constrained implicitly |
| `is_ode_state(model, name) -> bool` | membership test |
| `brownian_parameters(model) -> [str]` | Wiener-driven parameters |
| `discrete_parameters(model) -> [str]` | event/schedule-updated parameters |
| `sampled_parameters(model) -> [str]` | distribution-drawn parameters |
| `constant_parameters(model) -> [str]` | never updated |
| `system_kind(model) -> SystemKind` | Derived `ode` / `sde` / `nonlinear` |
| `declared_system_kind(model) -> Optional[str]` | Explicit kind, if present. A declared `pde` counts as absent and gives a `deprecated_system_kind` warning on load. |
| `effective_system_kind(model) -> str` | Declared kind when present, otherwise the derived kind |
| `observed_definitions(model) -> {str: Expr}` | observed name → defining expression |

Divergences:

- **Return type.** Rust's `system_kind` returns a `SystemKind` enum.
  Rust's `declared_system_kind` and `effective_system_kind` borrow the kind
  spelling as a string slice. TypeScript uses the string literal union
  `SystemKind`. Julia, Python and Go use strings.
- **`observed_definitions`** has an extra `bare_only: bool = False` parameter in
  Python that exists nowhere else, and is not exported from Go at all (Go
  exports only the singular `ObservedDefinition(model, name)`).
- **Ordering.** Rust returns a sorted `BTreeMap`; Julia/Python/TypeScript return
  insertion-ordered maps. Rust's own `free_variables` returns an *unordered*
  `HashSet`, which is inconsistent within Rust.

### 5.4 Expressions

| Canonical | Contract | Fallible? |
|---|---|---|
| `free_variables(expr) -> {str}` | free variable names | no, anywhere |
| `simplify(expr) -> Expr` | algebraic simplification | no, anywhere |
| `substitute(expr, bindings) -> Expr` | capture-free substitution | no, anywhere |
| `canonicalize(expr) -> Expr` | RFC §5.4 canonical form | yes, `CanonicalizeError` |
| `canonical_json(expr) -> str` | canonical serialization | yes, `CanonicalizeError` |
| `canonicalize_document(doc) -> doc` | every units string of a decoded JSON document in the canonical unit spelling (esm-spec §4.8.2), the deprecated `neg`/`pow` rewritten to `-`/`^` (esm-spec §4.2), a `faq` node's default `reduce: "+"` / `semiring: "sum_product"` dropped, every number in canonical form (CONFORMANCE_SPEC §5.5.3.1); nothing else changes | no, anywhere |

Divergences:

- **`substitute` fallibility.** None — resolved. `substitute` is infallible in
  every binding. Substitution is SINGLE-PASS (CONFORMANCE_SPEC.md §2.2.3 rule
  1): a replacement is inserted verbatim and never re-substituted, so
  self- and mutually-referential binding sets terminate on their own and there
  is nothing to detect. Go's `(Expression, error)` signatures are retained for
  stability across its substitution family, but no error is returned.
- **`substitute` arity.** TypeScript alone takes a third
  `context?: SubstitutionContext`, and it changes semantics materially: with a
  context, a dotted reference not present in `bindings` is resolved through the
  file hierarchy and replaced with the referenced variable's **declared default
  value**. Go has this only behind an unexported function.
- **`canonical_json` return type.** Go returns `[]byte`; everyone else returns a
  string.
- **`canonicalize_document` input.** It takes and returns the decoded JSON
  document, not a typed file: a `dict` (Python), an `AbstractDict` such as a
  `JSON3.Object` (Julia, returns `Dict{String, Any}`), a `serde_json::Value`
  (Rust), an `any` from `encoding/json` (Go), and a plain object (TypeScript,
  where an `EsmFile` is one). A number is canonical as that value type can
  hold it: an integral value in Int64 is an integer (`int`, `Int64`, an
  integer serde number, `int64`, an int `NumericLiteral`); a binding whose
  reader holds every number as a double (TypeScript `JSON.parse`, Go
  `encoding/json` without `UseNumber`) cannot keep an integer token past 2^53.
  Python exports it at the top level, where
  `canonicalize` and `canonical_json` live only in `earthsci_ast.canonicalize`.
- **Canonicalization error point.** Go gates emissible fields on the *input*
  tree; TypeScript and Julia gate the *canonicalized* tree. Same error code,
  different detection point.

### 5.5 Display

**Canonical.** An expression or an equation displays as math through
`print_math` (§5.1, "documents as source text"); a whole document displays as
its Markdown or Typst source through `print_markdown` / `print_typst`. Where a
language shows a value as a string (`Display`, `show`, `__str__`, `String()`,
`toString`), an expression or an equation shows as
`print_math(e, expression_names(e), typst)`. Expressions are read back from
text with `parse_math`.

The plain-text, Unicode and old LaTeX renderers (`to_ascii`, `to_unicode`,
`to_latex`), the text summary of a model, reaction system or file they gave,
and the plain-text parsers (`parse_expression`, `parse_equation`, and
TypeScript's `parseReaction`) are removed from every binding; MIGRATION.md
lists each removed function and its replacement.

### 5.6 Flatten

**Canonical.** `flatten(file, *, base_path=".", load_ref=None) -> FlattenedSystem`.
Raises the §4.7.6.10 error taxonomy (`ConflictingDerivativeError`,
`DimensionPromotionError`, `UnmappedDomainError`, `UnsupportedMappingError`,
`DomainUnitMismatchError`, `DomainExtentMismatchError`,
`SliceOutOfDomainError`, `CyclicPromotionError`), all under `FlattenError` in
Julia, Python, TypeScript and Rust. Julia, Python, TypeScript and Go also name
`CoupleMultiplicativeNoTendencyError`. A refusal no named type covers is a
`FlattenError` with a code in Julia (the unexported `FlattenRefusal`:
`nothing_to_flatten`, `unsupported_construct`,
`variable_map_transform_missing_from`, `undefined_variable`); Python raises a
bare `FlattenError` or `ValueError` there, except for the two esm-spec §10.4
transform refusals, which every binding raises with their code
(`variable_map_transform_missing_from`, `undefined_variable`): Python as an
unexported `FlattenError` subclass carrying `code`, Rust through
`FlattenError::code()`, TypeScript as a `FlattenError` with `code`, and Go as
an error satisfying `DiagnosticError`.

The options are reachable five different ways today: keywords (Julia),
positional (Python), an options object (TypeScript), and **a separate function**
in Rust (`flatten_with_options`) and Go (`FlattenWithOptions`). Julia and Rust
additionally overload on `Model` / `ReactionSystem` (`flatten_model` in Rust).

Julia's `FlattenedSystem` also carries the optional `initialization_equations`
field (esm-libraries-spec §4.7.5 step 4), named by flatten; the other bindings
leave it out. From esm 2.5.0 a loader moves a document's
`initialization_equations` into `equations` as `ic` equations (esm-spec
§11.4.4), so the field is empty for a document the loader rewrote. Julia
builds a `FlattenedSystem` with one keyword constructor,
`FlattenedSystem(; fields...)`, and copies one with `FlattenedSystem(flat;
fields...)`; its three subset maps are read off their parent maps.

Rust's `FlattenedSystem::observed_named_axes()` returns the ordered index-set
names of observeds whose array axes can be resolved from the flattened
declarations and equations. A consumer can use it to allocate a field that
inherits its grid through coupling. Scalars, anonymous axes, and shapes that
require runtime data are omitted.

**Recorded lifts (Rust).** `load_document_recording_lifts` keeps a top-level model or
reaction system mounted with `lift_over` as authored and records its axes in
`EsmFile::lifted_mounts` (esm-spec §4.7, "Evaluation per cell"). `flatten` then
gives the host's system, and in `FlattenedSystem::lifted` one flattened cell
(`LiftedCell`) for each ordered list of lift axes, with every reference still a
reference and every parameter it takes from outside marked as per cell or as
one value (`CellInput`). `write_lifts` writes the lifts into the equations, as
the default load does and as `to_json` does before it emits. Every build of a
document or a system that records a lift is refused with
`unsupported_construct`, naming the component; build the cell, or the document
`write_lifts` gives. The recorded form does not yet accept an
`operator_compose` or `couple` entry between a lifted component and one that is
not lifted over the same axes: `flatten` refuses it with
`lift_over_unsupported`, naming the entry
([EarthSciIntegrator#378](https://github.com/EarthSciML/EarthSciIntegrator/issues/378)).

### 5.7 Load-time lowering

| Canonical | Julia | TypeScript | Python | Rust | Go |
|---|---|---|---|---|---|
| `lower_enums` | **pure**, returns a new file; `lower_enums!` is the in-place twin; raises `EnumLoweringError` | **pure**, returns a new file, throws `EnumLoweringError` | **pure**, returns a new file; `lower_enums_mut` is the in-place twin; raises `EnumLoweringError` | **pure**, `(&EsmFile) -> Result<EsmFile, EnumLoweringError>`; `lower_enums_mut` is the in-place twin, `lower_enums_raw` the raw-`Value` seam | **pure**, returns `(*ESMFile, error)` carrying `*EnumLoweringError`; `LowerEnumsMut` is the in-place twin |
| `resolve_subsystem_refs` | `resolve_subsystem_refs!(file, base_path)` returns the resolved `EsmFile` — `file` itself, or a rebuilt one carrying the mounted documents' `data_sources` when `file` declared none (`EsmFile` is immutable), so use the return value; resolves local and remote `http(s)://` refs; raises `SubsystemRefError` | **`async`**, returns `Promise<void>`; resolves remote `http(s)://` refs | mutates, returns `None` | `(&mut EsmFile, &Path) -> Result<(), DiagnosticError>`; `resolve_subsystem_refs_raw` is the raw-`Value` seam | returns `error` |
| `resolve_template_machinery` | `(raw, base_path; metaparameters, load_ref)` | `(rawData, basePath, {metaparameters, readFile, validateSchema})` | `(raw, base_path, metaparameters)` — no loader seam | `(&Value, &Path, &BTreeMap)` — no loader seam | **not exported** |
| `expand_coupling_imports` | returns the coupling list | returns `CouplingEntry[] \| undefined` | returns the list | returns `Result<Option<Vec<_>>, _>` | **not exported** |

> **⚠ Two cross-cutting divergences here.** (a) **`resolve_template_machinery`
> takes the raw, undecoded document in all four bindings that export it**, not
> a typed `EsmFile` (§8 item 14). (b) **TypeScript's `resolve_subsystem_refs`
> is the only `async` one.** Julia and TypeScript resolve remote `http(s)://`
> refs; Julia sends a fetched leaf through the same mount pipeline as a local one.

### 5.8 Simulation (Julia, Python, Rust)

**Canonical.** One noun and one verb. `esm-libraries-spec.md` §2.5 is normative;
this is the surface it implies.

```
esm_problem(input, tspan, *, p, u0, providers, model_name,
            metaparameters, base_path, sample_time, compiler,
            passes) -> Problem
optimization_passes() -> the binding's passes, in order
solve(prob, *, alg, abstol, reltol, saveat, callback, maxiters) -> Solution
remake(prob, *, p, u0, tspan) -> Problem
init(prob, *, alg, ...) -> Integrator
step!(integrator) / solve!(integrator)
callbacks(prob) -> CallbackSet
observed_field(prob, name) -> Array
compiler(prob) -> <vocabulary value>
compiler_report(prob) -> per-rule tier record
EnsembleProblem(prob, rewrite) -> EnsembleProblem
rhs_program(prob) -> program                     # see below
select(prog, writes, terms) -> program
halo(op, dec) -> (variable, index set) => (lo, hi)
restrict(op, dec, owned, storage) -> tile        # Rust: RhsProgram::tile
lanes(op, kind, ...) -> lane program
esm_problem(..., strip) / stripped(prob)         # see below
compile_kernels(prob, specs) -> kernel set
```

A `Solution` carries `retcode` (SciML `ReturnCode`) and is read **by flattened
variable name**, not by state-vector position (`esm-libraries-spec.md`
§2.5.7). The key is the binding's own name type: Julia indexes by `Symbol`
through `SymbolicIndexingInterface` (`sol[Symbol("Decay.N")]`; a `String` key
is not accepted), Python by `str` (`sol["Decay.N"]`), Rust through
`Solution::get(&str)`. Errors are `SimulateError`.

**Per-binding type spelling.** The canonical name is `esm_problem`; §2.1's
consistency rule fixes the transliteration. Julia's only other `Esm`-prefixed
export is `EsmFile`, so Julia spells the type **`EsmProblem`**, not
`ESMProblem` — the latter would make Julia inconsistent with itself, which
§2.1 forbids. Go would spell it `ESMProblem` if it had one; it does not, and
will not.

**`simulate` is deleted in all three bindings**, not deprecated — it conflated
build with run, which is why two of the three had already grown a second
`prepare`-shaped entry point beside it. `prepare` / `PreparedModel` / `Prepared`
are replaced by Problem construction, which absorbs the same pipeline (rewrite →
value invention → gated fetch → compile). `build_evaluator` is **removed**
(§8 item 23): the build is private behind `esm_problem`. What used to come off it comes off the Problem —
`prob.f!` / `prob.u0` / `prob.p` / `prob.var_map`, `forcing_buffers(prob)`,
`forcing_buffer_index(prob)`, `compiler_report(prob)` — and the compiled
right-hand side it reached through `form = :oop` is `compiler = :xla`.

#### The §2.2.7 clock: `resolve_time_span`, `time_origin`, `timestamp_to_seconds`

A `solver.time_span` bound is either a number of seconds or an RFC 3339 UTC
timestamp (`YYYY-MM-DDThh:mm:ss[.f]Z`). A timestamp counts from the document's
**time origin** — `domain.temporal.reference_time`, else
`domain.temporal.start`, else the POSIX epoch — as

```
seconds = (W − W₀) + (f − f₀)
```

the whole-second difference in integers, then the fractions added in binary64.
No binding reads a host date library: the calendar is the proleptic Gregorian
`days_from_civil`, so the range and the leap-year rules are the same everywhere.

| Canonical | Julia | Python | Rust | TypeScript | Go | Returns |
|---|---|---|---|---|---|---|
| `resolve_time_span` | `resolve_time_span` | `resolve_time_span` | `resolve_time_span` | `resolveTimeSpan` | `ResolveTimeSpan` | the interval to simulate: the call-site `tspan`, else the document's converted `time_span`, else none |
| `time_origin` | `time_origin` | `time_origin` | `time_origin` | – | – | the origin itself, as binary64 seconds from the POSIX epoch (`0.0` when the document declares none) |
| `timestamp_to_seconds` | `timestamp_to_seconds` | `timestamp_to_seconds` | `timestamp_to_seconds` | – | – | one timestamp, in seconds from that origin |

`time_origin` and `timestamp_to_seconds` are the two halves of
`resolve_time_span`'s arithmetic, exposed so a caller can convert a timestamp of
its own — a run config, or an interval it was handed — without reaching into a
binding's internals. `timestamp_to_seconds` accepts exactly the bound form
(`Z`, no offset), so it agrees with `resolve_time_span` bit for bit: the same
operands in the same order.

**The source.** Both read the origin from a document or from its `domain`
alone, so a caller can convert a timestamp before the document loads — to
check a raw document's `solver.time_span` itself, say:

| Binding | Signatures |
|---|---|
| Julia | `time_origin(file::EsmFile)`, `time_origin(domain)` with `domain` a `Domain`, a raw JSON value (an `AbstractDict` with String or Symbol keys, a `JSON3.Object` included, or a string, vector, number or boolean) or `nothing`; `timestamp_to_seconds` takes the same first argument, then `timestamp` |
| Python | `time_origin(source)`, `timestamp_to_seconds(source, timestamp)`, `source` an `EsmFile`, a `Domain`, a raw JSON value (`dict`, `list`, `str`, `int`, `float`, `bool`) or `None`; another type is a `TypeError`, raised before `timestamp` is looked at |
| Rust | `time_origin<S: TimeOriginSource + ?Sized>(source: &S) -> Result<f64, _>`, `timestamp_to_seconds(source: &S, timestamp: &str) -> Result<f64, _>`; the sealed trait `TimeOriginSource` is implemented for `EsmFile`, `Domain`, `serde_json::Value`, `Option<T>`, `&T`, `Box<T>`, `Rc<T>` and `Arc<T>` |

The raw form is the document's `domain` JSON value, `null` (or Julia
`nothing`, Python `None`, Rust `Value::Null`) for a document without one. It is
read as the load-time check reads it (esm-spec §2.2.7): a present origin key
selects its field, `null` included, and a `temporal` that is not an object has
no origin field. A `domain` that is neither an object nor `null` (a string, an
array, a number or a boolean) has no origin to read, and is refused with
`time_origin_invalid` naming `/domain` rather than read as the epoch. Every
form gives the same answer for the same domain.

**Refusals.** Each cause has its own code, so a caller tells them apart without
reading the message:

| Code | Cause |
|---|---|
| `timestamp_malformed` | `timestamp` is not a string, or not of the form `YYYY-MM-DDThh:mm:ss[.f]Z` |
| `timestamp_no_calendar_day` | `timestamp` is of that form, but its day is not in its month (`2019-02-30`, `02-29` outside a leap year) |
| `time_origin_invalid` | the origin field that applies is present but is not an RFC 3339 date-time naming a calendar day, or a raw `domain` is not an object; the message names the pointer (`/domain/temporal/...` or `/domain`) |

`timestamp_to_seconds` checks them in that order, the timestamp before the
origin, in every binding. `time_origin` can only raise `time_origin_invalid`.
`resolve_time_span` is unchanged: it and the load-time check raise
`solver_time_span_invalid` for every cause, naming `/solver/time_span`, since
esm-spec §2.2.5 gives a `time_span` that is no interval one code.

Reconstructing a timestamp's POSIX time from the pair is a separate matter.
`time_origin(f) + timestamp_to_seconds(f, ts)` rounds `W₀ + f₀` and
`(W − W₀) + (f − f₀)` separately before adding them, so it equals `W + f` only
to within binary64 rounding — exactly when the fractions are representable
(origin `.25`, timestamp `.5`), one ulp off otherwise (origin `.2`, timestamp
`.1`). A caller who needs a timestamp's POSIX time converts it against no
domain, whose origin is the epoch itself: `timestamp_to_seconds(nothing, ts)`
in Julia, `timestamp_to_seconds(None, ts)` in Python, and in Rust
`timestamp_to_seconds(&serde_json::Value::Null, ts)` or
`timestamp_to_seconds(&None::<Domain>, ts)` (a bare `&None` leaves the source
type unnamed and does not compile).

Julia, Python and Rust carry all three operations. TypeScript and Go carry
`resolve_time_span` but not the two accessors — neither binding simulates, and
the pair exists for a host driving a run — though their code registries list
the three codes, as every registry lists the whole vocabulary.

#### The initial state: `initial_state`

```
initial_state(prob) -> u0                      # Rust, Python (`jax`)
```

The state a Problem integrates from at `tspan[0]`, one value per state element,
aligned with the Problem's state names (Rust: `prob.state_variable_names()`, the
flattened element names a `Solution`'s state rows carry; Python: the order of a
`Solution`'s rows, which `RhsProgram.from_problem_state` puts into a program's
layout). It is built exactly as
a solve builds it, without integrating: per element, the first of the Problem's
`u0` entry (then a run-time override) for an ODE state, an initialization
equation — an explicit `ic` equation or field initial condition, or the solve
of the initialization system (esm-spec §11.4, §11.4.1, §11.4.3) — the `u0`
entry of an algebraic unknown no initialization equation reaches, and the
declared `default`. A `u0` entry of an algebraic unknown is otherwise a
starting guess for the initialization solve, never a constraint, so a full
`u0` is never refused for naming algebraic unknowns (esm-spec §11.4.3,
"Precedence"). The Problem's
`p` (else the parameter defaults) is bound in every initial condition's
scope (§6.6.5). So it depends on neither `tspan` nor any solver option, and a
field `ic` reads the forcing as construction bound it, without the
discrete-cadence fields a solve refreshes, so it gives the same state before and
after a solve. A Problem with no dynamic backend has no initial state. Nothing to
integrate is `NotDynamic` in Rust and a `SimulationError` in Python. An element
with no initial value is `InvalidInitialCondition` in Rust; in Python the Problem
is refused at construction. Float32 state values are returned rounded to their
declared precision. A Rust
`RhsProgram`'s `default_state()` is the declared defaults alone.

The SciML name `u0` already means the CALLER's override bindings in Python
(`prob.u0`, a dict) and Rust (`EsmProblem::u0()`), so the built state takes a
name of its own. Julia holds it in the `prob.u0` field (a vector indexed through
`prob.var_map`), an extension seam rather than an exported accessor. Python's
`initial_state` needs `compiler="jax"`; under another compiler it raises
`compiler_unavailable`, and the built state is `init(prob).u` before the first
step. The shared cases in `tests/conformance/initial_state/`
(CONFORMANCE_SPEC §5.53) are keyed by element name, so a binding that adds
`initial_state` runs them as they stand.

Rust also exports the extension-tier `initial_state_with_snapshot(prob, snapshot)`
for replay. The snapshot maps flattened state block names to complete blocks
in column-major order. The initializer keeps the supplied blocks and runs the
Problem's initialization plan for omitted blocks. Remaining equations can read
the supplied values. The result uses the same order as `initial_state`.

#### `compiler`: which strategy builds the right-hand side

`compiler` names the strategy a Problem's right-hand side is built with. Each
binding has several — a tree walk, generated code, a tape, an XLA emitter, a
lambdified scalar form — and absent this keyword it chooses among them by
inspecting the document. `compiler` makes the choice the caller's, and makes
what ran readable off the Problem afterwards.

The vocabulary is **closed**, and it has three kinds of member.
**`interpreter`** is deliberately simple, and exists as the **correctness check
for the other compilers** — nothing else. **`native`** is the **universally fast
option with no heavy external dependencies**: in Julia the
`RuntimeGeneratedFunctions` codegen the package already carries, in Rust the
tape, which needs no extra crate, in Python vectorized NumPy, already a base
dependency. That is why it is the default — it is the one value that is both
fast and always available. The rest are **specialty compilers**, each special in
one of two ways: `sympy` and `mtk` work only for some documents, and `xla` and
`jax` need a heavy external dependency to exist at all.

The members transliterate per §2: a Julia `Symbol`, a Python `str`, a variant of
a Rust `Compiler` enum carried on `ProblemOptions`.

| Value | Role | Promise | Julia | Rust | Python |
|---|---|---|---|---|---|
| `native` | Universally fast, no heavy external dependency — hence the default | **The default.** This binding's compiled or vectorized tiers, for **every** document regardless of shape. A rule that would need a per-cell tree walk is a build error naming the rule and the deepest decline reason. No fallback, ever. | `:native` — every kernel lands on the codegen, affine or whole-array tier | `Compiler::Native` — the array runtime's tape for every document | `"native"` — whole-box vectorized NumPy only |
| `interpreter` | Deliberately simple; the correctness check for the other compilers | The **reference**, and only the reference: every fast tier off, complete over the evaluable core, **no performance promise of any kind**. A caller picks it to check another compiler, not to run a model. | `:interpreter` — the tree walk with the per-cell runner for every kernel | `Compiler::Interpreter` — the per-cell oracle and no tape | `"interpreter"` — the NumPy interpreter with the scalar `faq` evaluator for every aggregate |
| `xla` | Specialty: needs a heavy external dependency | StableHLO through XLA. Hard error on anything it cannot lower, which is already its behaviour. | `:xla` — **live.** The direct emitter, off the out-of-place compiled intermediate representation, compiled once per build and wrapped in the Problem's in-place `f!`; needs Reactant loaded, and says so with `compiler_unavailable` when it is not. `EARTHSCI_JULIA_XLA_DEVICE` (`cpu`/`gpu`) picks the client and the report names it | `Compiler::Xla` — the emitter over the tape; needs the `xla` feature **and** a usable `xla_extension` in the process, or `compiler_unavailable` | `compiler_unavailable` |
| `mtk` | Specialty: only some documents — the one that runs events and implicit equations | A ModelingToolkit `System`, structurally compiled and run through its own `ODEProblem`. The one compiler that runs **events and implicit equations** — the constructs §5.39 of `CONFORMANCE_SPEC.md` has the others refuse. "Only some documents" is the rest of the promise: a document fed by LOADED DATA (a provider, an array handed in at the call, the projection-pushdown rewrite), one with a CONTINUOUS spatial dimension, one carrying a geometry operator, and a time derivative of an expression are each refused BY NAME. | `:mtk` — `System` → `mtkcompile` → `ODEProblem`; needs ModelingToolkit loaded | `compiler_unavailable` | `compiler_unavailable` |
| `sympy` | Specialty: only some documents — scalar ones | A lambdified SymPy **scalar** right-hand side. Refuses array documents and constraints it cannot solve. | `compiler_unavailable` | `compiler_unavailable` | `"sympy"` |
| `jax` | Specialty: needs a heavy external dependency; Python only | A right-hand side compiled through JAX. A rule it cannot lower is `compiler_refused_rule` at construction, never a fallback. | `compiler_unavailable` | `compiler_unavailable` | `"jax"` — the Problem's right-hand side is a JAX-compiled function, and `solve` integrates it on the host with SciPy, as for the other Python compilers, unless a `backend` is named. Needs Python 3.12 or newer, JAX, and JAX's 64-bit mode (its `binary64` arithmetic depends on it), or `compiler_unavailable`; the binding never turns that mode on itself |

**The default is `native`, and it is strict.** An unspecified `compiler` means
`native`, and under `native` a rule the compiled tiers cannot express is a
BUILD error, not a quiet demotion to a slower path. This is the rule
`CONFORMANCE_SPEC.md` §5.38.3 already applies to the compiled backends,
generalized: a compiler either runs the whole document or names what it
refused. `native` covers every document in the evaluable core, so its
refusals are reserved for the constructs outside its scope, each refused by
name: events, implicit equations and SDE noise (`unsupported_construct`, which
`mtk` runs for the first two), and a spatial operator with no discretization
rule (`unlowered_operator`, refused under every compiler). In Julia and Rust,
the bindings the native plan covers, every compiler-driven conformance tier
requires `native` for every fixture; a `native` refusal of anything else is a
defect, and no tier ledger excuses it. Python is exempt: its `native` gaps are
recorded as named exclusions in the tiers that meet them.

**`jax` is held to the same coverage.** Although it is a specialty compiler, its
specialty is a dependency and not a kind of document, so it is meant to run
whatever `native` covers and to refuse only what is outside that scope. The
compiler-driven tiers require it for every fixture. Single assertions it cannot
meet are listed with their reasons (`CONFORMANCE_SPEC.md` §5.45.3), and an
entry that is no longer needed fails the check.

**A binding that does not implement a value refuses it.** Never by selecting
another one: the point of naming a compiler is that the caller knows which ran.
The three failures are the registry codes of esm-spec §9.6.6 —
`compiler_unknown` (outside the vocabulary), `compiler_unavailable` (in it, but
this binding, build or process cannot provide it; the message names what to
load or build) and `compiler_refused_rule` (the chosen compiler cannot run this
document; the message names the compiler, the rule — an equation or an
observed, component-qualified — and the reason).

**What the emitted program covers, under `xla`.** A binding whose `xla` emits
only the right-hand side must not serve the Problem's other evaluations — the
build-time materialization of constants and static observeds, the per-segment
seed, and the observeds reported at output times — from an evaluator that
declines on its own terms, and says which passes the emitted program covers.
Serving them from whatever the emitter itself consumed satisfies that, since
it has already been gated. This is the condition under which the refusal above
means anything: a second evaluator beside the emitted program would put rules
back on a per-cell walk with nothing in the report to show for it. In Rust
what the emitter consumed is the tape — `Compiler::Xla` runs the right-hand
side and the finite-difference Jacobian differenced out of it on the compiled
executable, and every other pass on that tape — and a rule that did not lower
to the tape is refused before the emitter is reached, so the refusal names the
rule and its cadence tier rather than an instruction.

**How closely `jax` agrees.** Its results are compared by tolerance and never
bit for bit: at the class a comparison states, and at the `algebraic` class
(relative `1e-13`) where the comparison asks for less (`CONFORMANCE_SPEC.md`
§5.38.2). Its elementary functions have looser bounds than the other compilers'
(esm-spec §4.2 "Accuracy"). One compiled program gives the same bits each time
it runs on the same device with the same number of threads.

**Every Problem reports what ran.** `compiler` gives the vocabulary value the
build actually used, and `compiler_report` gives, per rule, the tier it landed
on — which is informative even under `native`, where the interesting question
is affine versus codegen versus whole-array, or taped versus fused. Both names
and both meanings are stable surface. The report's exact **shape** is
per-binding for now and is not pinned here.

**Why a tier passed, in Julia.** Each row of Julia's report also lists the
tiers that looked at the rule and passed it, deepest last, as
`(tier, reason, detail)`: `reason` is a `Symbol` from a CLOSED vocabulary and
`detail` is free text naming the construct (the operator, the variable, the
error the body raised). A strict `compiler_refused_rule` message prints every
one, with its detail. The vocabulary, whose meanings the `CompilerRuleRecord`
docstring repeats:

| Reason | Meaning |
|---|---|
| `lhs_not_indexed_derivative` | the left-hand side is not `D(index(var, i…))` |
| `lhs_subscript_count` | the left-hand side's subscripts do not match the output indices |
| `no_output_index` | the equation has no output index |
| `no_contracted_index` | the equation has no contracted index |
| `contracted_index` | the equation contracts an index |
| `range_not_unit_run` | an output range is empty or not a unit-step run |
| `below_floor` | the contraction is shorter than the tier's length floor |
| `tier_off` | the tier is off under this compiler |
| `gated_reduction` | a contraction with a join gate, whose terms vary per output cell |
| `filtered_reduction` | a contraction with a filter the tier cannot guard |
| `ragged_contraction` | a contracted range that is not a constant dense range |
| `contracted_axis_cut` | a contracted axis the box cut splits, so one fold cannot walk it in one piece |
| `symbolic_body_did_not_lower` | the body does not resolve or compile with its indices kept symbolic |
| `unsupported_op` | an operator the tier has no form for |
| `unknown_kind` | a compiled node kind the tier has no form for |
| `call_array_args` | a template call that passes arrays, in a context that has no array arguments (setup geometry) |
| `call_array_forward` | a template call, inside another call's body, passing on an array that is not that body's own array argument |
| `unknown_array` | a gather of a name that is not a known array |
| `malformed_index` | an `index` node with no operand |
| `subscript_rank_mismatch` | a gather whose subscript count is not the array's rank |
| `subscript_not_static` | a subscript that is not an integer function of the loop indices and build-time tables |
| `positional_gather` | an elementwise combination with an anonymous array operand, which broadcasts positionally (esm-spec §4.3.4) |
| `gathered_reduction_shape` | a gathered reduction whose output indices do not match its subscripts |
| `region_value_shape` | a `makearray` region value whose rank does not match the region |
| `region_multi_index` | a `makearray` region selected by a subscript of several loop indices |
| `guarded_out_of_range` | a constant subscript out of range under a run-time guard |
| `output_layout_not_affine` | the output cells' slots are not an affine function of the loop indices |
| `subtree_table_declined` | a build-time-evaluable subtree that the compile-once evaluator declined |
| `scatter_too_many_pinned_cells` | the equality filter pins more output cells than the scatter takes |
| `scatter_ragged_or_empty` | a scatter whose contracted range is ragged or empty |
| `scatter_ragged_reads_output` | a ragged scatter whose body reads its own output |
| `budget` | the generated code would exceed its node budget |
| `unsupported_desc` | an access descriptor the code generator has no form for |
| `unsupported_bound` | a loop bound the code generator cannot write |
| `foreign_scratch` | a read of a scratch buffer the generated function does not own |
| `loopvar_out_of_scope` | a loop variable read outside the loop that binds it |
| `loop_reentered` | a loop entered again inside its own body |
| `lane_spec_on_scalar_spine` | a lane descriptor on a scalar spine |
| `cached_scalar_slot` | a cached scalar slot the generated function cannot read |

The vocabulary is Julia's and is not a cross-binding contract: Python's and
Rust's refusals carry their tiers' decline reasons as free text, and their
reports do not list declines this way. A compiler that builds a FOREIGN
program reports that program's decisions in the same record: `mtk` names, per
rule, whether the compiled system integrates it, carries it in a residual, or
ELIMINATED it into an observed equation — the third being a decision no other
compiler makes and none of them can report.

**A compiler that builds a foreign program may index its solution in that
program's own naming.** §2.5.7 of `esm-libraries-spec.md` makes name-keyed
result access the documented path, and it stays the documented path; but a
solution produced by a foreign solver carries that solver's symbols, and a
binding is not required to translate them. The portable surface on such a
Problem is the name → state-slot map the Problem already exposes (Julia's
`var_map`) together with `observed_field`, which answer the DOCUMENT's
flattened names under every compiler.

**Callback composition:** a `callback` argument to `solve` REPLACES the
Problem's set entirely. To extend rather than replace, read the set back with
`callbacks(prob)` and compose explicitly. See §2.5.4 of the libraries spec for
why replacement is the safe default.

**What this replaced, per binding:**

| Knob | Julia (was) | Python (was) | Rust (was) |
|---|---|---|---|
| relative tolerance | `reltol` (`1e-4`) | `rtol` (`1e-10`) | `reltol` (`1e-6`) |
| absolute tolerance | `abstol` (`1e-6`) | `atol` (`1e-14`) | `abstol` (`1e-8`) |
| solver | `alg` | `method: str = "LSODA"` | `solver: SolverChoice` |
| output times | `saveat` | absent | `output_times: Option<Vec<f64>>` |
| options passing | keywords | positional-or-keyword | `&SimulateOptions` struct |
| run outcome | `success` + `retcode` + `message` | `success` + `message` + counters | step/eval counters |
| re-parameterize | `remake_parameters` (params only) | rebuild | rebuild |

**Correction of record.** An earlier revision of this table gave Julia's
defaults as `1e-10`/`1e-14` and concluded that Julia and Python already agreed,
with Rust the lone outlier. That was a misreading, caught by the Julia arm during
implementation: `1e-10` is `DEFAULT_TEST_RELTOL` in the inline-test runner
(`src/run_tests.jl`), whose partner is `1e-12`, not `1e-14`. Julia's actual
`simulate` defaults are `DEFAULT_SIM_RELTOL = 1e-4` / `DEFAULT_SIM_ABSTOL =
1e-6` (`src/simulate.jl`).

So the real situation is worse than recorded: **all three bindings default to
different tolerances**, spanning six orders of magnitude —

| | reltol | abstol |
|---|---|---|
| Julia | `1e-4` | `1e-6` |
| Rust | `1e-6` | `1e-8` |
| Python | `1e-10` | `1e-14` |

— and no two of them solve the same document comparably by default. Python's
docstring says its defaults were chosen to match Julia's; they match the *test*
constants, not the simulate ones.

**Ruled: the canonical defaults are Julia's.**

| Canonical | Value |
|---|---|
| `reltol` | `1e-4` |
| `abstol` | `1e-6` |

Python loosens by six orders and Rust by two; Julia is unchanged. The direction
is deliberate. A library default is what a document gets when its author has
expressed no opinion about accuracy, and the cheapest of the three is the right
thing to hand someone who has not asked — a default should be a sane starting
point, not a silent decision to spend six orders of magnitude of extra work on
their behalf. An author who needs tighter integration says so, and now says so
under the same name in every binding, which is the part that was actually
broken.

**A test that asserts trajectory accuracy MUST pass an explicit tolerance**
rather than lean on the default. Some did, and they are why this change is
visible: a test calibrated against an implicit `1e-10` is really asserting
something about the library's default, not about the model. Widening such a
test's own comparison threshold to keep it green is the wrong repair; give it
the tolerance it actually needs.

`observed_field` also had three different arities — Julia
`(prep, insp::BuildInspection, name)`, requiring the caller to have threaded the
same `BuildInspection` through `prepare`; Python `(prep, name)`; Rust a method on
`Prepared` taking only `name`. It is `(prob, name)` in all three, with build
observability moved to a construction-time seam.

#### `passes`: switching optimization passes

`esm-libraries-spec.md` §2.5.14 is normative. `esm_problem` takes `passes`, a
map from pass name to on or off; a pass not named runs at its default, an
unknown name is refused (Julia: `SimulateError` with code `invalid_argument`;
Python: `ValueError`; Rust: `UnknownPass` / `PassSwitchError` when the
switches are made, so an unknown name never reaches `ProblemOptions`), and
`pushdown_rewrite = true` together with `projection_pushdown` named off is
refused as a contradiction (the two are one switch). The switches apply to the build and to every program built from
the Problem, however long after it: `rhs_program` and every program cut from
that (`select`, `restrict`/`tile`, `lanes`, `cell_program`, Rust's
`compile_kernels` and `rhs_program_compiled`), and every later evaluation of
the Problem (an `observed_field` read, an initial state seeded again at a new
start). Each binding that accepts switches also checks them without building:
Julia `pass_switches(passes)` and Python `pass_switches(passes)` return the
validated `name => on` map, or raise the refusal `esm_problem` raises for the
same switches; Rust's `PassSwitches::parse` and `PassSwitches::with` are that
check.

| | Julia | Python | Rust |
|---|---|---|---|
| argument | `passes = Dict("count_fold" => false)` (also a named tuple, a vector of pairs, or the text `"count_fold=off"`) | `passes={"projection_pushdown": True}` (also the text form) | `ProblemOptions.passes: PassSwitches` (`PassSwitches::new().with("fuse", false)?`, or `PassSwitches::parse("fuse=off")`); the `esm` command line takes `--passes fuse=off` |
| registry | `optimization_passes()` → `PassInfo`s | `optimization_passes()` → `PassInfo`s | `optimization_passes()` → `&[PassInfo]` |
| check | `pass_switches(passes)` → `Dict{String, Bool}` | `pass_switches(passes)` → `dict[str, bool]` | `PassSwitches::parse(text)`, `PassSwitches::with(name, on)` → `Result` |
| report | `compiler_report(prob).passes` → `PassRecord`s | `prob.compiler_report.passes` → `PassRecord`s | `prob.compiler_report().passes()` → `&[PassRecord]` |
| report of a program built from the Problem | `pass_records(x)` → `PassRecord`s, `x` an `RhsProgram`, `TileProgram`, `LaneProgram` or `CellProgram` (or the Problem) | none of its own; the Problem's report holds for every program built from it | `passes()` → `&[PassRecord]` on `RhsProgram`, `TileProgram`, `LaneProgram`, `CellProgram` and `Kernel`; shown by their `Debug` |
| backend passes | native compiler (`:native`; the out-of-place form `:xla` lowers for the passes listed for it) | none | tape executor (`tape`) and XLA emitter (`xla`) |

A `PassInfo` carries `name`, `level` (`document` or `backend`), `backends` (the
backends a backend pass exists for), `default_on`, `may_change` (`nothing`,
`last_bits` for document passes, or `nan_payload` for backend passes) and
`summary`. A pass declaring `nan_payload` may change a NaN result's sign and
payload. NaNs stay NaN and every finite and infinite result keeps its bits.
A `PassRecord` carries `name`, `level`, `backend`
(the backend it ran for; none for a document pass), `ran` and `fired`.

A program built from a Problem carries its own records, in the same form and
order as the Problem's report: the Problem's document-pass records, then one
record per backend pass of the backend that built THAT program, saying whether
the pass ran for its build and how often it fired there. The backend is the one
that built the program the caller runs: a Rust program built with `xla`
(`rhs_program_compiled(prob, Compiler::Xla)` from a `native` Problem) reports
the XLA lowering's passes (`backend = "xla"`), never the tape's, and so does
the report of a Problem built with `xla`. A program whose build runs more than one tape (a
Rust lane or cell program runs a lane tape and a gather tape; a Julia program
whose build runs nested builds) reports a pass as ran when it ran in any of
them, its firings summed. A Julia lane program over no index set evaluates the
operator's own program, and reports that program's records. Once Rust's
`RhsProgram::new_workspace()` chooses automatic column tiling,
`RhsProgram::passes()` reports the combined lane and gather tape records.
`RhsProgram::whole_domain_passes()` reports the fallback tape's records.
Under the interpreter a program has no backend records. Each binding's
backend passes, and what `fired` counts for each, are listed with
its `optimization_passes` docstring. Rust takes switches on `wasm32` too; the
document pass `projection_pushdown` is not built there, so switching it on
is refused at construction. Tier record: `optimization_passes`, `PassInfo` and
`PassRecord` are exported by Julia, Python and Rust (three of the five);
`pass_switches` by Julia and Python (Rust's check is the `PassSwitches` type);
`pass_records` by Julia alone (Rust's is the `passes` method of each program
type).

The document pass `power_lowering` (esm-libraries-spec §2.5.14, "Power
lowering") has two functions of its own, in the same three bindings:
`lower_powers(doc) -> (rewritten, fired)` is the rewrite over a document's
JSON (a new document and the number of powers rewritten; the conformance
corpus `tests/conformance/power_lowering/` pins it), and
`lowers_exponent(c) -> bool` says whether the pass rewrites a power whose
exponent is the literal `c`.

The document pass `simplification` (esm-libraries-spec §2.5.14,
"Simplification") likewise has `simplify_expressions(doc) -> (rewritten,
fired)` in the same three bindings. It applies the pass to resolved document
JSON and returns the result and rule count. Documents with unresolved component
mounts, match rules, nonempty operator imports, or pending calls by name to
declared operators return unchanged with a count of zero to preserve load-time
matching and substitution. The conformance corpus lives in
`tests/conformance/simplification/`.

#### `observed_field` on a document with no state variables

A document that declares no differential equations — `system_kind: nonlinear`,
every result an observed — has nothing to integrate. `solve` on it is a
run with no content, and each binding says so its own way (Rust
`SimulateError::NotDynamic`; Python's array pathway `ReturnCode.Failure`; the
scalar pathway samples the observed bodies over `tspan`; Julia hands back a
`Success` whose state rows are empty). **`observed_field` is the way such a
document's results are read**, and it is stable API, so it MUST answer on a
plain `esm_problem(input, tspan)` with no further options — no build flag, no
particular input spelling, no `inspect` sink. A binding whose stable function
needs an undocumented precondition to say anything has not implemented it.

**On the wasm surface** the same path is the `observed_fields` export
(`src/wasm.rs`), which returns every field at once — `{ names, fields: { [name]:
{ shape, values } } }` — rather than one per call. A `wasm_bindgen` boundary
cannot hand JS a live `EsmProblem` handle (this is the same constraint that
makes `solve` build-and-run in one call), so a per-name `observed_field` would
rebuild the problem on every lookup. The names it reports are
`observed_field_names`, and each is resolved through `observed_field`, so the
resolution rule below is the one a JS host gets.

#### `observed_field` on a data-fed parameter (Rust)

A DATA-FED parameter (`esm-spec.md` §5.4, `update: {kind: "data"}`) that the
build pipeline ingested is as observable as an observed: `observed_field`
returns the values its provider supplied, and an observed of the same spelling
wins. Ingested tables can be hundreds of MB, so the Problem keeps one only when
the caller names it in `ProblemOptions::retain_data_fields` (the right-hand
side's own copy is moved into the forcing buffer, not kept for read-back); for
an ingested parameter that was not named, `observed_field` fails with an error
that names the option. Such a parameter is not listed by `observed_field_names`.
Julia and Python do not answer for one yet.

#### Evaluating only what is asked for (Rust)

`ProblemOptions::observed_cone` names the observeds a caller will read, spelled
as `observed_field` would be called. On a model with nothing to integrate, the
build then evaluates only their DEPENDENCY CONE: each named observed and,
transitively, every observed its definition names (any string in the
definition that is an observed's name, so the cone errs wide, never narrow).
That holds on both routes a state-free document takes — the build pipeline's
observed-graph pass, and the state-free evaluation of a document the pipeline
does not run for, whose flattened system is compiled with only the cone's
observed equations after the whole document has passed the build's gates.

Every field in the cone is bit-identical to the unpruned build's, since it is
evaluated from the same inputs by the same route. An observed outside it is not
evaluated, so it can neither cost time nor fail the build, and `observed_field`
does not answer for it. What sizes the build is not pruned: build-time
coordinates, value invention (every derived index set and its extent),
member-factor feedback, data ingestion and the gated fetch run whole. An
observed an index set names (a ragged set's `offsets`, which a range over the
set reads without naming) is always in the cone, and on the state-free
evaluation so is one an event or a field initial condition names. A model WITH
state is never pruned: its build-time fields feed a right-hand side. `None`
(the default) evaluates every observed.

A strict compiler (`native`) refuses only a rule in the cone. A document it
refuses whole can therefore build when the request leaves the refused rule
out; the free-name gate (a name declared nowhere) still sees every equation.

`esm simulate --observed NAME …` sets it, and before anything is ingested or
evaluated refuses a NAME that CONFORMANCE_SPEC §5.17.4 finds missing among the
declared variables' qualified names: one that is no variable's name and shares
no variable's last dotted segment. An ambiguous NAME is left to the writer,
which refuses it with `ambiguous_output_name`.

#### Reading an observed of a document that DOES integrate

`observed_field` reports what the BUILD materialized, which is a constant. An
observed of a dynamic model is not one — it varies along the trajectory — and a
`Solution` carries **state rows only**, in every binding. So there was no way to
read one back at all: a model author asserting on `NOx` where the states are
`NO` and `NO2` got "not found" on a model that was fine.

The missing argument is the solution. An observed is a pure function of
`(state, params, t)`: the problem holds the function — the topo-sorted observed
graph and the parameter bindings — and the solution holds the arguments, which
is exactly why neither alone can answer.

```
observed_trajectory(prob, sol, name)    -> Array               # Rust, STRICT
observed_trajectories(prob, sol, names) -> (name, Array)[]     # one pass, TOLERANT
```

The plural is tolerant where the singular is strict: a name that is not an
observed variable — most often a STATE, which the caller already has in the
solution — is OMITTED from the result rather than failing the call, and the
result is keyed by the spelling that was asked for so the caller can tell which
came back. That split is what lets a host hand over a list of variable names
without first knowing which kind each one is.

**Not a second arity of `observed_field`, and the reason is the return RANK.** A
field is the shape the document declares; a trajectory is that shape with a time
axis added. Two ranks under one name is a contract a caller cannot read off the
call site. A binding that can overload MAY still spell it as an extra arity of
`observed_field` — Julia and Python are free to — and this is the
transliteration §2.1 fixes for the one that cannot.

**Julia reads one point of a trajectory instead**, as keywords on the same
function: `observed_field(prob, name; u, t)` is the observed at state `u` (laid
out like `prob.u0`, e.g. `sol.u[k]`) and time `t`. The result is the field's own
rank, so it is not the second-rank contract ruled out above; a trajectory is a
loop over the saved points. Without `u` it is the build-time field, and an
observed that reads the state is refused there, as in the other bindings.

Name resolution is the rule below, unchanged. Scalar backend only: the
array/spatial runtime materializes observeds per cell inside itself rather than
through this graph, and a static document has no trajectory and wants
`observed_field`. **Rust only today**, hence `extension` tier rather than
`stable`; it becomes stable when Julia and Python implement it.

> Julia's `SymbolicIndexingInterface` already returns observeds from `sol[…]`,
> so §2.5.7's claim that "a solution is indexed by variable name" has been true
> in one binding and not the others. This is the gap, named.

**On the wasm surface** this is `Solution.observed(name)` / `observedMany(names)`
on the handle returned by `Problem.solve` — see the `Problem` / `Solution`
classes in `src/wasm.rs`. The handle holds the problem it came from, so a host
cannot read a solution against the wrong bindings.

**Name resolution.** Build-time field names are **flattened and
component-qualified** (`Sites.North.u`). A binding MUST resolve `name` by this
precedence, stopping at the first rule that applies:

1. **Exact hit** — `name` is a field name.
2. **Bare name** — `name` carries no `.`, and the problem has exactly **one
   component**; it then resolves to the unique field with that tail.

A *component* is everything before a flattened name's final segment, and `""`
for an unqualified one; the problem's component count is the number of distinct
ones across its fields. A bare name against a **multi-component** problem MUST
be refused, naming every qualified candidate so the author can spell it, rather
than bound to one of them.

**The gate is the component count, not ambiguity**, and the difference is the
point. Under an ambiguity gate a bare `ur` that happens to be unique today
resolves, and mounting a second component tomorrow — one that need not even
declare a `ur` — changes what an existing script means, silently and at a
distance. The stricter rule makes the qualified spelling the only one that
survives composition, which is the spelling composition produces anyway.

> This deliberately diverges from esm-spec §6.6.2's override-key rule, which is
> ambiguity-gated (its rule 3 binds a bare key that is the trailing segment of
> exactly one flattened name). That rule governs keys an author writes **inside
> a document**, where the local spelling is the mandated one and the document's
> own composition is fixed; this one governs names a caller passes **from
> outside**, across recompositions the caller does not control. Both refuse to
> bind an ambiguous bare name to an arbitrary candidate, which is the property
> §6.6.2 calls out as non-conforming.

#### The public right-hand side: programs, workspaces and forcing sets

**Status.** Julia and Rust, under `compiler = native`, and Python, under
`compiler = jax` (issue #541, RFC U4). Under any other compiler Python's entry
points raise `compiler_unavailable`, naming the call. TypeScript and Go have no
simulator and export none of it. No schema or format change. `CONFORMANCE_SPEC.md` §5.51 is the gate;
its fixtures are `tests/conformance/public_rhs_program/`.

A Problem's right-hand side is a **program**: built once, immutable, and shared
by every thread that evaluates it. Everything an evaluation mutates lives in a
**workspace** the caller owns, one per concurrent caller. Forcing is not state
of the program: it is an argument, an immutable **forcing set** stamped with an
epoch no other set carries. A Python program has no workspace, since a compiled
JAX function mutates nothing; its counterpart is the **fragment** ("Fragments of
the `jax` compiler" below). The tile and lane programs of "Range-restricted
right-hand sides" below are programs in the same sense and follow every rule
here except where that section says otherwise.

##### The surface

| Canonical | Julia | Rust | Python |
|---|---|---|---|
| `rhs_program(prob)` | `rhs_program(prob)` | `rhs_program(&prob) -> Result<RhsProgram, SimulateError>` | `rhs_program(prob) -> RhsProgram` |
| program under another compiler | — | `rhs_program_compiled(&prob, Compiler) -> Result<RhsProgram, SimulateError>` (Rust only; see "Compilers") | — |
| workspace | `rhs_workspace(x)` | `new_workspace(&self) -> RhsWorkspace` on `RhsProgram`, `TileProgram`, `LaneProgram` | — |
| threaded workspace | `rhs_workspace(x, threads::Integer)` on `RhsProgram` and `TileProgram` (see "No internal threads" below) | `new_workspace_threaded(&self, threads: NonZeroUsize) -> RhsWorkspace` on `RhsProgram` and `TileProgram` (see "No internal threads" below) | — |
| states | `n_states(prog)`, `state_layout(prog) -> Vector{StateBlock}` | `RhsProgram::n_states(&self) -> usize`, `RhsProgram::state_layout(&self) -> &[StateBlock]` | `prog.n_states`, `prog.state_layout`, `prog.from_problem_state(y)` |
| parameters | `parameters(prog) -> Vector{ParamSlot}`, `parameter_vector(prog, overrides = Dict{String,Float64}()) -> Vector{Float64}` | `RhsProgram::parameters(&self) -> &[ParamSlot]`, `RhsProgram::parameter_vector(&self, &HashMap<String, f64>) -> Result<Vec<f64>, SimulateError>` | `prog.parameters`, `parameter_vector(prog, overrides=None) -> ndarray` |
| forcing slots | `forcing_slots(x) -> Vector{ForcingSlot}` | `forcing_slots(&self) -> &[ForcingSlot]` on each program type | `prog.forcing_slots` |
| forcing set | `forcing_set(x, bufs) -> ForcingSet` | `ForcingSet::new(&RhsProgram, Vec<Arc<[f64]>>) -> Result<ForcingSet, RhsError>` | `forcing_set(prog, bufs) -> ForcingSet` |
| default forcing | `default_forcing_set(x) -> ForcingSet` | `RhsProgram::default_forcing(&self) -> ForcingSet` | `default_forcing_set(prog) -> ForcingSet` |
| from a provider sample | `forcing_from_sample(sample, slot::ForcingSlot) -> Vector{Float64}`, `forcing_from_sample(sample, name; shape = nothing) -> Array{Float64}` | `forcing_from_sample(&ArrayD<f64>, &ForcingSlot) -> Result<Arc<[f64]>, ProviderError>` | `forcing_from_sample(sample, slot) -> ndarray` |
| refresh | `replace_forcing(fs, slot, buf) -> ForcingSet` | `ForcingSet::replace(&self, slot: usize, Arc<[f64]>) -> Result<ForcingSet, RhsError>` | `replace_forcing(fs, slot, buf) -> ForcingSet` |
| epoch | `forcing_epoch(fs) -> UInt64` | `ForcingSet::epoch(&self) -> u64` | `forcing_epoch(fs) -> int` |
| evaluate | `rhs!(du, x, ws, u, aux, p, t, fs) -> du` | `eval_into(&self, u, aux, p, t, forcing: &ForcingSet, du, ws) -> Result<(), RhsError>` on `RhsProgram` and `TileProgram` | `prog(u, aux, p, t, fs) -> du`; a `TileProgram` also takes `origin=None` |
| evaluate lanes | `rhs!(du, lanes, ws, u, aux, p, t, fs, cells, n)` | `LaneProgram::eval_into(&self, u, aux, p, t, forcing: &ForcingSet, cells, n, du, ws) -> Result<(), RhsError>` | `lanes(u, aux, p, t, fs, cells, active=None) -> du` |
| pre-gathered lanes | `gather_lane_inputs!(li, lanes, p, t, fs, cells, n)`, then `rhs!(du, lanes, ws, u, aux, p, t, li, cells, n)` | `LaneProgram::gather_lane_inputs(&self, &mut LaneInputs, p, t, forcing: &ForcingSet, cells, n) -> Result<(), RhsError>`, then `eval_gathered_into(&self, u, aux, &LaneInputs, p, t, cells, n, du, ws) -> Result<(), RhsError>` | — |
| array parameters | `esm_problem(…; runtime_array_parameters = false)`: `true`, `false`, or a collection of names | `ProblemOptions::runtime_array_parameters: RuntimeArrayParameters` (`None`, the default; `All`; `Named(BTreeSet<String>)`; `From<bool>`) | `esm_problem(…, runtime_array_parameters=False)`: `True`, `False`, or a collection of names |
| as a function of arrays | — | `RhsProgram::xla_fragment` (Rust only; see "XLA emission fragments") | `prog.fragment`, `prog.fragment_with(fold=…)` on every program and kernel |

The entry point is the free function `rhs_program(prob)`: the Problem stays
between the document and the program, so construction (§2.5.2 of
`esm-libraries-spec.md`) is the one place a document is rewritten, fetched and
compiled. There is no `RhsProgram::from_problem`.

**Rust types.**

```rust
pub struct RhsProgram   { /* Arc<…> */ }   // Send + Sync + Clone
pub struct TileProgram  { /* Arc<…> */ }   // Send + Sync + Clone
pub struct LaneProgram  { /* Arc<…> */ }   // Send + Sync + Clone
pub struct RhsWorkspace { /* … */ }        // Send, !Sync
pub struct ForcingSet   { /* epoch: u64, bufs: Arc<[Arc<[f64]>]> */ }   // Send + Sync + Clone

pub struct ParamSlot   { pub name: String, pub default: Option<f64> }
pub struct ForcingSlot { pub name: String, pub shape: Vec<usize>, pub kind: SlotKind }
pub enum   SlotKind    { Forcing, ArrayParameter }
pub struct StateBlock  { pub name: String, pub flat_offset: usize, pub shape: Vec<usize> }

#[non_exhaustive]
pub enum RhsError {
    Fault { code: &'static str, message: String },
    Shape { what: &'static str, expected: usize, got: usize },
    ForeignProgram { what: &'static str },
    ForcingSignature { detail: String },
    SlotIndex { slot: usize, slots: usize },
    NotGathered,
    StatePrecision { variable: String, declared: Precision },
    MixedTimes { detail: String },
    Runtime { compiler: &'static str, detail: String },
}
```

All of them are re-exported at the crate root. `RhsError` implements
`std::error::Error` and `Display`. `Shape` is a length mismatch only
(`expected` and `got` are lengths); a workspace or lane inputs from another
program is `ForeignProgram`, a forcing set for other slots is
`ForcingSignature` (its `detail` names the first slot that differs), an
out-of-range slot index to `replace` is `SlotIndex`, and lane inputs whose last
gather failed, or that were never gathered, are `NotGathered`. `Runtime` is
the runtime of a compiled program (the Rust-only `xla` program, "Compilers"
below) failing to evaluate a call: the execution, the size of its result, or
the copy back to the host. It is never a fault of the model and carries no
`E_TREEWALK_*` code; `du` is then unspecified. Build-time calls (`rhs_program`, `select`,
`halo`, `tile`, `lanes`, `parameter_vector`) keep `SimulateError`.

**Rust simulation precision extensions.** `SolutionMetadata.integrator_precision`
reports an `IntegratorPrecision` value with the state, clock, norm, and linear
algebra types. The sealed trait `StateScalar` supplies the scalar types for a
public RHS call.

`RhsProgram::precision()` reports the document
precision. `RhsProgram::state_precisions()` reports each slot's precision in
`u` order. `round_state(&mut [f64])` rounds a caller's accepted state in this
order. `eval_into<T: StateScalar>` accepts both `f32` and `f64` state and
derivative slices. With `f32`, it returns `StatePrecision` if any written state
slot requires binary64. Auxiliary state, parameters and time use the existing
`f64` interface and are read at model precision. A call sets the program's
precision on the calling thread for the duration of the evaluation.
`ForcingSet::new` and `replace` round each stored buffer to its slot's precision.

**Julia types.** `ForcingSet`, `ForcingSlot` (`name::String`,
`shape::Vector{Int}`, `kind::Symbol`, `:forcing` or `:array_parameter`),
`ParamSlot` (`name::String`, `default::Union{Float64,Nothing}`) and `StateBlock`
(`name::String`, `offset::Int` 1-based, `shape::Vector{Int}`) are exported.
`parameters` is the existing export, with a method on programs.

**Python types.** `RhsProgram`, `TileProgram`, `LaneProgram`, `CellProgram` and
`Kernel` are the programs. `ForcingSet`, `ForcingSlot` (`name`, `kind`,
`"forcing"` or `"array_parameter"`, `shape`, `element_type`, `exact`),
`ParamSlot` (`name`, `default`, `element_type`) and `StateBlock` (`name`,
`shape`, `offset` 0-based, `strides`, `element_type`) are frozen records.
`exact` marks a binary32 slot whose values reach a key, which refuses a value
binary32 cannot hold (esm-spec §11.3.3). `state_type`, `aux_type` and
`parameter_type` of a program give the element type of each vector: binary32
when every entry of it is, else binary64.

##### Thread safety (normative)

- **Rust.** `RhsProgram`, `TileProgram`, `LaneProgram` and `ForcingSet` are
  `Send + Sync + Clone`, unconditionally, and a clone is a reference-count
  increment. `RhsWorkspace` is `Send` and not `Sync`. A static assertion in the
  crate's tests pins each. No type that holds an `Rc`, a `RefCell` or a `Cell`
  carries an `unsafe impl Send` or `Sync`. The workspace MAY carry an
  `unsafe impl Send` whose only justification is the fused executor's raw
  pointers into its own buffers, which are rewritten before every use; the
  impl's `SAFETY` comment says so.
- **Julia.** A program, a forcing set and a layout are never mutated after they
  are built. `rhs!` is reentrant across distinct workspaces: any number of tasks
  may evaluate one program at once, each with its own workspace, threaded
  (item 8 of the semantics below) or not.
- **Python.** A program, a forcing set and a layout are never mutated after they
  are built, and any number of threads may call one program at once.
- **Julia and Rust.** A workspace serves one call at a time. Sharing one between
  concurrent calls is a caller error (Rust prevents it with `&mut`).

##### Semantics of an evaluation (normative)

1. **Purity.** The output is a function of the program, `u`, `aux`, `p`, `t` and
   the forcing set's contents, and of nothing else. It is bitwise identical
   across threads, across workspaces, whatever a workspace evaluated before, and
   under any interleaving of concurrent calls. In Python this holds for one
   program on one device and thread count, called from the host; a fragment
   inside a caller's own compiled function is compiled with it and agrees at the
   tolerances of `CONFORMANCE_SPEC.md` §5.38.2.
2. **Reference.** On the same inputs a program equals the binding's existing
   single-threaded evaluation. In Python the reference is the `native` Problem
   that holds the same data, at the tolerances of `CONFORMANCE_SPEC.md` §5.38.2.
   In Julia and Rust the two are equal bitwise: in Rust, the solve's taped right-hand
   side (the hidden `EsmProblem::debug_solve_rhs` handle) with its forcing
   buffer holding the same data; in Julia, the Problem's `f!` with its forcing buffers holding the same
   data. Same kernels, same order.
3. **Output.** A whole-domain program zeroes `du` and then writes it; a state
   with no `D(·)` equation comes back `0`. A tile writes only its owned rows and
   a lane program only lanes `1..n`, leaving every other element untouched
   ("Range-restricted right-hand sides"). A Python program returns a new `du`,
   in which every such element is `0`.
4. **Workspace (Julia and Rust).** A workspace belongs to the program that made it and to every
   clone of that program. Passing it to another program — including a program
   `select`ed, tiled or laned from this one — is `RhsError::ForeignProgram {
   what: "workspace" }` in Rust and an `ArgumentError` in Julia, never undefined
   behaviour. The check is on a stable identity of the shared program, not on
   the address of the handle, so moving or cloning the handle keeps a workspace
   valid.
5. **Section caching (Julia and Rust).** The compiled program keeps its constant, segment and
   continuous sections, and each workspace keys them on its own inputs:
   - the constant section re-runs when the bitwise hash of `p` differs from the
     one the workspace last primed;
   - the segment section re-runs when `forcing_epoch(fs)` differs from the epoch
     the workspace last primed;
   - every forcing and array-parameter load is in the segment section (the
     program is built with every forcing slot in its discrete set), so no
     forcing value is ever cached past a change of set.
   A fresh workspace primes both on its first call.
6. **No allocation (Julia and Rust).** After warm-up, a call allocates nothing, including a
   call that re-runs the constant or segment section because `p` or the forcing
   set changed (Rust: the counting-allocator test; Julia ≥ 1.12: `@allocated`
   is zero). Julia's lane and cell gathers have an exception for non-affine subscripts
   whose lookup table would exceed 1,048,576 entries. Both direct evaluation and
   `gather_lane_inputs!` evaluate those subscripts at gather time and can allocate.
   Evaluating with pre-gathered inputs does not repeat that work.
7. **Errors.** A fail-closed fault (esm-spec §4.3.3 and the faults of
   `CONFORMANCE_SPEC.md` §5.5.5 and §5.23) is returned as `RhsError::Fault {
   code, message }` in Rust, with the code the fault carries today (for example
   `E_TREEWALK_CONSTARRAY_OOB`), and thrown as the existing `TreeWalkError` in
   Julia. `du` is then unspecified. No fault survives the call: no latch shared
   between workspaces or threads, no thread-local left armed, no panic, no NaN
   fill. A call on another thread or another workspace never observes it, and
   the faulted workspace's next call is unaffected. A wrong length of `u`,
   `aux`, `p` or `du` is `RhsError::Shape` naming the argument (`"u"`,
   `"aux"`, `"p"`, `"du"`); a forcing set built for another forcing signature
   is `RhsError::ForcingSignature`, and a workspace from another program
   `RhsError::ForeignProgram`. Julia throws `DimensionMismatch` for a length
   and `ArgumentError` for a set or workspace that does not belong. A Python
   call raises `SimulationError`, with the fault's `code` for a fault; a fragment
   raises nothing and returns the record of its checks.
8. **No internal threads.** By default, an evaluation never spawns threads,
   joins threads, or runs on a global pool. In Julia this applies to `rhs!`
   (the Problem's own `f!`, used by `solve`, may use Polyester chunking). In
   Python the JAX runtime owns the threads.
   Julia and Rust offer the opt-in workspaces below.

   **Julia's threaded workspace.** A caller MAY opt a whole-domain or tile
   workspace in to internal threading with
   `rhs_workspace(x, threads)`. Its calls may run a section's cells as static
   chunks on Polyester's worker pool, on at most `threads` threads counting the
   calling one, and never on more than `Threads.nthreads()`. The budget does
   not change the result:
   - `threads = 1` is the serial workspace of `rhs_workspace(x)`, and
     `threads < 1` is an `ArgumentError`.
   - Only a section whose cells write disjoint `du` slots and whose work clears
     the build's work floor (`ESS_THREADS_MIN_WORK`) is chunked. The partition
     is static and every fold is within a cell, so a chunked call is bitwise
     the serial call. Items 1, 2 and 6 hold unchanged.
   - Any number of threaded workspaces MAY evaluate at once. The binding
     serializes worker reservations and releases across EarthSciAST evaluations,
     including the Problem's `f!`. Concurrent use of the same pool outside
     EarthSciAST (for example, with Polyester `@batch`) is subject to a
     PolyesterWeave race that can leave workers unavailable.
     A call that finds no free worker runs its chunks on the calling thread.
   - Lane programs, and so cell programs, have no threaded workspace. Their
     callers parallelize across shards.

   **Rust's threaded workspace.** A caller MAY opt a whole-domain or tile
   workspace in to internal threading with
   `new_workspace_threaded(threads)`. Its calls may run on the tape
   executor's process-wide worker pool, on at most `threads` threads counting
   the calling one, and never on more than `RAYON_NUM_THREADS` (or, unset, the
   machine's available parallelism). The budget does not change the result:
   - `threads = 1` is the serial workspace of `new_workspace()`; a zero budget
     is unrepresentable (`NonZeroUsize`).
   - A call divides only independent output elements between threads (the
     cells of an instruction, the frames or cells of a compiled function's
     body, independent instructions side by side), each computed by the same
     kernels in the same order as on the serial path, and never divides a
     fold. A threaded call is bitwise the serial call; items 1, 2, 6 and 7
     hold unchanged (item 6 after the first call at a width, which sizes the
     per-thread scratch).
   - Any number of threaded workspaces MAY evaluate at once. One call runs on
     the pool at a time; a call that finds it busy runs its parts on the
     calling thread, with the same result.
   - A program the build evaluates in column tiles or through XLA, and every
     lane program, evaluates serially on any workspace.
9. **Precision is the program's.** An evaluation arms the program's precision
   itself; no result depends on a thread's ambient precision. The state is
   `f64` (Julia `Float64`), and also `f32` in Rust and Python for a document
   whose states are binary32 ("Declared precision and external RHS evaluation").

##### States and parameters (normative)

- `n_states(prog)` is the length of `u` (the layout's `u` length). For a
  whole-domain program `aux` is empty; a `select`ed program's `aux` follows
  "Selection" below.
- `state_layout(prog)` lists the `u` blocks in flat-layout order (0-d states by
  sorted name, then arrays by sorted name): the flattened name, the offset of
  its first element (0-based in Rust and Python, 1-based in Julia), and its
  declared shape (empty for a 0-d state). Each block is column-major, first index fastest. It
  is derived from `tile_layout(prog)` / `RhsProgram::layout()` and agrees with
  it by construction.
- **The parameter vector.** `p` is a dense `f64` vector of length
  `length(parameters(prog))`, in the order `parameters(prog)` lists: the
  program's scalar parameters that are not externally fed (those are forcing
  slots, below), by flattened name, ascending in byte order.
  `ParamSlot.default` is the declared default (`None` / `nothing` when there is
  none). `parameter_vector(prog, overrides)` is strict: each entry is the
  override if one is given, else the default; a parameter with neither, and an
  override key that names no parameter, is an error naming it. Rust's lenient
  resolution stays behind the hidden `SolveRhs` handle. Rust's `parameter_names` and
  `default_parameters` are folded into `parameters()`.
- Derived programs (`select`, `tile`, `lanes`) have the parent's `parameters`
  and the parent's `forcing_slots`, in the same order, so one `p` and one
  forcing set serve a whole decomposition.

##### Forcing sets (normative)

- **Slots.** `forcing_slots(x)` lists, in ascending byte order of flattened
  name, every input the program reads that is not state and not a scalar
  parameter: every externally fed parameter (`kind = Forcing`; a parameter
  whose `update` takes its value from a data source or a handler) and, when
  `runtime_array_parameters` is on, every shaped parameter with a value it
  keeps as a run-time input (all of them, or the named ones; `kind =
  ArrayParameter`). `shape` is the variable's declared shape, resolved.
  The kind follows the parameter, not how its value arrived: `Forcing` when
  the parameter is externally fed (or the buffer is a provider's that no
  parameter declares), `ArrayParameter` otherwise, including a shaped
  parameter whose value the caller supplied at construction. A Julia
  `param_arrays` entry is a live buffer even with `runtime_array_parameters`
  off, so a shaped parameter bound through it is an `ArrayParameter` slot
  either way.
- **Buffers.** A set holds one buffer per slot, in slot order, of length
  `prod(shape)` (1 for a 0-d slot), **column-major** (first index fastest), the
  same convention as the state. Rust takes `Arc<[f64]>`; Julia takes any
  `AbstractVector{Float64}` (or array) of that length and reads it in linear
  order; Python takes a flat array and puts it on the device. A set does not copy its buffers and its holders must not mutate them:
  Rust and Python (whose set holds immutable device arrays) enforce it, and in
  Julia mutating a buffer after building a set is
  undefined behaviour (the epoch would not change). Any transpose into the
  compiled kernels' layout happens in the load, never per call.
- **From a provider sample.** `forcing_from_sample(sample, slot)` is the
  check and conversion `esm_problem` applies to the sample of every provider
  it binds whole (a const provider, a discrete provider at each refresh, and,
  in Julia, a provider that discovers a loader extent), so a caller that
  builds its own sets from provider samples (Julia `provider_sample(p, t)`;
  Rust `DataProvider::sample()` or `refresh(t)`) gets, bit for bit,
  the buffer the Problem holds for the same sample. Which field of the sample
  is taken follows each binding's provider contract: Julia samples are keyed
  by flattened parameter name and the slot's entry is taken (a bare array or
  number is a single-variable sample, the field itself; a missing entry is a
  `RefreshError`); a Rust `DataProvider` feeds the one parameter its key
  names, so its sample is that field's array, and Python's method takes the
  field's array.
  That field's dimensions, in the order the provider delivered them (a
  source's file order, the record dimension first when two records are
  delivered), must be the slot's shape, axis by axis, and a 0-d slot takes one
  value; anything else is an error (Julia `DimensionMismatch`; Rust
  `ProviderError`; Python `SimulationError`). `esm_problem` refuses such a sample the same way, checking
  it against the parameter's declared shape wherever that shape resolves
  before the build (a shape naming a derived index set is not checked there),
  and a refresh is checked against the buffer it rewrites. The buffer is the
  field's values column-major over that shape. A declared `unit_conversion`
  (esm-spec §8.5) is not applied by `forcing_from_sample`: a provider from
  `providers_from_document` applies it when it delivers the sample, so the
  sample is already in the parameter's declared units. A gated provider is
  not bound whole: the Problem holds the slab its gating set selects, which
  is not a function of a whole sample. Julia's name method, without `shape`,
  is the array `esm_problem` binds for a provider (the delivered dimensions, a
  fresh copy); the slot method checks the shape and returns that array's
  linear view.
- **The records a sample holds.** `provider_sample_times(p, t)` (Julia) and
  `DataProvider::sample_times(&self, t) -> Result<Vec<f64>, ProviderError>`
  (Rust) return the anchors of the source records that the sample at `t`
  holds (Julia `provider_sample(p, t)`; Rust `refresh(t)`), in the order of
  its record axis: one anchor, the record at or before `t`, when the
  parameter receives one record per sample, and two, that record and its
  successor, when it receives two (esm-spec §8.5.1). `t` and the anchors are
  on the provider's own clock, in the seconds its refresh times use
  (`provider_refresh_times` / `refresh_times()`); for a provider from
  `providers_from_document` that is model seconds from the time origin. The
  anchor is found as the sample finds it (on the calendar for a `P1M`
  cadence), so it may lie outside the run window, where the refresh times do
  not reach: the record in effect at a window start that is not an anchor is
  anchored before the start, and a two-record sample in the window's last
  interval holds the record after its end. Where a two-record sample has no
  successor (it is at or past the source's `end`), the sample holds its
  record twice and the anchor is listed twice. A `t` before the source's first
  record is refused (Julia `ArgumentError`, Rust `ProviderError`). A const
  provider holds no timed record and answers an empty list. A provider type
  that does not implement it answers an empty list when it is const and
  refuses otherwise (Julia `RefreshError` `PROVIDER_METHOD_MISSING`; Rust
  `ProviderError`); a wrapper that forwards the provider protocol forwards
  this too.
- **Construction.** `forcing_set(x, bufs)` / `ForcingSet::new` checks the slot
  count and each buffer's length (`RhsError::Shape { what: "forcing", .. }`;
  Julia `DimensionMismatch`) and stamps the set with a fresh epoch.
- **Epochs.** One process-wide counter (`AtomicU64` in Rust,
  `Threads.Atomic{UInt64}` in Julia), incremented for every set built; an epoch
  is never reused within a process. Two distinct sets never share an epoch,
  so a stale read is impossible by construction. A clone of a set is the same
  set and keeps its epoch. A Julia Problem's own in-place `f!` keeps a
  separate epoch per build, which `notify_forcing_refresh!(prob)` moves; the
  `rhs!` path never reads it.
- **Refresh is a swap.** `replace_forcing(fs, slot, buf)` / `replace` returns a
  NEW set with a new epoch, sharing every other buffer; the old set is
  unchanged and stays valid for whoever still holds it. `slot` is 0-based in
  Rust and Python and 1-based in Julia; a slot past the end is
  `RhsError::SlotIndex` in Rust and a `SimulationError` in Python. There is no in-place refresh and no invalidation call.
- **Default.** `default_forcing_set(x)` / `default_forcing()` is the Problem's
  forcing when `rhs_program(prob)` ran: provider data, a caller's array, or the
  declared default broadcast over the slot's shape, and for an
  `ArrayParameter` slot the parameter's value. Provider data means const and
  discrete providers alike: construction samples every provider at
  `sample_time` (esm-libraries-spec §2.5.2), so a discrete provider's slot
  holds its record in effect there, not the declared default, before any
  solve. A provider that has no record at `sample_time` leaves the declared
  default in its slot until it first delivers. It is a
  copy taken at program build; later changes to the Problem's own buffers are
  not seen. Every call returns the same set (same buffers, same epoch).
- **Compatibility.** A set is valid for the program it was built against and for
  every program derived from it or cloned from it (same slots). A set whose
  slot signature differs is `RhsError::ForcingSignature`.

##### Run-time array parameters (normative)

`runtime_array_parameters` is a construction option, off by default. It takes
`false`, `true`, or a set of flattened parameter names. Off (`false`), a
shaped parameter with a value is baked into the compiled program exactly as
today, bit for bit, `remake` refuses to change it, and it is no slot. On
(`true`), every shaped parameter with a value and no `update` (its default, or
a construction-time array the caller supplied) becomes an `ArrayParameter`
forcing slot: the build does not fold it into constant observeds,
`default_forcing` carries its value, and a new value takes a new forcing set,
never a rebuild. Given a set of names, exactly the named parameters become
`ArrayParameter` slots and every other shaped parameter with a value is baked
exactly as with the option off; a name that is not a shaped parameter with a
value and no `update` is refused at construction with an error that names it.
A run-time array parameter is read like forcing, through the segment section.
Whichever form is given, the program evaluated with its default forcing set
equals the program built with the option off: bitwise in Julia and Rust, at the
tolerances of `CONFORMANCE_SPEC.md` §5.38.2 in Python.

**Values that shape a Python program.** Under `jax` an array's size is fixed when
the program is built, so a value that decides a size or a list of terms is built
in although its slot or its entry of `p` remains: the members of a derived index
set, the pairs of a `join`, a data-dependent range. `prog.baked_parameters` and
`prog.baked_forcing` name them. A call with another value is refused; a fragment
does not look, so its caller must.

A host that sets some array parameters per run and leaves the rest at their
values names the ones it sets: the others are then build-time data, which the
build folds and specializes on (a program whose tables are baked is measurably
faster than one that reads them from slots).

##### Compilers

In Julia and Rust `rhs_program` requires `compiler = native` for the semantics
above, and in Python `compiler = jax`; a rule `jax` cannot lower is refused with
`compiler_refused_rule` when the Problem or the derived program is built. A native
Problem one of whose rules did not tape is refused at `rhs_program` with
`compiler_refused_rule`, naming the rule. `compiler = interpreter` is kept as the
reference oracle where the binding can meet the thread-safety rules above with
it (shared data behind `Arc`, per-call state on the workspace, no thread-local
surviving a call); under any other compiler `rhs_program` raises
`compiler_unavailable`. `solve` on a native Problem evaluates through the same
program (one workspace held by the solver), so there is one code path and the
solve's numbers do not change.

**Rust only: an `xla` program.** Rust's `rhs_program_compiled(&prob, compiler)`
builds the program of a Problem under a compiler other than the Problem's own.
With `compiler = xla` (Cargo feature `xla`) and a Problem built with `native`,
it lowers the same tape the native program runs to one XLA computation, run
through PJRT; with the Problem's own compiler it is `rhs_program`. Any other
pairing, and `xla` in a build without the feature, raises
`compiler_unavailable`. `eval_into`, the program's metadata (states,
parameters, forcing slots) and `select` (whose result is again an `xla`
program) behave as above; `halo`, `tile`, `lanes` and `cell_program` of it are
`native` only and refused. It is `Send + Sync + Clone` like every program here: the compiled
executable is shared, and a workspace holds only host buffers (a forcing set's
packed values stay on the device until its epoch changes). A fail-closed fault
the compiled program cannot raise (a computed-subscript gather that can go out
of range, a run-time-subscript read, a fault scan, or a fault its rule raises
outright) is checked on the host after the call from values the program
returns, and is returned as `RhsError::Fault` with the code and message the
`native` program returns, naming the same element. The program evaluates both
arms of a branch and selects; a check inside a branch also returns whether the
tape takes the arm it is in (the conjunction of the enclosing branches'
conditions), and the host reports its fault only where it does. A faulting
gather keeps physical reads in bounds and returns NaN to subsequent tape
instructions, as the native runner does. The build refuses a recurrence sweep
inside a branch with `compiler_refused_rule`. It refuses an unconditional
fault with that fault's diagnostic. A failure of
the XLA runtime is `RhsError::Runtime`. Julia has no `xla` program, and none
is planned: Julia's XLA route is the Problem's own compiler.

**Not here.** Observed outputs are not readable from a workspace; they are
compiled as kernels instead ("Strip and expose" below). An `xla`
program in any binding but Rust, and the tile and lane programs of one.
Internal parallelism of one evaluation.

##### XLA emission fragments (Rust only)

**Status.** Rust only, by ruling: the compiled XLA program is a Rust
feature (Cargo feature `xla`), and no other binding is expected to follow.
Every name below is `extension` tier and exists only in a build with the
feature.

`rhs_program_compiled(&prob, Compiler::Xla)` builds the program of a
`native` Problem as one XLA executable that `eval_into` runs, and `select`
on it gives `xla` programs too. `RhsProgram::xla_fragment(&self) ->
Result<&XlaFragment, SimulateError>` is that program as an **emission
fragment**, for a caller that puts it inside an XLA computation of its own (a
whole integrator step, several programs at once) instead of calling
`eval_into`. Any other program is `compiler_unavailable`. The fragment is
built on the first call and kept; a program that is only evaluated never
holds it.

`XlaFragment::emit(&self, &XlaBuilder, &StateBinding, FragmentArgs) ->
Result<FragmentOutput, XlaEmitError>` adds the program's ops to the caller's
builder and returns them; it may be called any number of times. Inputs:

- `StateBinding` places each variable the program reads, by name, at an
  offset of one of the caller's `f64` slots. `StateBinding::program(layout,
  u_slot, aux_slot)` binds a program's `u` and `aux` (`RhsProgram::layout`)
  as `eval_into` reads them. An unbound read is an error naming the variable.
- `FragmentArgs { slots, p, t, forcing }`: the slots, `p` as
  `parameter_vector` zero-padded to `XlaFragment::params_len`, the scalar
  `t`, and, exactly when `XlaFragment::forcing_len` is `Some`, `f` packed as
  `XlaFragment::forcing_layout` says (one `ForcingBlock { name, offset, len,
  shape }` per forcing). Every element type and shape is checked before
  anything is emitted. The ops must belong to the builder passed to `emit`,
  which the `xla` crate gives no way to check.

Output: `FragmentOutput { blocks, checks }`. Each `DuBlock { name, offset,
len, value }` is one written block of the program's `du`, at its offset in
the program's own `u` / `du` layout (`RhsProgram::state_layout`) — for a
selection, not the compiled model's state vector. Every other element of
`du` is zero. Each `FragmentCheck` is a fail-closed check: its `values` are
ops, `first_fault` runs it on the host and `fault` gives a device predicate
(`None` for a fault scan, which has no device form).

##### Fragments of the `jax` compiler (Python only)

`prog.fragment` is a program as a pure JAX function that is not compiled, for a
caller that puts it inside a computation of its own: an integrator's loop,
several operators in one step, a `vmap`. It takes the arguments of a call, with
the buffers of a forcing set (`fs.buffers`) in place of the set, and returns
`(value, checks)`:

| Program | Fragment | Value |
|---|---|---|
| `RhsProgram` | `f(u, aux, p, t, forcing)` | `du` |
| `TileProgram` | `f(u, aux, p, t, forcing, origin)` | `du` over the storage box, `0` outside the owned box |
| `LaneProgram` | `f(u, aux, p, t, forcing, cells, active)`; `active` may be left out | `du`, `0` in lanes not in use |
| `CellProgram` | `f(du, u, aux, p, t, forcing, cells, count)` | `du` with the listed cells replaced |
| `Kernel` | `f(u, z, p, t, dt, forcing)` | its outputs in one vector |

`origin` is the 0-based global position of the tile's first storage cell along
each cut axis. Tiles whose programs have equal signatures share one fragment and
differ in `origin` only; every tile of one shape away from the domain's edges and
seams does. `cells` is `int32` and 1-based, `active` a `bool` per lane.
`fragment_with(fold=…)` chooses the order of the reductions: `"sequential"` (the
default, the order of every other compiler), `"tree"` or `"device"`, which are
faster on some devices and round differently.

A call checks what its fragment cannot. The caller of a fragment MUST see to it
that:

- JAX's 64-bit mode is on, and each vector has the program's `state_type`,
  `aux_type` or `parameter_type`; `t` is binary64.
- The entries of `p` in `baked_parameters` and the buffers of `baked_forcing`
  hold the values the program was built with.
- Every cell of a lane or cell program is in `1..N` of its index set. One that is
  not gives a wrong value and fails no check.
- `origin` is one the tile's program holds at (`TileProgram.__call__` checks it).
- `checks` is read. It records the first check that failed, and the value is
  unspecified where one did; `LaneProgram.fault(checks, cells)` turns the record
  of lanes into the error a call raises.

#### Range-restricted right-hand sides: selection, tiles and lanes

**Status.** Julia and Rust, under `compiler = native`, and Python, under
`compiler = jax` (issue #540, RFC U3). TypeScript and Go have no simulator and export none of it. No schema or format
change: the decomposition, the boxes and the selection are API arguments.
`CONFORMANCE_SPEC.md` §5.50 is the gate; its fixtures are
`tests/conformance/range_restricted_rhs/`.

A Problem's right-hand side `F` evaluates the whole model over the whole domain.
These entries evaluate one **operator** `F_k` — a subset of the additive terms,
selected by #539 provenance, writing only that operator's variables — over a
**tile** (an owned box of a horizontal decomposition, reading halo cells from an
extended local array) or over **lanes** (a run-time list of cells or columns).
Index space stays global, so a `makearray` boundary region applies exactly where
the global domain has a boundary and interior stencils apply at every other tile
edge. Under `native` the contract is bitwise: the tiles' owned outputs,
assembled, equal the operator's whole-domain right-hand side bit for bit, and
every lane equals its cell. Under `jax` every program is compiled as one piece
and rounds in an order of its own, so there each "bitwise" of this section reads
"at the tolerances of `CONFORMANCE_SPEC.md` §5.38.2, relative to the largest
magnitude of the variable".

##### The surface

| Canonical | Julia | Rust | Python |
|---|---|---|---|
| `rhs_program(prob)` | `rhs_program(prob)` | `rhs_program(&prob) -> Result<RhsProgram, SimulateError>` | `rhs_program(prob) -> RhsProgram` |
| `select(prog, writes, terms)` | `select(prog; writes = :all, terms = :all)` | `RhsProgram::select(&self, &RhsSelection) -> Result<RhsProgram, SimulateError>` | `select(prog, *, writes="all", terms="all") -> RhsProgram` |
| `halo(op, dec)` | `halo(op, dec) -> Dict{Tuple{String,String},Tuple{Int,Int}}` | `RhsProgram::halo(&self, &Decomposition) -> Result<HaloReport, SimulateError>` | `halo(op, dec) -> dict[tuple[str, str], tuple[int, int]]` |
| `restrict(op, dec, owned, storage)` | `restrict(op, dec; owned, storage)` | `RhsProgram::tile(&self, &Decomposition, &TileBox) -> Result<TileProgram, SimulateError>` | `restrict(op, dec, *, owned, storage) -> TileProgram` |
| `lanes(op, kind, capacity)` | `lanes(op, kind, sets)` | `RhsProgram::lanes(&self, LaneKind, capacity: usize) -> Result<LaneProgram, SimulateError>`; `lanes_with_arrays(&self, LaneKind, capacity: usize, arrays: &[String])` holds those forcing slots per lane, `LaneProgram::forcing_set(&self, bufs)` fills them; `lanes_with_inputs(&self, LaneKind, capacity: usize, inputs: &[String])` gathers those slots and scalar parameters per lane, `LaneProgram::copy_lane_inputs(&self, &mut LaneInputs, lane, &LaneInputs, from_lane)` brings lanes of several columns together | `lanes(op, kind, sets, *, capacity, times="shared") -> LaneProgram` |
| `cell_program(op, sets, capacity)` | `cell_program(op, sets; chunk = 64)` | `RhsProgram::cell_program(&self, sets: &[String], capacity: usize) -> Result<CellProgram, SimulateError>` | `cell_program(op, sets, *, capacity=64) -> CellProgram` |
| evaluate at cells | `rhs!(du, cp, rhs_workspace(cp), u, aux, p, t, fs, cells)` | `CellProgram::eval_cells_into(&self, u, aux, p, t, forcing: &ForcingSet, cells, du, &mut CellWorkspace) -> Result<(), RhsError>`, workspace `CellProgram::new_workspace()` | `cp(u, aux, p, t, fs, cells, du=None) -> du` |
| evaluate one batch from filled lane buffers | — | `CellProgram::lane_slots(&self, batch) -> Result<LaneSlots, RhsError>` (per lane `u`/`aux` element, the whole-domain slot it is gathered from), then `CellProgram::eval_batch_filled(&self, batch, p, t, forcing: &ForcingSet, du, &mut CellWorkspace, fill: impl FnOnce(&mut [f64], &mut [f64])) -> Result<(), RhsError>`; bit for bit `eval_cells_into` at the batch when filled from the slots | — |
| reuse a lane slot map | — | `CellProgram::lane_slots_into(&self, batch, out: &mut LaneSlots) -> Result<(), RhsError>` fills an existing map, which can start at `LaneSlots::default()` | — |
| layout | `tile_layout(prog_or_tile)`, `lane_layout(lanes)` | `RhsProgram::layout() -> &TileLayout`, `TileProgram::layout() -> &TileLayout`, `LaneProgram::layout() -> &LaneLayout` | `tile_layout(prog_or_tile)`, `lane_layout(lanes)` |
| workspace, evaluate | see "The public right-hand side" above | see "The public right-hand side" above | see "The public right-hand side" above |
| pre-gathered lane inputs | `lane_inputs(lanes, L)`, then as above | `LaneProgram::lane_inputs(&self) -> LaneInputs`, then as above | — |
| decomposition | `Decomposition(; axes, faces)` | `Decomposition { axes: Vec<AxisCut>, faces: Vec<(String, String)> }`, `AxisCut { index_set: String, period: Option<i64> }` | `Decomposition(axes, faces={})` |
| element reads | `element_reads(op)`, `reads_at_cells(reads, sets, cells)` | `RhsProgram::element_reads(&self)`, `ElementReads::at_cells` | `element_reads(op) -> ElementReads`, `reads_at_cells(reads, sets, cells) -> dict[str, CellElements]` |

Julia's `restrict` is Rust's `tile`; the RFC names both and both are kept.

**The program.** `rhs_program(prob)` is the Problem's right-hand side as a
program value: the whole model, over the whole domain, with `u` the Problem's
state and `aux` empty — the public right-hand side above. `select`
returns another program of the same type; `halo`, `restrict`/`tile` and `lanes`
take one. A program carries the flattened system it was built from, so
`select` re-flattens nothing and re-parses nothing.

- **Julia.** `writes` is `:all` or a vector of flattened state names; `terms`
  is `:all` or a vector of `TermOrigin`. `dec = Decomposition(axes = ["lon" =>
  (period = 144,), "lat" => (period = nothing,)], faces = ["lon_nodes" =>
  "lon"])`. `owned` and `storage` are `index set => UnitRange` pairs, one per
  decomposed axis: `restrict(op, dec; owned = ("lon" => 17:32, "lat" => 1:13),
  storage = ("lon" => 14:35, "lat" => -2:16))`. `kind` is `:cells` or
  `:columns`; `sets` names the index sets a lane's `cells` column indexes, in
  order. `p` is `parameter_vector(prog)` and `fs` a `ForcingSet` (above).
  Buffers are `Vector{Float64}`; `cells` is a `Matrix{Int32}` of size `[D, L]`;
  `rhs!` returns `du`.
- **Rust.** `RhsSelection { writes: Option<Vec<String>>, terms:
  Option<Vec<TermOrigin>> }`, `None` meaning all. `TileBox { owned: Vec<(String,
  RangeInclusive<i64>)>, storage: Vec<(String, RangeInclusive<i64>)> }`.
  `LaneKind::Cells { sets: Vec<String> }` or `LaneKind::Columns { sets:
  Vec<String> }`. `HaloReport { reach: BTreeMap<(String, String), (i64, i64)>
  }`, keyed `(variable, index set)`. Buffers are `&[f64]` / `&mut [f64]`, `cells`
  is `&[i32]` holding `[D, capacity]` column-major, `p` is the program's
  parameter vector (`RhsProgram::parameters()`), the forcing is a `ForcingSet`,
  and every `eval_into` returns `Result<(), RhsError>` (above).
- **Python.** `writes` is `"all"` or a list of flattened state names, `terms`
  `"all"` or a list of `TermOrigin`. `dec = Decomposition(axes={"lon": 144,
  "lat": None}, faces={"lon_nodes": "lon"})`, the period or `None` per axis.
  `owned` and `storage` are mappings from index set to an inclusive `(lo, hi)`.
  `kind` is `"cells"` or `"columns"`. Every call returns a new array: a tile's
  `du` is `0` outside the owned box, a lane's is `0` where `active` is false, and
  a cell program returns a copy of `du`, or of zeros, with the listed cells
  replaced. `tile(…, origin=…)` moves a tile to where its program also holds, and
  refuses any other place.

**Layouts.** `TileLayout` holds two lists of `TileBlock`, `u` and `aux`, and
their lengths. A `TileBlock` is `{ name, sets, storage, owned, base, strides }`:
the variable, its index sets in shape order, its storage box and owned box per
set (inclusive, global coordinates; `owned` is empty for an `aux` block), its
base offset in the buffer (1-based in Julia, 0-based in Rust and Python) and its
column-major strides. A whole-domain program's layout is the same record with
storage = owned = the variable's global box. `LaneLayout` holds `u` and `aux`
lists of `LaneBlock { name, sets, extents, offset }` — the variable's non-lane
index sets, their extents and its offset in units of lanes (below; 1-based in
Julia, 0-based in Rust and Python) — and the lane sets.

##### Selection (normative)

`select(prog; writes, terms)` returns the program of one operator. It is a
**flatten-level rewrite** keyed by #539 provenance (esm-libraries-spec §4.7.5):

1. **Terms.** For every flattened equation, keep each contribution whose
   `origins` intersect `terms`, matched by `TermOrigin` equality (a
   `{"component": path}` or a `{"coupling": k}`). `terms = all` keeps every
   contribution. The kept contributions are summed as a LEFT FOLD in their
   original relative order — the order and the association #539's invariant
   fixes.
2. **Writes.** Every equation whose target is not in `writes` is dropped.
   `writes = all` is every state of the program. A kept equation whose
   contributions were all dropped has right-hand side `0`: an operator that
   does not touch a variable it writes.
3. **Completeness.** A variable outside `writes` that has a kept contribution
   is refused with `range_selection_writes_incomplete`, naming the variable and
   the contribution's origins. Selection never silently discards a term the
   caller selected.
4. **Inputs.** `u` covers the written variables `W_k`; `aux` covers `R_k \
   W_k`, the states the kept rules read (directly or through observeds) that
   the operator does not write. Both are in the flat layout's order: 0-d states
   by sorted name, then arrays by sorted name. `aux` is read-only.
5. **Recompile.** The selected flattened system is compiled under the
   program's compiler. Observeds no kept rule reads are not evaluated.

Every bitwise claim below is against `select(prog; …)` evaluated over the whole
domain, written `G_k`. `Σ_k G_k = F` holds only to rounding, because dropping
summands changes the association; `CONFORMANCE_SPEC.md` §5.50 bounds it.
`terms = all` with `writes = W_k` is the same program as an operator's derived
document, when a planner emits one.

##### Terms of a decomposition

- **Decomposition.** The caller names the horizontal index sets it cuts, each
  one's period if periodic, and the face index sets that stagger off it (for
  example `lon_nodes` off `lon`). Every other index set (`lev`, species,
  records) is whole on every tile. A period is the axis's global extent.
- **Owned box `B`.** One inclusive range per decomposed index set, inside
  `1..N`.
- **Storage box `S`.** `B` dilated by the halo. Along a non-periodic axis it may
  extend past `1..N`. Along a periodic axis it is expressed in unwrapped
  coordinates, for example `-2..16`.
- **Face sets.** Cell `i` owns face `i`, its low face; the tile that owns cell
  `N` also owns face `N+1`. Owned faces are the owned cells, plus `N+1` at the
  high edge; storage faces are `S`'s cells plus one. A face quantity stored on
  the cell index set is just a cell variable.
- **Rank storage.** Several tiles may share one storage box (a rank's extended
  array). With `S` equal to the whole domain, storage is the global layout.

##### Halo report (normative)

`halo(op, dec)` returns, for every state variable `v ∈ R_k` and every decomposed
or face index set `s` on `v`'s shape, the pair `(lo, hi)`: how far the owned
output reaches into `v` along `s`. It is the smallest pair such that, for every
owned box `B`, `B` dilated by `(lo, hi)` (in face coordinates for a face set)
contains every in-domain cell of `v` a tile owning `B` reads.

- **Composition.** Offsets compose through observeds. If `du[i]` reads `F[i]`
  and `F[i+1]`, and `F[j]` reads `u[j-3..j+2]`, then `u` needs `(3, 3)`.
- **Region reach.** Each `makearray` region contributes its own reach; the
  report is the maximum over regions, so a reach that occurs only in a boundary
  slab is included.
- **Wraps.** A periodic wrap counts as reach across the seam, whether the
  evaluator's periodic gather does it or the rule spells it out (`f[NLON-1]`
  read from cell 1 is a reach of 2 below cell 1).
- **Refusals.** A contraction, scan or data-dependent subscript along a
  decomposed axis has no finite reach: `halo` raises `range_global_locality`
  naming the rule and the axis.

The report names only states. Forcing and array parameters are read in full: a
tile or lane program takes the same whole-domain `ForcingSet` as the program it
was derived from. A forcing reach report and windowed forcing sets are not
specified.

##### Element reads (normative)

`element_reads(op)` (Rust `RhsProgram::element_reads`) reports which elements
of each state and of each array parameter an element of the right-hand side
reads. An output element *reads* an element of an input when its value may
depend on it. Both arms of an `ifelse` count, whichever is taken.

The report is a list of reads. Each names an output (a variable the program
writes), the index ranges of its elements the read applies at, the variable
read and its kind (state or parameter), and for each axis of that variable one
of:

- **Runs**: a function of one output index. A run `lo..hi` reads, for each
  output index in it, that index plus an offset, or one fixed element. Runs may
  overlap, and an output index then reads one element per run that holds it.
- **Fixed**: the same ranges for every output index.
- **Every**: every element of the axis, because the subscript is not resolved
  when the program is built.

An output element reads the product of what the axes give at its indices, and
the union over the reads of its output.

1. **Never fewer.** An element the report does not list never matters:
   replacing it by NaN leaves every bit of the output element unchanged.
2. **Never refused.** The report raises for no rule. An unresolved subscript
   makes `Every` of its own axis of its own variable and says nothing about any
   other axis or variable, so a data-dependent subscript hides no resolvable one
   beside it.
3. **Resolved subscripts.** A subscript is resolved when it is integer
   arithmetic (the subscript operators of esm-spec §4.3) over literals, index
   symbols and gathers from `const` arrays, and at most one of its symbols
   follows an output index. A clamp (`min(i + 1, N)`), a wrap written out and a
   table of neighbours with no pattern are resolved. A subscript that reads a
   state, an observed or a parameter is not, the value of a scalar parameter
   included. To bound work, the report walks the symbol following the output
   index (or the longest range if none follows it) and resolves at most 64
   combinations of the remaining symbols per value. More combinations give
   `Every` on that axis. For example, `u[i+k]` with `k=1:64` resolves, while
   `k=1:65` gives `Every`. A lone reduction index has no such limit.
4. **Composition.** A read of an observed is reported as the reads its
   definition makes, composed as in the halo report. Observeds are never named.
   A causal recurrence reads every index along the axis it runs on. Operator
   references are read through their definitions and never expanded.
5. **Bounds.** A read of a state or an observed outside its extents reads
   nothing (a zero ghost). A parameter read outside its extents follows its
   boundary policy and is `Every` of that axis.
6. **`exact`.** Each read says whether its elements are exactly those the
   definition names. It is `false` when some of them may not be read: any axis
   is `Every`, a filter or a join gates the read, two axes vary with one
   reduction index, an `ifelse` is decided by the indices alone, or reads were
   merged to bound the length of the report.
7. **Cost.** The report evaluates each resolved subscript once per value of
   the walked symbol and combination above, and the rest of the work follows
   the number of runs. Both follow the lengths of the axes and not the number
   of cells. The number of evaluations is reported.

`reads_at_cells(reads, sets, cells)` (Rust `ElementReads::at_cells`) lists the
elements the outputs at a list of cells read, per variable: positions within the
variable, column-major (0-based in Rust and Python, 1-based in Julia), or every element,
and whether each read they come from is exact. `cells` is the cell list
`cell_program` takes. An output that lacks one of `sets`, or has one element
along it, lies on every cell. For axes pinned by a cell,
the query looks up matching runs in an index. In addition to the cells listed,
these lookups and the elements found, a query can require work on unpinned
output axes. For each distinct selection of pinned indices, it may scan and
merge the images of all runs on an unpinned axis, even if they name only a few
elements. If several input axes follow the same unpinned axis, the query may
visit each index of that axis to preserve their correlation, taking the product
of these index sets when several axes require this treatment.

##### Tile semantics (normative)

Let `G_k` be the operator program over the whole domain. Suppose `u_S` and
`aux_S` agree with the global state on every in-domain cell of `S`, and on a
periodic axis every cell outside `1..N` holds the value at its wrapped index.
Then for every `v ∈ W_k` and every owned cell `c` of `v`:

    tile(u_S, aux_S, p, t)[v, c]  ==  G_k(u, aux, p, t)[v, c]   (bitwise)

The compiler reaches this by the following rules.

1. **Region clipping.** Each `makearray` region's global box is intersected
   with the need box of its output. Empty intersections are dropped. Order, and
   "later overwrites earlier", are kept. A PPM tile owning `lon ∈ 17..32` keeps
   only the interior `[4, N-2]`; the tile owning `1..16` keeps slabs 1, 2 and 3
   and the interior `4..16`.
2. **Reads.** Each read of `v` at global index `g` along axis `a` resolves in
   this order:
   - `g` in storage → read storage.
   - `a` periodic with period `N`, and `g ± N` in storage → read that cell.
     This covers both explicit wraps and the periodic gather policy.
   - `g` outside `1..N`, `a` not periodic → today's out-of-range rule: zero
     ghost for states and observeds, the declared policy for const arrays.
   - Otherwise → build error `range_halo_insufficient`, naming the rule, the
     variable, the axis and the missing cells.
3. **Observeds.** Each array observed is evaluated on its need box. That box is
   the union of its readers' need boxes, each widened by that reader's offsets,
   clipped to the observed's global extent. It is recomputed by every tile that
   needs it; observeds are never exchanged.
4. **Writes.** Only the `(W_k, owned)` rows of `du` are written. Every other
   element of `du` is left untouched. Tiles sharing a storage box may therefore
   write one shared `du` concurrently. Python returns a new `du_S` in which every
   other element is `0`, so tiles are assembled by their owned rows or by a sum.
5. **Dead halo cells.** Storage cells outside `1..N` on a non-periodic axis are
   never read. The caller may leave them uninitialized; the conformance test
   fills them with NaN.

Boxes are fixed at build. Out-of-domain reads keep today's semantics; an
in-domain read outside storage is a build error, never a ghost zero. Filling the
halo is the caller's job.

##### Tile layout (normative)

`u_S`, `aux_S` and `du_S` are species-major. Each variable is one column-major
block over its storage box (first index fastest), in flat-layout order: today's
layout with `S` in place of the global box. `du_S` has `u_S`'s layout; only
owned rows are written. Index offsets are rebased by storage origin alone:

    slot = base_v + Σ_d (g_d - S_lo[v,d]) · stride[v,d]

with `g` the global index. Region bounds, coordinates and index-derived values
keep their global 1-based values.

##### Lanes (normative)

`lanes(op, kind, …)` evaluates an operator whose locality is `pointwise`
(`kind = cells`) or `column` (`kind = columns`) over a run-time list of cells.

- **Inputs.** `cells` is an `Int32` array of global indices, `[D, L]`, column
  `l` the index tuple of lane `l` over the lane sets in the order named. For
  `cells` the lane sets are every index set of the written variables' shape;
  for `columns` they are the horizontal sets (any index sets the operator is
  local in: `[lev, bin]` for one size section of each level), and the column
  is every other set. Every state in the lane layout's `u` and `aux` carries
  every lane set (for `cells`, no other set; for `columns`, a state over
  exactly the lane sets is one element per lane).
- **Lanes over no index set.** `cells` lanes of an operator whose written
  states are all 0-d have no lane sets (`D = 0`, `cells` is empty): each lane
  is the whole model, every 0-d state and every 0-d observed of a state is
  one value per lane, and `du_L[v, l] == G_k(…)[v]` for lane `l`'s inputs.
  A 0-d state fits these lanes, and a `cells` with any rows is refused.
  In Rust, `columns` lanes over no index set are the same with every axis
  whole: each lane is the whole model, its arrays and its 0-d states (one
  column of a domain of columns).
- **Carried states.** A state of the program that does not fit the lanes (it
  lacks a lane set, is 0-d beside lane sets, or, for `cells`, is also over another index set)
  is left out of the lane layout — no `LaneBlock`, no per-lane storage — when
  no rule of the operator reads it (on either side, a left-hand side's `faq`
  ranges and filter included), directly or through an observed, and its
  own rows are identically zero: no rule, or a rule whose right-hand side is
  a literal `0` (integer or float, as in `D(b) = 0`), the negation of a zero,
  a `faq` whose `⊕` is `+` over a zero body, a `makearray` whose values are
  all zero (`D(x) = makearray(…, [0.0])`, the zero rows a planner's derived
  document writes), or a read (`index`) of a zero array, nested to any depth.
  An operator's derived document that declares every state of a model so
  carries the states it neither computes nor reads. Observeds that read only
  such a state are dropped with it. A state that does not fit and that a rule
  reads, or whose own rule writes rows other than zero, is refused with
  `range_box_invalid`, naming the state and the rule. A lane program without
  a carried state is unchanged by this rule.
- **Layout.** `u_L`, `aux_L` and `du_L` are species-major with the lane index
  fastest. Variable `v`, in flat-layout order, holds `C_v` column elements (the
  product of its non-lane extents; 1 for `cells`), at offset `off_v = Σ_{v'
  before v} C_{v'}`; element `e` (1-based, column-major over the non-lane sets)
  of lane `l` is at slot `(off_v + e - 1)·L + l`. For a pointwise operator that
  is `(s-1)·L + l`; for one species on a column, `((s-1)·nlev + (k-1))·L + l`.
- **Semantics.** For each lane `l ≤ n` and each `v ∈ W_k` in the lane
  layout (every `v ∈ W_k` but the carried states), `du_L[v, l] ==
  G_k(…)[v, cells[:, l]]` bitwise. A lane's result depends only on its own
  inputs, so padding a batch with duplicates of a real cell is safe and
  discardable, and lane order and batch composition cannot change a value.
- **Reads.** State reads at offset 0 (pointwise) or along the column (column)
  come from `u_L` and `aux_L`. Every read that depends on the cell's index is
  evaluated from `cells`: coordinate expressions, level gates, and affine reads
  of forcing, array parameters, const arrays and state-free observeds.
  State-free observeds keep their whole-domain build-time values and are
  gathered per lane, or computed per lane, bitwise equal; one that reads
  another cell of a lane set (a flux divergence of parameters on a column's
  interfaces) is computed over the whole domain and gathered. Along a lane set
  of one cell, a read at the literal `1` is a read of the lane's own cell. A read that
  leaves the cell (pointwise) or the column (column) is refused with
  `compiler_refused_rule`, naming the rule and saying "lane", except in a
  state-free observed, as above, or in an observed of `t` (not of a state),
  which is computed over the whole domain instead (see "A time per lane"). A shape-less elementwise observed reads
  each operand by index-set name (esm-spec §4.3.4) in a lane as in the
  whole-domain program, whatever order the operands list their sets in.
- **Array `faq` reads.** An array `faq` read at loop subscripts (a whole-array
  right-hand side `D(x) = faq{…}`, an observed of a state or of `t` defined
  whole, `x = faq{…}`, or a `makearray` region value) is its body at
  the lane's cell, and a range that is not an output index stays a contraction.
  Each output axis must run over exactly what reads it: the whole lane set
  (`from` that set with no `of`, or `[1, n]`), the range of a non-lane loop
  variable that starts at 1, or a `makearray` region's own bounds. In Rust a
  region value may start elsewhere than its region, which it fills in order
  (esm-spec §4.3.2); Julia refuses that one. A region value may leave out its region's axes of one cell (esm-spec §4.3.2); it is
  read only at that cell. An integer
  literal subscript (outside a `makearray` region value) reads that element of
  an output axis that runs from 1 over it, the body with the index bound to the
  literal (an elementwise observed a build inlines, read at one element,
  `index(faq{…}, k, 2)`). A value that
  does not fit, a computed subscript, a nested binder that would capture a
  renamed index, and an array `faq` carrying a `key`, `distinct`, or
  an `args` list holding anything but the names of its operand arrays are
  refused. An `args` list of operand names (esm-spec §4.3.1, the form the
  planner writes for a time-blended data field) carries no meaning of its own
  and does not stop the lane form. Rust also refuses indexed joins. Julia
  evaluates an indexed join with no contracted indices at the requested cell.
  It returns the term directly on a match and the reducer identity on a miss.
  Julia also reads per lane an observed defined by a `makearray`, and an array
  `faq` that writes an axis of one cell as a literal in its `output_idx`.
  Python lowers the lanes from the whole-domain array program and has none of
  these restrictions on form; what it refuses is a read of a state, or of
  something computed from one, at another cell.
- **Terms chosen by the cell.** A lane's loop index is its position in the
  batch, not its cell. A contraction whose terms the cell chooses (a `join`
  that matches on an output index along a lane set, or a range whose bounds
  depend on one) folds the terms of the lane's cell, in the whole-domain order
  and from the same `0̄`, or is not folded in the lane at all; no binding
  evaluates it at the lane's position. Julia folds them at each lane's cell:
  the bounds are read there, and the terms a `join` admits, or those of more
  than one contracted index, are listed at build, by cell, as constant data.
  So such a contraction may read a state or `t`, in an observed or in a state's
  own equation, and a call visits only its own cells' terms. One in an observed
  of neither a state nor `t` is computed over the whole domain, at most once
  per parameter vector and forcing set, and gathered. Rust refuses one that
  reads a state (`compiler_refused_rule` saying "lane"), and so does Julia an
  out-of-place fragment, a sum whose terms are not known at build, and a
  reducer that folds no numbers. A Julia lane program never computes an
  observed of `t` over the whole domain when a sum in its definition has terms
  the cell chooses, since cells stepped at their own times would each fold
  every cell's terms: when such an observed is read at another cell, or has no
  lane form, the build is refused. A sum counts as one when its gates or bounds
  use an output index along a lane set, a template parameter bound to one, or
  any output index of an array written inside the definition and read at one.
- **Operator references.** A reference (esm-spec §9.6.4) in a lane rule is
  read through the body of the instance it names and never expanded. A
  binding that names a lane array (a state, or an observed computed per
  lane) passes that array whole, its lane block; every other binding is
  rewritten in the caller and computed per lane. Inside the body, a read of a
  parameter bound to a lane array is a lane read when each of its subscripts
  along a lane set is the lane's own cell: a parameter bound to a loop
  variable that runs along that set, through any depth of references. A body
  that reads such a parameter is compiled as a lane instance of its
  definition (the body so rewritten, with the lane index a parameter bound
  to the caller's); a body that reads none keeps its instance. A read of the
  parameter at another cell, or whole, is refused with
  `compiler_refused_rule` saying "lane".
- **Array definitions (Rust).** An array variable defined whole by a reference
  whose definition is an array (a `faq`, a `makearray`, or a reference to one)
  has a lane form: each element is a call of a lane instance of the definition
  that takes the element's subscripts as parameters, so the definition is
  neither expanded nor built whole per element. The same holds for a
  `makearray` region value that is such a reference, and for an array operand
  written in place of an elementwise operation that defines a variable whole
  (`x = -f(q)`, `x = ifelse(c, faq{…}, y)`), aligned as esm-spec §4.3.4 says:
  by index-set name when it names its axes, through references, and by position
  otherwise. A literal output index of a
  region value (`output_idx: [1, "s"]`) is its region's one cell on that axis.
- **Run-time arrays per lane (Rust).** `lanes` shares every forcing slot among
  the lanes. `lanes_with_arrays(kind, capacity, arrays)` holds the slots named
  in `arrays` once per lane: in the lane program's own `forcing_slots` each has
  the lane axis of extent `capacity` first, and `LaneProgram::forcing_set`
  makes a set of buffers for those slots, which the calls take. What depends on
  such an array is computed per lane, and what depends on forcing alone once
  per forcing set, as in the whole-domain program. A name that is no forcing
  slot of the program is a build error, and an array over a lane set is
  refused: a lane already reads its own cell of it.
- **Pre-gathered inputs (Julia and Rust).** `lane_inputs` returns per-lane buffers for every
  non-state input, `gather_lane_inputs!` fills them for a `cells` list, and the
  pre-gathered evaluation reads them in place of the gathers. Its results are
  bitwise those of the plain call. In Julia a read under a guard (a lazy
  operand, a join that can reject the cell, a sum that can have no terms) whose
  subscript has no value at some cell, such as a quotient by zero, is not
  gathered ahead: it is evaluated only where the guard admits it.
- **Lanes of columns with their own inputs (Rust).** `lanes_with_inputs(kind,
  capacity, inputs)` builds a lane program whose lanes may belong to columns that
  differ in the forcing slots and scalar parameters named in `inputs`; a
  right-hand side of one column so serves many columns in one call. The program
  reads none of the named ones, nor a state-free observed of them, directly:
  each is among the values gathered for a lane, one value where a rule reads one
  element that the lane's cell and state-free values decide, and the lane's own
  row, over the axes that are not lane sets, where it reads more. A named array
  may run over the lane sets.
  `gather_lane_inputs` computes the values of a column's cells with that column's
  parameters and forcing set, and `copy_lane_inputs(&self, &mut LaneInputs, lane,
  from: &LaneInputs, from_lane)` (lanes counted from 0) copies one lane's into the
  buffers of a call, whatever its other lanes hold; `from` may come from a program
  of another capacity built with the same lane sets and names. Lane `l` of an
  evaluation on buffers so filled is bitwise the evaluation with its own column's
  parameters and forcing set. `LaneInputs::values` is a table of fixed shape, the
  lanes by the values of one lane. What is not named is shared by the lanes of a
  call: the parameters are those the evaluation is given, and a copy from a
  forcing set in which a shared array that the program reads differs is refused.
  The build is refused where a rule reads a named array along a lane set at a cell
  the gather cannot find (one a state picks, or another cell inside an operator's
  body), where an observed of `t` with no lane form reads one, and for a name that
  is neither a scalar parameter nor a forcing slot.
- **A time per lane.** A call may give one time per lane, `ts` (at least `n`
  and at most `L` entries, with Rust padding taking `ts[1]`): Rust
  `LaneProgram::eval_times_into` and `eval_gathered_times_into`, Julia `rhs!`
  with `ts::AbstractVector` in place of `t` (plain and pre-gathered). Then
  `du_L[v, l] == G_k(…, t = ts[l])[v, cells[:, l]]` bitwise, whatever the other
  lanes' times, and with every `ts[l]` equal the call is the one-time call. A
  0-d observed that depends on `t` is one value per lane, an array observed of
  `t` with a lane form is computed per lane, and a pre-gathered read never
  involves `t`; a batch at mixed times is evaluated in one pass. An observed
  of `t` the state equations reach that has no lane form (one written over a
  set that is not a lane set, or one that reads other cells of a lane set,
  such as `q[i] = Σ_m s[m]/(i+m)`) does not stop the build: it, and every
  observed of `t` it reads, is computed over the whole domain once per call;
  a binding may instead compute the reader per lane and only the observed read
  at other cells (`s`) over the whole domain, as Julia does, and its mixed-times
  error names both. Julia refuses the build when such an observed sums terms
  the cell chooses ("Terms chosen by the cell", above). For builds that use a
  whole-domain time fill, a call whose lanes `1..n` have different times raises
  an error naming those observeds (Rust `RhsError::MixedTimes`, Julia
  `ArgumentError`). Python is told when the program is built that a call gives a
  time per lane (`times="per_lane"`, `t` of `L` entries). It has no whole-domain
  time fill: whatever depends on `t`, the value of an observed at another cell
  included, is computed at each lane's own time, so no batch is refused for its
  times.
- **Cost.** Lane work is proportional to the active lanes, or to the padded
  chunk widths when a Julia section has fixed bounds.
  Each observed of a state or of `t` that has a lane form is computed per
  lane, in a call at one time too; only one with no lane form (and the
  observeds of `t` it reads) is evaluated over the domain, once per call.
  A state-free observed (one that reads neither a state nor `t`) is computed
  either over the domain, at most once per parameter vector and forcing set,
  per workspace or once for the lane program and shared by its workspaces,
  and then gathered at each lane's cell; or per lane, in each call, bitwise
  equal to the whole-domain value at the lane's cell. The two are equivalent.
  A Python program keeps nothing between calls and computes per lane.
  So the first call on a workspace, or the first after a new parameter vector
  or forcing set, may do domain-sized work for these observeds; every other
  call does not recompute those domain-wide observeds.
- **Capacity.** A Python program is compiled per capacity, and a call takes a
  mask `active` of `L` entries in place of a count: lanes not in use are computed
  and returned as `0`, and fail no check whatever their cell and inputs are.
  Julia loops over lanes with a run-time count, so one build
  serves every `L` (`L = size(cells, 2)`). If a section must evaluate the
  entire internal chunk, the remaining slots copy the chunk's first active lane,
  including its time. Rust slot boxes are static, so a lane
  program is built per capacity (re-lowering only, no document rebuild) and `L`
  is the capacity. A call passes `n ≤ L`; lanes `n+1..L` are computed and
  unspecified.

##### Evaluation at cells (normative)

`cell_program(op, sets, capacity)` evaluates a program at a run-time list of
cells, in the program's own whole-domain layout: a caller that needs a few
cells of a whole-domain program (a solve that iterates only its unconverged
blocks) evaluates those and nothing else.

- **Inputs.** A cell is one index tuple over the cell sets `sets`, in the
  order named. `cells` is an integer array `[D, n]`, column `c` cell `c`'s
  global 1-based indices; `n` is any count, evaluated `capacity` cells at a
  time. `u`, `aux` and `du` are in the program's tile layout (`tile_layout`,
  `RhsProgram::layout()`), the layout the whole-domain call takes.
- **Semantics.** For each listed cell and each written state that carries
  every cell set, every element of the state on that cell is set in `du` to
  the whole-domain evaluation's value, bitwise. Every other element of `du`
  is left untouched. A cell listed twice is evaluated twice, to the same
  value; cell order cannot change a value.
- **The program.** It is the `columns` lane program over the cell sets
  (each lane one cell, every other axis whole in it), with the rules of
  "Lanes" above: its carried states are not written by a call, a rule that
  reads another cell of a state along a cell set is refused with
  `compiler_refused_rule` saying "lane", and a state that lacks a cell set and
  that a rule reads or whose rows are not zero is refused with
  `range_box_invalid`. A call gathers each batch of cells from the
  whole-domain buffers into the lane layout, evaluates it, and scatters the
  lanes back.
- **Cost.** As for lanes: work proportional to the cells listed (a batch of
  `capacity` lanes), never to the domain, after the first call on a workspace
  for a parameter vector and forcing set.
- **Errors.** A `u`, `aux` or `du` of the wrong length, or a `cells` whose
  length is not a multiple of `D`, is a length error (Rust
  `RhsError::Shape`, Julia `DimensionMismatch`); a cell outside its set's
  extent is Rust `RhsError::Shape`, Julia `ArgumentError`. Both are a
  `SimulationError` in Python.

##### Compilers, and no fallback

`select` works on any program. `halo`, `restrict`/`tile`, `lanes` and `cell_program` require a
program built with `compiler = native`, in Python `compiler = jax`; under any
other compiler they raise
`compiler_unavailable`, naming the call. There is no fallback to the interpreter
and no path that evaluates the global `F` and discards the rest. A compiler
that cannot be restricted raises `range_global_locality` where decision 8 below
covers it, and otherwise `compiler_refused_rule` naming the rule and saying
"tile restriction" or "lane". A silent wrong answer is never an option.

**What tiles refuse (decision 8).** A write to a 0-d state, and a contraction, a
scan or a data-dependent gather along a decomposed axis: these have `global`
locality. A contraction along an axis that is NOT cut is ordinary per-tile work.

| Code | Raised by | Meaning |
|---|---|---|
| `range_halo_insufficient` | `restrict` / `tile` | An in-domain read falls outside storage and has no periodic image in it (tile rule 2). Names the rule, the variable, the axis and the missing cells. |
| `range_global_locality` | `halo`, `restrict` / `tile` | A 0-d state write on a tile, or a contraction, scan or data-dependent gather along a decomposed axis. Names the rule and, where there is one, the axis. |
| `range_selection_writes_incomplete` | `select` | `writes` omits a variable whose kept contributions are non-empty. Names the variable and the origins. |
| `range_box_invalid` | `halo`, `restrict` / `tile`, `lanes` | An owned box not inside its storage box or outside `1..N`; an unknown index set; a face set declared against an axis the decomposition does not cut; a period that is not the axis's extent; lane sets that do not match the kind. Names the index set. |

**Cost (normative for Julia and Rust; the first sentence for Python too).** A tile's call touches, copies,
transposes or fills no cell outside its storage box: the run cost is O(need
box), never O(domain). Building a tile may re-lower (Rust) but never
re-flattens or re-parses the document. A steady-state call allocates nothing
(Julia ≥ 1.12). One Julia lane build serves every lane count; Rust re-lowers
per capacity.

**Not here.** Halo exchange, MPI and threading are the caller's. Tile boxes are
fixed at build; there is no run-time box argument. Restricted observeds are not
exported. `global` operators (SSA, connected components, horizontal sums) stay
whole-domain. A `makearray` origin for a
whole-domain program (the RFC's open question 5) is not settled here.

#### Strip and expose: stripped constructs and standalone kernels

**Status.** Julia and Rust, under `compiler = native` and `interpreter` (issue
#543, RFC U6). Python implements `strip` and `stripped` under `native`,
`interpreter` and `jax`, and `compile_kernels` under `jax`; under the others it
raises `compiler_unavailable`. TypeScript and Go do not simulate
and register the three diagnostic codes only. No schema or format change: no
document gains a field. `CONFORMANCE_SPEC.md` §5.57 is the gate; its fixtures
are `tests/conformance/strip_and_expose/`.

A fast compiler refuses a continuous event, a discrete event, a symbolic
parameter update and an implicit equation (esm-spec §9.6.6
`unsupported_construct`; `CONFORMANCE_SPEC.md` §5.39). An external integrator
that runs those constructs itself — a nested solve, an index-1 DAE, a step-end
event, a step map — asks the build to remove them and hand them back
(**strip**), and compiles the expressions it needs as kernels sharing the
right-hand side's ABI (**expose**). The compiler exposes; the caller runs.

##### The surface

| Canonical | Julia | Rust | Python |
|---|---|---|---|
| strip | `esm_problem(…; strip = ())`, a collection of `Symbol`s or strings | `ProblemOptions::strip: StripSet` (default empty) | `esm_problem(…, strip=())`, an iterable of strings |
| the classes | `:continuous_events`, `:discrete_events`, `:parameter_updates`, `:algebraic`, `:initialization` | `StripSet::CONTINUOUS_EVENTS`, `DISCRETE_EVENTS`, `PARAMETER_UPDATES`, `ALGEBRAIC`, `INITIALIZATION` (`\|`-combinable; `StripSet::parse(&str)`) | `"continuous_events"`, `"discrete_events"`, `"parameter_updates"`, `"algebraic"`, `"initialization"` |
| stripped object | `stripped(prob) -> StrippedConstructs` | `stripped(&prob) -> &StrippedConstructs` | `stripped(prob) -> StrippedConstructs` |
| canonical JSON | `canonical_json(s::StrippedConstructs) -> String` | `StrippedConstructs::canonical_json(&self) -> String` | `StrippedConstructs.canonical_json() -> str` |
| anything removed? | `is_stripped(prob) -> Bool` | `EsmProblem::is_stripped(&self) -> bool` | `is_stripped(prob) -> bool` |
| compile | `compile_kernels(prob, specs) -> KernelSet` | `compile_kernels(&prob, &[KernelSpec]) -> Result<KernelSet, SimulateError>` | `compile_kernels(prob, specs) -> KernelSet` |
| a spec | a `Dict` or a JSON string per spec; `specs` a vector of them, or one JSON array string | `KernelSpec::from_json(&serde_json::Value) -> Result<KernelSpec, SimulateError>` | a mapping or a JSON string per spec; `specs` a list of them, or one JSON array string |
| a kernel | `ks["name"] -> Kernel` | `KernelSet::get(&self, &str) -> Option<&Kernel>` | `ks["name"] -> Kernel`; a `KernelSet` is a mapping |
| shared layouts | `state_layout(ks)`, `z_layout(ks)` `-> Vector{StateBlock}` | `KernelSet::state_layout(&self)`, `z_layout(&self) -> &[StateBlock]` | `ks.state_layout`, `ks.z_layout` |
| shared inputs | `parameters(ks)`, `parameter_vector(ks, overrides)`, `forcing_slots(ks)`, `default_forcing_set(ks)` | `KernelSet::parameters`, `parameter_vector`, `forcing_slots`, `default_forcing` | `ks.parameters`, `parameter_vector(ks, overrides)`, `ks.forcing_slots`, `default_forcing_set(ks)` |
| workspace | `kernel_workspace(k)` | `Kernel::new_workspace(&self) -> KernelWorkspace` | — |
| evaluate | `kernel!(out, k, ws, u, z, p, t, dt, fs) -> out` | `Kernel::eval_into(&self, u, z, p, t, dt, forcing: &ForcingSet, out, ws) -> Result<(), RhsError>` | `kernel(u, z, p, t, dt, fs) -> out` |
| output layout | `kernel_layout(k) -> Vector{KernelBlock}`, `length(k)` | `Kernel::layout(&self) -> &[KernelBlock]`, `Kernel::len(&self)` | `kernel_layout(k) -> tuple[KernelBlock, ...]` |

`KernelBlock` is `(label, offset, shape)`: the output's label (below), the
offset of its first element (0-based in Rust and Python, 1-based in Julia) and its shape
(empty for a scalar). `KernelSet`, `Kernel`, `KernelSpec`, `KernelBlock`,
`StripSet` and `StrippedConstructs` are exported (Rust: re-exported at the crate
root; Python has no `KernelSpec` and no `StripSet`). `KernelSet`, `Kernel` and `KernelSpec` are `Send + Sync + Clone` in Rust;
`KernelWorkspace` is `Send` and not `Sync`, as `RhsWorkspace` is.

##### The five classes (normative)

`strip` is a set drawn from five classes. Empty is the default and changes
nothing; an unknown class name, and `wiener`, are an argument error. The build
removes, for each requested class, every construct of that class from what it
lowers. It removes them from the same flattened system the right-hand side is
built from, after template expansion and discretization, so every construct a
build would otherwise refuse is either removed or still refused.

- **`continuous_events`** — every `continuous_events` entry: on a top-level
  model, on an inline subsystem at any depth, on a reaction system, and every
  `coupling` entry of `type: "event"` with `event_type: "continuous"`.
- **`discrete_events`** — the same four places, for `discrete_events` and
  `event_type: "discrete"`.
- **`parameter_updates`** — every parameter whose `update` holds a rule of kind
  `schedule`, `condition` or `crossing` whose value form is `expression`. The
  parameter loses its `update` and becomes an ordinary parameter, read from `p`
  at every call and never folded; its declared `default` is its value. A
  parameter any of whose stripped rules is `crossing` is stripped only when
  `continuous_events` is also requested (a crossing is a continuous event); with
  `parameter_updates` alone it is refused as before. `from` and `handler` rules
  stay on the forcing seam and are never stripped.
- **`algebraic`** — every implicit equation: an equation whose left-hand side is
  an expression rather than an unknown (bare, indexed, or under `D`), or a
  number. `D(a + b) ~ 3`, a time derivative of an expression, is a misspelled
  equation rather than a residual and stays refused; so does an `ic` of an
  expression. The unknowns those equations constrain that are neither ODE
  states nor observed (`algebraic_unknowns`, esm-spec §6.3.1, restricted to
  the unknowns a stripped equation reads) leave the state layout `u` and form
  the layout `z`. An observed that reads a `z` unknown stays an observed and
  reads it as an input.
- **`initialization`** *(esm 2.5.0)* — the truly implicit part of the
  initialization system (esm-spec §11.4.3): the equations that must be solved
  simultaneously, or that are not explicit in their unknown. The explicit
  initial conditions and the triangular part are still evaluated by the
  build. Each starting value of the removed part is left at its starting point
  (the supplied value of an algebraic unknown, else its `guesses` entry, else
  its declared default) in the Problem's initial state, for the caller to
  solve from.

Classification is unchanged: `ode_states`, `observed_unknowns` and
`algebraic_unknowns` are properties of the model, not of the build. Wiener noise
is never strippable and always refused. A Problem from which at least one
construct was removed is **stripped**: `solve` and `init` on it raise
`stripped_problem_not_solvable`, naming the classes. A Problem built with
`strip` from which nothing was removed is not stripped and solves as it would
without `strip`.

##### The stripped object (normative)

`stripped(prob)` returns the removed constructs as one object, whose canonical
JSON (`canonical_json`) is **compact** (`,` and `:` separators, no spaces),
UTF-8, with **every object's keys in ascending byte order** and numbers in the
§5.5.3.1 canonical format of `CONFORMANCE_SPEC.md`. Three bindings produce it
byte for byte. It has exactly these keys:

```json
{"algebraic":{"residuals":[…],"unknowns":[…],"z0":[…],"z_layout":{…}},
 "events":[…],"initialization":{"residuals":[…],"unknowns":[…],"x0":[…]},
 "parameter_updates":[…],"strip":[…]}
```

- **`strip`** — the requested classes, ascending.
- **`events`** — one object per removed event, of the requested event
  classes: `{"id", "origin", "kind", …}` and then the authored event's own
  members — `name`, `conditions`, `trigger`, `affects`, `affect_neg`,
  `root_find`, `reinitialize`, `description`, each present when the authored
  event has it, except that a default is omitted (`root_find: "left"`,
  `reinitialize: false`, a trigger's `initial_offset: 0`) and `affects` is
  always present — with every variable reference in them, including an
  affect's `lhs`, flattened and fully qualified (esm-spec §10.7) exactly as
  `flatten` qualifies an equation of the same component. `kind` is
  `"continuous"` or `"discrete"`. A coupling-level event drops `type` and
  `event_type` and keeps the rest.
- **`origin`** — the provenance form of `esm-libraries-spec.md` §4.7.5:
  `{"component": "<dotted path>"}` (the model, subsystem or reaction system
  that declared it, a `{ref}`-mounted subsystem included) or
  `{"coupling": k}` (`k` the 0-based index of the coupling entry after
  `coupling_import` expansion; an event edge a coupling library brings in is a
  coupling-level event like an inline one, refused and stripped alike).
- **`id`** — the name a kernel spec refers to the event by:
  `<prefix>.<name>` for a named event and `<prefix>.<kind>_event[j]` for an
  unnamed one, `j` its 1-based position among that origin's events of that
  kind; `<prefix>` is the component path, or `coupling[k]`.
- **`parameter_updates`** — `{"parameter", "origin", "rules"}` per stripped
  parameter: its flattened name, the component that declared it, and its
  update rules as a list (a single-rule `update` is a one-element list), each
  rule verbatim with its expressions flattened and qualified.
- **`algebraic`** — `unknowns`: the `z` unknowns in `z` layout order;
  `z_layout`: name → `{"base", "shape"}`, `base` the 1-based offset of the
  block's first element in `z` and `shape` its extents (`[]` for a scalar);
  `z0`: the warm start of every `z` element for the caller's consistent
  initialization, in `z` order. The build does not solve the stripped
  algebraic equations at `t0`, so `z0` is the element's explicit `ic` value,
  else the caller's `u0` entry, else its `guesses` entry, else its declared
  default (a `u0` entry of an algebraic unknown is a starting guess, esm-spec
  §11.4.3); `residuals`: one
  `{"id", "origin", "shape", "expr"}` per stripped implicit equation, `expr`
  the residual `{"op": "-", "args": [lhs, rhs]}` of the flattened equation
  exactly (`g = lhs − rhs`, never simplified), `shape` its extents, `origin`
  the origin of the equation's first contribution (§4.7.5), and `id`
  `<prefix>.residual[j]`, `j` 1-based over that origin's implicit equations in
  flattened order. An `algebraic` that was not requested, or removed nothing,
  is `{"residuals":[],"unknowns":[],"z0":[],"z_layout":{}}`.
- **`initialization`** *(esm 2.5.0)* — the removed implicit part of the
  initialization system: `unknowns`, its starting values as element names
  (`M.x`, `F.u[2]`) in flattened order; `x0`, the starting point of each
  (supplied value of an algebraic unknown, else `guesses` entry, else
  default), in the same order; `residuals`, one `{"id", "origin", "shape",
  "expr"}` per removed equation, `expr` the residual
  `{"op": "-", "args": [lhs, rhs]}` with its `ic` terms kept, and `id`
  `<prefix>.initialization[j]`. Not requested, or nothing removed, it is
  `{"residuals":[],"unknowns":[],"x0":[]}`.

**Order is deterministic.** Events are listed by origin — the models in
document order, each followed by its inline subsystems in declaration order,
depth first; then the reaction systems likewise; then the coupling entries in
order — and within an origin continuous before discrete, each in declaration
order. Parameter updates and residuals are in flattened order.

**Layouts.** `u` is the Problem's state layout with the `z` unknowns removed,
and `z` is the layout of the `z` unknowns, both by the rule `state_layout`
follows ("The public right-hand side"): 0-d variables by sorted name, then
arrays by sorted name, each block column-major.

##### Kernel specs (normative)

A spec is JSON, so a caller can store it and golden it:

```json
{"name": "geometry_source", "dt_params": ["Geometry.dt"],
 "outputs": [{"assign": "Geometry.H", "from": "Geometry.H_out_source"}]}
```

`name` is the kernel's name, unique within the call. `dt_params` (optional,
default empty) lists scalar parameters that read the kernel's `dt` argument.
`outputs` is a list, each entry exactly one of:

| Output | Value | Shape | Label |
|---|---|---|---|
| `{"observed": name}` | the observed's (or any unknown's or parameter's) value | its shape | `name` |
| `{"expr": <AST>}` | an expression over flattened names | below | `out[k]` |
| `{"residual": id}` | a stripped residual `g(u, z)` | the residual's | `id` |
| `{"condition": id, "index": k}` | a continuous event's `conditions[k]` (1-based; default 1), or a discrete event's `condition` trigger as 1 (true) or 0 (false) | its shape | `<id>.condition[k]` |
| `{"update": parameter, "index": k}` | the parameter's new value under its `k`-th stripped rule (1-based; may be omitted when it has one) | the parameter's | `parameter` |
| `{"affect": id, "negative": false}` | the event's post-event state; `negative: true` takes a continuous event's `affect_neg` | full `u` length | — |
| `{"assign": unknown, "from": name or AST}` | a step map | full `u` length | — |

Any output may carry `"label"` to override the default label; `k` in `out[k]`
is the output's 1-based position in the spec. An `index` that is not an
integer `>= 1` is `kernel_output_unresolved`. An `expr` output's shape is the
output shape of a top-level `faq` (each output range `{"from": <index set>}`),
the declared shape of a bare variable name, and otherwise the shape its operands
align to (esm-spec §4.3.4), a scalar when every operand is one.

- **Concatenation.** `out` holds the outputs in spec order, each column-major.
  `kernel_layout(k)` lists one block per output.
- **Map outputs.** `assign` and `affect` produce a whole `u`: unassigned
  elements copy the input `u`, assigned blocks take the new value. Every source
  is evaluated on the input `(u, z, p, t, dt)` before anything is written, so
  several `assign` entries in one spec, and the affects of one event, are
  simultaneous and independent of their order. A target is an unknown of the
  `u` layout, and the source has its shape. A map spec has map outputs only;
  its layout is `state_layout(ks)`.
- **`Pre`.** In an affect, an update or an expression, `Pre(x)` reads the
  input `x`. A bare read, in an affect's right-hand side, of a variable that the
  same event also assigns is refused with `affect_reads_post_value`: it names
  the post-event value, which makes the affect an implicit system. A parameter
  update's bare read of its own parameter is its input value.
- **Step limits** are ordinary `observed` or `expr` outputs. A per-cell limit
  stays per cell; the caller reduces it.
- **`rhs`** is a reserved name: a spec `{"name": "rhs"}` with no outputs is
  the stripped right-hand side, `out = du` over `u` (each state with no `D`
  equation `0`). A spec named `rhs` with outputs is `kernel_output_unresolved`.

##### The kernel ABI (normative)

```
kernel!(out, k, ws, u, z, p, t, dt, fs)          # Julia
k.eval_into(u, z, p, t, dt, &fs, out, &mut ws)   // Rust
out = k(u, z, p, t, dt, fs)                      # Python
```

- `u` — the `u` layout above, length `n_states(ks)`; `z` — the `z` layout,
  empty when nothing algebraic was stripped.
- `p` — the dense parameter vector of `parameters(ks)`: the stripped
  right-hand side's scalar parameters by flattened name in ascending byte order
  (a stripped parameter update's parameter is an ordinary entry).
  `parameter_vector(ks, overrides)` builds it, strictly, as `parameter_vector`
  does for a program. One `p` serves every kernel of a set; a kernel ignores
  the entry of each of its own `dt_params` and reads `dt` there instead.
- `fs` — a forcing set for `forcing_slots(ks)`, which are the stripped
  right-hand side's ("Forcing sets" above); `default_forcing_set(ks)` holds the
  Problem's forcing.
- `t`, `dt` — `f64`. A parameter named in a spec's `dt_params` reads `dt`;
  nothing else does. `dt` is live: the same kernel answers a new `dt` without
  a rebuild.
- `out` — length `length(k)`. Written in full.

Every kernel is a program in the sense of "The public right-hand side", and
that section's semantics apply unchanged: built once and immutable, a
workspace per concurrent caller, pure, bitwise reproducible across threads and
workspaces, allocation-free after warm-up, no internal threads, faults returned
as values (`RhsError` in Rust, `TreeWalkError` in Julia), and length errors
naming the argument (`"u"`, `"z"`, `"p"`, `"out"`). For Python that section's
rules for a compiler without workspaces hold. The kernel names are
flattened names on every route.

##### Refusals (normative)

| Code | Raised by | Meaning |
|---|---|---|
| `stripped_problem_not_solvable` | `solve`, `init` | The Problem is stripped. Names the removed classes. |
| `kernel_output_unresolved` | `compile_kernels` | An output, `dt_params` entry or target does not resolve (see esm-spec §9.6.6). Names the kernel and the output. |
| `affect_reads_post_value` | `compile_kernels` | An affect reads, bare, a variable its event assigns. Names the event and the variable. |
| `compiler_unavailable` | `esm_problem`, `compile_kernels` | `strip` under `mtk`, `sympy` or `xla`; `compile_kernels` in Python under any compiler but `jax`. |
| `compiler_refused_rule` | `compile_kernels` | Under `native` or `jax`, a kernel rule the compiled tiers cannot express, as for any rule (§2.5.10 of esm-libraries-spec); never a fallback. |

##### Compilers

`strip` serves `native`, `interpreter` and `jax`, and `compile_kernels` the first
two in Julia and Rust and `jax` in Python. Kernels obey the
Problem's compiler: under `native` they are lowered to the same tape (Rust) or
generated code (Julia) as the right-hand side, under `jax` to the same array
program, and refuse what it refuses.
`mtk` runs events and implicit equations itself and refuses `strip` with
`compiler_unavailable`, as do `sympy` and `xla`.

**Not here.** Root-finding, Newton iterations, index analysis and event
scheduling are the caller's; a binding never runs a stripped construct.
Wiener noise. A structural matching of residuals to `z` blocks (the RFC's open
question 2), affects exposed as small algebraic systems (open question 1) and a
derived-document form of a kernel spec (open question 5) are not settled here.
Range-restricted kernels (tiles and lanes) and kernels of the `xla` compiler are
future work.

#### Declared precision and external RHS evaluation

All five bindings expose `precision_source(document, variable)` (Go
`PrecisionSource`, TypeScript `precisionSource`). Omitting the variable
queries the document default. Rust returns `PrecisionSource::Declared(p)` or
`PrecisionSource::Unspecified`; the other bindings return the declared
spelling or `"unspecified"`.

Rust's `rhs_program_with_options(file, tspan, problem_options, rhs_options)`
selects working precision for unspecified variables using
`RhsOptions::unspecified_evaluation`. The ordinary
`rhs_program(prob)` uses the built-in binary64 default. The program reports
`precision_sources()` and `state_precisions()` in flat `u` order.
`eval_into` serves both binary64 and binary32 state storage, with the latter
requiring binary32 working precision for every writable state slot.
External integrators can serialize the versioned Rust `PrecisionRecord` with
`canonical_json()` for attachment to results.
Julia's `operator_ir(prob; unspecified_eltype = Float32)` requests binary32
for the selected StableHLO evaluation group. `emit_fragment` uses the IR's
resolved element type. A supplied `eltype` must agree with the IR. The native
`rhs_program` refuses this choice with `float32_unsupported`.

In Python a variable declared `"Float32"` is binary32 under `compiler = jax`, in
a solve, a program and a kernel alike; each slot and block of a program names its
`element_type`, and `state_type`, `aux_type` and `parameter_type` give the type of
the vectors. The working precision of an undeclared variable is the document's
`domain.element_type`, else binary64; there is no option of the call. Under
`native` and `interpreter`, which compute in binary64, a document with a binary32
state is refused with `float32_unsupported`.

`emit_fragment(ir; calls = :functions)`, the default, emits the operator once
per trace as a private function, and each template instance it references
once per argument shape, with a `func.call` at every use; template references
stay references in the emitted module. `calls = :inline` places each body at
its use.

### 5.9 Reference resolution

`build_reference_graph(model, model_name="", index_sets=<none>) -> ReferenceGraph`
and `resolve_references(document) -> {str: ReferenceGraph}`, raising
`ReferenceResolutionError`. All five bindings export both (TypeScript
`buildReferenceGraph` / `resolveReferences`, Go `BuildReferenceGraph` /
`ResolveReferences`). `resolve_references` takes a **loaded** document — the
output of `load_path` / `load_string` / `load_document`, or its JSON view — whose
`operator_imports` and `{ref}` mounts are already resolved, because an
imported file's `index_sets` reach the registry only at load (esm-spec §9.7.5) and
a raw file whose `faq` ranges name an imported axis would otherwise report it as
`E_REF_UNDECLARED_INDEX_SET`.

> **The split §8 items 10 and 17 closed.** All five bindings now take the
> document-scoped registry as an optional third argument to
> `build_reference_graph`, and all five name the error
> `ReferenceResolutionError`. Rust keeps
> `build_reference_graph_with_index_sets` and `ReferenceError` as deprecated
> aliases for one minor; they are the old spellings of the same function and
> the same type, not a second capability.

### 5.10 Reactions

`derive_odes(system) -> Model` and `stoichiometric_matrix(system) -> Matrix`
(rows = species, columns = reactions). All five, as of phase 6 — Go exported
neither, so two symbols that four bindings agreed on were `stable` with a hole
in exactly one column, which is the drift §2 and §3 exist to catch.

Rust and Go have an error channel on `derive_odes` (`DeriveError`, `error`).
**TypeScript alone returns a struct** from `stoichiometric_matrix` —
`{matrix, species, reactions}` — so TypeScript is the only binding where the row
and column labels are recoverable.

**Species ORDER is DECLARATION order, in both functions, in all five bindings**
— the order the document writes the `species` object's keys in. It is
observable: it is the ROW order of the stoichiometric matrix and the EQUATION
order of the derived model. Pinned cross-binding by
`tests/conformance/reactions/species_order.json` (README beside it), driven by a
test in each of the five bindings.

It was not harmonized before phase 6b, and nothing in `tests/` asserted it,
which is why five bindings had drifted into three different answers without a
single failure. Measured before the change:

| | `derive_odes` | `stoichiometric_matrix` |
|---|---|---|
| Julia | declaration | declaration |
| Python | declaration | declaration |
| TypeScript | declaration | declaration |
| Rust | declaration | **sorted by name** |
| Go | **sorted by name** | **sorted by name** |

Declaration order was canonical on both counts: it is the majority in both
columns, and it is what this section already said. Two bindings moved.

**The derived equations are one exact tree in all five bindings**, in
`derive_odes` and in `flatten` alike: esm-libraries-spec §4.6.2 fixes operand
order, how each coefficient is written (a loss of 1 is `-1 * rate`, an integral
coefficient an integer literal) and one n-ary `+` per species. Pinned
cross-binding by `tests/conformance/reactions/lowering_form.json`.

**Rust** dropped the sort in `stoichiometric_matrix` (`src/reactions.rs`) and in
its `parallel`-feature twin (`src/performance.rs`, which sorted to stay
consistent with it). The sort's stated justification was "so indices are
reproducible" — but `ReactionSystem.species` is an `IndexMap`, whose key
iteration is already deterministic AND already the authored order, so the sort
bought nothing the container had not already given and cost the agreement with
Rust's own `derive_odes`, which never sorted.

**Go** moved both functions, and this one was not free. `ReactionSystem.Species`
is a `map[string]Species` — a genuinely unordered Go map that has lost
declaration order by the time either function runs — so sorting really was Go's
only deterministic option *at that call site*. It was not Go's only option in
the package: `ESMFile.keyOrders` already records the authored JSON key order of
every object in the document, captured by `LoadString` before the template pass
re-marshals (Go's encoder writes map keys sorted, so the order has to be taken
from the text), and `flatten` has read species order from it all along via
`orderedKeys`. What was missing was a route from a bare `*ReactionSystem` back
to it. `ReactionSystem` now carries an unexported `speciesOrder []string` that
`LoadString` fills from `keyOrders`, and both functions iterate
`orderedKeys(system.Species, system.speciesOrder)`.

The field is unexported and untagged: it widens neither the API surface nor the
wire. `orderedKeys` falls back to sorted-name order for any species the recorded
order does not mention, so the two places with no authored order to prefer — a
`*ReactionSystem` built directly in code, and one reached through a subsystem
mount (held as `any` and decoded on demand) — keep the previous behaviour and
stay deterministic. That is the same fallback `ESMFile.declarationOrder` already
documents.

**A separate defect the new corpus caught on its first run.** TypeScript's
`derive_odes` ignored `constant: true`: a reservoir species was typed `unknown`
and given a `D(s, t) = 0` equation, where esm-spec §7.4 holds it fixed and the
other four bindings lower it to a `parameter` with no ODE. TypeScript's own
`flatten` path already did the right thing, and two of the other bindings'
comments cite TypeScript as doing it. Fixed in `src/reactions.ts`, and pinned by
the reservoir case in the corpus. This is a SEMANTIC divergence, not an ordering
one; it is recorded here because this corpus is what found it.

**Still open, deliberately out of scope of the ordering work:**

1. **The return SHAPE of `stoichiometric_matrix`.** TypeScript returns
   `{matrix, species, reactions}`; the other four return a bare matrix. So
   TypeScript is the only binding in which the row and column labels are
   recoverable at all — which is also why its corpus driver can make a stronger
   assertion than the other four (it compares the row labels directly, where
   they compare the matrix and infer the order from it). Harmonizing this is a
   `stable` return-type change and therefore major-or-aliased under §10.
2. **A non-reservoir species with no net contribution from any reaction.** Rust
   and Go emit no equation for it; TypeScript emits `D(s, t) = 0`. Not exercised
   by the corpus (its only zero-contribution species is also a reservoir) and
   not measured in Julia or Python.

---

## 6. The full stable surface

Generated from `api-surface.json` by `scripts/gen-api-surface.py`; **do not
hand-edit between the markers** — the generator rewrites the block, and
`scripts/extract-api-surface.py --check` fails when it is stale. `–` means the
binding does not export the symbol; check §3's capability profiles before
reading that as a gap.

<!-- BEGIN GENERATED: stable-surface -->

#### Exported by all five format bindings

| Canonical | Kind | Julia | TS | Python | Rust | Go |
|---|---|---|---|---|---|---|
| `add_coupling` | function | `add_coupling` | `addCoupling` | `add_coupling` / `add_coupling_to_file` | `add_coupling` | `AddCoupling` |
| `add_equation` | function | `add_equation` | `addEquation` | `add_equation` / `add_equation_to_model` | `add_equation` | `AddEquation` |
| `add_reaction` | function | `add_reaction` | `addReaction` | `add_reaction` / `add_reaction_to_system` | `add_reaction` | `AddReaction` |
| `add_species` | function | `add_species` | `addSpecies` | `add_species` / `add_species_to_system` | `add_species` | `AddSpecies` |
| `add_variable` | function | `add_variable` | `addVariable` | `add_variable` / `add_variable_to_model` | `add_variable` | `AddVariable` |
| `algebraic_unknowns` | function | `algebraic_unknowns` | `algebraicUnknowns` | `algebraic_unknowns` | `algebraic_unknowns` | `AlgebraicUnknowns` |
| `brownian_parameters` | function | `brownian_parameters` | `brownianParameters` | `brownian_parameters` | `brownian_parameters` | `BrownianParameters` |
| `build_reference_graph` | function | `build_reference_graph` | `buildReferenceGraph` | `build_reference_graph` | `build_reference_graph` / `build_reference_graph_with_index_sets` | `BuildReferenceGraph` |
| `can_migrate` | function | `can_migrate` | `canMigrate` | `can_migrate` | `can_migrate` | `CanMigrate` |
| `canonicalize_document` | function | `canonicalize_document` | `canonicalizeDocument` | `canonicalize_document` | `canonicalize_document` | `CanonicalizeDocument` |
| `component_node` | type | `ComponentNode` | `ComponentNode` | `ComponentNode` | `ComponentNode` | `ComponentNode` |
| `constant_parameters` | function | `constant_parameters` | `constantParameters` | `constant_parameters` | `constant_parameters` | `ConstantParameters` |
| `contribution` | type | `Contribution` | `Contribution` | `Contribution` | `Contribution` | `Contribution` |
| `coupling_edge` | type | `CouplingEdge` | `CouplingEdge` | `CouplingEdge` | `CouplingEdge` | `CouplingEdge` |
| `declared_system_kind` | function | `declared_system_kind` | `declaredSystemKind` | `declared_system_kind` | `declared_system_kind` | `DeclaredSystemKind` |
| `dependency_edge` | type | `DependencyEdge` | `DependencyEdge` | `DependencyEdge` | `DependencyEdge` | `DependencyEdge` |
| `deprecated_records_per_sample_sites` | function | `deprecated_records_per_sample_sites` | `deprecatedRecordsPerSampleSites` | `deprecated_records_per_sample_sites` | `deprecated_records_per_sample_sites` | `DeprecatedRecordsPerSampleSites` |
| `derive_odes` | function | `derive_odes` | `deriveODEs` / `deriveOdes` | `derive_odes` | `derive_odes` | `DeriveODEs` |
| `discrete_parameters` | function | `discrete_parameters` | `discreteParameters` | `discrete_parameters` | `discrete_parameters` | `DiscreteParameters` |
| `effective_system_kind` | function | `effective_system_kind` | `effectiveSystemKind` | `effective_system_kind` | `effective_system_kind` | `EffectiveSystemKind` |
| `enum_lowering_error` | error | `EnumLoweringError` | `EnumLoweringError` | `EnumLoweringError` | `EnumLoweringError` | `EnumLoweringError` |
| `expression_names` | function | `expression_names` | `expressionNames` | `expression_names` | `expression_names` | `ExpressionNames` |
| `flatten` | function | `flatten` | `flatten` | `flatten` | `flatten` | `Flatten` |
| `flatten_metadata` | type | `FlattenMetadata` | `FlattenMetadata` | `FlattenMetadata` | `FlattenMetadata` | `FlattenMetadata` |
| `flattened_system` | type | `FlattenedSystem` | `FlattenedSystem` | `FlattenedSystem` | `FlattenedSystem` | `FlattenedSystem` |
| `free_variables` | function | `free_variables` | `freeVariables` | `free_variables` | `free_variables` | `FreeVariables` |
| `graph` | type | `Graph` | `Graph` | `Graph` | `Graph` | `Graph` |
| `is_ode_state` | function | `is_ode_state` | `isOdeState` | `is_ode_state` | `is_ode_state` | `IsODEState` |
| `library_version` | constant | `LIBRARY_VERSION` | `LIBRARY_VERSION` | `LIBRARY_VERSION` | `LIBRARY_VERSION` | `LibraryVersion` |
| `load_document` | function | `load_document` | `loadDocument` | `load_document` | `load_document` | `LoadDocument` |
| `load_path` | function | `load_path` | `loadPath` | `load_path` | `load_path` | `LoadPath` |
| `load_string` | function | `load_string` | `loadString` | `load_string` | `load_string` | `LoadString` |
| `lower_enums` | function | `lower_enums` / `lower_enums!` | `lowerEnums` | `lower_enums` | `lower_enums` | `LowerEnums` |
| `migrate` | function | `migrate` | `migrate` | `migrate` | `migrate` | `Migrate` |
| `migration_error` | error | `MigrationError` | `MigrationError` | `MigrationError` | `MigrationError` | `MigrationError` |
| `observed_unknowns` | function | `observed_unknowns` | `observedUnknowns` | `observed_unknowns` | `observed_unknowns` | `ObservedUnknowns` |
| `ode_states` | function | `ode_states` | `odeStates` | `ode_states` | `ode_states` | `ODEStates` |
| `parse_document` | function | `parse_document` | `parseDocument` | `parse_document` | `parse_document` | `ParseDocument` |
| `parse_markdown` | function | `parse_markdown` | `parseMarkdown` | `parse_markdown` | `parse_markdown` | `ParseMarkdown` |
| `parse_math` | function | `parse_math` | `parseMath` | `parse_math` | `parse_math` | `ParseMath` |
| `parse_typst` | function | `parse_typst` | `parseTypst` | `parse_typst` | `parse_typst` | `ParseTypst` |
| `precision_source` | function | `precision_source` | `precisionSource` | `precision_source` | `precision_source` | `PrecisionSource` |
| `print_document` | function | `print_document` | `printDocument` | `print_document` | `print_document` | `PrintDocument` |
| `print_markdown` | function | `print_markdown` | `printMarkdown` | `print_markdown` | `print_markdown` | `PrintMarkdown` |
| `print_math` | function | `print_math` | `printMath` | `print_math` | `print_math` | `PrintMath` |
| `print_typst` | function | `print_typst` | `printTypst` | `print_typst` | `print_typst` | `PrintTypst` |
| `reference_edge` | type | `ReferenceEdge` | `ReferenceEdge` | `ReferenceEdge` | `ReferenceEdge` | `ReferenceEdge` |
| `reference_graph` | type | `ReferenceGraph` | `ReferenceGraph` | `ReferenceGraph` | `ReferenceGraph` | `ReferenceGraph` |
| `reference_resolution_error` | error | `ReferenceResolutionError` | `ReferenceResolutionError` | `ReferenceResolutionError` | `ReferenceError` / `ReferenceResolutionError` | `ReferenceResolutionError` |
| `reference_vertex` | type | `ReferenceVertex` | `ReferenceVertex` | `ReferenceVertex` | `ReferenceVertex` | `ReferenceVertex` |
| `reject_solver_external_pre_v13` | function | `reject_solver_external_pre_v13` | `rejectSolverExternalPreV13` | `reject_solver_external_pre_v13` | `reject_solver_external_pre_v13` | `RejectSolverExternalPreV13` |
| `reject_solver_pre_v11` | function | `reject_solver_pre_v11` | `rejectSolverPreV11` | `reject_solver_pre_v11` | `reject_solver_pre_v11` | `RejectSolverPreV11` |
| `reject_solver_time_span_pre_v13` | function | `reject_solver_time_span_pre_v13` | `rejectSolverTimeSpanPreV13` | `reject_solver_time_span_pre_v13` | `reject_solver_time_span_pre_v13` | `RejectSolverTimeSpanPreV13` |
| `reject_template_imports_pre_v08` | function | `reject_template_imports_pre_v08` | `rejectTemplateImportsPreV08` | `reject_template_imports_pre_v08` | `reject_template_imports_pre_v08` | `RejectTemplateImportsPreV08` |
| `remove_coupling` | function | `remove_coupling` | `removeCoupling` | `remove_coupling` / `remove_coupling_from_file` | `remove_coupling` | `RemoveCoupling` |
| `remove_reaction` | function | `remove_reaction` | `removeReaction` | `remove_reaction` / `remove_reaction_from_system` | `remove_reaction` | `RemoveReaction` |
| `remove_species` | function | `remove_species` | `removeSpecies` | `remove_species` / `remove_species_from_system` | `remove_species` | `RemoveSpecies` |
| `remove_variable` | function | `remove_variable` | `removeVariable` | `remove_variable` / `remove_variable_from_model` | `remove_variable` | `RemoveVariable` |
| `resolve_references` | function | `resolve_references` | `resolveReferences` | `resolve_references` | `resolve_references` | `ResolveReferences` |
| `resolve_subsystem_refs` | function | `resolve_subsystem_refs!` | `resolveSubsystemRefs` | `resolve_subsystem_refs` | `resolve_subsystem_refs` | `ResolveSubsystemRefs` |
| `resolve_time_span` | function | `resolve_time_span` | `resolveTimeSpan` | `resolve_time_span` | `resolve_time_span` | `ResolveTimeSpan` |
| `sampled_parameters` | function | `sampled_parameters` | `sampledParameters` | `sampled_parameters` | `sampled_parameters` | `SampledParameters` |
| `schema_version` | constant | `SCHEMA_VERSION` | `SCHEMA_VERSION` | `SCHEMA_VERSION` | `SCHEMA_VERSION` | `SchemaVersion` |
| `simplify` | function | `simplify` | `simplify` | `simplify` | `simplify` | `Simplify` |
| `solver_external_location` | function | `solver_external_location` | `solverExternalLocation` | `solver_external_location` | `solver_external_location` | `SolverExternalLocation` |
| `stoichiometric_matrix` | function | `stoichiometric_matrix` | `stoichiometricMatrix` | `stoichiometric_matrix` | `stoichiometric_matrix` | `StoichiometricMatrix` |
| `substitute` | function | `substitute` | `substitute` | `substitute` | `substitute` | `Substitute` |
| `supported_migration_targets` | function | `supported_migration_targets` | `getSupportedMigrationTargets` / `supportedMigrationTargets` | `supported_migration_targets` | `get_supported_migration_targets` / `supported_migration_targets` | `SupportedMigrationTargets` |
| `system_kind` | function | `system_kind` | `systemKind` | `system_kind` | `system_kind` | `SystemKind` |
| `term_origin` | type | `TermOrigin` | `TermOrigin` | `TermOrigin` | `TermOrigin` | `TermOrigin` |
| `to_dot` | function | `to_dot` | `toDot` | `to_dot` | `to_dot` | `ToDOT` |
| `to_json` | function | `to_json` | `toJson` | `to_json` | `to_json` | `ToJSON` |
| `to_json_compact` | function | `to_json_compact` | `toJsonCompact` | `to_json_compact` | `to_json_compact` | `ToJSONCompact` |
| `to_json_graph` | function | `to_json_graph` | `toJsonGraph` | `to_json_graph` | `to_json_graph` | `ToJSONGraph` |
| `to_mermaid` | function | `to_mermaid` | `toMermaid` | `to_mermaid` | `to_mermaid` | `ToMermaid` |
| `unit_warning` | type | `UnitWarning` | `UnitWarning` | `UnitWarning` | `UnitWarning` | `UnitWarning` |
| `validate` | function | `validate` | `validate` | `validate` | `validate` | `Validate` |
| `validate_text` | function | `validate_text` | `validateText` | `validate_text` | `validate_complete` / `validate_text` | `ValidateText` |
| `validation_result` | type | `ValidationResult` | `ValidationResult` | `ValidationResult` | `ValidationResult` | `ValidationResult` |
| `validation_warning` | type | `ValidationWarning` | `ValidationWarning` | `ValidationWarning` | `ValidationWarning` | `ValidationWarning` |
| `variable_node` | type | `VariableNode` | `VariableNode` | `VariableNode` | `VariableNode` | `VariableNode` |
| `write_path` | function | `write_path` | `writePath` | `write_path` | `write_path` | `WritePath` |

#### Exported by four of the five

| Canonical | Kind | Julia | TS | Python | Rust | Go |
|---|---|---|---|---|---|---|
| `add_continuous_event` | function | `add_continuous_event` | `addContinuousEvent` | `add_continuous_event` / `add_continuous_event_to_model` | – | `AddContinuousEvent` |
| `add_discrete_event` | function | `add_discrete_event` | `addDiscreteEvent` | `add_discrete_event` / `add_discrete_event_to_model` | – | `AddDiscreteEvent` |
| `affect_equation` | type | `AffectEquation` | – | `AffectEquation` | `AffectEquation` | `AffectEquation` |
| `canonical_json` | function | `canonical_json` | `canonicalJson` | – | `canonical_json` | `CanonicalJSON` |
| `canonicalize` | function | `canonicalize` | `canonicalize` | – | `canonicalize` | `Canonicalize` |
| `component_graph` | function | `component_graph` | `componentGraph` | `component_graph` | `component_graph` | – |
| `compose` | function | `compose` | `compose` | – | `compose` | `Compose` |
| `conflicting_derivative_error` | error | `ConflictingDerivativeError` | `ConflictingDerivativeError` | `ConflictingDerivativeError` | – | `ConflictingDerivativeError` |
| `contains` | function | – | `contains` | `contains` | `contains` | `Contains` |
| `continuous_event` | type | `ContinuousEvent` | – | `ContinuousEvent` | `ContinuousEvent` | `ContinuousEvent` |
| `couple_additive_no_tendency_error` | error | `CoupleAdditiveNoTendencyError` | `CoupleAdditiveNoTendencyError` | `CoupleAdditiveNoTendencyError` | – | `CoupleAdditiveNoTendencyError` |
| `couple_multiplicative_no_tendency_error` | error | `CoupleMultiplicativeNoTendencyError` | `CoupleMultiplicativeNoTendencyError` | `CoupleMultiplicativeNoTendencyError` | – | `CoupleMultiplicativeNoTendencyError` |
| `couple_replacement_not_algebraic_error` | error | `CoupleReplacementNotAlgebraicError` | `CoupleReplacementNotAlgebraicError` | `CoupleReplacementNotAlgebraicError` | – | `CoupleReplacementNotAlgebraicError` |
| `coupling_entry` | type | `CouplingEntry` | – | `CouplingEntry` | `CouplingEntry` | `CouplingEntry` |
| `data_source` | type | `DataSource` | – | `DataSource` | `DataSource` | `DataSource` |
| `data_source_binding` | type | `DataSourceBinding` | – | `DataSourceBinding` | `DataSourceBinding` | `DataSourceBinding` |
| `data_source_determinism` | type | `DataSourceDeterminism` | – | `DataSourceDeterminism` | `DataSourceDeterminism` | `DataSourceDeterminism` |
| `data_source_location` | type | `DataSourceLocation` | – | `DataSourceLocation` | `DataSourceLocation` | `DataSourceLocation` |
| `data_source_temporal` | type | `DataSourceTemporal` | – | `DataSourceTemporal` | `DataSourceTemporal` | `DataSourceTemporal` |
| `dimension_promotion_error` | error | `DimensionPromotionError` | `DimensionPromotionError` | `DimensionPromotionError` | – | `DimensionPromotionError` |
| `discrete_event` | type | `DiscreteEvent` | – | `DiscreteEvent` | `DiscreteEvent` | `DiscreteEvent` |
| `discrete_event_trigger` | type | `DiscreteEventTrigger` | – | `DiscreteEventTrigger` | `DiscreteEventTrigger` | `DiscreteEventTrigger` |
| `distribution` | type | `Distribution` | – | `Distribution` | `Distribution` | `Distribution` |
| `document_format` | type | – | `DocumentFormat` | `DocumentFormat` | `DocumentFormat` | `DocumentFormat` |
| `domain` | type | `Domain` | – | `Domain` | `Domain` | `Domain` |
| `edge_kind` | type | – | `EdgeKind` | `EdgeKind` | `EdgeKind` | `EdgeKind` |
| `equation` | type | `Equation` | – | `Equation` | `Equation` | `Equation` |
| `error_codes` | constant | `ERROR_CODES` | `ERROR_CODES` | `ERROR_CODES` | `ERROR_CODES` | – |
| `esm_file` | type | `EsmFile` | – | `EsmFile` | `EsmFile` | `ESMFile` |
| `expand_coupling_imports` | function | `expand_coupling_imports` | `expandCouplingImports` | `expand_coupling_imports` | `expand_coupling_imports` | – |
| `expression_graph` | function | `expression_graph` | `expressionGraph` | `expression_graph` | `expression_graph` | – |
| `expression_template_error` | error | `ExpressionTemplateError` | `ExpressionTemplateError` | `ExpressionTemplateError` | – | `ExpressionTemplateError` |
| `extract` | function | `extract` | `extract` | `extract` / `extract_component_from_file` | – | `Extract` |
| `flatten_error` | error | `FlattenError` | `FlattenError` | `FlattenError` | `FlattenError` | – |
| `functional_update` | type | `FunctionalUpdate` | – | `FunctionalUpdate` | `FunctionalUpdate` | `FunctionalUpdate` |
| `loader_field` | type | – | `LoaderField` | `LoaderField` | `LoaderField` | `LoaderField` |
| `lower_expression_templates` | function | `lower_expression_templates` | `lowerExpressionTemplates` | `lower_expression_templates` | – | `LowerExpressionTemplates` |
| `metadata` | type | `Metadata` | – | `Metadata` | `Metadata` | `Metadata` |
| `model` | type | `Model` | – | `Model` | `Model` | `Model` |
| `model_variable` | type | `ModelVariable` | – | `ModelVariable` | `ModelVariable` | `ModelVariable` |
| `observed_definitions` | function | `observed_definitions` | `observedDefinitions` | `observed_definitions` | `observed_definitions` | – |
| `operator_compose_ambiguous_bare_name_error` | error | `OperatorComposeAmbiguousBareNameError` | `OperatorComposeAmbiguousBareNameError` | `OperatorComposeAmbiguousBareNameError` | – | `OperatorComposeAmbiguousBareNameError` |
| `operator_compose_no_merge_error` | error | `OperatorComposeNoMergeError` | `OperatorComposeNoMergeError` | `OperatorComposeNoMergeError` | – | `OperatorComposeNoMergeError` |
| `operator_compose_require_match_error` | error | `OperatorComposeRequireMatchError` | `OperatorComposeRequireMatchError` | `OperatorComposeRequireMatchError` | – | `OperatorComposeRequireMatchError` |
| `parameter_update` | type | `ParameterUpdate` | – | `ParameterUpdate` | `ParameterUpdate` | `ParameterUpdate` |
| `reaction` | type | `Reaction` | – | `Reaction` | `Reaction` | `Reaction` |
| `reaction_system` | type | `ReactionSystem` | – | `ReactionSystem` | `ReactionSystem` | `ReactionSystem` |
| `reject_expression_templates_pre_v04` | function | `reject_expression_templates_pre_v04` | `rejectExpressionTemplatesPreV04` | `reject_expression_templates_pre_v04` | – | `RejectExpressionTemplatesPreV04` |
| `remove_equation` | function | `remove_equation` | `removeEquation` | `remove_equation` / `remove_equation_from_model` | `remove_equation` | – |
| `remove_event` | function | `remove_event` | `removeEvent` | `remove_event` / `remove_event_from_model` | – | `RemoveEvent` |
| `rename_variable` | function | `rename_variable` | `renameVariable` | `rename_variable` / `rename_variable_in_model` | – | `RenameVariable` |
| `resolve_template_machinery` | function | `resolve_template_machinery` | `resolveTemplateMachinery` | `resolve_template_machinery` | `resolve_template_machinery` | – |
| `resolve_tolerances` | function | `resolve_tolerances` | `resolveTolerances` | `resolve_tolerances` | `resolve_tolerances` | – |
| `solver` | type | `Solver` | – | `Solver` | `Solver` | `Solver` |
| `solver_time_span` | type | `SolverTimeSpan` | – | `SolverTimeSpan` | `SolverTimeSpan` | `SolverTimeSpan` |
| `species` | type | `Species` | – | `Species` | `Species` | `Species` |
| `substitute_in_model` | function | – | `substituteInModel` | `substitute_in_model` | `substitute_in_model` | `SubstituteInModel` |
| `substitute_in_reaction_system` | function | – | `substituteInReactionSystem` | `substitute_in_reaction_system` | `substitute_in_reaction_system` | `SubstituteInReactionSystem` |
| `unit_finding_dimensionless_literal` | constant | `UNIT_FINDING_DIMENSIONLESS_LITERAL` | – | `UNIT_FINDING_DIMENSIONLESS_LITERAL` | `UNIT_FINDING_DIMENSIONLESS_LITERAL` | `UnitFindingDimensionlessLiteral` |
| `vertex_kind` | type | – | `VertexKind` | `VertexKind` | `VertexKind` | `VertexKind` |

#### Exported by three of the five

| Canonical | Kind | Julia | TS | Python | Rust | Go |
|---|---|---|---|---|---|---|
| `axis_read` | type | `AxisRead` | – | `AxisRead` | `AxisRead` | – |
| `cadence_error` | error | – | – | `CadenceError` | `CadenceError` | `CadenceError` |
| `callbacks` | function | `callbacks` | – | `callbacks` | `callbacks` | – |
| `canonicalize_error` | error | `CanonicalizeError` | `CanonicalizeError` | – | `CanonicalizeError` | – |
| `cell_elements` | type | `CellElements` | – | `CellElements` | `CellElements` | – |
| `compile_kernels` | function | `compile_kernels` | – | `compile_kernels` | `compile_kernels` | – |
| `compiler_report` | type | `CompilerReport` | – | `CompilerReport` | `CompilerReport` | – |
| `component_exists` | function | – | `componentExists` | `component_exists` | `component_exists` | – |
| `component_graph` | type | – | `ComponentGraph` | – | `ComponentGraph` | `ComponentGraph` |
| `convert_units` | function | – | `convertUnits` | `convert_units` | `convert_units` | – |
| `coupling_import` | type | `CouplingImport` | – | `CouplingImport` | – | `CouplingImport` |
| `coupling_import_options` | type | – | `CouplingImportOptions` | – | `CouplingImportOptions` | `CouplingImportOptions` |
| `decomposition` | type | `Decomposition` | – | `Decomposition` | `Decomposition` | – |
| `domain_unit_mismatch_error` | error | `DomainUnitMismatchError` | `DomainUnitMismatchError` | `DomainUnitMismatchError` | – | – |
| `edit_error` | error | `EditError` | – | – | `EditError` | `EditError` |
| `element_read` | type | `ElementRead` | – | `ElementRead` | `ElementRead` | – |
| `element_reads` | type | `ElementReads` | – | `ElementReads` | `ElementReads` | – |
| `esm_problem` | function | `esm_problem` | – | `esm_problem` | `esm_problem` | – |
| `esm_problem` | type | `EsmProblem` | – | `EsmProblem` | `EsmProblem` | – |
| `evaluate` | function | – | – | `evaluate` | `evaluate` | `Evaluate` |
| `flattened_equation` | type | – | `FlattenedEquation` | `FlattenedEquation` | – | `FlattenedEquation` |
| `flattened_variable` | type | – | `FlattenedVariable` | `FlattenedVariable` | – | `FlattenedVariable` |
| `forcing_from_sample` | function | `forcing_from_sample` | – | `forcing_from_sample` | `forcing_from_sample` | – |
| `forcing_set` | type | `ForcingSet` | – | `ForcingSet` | `ForcingSet` | – |
| `forcing_slot` | type | `ForcingSlot` | – | `ForcingSlot` | `ForcingSlot` | – |
| `format_canonical_float` | function | `format_canonical_float` | `formatCanonicalFloat` | – | `format_canonical_float` | – |
| `free_parameters` | function | – | `freeParameters` | `free_parameters` | `free_parameters` | – |
| `is_coupling_library_doc` | function | – | `isCouplingLibraryDoc` | `is_coupling_library_doc` | `is_coupling_library_doc` | – |
| `kernel` | type | `Kernel` | – | `Kernel` | `Kernel` | – |
| `kernel_block` | type | `KernelBlock` | – | `KernelBlock` | `KernelBlock` | – |
| `kernel_set` | type | `KernelSet` | – | `KernelSet` | `KernelSet` | – |
| `lower_enums_mut` | function | – | – | `lower_enums_mut` | `lower_enums_mut` | `LowerEnumsMut` |
| `lower_powers` | function | `lower_powers` | – | `lower_powers` | `lower_powers` | – |
| `lowers_exponent` | function | `lowers_exponent` | – | `lowers_exponent` | `lowers_exponent` | – |
| `map_variable` | function | `map_variable` | `mapVariable` | – | – | `MapVariable` |
| `max_template_expansion_depth` | constant | – | `MAX_TEMPLATE_EXPANSION_DEPTH` | `MAX_TEMPLATE_EXPANSION_DEPTH` | – | `MaxTemplateExpansionDepth` |
| `merge` | function | – | `merge` | `merge` / `merge_esm_files` | – | `Merge` |
| `observed_field` | function | `observed_field` | – | `observed_field` | `observed_field` | – |
| `optimization_passes` | function | `optimization_passes` | – | `optimization_passes` | `optimization_passes` | – |
| `param_slot` | type | `ParamSlot` | – | `ParamSlot` | `ParamSlot` | – |
| `parameter` | type | `Parameter` | – | `Parameter` | – | `Parameter` |
| `parse_unit` | function | – | `parseUnit` | – | `parse_unit` | `ParseUnit` |
| `pass_info` | type | `PassInfo` | – | `PassInfo` | `PassInfo` | – |
| `pass_record` | type | `PassRecord` | – | `PassRecord` | `PassRecord` | – |
| `read_run` | type | `ReadRun` | – | `ReadRun` | `ReadRun` | – |
| `reference` | type | `Reference` | – | `Reference` | – | `Reference` |
| `rhs_program` | function | `rhs_program` | – | `rhs_program` | `rhs_program` | – |
| `schema_validation_error` | error | `SchemaValidationError` | `SchemaValidationError` | `SchemaValidationError` | – | – |
| `simplify_expressions` | function | `simplify_expressions` | – | `simplify_expressions` | `simplify_expressions` | – |
| `state_block` | type | `StateBlock` | – | `StateBlock` | `StateBlock` | – |
| `stripped` | function | `stripped` | – | `stripped` | `stripped` | – |
| `stripped_constructs` | type | `StrippedConstructs` | – | `StrippedConstructs` | `StrippedConstructs` | – |
| `substitute_in_equations` | function | `substitute_in_equations` | `substituteInEquations` | – | – | `SubstituteInEquations` |
| `time_origin` | function | `time_origin` | – | `time_origin` | `time_origin` | – |
| `timestamp_to_seconds` | function | `timestamp_to_seconds` | – | `timestamp_to_seconds` | `timestamp_to_seconds` | – |
| `unit_conversion_error` | error | `UnitConversionError` | `UnitConversionError` | `UnitConversionError` | – | – |
| `unit_finding` | type | `UnitFinding` | – | `UnitFinding` | `UnitFinding` | – |
| `unit_finding_analysis` | constant | – | – | `UNIT_FINDING_ANALYSIS` | `UNIT_FINDING_ANALYSIS` | `UnitFindingAnalysis` |
| `unit_finding_dimensional_mismatch` | constant | – | – | `UNIT_FINDING_DIMENSIONAL_MISMATCH` | `UNIT_FINDING_DIMENSIONAL_MISMATCH` | `UnitFindingDimensionalMismatch` |
| `unit_finding_unparseable` | constant | – | – | `UNIT_FINDING_UNPARSEABLE` | `UNIT_FINDING_UNPARSEABLE` | `UnitFindingUnparseable` |
| `unknowns` | function | `unknown_names` / `unknowns` | `unknowns` | `unknowns` | – | – |
| `validate_equation_dimensions` | function | `validate_equation_dimensions` | – | – | `validate_equation_dimensions` | `ValidateEquationDimensions` |

#### Exported by two of the five

| Canonical | Kind | Julia | TS | Python | Rust | Go |
|---|---|---|---|---|---|---|
| `apply_dae_contract` | function | – | – | – | `apply_dae_contract` | `ApplyDAEContract` |
| `apply_scope_injections` | function | – | `applyScopeInjections` | – | `apply_scope_injections` | – |
| `apply_unit_conversion` | function | `apply_unit_conversion` / `apply_unit_conversion!` | – | `apply_unit_conversion` | – | – |
| `assertion_result` | type | `AssertionResult` | – | – | `AssertionResult` | – |
| `build_unit_env` | function | – | – | – | `build_unit_env` | `BuildUnitEnv` |
| `cadence` | type | – | – | – | `Cadence` | `Cadence` |
| `callback_set` | type | – | – | `CallbackSet` | `CallbackSet` | – |
| `canonical_index_set_json` | function | – | – | `canonical_index_set_json` | `canonical_index_set_json` | – |
| `cell_program` | function | `cell_program` | – | `cell_program` | – | – |
| `cell_program` | type | – | – | `CellProgram` | `CellProgram` | – |
| `circular_reference_error` | error | – | `CircularReferenceError` | `CircularReferenceError` | – | – |
| `compiler` | type | – | – | `Compiler` | `Compiler` | – |
| `coordinate` | type | – | – | – | `Coordinate` | `Coordinate` |
| `coupling_couple` | type | `CouplingCouple` | – | – | – | `CouplingCouple` |
| `coupling_role` | type | – | – | – | `CouplingRole` | `CouplingRole` |
| `cyclic_promotion_error` | error | `CyclicPromotionError` | – | `CyclicPromotionError` | – | – |
| `dae_info` | type | – | – | – | `DaeInfo` | `DAEInfo` |
| `data_source_kind` | type | – | – | `DataSourceKind` | `DataSourceKind` | – |
| `default_abstol` | constant | – | `DEFAULT_ABSTOL` | – | `DEFAULT_ABSTOL` | – |
| `default_forcing_set` | function | `default_forcing_set` | – | `default_forcing_set` | – | – |
| `default_reltol` | constant | – | `DEFAULT_RELTOL` | – | `DEFAULT_RELTOL` | – |
| `derive_output_gridding` | function | `derive_output_gridding` | – | – | `derive_output_gridding` | – |
| `derive_output_meta` | function | `derive_output_meta` | – | – | `derive_output_meta` | – |
| `derive_output_plan` | function | `derive_output_plan` | – | – | `derive_output_plan` | – |
| `desugar_pushdown` | function | – | – | `desugar_pushdown` | `desugar_pushdown` | – |
| `dimension` | type | – | – | – | `Dimension` | `Dimension` |
| `distinct` | function | – | – | `distinct` | `distinct` | – |
| `domain_extent_mismatch_error` | error | `DomainExtentMismatchError` | – | `DomainExtentMismatchError` | – | – |
| `earth_sci_ast_error` | error | `EarthSciASTError` | – | `EarthSciAstError` | – | – |
| `element_reads` | function | `element_reads` | – | `element_reads` | – | – |
| `emit_document` | function | – | `emitDocument` | `emit_document` | – | – |
| `emit_esm_string` | function | – | `emitEsmString` | `emit_esm_string` | – | – |
| `ensemble_problem` | type | – | – | `EnsembleProblem` | `EnsembleProblem` | – |
| `entity_not_found_error` | error | – | `EntityNotFoundError` | – | – | `EntityNotFoundError` |
| `ephemeral_injected_file` | function | – | `ephemeralInjectedFile` | – | `ephemeral_injected_file` | – |
| `error_code_names` | function | `error_code_names` | – | – | `error_code_names` | – |
| `evaluate_cellwise` | function | `evaluate_cellwise` | – | – | `evaluate_cellwise` | – |
| `exact_scale` | type | – | – | – | `ExactScale` | `ExactScale` |
| `expand` | function | – | – | `Expand` | – | `Expand` |
| `expand_document` | function | – | `expandDocument` | `expand_document` | – | – |
| `expr` | type | – | – | `Expr` | `Expr` | – |
| `expr_node` | type | – | – | `ExprNode` | – | `ExprNode` |
| `expression_graph` | type | – | – | – | `ExpressionGraph` | `ExpressionGraph` |
| `expression_graph_options` | type | – | – | – | `ExpressionGraphOptions` | `ExpressionGraphOptions` |
| `field_reduce` | function | `field_reduce` | – | – | `field_reduce` | – |
| `flatten_template_registries` | function | – | `flattenTemplateRegistries` | `flatten_template_registries` | – | – |
| `flatten_with_options` | function | – | – | – | `flatten_with_options` | `FlattenWithOptions` |
| `float_key_error` | error | – | – | `FloatKeyError` | `FloatKeyError` | – |
| `forcing_epoch` | function | `forcing_epoch` | – | `forcing_epoch` | – | – |
| `forcing_set` | function | `forcing_set` | – | `forcing_set` | – | – |
| `get_component_type` | function | – | `getComponentType` | – | `get_component_type` | – |
| `graph_edge` | type | – | – | `GraphEdge` | – | `GraphEdge` |
| `grid_plan` | type | `GridPlan` | – | – | `GridPlan` | – |
| `group_aggregate` | function | – | – | `group_aggregate` | `group_aggregate` | – |
| `group_gridding_by_grid` | function | `group_gridding_by_grid` | – | – | `group_gridding_by_grid` | – |
| `halo` | function | `halo` | – | `halo` | – | – |
| `init` | function | – | – | `init` | `init` | – |
| `initial_state` | function | – | – | `initial_state` | `initial_state` | – |
| `inline_test_options` | type | `InlineTestOptions` | – | – | `InlineTestOptions` | – |
| `integrator` | type | – | – | `Integrator` | `Integrator` | – |
| `is_stripped` | function | `is_stripped` | – | `is_stripped` | – | – |
| `is_template_library_doc` | function | – | `isTemplateLibraryDoc` | – | `is_template_library_doc` | – |
| `kernel_layout` | function | `kernel_layout` | – | `kernel_layout` | – | – |
| `kernel_workspace` | type | `KernelWorkspace` | – | – | `KernelWorkspace` | – |
| `lane_block` | type | – | – | `LaneBlock` | `LaneBlock` | – |
| `lane_layout` | function | `lane_layout` | – | `lane_layout` | – | – |
| `lane_layout` | type | – | – | `LaneLayout` | `LaneLayout` | – |
| `lane_program` | type | – | – | `LaneProgram` | `LaneProgram` | – |
| `lanes` | function | `lanes` | – | `lanes` | – | – |
| `load_options` | type | – | `LoadOptions` | – | `LoadOptions` | – |
| `lower_reactions_to_equations` | function | `lower_reactions_to_equations` | – | – | `lower_reactions_to_equations` | – |
| `materialize_value_invention` | function | – | – | `materialize_value_invention` | `materialize_value_invention` | – |
| `observed_definition` | function | `observed_definition` | – | – | – | `ObservedDefinition` |
| `operator` | type | – | – | `Operator` | `Operator` | – |
| `output_error` | error | `OutputError` | – | – | `OutputError` | – |
| `output_meta` | type | `OutputMeta` | – | – | `OutputMeta` | – |
| `output_plan` | type | `OutputPlan` | – | – | `OutputPlan` | – |
| `parameter_sweep` | type | – | – | – | `ParameterSweep` | `ParameterSweep` |
| `parameter_vector` | function | `parameter_vector` | – | `parameter_vector` | – | – |
| `parameters` | function | `parameter_names` / `parameters` | `parameters` | – | – | – |
| `parse_error` | error | `ParseError` | `ParseError` | – | – | – |
| `parse_unit_conversion` | function | `parse_unit_conversion` | – | `parse_unit_conversion` | – | – |
| `partition` | type | – | – | `Partition` | `Partition` | – |
| `pass_switches` | function | `pass_switches` | – | `pass_switches` | – | – |
| `plan_dimension_coordinates` | function | `plan_dimension_coordinates` | – | – | `plan_dimension_coordinates` | – |
| `plot` | type | – | – | – | `Plot` | `Plot` |
| `plot_axis` | type | – | – | – | `PlotAxis` | `PlotAxis` |
| `plot_series` | type | – | – | – | `PlotSeries` | `PlotSeries` |
| `plot_value` | type | – | – | – | `PlotValue` | `PlotValue` |
| `product_matrix` | function | – | `productMatrix` | `product_matrix` | – | – |
| `reads_at_cells` | function | `reads_at_cells` | – | `reads_at_cells` | – | – |
| `remake` | function | – | – | `remake` | `remake` | – |
| `replace_forcing` | function | `replace_forcing` | – | `replace_forcing` | – | – |
| `restrict` | function | `restrict` | – | `restrict` | – | – |
| `return_code` | type | – | – | `ReturnCode` | `ReturnCode` | – |
| `rhs_program` | type | – | – | `RhsProgram` | `RhsProgram` | – |
| `rhs_selection` | type | `RhsSelection` | – | – | `RhsSelection` | – |
| `run_inline_tests` | function | `run_inline_tests` | – | – | `run_inline_tests` | – |
| `schema_error` | error | – | – | – | `SchemaError` | `SchemaError` |
| `schema_error` | type | `SchemaError` | `SchemaError` | – | – | – |
| `select` | function | `select` | – | `select` | – | – |
| `simulate_error` | error | `SimulateError` | – | – | `SimulateError` | – |
| `slice_out_of_domain_error` | error | `SliceOutOfDomainError` | – | `SliceOutOfDomainError` | – | – |
| `solution` | type | – | – | `Solution` | `Solution` | – |
| `solve` | function | – | – | `solve` | `solve` | – |
| `step` | function | – | – | `step` | `step` | – |
| `structural_error` | error | – | – | – | `StructuralError` | `StructuralError` |
| `substitute_in_model_with_context` | function | – | – | – | `substitute_in_model_with_context` | `SubstituteInModelWithContext` |
| `substitute_in_reaction_system_with_context` | function | – | – | – | `substitute_in_reaction_system_with_context` | `SubstituteInReactionSystemWithContext` |
| `substitute_with_context` | function | – | – | – | `substitute_with_context` | `SubstituteWithContext` |
| `substrate_matrix` | function | – | `substrateMatrix` | `substrate_matrix` | – | – |
| `subsystem_ref` | type | `SubsystemRef` | – | – | `SubsystemRef` | – |
| `subsystem_ref_error` | error | `SubsystemRefError` | – | `SubsystemRefError` | – | – |
| `sweep_dimension` | type | – | – | – | `SweepDimension` | `SweepDimension` |
| `sweep_range` | type | – | – | – | `SweepRange` | `SweepRange` |
| `system_kind` | type | – | `SystemKind` | – | `SystemKind` | – |
| `temporal_domain` | type | – | – | `TemporalDomain` | – | `TemporalDomain` |
| `tile_block` | type | – | – | `TileBlock` | `TileBlock` | – |
| `tile_layout` | function | `tile_layout` | – | `tile_layout` | – | – |
| `tile_layout` | type | – | – | `TileLayout` | `TileLayout` | – |
| `tile_program` | type | – | – | `TileProgram` | `TileProgram` | – |
| `time_point` | type | – | – | – | `TimePoint` | `TimePoint` |
| `time_span` | type | – | – | – | `TimeSpan` | `TimeSpan` |
| `to_julia_code` | function | `to_julia_code` | – | `to_julia_code` | – | – |
| `tolerance` | type | – | – | – | `Tolerance` | `Tolerance` |
| `unit` | type | – | – | – | `Unit` | `Unit` |
| `unmapped_domain_error` | error | `UnmappedDomainError` | – | `UnmappedDomainError` | – | – |
| `unsupported_mapping_error` | error | `UnsupportedMappingError` | – | `UnsupportedMappingError` | – | – |
| `validate_path` | function | `validate_path` | – | `validate_path` | – | – |
| `validate_schema` | function | `validate_schema` | `validateSchema` | – | – | – |
| `validate_structural` | function | `validate_structural` | – | – | – | `ValidateStructural` |
| `validate_units` | function | – | `validateUnits` | `validate_units` | – | – |
| `validation_error` | type | – | `ValidationError` | `ValidationError` | – | – |
| `value_invention_error` | error | – | – | `ValueInventionError` | `ValueInventionError` | – |
| `value_invention_result` | type | – | – | `ValueInventionResult` | `ValueInventionResult` | – |
| `var_gridding` | type | `VarGridding` | – | – | `VarGridding` | – |
| `var_plan` | type | `VarPlan` | – | – | `VarPlan` | – |
| `variable_bound` | type | – | – | – | `VariableBound` | `VariableBound` |
| `variable_in_use_error` | error | – | `VariableInUseError` | – | – | `VariableInUseError` |
| `variable_kind` | type | – | `VariableKind` | – | `VariableKind` | – |

<!-- END GENERATED: stable-surface -->

---

## 7. Extension seams

645 symbols. They are enumerated in `api-surface.json` with
`"tier": "extension"`; this section says what the families are and why each is
allowed to differ.

| Family | Bindings | Why it is a seam |
|---|---|---|
| Julia build/inspection | Julia | `BuildInspection` exposes the tree-walk evaluator's build-time products so downstream analysers (EarthSciASTDiff) can differentiate the expanded tree. There is no cross-language analogue to harmonize against. It remains because `esm_problem`'s `inspect` keyword takes one. Its fields are the seven its docstring lists — `setup_arrays`, `const_arrays`, `observed_exprs`, `params`, `param_classes`, `recurrences` and `compiler_report` (which `compiler_report(insp)` returns, including after a refused build) — and a record describes ONE build: passing it to a second raises. Python's `BuildInspection` is a separate type with its own fields and is not held to this. `build_evaluator` is removed (§8 item 23). |
| Julia forcing buffers | Julia | The compiled program's argument ABI, now read off an `EsmProblem` (`forcing_buffers(prob)`) rather than off an out-of-place build product. Its shape is dictated by the compiled program's argument arrays and will change with the emitter. |
| Julia MTK/Catalyst export | Julia | `mtk2esm`, `mtk2esm_gaps`, `GapReport` — migration tooling for one host ecosystem. |
| Julia EarthSciIntegrator algorithm | Julia | `EarthSciIntegratorAlg`: running the inline tests on EarthSciIntegrator. An `alg` value, the form every Julia integrator takes in `run_inline_tests`; Rust reaches other integrators through an `external_solve` callback on its `InlineTestOptions` instead. |
| Python `solve` backend | Python | `solve(prob, backend=...)`: running a Problem built with `compiler="jax"` on an integrator other than SciPy, named by a function or a package. SciPy has no algorithm type that could carry another integrator, so it is an argument beside `alg`. |
| Julia inline-analysis runner | Julia | `run_inline_analyses`, `AnalysisResult`, `write_analysis_json`: running the inline analyses (esm-spec §6.7) on EarthSciIntegrator, from the Julia API. The result's shape and JSON are the spec's output contract; the entry point's name is shared with Rust, and its keywords follow Julia's `run_inline_tests`. |
| Rust `intern` | Rust | Hash-consing of expression subtrees. Performance-shaped, not semantics-shaped. |
| Rust `simulate_array` | Rust | The native-only spatial/PDE backend. Its surface tracks the backend, not the format. |
| Rust in-memory sources | Rust | `Sources`, `missing_refs` and `resolve_refs` load a document whose `ref`s are held in memory, for a host with no filesystem (the browser build, `src/wasm.rs`, where the host fetches each file itself); `SolutionField` (`Solution::field`) gathers an array state's rows into one row-major block for drawing it. Host plumbing for the wasm surface, not format semantics. |
| Rust external integrator | Rust | `ExternalSolve`, `ExternalSolveRequest`, `ExternalRun`, `ExternalSolveError`, `solution_from_states`: running the inline tests and analyses on an integrator other than diffsol. A Rust host's callback, shaped by this crate's `EsmProblem` and `Solution`; Julia reaches other integrators through the SciML `alg` it already accepts. |
| Rust inline-analysis runner | Rust | `run_inline_analyses`, `InlineAnalysisOptions` and the result types (`AnalysisReport`, `AnalysisResult`, `AnalysisError`, `AnalysisRun`, `RunStatus`, `SweepAxes`, `SweepAxis`, `PlotResult`, `PlotData`, `PlotSeriesData`, `HeatmapAxis`, `HeatmapValue`, `FieldSlice`, `FieldSnapshot`): running the inline analyses (esm-spec §6.7) through an `ExternalSolve`. The results' JSON is the spec's output contract; the entry point's name is shared with Julia, and the Rust types and options are this crate's. |
| Runtime I/O | Julia, Python, Rust | Providers, refresh callbacks, sinks, checkpoints. The concrete implementations live in EarthSciIO; these are the protocol the host binds to. |
| Go diagnostic codes | Go | The `Code*` / `Error*` / `Role*` / `SystemKind*` constants. Their *values* are conformance-pinned by the shared fixture corpus; their Go *identifiers* are not. |
| Go scalar variable lookup | Go | `EvaluateWithLookup` lets callers resolve variable bindings on demand during scalar evaluation. |
| TypeScript analysis | TypeScript | The complexity/CSE/differentiation toolkit under `src/analysis/`. A TypeScript-only authoring aid. |

Go carries the largest extension surface, most of it the diagnostic-code
constants.

---

## 8. Planned reconciliations

**Nothing in this section is asserted by any test.** These are the intended
changes, recorded so the manifest can stay bootstrapped and green. Each is also
in `api-surface.json` under `planned`. Renames land with the old name kept as a
deprecated alias for one minor, then removed at the next major (§10).

| # | Canonical | Problem | Resolution | Affects |
|---|---|---|---|---|
| 1 | `load` | Julia and Go took a **file path**; TypeScript and Rust took **JSON text**; Python sniffed. Same name, same argument type, opposite meanings. | **DONE.** Split into `load_path` / `load_string` / `load_document`; `load` deleted (a deprecation shim would have to keep the sniff). See §5.1. | all five |
| 2 | `save` | Pure serialization in TypeScript and Rust, a disk write in Julia, both in Python. Go alone distinguished them by name, using nobody else's names. | **DONE.** `to_json(file, opts) -> string` pure everywhere; `write_path(file, path)` writes and returns nothing; `to_json_compact` in all five. See §5.1. | all five |
| 2b | `VERSION` | Meant the SCHEMA version in TypeScript and the PACKAGE version in Rust. Julia exported only `ESM_FORMAT_VERSION`; Python kept the format version private as a tuple; Go exposed neither. | **DONE.** `SCHEMA_VERSION` and `LIBRARY_VERSION`, both public strings, in all five; `VERSION` deleted. See §5.1. | all five |
| 3 | `abstol` / `reltol` / `saveat` / `alg` | Python uses scipy's `rtol`/`atol`/`method`; Rust's `SimulateOptions` uses `solver`/`output_times`. Rust's default tolerances are 4 orders looser than the other two. | Subsumed by the phase-4 simulation reshape: the option names come along with `simulate` being deleted and `Problem`/`solve` replacing it. SciML spelling everywhere (§4). The default VALUES are a separate, still-open decision — the premise that Julia and Python already agreed on `1e-10`/`1e-14` was a misreading; all three differ. See the correction of record in §5.8. **CLOSED (phase 6).** The default VALUES were ruled by the user during phase 4: Julia's `reltol = 1e-4` / `abstol = 1e-6` are canonical in every binding, and §5.8 carries the table. Nothing is open on this row. | Python, Rust |
| 4 | `closed_function_names` | A function in Julia, Rust and Go; a **constant array** `CLOSED_FUNCTION_NAMES` in TypeScript. | **DONE (phase 6).** TypeScript exports `closedFunctionNames()`; `CLOSED_FUNCTION_NAMES` is a deprecated alias for one minor, returned by identity so the two are the same array. The two spellings are different KINDS, so the manifest carries them as two entries (`function` 4/5 `stable`, `constant` TypeScript-only `extension`) rather than one alias pair. Both spellings, and `closed_function_names` in every binding, are removed at esm 2.0.0 with the closed function registry. | TypeScript |
| 5 | `derive_odes` | TypeScript spells it `deriveODEs`, violating §2 — and is internally inconsistent, since it already spells the siblings `odeStates` and `isOdeState`. | **DONE (phase 6).** Renamed to `deriveOdes`; `deriveODEs` stays a deprecated alias for one minor (§10) and is the same function object. | TypeScript |
| 6 | `unknowns` / `parameters` | TypeScript and Python export `unknowns`/`parameters`; Julia exports `unknown_names`/`parameter_names` for the same query. | Canonical is `unknowns`/`parameters`. Julia keeps its `*_names` spellings as aliases — the bare names collide badly in Julia's flat namespace. **DONE (phase 6).** Julia gained `unknowns` / `parameters`; `unknown_names` / `parameter_names` stay as aliases. The collision was MEASURED, not assumed — with `using EarthSciAST, ModelingToolkit, Catalyst`, a bare `unknowns(m)` raises an ambiguity error, which is why both spellings stay. | Julia |
| 7 | edit operations | Python suffixes every edit with its container: `add_variable_to_model`, `remove_coupling_from_file`, `extract_component_from_file`, `merge_esm_files`. Julia, TypeScript and Rust use the bare verb. | Python gains the bare names; the suffixed ones become aliases. **DONE (phase 6).** Python gained all 16 bare names (the sample in the Problem column was not the whole set); every suffixed name survives as a deprecated alias emitting `DeprecationWarning`. None of the 16 bare names collided. | Python |
| 8 | `to_dot` / `to_mermaid` / `to_json` | Julia and TypeScript export three rendering functions (TypeScript spells the third `toJsonGraph`); Go spells the same renderings as **six** functions, `ExportComponentGraphDOT` … `ExportExpressionGraphMermaid`. | **Ruled (phase 6).** `to_json` is the *document* serializer (item 2); it cannot also be the graph renderer in the four bindings without overloading. Canonical trio is `to_dot(graph)` / `to_mermaid(graph)` / `to_json_graph(graph)` — the spelling TypeScript and Python already share. Go's six `Export*` functions collapse to `ToDOT` / `ToMermaid` / `ToJSONGraph`, each taking an exported `Graph` interface that `*ComponentGraph` and `*ExpressionGraph` satisfy via an unexported marker method. Rust adds all three. **TypeScript VERIFIED (phase 6):** `toDot` / `toMermaid` / `toJsonGraph` are already generic over `Graph<N, E>` and dispatch on the graph kind (`Graph.kind` when tagged, else sniffed from the first node), and `tests/conformance/graph/cases.json` exercises all three against BOTH the component and expression graph of every corpus document. No rename needed. | TypeScript, Go |
| 9 | `substitute_with_context` | Rust names the scoped-substitution family `*_with_context` (`ScopedContext`); Go names it `*WithScoped`. | Canonical `substitute_with_context`; Go renames. **DONE (phase 6).** Go's four exported `*WithScoped` functions and its one unexported helper are now `*WithContext`. | Go |
| 10 | `reference_resolution_error` | Julia and Python raise `ReferenceResolutionError`; Rust's is `ReferenceError`. | Rust renames, keeping a type alias for one minor. **DONE (phase 6).** Rust renamed; `ReferenceError` kept as a `#[deprecated]` type alias for one minor. | Rust |
| 11 | `system_kind` family | `system_kind` is a function everywhere but takes an extra `domain` in Go; `declared_system_kind` exists in TypeScript and Python; `declared_system_kind_mismatch` only in Julia; `EffectiveSystemKind` only in Go. Three overlapping two-binding subsets. | **Ruled (phase 6).** The four spellings are three distinct questions plus one composition. `system_kind(model)` is the *derived* kind — Go drops the `domain` argument, which both Go bodies already ignore. `declared_system_kind(model)` reads the explicit field, nullable. `effective_system_kind(model)` is `declared ?? derived` — the question a caller choosing a solver actually asks. All three become `stable` in all five. Julia's `declared_system_kind_mismatch` is **deleted**: it is one line over the other two, and the only 1-of-5 member of the family. **TypeScript DONE (phase 6):** `effectiveSystemKind(model)` added alongside the existing `systemKind` / `declaredSystemKind`. | Julia, TS, Python, Go |
| 12 | `validate` return shape | Go's `Validate` returns the legacy `DetailedValidationResult`; the four-field shape everyone else returns is Go's *other* function, `ValidateFile`. | Go's `Validate` returns the four-field `ValidationResult`; `ValidateFile` folds into it. **DONE (phase 6).** Go's `Validate` returns the four-field `ValidationResult`; `ValidateFile` folded in. `SchemaErrors` is always empty, because a `*ESMFile` can only exist by having passed the schema at load — matching Rust's documented behaviour. | Go |
| 13 | `validate` input type | Rust and Go accept only a typed document; Julia also accepts a path; Python accepts path/text/dict/document; TypeScript accepts text/object. | `validate(file)` takes a typed document everywhere. Path and text convenience become `validate_path` / `validate_text`. **TypeScript DONE (phase 6):** `validate(document)` is typed (and throws a `TypeError` naming `validateText` if handed a string at runtime, since a JS caller has no compiler to stop them); `validateText(text)` added. TypeScript deliberately has **no** `validatePath`: `@earthsciml/ast` targets the browser as well as Node and exposes no synchronous filesystem read, so a `validatePath` here would be a Node-only stub that breaks the bundle. A caller reads the file and calls `validateText(text, { basePath })`. **CLOSED (phase 6b): Julia gained `validate_text(text; base_path)`, so the symbol is 5/5.** Phase 6's Julia agent correctly declined it at the time — this row scoped the work to RENAMING an existing convenience, and Julia had no text one to rename — but at four bindings out of five it had become a parity hole rather than a rename, which is a different question. Julia's version is the text twin of its existing `validate_path` and shares `load_failure_structural_error` with it. Its bad-input behaviour was MEASURED against the other four rather than assumed: Python's `validate_text` and Go's `ValidateText` both return `is_valid=false` with populated `schema_errors` for schema-invalid AND malformed text and neither raises, so Julia renders three channels — a `SchemaValidationError`'s structured errors straight into `schema_errors`, a codeless `ParseError` (malformed JSON) as one root `SchemaError` under the `parse` keyword, and a `(code, path)`-carrying rejection into `structural_errors`. Julia now returns the same error counts as Python on both bad inputs. `validate_path` renders a load failure through the same three channels, so Julia's two convenience entry points agree on bad input, as Python's do. | all five |
| 14 | raw-`Value` entry points | Rust takes untyped `serde_json::Value` for `lower_enums`, `resolve_subsystem_refs`, `resolve_template_machinery` and `prepare`, where every other binding takes a typed document. | Add typed wrappers at the canonical names; keep the raw forms as `*_raw` extension seams. **PARTLY DONE, PARTLY REFUSED (phase 6).** `lower_enums` and `resolve_subsystem_refs` gained typed wrappers with `*_raw` seams. `prepare` is moot — phase 4 deleted it. `resolve_template_machinery` was REFUSED with evidence: the premise says every other binding takes a typed document, and all three measured take raw — Python `(raw: Any, …)`, Julia `(raw_data, …)`, TypeScript `(rawData: unknown, …)`. A typed wrapper would have made Rust the only non-conformant binding. | Rust |
| 15 | `lower_enums` mutation | TypeScript is pure; Julia, Python, Rust and Go mutate in place. Julia raises `ParseError` where the rest raise `EnumLoweringError`. | Canonicalize on the pure form; mutating variants take Julia's `!`. Julia raises `EnumLoweringError`. **TypeScript VERIFIED (phase 6):** `lowerEnums(file)` returns a new document and shares unchanged subtrees with the input — it never writes through its argument — and raises `EnumLoweringError` (an `EsmDiagnosticError` subclass carrying a registry-backed `code`), not a bare `Error`. Nothing to change. **DONE:** `lower_enums` is pure in all five; the in-place twins are Julia's `lower_enums!` and `lower_enums_mut` in Python, Rust and Go (`LowerEnumsMut`), and Julia raises `EnumLoweringError`. | Julia, Python, Rust, Go |
| 16 | `substitute` cycles | ~~Only Go detects substitution cycles; the other four loop.~~ **RESOLVED — the premise was false, and inverted.** The other four never looped: all four are single-pass, so a cyclic binding set terminates on its own, exactly as CONFORMANCE_SPEC.md §2.2.3 rule 1 requires. Go was the sole non-conformant binding: it expanded replacements *transitively*, which (a) silently corrupted chained renames — `substitute("a", {a: b, b: c})` returned `"c"`, not `"b"`, mis-applying every overlapping rename through `renameRawExpr` — and (b) made cyclic sets non-terminating, which was then patched with cycle detection instead of by removing the transitivity. | Go made single-pass; `SubstitutionError` / `cyclic_substitution` removed as unnecessary. Pinned cross-binding by `tests/substitution/cyclic_bindings.json`. | Go (done) |
| 17 | `build_reference_graph` index sets | Python threads `index_sets` as a third argument, Rust via a separate function, **Julia not at all** — it reads the pre-0.8.0 nested shape. Julia and Python resolve v0.8.0 documents differently. | **Ruled (phase 6), after a correction.** The first ruling said the canonical signature was `build_reference_graph(document)`. That is not implementable: the function builds the graph of ONE MODEL and takes the model name in all four bindings that have it, and the document-level entry point already exists as `resolve_references(document)`. The Julia agent refused it and was right. Canonical is **`build_reference_graph(model, model_name, index_sets = <none>)`** — the document-scoped registry is an OPTIONAL TRAILING argument, not a separate function name and not required. Omitted, it falls back to a model-nested `index_sets` (the pre-0.8.0 shape); on a collision the model-nested one wins, which is Go's existing merge rule. Rust folds `build_reference_graph_with_index_sets` in; Python already conforms; Go's third argument becomes optional; TypeScript gains the function. **The Julia bug is real and confirmed**: Julia read `model["index_sets"]` where `esm-schema.json` declares `index_sets` only at `/properties/index_sets`, so `resolve_references` THREW `ReferenceResolutionError(E_REF_UNDECLARED_INDEX_SET)` on any 1.0.0 document with a top-level registry, where Python, Rust and Go all returned a graph. **TypeScript ADDED (phase 6):** ported from Python (the most complete of the four: it registers every node before resolving any reference, so a forward `from_faq` resolves), except for the registry rule, which follows Go and Rust: the model-nested pre-0.8.0 `index_sets` is MERGED on top of the document-scoped one, so a model-level entry wins a collision, where Python treats the two as either/or. Verified against the Python binding over all shared `tests/valid/**` fixtures — vertices, edges and topological order identical, zero mismatches, under both registry rules, because no shared fixture carries the two shapes at once. | Julia, Rust, Go, TypeScript |
| 18 | display domain | `to_unicode` / `to_latex` accept containers in TypeScript and Python, throw on them in Julia, and accept expressions only in Rust and Go. | All three renderers accept the full domain in every binding. **TypeScript VERIFIED (phase 6):** `toUnicode` / `toLatex` / `toAscii` (and `toMathML`) all take `Expr | Equation | Model | ReactionSystem | Reaction | EsmFile`. Nothing to change. **DONE:** Julia, Rust and Go accept the full domain too (§5.5). | Julia, Rust, Go |
| 19 | Go initialisms | Go has both `OpIC` and `ErrorIcInReactionSystem`; also `ToAscii` and `FmtAscii` against §2.1's `ASCII`. | `ErrorICInReactionSystem`, `ToASCII`, `FmtASCII`. **DONE (phase 6),** plus an audit finding. The three named renames landed. Go then audited all 385 exported names, every method on an exported type, and every exported struct field against §2.1, and found two further violations: `UnitWarning.LhsUnits` and `.RhsUnits`, left open for a ruling. **CLOSED (phase 6b): renamed to `LHSUnits` / `RHSUnits`.** The ruling is that Go's own house style already decided it — `FlattenedEquation.LHSString` / `.RHSString` (`pkg/esm/flatten.go`) spell the same two initialisms uppercase, so these two fields were the outliers, not the precedent. The wire contract is untouched and was VERIFIED so: the `json:"lhs_units"` / `json:"rhs_units"` tags are unchanged, and a `UnitWarning` marshal→unmarshal→marshal round trip is byte-identical before and after the rename. The `"lhs_units"` / `"rhs_units"` keys `promoteUnitFindings` writes into `StructuralError.Details` are likewise unchanged. Struct fields remain non-manifest symbols, so `api-surface.json` does not move. | Go |
| 20 | `component_graph` alias | TypeScript exports **both** `component_graph` (snake_case, violating §2) and `componentGraph`. | **DONE (phase 6).** `component_graph` is deleted. It was kept only for the (since-deleted) editor package's web components, which had already migrated to `componentGraph`; no caller outside this binding's own tests remained. | TypeScript |
| 21 | `compiler` | Each binding picks its build strategy by inspecting the document, and a caller can neither ask for one nor read back which ran. Julia's stable entry point always builds the tree walk, so its XLA emitter is unreachable from `esm_problem`; Rust routes on whether the document is arrayed; Python routes on document content between two pathways that disagree numerically. | `esm_problem` gains the keyword `compiler` over §5.8's closed vocabulary (`interpreter` / `native` / `xla` / `mtk` / `sympy` / `jax`), defaulting to a **strict** `native`, and every Problem exposes `compiler` and `compiler_report`. Julia `compiler::Symbol`, Python `compiler: str \| None`, Rust `ProblemOptions.compiler: Option<Compiler>` over a new `Compiler` enum. Adding an optional keyword is a minor (§10). Flipping the default is a behaviour change and lands together with the conformance tier that measures what it refuses (`CONFORMANCE_SPEC.md` §5.44). **DONE.** Implemented in Julia, Rust and Python: the keyword, the strict `native` default, the three selection failures and the two readbacks are live in all three, and §5.44's compiler-agreement tier carries the goldens the refusals are measured against. The specialty members land per binding on the same one-way ratchet: Python's `sympy` and Julia's `mtk` are reachable from `esm_problem` (Julia's needs ModelingToolkit loaded and is the one compiler that runs the events and implicit equations of `CONFORMANCE_SPEC.md` §5.39), as is Python's `jax` where JAX is installed; Rust's `xla` reached `esm_problem` on 2026-09-22 — the emitter over the tape now builds the Problem's right-hand side and the Jacobian differenced out of it, and rust is `bindings_required` for `xla` in that tier, on a build that has the feature and the extension. Julia's `:xla` reached `esm_problem` too: the direct StableHLO emitter builds the Problem's right-hand side, compiled once per build, and hands the solver a finite-difference Jacobian through it, so every Julia member of the vocabulary is reachable from the stable entry point. | Julia, Python, Rust |
| 22 | Rust `Compile` | Rust already exports an enum `Compile::{Auto, Always, Never}`, which decides whether a right-hand side is built **at all** — the static-versus-dynamic question — and says nothing about *which* compiler builds it. Beside item 21's `Compiler` the two names differ by one letter and mean different things, which is exactly the confusion §2 exists to prevent — and the collision is worse on the struct than on the type, since item 21 puts a field `compiler` next to the existing field `compile` on the same `ProblemOptions`. | Rename the type to `Rhs::{Auto, Always, Never}` and the field to `rhs`, keeping `Compile` as a deprecated type alias for one minor (§10). `Compile` is `extension` tier, so the rename is a minor. **DONE (compiler selection):** the enum is `Rhs`, the field is `ProblemOptions::rhs`, and `pub type Compile = Rhs` carried `#[deprecated(since = "0.2.0")]` for its one minor; the alias is removed. | Rust |
| 23 | `build_evaluator` | §5.8 kept it as a documented extension seam on two grounds: it is the entry point for a caller who wants the compiled right-hand side without a Problem around it, and it has substantial downstream use. Item 21 answers both — `esm_problem(…; compiler=:xla)` *is* the compiled right-hand side, and the downstream use is one package, which migrates to that call. | **DONE.** `build_evaluator` is removed: the build is private behind `esm_problem`, and the package's own tests and conformance adapters build through the documented, unexported `EarthSciAST.Internal.build`, which flattens first and so builds exactly what `esm_problem` builds (not cross-binding API, not for callers outside this repository). The deprecated alias is gone; the downstream callers named below must move off it. The forcing-buffer seam re-hung on the Problem — `forcing_buffers(prob)` / `forcing_buffer_index(prob)` answer for **every** compiler, not only for an out-of-place build, and `sync_forcing!` takes that container — and the compiler half of `BuildInspection` is `compiler_report`, which a `BuildInspection` and an `EsmProblem` now both answer. Every in-package caller (src, ext, scripts, test, docs) moved off the name. `BuildInspection` itself stays exported: `esm_problem`'s `inspect` keyword takes one, and a build that REFUSED leaves no Problem to read the partial report off. ReSEACT (`run_reseact_reactant.jl`, `tools/adjoint_gradient.jl`, `tools/rx_adjoint_check.jl`, `tools/sensitivity_forward.jl`, `tools/diag/*`, `prototypes/*`) calls `EA.build_evaluator(doc; form = :oop, …)` on each half of an operator-split document, reads `EA.forcing_buffers(fo)` off the product, mirrors it to device arrays and re-syncs with `EA.sync_forcing!` at each cadence boundary, and then traces its OWN macro step — advection plus sub-cycled chemistry over one window — of which the emitted right-hand side is a COMPONENT. `EarthSciASTDiff.prepare_jacobian` reaches the same seam through `build_kwargs = (; form = :oop, …)`. With the alias removed those calls fail; they can reach the same build through `EarthSciAST.Internal.build`, which is not public API. Julia callers that own a Reactant trace can build and compose several selected right-hand sides with `operator_ir` and `emit_fragment`, passing live forcing explicitly. Remaining Problem-level work includes wiring device refresh under `compiler = :xla` and a replacement for `prepare_jacobian`'s `build_kwargs`. | Julia |
| G-2 | `supported_migration_targets` | TypeScript and Rust spelled it `get_supported_migration_targets`; Julia, Python and Go spell it `supported_migration_targets`. One capability under two canonical names, so the manifest carried two `stable` entries for it. | **TypeScript DONE (phase 6).** `supportedMigrationTargets()` added at the canonical name over the same table `migrate` / `canMigrate` use; `getSupportedMigrationTargets` stays a deprecated alias for one minor (§10), the same function object. **Rust DONE (phase 6)** as well (`a154aa171`): `supported_migration_targets` is the definition, `get_supported_migration_targets` a `#[deprecated]` delegate. Both spellings fold under the canonical name via `ALIAS_OVERRIDES`, so the manifest carries one entry, not two. | TypeScript, Rust |
| G-3 | `build_reference_graph` | Exported by Julia, Python, Rust and Go; **absent in TypeScript** — a four-of-five gap in a `stable` symbol that no row above covered. | **DONE (phase 6).** TypeScript gains `buildReferenceGraph`, plus the rest of the module's public surface (`resolveReferences`, `ReferenceGraph`, `ReferenceVertex`, `ReferenceEdge`, `VertexKind`, `EdgeKind`, `ReferenceResolutionError`), so the family is 5/5. See item 17 for the signature and the cross-binding verification. | TypeScript |
| H-4 | Python layering | Python re-exported the whole `data_sources` loader stack through the top-level `__all__` — 32 spellings, of which 29 were `extension`-tier and Python-only — so `import earthsci_ast` handed you a data-loading toolkit as well as a format library. `xarray` and `netcdf4` sat in the BASE dependency set, which a comment justified as "the IO tier hard-depends on them". | **DONE (phase 6).** The premise was measured FALSE: no module under `earthsci_ast/` imports `xarray` or `netCDF4` at module scope — `xarray` is imported inside `data_sources._xarray._default_xarray_opener`, and `netCDF4` is never imported by this package at all (it is the engine xarray selects). With all three of `xarray` / `netCDF4` / `scipy` blocked by an import hook, `import earthsci_ast` already succeeded and `__all__` was still the full 272, so nothing had to be restructured to make the split possible. The 29 `extension` spellings left `__all__` and now live only on `earthsci_ast.data_sources`; Python's declared surface is **272 -> 243**. The three `stable` spellings in that block — `apply_unit_conversion`, `parse_unit_conversion`, `UnitConversionError` — were **deliberately KEPT** at the top level: Julia defines them in core `src/unit_conversion.jl` (not `EarthSciASTEarthSciIOExt`), TypeScript exports `UnitConversionError` from its index, and §6 carries all three as `stable`, so dropping them would have made Python the sole non-conformant binding and downgraded a stable symbol. The manifest's `stable` count is unchanged at 272 — every symbol removed was `extension`. `xarray` / `netcdf4` moved to a new `data` extra; `scipy` had already moved to `simulate` in an earlier round, per esm-libraries-spec §2.4 / §2.5.9. A missing optional dependency is reported at the point of use, naming the extra. | Python |

---

## 9. How the surface is enforced

Five tests, one per binding, each asserting in **both** directions that the
binding's declared surface equals `api-surface.json`:

| Binding | Test | Reads |
|---|---|---|
| Julia | `pkg/EarthSciAST.jl/test/api_surface_test.jl` | `names(EarthSciAST)` |
| TypeScript | `pkg/earthsci-ast-ts/src/api-surface.test.ts` | the `index.ts` re-export list |
| Python | `pkg/earthsci-ast-py/tests/test_api_surface.py` | `earthsci_ast.__all__` |
| Rust | `pkg/earthsci-ast-rs/tests/api_surface.rs` | the crate root's `pub use` / `pub const` |
| Go | `pkg/earthsci-ast-go/pkg/esm/api_surface_test.go` | a `go/ast` walk of package `esm` |

Each also checks kinds — a manifest `error` must be a throwable, a manifest
`type` must not be a function — and each guards against passing vacuously if its
parser matches nothing.

A cross-cutting check runs all five extractions at once:

```bash
python3 scripts/extract-api-surface.py --check
```

### Notes on the mechanisms

- **TypeScript** parses `index.ts` rather than importing it, because roughly a
  fifth of the surface is `export type` and erased at runtime — a runtime
  `import * as api` would silently miss all of it. The wildcard
  `export * from './types.js'` cannot be enumerated without resolving the
  barrel, and its members are schema-derived and churn with `esm-schema.json`,
  so the manifest pins the **barrel list** instead: adding or removing a
  wildcard re-export is still a surface change that must be declared.
- **Rust** would ideally use `cargo public-api`. It is not installed here
  (`cargo public-api --version` → `no such command`) and requires a nightly
  toolchain, since it drives `rustdoc`'s unstable JSON output. The test is the
  vendored equivalent: it parses the crate root — the only source of
  `earthsci_ast::<name>` paths — and additionally proves **at compile time**
  that a representative sample of the manifest's names really resolve, which
  catches a `pub use` naming something that no longer exists behind a `cfg`.
  If `cargo public-api` becomes available, replace the textual half; keep the
  compile-time half.
- **Go** covers package-level `func` / `type` / `const` / `var`. Methods on an
  exported type are covered by that type's entry rather than listed separately:
  the manifest records the symbols a caller can name as `esm.X`, and a method is
  reachable only through its receiver.
- **Julia** reads `names(EarthSciAST)` rather than parsing the `export` block,
  so what is asserted is what a caller can actually reach after
  `using EarthSciAST`.

### Changing the surface

1. Make the change.
2. `python3 scripts/gen-api-surface.py`
3. Review the diff to `api-surface.json`. A new symbol lands in `extension`
   unless two bindings export it.
4. Record the tier decision in this document. A new `stable` symbol needs a row
   in §6; a `stable` symbol that is being *removed* needs a major version.

---

## 10. Change policy

| Tier | Add | Rename | Remove | Change kind |
|---|---|---|---|---|
| stable | minor | major (alias for ≥1 minor first) | major | major |
| extension | minor | minor (alias encouraged) | minor | minor |
| private | any time | any time | any time | any time |

A **deprecation alias** keeps the old name exported and in the manifest, in the
same tier, for at least one minor release. The alias is a manifest entry with
multiple spellings for that binding — the shape `apply_unit_conversion` and
`derive_odes` already use — so the surface tests keep asserting both.

Promoting `extension` → `stable` is a minor. Demoting `stable` → `extension` is
a major, because it removes a compatibility promise.

Argument-level changes are governed the same way: adding an optional keyword is
a minor, renaming or reordering an argument of a `stable` function is a major.
The §8 SciML renames are therefore major-or-aliased, not silent.

### Deprecations in flight

| Name | Binding | Since | Replacement | Removed in |
|---|---|---|---|---|
| `to_json(::Graph)` methods | Julia | §8 item 8 | `to_json_graph` | the next major |
| `deriveODEs` | TypeScript | §8 item 5 | `deriveOdes` | the next major |
| `getSupportedMigrationTargets` | TypeScript | §8 item G-2 | `supportedMigrationTargets` | the next major |
| the container-suffixed edit operations (`add_variable_to_model`, `remove_coupling_from_file`, `merge_esm_files`, …) | Python | §8 item 7 | the bare verbs (`add_variable`, `remove_coupling`, `merge`, …) | the next major |
| `validate_complete` | Rust | §8 item 13 | `validate_text` | the next major |
| `get_supported_migration_targets` | Rust | §8 item G-2 | `supported_migration_targets` | the next major |
| `build_reference_graph_with_index_sets` | Rust | §8 item 17 | `build_reference_graph` with its trailing `index_sets` argument | the next major |
| `ReferenceError` | Rust | §8 item 10 | `ReferenceResolutionError` | the next major |

The removal release follows the alias's tier in the table above: a spelling of
a `stable` symbol leaves at a major, an `extension` one at a minor.

**An alias stays exported until it is removed**, as the rule above requires.
Its purpose is that a downstream keeps running while it migrates.

---

## 11. What phase 1 did not settle

- **Argument contracts below §5.** §5 pins the ~60 operations that carry the
  format. The remaining `stable` symbols are pinned by name, kind, and tier
  only; harmonizing their argument lists is phase 2.
- **Error taxonomy.** The eight flatten errors are already cross-language, but
  the rest of the error surface is not: `EsmError` (Rust), `EarthSciAstError`
  (Python), `DiagnosticError` (Go) and `EsmMachineryError` (TypeScript) are four
  different root types with no stated relationship.
- **Return-container ordering.** Rust returns sorted `BTreeMap`s in some places
  and unordered `HashSet`s in others. Ordering is observable and should be part
  of the contract.
- **The wildcard barrel.** TypeScript's `export * from './types.js'` is pinned
  as a barrel, not member by member. Enumerating it means generating the
  manifest from the schema, which is the right long-term answer and out of scope
  here.
- **`esm-libraries-spec.md` §5.** Now superseded by this document for API
  surface, and pointed here from its own heading. Phase 6 fixed the two tier
  labels this row used to flag: §5.4 (Rust) now reads "Core + Analysis +
  Simulation" and §5.5 (Go) "Core + Analysis", with the Go description
  rewritten. The parenthetical that once justified the Rust label — "exports
  `simulate`, `simulate_array` and `prepare`" — no longer holds either: phase 4
  deleted `simulate` and `prepare` from every binding, and `simulate_array` is
  a module, not an exported function. Rust's Simulation tier now rests on
  `esm_problem` / `solve` / `compile_array`. Its §2.4.4 conformance table is
  still stale. Reconciling or retiring that section is follow-up work.
