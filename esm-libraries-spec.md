# ESM Library Specification

> **esm 1.0.0.** Two changes here matter for tooling. (1) Variables have two
> declared types, `unknown` and `parameter`; ODE-state-ness and observed-ness are
> DERIVED (esm-spec §6.3.1). (2) A data source is no longer a COMPONENT — it has
> no variables, is not a coupling endpoint or subsystem, and is therefore not a
> node in `component_graph()`. External data reaches a model as a parameter whose
> `update` draws from a `data_sources` entry. Graph surfaces that modelled
> loaders as nodes need updating accordingly. See
> `docs/content/rfcs/unified-variable-model.md`.

**Companion Libraries for the EarthSciML Abstract Syntax Tree Format — esm 1.0.0**

## 1. Overview

This document specifies the requirements and architecture for libraries that read, write, manipulate, validate, and optionally simulate models defined in the ESM format (`.esm` files). Each library must provide a consistent developer experience in its host language while mapping faithfully to the ESM JSON Schema.

**Companion schema:** The authoritative type definitions, operator enums, and structural constraints are in [`esm-schema.json`](esm-schema.json) (same directory as this document). This spec describes behavior, algorithms, and API surfaces; the schema is the single source of truth for field names, types, required properties, and allowed values.

### 1.1 Design Goals

1. **Fidelity** — Round-trip an `.esm` file through load → manipulate → save without information loss.
2. **Readability** — Render models as mathematical notation: LaTeX and Typst math, and whole documents as Markdown or Typst source.
3. **Editability** — Programmatic manipulation of models: substitution, simplification, adding/removing components.
4. **Validation** — Schema validation, structural consistency checks, and unit analysis.
5. **Interoperability** — Libraries in different languages produce and consume identical `.esm` files.
6. **Simulation** (desired) — Convert ESM models into runnable ODE/SDE/jump problems where feasible.

### 1.2 Capability Tiers

Each library implementation is classified into tiers:

| Tier | Capabilities | Required for |
|---|---|---|
| **Core** | Parse, serialize, pretty-print, substitute, validate schema, flatten coupled systems to single equation system with dot-namespaced variables | All languages |
| **Analysis** | Unit checking, stoichiometric matrix computation | All languages |
| **Simulation** | Convert to native ODE system and solve numerically; Julia converts the flattened system to an MTK `System` (ODE systems only; a system with a continuous spatial dimension is discretized first) | Julia (MTK), Python (SymPy + SciPy), optionally others |
| **Full** | Bidirectional MTK/Catalyst conversion, coupled system assembly, operator dispatch | Julia only (initially) |

> **Retracted from the Analysis tier: conservation-law detection and equation
> counting.** Both were listed here as required of all languages, and **no
> binding has ever implemented either under any exported name** —
> `api-surface.json` carries no `conservation_laws` / `detect_conservation_laws`
> and no `equation_count` / `count_equations` in any of the six columns. (The
> two near-misses are unrelated: Go's `ErrorEquationCountMismatch` is a
> validation error CODE, and `substitute_in_equations` is a substitution
> helper.) Phase 6 recorded the gap; the 1.0.0 release removes the claim rather
> than shipping a tier definition that five bindings do not meet. Restoring
> either capability means implementing it in all five and re-adding the row —
> not editing this table alone.

---

## 2. Common Architecture

All libraries share the same conceptual layering regardless of implementation language.

### 2.1 Layer Diagram

```
┌─────────────────────────────────────────────┐
│              User-Facing API                │
│  load() / save() / display() / substitute() │
├─────────────────────────────────────────────┤
│            Validation Layer                  │
│  schema / structural / units                 │
├─────────────────────────────────────────────┤
│          Expression Engine                   │
│  AST ↔ symbolic repr / pretty-print / eval   │
├─────────────────────────────────────────────┤
│        Data Model (Type System)              │
│  EsmFile, Model, ReactionSystem, Expression…│
├─────────────────────────────────────────────┤
│         JSON Parse / Serialize               │
│  Schema-aware deserialization                │
└─────────────────────────────────────────────┘
```

### 2.1a Error Handling

The `load()` function must **throw** (or return an error, in languages without exceptions) when given invalid JSON. Specifically:

- **Malformed JSON** (syntax errors): Throw a parse error immediately. Do not attempt recovery.
- **Valid JSON that fails schema validation**: Throw a validation error with the list of schema violations. Libraries must not silently accept invalid files.
- **Valid JSON that passes schema validation but fails structural validation**: `load()` succeeds (returns an `EsmFile`), but the structural issues are reported by the separate `validate()` function. This allows loading partially invalid files for inspection and repair.

### 2.1b Subsystem Reference Resolution

Before validation or any other processing, `load()` must resolve all subsystem references (objects with a `ref` field) to their inline definitions. This ensures the rest of the pipeline operates on a fully expanded in-memory representation.

**Resolution algorithm:**

1. Walk all `subsystems` maps in the loaded file (in both `models` and `reaction_systems`, at any nesting depth).
2. For each subsystem value that is a reference object (has a `ref` field):
   a. Determine the reference type:
      - If `ref` starts with `http://` or `https://`, fetch the content from the URL.
      - Otherwise, treat it as a local file path. Resolve relative paths against the directory of the referencing file.
   b. Parse the referenced file as a valid ESM file.
   c. Extract the single top-level model or reaction system from the referenced file. If the file contains zero or more than one top-level system, report an error.
   d. Replace the reference object with the resolved model or reaction system definition.
3. Resolution is recursive: a referenced file may itself contain subsystem references. Resolve depth-first.
4. Libraries must detect circular references (file A references file B which references file A) and report an error rather than entering infinite recursion.

**Error handling:**

| Condition | Behavior |
|---|---|
| Local file not found | Throw/return error with path and context |
| URL unreachable or returns non-200 | Throw/return error with URL and HTTP status |
| Referenced file is not valid JSON | Throw/return error with path/URL and parse error |
| Referenced file has zero or multiple top-level systems | Throw/return error identifying the file and the count of systems found |
| Circular reference detected | Throw/return error listing the cycle |

After resolution completes, the in-memory representation is indistinguishable from a file with all subsystems defined inline. All subsequent validation, editing, and conversion operates on the resolved representation.

### 2.1c Definition Import Resolution (esm-spec §9.7)

Definition imports resolve in the same load phase as subsystem references, with the same reference formats and the same visited-set cycle detection, but target **operator-library files** (top-level `operators`; esm-spec §9.7.1) instead of single-component files.

**Resolution algorithm:**

1. Collect `operator_imports` arrays: on every `model` / `reaction_system`, and at the top level of a library file being imported.
2. For each entry, in array order:
   a. Load `ref` exactly as in §2.1b step 2a-b (URL vs relative path; shared visited set for cycle detection → `operator_import_cycle`).
   b. Verify the target is a pure operator-library file — top-level `operators` present; no `models` / `reaction_systems` / `data_sources` / `coupling` / `domain` (`operator_import_not_library`).
   c. Recurse into the target's own `operator_imports` (depth-first).
   d. Instantiate the target with the edge's metaparameter `bindings` (esm-spec §9.7.6): close the named metaparameters, re-export the rest into the importer's metaparameter scope, fold structural integer sites, substitute expression-position occurrences.
   e. Apply `only` filtering (`operator_import_unknown_name` for unknown names).
   f. Merge the target's `index_sets` into the importing document's registry (deep-equal idempotent; `operator_import_index_set_conflict` otherwise).
   g. Append the target's effective definition sequence to the importer's (esm-spec §9.7.4); dedup deep-equal duplicates; `operator_import_name_conflict` for non-equal same-name collisions.
3. After all imports resolve: close and fold the root document's metaparameters (loader-API bindings, then defaults; `metaparameter_unbound` if still open), inline definition-body references in topological order (esm-spec §9.7.3), then run the §9.6.3 rewrite fixpoint.

`load()` implementations MUST accept an optional metaparameter-bindings argument (name → integer) applied to the root document (esm-spec §9.7.6 binding site 4).

**Error handling:** as the §2.1b table, plus the `template_import_*` / `metaparameter_*` diagnostics of esm-spec §9.6.6.

After resolution, neither `operator_imports` nor `metaparameters` nor top-level `operators` is visible downstream; round-trip emits the expanded, folded form (esm-spec §9.7.6).

### 2.2 Data Model

Every library must define typed representations for:

| ESM concept | Type name (suggested) | Notes |
|---|---|---|
| Top-level file | `EsmFile` | Contains all sections |
| Expression AST | `Expr` | Recursive: `Num`, `Var`, `Op` |
| Equation | `Equation` | `{lhs: Expr, rhs: Expr, _comment?: string}` |
| Affect equation | `AffectEquation` | `{lhs: string, rhs: Expr}` |
| Model variable | `ModelVariable` | `state`, `parameter`, or `observed` |
| Model | `Model` | Variables, equations, events |
| Species | `Species` | Units, default, description |
| Reaction | `Reaction` | Substrates, products, rate |
| Reaction system | `ReactionSystem` | Species, parameters, reactions, events |
| Continuous event | `ContinuousEvent` | Conditions, affects, affect_neg |
| Discrete event | `DiscreteEvent` | Trigger, affects, discrete_parameters |
| Functional affect | `FunctionalAffect` | Handler reference |
| Data source | `DataSource` | STAC-like ingest description: `kind`, `source`, `temporal`, `select`, `record_filter`, `extent`. NOT a component — it exposes no variables and is consumed by a parameter's `update` (esm-spec §8). |
| Operator | `Operator` | Registered by ID |
| Coupling entry | `CouplingEntry` | Discriminated union on `type` |
| Domain | `Domain` | Temporal, spatial, BCs, ICs |
| Reference | `Reference` | doi, citation, url, notes |
| Metadata | `Metadata` | Name, authors, tags |

#### 2.2.1 Optional Fields

Several data model types support optional fields for enhanced documentation and debugging:

**Equation `_comment` field**: The `_comment` field is an optional string that provides human-readable documentation about an equation's purpose or mathematical meaning. This field is commonly used in examples and test files to clarify the physical interpretation of equations.

Examples of usage:
- `"_comment": "Fast consumption of A: dA/dt = -k_fast*A + k_slow*B"`
- `"_comment": "Momentum equation x-direction with viscous terms and pressure gradient"`
- `"_comment": "Logistic equation: dp/dt = r*p*(1 - p/K)"`

The comment field is purely for documentation and has no effect on model behavior or validation. Libraries should preserve comments during round-trip serialization and may optionally display them in pretty-printed output or debugging interfaces.

### 2.3 Expression Engine Requirements

The expression engine is the heart of every library. It must support:

#### 2.3.1 Construction

- Build expressions programmatically: `Var("O3")`, `Op("+", [Var("a"), Num(1)])`.
- Parse from ESM JSON (the `Expression` type in the schema).

#### 2.3.2 Math display

Show an expression or an equation as math, and read it back:
`print_math(e, names, format)` writes LaTeX (format `markdown`) or Typst math
(format `typst`), and `parse_math(text, names, format)` is its exact inverse
under the same names (API_SPEC §5.1). For `D(O3, t) = (-k) * O3 * NO + j * NO2`
with every name declared:

| Format | Output |
|---|---|
| LaTeX | `\frac{\mathrm{d} \mathrm{O_{3}}}{\mathrm{d} t} = \left(-k\right) \mathrm{O_{3}} \mathrm{NO} + j \mathrm{NO_{2}}` |
| Typst | `(dif upright("O")_3)/(dif t) = (-k) upright("O")_3 upright("NO") + j upright("NO")_2` |

The exact spellings are the Lean model's
(`Esm.Document.Math.*`) and are pinned byte for byte by
`tests/conformance/document_format/`. Language-native code output (Julia:
`D(O3) ~ -k * O3 * NO + j * NO2`) is desired.

#### 2.3.3 Substitution

Replace a variable or subexpression with another expression:

```
substitute(expr, {"T": Num(298.15)})                    # variable → constant
substitute(expr, {"k1": Op("*", [Num(1.8e-12), ...])})  # variable → expression
substitute(expr, {"_var": Var("O3")})                    # placeholder → variable
```

Substitution must be recursive and handle hierarchical scoped references (`"Model.Subsystem.var"` — see the ESM format spec Section 4.3 for the full resolution algorithm).

#### 2.3.4 Structural Operations

- `free_variables(expr) → Set<string>` — all variable references in the expression.
- `free_parameters(expr) → Set<string>` — subset that are parameters (requires model context).
- `contains(expr, var) → bool` — whether a variable appears in the expression.
- `simplify(expr) → Expr` — optional algebraic simplification (language-dependent). At minimum, implementations should fold constant arithmetic (e.g., `2 + 3` → `5`, `x * 1` → `x`, `x + 0` → `x`, `x * 0` → `0`). Deeper algebraic simplification (factoring, trigonometric identities, etc.) is language-dependent and not required for conformance.
- `evaluate(expr, bindings: Map<string, number>) → number` — numerical evaluation. All variables and parameters must be present in `bindings`; if any variable is unbound, the function must raise an error listing the unbound variables. (Partial evaluation is the responsibility of `substitute`, not `evaluate`.)

#### 2.3.5 Serialization

Convert expression tree back to ESM JSON format (the inverse of parsing). Must produce output that validates against the schema and round-trips identically.

### 2.4 Library Scope and Dependency Policy

**Libraries set up systems; they do not solve them.** The general scope of an EarthSciAST library is to parse, validate, edit, flatten, and convert ESM format files into simulation-ready native solver objects (e.g., `ModelingToolkit.System` in Julia, SciPy-compatible function handles in Python, `diffsol` `OdeProblem` in Rust). **Libraries SHOULD NOT embed their own ODE/PDE solver nor export wrapper functions that perform actual time integration.** This keeps the runtime dependency graph small, avoids version-pinning disputes with downstream solvers, and lets users pick the solver appropriate for their problem.

#### 2.4.1 Rationale

- **Dependency weight.** ODE/PDE solvers bring large transitive dependency trees (SciPy pulls NumPy + BLAS + LAPACK; `OrdinaryDiffEq.jl` pulls the full DifferentialEquations.jl ecosystem with dozens of subpackages). Libraries that only construct systems can ship with far smaller runtime footprints.
- **Solver choice.** Users are better positioned to pick solvers than library authors. A library that hard-codes BDF forces everyone into that solver; a library that produces a native system object lets each user plug in Tsit5, Rosenbrock23, Radau, or a custom method.
- **Browser and embedded targets.** Smaller runtimes are easier to compile to WebAssembly or run in constrained environments. This matters specifically for the Rust + WebAssembly browser-simulation path (`earthsci-ast-rs` + `diffsol`) where every transitive dependency adds to the `.wasm` bundle size.

#### 2.4.2 Testing Requirement for Simulation-Capable Packages

Libraries at a tier that produces simulation-ready systems (currently: Julia via MTK, Python via SciPy-compatible lambdified RHS, Rust via `diffsol` integration) **MUST include integration tests that run an actual simulation end-to-end** — call the solver, integrate forward in time, and assert numerical correctness of the resulting trajectory against an analytical solution (where available) or a published reference (e.g., Robertson's stiff benchmark for chemistry, exponential decay for first-order kinetics). The test suite must demonstrate that the system objects produced by the library are actually solvable, not merely constructible.

**Rationale.** A library can construct an ODE system object that looks correct (right state variables, right parameters, right equation count) but fails when a solver tries to integrate it — due to subtle issues like non-numeric expression nodes, missing initial conditions, unit mismatches, or singular Jacobians. Construction-only tests do not catch these. The only reliable way to verify a system is simulation-ready is to simulate it. The solver used for these tests is a **test** dependency, not a runtime dependency — it does not affect the shipped package's dependency footprint.

- **PDE test discretization (minimum viable).** For PDE tests specifically, use the *minimum* number of grid points that verifies correctness, not numerical accuracy. PDE test cost scales poorly — a 3D test with a 20×20×20 grid is 8000 DOFs and will dominate CI wall-time. The library test suite validates that the system constructor produces a solvable `PDESystem` and that the coupling rules apply correctly, not that the underlying solver achieves a particular numerical convergence rate (that is the solver project's validation, not the library's). Concrete guidance: 1D PDE tests use 5–10 grid points; 2D PDE tests use 3×3 to 5×5; 3D PDE tests use 3×3×3 (avoid larger than 5×5×5 unless the test is specifically validating spatial convergence). Flux boundary condition tests only need enough grid points to evaluate the BC at least once on the boundary — 3–5 per direction is adequate. Assert on structural correctness (right shape, no NaN, conservation holds to within 1%), not pointwise analytical-solution matching.

#### 2.4.3 Preferred Patterns

- **Python.** The solver (`scipy.integrate`) is a test dependency. The runtime package imports it lazily only inside simulation entry points, or the simulation entry point is gated behind an optional `simulate` extra (e.g., `pip install earthsci-ast[simulate]`).
- **Rust.** The solver (`diffsol`) is a feature-gated dependency. A `simulate` Cargo feature brings `diffsol` in; users who only need parse/validate/flatten/graph can depend on the crate without the `simulate` feature and avoid the solver transitive weight.
- **Julia.** The solver (`OrdinaryDiffEq` or a specific subpackage like `OrdinaryDiffEqRosenbrock`) is a test dependency declared in `[targets].test` of `Project.toml`, **not** in `[deps]`. For users who want a one-line simulate API, the library provides a Julia package extension (e.g., `EarthSciASTSolverExt.jl` via a `weakdep` on `OrdinaryDiffEq`), loaded only when the user explicitly does `using OrdinaryDiffEq` alongside the main package. The extension approach preserves the "library sets up systems but does not solve" principle while still giving users easy access to simulation when they want it.

#### 2.4.4 Current Conformance Status

*Informative — update as things change.*

| Library | Status | Notes |
|---|---|---|
| Python (`earthsci_ast`) | ✅ conforms | `tests/test_simulation.py` calls `scipy.integrate.solve_ivp` on multiple canonical problems and asserts trajectory correctness. |
| Rust (`earthsci-ast-rs`) | ✅ conforms | Runs Robertson, exponential decay, reversible, and autocatalytic problems through `diffsol`. *Row updated 2026-08-24:* the recommended follow-up is done — `diffsol` is now `optional = true` behind a `solve` feature (in `default`), so a consumer that only parses/validates/flattens/graphs can drop it. Verified: `cargo tree --no-default-features -e normal` reports zero `diffsol`, and `cargo build --lib --no-default-features` is clean. This is what §2.5.9 requires of every simulation-capable binding. |
| Julia (`EarthSciAST.jl`) | ✅ conforms | *Row corrected 2026-08-24; it was stale on both of its stated grounds.* `real_mtk_integration_test.jl` contains zero `@test_skip`, and `mtk_export_test.jl` solves both the original and the round-tripped MTK problem and compares trajectories. The tree-walk path additionally asserts analytic values end-to-end — `simulate_run_test.jl` against `A0·exp(-(k1+k)t)`, plus `conformance_scalar_ic`, `subsystem_loader`, `build_once_spatial_field` and `wildfire` against golden trajectories. `esm_problem_test.jl` now also integrates through `solve`, and pins retcode discrimination, the `init`/`step!`/`solve!` lifecycle, name-indexing, and an ensemble sweep. |

### 2.5 The Simulation Problem (Julia, Python, Rust)

*Normative for simulation-capable bindings. TypeScript and Go implement none of
this — they have no Problem type, by decision, and stop at the flattened system.*

§2.4 says a library sets systems up and does not solve them. This section says
what "set up" produces: **one noun, `Problem`, and one verb, `solve`.** The
SciML common interface is the model, and §4 of `API_SPEC.md` makes its spellings
canonical in every binding.

#### 2.5.1 `simulate` does not exist

There is no `simulate` entry point in any binding. A run is always two steps:

```
prob = esm_problem(input, tspan; p, u0, providers, ...)   # build once
sol  = solve(prob; alg, abstol, reltol, saveat, ...)      # run per-knob-set
```

The two steps are separated because their costs differ by orders of magnitude
and their inputs differ in kind. Construction is deterministic per document: it
rewrites, invents values, fetches gated data, and compiles. `solve` varies only
per-run knobs. A single `simulate` call conflates them, and every binding that
had one grew a second, `prepare`-shaped entry point next to it precisely because
callers needed the split — Julia and Python already carried both, spelled
differently and with different arguments.

`prepare` is therefore *replaced by* Problem construction, not kept alongside
it. `PreparedModel` and `Prepared` are the same concept under a local name;
`Problem` is that concept under the canonical one.

#### 2.5.2 Construction

Construction absorbs the whole deterministic-per-document pipeline: the pushdown
rewrite, value invention, the gated fetch of provider data, and the compile of
the right-hand side. It takes the document (a path, a native document, a typed
document, or a `FlattenedSystem`), the integration interval, and the bindings
that fix a *document* rather than a *run* — parameters, initial state, data
providers, metaparameters, and the model to build when the file holds several.

A binding MAY expose additional construction arguments for its own build
observability (Julia's `inspect`, Rust's progress observer). Those are extension
seam, not stable API.

**A failed build RAISES; it does not return a code.** Construction is where the
right-hand side is compiled, so an unlowerable operator, a cyclic observed graph,
or an undiscretized spatial operator is a *construction* error and MUST be raised
as one. `retcode` (§2.5.3) describes runs that happened; a document that never
became a Problem has no run to describe. This resolves a split the previous
entry points had: `simulate` reported build failures as a failed result while
`prepare` raised.

**A build refuses a document with a broken reference.** `load` stays lenient
about structural errors (§2.1a), and `validate` reports all of them. Construction
refuses on the **reference-integrity** findings only, with the validator's code,
pointer and message:

- `undefined_variable`, `undefined_parameter`, `undefined_species`,
  `undefined_system`, `undefined_index_set`;
- `unresolved_scoped_ref`, `event_var_undeclared`;
- `data_source_undefined`;
- `missing_required_field`.

A finding inside a component's inline `tests` is the test runner's to report
(esm-spec §6.6), because construction does not evaluate tests. Each one names something the document uses and does not declare, so a build
that went ahead would read a value the document does not describe (the silent
failure CONFORMANCE_SPEC §5.23 forbids). The equation-count and unit findings
(`equation_count_mismatch`, `unit_inconsistency`, `unit_parse_error`, …) are NOT
refused at construction yet. The validators still report false positives for
them on valid array, `faq` and multi-model documents, and repairing those is
follow-up work. Until it lands, those findings stay `validate`'s to report.

**A build refuses what it cannot answer for, even where nothing reads it.**
Construction evaluates every state-free observed it materializes, including one
that no state derivative reads. When that value is invalid by the spec, the
build raises the spec's error rather than dropping the observed. A value that is only not yet available — a parameter with
no default, a field a provider fills later — is not invalid, and construction
may still leave it unmaterialized. Likewise, an equation that reads a variable a
`callback` coupling injects is refused with `callback_unregistered`
(esm-spec §9.6.6) when no callback supplying it is registered at construction.
No binding has a seam to register one, so today every such document is refused:
the value is the host's to supply, and a build that went ahead would read a
placeholder.

**`sample_time` defaults to `tspan[1]`, not to zero.** Providers are sampled at
construction, and a literal zero default silently samples the wrong instant for
any run that does not start at `t = 0`. A binding MUST default it to the start of
the integration interval and MUST let a caller override it.

**An `ic` reads its data at the run's start, not at `sample_time`.** An `ic`
right-hand side is evaluated once, at `tspan[0]` (esm-spec §11.4.2), and a
data-fed parameter it reads, directly or through an observed, has the value its
provider gives at `tspan[0]`, the value a solve's first refresh writes there.
When `sample_time` differs from `tspan[0]`, construction's forcing holds the
`sample_time` record and the initial state still reads the `tspan[0]` one; a
binding samples its providers at `tspan[0]` for that purpose without changing
the Problem's forcing. The independent variable in an `ic` right-hand side is
`tspan[0]` too. The initial state is therefore the same whether it is read
before any solve (`initial_state`, API_SPEC §5.8), at the start of a solve, or
after an earlier solve left a later record in the forcing buffer. An `ic`
right-hand side that reads a state is refused at construction with
`ic_reads_state`.

**Construction takes the `compiler`** (§2.5.10), which names WHICH build
strategy produces the right-hand side. It is a document-fixing binding like the
others in this section, not a per-run knob, which is why it belongs here and not
on `solve`. Unspecified, it is `native`, and `native` is strict: a rule that
compiler cannot express is a construction error by the paragraph above, not a
quiet demotion to a slower path.

The vocabulary has three kinds of member, and the default follows from the
roles. **`interpreter`** is deliberately simple and exists as the **correctness
check for the other compilers**. **`native`** is the **universally fast option
with no heavy external dependencies** — the codegen a binding already carries,
its own tape, its own vectorized array library — which is exactly why it is the
default: it is the one member that is both fast and always available. The
remaining members are **specialty compilers**, each special in one of two ways:
`sympy` and `mtk` work only for some documents, and `xla` and `jax` require a
heavy external dependency to exist at all. A binding MUST NOT make `native` depend on
something a caller has to install, and MUST NOT make `interpreter` fast at the
cost of sharing machinery with the compilers it checks.

**"Only some documents" is a promise about REFUSALS, not about coverage
drifting.** A specialty compiler states which constructs it cannot express and
refuses those BY NAME (§2.5.10), so the set of documents it runs is readable
from its refusals rather than discovered a run at a time. `mtk` runs events and
implicit equations, which is what it is FOR; what it gives up is everything the
document carries besides equations — loaded DATA above all, since a provider
field, a caller-supplied array and the projection-pushdown rewrite have no place
in a symbolic system — plus a continuous spatial dimension, which is a different
kind of system (a PDE and its discretization) rather than a gap.

**A compiler that builds a FOREIGN program may index its solution in that
program's own naming.** §2.5.7 keeps name-keyed result access the documented
path, and a binding SHOULD translate where it can; but a solution produced by a
foreign solver carries that solver's symbols, and translating them is not always
possible without breaking that solver's own machinery. Where a binding does not
translate, the Problem's name → state-slot map and its build-time observed
reader remain the portable surface, and the binding MUST say so in the
compiler's documentation rather than leaving a caller to discover it.

`build_evaluator` (Julia) has been **retired from the surface**. Two properties
argued for keeping it — it was the entry point for a caller that wants the
compiled right-hand side without a Problem around it, and it has substantial
downstream use — and `compiler` answers both: `esm_problem(…; compiler = :xla)`
IS the compiled right-hand side, and the downstream use migrates to that call.
It is now private behind `esm_problem`, with a deprecated alias — still
exported, so a bare call keeps working — for one minor that warns and forwards. The forcing-buffer seam re-hangs on the Problem —
`forcing_buffers(prob)` and `forcing_buffer_index(prob)` answer for EVERY
compiler rather than only for the out-of-place build the seam used to require —
and the build-inspection record's compiler half is `compiler_report`, which a
Problem and a build-inspection record both answer. `API_SPEC.md` §8 item 23 is
the reconciliation row, and carries the migration note for the one downstream
package that has not moved yet.

#### 2.5.3 `solve`, and the return code

`solve(prob; alg, abstol, reltol, saveat, callback, maxiters)` runs to
completion. `alg` is the solver algorithm; a binding whose ecosystem has no
first-class algorithm object MAY accept a name.

**Default tolerances are `reltol = 1e-4`, `abstol = 1e-6`, in every binding.**
Before this was settled the three simulation-capable bindings defaulted to three
different pairs spanning six orders of magnitude, so no two of them solved the
same document comparably without the caller naming a tolerance. A default is
what a document gets when its author has expressed no opinion, so it is the
cheapest of the three rather than the most accurate; an author who needs tighter
integration asks for it, under the same option name everywhere.

A test that asserts numerical accuracy MUST pass an explicit tolerance rather
than rely on the default — otherwise it is asserting something about the
library's default rather than about the model.

The result carries a **`retcode`** drawn from the SciML `ReturnCode` vocabulary
— at minimum `Success`, `MaxIters`, `Unstable`, `Terminated`, and a failure code
for a solver-reported error. `retcode` REPLACES the ad-hoc pairs the bindings
carried before it: a `success` boolean beside a free-text `message`, and Rust's
step counters read as a proxy for whether the run finished. A caller MUST be
able to distinguish "ran to `tspan[2]`" from "stopped early, here is why" without
parsing prose.

A binding MAY additionally carry solver statistics; those are informative.

#### 2.5.4 Callbacks: an argument to `solve` REPLACES the Problem's set

Callbacks are declared on the **Problem**, because a callback that refreshes
provider buffers or writes an output stream belongs to the document, not to a
particular run's tolerances.

A `callback` argument to `solve` **replaces the Problem's callback set
entirely.** It does not append, merge, or wrap.

This is the one genuinely ambiguous point in the design, and it is settled this
way deliberately. Silent composition is the more dangerous default: a caller who
passes `callback` to override a Problem-level callback would instead get both,
and two callbacks that both write output or both mutate the same buffer produce
a wrong run rather than an error. Replacement is visible in the result the first
time it is wrong. A caller who wants to *extend* rather than replace reads the
existing set back with `callbacks(prob)` and composes explicitly:

```
solve(prob; callback = compose(callbacks(prob), my_extra_callback))
```

`callbacks(prob)` is stable API in every simulation-capable binding, for exactly
this reason: without it, replacement semantics would make a Problem-level
callback impossible to extend.

**Solver stops are unioned, not replaced.** A Problem's refresh and output
anchors are `tstops` its callbacks *need* in order to be correct — a refresh
callback that is never stopped at silently interpolates across a data boundary.
Replacing the callback set therefore MUST NOT discard the Problem's stops: a
caller-supplied `tstops` is unioned with the Problem's. Replacement is about
*which callbacks run*, not about where the solver is allowed to stop.

**Firing points.** A callback fires at the run's output points and after each
accepted step. A binding whose solver ecosystem has a richer callback vocabulary
(continuous/discrete conditions, affect!/initialize) MAY expose it; this section
fixes only composition and stops, which are the parts that must agree.

#### 2.5.5 `remake`

`remake(prob; p, u0, tspan, ...)` returns a NEW Problem with the named
substitutions applied and everything else shared. It MUST NOT mutate the
original, and it MUST NOT redo the parts of construction the substitution cannot
have invalidated — a changed parameter value does not re-fetch provider data or
recompile the right-hand side.

A `remake` that changes `tspan` changes the start of the run, so the `ic`
right-hand sides are evaluated at the new `tspan[0]` (esm-spec §11.4.2).

`remake` generalizes Julia's `remake_parameters`, which took parameters only.
Refusal behavior is preserved: a substitution that a Problem cannot honor
without a rebuild MUST raise, naming the parameter and the class that makes it
un-substitutable, rather than silently rebuilding or silently ignoring it.

#### 2.5.6 Stepping

`init(prob; ...)` returns an integrator; `step!` advances it; `solve!` runs it to
completion. This is the same lifecycle `solve` performs internally, exposed for
callers that need to interleave their own work with the integration — the
coupling driver in a host model, an interactive session, a progress UI.

**The caller owns the sink lifecycle on this path.** `solve` opens and closes the
Problem's output sinks around the run; a caller driving `init`/`step!` is outside
that bracket and MUST open and close them itself. A binding MUST document how,
and MUST NOT leave a half-written sink as the failure mode for forgetting.

**The document's numerics reach this path too.** `init` is an entry point that
hands a document to an integrator, so it MUST resolve `abstol` / `reltol` on the
esm-spec §2.2.2 chain — call site, then the document's `solver` block, then the
binding default — exactly as `solve` does, and the integrator it returns carries
the resolved values through `step!` and `solve!`. An `init` whose signature
defaults to a concrete tolerance cannot express "the caller named no tolerance",
and so silently pins the document's declaration out of reach; that state MUST be
representable.

#### 2.5.7 Accessing results by name

A solution is indexed by **variable name**, not by position in the state vector.
Julia implements `SymbolicIndexingInterface`; the other bindings expose
name-keyed accessors with the same meaning. Position-indexed access MAY remain
available but is not the documented path: the flattened state ordering is an
implementation detail that coupling can change.

#### 2.5.8 Ensembles

`EnsembleProblem` wraps a Problem plus a per-trajectory rewrite, and solves the
family. It is the canonical form for parameter sweeps, Monte Carlo over declared
distributions, and perturbed initial conditions. Go's orphaned `ParameterSweep` /
`SweepRange` / `SweepDimension` types — a sweep vocabulary in the one binding
with no solver to run it — are deleted rather than harmonized.

#### 2.5.9 Solver dependencies stay optional

§2.4's rule is unchanged by any of the above, and applies to the `solve` half of
it: the solver is a test dependency, an optional extra, a Cargo feature, or a
package extension — never an unconditional runtime dependency. Constructing a
Problem MUST NOT require the solver to be present. Only `solve`, `init`, and
`solve!` may.

"The solver" means the *integrator* — the package that steps the ODE. It does not
mean the solver ecosystem's shared interface and callback vocabulary: a Problem
that composes refresh or output callbacks at construction necessarily needs those
callback constructors at construction, and that is conforming. The line this
section draws is that building a Problem must not drag in a time-stepping
integrator, not that it must be free of every package the solver ecosystem
ships.

#### 2.5.10 Choosing the compiler

A simulation-capable binding has several ways to build a right-hand side — a
tree walk, generated code, a tape, a vectorized overlay, an emitter to a
compiled program, a lambdified scalar form — and absent a `compiler` it chooses
among them by inspecting the document, silently. **`compiler` makes the choice
the caller's and the outcome readable.**

**The vocabulary is closed**, and the same in every binding:
`interpreter`, `native`, `xla`, `mtk`, `sympy`, `jax`. `API_SPEC.md` §5.8 carries the
per-binding spelling and the per-binding coverage table; this section states
what each value MEANS, which is the part a binding must not reinterpret.

- **`native`** — *the universally fast option, with no heavy external
  dependency; the default for that reason.* The binding's compiled or
  vectorized tiers, for **every** document, whatever its shape. A binding MUST
  NOT switch strategy inside `native` on document content: a scalar document
  and a gridded one are built by the same machinery, so that what ran is a
  property of the name and not of the input. `native` covers the whole
  evaluable core: it MAY refuse (below) only the constructs outside its scope —
  events, implicit equations and SDE noise (§9.6.6's `unsupported_construct`;
  a caller that runs the first two itself strips them, §2.5.13),
  and a spatial operator with no discretization rule (`unlowered_operator`,
  which every compiler refuses) — and a refusal of anything else is a defect
  in the binding, not coverage still to come. The conformance tiers hold Julia
  and Rust to this; Python's `native` gaps are recorded there as named
  exclusions.
- **`interpreter`** — *deliberately simple; the correctness check for the other
  compilers, and nothing else.* The reference evaluator, every fast tier off,
  complete over the evaluable core. It carries **no performance promise of any
  kind**, and a binding MUST NOT optimize it into agreement with `native`: its
  whole value is being a second implementation. It is what the other compilers
  are checked against, and a caller selects it to check them.
- **`xla`** — *a specialty compiler, and the kind that needs a heavy external
  dependency.* A program lowered to StableHLO and executed through XLA. Its
  availability is a property of the BUILD and of the process, not of the
  document: a binding that cannot load or start its XLA runtime answers
  `compiler_unavailable` naming what to install, and MUST NOT answer by
  building a different compiler. Where the emitted program does not cover
  every evaluation the Problem performs — a binding may emit the right-hand
  side and nothing else — the passes outside it MUST NOT be served by an
  evaluator that declines on its own terms, because such an evaluator is what
  makes the refusal below unenforceable: it puts rules back on a per-cell walk
  with nothing in the report to show for it. Serving them from whatever
  representation the emitter itself consumed satisfies this, because that
  representation has already been gated. A binding states in its documentation
  which passes the emitted program covers.
- **`mtk`** — *a specialty compiler, and the kind that runs only some
  documents.* A ModelingToolkit system, structurally compiled and run through
  its own problem. It is the one compiler that runs **events and implicit
  equations**, the constructs §9.6.6's `unsupported_construct` has the other
  compilers refuse; a refusal of one of those constructs SHOULD name it. What
  it refuses instead is the document's non-equation content: a parameter or
  field fed by LOADED DATA (a provider, an array supplied at the call, the
  projection-pushdown rewrite), a CONTINUOUS spatial dimension, a geometry
  operator, and a time derivative of an expression — which credits no state and
  is an implicit equation spelled wrong rather than a derivative.
- **`sympy`** — *a specialty compiler, and the kind that runs only some
  documents.* A lambdified SymPy **scalar** right-hand side. It refuses array
  documents, and it refuses an algebraic constraint it cannot solve rather than
  dropping the equation.
- **`jax`** — *a specialty compiler, and the kind that needs a heavy external
  dependency.* A right-hand side compiled through JAX, offered by the Python
  binding only. As for `xla`, its availability is a property of the
  installation and the process, not of the document: without JAX, on a Python
  older than 3.12, or with JAX's 64-bit mode off, the binding answers
  `compiler_unavailable` naming what is missing. Naming it changes how the
  right-hand side is evaluated, not who integrates it: `solve` runs the same
  host integrator as the binding's other compilers, unless the caller names
  another. Its results agree with the
  other compilers' within a tolerance and not to the bit
  (`CONFORMANCE_SPEC.md` §5.38.2). It is meant to cover what `native` covers,
  so a refusal of anything else is a gap to close.

**The default is `native`, and it is strict.** A binding MUST build under
`native` when no compiler is named. It MUST NOT choose `interpreter`, or any
other value, on the grounds that the document is small, unshaped, or awkward.

**A refusal is a hard error, and it is never a fallback — for every compiler.**
`CONFORMANCE_SPEC.md` §5.38.3 states this for the compiled backends; it is
general. A compiler that cannot run a rule of a document MUST raise
`compiler_refused_rule` at CONSTRUCTION, naming the compiler, the rule (an
equation or an observed, component-qualified) and the reason. It MUST NOT run
that rule on a slower path, a partial lowering, or a host callback. **The rule
covers every evaluation the compiler performs for the Problem**, not the
right-hand side alone: the materialization of constants and static observeds at
construction, the per-segment seed, the right-hand side, and the observeds
reported at output times are all under it, because each of those is a place a
binding evaluates rules and each can walk the tree per cell. So are the
evaluations construction performs OUTSIDE the compiled rule set: a document
with nothing to integrate still has its observed graph evaluated, and by the
compiler the caller named, not by an evaluator chosen because there is no
right-hand side; a build pipeline that materializes a relational or ingesting
document's observeds evaluates them for the Problem; and so does a field
initial condition. Each appears in the per-rule record below, and one a strict
compiler could only walk per cell is refused like any other rule. An inline
test's analytic `reference` (esm-spec §6.6.5) is not under the rule: it is the
test's oracle — the expected value the model is checked against — and not an
evaluation of the model, so a binding evaluates it with its reference
evaluator whatever compiler built the model. A binding whose
ladder decides at evaluation time rather than at build time MUST exercise every
such evaluation at construction so that the refusal is a construction error, as
§2.5.2 requires of every build failure. The reason a silent demotion
is not an acceptable kindness is that it makes the compiler's name describe
nothing: a caller who asked for a compiled program and got a tree walk has no
way to find that out, and the cost difference between the two is orders of
magnitude.

**A compiler a binding cannot provide is refused, not substituted.** A value in
the vocabulary that this binding does not implement, that this build did not
compile in, or whose runtime this process cannot load, MUST raise
`compiler_unavailable` naming what would have to be loaded or built. A value
outside the vocabulary MUST raise `compiler_unknown`. Neither is ever answered
by building with a different compiler.

**Every Problem reports what ran.** A Problem exposes the compiler that built it
and a per-rule record of the tier each rule landed on. Under `native` that
record is the cost story a caller reads; under any compiler it is how a reported
number is tied to the way it was produced. The names and their meanings are
stable; the record's exact shape is per-binding.

**Oracle selection is an argument, not an environment variable.** Where a
binding today forces its reference path with an environment switch — a
disable-this-tier family, a force-the-untiered-walk flag, a dual-run verifier, a
decline logger — `compiler=interpreter` and the per-rule report replace it, and
those switches are removed. A binding MUST NOT keep a switch whose effect is to
select a different evaluation strategy: two ways to say the same thing is how an
environment and an argument come to disagree. **Tuning thresholds are a
different thing and stay**: a node budget, a box cap, a threading floor, a
planner ratio. Under a strict `native` a threshold is a **refusal boundary**
rather than a fallback trigger — crossing it produces `compiler_refused_rule`,
not a quiet demotion — and a binding that carries one MUST document it as such,
because moving it off its default can make `native` refuse an in-scope
document, which is a defect.

#### 2.5.11 Range-restricted right-hand sides

A Problem's right-hand side covers the whole model over the whole domain. Julia,
Rust and Python also expose it as a program value, `rhs_program(prob)`, from which a
caller derives one operator's program by provenance (`select(prog; writes,
terms)`, a rewrite of the flattened system keyed by the per-term origins of
§4.7.5), asks how far its owned output reaches into each state along a
horizontal decomposition (`halo`), restricts it to a tile that reads halo cells
from an extended local array (`restrict`; Rust `tile`), or evaluates it over a
run-time list of cells or columns (`lanes`), or evaluates it at a run-time list
of cells in its own whole-domain layout, writing only those cells
(`cell_program`). Index space stays global, and each restricted evaluation is
bitwise the selected program's whole-domain evaluation (under `jax`, within the
tolerances of `CONFORMANCE_SPEC.md` §5.38.2). A lane program reads
an operator reference (§9.6.4) through its body and never expands it. The surface, the selection rules, the tile and lane semantics, the
layouts and the four `range_*` diagnostics are normative in `API_SPEC.md` §5.8,
"Range-restricted right-hand sides"; `CONFORMANCE_SPEC.md` §5.50 is the gate.
Tiles, lanes and cell programs require `compiler = native`, in Python
`compiler = jax`, and are refused with `compiler_unavailable` under any other.

#### 2.5.12 The public right-hand side

`rhs_program(prob)` is also the public, thread-safe form of the right-hand side.
The program is built once, is immutable, and is shared by every thread that
evaluates it. Everything one evaluation mutates lives in a workspace the caller
owns, one per concurrent caller. Forcing is an argument, not state of the
program: an immutable forcing set stamped with an epoch no other set carries,
replaced (never mutated) to refresh. The parameter vector is positional, in the
order the program lists. An evaluation is pure, allocation-free in steady state,
never threads internally, and returns a fault as a value instead of latching it.
A construction option, `runtime_array_parameters`, makes shaped parameters
(all of them, or only the named ones) run-time forcing-set inputs instead of
baked constants. The surface and the
semantics are normative in `API_SPEC.md` §5.8, "The public right-hand side";
`CONFORMANCE_SPEC.md` §5.51 is the gate. Python implements it under
`compiler = jax`, where a program is a pure function and has no workspace, and
raises `compiler_unavailable` under its other compilers.

#### 2.5.13 Strip and expose

Every fast compiler refuses a continuous event, a discrete event, a symbolic
parameter update and an implicit equation (§9.6.6 `unsupported_construct`),
because running the model without the construct reports a number the document
does not describe. An external integrator that runs those constructs ITSELF
needs them handed over instead. `esm_problem` therefore takes `strip`, a set of
construct classes drawn from `continuous_events`, `discrete_events`,
`parameter_updates`, `algebraic` and `initialization`; empty is the default and changes nothing.
For each class the caller names, the build removes the class's constructs from
what it lowers, compiles the rest, and returns them as one structured object,
`stripped(prob)`, flattened and fully namespaced. Algebraic unknowns leave the
state vector `u` and become a separate input `z`. A construct of a class the
caller did not name is still refused, Wiener noise is never strippable, and
`solve` and `init` refuse a Problem from which anything was removed
(`stripped_problem_not_solvable`).

`compile_kernels(prob, specs)` then compiles named observeds and expressions —
residuals `g(u, z)`, event conditions, affects, parameter updates, step limits
and step maps `u ← M(u, p, t, dt)` — as standalone kernels sharing one ABI with
the stripped right-hand side, `k(out, u, z, p, t, dt)`, with the right-hand
side's parameter vector and forcing set and a workspace per concurrent caller
(§2.5.12). The compiler exposes; the caller runs: no binding solves the residual,
finds the root or applies the map. The classes, the stripped object's canonical
JSON, the kernel spec, the ABI and the three diagnostics
(`stripped_problem_not_solvable`, `kernel_output_unresolved`,
`affect_reads_post_value`) are normative in `API_SPEC.md` §5.8, "Strip and
expose"; `CONFORMANCE_SPEC.md` §5.57 is the gate. Julia and Rust implement all of
it under `compiler = native` and `interpreter`, and Python under `jax`. Python's
`native` and `interpreter` implement `strip` and `stripped` and raise
`compiler_unavailable` from `compile_kernels`.

#### 2.5.14 Optimization passes

A build transforms a document on its way to a program, and most of those
transformations exist only to make the program faster. Each such transformation
is a **named pass**: it has a name, a place in a fixed order, a default (on or
off), and a statement of what it may change. A caller can switch any pass off
(or an off-by-default pass on) for one build, and the Problem reports which
passes ran. `docs/content/rfcs/optimization-passes.md` is the design note.

**Two levels.**

- A **document pass** rewrites the document's expression trees before any
  compiler sees them, so every compiler consumes the rewritten tree. A document
  pass MAY change the last bits of a result (it rewrites the expression the
  document states), and for that reason **the document passes, their order and
  their defaults are normative**: every binding that builds a Problem applies
  the same document passes in the same order with the same defaults, so that two
  runtimes given the same document and the same switches evaluate the same
  tree. A document pass is applied to the document as written: a template or
  operator reference stays a reference, and a pass that rewrites a template
  rewrites its definition once.
- A **backend pass** changes how ONE backend executes a program. Every result
  keeps its bits unless the pass declares `nan_payload`. A pass that declares
  `nan_payload` MAY change the sign and payload of a NaN result. NaN results
  MUST remain NaN, and finite and infinite results MUST keep every bit,
  including the sign of zeros and infinities. A backend pass belongs
  to the backends that implement it — a binding's backends are, for example, its
  tape executor, its native compiler and its XLA emitter — and nothing requires
  every backend to implement it. A backend pass MAY act at run time (skip work
  no cell of a batch needs, for example) under the same result guarantees. The
  decision it makes at build time is then kept in the program the build hands
  that backend's executor, never in process state. The backend passes and their
  defaults are per binding and per backend, and each binding lists them.

| Document pass | Default | May change | What it does |
|---|---|---|---|
| `projection_pushdown` | off | nothing | the projection-pushdown desugar of a binning `faq` over loaded records (`CONFORMANCE_SPEC.md` §5.5.7); `pushdown_rewrite` is the same switch |
| `power_lowering` | on | last bits | a power whose exponent is a literal multiple of one half between −4 and 4 becomes multiplications, a division and a square root ("Power lowering", below) |
| `simplification` | on | NaN sign and payload | exact algebraic rewrites: double negation, signs, identities with one and zero, exact literal folds, and an `ifelse` whose condition is known or repeated ("Simplification", below) |

**Power lowering (normative).** The pass rewrites every `^` node whose exponent
(`args[1]`) is a numeric literal `c` (a JSON number, integer or not) with `2c`
an integer and `1 ≤ |2c| ≤ 8`: `c` is one of ±1/2, ±1, ±3/2, …, ±4. Every
other power stays as written and is evaluated as `^` is: one whose exponent is
a name, an `index`, a `const` node, a constant expression such as `1/3`, or any
other expression, and one whose literal exponent is outside the set (`0.25`,
`5`). A literal substituted for an operator parameter does not make that
parameter eligible. A power carrying an `id` or `expect_cadence` stays as
written, as does a power whose replacement would repeat an expression with an
`id`. With `x` the base as written, `m = |c|`, `n = ⌊m⌋`, `r = x` when `c > 0`
and `r = {"op": "/", "args": [1, x]}` when `c < 0`, and `P` the n-ary product
`{"op": "*", "args": [r, …, r]}` of `n` copies of `r` (`r` itself when
`n = 1`), the node is replaced by:

| exponent | replacement |
|---|---|
| `c = 1` and `x` is an inline `const` array | `{"op": "*", "args": [x, {"op": "const", "args": [], "value": 1}]}` |
| `c` an integer, `c > 0` | `P` |
| `c` an integer, `c < 0` | `P` (of `r = 1/x`) |
| `c = n + 1/2`, `n ≥ 1` | `abs(P * sqrt(x))`: `{"op": "abs", "args": [{"op": "*", "args": [P, {"op": "sqrt", "args": [x]}]}]}` |
| `c = 1/2` | `abs(sqrt(x))` |
| `c = −(n + 1/2)`, `n ≥ 1` | `abs(P / sqrt(x))`, `P` of `r = 1/x` |
| `c = −1/2` | `abs(1 / sqrt(x))` |

So `x^2` is `x * x`, `x^3` is `*(x, x, x)` (the left fold `(x · x) · x`),
`x^-2` is `(1/x) * (1/x)`, `x^1.5` is `abs(x * sqrt(x))` and `x^-1.5` is
`abs((1/x) / sqrt(x))`. A `^` node inside the base or the exponent is rewritten
first. Canonicalization retains the scalar `const` node for one in the product.
The product keeps the computed-array zero ghost when indexed. New operator
nodes carry only `op` and `args`, plus `value` on the scalar `const`.

- **The same bits everywhere.** Multiplication, division, `sqrt` and `abs` are
  correctly rounded IEEE 754 operations and an n-ary `*` is its left fold
  (esm-spec §4.2), so every backend of every binding computes the same bits for
  the rewritten tree. Against `pow` the result moves in the last bits: for
  bases whose result is a normal number, by at most `2 + ceil(|c|)` units in
  the last place, which every binding's tests check against its own `pow` (the
  largest measured is two for a positive exponent and five for `c = -4` and
  `c = -3.5`, where `1/x` is rounded once and that rounding is raised to the
  power `n`). Where a result is subnormal it may differ by more, as any
  sequence of roundings does there.
- **The base is repeated as written.** The expression language has no way to
  name a value inside an expression, so `x` appears up to five times. An
  operator reference in `x` stays a reference. A binding keeps the copies one
  tree in memory, and a backend evaluates it once where it shares equal
  sub-trees. The Rust tape's value numbering shares a base inside a conditional
  branch. Python's NumPy evaluator reuses a computed base within each
  evaluation of the replacement. The Julia native compiler's
  common-subexpression slots share a sub-tree when one of its occurrences is
  evaluated outside a lazily evaluated branch.
- **Special values.** The rewritten tree gives `pow`'s value (C99 Annex F) at
  every special base, with one exception: for a half-integer exponent at the
  base −∞ it gives NaN, where `pow` gives +∞ (`c > 0`) or +0 (`c < 0`). The
  products of an integer power reproduce `pow` at ±0, ±∞ and NaN by themselves
  (the reciprocal is taken first, so `x^-2` at `−0` is `(−∞) · (−∞) = +∞`).
  For a half-integer power `sqrt` is NaN at a negative base, as `pow` is, and
  `abs` turns the `−0` that `sqrt(−0)` gives into `pow`'s `+0` (and the `−∞`
  that `1/sqrt(−0)` gives into `pow`'s `+∞`). Keeping `pow`'s value at −∞ as
  well would need a comparison and a select at every such power, for a base
  that only an overflow already reported can produce; the pass does not pay
  for it. The sign of a NaN is not part of a value.
- **Ranges.** Every partial product `|x|^k`, `k ≤ m`, lies between 1 and the
  result, so none overflows or underflows where the result does not. The
  reciprocal of a negative integer power is taken of the base, not of the
  product, because `1/x` is subnormal only for `|x| > 2^1022`, where the result
  is subnormal or zero itself.
- **Where it applies.** The pass rewrites the flattened system (§4.7) a build
  compiles: every expression it holds — equations, initialization equations
  and field initial conditions, guesses, event conditions and affects, update
  rules and bounds — and the body of every operator definition in its template
  registry, once per definition. A binding applies it to every flattened
  system a build makes and to every program it builds later from the Problem,
  so a range-restricted program evaluates the same tree. A system handed to
  `esm_problem` already flattened is rewritten too. A document's own text, the
  document a Problem returns, the constructs `strip` removes (reported as the
  document wrote them) and a flattened system made outside a build are not
  rewritten. Derived documents (a Jacobian written by differentiating the
  document as written) are rewritten when a Problem is built from them, so the
  powers their derivatives contain are lowered by the same rule.
- **Fired** counts the powers rewritten in the system the right-hand side
  compiles.

The XLA emitters keep their own rewrite of a power whose exponent is a constant
known at build time (Rust `simulate_array/tape/xla_pow.rs`, which spells an
integer power by repeated squaring): with this pass on, the only such powers
left are those the pass does not rewrite (an exponent read from a parameter, a
quarter power), and every power the pass rewrote reaches the emitter as the
same tree the other backends evaluate. XLA computes that tree's bits, except
that its algebraic simplifier turns a division by a square root into a
multiplication by a reciprocal square root, which is not correctly rounded: at
a negative half-integer exponent an XLA lane differs from the others by up to
two units in the last place.

Fixtures: `tests/conformance/power_lowering/` (the rewrite as a document to
document function, `lower_powers`, and its count).

**Simplification (normative).** The pass rewrites expression trees by the
rules below. Every rule is **exact**: at every input, including signed zeros,
infinities, NaN and subnormal values, the rewritten expression evaluates to the
bits the expression as written evaluates to, except that a NaN result may have
another sign or payload (it stays NaN). So the pass changes no finite or
infinite result of any build, and a build with the pass on and a build with it
off agree bit for bit wherever a result is not NaN. Rewrites that would change
a value at some input are not part of the pass, whatever they would save:
`x * 0 → 0` (NaN at an infinite or NaN `x`, `-0` at a negative one),
`x + 0 → x` (`-0 + 0` is `+0`), `x - x → 0`, `x / x → 1`, a common factor
`a·b + a·c → a·(b + c)`, `(x^a)^b → x^(a·b)`, regrouping or reordering an n-ary
`+` or `*` beyond the commutation in rule 2, folding an elementary function of a
literal (the bindings' libraries are not correctly rounded), and moving a
negation out of a sum (`(-a) - b` is `+0` where `-(a + b)` is `-0`, at `a = -b`).

Terms. A *literal* is a JSON number, integer or not (not a boolean, and not a
`const` node). A *plain* node has no field but `op` and `args`; the rules
rewrite only plain nodes, and look inside an operand only when it is a plain
node, so a node carrying an `id`, an `expect_cadence`, or any other field is
neither rewritten nor taken apart. A *negation* is a plain `-` node with one
operand. Structural equality distinguishes `+0` and `-0`, including in
nested operands. A *scalar FAQ position* is a `faq`'s per-cell `expr` or
`filter`, or an operand reached from it through elementwise `args`. The
elementwise operators are `broadcast`'s scalar operators (esm-spec §4.3.4) and
`ifelse`. A *scalar* expression is one number wherever it is evaluated: a
literal, a name that an enclosing node binds (a `faq` or `makearray` loop
symbol, from its `output_idx` or a `ranges` key, or an `integral`'s
integration variable), or a plain elementwise operator, `true` or `false` node
whose operands are all scalar. Rules 9–11 apply to an `ifelse` in a scalar FAQ
position, or to one whose condition and both branches are scalar (a gather's
subscript `ifelse(true, i, 1)` over a loop symbol `i` is `i`). Elsewhere a
discarded operand can give the result its shape, including inside a shape
operator, and any other name may be an array, so the rules do not apply. A
*fault-free* expression is built from
names, literals and elementwise operators alone (no `index`, `faq`,
`apply_operator` or other node that can raise an error). The *exact fold* of two
literals `a` and `b` under `+`, `-`, `*` or `/` exists when both are finite and
representable in binary32 and the binary64 result is exact (no rounding),
finite and not `-0`, and for `/` when `b ≠ 0`; it is that result, an integer
literal when `a` and `b` are integers and the operation is not `/`. Because
nothing is rounded, a fold is the value a binary64 or a binary32 evaluation
computes.

The pass rewrites bottom up: every operand of a node (its `args`, and its other
expression fields: a `faq` body and filter, `makearray` values, bounds) is
simplified first, then the rules are tried at the node in the order of the table
and the first that applies is applied. Its result is simplified in turn: a node
a rule builds is simplified before the rule uses it, and the rules are tried
again at the result's root, until none applies. Each rule shrinks the tree or
removes a negation, so this ends. An `index` base keeps its computed-array
category when a rewrite would otherwise expose a bare name or inline constant.
That distinction controls out-of-extent reads. The pass applies the same
restriction at operator binding roots, which can be substituted as gather bases.
A quotient `/(a, b)` that is the operand of `floor` or `ceil` is rewritten only
to another quotient, to its dividend when `b` is a literal `1` and `a` is not a
literal, or to a literal with an integer value representable as a
signed 64-bit subscript. The literal operands of a fold must be in subscript range and
exactly representable in binary64. An integer subscript reads `floor(a / b)` and `ceil(a / b)`
as one rounded division of `a` by `b`, and a bare quotient in a subscript must be
exact, so moving a negation out of the quotient (`floor(-(i) / 2)` to
`floor(-(i / 2))`) or folding it to a fractional literal would refuse a
subscript that was valid.

| # | Node | Rewrite |
|---|---|---|
| 1 | `-(x)` | `x` when `x` is a negation `-(y)`: `y`. A nonzero literal `c`: the literal `-c`. |
| 2 | `+` or `-` with two or more operands | The node is a list of signed terms: the first operand, then each other operand with the node's sign. A term that is a negation `-(y)` becomes `y` with the opposite sign, except the first term (rule 1 has already removed a double negation). A term after the first that is a literal `+0` with sign `-`, or a literal `-0` with sign `+`, is dropped. While the first two terms are literals with the first's sign `+` and their exact fold exists, they become that fold. When the first term is a negation and the second term's sign is `+`, the two change places, the first now a term `y` with sign `-`. The terms are written back as a chain: the first term, then each maximal run of terms with the same sign as one node `+(acc, run…)` or `-(acc, run…)` over the chain so far. A single term left is the result (with its negation, when its sign is `-`). The rewrite applies when it changes the node and the chain holds no more operator nodes than the node and the negation nodes the rewrite removed (the absorbed terms, and the first term when it changed places); otherwise the rule applies with no negation absorbed and no change of places, when that changes the node. |
| 3 | `+` or `*` with one operand | the operand |
| 4 | `*` with two or more operands | Each operand that is a negation is replaced by its operand, and each literal `1` and `-1` is dropped; the negations and the `-1`s are counted. While the first two operands are literals with an exact fold, they become that fold. No operand left: `1`; one: it; more: their `*`. An odd count wraps the result in a negation. Applies when it changes the node. |
| 5 | `/(a, b)` | A negation `a` or `b` is replaced by its operand, counted as in rule 4. A literal `1` divisor: the result is the dividend. Two literals with an exact fold: the fold. An odd count wraps the result in a negation. Applies when it changes the node. |
| 6 | `==`, `!=`, `<`, `<=`, `>`, `>=` with two operands | Both operands negations: the mirrored comparison of their operands. One a negation `-(y)` and the other a literal `c`: the mirrored comparison of `y` and `-c` (a zero literal is kept as written), in the same operand order. The mirror of `<` is `>`, of `<=` is `>=` and back; `==` and `!=` are their own. |
| 7 | `abs(-(x))` | `abs(x)` |
| 8 | `ifelse(not(d), a, b)` (a plain `not` with one operand) | `ifelse(d, b, a)` |
| 9 | `ifelse(c, a, b)` in a scalar FAQ position or with `c`, `a` and `b` scalar, `c` a literal, a `true` or `false` node, or a comparison of two literals. Numeric predicates are folded only when their literals are exactly representable in binary32 | the branch `c` selects (a literal selects `a` when it is nonzero), unless the other branch holds a node with an `id` |
| 10 | `ifelse(c, a, b)` in a scalar FAQ position or with `c`, `a` and `b` scalar, `a` (or `b`) a plain `ifelse` whose condition equals `c` | that inner `ifelse` replaced by its first (for `b`: its second) branch, unless what is dropped holds a node with an `id` |
| 11 | `ifelse(c, a, b)` in a scalar FAQ position or with `c`, `a` and `b` scalar, `a` equal to `b`, `c` fault-free and holding no node with an `id` | `a` |
| 12 | `ifelse(c, -(a), -(b))` | `-(ifelse(c, a, b))` |

Why each rule is exact. Negation flips the sign bit, and IEEE 754 rounds to
nearest symmetrically, so `(-x)·y`, `x·(-y)`, `(-x)/y` and `x/(-y)` are
`-(x·y)` and `-(x/y)` bit for bit, signed zeros and infinities included
(rules 1, 4, 5, 12); multiplying or dividing by one returns the operand
(rules 4, 5). In a sum, `a + (-b)` and `a - b` are one operation, and so are
`a - (-b)` and `a + b`, IEEE addition is commutative (`(-a) + b` is `b - a`),
and `x - (+0)` and `x + (-0)` are `x`, `-0` included (rule 2); an n-ary node is
the left fold of its operands (esm-spec §4.2), and the chain keeps the fold's
order. The rule never moves a negation out of a sum. Comparisons treat `-0` and
`+0` alike and are false at a NaN on either side (rule 6), and `abs` clears the
sign (rule 7). An `ifelse` evaluates the condition and only the branch it
takes (esm-spec §4.3.3, "Only a read that happens can fault"), so dropping a
branch it can never take (rules 9 and 10) drops nothing that runs; rule 11
drops the condition, so it asks the condition to be fault-free. A NaN operand
may reach the result through another operand order or with its sign flipped:
that is the only difference, and the sign and payload of a NaN are not part of
a value (`may_change` is `nan_payload`).

- **Where it applies.** Like power lowering, the pass rewrites the flattened
  system a build compiles, and the body of every operator definition in its
  template registry once per definition (an operator reference stays a
  reference), at the same sites; it runs after `power_lowering`, so it also
  sees the products and reciprocals that pass writes (`*(-(x), -(x))` from
  `(-x)^2` becomes `*(x, x)`), and it does not change which powers that pass
  lowers. An equation with a contribution list (§4.7.5) is rewritten
  per contribution, and its right-hand side is the left fold of the rewritten
  contributions, so no rule combines terms across a contribution boundary. A
  derived document (a Jacobian, a vector-Jacobian product) is simplified when a
  Problem is built from it, with no switch of its own.
- **Results.** The pass changes no result that is not NaN, so it is on by
  default and a golden computed without it still holds. It may change which
  sub-trees are equal, and so what a backend's sharing of equal sub-trees
  finds; that changes how fast a program runs, not what it computes.
- **Fired** counts the rule applications in the system the right-hand side
  compiles.
- **`simplify`.** The binding functions named `simplify` (constant folding and
  algebraic identities for symbolic work, which do include `x * 0 → 0`) are not
  this pass and are unchanged by it.

Each binding exposes `simplify_expressions(doc) -> (rewritten, fired)` for
resolved document JSON, including the bodies of retained operator definitions.
A document with an unresolved component mount, a match rule, a nonempty
operator import, or a pending call by name to a declared operator is returned
unchanged with a count of zero. Resolve mounts, rules, and calls first to
preserve which definition matches and the syntactic form of its arguments at
substitution. Fixtures:
`tests/conformance/simplification/`.

**No pass introduces data-dependent control flow or data-dependent array
shapes** into a program a backend runs on an accelerator. A backend pass that
would (evaluating only the taken branch of a conditional, for example) is not
implemented for that backend, or is off for it, and the document and every
derived document keep the select form.

**Switches are a construction argument** (`API_SPEC.md` §5.8, `passes`): a map
from pass name to on or off, applied to one build and to every program built
from its Problem. A pass not named runs at its default. An unknown name is
refused, never ignored, and so is a switch that contradicts another
construction argument naming the same pass; both refusals happen before
anything is built. A switch is
never an environment variable: a build in a process with no environment (a
browser) takes the same switches. Switches name passes, not backends: a backend
pass switched off is off for every backend of the build that implements it, and
a caller wanting it on for one run and off for another builds twice.

**Every Problem reports the passes.** Its compiler report lists, in pass order,
each document pass and each backend pass of the backends that built it, with
the pass's level, the backend it ran for (none for a document pass), whether it
ran, and how often it changed something. Two runs are comparable at the bit
level when their reports name the same document passes as run.

**Every program built from a Problem is built under its switches and reports
its own passes.** A program built after the Problem (a range-restricted, lane
or cell program, an operator's program, a program compiled for another
backend) takes the Problem's switches, never the defaults, and so does every
later evaluation of the Problem (an observed read, an initial state seeded
again). Such a program carries records of the same form as the Problem's
report: the Problem's document passes, then the backend passes of the backend
that built that program (the backend of the program the caller runs, not the
Problem's), as they ran for that program's build. A binding also lets a caller
check a set of switches without building anything, with the refusal a build
would raise.

A transformation that is not optional — one whose absence would leave the
program unable to run, such as laying out storage — is not a pass. A tuning
threshold (§2.5.10) is not a pass either: it bounds a pass, it does not switch
it.

---

## 3. Validation

### 3.1 Schema Validation

Every library must validate an `.esm` file against the JSON Schema. This is the first validation pass and catches structural errors (missing required fields, wrong types, invalid enum values).

**Implementation:** Use the language's standard JSON Schema library:

| Language | Library |
|---|---|
| Julia | `JSONSchema.jl` |
| TypeScript | `ajv` |
| Python | `jsonschema` |
| Rust | `jsonschema` (crate) |
| Go | `gojsonschema` |

### 3.2 Structural Validation

Beyond schema correctness, validate mathematical and semantic consistency:

#### 3.2.1 Equation–Unknown Balance

For each model:

- Count state variables (type `"state"`) → `n_states`.
- Count equations whose LHS is a time derivative `D(var, t)` → `n_odes`.
- **Check:** `n_odes == n_states`. If not, report which variables lack equations or which equations lack corresponding state variables.

For each reaction system:

- The number of ODEs is determined automatically (one per species), so this check is inherently satisfied. Instead, verify:
  - Every species referenced in a reaction is declared in `species`.
  - Every parameter referenced in a rate expression is declared in `parameters`.

#### 3.2.2 Reference Integrity

- Every variable name referenced in an equation exists in the model's `variables` (or in a subsystem's variables, if using a scoped reference).
- Every scoped reference in coupling entries resolves to an actual variable by walking the subsystem hierarchy. A reference like `"A.B.C"` must resolve as: `A` is a top-level system, `B` is a subsystem of `A`, and `C` is a variable/species/parameter in `B`. The last dot-separated segment is always the variable name; all preceding segments form the system path. See the ESM format spec Section 4.3 for the full resolution algorithm.
- Every `discrete_parameters` entry in an event matches a declared parameter.
- Every `from`/`to` in coupling entries references an existing model, reaction system, or operator (including subsystems nested at any depth). A `data_sources` entry is NOT a valid endpoint.
- Every `operator` in `operator_apply` coupling entries exists in the `operators` section.

#### 3.2.3 Event Consistency

- Continuous event conditions are expressions (not booleans) — they should be zero-crossing detectable.
- Discrete event `condition` triggers should produce boolean values (comparisons, logical ops).
- Every variable referenced in `affects` (both LHS and RHS) is declared in the owning model/reaction system (or uses valid scoped references for cross-system events).
- Functional affect `read_vars` and `read_params` reference declared variables.

#### 3.2.4 Reaction Consistency

- Every species in substrates/products is in `species`.
- Stoichiometries are positive integers.
- No reaction has both `substrates: null` and `products: null` (would be a null reaction).
- Rate expressions only reference declared parameters, species, or known functions.

### 3.3 Unit Validation

Unit validation checks dimensional consistency of equations. This is the most complex validation and may be approximate.

#### 3.3.1 Approach

1. Parse unit strings into a canonical dimensional representation (e.g., `"mol/mol/s"` → `{mol: 0, s: -1}` since mol/mol cancels).
2. Propagate dimensions through expressions:
   - Addition/subtraction: operands must have the same dimensions.
   - Multiplication: dimensions add.
   - Division: dimensions subtract.
   - `D(x, t)`: dimension of x divided by dimension of t.
   - Functions (exp, log, sin, …): argument must be dimensionless; result is dimensionless.
   - `^`: base dimensions multiplied by exponent (which must be dimensionless).
3. For each equation, verify LHS and RHS have the same dimensions.

#### 3.3.2 Unit Libraries

| Language | Recommended |
|---|---|
| Julia | `Unitful.jl` or `DynamicQuantities.jl` |
| TypeScript | `mathjs` units or custom lightweight parser |
| Python | `pint` |
| Rust | `uom` |

#### 3.3.3 Limitations

- ESM unit strings are free-form (e.g., `"mol/mol"`, `"cm^3/molec/s"`) and not standardized to a specific unit system. Libraries should parse common patterns but may need to accept unrecognized units as opaque strings.
- Cross-system unit validation (through coupling) requires resolving scoped references first.
- Some operators (registered by reference) have opaque semantics — their inputs/outputs are declared with units, but the internal transformation cannot be checked.

### 3.4 Validation API

Every library must expose:

```
validate(file: EsmFile) → ValidationResult
```

Where `ValidationResult` contains:

- `schema_errors: List<SchemaError>` — JSON Schema violations.
- `structural_errors: List<StructuralError>` — equation/unknown balance, reference integrity.
- `unit_warnings: List<UnitWarning>` — dimensional inconsistencies (warnings, not hard errors, because unit strings may be ambiguous).
- `warnings: List<ValidationWarning>` — advisory findings that are not about units, each a `code`, a JSON Pointer `path` and a `message` (for example `key_precision_unspecified`, esm-spec §11.3.3 P8, and `operator_param_unread`, esm-spec §9.6.1). They never change `is_valid`.
- `is_valid: bool` — true if no schema or structural errors.

#### Error Type Structures

```
SchemaError:
  path: string          # JSON Pointer to the offending location (e.g., "/models/SuperFast/equations/0/rhs")
  message: string       # Human-readable description (e.g., "Required property 'op' is missing")
  keyword: string       # JSON Schema keyword that failed (e.g., "required", "enum", "type")

StructuralError:
  path: string          # JSON Pointer to the relevant component (e.g., "/models/SuperFast")
  code: string          # Machine-readable error code (see below)
  message: string       # Human-readable description
  details: Map<string, any>  # Additional context (e.g., {"variable": "O3", "expected_in": "variables"})

UnitWarning:
  path: string          # JSON Pointer to the equation or expression
  code: string          # Machine-readable finding kind (see below)
  message: string       # Human-readable description
  lhs_units: string     # Inferred units of the LHS ("" when the raise site does not know it)
  rhs_units: string     # Inferred units of the RHS ("" when the raise site does not know it)
```

`UnitWarning.code` is the whole of the severity policy, and it is decided AT THE
POINT the finding is raised — never recovered later from the prose, so rewording
a message can never silently reclassify it. A finding is either a defect in the
FILE, which invalidates the document, or a limit of the ANALYSIS, which does not:

| Code | Meaning | Severity |
|---|---|---|
| `dimensional_mismatch` / `unit_inconsistency` | A *provable* inconsistency — metres added to kilograms, an equation whose sides cannot agree. | Promoted to a hard `unit_inconsistency` structural error. |
| `unparseable_unit` / `unit_parse_error` | A declared unit string that denotes no real unit. The declaration is meaningless — a defect in the file, not in the checker. | Promoted to a hard `unit_parse_error` structural error. |
| `analysis` | The checker cannot *determine* a dimension (a symbolic exponent, an operator with no dimensional rule, an unknown variable). A statement about the checker, not the file. | Warning; the dimension is reported unknown and the check is skipped, never assumed dimensionless. |

Despite the field name — kept for wire compatibility — a `UnitWarning` is
therefore not necessarily advisory. Callers route on `code`, not on the message
text.

**Structural error codes:**

| Code | Description |
|---|---|
| `equation_count_mismatch` | Number of ODE equations does not match number of state variables |
| `undefined_variable` | Variable referenced in an equation is not declared |
| `undefined_species` | Species referenced in a reaction is not declared |
| `undefined_parameter` | Parameter referenced in a rate expression is not declared |
| `undefined_system` | Coupling entry references a nonexistent model, reaction system, or operator |
| `undefined_operator` | `operator_apply` references a nonexistent operator |
| `couple_multiplicative_no_tendency` | A `couple` connector equation applies the `multiplicative` transform to a `to` target that has no `D(to)` equation in the flattened system — a parameter, an observed, an algebraic unknown, or an undefined name. There is no tendency to multiply (§4.7.2, esm-spec §10.3) |
| `couple_additive_no_tendency` | A `couple` connector equation applies the `additive` transform to a `to` target that has no `D(to)` equation in the flattened system — a parameter, an observed, an algebraic unknown, or an undefined name. There is no tendency to add to, and the term does not create one (§4.7.2, esm-spec §10.3) |
| `couple_replacement_not_algebraic` | A `couple` connector equation applies the `replacement` transform to a `to` target that has a `D(to)` equation, is a parameter, names nothing, or occurs in an implicit equation (left-hand side not a bare name, `D(…)`, `ic(…)`, an `index(…)` element or a `faq` definition). `replacement` replaces an algebraic value (§4.7.2, esm-spec §10.3) |
| `variable_map_transform_missing_from` | A `variable_map` Expression `transform` does not reference the entry's `from` variable, in the reference-preserving tree (an `apply_operator`'s `bindings` values count). Raised at flatten (esm-spec §10.4) |
| `operator_compose_no_merge` | An `operator_compose` entry whose `require_match` is ABSENT merged ZERO of the equations `systems[1]` authored, so the entry is indistinguishable from one that is not there: the operator integrates a private decoupled system from its own defaults and the other system receives no contribution. Names the unmatched dependent variables. An operator that contributes only states of its own declares `require_match: false` and is then permitted (§4.7.1 step 5) |
| `operator_compose_partial_merge` | **WARNING.** An `operator_compose` entry merged SOME but not all of the equations `systems[1]` authored. Names the unmatched dependent variables. A warning and not an error because — unlike a zero merge — it is indistinguishable from an operator that legitimately contributes states of its own ALONGSIDE the ones it does merge (§4.7.1 step 5) |
| `operator_compose_require_match_unmatched` | An `operator_compose` entry declares `require_match: true` — its `systems[1]` equations are contributions and must land — and at least one of them matched no equation of `systems[0]`. A PARTIAL match raises too; there is no "some is enough" reading (§4.7.1 step 5) |
| `operator_compose_ambiguous_bare_name` | The bare-name fallback (§4.7.1 step 3) would unify two STATE variables. Each carries its own initial condition and the merge keeps only one, so the choice decides what the flattened system integrates from — and the document, which bound them on a shared local name alone, has not expressed it. Resolve with a `translate` entry naming the surviving spelling, or by renaming one of the two. A match where only ONE side is a state is not ambiguous: the state owns the quantity |
| `placeholder_scope_name_taken` | An `operator_compose` entry gives an intermediate of its operator model one instance per state (esm-spec §6.4), and the model has a subsystem whose key is the first segment of the name of a matched state. Raised at flatten |
| `placeholder_instance_ambiguous` | A reference gives the authored name of an intermediate of an operator model that has several instances (esm-spec §6.4). The message lists them. Raised at flatten |
| `placeholder_axis_missing` | An `operator_compose` entry matches a state whose shape lacks an index set that its operator model's `placeholder` declares (esm-spec §6.4, "Axes of `_var`"), or a scalar state is lifted onto a grid that lacks one. Names the state and the index set. Raised at flatten |
| `placeholder_version_too_old` | A document that declares `esm` below 2.8.0 has a model with `placeholder` (esm-spec §6.4). Raised at load |
| `placeholder_unknown_not_repeated` | An operator model composed onto several states has an unknown that depends on `_var` and is no observed, or an event or update handler that reads or sets an intermediate with several instances (esm-spec §6.4). Raised at flatten |
| `unresolved_scoped_ref` | Scoped reference (e.g., `"Model.Subsystem.var"`) cannot be resolved — a segment in the system path does not exist or the final variable is not declared. Also raised at flatten for an edge produced by a `coupling_import` expansion whose bound component lacks a referenced variable (esm-spec §10.10.3) |
| `coupling_import_unresolved` | A `coupling_import` `ref` failed to load or parse (esm-spec §10.11) |
| `coupling_import_not_library` | A `coupling_import` `ref` targets a document that is not a coupling-library file (no top-level `coupling_roles`) |
| `subsystem_ref_is_coupling_library` | A §4.7 subsystem `ref` targets a coupling-library file |
| `operator_import_is_coupling_library` | A §9.7.2 definition import targets a coupling-library file |
| `coupling_library_illegal_payload` | A coupling-library file declares a forbidden payload (`models`/`reaction_systems`/`data_sources`/`domain`/`index_sets`/`metaparameters`/`operators`), contains a `callback` entry or an edge-level `operator_imports` map, or carries a transform referencing a definition that would introduce a rewrite-target operator (esm-spec §10.9) |
| `coupling_library_nested_import` | A coupling-library file contains a `coupling_import` entry |
| `coupling_edge_unknown_role` | A library edge's top-level system segment, at an occurrence site, is not a declared role |
| `coupling_role_unused` | A declared role appears at no occurrence site in any library edge |
| `coupling_import_unknown_role` | A `bind` key names a role the referenced library does not declare |
| `coupling_import_role_unbound` | A role the referenced library declares has no `bind` entry (binding is total) |
| `coupling_import_bind_not_a_component` | A `bind` value does not resolve to a top-level or subsystem component in the assembly |
| `event_affects_parameter` | An event `affects` LHS names a parameter; parameter mutation belongs in the parameter's own `update` (esm-spec §5.4) |
| `null_reaction` | Reaction has both `substrates: null` and `products: null` |
| `data_source_undefined` | A parameter's `update.source` names no declared `data_sources` entry |
| `record_axis_invalid` | An index set carries `"records": true` and its `size` is not 2 (esm-spec §8.5.1) |
| `record_axis_misplaced` | A data-fed parameter's record shape names a record axis anywhere but first, or its several record shapes disagree about beginning with one (esm-spec §8.5.1) |
| `record_axis_time_invariant_source` | A data-fed parameter's record shape begins with a record axis while its source declares no `temporal` block or no `temporal.start` (esm-spec §8.5.1) |
| `records_per_sample_invalid` | A non-`data` rule carries the deprecated `from.records_per_sample` (validation only; `flatten` never reports it), or a data-fed parameter's written `records_per_sample` (its own, else its source's `temporal.records_per_sample`) disagrees with the number of records its record shape gives it, for a model variable or a reaction-system parameter (esm-spec §8.5.1) |
| `event_var_undeclared` | Variable in event affects/conditions is not declared |
| `unresolved_subsystem_ref` | Subsystem reference points to a local file that does not exist (canonical; RETIRES `ref_not_found` — CONFORMANCE_SPEC §7.1.3f) |
| `ref_unreachable` | Subsystem reference URL is unreachable or returned a non-200 status |
| `ref_invalid_json` | Referenced file is not valid JSON or not a valid ESM file |
| `ambiguous_subsystem_ref` | Referenced file contains zero or more than one top-level model/reaction system (canonical; RETIRES `ref_ambiguous_system` — CONFORMANCE_SPEC §7.1.3f) |
| `ref_circular` | Circular subsystem reference detected (e.g., file A → file B → file A) |

---

## 4. Editing Operations

Beyond expression-level substitution, libraries must support model-level editing:

### 4.1 Variable Operations

- `add_variable(model, name, variable)` — add a new variable to a model.
- `remove_variable(model, name)` — remove a variable (and warn/error if referenced in equations).
- `rename_variable(model, old_name, new_name)` — rename everywhere: variables, equations, events, coupling references.

### 4.2 Equation Operations

- `add_equation(model, equation)` — append an equation.
- `remove_equation(model, index_or_lhs)` — remove by index or by LHS match.
- `substitute_in_equations(model, bindings)` — apply substitution across all equations in a model.

### 4.3 Reaction Operations

- `add_reaction(system, reaction)` — add a reaction to a reaction system.
- `remove_reaction(system, id)` — remove by reaction ID.
- `add_species(system, name, species)` — add a species.
- `remove_species(system, name)` — remove a species (warn if used in reactions).

### 4.4 Event Operations

- `add_continuous_event(model, event)` — add a continuous event.
- `add_discrete_event(model, event)` — add a discrete event.
- `remove_event(model, name)` — remove by event name.

### 4.5 Coupling Operations

- `add_coupling(file, entry)` — add a coupling rule.
- `remove_coupling(file, index)` — remove by index.
- `compose(file, system_a, system_b)` — convenience: create an `operator_compose` entry.
- `map_variable(file, from, to, transform)` — convenience: create a `variable_map` entry.

### 4.6 Model-Level Operations

- `merge(file_a, file_b) → EsmFile` — merge two ESM files, combining models, reaction systems, and coupling.
- `extract(file, component_name) → EsmFile` — extract a single model or reaction system into a standalone file.
- `derive_odes(reaction_system) → Model` — generate the ODE model from a reaction system's stoichiometry and rate laws.
- `stoichiometric_matrix(reaction_system) → Matrix` — compute the net stoichiometric matrix.

#### 4.6.1 Which species `derive_odes` emits an equation for (normative)

`derive_odes` emits `D(X, t) = Σⱼ stoichᵢⱼ · rateⱼ` for each species `X`, in the order the
reaction system declares its species. **Two kinds of species get no equation at all**, and the
distinction matters because §4.7.5 step 1 defers to this section:

1. A **reservoir** species (`constant: true`, esm-spec §7.4) is held fixed. It is skipped as an
   equation TARGET only — it stays a mass-action factor in every rate law that references it, and
   it lowers to a parameter carrying its declared `default`.

2. A species whose net stoichiometry is **zero in every column** of the stoichiometric matrix. Its
   sum is empty, and a library MUST NOT emit `D(X, t) = 0` for it. The usual way to be such a
   species is to appear in no reaction at all, but the test is on the NET column and a catalyst —
   one that appears with equal substrate and product stoichiometry in every reaction it takes part
   in — meets it too, and is skipped for the same reason.

The second is the one worth arguing, because the empty sum really is zero and emitting it is
defensible arithmetic. What settles it is that the two readings give the species **different
roles**, and esm-spec §6.3.1 classifies by COMPLEMENT:

- *With* the zero equation, `X` is a DIFFERENTIAL unknown — a state the solver advances, whose
  derivative happens to be zero. It joins the `u` vector and is integrated.
- *Without* it, `X` is an unknown that no equation names, which is exactly §6.3.1's ALGEBRAIC
  category.

The second is what the species IS. A declared species that no reaction touches is not a quantity
whose dynamics are known to be trivial; it is a quantity the reaction network says nothing about,
and §6.3.1 has a category for precisely that. Emitting the zero also makes `equation_count`
depend on how many inert species a document happens to declare, which makes the count
incomparable across documents that model the same chemistry.

**This does not leave `X` unconstrained in every case.** A later coupling rule may still define it
— §4.7.1 step 5 preserves an operator's unmatched equation, so a `_var` transport operator gives an
inert species a transport-only tendency and it is differential after all. The point is that
`derive_odes` does not decide that; the flattened system does, from what actually names `X`.

**And where nothing does name it, the BACKEND has to say what "solved for" means.** §4.7.1 is
blunt that an unknown with no constraint is a structurally singular system, and §4.7.5's field
table is equally clear that `X` is still in `state_variables` — it is part of the solved-for
vector either way. Those are reconciled at the lowering, not in the document: a simulation
backend MUST keep such a state in its solution and MUST NOT silently drop it, and holding it at
its initial value (an implicit `D(X, t) = 0` introduced by the backend, never written back into
the flattened equation list) is what the Julia and Python reference bindings both do. A backend
that instead REFUSES the system is also conforming — what it may not do is return a solution the
state is missing from, because a caller that seeded `X` through `initial_conditions` then gets no
error and no `X`.

> **Note (was a cross-binding divergence).** Julia emitted `D(X, t) = 0` here while Python, Rust,
> Go and TypeScript omitted the equation — a 4-1 split, recorded in the Julia binding's
> `_FC_DIVERGENCES` ledger against `tests/valid/full_coupled.esm`, whose `AtmosphericChemistry.OH`
> is declared and touched by no reaction. This clause is the ruling that closed it, in favour of
> the four.

#### 4.6.2 The exact tree `derive_odes` emits (normative)

`derive_odes` and §4.7.5 step 1 build every species' right-hand side as ONE exact expression
tree, the same in every binding. A flattened equation's terms are copied verbatim into derived
documents, so two bindings that build arithmetically equal but differently shaped trees write
different bytes; this section leaves nothing to choose. For a reaction `j` with `rate` `k`
and substrate entries `(S₁, n₁), …, (S_m, n_m)` in listed order, and a species `X`:

1. **Rate law `v_j`.** With no substrates (`substrates` null or empty), `v_j` is `k` itself,
   unchanged. Otherwise it is one n-ary product with `k` FIRST and one factor per substrate
   entry, in listed order:
   `{"op": "*", "args": [k, F₁, …, F_m]}`, where `Fᵢ` is the species name `Sᵢ` when `nᵢ = 1`
   and `{"op": "^", "args": [Sᵢ, nᵢ]}` otherwise. A reservoir species (§4.6.1) is a factor
   like any other.
2. **Net coefficient `c`.** `c = P − S`, where `P` is the sum of `X`'s product coefficients in
   reaction `j` and `S` the sum of its substrate coefficients (each 0 when `X` is absent from
   that side), computed in IEEE-754 binary64. A species on both sides gets one term for the
   reaction, not two (`A + B → 2 A` gives `A` the coefficient `+1`), and `c = 0` (a catalyst)
   gives no term.
3. **Term.** When `c = 1` the term is `v_j` itself. Otherwise it is the two-operand product
   `{"op": "*", "args": [c, v_j]}`, coefficient FIRST, with `v_j` kept as one operand rather
   than spliced into it. A loss of 1 is therefore `{"op": "*", "args": [-1, v_j]}`: not a
   unary `-`, and not the float `-1.0`.
4. **Right-hand side.** `X`'s terms, in reaction declaration order. One term is the
   right-hand side itself; two or more are one n-ary sum `{"op": "+", "args": [t₁, …, t_r]}`,
   never nested two-operand sums. No terms means no equation (§4.6.1).
5. **Literals.** A coefficient `c` or an exponent `nᵢ` whose value is integral and representable
   in `Int64` (`-2^63 ≤ x < 2^63`) is an INTEGER literal (CONFORMANCE_SPEC §5.5.3.1 rule 3): `-1`,
   `-2`, `{"op": "^", "args": ["A", 2]}`. Any other value, non-integral (`1.5`, `-0.75`) or
   integral but outside that range (`1e300`), is a float literal.
6. **No simplification.** Nothing else is rewritten. `k` is copied as authored (a literal `1`
   rate gives `{"op": "*", "args": [1, "A"]}`, not `A`), and no factor, term or sum is
   reordered, merged, folded or dropped.

The left-hand side is `{"op": "D", "args": [X], "wrt": "t"}`. In `flatten`, step 2 then
namespaces every name, the derived equation is one contribution whose origin is the reaction
system (§4.7.5, per-term provenance), and the pointwise lift (esm-spec §10.5) replaces each
species reference by its per-cell `index` node and changes nothing else in the tree.

Rules 3 and 4 are both the literal reading of esm-spec §7.4, `dX/dt += net_stoich_X · v`
summed over reactions. Rule 3 keeps one shape for every coefficient, so a loss is not a special
case, and keeping `v_j` whole means `c · (k · ∏ Sᵢ^nᵢ)` evaluates in the same order in every
binding. Evaluated left to right, the n-ary sum of rule 4 gives the same bits as the left-fold
of two-operand sums, so the choice between the two changes bytes, not numbers.

> **Note (was a cross-binding divergence).** Before this section the five bindings wrote five
> trees for one reaction network. Julia wrote a loss of 1 as a unary `-` and any other
> coefficient as a float (`-2.0`); Rust wrote every coefficient as a float (`-1.0 * v`);
> Python, Go and TypeScript's `flatten` nested every product and sum two operands at a time
> and dropped a literal `1` rate; TypeScript's `derive_odes` used the unary `-` and emitted
> `D(X, t) = 0` for a species in no reaction, against §4.6.1.
> `tests/conformance/reactions/lowering_form.json` now pins the tree, compared as JSON with
> integer and non-integer numbers kept apart, in all five bindings.

### 4.7 Coupling Resolution

Libraries at **all tiers** (including Core) must implement coupling resolution as a **flattening** operation: transforming a set of coupled component systems into a single flat equation system with dot-namespaced variables. This flattened representation is the canonical intermediate form — it is the output of coupling resolution and the input to simulation backends, graph construction, and validation.

Libraries that support simulation (Julia, Python) additionally convert the flattened system into native solver objects (see Section 4.7.5). Libraries at the Core tier produce the flattened representation but do not convert to solver-specific types.

**Resolution order:** The order of entries in the `coupling` array does not affect the final result.
(This matches the behavior of EarthSciMLBase.jl, which is tested across all permutations of system
ordering.)

That property is not free, and it is not because the rules commute — they do not. A `couple`
`multiplicative` connector and an `operator_compose` that target the same variable produce
`(rhs + t) * m` or `(rhs * m) + t` depending on which runs first, and those are different systems.
Order-independence holds because entries are applied **by kind**, in the order the subsections below
are written:

1. every `operator_compose` entry (§4.7.1), then
2. every `couple` entry (§4.7.2), then
3. every `variable_map` entry (§4.7.3).

Array order is preserved **within** a kind, which is what keeps intermediate representations (e.g.
variable naming) deterministic. `callback` and `operator_apply` entries (§4.7.4) are recorded as
metadata and applied at no point in this sequence.

Kind-ordering is normative, not an implementation convenience: it is the whole reason the first
paragraph is true. A library that instead walked the array in declaration order — which an earlier
revision of this section advised — would make the flattened system depend on the order the author
happened to write the entries in, and the two spellings above would silently disagree. Any metadata
recording which coupling rules were applied (§4.7.5 step 4) still reports them in **declaration**
order; the application sequence and the reporting sequence are separate.

#### 4.7.1 `operator_compose` Algorithm

`operator_compose` merges two ODE systems by matching time derivatives on the left-hand side and adding right-hand side terms together. This is the primary mechanism for adding physical processes (advection, diffusion, deposition) to chemical or dynamical systems.

**Algorithm:**

1. **Extract dependent variables.** For each equation in both systems, extract the dependent variable from the LHS:
   - If the LHS is `D(var, t)`, the dependent variable is `var`.
   - If the LHS is `var`, a definition of it (esm-spec §6.3.1), the dependent variable is `var`.
   - If the LHS is either of these for elements of the variable, the dependent variable is `var`
     too: one element, `D(var[2], t)` or `var[2]`, or a `faq` over them, `faq{k}(D(var[k], t))` or
     `faq{k}(var[k])`, over any number of axes. So is the bare-index definition
     `index(var, k…) ~ faq{k…}(…)`, whose subscripts the right-hand side's `output_idx` binds
     (esm-spec §6.3.1): it is read as `faq{k…}(var[k…]) ~ faq{k…}(…)`, with the ranges of that
     right-hand side. Each is matched like `D(var, t)`: directly, by `translate`, by the bare-name
     fallback and by `_var` expansion.
   - Any other LHS, an algebraic constraint, names no dependent variable. Its equation is not
     matched, and step 5 preserves it.

2. **Apply translations.** If a `translate` map is provided, build a mapping from system A
   variable names to system B variable names (with optional conversion factors). Translations use
   scoped references (e.g., `"ChemModel.ozone": "PhotolysisModel.O3"`).

   **The direction is normative and is not symmetric.** For `"systems": [A, B]`, every `translate`
   KEY names a variable of **A** (`systems[0]`) and every VALUE names a variable of **B**
   (`systems[1]`) — the spelling esm-spec §10.2 shows. Step 3 walks B's equations, so an
   implementation that indexes the map by B's dependent variable is consulting it BACKWARDS: it
   must use the **inverse** (B → A) map, or index the forward map by its values. Getting this
   wrong is not a partial failure — a correctly spelled `translate` map then never matches
   anything and the whole entry is a silent no-op, which is the one outcome a coupling
   mis-specification must not have.

   A binding MAY additionally accept the reversed spelling, but MUST accept the normative one.

   **The redundancy invariant.** esm-spec §10.2 states that `translate` "is only needed when two
   non-placeholder systems have differently-named variables", because `_var` expansion (step 3) is
   automatic. A `translate` entry whose value is `"_var"` or `"B._var"` (`B` being `systems[1]`)
   is therefore **redundant by construction**, and adding it MUST NOT change the result of the
   composition. Those two are the only placeholder spellings: any other value ending in `._var`
   (`A._var`, `Other._var`) is an ordinary scoped reference, which names no variable because
   `_var` is reserved (esm-spec §6.4). Step 3 expands placeholders **before** it matches, so a
   cloned equation already carries A's own variable name and is a **direct** match, which takes
   precedence over a translation; a `translate` entry therefore cannot redirect it.

   **Endpoints are matched in namespaced form.** A `translate` endpoint may be authored either
   bare (`"O3"`) or fully scoped (`"ChemistrySystem.O3"`); esm-spec §10.10.2 lists both key and
   value as scoped-reference occurrence sites. Matching, however, runs against the **namespaced**
   dependent variable of a flattened equation. An implementation MUST therefore qualify a bare
   endpoint before matching — a KEY against `systems[0]`, a VALUE against `systems[1]` — and MUST
   leave an endpoint that already carries a dot alone, since it is either already namespaced or
   names a subsystem path.

   This is the second half of the direction rule above and fails the same way. A map authored
   `{"O3": {"var": "ozone_conc"}}` under `"systems": ["ChemistrySystem", "DiffusionSystem"]` is
   correctly spelled, but compared against B's dependent variable `DiffusionSystem.ozone_conc` it
   misses; the bare-name fallback then searches A for B's short name and misses too, and the entry
   silently no-ops. Direction and name-form must BOTH be right for the branch to run at all.

   A bare `_var`, a global sentinel (esm-spec §6.4), is never namespaced in either position; as a
   key it names no variable and is refused below. Once qualified, every endpoint other than a value of `"_var"` or `"B._var"` names a
   declared variable, or the entry is refused with `unresolved_scoped_ref` (esm-spec §10.2). A value of `"B._var"` already carries a dot and is left alone like any other; it is
   the redundant spelling the invariant above requires to stay harmless.

3. **Expand placeholders, then match equations.** Placeholder expansion (the first bullet below)
   runs first, over all of B's equations; then each of B's equations, clones included, is matched
   against A's equations by comparing dependent variables, trying the match kinds in the order
   listed: direct, then translation, then the bare-name fallback.
   - **Placeholder expansion:** If system B's equation uses the `_var` placeholder (e.g., `D(_var, t) = ...`), it matches _every_ ODE state of system A, and every species of A that no equation determines (esm-spec §6.4). The placeholder equation is cloned once per matched variable, with `_var` substituted for the actual variable name. An initial-condition definition `ic(_var) ~ e` in B is a placeholder equation too, and MUST be cloned the same way: one `ic(x) ~ e` per state `x` of A, `_var` in `e` substituted as well. These clones are classified out into `field_ics` at step 4, so `field_ics` holds one such entry per state of A, keyed by that state, and never an entry for `_var`. A clone is an initial condition like any authored one, so a state that already has its own `ic(x)`, or that a second `ic(_var)` definition also reaches, has two; where they set the same cell, flatten MUST refuse that with `ConflictingDerivativeError` rather than keep both or let one win (step 4, `field_ics`; pinned by `tests/conformance/pointwise_lift/fixtures/lift_placeholder_ic_conflict.esm`). A clone of a lifted state reaches `field_ics` as written; the pointwise lift does not rewrite it. Pinned by `tests/conformance/pointwise_lift/fixtures/lift_placeholder_ic.esm`.
     An observed unknown of B that depends on `_var` is expanded with it, into one instance per
     state, by the rule and under the names of esm-spec §6.4 ("Intermediate equations"):
     `Advection.flux` becomes `Advection.Chemistry.O3.flux`. Instances are not matched, and
     step 5 neither counts nor reports them. Pinned by
     `tests/conformance/placeholder_instances/`.

     The equations of B for a state with axes B does not use are B's equations evaluated in every
     cell of those axes, and an intermediate gains them after its own (esm-spec §6.4, "Axes of
     `_var`"). A reference to the intermediate of another operator model composed onto A reads
     that model's instance for the same state, also through a `variable_map` into a parameter of
     B, whatever the order of the entries. A library therefore finds the unknowns that depend on
     `_var` over all operator models of A at once, with the `variable_map` entries that target
     their parameters taken into account. Pinned by `tests/conformance/placeholder_axes/`.

     While A has no state to match, an equation of B for `_var` stays as authored and takes part
     in the matching under the name `_var`: it merges into an equation of A for `_var`, where A is
     an operator model itself, and is unmatched otherwise, which step 5 counts and reports. What
     still reads `_var` after the last `operator_compose` entry is removed (esm-spec §6.4, point 1).
   - **Direct match:** Both equations have `D(x, t)` on the LHS with the same variable name `x`.
   - **Translation match:** The translate map maps A's variable to B's variable. When the
     `translate` map names B's dependent variable, the translation decides: if the A-side endpoint
     names no equation of A (a parameter, say, or a variable with no equation), B's equation is
     **unmatched**, and the bare-name fallback below is **not** tried. Pinned by the flatten case
     `operator_compose_translate_target_without_equation`.
   - **Bare-name fallback:** B's dependent variable `B.x` matches A's equation for any `A.x` with
     the same LOCAL name. This is a name-based translation, so a hit renames like one (step 4's
     "the merged-away name does not survive").

     **The surviving spelling is the quantity's OWNER's, not `systems[0]`'s — and where ownership
     is genuinely ambiguous the entry is REFUSED rather than decided.** A direct match needs no
     decision (the two names are equal) and a `translate` match is the author naming the surviving
     spelling explicitly. The bare-name fallback is the one that has to choose, and choosing
     `systems[0]` makes an `operator_compose` entry mean **different things in its two argument
     orders**: flipping `systems` changes which state name, and therefore which *initial condition*,
     comes out the far side. The tendency is arithmetically identical either way, so nothing
     downstream reports the difference. An author has no reason to expect an argument order to
     choose between two ICs.

     Ownership follows the variable's own namespace — the direction step 4's merged-equation
     reattribution already reaches in. The merge deletes one of the two names, so the question is
     which of them the flattened system keeps, and the answer turns on which of them carries an
     initial condition:

     A STATE here is an unknown no equation defines: `w ~ …` and the per-element definitions of
     step 1 make `w` an observed (esm-spec §6.3.1), arrayed or not.

     - **Both are STATE variables.** Each carries its own initial condition, the merge keeps one,
       and nothing in the document says which one the merged tendency should integrate from. A
       library MUST raise `operator_compose_ambiguous_bare_name` and MUST NOT choose. Choosing
       here is exactly the silent decision this rule exists to remove; making it deterministic
       would only make it *quietly* deterministic. The author resolves it with a `translate` entry,
       which names the surviving spelling outright, or by renaming one of the two variables.
     - **Exactly one is a state.** The other carries no initial condition — an observed, say — so
       there is nothing to lose by renaming onto the state. That one is the owner, its declaration
       survives, the other name is retargeted onto it and its declaration dropped, **in either
       argument order**.
     - **Neither is.** No initial condition is at stake either way, and `systems[0]`'s spelling
       stands.

     This settles the *name*, which is what an author and every downstream reference address the
     state by. It does not make the merged equation's POSITION or the rendered term order of
     `rhs_A + factor * rhs_B` argument-order-independent; those follow step 4 and step 5 as written,
     and the sum is arithmetically the same either way.

   **The matched equations must write the same elements.** A variable's derivative or definition
   may be written per element, and by several equations that each write a region of it. B's
   equation is added to the equation of A whose left-hand side writes the same elements in the
   same loops, a definition of A included when B's is a derivative and the other way round.
   If A has equations for the variable and none of them does, the entry MUST be refused with
   `conflicting_derivative` (`ConflictingDerivativeError`, for definitions too): the two
   right-hand sides cannot be added element by element, and keeping both equations would give
   one variable two. Two per-element left-hand sides write the same elements in the same loops
   when their output indices, paired in order,
   - are read by the variable at the same axes, at the same offset (`w[k+1]` and `w[m+1]`), and
   - range over the same indices in the same order. Two `{"from": s}` ranges do so when they name
     the same index set; two intervals when they visit the same integers in the same order
     (`[1, 2, 4]` and `[1, 2, 3]`); an interval and a `{"from": s}` range when the interval is
     `1` to the size of `s` and the variable's declared `shape`, if it has one, names `s` at that
     axis.

   The names of the loop symbols do not matter. `w[2]` and `D(w[2], t)` write the same single
   element. A left-hand side whose loops this cannot read, such as `index(w, k + 1) ~ faq{k}(…)`,
   matches nothing, so its entry is refused. `x` and `D(x, t)` write every element of `x` in
   axis order, so each writes the same elements as a per-element left-hand side that covers the
   whole variable in axis order. For a variable that declares no `shape`, a `{"from": s}` range and an
   interval that starts at 1 count as covering their axis. Pinned by the flatten cases `compose_per_cell`,
   `compose_per_cell_ranges`, `compose_per_cell_translate`, `compose_per_cell_whole`,
   `compose_per_cell_regions` and `compose_per_cell_placeholder`, and for definitions by
   `compose_definitions`, `compose_definitions_bare_name`, `compose_definitions_whole`,
   `tests/coupling/compose_definitions_regions.esm`, `compose_definition_with_derivative` and
   `compose_definition_placeholder`. A definition whose right-hand side is a call is read as its
   expansion: `compose_called_definition_first` and `compose_called_definition_second`. Refused, in `tests/coupling/`: `compose_per_cell_partial_range`,
   `compose_per_cell_axis_order`, `compose_per_cell_whole_against_part`,
   `compose_definitions_partial_range`, `compose_definitions_element` and
   `compose_definitions_shifted`.

4. **Combine matched equations.** For each matched pair:
   - The final equation for variable `x` has the original LHS: `D(x, t)`. Two per-element
     equations keep A's LHS, so `faq{k}(D(A.w[k])) ~ faq{k}(2*k)` and
     `faq{m}(D(B.w[m])) ~ faq{m}(3*m)` become
     `faq{k}(D(A.w[k])) ~ faq{k}(2*k) + faq{m}(3*m)`: element `k` has the derivative `5*k`. When
     only one of the two is per element, the merged LHS is `D(x, t)` if `x` declares a `shape`,
     and A's LHS otherwise.
   - Two definitions merge the same way, with `x` in the place of `D(x, t)`. A bare-index
     definition is written with its loops, `faq{k…}(x[k…])`, because the merged right-hand side
     is a sum and binds none. When one equation is a derivative and the other a definition, the
     merged LHS is the derivative's: `D(w, t) ~ a` and `w ~ b` give `D(w, t) ~ a + b`. Its form is
     decided as above: `D(x, t)` if either side is for the whole variable and `x` declares a
     `shape`.
   - The RHS is the sum of both systems' RHS expressions: `rhs_A + factor * rhs_B`, where `factor` is the conversion factor from the translate map (default 1).
   - On a **translation match**, B's dependent variable is rewritten to A's target throughout
     `rhs_B` before summing. §10.2 says a `translate` pair names two spellings of *the same physical
     quantity*, so the merged equation must speak of it in one name. Leaving `rhs_B` referring to
     B's spelling strands that variable: its own defining equation was just consumed by the merge,
     so it survives as an unknown nothing defines — a structurally singular system. Only the
     dependent variable is rewritten; B's other variables (its parameters, its observeds) keep their
     names, which is what the next bullet is about.
   - On a **direct match** the two names are already equal and on a **placeholder match** step 3 has
     already substituted, so in both cases this rewrite is the identity. Step 4 introduces no
     renaming of its own beyond it.
   - Variables from system B that appear in the combined RHS are added to the merged system's variable list.
   - **The merged equation belongs to its dependent variable's system.** A composed tendency is
     no longer either author's contribution, so for the purpose of every LATER `operator_compose`
     entry the merged equation is attributed to the system that owns `x` — the component named by
     `x`'s leading namespace segment — and not to whichever of A and B happened to carry the
     surviving equation.

     Where A already is that system, this is the identity and there is nothing to observe. It bites
     where A is not: §4.7.1 places no restriction on which side is the operator, and an operator
     component may author `D(Chemistry.O3, t) = …` directly — B's variable under A's authorship.
     A document may then CHAIN entries over one state with the operator as `systems[0]`:

     ```json
     {"type": "operator_compose", "systems": ["DepositionSink",  "Chemistry"]},
     {"type": "operator_compose", "systems": ["EmissionSource",  "Chemistry"]},
     {"type": "operator_compose", "systems": ["Chemistry", "Transport"], "lifting": "pointwise"}
     ```

     Entry 1 consumes `Chemistry`'s own equation for `O3`. If the sum is left attributed to
     `DepositionSink`, entry 2 looks at `EmissionSource` and `Chemistry`, finds no equation for
     `O3` in either, and merges nothing — so the emission term is never added and the flattened
     system carries TWO equations claiming `D(Chemistry.O3, t)`. That is an over-determination
     raised (at best) stages later, for a document that is spec-valid and must flatten.

     Attribution is not recoverable from the equation itself: after namespacing, an operator's
     equation for a chemistry species is textually indistinguishable from the chemistry
     component's own, and placeholder expansion produces the same shape. An implementation MUST
     therefore carry it explicitly — as a per-equation owner beside the equation list, or as which
     component's equation list the equation lives in — and MUST update it here.

     Attribution also places the merged equation in the flattened order: one attributed to a
     component other than A moves to the end of that component's equations (§4.7.5 step 4,
     "Ordering"). It is not provenance: an equation has one attributed owner but may have
     several authors, and which component or coupling entry wrote each summand is recorded
     separately, in the equation's contribution list (§4.7.5, "Per-term provenance").

     In an implementation whose attribution IS the equation list an equation sits in, updating
     it is that move: append the equation to the owner's list, so that in a chained composition
     each merged equation trails the merges that preceded it. An implementation with one list
     and a per-equation owner inserts it after the last equation of the owner and of every
     component declared before it, which is the same place.

   - **The merged-away name does not survive.** When a match renames the dependent variable — a
     translation match, or the bare-name fallback, which is a name-based translation — B's
     declaration of that variable is left with nothing to constrain it: the equation that defined
     it has just been consumed by the merge. An implementation MUST drop that stranded declaration
     from the flattened variable tables, and MUST first retarget every surviving reference to it at
     A's spelling. The retarget is **document-wide**, not local to B: a third system may reference
     `B.x` by its scoped name, and pruning the declaration while leaving that reference dangling
     trades one broken system for another.

     Keeping the declaration is not a harmless conservatism. An unknown with no defining equation
     classifies as an *algebraic* unknown (§6.3.1), so the flattened system gains a state with no
     constraint — structurally singular, and rejected by the solver rather than by the coupling
     that caused it. Avoiding exactly that is what the rewrite in the previous bullet is for; the
     prune is its other half.

5. **Preserve unmatched equations — and REPORT them.** Equations in either system that have no
   match are included in the merged system unchanged.

   Preserving them is correct: §4.7.1 places no restriction on which side is the operator, and an
   operator system may legitimately contribute states of its own. But preserving them **silently**
   is not, because it makes **"merged everything"** and **"merged nothing"** the same observable
   outcome, and the format then offers no way for an author to tell one from the other. An
   `operator_compose` entry that matches nothing is indistinguishable from an entry that is not
   there: the operator integrates a private, decoupled system from its own defaults, the mechanism
   receives no contribution at all, and the only evidence is a state count one too high. That is
   the one outcome a coupling mis-specification must not have — the same standard §4.7.1 step 2
   already applies to a `translate` map consulted backwards, and §9.6.6's `unlowered_operator`
   already applies to an unmatched *spatial* differential.

   A library MUST therefore report the shortfall, counted over the equations **B** (`systems[1]`)
   authored whose LHS names a dependent variable. An equation whose LHS names none is not a
   contribution and is exempt by construction. Every report names the unmatched dependent
   variables, in document order — naming them is what turns a diagnostic into a fix.

   **`require_match` is TRI-STATE, and the three states are three different things an author can
   mean.** Absent is NOT the same as `false`, which is why the schema declares no default for the
   property:

   | `require_match` | zero matched | some but not all matched |
   |---|---|---|
   | **absent** | `operator_compose_no_merge` — **ERROR** | `operator_compose_partial_merge` — warning |
   | **`true`** | `operator_compose_require_match_unmatched` — **ERROR** | `operator_compose_require_match_unmatched` — **ERROR** |
   | **`false`** | permitted, reported as nothing | permitted, reported as nothing |

   **Why a zero merge is an error and a partial merge is not.** An entry that merges *nothing* is
   indistinguishable from an entry that is not there: the operator integrates a private, decoupled
   system from its own defaults, the other system receives no contribution at all, and the only
   evidence is a state count one too high. Nothing in the document distinguishes that from the
   composition the author intended, so it is refused. A *partial* merge is different in kind: it is
   indistinguishable from an operator that legitimately contributes states of its own **alongside**
   the ones it does merge, and the format cannot tell the two apart — so it is reported and the
   document stands.

   **`require_match: false` is a DECLARATION, not a default.** It says: this operator contributes
   only states of its own, and unmatched equations are expected. Under it step 5 preserves the
   equations exactly as before and nothing is reported. An *absent* flag means "the author has not
   said", which is precisely why that is the case that errors — the format asks the author to
   commit rather than inferring intent from silence.

   **`require_match: true`** says the `systems[1]` equations are **contributions** and every one of
   them MUST land. What counts as a match is exactly what step 3 already defines: a direct match, a
   `translate` match, a `_var` placeholder expansion, or the bare-name fallback. `require_match`
   adds no new matching; it only checks the outcome. A **partial** match fails under it just as a
   zero match does — there is no "some is enough" reading an author could rely on: an operator that
   contributes to seven of a mechanism's twelve species and silently misses the other five is
   precisely the defect the flag exists to catch.

   A library reports the WARNING through whatever diagnostic channel it offers its callers; the
   *classification* is the cross-binding contract, the channel is not. The two ERROR cases are
   refusals at flatten, not at `validate()`: such a document is schema-valid and structurally
   valid, and only the merge knows the answer.

**Placeholder expansion example:** Given system A (a reaction system with species O₃, NO, NO₂) composed with system B (advection with equation `D(_var)/dt = -u·∂_var/∂x - v·∂_var/∂y`), the result contains three advection equations:

```
D(O₃)/dt  = [chemistry RHS for O₃]  + (-u·∂O₃/∂x  - v·∂O₃/∂y)
D(NO)/dt  = [chemistry RHS for NO]  + (-u·∂NO/∂x   - v·∂NO/∂y)
D(NO₂)/dt = [chemistry RHS for NO₂] + (-u·∂NO₂/∂x  - v·∂NO₂/∂y)
```

#### 4.7.2 `couple` Semantics

`couple` provides bidirectional coupling between two systems via a `ConnectorSystem` — a set of explicit equations that define how variables in one system affect the other.

The `connector.equations` array contains the complete coupling specification, explicitly provided by the user. Couplers must be manually added to a coupled system; they are not auto-discovered via dispatch or type matching.

**Resolution algorithm for `couple`:**

1. Read the `connector.equations` array.
2. For each connector equation:
   - Resolve the `from` and `to` scoped references to their respective systems and variables.
   - Apply the coupling based on the `transform` type:
     - `additive`: Add the `expression` as a source/sink term to the target variable's existing ODE
       RHS, the right-hand side of the LAST `D(to, t)` equation.
     - `multiplicative`: Multiply the target variable's existing ODE RHS by the `expression`. That
       RHS is the right-hand side of the LAST `D(to, t)` equation; a bare `to ~ …` equation for the
       same variable is never scaled, even when it comes later in document order.
     - `replacement`: Replace the target variable's algebraic value with the `expression` (used for
       algebraic constraints): the LAST bare `to ~ …` equation becomes `to ~ expression`, and an
       unknown with no defining equation takes `to ~ expression`.
3. Variables referenced across systems become shared — the coupled system includes both systems' variables.

**`additive` and `multiplicative` REQUIRE an existing tendency.** Both this section and esm-spec
§10.3 define the two operations against the target's existing ODE RHS. The check for that tendency
and the choice of the equation to change MUST use the same lookup (the last `D(to, t)` equation).
When `to` names something with no `D(to)` equation in the flattened system — a parameter, an
observed, an algebraic unknown, or simply an undefined name — there is nothing to add to or to
multiply. A library MUST raise `couple_additive_no_tendency` (for `additive`) or
`couple_multiplicative_no_tendency` (for `multiplicative`) naming the target; it MUST NOT silently
drop the connector equation, and an `additive` term MUST NOT create a tendency. Dropping it is a
wrong answer delivered quietly: the document declares a coupling, the flattened system carries no
trace of it, and nothing downstream can tell the difference between "this coupling was applied"
and "this coupling was ignored". Creating a tendency turns an unknown the document left algebraic
or undefined into a state, which is a change of meaning no author asked for.

**A `replacement` transform REQUIRES an algebraic target.** It replaces a value, not a tendency:
when `to` has a `D(to, t)` equation, is a parameter, names nothing, or occurs anywhere in an implicit
equation (one whose left-hand side is not a bare name, `D(…)`, `ic(…)`, an `index(…)` element or a
`faq` definition, such as `0 ~ f(to)`), a library MUST raise `couple_replacement_not_algebraic`
naming the target (esm-spec §10.3).

#### 4.7.3 `variable_map` Resolution

`variable_map` replaces a parameter in one system with a value provided by another system. (Before 1.0.0 the typical case was a data loader; external data now arrives directly as a parameter with a `data` update, so no coupling edge is involved.)

Every `variable_map` transform is a **replacement** (esm-spec §10.4): the target parameter is bound to the source, optionally scaled by `factor`, and is removed from the flattened system's parameter list (§4.7.5 step 4). No transform adds a term to, or multiplies, the target's equation RHS; that term composition is a `couple` concern (§4.7.2, esm-spec §10.3).

1. Resolve the `from` scoped reference to the source system and variable.
2. Resolve the `to` scoped reference to the target system and parameter.
3. Apply the transform:
   - `param_to_var`: The target parameter is replaced by the source variable — every occurrence of `Target.param` becomes `Source.var` — so a constant parameter becomes a time-varying shared variable. Takes no `factor`.

   **The survivor is the source's declaration (normative).** For `param_to_var` and `conversion_factor`, whose target step 4 removes, the flattened system carries the source under its own name with its own declaration — units, `default`, `description`, `update`, `distribution` — and no field of the removed target replaces them. A data-fed source (an `update` of `kind: "data"` with a `from` binding, esm-spec §5.4) therefore stays data-fed through the edge: it is in `discrete_parameters`, and the `loader_fields` entry for it names the same parameter, so the two never disagree about which parameters are fed from data. The rewritten equations index the source the way the removed target was declared, so when the target declares a non-empty `shape`: a data-fed source that declares **no** `shape` takes the target's (the one field the target supplies, esm-spec §8.5.1); a data-fed source that declares a `shape` keeps it, and it MUST be the target's (the same index-set names in the same order). An explicit `"shape": []` declares a scalar buffer, not a request for the target's shape. A shapeless source mapped onto several shaped targets MUST find the same shape on every one. Flattening MUST refuse a document that breaks either rule, whatever the order of the coupling entries (the `GEOSFP.PBLH` → `Transport3D.F_PBLH[t, lat, lon]` pattern declares `GEOSFP.PBLH` with no `shape`). A shapeless data-fed parameter that no shaped `param_to_var` target replaces is a scalar. A source that is not data-fed keeps its declaration unchanged. A data source is not a coupling endpoint (esm-spec §8): a `from` naming a field of a `data_sources` entry that no component declares is an unresolved reference, and flattening never builds a parameter for one. This holds whatever the source's owner is named — in particular when it shares its name with a `data_sources` key — and is pinned by `tests/conformance/variable_map_data_fed/` in the flatten corpus and `tests/invalid/variable_map_from_data_source.esm`.
   - `identity`: Replacement with no change of type: `target := source`. Takes no `factor`.
   - `additive`, `multiplicative`, `conversion_factor`: Scaled replacement, `target := factor · source`. The three are equivalent in effect and differ only in documented intent (`conversion_factor` names a unit conversion).
   - An Expression transform: Computed replacement, `target := expression`. Flattening introduces in the target's place an observed variable of the same name, units and shape whose defining expression is the transform (esm-spec §10.4). Takes no `factor`.

A `factor` on `param_to_var`, on `identity`, or alongside an Expression transform is rejected at load (esm-spec §10.4).

#### 4.7.4 `operator_apply` and `callback` Resolution

These coupling types register runtime-specific components. Libraries record them in the coupled system metadata but cannot resolve their behavior (they are opaque references to runtime implementations). For validation, libraries verify that the referenced operator or callback ID exists in the file's `operators` section or is a known registered ID.

#### 4.7.5 Coupled System Flattening Algorithm

All libraries (including Core tier) must implement the flattening algorithm. Flattening transforms a set of coupled component systems into a single flat equation system where all variables and parameters are uniquely identified by dot-namespaced names.

**Dot-namespacing convention:** Every variable, parameter, and species in the flattened system is prefixed with its owning system's name, using dot notation. For nested subsystems, each level of the hierarchy is included. Examples:

| Original | System | Flattened name |
|---|---|---|
| `O3` (species) | `SimpleOzone` | `SimpleOzone.O3` |
| `u_wind` (parameter) | `Advection` | `Advection.u_wind` |
| `T` (variable) | `GEOSFP` | `GEOSFP.T` |
| `NO2` (species) | `Atmosphere.Chemistry` | `Atmosphere.Chemistry.NO2` |

**Algorithm:**

1. **Derive ODEs from reaction systems.** For each reaction system in the file, generate the equivalent ODE equations using the stoichiometry and rate laws (as specified in Section 4.6 `derive_odes`, in the exact tree of §4.6.2). This converts reaction systems into a uniform equation-based representation.

2. **Namespace all variables.** For each component system (model, or derived ODE system from a reaction system):
   - Prefix every variable, parameter, and species name with the system name and a dot.
   - Rewrite all equations so that variable references use the dot-namespaced names.
   - For nested subsystems, the prefix is the full path: `Parent.Child.variable`.
   - **From `esm: 0.9.0` (reference-preserving round-trip, esm-spec §9.6.4):** close the
     component's carried `operators` bodies (esm-spec §10.7): each body's free
     variable references become trailing `params`, sorted by UTF-8 bytes, and every surviving
     `apply_operator` reference binds each added parameter to its own name before
     the reference's site is renamed. Then apply the renaming map of the site — the
     (sub)system that owns the reference — to the references' `bindings`, the added ones
     included (definition `params` shadow, exactly as in esm-spec §9.6.1). A body's free name is
     thereby read in the scope of each reference's site, as its expansion would read it.
   - Apply it to the plain-string references a relational `join` carries as well — an `on`
     key column, and an `overlap` clause's `src_env` / `tgt_env` envelope factors. These are
     references encoded as strings rather than as expression children, and they resolve
     against the same (now namespaced) variable registry; the rewrite is gated on the
     component's declared local names, so a loop symbol or a document-scoped index set named
     by an `on` column is left alone. Normative statement and rationale:
     **CONFORMANCE_SPEC §5.5.6**. Loop-index symbols (`output_idx`, `ranges` keys, an
     `integral`'s `var`, the free loop symbols of an operator `makearray`, esm-spec
     §4.3.2) are resolved positionally and are NOT namespaced — and a join
     name that is one of the clause-bearing node's OWN binders stays a loop symbol even when
     a local variable of that name is declared, a shadowing esm-spec §4.3.1 permits.
   - The same shadowing holds for a loop symbol's **occurrences** in expression position,
     not only for the binder fields themselves (esm-spec §4.3, "Shadowing"). Inside a node
     of any `op` that binds `j` (an `output_idx` entry, a `ranges` key, or an `integral`'s
     `var`), a bare `j` in any of the node's children — `expr`, `filter`, `key`, range
     bounds, an integrand, nested nodes — is the loop index and MUST NOT be prefixed, even
     when the component declares a variable named `j`; a `j` outside that node is the
     variable and is prefixed as usual. A dotted `j.x` is not shadowed: if `j` is a local
     subsystem it is prefixed like any other subsystem-local reference. Prefixing the bound
     occurrence turns `faq(output_idx: [j], expr: index(u, j))` into a read of `u` at the
     constant subscript `Component.j`, a different model with no diagnostic. Pinned by
     `tests/scoping/index_symbol_shadows_variable.esm` in the flatten conformance corpus.
     A name a reference binds to a definition's parameter is namespaced as its occurrences in
     the expansion are (esm-spec §9.6.4 rule 2), so one that the body writes as an `integral`'s
     `var` or a `ranges` `from`, or reads inside a loop of that name, stays as written there.
     Pinned by `definition_name_in_two_roles.esm`,
     `definition_name_in_two_roles_per_cell.esm` and `definition_binds_its_argument.esm` in
     `tests/conformance/flatten/fixtures/`.
   - A `faq` on an equation's left-hand side binds its `output_idx` symbols over the
     right-hand side too (esm-spec §4.3). When the right-hand side reads one of them
     freely, `faq{k}(y[k]) ~ 2*u[k] + k`, flatten writes the right-hand side out in that
     frame, `faq{k}(2*u[k] + k)`: `output_idx` is the left-hand side's, and `ranges` its
     entries for those symbols. Every later step, and every consumer of the flattened
     system, then reads a right-hand side that stands by itself. A right-hand side that
     reads none of the symbols is left as written. Pinned by
     `tests/conformance/flatten/fixtures/indexed_definition_loop_symbols.esm`.

   **Between steps 2 and 3 — Expand coupling imports (esm-spec §10.10).** Before applying coupling
   rules, replace each `coupling_import` entry in the coupling sequence with the concrete edges its
   referenced **coupling-library file** (esm-spec §10.9) declares, substituting the bound actual
   component for every role-named top-level segment (esm-spec §10.10.2), spliced **in the position
   of the import entry**. Resolution of the library `ref`, the totality and validity of `bind`, and
   library purity are checked at this step, raising the esm-spec §10.11 diagnostics
   (`coupling_import_unresolved`, `coupling_import_not_library`, `coupling_import_role_unbound`,
   `coupling_import_unknown_role`, `coupling_import_bind_not_a_component`,
   `coupling_library_illegal_payload`, …). A library edge's transform references
   (`apply_operator`) resolve here against the **bound** `to` owner's definition registry
   and stay references, owned by that component as an inline edge's are (esm-spec §10.4
   carve-out); the definitions they reference are already lowered. After this sub-step every entry in the
   sequence is an ordinary coupling entry; the `coupling_import` source entry is retained only in
   the *source* document (esm-spec §10.10.3), never in the flattened system. The expansion is a
   pure structural rewrite over ordered inputs and does not disturb the commutativity of the
   coupling-rule step.

3. **Apply coupling rules.** Process each coupling entry to merge equations across systems. Because a
   `coupling_import` is expanded (above) into ordinary edges before this step, its edges are
   indistinguishable from inline edges here. A mis-bind therefore surfaces the same way any bad edge
   does: the coupled-system reference resolution (the `unresolved_scoped_ref` check, §3) applied to
   the **expanded** coupling reports a bound component that lacks a referenced variable. The
   load-time `unresolved_scoped_ref` pass cannot catch it — it runs before expansion and never sees
   the expanded edges — so a conforming library MUST run coupling-reference resolution over the
   expanded edge set (whether inside flattening or as a coupled-system validation over the flattened
   form).
   - **`operator_compose`**: Match equations by dependent variable (applying the `translate` map and `_var` placeholder expansion as described in Section 4.7.1). Combine matched equations by summing their RHS terms. The resulting equation uses the namespaced LHS variable (e.g., `D(SimpleOzone.O3, t) = [chemistry RHS] + [advection RHS]`).
     - **The merged-away rename reaches past the equations (normative).** §4.7.1
       step 4 deletes the spelling a RENAMING match consumed and retargets every
       reference at the survivor. That retarget must reach more than the equation
       ASTs, because this step runs `operator_compose` entries FIRST: a `couple`
       connector's `from` / `to` and a `variable_map`'s `from` / `to` are plain
       scoped-reference STRINGS on an entry that has not run yet, and can still
       name a spelling the merge has deleted. Such an endpoint RESOLVES to the
       survivor — the rename is one the author asked for, so the document stays
       addressable by either spelling — and the entry is copied rather than
       mutated, so the source document round-trips as authored. A library
       records the map on the flattened form (`merged_variable_renames`, step 4)
       so a consumer that addresses a state by NAME — a `parameter_overrides` or
       `initial_conditions` key, an output selection — can resolve through it
       too. Normative statement, the surviving-registry-body carve-out, and the
       per-surface scope: **CONFORMANCE_SPEC §5.35**.
   - **`couple`**: Apply connector equations, resolving the `from` and `to` scoped references to their namespaced equivalents.
   - **`variable_map`**: Replace the target parameter per §4.7.3. For every named transform, replace all occurrences of `Target.param` in the flattened equations with `Source.var` (scaled by `factor` for `additive`, `multiplicative` and `conversion_factor`) and remove the parameter from the target's parameter list. An Expression transform replaces the parameter with an observed variable of the same name (esm-spec §10.4).
   - **`operator_apply` / `callback`**: Record in the flattened system's metadata as opaque runtime references.

   **3a. Resolve right-hand-side structural time derivatives (esm-spec §4.2).** Rewrite every
   right-hand-side `D` with `wrt: "t"` (or no `wrt`) into the tendency the system already defines,
   by the resolution table of esm-spec §4.2: a state's own tendency, an observed's definition
   differentiated by the chain rule, `0` for a time-invariant name, and the sum, product and
   quotient rules through `+ - neg * /`. A `D` the table cannot answer, and a cyclic chain, is left
   standing for the `unlowered_operator` gate. Left-hand sides are never rewritten. A structural
   `D` inside a definition body, or applied to a reference, is resolved in the body without
   expanding, by esm-spec §9.6.4 rule 3 ("Time derivatives"): a parameter's derivative becomes a
   `p_dt` parameter that each reference binds to the resolution of its own operand, and a
   reference's derivative becomes a reference to the definition's `<name>.ddt` entry. The result
   equals the expansion's resolution in value, not always node for node: the zero terms and unit
   factors this step drops as it combines resolutions are dropped in the body too, but a `p_dt`
   bound to `0` is still a parameter there, so a term the expansion drops (`0*x` in `D(k*x)`) can
   stay in the body.

   **`ic` right-hand sides are resolved too.** An `ic` equation (esm-spec §11.4) is still in the
   equation list when this step runs, and step 4 classifies it out into `field_ics` afterwards, so
   `ic(y) ~ D(x, t)` reaches `field_ics` as `x`'s resolved tendency, not as a standing `D`. An `ic`
   left-hand side contributes no tendency and no definition to the resolution table.

   The step reads the equation list as it stands when it runs, so its position changes its answer.
   It MUST run:
   - **after step 1**, or a scoped `D(Chem.A, t)` naming a reaction-system species finds no
     tendency, because the mass-action ODE (esm-spec §7.4) does not exist yet;
   - **after step 2**, or the tendency table is keyed by un-namespaced names and a cross-component
     reference misses;
   - **after step 3, all three coupling kinds included**, because `operator_compose` SUMS the
     right-hand sides of the equations it matches. Resolving before it reads only the first
     contributing term — the chemistry tendency without the transport tendency — and that is a
     wrong number rather than a missing one;
   - **after the pointwise lift** (esm-spec §10.5), where a library performs one, so it sees the
     equations the lift produced.

   A lifted state's tendency is its lifted right-hand side, the `faq` over its index sets, so
   `dxdt ~ D(Chem.A, t)` over a lifted `Chem.A` resolves to an array. Inside a lifted equation the
   per-cell read `D(index(Chem.A, ℓ…))` resolves to `index(<that faq>, ℓ…)`.

   It runs **before** step 4 derives anything from the equations (`independent_variables`, the
   §6.3.1 subsets), so those derivations see the resolved form. The cross-binding gate is
   `tests/conformance/flatten/cases.json` (the `tendency_resolution`, `merged_tendency` and
   `ic_tendency` cases) and, for bindings with an inline-test runner,
   `tests/conformance/rhs_time_derivative/`.

4. **Collect the flattened system.** The result is a single flat system containing:
   - **All equations** from all component systems, with coupling modifications applied, using dot-namespaced variable names.
   - **All state variables** (dot-namespaced), with duplicates merged where coupling unifies them.
   - **All parameters** (dot-namespaced), minus every `variable_map` target, which step 3 replaced.
   - **All events** from all component systems, with variable references rewritten to dot-namespaced form.
   - **Domain** from the file's `domain` section (if present).
   - **Metadata** recording which component systems were flattened and which coupling rules were applied.
   - **The merged definition registry** (from `esm: 0.9.0`; esm-spec §9.6.4 rule 7, §10.7) as a
     first-class field of the flattened representation: the union of the component registries
     (each body closed in step 2: its free names made trailing `params`, bound at every
     reference to the names of the reference's own site, esm-spec §10.7) — including the
     referenced `match` rules each component materializes
     without their `match`, `where` and `priority`, and the `<name>.variant<k>` entries of
     esm-spec §9.6.4 rule 3, which merge, deduplicate and collide like any other entry — with deep-equal same-name entries deduplicated at first occurrence
     and any non-deep-equal same-name collision resolved by deterministically renaming each
     distinct definition to `<ComponentPath>.<name>`, after the first owner in document order
     that carries it (owners whose entries are deep-equal once their nested references are
     renamed share one entry), and rewriting every owner's references in lockstep. A collision
     propagates along the reference DAG: an entry whose body references a colliding name is
     renamed the same way too, so no deduplicated entry is left holding a reference the merged
     registry cannot resolve. A model mounted as a subsystem (esm-spec §4.7), or an authored
     subsystem with its own block, brings its definitions in its own names (esm-spec §9.6.4
     rule 1): mounted twice, it is one definition, whose free names each reference binds in
     its own subsystem's scope. The references of a `variable_map` expression transform belong to
     its receiving component (the owner of `to`, esm-spec §10.4): its registry carries the
     definitions they name, and they are scoped and renamed in lockstep with its entries, so the
     observed that replaces the `to` parameter keeps them. Downstream
     consumers — graph construction, simulation backends, emit — resolve surviving
     `apply_operator` references against this registry. Builders, evaluators and
     analyses SHOULD NOT expand them: they SHOULD evaluate each referenced definition natively,
     once per definition and binding shape (esm-spec §9.6.4 rule 2). A consumer that does expand
     still conforms if its observable behavior is identical; explicit expansion utilities (for
     tools and interchange) remain permitted.
   - **`state_variables` is the solved-for vector, not a classification.** esm-spec
  §6.3.1's `ode_states` / `observed_unknowns` / `algebraic_unknowns` partition the
  UNKNOWNS and are recovered by the accessors of that section; they are a different
  axis from this field. `state_variables` is what a solver integrates or solves,
  so `algebraic_variables` is a SUBSET of it (a DAE solves for an algebraic
  unknown). An arrayed observed with an indexed definition (`y[i] ~ …`, or
  `faq{i}(y[i]) ~ …`) is in it too, because its cells are filled into a buffer. An
  observed with a bare definition (`y ~ …`) is not, scalar or arrayed, a whole-array
  `y ~ faq{i}(…)` included: the definition is substituted where `y` is read. A binding that flattens `algebraic_variables` into a
  bucket disjoint from `state_variables` produces a `u` vector that silently omits
  the algebraic unknowns.
- **`field_ics` entries are REMOVED from `equations`.** An initial condition is a
  datum, not an equation of motion; leaving it in `equations` makes `equations`
  unusable for building a right-hand side without filtering, and makes equation
  counts incomparable across bindings. A library classifies `ic` equations out at
  step 4 and reports them only in `field_ics`.
- **`independent_variables` follows §4.7.6, and a PDE reaches step 4.** An
  earlier draft of this table said `independent_variables` is "always `["t"]`"
  because "an undiscretized spatial operator never reaches step 4". That was one
  binding's stricter behaviour written up as though it were the format, and it
  contradicts §4.7.6, which normatively tells libraries to scan equations for
  `D` with `wrt != "t"` (and for axis names in any node's `dim` field) and add each referenced
  spatial dimension. §4.7.6 governs: a model carrying undiscretized spatial
  operators still flattens (its `system_kind` is derived without regard to
  them, esm-spec §6.3.1).
  Within the list, `t` comes first and the remaining spatial axes follow in
  **document order** — the order the scan first encounters them, which is the
  order the document names them in. `full_coupled` flattens to
  `["t","lon","lat","lev"]`. The document-order rule applies here like anywhere
  else; an earlier draft of this bullet carved out an exception for
  lexicographic order, which was wrong on two counts. It was justified by three
  bindings agreeing, but two of those had just been conformed to the third's
  corpus, so their agreement was derivative rather than corroborating. And the
  order is not cosmetic: for a PDE it is the order a downstream array layout
  follows, so sorting it silently permutes the modeller's axes. A library that
  accumulates the axes into an unordered set and sorts on the way out is
  non-conforming even though its output looks stable.
- **Ordering (normative).** "Closed in step 2" above is an ordering requirement, not a
     parenthetical: each component's carried bodies are closed **before** the union is taken,
     and the deep-equal dedup compares closed bodies. A closed body reads nothing from any
     scope, so two components importing one library, each supplying its own `inv_dx`, carry one
     entry whose `inv_dx` parameter each component's references bind to its own variable.
     Scoping a body to its component instead (prefixing its free names) is unsound: a
     reference inside a subsystem reads the subsystem's names, and one definition can serve
     several subsystems. A library MUST bind the added parameters at the reference sites in the
     same pass that namespaces the component's equations, so the two stay in lockstep.
   - **Applicability.** The requirement binds any library whose flattened representation carries
     the merged registry. A library that expands every reference at load (esm-spec §9.6.4 rule 2)
     reaches step 4 with no surviving registry and nothing to close, so the requirement is vacuous
     for it — and inherited in full the moment it grows a reference-preserving flatten path. A
     library MAY expose the union half alone as a separate function over the un-namespaced
     component view (the `flatten_template_registries` conformance surface); such a function
     implements step 4 only, and a caller that goes on to namespace MUST compose it with step 2.

**The canonical `FlattenedSystem` field set (normative, from `esm: 1.0.0`).** Step 4's prose
above says *what* is collected; this table fixes the *shape*, so that a `FlattenedSystem`
is a cross-binding contract rather than five lookalike structs. Names are the canonical
`snake_case` spellings and transliterate mechanically per API_SPEC.md §2 (Go `PascalCase`,
TypeScript `camelCase`, others verbatim).

| Field | Type | Contents |
|---|---|---|
| `independent_variables` | list of name | Computed by the §4.7.6 algorithm: `["t"]` for a 0D system, `["t", <spatial axes>]` for a PDE. This is what tells a downstream constructor whether the system is an ODE or a PDE. NOT always `["t"]`. |
| `state_variables` | ordered map name → variable | The **solved-for vector**: every unknown the solver advances or solves for. Differential unknowns (under `D(·,t)`, including each reaction-system species that step 1 derives a `D` equation for — which is not all of them: see §4.6.1 for the reservoir and no-reaction exceptions), PLUS `algebraic_variables`, PLUS any arrayed observed with an indexed definition (`y[i] ~ …`). NOT the same set as esm-spec §6.3.1's `ode_states`. A species §4.6.1 emits no equation for is still IN this map — it is solved for either way; what changes is which half it lands in. |
| `parameters` | ordered map name → variable | **ALL** parameters of every cadence, minus every `variable_map` target (§4.7.3). |
| `observed_variables` | ordered map name → variable | Unknowns DEFINED by an equation, bare-LHS or indexed-LHS (esm-spec §6.3.1). One with a bare definition (`y ~ …`), scalar or arrayed, is eliminated by substitution and is NOT in `state_variables`; an arrayed one with an indexed definition (`y[i] ~ …`) is filled into a buffer and IS. |
| `algebraic_variables` | ordered map name → variable | Unknowns CONSTRAINED only by an expression-LHS equation (esm-spec §6.3.1). A **subset** of `state_variables` — a DAE solves for them. |
| `brownian_parameters` | ordered map name → variable | `update.kind == "wiener"`. A **subset** of `parameters`, not a sibling bucket. |
| `discrete_parameters` | ordered map name → variable | Any other `update`. A **subset** of `parameters`. |
| `equations` | list | The governing equations — dynamics and constraints — coupling applied, dot-namespaced. Entries classified out into `field_ics` are REMOVED from this list (see below). |
| `equation_contributions` | list, parallel to `equations`, of non-empty ordered lists of contributions | Per-term provenance: entry *i* lists the summands whose left-fold sum is `equations[i]`'s right-hand side, each with the component or coupling entry that authored it. Specified under "Per-term provenance" below. A binding whose flattened equation is a record MAY carry the list on that record (`contributions`) instead of beside it. |
| `continuous_events` / `discrete_events` | list | Events from top-level components and all resolved subsystems. References use the declaring component's scope. Each component contributes its events in declaration order before its subsystems, visited depth first in their declaration order. |
| `domain` | domain or null | The file's `domain` section, unchanged. |
| `metadata` | record | Which components were flattened, which coupling rules applied, and `merged_variable_renames` — every state spelling an `operator_compose` renaming match DELETED, mapped onto the survivor it was folded into (step 3, CONFORMANCE_SPEC §5.35), and the authored name of every intermediate of an operator model that has exactly one instance, mapped onto that instance (esm-spec §6.4). Empty for a document with neither. |
| `index_sets` | ordered map | Document-scoped index-set registry; required to interpret arrayed equations. |
| `template_registry` | ordered map | The merged operator-definition registry specified above. |
| `field_ics` | list of (state, expr) | Deferred scoped-reference / array **explicit** initial conditions `ic(state) ~ expr` (esm-spec §11.4.1, §11.4.3: `expr` mentions no `ic`), in document order. A state may have several over separate cells; two that set the same cell of one state are refused with `ConflictingDerivativeError` (esm-spec §11.4.3). An `ic` equation that is not an explicit initial condition is never here; it is in `initialization_equations`. |
| `loader_fields` | list | Provider-served loaded fields the system consumes, one per data-fed parameter ("Loader fields" below). |
| `lifted_shapes` | ordered map | Post-lift grid extents of each pointwise-lifted state, keyed by the state. The state's `shape` names the index sets of those extents ("Pointwise lift: index sets" below). |
| `initialization_equations` | list | *(esm 2.5.0.)* Every initialization equation (esm-spec §11.4.3: an equation that mentions `ic`) that is not an explicit initial condition, in document order, named as `equations` are: namespaced in the component's scope (step 2, definition rename included), then rewritten by the `operator_compose` merged-away rename and the `variable_map` substitution (step 3), so an initialization equation never names a variable the flattened system does not declare. Such equations are REMOVED from `equations`, as `field_ics` entries are. A document's deprecated `initialization_equations` block reaches flatten already rewritten into `ic` equations (esm-spec §11.4.4). Not in the flatten corpus. *(Before 2.5.0 the field held the old block and was optional.)* |

- **The parameter subsets do not partition the struct; they partition `parameters`.**
  esm-spec §6.3.1 states that `brownian_parameters`, `discrete_parameters`,
  `sampled_parameters` and `constant_parameters` **partition the parameters**. A
  `wiener`-updated entry is therefore a parameter that ALSO appears in
  `brownian_parameters`; removing it from `parameters` is non-conforming, because the
  four sets then partition nothing and the parameter vector's length depends on whether
  the model happens to be stochastic. `sampled_parameters` and `constant_parameters` are
  recoverable from the carried variable metadata and need not be stored.
- **Losing the subsets loses `system_kind`.** esm-spec §6.3.1's `system_kind` derivation tests
  `brownian_parameters` FIRST, so a `FlattenedSystem` that drops the bucket cannot report
  `"sde"` and a consumer will integrate a stochastic system as a deterministic one. The
  buckets are not a convenience: they are what makes the flattened form self-describing.
- **Ordering (normative).** Every ordered map and list above is in **document order**:
  components in the order the file declares them, and within a component, the order the
  component declares its variables. Coupling-merged entries keep the position of their
  first occurrence, with one exception: an `operator_compose` merged equation that §4.7.1
  step 4 attributes to a component other than `systems[0]` moves to the end of that
  component's equations, after the last equation of that component and of every component
  declared before it; several such equations keep their order relative to each other, and each
  trails those an earlier entry moved. The equation that a `variable_map` expression transform
  writes (esm-spec §10.4) is the last equation of the top-level component that contains its
  target, after those of that component's subsystems, and is attributed to that top-level
  component; several such equations keep the order of their entries (pinned by the flatten
  case `transform_into_subsystem`). Ordering is observable — a binding's parameter vector
  is positional — so lexicographic sorting, insertion-hash order, or any order that varies
  with the host language's map implementation is non-conforming.
- **Full metadata, not names.** Each `name → variable` map carries the complete declared
  variable (units, `default`, `shape`, `update`, `distribution`, `lb`, `ub`), not a bare name list. A
  consumer must be able to build a solver problem from the flattened form alone. The one
  field flatten changes is a pointwise-lifted state's `shape`, which becomes the lift's index
  sets (below): after the lift the state is an array on those index sets. (Flatten also
  writes each elementwise definition application, in an equation or a `field_ics` entry, as
  its per-cell `faq`, esm-spec §9.6.11, so the flattened form keeps its meaning when
  serialized; that rewrites a right-hand side and changes no declaration.)

- **Bounds follow the renaming (normative, from `esm: 2.1.0`).** A variable's `lb` and
  `ub` (esm-spec §6.3.2) are carried on its flattened entry. A number is unchanged. A
  reference is a variable reference held as a string rather than as an expression child,
  so — like a `join` string (step 2) — it is rewritten by the same map step 2 and step 3
  apply to the component's equations: it is dot-namespaced by the owning component's full
  path (`"cap"` in `Chem.Sub` becomes `"Chem.Sub.cap"`; a scoped `"Sub.y"` in `Chem`
  becomes `"Chem.Sub.y"`), retargeted by an `operator_compose` merged-away rename, and
  replaced by a `variable_map`'s replacement of the parameter it names. A `param_to_var`
  replacement leaves a reference (`"Met.cap_src"`); a scaled replacement leaves the
  replacement expression, so a flattened bound is a number or an Expression (a namespaced
  name in every case but the scaled one). A `variable_map` target leaves the flattened
  system with its bounds (the target of an expression transform stays, as an observed of
  the same name, and keeps them), and a merged variable's bounds come from the declaration
  its `units` and `default` come from. Flattening never checks or imposes a bound. The
  cross-binding pin is `tests/conformance/flatten/cases.json`, whose variable records carry
  `lb` and `ub` (`null` when absent, the number, or the flattened bound as an expression
  in canonical JSON); `variable_bounds_coupled` (namespacing, a `param_to_var` replacement) and
  `variable_bounds_renames` (an `operator_compose` merged-away retarget, a scaled replacement,
  an expression-transform target) together exercise each rename.

**Loader fields (normative).** `loader_fields` holds one entry per data-fed
parameter, a parameter with a `data` rule whose `source` names a declared
`data_sources` entry (esm-spec §8.5), in the document order of the other maps.
Each entry carries: the parameter's flattened name; its owning component's
prefix; the `data_sources` key; the `file_variable`; the cadence, `discrete`
when the source declares `temporal` and `const` otherwise (CONFORMANCE_SPEC
§5.7.2); the binding's `unit_conversion`, when declared; and
`records_per_sample`, the number of records the parameter receives (esm-spec
§8.5.1: 2 when its record shape begins with a record axis, 1 otherwise), always
present, so a consumer does not re-read the source or the shapes to learn
whether the field holds one record or the pair that brackets the query time.
The entry keeps this name although the document fields of that name are
deprecated: it is the interface EarthSciIO and the runners read.
The field names are each binding's (Julia, Python and TypeScript spell the source key and
file variable `subkey` and `var`, Rust and Go `source` and `file_variable`);
the contents are pinned by `tests/conformance/records_per_sample/`. The
flattened parameter's own `update` keeps the deprecated `from.records_per_sample`
as written, not resolved.

**Pointwise lift: which states are lifted (normative, from `esm: 2.2.0`).** The lift runs
after step 3 and before step 3a. It decides a set of lifted states and a grid for each, then
rewrites their equations.

- **Scalar state.** A state is scalar when it declares no `shape` or `shape: []`. A state is a
  name in `state_variables` that no bare-LHS equation defines: an ODE state, or a reaction-system
  species, including one §4.6.1 derives no equation for.
- **Shape inference.** The lift reads the value axes of an expression, an ordered list of index
  sets (empty for a scalar) or *undecided*, by these rules (esm-spec §4.3.4):
  - a number, a `const` whose value is a number, `true`, `false`, and `t` are scalars;
  - a name is its declared `shape` (`[]` is a scalar); a state already lifted is its lift index
    sets; a parameter declared without a shape is a scalar; an unknown declared without a shape
    and defined by a bare-LHS equation has the axes of that definition; any other unknown declared
    without a shape is a scalar;
  - a structural `D(e)` (`wrt` `t` or absent) has the axes of `e`;
  - an elementwise operator (esm-spec §4.3.4: a scalar operator, or a `broadcast` whose `fn` is
    one) has the union of its operands' axes, in order of first appearance, and is undecided if
    any operand is (esm-spec §4.3.4, "An undeclared result takes the union");
  - an `index` whose subscripts are all scalars is a scalar, and is undecided otherwise;
  - a `faq` with no output indices is a scalar; one whose every output index ranges
    `{"from": X}` has those index sets in `output_idx` order; any other is undecided;
  - an `apply_operator` reference has the axes of its expansion (esm-spec §9.6.4
    rule 2). A binding decides it on the definition's body, once per instance (esm-spec §9.6.4
    rule 3), reading each parameter as the axes of what it binds; it MUST NOT treat a
    reference as undecided because it is a reference, since a firing discretization rule writes
    one (esm-spec §9.6.3 constraint 7);
  - every other node is undecided.

  A definition is followed once and its answer remembered, so the answer does not depend on the
  order equations are visited in; a name reached again while its own definition is being read
  (a cycle) is undecided.
- **Candidates.** A scalar state is a candidate when its merged equation's right-hand side
  carries an operator `makearray`, read on the expanded tree as in "Pointwise lift: index sets"
  below — a reference whose body holds the `makearray`, such as the reference a firing
  discretization rule writes (esm-spec §9.6.3 constraint 7), carries it (the operator route; its grid follows "Pointwise lift: index
  sets" below), or when that right-hand side's value axes are decided and not empty (its grid is
  those index sets, each of which MUST declare a `size`).
- **The whole component.** A component is a top-level `models` or `reaction_systems` entry with
  its subsystems: the first segment of a flattened name. When a component has a candidate, every
  scalar state of the component is lifted. All its candidates MUST name the same set of index
  sets; when two do not, flatten refuses the document with the binding's dimension-promotion
  error (`DimensionPromotionError`) naming the component and the two states. The component's grid
  is its first candidate's, in equation order. A state lifted by the operator route keeps the grid
  and loops its own `makearray` gives; every other state of the component takes the component's
  grid, with `lifted_shapes` the declared sizes of its index sets.
- **Fixpoint.** Lifting a component makes its states arrays, and so can make the right-hand
  sides of other components arrays. The candidate search repeats, reading each lifted state at its
  lift index sets, until a pass lifts no new component. A state of a component already lifted can
  only then become a candidate, so once the search settles the candidates of every lifted
  component are found once more, reading the component's own states as scalars and every other
  lifted state at its lift index sets; each MUST name the same set of index sets as the
  component's grid, or flatten refuses the document as above. Which pass lifted what therefore
  never changes the answer.
- **Non-pointwise coupling.** A coupling entry whose `lifting` is present and not `"pointwise"`
  does not trigger the lift. For such a `variable_map`, its `from` reads as a scalar when the lift
  decides the candidates of the component its `to` names. Such an `operator_compose` takes the
  components in its `systems` out of the operator route. Neither exempts a component from a
  pointwise route: when another read makes one of its states a candidate, the component is lifted,
  and every array it reads is then read per cell.
- **The rewrite.** Each lifted state's `D` equation becomes the two `faq` wrappers below, its
  contributions read per cell. A state lifted by the operator route uses the loop symbols of its
  `makearray`. Any other uses `_p0, _p1, …` in the order of its index sets, each prefixed with one
  more `_` until none is a name the equation's left- or right-hand side reads or binds (the rule
  of esm-spec §9.6.11). A lifted state with no equation is given its `shape` and its
  `lifted_shapes` entry only.
- **Initial values.** A lifted state's scalar `default`, and a scalar `ic`, give their value to
  every cell. An array initial condition on a lifted state is accepted like one on a declared
  shape: a scoped `ic(Sys.x) ~ F` whose `F` is an array on the state's index sets, and per-cell
  `initial_conditions` keys (`Sys.x[2]`) in a test or analysis.

The cross-binding gate is the `pointwise_lift` tier of `tests/conformance/flatten/cases.json`
(`tests/conformance/pointwise_lift/README.md` lists one fixture per route).

**Pointwise lift: index sets (normative).** The operator route of the pointwise lift (esm-spec
§10.5) promotes a scalar state onto the grid of the operator `makearray` its merged equation
carries; the other routes take their index sets from the array operands, as above. A state that
already declares a non-empty `shape` lives on a grid and is not lifted: its equation is left
as merged, its declared `shape` stands, and it has no `lifted_shapes` entry (pinned by
`tests/conformance/pointwise_lift/fixtures/lift_skips_shaped_state.esm`). The grid
has rank `k`; the extent `n_d` of dimension `d` is the largest cell index the first such
`makearray`'s `regions` address in that dimension; the loop symbol `ℓ_d` is read from a
full-rank `index(<state>, ℓ_1, …, ℓ_k)` gather inside one of them. A binding MUST record which
index set `X_d` each dimension lives on, chosen by the first rule that applies:

1. **Named by an operand.** Inside the equation's operator `makearray`s, at any depth and in
   any child field, and read on the expanded tree (esm-spec §9.6.4 rule 4: a surviving
   `apply_operator` reference counts as its expansion), every
   `index(v, a_1, …, a_m)` whose `v` is a flattened variable declaring a shape
   `[s_1, …, s_m]` names, at each position `p` whose index expression's first bare name is
   the loop symbol `ℓ_d`, the index set `s_p`. A name counts only when the document's
   `index_sets` declares it with `size` `n_d`, which rejects a staggered face array (one
   longer) gathered at the same loops, and a loop symbol that appears at more than one
   dimension names nothing. When exactly one name counts for dimension `d`, `X_d` is that
   name.
2. **The only index set of that size.** Otherwise, when exactly one index set the document
   declares has `size` `n_d`, `X_d` is that set.
3. **A synthetic index set.** Otherwise `X_d` is `_liftdim<d>_<n_d>`, `d` counted from 1
   (`_liftdim1_3`). The flattened `index_sets` gains the entry
   `{"kind": "interval", "size": n_d}` under that name, after the declared entries, in order
   of first use, unless the name is already there. A document that declares that name with a
   different size MUST be refused with the binding's dimension-promotion error.

"Declared" means the document's own `index_sets`: a synthetic set one lifted state added is
never matched by size for the next. Then, for each lifted state `x`:

- `state_variables[x].shape` MUST be `[X_1, …, X_k]`, every entry a key of the flattened
  `index_sets`;
- `lifted_shapes[x]` MUST be `[n_1, …, n_k]`, so `index_sets[X_d].size` equals
  `lifted_shapes[x][d]`;
- both `faq` wrappers the lift writes, the left-hand side over `D(index(x, ℓ_1, …, ℓ_k))` and
  the right-hand side around the left-fold sum of the contributions, MUST range each
  `ℓ_d` as `{"from": X_d}`, never as an interval.
- every operator `makearray` inside the lifted right-hand side MUST carry `output_idx`
  `[ℓ_1, …, ℓ_k]`, the grid's loop symbols in grid order, replacing any it had, so an
  evaluator binds each region's own range to the loop symbols when it materializes the field
  rather than reading a per-cell gather out of bounds.

So a consumer reads a lifted state's shape from the state itself, like any declared shape,
and every name in it resolves in the flattened `index_sets`; it never has to search other
variables for one whose shape has the same extents, which finds nothing for a grid no
variable declares and cannot choose between two index sets of one size. The cross-binding
gate is the `pointwise_lift` tier of `tests/conformance/flatten/cases.json`, one fixture per
rule (`tests/conformance/pointwise_lift/README.md`).

**Pointwise lift: operands read per cell (normative).** The lifted system is evaluated
independently at each grid point (esm-spec §10.5), so inside the lifted `faq` every operand
that is an array on the flattened system is read at the cell, each axis at the loop over its
index set (esm-spec §4.3.4): the lifted species, every variable that declares a non-empty
`shape`, and every variable declared without one whose defining equation is elementwise over
arrays, such as a 0-D component's coefficient `k = v · ρ / Δp` whose inputs a `variable_map`
feeds from grid fields. The author wrote such a read elementwise and outside any `faq`; the lift
is what puts it inside one, so a read the lift left bare would be refused at build as
`faq_bare_array_operand` (esm-spec §4.3.1). Only a declared shape names an index set for the
grid (rule 1 above). **A definition reference is read at the cell without expanding it**, by the
rule of esm-spec §9.6.11 "Realization": a reference whose value is an array (a stencil a
discretization rule wrote, esm-spec §9.6.3 constraint 7) is read as `index(<reference>, ℓ…)`;
inside a reference, a binding for a scalar-role parameter is read at the cell and a binding for
an array-role parameter stays whole, with a mixed parameter taking the definition's cellwise
variant. The lift writes no expansion, and `Expand` of its result is what reading the expansion
at the cell gives. Fixture: `tests/conformance/flatten_wire/fixtures/lift_inferred_operand.esm`.

**Per-term provenance (normative; issue #539).** Flatten sums `operator_compose` and `couple`
contributions into one right-hand side. `equation_contributions` records where each summand came
from, so a consumer that splits a right-hand side into operators (an integrator's planner) can
select terms by AUTHOR rather than by how a term happens to be spelled: a coupled sink such as
`(-DryDep.k_O3) * SuperFast.O3` reads two components and is authored by neither.

- **Shape.** One entry per entry of `equations`, in the same order. Each entry is a NON-EMPTY
  ordered list of contributions `{expr, origins}`. `expr` is an ordinary expression. `origins` is
  a non-empty list, deduplicated in first-appearance order, of origins, each EXACTLY ONE of
  - `{"component": "<dotted path>"}` — the full dotted path of the model, subsystem or reaction
    system whose equation contained the expression, as namespaced by step 2
    (`Atmosphere.Chemistry`); and
  - `{"coupling": <k>}` — `k` the 0-based index of the coupling entry that wrote the expression
    itself, in the coupling sequence AFTER `coupling_import` expansion (the sequence
    `metadata.coupling_rules` lists, one entry per element). Entries of every type count toward
    `k`, including the `operator_apply` and `callback` entries that write nothing.

  An expression a coupling entry merely MOVED or REWROTE keeps its author: merges add no
  `coupling` origin (so labels do not depend on `systems` order), and a `variable_map`
  substitution changes an input of a term, not who wrote it.
- **The invariant.** Let `body(eq)` be `eq.rhs`, or `eq.rhs.expr` when the pointwise lift
  (esm-spec §10.5) produced the equation and wrapped it in an `faq`. Then `body(eq)` evaluates,
  at every state, BIT FOR BIT to the LEFT-FOLD sum of the contributions' expressions,
  `((c1 + c2) + c3) + …`. A binding BUILDS the right-hand side from the list — as left-nested
  binary `+` or one n-ary `+` evaluated left to right — never the other way round, and every pass
  below edits the list and rebuilds. A binding MAY drop a literal-zero contribution's operand from
  the tree (`x + 0` → `x`); the contribution stays recorded. Only the pointwise lift wraps; an
  authored `faq` right-hand side is the `expr` of an ordinary contribution, and `body(eq)` is then
  `eq.rhs`. The two look alike, so a binding records which equations the lift wrapped: Python,
  TypeScript and Go carry a `lifted` flag on the flattened equation, and Rust an `equation_lifted`
  list parallel to `equation_contributions`; Julia recognizes the lift's own shape (an `faq` over
  `D(index(x, …))` with `x` in `lifted_shapes`).
- **Every equation has an entry.** Observed definitions, expression-LHS algebraic equations and
  constraint equations get contributions like any other equation.

How each step of this algorithm fills the list:

| Step | Effect on contributions |
|---|---|
| 1. Reaction systems → ODEs | One contribution per derived equation (and per constraint equation), origin the reaction system's dotted path. |
| 2. Namespace | One contribution per collected equation, `expr` its namespaced right-hand side, origin the authoring component's dotted path. A subsystem's equation names the subsystem (`Parent.Child`), not its parent. |
| 3. `operator_compose`, placeholder expansion | Each `_var` clone carries B's contributions with `_var` substituted inside each `expr`, origins unchanged (B's component). |
| 3. `operator_compose`, match | The merged list is A's contributions followed by B's, in order, origins unchanged; on a translation match B's dependent variable is rewritten inside each of B's `expr`. With `factor ≠ 1`: when B has exactly ONE contribution it is appended as `factor * expr`; when B has MORE than one they COLLAPSE into one contribution `factor * (b1 + b2 + …)` (left fold inside) whose origins are the union of B's in first-appearance order. Distributing the factor would change the arithmetic. An unmatched equation keeps its list; an equation §4.7.1 step 4 reattributes moves with its list. |
| 3. Merged-away rename (§4.7.1 step 4, CONFORMANCE_SPEC §5.35) | Applies inside each `expr`. |
| 3. `couple` additive | Appends `{expression, [{"coupling": k}]}` to the list of the LAST `D(to, t)` equation (the tendency, as the multiplicative row reads it; a bare `to ~ …` equation, even a later one, keeps its list). A `to` with no `D(to, t)` equation is refused with `couple_additive_no_tendency` (§4.7.2); no equation is created. |
| 3. `couple` multiplicative | Applies to the LAST `D(to, t)` equation, not the last defining equation the additive row uses: a bare `to ~ …` equation, even a later one, keeps its list. Collapse: ONE contribution, `expr = (left fold of the list) * expression`, origins = the union of the list's origins in first-appearance order, then `{"coupling": k}`. |
| 3. `couple` replacement | The LAST equation that defines `to`, bare or indexed (esm-spec §6.3.1), becomes `to ~ expression`, its list `[{expression, [{"coupling": k}]}]`; a `to` whose definition was indexed leaves `state_variables`, as its definition is now bare. When `to` is an unknown with no defining equation, a new equation `to ~ expression` with that one contribution is appended to the equation list of the component that declares `to`, and `to` becomes an observed. A `to` with a `D(to, t)` equation, a parameter, an undeclared name, or a `to` occurring in an implicit equation is refused with `couple_replacement_not_algebraic` (§4.7.2). |
| 3. `couple` explicit `{lhs, rhs}` connector equation (a binding that accepts the form) | A new equation with one contribution, origin `{"coupling": k}`. |
| 3. `variable_map`, every named transform (§4.7.3: all are replacements, `additive` and `multiplicative` included) | The substitution applies inside each `expr` (and to the left-hand side); origins unchanged; nothing is appended. |
| 3. `variable_map`, Expression transform | The new observed's defining equation `to ~ transform` has one contribution, origin `{"coupling": k}`. |
| Step-4 duplicate merge | An identical duplicate equation a binding drops at assembly is dropped with its list. |
| 3a. Right-hand-side `D(x, t)` resolution | The resolution table is unchanged. The resolved expression replaces the `D` node INSIDE the referencing contribution, which keeps its origins; `x`'s own contributions are not spliced in. |
| Pointwise lift (esm-spec §10.5) | Per-cell indexing applies inside each `expr`; the `faq` wrapper goes around the left-fold sum. |
| 4. `ic` equations classified out | The entry leaves `equations` and `equation_contributions` together; `field_ics` carries no contributions. |
| Any later pass a binding runs over the flattened equations (e.g. the esm-spec §4.8.3 angle normalization) | Applies inside each `expr`. |

The non-additive merges are the only way a contribution gets more than one origin: the result is
indivisible, and a consumer must treat it as one term.

**Passes that rewrite flattened equations work per contribution (normative).** Any pass that
rewrites a flattened equation — canonicalize, `simplify`, CSE that rebuilds trees, discretization
or definition expansion run after flatten — MUST apply inside each contribution and rebuild the
right-hand side from the list. It MUST NOT flatten, sort, combine or cancel across a contribution
boundary. CSE MAY share a node between contributions: provenance is not on nodes, so sharing loses
nothing. An operator-definition reference that survives flatten (esm-spec §9.6.4 Option B) sits
inside one contribution; expanding it rewrites inside that contribution, and if the expansion is a
sum every resulting term inherits the contribution's origins. A pass that only READS equations
(a build, a compiler) is unaffected.

**`rhs` is authoritative over a stale list (normative).** A flattened equation's right-hand side
is public and a caller may edit it after flatten, leaving the list stale. A pass that rebuilds the
right-hand side from the list on a system it did not just build itself (e.g. a lowering
`esm_problem` applies to a caller-supplied flattened system) MUST first check that the list's
left fold is structurally equal to the current `body(eq)`. If it is not, the pass MUST treat the
list as ONE contribution, `expr = body(eq)`, origins the union of the list's origins in
first-appearance order, and proceed from that; it MUST NOT revert the caller's edit. A spurious
mismatch (an integer that round-tripped as a float) only coarsens provenance, so collapsing is
always safe. An EMPTY list reads as one contribution `{body(eq), []}`. Inside flatten, where list
and right-hand side are kept in step by construction, the check is not required.

**Equality and hashing.** Provenance lives beside the expression tree, never on a node, so
`canonical_json`, structural expression equality, node hashing, interning and CSE keys are
unchanged; two contributions with identical expressions and different origins stay two, even when
interning makes their `expr` one object. A comparison of whole flattened systems (the conformance
corpus) compares `equation_contributions` as its own field. The CONFORMANCE_SPEC §5.25 build-reuse
key does not include it.

**Bindings.** Python's per-equation `source_system` is the equation's SLOT OWNER (the attribution
of §4.7.1 step 4), not provenance; Julia's `eq_owners` is the same thing. Julia's keyword copy
constructor `FlattenedSystem(flat; equations = eqs)` resets the list to one contribution per
equation with EMPTY origins when `equations` is replaced alone, so a stale list cannot survive a
caller's edit; that, and an equation a binding builds outside flatten, are the only places an
empty `origins` is allowed, and it means "author unknown". Julia's `flattened_to_esm` drops the
field: the `.esm` format has no slot for it, so it is a documented loss. The field is not a
document field and changes no format version.

**Serialized form.** The flatten corpus (`tests/conformance/flatten/cases.json`, CONFORMANCE_SPEC
§5.48) records each equation's list as `"contributions": [{"rhs": <expr, canonical JSON>, "origins":
[{"component": "<path>"} | {"coupling": <k>}, …]}, …]`. Rust's serde form of `FlattenedSystem`
carries `equation_contributions` (origin serde-untagged: `{"component": …}` or `{"coupling": …}`).

**Example:** Given an ESM file with `SimpleOzone` (reaction system with O₃, NO, NO₂) and `Advection` (model with `_var` placeholder), where T, u, and v are parameters drawing from the `GEOSFP` data source, coupled via `operator_compose`, the flattened system contains:

```
State variables: SimpleOzone.O3, SimpleOzone.NO, SimpleOzone.NO2
Parameters:      SimpleOzone.k_NO_O3, SimpleOzone.jNO2 (T, u, v promoted to variables)
Variables:       GEOSFP.T, GEOSFP.u, GEOSFP.v

Equations:
  D(SimpleOzone.O3, t)  = -SimpleOzone.k_NO_O3 * SimpleOzone.O3 * SimpleOzone.NO
                          + SimpleOzone.jNO2 * SimpleOzone.NO2
                          + (-GEOSFP.u * D(SimpleOzone.O3, x) - GEOSFP.v * D(SimpleOzone.O3, y))

  D(SimpleOzone.NO, t)  = [chemistry terms] + [advection terms]
  D(SimpleOzone.NO2, t) = [chemistry terms] + [advection terms]
```

**Namespacing preserves identity.** Two systems may both declare a variable named `T` — namespacing ensures `GEOSFP.T` and `Atmosphere.T` remain distinct unless explicitly unified by a coupling rule.

**The flattened system is the API boundary.** All downstream operations — graph construction, validation of the coupled system, export to simulation backends — operate on the flattened representation rather than the individual component systems.

**Conflict detection.** Before flattening, libraries MUST check that no species is both the LHS of an explicit `D(X, t) = …` equation (in any `models` entry) and a reactant or product of any reaction (in any `reaction_systems` entry). Such a system is over-determined: the reaction contribution to `d[X]/dt` would silently shadow the user's equation. A species is exempt when one `operator_compose` entry names both the top-level component that holds the explicit equation and the species' top-level reaction system: that entry sums the two right-hand sides (§4.7.1), so neither shadows the other. An entry that names only one of them exempts nothing. Libraries raise `ConflictingDerivativeError` naming every offending (fully namespaced) species. The same check fires from `validate` / `validate_structural` so load-time validation catches the conflict before flattening is attempted.

#### 4.7.6 Dimension Promotion for Hybrid Flattening

> **Status (v0.8.0).** The **Interface** construct — its `dimension_mapping` and
> `regridding` fields and the file-level `interfaces` section — was **removed** in
> v0.8.0 (see `esm-schema.json`: "Removed … all regridding configuration
> (`Model.regrid`, `RegridSpec`, `Interface.regridding`)"). Cross-grid and
> cross-dimensional coupling is no longer a separate interface/geometry construct:
> it is expressed as an ordinary **regridding expression** carried in the coupling
> entry's `transform` — a `faq` (Functional Aggregate Query) over index
> sets, the same algebra as discretization and reductions. See esm-spec.md §8.6
> (regridding as a coupling expression), §10.5 (coupling across grids and
> dimensionality), and §12 (the retired Interfaces section). No binding performs
> `dimension_mapping` validation, because no such field exists; the error types
> this subsection once tied to Interface validation are correspondingly
> reserved/parity-only or repurposed (see §4.7.6.10).

A single `.esm` file may still combine systems living on different spatial dimensions: a 0D box-model reaction system, a 1D vertical-diffusion PDE, a 2D horizontal transport PDE, a 3D atmospheric tracer PDE. Flattening a hybrid file requires a well-defined rule for how state variables, reactions, and equations from lower-dimensional systems are **promoted** onto higher-dimensional domains so that coupling operators can combine their RHS terms pointwise. In v0.8.0 that promotion is realized by the regridding expression on the coupling `transform` and by the pointwise spatial lift (esm-spec.md §10.5), not by an Interface record.

**Terminology.**
- A **domain** is a spatial/temporal specification (see `Domain` in Section 2.2). A system's domain is either `null` (0D — box model) or a reference to a `domains` entry that declares one or more spatial axes (e.g. `{x, y}` or `{x, y, z}`).
- **Promotion** is the act of rewriting a variable or equation so it lives on a higher-dimensional target domain while preserving its mathematical meaning.
- A **regridding expression** — the `faq`/FAQ on a coupling entry's `transform` (esm-spec.md §8.6, §10.5) — is how promotion is realized numerically. It replaces the removed `Interface.dimension_mapping` / `Interface.regridding` pair: there is no separate interface record and no `dimension_mapping` enum.

**Kinds of promotion (each now spelled as a regridding expression).** The rows below name *what* a promotion does; in v0.8.0 each is written as a `faq` expression on the coupling `transform`, not as an `Interface.dimension_mapping` value:

| Kind | Source → Target | Meaning |
|---|---|---|
| `broadcast` | 0D → N-D | The source value is spatially uniform on the target domain. A 0D variable `v` becomes a field `v(x, y, …)` whose value is identical at every target grid point. |
| `identity` | N-D → N-D (same grid) | Source and target share axes and grid; no interpolation is needed. |
| `slice` | N-D → (N-k)-D | Evaluate the source at fixed coordinate values along `k` of its axes (e.g. project a 3D field onto its surface `z=0`). |
| `project` | N-D → M-D, M<N | Integrate or average out `N-M` axes (a `faq` reduction declaring `"integrate"` vs `"average"` and the axes to reduce). |
| `regrid` | N-D → N-D (different grid) | Same axes but different discretization; a `faq` regridding expression (nearest, linear/bilinear/trilinear, or conservative overlap-area weighting — esm-spec.md §8.6). |

**Tier expectations.** `broadcast` and `identity` are trivial and available everywhere. `slice`, `project`, and `regrid` are Analysis-/Advanced-tier and, being ordinary `faq` expressions, are handled by the same evaluator as any other FAQ; there is no Interface tier-gate. A library that cannot evaluate a requested regridding kernel surfaces the reserved `UnsupportedMappingError` (see §4.7.6.10) rather than an Interface-mapping error.

**Implicit broadcast.** When a 0D system is coupled to an N-D system, libraries apply `broadcast` promotion implicitly — a 0D value is spatially uniform, the only unambiguous default — so the common 0D↔N-D case needs no explicit transform. (The removed `UnmappedDomainError` path, which formerly fired when no `Interface` covered a cross-domain coupling, is reserved/never-raised; see §4.7.6.10.)

**Reaction systems on PDE domains.** When a `ReactionSystem` lives on a PDE domain (its `domain` field references a domain with spatial axes), `lower_reactions_to_equations` still emits `D(species, t) = Σ stoich·rate` equations. The rate expressions are evaluated pointwise on the target domain: each grid point sees the local species concentrations and the local values of any parameters. Spatial derivatives (advection, diffusion) are added in a later pass by `operator_compose` — the reaction lowering itself is dimension-agnostic.

**Hybrid operator semantics.** Section 4.7.5 step 3 describes how `operator_compose`, `couple`, and `variable_map` combine equations. For hybrid flattening:

1. **`operator_compose`:** Before summing matched equations, apply dimension promotion so that both RHS terms live on the target (highest-dimensional) domain. The resulting equation uses the target domain's independent variables. Example: composing a 0D chemistry RHS with a 2D advection RHS produces a 2D reaction-advection equation whose chemistry term is implicitly broadcast onto the 2D grid.
2. **`couple`:** The connector equations' `from` and `to` references are resolved after promotion; a connector equation that ties a 0D source value to a PDE field produces a boundary-condition-like term at the point(s) selected by the coupling entry's regridding expression (e.g. a `slice` aggregate).
3. **`variable_map`:** The source variable is promoted to the target domain before substitution, so `param_to_var` on a 0D parameter with a PDE-domain replacement produces a field that varies across the target grid.

**Independent-variable computation.** After coupling, libraries compute the flattened system's `independent_variables` by:
1. Starting with `[:t]`.
2. Scanning every equation for spatial derivatives (`D` with `wrt ≠ "t"`) and for axis names in any node's `dim` field, and adding each referenced spatial dimension.
3. Scanning every `domains` entry in the file for spatial axes and adding them.

The result is `[:t]` for purely 0D systems and `[:t, :x, :y, …]` for PDE systems. This is what tells a downstream constructor whether it has an ODE or a PDE.

##### 4.7.6.6 Slice ODE-to-PDE Coupling Interpretation

When a `slice` regridding expression bridges a 0D source ODE (e.g. a surface deposition velocity) to an N-D diffusive PDE on the same axis, Core-/Analysis-tier implementations MAY interpret the source equation as either a pointwise volumetric source at the slice coordinate OR a flux boundary condition on the diffusive variable at that coordinate. The choice is an implementation detail that MUST be documented by each library.

##### 4.7.6.10 Error Taxonomy

The hybrid flattening path defines eight named errors that every implementation MUST expose as named exception classes for cross-language error-name parity. Because the **Interface**/`dimension_mapping` construct was removed in v0.8.0, most are now **reserved/parity-only** — defined and catchable by name, but never raised, since no dimension-mapping validation exists. Three are genuinely raised, but by mechanisms unrelated to the removed Interface machinery, as noted below.

| Error | Status | Trigger |
|---|---|---|
| `ConflictingDerivativeError` | **raised** | Two systems define non-additive equations for the same dependent variable — the same §4.7.5 flatten check (a species is both an explicit `D(X,t)` LHS and a reaction reactant/product), two equations of one derivative that an `operator_compose` matches but that write different elements (§4.7.1 step 3), or a state left with two initial conditions `ic(x)` that set the same cell after coupling (§4.7.1 step 3). Not a dimension-mapping error. |
| `DimensionPromotionError` | **raised (repurposed)** | Not by Interface validation (which no longer exists), but by the §10.5 pointwise spatial lift / array shape-promotion: a species' operator makearrays yield no full-rank interior-stencil gather, or elementwise array-observed operands resolve to conflicting grid shapes. |
| `DomainUnitMismatchError` | **raised (optional parity)** | An OPTIONAL preflight over `variable_map` couplings whose `transform == "identity"`, when the source and target variables carry non-empty, declared-**different** units. A units check on an identity `variable_map`, not tied to any Interface; `conversion_factor` and `param_to_var` transforms are exempt. Implemented in the Julia binding. |
| `UnmappedDomainError` | *reserved / never raised* | Formerly: a cross-domain coupling with no `Interface` mapping rule. With Interfaces removed and 0D↔N-D handled by implicit broadcast, nothing raises it. |
| `UnsupportedMappingError` | *reserved / never raised* | Formerly: an `Interface` requested an unsupported `dimension_mapping`/regridding kind. Reserved for a library that cannot evaluate a requested regridding kernel. |
| `DomainExtentMismatchError` | *reserved / never raised* | Would fire if an `identity` bridge joined domains with incompatible extents; no binding performs this check. |
| `SliceOutOfDomainError` | *reserved / never raised* | Would fire if a `slice` reached outside the source domain; only relevant to a higher-tier `slice` implementation. |
| `CyclicPromotionError` | *reserved / never raised* | Would fire if promotion rules formed a cycle; no promotion graph is built. |

All 8 types MUST remain defined as named exception classes in every implementation for cross-language error-name parity, whether or not a given binding ever raises them.

**Worked example: 0D chemistry + 2D transport.** A file containing `Chem` (a `ReactionSystem` on the 2D grid `grid2d = {x, y}`) and no explicit `Advection` model, coupled only by the presence of a shared domain, flattens to:

```
State variables: Chem.O3, Chem.NO, Chem.NO2     (each a field on {x, y})
Parameters:      Chem.k_NO_O3, Chem.jNO2
Equations (pointwise on grid2d):
  D(Chem.O3, t)  = -Chem.k_NO_O3 * Chem.O3 * Chem.NO + Chem.jNO2 * Chem.NO2
  D(Chem.NO, t)  = [chemistry terms]
  D(Chem.NO2, t) = [chemistry terms]
Independent variables: [:t, :x, :y]
```

Adding an explicit `Advection` model on the same grid with `_var` placeholder equations and coupling them via `operator_compose` sums an advection term onto each of the three equations — the placeholder expansion rule from §4.7.1 is unchanged for hybrid cases.

**Follow-up work.** The full set of hybrid tests — 1D vertical diffusion + 0D surface deposition, 3D PDE + 2D reaction subsystem via a `slice` regridding expression — and the `project`/`regrid` regridding-expression implementations are Analysis-tier and Advanced-tier follow-up work, tracked in successor beads.

### 4.8 Graph Representations

Every library must be able to produce two distinct graph representations of an `.esm` file. These graphs are **data-only**: libraries return language-idiomatic adjacency structures (nodes, edges, connectivity) but do **not** render, lay out, or visualize the graph. Rendering is the sole concern of downstream consumers (CLI export to DOT/Mermaid, or user code).

#### 4.8.1 System Graph (Component-Level)

A directed graph where **nodes are model components** (models, reaction systems, operators) and **edges are coupling rules**. A `data_sources` entry is not a component and is NOT a node: from 1.0.0 external data is a parameter of the consuming model, so it is an attribute of an existing node rather than a node of its own.

```
component_graph(file: EsmFile) → Graph<ComponentNode, CouplingEdge>
```

**Nodes:**

| Node type | Source |
|---|---|
| `model` | Each key in `models` |
| `reaction_system` | Each key in `reaction_systems` |
| `operator` | Each key in `operators` |

Each node carries its name, type, and summary metadata: a variable count, an
equation count and a species count. The three mean different things for the two
component types, and a binding MUST fill all three:

| | `var_count` | `eq_count` | `species_count` |
|---|---|---|---|
| `model` | its `variables` — unknowns and parameters alike | its `equations` | 0 |
| `reaction_system` | its `parameters` | its `reactions` — the reaction count IS the equation count | its `species` |

A reaction system's `var_count` is its **parameters** because the schema forbids
a `variables` field there and `species_count` already carries the species: the
parameters are the only named quantities left, and they are the exact analogue
of a model's `variables`. Writing 0 would assert that a reaction system declares
no variables at all.

**Edges:**

Each coupling entry produces one or more directed edges:

| Coupling type | Edge(s) |
|---|---|
| `operator_compose` | Bidirectional edge between the two systems |
| `couple` | Bidirectional edge between the two systems |
| `variable_map` | Directed edge from source to target (e.g., `GEOSFP → SimpleOzone`), labeled with the mapped variable |
| `operator_apply` | Directed edge from operator to the system(s) it modifies |
| `callback` | Edge from callback to the system it targets |
| `event` (cross-system) | Directed edge(s) from condition variables' systems to affected variables' systems |

Each edge carries the coupling type, a human-readable label (e.g., `"T"` for a temperature variable map), and the full coupling entry for detail views.

**Example output** for the MinimalChemAdvection file:

```
Nodes: [SimpleOzone (reaction_system), Advection (model)]
Edges:
  SimpleOzone ←operator_compose→ Advection
  GEOSFP —[T]→ SimpleOzone          (variable_map)
  GEOSFP —[u]→ Advection            (variable_map)
  GEOSFP —[v]→ Advection            (variable_map)
```

#### 4.8.2 Expression Graph (Variable-Level)

A directed graph where **nodes are variables and parameters** and **edges are mathematical dependencies** extracted from equations.

```
expression_graph(file: EsmFile) → Graph<VariableNode, DependencyEdge>
expression_graph(model: Model) → Graph<VariableNode, DependencyEdge>
expression_graph(system: ReactionSystem) → Graph<VariableNode, DependencyEdge>
expression_graph(equation: Equation) → Graph<VariableNode, DependencyEdge>
expression_graph(reaction: Reaction) → Graph<VariableNode, DependencyEdge>
expression_graph(expr: Expr) → Graph<VariableNode, DependencyEdge>
```

The function can be called at any level of granularity:

- **File:** Merges all systems and resolves coupling into cross-system edges.
- **Model / Reaction system:** Graph for a single component.
- **Equation:** Graph for one equation — the LHS variable as the target, all RHS free variables as sources.
- **Reaction:** Graph for one reaction — substrates, products, and rate parameters as nodes, stoichiometric and rate edges between them.
- **Expression:** Graph for an arbitrary expression — every variable in the expression becomes a node, and the tree structure is flattened into dependency edges. This is useful for inspecting a single rate law or a complex subexpression.

**Nodes:**

Every variable, parameter, and species that appears in any equation or reaction. Each node carries:

- `name: string` — variable name (scoped if from a file-level graph)
- `kind: "state" | "parameter" | "observed" | "species"` — the variable's role
- `units: string | null`
- `system: string` — which model/reaction system owns it

**Edges:**

For each equation `D(x)/dt = f(a, b, c, ...)`, create directed edges from each free variable in the RHS to the LHS variable:

- `a → x` with label `"D(x)/dt"` (meaning: `a` influences the time derivative of `x`)

For reaction systems, edges are derived from the stoichiometry:

- For reaction `NO + O₃ →[k] NO₂`: edges `NO → NO₂`, `O₃ → NO₂`, `NO → NO` (self-loss), `O₃ → O₃` (self-loss), `k → NO₂`, `k → NO`, `k → O₃`.

More precisely, for each reaction, every species and parameter appearing in the rate expression or as a substrate gets an edge to every species whose concentration changes.

Edges carry:

- `source: string` — the influencing variable
- `target: string` — the influenced variable
- `relationship: "additive" | "multiplicative" | "rate" | "stoichiometric"` — how the dependency arises
- `equation_index: number | null` — which equation/reaction produced this edge
- `expression: Expr | null` — the relevant subexpression (optional, for detail views)

**Coupled file-level graph:** When called on a full `EsmFile`, the expression graph resolves coupling rules to create cross-system edges. A `variable_map` from `GEOSFP.T` to `SimpleOzone.T` merges those into a single node (or creates an identity edge, depending on the `merge_coupled` option). An `operator_compose` adds the operator model's RHS dependencies to the target system's variables.

**Example output** for the SimpleOzone reaction system:

```
Nodes: [O₃ (species), NO (species), NO₂ (species), T (param), jNO₂ (param)]
Edges:
  NO  → O₃  (stoichiometric, R1: loss)
  O₃  → O₃  (stoichiometric, R1: loss)
  NO  → NO₂ (stoichiometric, R1: production)
  O₃  → NO₂ (stoichiometric, R1: production)
  T   → O₃  (rate, R1: k(T) in rate expression)
  T   → NO₂ (rate, R1: k(T) in rate expression)
  NO₂ → NO  (stoichiometric, R2: production)
  NO₂ → O₃  (stoichiometric, R2: production)
  jNO₂→ NO  (rate, R2)
  jNO₂→ O₃  (rate, R2)
```

#### 4.8.3 Graph Data Structure

Libraries should return graphs in their language's idiomatic structure. The minimum interface:

```
Graph<N, E>:
  nodes: List<N>
  edges: List<{source: N, target: N, data: E}>
  adjacency(node: N) → List<{neighbor: N, edge: E}>
  predecessors(node: N) → List<N>
  successors(node: N) → List<N>
```

Libraries should also support serializing graphs to common interchange formats (as strings, not rendered images):

- **DOT** (Graphviz) — for piping to `dot` or other layout engines
- **JSON adjacency list** — for web consumption
- **Mermaid** — for embedding in Markdown documentation

**The first line of the DOT and Mermaid exports is normative**, so a consumer
can recognise either format without sniffing. A component graph opens
`digraph ComponentGraph {` and an expression graph `digraph ExpressionGraph {`;
both Mermaid exports open `graph TD`. (`graph` is Mermaid's legacy spelling of
`flowchart`; both render, and this is the spelling the bindings converged on.)
This section specifies nothing else about either format's syntax, so the rest of
their bytes is a binding's own; `tests/conformance/graph/cases.json` pins the two
headers and its README records the per-line majority for every element, against
the day the bindings converge further.

---

## 5. Language-Specific Libraries

> **Superseded for API surface.** [`API_SPEC.md`](API_SPEC.md) is now the
> authority on what each binding exports: it names every public operation once
> in canonical `snake_case`, gives the rule for deriving each binding's
> spelling, assigns every symbol to a tier, and says how CI checks
> changes to it. The prose below
> stays as narrative introduction to each binding's character and integration
> story; where it disagrees with `API_SPEC.md` about a name, a signature, or a
> capability, `API_SPEC.md` wins.

### 5.1 Julia — `EarthSciAST.jl`

**Tier: Full**

Julia is the primary language for EarthSciML and has the richest integration story. This library bridges ESM files and the ModelingToolkit/Catalyst/EarthSciML ecosystem.

#### 5.1.1 Dependencies

- `JSON3.jl` — JSON parsing/serialization
- `JSONSchema.jl` — schema validation
- `Unitful.jl` — unit checking
- `RuntimeGeneratedFunctions.jl` — the `native` compiler's generated code (API_SPEC.md §5.8)
- `ModelingToolkit.jl`, `Catalyst.jl`, `Symbolics.jl` — weak dependencies, loaded only through the MTK/Catalyst package extensions (§5.1.3)

#### 5.1.2 Core API

```julia
using EarthSciAST

# Read and write
file = EarthSciAST.load_path("model.esm")
EarthSciAST.write_path(file, "model_v2.esm")

# One equation (decoded JSON) as LaTeX or Typst math, and back
eq = Dict("lhs" => Dict("op" => "D", "args" => ["O3"], "wrt" => "t"),
          "rhs" => Dict("op" => "*", "args" => ["k", "O3"]))
text = print_math(eq, expression_names(eq), :typst)
parse_math(text, expression_names(eq), :typst)

# A whole decoded document as Markdown or Typst source
print_markdown(JSON3.read(read("model.esm", String), Dict{String, Any}))

# Validation
result = EarthSciAST.validate(file)
result.is_valid          # true
result.structural_errors # []
result.unit_warnings     # [UnitWarning("k_NO_O3 units cm^3/molec/s may be inconsistent...")]

# Substitution over a model's equations
new_model = substitute_in_equations(file.models["SuperFast"],
                                    Dict{String,ASTExpr}("T" => NumExpr(300.0)))

# Derive ODEs from reactions
odes = derive_odes(file.reaction_systems["SimpleOzone"])

# Stoichiometric matrix
S = stoichiometric_matrix(file.reaction_systems["SimpleOzone"])
```

#### 5.1.3 MTK/Catalyst Conversion (Full Tier)

The key capability unique to Julia: bidirectional conversion between ESM and live MTK/Catalyst objects. This is delivered via **Julia package extensions** (the `EarthSciASTMTKExt` and `EarthSciASTCatalystExt` submodules). Users do not need to call any availability-check function — they simply `using` `ModelingToolkit` and/or `Catalyst` and the constructors below become defined.

**Weak dependencies.** `ModelingToolkit`, `Catalyst`, and `Symbolics` are declared in `[weakdeps]` of `EarthSciAST.jl`'s `Project.toml`. Loading `EarthSciAST` alone does **not** force the solver stack to load — precompilation of the main package is fast and side-effect free.

**Public API.** The public API is constructor dispatch on the foreign system types:

```julia
using EarthSciAST, ModelingToolkit, Catalyst

# ESM → FlattenedSystem (single intermediate, always-first step)
flat = flatten(file)

# FlattenedSystem → MTK System (ODE systems only)
sys = ModelingToolkit.System(flat; name=:SuperFast)
# ArgumentError if flat.independent_variables includes spatial dims: the
# binding has no PDE constructor, so the spatial operators must be
# discretized (a `faq` stencil over an index set) first.

# Convenience form that flattens first:
sys = ModelingToolkit.System(file.models["SuperFast"]; name=:SuperFast)

# Catalyst
rxn = Catalyst.ReactionSystem(file.reaction_systems["SimpleOzone"]; name=:Ozone)

# Reverse direction (round-trip for tests and tooling)
model = EarthSciAST.Model(sys)
rxn_m = EarthSciAST.ReactionSystem(rxn)

# Simulate
using OrdinaryDiffEq
prob = ODEProblem(sys, [], tspan)
sol = solve(prob, Tsit5())
```

**Without MTK/Catalyst.** If the user has not loaded `ModelingToolkit` or `Catalyst`, these constructors are simply not defined; there is no stand-in type. Tier detection uses `Base.get_extension(EarthSciAST, :EarthSciASTMTKExt)`.

**Flattened system to MTK conversion details.**

The constructor `ModelingToolkit.System(::FlattenedSystem)` handles ODE systems only. Whether a system is one is read from `flat.independent_variables` (populated by `flatten` from the hybrid-flattening rules in §4.7.6):

- `independent_variables == [:t]` → build a `System` with state variables depending on `t`, equations, continuous/discrete events.
- `independent_variables` contains spatial dims (`:x`, `:y`, `:z`, ...) → `ArgumentError`. The Julia binding has no PDE constructor: a document with a continuous spatial dimension must have its spatial operators discretized (a `faq` stencil over an index set) before it reaches the constructor, and then has no spatial independent variable. For the same reason the Julia binding makes no choice between the two slice-source interpretations of §4.7.6.6.

The constructors always call `flatten` internally when invoked on a `Model` or `EsmFile`, so users do not need to flatten themselves unless they want to inspect the intermediate. There is a single source of truth for dimension and coupling resolution — the `flatten` step — and the extension code only deals with the already-canonical FlattenedSystem.

#### 5.1.4 Expression Mapping

| ESM AST | MTK/Symbolics.jl |
|---|---|
| `{"op": "D", "args": ["O3"], "wrt": "t"}` | `Differential(t)(O3)` |
| `{"op": "+", "args": ["a", "b"]}` | `a + b` |
| `{"op": "exp", "args": ["x"]}` | `exp(x)` |
| `{"op": "Pre", "args": ["x"]}` | `Pre(x)` |
| `{"op": "ifelse", "args": [cond, a, b]}` | `ifelse(cond, a, b)` |
| `"O3"` (string) | `@variables O3(t)` |
| `3.14` (number) | `3.14` (literal) |

#### 5.1.5 Event Mapping

| ESM Event | MTK Callback |
|---|---|
| Continuous event | `SymbolicContinuousCallback` |
| Discrete event (condition) | `SymbolicDiscreteCallback` with boolean condition |
| Discrete event (periodic) | `SymbolicDiscreteCallback` with `PeriodicCallback` |
| Discrete event (preset_times) | `SymbolicDiscreteCallback` with `PresetTimeCallback` |
| `affect_neg` | `SymbolicContinuousCallback(conditions, affect, affect_neg=...)` |
| `discrete_parameters` | `SymbolicDiscreteCallback(...; discrete_parameters=[p])` |
| Functional affect | `(affect!, [vars...], [params...], [discretes...], ctx)` tuple registered by `handler_id` |

#### 5.1.6 End-to-End Simulation Test Coverage

`EarthSciAST.jl` produces simulation-ready `ModelingToolkit.System`
objects, so its test suite MUST verify that the returned systems integrate
correctly end-to-end with `OrdinaryDiffEq`. Construction-only tests (verifying
that a non-mock object is returned) are insufficient: they cannot catch
silent bugs such as non-numeric `Expr` nodes, missing initial conditions, unit
mismatches, or singular Jacobians — all of which surface only inside `solve`.

The test file `test/mtk/simulate_e2e_test.jl` is part of the ModelingToolkit
suite (`test/mtk/runtests.jl`) and MUST
cover at minimum:

1. **Exponential decay** — `D(x, t) = −k·x`, `x(0) = 1`, `k = 0.1`. Build via
   `ModelingToolkit.System(::Model)`, call `ODEProblem` + `solve` with `Tsit5`
   to `t = 10`, assert `x(10) ≈ exp(−1)` to `rtol = 1e-6`. Sample intermediate
   points against the analytical curve.

2. **Reversible first-order reaction** — `A ⇌ B` with `k_fwd = 1.0`,
   `k_rev = 0.5`, `A(0) = 1`, `B(0) = 0`. Integrate to steady state and
   assert `A_eq = k_rev / (k_fwd + k_rev)`, `B_eq = k_fwd / (k_fwd + k_rev)`
   along with mass conservation `A + B = A0 + B0`.

3. **Autocatalytic reaction with mass conservation** —
   `A + B → 2B` with `k = 2.0`, `A(0) = 1`, `B(0) = 0.01`. Built via the
   `ReactionSystem` → `flatten` → `ModelingToolkit.System` path so the
   reaction-to-ODE derivation is exercised. Assert that total mass `A + B`
   is conserved at every stored time step (`atol = 1e-8`) and that the
   trajectory matches the closed-form logistic solution at several
   intermediate points.

4. **Robertson stiff benchmark** —
   `dA/dt = −0.04·A + 1e4·B·C`,
   `dB/dt =  0.04·A − 1e4·B·C − 3e7·B²`,
   `dC/dt =  3e7·B²`, with `A(0) = 1`, `B(0) = C(0) = 0`. Integrate with
   `Rodas5P` (or any L-stable Rosenbrock) to `t = 4e10`. Assert against
   the reference values in Hairer & Wanner, *Solving ODEs II*, Table 1.4
   at `t ∈ {0.4, 4, 40, 400, 4000, 40000}` to `rtol = 5e-4`, plus mass
   conservation `A + B + C = 1` and the steady-state limit
   `A, B → 0, C → 1` at `t = 4e10`. Robertson is the canonical stiff
   validation case; if it integrates correctly, the stiff path is proven.

5. **.esm fixture round-trip vs inline reference** —
   Load each fixture under `tests/simulation/*.esm`, walk its inline
   `tests` blocks, build a `System`, and compare the numerical trajectory
   against each test's declared `assertions` at the documented
   sample times under the tolerance resolved per field over the four
   levels (assertion > test > model > implementation default, esm-spec
   §6.6.4).
   This proves that the Julia library reproduces the cross-language
   analytical or numerical reference carried in the fixture itself — the
   earlier `reference_solutions/*.json` filesystem pairing was migrated
   to inline `tests` blocks by gt-l5b and gt-3lff.

**Dependency discipline.** The solver packages used by these tests
(`OrdinaryDiffEqTsit5`, `OrdinaryDiffEqRosenbrock`) MUST live in
`[extras]` + `[targets].test` only — never in `[deps]`. The runtime package
remains lean and precompiles fast; users who only need `load_path`/`write_path`/`flatten`
do not pay the cost of the full `SciMLBase` stack.

**Initial conditions and parameters.** The `EarthSciASTMTKExt`
constructor wires `ModelVariable.default` values into the Symbolics variables
via `Symbolics.setdefaultval`, so `ODEProblem(sys, [], tspan)` can be called
with an empty `u0` / `p` map — MTK picks up the defaults automatically. This
is what makes the e2e tests callable without manually restating the
initial-condition map that was already declared in the ESM model.

---

### 5.2 TypeScript — `@earthsciml/ast`

**Tier: Core + Analysis**

`@earthsciml/ast` is pure TypeScript with zero framework dependencies: types, parsing, validation, substitution, LaTeX and Typst math and document source text. Usable in any JS/TS environment (Node, Deno, Bun, browser, web workers).

#### 5.2.1 `@earthsciml/ast` — Pure TypeScript Library

**Dependencies:** `ajv` and `ajv-formats` (schema validation). No framework, no DOM.

```
pkg/earthsci-ast-ts/
├── src/
│   ├── index.ts             # the public surface: every export is named here
│   ├── generated.ts         # types generated from esm-schema.json
│   ├── types.ts             # the type barrel over generated.ts, plus helpers
│   ├── embedded-schema.ts   # the schema, bundled at build time
│   ├── parse.ts             # loadPath / loadString / loadDocument, validateSchema
│   ├── serialize.ts         # toJson / writePath
│   ├── validate/            # validate / validateText and the structural checks
│   ├── expression.ts        # traversal, freeVariables, simplify
│   ├── substitute.ts        # substitute and the model / reaction-system forms
│   ├── flatten.ts           # flatten (§4.7.5)
│   ├── reactions.ts         # deriveOdes, stoichiometricMatrix
│   ├── classification.ts    # odeStates, systemKind, ... (esm-spec §6.3.1)
│   ├── units.ts             # unit parsing and dimensional checks
│   ├── edit.ts              # the §4 editing operations
│   ├── graph.ts             # component and expression graphs (§4.8)
│   ├── codegen.ts           # the scalar expression evaluator (§5.2.2)
│   └── analysis/            # complexity, common subexpressions, differentiation
├── scripts/                 # schema → generated.ts / embedded-schema.ts / validator
└── package.json
```

**Core API:**

```typescript
import {
  loadString, toJson, validate,
  substituteInModel, freeVariables,
  deriveOdes, stoichiometricMatrix,
  printMath, parseMath, expressionNames, printMarkdown,
  type EsmFile, type Expr, type Model
} from '@earthsciml/ast';

// Parse from JSON text (loadPath for a file, loadDocument for a decoded object)
const file: EsmFile = loadString(jsonString);

// Serialize back
const json: string = toJson(file);

// One equation as LaTeX or Typst math, and back (no DOM, no framework)
const eq = { lhs: { op: 'D', args: ['O3'], wrt: 't' }, rhs: { op: '*', args: ['k', 'O3'] } };
const latex: string = printMath(eq, expressionNames(eq), 'markdown');
const back = parseMath(latex, expressionNames(eq), 'markdown');

// The whole document as Markdown source
const md: string = printMarkdown(file);

// Validate
const result = validate(file);
console.log(result.is_valid);           // true
console.log(result.structural_errors);  // []

// Substitute
const modified = substituteInModel(file.models!['SuperFast'], { T: 300.0 });

// Free variables in an expression
const vars: Set<string> = freeVariables(expr);

// Derive ODEs from reactions
const odeModel: Model = deriveOdes(file.reaction_systems!['SimpleOzone']);

// Stoichiometric matrix, with its row (species) and column (reaction) labels
const { matrix, species, reactions } = stoichiometricMatrix(file.reaction_systems!['SimpleOzone']);
```

**Type definitions:**

```typescript
// Expression AST
type Expr = number | string | ExprNode;

interface ExprNode {
  op: string;
  args: Expr[];
  wrt?: string;  // for D
  dim?: string;  // axis-naming field of an open-tier op
}

// Discriminated union for coupling
type CouplingEntry =
  | { type: 'operator_compose'; systems: [string, string]; translate?: Record<string, TranslateTarget>; description?: string }
  | { type: 'couple'; systems: [string, string]; connector: Connector; description?: string }
  | { type: 'variable_map'; from: string; to: string; transform: string; factor?: number; description?: string }
  | { type: 'operator_apply'; operator: string; description?: string }
  | { type: 'callback'; callback_id: string; config?: Record<string, unknown>; description?: string }
  | { type: 'event'; event_type: 'continuous' | 'discrete'; /* ... */ };

// Discrete event trigger - discriminated union
type DiscreteEventTrigger =
  | { type: 'condition'; expression: Expr }
  | { type: 'periodic'; interval: number; initial_offset?: number }
  | { type: 'preset_times'; times: number[] };
```

Types should be auto-generated from the JSON Schema where possible (using `json-schema-to-typescript`), then augmented with utility functions.

#### 5.2.2 Expression Evaluation

`@earthsciml/ast` does not simulate (API_SPEC.md §3) and does not generate code for another language. What it has instead is a tree-walking scalar evaluator in `codegen.ts`, which evaluates one expression against numeric bindings for its free variables. The library uses it itself, for `simplify`'s constant folding, for resolving observed variables and for unit-conversion folding.

```typescript
import { compileExpression, evaluateExpression, UnloweredOperatorError } from '@earthsciml/ast';

// Build a closure once, then call it against many bindings.
const rate = compileExpression({ op: '*', args: ['k', { op: 'exp', args: [{ op: '/', args: [-1370, 'T'] }] }] });
rate(new Map([['k', 1.8e-12], ['T', 298.15]]));   // 1.818e-14

// Or evaluate in one step.
evaluateExpression({ op: '+', args: ['a', 2] }, new Map([['a', 1]]));   // 3

// A defined operator (outside the evaluable core) is refused before anything runs.
try {
  evaluateExpression({ op: 'grad', args: ['u'], dim: 'x' }, new Map([['u', 1]]));
} catch (e) {
  e instanceof UnloweredOperatorError;   // true; e.code === 'unlowered_operator'
}
```

Both entry points walk the whole expression before evaluating any of it (esm-spec §9.6.6). A call of a defined operator — anything outside the esm-spec §4.2 core operators (`grad`, `div`, `laplacian`, `partial`, `integral`, a user-defined operator) — or a right-hand-side `D` left unresolved raises `UnloweredOperatorError`. A core operator with no scalar rule (the array and query operators, `Pre`, an unlowered `enum`) raises `UnevaluableOperatorError`. That holds even inside an untaken `ifelse` branch. An unbound variable or a malformed node raises `EvaluatorError`.

---

### 5.3 Python — `earthsci_ast`

**Tier: Core + Analysis + Simulation**

Python provides simulation capability via SymPy for symbolic manipulation and SciPy for numerical integration.

#### 5.3.1 Dependencies

- `jsonschema` — schema validation
- `sympy` — symbolic math, expression representation
- `pint` — unit validation
- `numpy` — numerical arrays, and the `native` compiler's vectorized right-hand side
- `scipy` — numerical ODE integration (`solve_ivp`); optional, in the `simulate` extra, needed by `solve` / `init` but not by `esm_problem` (§2.5.9)

#### 5.3.2 Package Structure

```
pkg/earthsci-ast-py/src/earthsci_ast/
├── __init__.py          # the public surface: `__all__`
├── esm_types.py         # dataclasses for the ESM types
├── parse.py             # load_path / load_string / load_document
├── serialize.py         # to_json / write_path
├── validation.py        # validate / validate_text / validate_path
├── expression.py        # simplify, to_sympy / from_sympy
├── substitute.py        # substitute and the model / reaction-system forms
├── jupyter.py           # Jupyter rich display (_repr_latex_ via print_math)
├── flatten.py           # flatten (§4.7.5) and its error taxonomy
├── reactions.py         # derive_odes, stoichiometric_matrix
├── classification.py    # ode_states, system_kind, ... (esm-spec §6.3.1)
├── units.py             # Pint-based unit checking
├── edit.py              # the §4 editing operations
├── graph.py             # component and expression graphs (§4.8)
├── problem.py           # esm_problem, solve, remake, init, EnsembleProblem (§2.5)
├── simulation_array.py  # the NumPy array interpreter behind `native` / `interpreter`
├── simulation_scalar.py # the `sympy` scalar right-hand side
└── data_sources/        # data-source loaders (the `data` extra)
```

#### 5.3.3 Core API

```python
import earthsci_ast as esm

# Read and write
file = esm.load_path("model.esm")
esm.write_path(file, "model_v2.esm")

# One equation as Typst or LaTeX math, and back
eq = {"lhs": {"op": "D", "args": ["O3"], "wrt": "t"}, "rhs": {"op": "*", "args": ["k", "O3"]}}
text = esm.print_math(eq, esm.expression_names(eq), "typst")
esm.parse_math(text, esm.expression_names(eq), "typst")

# In Jupyter notebooks — rich display
file.models["SuperFast"]  # renders LaTeX equations inline

# Validate
result = esm.validate(file)
assert result.is_valid
print(result.unit_warnings)

# Substitute
modified = esm.substitute_in_model(file.models["SuperFast"], {"T": 300.0})

# Derive ODEs
ode_model = esm.derive_odes(file.reaction_systems["SimpleOzone"])
```

#### 5.3.4 SymPy Integration

The Python library converts ESM expressions to SymPy `Expr` objects and back:

| ESM AST | SymPy |
|---|---|
| `{"op": "D", "args": ["O3"], "wrt": "t"}` | `Derivative(O3(t), t)` |
| `{"op": "+", "args": ["a", "b"]}` | `a + b` |
| `{"op": "exp", "args": [{"op": "/", "args": [-1370, "T"]}]}` | `exp(-1370/T)` |
| `{"op": "Pre", "args": ["x"]}` | `Function('Pre')(x)` (custom) |
| `{"op": "*", "args": [1.8e-12, "O3", "NO"]}` | `1.8e-12 * O3 * NO` |
| `{"op": "ifelse", "args": [c, a, b]}` | `Piecewise((a, c), (b, True))` |
| `"O3"` (string) | `Symbol('O3')` or `Function('O3')(t)` |

```python
# Convert ESM expression to SymPy
sympy_expr = esm.to_sympy(esm_expression)

# Convert SymPy expression back to ESM
esm_expr = esm.from_sympy(sympy_expr)

# Use SymPy's simplify
simplified = esm.simplify(esm_expression)  # constant folding plus identity rules (x + 0, x * 1, x ^ 1); does not call SymPy

# Symbolic Jacobian
J = esm.jacobian(file.models["SuperFast"])  # returns SymPy Matrix
```

#### 5.3.5 Simulation

Python follows §2.5: `esm_problem` builds a document into an `EsmProblem` once, and `solve` integrates it. Construction needs no SciPy; `solve`, `init` and stepping do, and SciPy ships in the `simulate` extra (§2.5.9).

```python
import earthsci_ast as esm

file = esm.load_path("coupled.esm")      # docs/api/examples/fixtures/coupled.esm

# Build once: load, flatten, compile the right-hand side. Nothing is integrated.
prob = esm.esm_problem(
    file,
    (0.0, 3600.0),               # tspan, seconds
    p={"Box.k": 0.1},            # dot-namespaced or bare names
    u0={"Box.T_air": 285.0},
)

# Run it. The option names are SciML's: alg, abstol, reltol, saveat.
sol = esm.solve(prob, reltol=1e-8, abstol=1e-10, saveat=[0.0, 600.0, 3600.0])
assert sol.retcode == esm.ReturnCode.Success
sol.t                 # [0., 600., 3600.]
sol["Box.T_air"]      # [285., 595., 2095.], read by flattened name
sol["Heater.T"]       # [300., 600., 2100.]
prob.compiler         # "native", the default

# A FlattenedSystem is accepted as input too.
flat_prob = esm.esm_problem(esm.flatten(file), (0.0, 3600.0))

# Re-parameterize without rebuilding.
faster = esm.solve(esm.remake(prob, p={"Box.k": 0.2}), saveat=[3600.0])
faster["Box.T_air"][-1]   # 2097.5
```

**Inputs.** `esm_problem` takes a path, a decoded `dict`, an `EsmFile` or a `FlattenedSystem`. `p` and `u0` accept dot-namespaced names (`"Box.k"`) or bare names (`"k"`). A key that names no single parameter or state is an error, not a silently ignored binding (esm-spec §6.6.2). A state with no `u0` entry falls back to its `ic` equation, then its declared default. The other keywords (`providers`, `metaparameters`, `callback`, `compiler`, ...) are as in §2.5.2.

**Solving.** `alg` is a SciPy `solve_ivp` method name, and `None`, the default, means `"LSODA"`. `backend` names another integrator, as a function or an installed package, for a Problem built with `compiler="jax"`; `alg` is then that integrator's (API_SPEC.md §3). `abstol` and `reltol` resolve per esm-spec §2.2.2: an explicit argument wins, then the document's `solver` block, then the defaults `abstol = 1e-6`, `reltol = 1e-4`. `saveat` is a list of output times or a scalar step. A run that fails comes back with a non-`Success` `retcode` and a `message`, not an exception. `remake`, `init` / `step` / `solve_all` and `EnsembleProblem` follow §2.5.5, §2.5.6 and §2.5.8. `Solution.plot()` draws the trajectories when the `plot` extra is installed.

**Compilers.** `compiler` selects the right-hand side over the closed vocabulary of API_SPEC.md §5.8. `"native"` (the default) is whole-box vectorized NumPy for every document. `"interpreter"` is the reference evaluator that checks the others. `"sympy"` is a lambdified SymPy scalar right-hand side, and it refuses array documents. `"jax"` compiles the right-hand side through JAX, while `solve` still integrates on the host with SciPy unless a `backend` is named; a rule it cannot lower raises `compiler_refused_rule` at construction. It needs Python 3.12 or newer, the `jax` extra, and JAX's 64-bit mode (`JAX_ENABLE_X64=1`, or `jax.config.update("jax_enable_x64", True)` before the Problem is built), and raises `CompilerUnavailableError` without them. `"xla"` and `"mtk"` raise `CompilerUnavailableError` in this binding.

**What is refused.** Every refusal happens at construction, not mid-run:

- A spatial independent variable surviving flatten means a spatial operator was never discretized. It raises `UnsupportedDimensionalityError` (`unlowered_operator`); apply the discretization definition that lowers it to a `faq` stencil. Discretized PDEs run natively.
- Continuous and discrete events, implicit equations and Wiener-noise parameters raise `unsupported_construct` (esm-spec §9.6.6). Only Julia's `mtk` compiler runs events and implicit equations.
- `flatten` raises the §4.7.6.10 error taxonomy: `ConflictingDerivativeError`, `DimensionPromotionError`, `UnmappedDomainError`, `UnsupportedMappingError` (Python implements the Core dimension-promotion tier, so `slice`, `project` and `regrid` raise it), `DomainUnitMismatchError`, `DomainExtentMismatchError`, `SliceOutOfDomainError` and `CyclicPromotionError`.

#### 5.3.6 Jupyter Integration

```python
# In Jupyter, a model or reaction system shows its equations as LaTeX math
# (print_math with format "markdown")
file.models["SuperFast"]
```

---

### 5.4 Rust — `earthsci-ast`

**Tier: Core + Analysis + Simulation**

> The tier label read "Core + Analysis" until phase 6. That contradicted the
> binding itself — Rust ships the simulation surface (`esm_problem` / `solve`)
> and the `faq` runtime that executes discretized PDEs, described two
> paragraphs below. `API_SPEC.md` §11 recorded the contradiction; this is the
> correction.

Rust provides a high-performance, memory-safe implementation suitable for CLI tools, WASM compilation (for web), and embedding in other systems.

**Flattening scope (Core tier only).** The Rust implementation of `flatten()` targets the Core dimension-promotion tier: it supports `broadcast` and `identity` mappings per §4.7.6, and raises `FlattenError::UnsupportedMapping` with the specific type name (`slice`, `project`, `regrid`, or the spatial operator that was encountered — `grad`, `div`, `laplacian`, `D(_, x)`, etc.) for anything beyond that. This scope limit is a flatten-tier decision, not a simulation limit: the Rust array simulator does run discretized PDEs (`faq` systems — see §5.9 cross-language PDE-simulation conformance). The `slice`/`project`/`regrid` dimension-mapping rewrites are simply not yet implemented in Rust `flatten()`. The full cross-language §4.7.6.10 error taxonomy (`ConflictingDerivative`, `DimensionPromotion`, `UnmappedDomain`, `UnsupportedMapping`, `DomainUnitMismatch`, `DomainExtent`, `SliceOutOfDomain`, `CyclicPromotion`) is defined on the Rust `FlattenError` enum for API parity even where a given variant is never raised by Core tier.

#### 5.4.1 Dependencies

- `serde` + `serde_json` — serialization
- `jsonschema` — schema validation
- `wasm-bindgen` — optional, for WASM target
- `diffsol` (0.11) — the ODE solver used by `solve()`, behind the `solve` feature (on by default; §2.5.9). It builds for native and `wasm32` targets alike, and pulls in `faer` for the linear-algebra backend used at the call site

#### 5.4.2 Crate Structure

```
pkg/earthsci-ast-rs/
├── src/
│   ├── lib.rs              # the public surface: root `pub use` / `pub mod`
│   ├── types/              # serde structs for the ESM types (Expr, CouplingEntry, ...)
│   ├── parse.rs            # load_path / load_string / load_document
│   ├── serialize.rs        # to_json / write_path
│   ├── validate.rs         # validate / validate_text
│   ├── expression.rs       # free_variables, simplify
│   ├── substitute.rs       # substitution, including the `*_with_context` family
│   ├── flatten.rs          # flatten (§4.7.5) and FlattenError
│   ├── reactions.rs        # derive_odes, stoichiometric_matrix
│   ├── classification.rs   # ode_states, system_kind, ... (esm-spec §6.3.1)
│   ├── units.rs            # unit parsing and checking
│   ├── edit.rs             # the §4 editing operations
│   ├── graph.rs            # component and expression graphs (§4.8)
│   ├── problem.rs          # esm_problem, solve, remake (§2.5)
│   ├── simulate/           # Solution, SolveOptions, the diffsol driver
│   ├── simulate_array/     # the array runtime and its tape
│   └── wasm.rs             # wasm-bindgen exports (`wasm` feature)
├── cli/                    # the `esm` CLI, crate `earthsci-ast-cli` (§5.4.5)
├── tests/
├── benches/
└── Cargo.toml              # the library, and the workspace holding cli/
```

#### 5.4.3 Key Design Decisions

**Expression type as an enum:**

```rust
// Deserialize is hand-written: a JSON integer token becomes `Integer`, a token
// with `.`, `e` or `E` becomes `Number`, a string `Variable`, an object `Operator`.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Integer(i64),
    Number(f64),
    Variable(String),
    Operator(std::sync::Arc<ExpressionNode>),   // hash-consed; build with Expr::operator(node)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExpressionNode {
    pub op: String,
    pub args: Vec<Expr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dim: Option<String>,
    // ... one optional field per operator-specific key in esm-schema.json:
    // `ranges` / `reduce` / `semiring` / `join` / `filter` for `faq`,
    // `lower` / `upper` for `integral`, `value` for `const`, and so on.
}
```

**Coupling as a tagged enum:**

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CouplingEntry {
    OperatorCompose { systems: Vec<String>, translate: Option<serde_json::Value>, lifting: Option<String>, require_match: Option<bool>, description: Option<String> },
    Couple { systems: Vec<String>, connector: serde_json::Value, lifting: Option<String>, description: Option<String> },
    VariableMap { from: String, to: String, transform: VariableMapTransform, factor: Option<f64>, lifting: Option<String>, description: Option<String> },
    OperatorApply { operator: String, description: Option<String> },
    Callback { callback_id: String, config: Option<serde_json::Value>, description: Option<String> },
    Event { event_type: String, name: Option<String>, conditions: Option<Vec<Expr>>, trigger: Option<DiscreteEventTrigger>, affects: Option<Vec<AffectEquation>>, /* ... */ description: Option<String> },
    CouplingImport { #[serde(rename = "ref")] reference: String, bind: Option<HashMap<String, String>>, description: Option<String> },
}

// A named transform string, or an Expression transform (esm-spec §10.4).
pub enum VariableMapTransform {
    Named(String),
    Expression(ExpressionNode),
}
```

#### 5.4.4 WASM Target

With the `wasm` feature the crate compiles to `wasm32` and exposes `wasm-bindgen` functions from `src/wasm.rs`, which take and return JSON text or decoded JavaScript values: `load_string`, `to_json`, `validate`, the three renderers, `substitute`, the stoichiometric matrix, the component graph and, with the `solve` feature, `solve` and the `Problem` / `Solution` handles (API_SPEC.md §5.8). This is the route to running a model in a browser.

The WASM build is separate from `@earthsciml/ast`. The TypeScript package is pure TypeScript: it neither loads nor delegates to the WASM module, and it does not simulate.

#### 5.4.5 CLI Tool

The Rust binding should also produce a CLI binary. It is `esm`, from the companion crate `earthsci-ast-cli` (`pkg/earthsci-ast-rs/cli`):

```bash
# Validate an ESM file
esm validate model.esm

# Pretty-print
esm display model.esm
esm display model.esm --format=markdown

# Extract a single model
esm extract model.esm --component=SuperFast > superfast.esm

# Diff two ESM files (semantic diff)
esm diff model_v1.esm model_v2.esm

# Generate stoichiometric matrix
esm stoich model.esm --system=SimpleOzone

# System graph (component-level)
esm graph model.esm                          # DOT format to stdout
esm graph model.esm --format=mermaid         # Mermaid format
esm graph model.esm --format=json            # JSON adjacency list
esm graph model.esm | dot -Tsvg > graph.svg  # pipe to Graphviz

# Expression graph (variable-level)
esm graph model.esm --level=expression                           # all systems merged
esm graph model.esm --level=expression --system=SimpleOzone      # single system
esm graph model.esm --level=expression --format=mermaid

# Convert between formats
esm convert model.esm --to=compact-json
```

#### 5.4.6 Simulation (`esm_problem` / `solve`)

The Rust crate exposes a native, correctness-first simulator: a `diffsol`-backed ODE integrator driving ONE evaluator, the array runtime, which builds every document — 0-D or a discretized PDE — and evaluates it on its tape under `native` / `xla` and on its per-cell oracle under `interpreter` (API_SPEC §5.8). v1 is intentionally limited in these ways:

- **Time-integration domain.** The simulator consumes a `FlattenedSystem` whose `independent_variables` is exactly `["t"]` — which *includes* discretized PDEs, whose spatial axis is folded into `faq` dimensions and integrated natively by the array-op runtime (see §5.9). A system that still carries a spatial independent variable holds an *undiscretized* spatial operator and returns `CompileError::UnsupportedDimensionalityError`; discretize it first (apply the `operators` stencil rewrite).
- **No event handling.** Models with non-empty `continuous_events` or `discrete_events`, on the model itself or on any inline subsystem, return `CompileError::UnsupportedConstruct`, the esm-spec §9.6.6 `unsupported_construct` diagnostic, from the array runtime (single-model and coupled routes alike).
- **No algebraic solve.** An implicit equation — an LHS that is an expression rather than an unknown, `D(unknown)` or `ic(unknown)` — returns `CompileError::UnsupportedConstruct`. Trivial algebraic equations (`var ~ expr`) are still eliminated.
- **No SDEs.** A parameter whose `update.kind` is `wiener` returns `CompileError::UnsupportedConstruct` naming the parameter, rather than integrating the noise as a constant; no binding's evaluator integrates an SDE.
- **Future work, not yet in any binding's array evaluator.** Running continuous and discrete events and solving implicit equations on the array path is unimplemented in Julia (tree-walk), Python (NumPy interpreter) and Rust alike; each refuses all three with `unsupported_construct` instead (conformance category `tests/conformance/unsupported_construct/`). Julia's ModelingToolkit export is the one runner that executes them today.
- **No coupling beyond Core flatten.** Anything `flatten()` itself rejects (`slice` / `project` / `regrid`, *undiscretized* spatial operators, mismatched dimension mappings) is rejected upstream and never reaches the simulator.
- **Solver optional.** The ODE solver is behind the `solve` feature (on by default): a build without it still constructs a Problem but cannot `solve` it (§2.5.9). The solver also builds for `wasm32`, where `src/wasm.rs` exposes `Problem` / `Solution` handles.
- **Build once, re-parameterize for sweeps.** An `EsmProblem` is built once by `esm_problem(file, tspan, ProblemOptions)` and re-bound to new `p` / `u0` without recompiling by `remake` (§2.5.5); `solve(&prob, &SolveOptions)` runs it.
- **Solver options.** `SolveOptions` selects between `Alg::Bdf` (default — implicit BDF, the canonical stiff solver), `Alg::Sdirk` (TR-BDF2 SDIRK), and `Alg::Erk` (explicit Tsitouras 5(4) for non-stiff problems), plus tolerances (`abstol` / `reltol`), `maxiters`, and an optional `saveat` output grid.
- **Finite-difference Jacobian.** The Jacobian-vector product handed to diffsol is forward-difference over the right-hand side the chosen compiler built; v1 deliberately does not generate symbolic Jacobians, since the bead is correctness-focused.

```rust
use earthsci_ast::{Alg, ProblemOptions, Remake, SolveOptions, esm_problem, remake, solve};
use std::collections::HashMap;

let mut p = HashMap::new();
p.insert("Decay.k".to_string(), 0.1);
let mut u0 = HashMap::new();
u0.insert("Decay.N".to_string(), 1.0);
let prob = esm_problem(&file, (0.0, 100.0), ProblemOptions { p, u0, ..Default::default() })?;
let opts = SolveOptions {
    alg: Alg::Bdf,
    abstol: Some(1e-10),
    reltol: Some(1e-8),
    maxiters: Some(10_000),
    saveat: Some(vec![0.0, 1.0, 10.0, 100.0]),
    ..Default::default()
};
let solution = solve(&prob, &opts)?;

// A sweep re-binds the parameter; the compiled right-hand side is shared.
let mut k = HashMap::new();
k.insert("Decay.k".to_string(), 0.2);
let faster = solve(&remake(&prob, &Remake { p: k, ..Default::default() })?, &opts)?;
```

The v1 acceptance harness includes the Robertson stiff problem (verified against Hairer & Wanner Table 1.4 reference values), an exponential-decay analytical comparison, mass-conservation invariants for autocatalysis, and round-trips from the canonical `tests/simulation/*.esm` fixtures. Event handling, hybrid PDE coupling, symbolic Jacobians, and sensitivity analysis are not implemented.

---

### 5.5 Go — `earthsci-ast-go`

**Tier: Core + Analysis**

Go is useful for server-side tooling, CI/CD validation, and API backends.

Go exports the largest surface of the five bindings, most of it diagnostic-code constants.

#### 5.5.1 Scope

Core, in full:

- Parse/serialize ESM files using standard `encoding/json`.
- Schema validation via `gojsonschema`; structural validation; reference checks.
- Expressions and equations as LaTeX or Typst math (`PrintMath` / `ParseMath`)
  and whole documents as Markdown or Typst source.
- Substitution, including the scoped `*WithContext` family.
- `Flatten`, the §4 editing operation set, `Migrate` / `CanMigrate`, and the reference
  graph.
- Graph representations and all three §4.8.3 renderings (`ToDOT`, `ToMermaid`,
  `ToJSONGraph`).

Analysis: unit validation with structured `UnitWarning` findings,
`StoichiometricMatrix`, and `DeriveODEs`.

**No simulation capability**, by design — the Go library is a validation and
transformation layer for backend services. Go also no longer ships a
command-line tool: phase 6 retired its `main.go` under H-5, which makes the
Rust `esm` binary the only CLI. Go still ships as a library.

**Species order.** Go's `ReactionSystem.Species` is a `map[string]Species`, a
genuinely unordered Go map, so `DeriveODEs` and `StoichiometricMatrix` recover
declaration order from the key order recorded at load, the order the other four
bindings use. A `*ReactionSystem` built directly in code has no recorded order
and falls back to sorted names. See `API_SPEC.md` §5.10;
`tests/conformance/reactions/species_order.json` pins it.

---

## 6. Display Format Specification

An expression or an equation displays as math in the document source formats
(esm-spec §1.2): `print_math(e, names, format)` writes it as LaTeX (format
`markdown`) or Typst math (format `typst`), and `parse_math(text, names,
format)` reads it back (API_SPEC §5.1). Where a language shows a value as a
string, an expression or an equation shows as
`print_math(e, expression_names(e), typst)`, and a message that quotes an
expression does the same. A whole document displays as its source text through
`print_markdown` / `print_typst`. The notation is the Lean model's
(`Esm.Document.Math.*`), pinned byte for byte by
`tests/conformance/document_format/` (CONFORMANCE_SPEC §5.58, §5.59).

The plain-text, Unicode and old LaTeX renderers and the text summary of a
model or file that earlier versions specified here are removed.

## 7. Testing Requirements

### 7.1 Conformance Test Suite

A language-independent test suite ensures all libraries produce consistent results. The test suite is a collection of `.esm` files paired with expected outputs:

```
tests/
├── valid/
│   ├── minimal_chemistry.esm          # minimal valid file
│   ├── full_coupled.esm               # exercises all sections
│   ├── events_all_types.esm           # all event variants
│   ├── reaction_system_only.esm       # no models section
│   └── model_only.esm                 # no reaction_systems section
├── invalid/
│   ├── missing_esm_version.esm        # schema error
│   ├── unknown_variable_ref.esm       # structural error
│   ├── equation_count_mismatch.esm    # more states than equations
│   ├── invalid_trigger_type.esm       # bad discrete event trigger
│   └── circular_coupling.esm          # coupling references nonexistent system
├── conformance/document_format/    # documents and math → exact Markdown / Typst text
├── substitution/
│   ├── simple_var_replace.json        # input expr + bindings → expected output
│   ├── nested_substitution.json
│   └── scoped_reference.json
├── conformance/graph/
│   ├── cases.json                     # GENERATED: component + expression graphs for
│   │                                  # 9 documents and 7 sub-document targets
│   └── README.md                      # what is pinned; why DOT/Mermaid bytes are not
│       ├── system_graph.dot
│       └── expression_graph.dot
└── simulation/
    ├── box_model_ozone.esm            # simple ODE, expected trajectory
    ├── bouncing_ball.esm              # continuous events
    └── expected/
        ├── box_model_ozone.csv        # t, O3, NO, NO2 columns
        └── bouncing_ball.csv
```

### 7.2 Test Fixture Authoring

The conformance test suite must be authored as a standalone, language-independent artifact stored in the `EarthSciAST` repository alongside the schema and specs. Test fixtures are **not** generated from any single library implementation — they are the canonical source of truth.

**Minimum fixture set for Phase 1 (required before cross-language conformance testing):**

1. **`valid/minimal_chemistry.esm`** — The `MinimalChemAdvection` example from the format spec (Section 13). This is the baseline test: every library must parse, validate, pretty-print, and round-trip this file identically.
2. **`valid/events_all_types.esm`** — A file exercising continuous events (with `affect_neg`, `root_find`), discrete events (condition, periodic, preset_times), discrete parameters, and a functional affect.
3. **`invalid/missing_esm_version.esm`** and **`invalid/unknown_variable_ref.esm`** — Minimal files that fail schema and structural validation respectively, with expected error codes documented in a companion `expected_errors.json`.
4. **`conformance/document_format/`** — The Lean-generated golden set: each document, its exact Markdown and Typst text, and each equation's LaTeX and Typst math (CONFORMANCE_SPEC §5.58).
5. **`substitution/simple_var_replace.json`** — Array of `{input: Expression, bindings: object, expected: Expression}` triples.

Each expected output must be reviewed and agreed upon before being committed, since it defines the conformance standard.

### 7.3 Round-Trip Tests

For every valid `.esm` file: `load(save(load(file))) == load(file)`. JSON key ordering and whitespace may differ, but the parsed data model must be identical.

### 7.4 Cross-Language Tests

Periodically, the CI runs the same test suite across Julia, TypeScript, Python, and Rust and compares outputs. Failures indicate divergence in rendering or validation logic.

### 7.5 End-to-End Simulation Tests

Libraries that produce simulation-ready system objects (see Section 2.4) must include integration tests that invoke a real solver on the produced system and assert numerical correctness of the integrated trajectory. Construction-only tests are insufficient — the solver is the only reliable check that system objects are actually simulation-ready. The solver is a test dependency, not a runtime dependency. See Section 2.4.2 for the full requirement, including PDE test discretization minimums.

---

## 8. Versioning and Compatibility

### 8.1 Schema Version

The `"esm"` field in each file specifies the schema version. Libraries must:

- Reject files with a major version they don't support.
- Accept files with a minor version ≤ their supported minor version (backward compatible).
- Warn on files with a higher minor version (forward compatible — unknown fields ignored). Since the JSON Schema uses `additionalProperties: false` for strict validation at a specific version, libraries must **skip JSON Schema validation** for files whose minor version exceeds the library's supported version and rely on structural validation only.

### 8.2 Library Versions

Libraries follow semver independently of the schema version. Each library's documentation specifies which schema versions it supports.

### 8.3 Migration

When the schema version changes, each library should provide a migration function:

```
migrate(file: EsmFile, target_version: string) → EsmFile
```

---

## 9. Implementation Priority

### Phase 1: Foundation (All Languages)

1. Type definitions / data model.
2. JSON parse / serialize with schema validation.
3. Expressions as LaTeX and Typst math (`print_math` / `parse_math`).
4. Expression substitution.
5. Structural validation (equation counting, reference integrity).
6. Round-trip tests passing.

### Phase 2: Analysis

7. Unit parsing and dimensional checking.
8. `derive_odes` from reaction systems.
9. `stoichiometric_matrix` computation.
10. System graph (component-level) and expression graph (variable-level).
11. Graph export (DOT, Mermaid, JSON).
12. Model editing operations.
13. Conformance test suite passing across all languages.

### Phase 3: Simulation

14. Julia: MTK/Catalyst bidirectional conversion.
15. Julia: coupled system assembly.
16. Python: SymPy expression conversion.
17. Python: SciPy-backed box model simulation.
18. Python: event handling in simulation.

### Phase 4: Ecosystem

19. Rust: WASM compilation for web use.
20. Rust: CLI tool.
21. `@earthsciml/ast`: Julia and Python code generation.
22. Julia: full EarthSciML integration (data loaders, operators, spatial simulation).

---

## 10. Outstanding Issues

The following items are acknowledged gaps in this specification. They do not block Phase 1 or Phase 2 implementation and will be addressed in subsequent revisions.

| Issue | Affected area | Notes |
|---|---|---|
| `derive_odes` handling of constraint equations not specified | Section 4.6 | The derived ODE tree, source (null substrates) and sink (null products) reactions included, is fixed by §4.6.2. How a reaction system's `constraint_equations` join the derived model is still open. |
| Stoichiometric matrix convention not stated | Section 4.6 | Must specify: species × reactions (rows × columns), net stoichiometry (products − substrates). |
| Expression graph edge rules for reactions are ambiguous | Section 4.8.2 | The rule for which nodes get edges (self-loops, rate parameter edges) needs a precise algorithm, not just an example. |
| Unit string parsing grammar undefined | Section 3.3 | Unit strings are free-form. A formal grammar or recognized-token list (including `molec`, `ppb`, `ppm`) would improve cross-language consistency. |
| Python simulation with spatial operators | Section 5.3.5 | Coupling resolution with `operator_compose` involving spatial derivatives (grad, laplacian) is not meaningful for 0D simulation. The spec should clarify that Python simulation skips spatial terms or raises an error. |
| Code generation definitions underspecified | Section 5.2.2 | Exact rules for emitting parameter defaults, unit strings (Julia `u"..."`, Python `pint`), and boilerplate structure need more detail. |
| Concurrency / thread safety | All libraries | Not addressed. Relevant for Julia (multi-threaded solvers) and Rust (Send/Sync bounds). |

---

## 11. Summary Table

| Capability | Julia | TS `@earthsciml/ast` | Python | Rust | Go |
|---|---|---|---|---|---|
| Parse / serialize | ✓ | ✓ | ✓ | ✓ | ✓ |
| Schema validation | ✓ | ✓ | ✓ | ✓ | ✓ |
| Math display (`print_math` / `parse_math`, LaTeX and Typst) | ✓ | ✓ | ✓ | ✓ | ✓ |
| Markdown / Typst source documents | ✓ | ✓ | ✓ | ✓ | ✓ |
| Substitution | ✓ | ✓ | ✓ | ✓ | ✓ |
| Structural validation | ✓ | ✓ | ✓ | ✓ | ✓ |
| Unit validation | ✓ | ✓ | ✓ | ✓ | ✓ |
| Derive ODEs from reactions | ✓ | ✓ | ✓ | ✓ | ✓ |
| Stoichiometric matrix | ✓ | ✓ | ✓ | ✓ | ✓ |
| System graph (component) | ✓ | ✓ | ✓ | ✓ | ✓ |
| Expression graph (variable) | ✓ | ✓ | ✓ | ✓ | ✓ |
| Graph export (DOT/Mermaid) | ✓ | ✓ | ✓ | ✓ | ✓ |
| Model editing (programmatic) | ✓ | ✓ | ✓ | ✓ | ✓ |
| MTK ↔ ESM conversion | ✓ | — | — | — | — |
| Catalyst ↔ ESM conversion | ✓ | — | — | — | — |
| Coupled system assembly | ✓ | — | — | — | — |
| 0D simulation (box model) | ✓ | — | ✓ | 0D stiff ODEs (diffsol backend; events and coupling deferred) | — |
| Spatial (discretized-PDE) simulation | ✓ | — | ✓ | ✓ (`faq` runtime; §5.9) | — |
| Event simulation | ✓ | — | partial | — | — |
| WASM target | — | — | — | ✓ | — |
| CLI tool | — | — | — | ✓ | — |
| Julia code generation | — | ✓ | — | — | — |
| Python code generation | — | ✓ | — | — | — |
| Jupyter integration | — | — | ✓ | — | — |

**Note.** Libraries marked with a ✓ for any simulation capability row (0D simulation, Spatial simulation, Event simulation) are considered **simulation-capable** and must include end-to-end simulation tests per Section 2.4.2 — the test suite must invoke a real solver on the library's produced system object and assert numerical correctness, not merely that the object was constructed. Solvers used for these tests are test-only dependencies; libraries MUST NOT embed a solver as a runtime dependency (Section 2.4).
