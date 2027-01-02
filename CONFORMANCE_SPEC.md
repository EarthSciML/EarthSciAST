# ESM Format Conformance Test Specification

## Where the rules are: this document and the Lean model

The conformance contract is this document together with the Lean model in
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

> **esm 1.0.0.** This document is written against the unified variable model:
> two declared types (`unknown`, `parameter`), with ODE-state-ness, observed-ness,
> noise, and refresh cadence all DERIVED via the classification functions in
> esm-spec §6.3.1. Where the text below says "observed", it means the derived
> category — an unknown some equation DEFINES, its LHS naming it either bare
> (`y ~ f(…)`) or indexed (`y[i] ~ f(…)`) — not a declared type. See esm-spec
> §6.3.1 and `docs/content/rfcs/unified-variable-model.md`.
>
> **esm 2.0.0.** The closed-function `fn` op, the `function_tables` block and
> `table_lookup` op, the `skolem`, `rank`, `argmin` and `argmax` ops, and the
> geometry leaves `intersect_polygon` / `polygon_intersection_area` (with their
> `manifold` flag) are removed; a document using one is rejected at load with
> `removed_op` (§7). Their replacements are the pure-AST definitions of the
> standard library (`lib/*.esm`), whose tiers are listed in §5.45.4. Sections that
> existed only for a removed op are kept as "(Removed at 2.0.0)" stubs so that
> section numbers stay stable.
>
> **esm 2.4.0.** `grad`, `div` and `laplacian` are no longer named as
> rewrite-target sugar: they are ordinary open-tier operator names, checked,
> matched and lowered like any user op. No binding special-cases them.
> The `"pde"` system kind is dropped: a declared `"pde"` loads with the
> warning `deprecated_system_kind` (§7) and is ignored.

**Version 1.0 — Test Fixture Format and Execution Protocol**

This document specifies the structure, format, and execution model for ESM Format conformance test fixtures. It defines how test cases are organized, what outputs are expected, and how cross-language consistency is verified.

## 1. Overview

The ESM Format conformance testing system ensures that Julia, TypeScript, Python, and Rust implementations produce consistent results when processing the same ESM files. This specification defines:

- **Test fixture organization** and directory structure
- **Test case formats** for validation, display, substitution, and graph generation
- **Expected output formats** that all implementations must produce
- **Execution protocols** for running conformance tests
- **Error reporting standards** for validation failures

## 2. Test Fixture Organization

### 2.1 Directory Structure

Test fixtures are organized by test category under the `tests/` directory:

```
tests/
├── valid/                    # ESM files that should parse and validate successfully
├── invalid/                  # ESM files that should fail validation with specific errors
├── substitution/             # Expression substitution test cases
├── simulation/               # Simulation test cases with expected trajectories
├── version_compatibility/    # Version migration and compatibility tests
├── conformance/              # Cross-language corpora (incl. graph/) and comparison results
└── [other categories]/       # Additional test categories as needed
```

### 2.2 Test Categories

#### 2.2.1 Validation Tests (`tests/valid/` and `tests/invalid/`)

**Purpose:** Verify schema and structural validation consistency across implementations.

**Structure:**
- **`tests/valid/`**: ESM files that should parse successfully and pass all validation checks
- **`tests/invalid/`**: ESM files that should fail validation with documented error codes
- **`lib/*.esm`**: the SHIPPED standard subsystem library (`solar`, `calendar`, `interp`). These are **not** fixtures — they are real code that users mount via a §4.7 `ref` — but a conforming binding's validation sweep MUST include them and MUST hold them to exactly the `tests/valid/` standard.

**`lib/*.esm` is part of the corpus, and this is a pin, not a nicety.** Nothing swept the standard library: the only fixtures that touched it (`tests/valid/lib_solar_subsystem_inclusion.esm`, `lib_calendar_subsystem_inclusion.esm`) mount it as a *subsystem*, and the Rust, Python and Go validators do not dimension-check an inlined subsystem body (Julia checks every depth, TypeScript one level down; the spec does not say which). So both files shipped to users with real defects that a direct validation would have caught immediately — `seconds_since_midnight` declared in seconds while its expression was a pure number, `true_solar_time` adding a dimensionless clock count to a time AND to an angle, and a `units: "d"` that is not in the §4.8.1 registry at all (audit 2026-07-14). A binding that validates `tests/valid/**` but not `lib/**` has a hole in exactly the place where a bug reaches users rather than a test report.

The `lib/` files are mirrored to `docs/static/lib/` so the documentation site can serve them. That mirror is enforced by `scripts/sync-lib.sh --check` in CI, the same way `scripts/sync-schema.sh --check` enforces the schema copies; before it existed the docs could have shipped a stale or broken standard library indefinitely with nothing to notice.

The shared validation manifest may include an `environment` map of
`ESM_CONFORMANCE_` variable names to literal string values. The harness
passes these values to each validation producer in its own process. This lets
the shared corpus exercise environment-dependent features without requiring
the per-binding suites to set up the same environment. The fixture in
`tests/conformance/env_var_refs/` uses it to resolve a template-library
reference containing `${ESM_CONFORMANCE_LIBRARY_PATH}` under esm-spec §4.7.

**File naming convention:**
```
<category>_<description>.esm
```

Examples:
- `minimal_chemistry.esm` - Baseline valid file exercising core features
- `events_all_types.esm` - Comprehensive event type coverage
- `circular_coupling.esm` - Invalid file whose models' observeds read each other (`circular_dependency`)
- `equation_count_mismatch.esm` - Invalid file with state/equation imbalance

#### 2.2.2 Display Format Tests (removed)

The display tier (`tests/display/`), which pinned the plain-text, Unicode and
old LaTeX renderings of expressions, is retired with those renderers. Math
text is now the document source formats' (§5.58): the golden set
`tests/conformance/document_format/` pins every binding's `print_math` and
`parse_math`, byte for byte, and the gate of §5.59 checks every printer
against every reader.

#### 2.2.3 Substitution Tests (`tests/substitution/`)

**Purpose:** Verify expression substitution behavior across implementations.

**File format:** JSON arrays with substitution test cases:

```json
[
  {
    "input": {"op": "+", "args": ["T", {"op": "*", "args": ["k", "A"]}]},
    "substitutions": {"T": 298.15, "k": 1.5e-3},
    "expected": {"op": "+", "args": [298.15, {"op": "*", "args": [1.5e-3, "A"]}]},
    "description": "Simple parameter substitution"
  },
  {
    "input": {"op": "D", "args": ["_var"], "wrt": "t"},
    "substitutions": {"_var": "O3"},
    "expected": {"op": "D", "args": ["O3"], "wrt": "t"},
    "description": "Placeholder variable substitution"
  }
]
```

**Test case structure:**
- `input`: Expression AST to modify
- `substitutions`: Variable/parameter bindings to apply
- `expected`: Expected result after substitution
- `description`: Test case explanation

**Substitution semantics (normative):**

All implementations MUST implement `substitute` with the following behavior:

1. **Single-pass (non-transitive).** Bindings are applied once; replacements
   are not themselves re-substituted. Given bindings `{x -> y, y -> x}`,
   substituting `x` yields `y` (not `x` again). This guarantees termination
   for self-referential and mutually-referential bindings without requiring
   explicit cycle detection.
2. **Recursive over AST structure.** Substitution descends into every
   Expression-valued child of a node, including entries in `args` and
   `makearray`'s `values`, the values of an `apply_operator`'s `bindings` map,
   and fields such as a `faq`'s `expr` and `filter` or an `integral`'s `lower`
   and `upper`. Nesting is bounded only by the host language's native stack.
   Implementations SHOULD support at least 200 levels of structural nesting
   in typical configurations.
3. **Operator-node metadata is preserved.** Fields that hold no Expression
   (`wrt`, `dim`, and sidecar fields like a `faq`'s `output_idx`, `ranges`
   and `reduce`) are carried through unchanged.
4. **Empty-args operator nodes are valid inputs.** A node with `"op": "+"`
   and no `args` (or `args: []`) MUST NOT panic or raise; it is returned
   structurally equivalent.
5. **Unbound variables are passed through.** A variable not present in the
   substitutions map is returned unchanged.
6. **Empty substitutions map is the identity.** The output is structurally
   equal to the input.
7. **Null / missing inputs.** Dynamically-typed implementations (Python)
   MAY accept `None`/`null` and return it verbatim. Statically-typed
   implementations (Rust, Julia) use closed expression types where `null`
   is not representable, so this case does not apply and no conformance
   test is required.
8. **A loop symbol is not substituted inside the node that binds it.** A name
   a node binds as a loop symbol (an `output_idx` entry, a `ranges` key, a
   `var` such as an `integral`'s, whatever the node's `op`) denotes that loop
   index everywhere inside the node
   (esm-spec §4.3 "Shadowing"), so a binding for that name is not applied
   anywhere in the node's Expression-valued children (`args`, `expr`,
   `filter`, `key`, range bounds, `lower`, `upper`, nested nodes). The same
   binding still applies outside the node, and a nested node shadows only the
   names it binds itself. A `faq` that is an equation's left-hand side binds its
   `output_idx` symbols in the right-hand side as well, so substituting in an
   equation leaves them there too. Only a bare name is shadowed: a dotted key such as
   `j.x` is substituted inside a node that binds `j`. The binder names themselves (`output_idx` entries, `ranges`
   keys, `var`) are never rewritten (rule 3).

These semantics are exercised by:
- Python: `pkg/earthsci-ast-py/tests/test_substitute.py`
  (class `TestSubstitutionErrorHandling`)
- Rust: `pkg/earthsci-ast-rs/tests/substitution.rs`
  (the `edge cases and error handling` section)
- Julia: `pkg/EarthSciAST.jl/test/expression_test.jl`
  (`@testset "substitute edge cases"`)

Rule 8 is pinned by the shared corpus `tests/substitution/loop_binder_shadowing.json`,
which every binding's substitution tests read.

#### 2.2.4 Graph Generation Tests (`tests/conformance/graph/`)

**Purpose:** Verify component- and expression-graph generation agrees across
bindings.

**Structure:** one generated file, `cases.json`, emitted by
`scripts/generate-graph-corpus.mjs` from the TypeScript oracle. It pins the
semantic graph model — component nodes with their types and summary counts,
coupling edges with their types and labels, variable nodes with their DERIVED
kinds, dependency edges with their relationships and equation indices, the
adjacency closure, and the JSON adjacency-list export — for nine documents from
`tests/valid/` plus the seven sub-document `expression_graph` overloads
esm-libraries-spec §4.8.2 requires.

The DOT and Mermaid byte formats are deliberately NOT pinned; see
`tests/conformance/graph/README.md` for the measurement behind that choice.

Every binding drives the corpus: `graph-conformance.test.ts`,
`test_graph_conformance.py`, `graph_conformance_test.go`, `graph_conformance.rs`,
`graph_conformance_test.jl`.

The predecessor `tests/graphs/` directory was removed: its `expected_dot/` and
`expected_mermaid/` goldens were hand-authored illustrations no binding emitted,
its `*.json` fixtures used a pre-1.0.0 node model, it carried GraphML goldens for
an exporter no binding has, and nothing asserted any of it (audit F6).

#### 2.2.5 Simulation Tests (inline in `.esm` files)

**Purpose:** Verify numerical simulation consistency (for runtime-capable implementations).

Simulation tests are carried **inline** inside each `Model` and `ReactionSystem` under a `tests` array field. Reference trajectories are no longer stored as a parallel filesystem hierarchy — each test is a small run specification plus a handful of scalar `(variable, time, expected)` assertion points that travel with the model in the `.esm` document itself.

See `esm-spec.md` Sections 6.6 (tests) and 6.7 (analyses) for the full schema.

**Structure:**
- Component-level tests live at `models.<name>.tests[]` and `reaction_systems.<name>.tests[]`.
- Each test object contains `id`, `time_span`, `assertions[]`, and optional `description`, `initial_conditions`, `parameter_overrides`, and `tolerance`.
- Assertions are per-`(variable, time)` scalar checks against an `expected` value, with flexible multi-level tolerance (per-assertion → per-test → per-model → runtime default).
- Tests are **per-component** — they exercise a single model or reaction system in isolation. Cross-system / coupled tests are out of scope for this feature.
- Because a test lives inside its parent component, the target model is implicit from document location; there is no `model_ref` field.

**Example (abbreviated):**

```json
{
  "models": {
    "AtmosphericChemistry": {
      "variables": { "...": "..." },
      "equations": [ "..." ],
      "tolerance": { "abs": 1e-06, "rel": 1e-05 },
      "tests": [
        {
          "id": "photostationary_approach",
          "description": "Approach to photostationary state from NO=10, NO2=20, O3=50 ppbv.",
          "initial_conditions": { "NO": 10.0, "NO2": 20.0, "O3": 50.0 },
          "parameter_overrides": { "j_NO2": 0.008, "k_NO_O3": 1.8e-5 },
          "time_span": { "start": 0.0, "end": 3600.0 },
          "assertions": [
            { "variable": "NO",  "time":    0.0, "expected": 10.0 },
            { "variable": "NO",  "time": 1140.0, "expected": 26.114863 },
            { "variable": "O3",  "time": 3600.0, "expected": 66.115137,
              "tolerance": { "abs": 1e-4 } }
          ]
        }
      ]
    }
  }
}
```

**Why inline.** Reference CSVs under `expected/` live far from their parent `.esm` and must be kept in lock-step with any change to variables, parameters, or initial conditions. Inline tests make the run configuration and its expected outputs a single editable unit and let a parser verify test structural correctness at load time using the normal JSON schema. Tests are intentionally small (a handful of assertion points) — full trajectories belong in implementation-side regression suites, not in the portable document format.

**Runtime tolerance default:** when no `tolerance` is given at the assertion, test, or component level, conforming runtimes should use `rel = 1e-6` and no `abs` bound. If both `abs` and `rel` are given, passing either bound counts as a pass (standard numerical convention).

**Inline analyses.** Alongside `tests`, each `Model` and `ReactionSystem` may carry an `analyses` array — illustrative run configurations (optionally including Cartesian parameter sweeps) paired with structural plot specifications (line, scatter, heatmap). Analyses produce trajectories and plots, not pass/fail outcomes. See `esm-spec.md` Section 6.7.

> **Note:** Earlier versions of this document described filesystem-based simulation tests (`tests/simulation/*.esm` + `tests/simulation/expected/*.csv`). That convention has been retired. The existing `tests/simulation/*.esm` fixtures now carry their reference behavior inline as `tests[]` arrays; the `expected/` CSV directory has been removed. Validation-error fixtures under `tests/invalid/` are unrelated to simulation tests and are unaffected by this change.

### 2.3 Test Fixture Metadata

Each test category may include a `README.md` file documenting:
- Test case descriptions and rationale
- Known limitations or implementation differences
- Tolerance thresholds for numerical comparisons
- Category-specific validation rules

## 3. Expected Output Formats

### 3.1 Validation Results

All implementations must produce validation results in this standard format:

```json
{
  "language": "julia|typescript|python|rust",
  "timestamp": "2026-02-18T10:30:00Z",
  "file_path": "tests/valid/minimal_chemistry.esm",
  "validation_result": {
    "is_valid": true,
    "schema_errors": [],
    "structural_errors": [],
    "unit_warnings": [
      {
        "path": "/reaction_systems/SimpleOzone/reactions/0/rate",
        "message": "Unit consistency check failed",
        "lhs_units": "mol/mol/s",
        "rhs_units": "cm^3/molec/s"
      }
    ]
  }
}
```

### 3.2 Display Results (removed)

Retired with the display tier (§2.2.2). A binding's conformance output has no
`display_results` section.

### 3.3 Substitution Results

```json
{
  "language": "julia|typescript|python|rust",
  "timestamp": "2026-02-18T10:30:00Z",
  "test_file": "tests/substitution/simple_var_replace.json",
  "results": [
    {
      "input": {"op": "+", "args": ["T", "k"]},
      "substitutions": {"T": 298.15},
      "expected": {"op": "+", "args": [298.15, "k"]},
      "actual": {"op": "+", "args": [298.15, "k"]},
      "success": true,
      "error": null
    }
  ],
  "summary": {
    "total_tests": 8,
    "passed": 8,
    "failed": 0
  }
}
```

### 3.4 Graph Results

```json
{
  "language": "julia|typescript|python|rust",
  "timestamp": "2026-02-18T10:30:00Z",
  "test_file": "tests/conformance/graph/cases.json",
  "results": [
    {
      "input_file": "tests/valid/minimal_chemistry.esm",
      "graph_type": "system",
      "nodes": [
        {"id": "SimpleOzone", "type": "reaction_system", "properties": {...}},
        {"id": "Advection", "type": "model", "properties": {...}}
      ],
      "edges": [
        {
          "source": "SimpleOzone",
          "target": "Advection",
          "type": "operator_compose",
          "properties": {...}
        }
      ],
      "formats": {
        "dot": "digraph G { ... }",
        "json": "{\"nodes\": [...], \"edges\": [...]}",
        "mermaid": "graph TD\n  A[SimpleOzone] --> B[Advection]"
      },
      "success": true,
      "error": null
    }
  ]
}
```

## 4. Test Execution Protocol

### 4.1 Language-Specific Test Runners

Each language implementation provides a test runner script that:

1. **Discovers test fixtures** in the appropriate directories
2. **Executes tests** using the language's native ESM library
3. **Produces standardized output** in the formats specified above
4. **Writes results** to designated output directories
5. **Returns appropriate exit codes** (0 = success, non-zero = failure)

### 4.2 Test Runner Interface

All test runners must support this command-line interface:

```bash
# Run all conformance tests
<runner> --output-dir <path> [--categories <list>] [--verbose]

# Run specific test categories
<runner> --output-dir <path> --categories validation,display

# Run tests on specific files
<runner> --output-dir <path> --files tests/valid/minimal_chemistry.esm
```

**Parameters:**
- `--output-dir`: Directory to write test results (JSON files)
- `--categories`: Comma-separated list of test categories to run
- `--files`: Specific test files to process (overrides category-based discovery)
- `--verbose`: Include debug output and timing information

### 4.3 Test Execution Sequence

1. **Pre-validation**: Verify the language implementation passes its native test suite
2. **Fixture Discovery**: Scan test directories for applicable fixtures
3. **Individual Tests**: Process each test case and capture results
4. **Output Generation**: Write standardized JSON results to output directory
5. **Summary Report**: Generate test execution summary and statistics

### 4.4 Result File Naming

Test runners write results using this naming convention:

```
<output-dir>/
├── <language>_validation_results.json      # Validation test results
├── <language>_substitution_results.json    # Substitution test results
├── <language>_graph_results.json           # Graph generation results
├── <language>_simulation_results.json      # Simulation results (Julia/Python)
└── <language>_summary.json                 # Overall test summary
```

### 4.5 Running the Test Suite

Run the full cross-language conformance suite:

```bash
./scripts/test-conformance.sh
```

Outputs land in `conformance-results/`:
- `conformance-results/<language>/` — per-language result JSON
- `conformance-results/comparison/analysis.json` — cross-language comparison
- `conformance-results/reports/conformance_report_*.html` — HTML report

All five bindings are REQUIRED, and the comparison step is never skipped for want
of them. A binding named on `--languages` that produced no `results.json` is
recorded as a coverage FAILURE against that binding, so the run goes red rather
than quietly comparing whatever is left; with no result to check at all the
comparator errors out and writes no analysis, which is likewise red. There has
been no "at least two succeeded, carry on" clause since the harness audit.

By default this re-runs each binding's own test suite before generating that
binding's conformance outputs, which is what you want on a laptop: one command,
everything checked. Where the suites are run anyway — in CI, each binding's job
runs its suite before its fixtures — skip the duplicate:

```bash
./scripts/test-conformance.sh --skip-binding-suites
```

That skips only the suite invocation. Every conformance producer still runs, and
a producer that fails still fails the run. Do not pass it anywhere the suites
are not also run: it removes a duplicate of the gate, not the gate.

The run is the harness self-tests, then each binding's stages, then the
comparison of what the bindings wrote. The parts can be run separately, on
different machines if need be, by collecting the `conformance-results/`
directories into one before the last step:

```bash
./scripts/test-conformance.sh --binding-only julia    # one binding's stages, graded
./scripts/test-conformance.sh --binding-only rust
./scripts/test-conformance.sh --compare-only julia,rust
```

`--binding-only` grades every output against its golden or pin, so it is a
verdict on that binding by itself. `--compare-only` runs the harness self-tests
and the two gates that compare bindings. The bindings it names MUST have
outputs; any other binding without them is reported as not run, in the analysis
(`not_run`) and in the HTML report, and does not fail the run.

CI is divided this way: §6.1.

`--jobs <n>` runs up to `<n>` of a binding's stages at once. It changes neither
which stages run nor how they are graded.

Each stage's wall-clock is printed as it finishes, and again as a slowest-first
table at the end of the run.

Debug a failing run with shell tracing:

```bash
bash -x ./scripts/test-conformance.sh
```

Re-run only the comparison against existing per-language results:

```bash
python3 scripts/compare-conformance-outputs.py \
  --output-dir conformance-results \
  --languages julia typescript python \
  --manifest conformance-results/corpus_manifest.json \
  --comparison-output analysis.json
```

Any divergence fails. There is no threshold (`scripts/compare-conformance-outputs.py`).

## 5. Cross-Language Comparison

### 5.1 Comparison Protocol

After individual language test runners complete, a comparison script analyzes results for consistency:

1. **Load results** from all language implementations
2. **Compare outputs** for identical test cases
3. **Identify divergences** and categorize their severity
4. **Generate compatibility report** with detailed analysis
5. **Determine pass/fail status** based on consistency thresholds

### 5.2 Consistency Thresholds

**There is no tolerance band. ANY divergence fails.** The percentage thresholds
that used to sit in this table (Display Unicode 98%, LaTeX 95%, Graph 95%) were
never enforceable and were actively harmful: the comparator implemented them as
`PASS ≥ 0.90 / WARN ≥ 0.70` and returned success for **both**, so up to 30%
cross-language divergence exited 0 — and because two of its three categories were
structurally vacuous and scored a permanent 1.00, they DILUTED the average and a
20% validation divergence still came out a PASS (audit 2026-07-14, C2). A
conformance gate that tolerates a *percentage* of disagreement is not testing
conformance; it is measuring it and shrugging.

The categories a divergence can be scored against, and what "agree" means in each:

| Test Category | Requirement | Notes |
|---|---|---|
| **Validation** | Exact | Every binding must reach the fixture's DECLARED outcome (`tests/valid/**` and `lib/**` valid; `tests/invalid/**` rejected) and emit the `(code, path)` pairs pinned in `tests/invalid/expected_errors.json` (§7.1.2). Mutual agreement between bindings is checked too, but SEPARATELY — five bindings can agree on the wrong answer, and did (audit F4). |
| **Substitution** | Byte-identical AST | Compared as the serialized expression, not as a rendering. |
| **Expression round-trip (property corpus)** | Byte-identical canonical form | §5.5.3. A divergence here is a different *document*. |
| **Graph Structure** | Node / edge sets identical (as multisets) | Enforced by `tests/conformance/graph/cases.json`, which every binding drives. Node and edge ORDER is not a conformance property — bindings iterate their own maps — so lists compare as sorted multisets. The DOT / Mermaid BYTES are excluded: §4.8.3 requires both formats and specifies neither, and the bindings do not split in a way any tie-break resolves (see that corpus's README). |
| **Simulation** | Numeric tolerance (§5.9) | The ONE category where a tolerance is legitimate, because the quantity being compared is a floating-point trajectory, not a serialization. Governed by §5.9's explicit rel/abs tolerances — a stated numeric tolerance on a numeric quantity, which is a different thing from a percentage of fixtures allowed to disagree. |
| **Relational index sets / dense IDs** | Byte-identical | Outputs of the value-invention primitive `distinct` (over a scalar integer `key`, e.g. a `pair_key` / `edge_key` definition), the `rank_of` / `rank_of_set` definitions over its members, and group-by / value-equality joins. Governed by the **§5.5 cross-binding determinism contract** — these outputs are consumed by other nodes, so a divergence is a different *model*, not different formatting. |
| **Cumulative (prefix and suffix) reductions** | Bit-identical | A `faq` whose `filter` is a monotone comparison of its one contracted index against an output index (esm-spec §4.3.1). A **forward** scan (`<=` / `<`, and the mirrored `i >= j` / `i > j`) folds its window ascending, lowest `j` first; a **reverse** scan (`>=` / `>`, and the mirrored `i <= j` / `i < j`) folds its window descending, highest `j` first. Either way the value is a fully determined left fold and not an "irreducibly floating-point" quantity, which is exactly what licenses a binding to evaluate it with an `O(N)` running accumulator (swept up for a forward scan, down for a reverse one) instead of the `O(N²)` triangle. Every executing binding computes both directions this way, interpreter and compiled path alike — Rust and Python with a running accumulator inside the array evaluator, Julia by splitting the equation into an elementwise term pass plus a post-pass fold (`tree_walk/scan.jl`) so its per-cell kernel model stays intact. The forward scans are pinned against an independent triangular oracle at catastrophic-cancellation magnitudes (`pkg/earthsci-ast-rs/tests/cumulative_prefix_scan.rs`, `pkg/earthsci-ast-py/tests/test_cumulative_prefix_scan.py`, `pkg/EarthSciAST.jl/test/scan_prefix_test.jl`); the reverse scans by the to-top fixtures of `tests/conformance/native_model_shapes/` (`makearray_prefix_scan_*`) and the `makearray_scan` scaling family. |
| **Causal self-reference (recurrence) along an index axis** | Bit-identical | An equation whose defining `faq` body reads the array being defined at a strictly earlier position on one output axis (esm-spec §4.3.1.1). The sweep order is fixed and each cell is published before the axis advances, so the value is a fully determined function of the document exactly as a left fold is — there is no reassociation left to choose, and a divergence is a defect rather than a floating-point fact. The `jax` compiler keeps the order but may fuse a multiply and an add, so it is compared at its tolerance floor (§5.38.2). Governed by the **§5.19 recurrence contract**, which also forbids every reordering implementation strategy and requires fixtures that pin the arithmetic ORDER (a cancellation ladder, a lag > 1, a symbol-valued lag) rather than an exactly-representable answer a wrong order would also reach. |
| **Conservative-regridding geometry (areas / weights)** | Invariants exact; areas within rel + abs tol | The overlap areas `A_ij` (the `overlap_area_planar` / `overlap_area_spherical` definitions of `lib/geometry.esm`) and the weights `W_ij` are **tolerance-based** — a floating-point overlap area depends on the summation order of its edge contributions. Gated primarily on the physical invariants (conservation + partition-of-unity), with a combined rel + abs area tolerance and a sliver floor; the integer **candidate overlap-pair index set** stays byte-identical (§5.5). Governed by the **§5.8 geometry tolerance contract**. |

> **Note.** The only two places a tolerance is legitimate are the ones where the
> compared quantity is irreducibly floating-point: the **§5.9** simulation
> trajectories and the **§5.8** conservative-regridding areas/weights. Both state
> the tolerance as a numeric bound on the quantity itself. Neither is a licence to
> let a *fraction of the fixtures* disagree — that is the construction that made
> the old gate unable to fail.

> **Note (Rust simulation: results depend on the machine's core count).** The
> Rust binding's simulation trajectories are **not** reproducible across machines
> with different CPU counts, and a "bit-identical" claim about a Rust trajectory
> is only ever a same-machine, same-thread-count claim. `rayon` is not enabled in
> `earthsci-ast-rs`; it arrives transitively as `diffsol → faer → rayon`, and
> faer's `GLOBAL_PARALLELISM` defaults to `Par::Rayon(0)` whenever its `rayon`
> feature is on, which diffsol then passes into every dense operation. faer's
> parallel `matvec` accumulates per-thread partials and sums them at the end, so
> **summation order is a function of the thread count.** Measured directly on one
> binary with `RAYON_NUM_THREADS` set to 1 / 2 / 4 / 20: four distinct, each
> individually reproducible, trajectories, differing in RHS-call count as well as
> in the values. This is a property of the dense linear algebra under the ODE
> solver, not of the array evaluator — the *Forward cumulative (prefix)
> reductions* row above is unaffected, since those are folded in the evaluator.
> Sequential execution is available (`set_global_parallelism(Par::Seq)`, or
> dropping faer's `rayon` feature) but changes the numbers, so adopting it means
> re-baselining every pinned Rust reference; it is **not** a way to reproduce an
> existing one. Until that is done, pin the thread count alongside any Rust
> trajectory golden, and read §5.9's tolerances as the operative gate rather than
> exact agreement.

> **Note (graph structure).** This row became enforceable in the
> `tests/conformance/graph/` corpus. Measuring the five bindings against real
> `tests/valid/` documents first found substantial divergence — Rust and Julia
> emitted a `data_sources` node that §4.8.1 forbids, Julia labelled variable
> nodes with the DECLARED type `unknown` rather than the §4.8.2 derived kind and
> numbered `equation_index` from 1, Go spelled the kinds with the §6.3.1
> CLASSIFIER names (`ode_state` / `sampled` / `constant`) that §4.8.2 does not
> use, Go and Julia dropped the self-loss edges §4.8.2 lists explicitly, and only
> TypeScript and Python recursed into `subsystems`. The corpus pins the
> spec-and-majority answer to each; the DOT/Mermaid byte formats remain
> deliberately unpinned and are the one open question.

### 5.3 Divergence Analysis

The comparison system categorizes divergences as:

- **Critical**: Different validation results, expression structure changes, **any
  byte-level difference in a relational index set or any difference in a
  dense-ID array** (the §5.5 determinism contract — these are never "minor"), a
  **byte-level difference in the bin-key candidate overlap set** or a
  **conservation / partition-of-unity invariant violation** in conservative
  regridding (the §5.8 tolerance contract)
- **Major**: Significant display formatting differences, graph topology changes
- **Minor**: Cosmetic differences in formatting, property metadata
- **Acceptable**: Known implementation limitations or language-specific
  constraints, and **sub-`atol` sliver-area disagreement** between geometry
  bindings (the §5.8 snapping / tie-break regime: "present-but-tiny" and "absent"
  both pass)

### 5.4 Compatibility Report Format

```json
{
  "analysis_timestamp": "2026-02-18T10:45:00Z",
  "languages_compared": ["julia", "typescript", "python", "rust"],
  "test_categories": {
    "validation": {
      "total_tests": 45,
      "consistent_results": 45,
      "consistency_score": 1.0,
      "status": "PASS",
      "divergences": []
    },
    "display": {
      "total_tests": 120,
      "consistent_results": 118,
      "consistency_score": 0.983,
      "status": "PASS",
      "divergences": [
        {
          "test_case": "scientific_notation_formatting",
          "severity": "minor",
          "description": "Julia uses × symbol, others use x",
          "affected_languages": ["julia"]
        }
      ]
    }
  },
  "overall_status": "PASS|WARN|FAIL",
  "overall_score": 0.976,
  "recommendations": [
    "Review scientific notation formatting standards",
    "Consider harmonizing LaTeX fraction spacing"
  ]
}
```

### 5.5 Cross-Binding Determinism Contract (normative)

> This is the normative form of RFC `semiring-faq-unified-ir` §5.7. The RFC's
> Appendix A.5 retains the per-language rationale and the hash-randomization
> footguns; **the rules below are the contract.** They are exercised by the
> adversarial harness in `tests/conformance/determinism/` (see §5.5.4).

`EarthSciAST` is **parallel native implementations** (Julia, Rust,
Python, …) verified by this suite — not one core behind FFI. The
value-invention primitive `distinct`, the `rank_of` / `rank_of_set` and
`argmin` / `argmax` definitions of `lib/relational.esm` (§5.5.1 rules 3 and 6),
together with value-equality and group-by joins, produce **index sets, dense
IDs, and assignment buffers that other nodes consume**. Two bindings that disagree on the *order* or *numbering*
of those outputs produce **different models**, not merely different formatting.
This determinism is therefore **normative spec**, not an implementation detail,
and the §5.2 "minor formatting differences" tolerances explicitly do **not**
apply to it (§5.2, §5.3).

**Governing principle.** Every emitted set, key, and dense ID MUST be a **pure
function of a defined total order over tuples**. No observable output may depend
on hash-table iteration order or a language-native hash value.

#### 5.5.1 The rules

1. **Total order.** Lexicographic over tuple fields: integers by value; strings
   by **Unicode code-point order, equivalently UTF-8 byte order**, *not* locale
   collation. (For valid UTF-8 the two orders coincide; e.g. `"B"` (U+0042) <
   `"Z"` (U+005A) < `"a"` (U+0061) — a case-insensitive locale would interleave
   them, which is forbidden.) **Floats are forbidden in keys** — keep keys
   integer / categorical IDs. The one exception is a computed `join.on` key
   column (§5.5.8), which compares by exact IEEE-754 binary64 `==` (`+0`
   equals `-0`, `NaN` equals nothing) within the cross-binding limit §5.5.8
   states; a declared data key column that is not exactly integral is
   refused (`float_join_key`, §5.5.8). A key MUST NOT be compared through its
   formatted text.

2. **`distinct`** = sort by the total order, then drop **adjacent** duplicates.
   The output order **is** the sorted order. It MUST NOT be first-seen /
   insertion order, which is non-portable (Rust `HashSet` is randomly seeded,
   Julia `Dict`/`Set` order is unspecified, Python `set` order is
   `PYTHONHASHSEED`-sensitive — see §5.5.2).

3. **Dense IDs** come from the `rank_of` / `rank_of_set` definitions of
   `lib/relational.esm`: the 1-based rank of a key among the ascending members
   of a `distinct` set, an ordinary value of the expanded AST and therefore the
   same number in every binding. (The `rank` op and its per-binding emission
   bases were removed at 2.0.0.)

4. **Composite keys** are scalar integers: the `pair_key` / `edge_key`
   definitions of `lib/relational.esm` (`edge_key` sorts its endpoints, so an
   undirected edge is `(min(u,v), max(u,v))`; `pair_key` preserves order, so
   `(1,2)` and `(2,1)` are distinct). They keep equality and the lexicographic
   order of the component tuples, so `distinct` over them is rule 2 over the
   tuples. Hashing stays off the determinism-critical path entirely: a key is
   never a native `hash()` / `Base.hash` / `DefaultHasher` value. (The `skolem`
   op was removed at 2.0.0.)

5. **`join` / group-by aggregate.** Hashing MAY be used only to *bucket*; the
   emitted result MUST be **sorted by the canonical key**. The semiring `⊕` used
   to combine duplicates MUST be associative + commutative over exact values
   (every registry `⊕` — sum, product, min, max, count, boolean-or — is), so
   over integers and booleans input and parallel order cannot change the result.
   Floating-point `+` and `×` are not associative, so for a **floating-point**
   `⊕` the per-bucket reduction MUST be done sequentially in canonical order to
   avoid last-ULP drift.

6. **Arg-witness reducers.** The `argmin` / `argmax` (and `argmin_where` /
   `argmax_where`) definitions of `lib/relational.esm` return the **arg** — the
   witnessing index — not the reduced value (`assign[i] = argmin_g
   dist(point_i, gen_g)`, the nearest-generator INDEX). The tie-break is
   **normative and written into the definition body: the smallest index wins** on
   an equal reduced value, and a NaN candidate wins at its first occurrence.
   Because the definitions are ordinary `faq` reductions, the emitted index is a
   pure function of the candidate ids and the metric, byte-identical across
   bindings. A float value participates only in the comparison, never in a key
   (use a squared metric, not `sqrt`, to keep ties bit-exact). An arg-witness
   definition over state-dependent candidates is an ordinary `faq` and is allowed
   in a continuous equation; no cadence rule rejects it. (The `argmin` /
   `argmax` ops were removed at 2.0.0.)

7. **Grouped reduction over an arg-witness key (the SCVT centroid step).** A
   group-by aggregate (rule 5) MAY be keyed on an arg-witness assignment
   (rule 6): `num[g] = Σ_{p : assign[p]=g} ρ_p·x_p`, `den[g] = Σ_{p : assign[p]=g}
   ρ_p`, `centroid[g] = num[g]/den[g]` — the per-generator density-weighted
   centroid. The group KEY is the *value-dependent* `assign` buffer (not a loop
   index), so it is a value-equality group-by and MUST follow rule 5 exactly:
   bucket by the canonical integer key, reduce each bucket's floats sequentially in
   canonical value order, and emit `0̄` for an empty group (an unattended generator
   then has `den=0` and a NaN `centroid` — division is IEEE, never an exception, so
   every binding agrees). When `assign` and the step's inputs are CONST/DISCRETE,
   the whole step is materialized off the hot path through the value-invention
   front-door and dropped from the ODE; `num`/`den`/`centroid` are pure
   functions of the inputs and the rule-5/rule-6 orders, hence byte/tolerance-
   identical across bindings. A grouped/derived buffer reading a live ODE state is
   rejected by §5.7.6 guard 2 (its inputs MUST be CONST/DISCRETE).

#### 5.5.2 The hash-randomization footguns this neutralizes

| Binding | Footgun | Effect |
|---|---|---|
| Rust | `HashMap`/`HashSet` default to SipHash-1-3 with a per-instance random seed | "arbitrary" iteration order |
| Python | `hash()` of `str`/`bytes` is SipHash keyed by per-process `PYTHONHASHSEED` | set/dict order varies per run |
| Julia | `Dict`/`Set` iteration order is an unspecified implementation detail; `Base.hash` is process-seeded and not cross-version / cross-language stable | order varies; hashes not portable |

Each footgun affects **only** hash-table iteration order and runtime hash
values. Sorting every output (rules 2, 5) and using content-defined keys (rule
4) makes every primitive a pure function of its input multiset, immune to all
three.

#### 5.5.3 Canonical serialization

"Byte-identical serialized index set" means the canonical byte form: **compact
JSON** (`,` and `:` separators, no spaces), **UTF-8** (no `\uXXXX` escaping),
tuples serialized as arrays, in the §5.5.1-rule-2 sorted order. This is the same
canonical-JSON discipline the round-trip idempotence contract relies on
(`tests/conformance/README.md`). Two conforming bindings MUST produce
byte-for-byte identical serialized index sets and identical dense-ID arrays.

##### 5.5.3.1 Canonical number formatting (normative)

Every canonical byte form in this spec — the compact index-set form above and
the sorted-keys / 2-space-indent golden-writer form used by the conformance
goldens (`scripts/generate-template-import-goldens.jl`; reimplemented
byte-for-byte by the EarthSciDiscretizations runner emitters) — renders JSON
numbers by one shared scheme, pinned to what the Julia reference's
`JSON3.read` → `JSON3.write` round-trip produces:

1. **Integral-float normalization.** A JSON number whose mathematical value is
   integral and representable in `Int64` serializes as an **integer literal**,
   regardless of how the source document spelled it (`0.0` → `0`, `2.5e1` →
   `25`). This mirrors JSON3's numeric narrowing on parse (an integral float
   token parses as `Int64`). Because the narrowing forgets the author's
   spelling, fixtures MUST avoid integral-valued float literals wherever the
   float-ness is semantic — write `1.5`, not `1.0` (see
   `tests/conformance/expression_templates/README.md`). When loading an
   expression for evaluation, preserve negative zero as a float. Narrowing
   it to an integer would change the result of sign-sensitive operations.

2. **Shortest-roundtrip float formatting.** A non-integral finite float
   serializes with the **shortest** digit string that round-trips to the same
   IEEE-754 double (the Ryu-shortest digits), laid out Julia-style. When the
   exact value lies halfway between two shortest candidates that both
   round-trip, the one with the even last digit is written
   (`705129328097.90625` → `7.051293280979062e11`); when the even candidate
   does not round-trip to the same double — at a power of two, where the
   rounding interval below is half as wide as the one above (`2^-24` →
   `5.960464477539063e-8`, not `…062e-8`) — the other candidate is written.
   With `e10` the decimal exponent of the
   value's first significant digit (`value = ±d.dd… × 10^e10`, so
   `e10(999999.5) = 5`, `e10(0.000123456) = −4`):

   - **Positional** iff `−4 ≤ e10 ≤ 5`: for `e10 < 0` emit
     `0.` + (`−e10 − 1` zeros) + digits (`0.000123456`); otherwise place the
     point after digit position `e10 + 1` (`999999.5`), appending `.0` if no
     digits remain to its right (unreachable for a non-integral value; pinned
     for writer totality).
   - **Scientific** otherwise (`e10 < −4` or `e10 ≥ 6`, i.e. the switch sits
     between `1e-5`-scale and `1e6`-scale magnitudes): `d.f…e<exp>` where the
     mantissa **always carries at least one fraction digit** (`1.0e-9`, never
     `1e-9`), the exponent is unpadded decimal with `-` but never `+`
     (`1.0e-9`, `1.0000005e6`), and the `e` is lowercase.
   - Non-finite values (`NaN`, `±Inf`) are not valid JSON; the canonical
     writer MUST reject them.

   Reference probe table, validated byte-for-byte against Julia `JSON3.write`
   (and reproduced by all four non-Julia emitter reimplementations):

   | value | canonical bytes |
   |---|---|
   | `1.0e-9` | `1.0e-9` |
   | `1.5e-5` | `1.5e-5` |
   | `0.000123456` | `0.000123456` |
   | `2.5` | `2.5` |
   | `999999.5` | `999999.5` |
   | `1000000.5` | `1.0000005e6` |
   | `123456789.25` | `1.2345678925e8` |
   | `0.0` | `0` (rule 1) |

3. **Literal type is by value, not by reader-inferred storage — everywhere,
   including arithmetic operands and `faq` bodies (normative).** Rule 1 is
   a property of a number's *value*, so it MUST hold at the AST-literal boundary
   **uniformly**, independent of any binding's JSON-reader number typing. A
   conforming reader whose number inference is context-dependent (Julia's
   `JSON3` applies a structural inference that can materialise a bare integer
   token — e.g. `1` — as `Float64` inside a deeply-nested, schema-repeating
   document) MUST re-apply rule 1 when building the AST: **an integral,
   `Int64`-representable number is an integer literal (`IntExpr`); a
   non-integral number is a float literal (`NumExpr`)** — regardless of where
   the number appears. In particular this governs the **operand literal types of
   arithmetic ops** (`+ - * / ^`, and unary `-`): an integer operand stays an integer
   literal whether the operation sits at the top level, inside another
   expression, or **inside a `faq` `expr` body / `makearray` values**.

   The canonical consequence for division: **`/` is true, float-returning
   division at evaluation for every operand type** (integer operands never
   trigger integer/floor division — `1/8` evaluates to `0.125`, not `0`), so
   keeping integer operands as integer literals is value-preserving. An integer
   ratio such as `{"op":"/","args":[1,N]}` therefore has ONE canonical byte
   form — `{"op":"/","args":[1,N]}` — that all five bindings MUST produce
   identically, inside and outside a `faq`. A binding that emits
   `{"op":"/","args":[1.0,N.0]}` for an integer-spelled ratio is **non-conformant**.
   Fixtures MAY spell an exact integer ratio (`1/N`) directly inside a
   `faq` `expr` (e.g. cell-centre spacing `(i − 1/2)·(1/N)`); they need not
   pre-fold it to a non-integral decimal to stay byte-portable. (Rule 1 still
   forbids relying on an integral *float* literal like `1.0` keeping its
   float-ness — that is `1` — so a semantically-float operand must be
   non-integral; see `tests/valid/faq/coordinate_int_ratio_spacing.esm`
   and the `round_trip` conformance manifest.)

#### 5.5.4 Conformance requirement and the adversarial harness

The suite MUST feed **identical** mesh / table inputs to every producing binding
and assert **byte-identical serialized index sets and identical dense-ID
arrays** — including adversarial inputs designed to break order-dependence:
**duplicate** edges/rows, **reversed orientation**, and **permuted input
order**. All such variants MUST collapse to the identical canonical output.

This is implemented by `scripts/run-determinism-conformance.py` against the
golden example in `tests/conformance/determinism/manifest.json`, in three layers:

- **The reference** is the executable Lean model of this specification
  (`formal/Esm/Determinism.lean`, whose ordering, ranks and variant-independence
  are proven). It computes every `expected` block (`--write-golden --bindings
  lean`), and `scripts/formal-audit.py fixtures` fails when a committed block, or
  its answer for any adversarial variant, differs.
- **The self-test** (`--self-test`, always on, no producer needed): each golden
  is coherent, the rank base-pin round-trips, and the negative controls hold (it
  must *reject* unsorted output and float keys). Wired into
  `scripts/test-conformance.sh`.
- **The per-binding producer layer** (live — the M2 value-equality joins and the
  M3 relational engine have landed): each binding ships a thin adapter
  (discovered via `$EARTHSCI_DETERMINISM_ADAPTER_<BINDING>` or as
  `earthsci-determinism-adapter-<binding>` on `PATH`) that runs its real
  value-invention primitives over the **canonical input and every adversarial
  variant**. The runner asserts each adapter's serialized index sets are
  byte-identical to the golden — so, transitively, to every other binding — its
  dense IDs identical after base normalization, and that **every variant
  collapses to the golden per binding**, so order-, duplicate-, and
  orientation-independence is proven for each real engine, not just the
  reference. The three evaluators (Julia, Rust, Python) are `bindings_required`,
  so a missing or mismatching producer fails the gate; `test-conformance.sh`
  drives all three. See `tests/conformance/determinism/README.md` for the
  adapter contract.

#### 5.5.5 Const-array gather boundary policy (normative)

A **const-array gather** — `index(factor, e_1, …, e_D)` reading a pre-computed
factor (Fornberg weights, mesh connectivity, a per-cell metric / geometry array)
— may resolve an **out-of-range** index `e_d ∉ 1..N_d` declaratively, exactly as
the state-variable stencil gather honors grid periodicity. This is governed by a
**declared per-factor, per-dimension boundary policy** (one symbol per array
dimension); the policy is supplied alongside the factor data (the evaluator
`const_array_boundaries` input, derivable from the grid's periodic dimensions and
the factor's declared `dims`). The closed set of per-dimension policies and their
**byte-identical** 1-based resolution:

| Policy | Out-of-range `i` (dim size `N`) resolves to | Use |
|---|---|---|
| `periodic` | `mod1(i, N)` = `((i − 1) mod N) + 1` | A periodic axis (e.g. longitude); matches the state-variable periodic fold. |
| `clamp` | `clamp(i, 1, N)` = edge-extend | The correct finite policy for a metric / geometry factor at a non-periodic boundary (e.g. a latitude pole). **NOT** the zero-ghost convention, which is physically wrong for a metric. |
| `error` *(default)* | throw / raise `E_TREEWALK_CONSTARRAY_OOB` | Any factor **without** a declared policy. Genuine out-of-bounds bugs in connectivity / stencil-weight factors stay caught. |

**Which gathers are const-array gathers.** The `index` base is a const array
when it is an inline `const` node, a variable defined by a `const` node, a shaped
parameter bound to an array or scalar broadcast, or a fixed problem input
(esm-spec §4.3.3). Fixed problem inputs include caller-supplied `const_arrays`
and loader or provider snapshots that remain fixed for the run. Fields with a
refresh cadence use ordinary array gathers. An inline literal has no declared
policy and takes the `error` default. Check each index `e_d` against its own
dimension size `N_d` so an overflow on one axis cannot read another element.

In-range gathers are unaffected. The zero-ghost convention (`u[OOB] → 0`) remains
the state-**variable** gather's boundary default, applies equally to a complete
gather of a computed array expression such as a `makearray` (esm-spec §4.3.3),
and is **never** applied to a const-array gather. All evaluating bindings (Julia, Rust, Python) MUST agree
byte-for-byte on the resolved gather; the reference numerics for `M = [10,20,30,40]`
are `clamp(M, 5) = 40`, `periodic(M, 5) = 10`, `periodic(M, 0) = 40`. (Bead
`ess-gj4`; enables the covariant-FV connection-term metric gathers of the
discretization RFC to run unmodified through the evaluator.)

**A guarded read faults only where it is taken (normative).** The `error`
policy applies to reads that are PERFORMED. For each output cell, a read inside
an `ifelse` branch the condition does not select, or inside a `faq` term the
node's `filter` excludes, is not performed: it MUST NOT raise
`E_TREEWALK_CONSTARRAY_OOB`, and it contributes nothing (the unselected branch
has no value; the excluded term is the semiring's `0̄`). A read in a selected
branch or an admitted term that is out of range MUST raise the error, with the
same code as an unguarded read, so a guard that admits even one out-of-range
cell fails the run. This holds under every compiler: a compiled or vectorized
tier that evaluates both branches or every term for speed MUST mask the fault
per cell, never surface it for a cell that did not take the read, and never
drop it for a cell that did. The motivating shape is a staggered-grid average
whose boundary cells are switched off by the guard,
`ifelse(i <= 1, 0, ifelse(i > N, 0, 0.5 (c[i] + c[i-1])))`.

The guard is the one in the read's own expression. An arrayed observed is evaluated over its whole range (esm-spec §4.3.3), so a read in its definition is performed for every element, and a guard in a consumer of that observed does not mask it: the run raises `E_TREEWALK_CONSTARRAY_OOB` for an out-of-range read in the observed's definition even when no consumer reads the element (`guard_in_consumer_data`, `guard_in_consumer_shifted`, and `guard_in_consumer_elementwise` and its siblings for a definition written elementwise; `guard_in_definition_data` is the same document with the guard in the definition, which does not fault).

Cross-binding conformance: the `guarded_*` fixtures of
`tests/conformance/const_array_gather_bounds/` (an `ifelse` branch and a `faq`
filter, on an inline and a named const, each not taken and taken) and
`tests/conformance/native_model_shapes/` `guarded_out_of_range_*` (the same
guard over every cell, static and on the right-hand-side path). Python's
`interpreter` and `jax` compilers conform. **Python's `native` compiler does
not cover this rule yet**: it refuses, by name, a gather it cannot show to be in
range under a `filter` or over an array of conditions. The first tier skips
Python on its not-taken fixtures for that reason (`skip_bindings`), and the
second lists the refusals as named exclusions.

#### 5.5.6 Spatial overlap join-gate and gated-select pushdown (normative)

> Projection-pushdown Phase 2a/3a. Reference implementations: Julia
> `EarthSciAST.jl/src/broad_phase.jl` + `value_invention.jl`; Rust
> `earthsci-ast-rs/src/broad_phase.rs` + `value_invention.rs`. Cross-language
> conformance: the shared point-in-rectangle fixture
> (`pkg/earthsci-ast-rs/tests/fixtures/pushdown/overlap_gate_point_in_rect.esm`)
> materialises to the byte-identical support set `[1,2,4,9]` in both engines.

A `join` clause on a `faq` may be a **spatial OVERLAP gate** instead of an
`on` value-equality gate. It replaces uniform-grid bin-equality with **envelope
candidacy**: a contracted `(src_pos, tgt_pos)` tuple is admitted iff the two range
positions are in a **broad-phase candidate set** computed once from two envelope
factor arrays. The narrow phase (exact rectangle / polygon test) stays as the
`faq`'s `filter`; the gate is ONLY the conservative broad phase.

**Wire form.** A join clause is either `{ "on": [[l, r], …] }` (§5.3) **or**:

```json
{ "overlap": { "src_env": ["X","Y"], "tgt_env": ["W","S","E","N"], "eps": 0.0 } }
```

* `src_env` names the **QUERY**-side envelope factors; `tgt_env` the **INDEXED**
  (cell) side. Each is a list of **const-array factor names** interpreted as
  per-position envelopes, of arity **1, 2, or 4** (both sides independent):
  * **4 names** → rectangles `[xmin, ymin, xmax, ymax]` (e.g. cells `[W,S,E,N]`);
  * **2 names** → points `[x, y]` → the degenerate envelope `(x, y, x, y)`;
  * **1 name** → a `[pos, verts, coord]` 3-D ring factor → its axis-aligned bbox,
    remapped to `(xmin, ymin, xmax, ymax)`.
* A factor's FIRST axis is its position axis, and each side's factors share that
  axis's index set, which names the join range (like an `on` key column):
  `src_env` → the source loop symbol, `tgt_env` → the target loop symbol. For the
  2- and 4-name forms each factor is 1-D, so this is its only axis; for the
  1-name form it is the ring stack's `pos` axis. A factor whose rank does not
  match its list's arity (1-D for 2 or 4 names, 3-D for 1 name) is an error.
* `eps ≥ 0` (default `0.0`) inflates BOTH envelopes of a pair OUTWARD by `eps`
  (`xmin−=eps, ymin−=eps, xmax+=eps, ymax+=eps`) before the intersection test.

**Join names are REFERENCES, and flattening namespaces them (normative).** Every
name a `join` clause carries — an `on` key column, and an `overlap` clause's
`src_env` / `tgt_env` envelope factors — is a variable reference that merely
happens to be **encoded as a plain string** rather than as an expression child.
It is not structural metadata. So when a component is flattened into a coupled
system, a binding **MUST** dot-namespace those names by the same rule it applies
to any other reference, gated on the component's **declared local names** (its
own variables plus its subsystem keys):

* a name the node **BINDS** as a loop symbol — an `output_idx` entry or a
  `ranges` key of *that* node — is left alone, and this test comes **FIRST**;
* otherwise a bare name that IS a declared local variable takes the
  `<component>.` prefix;
* a dotted name whose head is a local subsystem key takes the prefix;
* **anything else is left alone** — a document-scoped index set named by an `on`
  key column (§5.3), or an already-qualified cross-component reference. Index-set
  names are a document-scoped registry and are never component-prefixed.

The gate is what lets ONE rule serve both clause kinds: `on` key columns are
polymorphic (a loop symbol, an index set, or a value-invention bin buffer) while
`src_env` / `tgt_env` are always factor variables, and "is it declared here?"
separates them without consulting the index-set registry.

**Binders shadow declarations, and the ordering is normative.** The two tests can
both match, because esm-spec §4.3.1 explicitly permits one string to be a
variable reference in most contexts and an index symbol inside a `faq`'s
`output_idx` / `expr` / `ranges` keys — so a component may legally declare a
variable named `src` while one of its aggregates binds `src` as a range. Inside
that node the string denotes the **loop symbol**, and an `on` key column is
resolved against **that node's own ranges** (the materializer's
`vi_join_index_sym`, the interpreter's `join_sym_for_key`). Prefixing a shadowed
symbol therefore makes the column resolve to nothing — the declared-local gate
alone silently breaks a legal document. The binder set is **node-local**: the
loop symbols of the node carrying the clause, not those of any enclosing node.
That is both sufficient (a join column never names an enclosing node's symbol —
it is resolved against its own node's ranges) and the reason every binding can
implement the identical rule without threading a lexical scope through the pass.

The reason this is normative rather than a matter of taste is that the engines
resolve these names against the **variable registry**, which after flattening is
the namespaced one — not against a positional or component-local scope. This is
the property that distinguishes them from the loop symbols in `output_idx` /
`ranges` keys / an `integral`'s `var`, which a binding MUST NOT namespace
because the array interpreter resolves those positionally against the loop
bindings. Concretely, a materializer looks an envelope factor up as a variable
(to read the first-axis shape index set that names its join range) and as a const array
(to read the envelope values); a name left bare against a namespaced registry
resolves to nothing, and a bare name in a coupled system holding two components
that each declare `W` would be ambiguous even if it did. Note too that the same
factors typically appear in the node's own `args` as expression children, which
ARE namespaced — a node must not spell one factor two ways.

**A `variable_map` MUST carry join names with it (normative).** A `variable_map`
whose transform REMOVES the target parameter from the flattened system
(`param_to_var`, `conversion_factor`, or an absent transform) substitutes
`from` for `to` throughout the expression tree. Because `join` names are
references but not expression children, the ordinary substitution walk does not
reach them, so a binding MUST additionally rename `to` → `from` inside every
`join` clause. Otherwise the join names a variable the flattened system no longer
declares and materialisation fails. The case this exists for is an
overlap-gated producer over a coupled buffer: `tgt_env = ["ISRM.src_W", …]`
where an `ISRM_SR.src_W -> ISRM.src_W` map has already removed `ISRM.src_W`.

> A binding whose flattener renders equations to STRINGS rather than to trees
> (currently TypeScript, and Go for equations) discards `join` at that boundary
> and has nothing to namespace there; the obligation applies wherever the
> flattened form preserves the node.

**Broad-phase contract (normative).** `broad_phase_candidates(query_envs,
cell_envs, eps)` returns **every** `(qi, cj)` whose eps-inflated 2-D envelopes
intersect, under a **CLOSED** per-axis AABB predicate (edge-touching admitted):
`q.xmin ≤ c.xmax ∧ c.xmin ≤ q.xmax ∧ q.ymin ≤ c.ymax ∧ c.ymin ≤ q.ymax`. The
result is:

1. **Conservative.** A SUPERSET of true geometric overlaps — any pair whose
   geometries actually overlap has intersecting envelopes and so appears (with
   `eps ≥ 0`). Missing a true overlap is impossible by construction.
2. **Monotone in `eps`.** `candidates(eps=δ) ⊇ candidates(eps=0)` for `δ ≥ 0`.
3. **Deterministic.** SORTED ascending by `(qi, cj)`; a spatial-index fast path
   (rstar R*-tree / STRtree) MUST return a set byte-identical to the brute-force
   `O(nq·nc)` oracle for the same `eps` (both use the closed predicate).

**Join admission.** The gate admits a binding iff `(pos_src, pos_tgt)` is in the
candidate set (positions 1-based, matching the enumeration bindings). The gate's
candidate set is built ONCE per node (not per tuple).

An overlap gate **DRIVES enumeration** of the `faq` it is attached to in the
shapes below, subject to the fallback allowance. This applies to ordinary dense
reductions and index-set-producing `distinct` producers, and a binding MUST NOT
restrict the driver to the producer. When driven, the gate binds its two gated
symbols from the candidate set at a cost of `O(|candidates|·∏ungated)`. Which
side is **keyed**, reduced, or output is FREE: the gate
resolves `src_env` → one loop symbol and `tgt_env` → the other purely from each
side's declared 1-D shape, and the `faq`'s own `output_idx` decides the
result's orientation independently. Concretely:

* both gated symbols contracted ⇒ if they are the node's only contracted axes,
  visit candidate pairs in the full product's fold order, ordered first by
  the outer contracted axis's position and then by the inner one's. With
  additional contracted axes, a driver walks the ranges in their usual order,
  with the later gated axis enumerating only the candidate partners of the
  earlier one's current position (§5.24.2 extends this to several gates);
* one gated symbol already bound (it is an **output** index of a dense
  `faq`) and the other contracted ⇒ the contracted one enumerates only that
  bound position's candidate partners, in the same ascending order its own range
  would have visited them;
* both gated symbols bound ⇒ a single membership test.

**Identity fill (normative).** Driving means an output position with NO candidate
pair is never visited. Such a position MUST be filled with the semiring's
`0̄` — the empty-⊕-reduction identity of §5.6 (`0` for `(+,·)`) — exactly as if
the full product had run and every tuple had been rejected. It is not a hole, not
`NaN`, and not left at whatever the buffer previously held. An emission record
that falls outside the grid, or a grid cell containing no record, therefore reads
as `0` under the additive monoid.

The driver is a pure optimisation of the enumeration EXTENT, never of the
result: the emitted leaf set is exactly the set the membership test would have
admitted, in the same relative order. The three shapes above MUST be driven,
except that a binding MAY fall back to the full product when both gated axes
are contracted and there is an additional contracted axis. A binding MAY also
fall back for a shape outside those listed above when it cannot preserve the
⊕-accumulation order with a driver. The fallback applies the same membership
test in the full product's fold order. The materialised member set is
likewise IDENTICAL to the full-product path — the gate is conservative, so it
only skips tuples the narrow `filter` would have rejected. Because the broad
phase compares only floating-point envelopes but the emitted **keys are integer**
(§5.5.1), the `distinct` member set is byte-identical across bindings regardless
of the candidate-generation backend.

**Derived-set `member_factor` and `gated_select` pushdown.** A `kind:"derived"`
index set produced by an overlap-gated `distinct` `faq` carries
`from_faq:"<producer id>"` and MAY carry `member_factor:"<var>"` — the buffer that
receives the surviving member key per invented position (Hook 1: fed back as a
`const` factor so a `faq` ranging over the compact derived axis can gather
the full-grid rows that axis selects). Gathering on the compact axis is what
downstream `faq` nodes do; it is not a claim about ORIENTATION. A `faq` that
reduces OVER the compact axis and outputs another one gathers exactly the same
way, and so does one whose envelope factors are themselves such gathers — which
is the case for the binning `faq` the pushdown desugar rewrites (§5.5.7). An
overlap gate's `src_env` / `tgt_env` factors MUST be build-time const-array data
by the time the broad phase runs; a factor that lives on a derived axis is
therefore materialised AFTER the axis is sized and its `member_factor` is fed
back, and before join-gate resolution. A
provider whose axis is `gated_by:"<derived set>"` is DEFERRED past value-invention
and then fetched with a `Selection` built from the materialised members **in
sorted order** — the compact slab only, never a wholesale fetch (the `gated_select`
pushdown; the Rust EarthSciIO `DataLoader.select` / `Selection` seam). This edge
is specified here for Python/Go/TS; the current Rust slice implements the
overlap-gate broad phase + candidate-driven producer (the support-set derivation)
and leaves the const-tier gated-provider fetch to the loader integration.

`gated_by` is ONE member of the per-axis loader-selection vocabulary a data
loader may declare directly (esm-spec §8.9.2): `"all"`, `{"fixed": i}` (take one
index, drop the axis), `{"range": {...}}` (a half-open strided window, axis
kept), `{"gated_by": "<set>"}` (deferred + member-sliced, above). A binding MUST
accept the same vocabulary wherever a selection is written — a loader's `select`,
a variable's `select`, and the pushdown record's gate definition — so the spelling
an author writes and the spelling the rewrite generates are one thing. Only
`gated_by` defers; the other three are resolvable at read time, and whether they
are pushed down to the reader or applied after the read MUST NOT change the
delivered array.

**The provider key (normative).** A binding that accepts injected data
providers — `prepare(providers=...)`, `simulate(providers=...)`, or a forcing
buffer seeded from a conformance manifest's `inputs` — MUST key each provider by
the **consuming parameter's flattened name**, `"<ModelPath>.<param>"`
(`"Ingest.lon"`, `"Parent.Child.lon"`). It MUST NOT require a source-qualified
spelling.

This is the only spelling that names one loaded field and every loaded field.
From esm 1.0.0 a data source declares no variables, so there is no loader-side
name left (§8.5); `"<Source>.<file_variable>"` is ambiguous, because two
parameters may read one `file_variable` with different `select` or
`unit_conversion` bindings; and `"<Source>.<param>"` is ambiguous, because two
models may declare the same parameter name against one source. Both also name
entities the document no longer relates.

A binding MAY additionally accept a `"<Source>.<file_variable>"` key as an alias
onto the consumer it routes to, provided the routing is DERIVED from the
document's `update` rules rather than inferred from a matching name tail. A
tail-matching fallback is not conformant on its own: it makes the binding depend
on a name coincidence where the document states a relation.

`record_filter.require_finite` is stated in the reader's vocabulary and names
`file_variable` names (esm-spec §8.9), not the consuming parameters'. A source
MAY filter on a column no parameter reads, so a binding MUST fetch such a column
in order to compute the mask.

**Loader-discovered extents.** A loader declaring `extent: {"metaparameter": M}`
(esm-spec §8.9.4) is materialised BEFORE metaparameters are closed, and the
length of its delivered record axis binds `M`. Bindings MUST (a) sample such a
loader exactly once, reusing that array rather than re-reading it when the
provider is later injected, (b) reject a loader whose variables disagree on the
count, naming both, and (c) reject a caller binding of `M` that contradicts the
discovered value rather than silently preferring either.

#### 5.5.7 Projection-pushdown desugar — recognised patterns (normative)

> The AUTOMATIC rewrite (`desugar_pushdown`) that turns the natural math into
> the §5.5.6 constructs, so an author writes NO derived index set, NO `distinct`
> producer and NO `gated_select`. Reference implementation: Julia
> `EarthSciAST.jl/src/pushdown_rewrite.jl`. Cross-language conformance: the
> `tests/conformance/pushdown/` corpus — a manifest of input/golden document
> pairs, one per recognised shape, compared as parsed JSON.

The rewrite is a **narrow pattern recogniser**, not a general optimiser. It MUST
return a document it does not recognise unchanged (equal as parsed JSON, so its
canonical emission is byte-identical), and it MUST be idempotent and pure:
re-running it on its own output returns that output unchanged (the
provenance record `metadata.x_esd.pushdown` is the guard), and the input document
is never mutated.

**Equation order in the rewritten model is CANONICAL, and the order is
normative.** After the rewrite, a model's `equations` array holds, in this order:

1. every equation whose LHS is **not** a bare variable — the derivative
   equations and the generated `distinct` producer — each keeping its relative
   input order;
2. every **definition** (bare-variable LHS), sorted by the defined name,
   lexicographically by UTF-8 code point.

This is a requirement, not an artifact of one implementation. The rewrite
generates member buffers and per-rect cell gathers while walking the model's
variable collection, and a binding whose variable map is a hash map (Julia's
`Dict`, Go's `map`, Rust's `HashMap`) would otherwise emit them in an order that
varies with the hash seed — making the emitted document unstable run to run, let
alone across languages. Canonicalizing is the only way the
`tests/conformance/pushdown/` goldens can be compared as ordered arrays at all.

A binding whose collections happen to preserve insertion order must still apply
this ordering rather than relying on append order: appending is deterministic
for that binding but does not agree with the others. Comparing the `equations`
array as an unordered multiset is NOT an acceptable substitute — it would accept
exactly the hash-order instability this rule exists to exclude.

**The BINNING `faq`.** The pattern's core is a `+`-semiring `faq` over
exactly two 1-D index sets — a CELL set `C` and a RECORD set `R` — whose body
carries a **containment predicate**: an `and`/`*` of comparisons, each between a
factor subscripted by the cell symbol and one subscripted by the record symbol.
It is parsed into the §5.5.6 envelopes, `tgt_env` always the four cell bounds
`[xmin, ymin, xmax, ymax]`. TWO predicate shapes MUST be recognised, told apart
by how many DISTINCT record-side factors appear and how many cell-side bounds
each carries:

| | record-side factors | bounds each | `src_env` |
|---|---|---|---|
| **point-in-rectangle** | 2 | a min AND a max | `[Px, Py]` (arity 2) |
| **envelope overlap** | 4 | exactly ONE | `[rxmin, rymin, rxmax, rymax]` (arity 4) |

The second is the 2-D AABB test `cxmin ≤ rxmax ∧ rxmin ≤ cxmax ∧ cymin ≤ rymax
∧ rymin ≤ cymax` — a record with EXTENT (a polygon's or a line's bounding box)
rather than a position. The exact geometry stays the `faq`'s own narrow
phase, exactly as the point shape leaves the strict-vs-closed edge case to its
`filter`; this is only the broad phase around it. §5.5.6 already admits an
arity-4 envelope on either side independently, so nothing downstream of the
parse changes: the derived set, producer, member factor, cell gathers and
`gated_select` are arity-agnostic.

Either way a bound's KIND is identified by the ORIENTATION of its comparison,
never by the authored order, so the comparisons may be written in any sequence
and either direction. In the envelope shape a record factor bounded BELOW by a
cell factor is that axis's record MAXIMUM.

**Which two comparisons share an axis is NOT determined by the predicate, and
need not be.** The envelope predicate is a perfect matching between the four
cell factors and the four record factors; `(cxmin≤rxmax, rxmin≤cxmax)` and
`(cxmin≤rxmax, rymin≤cymax)` are structurally indistinguishable groupings, and
no rule can recover the author's intent from the conjunction alone. It does not
matter: §5.5.6's broad phase is the conjunction of the same four inequalities
under ANY pairing that puts one lower and one upper bound in each axis, because
each emitted inequality pairs an envelope entry with the partner it was matched
to. The axis LABELS are a relabelling the AABB predicate is invariant under. A
binding MUST therefore pair deterministically — by order of first appearance —
and MUST NOT reject a predicate for being ambiguous, nor infer axes from factor
NAMES.

Both **orientations** of that `faq` are recognised. Which axis is the output
is decided by the `faq`'s own `output_idx`. For a POINT predicate, which
symbol is the cell is decided by the predicate too — the rect side carries four
bound factors against the point side's two coordinates, and only one assignment
parses. An ENVELOPE predicate is **symmetric** and parses BOTH ways, so there
the orientation comes from the surrounding pattern instead, never from position:
the forward arm's cell set is the mat-vec array's first axis (below), and a
mirror is matched only against the `C`/`R` the forward arm already fixed. A
binding MUST NOT resolve a symmetric predicate by taking whichever reading it
tried first without that context.

| | FORWARD `E[c] = Σ_{r∈R} […]` | MIRRORED `P[r] = Σ_{c∈C} […]` |
|---|---|---|
| observed shape | `[C]` | `[R]` |
| reduces over | records | cells |
| rewrite emits | the full construct set, below | the GATE only |

**FORWARD arm (full desugar).** When the binning observed `E[c]` also feeds a
provider-backed mat-vec `conc[out] = Σ_{c∈C} A[c, out] · E[c]` with `A` a rank-2
parameter shaped `[C, out]`, the rewrite emits:

1. a `kind:"derived"` index set `pd_support__<C>` with `from_faq` naming (2) and
   `member_factor` naming (4);
2. a `distinct:true`, `bool_and_or` producer over `R × C` carrying the derived
   `join.overlap` clause, the containment comparisons as its `filter`, and
   `key: <cell symbol>` — the scalar integer key is what makes the produced
   member set CELL-oriented;
3. an `unknown` member variable and (4) a `parameter` member factor, both shaped
   on the derived set;
4. one observed cell-gather per **cell-axis array the binning bodies read** (an
   `unknown` defined by a bare-variable equation),
   `pd_cell__<C>__<F>[c, …] = F[member_factor[c], …]`, its first axis the
   derived set — see "Cell-axis arrays" below, which is normative;
5. `E`'s reduction axis and declared shape re-pointed onto the derived set, its
   cell-axis references rewritten to the gathers of (4), **and the derived
   `join.overlap` clause attached** — with `tgt_env` naming the envelope gathers
   of (4), i.e. the envelopes in the COMPACT index space `E` now ranges over;
6. `A`'s first axis re-pointed onto the derived set, and a provenance record
   `metadata.x_esd.pushdown` whose `gated_select` names the derived set, the
   gated axis, and the (sorted) list of gated arrays.

Emitting (5)'s gate is what stops the rewritten `E` from still visiting
`|support| × |R|` pairs; with it, §5.5.6's driver makes the `faq` cost
`O(|candidates|)`.

**Cell-axis arrays (normative).** Re-pointing `E`'s reduction range renumbers
the cell symbol: after the rewrite it counts SUPPORT positions, and support
position `i` is grid cell `member_factor[i]`. Every array the binning body reads
through that symbol must be renumbered with it. The gather family of (4) is
therefore **not** the four envelope bounds — it is every array `F` such that

* `F`'s declared `shape[0]` is the cell index set `C`, **and**
* the body subscripts `F` with the bare cell symbol.

Both subscript spellings on such an `F` MUST be carried, and by the SAME gather:
the full subscript `index(F, c, v, d)`, and the PARTIAL subscript `index(F, c)`
that yields the trailing slice — the spelling a rank-3 `[C, vertex, xy]` ring
stack takes when it is bound to a `lib/geometry.esm` overlap-area definition's
ring parameter. This is why the
gather MUST be **rank-preserving**: `pd_cell__<C>__<F>` is declared
`[pd_support__<C>, …F's trailing axes]` and defined by a map (not a reduction)
whose `output_idx` names the support symbol and one generated symbol per
trailing axis, so substituting the gather's name for `F` leaves every use of it
well-typed. Generated trailing symbols MUST NOT be able to capture an authored
one; the reference implementation names them `pd_t0`, `pd_t1`, ….

Gathering only the envelope bounds is a **wrong-numbers defect**, not a
performance one: the remaining cell-axis arrays keep pointing at the full grid
while the axis they are indexed on has become compact, so the body reads
full-grid values at support positions and no diagnostic fires anywhere. A
binding MUST NOT emit the rewrite in that state.

Two reads are deliberately NOT gathered, and MUST NOT be:

* an array whose `shape[0]` is **not** `C`. A flat-offset gather into another
  axis — `index(Temperature, layer · N_C + c)`, over an `[all_cells]`
  declaration — is not on the cell axis, stays full-grid, and is still correct
  after the rewrite because nothing about it moved;
* a cell-axis array indexed **without** the cell symbol. It reads the full-grid
  array at a full-grid position, which the rewrite does not disturb.

A cell-axis array read at a COMPUTED cell position — `index(F, c + 1)`, or any
subscript that mentions the cell symbol without being it — cannot be re-pointed:
the compact axis is a renumbering, and no arithmetic on a support position
survives it. A binding MUST reject such a document with a hard error,
`pushdown_computed_cell_position` (§7.1), naming the array and the subscript
(fixture: `tests/conformance/pushdown/fixtures/pushdown_computed_cell_position.esm`,
whose manifest entry carries `"error"`). Declining silently is not permitted, and neither is
emitting the rewrite anyway: the first hides an ungated whole-array fetch, the
second produces wrong numbers.

**MIRRORED arm (gate only).** A per-record binning `faq` receives ONLY the
`join.overlap` clause. It MUST NOT receive a derived index set, a producer, a
member factor, a gathered rect family, or a `gated_select` entry, and its
`shape`, `output_idx` and `ranges` MUST be left untouched. The reasons are
normative, not stylistic:

* it wants the **full** record axis — every record keeps a value, and a record
  contained by no cell reduces to the semiring identity under §5.5.6's
  identity-fill rule. There is nothing to compact;
* its cell axis is therefore NOT re-pointed, so its envelope factors are the
  document's own const-array rect factors, unrewritten.

A mirrored `faq` consequently gets no provider gating: nothing it reads is
sliced to a support set.

The mirrored arm is a **rider, not a trigger**: mirrors are collected only after
the forward pattern has fixed `C` and `R`. A document containing only mirrored
binning aggregates is not rewritten.

**Surviving definition references (esm-spec §9.6.4).** Under Option B an
`apply_operator` reference survives load, so the binning body handed
to the desugar MAY be a reference rather than the containment `ifelse` itself.
esm-spec §9.6.4 rule 4 — "patterns do not see through surviving references" —
scopes to the §9.6.3 rewrite-rule ENGINE; this desugar is a different consumer
and **rule 2 governs it**: a reference denotes its expansion. Normatively:

> **Whether the pushdown fires MUST NOT depend on whether the author factored
> the binning body through an `operators` entry.** A binding
> implementation MUST recognise a factored body exactly as it recognises the
> body's expansion. How it recognises it is the implementation's choice;
> agreeing with the expansion is not. Per esm-spec §9.6.4 rule 2 an
> implementation SHOULD analyse the referenced body once per binding shape
> rather than match on `Expand(tree)`.

Emission is separately constrained, and in the opposite direction. The rewrite
MUST re-point the rect factors by editing the **call site** — the reference's
`bindings`, and the `faq`'s own `ranges` / `shape` / `args` / `join` — and
MUST NOT edit the referenced definition `body`. The body is shared across call
sites and is lowered once at the build boundary, which is what Option B exists
for. Both binding spellings carry a rect factor and both MUST be re-pointed: the
bare factor name (`{"xmin": "src_W"}`) and the subscripted expression
(`{"lo_x": index(src_W, c)}`).

The generated producer `filter` keeps the FULL-GRID rect references. When the
containment `ifelse` lies inside the body of a definition `T`, the filter is NOT
copied out of the body's expansion: the desugar adds the **derived definition**
`T__pd_filter` to the model's `operators` — `params` the parameters
of `T` its comparisons read, in `T`'s declared order; `body` those comparisons
as a `*` (the same form a longhand filter takes) — and the filter is a reference
to it, each parameter bound exactly as the representative's call site binds it
before that call site is re-pointed. A containment nested several definitions
deep gets one derived definition per definition on the way, each body a reference
to the next. A derived name that would replace a different declaration already
in the registry is an error.

Consequently a rect factor named **free** in a definition body — reachable from
neither the call site's `bindings` nor the `faq`'s `args` — cannot be
re-pointed, and leaving it would index the compact per-support cell gathers with
full-grid positions. That is a wrong-numbers defect, so it MUST be rejected, with
diagnostic `operator_body_references_pushdown_rewritten_variable`. The remedy is
to bind the value through the definition's params.

**Residual diagnostic.** The desugar MUST NOT decline silently on a document it
can see is join-shaped. When a `faq` is the rank-1 factor of a `+`-semiring
mat-vec against a provider-backed rank-2 parameter (the join position) AND is
itself a `+`-`faq` over two 1-D index sets whose output axis is that
parameter's first axis, but its containment predicate cannot be recovered, the
implementation MUST emit a diagnostic naming the variable and stating the
consequence — the provider-backed array is fetched WHOLESALE. The records are
conformance-pinned by the `pushdown/unreadable_join` corpus fixture: `code`
(`pushdown_join_unrecognised`), `variable`, `consumer`, `array`, `index_set`,
`reason` (`predicate_unparsed` when a predicate was found but read as neither
containment shape; `surviving_template_reference` when the body carries a
reference that could not be expanded for matching), `template` (the referenced
definition's name, or null) and `consequence`, sorted by
`(variable, consumer, array)`. Human-readable text is not part of the contract.

This is a diagnostic, **not** a rejection: the desugar's contract is that a
document it does not recognise comes back byte-identical, and a `faq` with
no containment predicate at all is a legitimately dense reduction, not a defect —
"not a join" and "a join I could not read" MUST be kept apart, and only the
latter is reported.

**Soundness guard.** Every arm fires only when the reduction's semiring is the
additive `(+, 0)` monoid. A `max_product` / `min_sum` / etc. `faq` of the
same shape MUST be left untouched — the gate is conservative and the identity
fill is semiring-specific, and the rewrite does not attempt to reason about
either for a non-additive monoid.

#### 5.5.8 Value-equality (`join.on`) gate (normative)

> The equality mirror of §5.5.6. Reference implementation: Rust
> `earthsci-ast-rs/src/join.rs` (resolution) + `src/relational.rs::equijoin`
> (the match set) + `src/simulate_array/eval.rs` (the driver, shared verbatim
> with the overlap gate). Cross-language conformance: the shared fixture
> `tests/valid/faq/join_on_data_columns.esm`.

A `join` clause on a `faq` spelled `{ "on": [[l, r], …] }` (§5.3) is a
**value-equality gate**. Its relational semantics were already fixed — inner
only, many-to-many defined (`m·n` product terms), unmatched rows contribute the
additive identity `0̄`, exact-equality keys only with **floats forbidden**. This
section fixes the two things that were left implementation-defined and that
together decide whether the construct is usable at scale: **what a key column
may name**, and **that the gate drives enumeration**.

**Key columns are polymorphic (normative).** Each side of a pair names, in this
precedence order — the same "binders shadow declarations" order §5.5.6 fixes for
namespacing:

1. a **loop symbol** of the node carrying the clause, or the **index set** one of
   its ranges draws `{from}`. The key values are that set's declared members (a
   categorical set) or its integer IDs (an interval), known at build time. A
   **ragged** or **derived** set has no such values, and a key that names a
   range over one this way is refused (`join_key_kind`, below).
2. otherwise a **data column**: a declared **1-D variable** whose single shape
   index set names one of that node's ranges. Its values are the key values,
   read as data. The variable may be supplied data or a computed observed, as
   long as it is build-time constant (below).

A binding **MUST** support both. Case 2 is not an exotic extension: a relational
port — EPA MOVES/NONROAD is the motivating one — joins one table's
`sourceTypeID` column against another's, and that is the overwhelming majority
of its joins. Encoding a key column as a categorical index set whose *members
are the key values* reaches the same equality classes and remains valid, but it
transcribes data into the schema; the legible form needs the column itself. A
name resolving to neither is a **build error**, not a silent no-op — with one
exception preserved from §5.3: a RIGHT key resolving to nothing, where the pair
is the degenerate positional case and the factors already combine on the shared
symbol.

**Direct keys at ragged and derived ranges are refused (normative).** A ragged
range binds the POSITION within each parent row (esm-spec §4.3.1 "Ragged
ranges"), so one position repeats across parent rows; a derived range's
positions are dense `1…n`, and its members are the sorted keys of its
`member_factor` (§5.5.6). The member and the position are different numbers,
and a case-1 key names neither unambiguously: summing the matched IDs `j`
against the derived members `[1, 2, 4, 9]` gives 16 by member and 10 by
position. A key that names a range over a `kind: "ragged"` or `kind: "derived"`
index set directly — the range's loop symbol, or the index set's name — therefore
MUST be refused with `join_key_kind`, with or without `syms`.

A declared 1-D data column over such a range (case 2) is not a direct key and
is not refused: its stored values are the key values. The derived set's own
`member_factor`, keyed over the derived range, compares the members and gives
16 above. A ragged key column supplies one stored key per slot position, and
each parent visits only its active slots. In
`tests/valid/faq/ragged_column_join_key.esm`, the row lengths are `[2, 1, 0]`
and the join and its equivalent filter both give `[20, 12, 0]`.
The explicit `filter` on the gathered member —
`index(src_cell_of_ppl, d) == j` for a derived range `d`,
`index(values, i, k) == j` for a ragged range `k` of parent `i` — compares the
same members. The index-set kinds are declared in the document, so the refusal
is structural and is reported by `validate()` (the table below); an evaluating
binding's build refuses the same document with the same code. Fixtures:
`tests/invalid/faq/build_time/join_key_kind_derived_index_set.esm` and
`join_key_kind_ragged_symbol.esm` (refused), and
`tests/conformance/static_array_semantics/fixtures/member_factor_join_key.esm`
(the `member_factor` key and the filter, both 16).

**Two ranges over one index set — a relation joined to ITSELF (normative).**
Case 2 resolves a data column to a loop symbol through the column's declared
AXIS, and that map is one-to-many the moment two of the node's ranges draw
`{from}` the same index set. Two ranges over one index set is an ordinary shape
— it is how §4.3.1 of `esm-spec.md` spells a prefix reduction — and the same
shape with a value-equality gate instead of an inequality `filter` is a
**self-join**, which a relational port needs (a row paired with its predecessor;
NONROAD's `nrstatesurrogate` county row paired with the state row of the same
table). The pair `[l, r]` names two columns and cannot say which symbol each is
read at, so the side assignment is fixed here.

Define a node's **canonical range order**: the `output_idx` symbols that are
ranges, in the order `output_idx` lists them, then the contracted symbols in
ascending Unicode code-point order of their names. This is not a new order — it
is the enumeration order a binding already walks, and the order the
partner-restricted drive shape below means by "the LATER of the two gated axes".

For one key, let `C` be the node's range symbols drawing that key's axis, in
canonical range order. Then:

* `|C| = 1` — unambiguous; both sides of a pair resolve to it. This is every
  join between two distinct relations, so nothing about such a join changes.
* `|C| = 2` — the **LEFT** key is read at `C[0]` and the **RIGHT** key at
  `C[1]`. Left-to-earlier is the reading the construct's grammar suggests: in a
  one-output self-join the output symbol is `C[0]`, so `[[prior_id, id]]` reads
  "for each output row, match the row whose `id` equals my `prior_id`".
* `|C| >= 3` and the clause carries no `syms` — a binding MUST **reject** the
  document (`join_side_ambiguous`), naming the candidates.
  Taking two of three would be a guess, and a guess here yields a plausible
  wrong number (the wrong neighbour's value) rather than a failure.

A clause MAY carry **`syms`**, a 2-element `[left, right]` array naming the two
range symbols its pairs are read at. Both entries MUST name ranges of the node.
When present it overrides the default for every pair in the clause; a key whose
axis the named symbol does not draw, or which names a different range symbol
outright, is a build error. `syms` is REQUIRED for the `|C| >= 3` case and is
how an author selects the other orientation. Being names the node BINDS,
`syms` is invisible to §5.5.6's dot-namespacing of join names and to
`variable_map` renaming — a binding MUST carry it through both unchanged.

**The default applies to case 2 only.** A key naming an INDEX SET (case 1) whose
name is drawn by several range symbols stays a build error, because the author
can already say which side is meant by naming the RANGE SYMBOL instead; only an
explicit `syms` resolves that one. The asymmetry is deliberate: adding the
capability must not remove a diagnostic. A binding that applied the default at
case 1 would silently turn `on: [["county", "i"]]`, with `i` and `j` both
drawing `county`, into a tautological pair and an ungated full product.

**The three refusals are STRUCTURAL, and are stated about the document
(normative).** Each is decidable from the single file — the node's `ranges`,
the document `index_sets`, the declared variable shapes and the clause itself
are all in it, so no evaluation, no runtime data and no other file are needed.
A binding MUST therefore reject them in `validate()`, not only wherever it
happens to resolve a join: an implementation that defers one to its evaluator
reports it under a different code, at a different phase, or not at all for a
document that is never simulated, and five bindings then disagree about a
defect that is plainly in the text. Each carries a code:

| code | the document does not … |
|---|---|
| `join_side_ambiguous` | … determine a range symbol for an `on` key. The key resolves through an index set — named outright, or the sole shape axis of the declared 1-D variable that names it — and that set is drawn `{from}` by more than one of the node's ranges while the clause carries no `syms`. TWO candidates are exempt **only** when the key is a data column, which is the default assignment above. |
| `join_syms_unknown_symbol` | … bind a `syms` entry: it is not a key of that node's `ranges`. Left unchecked the side resolves to no symbol at all, and §5.3's degenerate-positional rule then silently DROPS the pair — an ungated full product, reported as a number rather than as a failure. |
| `join_key_kind` | … give an `on` key one value per position: the key names a range over a `kind: "ragged"` or `kind: "derived"` index set directly, by that range's symbol or by the index set's name (above, "Direct keys at ragged and derived ranges are refused"). A declared data column over such a range is not refused. |

All three attach at the containing equation FIELD (`/models/<M>/equations/<i>/rhs`),
the pointer convention the other `faq` checks use, and one finding per
`faq` is enough.

A self-join introduces no new relational semantics and no new order: inner-only,
many-to-many, identity fill for an unmatched row, the rule-5 match set sorted by
canonical key, and the driven walk as an order-preserving subsequence of the
full product all hold unchanged. Cross-binding conformance: the shared fixtures
`tests/valid/faq/join_on_self_join.esm` (the default assignment) and
`join_on_self_join_syms.esm` (the explicit spelling, whose answer DIFFERS from
the default's, so a binding that parses `syms` and ignores it fails it), and the
three rejections under `tests/invalid/faq/build_time/`, pinned by
`(code, path)` in `tests/invalid/expected_errors.json` — which is what
`scripts/compare-conformance-outputs.py` enforces for every binding.

A **composite key** is a clause listing several pairs over the same two loop
symbols. It matches iff **every** pair agrees, which is tuple equality; the
canonical composite key is the tuple of the per-pair values, in the order the
pairs are listed (§5.5.1 rule 4). Several pairs over *different* symbol
pairs are several gates; so are several `join` clauses on one node. When a node
carries more than one gate, **every** gate restricts the admitted set — they
compose by conjunction — and **§5.24 says how a binding SHOULD drive that
conjunction**. This paragraph used to end "only ONE need DRIVE … which one
drives is a binding's choice and cannot change the result; the reference drives
the first in document order". Both halves of that were problems:

* Driving on one gate makes the node's cost a function of **where the author
  typed the clause**. Measured on a four-clause NONROAD roll-up, the best and
  worst orderings of one unchanged document differ by **45×** in wall clock;
  on a six-clause onroad emission-rate lookup the spread across the six
  single-clause choices is **66×**. §5.24 replaces the choice with a
  selectivity estimate and, more importantly, with the **intersection**.
* "Cannot change the result" was **false in the reference** until the fix
  recorded under "Key comparison is EXACT" below. It is a requirement, and a
  binding MUST make it true; it is not something that holds for free.

**The match set (normative).** The gate's admissible pair set is
`{ (pos_l, pos_r) : key_l(pos_l) = key_r(pos_r) }`, built **ONCE per node** (not
per tuple), where `pos` are the two symbols' own loop values — 1-based for an
index-set range, `lo..=hi` for a bare interval. It is the §5.5 rule-5 join:
**hashing may bucket only**, and the emitted pair list is ordered by the
**canonical key** first (§5.5.1 total order), then by left position, then by
right. Duplicate, reversed and permuted inputs therefore give a byte-identical
pair list. A binding that then drives in position-ascending order (see below)
derives that order from this one; both are pure functions of the input.

Cost is `O(|L| + |R| + |matches|)` plus one sort over the matched distinct keys
— never the `O(|L|·|R|)` product.

**An `on` gate DRIVES enumeration.** Everything §5.5.6 says about the overlap
gate's driver applies here **unchanged**, and a binding SHOULD implement one
driver for both: the gate binds its two gated symbols from the match set rather
than testing every tuple of the full product, so the cost is
`O(|matches|·∏ungated)` rather than `O(∏ranges)`, on **any** `faq`. The
three binding cases are the same three:

* both gated symbols contracted ⇒ drive from the sorted candidate PAIRS, then
  take the cartesian product with any ungated ranges;
* one gated symbol already bound (an **output** index) and the other contracted
  ⇒ the contracted one enumerates only that bound position's partners, in the
  same ascending order its own range would have visited them;
* both bound ⇒ a single membership test.

A fourth shape is worth naming because a relational rollup hits it as soon as it
also reduces over an unrelated axis (a MOVES emissions total summed over months
as well as over the two joined tables), and §5.5.6's first case does not cover
it: **both gated symbols contracted alongside OTHER contracted axes**, where the
pair list cannot bind the whole tuple. A binding SHOULD still drive it, by
walking the product in its usual order except that the LATER of the two gated
axes enumerates only the partners of the earlier one's current binding. That is
still the exact order-preserving subsequence — every axis before the later gated
one is untouched, and the later one drops precisely the non-candidate values, in
place — so it is bit-identical, and it removes the whole `N_later` factor. (This
is a SHOULD, not a MUST: unlike the three cases above, a binding that falls back
here is slower on a shape that is common but not universal.)

**Identity fill (normative).** As in §5.5.6: an output position with no
candidate pair is never visited and MUST read as the semiring's `0̄`. An
unmatched row is `0` under the additive monoid — not a hole, not `NaN`.

**The driver is a pure optimisation of the enumeration EXTENT** — the emitted
leaf set is exactly the set the equality test would have admitted, in the same
relative order, so the ⊕-reduction is bit-identical to the undriven full
product. A binding MAY fall back to the full product for a shape outside the
four above; that is slower and MUST give the same answer.

**Falling back is only safe if something still tests equality (normative).** An
overlap gate is a *conservative* broad phase whose narrow phase is the author's
own `filter`, so declining to drive it loses nothing. An `on` gate is **exact**:
it IS the semantics, and there is no author-supplied narrow phase behind it. A
binding therefore MUST make every path that does not consult the gate — a
whole-array/vectorised overlay, a compiled tape, a build-time observed
evaluator — still apply the equality. The reference does this by ALSO lowering
each resolved pair into a value-equality predicate ANDed into the node's
`filter`, which makes the fallback structurally correct everywhere and makes the
driven and undriven results directly comparable. A binding MUST NOT resolve an
`on` clause into a gate alone and leave a non-consulting path evaluating an
ungated product: that is silently wrong, not merely slow.

**Key-column data must be build-time constant by the time the gate is built**,
the same requirement §5.5.6 places on an overlap gate's envelope factors. A
binding that memoises the match set MUST NOT serve a stale one; the reference
keys its memo on the resolved gate's identity plus the lengths and a content
fingerprint of the data columns.

**What counts as build-time constant (normative).** A data column (case 2
above) is build-time constant when it is any of:

* an array supplied to the build: a column ingested from a `data_sources`
  entry whose source carries no `temporal` block (§5.7.2's `CONST` refinement),
  or a factor a caller provides;
* a shaped parameter carrying inline data (esm-spec §6.3);
* an unknown whose defining equation's right-hand side is an array `const`
  node;
* a **const-cadence computed observed**: an unknown whose defining equation
  computes it — a `faq`, a `makearray` or any other expression — from nothing
  but index symbols, index-set sizes, literals, inline `const` arrays, scalar
  parameters (baked, below) and other columns this list admits. It reads no
  state and not the independent variable.

The last case is build-time data exactly as the first three are: its value is
fixed once the document and its build-time inputs are, so it can be evaluated
once, before the gate is built. A binding MUST accept it as a key column, on
either side of a pair, and the gate drives enumeration over it exactly as over
any other key column (above): a computed key is not a reason to fall back to
the full product, which would turn an `O(|matches|)` node into an `O(∏ranges)`
one. The motivating shape is a relational port's derived key, computed from an index
(`want[k] = k + 7`) and joined against another table's column. Cross-binding
conformance: the shared fixtures
`tests/conformance/native_model_shapes/fixtures/join_on_computed_key_static.esm`
and its `_dynamic` twin (computed keys against a computed and a parameter
column), and
`tests/conformance/native_model_shapes/ingest/join_ingested_column_computed_key.esm`
(an ingested column against a computed key, which a binding evaluates on its
build-time path).

**A scalar parameter feeding a key column is BAKED (normative).** A key
computed from a scalar parameter — a relational port's `runYearID` or
`runCountyID` selecting the rows of one year or county — is build-time data like
any other input above: the parameter's value at the build (its
`parameter_overrides` entry or its `default`) is folded into the key column and
so into the match set. The parameter is then a **baked parameter**, the same
status a scalar parameter has when value invention reads it (a bin-key bin
width): a `remake` that changes it MUST be refused, naming the parameter and
telling the caller to build a new Problem, rather than silently keeping the
match set built from the old value. This holds identically under every compiler
— the interpreter bakes the parameter exactly as `native` does, so the two
agree on which `remake` calls succeed — and in every binding. A parameter that
feeds no key column, value-invention input or other build-time product stays
re-bindable as before.

A column whose value depends on a state or on the independent variable is not
build-time constant and cannot key a gate built once: the match set would go
stale as soon as that value moved.

**The lowered key comparison is EXACT, not the document's working precision
(normative).** The paragraph above makes the `filter` the load-bearing part of
the whole construct: it is what makes a non-driving clause exact, what makes
declining to drive safe, and what makes §5.24's choice of driver
result-neutral. A binding MUST therefore evaluate that comparison on the key
values **as stored**, in the widest precision it has, and MUST NOT narrow it to
the document's `domain.element_type` (§5.18). A join key is an exact-equality
value — an integer ID or a categorical member — so there is nothing to round;
`==` returns an exact 0/1 flag, so nothing downstream of it changes precision
either.

Getting this wrong is silent and it is not hypothetical. binary32 carries 24
mantissa bits, so at NONROAD `SCC` magnitudes (~2.3 × 10⁹) the representable
values are 256 apart: `2265007010` and `2265007015` are five apart and are the
**same** binary32 number. In the Rust reference the lowered predicate was built
during join resolution, which runs AFTER the precision-annotation pass, so it
carried no element type of its own and inherited the document's binary32. The
gate compared exact `i64` keys and separated the two SCCs; the filter did not.
The two therefore tested DIFFERENT equalities, and on
`moves.esm/fixtures/nr-logging-county.esm` merely reordering three `join`
clauses on one node changed 32 of the 144 emitted rows — two cohorts' emissions
summed into one output row. The fix is to mark the comparison binary64 where it
is built (`join.rs::equality_predicate` →
`precision_infer::mark_exact_key_comparison`), which is unconditional and does
not depend on the annotation pass having run.

A binding that lowers `join.on` to a predicate MUST evaluate that predicate
exactly over the key values, whatever precision context it is built in. A key
binary32 cannot represent is refused before evaluation (esm-spec §11.3.3 P8,
`key_precision_insufficient`).

**A non-integral declared key is refused (normative).** A DECLARED data column
— data supplied to the build: an ingested column, a caller-provided factor, a
shaped parameter carrying inline data, or a `const`-defined unknown — reaching
a binding as floating-point storage is admissible **only** where every value it
holds at a position the node's range reads is finite and exactly integral, and
is then an integer ID column. Anything else is a float key, whose equality is
not portable across bindings (§5.5.1 rule 1). A binding MUST reject such a
document at build with `float_join_key` (§7.1), naming the column, the position
and the value. Declining the gate and letting the lowered predicate compare the
floats is not conforming: it answers a document every other binding refuses.
Cross-binding conformance: `tests/conformance/join_keys/` (README there).

**A computed key column compares by exact numeric equality (normative).** The
integral-only rule above is about DATA, whose float storage may be an
accident of a file format. It does not apply to a const-cadence computed
observed used as a key column (the fourth case of the build-time-constant list
above): its values are what the document's own arithmetic produced, so a
binding MUST admit it as a key whatever its values and compare them by exact
IEEE-754 binary64 equality — the `==` the lowered equality predicate computes. A value matches exactly the values equal to it:
a non-integral value matches only an identical one, `+Inf` matches only `+Inf`
(and `-Inf` only `-Inf`), `+0` and `-0` match each other, and `NaN` matches
nothing. Such a value is neither an error nor a reason to decline the gate; the
gate still drives over it. The motivating case is a relational port's
`min` over a filtered set that admits no rows, which is `+Inf` (the `min`
identity, §5.6.1) and must simply match no row of the other side.

**The limit of that agreement.** A computed column holds the same values in
every binding when its arithmetic is built only from integer operations,
gathers and correctly rounded operations (`+ - * /`, `sqrt`, comparisons,
`min`/`max`, `floor`/`ceil`). A key computed through any other elementary
function (`exp`, `log`, `sin`, …) may differ from one binding to another by up
to the sum of the two bindings' bounds for it (one ulp each, and 10 ulps each
for `^`; esm-spec §4.2 "Accuracy", §5.18.1), so
`round(1e6 * sin(x))` or `exp(log(k))` can match a row in one binding and miss
it in another. Each binding still compares its own values exactly; which rows
such a key matches is outside the cross-binding contract.

**Exemption: Go's `^`, `sin`, `cos` and `tan`.** The Go binding evaluates `^`
with the standard library's `math.Pow`, which can be far outside the 10-ulp
bound (more than a hundred ulps for a non-integer exponent at a very large or
very small base), and `sin`, `cos` and `tan` with `math.Sin`, `math.Cos` and
`math.Tan`, whose argument reduction is too imprecise for the one-ulp bound
(7 ulps at `sin(π)`, thousands above about `1e5`). The Go binding is a
parsing and validation binding and is not meant to run models, so it is exempt
from the bounds for these four functions (formal/QUESTIONS.md Q-123), and
cross-binding comparisons that include Go leave its results for them out.

**Exemption: Rust XLA CPU power with subnormals.** The `^` accuracy bound
does not apply on the Rust XLA CPU backend when an operand or the correctly
rounded result is subnormal. For example, a runtime base of `2^-520`
squared may flush the result `2^-1040` to zero. For the IEEE special-value rules
in esm-spec §4.2, this backend may treat subnormal operands of `^` as signed
zeros. For example, `(-2^-1023)^0.5` may yield `+0` when the base is flushed
to `-0`, or NaN when the negative base is preserved.

**Exemption: the `jax` compiler.** Python's `jax` compiler is exempt from the
one-ulp bound and has the looser bounds of esm-spec §4.2 "Accuracy" instead. On
a CPU it may also flush subnormal operands and results to zero, in every
operation and not in `^` alone. For example, `x - floor(x)` at an `x` of
`-2^-1074` may yield `0` where the exact difference rounds to `1`.

### 5.6 Closed Semiring Registry (normative)

> This is the normative form of RFC `semiring-faq-unified-ir` §5.1 / §5.2 / §5.6.
> The `faq` node (canonical tag for the former `faq`) is a **semiring
> FAQ**: a reduction `⊕_C ⊗_k factor_k` over a set of index ranges. The semiring
> fixes the two operators and — critically for cross-binding agreement — their
> **identity elements**. These rules are exercised by the worked-example fixtures
> in `tests/valid/faq/` and the per-binding evaluator suites (see §5.6.4).

**Governing principle.** The `(⊕, ⊗)` operators and **both** identity elements
(`0̄`, the value of an empty `⊕`-reduction; `1̄`, the value of an empty
`⊗`-product) are fixed by the registry (§5.6.1) and **MUST NOT be written
into the file**. Two bindings that disagree on an identity disagree on the value
of an empty or degenerate contraction — a different model, not different
formatting — so the §5.2 tolerances do **not** apply to the identity contract
(an empty `sum_product` is exactly `0`, an empty `min_sum` is exactly `+∞`).

#### 5.6.1 The registry

The `semiring` field of a `faq` names how the terms are reduced (⊕), how the factors
of a term combine (⊗), and what an empty reduction gives. There are five, and a
document cannot add one:

| `semiring` | Use |
|---|---|
| `sum_product` *(default)* | sums of products: einsum, finite-volume and ESD discretizations |
| `max_product` | best path, saturation |
| `min_sum` *(tropical)* | shortest path, least cost |
| `max_sum` | longest path |
| `bool_and_or` *(relational)* | existence, `distinct`, join |

Illustration: `{"op": "faq", "semiring": "min_sum", …}` takes the minimum of its
terms, and gives `+∞` when there are none.

**Normative definition (Lean).**

- [`Esm.Semiring.Name`](formal/Esm/Semiring/Registry.lean),
  [`Esm.Semiring.Name.spelling`](formal/Esm/Semiring/Registry.lean): the closed list
  and its spellings.
- [`Esm.Semiring.Name.reduction`](formal/Esm/Semiring/Registry.lean): the reduction
  of each.
- [`Esm.Semiring.operations`](formal/Esm/Semiring/Laws.lean),
  [`Esm.Semiring.Carrier`](formal/Esm/Semiring/Laws.lean): ⊕, 0̄, ⊗ and 1̄ of each, and
  the numbers they are defined on.
- [`Esm.Semiring.operations_valid`](formal/Esm/Semiring/Laws.lean): the semiring laws
  hold there.
- [`Esm.Semiring.foldBoolM`](formal/Esm/Semiring/Registry.lean),
  [`Esm.Semiring.foldBoolM_except_perm`](formal/Esm/Semiring/Laws.lean),
  [`Esm.Expr.nonzeroTerm`](formal/Esm/Expr/Core.lean): a scalar `bool_and_or`
  reduction, its independence of the order, and which terms count as true.

**Also normative (not in Lean).**

- The schema (`esm-schema.json`, the `semiring` property on `ExpressionNode`)
  restates the identities inline and pins the `default` to `sum_product`.
- `bool_and_or` is the only index-set-producing semiring (it drives `distinct`,
  §5.5); the M1 numeric evaluators reject it for array-valued reductions — a `faq`
  with an output index that contracts another, other than a value-invention node
  (`distinct`, a `key`) or an addressable producer (`id`).
- Every numeric evaluator runs a scalar `bool_and_or` reduction, one with no output
  index, under every compiler. Tier: `tests/conformance/bool_and_or_reductions/`.

#### 5.6.2 Identity resolution and back-compat

Older files write only `reduce` (`"+"`, `"max"`, `"min"` or `"*"`), and newer ones
`semiring`. A file may have either, both or neither. An older file with
`reduce: "+"` means the same as one with `semiring: "sum_product"`.

**Normative definition (Lean).**

- [`Esm.Semiring.resolveReduction`](formal/Esm/Semiring/Registry.lean): which
  reduction a node has, from its two fields.
- [`Esm.Semiring.Name.parse`](formal/Esm/Semiring/Registry.lean): an unregistered
  `semiring` is an error.
- [`Esm.Expr.faqIdentity`](formal/Esm/Expr/Core.lean): the value of an empty reduction,
  for a `reduce` as for a `semiring`.

**Also normative (not in Lean).**

- An unregistered `semiring` is a schema violation (enum constraint), so
  non-evaluating bindings reject it at validation time
  (`tests/invalid/faq/unregistered_semiring.esm`).

#### 5.6.3 Empty / degenerate reductions

A reduction can have no terms: an empty range (`{"j": [1, 0]}`), an empty categorical
set, a mesh cell with no neighbours, or a `filter` or `join` that admits nothing. Its
value is then the identity of its semiring, which the registry fixes and the file
never states.

Illustration: an empty `sum_product` is `0`, and an empty `min_sum` is `+∞`.

**Normative definition (Lean).**

- [`Esm.Expr.faqIdentity`](formal/Esm/Expr/Core.lean): the identity of each reduction.
- [`Esm.Expr.evalFaq`](formal/Esm/Expr/Core.lean): each cell starts from it, and a
  tuple that a `filter` or `join` leaves out adds nothing.
- [`Esm.Expr.faqFold_empty_range`](formal/Esm/Expr/Core.lean),
  [`Esm.Expr.faqFold_unmatched_right`](formal/Esm/Expr/Core.lean): an empty range, and a
  row without a partner, give the identity.

**Also normative (not in Lean).**

- The non-finite identities are not integrable as ODE rates, so they are asserted at
  the per-binding unit level rather than through a solve.

#### 5.6.4 Index-set registry and the `faq` tag

A `ranges` entry MAY be a dense `[lo, hi]` / `[lo, step, hi]` tuple **or** an
index-set reference `{"from": <name>}` / `{"from": <name>, "of": [<parents>]}`
resolved against the document `index_sets` registry (RFC §5.2): `interval` →
`[1, size]`, `categorical` → `[1, |members|]`, `ragged` → a per-cell dynamic
bound `[1, offsets[i]]` over POSITIONS (below). An undeclared `from` name is a
hard error — no implicit interval is inferred. The canonical tag is
`op: "faq"`. The earlier spellings `op: "arrayop"` (removed at 0.8.0) and
`op: "aggregate"` (a deprecated alias from 1.1.0, removed at 2.0.0) are not
accepted: both are `removed_op` (§7, docs/content/rfcs/faq-node-rename.md).

**Ragged ranges bind positions (normative; esm-spec §4.3.1 "Ragged ranges").**
A range `{"from": <ragged set>, "of": ["i"]}` binds the POSITION `k` in
`1..offsets[i]`: `offsets` is the per-parent LENGTH (not a cumulative offset),
and `values` is a PADDED `[parent, max length]` array that the body gathers
explicitly, `index(values, i, k)`. Every evaluating binding MUST bind positions,
not members, in an ordinary `faq`, and every binding's `validate()` MUST reject a
`faq` whose ragged range's `values` array its body (`expr` / `filter`) never
reads, with `ragged_values_not_gathered` at the containing expression field —
such a body reads positions where members were meant. The check follows
`apply_operator` references (§9.6.9) and direct observed aliases in the
enclosing component. A qualified factor matches its full path. A scoped suffix
can match a bare factor when the component has no local declaration of that
factor. The check is deferred for a set the document
does not declare. **The one exception is value invention:** a
value-invention `faq` (`distinct: true`, a `key`, or a `distinct` body,
§5.5) binds the member
`values[i, k]` itself, so no gather is authored and the check does not apply.
Positive control: `tests/valid/faq/ragged_member_gather.esm` (10, 50, 150);
rejection: `tests/invalid/faq/ragged_values_not_gathered.esm`.
The paired fixtures `ragged_member_gather_template.esm` and
`ragged_values_not_gathered_template.esm` exercise reads through nested references.
`ragged_member_gather_alias.esm` covers alias chains.
`ragged_values_factor_collision.esm` and
`ragged_values_qualified_factor_collision.esm` cover factors with shared suffixes.

**A shaped variable inside a `faq` is read through `index` (normative; esm-spec
§4.3.1 "Shaped variables inside a `faq` are read through `index`").** A `faq`'s
`expr` or `filter` that reads a variable declared with a non-empty `shape` by
BARE name in an elementwise position MUST be rejected with
`faq_bare_array_operand`: by every binding's `validate()` at the containing
expression field, and by every evaluating binding at build. `validate()` runs on
the authored equations of every model and inline subsystem, from declared
shapes; a definition application is opaque there (an array bound to one of its
arguments is not a bare read), and a binding that expands definitions at load
checks the authored form. The build runs on the flattened, definition-expanded
system against declared and inferred shapes, so a bare name a definition binding
delivers is refused before evaluation. A variable an observed or recurrence
definition's left-hand side names is exempt (its bare self-read is
`recurrence_not_wellfounded` / `observed_cycle`); a derivative's left-hand side
exempts nothing. As defense in depth, Rust's per-cell filter gate faults
(`E_TREEWALK_FILTER_UNALIGNED`) on an array-valued filter it cannot align, and
Python's whole-box and flat-entry tiers decline a filter mask whose shape is not
the box's. Rejections: `tests/invalid/faq/bare_array_operand_filter.esm`,
`bare_array_operand_derivative.esm`, `bare_array_operand_subsystem.esm`,
`bare_array_operand_beside_template.esm` (exactly one finding, for the bare read
beside the opaque application); the indexed spelling of the first over two
output indices is the positive control
`tests/conformance/faq_pointwise_filter/fixtures/indexed_filter_two_outputs.esm`.

**An array inside a `faq` is read at the cell (normative; esm-spec §4.3.1 "Arrays
inside a `faq` are read at the cell").** A computed or literal array in an
elementwise position of a `faq`'s `expr` or `filter` MUST be read at the cell the
output indices name, aligned with them by index-set name or, for an array without
index sets, by position (esm-spec §4.3.4). A contracted index and the spelling of
a symbol change nothing. In a `faq` with no output index it MUST be refused at
build with `faq_array_body`, and where the output indices do not identify an
element, with `array_shape_mismatch`. Each binding writes the reads as `index`
gathers once, before any of its compilers reads the system (`cell_read.jl`,
`faq_body_arrays.py`, `faq_body_arrays.rs`), so its compilers agree. Values: the
`faq_body_array_*` fixtures of `tests/conformance/array_expression_forms/`.
Refusals: the `*_reduction_body`, `*_reduction_filter` and `body_*` fixtures of
`tests/conformance/build_refusals/`.

The registry a `from` name resolves against is the **effective** one — the
document's own `index_sets` merged with those of every operator library imported
into the component's scope (esm-spec §9.7.5), which is settled only once that
scope closes (§9.7.4). A document that declares **no** `index_sets` of its own is
the esm-spec §9.7.10 / §6.6.6 discretization-agnostic PDE leaf: its sets arrive
from a grid library that a composing document, a subsystem-ref edge or an inline
test injects, and exist only in that per-run build. **`validate()` therefore MUST
NOT report `undefined_index_set` for a document that declares no registry** —
mirroring §9.6.1, where `operator_constraint_unknown_index_set` does not run for
a library file loaded or validated standalone. A document that DOES declare a
registry is resolved against it at validation, and an absent `from` name is
`undefined_index_set` (`tests/invalid/faq/undeclared_from_name.esm`); in
both cases a name still unresolved once injection has run is rejected by the
evaluating bindings at build (`E_REF_UNDECLARED_INDEX_SET` and its per-binding
peers), so no typo survives to run time. Positive control:
`tests/conformance/expression_templates/inject_agnostic_faq/fixture.esm`.

#### 5.6.5 Conformance requirement

The shared fixtures under `tests/valid/faq/` carry inline `tests`
assertions that **all evaluating bindings check against the same `expected`
values**, so agreement is the cross-binding semiring-equivalence proof:

| Fixture | Exercises |
|---|---|
| `fvm_diffusion_sum_product.esm` | default `sum_product` contraction (§7.1) + the empty-range `0̄` identity (`0`) |
| `min_sum_tropical.esm` | `min_sum` `⊕ = min` over an additive body |
| `max_product_saturation.esm` | `max_product` `⊕ = max` over a product body |
| `categorical_index_set.esm` | a `categorical` `{from}` contraction (cardinality = member count) |

- **Julia, Rust, Python** evaluate every fixture and match its inline
  `expected` (`pkg/EarthSciAST.jl/test/faq_conformance_test.jl`,
  `pkg/earthsci-ast-rs/tests/faq_conformance_tests.rs`,
  `pkg/earthsci-ast-py/tests/test_faq_conformance.py`), and each
  asserts the full `0̄` / `1̄` identity table (including the non-finite rows) in
  its evaluator unit suite.
- **Go, TypeScript** parse + schema-validate every valid fixture and reject the
  invalid ones, covering the additive fields (`op:"faq"`, the `semiring`
  enum, `ranges` `{from}` references, the `index_sets` registry) with no
  evaluator (`pkg/earthsci-ast-go/pkg/esm/faq_fixtures_test.go`,
  `pkg/earthsci-ast-ts/src/faq-fixtures.test.ts`).

### 5.7 Cadence-Partition Pass (normative)

> This is the normative form of RFC `semiring-faq-unified-ir` §6.1. The
> **dependency-partition pass** is the ESS analogue of ModelingToolkit's
> `structural_simplify` / observed-variable elimination, generalized from two
> phases to three. It classifies every node by the **cadence** at which its
> value can change and schedules each class into its own evaluation phase. The
> rules below are the contract; they are exercised by the worked-example
> fixtures in `tests/valid/cadence/` and the harness in
> `tests/conformance/cadence/` (see §5.7.7).

The classification is a **compile-time** property that drives *which code runs
in which phase* — a folded artifact, a per-event handler, or the hot per-step
tree. Two bindings that disagree on a node's class, on the **set of
materialization points**, or on the bytes of a **`CONST`-folded buffer** produce
*different models* (different hot loops, different per-event work), not merely
different formatting. The partition is therefore **normative spec**, and the
§5.2 "minor formatting differences" tolerances explicitly do **not** apply to it.

**Governing principle.** Every node's cadence class is a **pure function of the
data-dependency DAG** — `class(node) = max` over its inputs' classes — and is
**never declared by the author**. The boundary between phases is *derived*, not
written into the file. The one new declaration the pass requires is the leaf
seed (the `discrete` variable kind, §5.7.2); the optional `expect_cadence`
annotation is a checked assertion, not a control input.

#### 5.7.1 The cadence classes

Every value is determined at one of three cadences, forming a total order
`CONST ⊏ DISCRETE ⊏ CONTINUOUS`:

| Class | Changes | Evaluated | Phase | MTK analogue |
|---|---|---|---|---|
| `CONST` | never | once | folded into the artifact | true parameter / literal |
| `DISCRETE` | only at discrete events (piecewise-constant between them) | at setup + on each refresh event, memoized between | per-event handler | callback-updated parameter (`PresetTimeCallback`, `tstops`) |
| `CONTINUOUS` | every step | every RHS call | hot `_Node` tree | integrated state `u` |

Two points fix the semantics:

1. **Named by cadence, not by role.** `CONTINUOUS` means "changes every step,"
   not "the unknown we solve for." Its dominant inhabitant is the integrated
   state `u`, but an explicit continuous-`t` forcing (`sin(2πt)`, an analytic
   diurnal cycle) is **also** `CONTINUOUS` — it is not piecewise-constant
   between events and must recompute every step. Classifying by cadence keeps
   such forcings out of `DISCRETE`, where they would silently go stale.
2. **There is no "grid" class.** With topology first-class (§5.6.4), the mesh is
   not a primitive input — it is `faq` nodes (`distinct`, `join`, and the
   `rank_of` definitions) over mesh primitive arrays. When those primitives are document literals the
   topology partition is `CONST` and folds into the artifact; when the mesh is
   reloaded at discrete events (AMR, moving meshes) the same nodes are
   `DISCRETE`. "Grid" is a *consequence* of where its leaves sit, not a category.

#### 5.7.2 Seeding the leaves

From esm 1.0.0 the `max`-propagation bottoms out at leaf cadences that are
**derived, not declared**. There are only two declared types, so the seed comes
from the classification of esm-spec §6.3.1 — and every binding MUST seed from
those functions rather than re-deriving the categories locally, because five
local derivations are five chances to disagree about which nodes fold.

| Leaf | Seed |
|---|---|
| the independent variable `t` | `CONTINUOUS` |
| an unknown in `ode_states` | `CONTINUOUS` |
| an unknown in `algebraic_unknowns` | `CONTINUOUS` |
| an unknown in `observed_unknowns` | **the join of its defining equation's RHS** — see below |
| a parameter in `brownian_parameters` | `CONTINUOUS` (resampled every step) |
| a parameter in `discrete_parameters` | `DISCRETE`, subject to the source refinement below |
| a parameter in `sampled_parameters` or `constant_parameters` | `CONST` |
| numeric literal, index-set name, bound index symbol, relation tag | `CONST` |

**The observed leaf is the one that changed, and it must not be shortcut.**
Before 1.0.0 an `observed` leaf seeded `CONST`, with the code admitting this was
imprecise and unexercised ("none of the fixtures read an observed as a leaf").
That shortcut is now both unavailable — observed and ODE-state are the same
declared type — and unsound, since an observed defined from a state is
`CONTINUOUS`. But seeding every unknown `CONTINUOUS` is equally wrong in the
other direction: it would stop a **state-free** observed from folding, and
const-folding exactly those is what the geometry and projection-pushdown paths
rely on (esm-spec §6.6, "constant-backed" observeds).

So an observed leaf resolves to the join of the leaves of **its defining
equation's RHS**, computed by this same pass and memoised. This is the one place
where the cadence pass must follow the 1.0.0 relocation: an observed's definition
used to live in `variables[v].expression` and now lives in the model's
`equations` array as the defining equation whose LHS names that variable —
bare (`y ~ f(…)`) or indexed (`y[i] ~ f(…)`, esm-spec §6.3.1). The
observed sub-DAG is acyclic (§4.9.4 balance plus the DAE contract), so the
recursion terminates; a cycle is a defect and MUST be reported rather than
silently seeded.

The consequence to test for is behavioural, not cosmetic: a state-free observed
must still fold at bind, and an observed reading a state must be `CONTINUOUS`.
`tests/conformance/cadence/` pins both.

`DISCRETE` still has no role to derive from other than an explicit refresh
cadence. A parameter carrying a `schedule`, `data`, or `remesh` update is that
seed: it declares its **fixed shape** and the trigger that drives its per-event
recompute. Loaded met/BC fields, scheduled emission inventories, and reloadable
mesh topology are all such parameters. A parameter whose update is `condition` or
`crossing` is likewise `DISCRETE` — it is piecewise-constant between firings —
but carries no shape requirement, being an ordinary scalar that changes at
events.

The compile-fold-vs-bind-fold distinction is a **provenance sub-tag**, not a
declared class: a `CONST`/`DISCRETE` leaf whose bytes are inline folds at
**compile**; one loaded from an external resource (NetCDF mesh/met) folds at
**bind**. Same algebra, same propagation.

**Source-seeded refinement (RFC `pure-io-data-loaders` §4.6).** When a parameter's
`update` is the `data` kind, its `source` names a `DataSource` in the document's
top-level `data_sources`. The source's `temporal` block is what makes its outputs
time-varying, and it is the source — not the parameter's own declaration — that
fixes the seed (the rule is unchanged from 0.x; only the spelling is, since a
`discrete` variable with a `data_ingest` refresh is now a parameter with a `data`
update):

- a source **with** `temporal` keeps the parameter `DISCRETE` (its refresh cadence
  is the source's update times) and folds it at **bind**;
- a source **without** `temporal` describes non-time-varying data (`temporal` is
  optional; absence ⇒ non-time-varying), so the same variable is refined down to
  `CONST` — loaded once, still folding at **bind**.

Any other update kind (`schedule` / `remesh` / `condition` / `crossing`) or a
`source` that resolves to no entry keeps the `DISCRETE` seed. This is the one context in which a
leaf's seed reads a document field outside its own declaration; it is resolved at
build time, before propagation, so the rest of the pass is unchanged. The
worked-example pair `loader_temporal_seed` (→ `DISCRETE`) and `loader_const_seed`
(→ `CONST`) in `tests/valid/cadence/` are identical models that differ only in the
loader's `temporal` block.

#### 5.7.3 Propagation and the gather rule

Walk the inter-node DAG bottom-up; `class(n) = max` over inputs. The DAG spans
**all** nodes — edges include expression child→parent, a node→an index set it
references (`ranges[*].from`), a `kind:"derived"` set→its `from_faq` node, and a
`join.on` factor→the factor it names. (Node addressing — §5.6.4, the node `id`
and `from_faq` — is a hard prerequisite: the pass cannot run until these are
real edges.)

One rule carries the design. For a **gather** `index(A, e₁…eₖ)`, the index
expressions are classified **independently of the array**:

```
class(index(A, e…)) = max( class(A), class(e₁), …, class(eₖ) )
```

This is what lets a stencil split across phases: in
`index(u, index(nbr, i, k))` the inner neighbour-selection is `CONST` (topology)
while the outer value load is `CONTINUOUS` (it touches `u`). (Operationally this
is just `max` over a node's children, so no special case is needed — the split
is a *consequence* of classing the index sub-expressions as ordinary inputs.)

#### 5.7.4 The frontier cut and materialization points

The boundary is drawn *through* nodes, not around them: wherever a lower-cadence
child feeds a higher-cadence parent, the maximal lower-cadence sub-DAG below
that edge is a **materialization point** — evaluated in its phase, stored in a
buffer, and referenced by the parent. With three classes the cut fires at two
thresholds:

- **`CONST → {DISCRETE, CONTINUOUS}`** — fold once into the artifact (the
  deduplicated edge set, `nbr_idx`, `coeff`, …).
- **`DISCRETE → CONTINUOUS`** — materialize into a buffer the hot path reads as
  a constant, recomputed by the per-event handler when the underlying data
  refreshes (met slices, reloaded BCs, a remeshed topology).

A **bare scalar-constant leaf** that feeds a higher-cadence parent is **not** a
materialization point — it inlines as a literal (the pre-existing constant-fold
`build_evaluator` already performs). A materialization point is a *buffer* (an
array / index set), the maximal lower-cadence **sub-DAG** rooted at the boundary.
The frontier generalizes the existing constant-fold — applied once at the
`CONST` threshold and again at the `DISCRETE` one.

#### 5.7.5 Three execution outputs

Instead of a single compiled tree, the pass emits:

1. **Folded artifact** (`CONST`) — literals plus precomputed index/coefficient
   buffers baked in.
2. **Per-event handler** (`DISCRETE`) — recomputes its buffers on each
   refresh/remesh event; the relational engine (§5.5) runs here, off the hot
   path. **Empty** when nothing is event-driven.
3. **Per-step `_Node` tree** (`CONTINUOUS`) — identical in shape to today's
   `build_evaluator` output for existing rules, with frontier references
   replaced by buffer loads. Performance for existing rules is unchanged.
   **Empty** when nothing is per-step (a pure-topology rule).

#### 5.7.6 The guards (checked, not hoped for)

Each partition is **pure feed-forward**, so the pass needs partial evaluation by
cadence, not equation tearing. This is a *checked* property:

1. **Acyclicity.** The `≤ DISCRETE` subgraph MUST be a DAG; a cycle is an
   implicit/iterative solve, out of scope (use a `call` handler). Reject with a
   diagnostic **naming the cycle**.
2. **No relational engine on the hot path.** A
   `distinct`/`join`
   node that classifies `CONTINUOUS` is **rejected** — state-dependent topology
   may not run per step in v1.
3. **Optional author assertion.** `expect_cadence: "const"|"discrete"|
   "continuous"` on a node (`esm-schema.json`, the `expect_cadence` property on
   `ExpressionNode`) is a test/diagnostic hook only; the pass errors if the
   **derived class disagrees**. It changes no semantics.

#### 5.7.7 Conformance requirement

The partition is a compile-time classification, so conformance asserts it
**directly**: all bindings MUST agree on (a) **every node's class**, (b) the
**set of materialization points** (and the empty/non-empty status of the hot
tree and per-event handler), and (c) the **byte-identical `CONST`-folded
buffers** (ties to §5.5 — the same canonical-JSON discipline). The §5.2
tolerances do not apply.

Byte identity in (c) applies to a fold built only from integer operations,
gathers and correctly rounded operations (`+ - * /`, `sqrt`, comparisons,
`min`/`max`, `floor`/`ceil`), whose result is the same bits in every binding. A
fold that passes through any other elementary function (`exp`, `log`, `sin`, …)
is compared under the §5.9 numeric tolerance instead, because two bindings'
results may differ by the sum of their bounds (one ulp each, 10 for `^`;
esm-spec §4.2 "Accuracy", §5.18.1); its manifest entry carries
that tolerance (`tolerance`, with `rtol` and `atol`). (a) and (b) stay exact for
every node.

These fixtures under `tests/valid/cadence/`, among others, each carrying an
`expect_cadence` assertion on every meaningful node, fix the contract:

| Fixture | Profile | Exercises |
|---|---|---|
| `mixed_stencil.esm` | all three classes, both thresholds | the gather split `index(u, index(nbr,i,k))`; `CONST` topology fold (`nbr_idx`, `coeff`) + `DISCRETE` per-event materialization (`Kdiff`) + `CONTINUOUS` hot contraction |
| `pure_topology.esm` | all `CONST`, **empty hot tree** | the edge-enumeration FAQ folds entirely into the artifact — nothing per-step (reuses the §5.5 `edge_enumeration` golden) |
| `pure_pointwise.esm` | all `CONTINUOUS`, **empty handler**, no materialization | the analytic continuous-`t` forcing `sin(omega·t)` stays `CONTINUOUS`; `CONST` scalars inline as literals, not buffers |
| `const_exp_fold.esm` | `CONST` fold through `exp` + `CONTINUOUS` hot path | a `CONST` buffer computed through `exp`, compared under its manifest `tolerance` rather than byte for byte (the elementary-function case above) |

The golden lives in `tests/conformance/cadence/manifest.json` (per fixture: the
class summary, the materialization-point set, and the `CONST`-fold inputs +
expected byte-serialized buffers). Like the §5.5 determinism contract, the
harness runs in two layers:

- **The reference layer** (`--self-test`, always on):
  `scripts/run-cadence-conformance.py --self-test` asserts the contract against
  an embedded **reference classifier + folder** (the §5.7 rules as code) — class
  agreement (reference == `expect_cadence` == golden), the materialization set
  and hot-tree/handler emptiness, byte-identical `CONST` folds, and negative
  controls (a wrong `expect_cadence`, a `CONTINUOUS` relational node, a
  `from_faq` cycle, a float topology key). Wired into
  `scripts/test-conformance.sh`.
- **The per-binding producer layer** (live — `ess-my4.3.7` Julia, `ess-my4.3.8`
  Rust, `ess-my4.3.9` Python partition passes have landed): each binding ships a
  thin adapter (discovered via `$EARTHSCI_CADENCE_ADAPTER_<BINDING>` or on
  `PATH`); the runner asserts every adapter's class map, materialization set, and
  folded buffers byte-identical to the golden and to each other. The three are
  `bindings_required`, so a missing or mismatching producer fails the gate;
  `test-conformance.sh` drives all three. See
  `tests/conformance/cadence/README.md` for the adapter contract.

Guard 2 (no relational engine on the hot path) is additionally pinned by the
committed fixture `tests/invalid/faq/continuous_relational_node.esm` — a
schema-valid document (accepted by Go / TypeScript, marked `resolver_only`) whose
state-dependent `distinct` classifies `CONTINUOUS` and is rejected by the
partition pass in all three evaluators.

### 5.8 Conservative-Regridding Geometry Tolerance Contract (normative)

> This is the normative form of RFC `semiring-faq-unified-ir` §8.1 and
> Appendix B (especially **B.5**). It is the deliberate **inverse** of the
> byte-identity contracts in §5.5–§5.7: the per-pair overlap areas `A_ij` of
> conservative regridding and the weights `W_ij` built from them are compared
> under a **tolerance**. The areas come from the `overlap_area_planar` /
> `overlap_area_spherical` definitions of `lib/geometry.esm` (esm-spec §8.6.1);
> the rules below are the contract.

**Why geometry is the exception.** The relational engine (§5.5) is made
byte-identical by sorting integer tuples; that lever does not exist here. An
overlap area is a **floating-point sum of per-edge contributions**, and the
spherical definition's contributions go through transcendental functions whose
last-ulp results differ between the bindings' math libraries. The quantities
are also checked against analytic oracles (rectangle areas, Girard's theorem),
which the definitions meet only to rounding. Cross-binding conformance on areas is
therefore tolerance-based (RFC §B.1).

**Governing principle.** Conservation of the *physics* is the contract, not
agreement on the *geometry*. Conformance has **two exact anchors** and **one
tolerance band**:

1. **Exact (combinatorial).** The **candidate overlap-pair index set** — the
   broad-phase spatial join, expressed as a **bin-key equi-join on integer
   spatial-bin keys** — is **byte-identical** across bindings, governed by the
   §5.5 determinism contract.
2. **Exact (physical invariants).** Global **conservation** and
   **partition-of-unity** are the **primary** gate (§5.8.3).
3. **Tolerance (geometry).** Per-pair overlap **areas** `A_ij` and the **weights**
   `W_ij` built from them satisfy a combined relative + absolute tolerance with a
   **sliver floor** (§5.8.2).

The §5.2 display / graph / simulation tolerances are about *cosmetic and
numerical formatting*; they neither apply to nor substitute for the geometry
tolerance defined here.

#### 5.8.1 What is exact and what is tolerance-based

| Output | Conformance mode | Governed by |
|---|---|---|
| candidate overlap-pair set `{(i, j)}` (bin-key spatial join) | **byte-identical** (integer keys) | §5.5 determinism contract |
| edge model (which overlap-area definition) | **exact** match — compare same-definition only | §5.8.4 |
| global conservation `Σ_j A_j·F_tgt[j] = Σ_i A_i·F_src[i]` | invariant gate (tight tol) | §5.8.3 |
| partition-of-unity `Σ_i W_ij = 1` | **exact by construction** | §5.8.3 |
| per-pair overlap area `A_ij`, weight `W_ij` | rel + abs tolerance + sliver floor | §5.8.2 |

This is the §8.1 split made testable: the join's **combinatorial** structure
(*which* pairs are candidates) is integer and deterministic; only its
**geometric** result (the *area* of each overlap) is floating point.

#### 5.8.2 Area / weight tolerance and the sliver floor

Per overlap area, the conformance test is a **combined relative + absolute
tolerance** against the reference binding:

```
|A_x − A_ref| ≤ atol + rtol·A_ref
```

- `atol ≈ 1e-15·R²` (R = sphere radius / characteristic length) is a real
  **sliver floor**, not a formality. Near-tangent overlaps are the regime where
  a last-ulp difference decides whether a tiny intersection even *exists*;
  `atol` absorbs that. **Sub-`atol` areas are treated as equal-to-zero** —
  "present-but-tiny" and "absent" **both pass**. This snapping / tie-break regime
  MUST NOT fail conformance, and it does not affect weights.
- `rtol` is **empirically calibrated** and MUST accommodate the **loosest binding
  pair**.

Per-pair area equality is **secondary**: it is precisely the unstable sliver
regime, which is why the primary gate is the invariants (§5.8.3), not per-pair
agreement.

#### 5.8.3 The primary gate: physical invariants

The **primary** cross-binding conformance test is the pair of physical
invariants, not per-pair `A_ij` agreement:

1. **Global conservation.** `Σ_j A_j·F_tgt[j] = Σ_i A_i·F_src[i]` for the
   regridded field — the remap neither creates nor destroys mass.
2. **Partition-of-unity.** `Σ_i W_ij = 1` for every target cell `j`. This holds
   **by construction**: the weights are normalized by `dst_areas = Σ_i A_ij` — the
   **row-sum of the *computed* overlap areas**, not the *true* target-cell area
   (`ConservativeRegridding.jl`'s construction). Partition-of-unity is therefore
   exact *regardless of edge-model error*, and every binding that follows the
   construction satisfies it identically.

A subtlety the precedent surfaces: first-order conservation is exact only if
computed cell areas equal true areas, which great-circle-edge approximations
violate; established tools restore exact conservation with a **post-hoc
area / global-mean correction**, and the residual shrinks with resolution. So the
**conservation tolerance is application-set and resolution-dependent, not a fixed
epsilon** — partition-of-unity-by-construction is the part that is exact
everywhere.

#### 5.8.4 Edge model

The edge model is chosen by the definition a document applies:
`overlap_area_planar` takes straight edges in the coordinate plane (areas in
squared coordinate units), `overlap_area_spherical` takes great-circle edges on
the unit sphere (areas in steradians; build its unit-vector stacks with
`lonlat_to_unit`). **Two bindings' areas may be compared only under the same
definition.** Global lon-lat meshes need the spherical definition (a flat lat-lon
plane is wrong at the poles and the antimeridian). A lat-lon edge along a
parallel is a *small circle*, not a great circle, so coarse polar cells carry a
real edge-model error under the spherical definition (RFC §B.4); where polar
accuracy matters, the document supplies rings with extra vertices along those
edges. There is no ellipsoidal-geodesic edge model.

#### 5.8.5 The byte-identical candidate set

Even though areas are tolerance-based, the **candidate overlap-pair set is not**.
The broad phase of the spatial (θ-) join is expressed as a **bin-key
equi-join**: each cell is assigned an **integer** spatial-bin key, and the
candidate pairs are the equi-join of source and target cells sharing a bin. That
key set is a relational index set over **integer** keys, so it falls squarely
under the §5.5 determinism contract — sorted total order, no floats in keys, no
native-hash iteration order — and MUST be **byte-identical** across bindings
(reusing the M3 determinism machinery; the overlap-join idiom is the worked
fixture `tests/valid/geometry/conservative_regrid_overlap_join.esm`, which
composes the broad-phase join with the `A_ij → A_j → apply → normalize` assembly
and makes the candidate-vs-surviving boundary explicit — the `join.on` produces
this byte-identical candidate set, a `filter: A_ij > atol` produces the
tolerance-dependent surviving-overlap set).

Two consequences are load-bearing:

- **No FP comparison in a bin-key broad phase.** The bin key MUST be integer and
  reproducibly derived (e.g. from the cells' own integer grid indices, or an
  exactly-defined integer quantization), **never** a raw floating-point
  coordinate comparison — otherwise a cell near a bin boundary could be bucketed
  differently per binding and the candidate set would diverge. Floating-point
  coordinates enter **only** the narrow-phase area (§5.8.2). This rule governs
  the bin-key equi-join only; the §5.5.6 overlap gate's conservative broad phase
  compares the document's own envelope factors and is specified there.
- **Candidate set ≠ surviving-overlap set.** The byte-identity guarantee is on the
  *candidate* set (broad phase). *Which* candidates have a **nonzero** overlap
  MAY differ between bindings in the sliver regime — that is expected and
  **passes**, because sub-`atol` areas are equal-to-zero (§5.8.2).

#### 5.8.6 Conformance requirement

The gate feeds **identical** mesh inputs to every producing binding under the
same definition and asserts, in priority order:

1. **Candidate set** — byte-identical bin-key candidate overlap-pair index set
   across bindings (§5.8.5; the §5.5 harness machinery applies verbatim,
   including the adversarial **permuted-input-order** variant, which MUST collapse
   to the identical candidate set).
2. **Invariants** — global conservation within the application / resolution
   tolerance, and partition-of-unity `Σ_i W_ij = 1` to a tight epsilon (exact by
   construction, §5.8.3).
3. **Per-pair areas / weights** — within `atol + rtol·A_ref`, with sub-`atol`
   slivers treated as zero (§5.8.2).

Adversarial inputs target the geometry failure modes specifically: **near-tangent
slivers** (must pass via the floor), **antimeridian- and pole-crossing cells**
(must use the spherical definition, not the planar one), and **permuted input
order** (the candidate set must stay byte-identical). The harness
`scripts/run-geometry-conformance.py --self-test` guards the candidate-set /
invariant / area contract against its embedded reference + static golden
(`tests/conformance/geometry/`, the tolerance-mode analogue of
`tests/conformance/determinism/`, §5.5.4). Unlike the determinism and cadence
gates, the assertion is **tolerance + invariant** on areas / weights and
**byte-identity** only on the integer candidate index set.

The conservative regridder is realized as a **single end-to-end-evaluable
document**, `tests/valid/geometry/conservative_regrid_overlap_join.esm`: a
broad-phase bin-key candidate join (the value-invention front-door, §5.5 / RFC
§6.1) → `A_ij` from an overlap-area definition → `A_j` row-sum → apply →
normalize, driven through the evaluator. The reference binding (**Julia**)
evaluates it end-to-end and asserts the conservation + partition-of-unity
invariants and the analytic oracle values in
`pkg/EarthSciAST.jl/test/geometry_overlap_join_conformance_test.jl`; the
per-definition cross-binding gate is the `geometry_templates` tier (§5.45.4).
**Go / TypeScript** schema- and structurally validate the document (no
evaluator — §5.8 N/A per the table above).

### 5.9 Cross-Language PDE-Simulation Conformance (normative)

The byte-identity contracts §5.5–§5.7 govern the **rewrite/IR** half of the
pipeline. This section governs the **simulation** half: the three
PDE-simulation-capable bindings — **Julia (reference), Python, Rust** — must
agree, on a **numeric-tolerance** basis, when they evaluate and integrate shared
**pre-discretized method-of-lines** fixtures (`tests/conformance/pde_simulation/`,
driven by `scripts/run-pde-simulation-conformance.py`; bead ess-fmw).

Go and TypeScript are **out of scope** — they implement only the rewrite half
(no `faq`/`makearray` evaluator, no simulator).

#### 5.9.1 What is compared

For each fixture, every in-scope binding reports two quantities through a thin
adapter (`$EARTHSCI_PDE_SIM_ADAPTER_<BINDING>`), keyed by bare column-major
element name (`u[1]`, `u[i,j]`):

1. **Discretized RHS** `f(u, t)` at each declared probe state — pure arithmetic
   over the same `makearray` stencil, so it must agree to a **tight** tolerance
   both across bindings (vs the Julia golden) and against an **independent**
   analytic anchor `L u + b` assembled directly from the operator matrix.
2. **Integrated trajectory** to the declared horizon with the binding's
   integrator **pinned in the manifest** — compared (a) across bindings vs the
   Julia golden at a moderate tolerance and (b) vs the exact matrix-exponential /
   manufactured solution `expm(L t)·u0 + φ(t)·b` at a looser tolerance that
   absorbs integrator truncation.

| Band | rtol | atol |
|------|------|------|
| RHS (vs golden and vs `L u + b`) | 1e-9 | 1e-11 |
| Trajectory vs Julia golden (cross-binding) | 1e-6 | 1e-9 |
| Trajectory vs `expm(L t)` (manufactured) | 1e-4 | 1e-6 |

#### 5.9.2 ⛔ Numeric-tolerance, NOT byte-identical

Trajectories are floating-point evaluation; they legitimately differ in the last
bits across language math libraries and integrators. Byte-identity MUST NOT be
asserted on simulation output. The integrator algorithm + step controls are
pinned per binding in `manifest.json` (`integrators`) so the comparison is
apples-to-apples; the tolerances are documented there (`tolerances`) and above.

#### 5.9.3 Coverage

Fixtures exercise 1-D diffusion, 2-D diffusion, and 1-D advection across all five
BC kinds (`dirichlet`, `neumann`, `zero_gradient`, `robin`, `periodic`) with the
BC ghost cells lowered to single-cell `makearray` regions, plus one operator at
two grid sizes (the no-scalarization / shape-generality property the Rust and
Python vectorized evaluators must hold).

#### 5.9.4 Gate

`scripts/run-pde-simulation-conformance.py --self-test` is the always-on
regression guard: it asserts the committed Julia golden reproduces the
independent analytic anchors and that the harness rejects perturbed output (no
live bindings required). The producer mode (run from `test-conformance.sh` for
Julia/Python/Rust) re-runs each binding and gates it against the golden +
analytic anchors, **failing loudly** (non-zero exit) on any divergence beyond
tolerance. This is the capstone that proves the Julia/Python/Rust PDE simulators
agree.

### 5.10 Cross-Language Refresh-Path Conformance (normative)

§5.9 governs a model whose discretized operator is fixed. This section governs
the **discrete-cadence loader + dependent-variable refresh** consumer: the three
simulation-capable bindings — **Rust, Python, Julia** — must agree, on a
**numeric-tolerance** basis, when they read external forcing from data loaders at
a cadence, **regrid** it onto the simulation grid, and integrate the resulting
forced model. Shared **offline** fixtures live in `tests/conformance/refresh/`.

This is the **composition** capstone over two pieces governed elsewhere: §5.7
pins *which cadence class* each node is (CONST materialized once vs DISCRETE
refreshed at anchors), and §5.8 pins the *regrid kernel geometry* (overlap areas,
conservation). §5.10 pins that a consumer composes them the same way —
`refresh(t)` → write the **native** forcing buffer → **in-model regrid** +
integrate the segment — so the **regridded arrays** and the **integrated
trajectory** agree across bindings.

The regrid is **in-model**, not a refresh-time seam: it is an ordinary coupling
contraction the RHS evaluates (`F_tgt[j] = sum_i W[i,j]*F_src[i]`, with `W` a
const weight matrix — the 2:1 area-weighted coarsening). The obsolete
`RegridApplier` / `Regrid` seam was **removed in v0.8.0**; the refresh executor
writes the native forcing straight into the buffer, and regridding is part of the
in-model coupling relationship. This mirrors production (e.g. the wildlandfire
ERA5 regrid).

Go and TypeScript are **out of scope** (no array simulator / refresh executor).

#### 5.10.1 What is compared

For each fixture, every in-scope binding loads the shared `.esm` in two views —
the **classifier view** (raw, for the cadence partition + source binding) and the
**simulate view** (data-fed parameters + the `data_sources` block stripped,
so the RHS compiler resolves `F_src`/`scale_src` as forcing names; see the set's
`README.md`) — seeds one provider per source **offline** from the golden's
`native_fields`, and reports two quantities:

1. **Regridded arrays** — the in-model regridded observeds `F_tgt` (per DISCRETE
   anchor) and `scale_tgt` (CONST), read through the binding's build-observability
   sink, compared to `golden.regridded_fields`. The native fields are delivered on
   a **coarser** 6-cell grid than the 3-cell sim grid, so this exercises a genuine
   non-identity regrid (the in-model 2:1 area-weighted coarsening); a stale or
   identity forcing fails. The distinct paired native values make the averaging
   load-bearing.
2. **Integrated trajectory** — each cadence-boundary state from the segmented
   solve (refresh once per boundary, forcing frozen within a segment, state
   threaded, fresh solver per segment), compared to `golden.trajectory`. The
   forcing is piecewise-constant across segments, so the golden is **analytic**.

| Band | rtol | atol |
|------|------|------|
| Regridded arrays (vs analytic) | 1e-9 | 1e-11 |
| Integrated trajectory (vs analytic) | 1e-4 | 1e-6 |

The regrid band is tight — a 2:1 average on exact values is exact up to
floating-point. The trajectory band matches §5.9's manufactured-solution band,
absorbing integrator truncation.

#### 5.10.2 ⛔ Numeric-tolerance and strictly offline

As in §5.9, trajectories are floating-point and MUST NOT be asserted
byte-identical; the integrator is pinned per binding in `manifest.json`
(`integrators`). The providers are seeded from the golden's `native_fields` —
**no network, no file I/O** — so the suite is deterministic and CI-safe.

#### 5.10.3 Coverage

The fixture `coupled_refresh_regrid` is a discretized, **coupled**, non-PDE
forced model over one model `M` (3-cell sim grid): `D(c[j]) =
scale_tgt[j]·F_tgt[j]`, `D(d[j]) = c[j]`, with **one CONST loader** (`factors` →
`scale_src`, no `temporal`) and **one DISCRETE loader** (`emis` → `F_src`, hourly
`temporal`) on the coarse 6-cell native grid, both regridded **in-model** by the
const-`W` 2:1 coarsening (`F_tgt`/`scale_tgt`). It exercises: CONST-once vs
DISCRETE-per-anchor cadence, the in-model regrid (a DISCRETE-materialized `F_tgt`
and a build-once `scale_tgt`), coupling threaded across segments, and the
closed-form check the piecewise-constant forcing affords.

#### 5.10.4 Gate

Per-binding runners drive the path and gate both bands against the committed
golden, **failing loudly** on any divergence: **Julia** —
`pkg/EarthSciAST.jl/test/refresh_conformance_test.jl`; **Python** —
`pkg/earthsci-ast-py/tests/test_refresh_conformance.py`; **Rust** —
`pkg/earthsci-ast-rs/tests/refresh_conformance.rs` (all run by
`test-conformance.sh`). `bindings_required` is `["julia", "python", "rust"]` — the
regrid is an in-model coupling every simulation binding already evaluates, so no
regrid seam or source change is needed to consume it.

### 5.11 Direct Source Consumption (normative)

> **Superseded spelling, retained requirement (esm 1.0.0).** Both mechanisms this
> section and §5.10 were built on are gone: a data source can no longer be
> mounted as a subsystem, and it can no longer be a coupling endpoint. There is
> now exactly ONE way a model consumes external data — a parameter of that model
> whose `update` is `{"kind": "data", "source": …, "from": {"file_variable": …}}`
> — which is what both §5.10's coupling edge and §5.11's subsystem mount lowered
> to anyway. The NUMERIC requirements below are unchanged and still binding; the
> dot-notation `raw.field` and the lowered `<owner>.raw.field` names simply
> become the parameter's own name. Fixtures under
> `tests/conformance/subsystem_loader/` need re-deriving against the new
> spelling.

§5.10 governs a source consumed by a model whose parameters draw from it. This
section governs the same consumption where the fields were previously reached
through a mounted-loader subsystem, and are now ordinary parameters of the
**owning model's own equations**.
The two simulation bindings that support it — **Python, Julia** — must agree, on
a **numeric-tolerance** basis, on the resulting trajectory. The shared **offline**
fixture lives in `tests/conformance/subsystem_loader/`.

This closes a gap the §5.10 top-level/`variable_map` fixtures do not cover: the
loader is a **subsystem of the consumer**, and it is consumed both by a
**bare-scalar** reference (`raw.k`) and by a **gather** (`index(raw.wind, 2)`).
The bare-scalar path is the one that previously failed — Julia raised
`E_TREEWALK_UNBOUND_VARIABLE: <owner>.<subkey>.<var>`, and Python's structural
validator rejected the 2-part `raw.field` reference.

#### 5.11.1 What is compared

Each in-scope binding loads the shared `.esm`, flattens it, and asserts each
DataLoader-subsystem variable lowered to a const-array-backed **observed**
`<owner>.<subkey>.<var>` with **no defining equation** (its value is a pure-I/O
external input). It seeds one **offline CONST provider** per loader field from the
golden's `loaders[*].native`, integrates `D(c) = (raw.k + wind[2]) - c` (c(0)=0)
with the pinned integrator, and compares each golden `trajectory` point's `Box.c`.
The forcing `F = k + wind[2] = 2 + 5 = 7` is constant, so `c(t) = 7 (1 - e^-t)` is
analytic and exact.

| Band | rtol | atol |
|------|------|------|
| Integrated trajectory (vs analytic) | 1e-4 | 1e-6 |

#### 5.11.2 ⛔ Numeric-tolerance and strictly offline

As in §5.10, trajectories MUST NOT be asserted byte-identical; the integrator is
pinned per binding in `manifest.json` (`integrators`). Providers are seeded from
`golden.loaders[*].native` — **no network, no file I/O** — so the suite is
deterministic and CI-safe.

#### 5.11.3 Coverage

The fixture `subsystem_loader_ode` is a 0-D ODE whose model `Box` mounts a static
(CONST) loader `raw` exposing a scalar `k` and a 3-element `wind`, consuming `k`
bare and `wind` via `index(raw.wind, 2)`. It exercises: subsystem-mount lowering
to `<owner>.<subkey>.<var>` observeds, **bare-scalar** loader consumption,
**gather** loader consumption, and CONST-once materialization.

#### 5.11.4 Gate

Per-binding runners drive the fixture and gate the trajectory band against the
committed golden: **Julia** —
`pkg/EarthSciAST.jl/test/subsystem_loader_conformance_test.jl`;
**Python** —
`pkg/earthsci-ast-py/tests/test_subsystem_loader_conformance.py`;
**Rust** —
`pkg/earthsci-ast-rs/tests/subsystem_loader_conformance.rs`.
`bindings_required` is `["python", "julia", "rust"]`. Rust's flattener now lowers
a DataLoader mounted as a model subsystem (`flatten.rs`
`lower_loader_subsystems`): each loader variable becomes a const-array-backed
observed `Box.raw.<var>` with no defining expression, and the owner's bare
`raw.<var>` references are namespaced to `Box.raw.<var>`; both resolve at the RHS
through the existing data-Provider forcing seam (`ArrayCompiled::forcing_handle`),
a bare-scalar field seeded as a 0-D array and a gathered field as a 1-D array.

### 5.12 Build-Once Spatial-Field Consumption (normative)

§5.8 governs the build-once conservative-regrid **areas**; §5.11 governs binding a
CONST **loader** field. This section governs a **build-once spatial field** — a
`const`-derived array **regridded and/or differentiated** once at setup — that is
then **consumed elementwise by an ODE**. It is the pattern a coupling emits when a
static field (e.g. loader/const terrain elevation) is regridded onto a model grid
and differentiated (spatial `D`) into a per-cell forcing that flows into the ODE
RHS (`wildlandfire.esm`'s `TerrainRegrid` → `TerrainSlope`). The two simulation
bindings that support it — **Julia, Python** — must agree, on a
**numeric-tolerance** basis, on the resulting trajectory. The shared **offline**
fixture lives in `tests/conformance/build_once_spatial_field/`.

This closes two gaps the §5.8 / §5.11 fixtures do not cover, both on the
build-once materialization ⇄ RHS seam:

1. **A build-once array op that is NOT a `faq`.** A discretization rule
   lowers `D(field)` to a `makearray` STENCIL (interior + periodic-boundary
   regions, each a nested central-difference `faq`), and a shape rewrite may
   emit a `reshape`. Neither carries `output_idx`/`ranges`, so the setup-time
   materializer must evaluate them per output cell through the **same** build-time
   array pipeline the ODE RHS uses for `index(makearray, …)` — not only the
   `faq` (`output_idx`) form.
2. **A build-once array crossing into the ODE RHS.** A field materialized at
   setup must be exposed to the ODE RHS as a **gatherable const array**, so a
   per-cell reference `index(darea, c)` (after shape promotion of a scalar
   consumer of the spatial field) resolves against the setup-registered const
   arrays.

#### 5.12.1 What is compared

Each in-scope binding loads the shared `.esm`, flattens it (asserting `Field.area`
and `Field.darea` are observeds, not integrated state slots), and integrates
`D(u[c]) = darea[c] - u[c]` (u(0)=0) with the pinned integrator, comparing each
golden `trajectory` point's `Field.u[c]`. Julia additionally asserts the
materialized `setup_fields` (`Field.area = [10, 30, 60]`, `Field.darea =
[-15, 25, -10]`) through `BuildInspection`. The forcing is CONST, so
`u_c(t) = darea_c (1 - e^-t)` is analytic and exact.

| Band | rtol | atol |
|------|------|------|
| Integrated trajectory (vs analytic) | 1e-4 | 1e-6 |

#### 5.12.2 ⛔ Numeric-tolerance and strictly offline

As in §5.11, trajectories MUST NOT be asserted byte-identical; the integrator is
pinned per binding in `manifest.json` (`integrators`). The fixture takes no
providers — the source field is an in-file `const` polygon stack — so the suite is
deterministic and CI-safe.

#### 5.12.3 Coverage

The fixture `build_once_spatial_ode` is a 0-D-per-cell array ODE whose model
`Field` declares three const polygon cells, derives `area[c]` as the
`overlap_area_planar` definition (`lib/geometry.esm`) of cell `c` with itself (a
const-only array arming the build-once setup machinery), differentiates it build-once with a periodic
`makearray` (`darea = D_c(area)`), and forces `D(u[c]) = darea[c] - u[c]`. It
exercises: setup-time materialization of a **makearray** (Gap 1), a build-once
array **gathered into the ODE RHS** (Gap 2), and CONST build-once materialization.

#### 5.12.4 Gate

Per-binding runners drive the fixture and gate the trajectory band against the
committed golden: **Julia** —
`pkg/EarthSciAST.jl/test/build_once_spatial_field_conformance_test.jl`;
**Python** —
`pkg/earthsci-ast-py/tests/test_build_once_spatial_field_conformance.py`;
**Rust** —
`pkg/earthsci-ast-rs/tests/build_once_spatial_field_conformance.rs`.
`bindings_required` is `["julia", "python", "rust"]` (Julia is where the two gaps
were fixed — the setup-materializer + const-array crossing; Python and Rust
already evaluate the overlap-area definition + `makearray` + the array ODE
end-to-end, resolving the build-once field at the RHS rather than at a separate
setup pass, so the numeric result matches Julia's setup-materialized path). Rust
drives the composed path through its `simulate_array` runtime with no source
changes required to enable it.

### 5.13 Discrete-Cadence Materialization Consumption (normative)

§5.12 governs the CONST tier of the materialize ⇄ gather seam (a field derived
once at setup, gathered into an ODE, never refreshed); §5.10 governs the full
loader → regrid → refresh capstone. This section governs the **middle cadence
phase** between them — the DISCRETE tier of the `const ⊏ discrete ⊏ continuous`
partition. A state-free array observed that mixes a **CONST** weight with a
**DISCRETE** forcing field changes neither build-once nor per-continuous-step: it
materializes **once per refresh** and is gathered into the RHS across the segment.
The three simulation bindings — **Julia, Python, Rust** — must agree, on a
**numeric-tolerance** basis, on the resulting trajectory. The shared **offline**
fixture lives in `tests/conformance/discrete_materialize/`.

Relative to §5.10 it **drops the regrid** (`src` is delivered directly on the sim
index) and the provider/loader stack (the adapter drives the segments from the
golden's offline snapshots), isolating the one thing §5.10 and §5.12 do not pin on
their own: the **const-vs-discrete cadence classification inside a contraction**.
Two sibling contractions of identical shape sit on opposite sides of the cut:

1. **The DISCRETE contraction.** `g[j] = sum_i W[i,j]·src[i]` mixes the const
   weight `W` with the DISCRETE forcing `src`, so it is state-free yet
   forcing-tainted — it changes only at a cadence boundary. A materializing
   binding (Julia's `DiscreteMaterializer`) caches it once per refresh and gathers
   the cache into the hot RHS; a re-evaluating binding (Python, Rust) recomputes
   the state-free `g` once per segment with the forcing frozen. Both land the same
   value.
2. **The CONST sibling (the regression guard).** `k[j] = sum_i W[i,j]·offset`
   reads only const `W` and the scalar parameter `offset` — state-free AND
   forcing-free — so it is CONST-cadence and MUST stay on the build-once/inline
   path. It MUST NOT become a per-refresh cache; an over-broad cut that captures it
   is a conformance failure.

Go and TypeScript are **out of scope** (no array simulator / refresh executor).

#### 5.13.1 What is compared

Each in-scope binding loads the shared `.esm`, flattens it (asserting `W`/`g`/`k`
are observeds, not integrated state slots), and drives a **segmented solve** of
`D(c[j]) = g[j] + k[j]` over the golden's `refresh_times` ∩ `tspan` — writing
`src` from `forcing.by_anchor` at each boundary (forcing frozen within a segment →
RHS pure), threading state across segments — comparing each golden `trajectory`
point's `M.c[j]`. Julia **additionally** asserts the **field band**: the
`DiscreteMaterializer` caches `g` (not `k`), and its cache equals
`golden.discrete_field` at each anchor. The DISCRETE forcing is piecewise-constant
across segments, so the trajectory (and the per-anchor `g`) is analytic and exact.

| Band | rtol | atol |
|------|------|------|
| Discrete-cache / const field (vs analytic) | 1e-9 | 1e-11 |
| Integrated trajectory (vs analytic) | 1e-4 | 1e-6 |

The field band is tight — a contraction on exact integer weights is exact up to
floating-point. The trajectory band matches §5.10 / §5.12, absorbing integrator
truncation.

#### 5.13.2 ⛔ Numeric-tolerance and strictly offline

As in §5.10 / §5.12, trajectories MUST NOT be asserted byte-identical; the
integrator is pinned per binding in `manifest.json` (`integrators`). The forcing
snapshots come from the golden's `forcing.by_anchor` — **no providers, no network,
no file I/O** — driven by each binding's forcing primitive (Julia
`esm_problem(…; param_arrays)` + a `build_refresh_callback` whose
`post_refresh = dm.materialize!` fires per anchor; Python
`_simulate_with_numpy(…, loader_arrays=…)`; Rust
`ArrayCompiled::forcing_handle()`), so the suite is deterministic and CI-safe. The
per-anchor `src` snapshots are distinct, so a stale (un-refreshed) forcing yields a
visibly wrong trajectory slope — the refresh is load-bearing.

#### 5.13.3 Coverage

The fixture `discrete_materialize_contraction` is a 0-D-per-cell array ODE whose
model `M` declares a const weight matrix `W`, a scalar parameter `offset`, and a
bare DISCRETE forcing name `src`; derives the DISCRETE contraction `g` and the
CONST sibling `k`; and forces `D(c[j]) = g[j] + k[j]` over `j ∈ [1,3]`. It
exercises: the DISCRETE-tier materialize ⇄ gather seam (a state-free forcing-tainted
array refreshed at cadence boundaries), the const-vs-discrete classification
(`g` cached, `k` inline), cross-segment state threading, and the closed-form check
the piecewise-constant forcing affords.

#### 5.13.4 Gate

Per-binding runners drive the fixture and gate the trajectory band against the
committed golden: **Julia** —
`pkg/EarthSciAST.jl/test/discrete_materialize_conformance_test.jl`;
**Python** —
`pkg/earthsci-ast-py/tests/test_discrete_materialize_conformance.py`;
**Rust** —
`pkg/earthsci-ast-rs/tests/discrete_materialize_conformance.rs`.
`bindings_required` is `["julia", "python", "rust"]` (Julia is where the
discrete-materialization cut lives — the `DiscreteMaterializer` sink + the refresh
callback's `post_refresh` hook — so it additionally gates the field band; Python
and Rust re-materialize the state-free contraction at each segment's RHS, forcing
frozen, so the numeric result matches Julia's materialized path).

### 5.14 Inline-Test `parameter_overrides` in the Build-Time Scope (normative)

§5.12 and §5.13 govern what a binding materializes at setup; this section governs
**which parameter values that materialization sees** when the run is an inline
test. esm-spec §6.6.5 ("Build-time evaluation scope") makes every reference
resolved *before* the simulation runs — a coordinate-expression `ic` (§11.4.1),
an inline analytic assertion `reference`, and the analytic materialization of a
directly-asserted state-free array observed — bind the model's parameters to
their **`parameter_overrides`-or-default** values. esm-spec §6.6 pins those
overrides as "keyed by **local** parameter name". The three simulation bindings —
**Julia, Python, Rust** — must agree on the resulting assertion actuals. The
shared **offline** fixture lives in
`tests/conformance/pde_inline_ic_param_override/`.

This is a **quiet-wrong-answer** gate, not a feature gate. A binding that drops
the override does not error: it builds the PRODUCTION initial state, evaluates
the assertions against it, and still prints PASS or FAIL. Julia's tree-walk build
resolved `parameter_overrides` by EXACT key against the *flattening-qualified*
parameter name (`M.A`), so the spec-spelled local key (`A`) missed every consumer
— the `ic` seed, the parameter `NamedTuple`, and `inspect.params` (the §6.6.5
reference / observed assertion scope) — and the test silently ran the default
configuration.

#### 5.14.1 What is compared

Each in-scope binding runs the fixture's inline tests through its official
inline-PDE-test runner (`run_inline_tests`) with the pinned integrator and compares
every assertion's ACTUAL against the Julia-minted golden, keyed by
`(test_id, assertion_idx)` — the three tests differ *only* in their
`parameter_overrides`, so the pair is the identity.

| Band | rtol | atol |
|------|------|------|
| Assertion actual (vs golden) | 1e-9 | 1e-11 |

#### 5.14.2 Non-vacuity

Parameter `A` (default 1.0) appears **only** inside `ic(u) = A·cos(πx)` and inside
the analytic `reference` of two assertions — never in an equation. An override of
`A` can therefore change the answer through the build-time scope and through
nothing else. The three tests are `A` **defaulted** (the anchor: the field is
demonstrably nonzero, so `0.0` elsewhere proves something), `A = 0` (the field
collapses to zero), and `A = 2` (the override is *read*, not merely defaulted to
zero). State `v` is seeded by the parameter-FREE `ic(v) = cos(πx)` and is the
independent anchor the `A`-dependent `reference` is measured against, so a binding
that ignored the override in BOTH the `ic` and the `reference` cannot have the two
errors cancel and still pass.

#### 5.14.3 Signed zero

Under `A = 0` the seeded field mixes `+0.0` and `-0.0` cells. Julia's `minimum`
propagates the signed zero while NumPy's `min` and the Rust fold return `+0.0`;
IEEE `-0.0 == 0.0`, so the `min` collapse is recorded as `+0.0` in the golden and
every binding matches it exactly as well as within the band.

#### 5.14.4 Gate

Per-binding runners drive the fixture and gate every assertion actual against the
committed golden: **Julia** —
`pkg/EarthSciAST.jl/test/conformance_pde_inline_ic_param_override_test.jl`;
**Python** —
`pkg/earthsci-ast-py/tests/test_pde_inline_ic_param_override_conformance.py`;
**Rust** —
`pkg/earthsci-ast-rs/tests/pde_inline_ic_param_override_conformance.rs`.
`bindings_required` is `["julia", "python", "rust"]` (Julia is where the key
canonicalization was fixed; Python already resolved exact-then-bare per parameter
in `_resolve_override`, and Rust already stripped the single-model `<namespace>.`
prefix in `normalize_override_keys`). Each runner additionally pins the naming
contract directly: BOTH the local (`A`) and the qualified (`M.A`) spelling must
bind the build-time scope, and an override naming no parameter is REJECTED
(§5.15).

### 5.15 Override-Key Diagnostics (normative)

§5.14 governs which parameter values the build-time scope sees when a key
*resolves*. This section governs the key that resolves to **nothing**. esm-spec
§6.6.2 ("Unrecognized override keys") makes a `parameter_overrides` /
`initial_conditions` key that designates no variable an **error**, and requires
two cases to be told apart. The three simulation bindings — **Julia, Python,
Rust** — must agree on the classification of every key. The shared **offline**
fixture lives in `tests/conformance/override_key_diagnostics/`.

Like §5.14 this is a **quiet-wrong-answer** gate. A binding that ignores an
unmatched key does not error: it runs the model on its declared defaults and, for
a key inside an inline `test`, still prints PASS or FAIL for a configuration that
was never exercised. Rust already raised `SimulateError::InvalidParameter`; Julia
left the key verbatim (hence inert) and Python's `_resolve_override` simply never
found it.

#### 5.15.1 What is compared

Unlike every other category in this section, this one compares **diagnostic
outcomes**, not numbers, so it carries **no golden**. Each case in the manifest
declares the outcome the key must produce; each binding's runner asserts that
outcome using its own idiomatic error type, which the manifest's `error_surface`
records:

| Outcome | Julia | Python | Rust |
|---|---|---|---|
| resolved | (runs) | (runs) | (runs) |
| unknown | `ArgumentError` | `UnknownParameterError` | `SimulateError::InvalidParameter` |
| ambiguous | `ArgumentError` | `AmbiguousParameterError` | `SimulateError::AmbiguousParameter` |

The **type** is per-language and deliberately not part of the contract; the
**classification** is. An `ambiguous` diagnostic MUST additionally carry every
candidate name — without them the author is told the key is wrong but not how to
qualify it — and MUST be distinguishable from `unknown`.

#### 5.15.2 Non-vacuity

The fixture's two components, `Left` and `Right`, both declare a parameter named
`gain`, so after flattening (`Left.gain`, `Right.gain`) the bare key `gain` is
ambiguous while `Left.gain` is an exact hit. `Left` alone declares `solo`, so the
bare key `solo` **resolves** — that case is the anchor: a binding that rejected
every bare key (the trivially "safe" over-rejection) fails it, and so does a
binding that accepted a key without binding anything, because `Left.x` integrates
`Left.gain + Left.solo` and the override is visible in the trajectory at `t = 1`.
A run with no overrides at all is checked too, so a rejection is provably about
the key and not about the document.

#### 5.15.3 Gate

Per-binding runners drive every manifest case: **Julia** —
`pkg/EarthSciAST.jl/test/conformance_override_key_diagnostics_test.jl`;
**Python** —
`pkg/earthsci-ast-py/tests/test_override_key_diagnostics_conformance.py`;
**Rust** —
`pkg/earthsci-ast-rs/tests/override_key_diagnostics_conformance.rs`.
`bindings_required` is `["julia", "python", "rust"]`; `reference_binding` is
**rust**, the only one that already rejected the unknown case.

### 5.16 0-D `ic` Equations (normative)

esm-spec §11.4 makes an `ic`-LHS equation the initial value of its target at
**every** rank: "A 0-D component's `ic` RHS is a scalar; a PDE component's may be
a coordinate expression." §5.14 covers the coordinate-expression form; this
section covers rank zero, which two of the three bindings dropped outright. The
shared **offline** fixtures live in `tests/conformance/scalar_ic/`.

This is a third **quiet-wrong-answer** gate. A binding that drops a 0-D `ic` does
not error — it seeds the state from its declared `default` and runs. Python
dropped it on BOTH pathways (the scalar-SymPy one lowers only `D(x)/dt` and
algebraic equations, so the `ic` reached neither u0 nor the RHS; the array-NumPy
one folded only ARRAY-shaped targets and treated the rest as an intentional
no-op) and Rust dropped it on its scalar interpreter (`flatten` routes `ic`
equations into `flat.field_ics`, which only the array runtime read). Julia folded
both ranks and is the reference binding.

#### 5.16.1 What is compared

Each in-scope binding runs the fixtures' inline tests through its official
inline-test runner (`run_inline_tests`) with the pinned integrator and compares every
assertion's ACTUAL against the Julia-minted golden, keyed by
`(test_id, assertion_idx)`.

| Band | rtol | atol |
|------|------|------|
| Assertion actual (vs golden) | 1e-9 | 1e-11 |

The seeding precedence being pinned is esm-spec §11.4's: an explicit
`initial_conditions` override wins ("Run-time overrides ... overrides the `ic`
equation's value for that run"), else the state's own `ic` equation with the
model's parameters bound to their `parameter_overrides`-or-default values
(§6.6.5), else the declared `default`.

#### 5.16.2 Non-vacuity

Every state in `scalar_ic.esm` declares a `default` that **differs** from its
`ic`, so a binding that drops the equation reads the default and is caught rather
than masked. The three RHS forms are separated — `u` a plain literal, `q` a
literal arithmetic expression that must const-fold, `w` a parameter-referencing
expression — so a binding that handles one and not the others cannot hide behind
the others. `y` integrates `D(y)/dt = u`, so the seeded value must reach the
*trajectory* and not merely the reported u0. `z` declares no `ic` at all and pins
the default fallback, which is what stops "seed everything from the `ic`" from
being a passing over-correction. `scalar_ic_in_array_model.esm` re-runs the
contract for a 0-D state sharing a model with an ARRAY state, routing the
document through each binding's array runtime instead of its scalar one; its
array state is the anchor proving the array-`ic` path is intact while the 0-D one
is dropped.

#### 5.16.3 Gate

Per-binding runners drive both fixtures and gate every assertion actual against
the committed goldens: **Julia** —
`pkg/EarthSciAST.jl/test/conformance_scalar_ic_test.jl`; **Python** —
`pkg/earthsci-ast-py/tests/test_scalar_ic_conformance.py`; **Rust** —
`pkg/earthsci-ast-rs/tests/scalar_ic_conformance.rs`. `bindings_required` is
`["julia", "python", "rust"]`. Each runner additionally pins the §11.4 seeding
precedence directly on its own typed build path.

### 5.17 Simulation-Output Derivation (normative)

The `streaming-output-sinks` RFC §7–§9 derivation turns a document plus the flat
state's element names into the dimension-labeled, CF-annotated **output plan** a
Zarr writer is handed. It exists in two bindings —
`pkg/EarthSciAST.jl/src/output_plan.jl` and
`pkg/earthsci-ast-rs/src/data_output.rs` — and the shared **offline** corpus lives
in `tests/conformance/output_derivation/`.

This is a **quiet-wrong-shape** gate, and it closes a hole rather than deepening
an existing one: until this corpus the derivation had **no cross-language gate at
any level**. The gate one reaches for is EarthSciIO's
`conformance/write_spec.json`, but that is an *already-derived* schema (`dims`,
`time_dim`, `coords`, `vars`, `chunk_shape`, `shard_shape`), so the write corpus
starts **downstream** of derivation and drives the writers from a hand-authored
shape. The two compose end to end, because a derivation corpus's output type is
the write corpus's input type:

```
.esm ──[derivation, §5.17]──▶ OutputSchema ──[writers, EarthSciIO]──▶ Zarr store
```

Four divergences were carried silently until the corpus existed; all are resolved
in RFC §16.12, two of them changing normative on-disk behaviour.

#### 5.17.1 What is compared

For each case the binding derives the plan from three inputs — the `.esm`
document, the `slot_names` (the flat state element names, **in flat order**), and
the caller-named `observed` subset — and compares the whole plan structurally
against the committed golden. Comparison is **exact**, not tolerance-based: every
field is a name, a count, an index or a declared coordinate value, so there is no
band to allow.

The corpus keeps `slot_names` an **input** rather than running a build. The
cell-key scheme (`name[i,j,…]`, 1-based, column-major, dim 0 fastest) is itself
specified by RFC §7 and is byte-identical across bindings, so making it an input
keeps the gate on the derivation seam instead of admitting a compiler, a solver
and their version skew into a metadata test.

Representation contract, so the two bindings compare on one form:

| Field | Contract |
|-------|----------|
| `vars[].flat_indices` | 0-based, **row-major (C-order)** within `shape` — the writer-facing layout, transposition applied. Rust stores this natively; Julia converts from its 1-based `cart` form with `row_major_flat_indices`. |
| `vars[].dims` | the **on-disk** dimension list: record axis FIRST, then spatial axes. A scalar's dims are exactly `[time_dim]`. |
| `grids[].dims` | that grid's *spatial* axes only, `[name, length]` in first-seen order. The record count is absent — a plan is derived once and stays valid however many records are written. |
| grid order | first-seen spatial-dim-**signature** order, the signature being the SORTED SET of a variable's dim names, so axis order does not fragment a grid and every scalar (empty signature) lands in ONE shared 0-D grid. |
| variable order | sorted by base name within a grid. |
| `chunk_shape` / `shard_shape` | **not** compared — writer policy chosen by the sink, not derived from the document. |

#### 5.17.2 Non-vacuity

`scalar_0d.esm` is purely 0-D: four bare scalars, so a binding that gives a scalar
a synthetic singleton axis emits four grids where the golden has one, and dims
`[<base>_d0, time]` where the golden has `[time]`. `scalar_0d_state_only` reuses
the same document and the same flat state with an empty `observed`, so RFC
decision 8 (output is the state **plus a caller-named subset**) is pinned in both
directions on one fixture — a binding that writes every observed field fails one
case and a binding that writes none fails the other. `mixed.esm` carries scalars
**and** two different gridded signatures in one document and must yield exactly
**three** grids; under the old scalar handling it yields five, which is what makes
it the fixture a shape-signature grouping bug shows up in. `mixed.esm` also names
its record axis `t`, so a binding that assumes the literal `"time"` instead of
reading `domain.independent_variable` is caught. `gridded.esm` lists its cell keys
in the column-major order a build emits them while the golden's `flat_indices` are
the row-major transposition, so an identity mapping fails.

Goldens are authored **by hand**, never blessed from a binding's own output: a
blessed golden pins only that binding's current behaviour, which is precisely the
failure this corpus exists to prevent.

#### 5.17.3 Gate

Per-binding runners drive every case and gate the whole derived plan against the
committed goldens: **Julia** —
`pkg/EarthSciAST.jl/test/output_derivation_conformance_test.jl`; **Rust** —
`pkg/earthsci-ast-rs/tests/output_derivation_conformance.rs`. Both are driven in
one shot by
`tests/conformance/output_derivation/run_output_derivation_conformance.sh`.
`bindings_required` is `["julia", "rust"]`; Python, Go and TypeScript are out of
scope because no output derivation exists in them (EarthSciIO's Python track is a
**writer**, which consumes an already-derived schema). Each runner also asserts
the scalar clause directly, so a regression names itself instead of surfacing as
a golden diff. Each runner *renders* the production `derive_output_plan` result
into the golden's shape and compares; neither re-derives anything in the adapter,
so a derivation bug cannot hide behind the test.

#### 5.17.4 Request names

An `observed` request names a variable of the plan, and a binding resolves it in
this order:

1. **Exact.** The request equals a variable's base name: that variable, and no
   other, whatever the other variables are called.
2. **Unique last segment.** Otherwise, the request's last dotted segment equals
   the last dotted segment of EXACTLY ONE variable: that variable. This is what
   lets a caller write `flux` for `Box.flux`.
3. **Refused.** A last segment that more than one variable shares is refused with
   `ambiguous_output_name`, naming the candidates, and a request that matches no
   variable is refused as unknown. Neither is resolved to an arbitrary candidate,
   and neither is silently dropped.

A rule that compares last segments without counting candidates selects `Sink.O3`
as well as `Chem.O3` for a request naming `Chem.O3`, and writes a variable nobody
asked for. The `shared_tail_exact` case pins rule 1 against that. The manifest's
`refusals` pin rule 3 for a bare request (`O3`) and for a qualified request that
names neither component (`Emis.O3`), and each runner asserts the refusal's
registered code. The code is registered in all five bindings, although only Julia
and Rust derive an output plan.

**A merged-away name is the caller's to resolve.** `derive_output_plan` does not
take the flattened system's `merged_variable_renames` map and does not consult
it. A caller holding a name an `operator_compose` merge deleted (§5.35) resolves
it through that map BEFORE calling; every in-repo caller does, namely Rust's `esm
simulate --format grid` and `SolveOptions::output_observed`. A merged-away name
passed straight through is an ordinary request: it matches nothing exactly, so it
is refused unless its last segment designates exactly one variable.

### 5.18 Working Precision — `domain.element_type` (normative)

`domain.element_type` (esm-spec §11.3) declares the precision a document is
**evaluated in**, and this section says what that obliges a binding to do. It is
written because the field was, in every binding, *accepted and then ignored*: a
document declaring `"Float32"` evaluated in binary64 and returned the binary64
answer, with nothing in the result to say so.

#### 5.18.1 The contract

`"Float32"` means the evaluator computes in **IEEE binary32, rounding once per
operation**. It does NOT mean "store as f32 and compute in f64", and the
difference is not a matter of storage or speed — it decides answers:

```
100 * ((100 - 73.5) / 100) / (100 - 73.5)
  = 1.0                exactly, in binary64
  = 0.99999994         in binary32   (0x3F7FFFFF, one ulp below one)
```

Downstream, a residual that is `0.0` in binary64 and `5.96e-08` in binary32
propagates through an age-distribution recurrence until a `modfrc <= 0` skip
changes sides, and a relational model emits **144 rows instead of 140**.
Per-operation rounding decides which rows exist, so this is a correctness
contract, not a performance one.

What must round:

| Site | Rule |
|------|------|
| every arithmetic, comparison and logical operator | operands narrowed to binary32, the binary32 operation applied, the binary32 result returned |
| a reduction's ⊕ (`sum`, `product`, `min`, `max`) | rounds per accumulation step — an N-term sum rounds N times, NOT once at the end |
| numeric literals, including a `const` op's raw JSON value | rounded where they enter the evaluation |
| parameter values, initial conditions, host-supplied factor arrays | rounded once on ingress |
| build-time constant folding | rounds identically to run-time evaluation, or a folded subexpression and an evaluated one disagree |

What must NOT round: **index expressions' integer semantics**. Loop-index
bindings and axis ramps are exact integers used as subscripts. Because the
expression language has no integer type they share the value kernels, so index
*arithmetic* is exact only while every value it produces stays within `2^24` in
magnitude. A binding MUST therefore refuse
(`float32_unsupported`, naming the expression) any index expression evaluated
in binary32 — an `index` subscript, or any of its subexpressions — whose range,
computed statically by interval arithmetic over the loop ranges known at build,
exceeds `2^24` in magnitude, rather than let a subscript round silently. A
subscript is evaluated in the precision esm-spec §11.3.1 infers for it: under
`"Float32"` everywhere outside a binary64 subtree, and in a binary64 document
inside the equation of a variable declared `"Float32"` (fixture
`f32_per_variable_offset_subscript.esm`). Under `"Float32"`, a declared
index-set extent above `2^24` is the simplest such case and is refused the same
way, naming the index set. A subscript whose range depends on a value not known
at build (a state, a parameter) is not bounded by this rule. Example: the flat
offset `index(F, layer * 200000 + c)` over `layer ∈ 1..100`, `c ∈ 1..200000`
has every extent far below `2^24` and is refused (its range reaches
20 200 000); fixture `f32_flat_offset_subscript.esm` (§5.18.4).

Elementary functions (`exp`, `log`, `sqrt`, `sin`, …) are evaluated by the
**binary32** entry points, not by the binary64 function rounded afterwards. The
two differ in the last ulp, and the binary32 form is what a `real*4` reference
implementation does. As in binary64 (esm-spec §4.2 "Accuracy"), each binary32
result MUST be within one binary32 ulp of the correctly rounded result, so two
bindings' results can differ by two, and `^` MUST be within 10 binary32 ulps of
the correctly rounded result; `+ - * /` and `sqrt` are correctly rounded and
therefore bit-identical everywhere.

#### 5.18.2 No silent fallback

Three refusals, each naming what it refused:

1. An `element_type` that is neither `"Float64"` nor `"Float32"` is an error
   (`unsupported_element_type`), never a quiet binary64 evaluation.
2. A construct whose numeric work is hand-written binary64 is an error under
   `"Float32"` (`float32_unsupported`) naming the construct. No core op is such
   a construct; the standard-library definitions (`lib/*.esm`) are ordinary AST
   and evaluate at the working precision like any other expression.
3. **Time integration** follows esm-spec §11.3.2. A binding unable to
   integrate a state at its declared precision MUST refuse with
   `float32_unsupported`. See §5.18.5.

A binding that cannot honour a clause MUST refuse it. Evaluating part of a
document in a precision it did not ask for, and saying nothing, is the defect
this section exists to prevent.

#### 5.18.2a Per-variable overrides — `ModelVariable.element_type`

A variable MAY declare its own `element_type`, which overrides the document's
for that variable and for the arithmetic over it. Absent, it is the document's,
and a document in which no variable declares one MUST behave exactly as §5.18.1
describes, bit for bit. (The straightforward way to keep this true is to run such
a document through the same path as before the field existed.)

**Why the field exists.** One document-wide float precision cannot express the
split every relational port of a `real*4` reference needs. Binary32 represents
every integer only to 2²⁴ = 16 777 216, while such a model's join keys are
routinely far above it: a ten-digit category code is ≈ 2.26 × 10⁹, 135× beyond. Under
a document-wide `"Float32"`, reading one real 1 183-row key column gives **48**
distinct codes where binary64 gives **214**; `2265007010` and `2265007015` both
become `2265007104`, so a `join.on` over them merges two unrelated equipment
categories. The reference is `real*4` in its floating-point QUANTITIES and
`INTEGER` in its keys; this field is how a document says that.

**Propagation (static).** Precision is inferred from the leaves of each
expression, once, at build time:

| Position | Precision |
|---|---|
| numeric literal | none of its own — adopts its context, as an unsuffixed constant does in C |
| model variable | its declared `element_type`, else the document's |
| a name that is not a model variable (loop symbol, `t`, metaparameter, relation tag) | context-adopting |
| any other operator | its operands' |
| comparison / logical operator (`== != < <= > >= and or not`) | its operands must agree with EACH OTHER; the 0/1 flag it returns is exact in every precision, so the operator is context-adopting to its parent |
| equation | stores at its left-hand side's |

The comparison rule is load-bearing, not a convenience: it is what makes
`sum(quant[i] * (key[i] == k))` legal with `quant` binary32 and `key` binary64.
The predicate is evaluated in binary64 — otherwise both sides narrow and two
distinct keys test equal — and hands the arithmetic a flag, not a key.

**Refusal.** An operator whose operands carry different declared element types,
or an equation whose right-hand side disagrees with its left-hand side, MUST be
an error (`mixed_element_type`) naming the operator (or the equation), BOTH
element types, and for each type one variable that supplies it. If an equation
side uses the document default because no variable supplies its precision,
identifying that side and its element type suffices. A binding
MUST NOT resolve the mix by a usual-arithmetic-conversions rule: widening makes
a quantity declared binary32 come out binary64 with nothing in the result to say
so, and narrowing destroys the binary64 operand, which is the corruption the
field exists to prevent. There is no mixed-precision escape (esm-spec
§11.3.1): the format has no conversion operator, and an equation storing a
binary64 right-hand side into a binary32 left-hand side is itself
`mixed_element_type`. A calculation requiring binary64 uses matching
`"Float64"` operands and destination, including explicit declarations that
override the document default. A comparison requires matching operand
types and yields an exact 0/1 flag usable at either precision.

**Ingress is not enough.** A binding MUST NOT implement this field by exempting
a variable only where its data enters. The first expression over the value undoes
that: `floor(scc/1000)*1000`, the fallback ladder that widens a key to its
category, is `2260007000` in binary64 and `2260006912` in binary32. An
implementation that exempts ingress alone will pass a round-trip test and fail
every model that computes on a key.

**Where the precision lives at run time.** Two granularities, and a binding
needs both. An equation's precision belongs to the RULE it compiles to (the
variable it defines) rather than to a wrapper node around its right-hand side —
a wrapper there is invisible to the evaluator and very visible to every pass
that pattern-matches that root. A subtree INSIDE an expression whose precision
differs from its equation's (the predicate case) needs its own marker. A
compiled artifact MUST carry the per-variable table and re-arm it at each run
entry, not only at build: a solve happens after the build's guard is gone, and
an artifact that remembered only the document precision evaluates its binary64
columns in binary32 at run time.

#### 5.18.2b Mounts — a leaf's `domain.element_type` crosses the edge

A mounted document's `domain` does not merge into the mounting document, so its
`element_type` would otherwise vanish at the edge: a `"Float32"` leaf mounted by
a document that declares no domain evaluated in binary64, and
`100 * ((100 - 73.5) / 100) / (100 - 73.5)` came out `1` through the mount and
`0.99999994` standalone, with nothing to say so. esm-spec §4.7 ("Working
precision crosses a mount") makes the edge write the leaf's declared precision
onto every variable of the spliced component that declares none, whenever it
differs from the mounting document's effective precision (its own declaration,
else inherited from its mounter, else determined by the root format version as
in §5.18.6). A leaf that
declares no precision adopts its mounter's.

Obligations, per binding:

1. **Load.** The written `element_type` fields MUST be exactly those §4.7
   specifies — no more (a field equal to the enclosing effective precision is
   not written) and no fewer — at both mount forms and through nested mounts,
   and MUST survive `load → emit`. This is a loader contract and binds all five
   bindings, evaluating or not: a binding that drops the field at the mount has
   discarded the declaration before any evaluator could honour it.
2. **Refusal at load.** A component that must receive the field but is, or
   carries, a reaction system is `element_type_uncarried`.
3. **Evaluation.** An evaluator that honours per-variable precision (§5.18.2a)
   honours the written fields with no mount-specific code. One that cannot
   carry a written field at some construct MUST refuse it
   (`element_type_uncarried`), and one that does not evaluate binary32 at all
   MUST refuse the variable (`float32_unsupported`, §5.18.2), as Julia and
   Python's `native` and `interpreter` do. Mixing a mounted binary32 variable with a
   binary64 one of the mounting document, by an equation or by a coupling, is
   `mixed_element_type` (§5.18.2a).
4. **Time integration.** A mounted leaf's binary32 state follows
   esm-spec §11.3.2. A binary32 state has the same semantics whether its
   precision comes from the domain, a variable override, or a mount.

Gate: `tests/conformance/mount_element_type/` (README there). `expected.json`
pins, per fixture, every written field and every load-time refusal (all five
bindings), and the evaluated values at zero tolerance plus the build-time
refusals (the bindings that evaluate per-variable precision: Rust, and Python
under `jax`).

#### 5.18.3 Implementation note: the fast paths

The clause "every operation rounds" is easy to state and easy to implement
incompletely, because a mature evaluator has more than one definition of the
arithmetic. In the Rust binding the audit found **five** places that compute
`x + y` and friends, only one of which was the nominal kernel table:

| Site | Status |
|------|--------|
| `apply_binary` / `apply_unary`, `binary_kernel_of` / `unary_kernel_of` | the shared tables — precision-aware |
| `vectorized::vec_combine`'s monomorphized arms | hand-copied f64 closures; **this is the one the witness document actually executed** |
| `tape::exec::fused`'s `dispatch_bin_kernel!` / `dispatch_un_kernel!` | hand-copied f64 closures |
| `tape::exec::fused`'s `MicroOp::Bin2` compositions | hand-copied f64 closures |
| `vectorized::eval_vec_contracted`'s sum-of-products fusion | hand-written `*o += x * s` |

Each was there for a good reason (removing an indirect call from an element
loop) and each was documented as bit-identical to the shared kernel — which it
was, *in binary64*. A binding implementing this section should enumerate its own
such sites explicitly; passing the witness document is the check that it found
them all, because the witness routes through the vectorized overlay.

#### 5.18.4 Gate

The witness document and its Float64 twin live in
`pkg/earthsci-ast-rs/tests/fixtures/precision/`. Both carry an inline `tests`
block asserting at **zero tolerance** (`rel: 0, abs: 0`), because a tolerance
cannot see the one-ulp difference that is the entire point.

The per-variable gate is `f32_per_variable_element_type.esm` in the same
directory — one document whose quantities round per operation in binary32 while
its keys stay exact through ingress, through `floor(scc/1000)*1000`, and through
an equality that binary32 would make two codes ten apart pass — and
`f32_mixed_element_types.esm`, which MUST NOT build. Both are asserted at zero
tolerance for a sharper reason than the one-ulp case:
`|2260006912 − 2260007005| / 2.26e9` is 4.1 × 10⁻⁸, **two orders of magnitude
inside** the default 1 × 10⁻⁶ relative tolerance, so a tolerance-based assertion
cannot see this class of corruption at all. A key set must be compared exactly.

Two more documents in the same directory MUST NOT build:
`f32_key_not_representable.esm`, a `"Float32"` document whose binary32 `==`
key operands hold `2265007010` and `2265007015` (five apart, one binary32
value), refused with `key_precision_insufficient` naming the key (esm-spec
§11.3.3 P8); and `f32_flat_offset_subscript.esm`, whose flat-offset subscript over small
extents reaches past `2^24`, refused with `float32_unsupported` naming the
expression (§5.18.1). Two more cover the reach of those rules:
`f32_per_variable_offset_subscript.esm`, the same subscript in a binary64
document inside the equation of a variable declared `"Float32"`, refused the
same way; and `f32_key_through_arithmetic.esm`, whose key reaches `==` only
through arithmetic (`(sccA + 0) == sccB`), refused with
`key_precision_insufficient`. By contrast `f32_key_name_in_other_model.esm`
builds and passes its test: a key and a non-key variable of another model
share a bare name, and the non-key's unrepresentable values are not a key's
(P8 matches a key by its fully scoped name).

Rust runs the gate, and so does Python under `jax`
(`pkg/earthsci-ast-py/tests/test_jax_precision.py`), the witnesses at zero
tolerance too. Julia, and Python's other compilers, refuse a build
that needs binary32 evaluation (`float32_unsupported`, §5.18.2b point 3); Go and
TypeScript do not evaluate but carry and re-emit the field (§5.18.2b point 1).
Status is tracked in `ESM_COMPLIANCE_VALIDATION_MATRIX.md` §Precision.

#### 5.18.5 Integration gate

`tests/conformance/precision_integration/vanishing_increment.esm` exercises
the public integration path. The trajectory of `x` is exactly 1 at every
accepted step in binary32. In binary64, the increments accumulate to about
1.000001 at 100 seconds. The Rust integration tests exercise both compiler
routes, all three solver algorithms, the stepping API, the per-class
precision metadata, and the tolerance and clock refusals. The public RHS
test supplies 100000001 as binary64 time and checks that a binary32
expression reads 100000000, including when called from a fresh thread.
The Rust test also runs every §5.9 PDE fixture with Float32 state and compares
its trajectory with the existing binary64 reference.

Rust uses a single scalar type for its built-in integrator. It refuses mixed
state types and Float32 runs with distinct output, span, or provider-refresh
times that coincide on its binary32 clock.

Python runs the document under `jax` with every method of its `solve`, and `x` is
exactly 1 at each output. It rounds each binary32 state after every accepted
step and keeps its clock, norms and linear algebra in binary64, so it takes a
state vector of both types; `solution.precision` reports them. Julia, and Python's
other compilers, refuse builds requiring Float32 dynamics with
`float32_unsupported`.

#### 5.18.6 Declared and unspecified precision

The binding's precision-source accessor MUST distinguish omitted precision at
the root from a declaration, including per-variable overrides written by a
mount. Omission below esm 2.4.0 remains a binary64 declaration. From 2.4.0
onward, an omitted root and variable precision stays unspecified without
changing the built-in binary64 evaluation path. A mounted leaf that declares
binary64 below an unspecified root MUST retain its declaration through load,
emit and reload. A reaction-system leaf that declares binary64 below an
unspecified root is `element_type_uncarried`, and the refusal names the
unspecified mounting document and the declaration that resolves it; below
esm 2.4.0 the same mount loads. Fixtures: `root_unspecified.esm`,
`root_legacy.esm`, `reaction_f64_unspecified.esm` and
`reaction_f64_legacy.esm` in `tests/conformance/mount_element_type/`, whose
`expected.json` pins each binding's precision-source accessor
(`precision_sources`) and the refusal's text (`load_error_contains`).

Any external binary32 build option exercises the same precision inference and
per-operation rounding as a declared binary32 document. Check the rounding
witness at zero tolerance. A request introducing a mix or reaching only
declared variables fails with `precision_choice_conflict`. An unspecified
variable used as an equality or join key fails with
`key_precision_unspecified`, and every binding's `validate` reports it as a
`warnings` entry (never on `unit_warnings`) for any run (a binary32 key whose
build-time values binary32 cannot all represent is refused at build with
`key_precision_insufficient`, esm-spec §11.3.3 P8): the shared fixture is
`tests/conformance/precision_source/key_comparison.esm`, its expectations in
`expected.json` beside it. With both keys declared binary64, their exact
comparison may feed the binary32 group. Consumer-level tolerance, conversions
and result metadata follow esm-spec §11.3.3 P5–P9.

### 5.19 Causal Self-Reference (Recurrence) Along One Index Axis (normative)

> Normative definition of the construct: **esm-spec §4.3.1.1**. Rationale and
> alternatives: `docs/content/rfcs/causal-self-reference-recurrence.md`. This
> section is the cross-binding *conformance* contract.

A **recurrence definition** is an equation defining an array-shaped unknown `V`
whose RHS `faq` body reads `index(V, …)` at a strictly earlier position along
exactly one of the aggregate's output axes. It is the one construct in the format
whose output cells are **not independent**, so its conformance contract is stated
in terms of order, not only of value.

#### 5.19.1 Bit-identity, and why it is available

A recurrence's value is **bit-identical across executing bindings** and belongs in
the §5.2 *Forward cumulative (prefix) reductions* company rather than under the
§5.9 simulation tolerance. The argument is §4.3.1's, one step further:

* the sweep order is fixed (recurrence axis outermost, ascending; remaining axes
  inside it in `output_idx` order);
* each cell's value is published before the axis advances, so the value read at a
  lag is the value the sweep already wrote — not a converged approximation to it;
* the body at each cell is an ordinary cell-restricted `faq`, evaluated by
  §4.3.1's own ascending accumulation order.

Together these make the result a **fully determined** function of the document, in
the same sense a left fold is. There is no reassociation left for a binding to
choose, so a divergence is a defect, not a floating-point fact. The `jax`
compiler sweeps in the same order, but may fuse a multiply and an add of the
body, so its values are held to its tolerance floor (§5.38.2) instead of to the
bits. A conformance
fixture for this category MUST therefore pin the arithmetic **order**, not merely
the answer to a loose tolerance — see §5.19.3.

#### 5.19.2 Forbidden implementation strategies

A binding MUST NOT evaluate a recurrence definition through any path that
reorders or batches its cells: whole-array / vectorized overlays, fused or tiled
kernels, per-cell kernel class merging, parallel-prefix or blocked accumulation,
or any tape whose scheduler is free to reorder — except for the slice batching
below, which reorders nothing. These are not "different but
equivalent" — the cells are not independent, so a reordering computes something
else. A binding whose default array path does any of the above MUST detect a
recurrence definition and decline that path for it specifically, and SHOULD make
the decline observable (a bail log, a cascade tally, a build-inspection entry) so
a silent promotion back onto a reordering path is detectable in test rather than
in a wrong number.

**Slices are the one batching that is not a reordering.** The cells of `V` that
share one coordinate on the recurrence axis form a *slice*, and no cell reads
another cell of its own slice (every self-read has lag 0 off the recurrence
axis). esm-spec §4.3.1.1 point 4 therefore lets a binding evaluate a slice's
cells together — vectorized, kernel-merged, or as one tensor operation — on three
conditions: (a) slices complete in ascending order, each before any cell of the
next is evaluated; (b) each cell's value is computed by the same sequence of
operations the sequential sweep performs, with no reassociation, no fused
multiply-add the sequential sweep does not perform, and §4.3.1's ascending
in-body accumulation order; and (c) a self-read of the cell's own slice or a
later one faults as in §5.19.4. Under those conditions the values are the
sequential sweep's to the bit, so §5.19.1 is unaffected; everything else in this
section stands. Fixture `10_recurrence_slice_batch` pins (b): its body
`a[j]*V[j,k-1] + b[j]` differs in the last bit at 128 of its 384 cells when the
multiply and add are fused.

`O(N)` running accumulation, which §4.3.1 licenses for a forward prefix scan, is
**not** available here as a rewrite: a recurrence's per-lag weights differ, so no
single carried value summarizes the history. The sequential sweep *is* the
`O(N · cost(body))` implementation.

#### 5.19.3 The order pin (required fixture shape)

A conformance fixture in this category MUST include at least one assertion whose
value distinguishes the normative order from every other order or association.
Pinning `[1, 2, 4, 8]` alone does not: it is exactly representable and every
plausible wrong order still terminates on some power of two.

The required shapes are:

1. **A catastrophic-cancellation ladder.** A recurrence over magnitudes that do
   not survive reassociation — the same device the prefix-scan fixtures use
   (`1e16, 1, −1e16, 1`) — asserted to the bit. A reassociating or reordered
   evaluation lands on a different, *nameable* wrong value, which the fixture's
   description states, so a failure diagnoses itself.
2. **A multi-lag fixture.** At least one self-read at a lag `> 1`, and at least one
   whose lag comes from an index **symbol** rather than a literal, so a binding
   that implements only `acc[i] = f(acc[i−1], …)` fails rather than passes on a
   subset.
3. **An order-inside-the-body assertion.** A recurrence whose cell body is itself a
   `reduce` fold over several terms, one of which is the self-read, asserted to the
   bit — so §4.3.1's ascending in-body order and the recurrence's cross-cell order
   are pinned together rather than only in combination.

Assertions in this category are pinned to **specific values**, never to a bound
and never to "it ran". A recurrence that silently resolves an unavailable self-read
to `0` reproduces plausible-looking numbers for a whole axis, so a tolerance-shaped
assertion here is worse than no assertion.

#### 5.19.3a Working precision of the carried value

The recurrence has no accumulator distinct from the array it writes, so the value
read at a lag carries the defined variable's `element_type` (§5.18, esm-spec
§11.3.1) — and it MUST be rounded to that precision **at every cell**, not only
when the finished array is handed back. A binding that carries binary64 partials
through a `Float32` recurrence and narrows at the end produces a *better* answer
than the `real*4` reference it is being compared against, which is the failure mode
hardest to notice: the numbers look right and the low bits are wrong in the
direction of plausibility. A fixture in this category that declares `Float32` MUST
therefore be pinned to the binary32 fold with **zero** tolerance, and its
description MUST name the binary64 value the un-rounded implementation would give.

#### 5.19.3b Every evaluation route, not the convenient one

A binding typically has more than one way to materialize an observed — a
per-step route used while integrating, and a build-time route that materializes
a relational document's whole observed graph up front. **A conforming binding
MUST evaluate a recurrence identically on every such route, and its test tier
MUST exercise every route it has.**

This is not a hypothetical. The Rust binding shipped the construct implemented
on its per-step route only. It was correct under `esm test` and DEAD wherever
the build pipeline was taken — which is any document that ingests so much as one
column the recurrence never reads, and every document under `esm simulate`,
whose static branch rebuilds with the pipeline on precisely in order to
materialize an array observed. On that route the self-read fell through to an
unbound-name `NaN`, and `max(NaN, 0.0)` returns `0.0` (IEEE-754 `max` yields the
non-NaN operand), so a body containing a clamp — which the motivating fold's
body is — produced a finite, plausible, monotone, wrong field with nothing
logged at any level. Nine numeric fixtures and this whole section were green
throughout, because all of them drove one route.

Two obligations follow, and the second is the one that would have caught it:

1. **One implementation, not one per route.** The sweep is a single function
   both routes call. Two copies is how the two routes came to disagree, and a
   binding with two copies satisfies this section only by accident.
2. **Cross-route agreement is the assertion.** A fixture must be re-checked on
   each route against the SAME pinned value — not merely re-run to see that it
   completes. "Both routes produced something plausible" is exactly the state
   that persisted here for as long as the construct existed.

A binding whose routes cannot be made to agree MUST make the unsupported route
decline loudly (§5.19.2 already requires this of a reordering route); a laundered
zero is the one outcome this construct exists to prevent.

#### 5.19.4 Fail-closed reads

An out-of-range or not-yet-published self-read is `E_TREEWALK_RECUR_UNAVAILABLE`
and MUST NOT resolve to a number. §5.5.5's zero-ghost convention for
state/observed gathers is **never** applied to a causal self-read, and neither is
a NaN sentinel sufficient on its own: a body containing `max(x, 0)` (or `min`,
or a comparison) turns a NaN into a plausible number in most IEEE-754 min/max
formulations, and the recurrence then feeds that number to every later cell. A
binding MUST surface the fault through whatever channel makes the run fail — a
raise, or a latched diagnostic drained at every exit of the solve — and MUST NOT
report a solution built on one.

#### 5.19.5 Rejection parity

Every binding — executing or not — MUST reject a self-read that is not a
well-founded causal read, with the codes esm-spec §4.3.1.1 *Rejections* lists
(`recurrence_not_wellfounded`, `recurrence_unsupported_form`). This is a
*validation* category (§5.2 row **Validation**, exact agreement), so the two
non-executing bindings carry the same rejection duty as the three executing ones;
it is the only part of this construct they implement.

The rejections are pinned **across bindings**, not per binding, in
`tests/conformance/recurrence/rejections.json`: a set of malformed documents, each
driven by every binding. A per-binding unit test is not sufficient for this and
the corpus records why — the boundary case `unprovable_offset_on_two_axes` (an
unprovable lag is admitted, but admitting it identifies the recurrence axis
without stopping the axis *count*, so two of them is still two axes) was found by
one binding's author and held by one binding's unit test, which is precisely how
five bindings drift apart on a single `if`.

##### The exemption is gated on CANDIDACY, not on well-foundedness

A binding admitting this construct has to stop some existing check from firing on
the self-edge — a cadence seeder, an observed-cycle detector, a trivial-DAE
factoring. **That exemption MUST be gated on whether the equation is a
*candidate* — an array-shaped unknown with at least one `index` self-read in its
own RHS, well founded or not — and MUST NOT be gated on the well-foundedness
verdict.**

Gating on the verdict is the intuitive choice and it is wrong, in a way that
destroys exactly what this section requires. An ill-founded self-read is by
definition not well founded, so the exemption would not apply to it, so the
pre-existing cycle check fires and collapses the document to one cycle error —
and the `recurrence_not_wellfounded` / `recurrence_unsupported_form` diagnosis is
never reached. That is the original masking defect moved from the legal case to
the illegal one: the construct's whole purpose is to replace a silent or
mis-attributed failure with a named one, and this gives the name back up.

The mirror-image mistake is just as easy and was made independently: gating on
**"is this a self-edge at all"**, which is *wider* than candidacy. That exemption
swallows equations the recurrence check does not own — a scalar `x ~ x + 1`, or a
bare `s ~ s + 1` over an array — and silently drops the cycle diagnosis they used
to get, for a self-reference that can never be a recurrence because it has no axis
to fold along. Both mis-gatings lose a diagnosis; the narrow one loses the
recurrence codes, the wide one loses the cycle error.

Candidacy answers the right question: *does the recurrence check own the
diagnosis for this equation?* If it does, hand the equation to that check and let
it decide; if it does not, leave every existing check exactly as it was. A scalar
`x ~ x + 1` has no `index` read and so is not a candidate — it keeps whatever
diagnosis it had, because a scalar self-reference has no axis to fold along and
can never be a recurrence. So does a bare `s ~ s + 1` over an array.

The distinction only *bites* where a cycle check runs inside validation. Rust's
self-edge drop lives on the simulate path, so its validator never had a cycle to
suppress and either gate reads the same; TypeScript's `CadenceSeeder` runs inside
`validate()`, where the difference is six negative cases. A binding MUST
determine which shape it has rather than copy another binding's placement — and
that is why the negative cases are pinned in a shared corpus every binding reads
rather than in each binding's own tests, where this flip fails nothing.

##### Recurrence groups (esm-spec §4.3.1.2)

The same contract covers a recurrence **group**: several array observeds that
read one another only through `index`, each read either at a strictly earlier
position along one shared axis or, acyclically, at exactly the cell being
written (esm-spec §4.3.1.2 rule 1). Everything above transfers member by member, with one widening: the
exemption that drops a candidate's self-edge also drops every edge **between two
members** of a group *candidate* — a strongly connected component of two or more
array-shaped observeds whose internal edges are each carried by an `index` read —
and it is gated on that candidacy for the reason above. A component held together
by a bare read, or with a scalar member, is no candidate and keeps its
`observed_cycle`; a candidate with an ill-founded read reaches
`recurrence_not_wellfounded` or `recurrence_group_axis_mismatch`, never the cycle
error. Every binding that drops the self-edge in a cycle detector or a cadence
seeder drops the group's internal edges at the same place.

An executing binding evaluates a group by the reduction §4.3.1.2 states — the
stacked single recurrence over the frame plus a trailing member axis — through
its ONE recurrence sweep, on every route (§5.19.3b). It need not build the stacked
array literally; it must produce its values, cell for cell. The group fixtures in
`tests/conformance/recurrence/` are held to ZERO tolerance like the rest of the
category.

Where the candidacy predicate and the recurrence validator LIVE is incidental:
TypeScript keeps both at core level (`src/recurrence.ts`) because its `validate/`
layer already imports its cadence module, Rust splits them across
`structural.rs` and `simulate_array/compile.rs`. Nothing in this contract depends
on the layering, only on the two predicates agreeing — which is best assured by
sharing one implementation of the check between them.

**What is pinned is the `(code, path)` pair, and NOT the diagnostic prose.** A
binding MUST NOT be tested against another binding's wording. This is a
deliberate line rather than an omission: the same defect legitimately reads
differently depending on which check reached it first — an unbound parameter used
as a *whole* index is reported by the coefficient test in some bindings and by the
affinity test in others, and both are correct descriptions of the same
rejection — so pinning prose would turn the first reworded error message into a
cross-binding conformance failure. Message text is required to be *useful*
(§7.2), not identical.

Conversely, admitting a well-founded recurrence MUST NOT weaken any cycle
handling. The distinction is precisely the self-edge: `V → V` through a strictly
earlier position is an **ordering within one variable** and is dropped from the
observed dependency graph, while `a → b → a` is a genuine cycle that no order
satisfies. So whatever a binding did with a two-variable algebraic cycle before,
it must keep doing — `tests/conformance/simulate_cycles`' fail-fast contract is
unchanged — and it must not diagnose one as a recurrence on the way. A binding
that admits a recurrence by disabling its observed-cycle detector has not
implemented this section.

(Rust's own two-variable cycle handling is uneven and this section does not
pretend otherwise: `circular_dependency` is a model-to-model coupling code, the
scalar path fails fast, and the array path's two-variable algebraic cycle fails
to materialize rather than being diagnosed. That gap predates this construct and
is out of its scope; what this section requires is that a recurrence not be
confused with it in either direction.)

### 5.20 Non-Finite Assertion Actuals (normative)

Every other §5 category governs *what a binding computes*. This one governs
what it does with the number afterwards: the §6.6.3 **pass predicate** when the
computed value is not finite. The three simulation bindings — **Julia, Python,
Rust** — must agree on the verdict. The shared **offline** fixture lives in
`tests/conformance/assertion_nonfinite/`.

esm-spec §6.6.3 pins the predicate as

```
actual == expected    OR    (actual and expected both finite AND |actual − expected| within the resolved tolerance)
```

A `±Inf` or `NaN` actual therefore FAILS against every finite `expected`, at
every tolerance, and the equality clause covers only the same infinity with the
same sign.

#### 5.20.1 Why this needs a category

**It is the gate on the gate.** An inline assertion is the only check a
`.esm`-only project has below a whole-output comparison, and the tolerance
arithmetic alone is *vacuously satisfied* by an infinity: `|Inf − expected| =
Inf ≤ max(atol, rtol·max(Inf, |expected|)) = Inf` for every `expected`. A
binding that applies the bound without the finiteness guard therefore passes
mutually contradictory assertions on one value — 42, −5 and 0 at once — and
reports a green run for a document whose arithmetic overflowed. That is worse
than a wrong number, and it is invisible: nothing in the summary distinguishes
it from a document that is right.

Julia was already conforming and is therefore the reference binding: its
`_check_assertion` delegates to `isapprox`, defined as `x == y || (isfinite(x)
&& isfinite(y) && norm(x−y) ≤ max(atol, rtol·max(norm(x), norm(y))))`. The Rust
`check_assertion` and the Python `_check_assertion` both documented themselves
as "Julia `isapprox` semantics" and both dropped the finiteness clause — a
re-implementation drifting from the binding it names, which is exactly the class
of divergence this suite exists to catch, and which no other category could see
because every other fixture's actuals are finite.

#### 5.20.2 What is compared

The category is an inline-test tier (§5.45): each in-scope binding runs the
fixture's inline test through its official inline-test runner
(`run_inline_tests`) with the pinned integrator, under every compiler the
fixture's `required` map names. Every assertion but one is meant to fail, and
the manifest's `cases` (§5.45.7) declare each of those:

| Field | Contract |
|---|---|
| `actual` | The computed value: `"Infinity"`, `"-Infinity"`, `"NaN"`, or a finite number compared at `rtol 1e-9`. Pins that all three bindings' arithmetic produces the SAME non-finite value, not merely that they agree on a verdict. |
| `passed` | The §6.6.3 verdict. **This is the contract.** |

The one assertion that passes is an ordinary one, held to the document's
`expected` and to the golden.

#### 5.20.3 Non-vacuity

The fixture's `base` is a const array of `1e200`; `pos` squares it (`+Inf`),
`neg` negates that square (`−Inf`), `nanv` multiplies it by zero (`NaN`), and
`fin` scales it by one (`1e200`, finite). Cases 1–4 assert the SAME `+Inf` cell
to be 42, 0, `1e308`, and 0-within-`abs 1e300` — mutually contradictory, so at
most one could ever legitimately pass, and a binding reporting several passes is
demonstrably comparing nothing. Case 4 additionally pins the ORDER of the two
tests: `abs: 1e300` is the widest bound a document can spell and it does not
rescue an infinity. Cases 7 and 8 are the two-sided control on the finite path —
a correct finite actual still PASSES and a wrong one still FAILS — so a binding
that "fixed" the category by failing everything fails it.

#### 5.20.4 Gate

The stages of §5.45.5 run the tier for Julia, Python and Rust, whose grading of
it is §5.45.7's. A document cannot spell the other boundary, `expected = ±Inf`,
where the same infinity matches and an opposite one does not: §5.37 feeds it to
each binding's predicate, and each binding's own predicate tests pin it too.
`bindings_required` is `["julia", "python", "rust"]`; Go and TypeScript are
rewrite-only ports with no simulator and no assertion comparison, and are
`scope_excluded` in the manifest.

**What this category does not cover.** It compares *verdicts* on a non-finite
actual, so it is blind to a divergence in the tolerance arithmetic itself: two
bindings scaling the relative bound differently still agree that `Inf` fails.
The one place the §6.6.3 bound has been ambiguous is the scale of its relative
term — `max(|actual|, |expected|)` (symmetric, the settled reading) versus
`|expected|` alone — and the two return different VERDICTS only inside the
narrow band `rel · |expected| < |actual − expected| ≤ rel · |actual|`. Reaching
it takes an OVERSHOOT (`|actual| > |expected|`) whose margin is itself of order
`rel`. Overshoots on their own are ordinary — any integrator landing slightly
above its expectation is one — but landing inside that band is not, and no
fixture in this or any other category does: every fixture assertion in the
corpus gets the same verdict under both readings, which is why the seam is
invisible to fixtures however many are added.

It is pinned instead by **§5.37**, whose fixture is DATA-ONLY: it feeds
`(actual, expected, rel, abs)` tuples straight to each binding's predicate, so
it never has to *arrive* at a discriminating pair — it states one. Promoting the
seam to a *simulation* category would indeed need a fixture whose integrated
actual overshoots its expectation by a pinned margin, which the
pinned-integrator contract does not give; that is a constraint on the shape, not
on the contract. The per-binding unit tests
`assertion_tolerance_symmetry_test.jl` (Julia),
`test_relative_bound_is_symmetric_in_actual_and_expected` (Python) and
`relative_bound_is_symmetric_in_actual_and_expected` (Rust) remain as each
binding's own statement of the same discriminating case and swap-invariance
property; §5.37 is what makes them a repo-wide contract instead of three
independent assertions, and extends the pin to TypeScript.

**All five bindings READ this manifest**, including the two that cannot execute
it: `pkg/earthsci-ast-go/pkg/esm/assertion_nonfinite_scope_test.go` and
`pkg/earthsci-ast-ts/src/assertion-nonfinite-scope.test.ts` each assert their own
exclusion — that their binding is named in `scope_excluded` with a reason and is
absent from `bindings_required` — that the fixture still LOADS in their parser (a
category whose document one binding cannot parse would be a format divergence
hiding behind a scope exclusion), and that the case list stays non-vacuous (at
least one must-fail non-finite case, and at least one assertion no case
declares, which must pass). This is
deliberate, and it is the lesson of the shared rejection corpus that was being
consumed by two of five bindings while reading as though it covered all five: an
exclusion is invisible by construction, so it has to be asserted somewhere that
goes red when it stops being true. Giving Go or TypeScript a simulator will fail
that binding's scope test until it is moved into `bindings_required` with a real
runner.
### 5.21 Tolerance Resolution: the Levels Merge Per Field (normative)

§5.20 governs the §6.6.3 **pass predicate**; this one governs the `(rel, abs)`
pair that predicate is evaluated *with*. esm-spec §6.6.4 resolves tolerance from
up to three declared `{abs?, rel?}` blocks — the assertion's, its test's, and the
enclosing component's — plus the implementation default as a fourth level, and it
resolves them **per field**: `abs` and `rel` each take their value from the
innermost level that declares that field. The three simulation bindings —
**Julia, Python, Rust** — must agree. The shared **offline, data-only** fixture
lives in `tests/conformance/tolerance_resolution/`.

#### 5.21.1 Why this needs a category

**No other tier can see it.** Every fixture in every other category declares
exactly one tolerance block, and a single block resolves identically whether the
rule is per-field or wholesale. The divergence is only observable when two levels
each declare *part* of a tolerance — and until #228 all three bindings did the
same wrong thing there, so cross-binding output comparison agreed as well:

```
model     {rel: 1e-6}
assertion {abs: 1e-9}
                       spec:     (rel = 1e-6, abs = 1e-9)
                       bindings: (rel = 0,    abs = 1e-9)
```

The assertion ran with **no relative bound at all**. That is the same shape of
failure as §5.20 — a gate that silently stops gating — except in the opposite
direction: §5.20's hole made assertions pass that should fail, and this one made
an author's declared tolerance vanish, which can make an assertion fail that
should pass, or (once fixed) admit a value the previous resolution rejected. A
document is the contract; a runtime that drops half of a declared one is
answering a question the author did not ask.

Three bindings agreeing on the wrong answer is exactly what a conformance suite
built on cross-binding comparison cannot detect. This category therefore pins the
rule against the **spec**, not against a reference binding's output, and the
`resolved` pairs in the manifest are derived from §6.6.4's text.

#### 5.21.2 What is compared

**Data-only.** Resolution is a pure function of the declared blocks — it does not
depend on a trajectory, a solver, a discretization or a document — so the
category carries no `.esm` fixture, no `integrators` block (the field is `null`,
and each binding asserts that it is) and no numeric golden. Each in-scope binding
feeds a case's `levels` straight into its resolution entry point
(`_resolve_tolerance` in Julia and Python, `resolve_tolerance` in Rust) and
compares the returned pair:

| Field | Contract |
|---|---|
| `levels.model` / `levels.test` / `levels.assertion` | The declared block at that level, or `null` for "no block at all". Within a block, a bound is **declared** when its key is present with a number — **including `0`** — and **absent** when the key is missing or its value is `null`. |
| `resolved` | The `(rel, abs)` §6.6.4 requires. **This is the contract.** |
| `changed_by_228` | Whether the pre-#228 wholesale rule produced a different pair. Each binding recomputes the old rule and asserts this flag, so the tier cannot quietly stop covering the regression. |

#### 5.21.3 The two rules §6.6.4 had left implicit

Both are pinned by dedicated cases, because both are silent when wrong:

1. **An explicit `0` is a declaration, not an absence.** `{"rel": 0}` says
   *"no relative bound"* and MUST stop the fallthrough; only a missing key (or a
   non-conforming `null`) falls through. Reading `0` as absent is not a corner
   case: `tests/fixtures/recurrence/*.esm` pin the bit-exact recurrence contract
   of §5.19 with a model-level `{rel: 0, abs: 0}`, and a binding that fell
   through from it would run all ten of them at `rel = 1e-6` — the exactness
   requirement gone, with every fixture still green.

2. **The implementation default is the FOURTH LEVEL of the same merge**, not a
   fallback reached only when levels 1-3 are silent. It supplies whichever bound
   is *still* undeclared after them, so an assertion declaring only
   `{abs: 1e-4}` resolves to `(rel = 1e-6, abs = 1e-4)`, not `(0, 1e-4)`.

   The consequence is that **`rel: 0` is the only way a document can ask for an
   absolute-only comparison**, and it is load-bearing rather than stylistic: an
   `abs`-only block that means to be tight silently acquires a `1e-6` relative
   band otherwise. When this rule was adopted, the 69 assertions in the shipped
   corpus that would have picked up that band — including
   `tests/conformance/elementwise_observed_gather` (`abs = 1e-11`),
   `pde_inline_observed_rank2` and `pde_inline_dead_observed` — had an explicit
   `rel: 0` written into the 63 authored blocks that govern them, so every one
   of them still enforces the bound its author wrote. **A new `abs`-only block
   is not an error, but it is a choice**: it asks for the default relative band
   as well, and a fixture that exists to be tight should spell `rel: 0`.

   Note the asymmetry, which is not an oversight: level 4 declares `rel = 1e-6`
   and *no* `abs` bound, so a `rel`-only block resolves to `abs = 0` under
   either reading. Only an `abs`-only block distinguishes them, which is why
   the manifest pins that shape at both the model and the assertion level.

#### 5.21.4 Gate

Julia `pkg/EarthSciAST.jl/test/conformance_tolerance_resolution_test.jl`, Python
`pkg/earthsci-ast-py/tests/test_tolerance_resolution_conformance.py`, Rust
`tolerance_resolution_conformance_manifest` in
`pkg/earthsci-ast-rs/src/inline_tests.rs`. `bindings_required` is
`["julia", "python", "rust"]`; Go and TypeScript carry the `Tolerance` type but
have no inline-test runner, so they never resolve one and are `scope_excluded`.
Both of them assert that exclusion themselves — Go
`pkg/earthsci-ast-go/pkg/esm/tolerance_resolution_scope_test.go`, TypeScript
`pkg/earthsci-ast-ts/src/tolerance-resolution-scope.test.ts`, the same shape
§5.20 uses — so a binding that grows a §6.6.4 resolver cannot leave itself out
of the category quietly. (TypeScript's existing `resolveTolerances` is the
§2.2.2 INTEGRATION chain, a different quantity on a different chain.)

Each gate also asserts **monotonicity** against the pre-#228 rule: per field the
merged value can only come from a level the wholesale rule ignored, never from
one it consulted, so no resolved bound ever *tightens*. That is the safety
argument for changing a shipped comparison rule — an assertion can flip
fail → pass under it, but never pass → fail — and it is checked rather than
claimed.

### 5.22 Data-Source Location Resolution (normative)

esm-spec §8.2.1 fixes WHERE a `data_sources[*].source.url_template` points. All
**five** bindings are in scope and `bindings_required` is
`["julia", "typescript", "python", "rust", "go"]` — the only suite in §5 with no
optional binding, and deliberately so. Resolution decides which bytes a document
reads; a binding that resolved differently, or not at all, would make the same
checked-in document mean two different things, which is precisely the
non-portability §8.2.1 exists to remove. There is no coherent "reduced
capability" here, so a binding that does not resolve is non-conforming.

The shared fixtures and the pin live in `tests/conformance/data_source_url/`.

#### 5.22.1 What is compared

Two claims, and the second matters as much as the first.

**Resolution.** For each `data_sources` entry of `fixtures/relative_catalog.esm`
a binding loads the document and compares the delivered location against
`manifest.json`. The fixture carries one entry per row of the §8.2.1 table:
`./`-relative, bare relative, `../`-climbing, dot-segment-collapsing, absolute
path, `file://` URL, `https://` URL, a non-file scheme, substitution-led, a
relative definition carrying a `{date:…}` substitution, and a primary with two
mirrors.

**Refusal.** `fixtures/env_var_catalog.esm` and
`fixtures/env_var_mirror_catalog.esm` MUST be rejected at load with the
diagnostic `data_source_url_unresolved`, and the message MUST contain **both**
the offending document site (`data_sources.<name>.source.url_template`, or
`…mirrors[<i>]`) and the offending template text. Asserting only "it was
rejected" is insufficient: the failure this replaces was `io error at
/${MOVES_SNAPSHOTS}/…`, which named neither, and left the reader unable to tell
a mis-resolution from a missing file.

#### 5.22.2 ⛔ The pin is the resolved path, not a successful read

Expectations are `{"repo_path": …}` — a path relative to the **repository
root** — and a binding asserts `resolved == "file://" + abspath(<repo
root>/<repo_path>)`, dot segments already removed. A `{"verbatim": …}`
expectation is literal, for a definition §8.2.1 leaves unchanged.

Two properties of this suite are load-bearing:

- **The resolved path is compared, not merely the fact that a read
  succeeded.** A rule that resolves to a *different* file and reads it
  successfully is a silent-wrong-value defect, indistinguishable from correct
  behaviour by any assertion that only checks for an error. Comparing the path
  itself is the only thing that catches it.
- **No golden holds an absolute path.** A resolved location is
  machine-specific, so a committed golden would pass only on the machine that
  wrote it; repo-relative expectations are portable, which is the same property
  the rule under test is about.

Nothing in the suite exists on disk. §8.2.1 resolution is lexical (RFC 3986
§5.2.4, never `realpath`) precisely so a definition naming one file per timestep
resolves like any other, and a fixture pointing at a real file would hide a
binding that had reached for the filesystem.

#### 5.22.3 Gate

There is **no sixth producer and no per-binding adapter**. Each binding's own
suite reads `manifest.json` and asserts against it, and
`./scripts/test-conformance.sh` already runs all five suites:

| Binding | Test |
|---|---|
| Julia | `pkg/EarthSciAST.jl/test/data_source_url_conformance_test.jl` |
| TypeScript | `pkg/earthsci-ast-ts/src/data-source-urls.test.ts` |
| Python | `pkg/earthsci-ast-py/tests/test_data_source_url_conformance.py` |
| Rust | `pkg/earthsci-ast-rs/tests/data_source_url_conformance.rs` |
| Go | `pkg/earthsci-ast-go/pkg/esm/data_source_url_conformance_test.go` |

What makes that sufficient is that §8.2.1 is a **document normalization**
observable through `parse` alone. Had the rule been specified at fetch time
instead, Go and TypeScript — neither of which has ingest — could not have
conformed at all, and the cross-language claim would have been vacuous. This is
the reason the rule is specified at load time and the resolved form reaches
`emit`; Go records it in `transformingFixtures` alongside subsystem-`ref`
resolution, metaparameter folding and enum lowering, which are the same class of
designed load-time transform.

Two further fixtures enter the ordinary §2.2.1 corpus sweep, so every binding's
validator is held to the rule with no new machinery:
`tests/valid/data_source_relative_url.esm` MUST be accepted and
`tests/invalid/data_source_url_env_var.esm` MUST be rejected, by all five. The
latter is pinned `resolver_only` in `tests/invalid/expected_errors.json`: the
document is schema-valid — a `${VAR}` inside a string is legal JSON Schema — so
the rejection is the resolver's, and unlike every other `resolver_only` entry
`is_valid` is false for *all five* bindings rather than only the resolving ones.

### 5.23 Name Resolution: an Unbound Operand Is a Fault, on Every Route (normative)

A name that no declaration in the document binds is a structural error. Every
binding's validator already says so — `esm validate` and its four siblings point
at the equation and name the variable. This section is about what happens when
an evaluation route is reached anyway, and it exists because on one binding, on
one route, the answer was *a plausible number*.

**The rule.** An expression MUST NOT be evaluated against a name that is bound
in none of the resolution scopes available where it is evaluated. A binding MUST
surface that as a named fault — a raise, or a latched diagnostic drained at
every exit — and MUST NOT substitute a value for the unbound operand. In
particular a NaN sentinel is **not** sufficient. A sentinel cannot be told apart
from a NaN the model computed, and it survives only operations that propagate NaN.
§4.2 requires `min`/`max` to propagate, but a language's native function may not
(Rust's `f64::max` returns the other operand), and under such a function
`max(known, undeclaredFloor)` silently evaluates as `max(known)`. The operand
does not become NaN; it **disappears**, and every
downstream digit is finite, plausible, and computed from an expression the author
did not write. This is the same laundering §5.19.4 forbids for a causal
self-read, stated for the general case rather than for one construct.

#### 5.23.1 Every route, and one gate

A binding typically has more than one route from a document to a value: a
per-step route used while integrating, and a build-time route that materializes a
relational document's whole observed graph up front. §5.19.3b requires a
*recurrence* to evaluate identically on every such route. This section requires
the same of **name resolution**, which is the more basic obligation and the one
that was found broken twice:

1. **One gate, and every route calls it.** The check that a referenced name is
   bound MUST be a single shared implementation that each route invokes, not a
   check that happens to sit on the route someone was testing. Two copies is how
   two routes come to disagree; one copy reached by one caller is the same defect
   wearing a different shape.
2. **A route that misses the gate MUST still fail closed.** The gate is a
   build-time check over a model and is necessarily conservative — it must credit
   names a runtime channel may legitimately bind (a forcing field, a qualified
   cross-namespace reference) rather than risk rejecting a valid document. So the
   resolver itself, at the point where every scope has been tried and none
   matched, MUST fault. Without that second layer a future route reacquires the
   defect without anyone editing the gate.
3. **Cross-route agreement is the assertion.** A fixture MUST be driven on each
   route and the *same* verdict asserted, naming the same operand. "Each route
   did something" is exactly the state that persisted while the defect existed.

#### 5.23.2 Why this needs a category

The Rust binding's build pipeline evaluates a document's observed graph wholesale
through the shared expression evaluator, upstream of the compile path's
free-variable gate and on expressions the compile path never sees again — each
observed leaves the pipeline as a materialized field. An undeclared operand
therefore fell through the resolver's final arm to an unbound-name NaN, and a
`max(...)` body dropped it.

That route is not an edge case. It is taken by **any** document that ingests so
much as one column the equation never reads, and by **every** document under
`esm simulate` whose static branch rebuilds with the pipeline on in order to
materialize an array observed at all. Measured on one document, one operand and
one assertion: with the `data_sources` block removed, a named error; with one
unrelated column ingested, a clean run and an answer.

Downstream this presented as a fixture reporting 120 of 120 assertions passing —
twelve end-to-end emission rows agreeing with a reference snapshot to 4e-06 — on
bytes `esm validate` rejected. The lost operand was a population floor that could
not bind on that data, so no digit moved; on a state with almost no equipment it
would have. Agreeing by accident on the data in front of you is the failure this
repository exists to refuse, and only running `validate` *before* `test` caught
it.

The two findings behind this section share one root cause and it is worth naming
precisely, because the first fix did not generalize. In both, a name resolved
through the same final arm of the same resolver and got the same NaN sentinel,
and in both a `max` in the body laundered it. They differ only in *why* the name
was unbound: once because the array being swept was not yet in the map
(§5.19.4), once because it was declared nowhere at all. The first was fixed by
giving that one construct a fail-closed path. The general arm two lines below it
still returned NaN.

#### 5.23.3 Gate

`tests/fixtures/undeclared_operand/undeclared_operand_in_max.esm` — one array
observed defined as `max(known, undeclaredFloor)` with `known = 2.0` and
`undeclaredFloor` declared nowhere. Its inline assertion deliberately expects
`10.0`, the answer a floor of 10 would give, and **not** `2.0`: pinning the
laundered answer would have gone green on the defect.

Rust drives it on both routes in
`pkg/earthsci-ast-rs/tests/undeclared_operand_gate.rs` — the per-step route
(`run_inline_tests`), the build pipeline (`build_pipeline: true`, which needs no
data reader linked and reaches the identical code an ingest reaches), a
cross-route assertion that both name the same operand in the same words, and the
resolver-level backstop with its non-vacuity twin.

**Binding status (2026-09-04), surveyed rather than assumed:**

| Binding | Unbound name at evaluation | Where |
|---|---|---|
| Julia | `E_TREEWALK_UNBOUND_VARIABLE` / `UnboundVariableError`, raised at tree-walk compile | `src/tree_walk/build.jl` |
| Python | `NumpyInterpreterError: Unresolved symbol: '…'`; the loader additionally rejects the document structurally | `numpy_interpreter.py` `_resolve_symbol`, `parse.py` `_validate_structural` |
| TypeScript | `EvaluatorError('unbound_variable', …)` | `src/codegen.ts` |
| Go | No runner by design (parse + validate only); the validator reports `Unknown variable '…'` | `pkg/esm/validate.go` |
| Rust | `E_TREEWALK_UNBOUND_NAME`, fail-closed — **this section's fix** | `src/simulate_array/eval.rs` `lookup_variable`, gate shared with `src/prepare.rs` |

Rust was the only binding that resolved an unbound name to a NaN sentinel. No
binding is left non-conforming by this section, so there is nothing here to
record as deferred.

### 5.24 Conjunctive, Selectivity-Ordered Join Gating (normative)

> Supersedes §5.5.8's "only ONE need DRIVE … the reference drives the first in
> document order". Reference implementation: Rust
> `earthsci-ast-rs/src/simulate_array/eval.rs` (`resolve_join_gates`,
> `reduce_contraction_gated`). Gates:
> `earthsci-ast-rs/tests/join_on_conjunctive_gate.rs`.

A `faq` may carry several gates — several `join` clauses, or several key
pairs over different symbol pairs within one clause (§5.5.8), or an `overlap`
clause alongside an `on` one (§5.5.6). Their **semantics** were never in
question: the gates compose by **conjunction**, and a combination is admitted
iff every one of them admits it. What was left to the binding was which of them
gets to DRIVE the enumeration, and the answer — "the first one in the file" —
made the document's TEXT ORDER decide the node's cost.

Two things follow, and they are separable. A binding SHOULD do both; a binding
that does only the second gets nearly all of the benefit.

#### 5.24.1 Selectivity, not position (SHOULD)

When several gates could drive, a binding SHOULD pick by an estimate of how much
each one restricts, not by position.

**The estimate (RECOMMENDED).** A gate's **admitted fraction**

```
selectivity(g)  =  |matches(g)|  /  (|L(g)| · |R(g)|)
```

— the share of the two gated axes' cross product that survives it. `|matches|`
is the pair set the gate has already built (§5.5.8's match set for an `on`
gate; the broad-phase candidate set for an `overlap` one), and `|L|`, `|R|` are
the number of positions on each side, which the same pass produces. So the
estimate costs one division's worth of arithmetic on numbers already in hand.
**Lower is better.**

**A binding that uses this estimate MUST compare it exactly.** Compare two
gates as a rational — `a₁ · s₂` against `a₂ · s₁` in integer arithmetic — never
by evaluating the division in floating point, so that two bindings using it
choose the same driver: two distinct fractions can round to the same binary64
value, and a float comparison then cannot order them.

**A binding that uses it MUST also break ties on document position.** Gates
estimating equally selective — including the degenerate case where a side is empty, so both products are zero —
are ordered by the gate's index in the node's resolved `join` list, ascending.
That index is a property of the FILE. The resulting order is therefore a pure
function of the document and the data, and two bindings that agree on the match
sets agree on the order.

**Nothing about the RESULT may depend on this.** The estimate is an
optimisation and is explicitly NOT normative: a binding MAY use a different one,
or none. What IS normative is that the emitted values are the same either way,
which holds because (a) every clause is also lowered into the node's `filter`
(§5.5.8), so a gate that does not drive is still applied per leaf, and (b) a
driven walk is an order-preserving SUBSEQUENCE of the filtered full product, so
even a non-associative floating `⊕` folds the identical term sequence. A binding
whose driver choice changes an answer has a defect in (a) or (b) — see §5.5.8's
"The lowered key comparison is EXACT" for the one the reference had.

**Ground truth for an estimator.** The six-clause `emissionrate` lookup in
moves.esm's onroad fixture (a 164-row cohort grid meeting 69,200 rate rows,
9,840 output cells) admits, by single driving clause:

| driving clause | leaves |
|---|---:|
| `shortModYrGroupID` | 8,511,600 |
| `opModeID` | 11,348,800 |
| `regClassID` | 91,315,200 |
| `fuelTypeID` (the order the document was written in) | 158,030,400 |
| `engTechID` | 379,430,400 |
| `polProcessID` | 561,273,600 |

A 66× spread, with document order landing 18.6× worse than the best choice. The
estimate above reproduces this ladder in full, including the delicate first
inversion (the top two are 1.33× apart, which is where a cheap estimate is most
likely to get it backwards) and the relative magnitudes of the middle three
(estimated 1 : 1.73 : 4.16 against measured 1 : 1.73 : 4.15).

#### 5.24.2 Drive the CONJUNCTION (SHOULD)

Selecting better still leaves the node's cost at what ONE clause admits. A
binding SHOULD instead **intersect**: for each contracted axis, enumerate only
the values admitted by **every** gate that binds that axis against an
already-bound output index, rather than by one of them.

Concretely, extending §5.5.8's second binding case ("one gated symbol already
bound ⇒ the contracted one enumerates that bound position's partners"): when
several gates put the same contracted axis opposite a bound output index, that
axis enumerates the **intersection** of their partner lists.

* Each partner list is **ascending and duplicate-free** — §5.5.8 already
  requires the match set to be canonically ordered, and a position pair occurs
  at most once — so the intersection is a linear merge and is itself ascending
  and duplicate-free. It is therefore an order-preserving subsequence of the
  axis's own ascending range, which is what keeps the result **bit-identical**
  (§5.7 rule 5).
* An **empty** intersection admits no leaf, and the output position takes the
  semiring identity `0̄` — §5.5.6's identity fill, unchanged. Not a hole, not
  `NaN`.
* **Many-to-many is unaffected** (§5.3). The intersection is over POSITIONS on
  the contracted axis, not over key values: a key occurring `m` times on the
  bound side is `m` distinct output cells, and `n` times on the contracted side
  is `n` surviving positions in every list that admits them. All `m·n` terms are
  still emitted. A binding MUST test this explicitly; it is the easiest thing to
  break here, and it breaks quietly.
* Gates whose two symbols are **both contracted** (§5.5.8's fourth shape) cannot
  be intersected against a bound index, because neither side is bound. A
  binding SHOULD still let EVERY such gate restrict the walk, in two ways:
  1. **Semi-join propagation, before the walk.** For a both-contracted gate
     between axes `p` and `q`, when the gates above already restricted `p`,
     restrict `q` to the union of the partners of every admitted `p` position
     (intersected with whatever `q` already admitted), and likewise from `q` to
     `p`; repeat until nothing narrows. This is a fixpoint over the gate GRAPH,
     which may be cyclic (three axes joined pairwise is a cycle): a binding
     SHOULD iterate to the true fixpoint, not stop after a fixed number of
     passes, since on a cycle each pass can remove as little as one position.
     It terminates because an axis's admitted set only ever shrinks. Stopping
     earlier is still correct, since every step only drops tuples some gate
     rejects; it costs leaves, never values. A worklist that re-reads a gate
     only from an axis that changed since it was last read reaches the same
     fixpoint, because the fixpoint (every admitted position on each axis has a
     partner among the admitted positions of every axis it is linked to) does
     not depend on the order the gates are read in. The union of ascending
     partner lists, merged and deduplicated, is ascending, so each axis still
     enumerates an order-preserving subsequence of its range. An axis left with nothing admits no leaf: the
     output position takes `0̄`. This is what carries a pin on one contracted
     axis — from a gate to a bound output index — across a chain of
     both-contracted gates to the axes beyond it.
  2. **Every gate restricts during the walk.** When the walk reaches axis `d`,
     `d` enumerates the INTERSECTION of the partner lists of every
     both-contracted gate linking `d` to an axis bound earlier in the
     odometer, each taken at that axis's current position — not one driving
     gate's list with the rest tested per leaf. This is what closes a STAR
     join (several axes each joined to one contracted hub).

  Both only drop tuples some gate rejects, keep the odometer order (first axis
  outermost, last fastest), and leave every axis an ascending, duplicate-free
  subsequence of its range, so (a) and (b) of §5.24.1 still make the result
  bit-identical; many-to-many partners all survive the union and the
  intersection, by the argument of the previous bullet. A binding that does
  neither MAY instead let one of these gates drive the partner-restricted walk
  — the most selective, per §5.24.1 — and it SHOULD then intersect that gate's
  partner list with whatever the bound gates already admitted for that axis;
  the rest remain per-leaf `filter` tests. That is correct, and on the joins
  measured below it is the difference between seconds and hours.
* Gates with **both** symbols already bound reduce to a membership test; if any
  of them rejects, the output position takes `0̄` and no leaf is enumerated.

**What it is worth.** Two independent MOVES/NONROAD joins, each measured as
leaves actually enumerated over a whole-document `simulate`:

| join | conjunction | best single clause | first-clause-wins |
|---|---:|---:|---:|
| NONROAD `tech_fraction`, 4 clauses | **4,455** | 2,320,704 | 272,523,600 (worst order) |
| onroad `emissionrate`, 6 clauses | **3,772** | 8,511,600 | 158,030,400 (as written) |

521× and 2,256× against the best single clause; the conjunction is what closes
the gap, and §5.24.1 alone captures under 5% of it on the second join. Whole
document, release build: 515.88 s → 11.42 s → 3.71 s for the first, and
298 s → 24.82 s → 4.85 s for the second, byte-identical output throughout.

**What the both-contracted bullet is worth.** Measured on moves.esm's
`rates-venting` RunSpec (Rust, release build), where a single driving
both-contracted gate left three joins close to the full product:

| join | shape | one gate drives, rest per leaf | every gate restricts |
|---|---|---:|---:|
| `run_startModeAgeVariation` | star: `k`, `m`, `s`, `a` each joined to contracted hub `x` | 235,782,144 leaves, 277 s | 755,712 leaves, about 1 s |
| `tvh_soakTies` | chain: `w~v` pins `v`, then `i~v` (both contracted) | over 50 min in the tape builder, killed unfinished | about 20 s |
| `rpd_ratePerDistance` | `x~o` pins `o`, then `o~b`, `o~k`, `o~g`, `o~m` | 133 s in the tape builder | 2 s |

The whole document went from not finishing to 6 min 29 s, and a hand-tuned
variant of it, with authoring workarounds for the chain, from 7 min 54 s to
6 min 23 s (440 s to 345 s of CPU); the two now write byte-identical output.

**This is a SHOULD and not a MUST** for the same reason §5.5.8's fourth shape
is: a binding that declines is slower and not wrong, because the lowered
`filter` still decides every leaf. But a binding that declines cannot host a
relational port at scale, and the authoring workaround it forces on documents —
hand-ordering clauses by selectivity, or hand-fusing several pairs into one
composite key to buy back the intersection — is a cost paid in every downstream
file, invisibly, and silently lost the next time someone reorders a clause list
for legibility.

#### 5.24.3 What every binding must be able to do

Nothing in §5.24 needs anything a binding does not already have for §5.5.8:

| ingredient | where it already comes from |
|---|---|
| `\|matches\|` | the match set §5.5.8 requires be built once per node |
| `\|L\|`, `\|R\|` | the two key columns' lengths, read in the same pass |
| exact rational comparison | integer multiply-and-compare; no float, no library |
| the tie-break | the clause's index in the node's `join` list |
| ascending partner lists | §5.5.8's canonical match-set order |
| the intersection | a linear merge of two sorted integer lists |

There is no dependence on a hash implementation, an iteration order, an
allocator, or a language's numeric tower. A binding that implements §5.5.8 can
implement §5.24.
### 5.25 Inline-Test Build Reuse and Test Selection (normative)

esm-spec §6.6 makes an inline test "exercise one model in isolation": the test
declares the run configuration — `operator_imports` (§9.7.10 form C),
`time_span`, `parameter_overrides`, `initial_conditions` — and the assertions
judged against that run. Nothing in the spec requires a binding to CONSTRUCT the
model once per test, and constructing it once per test is the entire cost of an
inline-test suite. On the MOVES port (moves.esm `docs/findings/README.md` F31)
200 tests across 29 documents declare only 47 distinct run configurations, and
the dominant document — `fixtures/nr-logging-county.esm`, 29 tests, 343
assertions — declares exactly ONE. Its `esm test` took 533 s where a single
evaluation of the same document took 16.5 s.

This section governs a binding that REUSES a build across tests, and the runner
flag that selects which tests to run. Both are optional: a binding that builds
per test and filters after evaluation is conforming, only slow. What is
normative is what neither may change.

#### 5.25.1 The reuse key (normative)

A binding MAY reuse a previously constructed problem for a later test **of the
same component of the same document**, and MUST NOT reuse it unless every input
that binding's own build reads is unchanged. The key MUST be compared exactly
(no tolerance, no canonicalization that could merge two values the build would
treat differently), and the reused artifact MUST be a pure function of it.

For the construction contract this specification already pins, those inputs are
exactly four:

1. **`operator_imports`** — decides WHICH document is built (§9.7.10
   form C builds an ephemeral injected copy);
2. **`time_span`** — the construction interval, and with it the time at which
   build-time constants and CONST providers are sampled (§2.5.2);
3. **`parameter_overrides`** — the build-time parameter scope (§5.14);
4. **`initial_conditions`** — the initial state the build folds (§5.16, §11.4.1).

A test's `id`, `description` and `tolerance` reach no build. A test's
`assertions` reach the RUN — the sampled times, and the observeds a pointwise
assertion needs named on the output request — and not the build; a binding that
reuses a build MUST therefore still perform the run per test, or else carry the
assertion list in the key too. A binding whose build reads anything further MUST
extend the key by that much; the enumeration above is a floor, not a ceiling.

The failure mode this rule exists for is silent. A key missing a field does not
error: the second test is answered with the FIRST test's model, which is a
plausible number computed from a configuration the author did not write — the
same class as §5.14, §5.19.4 and §5.23, and the reason the enumeration is stated
rather than left to a comment.

#### 5.25.2 Reuse must not carry state (normative)

Construction produces artifacts a run MUTATES: the build-observability record
(§2.5.2's `inspect` seam) is filled by a run and DRAINED by the reader, a
refreshable forcing channel is written by a discrete-cadence refresh, and a
provider executor advances. A binding that reuses a build MUST restore every
such artifact to its post-construction state before each reuse, so that the
n-th test of a shared build observes exactly what a freshly built problem would.
A binding that cannot restore one MUST NOT reuse a build that carries it.

#### 5.25.3 Order independence (normative)

§5.5 rule 5 and §5.7 rule 5 make a result independent of the order in which work
was enumerated. Reuse is subject to that rule: permuting a component's `tests`
array MUST NOT change any assertion's actual, and MUST NOT change which
assertions are reported. A single-slot ("reuse only across CONSECUTIVE
same-key tests") cache is permitted — the number of BUILDS is then
order-dependent, which is a cost and not a result — but a cache whose ANSWERS
depend on order is non-conforming.

#### 5.25.4 Test selection selects work, not rows (normative)

A runner that offers a test filter (the Rust CLI's `esm test --filter`) MUST
report exactly the rows it would report by applying the same predicate to the
unfiltered result set: same rows, same order, same fields, including the
whole-test ERROR rows a test that could not be built contributes. Subject to
that, the filter SHOULD be applied BEFORE anything is built or run, so that
narrowing to one test costs one test. Applying it to an already-computed result
vector is conforming and useless: measured on the pre-fix Rust CLI,
`esm test fixtures/nr-logging-county.esm --filter <one test>` took 309.3 s and
326.2 s against 301.9 s and 306.6 s for the same document unfiltered — filtering
28 of 29 tests away made it *slower*, within the spread, because all 29 builds
had already run. Selecting first, `esm test ./runs --filter <one of fifteen>`
went from 153.2 s / 156.9 s to 0.98 s / 0.97 s for the same rows.

#### 5.25.5 Gate

**Rust** — `pkg/earthsci-ast-rs/tests/inline_test_build_memo.rs`. The runner's
provider factory is called exactly once per build, so a counting
factory reports the build count directly: the suite pins one build for three
same-key tests, two for each keyed field varied in turn (a fifth case varies the
imports and reads two different lowered right-hand sides), equal answers under a
permuted test list, and one build when `--filter` selects one of three
distinct-key tests. Each case is additionally built so that a missing key field
produces a WRONG NUMBER and not merely a fast one, so dropping any field from
`BuildKey::of` turns the suite red on both the count and the value.

**Julia**, **Python** — build per test; §5.25.1–§5.25.3 impose nothing on them
until they memoise. Neither exposes a test filter, so §5.25.4 is Rust-only
today. **TypeScript**, **Go** — no inline-test runner; no rows apply.

### 5.26 An `enums` Member Is a Code, Not a Position: the Whole Integer Range (normative)

`esm-schema.json` typed an `enums` member as `{"type": "integer", "minimum": 1}`,
so a symbolic name whose value is `0` could not be declared in any binding — the
document did not load at all, with `/enums/<name>/<sym>: 0 is less than the
minimum of 1`. Python and Julia mirrored the bound with their own runtime
rejections ("value must be a positive integer"). The bound is removed.

**The rule.** An `enums` member's value is ANY integer — negative, zero or
positive. A binding MUST accept a zero-valued and a negative-valued member, MUST
resolve it to exactly its declared integer, and MUST NOT clamp it, treat it as
absent, or take it for a default. Uniqueness is unchanged: within one enum,
values MUST be unique, and `0` is a value like any other, so two symbols MUST NOT
both map to `0`. A binding MUST reject a duplicate at load time with diagnostic
`enum_duplicate_value` (esm-spec §9.3, §5.26.5). Across enums, values MAY still
collide.

#### 5.26.1 Why the bound looked right and was not

`minimum: 1` reads like a guard against confusing a declared member with an
absent one, which is a real hazard for a **1-based index set**. An `enums` member
is not an index. It lowers, at load, to a `{"op": "const", "value": <integer>}`
node (§9.3), and from that point nothing in any binding can tell it from a
literal the author typed: it is a NUMBER, used in arithmetic and in `join.on` key
comparisons, where `0` and `-1` are ordinary values. The two genuinely 1-based
constructs — `index`-op / index-set coordinates and `makearray` regions — are
separate constructs with their own bounds validation.

The one place the two meet is the canonical §4.5 example, which indexes a `const`
table with an `enum` member. That is an authoring choice, and the `index` op
bounds-checks its operand like any other (`E_TREEWALK_CONSTARRAY_OOB`, §5.5.5).
An author who wants a member to double as a 1-based row number numbers it from 1;
that is a property of their table, not of the `enums` block. Surveyed across the
five bindings, the only consumers of the block are the lowering pass and
serialization — no code path reads a member as a position.

#### 5.26.2 Why it matters: zero and −1 are real categories

The identifiers a model has to name are given by the source data, not chosen. In
EPA's MOVES tables, `operatingmode.opModeID = 0` is **Braking** — a mode a
decelerating second is classified into, carrying its own emission rate, and 2.0%
of a weekend and 5.6% of a weekday operating-mode distribution in a real
inventory. It is not a sentinel, not a default and not an absence.
`regulatoryclass.regClassID = 0`, `modelyeargroup.modelYearGroupID = 0` and
`fuelusagefraction.modelYearGroupID = 0` are three more, in three other tables;
`opmodepolprocassoc.polProcessID = -1` marks the drive-cycle modes associated
with no pollutant/process, and is 24 of the 27 rows of one snapshot of that
table. Under the old bound each of these had to be written as a bare numeric
literal with a comment, which is exactly the un-named magic number the `enums`
block exists to abolish.

#### 5.26.3 What a binding must prove

Schema acceptance is not the assertion; a document that loads but resolves the
member to something else is still non-conforming. A binding MUST show, on
`tests/valid/enums_zero_and_negative.esm`:

1. the document loads and validates;
2. the zero member lowers to `const 0` and the negative member to `const -1`,
   with the declared integers surviving into the parsed `enums` map; and
3. both evaluate through **arithmetic** — the fixture's third row is
   `Braking + 10*Idling + Unassociated = 0 + 10 - 1 = 9`, which a binding that
   clamped `0` to `1` or dropped a sign cannot produce.

**Binding status (2026-09-05), measured rather than assumed:**

| Binding | Loads | Resolves to | Evidence |
|---|---|---|---|
| Rust | yes | `0`, `-1`, arithmetic `9` | `tests/lower_enums_integration.rs`; `esm test` on the fixture, 3/3 assertions |
| Python | yes | `0`, `-1`, arithmetic `9` | `tests/test_enums.py::test_zero_and_negative_enum_members_load_and_resolve_to_themselves` |
| Julia | yes | `0`, `-1`, arithmetic `9` | `test/enum_lowering_test.jl`, testset "zero and negative enum members (esm-spec §9.3)" |
| TypeScript | yes | `0`, `-1`, arithmetic `9` | `src/enums-zero-negative.test.ts` |
| Go | yes | `0`, `-1`, arithmetic `9` | `pkg/esm/lower_enums_test.go::TestZeroAndNegativeEnumMembers` |

#### 5.26.4 A member is exact at load; whether a COMPARISON of it is exact is §5.24's business

This section fixes the member's VALUE. It does not, and cannot, promise that a
comparison of that value is exact, and the distinction is worth stating because
the two look identical in a document.

A lowered member is a NUMERIC LITERAL, and by the precision rules a literal has
no precision of its own — it adopts its context (`precision_infer.rs`). So in a
document declaring `domain.element_type: "Float32"`, two members far apart in
value can compare EQUAL. Measured, on the SCC pair §5.24 already names:

| Document | Comparison | Result |
|---|---|---|
| `Float32` | `enum("scc","LoggingTractor") == enum("scc","Chipper")` — 2265007010 vs 2265007015 | **1** (equal), a false match |
| `Float32`, key parameter at the document default | `key == enum(...)`, key holding 2265007015 | **1**, a false match |
| `Float32`, key parameter declaring `element_type: "Float64"` | the same comparison | 0, correct |

That is §5.24's rule doing its job in the third row and having nothing to attach
to in the first two: it makes a comparison exact by way of a stored key's
declared binary64 `element_type`, and two literals — or a key left at a binary32
document default — give it nothing to key on. It is NOT introduced by the
widened value domain: every value in the table above is positive, so a document
written under the old `minimum: 1` reproduces it unchanged. It is recorded here
because an enum member is precisely an identifier compared for equality, which
is the shape §5.24 exists for, and a reader who has just been told "the member
is exactly its declared integer" would otherwise reasonably assume the
comparison is too.

#### 5.26.5 Uniqueness, which the schema cannot state

"Values MUST be unique within an enum" is not expressible in JSON Schema, so it
lives in each binding's loader, and every binding MUST raise it as
`enum_duplicate_value`. The check is on the `enums` block itself: a duplicate is
rejected whether or not any `enum` op names either symbol, a duplicate `0` exactly
like a duplicate positive (no binding may use `0` as its own sentinel), and only
within one enum — two enums MAY share a value.

Until 2026-10-26 Rust, TypeScript and Go accepted a duplicate value silently, and
Python and Julia rejected one under a generic loader error with no code: "MAY
NOT" in this section and in esm-spec §9.3 was not a requirement, and no code was
named. All five now reject it with `enum_duplicate_value`, pinned by two
`resolver_only` fixtures: `tests/invalid/enum_duplicate_value.esm` (a duplicate
positive value in an enum whose `enum` op names a third, unduplicated symbol) and
`tests/invalid/enum_duplicate_zero_value.esm` (two symbols mapping to `0`, named by
no `enum` op). This is BEHAV-13-005 in `ESM_COMPLIANCE_VALIDATION_MATRIX.md`.

### 5.27 Inline-Test Assertions on an ARRAY OBSERVED (normative)

esm-spec §6.6.5 admits **any shaped variable** in a `coords` / `reduce`
assertion. Nothing in it restricts the target to a STATE, and nothing restricts
it to a state-free one — §5.23's "a reference denotes its expansion" is what
makes an observed assertable at all, and it does not stop at rank 0. Yet all
three executing bindings answered a `coords`/`reduce` assertion on a
state-dependent array observed with

```
array state 'g' has no cells in var_map
```

because each looked in exactly two places: the ODE state rows, and the
build-time products. A state-dependent array observed is in neither **by
construction** — only STATE-FREE observeds hoist into a build inspection's setup
arrays (their value is constant along the trajectory; a state-dependent one's is
not), and the output-node observed reconstruction exposes only SCALAR observeds
as trajectory rows. This section closes that.

**The rule.** For a `coords` / `reduce` assertion whose target has no ODE cells,
a binding MUST answer from the observed's own definition evaluated **at the
sampled state** — the same value the right-hand side saw at that time — and MUST
NOT substitute a build-time snapshot for a state-dependent one. A state-FREE
array observed keeps its existing answer (the build-materialized field): the two
agree by construction, since a state-free body is constant along the trajectory.
A name that resolves to no observed at all stays an ERROR naming it (§5.23).

Each binding reaches it through its own official pathway, and no binding grew a
shadow evaluator for it:

| Binding | How |
|---|---|
| Julia | `_state_scope` re-assembles the solved state (and `t`) from the flat state vector and puts it into the two `evaluate_cellwise` scopes the observed's resolved expression already resolves against; without it the same expression raised `E_TREEWALK_UNBOUND_VARIABLE: <Model>.u` |
| Python | `observed_at_state` seeds an `EvalContext` with the build's once-materialized state-free products and replays `_materialize_observeds` over the dependency-ordered time-varying observeds at that `(t, y)` — the same driver the per-step RHS uses |
| Rust | the runner REQUESTS the asserted array observed (`SolveOptions::output_observed`), which the array runtime already knew how to emit as one row per cell; the assertion then reads ordinary cell rows |

**The trajectory sample is a SCOPE, not a mode switch.** A binding that reaches
the answer by adding the sample to an existing evaluation scope MUST NOT make
the state-free path conditional on that scope being empty (a performance rule:
the values are the same either way). The assertion path
seeds the scope unconditionally (with `t` if nothing else), so such a condition
never holds there, and what it disables is the build's own optimisation for the
state-FREE target — the MPAS `div_flux` case, whose producers are then
re-executed once per output cell of the consumer instead of materialized once
each. For example, Julia's `_materialized_obs_scope` takes the scope it evaluates
against from its caller: the build path passes the const arrays, the assertion
path passes those plus the sample, and a state-dependent target's producers
materialize at that sample exactly as a state-free one's do at build.

#### 5.27.1 The companion rule: a field belongs to ONE component

An array field read for an assertion is the ASSERTED component's. Element names
are model-qualified by flattening (`M2.w[1]`), and a coupled document routinely
reuses one bare array name across sibling components, so resolution is two-pass:
exact `model.variable` / exact-bare stem matches first, and the bare-SUFFIX match
only when no exact stem exists (a bare-keyed single-model build). This is the
array analog of the pointwise `scalar_slot` rule, and Julia and Rust already had
it; **Python's `state_cells` was a single pass that UNIONED both**, so a document
with four components each declaring `w[x]` produced four cells at index `[1]`: a
`coords` sample silently read whichever component sorted first, a `reduce`
collapsed over all four at once, and a per-cell `reference` indexed past the end
of the field. The failure is silent and plausible, which is why it is stated
here rather than left to each binding's judgement.

The rule binds the OBSERVED field sources just as it binds the state rows, and
there the resolution is by name rather than by stem: both of them (the build
inspection's setup arrays and the trajectory replay above) fall back to a unique
`.<name>` suffix match over the FLATTENED build, which spans every sibling
component. So a binding MUST first require that the asserted component itself
declares the name as an observed of its own — Rust's `observed_field` checks
`model.variables` plus `Classification::is_observed`, or the coupled system's
observeds under the component's own name (a `couple` `replacement` defines an
unknown its component leaves open), Julia's `_observed_field`
checks `observed_unknowns(model)`, and Python's assertion path now gates both of
its sources the same way. Without that gate a model asserting a name it does not
declare reads whichever sibling happens to declare it: a document where only
`M1` defines `g` answered an `M2` assertion on `g` with M1's field. A name the
asserted component does not declare is the ERROR of §5.27's rule, never a
sibling's number.

#### 5.27.2 Gate

`tests/conformance/pde_inline_observed_state_dependent/` holds the shared
fixture and the Julia-minted goldens. The fixture's `g = 2*u + rate` is
state-dependent; the same document's `rate` is state-free and is asserted
alongside, so a binding that "fixed" the category by routing everything through
the new path still has to keep the build-materialized path right. The
right-hand side is a per-cell CONSTANT, so `u(t) = i² + i·t` is integrated
exactly by every pinned solver family and the goldens are integrator-independent
to machine precision — a divergence in this category is a semantics divergence,
never an integrator one. A second fixture asserts array observeds that a `couple`
`replacement` defines, one state-dependent and one state-free.

Per-binding runners drive it and gate every assertion against BOTH the golden
actual and the fixture's own declared `expected`: **Julia** —
`pkg/EarthSciAST.jl/test/conformance_inline_golden_test.jl`;
**Python** —
`pkg/earthsci-ast-py/tests/test_pde_inline_observed_state_dependent_conformance.py`;
**Rust** — `pkg/earthsci-ast-rs/tests/pde_inline_observed_state_dependent_conformance.rs`.
`bindings_required` is `["julia", "python", "rust"]`; Go and TypeScript are
rewrite-only ports with no simulator and no inline-test runner, and are
`scope_excluded` in the manifest.

**Why the fixture's `g` is a LIVE node.** It drives a second state rather than
standing alone, and that is not cosmetic: the Julia build drops a DEAD observed
— one no live equation consumes — from `BuildInspection.observed_exprs`
entirely, so Julia could not answer an assertion on it whether or not it is
state-dependent, while Rust (which REQUESTS the observed from the runtime) and
Python (which evaluates the whole ordered graph on demand) both can. Keeping `g`
live is what let this category require all three bindings; the deadness
divergence is §5.27.3's subject.

#### 5.27.3 A DEAD observed is still an observed (normative)

An assertion MUST be answerable on an array OBSERVED that **no live equation
consumes**. An inline test's natural target is a quantity computed FOR the test
— a tendency, a flux, a diagnostic — which by construction nothing else reads.
esm-spec §6.6.5 admits any shaped variable and §5.23 makes a reference denote
its expansion; neither is conditioned on the dynamics reading it. A binding that
answers only what the dynamics consume forces an author to wire a diagnostic
into the model — CHANGING the model — to make a test runnable.

The trap is not in the assertion path but in what reaches it. A build is
entitled to drop what nothing needs: Julia's elementwise array-observed fold
inlines such an observed into its readers and drops its equation, and a dead one
has no readers to be inlined into, so it was dropped outright and reached
neither `BuildInspection.observed_exprs` nor `observed_defs` — every assertion
on it failed with `array state '<name>' has no cells in var_map`. So the rule is
about SOURCES: an observed's field MUST be readable however the build chose to
treat it, which for Julia's `_observed_field` is three sources in order —

1. the **published body** (`observed_exprs` / `observed_defs`);
2. the **materialized buffer**, for an observed whose build-once body (a
   document-literal `const` array, a setup geometry buffer) the build folded
   into the const-array registry and published no body for;
3. the component's **own defining equation**, lowered to the same per-cell form
   through the same shape-promotion lift the build itself uses (so §4.3.4 name
   alignment holds: a `[x]`-shaped operand in an `[x,y]` result replicates along
   `y` rather than being gathered positionally) and evaluated in the same scope.

Producers a fallback body names resolve from the published graph, or recursively
from their own defining equations, one level of deadness down. The recursion
guard MUST be the dependency CHAIN, not the set of everything visited: two
siblings reading the same dead observed are a DIAMOND, not a cycle, and each
must resolve it.

Two things this does NOT change. A published body still WINS — an observed the
build publishes is read from the build, never re-derived. And a name the
asserted component does not declare as an observed of its own is still the ERROR
of §5.27.1, never a sibling's number.

One diagnostic DOES change, deliberately. A declared observed whose defining
equation cannot be evaluated at assertion time (it names a variable the document
never declares, a provider array not yet fetched) now REACHES the evaluator and
reports `E_TREEWALK_UNBOUND_VARIABLE: <name>` where it previously reported
`array state '<v>' has no cells in var_map`. Both are an ERROR verdict, never a
plausible number; the new message names the unresolved operand instead of
describing a state lookup that was never the point.

**Gate.** `tests/conformance/pde_inline_dead_observed/` holds the shared fixture
and the Julia-minted golden. The fixture's `diag = 2*base` is dead, and
`chain = diag + base` is dead AND reads a dead observed, so the recursive
resolution is pinned and not just the one-level case. Its only state is
integrated with a zero right-hand side, so the trajectory is constant and the
goldens are integrator-independent: a divergence here is a semantics divergence,
never an integrator one.

Per-binding runners drive it and gate every assertion against BOTH the golden
actual and the fixture's own declared `expected`: **Julia** —
`pkg/EarthSciAST.jl/test/conformance_pde_inline_dead_observed_test.jl`;
**Python** — `pkg/earthsci-ast-py/tests/test_pde_inline_dead_observed_conformance.py`;
**Rust** — `pkg/earthsci-ast-rs/tests/pde_inline_dead_observed_conformance.rs`.
`bindings_required` is `["julia", "python", "rust"]`; Go and TypeScript are
rewrite-only ports with no simulator and no inline-test runner, and are
`scope_excluded` in the manifest. Rust and Python were already conforming — Rust
requests the observed from the runtime, Python evaluates the ordered observed
graph on demand — so the category also pins that neither regresses into
consuming-equation-gated answers.

### 5.28 Inline Array Data for a Shaped Variable (normative)

§5.14 governs which parameter VALUES the build-time scope sees when a run is an
inline test, and §5.27 governs which variables an assertion may READ out of it.
This section governs the value going IN, and specifically its **shape**.
esm-spec §6.6.2 ("Shaped values") and §6.3 make a shaped variable's `default`,
and a test's `parameter_overrides` / `initial_conditions` entry for one, either
a **number** or a **row-major nested JSON array** matching the declared `shape`
after metaparameter folding; esm-spec §11.4 additionally admits a **state-free
array observed** as an `ic` right-hand side, which is the same §6.6.5 build-time
evaluator reached from one more position. The three simulation bindings —
**Julia, Python, Rust** — must agree on the resulting assertion actuals. The
shared **offline** fixtures live in
`tests/conformance/pde_inline_array_overrides/`.

This is a **capability** gate rather than a quiet-wrong-answer one, and it
closes a documented workaround. Before it, all three value positions were
`number`-only in `esm-schema.json` and a `const`-gather `ic` RHS was rejected at
build, so a §6.6 inline test could not supply a SHAPED input at all. The only
escape was a test-injected rewrite-rule library (§9.7.10) whose rules lower a
rewrite-target op to an inline `const` column — one GENERATED `.esm` per test.
That is what a column-physics component replaying a Fortran kernel dump had to
do for every regime, because its inputs ARE columns (θ, q_v, u, v, p, dz, K
profiles) and the instantaneous-derivative test shape (observed tendencies
asserted at `time: 0`) needs them on one shared model.

#### 5.28.1 What is compared

Each in-scope binding runs the fixtures' inline tests through its official
inline-PDE-test runner (`run_inline_tests`) with the pinned integrator and compares
every assertion's ACTUAL against the Julia-minted golden, keyed by
`(test_id, assertion_idx)` — each fixture's tests differ *only* in their inline
array data, so the pair is the identity.

| Band | rtol | atol |
|------|------|------|
| Assertion actual (vs golden) | 1e-9 | 1e-11 |

#### 5.28.2 Non-vacuity

Non-vacuity is structural rather than incidental, in three independent ways.
The `declared_defaults` / `rank2_declared_default` half of each fixture reads the
array-valued **defaults** and the override half **replaces** them, so a binding
that dropped array data entirely fails the first half instead of passing both on
zeros. Every fixture re-asserts a state seeded by a `const` gather the overrides
do not touch (`ic(w) ~ gathered`), so an override that leaked into the
build-time array scope fails rather than silently agreeing. And the rank-2
fixture's axes have **different extents** (`lev=2`, `col=3`) with pairwise-
distinct element values, every cell asserted.

#### 5.28.3 Row-major nesting

Axis 1 of `shape` is the OUTER JSON array, so `data[i][j]` is the element at
`(i, j)`. This is the ONE place the bindings could silently disagree while every
value still "looked right": their flat state vectors are laid out differently
(Python enumerates array cells row-major, Julia and Rust column-major), so a
binding that flattened the authored array against its own state order rather
than by multi-index would agree at rank 1 and on every square-diagonal cell.
Hence the rank-2 fixture's unequal extents: such a binding disagrees on every
off-diagonal cell instead. Each per-binding runner additionally pins the order
directly, off the runner path, by reading the declared array and the seeded
state cell-by-cell.

#### 5.28.4 Shape mismatch: `inline_array_shape_mismatch`, at load where decidable

An array whose extents, rank, or nesting disagree with the declared `shape`
MUST be rejected — never truncated, padded, or broadcast — mirroring convention
3 of §6.6.5 for `from_file` data. The rejection is ONE code,
`inline_array_shape_mismatch`, at the value's pointer: the `default`
(`/models/M/variables/p/default`) or the override key
(`/models/M/tests/i/parameter_overrides/p`, `…/initial_conditions/u`).
**When** it is reported depends only on the declared shape (esm-spec §6.3):

- **every axis has a load-time extent** (an `interval` whose `size` folds to
  an integer at the §9.7.6 close and is not sized by a data source's
  `extent`, or a `categorical` set) — `validate()` reports it, in all five
  bindings. Fixtures: `tests/invalid/inline_array_shape_mismatch_default.esm`,
  `…_override.esm`, `…_initial_condition.esm`, which between them put a wrong
  extent, a wrong rank and a ragged array in each of the three value positions,
  on an axis sized by a metaparameter and a categorical one.
- **otherwise** (a `derived` or `ragged` set, an `extent`-sized interval) —
  `validate()` accepts the document, and the build refuses it with the same
  code. The same build check also covers a call-site array (`p`) of the wrong
  shape, which no document carries.

Each per-binding runner pins the build half twice: the deliberately 2-element
column at a `lev`-shaped (=4) parameter of `column_array_overrides.esm`, and
the shared `refusals` case of this tier's manifest,
`fixtures/derived_axis_default_mismatch.esm` — a 2-entry `default` on a
parameter over a `derived` set the build materializes with 3 members, which
`validate()` MUST accept and the build MUST refuse with
`inline_array_shape_mismatch` naming the parameter. The error type is
language-idiomatic (`TreeWalkError`, `SimulationError`, `CompileError`); the
code is the cross-binding contract.

#### 5.28.5 Gate

Per-binding runners drive the fixtures and gate every assertion actual against
the committed goldens: **Julia** —
`pkg/EarthSciAST.jl/test/conformance_inline_golden_test.jl`;
**Python** —
`pkg/earthsci-ast-py/tests/test_pde_inline_array_overrides_conformance.py`;
**Rust** —
`pkg/earthsci-ast-rs/tests/pde_inline_array_overrides_conformance.rs`.
`bindings_required` is `["julia", "python", "rust"]`; TypeScript and Go are
`scope_excluded` (rewrite-only ports with no `makearray` lowering, simulator, or
inline PDE-test runner), though both accept and round-trip the widened schema.

The same three runner files drive the manifest's `refusals` (§5.28.4).

Each binding routes the value through whatever channel it already uses for
build-time constant arrays rather than through its scalar parameter vector — a
whole column has nowhere to live in one f64 slot. Julia registers it in
`const_arrays` (the channel `_partition_variables` already requires an
array-shaped parameter to be backed by), Python binds it as an interpreter
`input_arrays` entry, and Rust lowers it into the `const` observed channel. The
values are what conform; the channel is each binding's own.

### 5.29 An Elementwise Array Expression Is Indexable: the Gather Distributes to the Leaves (normative)

esm-spec §4.3.4 makes an elementwise combination of array operands an ARRAY of
the broadcast shape. It follows that the combination is INDEXABLE, and that
indexing it is the combination of the indexed operands:

```
index(op(a₁, …, aₙ), k…)  ≡  op(index(a₁, k…), …, index(aₙ, k…))     for elementwise `op`
```

with a genuinely scalar operand (a literal, a scalar parameter) left un-gathered
so it broadcasts. This is an identity, not an approximation: the two sides are
the same real number, cell for cell.

The rule matters because it is what makes an ARRAY-shaped observed authored
ELEMENTWISE readable through a gather. Given

```json
{"lhs": "f", "rhs": {"op": "+", "args": [1, {"op": "cos",
    "args": [{"op": "*", "args": ["pi", "zc"]}]}]}}
```

with `zc` shaped `[lev]`, a reader that says `index(f, j)` — the body of a column
`faq`, say — is asking for `f`'s value at level `j`. A binding that inlines
`f` into its readers by name substitution (a legitimate and common lowering) has
`index(1 + cos(pi*zc), j)` in hand, and MUST resolve it by the identity above,
transitively, until the gather lands on the array LEAVES:
`1 + cos(pi*index(zc, j))`.

"Transitively" is the whole content of the rule. The leaves may sit at any depth
under elementwise ops — in the example `zc` is three levels down, beneath a `cos`
and a `*` — and a binding that inspects only the IMMEDIATE operands of the
outermost combination finds nothing array-shaped there (`1` is a literal;
`cos(pi*zc)` is neither an array producer node nor a variable), gathers nothing,
and DROPS the index. The array leaf then survives into evaluation unbound.

#### 5.29.1 What is a leaf, and what is not

The gather must reach every array SOURCE a binding can gather at all — an array
state slot, a live forcing buffer, a build-time const array, an array producer
node (`makearray`, or a `faq` that keeps at least one symbolic
output index). It must NOT descend into, or re-wrap:

- an `index` node — already a scalar; the gather it carries is its own;
- a SCALAR reduction (a `faq` whose `output_idx` is empty) — it
  produces a scalar and gathering it is a rank error;
- an unlowered rewrite target, which consumes whole arrays under its own
  contract.

#### 5.29.2 Gate

`tests/conformance/elementwise_observed_gather/`, run by
`conformance_inline_golden_test.jl` (Julia),
`test_elementwise_observed_gather_conformance.py` (Python) and
`elementwise_observed_gather_conformance.rs` (Rust). The category carries a
CONTROLLED PAIR of fixtures: `elementwise_gather.esm` is the shape under test,
and `explicit_gather.esm` writes the identical field as an explicit
`aggregate(k from lev; 1 + cos(pi*index(zc, k)))` — the spelling that needs no
push-down. The two share every assertion and every expected value, and each
runner additionally requires them to agree with EACH OTHER actual-for-actual, so
a divergence between the two spellings is the push-down and cannot be the
physics. Both right-hand sides are state-free, so the states are integrated
exactly by every pinned solver family and the goldens are integrator-independent
to machine precision.

**Julia** — FIXED. `_resolve_indices`'s push-down branch tested only the
immediate operands, so the elementwise document raised
`E_TREEWALK_UNBOUND_VARIABLE: zc` while Python and Rust returned the right
numbers (issue #175). The operand test is now `_index_pushdown_arrayish`, which
recurses through nested elementwise ops and spans every array source above; the
symbolic stencilizer shares it, so the same document reaches the affine tier
rather than declining to per-cell. **Python**, **Rust** — already conforming;
the category pins them.

**TypeScript**, **Go** — rewrite-only ports with no evaluator; no rows apply.

### 5.30 Inline-Test `reference` Scope: the Field's Dimension Names (normative)

esm-spec §6.6.5 says an inline `reference` is "an `Expression` whose free
variables are the domain dimension names". For a field shaped over index sets
(§5.2) those names are the asserted variable's `shape` entries, and the section
now says what they are bound to: at every grid point, the **1-based position
along that axis** — the same index space a `coords` assertion reads under
convention 1. So `sin(π (x − ½) / N)` is the cell-centre analytic reference of
a field over `x`, and `index(table, lev)` reads the cell's entry of a lookup
array, with no explicit gather.

Every executing binding evaluated the reference as ONE build-time array
expression (`evaluate_cellwise` → the build-time field evaluator) and sampled
the result per cell, so a dimension name mentioned free was simply unbound —
Rust `E_TREEWALK_UNBOUND_NAME: 'x'`, Python `Unresolved symbol: 'x'`, Julia
`E_TREEWALK_UNBOUND_VARIABLE: x` — and authors had to spell every reference as
an explicit `aggregate(i from x; …)` gather. That spelling is still admitted
and still means what it meant.

**The rule.** Before evaluation, a binding MUST bind the field's dimension names
in the reference. The pinned mechanism is the same in all three bindings
(`bind_dimension_names`): a reference that mentions a dimension name **free** —
as a variable reference not bound by an enclosing `faq` /
`makearray` loop symbol or an `integral`'s integration variable — is wrapped in
a `faq` whose `output_idx` ARE the dimension names in shape order, each
ranging over its index set, and whose body is the reference; a reference that
mentions none is passed through untouched. The wrap is capture-aware: a gather
that rebinds a dimension name as its own loop symbol (`aggregate(x from x; …)`)
mentions it bound, not free, and MUST NOT be wrapped a second time.

A node's `wrt` — the symbol a derivative differentiates WITH RESPECT TO — is
NOT a free mention. It is a target the node names, not a value read from the
enclosing scope, so `deriv(u, wrt: "x")` inside a reference MUST NOT by itself
trigger the wrap. (Julia's general-purpose `free_variables` reports `wrt`, and
adds it after binder subtraction; the predicate this rule pins is the narrower
`_mentions_free` / `mentions_free`, which does not.)

**A dimension name the build-time scope already binds is a FAULT.** "Nothing
that evaluated before evaluates differently" holds only with this clause. Where
a reference mentions free a name that is BOTH a dimension of the asserted field
and a name the build-time scope it is evaluated against already binds, the wrap
would shadow that other meaning with the cell's 1-based index: the same
reference, a different number, no diagnostic — the §5.14 / §5.23 failure class.
One name meaning two things in one scope is an ill-formed document, so a binding
MUST reject it with an error naming the clashing name, rather than silently
choosing either meaning. A reference that does NOT mention the name is
unaffected, as is a gather that rebinds it as its own loop symbol.

**The clash scope is the WHOLE build-time scope, in two halves.** esm-spec
§6.6.5 names them, and a binding assembles both before calling
`bind_dimension_names`:

1. the resolved SCALAR PARAMETERS — `BuildInspection.params`, flattened names,
   plus the OWNER-RELATIVE spelling of each (the flattened name with the
   asserting component's path stripped), plus every globally unambiguous
   DOTTED-SUFFIX alias (`param_scope_with_aliases`, which takes the owner as
   its second argument). `M.sub.g` is in scope as `M.sub.g`, `sub.g` and `g` —
   the alias set esm-spec §6.6.2 rule 3 already gives an override key, plus the
   owner-relative one, which keeps `sub.g` unambiguous in a coupling where
   every mounted component carries a `sub` of its own (issue #408); and
2. the build-time ARRAY names — a materialized state-free array observed, an
   inline `const` array, a shaped parameter's inline column, a provider- or
   loader-injected input field — likewise with their unambiguous bare aliases
   (`array_scope_names` in Rust, `_array_scope_names` in Julia and Python; the
   array half's own evaluators bind arrays under their flattened names, so the
   bare tail is the only alias it has to account for, and an ambiguous tail is
   in neither half).

The array half is what keeps the three on one rule, and checking only the
parameter half was a live divergence (issue #226): Julia hands its cellwise
evaluator the build's `const_arrays`, so a const array named after a shape index
set — an array `lev` over the index set `lev` — is a name the reference could
already read there, and the wrap rebound it to the cell index in silence.

**The list of array kinds is normative.** The clash scope is exactly the
parameters (with the three spellings above) plus EVERY variable of the four
array kinds — a materialized state-free array observed, an inline `const`
array, a shaped parameter's inline column, a provider- or loader-injected input
field — whether or not the binding's own evaluator reads that kind by name in
this position. The verdict is then a function of the document and its call-site
inputs, the same in every binding. What remains an implementation matter is
only WHERE a binding keeps each kind (Julia `const_arrays`, `setup_arrays`, its
live forcing buffers and the state-free array observeds it derives from
`observed_exprs`; Python `const_arrays` + `setup_arrays`; Rust `setup_arrays`
plus the run document's inline `const` arrays, shaped parameters with inline
array data and shaped data-fed parameters, which it otherwise keeps only in its
forcing buffer); a binding whose inspection does not carry a kind
MUST add its names to the array half before calling `bind_dimension_names`.

#### 5.30.1 Gate

`tests/conformance/pde_inline_reference_dimension_names/` holds the shared
fixture and the Julia-minted goldens. One exact decay field
`u(t) = e^{−t} cos(π (x − ½)/8)` is asserted through the free-name analytic
form (at t = 0 and t = 1), a `const` table lookup indexed by the dimension name,
the explicit gather, a gather that rebinds the dimension name as its own loop
symbol, and a reference-free `mean`; all must agree on the golden actuals. A
binding that leaves the name unbound fails the first three; one that wraps
blindly fails the rebinding case.

Per-binding runners: **Julia** —
`pkg/EarthSciAST.jl/test/conformance_inline_golden_test.jl`;
**Python** —
`pkg/earthsci-ast-py/tests/test_pde_inline_reference_dimension_names_conformance.py`;
**Rust** — `pkg/earthsci-ast-rs/tests/pde_inline_reference_dimension_names_conformance.rs`.
`bindings_required` is `["julia", "python", "rust"]`; Go and TypeScript are
rewrite-only ports with no inline-test runner and are `scope_excluded`.

The two clauses above that a document cannot express as a passing fixture — a
`wrt` that must not trigger the wrap, and the scope clash that must be a fault —
are gated per binding on `bind_dimension_names` directly, one test each.
The scope clash is ALSO gated end to end, one shared fixture per array kind,
by the manifest's `refusals`: `fixtures/clash_state_free_array_observed.esm`,
`clash_const_array.esm`, `clash_shaped_parameter_column.esm` and
`clash_injected_input_field.esm` (whose data-fed `lev` the runner test supplies
through the binding's injected-data channel). In each, `index(lev, lev)` is
asserted on a field over `lev`, and every required binding MUST refuse the
assertion — it does not pass and has no actual — with an error naming `lev`.

The `wrt` clause: **Julia** `test/inline_tests_test.jl`
(`bind_dimension_names` wraps only a free mention), **Python**
`tests/test_inline_tests.py::test_bind_dimension_names_wraps_only_a_free_mention`,
**Rust** `inline_tests::tests::bind_dimension_names_wraps_only_a_free_mention`.
The same three cases also pin the two other non-mentions the rule turns on: a
`faq` that rebinds the dimension name, and an `integral` whose integration
variable is it.

The scope clash: **Julia** `test/inline_tests_test.jl`
(`bind_dimension_names` rejects a dimension the parameter scope binds),
**Python**
`tests/test_inline_tests.py::test_bind_dimension_names_rejects_a_dimension_that_shadows_a_parameter`,
**Rust** `inline_tests::tests::bind_dimension_names_rejects_a_dimension_that_shadows_a_parameter`.
Its ARRAY half is gated beside it, one test each — **Julia**
`test/inline_tests_test.jl` (the `lev` block), **Python**
`tests/test_inline_tests.py::test_bind_dimension_names_rejects_a_dimension_a_build_array_binds`,
**Rust** `inline_tests::tests::bind_dimension_names_rejects_a_dimension_a_build_array_binds`
— each pinning the flattened name, its unambiguous bare alias, that an AMBIGUOUS
bare tail is in neither half, and that a non-mention and a rebinding gather are
untouched. Neither clause is expressible as a passing shared fixture; the `refusals`
above are documents every binding rejects.

### 5.31 Override Keys: the Longest Dotted Suffix, Its Guard, and Key Collisions (normative)

esm-spec §6.6.2 rule 2 — a dotted key resolving to a shorter flattened name —
used to try only the key's **trailing segment**. That covered `M.A` against a
bare-named single-model build, but not the §4.6 fully-qualified spelling of a
mounted subsystem parameter, `M.sub.A`, against a build that carries it as
`sub.A` (the Rust single-model array build keeps a model's own names, and mounts
a subsystem's variables under `<sub>.`): the key fell through to "unknown" in
Rust while Python and Julia, whose builds are always flattened to `M.sub.A`,
took it as an exact hit — a cross-binding divergence on the same document and
the same test. Rule 2 now tries every dotted suffix of the key, **most-qualified
first**, and binds the longest one that is a name; the trailing segment is the
last one tried.

**Rule 3 is the same relationship read the other way.** Rule 2 covers a key
LONGER than the name it designates; rule 3 covers a key SHORTER than it, and it
was bare-only, which left the mirror-image divergence open (issue #227). Against
the FLATTENED build Python and Julia always produce, a mounted subsystem's
parameter is `P.sub.g`, and the key `sub.g` is a suffix of a known name rather
than having a known name as its suffix: rule 2 drops leading segments of the KEY
(`sub.g` → `g`, not a name there) and rule 3 refused a dotted key, so the same
authored override ran in Rust — whose single-model array build carries it as
`sub.g` outright, an exact hit — and raised `UnknownParameterError` in the other
two. Rule 3 now reads "the key is a dotted suffix of exactly ONE flattened
name", of which the bare trailing segment is the shortest case
(`dotted_suffixes` in Rust, `dotted_suffixes` in Python, `_dotted_suffixes` in
Julia, all enumerating the same list longest-first). A suffix carried by two or
more names is AMBIGUOUS and names every candidate — `dup.k` for `Left.dup.k` and
`Right.dup.k` is refused exactly as the shared local name `gain` is — never
tie-broken by depth, document order or anything else.

Neither widening discards a qualifier, which is what keeps `Missing.solo`
unknown: rule 2 validates every segment it drops (below), and rule 3 drops
nothing at all — no flattened name ends with `.Missing.solo`. `Missing.sub.g` is
unknown for the same reason even though `sub.g` resolves.

**The guard: leading segments are VALIDATED.** The prefix rule 2 drops is a §4.6
qualifier, and every segment of it MUST name a component or subsystem the
document declares. Without the check the widened rule is a silent typo swallower:
`Doc.Left.solo` binds `Left.solo` where no `Doc` exists, and a mistyped
`Missng.M.pert_amp` quietly drives `M.pert_amp` — an accepted override pointed at
a name the author never wrote. A binding therefore carries the component /
subsystem scope alongside the resolvable-name set (Rust `namespace_scope` on
`ArrayCompiled::override_namespaces`, Python
`namespace_scope` / `flat_namespace_scope`, Julia `_override_namespaces`); the
scope is every namespace segment the build's own names carry, plus the enclosing
model's name where the build does not qualify its variables with it, plus the
contributing component systems.

The `override_key_diagnostics` fixture pins the guard: its `Doc.Left.solo` case
is **UNKNOWN**, not resolved — a deliberate reversal of the case as first
committed. Rule 2's *positive* path is not expressible in that fixture, because
every binding's `esm_problem` flattens and a key with real leading segments is
then an exact hit; it fires only inside a binding that keeps a model's own names,
and is gated there by each binding's `P.sub.g` subsystem-override test
(Rust `self_qualified_subsystem_reference_and_override_spellings`, Python
`test_subsystem_parameter_override_in_every_spelling`).

Rule 3's positive path IS expressible there, precisely because the fixture
flattens, and the fixture now pins it: `Left` mounts a subsystem `sub` carrying
`g`, so the three authored spellings `Left.sub.g` (rule 1), `sub.g` (rule 3) and
`g` (rule 3) must all bind `Left.sub.g` and produce the SAME trajectory at
`t = 1`. `g` alone is the control — a binding that resolves it and not `sub.g`
has implemented the trailing segment, not the rule. Both components also mount a
subsystem `dup` carrying `k`, so `dup.k` and `k` are both **ambiguous** over
`Left.dup.k` / `Right.dup.k`, and `Missing.sub.g` is **unknown**: the widened
rule must not become a suffix-match on the key's own tail.

**Key collisions.** Widening rule 2 also made it possible for TWO distinct keys
to designate ONE build name — `solo` (rule 3) and `Doc.Left.solo` (rule 2) both
reaching `Left.solo`, or `A.M.g` and `B.M.g` both reaching `M.g`. For each
variable with an exact hit (rule 1), discard all rule-2 and rule-3 claims
silently before checking for collisions. Two or more remaining claims on one
variable are a document authoring error and MUST be reported, naming the resolved
variable and every colliding key.

The diagnostic is worded identically in all three bindings (Rust
`SimulateError::CollidingParameterKeys` / `CollidingInitialConditionKeys`, Python
`_collision_message` raising `AmbiguousParameterError`, Julia
`_override_collision_message` raising `ArgumentError`):

```
parameter_overrides: 2 keys designate the parameter 'Left.solo' (Doc.Left.solo, solo). Supply exactly one override key per name (esm-spec §6.6.2).
initial_conditions: 2 keys designate the state 'Left.x' (A.Left.x, B.Left.x). Supply exactly one override key per name (esm-spec §6.6.2).
```

Each binding pins that string verbatim in its own unit tests, which is what keeps
the three from drifting; the shared conformance fixture drives one key per case
and so does not exercise the collision.

The same divergence had a second face: inside a single-model document, the
fully-qualified reference `M.sub.g` in an EQUATION (esm-spec §4.6) resolved in
Python and Julia and was unbound in Rust's single-model array build. Rust now
brings a self-qualified reference (`<model>.<local>` where `<local>` is a
declared variable or is rooted at a declared subsystem) back to the local
spelling before the build; the multi-model and scalar paths were already right.

### 5.32 A Scalar on a Shaped PARAMETER Broadcasts (normative)

§5.28 governs the ARRAY arm of esm-spec §6.3 / §6.6.2's value union. This
section governs the other arm — the one the spec added so that "nothing about
existing documents changes": **a scalar on a shaped variable keeps its broadcast
meaning — the one value applies to every element**, for a declared `default` and
for a test's `parameter_overrides` alike. The three simulation bindings —
**Julia, Python, Rust** — must agree on the resulting assertion actuals. The
shared **offline** fixture lives in
`tests/conformance/shaped_parameter_broadcast/`.

The shaped **unknown** side of the rule was already covered: a state's scalar
`default` seeds every cell of the state vector. The shaped **parameter** side was
covered nowhere, and all three bindings got it wrong in their own vocabulary
(EarthSciML/EarthSciAST#219):

* **Rust** left the parameter in its positional scalar `params` vector, so every
  per-cell read — the `index(p, k)` a document writes, and the gather the
  whole-array lowering inserts for a bare `D(state) ~ p` — indexed a scalar and
  resolved to `NaN`. The right-hand side went non-finite on its first evaluation
  and the solve died at `t = 0` with `Exceeded maximum number of nonlinear solver
  failures`, naming no parameter at all. This is the **loudest** failure with the
  **least** information: the fail-closed unbound-name path does not fire, because
  the name IS bound — to a value of the wrong rank.
* **Python** bound it in the scalar `param_values` map, where a BARE read
  broadcast correctly but `index(p, k)` raised "index applied to scalar value" —
  so the defect was invisible to a whole-array document and fatal to the per-cell
  spelling a column component actually writes.
* **Julia** refused the document outright with `E_TREEWALK_UNSUPPORTED_SHAPE`,
  because `_partition_variables` requires an array-shaped parameter to be backed
  by `const_arrays` or `param_arrays` and a scalar `default` reached neither.

The fix is one shape in all three: the value is BROADCAST onto the declared grid
and bound on the array channel the binding already uses for a shaped parameter's
inline column (§5.28.5), so the scalar and array spellings of §6.3 differ in what
they *say* and never in what the runtime *does*.

#### 5.32.1 What is compared

The in-scope bindings run the fixture's inline tests through their official
inline-test runner (`run_inline_tests`) with the pinned integrator and compare every
assertion's ACTUAL against the Julia-minted golden, keyed by
`(test_id, assertion_idx)`.

| Band | rtol | atol |
|------|------|------|
| Assertion actual (vs golden) | 1e-9 | 1e-11 |

#### 5.32.2 Non-vacuity

`phi` integrates the broadcast parameter DIRECTLY, with no array operand anywhere
in its right-hand side, and is asserted under both `reduce: "min"` and
`reduce: "max"` — **min == max over four cells** is the sharpest available
statement of "the one value applies to every element", and it fails both for a
binding that fills one cell and for one that fills none. `theta` gathers the same
parameter at the same cell as a SECOND shaped parameter whose array-valued
`default` has pairwise-distinct cells, so the two operands cannot be confused for
one another: a binding that broadcast the wrong one disagrees on at least one
cell rather than passing on a coincidence. `theta(0)` pins the shaped
UNKNOWN's own scalar default, so the fixture states both halves of the rule
rather than assuming the half that worked.

The fixture's first three tests hold the issue's bisection axis inside ONE
document — the declared scalar, a SCALAR `parameter_overrides` value, and the
ARRAY `parameter_overrides` spelling of the SAME parameter. The array arm passed
*before* the fix and must keep passing, which is what stops a
"treat every shaped parameter as array data" over-correction from breaking §5.28
silently.

A fourth test, `scalar_override_beats_array_default`, pins the §6.6.2
PRECEDENCE arm on the other shaped parameter — the one whose declared `default`
IS an array. `scale` is overridden by one scalar, so every `theta` cell is
`1 + 0.5*3 = 2.5` and `min == max` again; a binding that ranks the scalar
override behind the declared array reads `[1, 2, 3, 4]` and answers
`[1.5, 2.0, 2.5, 3.0]`, disagreeing in three cells of four and on both
reductions. Julia did exactly that — its registration tested the scalar arm
AFTER the declared-`default` arms, so a scalar override of a parameter with an
array `default` was silently dropped while Rust and Python honoured it.

#### 5.32.3 A scalar override takes the same channel

esm-spec §6.6.2 puts an override in the same value union as the `default`, so a
SCALAR `parameter_overrides` entry naming a shaped parameter MUST broadcast too —
it does not fall back to the scalar `p` vector, which cannot express it, and it
MUST NOT lose to the very `default` it replaces, whichever spelling that default
uses. One union means one precedence: the two spellings of an override rank
identically against the declaration. The
routing is each binding's own (Julia broadcasts it in
`_register_inline_array_parameters`; Python resolves it before broadcasting onto
`input_arrays`; Rust binds it onto the ephemeral run document's `default`, which
the array compile then lowers); the assertion actual is what conforms.

#### 5.32.4 Gate

Per-binding runners drive the fixture and gate every assertion actual against the
committed golden: **Julia** —
`pkg/EarthSciAST.jl/test/conformance_inline_golden_test.jl`;
**Python** —
`pkg/earthsci-ast-py/tests/test_shaped_parameter_broadcast_conformance.py`;
**Rust** —
`pkg/earthsci-ast-rs/tests/shaped_parameter_broadcast_conformance.rs`.
`bindings_required` is `["julia", "python", "rust"]`; `reference_binding` is
**julia**. TypeScript and Go are `scope_excluded` — rewrite-only ports whose
runners are, respectively, a scalar expression evaluator with no state vector and
a parse-plus-validate surface with no evaluator at all — though both accept and
round-trip the document.

#### 5.32.5 A caller's const array for a shaped parameter is keyed like an override

A caller-supplied `const_arrays` entry that gives a SHAPED parameter its value is
the same binding as an inline-array `parameter_overrides` entry for it: both land
on the array channel the binding uses for a shaped parameter. Its key therefore
resolves by the esm-spec §6.6.2 rules §5.31 fixes for override keys — an exact
flattened name first, then the longest dotted suffix with its guard, then a key
that is a dotted suffix of exactly one shaped parameter — so the model-local
spelling `k` designates the flattened `Column.k`. The registry also carries arrays
that are no parameter's value (a loader field, a coordinate table), so a key that
designates no shaped parameter is left as it is and is NOT an unknown-key error.
Caller data outranks the parameter's declared `default` under either spelling of
its key. Julia and Python also reject a key carried as a suffix by two or more
shaped parameters (ambiguous) and two non-exact keys designating one parameter (a
collision), as they do for an override; the shared fixture pins the single-model
cases only, and Rust's build pipeline, which binds the selected model's
parameters under their local names and aliases a dotted key onto its unique bare
tail, is not checked against those two rejections.

Julia and Python matched the flattened name only. With no `default`, Julia refused
the document (`E_TREEWALK_UNSUPPORTED_SHAPE`, the parameter backed by nothing) and
Python bound the parameter as a scalar and failed the per-cell read with "index
applied to scalar value"; with a scalar `default`, both silently used the default
and ignored the caller's array. Rust's build pipeline already bound both
spellings.

**Gate:** `tests/conformance/shaped_parameter_const_arrays/` — two documents (a
shaped parameter with no `default`, and one with a scalar `default`), each built
through `esm_problem` with the manifest's `const_arrays` under `native` and
`interpreter`, and the state-free observed read back through `observed_field` and
compared exactly. Runners: **Julia** —
`pkg/EarthSciAST.jl/test/conformance_shaped_parameter_const_arrays_test.jl`;
**Python** —
`pkg/earthsci-ast-py/tests/test_shaped_parameter_const_arrays_conformance.py`;
**Rust** —
`pkg/earthsci-ast-rs/tests/shaped_parameter_const_arrays_conformance.rs`.
`bindings_required` is `["julia", "python", "rust"]`; TypeScript and Go are
`scope_excluded`.

#### 5.32.6 A shaped parameter with no data is refused by name

esm-spec §10.10: a parameter with neither a default nor a supplied value is an
error when a problem is built. For a SHAPED parameter the supplied value is an
override, a caller's `const_arrays` entry (§5.32.5), a provider for the data
source its `update` names, or a live forcing buffer; a registered handler that
writes the parameter only when it fires supplies nothing before then. With none
of these, every compiler refuses the construction with
`E_TREEWALK_MISSING_DATA`, naming the parameter, what the document says feeds
it (a data source, a handler, or nothing) and how to supply it. A binding that
runs on an invented value — the scalar stand-in `0.0`, a `NaN`, a scalar slot a
per-cell read cannot index — or that defers the failure to the first
evaluation, is not conforming. Julia refused as `E_TREEWALK_UNSUPPORTED_SHAPE:
<name>`; Rust built every such document and failed at the solve with an
unrelated message; Python bound the stand-in as a scalar.

With the case's arrays supplied, every compiler builds and the right-hand side
at a fixed probe state is bit-for-bit the same under `native` and
`interpreter` within each binding. `caller_array_outranks_default` pins that a
caller's array outranks a declared scalar default in a DIFFERENTIAL document
(Rust's compiled right-hand side read the default and ignored the array).

A data-fed parameter that DECLARES a default, built with no provider and no
caller array, takes that default in every binding (esm-spec §6.3: supplied data
takes the place of the default, so without data the default stands). No binding
reads a document's own `data_sources` unless the caller registers a provider or
loader for them; Python used to, and Rust used to leave the parameter unserved
until its first read failed. `loaded_field_default_served` pins it.

**Gate:** `tests/conformance/missing_data/`. Runners: **Julia** —
`pkg/EarthSciAST.jl/test/conformance_missing_data_test.jl`; **Python** —
`pkg/earthsci-ast-py/tests/test_missing_data_conformance.py`; **Rust** —
`pkg/earthsci-ast-rs/tests/missing_data_conformance.rs`. `bindings_required` is
`["julia", "python", "rust"]`; TypeScript and Go are `scope_excluded`.

### 5.33 `operator_compose` Merge Intent (normative)

esm-libraries-spec §4.7.1 step 5 preserves an equation the merge did not match.
That is correct — an operator may legitimately contribute states of its own —
but preserving it SILENTLY made **"merged everything"** and **"merged nothing"**
the same observable outcome, so a spec-valid document could integrate a private
decoupled operator while the mechanism received no contribution at all, with a
state count one too high as the only evidence (issue #195).

This category pins three things, and they are distinct.

**1. The merge tally is reported, and the two shortfalls differ in KIND.**
Counted over the equations `systems[1]` authored whose LHS names a dependent
variable; one that names none is not a contribution and is exempt by
construction.

- **Zero matched** → `operator_compose_no_merge`, an **ERROR**. Such an entry is
  indistinguishable from an entry that is not there.
- **Some but not all** → `operator_compose_partial_merge`, a **WARNING**. Unlike
  a zero merge this is indistinguishable from an operator that legitimately
  contributes states of its own ALONGSIDE the ones it does merge, and the format
  cannot tell the two apart.

Both name the unmatched dependent variables. Naming them is what turns a
diagnostic into a fix.

**2. `require_match` is TRI-STATE, and absent is not `false`.** The schema
therefore declares no default for the property, and an explicit `false` MUST
survive a round trip — dropping it as "the default" silently re-arms the
zero-merge refusal on every document that opted out.

| `require_match` | zero merged | some but not all | all merged |
|---|---|---|---|
| **absent** | `operator_compose_no_merge` (error) | `operator_compose_partial_merge` (warning) | clean |
| **`true`** | `operator_compose_require_match_unmatched` (error) | same (error) | clean |
| **`false`** | clean, silently | clean, silently | clean |

`false` is a DECLARATION — *this operator contributes only states of its own* —
not a default. An absent flag means "the author has not said", which is why that
is the case that errors.

**3. A bare-name match that would unify two STATES is refused**
(`operator_compose_ambiguous_bare_name`, §4.7.1 step 3). Each state carries its
own initial condition and the merge keeps one, so the choice decides what the
flattened system integrates from — and a document that bound them on a shared
local name alone has not expressed it. Making that choice deterministic would
only make it quietly deterministic. Where only ONE side is a state the match is
not ambiguous: the other carries no initial condition, so the STATE owns the
quantity and the other name is retargeted onto it, **in either argument order**.

**Shape.** Diagnostic-outcome comparing, like §5.19's
`override_key_diagnostics`: it carries no golden, because what it pins is a
CLASSIFICATION, not a number. Each binding asserts its own idiomatic warning
channel and error type, and reads back the manifest's per-binding column so the
record cannot drift from the code. Cases that flatten cleanly additionally pin
the surviving state's NAME and DEFAULT — those two, and nothing else, are what
used to change with the `systems` order.

**Non-vacuity is structural here.** Each of `require_match`'s three states, and
the ambiguity refusal, has an anchor that fails if a binding is uniformly strict
or uniformly lax: `no_merge_declared` (a zero merge that must pass),
`require_match_satisfied` (a flagged entry that must pass), and
`ambiguous_resolved_by_translate` (a bare-name-shaped document that must pass).
Two pairs differ ONLY in `systems` order and are compared against EACH OTHER
rather than against a recorded value, so they fail on disagreement even if both
were re-recorded.

The manifest and fixtures live in `tests/conformance/operator_compose_merge/`.
Adapters: `pkg/EarthSciAST.jl/test/operator_compose_merge_conformance_test.jl`;
`pkg/earthsci-ast-py/tests/test_operator_compose_merge_conformance.py`;
`pkg/earthsci-ast-rs/tests/operator_compose_merge_conformance.rs`;
`pkg/earthsci-ast-ts/src/conformance-operator-compose-merge.test.ts`;
`pkg/earthsci-ast-go/pkg/esm/operator_compose_merge_conformance_test.go`.

**All five bindings** are in scope: the merge is a rewrite, so a rewrite-only
port implements it in full. None is excluded.

### 5.34 An Arrayed Definition Is Observed, in Every LHS Spelling (normative)

esm-spec §6.3.1 admits **two** LHS spellings for the equation that DEFINES an
unknown — bare (`y ~ f(…)`) and indexed (`y[i] ~ f(…)`, which defines the whole
array `y`) — and restricts **neither** by rank. It states the criterion
semantically, not syntactically: the defining form is read through the LHS's
**base name**, so "an arrayed definition is observed exactly as its scalar
counterpart is". §6.3.1 also retired the older wording ("a bare-variable LHS")
explicitly, as "written for scalar equations" and contradicting the semantic
criterion in the arrayed case.

Alongside `observed_unknowns`, §6.3.1 sanctions a **narrower** set — the strict
`y ~ f(…)` form, for **inlining** specifically, which Python spells
`inlined_unknowns` — and says in as many words that it "does not narrow the
partition". Substituting that narrower set for the classification is the defect
this category exists to catch. It was found independently in **four of the five
bindings**:

| Binding | Where | Fixed by |
|---|---|---|
| Julia | the tree-walk build's owner buckets keyed on `eq.lhs isa VarExpr` | #232 / PR #250 |
| Python | `flatten._collect_model` reading `classification.inlined_unknowns` | #232 / PR #276 |
| Go | `definedVariableName` stopping at the `aggregate` shell | PR #268 |
| TypeScript | `baseVariableName` stopping at the `aggregate` shell | PR #268 |
| Rust | — `lhs_form` already peels both shells | (already correct) |

Four independent implementations reaching the same wrong answer is a corpus
failure, not four coincidences: the `classification` category
(`tests/conformance/classification/`) contains **no `index` or `aggregate` LHS at
all**, so the indexed spelling was unpinned everywhere.

**The base-name rule.** A bare string is itself; `index(w, i…)` is `w`; an
`aggregate` whose `expr` is an `index` is that index's base. An `aggregate` whose
`expr` is a **`D`** is NOT a definition — it is the whole-array spelling of a
tendency, and its base is an ODE state. That asymmetry is the entire content of
the category: every binding's *derivative* reader already peeled the `aggregate`
shell, and four of five *observed* readers did not.

#### 5.34.1 Gate

`tests/conformance/classification_indexed_lhs/`, one authored fixture
(`observed_indexed_lhs.esm`) whose golden is written against the spec rather than
minted by a binding. Seven unknowns, chosen so a binding cannot pass by widening
indiscriminately:

| Variable | LHS | Golden |
|---|---|---|
| `wf` | `aggregate{k}(index(wf, k))`, state-free RHS | observed |
| `ws` | `aggregate{k}(index(ws, k))`, state-reading RHS | observed |
| `wb` | `index(wb, i)` — §6.3.1's worked-example spelling | observed |
| `sc` | bare `sc` — the rank-0 control | observed |
| `u`, `v` | `aggregate{k}(D(u[k]))` — the **same shell**, over a `D` | ODE state |
| `im` | `im*im ~ c0` | algebraic |

`wf` and `ws` are a controlled pair (state-free vs. state-reading), the two
classes bindings route differently downstream, so a partial fix does not pass.
`u` and `v` are the pin in the other direction: their derivative LHSs wear
exactly the shell `wf` and `ws` wear, and a reader that unwraps it
indiscriminately steals them out of `ode_states`.

The golden's shape is identical to the `classification` category's, so each
binding drives both with one reader. All five are in `bindings_required`.

**All five bindings pass.** The category was authored while the Python half was
still open, and kept python in `bindings_required` rather than moving it to
`scope_excluded` — defining the contract down to what already passes is the
weaker use of the mechanism (PR #250's precedent). Python answered
`observed_unknowns = ['sc', 'wb']` and `algebraic_unknowns = ['im', 'wf', 'ws']`
until PR #276 landed `classification._base_name`'s aggregate unwrap. Julia and
Rust were already correct on `main`; Go and TypeScript are corrected in PR #268.

#### 5.34.2 Which flatten bucket an arrayed observed lands in (normative)

The same golden carries an optional `flatten_buckets` object, authored against
esm-libraries-spec §4.7.5 step 4's field table rather than minted by a binding.
That table's two rows are **not** a partition:

> | `state_variables` | … Differential unknowns …, PLUS `algebraic_variables`, PLUS **any arrayed observed that materializes into a buffer**. |
> | `observed_variables` | Unknowns DEFINED by an equation, **bare-LHS or indexed-LHS** (esm-spec §6.3.1). A scalar observed is eliminated by substitution and is NOT in `state_variables`; **an arrayed observed materializes into a buffer and IS**. |

So on this fixture `wf`, `ws` and `wb` are in **both** maps; `sc` — a *scalar*
observed, eliminated by substitution — is in `observed_variables` alone; and `im`
is in `state_variables` and `algebraic_variables` at once, which is the same dual
membership the table already requires of an algebraic unknown. Every list is in
**document order**, which step 4 makes normative:

```
state_variables     [M.u, M.v, M.wf, M.ws, M.wb, M.im]
observed_variables  [M.wf, M.ws, M.wb, M.sc]
algebraic_variables [M.im]
```

**Which observeds materialize.** §4.7.5's qualifier — "any arrayed observed *that
materializes into a buffer*" — is read against §6.3.1's own distinction between
the classification and the narrower inlineable set: an observed defined by a
**bare-variable LHS** is eliminated by substituting its definition into every
consumer, so it occupies no buffer, while one defined by an **indexed LHS**
(`y[i] ~ …`, or the `aggregate{k}(y[k]) ~ …` shell) is by construction arrayed
and its consumers index the buffer instead. The materialized set is therefore
`observed_unknowns \ inlined_unknowns`, which is the set every binding's own
comments already named "materializes into a buffer".

A binding files the whole `FlattenedVariable` in both maps — one record, two
memberships — and keeps the §6.3.1 `role`/`type` tag (`observed`) in both, since
§4.7.5 states that `state_variables` "is the solved-for vector, not a
classification". A consumer that builds the integrated `u` layout takes
`state_variables` minus the names `observed_variables` also holds: the defining
equation writes that buffer, so reserving an integrated slot for it would read
zeros out of a slot nothing advances.

Before issue #270 was fixed no binding did this, and they missed in two opposite
directions: Python reported `state_variables = [u, v, wb, im]` /
`observed_variables = [wf, ws, sc]`, while Rust, Go and TypeScript reported
`state_variables = [u, v, wf, ws, wb, im]` / `observed_variables = [sc]`.

The shared `flatten` corpus pins the same contract independently on
`edge_enumeration_area_eff`, whose `edge_exists` and `edge_dense_id` are arrayed
observeds written with the bare `index(V, sym)` LHS.

#### 5.34.3 What this category deliberately does not pin

- **The cadence of an indexed-LHS observed.** This is the consequence §6.3.1
  names: `algebraic_unknowns` seeds the CONTINUOUS partition (§5.7.2) while an
  observed's cadence resolves through its defining RHS, so a state-free arrayed
  observed mis-credited as algebraic stops folding at bind. It is pinned
  cross-binding by the cadence category instead (§5.7), on
  `tests/valid/cadence/arrayed_observed_seeds.esm`, which the reference oracle
  and the Julia, Rust and Python partition passes all run. Go and TypeScript,
  which have no cadence adapter, assert `cadence(w) == const` for a state-free
  arrayed observed in their own tests.

### 5.35 Merged-Away Rename Reach (normative)

§5.33 settled *when* an `operator_compose` match may rename. This settles how
far that rename **reaches**.

A renaming match — a `translate` match, or the bare-name fallback §5.33 resolves
by ownership — folds `B.x` into `A.x`. `B.x` is then DELETED: its defining
equation was consumed, so keeping the declaration would hand the solver an
unknown nothing constrains. esm-libraries-spec §4.7.1 step 4 therefore rewrites
every reference to `B.x` at `A.x` first, document-wide.

That rewrite was document-wide over **equation ASTs and nothing else**. An
equation is not the only thing that names a state, and this is the enumeration
the rewrite must cover. It is meant to be exhaustive: a rename that reaches
some of these and not others produces a document that is silently inconsistent
with itself, which is worse than one that never renamed at all.

1. **The by-name endpoints of a coupling entry that has not run yet.** A
   `couple` connector's `from` / `to` and a `variable_map`'s `from` / `to` are
   plain scoped-reference STRINGS on the entry object, which no AST walk
   reaches. §4.7.5 step 3 applies every `operator_compose` BEFORE any `couple`
   or `variable_map`, so such an entry can still name a spelling the merge has
   already deleted.
2. **A runner's override keys**, and **the output selections** beside them.
   `parameter_overrides` and `initial_conditions` are keyed by name; so is an
   output request (`output_observed`, `--observed`, `observed_field`), and so is
   a read of the finished run (`sol["SuperFast.O3"]`).
3. **A surviving operator-definition registry body**, which is a shadow copy of
   authored source that expands at the build boundary rather than at flatten.
   This is the one entry that is REFUSED rather than resolved; see below.
4. **An EVENT.** An affect's `lhs` is a plain variable NAME string rather than
   an expression, so a walk that maps only expressions rewrites the affect's
   RHS and leaves its target holding the dead spelling — an affect writing to
   an unknown the flattened system does not declare. The affect RHS, an
   `affect_neg` set, a continuous event's crossing `conditions` and a
   `condition` trigger's expression are all in scope too. Ordering makes this
   worse rather than better: a binding that namespaces events at COLLECTION —
   before any coupling rule runs — carries the FULLY-QUALIFIED dead name
   through, so the rename must be applied to the collected events after the
   `operator_compose` pass. A binding that namespaces them after coupling
   instead finds no live variable of that name and leaves the reference bare,
   and must seed its resolution map with both the qualified dead spelling and
   its bare local name.
5. **A variable's `update` rules** (esm-spec §5.4). Their `when` and
   `expression` slots are expressions carried on the VARIABLE, not in
   `equations`, so no equation walk reaches them; a parameter that refreshes
   from `B.x` reads a state that no longer exists.
6. **An inline test's `assertions[].variable` and its `initial_conditions` /
   `parameter_overrides` keys**, which esm-spec §6.6 writes as names LOCAL to
   the component that owns the test. A merge can fold that component's state
   onto another's. The two halves fail differently and the quieter one is
   worse: the assertion fails loudly, while the initial-condition key resolves
   to nothing and is DROPPED — the state runs from the survivor's declared
   default and the test still returns a verdict.
7. **The plain-string references a relational `join` carries** — an `on` key
   column, and an `overlap` clause's `src_env` / `tgt_env` envelope factors.
   These are references encoded as strings rather than as expression children,
   so a `map_children`-style walk preserves them verbatim; §4.7.5 step 2
   namespaces them like any other reference (§5.5.6), so §4.7.1 step 4 has to
   rename them like any other reference.

**The rule is RESOLUTION, not refusal.** A reference to a merged-away name
resolves to the survivor, so a document that merges `B.x` onto `A.x` stays
addressable by either spelling. Refusing would be defensible for a name nothing
can resolve, but these are renames the author ASKED for — a `translate` map
names the surviving spelling on purpose — and a document is built around them.
Consequently:

- **Flatten carries the map.** A library records the merged-away names on the
  flattened form's metadata (`merged_variable_renames`, transliterated per
  API_SPEC.md §2), because a consumer that addresses a state by name has no
  other way to learn that the state moved. Empty for a document with no renaming
  merge, which is the overwhelming majority.
- **A pending entry's endpoints are resolved, not the source document's.** The
  entry is copied before rewriting, so a load → save round trip still emits what
  the author wrote.
- **An explicit key for the survivor wins** over an alias for the dead spelling,
  on the override-key surface: the caller who names the surviving state has said
  what they mean. The same precedence governs a read: an exact hit on a live row
  is taken before the map is consulted at all, so the map can never shadow a
  variable the system really has.
- **Resolving a read must not invent a name.** The reported row names, the
  `variable_symbols` list, the output plan's variables — all continue to carry
  only the SURVIVING spelling. The merge deleted a name; resolution makes the
  dead spelling *reach* the survivor, it does not resurrect it as a variable the
  flattened system declares.
- **The map travels with the result, not just the problem.** A caller reading a
  trajectory by name holds the solution and not the flattened system, so a
  library whose result object supports name-keyed reads carries the map on that
  object (Python `Solution.merged_renames`, Rust
  `SolutionMetadata::merged_variable_renames`).
- **A registry body reads the survivor through its reference.** Flatten closes
  every carried definition body (esm-spec §10.7): a name the body read free — a
  component variable, merged away or replaced by a `variable_map` — is a
  parameter of the body, bound at each reference to the name of the reference's
  own site. The merge and the substitution rewrite that binding like any other
  site of the equation, so the flattened system, its registry and the
  expand-at-load image agree, and there is nothing to refuse. The
  `registry_body_names_the_merged_away_state` case pins it: its tendency reads
  `Chem.ozone` through the reference, never `Sink.O3`. (Before bodies were
  closed, a body was scoped to its component and such a document was refused
  with `operator_body_references_coupling_rewritten_variable`, formerly
  `template_body_references_coupling_rewritten_variable`; that refusal is
  withdrawn.)

**Shape.** Structure-comparing and golden-free, like §5.33. Each flatten case
pins BOTH halves — the dead name survives nowhere, AND the later entry landed on
the survivor. The second is the non-vacuity anchor for the first, which dropping
the entry outright would otherwise satisfy by doing nothing at all.

The manifest and fixtures live in `tests/conformance/merged_rename_reach/`.
Adapters: `pkg/EarthSciAST.jl/test/merged_rename_reach_conformance_test.jl`;
`pkg/earthsci-ast-py/tests/test_merged_rename_reach_conformance.py`;
`pkg/earthsci-ast-rs/tests/merged_rename_reach_conformance.rs`;
`pkg/earthsci-ast-ts/src/conformance-merged-rename-reach.test.ts`;
`pkg/earthsci-ast-go/pkg/esm/merged_rename_reach_conformance_test.go`.

**Scope is per surface**, and each exclusion carries a RECORDED REASON that the
excluded binding's own adapter asserts — an exclusion with no reason is
indistinguishable from a gap.

| Surface | Binds | Excluded, and why |
|---|---|---|
| `flatten` | all five | — the rewrite is a pure structural transform, so a rewrite-only port implements it in full. |
| `events_and_updates` | all five | — same reason: an event and an `update` rule are part of the flattened form, and rewriting them needs no simulator. |
| `template_registry` | all five | — the REFUSAL. Every binding carries the merged registry on its flattened form, so every binding can and must check it. |
| `inline_tests` | Julia, Python, Rust | **Go**, **TypeScript**: no simulator, so no inline-test runner to resolve a name for. |
| `override_keys` | Julia, Python, Rust | **Go**, **TypeScript**: no simulator, so no override-key surface. The same split §5.15 (`override_key_diagnostics`) records. |
| `output_selection` | Julia, Python, Rust | **Go**, **TypeScript**: no simulator, so no result object to read by name. Julia's result is a SciML `ODESolution`; the SymbolicIndexingInterface system it carries wraps the name cache, so the exact name wins, a merged-away spelling reads the survivor's row, and `variable_symbols` still lists only the surviving names. |

**The `join` half of item 7 is implemented in every binding but is not pinned by
a fixture of its own, and the reason is worth recording rather than hiding.** The
rename now runs through the same join-string renamer the `variable_map` case
uses — each binding generalized its single-pair renamer to a rename MAP and
folded it into the merged-away walk, so the two callers share one implementation
and the existing `variable_map` join tests exercise it. What is NOT pinned is an
`operator_compose`-driven join rename specifically, because the document that
would pin it is contrived: `operator_compose` deletes only a DEPENDENT VARIABLE,
while a join's `on` key columns are categorical keys and its `overlap` envelope
factors are in practice parameters or coordinates. The realistic form of this
hazard is the `variable_map` one the guard was written for. A binding could
therefore drop the `operator_compose` half of the join rename and stay green
here; that is a known gap in the pinning, not in the implementation.

**`derive_output_plan` leaves merged-away names to the caller, by contract.** The
exported output-plan function takes the request list and the slot names and
nothing else, in both Julia and Rust, and does not consult the rename map. A
caller holding a merged-away name resolves it through `merged_variable_renames`
first (§5.17.4); every in-repo caller does, namely Rust's `esm simulate --format
grid` and `SolveOptions::output_observed` before the solve. The manifest records
this under `output_selection.caller_resolves`.

**A merged-away name is never a parameter.** `operator_compose` deletes only a
DEPENDENT VARIABLE — a state or an observed — so a `parameter_overrides` key can
never name one. `initial_conditions` is the surface the case actually lands on;
the two share the §6.6.2 canonicalization, so covering one covers the rule.

### 5.36 Both LHS Spellings RUN, at Every Rank (normative)

**§5.34 is this section's classification half, and the two are complements, not
duplicates.** §5.34 asks whether `observed_unknowns` *credits* the indexed
spelling — a pure-function question every binding, rewrite-only ports included,
can answer, and it is answered against a spec-written golden. This section asks
whether a binding then *runs* such a document and produces the right numbers,
which only the three executing bindings can answer and which is gated against a
Julia-minted golden. A binding can pass §5.34 and fail this one: Julia's
`observed_unknowns` was already correct on `main` (its `_lhs_unwrap` peels the
`aggregate` shell), and its tree-walk **build** still refused the document
outright.

**Scope: both arrayed spellings.** §5.36.1 gates the shelled spelling
`aggregate{k…}(index(V, k…)) ~ …`, whose `ranges` bind the frame symbols.
§6.3.1's other arrayed spelling — a **bare** `index(V, k…)` LHS with no shell,
the form the spec's own worked example writes (`rg_src_bin[a] ~ …`) — binds none
of its subscripts. esm-spec §6.3.1 runs it only when a right-hand `faq` supplies
the range, and requires every other bare-index definition to be refused.
§5.36.2 gates both halves (issue #291).

esm-spec §6.3.1 admits **two** LHS spellings for the equation that DEFINES an
unknown, and states the criterion semantically: the defining form is read
through the LHS's **base name**, so an unknown is observed when some equation
*defines* it whether that LHS names it bare (`y ~ f(…)`) or indexed
(`y[i] ~ f(…)`, which defines the whole array `y`). The spec spells out that
this is deliberate and not a scalar-only convenience — "an arrayed definition is
observed exactly as its scalar counterpart is", and an earlier bare-LHS-only
wording is called out there as the mistake the semantic criterion replaces.

**Neither spelling may be restricted by rank.** A binding MUST run a document
whose ARRAY-shaped observed is defined the indexed way exactly as it runs the
bare one. A binding is free to keep a NARROWER set alongside `observed_unknowns`
for the strict `y ~ f(…)` form — §6.3.1 sanctions it for inlining specifically,
and Python spells it `inlined_unknowns` — but that set governs *how* the observed
is eliminated (a scalar substitutes into its consumers; an array materializes
into a buffer its consumers index), never *whether* the document is accepted.

The failure this pins is what happens when the narrower set is used as the
classifier. Julia's tree-walk build routed every array observed into an owner
bucket — the elementwise fold, the promoted-arrayop inline set, the bare-alias
registration, geometry clip-ring discovery — and each bucket tested the
SYNTACTIC bare LHS. An array-shaped observed written the indexed way matched no
bucket, fell through to the partition's geometry-ring gate, and was refused with
`E_TREEWALK_UNSUPPORTED_SHAPE: <name>` on a document Rust and Python both ran
(issue #232). The refusal was loud, which is the good half of it: nothing ran on
a bad value. The fix belongs UPSTREAM of the classifiers — normalize the
spelling once, before any of them reads an LHS — and not in the runner, which
esm AGENTS.md forbids from dispatching on rule shape, nor in the gate, which
would admit the shape with no owner to evaluate it.

#### 5.36.1 Gate

`tests/conformance/pde_inline_observed_indexed_lhs/` holds the shared fixture
and the Julia-minted golden. Every array observed in it uses the indexed
spelling, and the fixture asserts those observeds **DIRECTLY** — not merely the
states they drive. That is deliberate: asserting the observeds is what makes the
category state the §6.3.1 contract, rather than the weaker intersection the
bindings happen to agree on. The driven states are asserted alongside, so a
binding that answers the observeds but drops them out of the dynamics (or the
reverse) still fails.

The two observeds are a CONTROLLED PAIR: `wf` is STATE-FREE (the
build-materialized path) and `ws` is STATE-DEPENDENT (evaluated at the sampled
state) — the two classes a binding routes differently, so fixing one path only
does not pass the category. Both right-hand sides are exactly integrable —
`D(u) = wf = 2k` is a per-cell constant, so `u[k](t) = 2·k·t`, and `D(v) = ws =
3·u` is then linear in `t`, so `v[k](t) = 3·k·t²` — hence every pinned solver
family of order ≥ 2 reproduces the goldens to machine precision and a divergence
here is a semantics divergence, never an integrator one.

Per-binding runners drive it and gate every assertion against BOTH the golden
actual and the fixture's own declared `expected`: **Julia** —
`pkg/EarthSciAST.jl/test/conformance_inline_golden_test.jl`;
**Python** — `pkg/earthsci-ast-py/tests/test_pde_inline_observed_indexed_lhs_conformance.py`;
**Rust** — `pkg/earthsci-ast-rs/tests/pde_inline_observed_indexed_lhs_conformance.rs`.
`bindings_required` is `["julia", "python", "rust"]`; Go and TypeScript are
rewrite-only ports with no simulator and no inline-test runner, and are
`scope_excluded` in the manifest.

**Julia** — FIXED. `_normalize_indexed_observed_lhs` (tree_walk/build_helpers.jl)
rewrites `aggregate{k…}(index(V, k…)) ~ rhs` into the bare `V ~ rhs` before any
classifier reads an LHS, wrapping the rhs in the LHS's own frame when the rhs is
a per-cell body rather than the whole array. All fourteen assertions pass.

**Rust** — conforming; all fourteen assertions pass. The category pins it.

**Python** — FIXED, on `main`, by PR #276 (commit `bac8a6197`, cherry-picked from
#237's `57b72acad`); all fourteen assertions pass. `flatten._normalize_indexed_observed_lhs`
is the mirror of the Julia normalizer above, and `classification._base_name` sees
through the same shell so `observed_definitions` credits the indexed spelling —
without that, §6.6.5's observed-assertion lookup was gated out before it ever
looked. The category scored 7 / 14 before it (`wf` and `ws` both answering `0.0`).

Three symptoms, ONE root cause, and it is the SAME wrong substitution this
section's Julia half describes: `flatten._collect_model` read observed-ness from
`classification.inlined_unknowns` — the strict `y ~ f(…)` set §6.3.1 sanctions
for INLINING specifically — and used it as the classification, which §6.3.1
forbids ("it does not narrow the partition"). Julia's owner buckets made the same
substitution syntactically. Two bindings, one error, diagnosed independently. The
symptoms were:

1. an indexed-LHS array observed is **not readable by an assertion** — `wf` and
   `ws` answer `0.0` at every time rather than their field values;
2. an indexed LHS with a **PER-CELL** right-hand side (`aggregate{k}(w[k]) ~
   2*u[k]`, no `aggregate` on the right) is silently dropped —
   `RuntimeWarning: unrecognized algebraic equation … was not applied to the ODE
   RHS; any state it constrains stays frozen at its initial value`, and it does
   stay frozen;
3. an indexed-LHS observed feeding a **WHOLE-ARRAY** derivative (`D(u) ~ wf`)
   is dropped the same way, while `aggregate{k}(D(u[k])) ~ aggregate{k}(wf[k])`
   — the spelling this fixture uses — integrates.

Complete reproducer documents are in the body of PR #250, which introduced this
category.

The two normalizers agree on every document in the corpus and on this fixture,
and they must also agree at their recognition boundary, since that boundary is
where a document becomes accepted or silently mis-run. One difference was found
and closed: `distinct` is a BOOLEAN whose absence MEANS `false` ("Absent ⇒ false
(ordinary array-producing reduction), exactly as today" — `esm-schema.json`,
`ExpressionNode.distinct`), so only a TRUE `distinct` is a set-semantics shell
that computes rather than addresses. Julia tests `distinct !== true`; Python
tested the field's PRESENCE, so an LHS spelling `"distinct": false` — the very
same node — was declined and the observed answered `0.0`. A binding MUST read an
absent and a false `distinct` alike.

**TypeScript**, **Go** — rewrite-only ports with no simulator; no rows apply.


#### 5.36.2 The bare-index spelling: runs when the RHS binds the range, refused otherwise

A bare `index(V, k…) ~ rhs` runs exactly when the gather names `V` directly
(not through a further `index`), every subscript is a plain symbol, `rhs` is a
`faq` whose `output_idx` names those symbols in the same order, and the subscript
count equals `V`'s rank if `V` declares a `shape`. It then means `V ~ rhs`
(esm-spec §6.3.1). Any other bare-index equation with a subscript symbol, when it
is the only one defining an observed, MUST be **refused** with
`indexed_definition_unsupported_form` (esm-spec §9.6.6) — or, when a subscript is a symbol no `faq` binds (not the right-hand `faq`'s
`output_idx`, and not an enclosing one), with `unbound_index_symbol`, since the
document is then invalid (esm-spec §6.3.1):
every assertion reports **no actual** and is not passed, and the message carries
the code and **names the offending variable**. A best-effort answer is not
allowed, because each wrong answer here is plausible: filling the array from a
scalar RHS, or writing `V[k+1]`'s shifted window as though it were the whole
array, produces a number that looks like a result. Value-invention outputs (a
`distinct` producer) are materialized by their own engine and are outside this
rule.

**Gate.** The category holds six more fixtures, driven by the same three
per-binding runners:

* `fixtures/observed_bare_index_lhs.esm`, with the Julia-minted golden
  `golden/observed_bare_index_lhs.json` — the runnable form, on §5.36.1's
  numbers: `wb` is STATE-FREE, `wbs` is STATE-DEPENDENT, and `wn` declares NO
  `shape`, so its right-hand `faq` is the only thing that sizes it. `wn` is read
  through the shaped state `z` it drives (`D(z) = wn`) rather than asserted
  directly, because an inline assertion needs a declared axis to address and
  Rust reports an unshaped array observed as having no cells.
* `fixtures/observed_called_index_lhs.esm`, with the Julia-minted golden
  `golden/observed_called_index_lhs.json` — the same form with a call on the
  right, whose expansion is the `faq`, directly and through a second definition.
* `fixtures/refuse_scalar_rhs.esm` — `w_scalar[k] ~ 5.0`, whose `k` nothing
  binds: `unbound_index_symbol`.
* `fixtures/refuse_offset_subscript.esm` — `w_offset[k+1] ~ faq{k}(2*k)`.
* `fixtures/refuse_nested_index.esm` — `index(index(w_nested, j), k) ~ faq{k}(2*k)`,
  whose base name is `w_nested` but which addresses a cell of a cell; its `j` is
  bound by nothing, so it is `unbound_index_symbol`. Until the
  head check, Rust and Python RAN it (both answering as though the right-hand
  `faq` were the whole of `w_nested`) while Julia refused it with
  `E_TREEWALK_UNSUPPORTED_SHAPE` — a divergence window in the same class this
  section closes.
* `fixtures/refuse_called_other_symbol.esm` — a call whose expansion is a `faq`
  over `m`, for a subscript `k`: `unbound_index_symbol`, as written out.
* `fixtures/refuse_derivative_bare_subscript.esm` — `D(u[k]) ~ faq{k}(k)`. A
  derivative is not a bare-index definition, so the right-hand `output_idx`
  binds nothing on its left: `unbound_index_symbol`.
* `fixtures/refuse_index_of_derivative.esm` — `index(D(u), k) ~ faq{k}(k)` likewise requires
  `unbound_index_symbol`.

These refusal fixtures are listed under the manifest's `refusals` key, with
the required `diagnostic` and the variable the message must name. Each asserts
a value an inventing binding could plausibly produce, so only the outcome
separates a refusal from a wrong number.

Measured before this section: **Julia** refused all three fixtures, the runnable
one included, with `E_TREEWALK_UNSUPPORTED_SHAPE`; **Python** refused all three
with `Unresolved symbol`; **Rust** ran the runnable fixture correctly, answered
`6` for `w_offset[3]` (the right-hand array written unshifted), and failed inside
the integrator ("Exceeded maximum number of error test failures") on the scalar
right side. After it, all three run `observed_bare_index_lhs` 12 / 12 and refuse
both refusal fixtures with the code.

Where each binding does it — never in the flattened `equations`, which the
shared flatten corpus compares across all five bindings and where
`edge_enumeration_area_eff` records a bare-index LHS as authored:

* **Julia** — `_rewrite_bare_index_observed_lhs`, called from
  `_normalize_indexed_observed_lhs` (tree_walk/build_helpers.jl) at build;
* **Python** — `simulation_array._bare_index_definition_rhs`, as the array build
  splits the flattened equations into observed definitions and drivers;
* **Rust** — `check_bare_index_definition` (simulate_array/compile.rs), where the
  observed rules are built.

Each matches a subscript spelled as authored (`k`) or as flatten namespaces a
free symbol (`M.k`), since a `faq` binder is not namespaced.

The offset fixture is VALID: the right-hand `faq`'s `output_idx` binds the `k`
in `w_offset[k+1]` (esm-spec §6.3.1), so structural validation accepts the
document and the build refuses it with `indexed_definition_unsupported_form`.
`tests/valid/bare_index_offset_subscript.esm`, the same definition with no
inline test, pins that verdict in every binding's validation sweep.

For either indexed spelling, a statically sized dense frame starting at 1 in the
only equation that defines an array must have the same extents as that array. The
bare-index form gets this frame from the RHS `faq`. The shelled form gets it from the LHS `faq`.
If the extents disagree, the build refuses the definition with
`array_shape_mismatch`, naming the observed variable. The shared refusal
fixtures use a declared extent of 4 and a frame extent of 2.

#### 5.36.3 A definition in pieces

Several equations may define the cells of one observed array between them
(esm-spec §6.3.1, §4.9.4). Every executing binding MUST run them as the one array
they denote, and MUST refuse pieces that leave a cell unwritten or write one twice
with `equation_count_mismatch`, stepped ranges included. The left-hand sides a piece
may have, and the meaning of its right-hand side, are esm-spec §6.3.1's.

Each binding rewrites the equations once, before anything reads the array, so its
rule builders, recurrence detection and assertion readers see one whole-array
definition: `piecewise_definitions.jl`, `piecewise_definitions.py`,
`piecewise_definitions.rs` and the Lean adapter's `Pieces.lean`. Pieces that read
other cells of the array become one `faq` over it whose body chooses the piece by
the cell's index, which is then an ordinary recurrence (esm-spec §4.3.1.1). The
flattened `equations` keep the authored pieces. `validate()` MUST accept a piece
whose self-reads are earlier than the cell it writes, whatever symbol or offset its
left-hand side uses, and MUST refuse one that reads that cell or a later one with
`recurrence_not_wellfounded`.

**Gate.** The `split_definition_*` fixtures of
`tests/conformance/broadcast_alignment/`: values worked by hand in every executing
binding under both compilers, and in the Lean model for the state-free ones; the
`indexed_rhs_reads_cell*` fixtures there, whose right-hand arrays read the left-hand
side's symbol; the refusals `split_definition_gap`, `split_definition_overlap` and
`split_definition_stepped_overlap`; and the `indexed_lhs_*` cases of
`tests/conformance/recurrence/rejections.json`.

### 5.37 The §6.6.3 Assertion Predicate Itself (normative)

§5.20 pins what a binding does with a NON-FINITE actual. This category pins the
arithmetic: esm-spec §6.6.3's pass predicate as a **pure function of four
numbers**, with no integrator anywhere in the loop. The shared **data-only**
fixture lives in `tests/conformance/assertion_tolerance/`.

```
pass(actual, expected, rel, abs) =
      actual == expected
   OR ( actual and expected are both FINITE
        AND NOT (rel == 0 AND abs == 0)
        AND |actual − expected| ≤ max(abs, rel · max(|actual|, |expected|)) )
```

The **symmetric** scale `max(|actual|, |expected|)`, and the absence of an `ε`
floor on it, are what #193 settled after finding §6.6.3 stating the rule three
ways; all three executing bindings had implemented the symmetric form from the
start, so the settlement changed prose rather than behaviour. This category is
the gate on that settlement.

#### 5.37.1 Why a data-only category, and why no other shape works

Every other assertion category is a **simulation** category: it integrates a
document, produces an actual, and then compares it. That shape can only exercise
the predicate at the pairs an integrator happens to produce — and every one of
them sits in the `|actual| ≤ |expected|` region, where the symmetric bound
`rel·max(|a|,|e|)` and the `|expected|`-only bound `rel·|e|` **compute the same
number**. The two readings differ only on an *overshoot*, by a margin of order
`rel`. Nothing in the corpus reaches that seam, which is why 8031 corpus
assertions agreed unanimously (#193) while ~12 of the bindings' own fixture
harnesses were computing a different predicate from the bindings themselves
(#223) and no suite went red.

A shared **simulation** fixture cannot close this: it would need an integrator
that overshoots its expectation by a pinned margin, which the pinned-integrator
contract does not give. A data-only fixture does not have to *arrive* at a
discriminating pair — it states one:

| Case | `rel·max(\|a\|,\|e\|)` | `rel·\|e\|` | `abs + rel·\|e\|` |
|---|---|---|---|
| `a=1.6, e=1.0, rel=0.5, abs=0` | 0.8 → **PASS** | 0.5 → FAIL | 0.5 → FAIL |
| `a=1.5, e=1.0, rel=0.3, abs=0.3` | 0.45 → **FAIL** | 0.3 → FAIL | 0.6 → PASS |

#### 5.37.2 What is compared

Each in-scope binding feeds every golden case's `(actual, expected, rel, abs)`
to **the same predicate its own inline-test harnesses call** — Julia
`_check_assertion`, Python `_check_assertion`, Rust `check_assertion`,
TypeScript `checkAssertion` — and compares the returned boolean to the case's
`passed`. There is no tolerance on a verdict.

An adapter that re-derived the predicate locally would be testing itself, which
is the defect this category exists to close.

`±Inf` and `NaN` are not JSON-representable, so `actual` and `expected` are
**either a JSON number or one of exactly three strings** (`"+inf"`, `"-inf"`,
`"nan"`); an adapter meeting an unrecognised one MUST fail rather than skip.
§5.20 declines that encoding, on the ground that re-parsing strings would make
the golden's format the thing under test — sound there, because that category's
numbers are *outputs* a runner was supposed to produce, so a mis-parse would
look like a simulation divergence. Here they are **inputs**, over a closed
three-token vocabulary, and a mis-parse fails in the adapter before the
predicate is ever called.

#### 5.37.3 Non-vacuity

The golden is 22 pass / 21 fail, so a binding answering a constant fails. Beyond
that, `readings_discriminated` counts — per known WRONG reading of §6.6.3 — how
many cases change verdict under it, and
`scripts/gen-assertion-tolerance-golden.py` **asserts every count is nonzero**,
so the case list cannot quietly stop being able to see a defect:

| Wrong reading | Where it was found | Cases |
|---|---|---|
| scale by `\|expected\|` alone | 9 of the ~12 harnesses in #223 | 6 |
| `abs + rel·\|expected\|` (numpy `isclose`) | Rust `wildfire_simulation.rs`, `loaded_ic_bc_simulation.rs` — the form #193 flagged | 7 |
| an `ε` floor on the scale | 1e-12 in five Python harnesses, `f64::MIN_POSITIVE` in two Rust ones | 3 |
| no finiteness guard, plus "both non-finite ⇒ equal" | the three Rust `approximately_equal` harnesses | 7 |

Each discriminating PASS case is paired with a FAIL case in the same region
(`overshoot_inside_symmetric_bound` with `overshoot_outside_the_symmetric_bound`;
`max_not_sum_of_the_two_bounds` with `max_not_sum_control_that_still_passes`;
the two zero-expected cases with `tiny_actual_against_zero_expected_rescued_by_abs`),
so a binding cannot satisfy half the list by loosening or tightening everything.

The verdicts are **analytic** — computed from §6.6.3 written out longhand by the
generator, not read off any binding — so this is a *reference-comparing* fixture
(`tests/conformance/README.md`), not a cross-binding agreement.

#### 5.37.4 Gate

`bindings_required` is `["julia", "python", "rust", "typescript"]`:
**Julia** — `pkg/EarthSciAST.jl/test/conformance_assertion_tolerance_test.jl`;
**Python** — `pkg/earthsci-ast-py/tests/test_assertion_tolerance_conformance.py`;
**Rust** — `pkg/earthsci-ast-rs/tests/assertion_tolerance_conformance.rs`;
**TypeScript** — `pkg/earthsci-ast-ts/src/assertion-tolerance-conformance.test.ts`.

TypeScript is required here and `scope_excluded` from §5.20, and the difference
is the point: §5.20's contract runs through a simulator, which this binding does
not have; §5.37's is arithmetic, which it does. Its predicate lives in
`src/assertion-tolerance.ts` — in `src/`, not in the test file, because a
predicate defined inside its only caller is a predicate nothing can hold to a
contract, which is precisely how the ~12 copies drifted.

**Go** is `scope_excluded`: it has no assertion predicate anywhere — not in
production, not in its own tests — because it parses a `tests` block as data and
never compares an actual to an expectation. `Tolerance`'s doc comment in
`types.go` carries the rule so a future runner does not re-derive it.
`pkg/earthsci-ast-go/pkg/esm/assertion_tolerance_scope_test.go` asserts that
exclusion, checks the other four bindings really are required, and re-checks the
golden's non-vacuity — so giving Go a predicate goes RED there until Go is moved
into `bindings_required` with a real adapter. That is §5.20's pattern and its
reason: an exclusion is invisible by construction, so it has to be asserted
somewhere that goes red when it stops being true.

#### 5.37.5 What this category does not prove

That any runner actually **calls** the predicate. §5.20 is the end-to-end half:
it drives a document whose arithmetic overflows through each binding's real
inline-test runner and compares verdicts. Neither category subsumes the other —
§5.20 cannot state a discriminating overshoot, and §5.37 cannot prove the
function it tests is the one the runner reaches — and both are needed.


### 5.38 Compiled Right-Hand-Side Conformance (normative)

§5.9 governs the **interpreters'** agreement on a discretized RHS and a
trajectory. This section governs the **compiled backends**: the three emitters —
Julia's direct StableHLO emission through the Reactant extension, Rust's
XlaBuilder emission through the `xla` crate, and Python's `jax` compiler, which
traces a JAX program — must reproduce the **reference
interpreter's** right-hand side `f(u, p, t)` at fixed probe states, within a
written per-class tolerance. It is simultaneously the cross-binding gate for the
three interpreters themselves (Julia reference, Rust, Python), so it runs before
either compiled lane exists and grows into the compiled gate as they land.

Shared fixtures, probes, tolerance classes and exclusions live in
`tests/conformance/compiled_rhs/manifest.json`, driven by
`scripts/run-compiled-rhs-conformance.py`. The manifest is generated by
`scripts/gen_compiled_rhs_manifest.py`; the tier's contract (manifest schema,
adapter CLI, output JSON) is `tests/conformance/compiled_rhs/README.md`.

Go and TypeScript are **out of scope** — they implement only the rewrite half
(no `faq`/`makearray` evaluator, so no RHS hook to probe).

#### 5.38.1 What is compared

One quantity, and nothing else: the **right-hand side** `f(u, p, t)` at each
declared probe, keyed by bare column-major element name (`u[1]`, `u[i,j]`, a
scalar `s`; the model namespace stripped). Each probe fixes a complete flat state
vector — every element of the fixture's `state_order`, written **literally** in
the manifest — and a time `t`, so every binding and every engine evaluates the
identical input.

Each engine's output is gated against **two** references:

1. the committed **Julia-interpreter golden** (`golden/<id>.json`), which lies
   entirely outside every compiled path, and
2. the probe's **`analytic_rhs`** anchor, computed from the fixture's
   mathematics **without any binding** — an operator matrix `L u + b` for the
   pre-discretized fixtures, a closed form for the rest.

> ⛔ **Agreement is NUMERICAL, never structural.** Nothing in this tier inspects
> an emitted program. An emitted StableHLO module and an emitted XLA computation
> have no reason to match each other or to match anything, and a byte comparison
> on either MUST NOT be asserted. What is asserted is that the numbers land
> inside the band.

#### 5.38.2 The tolerance classes

Every fixture declares exactly one `tolerance_class`. A value passes when

```
|got − want| ≤ atol + rtol · |want|
```

| Class | rtol | atol | Applies to |
|---|---|---|---|
| `algebraic` | 1e-13 | 1e-300 | `+ − × ÷`, stencils, gathers — arithmetic whose reassociation is the only freedom |
| `transcendental` | 1e-12 | 1e-300 | `cos`, `sin`, `exp`, `log`, `sqrt`, `atan2`, `^` — a decade of slack for libm differences between a host libm and an XLA lowering |
| `reduction` | 1e-11 | `atol_scaled · maxᵢ|wantᵢ|` | sums and other folds, whose error grows with the summation order the emitter chooses |
| `float32` | 1e-5 | 1e-30 | binary32 results compared with a binary64 reference; this tier has no such fixture while §5.38.4 excludes them |
| `exact` | 0 | 0 | a fixture whose evaluation ORDER fixes every bit: a causal recurrence (§5.19.1) with no multiply, which an XLA-class backend may contract into a fused multiply-add, and no in-body reduction, which it may reassociate |

A zero band (`rtol = atol = 0`, the `exact` class) is **bit identity** rather
than the inequality above: the two values' binary64 encodings must be equal, so
`-0.0` does not match `+0.0`, and a NaN matches nothing — the wire spells a NaN
without its sign or payload, so no NaN can be shown to carry the reference's
bits. Every other class admits two NaNs, or the same infinity, as agreeing.

The `reduction` class's absolute floor is **scaled**, not fixed: `atol =
atol_scaled · maxᵢ|wantᵢ|` over the **whole probe vector**, with the scale taken
from the reference so it is the same number for every binding. A reduction
legitimately produces exact zeros beside large entries (a stencil interior that
cancels, a filtered `faq` row that sums to nothing), and a purely relative bound
on an exact zero is an impossible bound. `atol_scaled = 1e-14` on a probe whose
largest entry is 1e3 is an absolute floor of 1e-11.

A fixture MAY carry a tighter or looser bound than its class only with a written
reason in its manifest entry.

**The tolerance floor of a compiler.** Results of the `jax` compiler are never
compared for bit identity with another compiler's or with a golden. Wherever
this document, a manifest or an inline test asks for a band tighter than the
`algebraic` class, zero bands included, a runner compares `jax` at that class:
`|got − want| ≤ max(atol, 1e-300, 1e-13 · S)`, or the band asked for if that is
wider. `S` is the largest magnitude among the reference values of the same
field, so that a zero beside large entries is not held to an impossible bound.
Goldens and fixtures do not change: the floor is written once, in
`scripts/conformance_lib.py`, and applies to every tier that names a compiler.
A runner for a binding's own inline tests does not apply it; it uses the band
the document gives.

What the floor allows, and what it does not:

* One compiled program, run again on the same device with the same number of
  threads, returns the same bits.
* A quotient whose exact value is a binary64 number comes out as that number, so
  a `floor`, a comparison, an integer conversion or a subscript of it is right.
  The same holds in binary32 for a binary32 quotient.
* A function with a jump (`floor`, `ceil`, `sign`, a comparison) of an INEXACT
  argument can differ from another compiler's by the whole jump. A fused
  multiply-add can move `floor(x * 0.7 + 0.3)` across an integer. That is not a
  defect of the compiler; a fixture that needs one answer from every compiler
  puts its probes away from the jump, or on an argument that is exact.

XLA on CPU flushes subnormal floating-point values to zero, a property of all
three lanes that this tier accepts; integer results (counts, ranks, arg indices) are
therefore exact except where an input is subnormal.

#### 5.38.3 A refusal is a hard error, and a NAMED exclusion

A compiled engine that cannot lower a model completely **MUST refuse it** —
`{"status": "refused", "rule": …, "reason": …}` for that fixture — and MUST NOT
fall back to an interpreter, a partial lowering, or a host callback. A silent
fallback would make this tier report the interpreter agreeing with itself, which
is precisely the reading the outcome exists to prevent.

The runner then splits on the fixture's `compiled_required` list:

* a refusal from a binding the fixture **lists** → the gate **FAILS**;
* a refusal from a binding it does **not** list → reported as a **named
  exclusion**, with the binding, the fixture, the rule and the reason, in the
  report and on the console. It is never a pass and never a silent skip.

`compiled_required` is filled as coverage lands, and each name added is a one-way
ratchet. Python is listed on every fixture.

**This rule is not special to the compiled backends.** The compiled emitters
are two members of a closed vocabulary a caller names through `compiler`
(`API_SPEC.md` §5.8), and `esm-libraries-spec.md` §2.5.10 states the rule in
normative voice for every member: a compiler that cannot run a rule raises
`compiler_refused_rule` at construction, naming the compiler, the rule and the
reason, and MUST NOT fall back to a slower path. §5.44 applies the same
refusal / named-exclusion / required-ratchet split to the whole vocabulary over
whole trajectories. This section is the special case of it.

An engine that does not exist in a binding, or whose runtime is not configured on
the machine, is a third outcome: the adapter emits the whole-output form
`{"status": "unavailable", "reason": …}`. The runner prints the reason and skips
— but **only** for a binding listed in that engine's `bindings_optional`. An
unavailable engine in a `bindings_required` binding **FAILS**.

A fourth outcome is neither of those, and must not be confused with either: a
fixture the adapter could not evaluate **at all** — the load threw, the build
threw, the evaluation threw — is reported per-fixture as
`{"error": "<ExcType>: <message>"}`. It **FAILS** for any binding and any engine.
`compiled_required` does not excuse it, because unlike a refusal it says nothing
about what an engine can lower.

#### 5.38.4 The precision exclusion

A fixture that carries a `precision` node, or an `element_type` other than
`Float64`, is **excluded by name** in the manifest's `excluded` array with the
reason *"precision-changing; excluded until both compiled emitters lower it
(ruling 2026-09-13)"*. No emitter lowers a precision change today, and an
emitter that silently widened one to `Float64` would produce a **better** answer
than the reference — the hardest kind of wrong to notice, since it looks right
(the same failure §5.19.3a pins for the recurrence fold). The exclusion is a
ledger, not a licence: it shrinks as the emitters gain coverage, and an excluded
fixture never reports as passing.

Any other fixture the tier cannot carry is listed in the same array with its own
reason and what would have to change to include it.

#### 5.38.5 Shape

| Comparison | Shape (`tests/conformance/README.md`) |
|---|---|
| compiled engine vs golden | **reference-comparing** — the golden is the Julia *interpreter*, wholly outside every compiled path |
| any engine vs `analytic_rhs` | **reference-comparing** — an anchor computed independently of every binding |
| Rust / Python interpreter vs golden | **cross-binding-agreeing** |
| Julia interpreter vs golden | a regression check against its own committed output — which is why every fixture that *can* carry an `analytic_rhs` anchor MUST, and why `--self-test` gates the golden against those anchors on every run |

#### 5.38.6 Gate

`scripts/run-compiled-rhs-conformance.py --self-test` is the always-on regression
guard, and needs no live binding: it asserts the committed golden reproduces
every `analytic_rhs` anchor, and that the harness **rejects** a value moved 10x
its tolerance budget, a missing element, a missing probe, and a refusal from a
`compiled_required` binding — while **reporting** a refusal from a binding that
is not required as a named exclusion.

The producer modes run from `test-conformance.sh`: `--engine interpreter` for
Julia, Rust and Python (all three `bindings_required`), and `--engine compiled`
for Julia, Rust and Python (all `bindings_optional`, so an `unavailable` answer
skips **visibly** with its reason printed). `test-conformance.sh --jax-only`,
which the `python-jax` job of `.github/workflows/conformance-testing.yml` runs,
exists to measure Python's compiled leg, so there an `unavailable` fails. Any mismatch beyond tolerance,
any required-binding refusal, and any required-binding `unavailable` exits
non-zero.

### 5.39 Unsupported Constructs Are Refused, Not Dropped (normative)

**Decision pinned.** A continuous event (`continuous_events`), a discrete event
(`discrete_events`), an implicit equation (an LHS that is an expression rather
than an unknown, a time derivative of one, or `ic` of one) and Wiener noise (a
parameter whose `update.kind` is `wiener`, which makes the document an SDE) are
four constructs none of the three executing bindings' simulators runs: not
Julia's tree-walk evaluator, not Python's SymPy or NumPy pathways, not Rust's
array runtime.
Each of those evaluators MUST refuse a document carrying any
of them at BUILD with the esm-spec §9.6.6 diagnostic `unsupported_construct`,
and the message MUST name the construct and the evaluator. Before issues #264
and #356 most of them built the model without the construct: the event never
fired, the residual was never solved, and an inline test reported a number the
document does not describe. Before issue #475 Julia's tree-walk evaluator and
Python's pathways built a Wiener-noise document as an ODE, reading the noise as a
constant.

**Shape.** Golden-free. Sixteen refusal cases: one per construct per evaluator
path (scalar and array); an event of each kind owned by an inline SUBSYSTEM on
each path; an event of each kind on a REACTION SYSTEM; a continuous event on a
coupled two-model array document, which takes Rust's flattened route; and an
implicit equation spelled as a time derivative of
an expression (`D(a + b) ~ 3`), which credits no state and so is implicit, not a
derivative. The subsystem cases pin that the refusal applies at every nesting
depth, as does event collection in flattening (esm-libraries-spec §4.7.5).
One CONTROL: the array discrete-event document with its event removed,
which MUST still run and pass. The control is the non-vacuity anchor: a binding
that refused every array document would otherwise satisfy the refusal cases.

The manifest and fixtures live in `tests/conformance/unsupported_construct/`.
Each refusal case declares `evaluators`, a map from binding name to the
evaluator name expected in that binding's diagnostic. Python distinguishes
its scalar and array interpreters. Julia's tree-walk evaluator and Rust's
array runtime each serve both document shapes. Controls omit the map because
they exercise successful execution.

Adapters: `pkg/EarthSciAST.jl/test/unsupported_construct_conformance_test.jl`;
`pkg/earthsci-ast-py/tests/test_unsupported_construct_conformance.py`;
`pkg/earthsci-ast-rs/tests/unsupported_construct_conformance.rs`. Go and
TypeScript do not simulate; they only register the code.

**Out of scope.** Julia's ModelingToolkit path runs both kinds of event and
implicit equations, so it never raises the code. Since the `compiler` keyword landed (`API_SPEC.md` §5.8)
that path is not only the export: `esm_problem(file; compiler = :mtk)` builds
through it, so **`:mtk` is the compiler that RUNS what this category has the
others refuse** — **fourteen of this category's seventeen documents build and run
under it**, on the scalar path and the array path, on an inline subsystem, on a
coupled two-model document and on a reaction system alike. The event ones reach
the values their inline tests name by integrating; the implicit ones reach
theirs because `mtkcompile` solves the residual away into an observed equation,
leaving nothing to integrate. Of the other three,
`implicit_equation_as_the_derivative_of_an_expression` is refused BY NAME with
`compiler_refused_rule`: `D(a + b) ~ 3` is a time derivative of an EXPRESSION,
credits no state, and is an implicit equation spelled wrong rather than a
derivative — no compiler in any binding runs it, which is why that refusal
points at no other compiler and says how to rewrite the equation instead. The
two Wiener-noise documents are refused BY NAME with `compiler_refused_rule` as
well, naming the noise parameter: the lowering builds the ODE
`ModelingToolkit.System` and has no SDE form, so it would read the noise as a
constant, and no compiler in any binding integrates an SDE. All
seventeen are driven from this category's own manifest by
`pkg/EarthSciAST.jl/test/mtk/compiler_mtk_test.jl`, so a case added here is covered
there the day it lands. The refusals this category
gates are therefore refusals BY THE DEFAULT COMPILER: `:native` and
`:interpreter` share the tree-walk evaluator and raise `unsupported_construct`
exactly as before, and a document carrying an event or an implicit equation is
run by naming `:mtk`, not by a fallback. Running any of those on an ARRAY evaluator
is still future work in every binding; `:mtk` reaches the array fixtures through
its own symbolic lowering rather than through an array evaluator.
A caller that runs these constructs itself strips them instead (§5.57); the
refusals here are what an empty `strip` keeps.

### 5.40 An Out-of-Range Const-Array Gather Fails, on Every Axis and in Both Spellings (normative)

§5.5.5 makes `E_TREEWALK_CONSTARRAY_OOB` the default for a const-array gather
out of range. This category exercises inline and named `const` nodes and shaped
parameter broadcasts across the evaluating bindings through each binding's own
inline-test runner.

#### 5.40.1 Fixture

`tests/conformance/const_array_gather_bounds/` carries twelve one-assertion
documents, six per spelling: a 5-element table read in range, at index 0, and one
past the end; and a 3×2 table read in range, past the end of the first axis only
(`(4, 1)`), and past the end of the second axis only (`(1, 3)`). Each document
holds one assertion because the fault aborts the whole build or solve. The
manifest gives each case an `outcome`: `pass` with the `expected` value, or
`error` with the `error_code` the result's message must contain. An error case's
assertion expects `-1`, which no read of either table produces, so a binding that
returns a number cannot pass it by accident.

The two single-axis cases are the per-axis check. `(4, 1)` has a column-major
flattened offset inside the table, and `(1, 3)` has a row-major one, so a binding
that checks only the flattened offset reads a neighbouring element on at least one
of them, whichever layout it uses.

#### 5.40.2 Gate

Per-binding runners drive every fixture: **Julia** —
`pkg/EarthSciAST.jl/test/conformance_const_array_gather_bounds_test.jl`; **Python** —
`pkg/earthsci-ast-py/tests/test_const_array_gather_bounds_conformance.py`; **Rust** —
`pkg/earthsci-ast-rs/tests/const_array_gather_bounds_conformance.rs`.
`bindings_required` is `["julia", "python", "rust"]`. Go and TypeScript have no
evaluator for `index` and are `scope_excluded`; each asserts its own exclusion and
loads every fixture in `const_array_gather_bounds_scope_test.go` and
`const-array-gather-bounds-scope.test.ts`.

**What this category does not cover.** A document cannot declare a boundary
policy, so `periodic` and `clamp` stay pinned by the per-binding unit tests of
§5.5.5. Each binding's run-time gather paths (Julia's compile-once `_NK_CONST_GATHER`
arm, Rust's vectorized and taped lowering, Python's generated code) are pinned by
per-binding unit tests, because which path a document takes is an internal choice.


### 5.41 A Scalar Right-Hand Side on a Shaped Observed (normative)

esm-spec §4.3.4 replicates an operand along every result axis it does not
declare, and a scalar declares none. The same holds when the whole right-hand
side of an observed with a declared `shape` is a scalar: a literal
(`literal ~ 1.5`), a scalar parameter (`from_param ~ level`), or an expression
that EVALUATES to a scalar, such as an `ifelse` whose predicate is constant and
whose taken branch is scalar. The observed has every element of its declared
shape, each carrying that value, to test assertions and to the equations that
read it. The value's rank MUST NOT replace the declared shape.

Each executing binding lost the declared shape in its own place (issue #262):

- **Rust** stored the wholesale observed rule's scalar result as a 0-d array.
  An assertion found no field of the declared rank and reported
  `array state '<name>' has no cells in var_map`; a derivative reading the
  observed gathered from a scalar, and the solve failed at `t = 0` with
  `Exceeded maximum number of nonlinear solver failures`. The rule now carries
  the variable's declared extents, and the interpreter and the tape both fill
  them with a scalar result.
- **Python** stored any 0-d observed value as a scalar observed, so an assertion
  on `literal` or `from_param` reported the same missing-cells error. A shaped
  `ifelse` already came out as an array there.
- **Julia** refused every such document at build with
  `E_TREEWALK_UNSUPPORTED_SHAPE`: its elementwise array-observed fold admitted
  only an operator right-hand side from an allowlist that did not include
  `ifelse`, so a scalar right-hand side and any shaped `ifelse` observed were
  rejected. The fold now admits both, and selects its targets to a fixed point
  so that an observed which only ALIASES a folded one folds with it rather than
  being left behind carrying the referent's body.

#### 5.41.1 Gate

`tests/conformance/shaped_observed_scalar_broadcast/` holds the shared fixture
and the Julia-minted golden. The fixture writes the scalar as a literal, as a
parameter, and as a constant-predicate `ifelse` (`folded`, asserted pointwise and
under `min`/`max`, so a partially filled field fails); `kept` is the same
`ifelse` with the array branch taken, as a control; `state_folded` takes a
state-dependent scalar branch; `chain` ALIASES `literal`, so a binding that
fills only the observed written as a scalar and not the one that merely names
it is caught; and `u` integrates `literal + state_folded`, so the broadcast is
also read by the dynamics. The scalar branches are non-zero, so
a zero-filled field cannot pass, and `u`'s right-hand side is constant, so every
golden is integrator-independent.

Per-binding runners gate every assertion against BOTH the golden actual and the
fixture's own declared `expected`: **Julia** —
`pkg/EarthSciAST.jl/test/conformance_inline_golden_test.jl`;
**Python** —
`pkg/earthsci-ast-py/tests/test_shaped_observed_scalar_broadcast_conformance.py`;
**Rust** — `pkg/earthsci-ast-rs/tests/shaped_observed_scalar_broadcast_conformance.rs`.
`bindings_required` is `["julia", "python", "rust"]`; Go and TypeScript are
rewrite-only ports with no simulator and no inline-test runner, and are
`scope_excluded` in the manifest.

### 5.42 The Derivative Axis Is the Literal `t`, in Every Layer (normative)

esm-spec §4.2 ("The derivative axis") fixes the derivative axis to the
**literal** name `t`: a `D` whose `wrt` is `"t"`, or absent, is the structural
time derivative. *(Since 2.4.0.)* So is a `D` whose `wrt` names the document's
own `domain.independent_variable` (when that is declared and is not `"t"`): a
loader reads it at the wire boundary as the same node with `wrt: "t"`, so every
later layer still reads the literal rule, and an emitted document writes
`wrt: "t"`. A `D` whose `wrt` names anything else is read as `partial`, the
spatial derivative, a rewrite target. The axis `"t"` is never resolved against
`domain.independent_variable`.

The rule is stated here because it is the kind a binding applies unevenly. It is
asked in at least four places — classification (§6.3.1 system-kind derivation and
ODE-state membership), the dimensional rule (esm-spec §4.8), the equation-balance
check (esm-spec §4.9.4), and any differential-algebraic analysis a binding
performs — and each of those is written by a different pass at a different time.
A binding MUST answer it the same way in all of them, and SHOULD do so by routing
every such site through one accessor rather than re-deriving the default.

Two bindings did not. Rust's and Go's differential-algebraic layers resolved the
axis against `domain.independent_variable` while their classifiers compared
against the literal `t`. The two answers diverge exactly when a document renames
its independent variable, and the consequence is a binding contradicting itself:
on a document declaring `independent_variable: "time"` whose tendencies spell
`wrt: "t"` — the shape of `tests/conformance/output_derivation/fixtures/`
`{gridded,scalar_0d,shared_tail}.esm` — the classifier reported `ode` for a model
the differential-algebraic contract simultaneously refused with
`E_NONTRIVIAL_DAE`.

**Why literal and not "the independent variable".** §11.3 lets a document rename
its independent variable precisely so that `t` becomes an ordinary declarable
name. `tests/valid/independent_variable_renamed.esm` renames it to `s` and then
declares `t` as air temperature. `D` is only ever the time derivative, so in that
document `D(x, wrt: "t")` is still the derivative along `s`; whether a node is a
time derivative is answered from the node alone, with no lookup that a later layer
could do differently. A derivative along the declared variable `t` (the air
temperature) is written `partial(x, wrt: "t")`, a rewrite target like any other
spatial derivative. A model that genuinely differentiates along a
renamed independent variable may spell either `wrt: "t"` or that name: the
loader reads the second as the first, so both are the same time derivative and
no layer ever sees the renamed spelling.

**Pins.** Rust —
`pkg/earthsci-ast-rs/src/dae.rs::tests::the_derivative_axis_is_the_literal_t_not_the_independent_variable`;
**Go** — `pkg/earthsci-ast-go/pkg/esm/wrt_default_omitted_test.go::TestDerivativeAxisIsTheLiteralT`.
Each drives one document declaring a non-`t` independent variable through both
that binding's classifier and its differential-algebraic layer and requires the
two to agree, in all three spellings: `wrt` absent, `wrt: "t"`, and `wrt` naming
the declared independent variable — each of the three being the time
derivative. Julia, Python and TypeScript have no differential-algebraic layer;
their classifiers read the literal `t` and are pinned by
`tests/conformance/classification/fixtures/wrt_default_omitted.esm`. The
independent-variable spelling is pinned at load by
`tests/conformance/expression_templates/independent_variable_wrt/`
(`D(y, wrt: "s")` in a document whose independent variable is `s` emits as
`wrt: "t"`).

### 5.43 An Assertion's `time` Is When It Is Evaluated (normative)

esm-spec §6.6.3 defines an assertion's `time` as "Simulation time at which to
**evaluate** the assertion; must lie in `[time_span.start, time_span.end]`". It
constrains the value and it says *evaluate*, not *integrate to*. Two
consequences are pinned here, because two of the three executing bindings got
one or both wrong (issue #406):

1. **A document with nothing to integrate still honours `time`.** §6.3.1
   derives `system_kind: "nonlinear"` for a model with no time-derivative
   equation at all. Such a document is EVALUATED once rather than integrated —
   which is what `esm simulate` has always done for it — but "once" fixes the
   *number of solves*, not the *time*. An algebraic document is still a
   function of `t`: a diurnal solar-geometry component is a declination, an
   hour angle and a zenith cosine, every one of them algebraic in `t` and none
   of them constant. A runner that reports the whole span's assertions at
   `t = 0` answers a question the author did not ask.
2. **An observed that is a function of `t` reads the asserted time**, on a
   document that integrates as much as on one that does not. The trajectory is
   sampled at the assertion's time; the observed graph evaluated beside it must
   be too, or a model and its own closed form disagree.
3. **An asserted time outside the declared span is refused**, on a static
   document as much as on one that integrates. The same clause that says
   *evaluate* also says the time "must lie in `[time_span.start,
   time_span.end]`". An integrating run enforces that incidentally — nothing is
   saved past the span's end — but a static evaluation has no boundary of its
   own and would answer `t = 100` on a span of `[0, 1]` and report a pass. Each
   binding therefore restricts the static evaluation grid to the span (keeping
   its endpoints, so the refusal can name one), and the assertion is refused
   with `no saved state at t=… (nearest …)`.

Neither is a new rule. Python has implemented both since before this category
existed, which is what fixes the intended answer; Julia mints the goldens as
the reference binding.

#### 5.43.1 What each binding did

- **Rust** built the inline test with `Compile::Always`, which skips the
  `Backend::Static` selection `Compile::Auto` performs and hands a compiled
  right-hand side over an EMPTY state vector to diffsol. Every assertion past
  the span's start failed with `Exceeded maximum number of nonlinear solver
  failures (51) at time = 0` — a diagnostic naming the nonlinear solver rather
  than the real condition, on a document `esm simulate` evaluates without
  complaint. An assertion AT the start passed, because the integrator never has
  to step for it, which is how the defect survived a corpus whose static
  documents almost all assert at `time: 0`.
- **Julia** handed the same zero-length state vector to OrdinaryDiffEq, whose
  dense interpolant threw `BoundsError: attempt to access 0-element
  Vector{Float64} at index [1]`. Separately — and on documents that integrate
  perfectly well — its build-time cellwise evaluator bound the evaluator's time
  slot to the literal `0.0` at every call site, so a `t`-dependent observed
  read ZERO at every asserted time. That one is the quiet-wrong-answer half:
  the assertion reports a number, and the number is wrong.
- **Python** was correct on both counts.
- Rust's repair covers a SCALAR observed through the backend's own compiled
  graph and a SHAPED one by rebuilding that graph from the document, which is
  the same pair `esm simulate` uses (§5.43.7).
- **Go** and **TypeScript** cannot be affected. Neither ships an integrator
  (`pkg/earthsci-ast-ts/src/solver.ts` says so outright; the Go `Solver` type
  carries the §2.2 block and nothing that runs it) nor an inline-test runner —
  both validate `tests` without executing them — so neither has an execution
  path that could read an assertion's `time`. They are `scope_excluded` in the
  manifest, and patching them for this would be unreachable code.

#### 5.43.2 What is compared

Each in-scope binding runs the fixtures' inline tests through its official
inline-test runner (`run_inline_tests`) with the pinned integrator and compares
every assertion's ACTUAL against the Julia-minted golden, keyed by
`(test_id, assertion_idx)`.

| Band | rtol | atol |
|------|------|------|
| Assertion actual (vs golden) | 1e-9 | 1e-11 |

#### 5.43.3 Non-vacuity

`algebraic_time_dependence.esm` asserts `wave = amp·sin(omega·t)`, which is
**nonlinear** in `t`, so a binding evaluating at the wrong time cannot be
rescaled onto the right answer; `phase = omega·t` is asserted at the span's
start as well, the one time a runner that ignores `time` also gets right; and
`level = amp` is a time-INVARIANT control, so the category does not merely
demand a non-zero reading. A second test drives the same three through
`parameter_overrides`, pinning that overrides bind before the single
evaluation. `time_dependent_observed_on_an_ode.esm` pairs the observed
`drive = rate·t` with the state `x` that integrates `rate`, and asserts their
difference `gap` at two times: it is zero only when both halves are read at
ONE time, so reading the observed at the start of the span is caught by a
wrong number rather than by an error.

#### 5.43.4 `system_kind` is not the selector

Issue #406 also reported that adding `"system_kind": "nonlinear"` to the failing
document changed nothing. That is correct behaviour, not a second defect.
esm-spec §6.3.1 makes the field a **declaration of something the equations
already determine**: "A binding uses the derivation when the field is absent,
and reports `system_kind_mismatch` when a present field contradicts it." The
field is therefore validated, never dispatched on — a contradicting declaration
is rejected (Python's `structural_checks` reports `system_kind_mismatch` on an
algebraic model declaring `"ode"`) — and the runtime path is chosen by the
derivation, which is a function of the equations alone. The Rust runner pins the
byte-identical outcome with and without the declaration.

#### 5.43.5 The span is the boundary of the static evaluation

`algebraic_time_dependence.esm` asserts only inside its span, so the third
consequence above is pinned by a per-binding regression rather than by a shared
fixture: the same `y = a·t` document on a span of `[0, 1]`, asserted at
`t = 100`, at `t = -5` and at `t = 1`. The first two must report `no saved
state`, the third must answer `2`. Python has always behaved this way, because
it samples the trajectory over the span and matches an assertion against that
grid; Julia and Rust evaluate the observed graph directly, so each filters its
evaluation grid to the span. Without the filter both answered the out-of-span
assertions and reported a PASS, which is this category's own failure mode
reached one road further on.

#### 5.43.6 `t` inside a §6.6.5 `reference` is REFUSED (normative)

An analytic `reference` is evaluated by each binding's BUILD-TIME cellwise
evaluator (`evaluate_cellwise`), which takes the model's parameters and the
asserted field's dimension names and has no simulation time. esm-spec §6.6.5
names exactly those two, and `t` is neither — but the evaluator's time slot
holds `0.0` rather than erroring, so a reference that mentions `t` used to read
zero and report a plausible wrong number in **all three** executing bindings at
once. Measured before the change: Julia, Python and Rust all answered
`Linf_error` against `reference: 1.0*t` at `t = 2` with `2`, not `0`. It was
uniform, so it was never a divergence — it was the same quiet-wrong-answer
shape as issue #406, on the other side of the comparison.

**All three bindings now reject it**, with one sentence, byte-identical
(`REFERENCE_MENTIONS_TIME` in Rust and Python, `_REFERENCE_MENTIONS_TIME` in
Julia):

> inline `reference` mentions `t`, which esm-spec §6.6.5 does not admit: a
> reference's free variables are the field's dimension names, and its other
> names are the model's parameters. A reference is evaluated at build time,
> where the independent variable has no value, so `t` would silently read 0
> rather than the asserted time.

The check is FREE mention: a `faq` that rebinds `t` as its own loop symbol is
untouched, and so is a field whose declared `shape` names an index set called
`t` — there `t` IS a dimension name, §6.6.5 admits it, and it binds to the
cell's 1-based position like any other. This is a behaviour change: a document
that wrote a time-dependent reference used to report a number and now fails.
That is intended — the number it reported was the expression at the start of
the span, whatever time was asserted.

#### 5.43.7 A state-free document with a SHAPED observed

The first consequence above holds for a document whose observeds are shaped, not
only for one whose observeds are scalar, and the two are not the same code path
in every binding. Under `Compile::Always` — which the Rust inline-test runner
uses so that a construct no evaluator supports is still refused at build time —
a SHAPED state-free document takes the ARRAY runtime, which carries no scalar
observed graph, so the backend-level static evaluation does not serve it. Before
this was closed, Rust reported `Exceeded maximum number of nonlinear solver
failures (51) at time = 0` on a three-cell `g[i] = a·t·i` with no differential
equations, at every asserted time, where Python and Julia both answered `20` at
`t = 5` and `0` at `t = 0`; the same document with the time dependence removed
(`g[i] = a·i`) failed identically, so it was the whole state-free array shape
and not the clock. `esm simulate` handled both all along, through
`Compile::Auto`'s `Backend::Static` selection.

Rust now answers such a document the way `esm simulate` does: from the fields a
BUILD materializes. When the problem it built has nothing to integrate, and
`solve` has refused it, the runner reads `observed_field` off the build it
already has. If that build carried NO fields, which a document ingesting
`data_sources` does not, a strict compiler (`native`, `xla`) next evaluates the
observeds of the problem's OWN compiled model over its empty state — the tape —
because the alternative is a pipeline build through the reference evaluator,
which is the route such a compiler refuses (esm-libraries-spec §2.5.10). Only
then does the runner build the document once more with the build pipeline on,
under the compiler the caller named. A retry that fails changes nothing — `solve`'s own
diagnostic stands — because it is an attempt to answer more and never a new
way to fail. `Compile::Always` is kept throughout, so a construct no
evaluator supports is still refused at build time in the §9.6.6 vocabulary.

**The retry is a LAST RESORT, not a preference** (issue #432). It was first
written to fire ahead of `solve`, on the strength of the built problem alone,
and to hand its fields back in place of whatever the ordinary path would have
produced. That is a silent substitution: the build materializes its fields once,
at `tspan.0`, through a different evaluator from the one the array runtime runs,
so three documents the runtime had been answering correctly began reporting a
`min` reduction's identity element (`+inf`) for a search that found a level and
a tendency wrong in its sixth digit — and every test in the suite paid for a
second whole-document build besides, which is what stopped the suite
finishing. A runner reaches for a second opinion when it has NO answer; it does
not prefer one to an answer it already has. The condition is therefore `solve`
having failed on a problem with nothing to integrate, which is exactly the dead
end issue #406 described and nothing wider.

The build materializes those fields ONCE, at `tspan.0`. That single value is
the answer at every asserted time for an observed that is not a function of
`t`, and only at the start of the span for one that is. An assertion on a
`t`-dependent observed at any other time is therefore REFUSED **by name**:

> 'g' is a function of `t`, and this document has nothing to integrate: its
> fields were materialized once, at t = 0, so this test's assertion on it at
> t = 5 cannot be answered. Assert it at t = 0, or give the model a
> differential equation so the observed is carried along a trajectory
> (esm-spec §6.6.3; issue #406)

The refusal is the TEST's, not the assertion's — a test that mixes an
out-of-reach assertion with an in-reach one is refused whole — and it is what
keeps this case from becoming the outcome issue #406 is about: a field read at
the start of the span, reported as the answer somewhere else. Julia and Python
need none of this, because both re-evaluate the observed body per cell at the
sampled time; the remaining gap between them and Rust is that one refusal, and
it names itself.

#### 5.43.8 A SCALAR observed read from inside an aggregate

The fields a build materializes are only an answer if they are right, and one
class of them was not. Rust's build pipeline evaluates a document's observeds in
dependency order, feeding each result back into the namespace the next one is
evaluated against. A SCALAR observed was fed back as a rank-1, one-cell array,
which the evaluator reads as a one-cell FIELD rather than as a scalar — so any
`faq` body that read one collapsed its term to `NaN`. The visible outcome
depended on the reducer and hid the cause in both directions: a `+` reduction
answered `NaN`, and a `min` reduction answered `+inf`, because IEEE-754 `min`
drops a NaN operand and the accumulator came back at the identity it started
from. An unreduced identity is indistinguishable from a reduction over zero
iterations, so a search over 44 levels reported the same number an empty range
would (issue #432, symptom 1).

This was never a divergence — Julia and Python re-evaluate an observed's body
per cell and never round-trip a scalar through an array namespace — and it
predates the static-evaluation work: `esm simulate` reported it too, on the same
documents, before PR #412 gave the inline-test runner the same seam. Rust now
keeps a scalar observed at rank zero in the evaluation namespace and publishes it
as the one-element vector `observed_field` has always returned. Pinned by
`tests/valid/faq/min_reduction_static_shaped_document.esm`, whose `min` search
must answer the level it found and whose `+` companion must answer a count.

That fixture is a `tests/valid/` corpus document, so every binding parses,
validates and round-trips it — but only a binding that RUNS it checks the two
numbers the defect got wrong, and parsing a document that answers `inf` is
indistinguishable from parsing one that answers `3`. It is therefore listed in
this category's manifest as `min_reduction_static_shaped_document`, referenced
in place at `../../valid/faq/…` rather than copied under `fixtures/` so that
the corpus document and the gated one cannot drift apart (the same in-place
reference `pde_simulation_pipeline` uses for its two `tests/valid/`
documents). The entry brings the third executing binding onto the fixture:
before it, Rust gated these values in
`static_evaluation_assertions_conformance.rs` and Python through the
`tests/valid/faq/*.esm` sweep in `test_faq_conformance.py`, and no Julia test
read the fixture at all — `faq_conformance_test.jl` is a hardcoded roster with
no directory sweep. All seven actuals are finite by construction, which is the
whole of what issue #432 was about.

#### 5.43.9 Gate

`tests/conformance/static_evaluation_assertions/` holds the shared fixtures and
the Julia-minted goldens. Per-binding runners gate every assertion actual
against them: **Julia** —
`pkg/EarthSciAST.jl/test/conformance_static_evaluation_assertions_test.jl`;
**Python** —
`pkg/earthsci-ast-py/tests/test_static_evaluation_assertions_conformance.py`;
**Rust** —
`pkg/earthsci-ast-rs/tests/static_evaluation_assertions_conformance.rs`.
`bindings_required` is `["julia", "python", "rust"]`. Go and TypeScript are
`scope_excluded`: neither ships an integrator or an inline-test runner, so
neither has an execution path that could read an assertion's `time` or evaluate
a reduction, and adding a fixture to this manifest obligates only the three.

### 5.44 Compiler Agreement (normative)

§5.38 governs one right-hand side at fixed probe states. This section governs
the **whole run**: every compiler a binding offers (`API_SPEC.md` §5.8's closed
vocabulary — `interpreter`, `native`, `xla`, `mtk`, `sympy`, `jax`) must reproduce the
**`interpreter` trajectory** of the same document within a written tolerance, or
say by name that it refuses it. Nothing else in the harness compares two
compilers of the SAME binding, which is where a strict `native` default can go
wrong without any cross-binding disagreement to reveal it.

The contract — manifest schema, adapter CLI, outcomes, tolerance rule, stage
names — is `tests/conformance/compiler_agreement/README.md`. Fixtures, per-
fixture tolerances and the requirement ledger live in
`tests/conformance/compiler_agreement/manifest.json`, driven by
`scripts/run-compiler-agreement-conformance.py`.

Go and TypeScript are **out of scope**: neither has a Problem type, so neither
has a compiler to name (`API_SPEC.md` §3, capability profiles).

**What answers today.** Julia, Rust and Python each answer for `interpreter` and
`native` on all eight fixtures with no refusals and are `bindings_required` for both;
Python is required for `sympy`, which runs the two scalar fixtures and refuses the
six array ones by name. **Julia is required for `mtk`** as of 2026-09-22 — it runs
the six fixtures of that date, the array fixtures included, because their stencils are already
`arrayop` over an index set and carry no continuous spatial dimension for that
compiler to refuse. It refuses by name the two lifted fixtures added on
2026-10-30, whose `makearray` region values are themselves arrays (it fills a
region with one scalar). The rest of what `mtk` refuses is not exercised by these
fixtures: a document fed by loaded data, one with a continuous spatial dimension,
a geometry operator, and a time derivative of an expression. **Rust is `bindings_required`
for `xla` as of 2026-09-22**: `esm_problem(…, compiler = Xla)` emits the model's
tape as an XLA computation and solves on the compiled right-hand side, and all
six fixtures agree with the golden with no refusals. That entry carries a BUILD
condition — `xla` needs the crate's non-default `xla` feature and a separately
fetched `xla_extension` — so "required" means a build that has both must answer,
and a stage that runs this compiler owes them. **Julia answers for `xla` and
stays `bindings_optional` for it**: `esm_problem(…; compiler = :xla)` reaches the
direct StableHLO emitter and reproduces all six fixtures against the golden and
against their anchors with no refusals, but no stage runs the Julia `xla`
producer with its Reactant-bearing environment instantiated (see below), and
`bindings_required` would make an `unavailable` red for a reason that says
nothing about the compiler. Julia crosses on the same one-way ratchet once such a
stage exists. **Python is `bindings_required` for `jax`** and runs all eight
fixtures with no refusals. That entry carries an INSTALLATION condition — the
`jax` extra, Python 3.12 or newer and JAX's 64-bit mode — which the stage that
runs this compiler owes it. The one shape `xla` refuses by name in Julia — a document binding
LIVE FORCING BUFFERS, whose device re-sync is not wired to the refresh callback
yet — is carried in the tier README's status rather than here, because no
fixture in the tier binds one and it is therefore a coverage note, not a
measured exclusion.

#### 5.44.1 What is compared

A **trajectory**: the state rows at the fixture's `saveat` times, plus the
observed fields the fixture names, keyed by bare column-major element name with
the model namespace stripped — the same spelling §5.38.1 and the PDE-simulation
tier use. Not a right-hand side, and not an emitted program: agreement here is
numerical, exactly as §5.38.1 requires, and a binding MUST NOT assert anything
structural about what a compiler produced.

The reference is the **Julia `interpreter` trajectory**, committed as
`golden/<id>.json`, one file per fixture. It is the same reference §5.38 uses
and for the same reason: the interpreter lies outside every compiled and
vectorized path, so a compiled path that agrees with it has been checked against
something it does not share code with. Where a fixture already carries an
analytic trajectory anchor in the tier it comes from, that anchor is carried
along and gated too, so the golden itself is held to something outside every
binding.

Fixtures are **referenced by path**, not authored here: the existing simulation
tiers (`pde_simulation`, `pde_simulation_pipeline` — which is where the
loaded-IC/BC document lives — the `pde_inline_*` categories, `simulate_faq`,
`geometry`, `recurrence`) and the `tests/valid` documents that carry an inline
`tests` block are where they live. A tier whose subject is the
compiler must not also be the place a document's physics is decided.

#### 5.44.2 Tolerance

Every fixture carries a `tolerance` object in the manifest, and it is
authoritative. It is filled one of two ways, and the manifest entry records
which:

1. **Copied**, for a fixture the `pde_simulation` tier also carries: that tier's
   trajectory-versus-golden bounds. They are written per fixture here even
   though `pde_simulation` carries them tier-wide, so that a later change to
   either tier cannot silently move the other's gate.
2. **Derived**, for every other fixture, from §5.38.2's first four classes with the
   integration tolerance added, scaled by the **integration safety factor** `F`:

   ```
   rtol = rtol_class + F · reltol_integration
   atol = atol_class + F · abstol_integration
   |got − want| ≤ atol + rtol · |want|
   ```

   where `reltol_integration` / `abstol_integration` are the tolerances the
   fixture's entry tells the adapter to pass to `solve`. For the `reduction`
   class the class floor is scaled as §5.38.2 defines it —
   `atol_class = atol_scaled · maxᵢ|wantᵢ|` over the saved row, taken from the
   reference — and `F ·` the integration floor is added to that. Carrying the
   integration tolerance at all is the difference from §5.38: a trajectory
   carries the integrator's own error on top of the arithmetic's, and a band
   that ignored it would fail every binding for a defect none of them has.

**The integration safety factor.** `F` is stated per fixture as
`tolerance.integration_factor` on a `derived` block and is **100** where a
block omits it. It exists because a solver's `reltol` / `abstol` bound its
**local** error per step, while the value compared here carries the accumulated
**global** error, which exceeds the local tolerance by an integrator-dependent
factor that no integrator undertakes to bound. A band equal to the local
tolerance therefore requires every binding's integrator to beat a promise it
never made, and reports the difference between two CORRECT integrators as a
disagreement — which is not what this section asks, since the question is
whether COMPILERS agree, not whether two integrators do. A factor of 100 on
`1e-10` is still roughly six orders of magnitude below any compiler-level
defect, so the band remains far tighter than the failures it exists to catch.

`F` multiplies the **integration term only**. The class term — the arithmetic,
which is the thing under test — is never scaled by it, so the gate on what this
section gates is unchanged. A **copied** band (case 1) takes no factor, because
that tier measured its bounds as trajectory bounds already; and an **anchor**
(below) takes none either, its band being the fixture's own statement about the
physics rather than this section's about the arithmetic. An `integration_factor`
below 1 is a manifest error: it would tighten the band back under the
integrator's own local tolerance.

A fixture MAY carry a tighter or looser bound only with a written reason in its
entry, the same rule §5.38.2 sets.

#### 5.44.3 Outcomes and gate

Per fixture per compiler, an adapter answers exactly one of:

| Outcome | Meaning |
|---|---|
| `ok` | a trajectory, compared against the golden |
| `mismatch` | a trajectory outside the band — the runner's verdict, not the adapter's |
| `refused` | this compiler cannot run this document; carries the `rule` and the `reason`, the shape `compiler_refused_rule` names |
| `unavailable` | this compiler does not exist in this binding, or its runtime is not configured here; carries the `reason` |
| `error` | the load, the build or the run threw |

The gate:

* a **mismatch** is RED, for every compiler and every binding;
* an **`interpreter` refusal** is always RED — the interpreter is complete over
  the evaluable core by `esm-libraries-spec.md` §2.5.10, so a refusal there is
  a defect, not coverage;
* a **`native` refusal** from Julia or Rust is always RED, whatever the
  fixture's `required` map says. `native` covers the whole evaluable core and
  refuses by name only the constructs outside its scope (`API_SPEC.md` §5.8:
  events, implicit equations, SDE noise, a spatial operator with no
  discretization rule), and no fixture of this tier carries one; neither
  binding may list `native` on `bindings_optional`, which the manifest
  validator rejects. Python is exempt from this rule: its `native` refusal is
  governed by the `required` map like the specialty compilers' below;
* a **refusal from `xla`, `mtk`, `sympy` or `jax`** is a **named exclusion** — reported
  with the binding, the compiler, the fixture, the rule and the reason, in the
  report and on the console, and green for now. It is never a pass and never a
  silent skip. The manifest's per-fixture `required` map (binding → the
  compilers that MUST run it) flips it to RED as coverage lands, a one-way
  ratchet exactly as §5.38.3's `compiled_required` is. For `jax` the map names
  every fixture, so any `jax` refusal is RED here: that compiler is meant to
  cover what `native` covers, not some documents only;
* an **`unavailable`** compiler is reported with its reason and skipped, but
  only for a binding the manifest lists in that compiler's `bindings_optional`;
  an unavailable compiler in a `bindings_required` binding is RED. Availability
  and refusal are two ledgers — `bindings_required` says a binding must be able
  to ANSWER for a compiler, `required` says that compiler must be able to run
  THIS document — and merging them would make a coverage gap indistinguishable
  from a missing runtime;
* an **`error`** is RED for any binding and any compiler. Unlike a refusal it
  says nothing about what a compiler can run, so `required` does not excuse it.

This is §5.38.3's split, generalized from the compiled backends to every
member of the vocabulary. The named-exclusion list is the coverage backlog of
`xla`, `mtk` and `sympy`, and this tier is where it is read; `native`, `jax` and
the interpreter have none.

#### 5.44.4 Shape

| Comparison | Shape (`tests/conformance/README.md`) |
|---|---|
| any compiler vs the golden | **reference-comparing** — the golden is the Julia `interpreter`, which shares no code with the compiled or vectorized tiers it gates |
| any compiler vs a carried analytic anchor | **reference-comparing** — computed outside every binding |
| Julia `interpreter` vs the golden | a regression check against its own committed output, which is why a fixture that can carry an anchor must |
| Rust / Python `interpreter` vs the golden | **cross-binding-agreeing** |

#### 5.44.5 Gate wiring

`scripts/run-compiler-agreement-conformance.py --self-test` is the always-on
guard and needs no live binding: the committed goldens reproduce every carried
anchor, and the harness rejects a value moved outside its band, a missing
element, a missing save time, an `interpreter` or `native` refusal, and a
refusal from a `required` binding — while reporting an unrequired refusal from
another compiler as a named exclusion.

The producer stages in `scripts/test-conformance.sh` are one per binding per
compiler, named `compiler-agreement <compiler> producer (<binding>)`:
`interpreter` and `native` for Julia, Rust and Python; `xla` for Rust and
Julia; `mtk` for Julia; `sympy` and `jax` for Python.

**Not every stage runs in the DEFAULT run of that script, and which ones do not
is a rule rather than a gap.** `test-conformance.sh` with no options is what a
plain checkout runs, and a compiler whose runtime a plain checkout does not have
would answer `unavailable` there — which for a `bindings_required` binding is
RED. Such a compiler is gated instead by
`scripts/test-conformance.sh --compiler-agreement-only <compiler>`, which runs
the harness self-test and that compiler's producer stages and nothing else,
taking the bindings to run from the ledger's `bindings_required` plus
`bindings_optional` so that the option cannot drift from the manifest. A binding
that is only `bindings_optional` for the compiler and whose toolchain is absent
on that runner skips visibly; a `bindings_required` one still fails. A compiler
gated that way MUST be gated at the same frequency as the default run — a
separate workflow, not a rarer one — and that workflow provides the runtime
first. Today:

| Compiler | Where it is gated |
|---|---|
| `interpreter`, `native` | the default run of `scripts/test-conformance.sh`, which `.github/workflows/conformance-testing.yml` divides among the bindings' jobs (§6.1) |
| `mtk` | `.github/workflows/mtk-compiler.yml`, same triggers as the conformance workflow, with its own Julia depot cache keyed on `pkg/EarthSciAST.jl/scripts/compiler_agreement_mtk_env/Project.toml` |
| `xla` | the `rust-xla` job of `.github/workflows/xla-backends.yml`, after it fetches the `xla_extension` release and exports `XLA_EXTENSION_DIR`. Julia is `bindings_optional` there; its producer needs `pkg/EarthSciAST.jl/scripts/compiler_agreement_reactant_env`, and runs meanwhile as `python3 scripts/run-compiler-agreement-conformance.py --bindings julia --compiler xla` |
| `sympy` | not yet wired |
| `jax` | the `python-jax` job of `.github/workflows/conformance-testing.yml`, which installs the Python package with its `jax` extra, turns on JAX's 64-bit mode and runs `scripts/test-conformance.sh --jax-only`: this tier, the compiled leg of §5.38 and every tier of §5.45, under `jax`, and the Python `interpreter` stage of §5.45 that §5.45.6 compares it with |

A compiler that needs a package the other stages do not gets its own adapter
ENVIRONMENT as well as its own workflow: a dependency left in a shared adapter
project is resolved and precompiled by every stage that activates that project,
however few of them name the compiler. `mtk`'s ModelingToolkit and
OrdinaryDiffEqNonlinearSolve therefore live in
`scripts/compiler_agreement_mtk_env`, which the Julia adapter activates for
`--compiler mtk` alone, and `xla`'s Reactant in
`scripts/compiler_agreement_reactant_env`, for `--compiler xla` alone, while
every other Julia stage of this tier and of §5.45 activates the slim
`scripts/compiler_agreement_env`.

Adapters are discovered the way §5.38's are, through
`EARTHSCI_COMPILER_AGREEMENT_ADAPTER_<BINDING>`:

| Binding | Adapter |
|---|---|
| Julia (reference) | `pkg/EarthSciAST.jl/scripts/compiler_agreement_adapter.jl` |
| Rust | `pkg/earthsci-ast-rs/src/bin/earthsci-compiler-agreement-adapter-rust.rs`, feature `conformance-adapters` — plus `xla` when, and only when, `--compiler xla` is requested and `XLA_EXTENSION_DIR` is set, which the runner adds to the adapter command (the one place that choice is made) |
| Python | `pkg/earthsci-ast-py/src/earthsci_ast/cli/compiler_agreement_adapter.py` |

**Every problem-building stage NAMES its compiler.** A stage that calls
`esm_problem` with no compiler runs whatever the library default happens to be, so a change to that default silently changes what the
stage measures — while its goldens still say what it measured before. Every such
stage's adapter therefore takes the compiler as an argument and every stage
passes one explicitly. Which value is the stage's own to state:

* `native` wherever the stage's fixtures are in its scope. This is the ordinary
  case, and it is the stronger one: the stage keeps exercising the compiled
  tiers its goldens were minted from, and additionally asserts that none of its
  fixtures refuses.
* `interpreter` (or `mtk`) for a stage whose fixtures carry a construct outside
  `native`'s scope — events, implicit equations, SDE noise (`API_SPEC.md`
  §5.8) — with the reason written where the stage names it. Naming another
  compiler there keeps that stage measuring what it is for; it is never a way to
  route around an in-scope `native` refusal, which is a defect to fix.

Either way the compiler is an argument and never an inheritance. Without that,
the whole harness goes red for reasons unrelated to what each stage tests.

#### 5.44.6 The native coverage ledger

This tier's `required` maps hold six fixtures to a trajectory. The **native
coverage ledger** (`tests/conformance/native_coverage/`, contract in its
`README.md`) holds the whole corpus to something weaker and wider: wherever the
`interpreter` BUILDS a document, `native` builds it too, unless the document
carries a construct outside `native`'s scope and is named in the ledger with
that refusal's code. The corpus is every `.esm` under `tests/` plus every `.esm`
in EarthSciML/EarthSciModels; a census builds each through `esm_problem` under
both compilers in Julia (`pkg/EarthSciAST.jl/scripts/compiler_census.jl`) and in
Rust (`pkg/earthsci-ast-rs/examples/compiler_census.rs`). A document under an
`invalid/` directory, or a definition or coupling library with no model of its
own, is never listed. Where a census also calls the built problem's right-hand
side (Julia's does), a build whose call throws does not count as building.

Each binding's ledger (`julia.json`, `rust.json`) lists every document the
interpreter builds and native does not, with native's code, the refused rule
and the reason, keyed by document. An entry may only carry an out-of-scope code
(`unsupported_construct` or `unlowered_operator`, `API_SPEC.md` §5.8); any other
entry is RED, because `native` is required for every document the interpreter
builds and the ledger excuses nothing in scope. Both ledgers are empty, and
each one's count may only fall. `scripts/native-coverage.py check` compares a
census against it and is RED on an entry with an in-scope code; on a document
native newly refuses; on a ledgered document native now builds, until the entry is removed; on an entry
that stopped being a gap in any other way; on an entry whose code drifted; and
on a census missing a corpus document. A document the census timed out on is
inconclusive, since finishing inside the wall clock depends on the machine's
load: the check reports it and leaves it out of the comparison, so it is never a
new refusal and a ledger entry for it is neither confirmed nor stale. A build
whose process died (a crash, an out-of-memory kill, an abort) is not
inconclusive: it fails the same way on every run, so it counts as that compiler
not building the document, and under native it is a gap like any refusal. Regenerating a ledger may drop
entries and never add one, except for a first measurement.

`scripts/native-coverage.py self-test` drives every one of those arms on
synthetic records and validates both committed ledgers; it is the
`native-coverage self-test` stage of `scripts/test-conformance.sh`. The census
runs weekly, and on demand, in `.github/workflows/native-coverage.yml`, which
checks EarthSciModels out beside this repository; `scripts/native-coverage.sbatch`
runs the same census on a Slurm node.

### 5.45 Inline-Test Conformance Tiers (normative)

§5.38 governs one right-hand side at fixed probe states; §5.44 governs a whole
RUN, compared as a state trajectory keyed by bare column-major element name.
This section governs the third shape, and it is the one most SEMANTICS fixtures
need: a **document that carries its own `tests` block** (esm-spec §6.6), run
through each binding's OWN inline-test runner under a NAMED compiler.

The difference from §5.44 is not stylistic. A §6.6.5 `coords` assertion, a
`reduce` assertion and an assertion on an OBSERVED each name something that is
not a state element, so §5.44's trajectory comparison cannot carry them as
anchors — and those are most of what a semantics fixture asserts. Delegating the
assertion to each binding's §6.6 runner is also what makes the comparison
meaningful, because that runner is part of what is under test.

The contract — manifest schema, adapter CLI, outcomes, golden format, stage
names — is each tier's own `README.md`. The runner is
`scripts/run-inline-tests-conformance.py`, and a manifest it drives declares
`"runner": "inline_tests"`.

Go and TypeScript are **out of scope** for every tier of this family: neither
has a simulator or an inline-test runner, so neither can drive one
(`API_SPEC.md` §3, capability profiles). That is an exclusion from the
CATEGORY, never from the rule the category gates.

#### 5.45.1 What is compared, and why it is two things

Per assertion, an adapter reports **both** `passed` — its binding's own §6.6.3
verdict — and `actual`, the reduction value that verdict was reached on. The
runner gates both:

* `actual` is gated against the **document's authored `expected`**, at the
  assertion's resolved §6.6.4 band, by the RUNNER's own application of the
  §6.6.3 predicate — and the binding's `passed` must agree with that verdict.
  The document is the oracle, it is outside every binding, and it travels with
  the physics it is about; the runner checking it itself is what keeps a
  binding whose predicate is wrong from vouching for its own number, which for
  a fixture with no golden would otherwise be the whole gate.
* `actual` is gated against **`golden/<id>.json`**, the reference's number for
  the same assertion, at the tier's own band.

Neither alone is enough. An assertion whose declared band is loose enough to
admit two different answers PASSES for two bindings that disagree; the golden is
what makes the disagreement visible. And a golden alone says only that a number
did not move — it is the authored `expected` that says the number was right in
the first place, which is why the always-on self-test holds every committed
golden to the document's own expectation before any binding runs.

Nothing here inspects an emitted program. Agreement is numerical, exactly as
§5.38.1 requires.

#### 5.45.2 The reference

The reference is an **`interpreter`**: Julia's, or that of the executable Lean
model of this specification (`formal/`) where the manifest's
`reference_binding` is `lean`. A fixture may name its own `reference_binding`,
so a tier can have both. `--write-golden` mints only the goldens of the
fixtures whose reference is the binding it is given, and refuses any other
compiler. Lean is the reference where it computes the value exactly or with the
document's own once-rounded operations; a document that integrates in time, or
whose values come from a platform's math library, keeps the Julia interpreter.
Lean is held to its own goldens bit for bit (`scripts/formal-audit.py
fixtures`). The Julia interpreter is the same reference
§5.38 and §5.44 use and for the same reason: the interpreter is complete over
the evaluable core (`esm-libraries-spec.md` §2.5.10) and shares no code with the
compiled or vectorized tiers it gates, so a compiled path that reproduces it has
been checked against something it does not share code with.

A golden carries its provenance (`reference_binding`, `reference_compiler`) and
one entry per `(test_id, assertion_idx)`. The self-test rejects a golden whose
key set does not match the document's, which is what keeps a golden from
silently surviving an edit to the fixture it is about.

`--write-golden` mints only from an assertion the reference itself PASSED with a
finite `actual`, or from one the manifest declares (§5.45.7) whose declared
value and verdict the reference gave. If any other assertion of any fixture
failed, or carries a `null` or non-finite `actual`, it names each one and writes
NO golden at all, so a broken reference run cannot half-replace the committed
set. A committed golden whose `actual` is neither a finite number nor the
declared value is a gated failure of the fixture that reads it, never a crash of
the runner.

**When the reference itself refuses a fixture** there is no reference actual to
mint, and the fixture's `golden` is `null`. That is a statement, not an
omission, so it is written down: the manifest MUST carry a
`golden_absent_reason`, AND a `named_exclusions` entry naming the REFERENCE
binding — if the reference can run the document, there is no excuse for not
minting from it. Such a fixture is still gated: the bindings that DO run it are
held to the document's authored `expected`, which is an oracle outside every
binding. What it loses is the cross-compiler drift check, and that returns the
moment the reference gains the rule and the golden can be minted.

An analytic trajectory fixture can state an independent `authored_oracle`
instead of a numerical golden. Its manifest gives the source of the reference
values and sets `golden: null`. Every required adapter is scored against the
fixture's `expected` values and tolerances, including the Julia interpreter.

#### 5.45.3 Outcomes and gate

Per fixture, per binding, per compiler, an adapter answers exactly one of:

| Outcome | Meaning |
|---|---|
| assertions | a list of `{test_id, assertion_idx, variable, passed, actual, message}` |
| `refused` | this compiler cannot evaluate this document; carries the `code` it declined with and the `reason` |
| `unavailable` | this compiler does not exist in this binding, or its runtime is not configured here; the WHOLE output, because it is a fact about the binding rather than about a document |
| `error` | the load, the build or the run threw something that names no coded diagnostic |

**A refusal has two shapes and both are refusals.** One is thrown out of the
build. The other is a run in which EVERY assertion failed carrying ONE coded
diagnostic — an operator with no evaluation rule declines at EVALUATION rather
than at build, and reporting that as "every number is wrong" would file a
refusal in the same bucket as a numeric defect. An adapter therefore classifies
a whole-fixture, single-code failure as `refused`, and a message naming NO code
can never reach that classification: a wrong answer must never become a green
named exclusion.

The gate:

* a **failed assertion** is RED, for every compiler and every binding, unless
  the manifest declares that it fails and on which value (§5.45.7) — on the
  BINDING's own verdict, and on the runner's own §6.6.3 verdict over the
  reported `actual`. A binding that reports `passed` on a value outside the
  document's band is RED, and so is a `passed` that is not a JSON boolean or an
  `actual` that is not a number. Nothing weakens an assertion to make a binding
  pass;
* a value **outside the golden band** is RED even where the assertion passed;
* a **refusal** is a **named exclusion** — reported with the binding, the
  compiler, the fixture and the code, in the report and on the console, and
  green — only where the fixture's `named_exclusions` ledger names that
  `(binding, compiler)` AND the code matches. The ledger cannot excuse an
  in-scope Julia or Rust `native` refusal: there a `native` exclusion must carry
  `unsupported_construct` or `unlowered_operator` (`API_SPEC.md` §5.8), or
  exclude the interpreter as well — the binding then runs the document under no
  compiler, which is not a `native` gap — and anything else is a manifest error.
  Python is exempt: a Python `native` exclusion may carry any code, but its
  `native` gap must still be a named exclusion. The `jax` compiler is required
  wherever it can run the document at all, and what it cannot is listed below.
  An unnamed refusal, or one whose code has drifted from the ledger, is RED. It
  is never a pass and never a silent skip;
* an **`unavailable`** is RED for a binding the manifest lists in
  `bindings_required`, and a reported skip otherwise. It is only ever the WHOLE
  output: a binding's inline-test runner catches a build failure per assertion,
  so an adapter asks whether the compiler is available before running any
  fixture, and a fixture whose every assertion failed on `compiler_unavailable`
  alone also ends the run as `unavailable`. A PER-FIXTURE refusal carrying
  `compiler_unavailable` is a broken adapter and RED, whatever the ledger says,
  and a `named_exclusions` entry recording that code is a manifest error;
* an **`error`** is RED unconditionally: unlike a refusal it says nothing about
  what a compiler can run, so no ledger excuses it.

**The two ledgers are never merged.** `bindings_required` says a binding must be
able to ANSWER at all; a fixture's `required` map (binding → the compilers that
must run THIS document) says which compilers must not refuse it. Each
`bindings_required` binding's `required` list MUST name `native`, unless a
named exclusion of `native` that the gate above admits leaves it out (for
Python, any named exclusion of `native`); the self-test rejects a manifest
that does not. Merging the two ledgers would make
a coverage gap indistinguishable from a missing runtime. A fixture
that both REQUIRES and EXCLUDES the same `(binding, compiler)` is a manifest
error the self-test rejects, because it says two things at once.

**A fault fixture** carries `expected_fault` (a `code`, and `binding_codes` for
a binding that spells it otherwise) and no golden: its conforming outcome is the
refusal. A compiler its `required` map names passes only by declining with that
code, and an answer to its assertions, the authored one included, is RED. A
named exclusion there records a compiler that does NOT give the fault, and what
it does instead: the `code` it declines with or, where there is none, an
`outcome` that is `evaluated` (an assertion has a value) or `uncoded_failure`
(every assertion failed with neither a value nor a code). Anything but the
recorded one is RED. An exclusion whose compiler gives the fault is stale.

An exclusion that no longer excludes anything — the binding ran the fixture
cleanly — is reported as a **stale-exclusion note**, not a failure. Failing the
binding that got better is the one way a ratchet can run backwards. The `jax`
compiler is the exception: its list of exclusions is meant to become empty, so
an exclusion under `jax` that no longer excludes anything is RED until it is
removed.

A fixture's `jax_assertion_exclusions` leaves single assertions out of the
`jax` comparison: a map from the variable an assertion reads to the reason. The
rest of the fixture is still required. The runner reports each excluded
assertion by test ID and index, fails one that passes, and fails an exclusion
that matches no assertion. The assertions listed today are the calendar
instants whose fraction of a second is subnormal, in `datetime_templates`; the
CPU flushes them to zero (esm-spec §4.2 "Accuracy").

A manifest's `scope_excluded` gives, for a binding, either a reason, which
leaves the binding out of the tier, or an object with `compilers` and `reason`,
which leaves out those compilers alone. A fixture must not require a pair that
is left out, and naming one on the command line is an error.

The optional Lean interpreter can score the scalar part of a fixture through
`lean_assertion_exclusions`. This manifest field maps assertion variable names
to reasons for excluding them from the Lean interpreter's coverage; the bare
name of an array covers every assertion on one of its elements. The runner
reports every such assertion by test ID and index. The complete fixture still
runs through the ordinary binding adapters with the same golden.

#### 5.45.4 The tiers of this family

| Tier | What it gates |
|---|---|
| `broadcast_alignment` | esm-spec §4.3.4 name-based operand alignment in an array-level equation, its ANONYMOUS-shape boundary, and the one-operand `broadcast` node |
| `declared_shape_cover` | esm-spec §6.3 and §11.4.3: a right-hand side covers its unknown's declared shape, aligned by index-set name or repeated along a singleton, or is refused; an initial condition sets cells of it; and §4.3.1's distinct output symbols |
| `scalar_operator_semantics` | what each scalar operator of esm-spec §4.2's evaluable core COMPUTES, its NaN, infinite and signed-zero results included |
| `assertion_nonfinite` | esm-spec §6.6.3's verdict on an `actual` that is NaN or an infinity (§5.20) |
| `analytic_trajectories` | Scalar trajectory samples, conservation expressions and endpoint inequalities for first-order decay, reversible kinetics, autocatalysis and the stiff Robertson benchmark through `t = 4e4` (esm-spec §6.6.3). |
| `analytic_trajectory_endpoints` | The conserved mass and near-equilibrium state of the stiff Robertson benchmark at `t = 4e10`, in Julia and Python. |
| `faq_pointwise_filter` | a `faq` `filter` on a node with no contracted index: each output cell is one combination, and a false predicate makes it the semiring's 0̄ (esm-schema `filter`) |
| `faq_stepped_ranges` | a `faq` range written `[start, step, stop]` (esm-spec §4.3.1): the values its symbol takes in the body, a filter, a gather, a nested `faq`, a join key and a derivative's indexed left-hand side, and the `1..n` numbering of an output axis over it |
| `recurrence` | a causal self-reference along one index axis (esm-spec §4.3.1.1): the ordered sweep's values at zero tolerance, under every compiler each fixture's `required` map names (§5.19) |
| `value_invention_geometry` | build-time value invention (a `distinct` producer over a ragged set, an `argmin` definition assignment, a bin-key candidate set) and polygon overlap areas (the `lib/geometry.esm` overlap-area definitions over unequal rings) feeding a right-hand side, every producer input a constant factor held in the document (esm-spec §4.2) |
| `array_expression_forms` | esm-spec §4.3.5 `index` over a `reshape` / `transpose` / `concat` (an element of the operand at other subscripts), a positional §4.3.4 `broadcast` of anonymous operands, a §6.3.1 arrayed definition of an observed whose shape was never declared, and the §4.3.2 `makearray` extent (`1 … max stop` over the non-empty regions: a first region starting at 2 leaves an uncovered 0 at position 1, and an empty region's bound does not grow the array), and the zero a state or a computed array reads outside its extent (§5.5.5) |
| `bool_and_or_reductions` | §5.6.1 scalar (rank-0) `bool_and_or` reductions: a crisp OR over the admitted terms, 0 when none is non-zero, under every compiler |
| `runtime_gather_rounding` | a gather at a subscript known only at run time (esm-spec §4.3.3): the nearest integer with a half rounded away from zero (Rust's `f64::round`), and a non-finite subscript outside the array, where a state gather reads its zero ghost |
| `native_model_shapes` | the shapes the downstream models need from `native`: computed and data-dependent subscripts, reversed / offset / clamped / mod-floor subscripts into const arrays, a rank-0 `faq` nested in an array `faq`, an `ifelse` with a scalar condition and branches of different shapes, an out-of-range const subscript no cell takes, an initial condition gathered from a const array, a `join` keyed on a computed observed (§5.5.8), an overlap-gated `faq`, and `polygon_intersection_area` in a `faq`; each as a state-free document and as one a right-hand side reads |
| `interp_templates` | the pure-AST `searchsorted` / `linear` / `bilinear` definitions of `lib/interp.esm` (esm-spec §9.7.1), each applied to the scenarios of `tests/closed_functions/interp/<fn>/expected.json`: the expanded definition reproduces the scenario's pinned `binary64` result at tolerance 0, under every compiler |
| `template_array_args` | a `lib/interp.esm` definition applied with an array bound to a scalar-role parameter (esm-spec §9.6.11): elementwise over the array's index sets, a level column replicated over a 3-D field, `bilinear` with one and with both coordinates arrays; every element equals the scalar definition's result at tolerance 0, under every compiler |
| `datetime_templates` | the nine pure-AST calendar definitions of `lib/calendar.esm` (esm-spec §9.7.1), each applied to the scenarios of `tests/closed_functions/datetime/<fn>/expected.json` inside the definitions' domain `|t| < 2^52` s: the expanded definition reproduces the scenario's pinned `binary64` result at tolerance 0, under every compiler |
| `relational_templates` | the pure-AST `argmin` / `argmax` definitions of `lib/relational.esm` (esm-spec §4.2, §9.7.1): on ties, signed zeros, infinities and NaN candidates the expanded definition returns the smallest index attaining the extremum, or the first NaN index, at tolerance 0, and the nearest-generator document integrates to its golden, under every compiler; `rewrites/` holds the `pair_key` / `edge_key` / `rank_of` / `rank_of_set` / `argmin_where` documents, which Python, Julia and Rust check against `rewrites/golden/<id>.json` |
| `geometry_templates` | the pure-AST convex overlap-area definitions of `lib/geometry.esm` (esm-spec §8.6.1, §9.7.1): `overlap_area_planar` applied inside a `faq` over cell pairs, and behind the overlap join gate, gives the exact planar areas of identical, adjacent, corner-touching, nested, partially overlapping, clockwise and repeated-vertex-padded cells at tolerance 0; `overlap_area_spherical` over unit-vector stacks built with `lonlat_to_unit` gives Girard's-theorem areas of a meridian fan within the §5.8.2 band, under every compiler |
| `build_refusals` | documents a simulating binding declines, each with the coded diagnostic the manifest's `expected_fault` names (§5.45.3): an unlowered operator nothing reads, an observed cycle, an array-valued `bool_and_or` reduction, a gather or a scalar operator with the wrong number of operands, a state with no starting value, a join key that selects nothing, a declaration its equation contradicts |

Each tier's `README.md` is its contract and records what did NOT move into it.
The `interp_templates` and `datetime_templates` documents hold only the
scenarios a JSON literal can write; the full scenario sets, NaN queries and
out-of-domain instants included, are evaluated against esm-spec §9.8 by the
Python, Julia and Rust harnesses that `tests/closed_functions/README.md` names.
A tier is added by writing that README, a manifest with `"runner":
"inline_tests"`, its fixtures, its goldens, and one stage per binding per
compiler in `scripts/test-conformance.sh`.

**A tier covers the documents in its manifest and no variant of them.** A
binding's own test that loads a fixture, edits it in memory and builds the
result tests a different document, whatever the fixture's stages say. Such a
variant is covered only once it is a fixture of its own.

#### 5.45.5 Gate wiring

`scripts/run-inline-tests-conformance.py --manifest <m> --self-test` is the
always-on guard and needs no live binding: it validates the manifest and both
ledgers, holds every committed golden to the DOCUMENT's own expectation at each
assertion's resolved band, and asserts the harness rejects a value moved off its
band, a missing assertion, an assertion the binding itself failed, an error, an
unnamed refusal and a refusal whose code drifted — while reporting a ledgered
refusal as a named exclusion. It also asserts the runner's own §6.6.3 verdict
(the predicate on esm-spec §6.6.3's worked examples, a `passed` on a value off
the document's band, a non-boolean `passed`, a boolean, `null` or non-finite
`actual`, and an exact `{rel: 0, abs: 0}` band) with and without a golden; that a
malformed golden is a failure rather than a crash; that `--write-golden` refuses
a failed, `null` or non-finite reference assertion by name; that each value a
manifest can declare (§5.45.7) is accepted where it is declared and every other
one rejected, by the gate and by `--write-golden`; and that
`unavailable` is RED only where required while a per-fixture
`compiler_unavailable` is rejected. For the build properties (§5.45.6) it asserts
that each one's failure, and each way of not reporting it, is RED unless the
manifest excludes that property by name; that a build with no recorded lowering
is reported and not RED; and that every committed lowering snapshot is
well-formed.

The producer stages in `scripts/test-conformance.sh` are one per tier per
binding per compiler, named `inline-tests <tier> <compiler> producer
(<binding>)`. Adapters are discovered the way §5.38's and §5.44's are, through
`EARTHSCI_INLINE_TESTS_ADAPTER_<BINDING>`:

| Binding | Adapter |
|---|---|
| Julia (reference) | `pkg/EarthSciAST.jl/scripts/inline_tests_adapter.jl` |
| Rust | `pkg/earthsci-ast-rs/src/bin/earthsci-inline-tests-adapter-rust.rs`, feature `conformance-adapters` |
| Python | `pkg/earthsci-ast-py/src/earthsci_ast/cli/inline_tests_adapter.py` |

**An adapter MAY take several tiers in one launch**: `--manifest <m> --output
<o>` repeated, each `--output` belonging to the `--manifest` before it, all under
the one `--compiler`. Each pair writes exactly the output a launch on that
manifest alone would. The runner's `--adapter-output <o>` then grades such a
file instead of launching the adapter, with `--reference-output <o>` naming the
same binding's `interpreter` output where §5.45.6 compares the two, so the gate
on every tier is unchanged:
a tier whose output is missing or malformed fails as `no_output` /
`invalid_output`, exactly as a single launch's would. The Julia stages take
every tier in one launch, because nearly all of a Julia launch is
compiling the build-and-solve path on first call. The Rust and Python adapters
take one pair, and their stages launch per tier. Every stage keeps its adapter's
outputs, so a binding's `interpreter` stage runs before the stages that are
compared with it.

**Every stage NAMES its compiler**, on §5.44.5's terms and for §5.44.5's reason:
`--compiler` is required by the runner and by every adapter, and a run that
omits it is a configuration error rather than a run under whatever the library
default happens to be.

#### 5.45.6 The build properties (normative)

§5.45.1 gates the values a document asserts. This section gates the BUILD those
values were read from. An assertion samples what its document names, at the times
it names, so a right-hand side can be wrong in an element no assertion reads,
differ between two compilers inside a loose band, or allocate on every call, and
leave every assertion green. Each property below is generic: it holds for every
fixture of every tier of this family with nothing written in the document.

**The build.** For each of the fixture's `tests` entries, the build is the
Problem that test's assertions are read from: the whole document, coupled and
flattened, built by the binding's public whole-model entry point (`esm_problem`,
`API_SPEC.md` §5.8) under the named compiler, over the test's `time_span`, with
its `initial_conditions` and `parameter_overrides`. An adapter MUST check that
build and not a second one made for the purpose, unless its inline-test runner
builds through another entry point; then it builds the Problem as well and
checks that.

**The right-hand side.** `f(u, p, t)` of that build with `u` the Problem's
initial state, `p` its parameters and `t` the span's start, evaluated once
before the run is integrated: every state element by its flattened element name,
the same string in every binding. The adapter hands an in-place right-hand side
an output filled with NaN, so an element it leaves unwritten is reported as NaN,
never as 0. A right-hand side that clears or creates its own output (Rust's and
Python's do) reports its own value for every element, and which of them an
equation derives is not visible from outside it.

| Property | What holds |
|---|---|
| `whole_model_rhs` | the build succeeds and its right-hand side evaluates, for every test the document declares |
| `rhs_agreement` | that right-hand side has the same state elements as the same binding's `interpreter`'s, and every element agrees within the tier's class of §5.38.2 |
| `rhs_zero_allocation` | a call of the in-place right-hand side allocates no heap memory once warm: the least of five calls after three |
| `lowering_snapshot` | the compiled form the build chose is the one the binding's reviewed snapshot records, where it records one for that build |

`rhs_agreement` is §5.44's question, whether two compilers of one binding agree,
asked of every inline fixture at the one state where no integrator stands
between the compilers and the number. §5.44 still owns the trajectory. The band
is therefore §5.38.2's class alone, without §5.44.2's integration term: the
manifest's `tolerances.rhs_class`, and `algebraic` where it names none. The
reference is the same binding's interpreter in the same stage, so the property
needs no golden, and two bindings are compared through §5.45.1's goldens as
before.

**Where each property applies.** To every compiler the fixture's `required` map
names for the binding, so there is no second ledger of requirements. A compiler
the map leaves out is reported as `not_required`:

| Property | Compilers | Bindings gated |
|---|---|---|
| `whole_model_rhs` | every required one | Julia, Rust, Python |
| `rhs_agreement` | every required one but `interpreter`, where `interpreter` is required too | Julia, Rust, Python |
| `rhs_zero_allocation` | `native` | Julia, Rust |
| `lowering_snapshot` | `native` | Julia, Rust |

A binding is gated from the day its adapter reports `builds`; the runner's
`PROPERTIES` table holds the same list, and the report names each property a
binding is not gated on. `rhs_zero_allocation` is a property of the `native`
builds of Julia and Rust, measured in the adapter's own process by counting the
bytes a call requests: Julia's runtime counts them, and the Rust adapter binary
installs a counting allocator. Python's right-hand side returns a new array from
every call, so the property cannot hold there and is not measured.

**What an adapter reports.** Beside `assertions`, a fixture's entry carries
`builds`, one row per test: `{test_id, rhs}` with `rhs` a map from element
name to number (a non-finite one in §5.45.7's spelling), `allocated_bytes` where
the adapter measures it, and `lowering` where the binding has a snapshot. A build it
could not evaluate is the row `{test_id, error}`. The adapter grades nothing and
reads no exclusion.

**The lowering snapshot.** The other properties say a compiled right-hand side is
right; this one says which compiled form it took: the tier each rule landed on
and the tiers that declined it, how many kernels of which shape the build made,
which rewrites fired, what was folded. A change that sends a fused contraction
back to an unrolled one leaves every value alone and is visible here. The
summary is each binding's own, in the vocabulary of its public compiler report,
and is never compared between bindings. It also holds the form of an observed
that is compiled when an assertion reads it, so an adapter whose binding does
that (Julia's) takes the summary once the test's assertions have been read:

| Binding | Summary |
|---|---|
| Julia | `Internal.lowering_summary`: `rules`, `counts`, `structure`, `kernels`, `passes`, `parameters` |
| Rust | `EsmProblem::compiler_report`: `rules`, `fusion`, `passes` |

A summary MUST be a function of the document and the compiler alone: the same on
every platform, at every thread count and on every supported release of the
language. It holds names, counts and closed vocabularies, and no address, time,
byte size, hash order or free text.

The snapshot is `lowering/<binding>.json` beside the tier's manifest. Per
fixture it lists the distinct summaries, each with the tests whose build has it.

* A build the snapshot records has to have the recorded form.
* A build it does not record (no file, no entry for the fixture, or an entry
  that does not name the test) is reported as `unrecorded`, which is neither a
  pass nor a failure. It still has to report its form.
* A record of no build the property gates (a fixture or test that is gone, is a
  fault or a refusal, does not require `native`, or is in a tier that
  scope-excludes the binding) is `stale` and fails nothing.

The report counts all three for each binding and, where the last two are not
zero, names the command below. Adding, renaming or removing a fixture therefore
needs no regeneration.

A snapshot is not an oracle. It says that the compiled form did not change
unnoticed, not that the form is the right one. A difference fails with a diff of
the fixture's entry. A deliberate change is accepted by regenerating the
binding's snapshots, `./scripts/test-conformance.sh --write-lowering <binding>`,
and committing the result with the change that caused it, so that the pull
request shows the new form beside its cause and a reviewer accepts both. The
command records every build and drops every stale record, and with the last one
the file. It writes nothing for a tier where a build could not be described.

**Never a silent skip.** A missing `builds`, a missing test, a missing or
malformed value, and an `error` row are each a FAILURE of every property that
needed them. Three outcomes are not failures, and the report counts each
separately so that neither reads as evidence:

* a fixture the compiler declines has no build. Its properties are reported as
  `refused`; whether the refusal conforms is §5.45.3's question, already gated;
* a document with no state has a right-hand side of zero elements, over which
  the properties hold trivially. What such a document computes is its observeds,
  which §5.45.1 already gates against the interpreter's golden;
* a build with no recorded lowering is `unrecorded` under `lowering_snapshot`.

**Exclusions.** A fixture that cannot satisfy a property is excluded from it by
name, in the convention of `named_exclusions`: its optional
`property_exclusions` array holds `{property, binding, compilers, reason}`. The
reason says either why the property cannot apply to the document or which defect
makes it fail. An exclusion covers the one property it names, is printed with
its reason on every run, never changes what the assertions are held to, and is a
manifest error where that property does not gate that binding and compiler. One
whose property now holds is a stale-exclusion note, as in §5.45.3.

#### 5.45.7 NaN, infinities and signed zeros (normative)

An assertion whose answer is NaN, an infinity, or a zero of one particular sign
is stated in the manifest, because neither the document nor an ordinary golden
can state it: a document writes a finite `expected`, no band can be drawn around
a non-finite value, and §6.6.3 holds `-0.0` equal to `0.0`.

**The spelling.** In an adapter's report, a golden and a manifest alike, a
non-finite value is one of the strings `"NaN"`, `"Infinity"` and `"-Infinity"`;
no other string is a number, and the bare tokens `NaN` and `Infinity` are not
JSON. A zero is the JSON number `0.0` or `-0.0`. An adapter MUST report every
`actual`, and every right-hand-side value of §5.45.6, in this spelling, with a
zero's sign as computed.

**The declaration.** A fixture's optional `cases` array holds one entry per such
assertion, `{test_id, assertion_idx, variable, actual, passed}` with an optional
`note`:

| Field | Meaning |
|---|---|
| `actual` | the value every binding computes. A `"NaN"` is matched by any NaN, an infinity by the same infinity, a zero by a zero of the same sign, and a finite non-zero value within the tier's golden band |
| `passed` | the verdict esm-spec §6.6.3 gives that value against the document's `expected`, which every binding must report. It is `false` for every non-finite value |

The value is therefore the author's statement, outside every binding, as the
document's `expected` is for an ordinary assertion. A reference run never
introduces one: an undeclared non-finite `actual` still fails the gate and still
stops `--write-golden` (§5.45.2), and a declared one is minted only when the
reference gave exactly the declared value and verdict. The golden then holds the
declared value, and the self-test holds the golden to the declaration.

A case is a manifest error when it names no assertion of the document or the
wrong variable, when its `passed` is not the verdict §6.6.3 gives, when a zero
is written without its sign (`0`), or when it declares a passing assertion on a
finite non-zero value, which an ordinary golden already carries. A finite value
that the document's `expected` must fail on is declared the same way
(`assertion_nonfinite` has one). An assertion with no case is graded as §5.45.1
states, and a zero's sign is then free.

**Writing such a fixture.** The document's `expected` for a non-finite value is a
placeholder, conventionally `0.0`, and the assertion fails in every binding's own
report. Where the value should also be read by the right-hand side, a state
whose tendency counts the values that are as declared turns the same facts into
one ordinary assertion.

### 5.46 A Data-Fed Parameter Nothing Bound: Its Default, or Missing Data (normative)

A **data-fed parameter** is one whose `update` is `{kind: "data", source: …,
from: {file_variable: …}}` (esm-spec §5.4, §8.5). From esm 1.0.0 that parameter
IS the loaded field: a data source is not a component and has no coupling edge.

**The rule.** When a binding builds a document and a data-fed parameter has
**nothing bound to it** — no provider object for it, no array loaded for it, and
no caller-supplied `p` value for it:

- a declared `default` is the parameter's value (esm-spec §6.3; user ruling
  2026-09-29), and the build succeeds;
- with no `default`, the parameter is missing data (esm-spec §10.10), and the
  build MUST FAIL at construction with `E_TREEWALK_MISSING_DATA`, naming the
  parameter and the data source that feeds it. It MUST NOT bind the parameter
  from zero or from a NaN sentinel (the missing-data tier, `tests/conformance/missing_data/`,
  pins the shaped and scalar forms).

This binds `esm_problem`, `build_evaluator` and `run_inline_tests` alike, and the
answer is a document contract: it MUST be identical under `compiler=native` and
`compiler=interpreter`. Whether a compiler can lower a read of the forcing
channel is a separate question, answered by `compiler_refused_rule`.

**The `p` escape hatch is required to keep working.** A caller who passes an
explicit `p` value for the parameter HAS bound it. That is how a data-fed
document is run offline, and how its inline tests run (`Test.parameter_overrides`,
esm-spec §6.6, is the `p` argument of `esm_problem` by another name). Such a
build MUST succeed, and the pinned value MUST reach the right-hand side,
outranking the declared `default`.

**An unresolvable source is not a bound source.** A parameter whose
`update.source` names no declared `data_sources` entry is the validation defect
`data_source_undefined` (esm-spec §8.5), which the front door refuses
(esm-libraries-spec §2.5.2). No binding may drop the loader field because its
source did not resolve and then run the parameter as an ordinary one.

`data_source_unbound` (esm-spec §9.6.6) remains the registered name for an
unbound feed a binding cannot answer by the rules above.

#### 5.46.1 Gate

`tests/conformance/data_source_unbound/` — a manifest, two refusal fixtures
(no `default`, and an unresolvable source) and three cases that run (a defaulted
feed, a pinned feed, and a plain parameter), with no goldens. Consumed by
`pkg/EarthSciAST.jl/test/data_source_unbound_conformance_test.jl`,
`pkg/earthsci-ast-py/tests/test_data_source_unbound_conformance.py` and
`pkg/earthsci-ast-rs/tests/data_source_unbound_conformance.rs`, each of which
asserts the refusal under BOTH compilers, asserts that the message names the
parameter, and runs the cases that build. Go and TypeScript do not simulate and only
register the code.

#### 5.46.2 A source with no reader is refused, not left unbound

Building providers from the document (`providers_from_document`) is not a way
to leave a parameter unbound. A source the call builds, one the caller named in
`loaders` or, when it named none, one a parameter reads, is refused with
`data_source_reader_unresolved` when it names no reader in
`metadata.esio_format` and no reader is inferred from the extension of its
`url_template` (esm-spec §8.1.1's table: `.nc`, `.tif`, `.tiff`, `.csv`). The
refusal names the source (esm-spec §8.1.1). Skipping it would leave its
consumers on their `default` by the rule above without the caller having chosen
it. A caller that does choose it names the sources it reads in `loaders`; an
inline-test runner that builds providers when EarthSciIO is loaded does exactly
that, so a document's inline tests answer the same with EarthSciIO as without.

Gate: `tests/conformance/data_source_reader_unresolved/`, consumed by
`pkg/EarthSciAST.jl/test/data_source_reader_unresolved_conformance_test.jl`,
`pkg/earthsci-ast-py/tests/test_data_source_reader_unresolved_conformance.py`
and `pkg/earthsci-ast-rs/tests/data_source_reader_unresolved_conformance.rs`.
The refused fixtures declare no `esio_format` and have a location with no
extension or one that names no reader (`.csv.gz`). The gate covers sources
read by model and reaction-system parameters, a source explicitly named in
`loaders`, an unread source passed over when no loaders are named, and a source
whose reader is inferred from a `.nc` location, which is built. Its
`inference` table pins the extension rule itself (case, query string,
fragment, placeholders, an explicit `esio_format` winning) against each
binding's one reader-resolution function. No case reads a file. Go and
TypeScript build no providers, have no reader-resolution function, and only
register the code.

### 5.47 `solver.external` Location Resolution (normative)

esm-spec §2.2.6 fixes WHERE a document's `solver.external` points. All
**five** bindings are in scope and `bindings_required` is
`["julia", "typescript", "python", "rust", "go"]`, for §5.22's reason:
resolution is a pure string function, so making it required everywhere gives
one answer per document, and a binding that resolved differently would make the
same checked-in document name two different run configurations.

The shared fixtures and the pin live in `tests/conformance/solver_external/`;
its `README.md` is the contract for the manifest format and for how a binding
consumes it.

#### 5.47.1 What is compared

Four claims.

**Resolution.** One fixture per row of the §2.2.6 table — `./`-relative, bare
relative, `../`-climbing, dot-segment-collapsing, absolute path, `file://` URL,
`https://` URL — each loaded from its path. A binding asserts three things per
fixture: the typed document holds the AUTHORED string, the accessor returns the
pinned location, and `emit` writes the pinned `solver` block. Further cases load
the same documents from a string with an explicit base, from a string with no
base (the process working directory), and from a path with an explicit base
that replaces the file's directory. Four more pin the §2.2.6 percent-encoding
of a location built from a path — a space and a `#`, non-ASCII names, a
literal pin in which `%` becomes `%25` — and that a URL comes back exactly as
authored, its escapes not encoded again.

**Refusal.** `fixtures/env_var.esm` MUST be rejected at load with
`solver_external_unresolved`, and the message MUST contain both
`/solver/external` and the offending string exactly as authored. The check runs
before schema validation, right after the `solver_external_version_too_old`
gate.

**Mounting.** A root that mounts a leaf whose `solver` carries `external`
reports the ROOT's value — resolved against the root's directory — or none,
at both mount forms, and its emitted `solver` block carries nothing of the
leaf's. The load-time checks on `external` are checks on the root alone: a root
mounting a leaf whose `external` holds `${`, or a leaf declaring esm 1.2.0 that
carries `external`, MUST load, at both mount forms.

**Invariance and the advisory gate.** The flattened systems of
`invariance/with_external.esm` and `invariance/without_external.esm` MUST be
identical in every binding (esm-spec §2.2.4 requirement 3), and
`tests/simulation/solver_external_advisory.esm`, whose `external` names a file
that does not exist, MUST integrate under each simulating binding's built-in
`solve()` and pass its inline tests.

#### 5.47.2 ⛔ The resolved location is not in the document

Expectations take §5.22.2's forms — `{"repo_path": …}`, `{"verbatim": …}`, and
here also `{"cwd_path": …}` for the working-directory case — and no golden
holds an absolute path. A `repo_path` or `cwd_path` pin is expanded to an
absolute path and then percent-encoded as esm-spec §2.2.6 encodes a location:
each byte of the path's UTF-8 encoding outside `A`–`Z` `a`–`z` `0`–`9` `-` `.`
`_` `~` `/` `:` becomes `%XX` with uppercase hex, `%` itself included. The
whole expanded path is encoded, repository root or working directory included.
A `verbatim` pin is compared as written. Drive-letter paths (`C:/…`, which
§2.2.6 resolves as absolute, to `file:///C:/…`) have no fixture, because the
suite's paths are the checkout's POSIX paths; each binding pins them in a unit
test instead. The difference from §5.22 is where the location lives:
§8.2.1 writes the resolved `url_template` into the document, while §2.2.6 keeps
the authored string in the document and returns the location from an accessor.
A binding that wrote the resolved form back would pass a resolution-only check
and still emit machine-specific documents, which is why each case pins the
document's `external` and the emitted `solver` block as well as the location.

Nothing the suite names exists on disk, for §5.22.2's reason: resolution is
lexical and never touches the filesystem, and a fixture pointing at a real file
would hide a binding that had reached for it.

#### 5.47.3 Gate

There is **no adapter and no golden**. Each binding's own suite reads
`manifest.json` and asserts against it, and `./scripts/test-conformance.sh`
runs the five suites it already runs:

| Binding | Test |
|---|---|
| Julia | `pkg/EarthSciAST.jl/test/solver_external_conformance_test.jl` |
| TypeScript | `pkg/earthsci-ast-ts/src/solver-external.test.ts` |
| Python | `pkg/earthsci-ast-py/tests/test_solver_external_conformance.py` |
| Rust | `pkg/earthsci-ast-rs/tests/solver_external_conformance.rs` |
| Go | `pkg/earthsci-ast-go/pkg/esm/solver_external_conformance_test.go` |

The advisory-gate fixture rides on the existing `tests/simulation` sweeps of
Julia, Python and Rust and MUST NOT appear in their skip lists.

Six further fixtures enter the ordinary §2.2.1 corpus sweep:
`tests/valid/solver_external.esm` and `tests/valid/solver_external_only.esm`
MUST be accepted; `tests/invalid/solver_external_empty.esm` and
`tests/invalid/solver_external_nonstring.esm` are schema errors at
`/solver/external`; and `tests/invalid/solver_external_version_too_old.esm` and
`tests/invalid/solver_external_env_var.esm` are pinned `resolver_only`, with
`resolver_error_code` `solver_external_version_too_old` and
`solver_external_unresolved`. As with `data_source_url_env_var.esm`, `is_valid`
is false for all five bindings: every binding implements both checks, so no
schema-only binding accepts either file.

### 5.48 Per-Term Provenance Through Flatten (normative)

**Decision pinned.** Every binding's `FlattenedSystem` carries per-term provenance
(esm-libraries-spec §4.7.5, "Per-term provenance"; issue #539): for each equation,
the ordered list of its contributions, each an expression with its origins —
`{"component": "<dotted path>"}` or `{"coupling": <k>}`, `k` the 0-based index of
the authoring entry in the coupling sequence after `coupling_import` expansion.
`body(eq)` (the right-hand side, or the `faq` body of a pointwise-lifted equation)
evaluates bit for bit to the LEFT-FOLD sum of the contribution expressions. All
five bindings implement it: flatten is Core tier, and the change is a rewrite of
the flattened form, not a format change, so no binding is excluded.

**Corpus field.** Every equation record of `tests/conformance/flatten/cases.json`
carries

```json
"contributions": [
  {"rhs": "Src.e", "origins": [{"component": "Src"}]},
  {"rhs": {"op": "*", "args": [{"op": "-", "args": ["Sink.kd"]}, "Chem.O3"]},
   "origins": [{"component": "Sink"}]}
]
```

with `rhs` the contribution's expression as `canonicalize_document` writes it
(API_SPEC §5.4), the
form the corpus uses for every expression (`equations`, event conditions and
affects, expression bounds and defaults, field initial conditions), compared as
a JSON value with every number in its canonical kind (§5.5.3.1). Every
binding's flatten-corpus test compares the list EXACTLY and IN ORDER — the
expressions, the origins and their order. The Python oracle
generates it (`scripts/generate-flatten-corpus.py`), which also refuses a case in
which an equation has no contribution, or a contribution has no origin, a
malformed origin or a repeated one.

**Fixtures.** `tests/conformance/term_provenance/` holds one fixture per row of
the §4.7.5 provenance table (README there): the `systems`-order pair,
`_var` placeholder expansion, `couple` additive onto an existing tendency (an
additive connector onto an absent tendency is a refusal case of the flatten
corpus), `couple` replacement of an observed's definition and of an undefined
unknown, `couple` multiplicative (collapse to the union of origins),
`variable_map` substitution and Expression transform, the pointwise lift, a
definition reference inside a contribution, a deposition-sink-shaped term that
reads two components, the `translate` factor over a one- and a two-contribution
B, and step 3a. Chained composes with the operator as `systems[0]` are the
existing corpus case `chained_operator_compose`. Each fixture is a case of the
flatten corpus, tier `term_provenance`, id `term_provenance_<fixture name>`, so
no new runner is involved.

**A caller-edited `rhs`.** Each binding's own suite checks that any pass that
rebuilds right-hand sides from contributions on a caller-supplied flattened
system keeps an `rhs` the
caller edited after flatten and collapses the stale list to one contribution with
the union of its origins (esm-libraries-spec §4.7.5). The corpus cannot pin it:
it records flatten's output, where the two never disagree.

**Non-vacuity.** `non_vacuity.esm` has two operators contribute structurally
identical expressions (`Emis.flux`, each operator's parameter mapped onto one
source) to one state. The golden has two contributions with different origins.
A binding that hangs provenance on interned expression nodes cannot produce it.

**Invariant test.** Each binding with an expression evaluator evaluates
`body(eq)` and the left fold of its contributions' values at sampled
non-default states (state and parameter values) for every equation of the
`term_provenance` fixtures — and of the rest of the corpus where its evaluator
can — and asserts BIT equality. The sampled values span many decades, so that a
right-nested sum rounds differently from the left fold and the check can see the
order; a binding asserts that it did see it on an equation with three or more
contributions. A binding without an evaluator says so in its test. A binding
whose evaluator is scalar-only (TypeScript, Go) skips pointwise-lifted equations
and asserts their origins directly instead; Julia evaluates them cell by cell. Python:
`pkg/earthsci-ast-py/tests/test_term_provenance.py`, which also compares the
`systems`-order pair against each other — the same `(expression, origins)` pairs,
in `rhs_A + rhs_B` order.

**Out of scope.** Reaction-level origins, embedding the list in `.esm`, origins
for individual `variable_map` substitutions: open questions of issue #539, not
pinned here.

### 5.49 `solver.time_span` Conversion (normative)

esm-spec §2.2.7 fixes what a document's `solver.time_span` means in seconds.
All **five** bindings are in scope and `bindings_required` is
`["julia", "typescript", "python", "rust", "go"]`: like §5.47, the conversion is
a pure function of the document, so one answer per document is required
everywhere. The shared fixtures and the pin live in
`tests/conformance/solver_time_span/`; its `README.md` is the contract.

#### 5.49.1 What is compared

**Conversion.** Each accepted fixture pins the accessor's answer with no
call-site interval as `[start, end]` in binary64 seconds, compared EXACTLY:
every pinned value is exactly representable and §2.2.7 fixes the arithmetic.
The cases cover number bounds, timestamps against each of the three time
origins (`reference_time`, `temporal.start`, the POSIX epoch), an origin with a
UTC offset, a mixed number/timestamp pair, fractional
seconds on bounds and origin, and a bound before 1970 and on a leap day. Each
also pins the emitted `solver` block, numbers compared by value, so the
authored bounds — not the seconds — are what `emit` writes.

**Refusal.** Eight fixtures MUST be refused at load: an empty and a reversed
interval, a reversal only the conversion can see (a timestamp against a
number), two dates that match the pattern and name no day (`02-30`, and
`02-29` in 2100), an unreadable origin and a `null` one (`solver_time_span_invalid`,
the message naming `/solver/time_span` and the origin's pointer), and a 1.2.0
document carrying the field (`solver_time_span_version_too_old`).

**The call site.** The manifest's `call_site` cases pass an explicit interval
to the accessor, which MUST return it whether or not the document declares one.

**The clock accessors.** The manifest's `clock` cases pin `time_origin` and
`timestamp_to_seconds` (API_SPEC §5.8) in the three bindings that carry them,
`clock.bindings_required` = `["julia", "python", "rust"]`. Each case gives a
`domain` as raw JSON, and a binding runs it on that raw value and, where the
typed form can hold it, on the typed domain and on a document built in memory
that carries it; all forms MUST agree. The origin and every conversion are
compared EXACTLY, or by code for a refusal: `timestamp_malformed`,
`timestamp_no_calendar_day` and `time_origin_invalid`, checked in that order.
The cases cover the three origins, offsets and a lowercase `t`, fractions on
both sides, including a pair where `(W − W₀) + (f − f₀)` and
`(W + f) − (W₀ + f₀)` differ, years 1 and 9999, each malformed shape, days a
month does not have, and an origin that is unreadable, names no day, is a leap
second, has an offset out of range, ends in a newline or is `null`, and a
`domain` that is not an object (a string, an array, a number), which every
binding refuses as `time_origin_invalid` rather than reading it as the epoch.

**Mounting.** At both mount forms, a root reports its own interval or none,
its emitted `solver` block carries nothing of the leaf's, and a root mounting a
leaf whose `time_span` is reversed, or a 1.2.0 leaf that carries one, MUST
load: the checks are the root's alone.

#### 5.49.2 Gate

There is **no adapter and no golden**. Each binding's own suite reads
`manifest.json`:

| Binding | Test |
|---|---|
| Julia | `pkg/EarthSciAST.jl/test/solver_time_span_conformance_test.jl` |
| TypeScript | `pkg/earthsci-ast-ts/src/solver-time-span.test.ts` |
| Python | `pkg/earthsci-ast-py/tests/test_solver_time_span_conformance.py` |
| Rust | `pkg/earthsci-ast-rs/tests/solver_time_span_conformance.rs` |
| Go | `pkg/earthsci-ast-go/pkg/esm/solver_time_span_conformance_test.go` |

Six further fixtures enter the ordinary §2.2.1 corpus sweep:
`tests/valid/solver_time_span.esm` and `tests/valid/solver_time_span_only.esm`
MUST be accepted; `tests/invalid/solver_time_span_missing_end.esm` is a
`required` schema error at `/solver/time_span` and
`tests/invalid/solver_time_span_offset.esm` a `oneOf` schema error at
`/solver/time_span/start`; and `tests/invalid/solver_time_span_version_too_old.esm`
and `tests/invalid/solver_time_span_reversed.esm` are pinned `resolver_only`,
with `is_valid` false for all five bindings.

### 5.50 Range-Restricted, Operator-Restricted Right-Hand Sides (normative)

**Decision pinned.** Julia and Rust evaluate one operator's right-hand side —
the contributions selected by #539 provenance, writing only that operator's
variables — over a tile of a horizontal decomposition or over lanes, under
`compiler = native`, and the result is BITWISE that binding's whole-domain
evaluation of the same selected program (API_SPEC.md §5.8, "Range-restricted
right-hand sides"; issue #540). Python does so under `compiler = jax`, a compiler
that is never compared bit for bit (§5.38.2): there each comparison below with
`G_k` holds at the class of the operations it does, `algebraic` or
`transcendental`, relative to the largest magnitude of the variable. What the
section says of reports, layouts, refusals and inputs is exact for it too. Python's
other compilers raise `compiler_unavailable` from every entry point; TypeScript
and Go have no simulator.

**Fixtures.** `tests/conformance/range_restricted_rhs/`. `manifest.json`
(generated by `scripts/gen-range-restricted-rhs-manifest.py`) lists every case:
its document and metaparameters, the selection (`writes`, `terms`), the
decomposition (axes, periods, face sets), the expected halo report, the explicit
tile boxes of each tiling, the lane plans, and the expected error code of each
negative case. The README there is the procedure each binding follows, case kind
by case kind, and names each binding's test file.

**What is compared.**

1. **Tile partition (bitwise).** For every stencil case and every tiling —
   `1x1`, `2x1`, `3x2` with uneven tiles, a tile narrower than the boundary
   band (owned `1..2` against PPM's three low slabs), and two tiles sharing one
   rank storage box — each tile's storage is filled from the global state,
   periodic cells outside `1..N` from their wrapped index and dead halo cells
   with NaN; `du_S` is prefilled with NaN. Every owned row equals `G_k` bit for
   bit, every element outside the owned rows is still NaN after the call (in
   Python, which returns a new array, 0), and the inputs are unchanged. The owned rows of a tiling, scattered into one
   vector, cover every element of `G_k` exactly once and equal it bitwise.
2. **Boundary regions.** The EarthSciDiscretizations 1-D and latlon3d PPM
   documents, copied unmodified: periodic by explicit wraps, inflow with halo
   operands (`ppm_flux_D_lon_mono_inflow_bc`), zero-gradient, no-flux, and face
   fields on `[lon_nodes, lat, lev]` read at `i` and `i+1` — each through case
   1.
3. **Halo report.** `halo` equals the manifest's report exactly (rows are
   `(variable, index set, lo, hi)`; the set of rows is compared). A storage box
   one cell short raises `range_halo_insufficient`, including one short across
   a periodic seam; a dead halo left out of storage is not an error.
4. **Lanes (bitwise).** A random permutation of every cell (or column), a batch
   with duplicates, and padding past `n`: every lane `l <= n` equals `G_k` at
   its cell bitwise, through both the plain and the pre-gathered call (Python has
   the plain call only, and marks the lanes in use with a mask). A batch at mixed
   times over an observed of `t` that reads other cells is refused by a binding that
   computes such an observed over the whole domain once per call, and otherwise
   gives each lane its value at its own time; the manifest's
   `whole_domain_time_fill` says which a binding does. Negative
   control: swapping two lanes' state inputs without swapping their cells MUST
   make the comparison fail.
   **Shares of a total (Julia and Rust, bitwise).** `share_cases` lists
   operators with 0-d states beside their lane sets. Beside each state whose
   rule is a total stands an array state whose rule is the total's term at a
   cell. A lane's share equals that array state's `G_k` at the lane's cell
   bitwise, at every capacity, with lanes permuted, repeated and padded, and with
   the 0-d state that rules read, and the time, different in each lane (`G_k` is
   then evaluated at the lane's own). The shares of every cell, added in
   column-major order, equal `G_k` of the total within `1e-14 · Σ |share|`. Each
   rule that is not a total is refused with the code and the state named.
5. **Element reads.** `element_reads` gives, at every cell of every output of
   `element_reads.esm`, exactly the elements the manifest lists, through an
   observed, a recurrence, an operator reference, the regions of a `makearray`,
   a clamp, a wrap, a table of neighbours, a data-dependent subscript beside
   resolvable ones, both arms of an `ifelse`, a parameter and a reduction. Where
   the report is exact, a change of any listed element changes the output. For
   every document of this suite, NaN in every element the report does not list
   leaves the output's bits unchanged, and the reach of the report equals `halo`
   wherever `halo` gives an answer. The subscript evaluations follow the lengths
   of the axes, not the number of cells.
6. **Selection.** The operators of a two-operator model with a coupling-entry
   term partition its terms; `|Σ_k G_k - F| <= 1e-14 · Σ_k |G_k|` elementwise.
   Each operator's `aux` variables are exactly as listed. A `writes` that omits
   a variable with kept contributions raises `range_selection_writes_incomplete`;
   a written variable whose contributions were all dropped evaluates to `0`.
7. **Refusals.** A horizontal sum along a cut axis and a 0-d state write raise
   `range_global_locality`; the same sum with that axis uncut runs case 1. Every
   `range_box_invalid` shape is exercised. A lane program over a stencil raises
   `compiler_refused_rule`.

A negative case passes on the named code. The message must also contain each
variable and index set the case names.

**The state.** A seeded generator, not stored values: element `k` (column-major
over the declared shape) of state `v` is `0.5 + h(v, k)`, `h` a 32-bit integer
hash of FNV-1a(`v`) and `k` given exactly in the manifest, so all bindings
build the same state without a libm dependence. Parameters keep their defaults
and `t = 0`.

**The reference.** Rule 10 of the issue's rulings: each binding's own
`select(prog; …)` over the whole domain, same compiler. There is no stored rhs
golden. Cross-binding agreement of the whole-domain right-hand sides is the
§5.9.1 RHS band (`rtol 1e-9`, `atol 1e-11`) and is not re-tested here.

**Gate.** Each binding's test file runs every case and fails on any case kind it
does not recognize. It runs in that binding's ordinary test suite. For Python
`scripts/run-program-surface-conformance.py`, which
`scripts/test-conformance.sh --jax-only` runs, fails unless every case of
the manifest passed under `jax`.

**Out of scope.** Windowed forcing and a forcing reach report (#541's
`ForcingSet`), tile and lane programs of the `xla` compiler (#544), MPI and halo exchange (the
caller's), and run-time tile boxes.


### 5.51 The Public, Thread-Safe Right-Hand Side (normative)

**Decision pinned.** Julia and Rust expose a Problem's right-hand side as a
program that is built once, immutable and shared across threads, evaluated with
one caller-owned workspace per concurrent caller and an immutable forcing set
stamped with a process-unique epoch, under `compiler = native` (API_SPEC.md
§5.8, "The public right-hand side"; issue #541). Python does under
`compiler = jax`, whose programs are pure functions without a workspace; its other
compilers raise `compiler_unavailable`. TypeScript and Go have no simulator.

**Fixtures.** `tests/conformance/public_rhs_program/`. `manifest.json`
(generated by `scripts/gen-public-rhs-program-manifest.py`) lists every case:
its document and construction options, the program surface it must expose
(states, parameters in order, forcing slots in order, the default forcing
buffers), the slot the second forcing set replaces, and for the fault case the
states that do and do not fault. The README there is the procedure each binding
follows and names each binding's test file.

**What each binding tests.** Numbered by the RFC's "Conformance and tests".

1. **Static.** Rust: `RhsProgram`, `TileProgram`, `LaneProgram` and
   `ForcingSet` are `Send + Sync + Clone`, and `RhsWorkspace` is `Send`,
   asserted at compile time in a test (a generic `fn assert_send_sync<T: Send +
   Sync + Clone>()` called on each, or `static_assertions` only if it is already
   a dev-dependency). Julia: none (no such traits); its reentrancy is item 3.
2. **Equivalence.** Every task of every suite case, and in Rust every fixture
   of `tests/conformance/compiled_rhs/` that builds natively, equals the
   binding's existing single-threaded evaluation bitwise (Rust: the solve's
   taped right-hand side through a fresh `EsmProblem::debug_solve_rhs` handle
   whose forcing holds the set's data; Julia `f!` of a Problem built with
   `param_arrays` holding the set's data). Python compares with a Problem of the
   `native` compiler that holds the set's data, at the `algebraic` class of §5.38.2.
3. **Concurrency.** 16 threads (Julia: 16 tasks spawned with `Threads.@spawn`)
   × 1,000 calls, each thread with its own workspace (Python: none), over seeded `(u, p, t,
   forcing)` tasks with a seeded per-thread pick, equal the serial results
   bitwise. Rust adds a ThreadSanitizer run of the same test in a nightly CI leg
   when the repository has a nightly-toolchain workflow; otherwise the test's
   documentation says how to run it under ThreadSanitizer by hand.
4. **History independence.** A workspace that has evaluated every other task, in
   a seeded order, gives task 1 the same bits as a fresh workspace. In Python
   the program itself gives the bits of its first call.
5. **Stale forcing.** Replacing one buffer and calling again with the same `p`
   changes the result, and the new result equals the reference for the new set.
   Negative control: the same sequence on the binding's old path (Rust: one
   `debug_solve_rhs` handle, forcing overwritten in place through
   `forcing_handle()`; Julia: `f!` with `forcing_buffers(prob)` overwritten in
   place) reproduces the stale result bitwise, proving the test can fail. Python has
   no such path, and checks that the replacement compiles nothing. The manifest's `stale_control` says on which cases each binding runs
   the control.
6. **Faults.** A state that faults returns `RhsError::Fault` (Rust) or throws
   `TreeWalkError` (Julia) or `SimulationError` (Python) with the fault's code. The faulted workspace's next
   call succeeds and equals a fresh workspace's result. While one thread faults
   on every call, every other thread's calls succeed and equal the serial
   results bitwise.
7. **Allocation.** Rust: the counting-allocator test covers `eval_into` on
   `RhsProgram`, `TileProgram` and `LaneProgram` after warm-up, including calls
   that alternate two forcing sets and two parameter vectors. Julia ≥ 1.12:
   `@allocated rhs!(…)` is zero after warm-up under the same alternation.
8. **Surface.** The API manifest carries the new names (Julia `forcing_set`,
   `default_forcing_set`, `replace_forcing`, `forcing_epoch`, `forcing_slots`,
   `parameter_vector`, `n_states`, `state_layout`, `ForcingSet`, `ForcingSlot`,
   `ParamSlot`, `StateBlock`; Rust `ForcingSet`, `ForcingSlot`, `SlotKind`,
   `ParamSlot`, `StateBlock`, `RhsError`; Python `forcing_set`,
   `default_forcing_set`, `replace_forcing`, `forcing_epoch`,
   `parameter_vector`, `ForcingSet`, `ForcingSlot`, `ParamSlot`, `StateBlock`,
   `RhsProgram`).

Beside these, each binding tests what no document pins (Python what applies to
programs without workspaces and lane buffers):

- **Workspace identity.** A workspace used with a clone of its program, or after
  the program handle has moved, works; one used with a different program (a
  `select`ed, tiled or laned one included) is `RhsError::ForeignProgram {
  what: "workspace" }` / `ArgumentError`.
- **Lengths.** A wrong length of `u`, `aux`, `p`, `du`, a forcing buffer, or a
  forcing set with the wrong slot count, is `RhsError::Shape` naming it /
  `DimensionMismatch`; a set built for another forcing signature is
  `RhsError::ForcingSignature` / `ArgumentError`, and an out-of-range slot index
  to `replace` is `RhsError::SlotIndex` in Rust.
- **Failed gathers.** Lane inputs whose gather failed (a fault, or a cell
  outside its index set) after an earlier gather succeeded do not evaluate:
  `RhsError::NotGathered` / `ArgumentError`, never a result from the half-written
  buffers.
- **Derived programs.** A tile and a lane program of a forcing case take the
  parent's forcing set; their results stay bitwise the whole-domain `select`
  under sets `A` and `B` (the §5.50 range-restricted contract with forcing as
  an argument).
- **`solve`.** On a native Problem, `solve` runs through the program; the
  conformance suites that exercise native solves are unchanged.
- **Precision.** An evaluation on a thread whose ambient precision was armed to
  something else gives the same bits.

**The reference.** No stored right-hand-side numbers: each binding's own
existing evaluation, or the program's own serial results. Cross-binding
agreement of the right-hand side is the §5.9.1 RHS band and is not re-tested
here. The draws are seeded from the 32-bit hash of the range-restricted suite,
so the inputs need no libm and all bindings build the same ones.

**Gate.** Each binding's test file runs every case and fails on a case kind it
does not recognize. It runs in that binding's ordinary test suite. For Python
`scripts/run-program-surface-conformance.py`, which
`scripts/test-conformance.sh --jax-only` runs, fails unless every case of
the manifest passed under `jax`.

**Out of scope.** Observed outputs read from a workspace (#543), `Float32`
state and precision semantics (#542), programs of the `xla` compiler (#544), internal parallelism
of one evaluation, and windowed forcing. The opt-in threaded workspaces in
Julia and Rust (API_SPEC.md §5.8, item 8) are covered by binding-specific
tests.

Julia's test runs in a multithreaded child process. It checks that sections
chunk and that full-domain and tile results match the serial workspace
bitwise, with tile halo rows left untouched. It checks full-domain results
under concurrent threaded workspaces and that every pool worker is free
afterwards.

Rust's tests check bitwise agreement with the serial workspace for a
single threaded workspace, concurrent threaded workspaces, and a tile.
They also check that a serial workspace starts no thread and that a warm
threaded call allocates nothing on the calling thread.

### 5.52 A Doubly-Defined Unknown Is Refused, Never Tie-Broken (normative)

**Decision pinned.** An unknown that carries BOTH a derivative equation
(`D(x, t) ~ f`) and a whole-variable algebraic one (`x ~ g`) MUST be refused at
BUILD by every simulating binding, with the esm-spec §4.9.4 diagnostic
`equation_count_mismatch`, and the message MUST name the unknown and BOTH
equations. §4.9.4 counts an equation against the unknowns whichever form its LHS
takes, so the two together are one more equation than the model has unknowns to
bind — which is exactly what each binding's `validate` already reports at
`/models/<M>`. The build is the other place that same document arrives, and it
says the same thing.

**Reason.** The alternative is to tie-break, and there is no defensible winner.
Rust did it on purpose — "differential wins over algebraic when both are
present" — on the grounds that reporting the name as algebraic would hide a
genuinely settable initial condition from a Run UI. But the document declares a
constraint, and integrating the derivative alone runs a model the file does not
describe while saying nothing about the equation dropped to do it. A refused
document has no run, so there is no Run UI left to mislead. Julia, for its part,
kept both equations and failed later, deep in classification, with a
Julia-local code naming neither the unknown nor either equation — a refusal, but
not one an author can act on.

**Shape.** Golden-free; it pins no numbers. Two refusal cases — the same defect
on a scalar document and on one whose shaped unknown takes a binding's ARRAY
compile, because the scalar and array routes are separate code in Rust and
Python and both must refuse. Each has its own CONTROL: the same document with
the algebraic equation removed, which takes the same evaluator and MUST still
run. The controls are the non-vacuity anchor: a binding that refused every
document would otherwise satisfy the refusal cases. Both refusal fixtures give
the two equations DIFFERING right-hand sides (`k` against `k * 3`), so no
binding can argue the pair is a harmless duplicate; an IDENTICAL pair is left to
each binding's own structural validator, which is where a duplicate definition
is decided.

The manifest and fixtures live in `tests/conformance/doubly_defined_state/`.
Adapters: `pkg/EarthSciAST.jl/test/doubly_defined_state_conformance_test.jl`;
`pkg/earthsci-ast-py/tests/test_doubly_defined_state_conformance.py`;
`pkg/earthsci-ast-rs/tests/doubly_defined_state_conformance.rs`. Each adapter
also asserts that its binding's `validate` reports the same code on the same
file, which is what makes the refusal a property of the document rather than of
the evaluator. Go and TypeScript do not simulate; they only register the code.

**Out of scope.** Julia's ModelingToolkit route is a code GENERATOR
(`to_julia_code`), not a build, so it never raises the code; a generated script
hands both equations to `mtkcompile`, which reports the imbalance in its own
vocabulary.

### 5.53 The Initial State a Problem Integrates From (normative)

**Decision pinned.** `initial_state(prob)` (API_SPEC §5.8) returns the state a
solve of `prob` starts from, one value per state element, without integrating:
per element the first of the Problem's `u0` entry of an ODE state, an
initialization equation (an explicit `ic` equation or field initial condition,
or the solve of the initialization system: esm-spec §11.4, §11.4.1, §11.4.3),
the `u0` entry of an algebraic unknown no initialization equation reaches, and
the declared `default`, with the Problem's `p` (else the parameter defaults)
bound in every initial condition's scope (§6.6.5). It MUST equal, bit for bit,
the state at `tspan[0]` of a solve of the same Problem.

**Reason.** A host that drives its own integrator (an operator-splitting
planner, a restart writer) needs the initial state as the binding builds it, and
the declared defaults are not it: an initialization equation (an `ic`
equation, a field `ic` or the initialization system) overrides them, and only the build knows which applies.
Before the accessor a Rust caller recovered it by solving over a zero-length
span, which is what each case is checked against.

**Shape.** `tests/conformance/initial_state/manifest.json` lists eleven cases
over four REFERENCED documents (`scalar_ic/fixtures/*.esm` and
`pde_inline_ic_param_override/fixtures/ic_param_override.esm`, whose inline
tests pin the same values at `t = 0` through a solve): a scalar `ic` that
const-folds, one that reads a parameter, one a `u0` entry overrides, and a state
with no `ic` that keeps its default; a broadcast array `ic` beside a 0-D one; a
`faq` initialization equation with a filtered-out cell and cells outside its
range; and a coordinate-expression `ic` under three values of its parameter.
Each case gives the Problem's `p` and `u0` and the expected value of EVERY state
element keyed by its flattened name (`M.u`, `F.u[2]`), so a binding checks the
whole vector, not a sample. The expected values are the documents' own
formulas, evaluated in binary64 in the documents' operation order by
`scripts/gen-initial-state-manifest.py`, which reads the expressions from the
fixtures (`--check` reports a manifest a fixture edit left stale); the
tolerance (`rtol` 1e-14, `atol` 1e-15) leaves room only for a `cos` that differs
in its last bit.

**Adapters.** Rust — `pkg/earthsci-ast-rs/tests/initial_state_conformance.rs`,
which also checks each case against a zero-length solve bit for bit, and that a
static Problem has no initial state and that a Float32 Problem returns rounded
initial values. Python —
`pkg/earthsci-ast-py/tests/test_initial_state_conformance.py`, under `jax`, with
the same checks; its other compilers hold the state only as `init(prob).u` and
raise `compiler_unavailable`. `scripts/run-program-surface-conformance.py`, which
`scripts/test-conformance.sh --jax-only` runs, fails unless every case
of the manifest passed. Julia
holds the state in the `prob.u0` field and does not export `initial_state` yet
(`bindings_pending` in the manifest says so).
Go and TypeScript do not simulate.

### 5.54 Mount-Edge Data-Source Location Binding (`url_substitutions`) (normative)

esm-spec §4.7 "Binding a data source's location at the mount" lets a mount edge
bind the bare `{name}` placeholders of the referenced document's `data_sources`
locations, so one shared catalogue can be pointed at a different data directory
by each document that mounts it. All **five** bindings are in scope, for the
same reason as §5.22: the rule decides which bytes a document reads.

The shared pin is `tests/conformance/url_substitutions/manifest.json`. It holds
two kinds of claim:

- **`cases`** pin the edge rule as a document normalization, independent of
  how a binding mounts: a one-source document, the edge applied with the
  MOUNTING document's directory (`binder_dir`), then ordinary §8.2.1 resolution
  with the DECLARING document's directory (`declaring_dir`). They cover a
  spliced segment, a spliced `..`, a leading relative / absolute / URL value,
  repeated occurrences, mirrors, an unbound placeholder and a formatted
  `{date:…}` passing through, an already-resolved location renormalized, and
  a spliced `..` removed from a URL-valued location (its query untouched), and
  the refusals (an unknown key, a formatted substitution named as a key, a value
  carrying a brace, a `?` or a `#`). Expectations use §5.22.2's `repo_path` /
  `verbatim` convention, so no golden holds an absolute path.
- **`fixtures`** pin it through a real load at both mount forms, in every
  binding: accepted / refused with the code; `hoisted_sources`, the locations
  the ROOT document's `data_sources` carry after load (a mounted document's
  sources merge into the mounting document at either form, esm-spec §4.7 "A
  mounted document's data sources"); and `index_set_sizes`, which shows an
  edge's `bindings` reaching, through a catalogue, the metaparameter of the
  model the catalogue mounts (§4.7 "Bindings reach through an assembly"), and
  `mount_subsystem_through_stops` shows a forwarded binding stopping at the
  first document below the catalogue that declares the name. The
  nested fixtures bind at an outer edge a placeholder an inner edge left open.
  Cases carrying `binder_url` mount from a URL-valued directory, where a
  leading relative value joins by RFC 3986 §5.2.

The two unknown-key fixtures and `url_substitution_binding_through_unknown.esm` also enter the §2.2.1 sweep as `resolver_only`
entries of `tests/invalid/expected_errors.json`.

Each binding's own suite reads the manifest — Rust
`pkg/earthsci-ast-rs/src/data_source_urls.rs` (`cases`) and
`tests/url_substitutions_conformance.rs` (`fixtures`, plus an `esio` ingest of
one catalogue mounted twice), Python
`pkg/earthsci-ast-py/tests/test_url_substitutions_conformance.py`, Julia
`pkg/EarthSciAST.jl/test/url_substitutions_conformance_test.jl`, TypeScript
`pkg/earthsci-ast-ts/src/url-substitutions.test.ts`, Go
`pkg/earthsci-ast-go/pkg/esm/url_substitutions_conformance_test.go` — and
`./scripts/test-conformance.sh` already runs all five suites.

### 5.55 Run-Time Providers and the Default Forcing (normative)

**Decision pinned.** A run-time provider passed to `esm_problem` under a
data-fed parameter's full name (`Model.param`) or its bare name (`param`),
the spellings esm-spec §6.6.2 admits for a parameter, feeds that parameter in
every binding that simulates, whatever the parameter's shape, including a 0-d
one, and including on a document with one model, whose build compiles the
parameter under its bare name. The Problem's own
right-hand side reads the provider's data, never the declared default, and
`rhs_program`'s default forcing set (API_SPEC §5.8, "Default") holds the same
data. That holds for a discrete provider (one with refresh times) as for a
const one: construction samples every provider at `sample_time`
(esm-libraries-spec §2.5.2), so the Problem and the default forcing set hold a
discrete provider's record in effect there, not its declared default, before
any solve. Only a provider with no record at `sample_time` leaves the declared
default in place, and a solve that starts where its provider has no record yet
starts from that default too, whatever an earlier solve left in the buffer.

**Key routing.** A provider key is routed onto a parameter by the rules a
`parameter_overrides` key follows (esm-spec §6.6.2), applied to the
parameters' full names. An exact key wins over a bare or partly qualified key
for the same parameter, whose provider is then not read; two non-exact keys
for one parameter, or a key two parameters carry, are refused. A key that is
not a parameter's full name and names a state or observed variable exactly,
or that a `variable_map` coupling reads, is used as given, as is a key that
designates no parameter. A provider and a `const_arrays` entry that designate
the same parameter, under any spellings, are refused.

**Shape.** `tests/conformance/provider_forcing/manifest.json` builds one
document (`fixtures/provider_forcing.esm`: a gridded and a scalar data-fed
parameter, each with a scalar default) with each case's providers, whose fields
are dyadic rationals so the right-hand side is exact. Each case pins the
program's forcing slots, its default forcing set (column-major), the program's
right-hand side at the default state with that set, and the Problem's own
right-hand side at its initial state, all bitwise under `native`. Under `jax` the
slots and the forcing set are bitwise and the right-hand sides are held to the
`algebraic` class of §5.38.2. `no_providers` is the
control; the const and discrete providers are each keyed both ways (full and
bare names), and `exact_key_shadows_bare_key` passes both spellings at once;
the discrete cases deliver `base + slope * t`, so they also pin
the time each is sampled at (`tspan[0]`, or an explicit `sample_time`).
`reads_outside_extent`, on a document of its own, pins the Problem's right-hand
side alone, under every compiler it lists: a field refreshed during the run reads
0 outside its extent (§5.5.5).

**Adapters.** Julia `pkg/EarthSciAST.jl/test/conformance_provider_forcing_test.jl`
and Rust `pkg/earthsci-ast-rs/tests/provider_forcing_conformance.rs`, under
`native`, and Python `pkg/earthsci-ast-py/tests/test_provider_forcing_program.py`,
under `jax` and gated by `scripts/run-program-surface-conformance.py`. Python's
other compilers read the providers and have no `rhs_program`. Go and TypeScript do
not simulate.

### 5.56 An `ic` Right-Hand Side Is Evaluated at the Start of the Run (normative)

**Decision pinned.** An `ic` right-hand side is evaluated once, at `t0 =
tspan[0]` (esm-spec §11.4.2), in the start-of-run scope: the independent
variable `t` bound to `t0`, every parameter (scalar or shaped), every data-fed
parameter at the value its provider gives at `t0` (not at `sample_time`; the
declared default where no record is in effect), and every observed over those,
scalar or array-valued. An `ic` right-hand side that reads a state, directly or
through observeds, is refused at construction with `ic_reads_state`.

**Reason.** A model whose initial field is a function of time-varying data —
an air mass that starts at the hydrostatic layer thickness `dA[k] + dB[k]·PS`,
with `PS` blended between two surface-pressure records by a weight computed
from `t` — had to copy its coefficient tables inline and hard-code the blend
weight of one start time. Binding `t` to the literal `0`, or reading the
provider at `sample_time` or at whatever record an earlier solve left in the
forcing buffer, gives a plausible initial state for the wrong instant.

**Shape.** `tests/conformance/ic_at_start/manifest.json` lists cases over five
fixtures: `ic_reads_t.esm` (a 0-D `ic` reading `t` and an array `ic` reading an
array observed of `t`, at `t0 = 10` and `t0 = 0`); `ic_reads_t_scalar.esm` (the
same on a document with no array state, so the scalar runtimes build it, and
under a parameter override); `ic_data_fed.esm` (the air-mass pattern: shaped
parameters with inline defaults, a two-record data-fed parameter blended by an
observed weight of `t`, and a 0-D data-fed parameter, under discrete providers
at `t0 = 5` and `t0 = 0`, with `sample_time = 0` differing from `t0 = 5`, under
const providers, under bare provider keys, and with no providers);
`ic_reads_state.esm` and `ic_reads_state_scalar.esm` (refusals: an array state
read through an observed, and a 0-D state read directly). Provider values are
dyadic rationals and the formulas are exact in binary64.

**Adapters.** Julia `pkg/EarthSciAST.jl/test/conformance_ic_at_start_test.jl`,
Python `pkg/earthsci-ast-py/tests/test_ic_at_start_conformance.py`, Rust
`pkg/earthsci-ast-rs/tests/ic_at_start_conformance.rs` (which also checks the
`initial_state` accessor against the solve bit for bit, before and after a
solve, and that `remake` to a new `tspan` re-evaluates at the new start). Go
and TypeScript do not simulate.

### 5.57 Strip and Expose (normative)

**Decision pinned.** §5.39's refusals stay the default. A caller that runs
events, symbolic parameter updates or implicit equations itself names, per
construct class, what the build removes (`esm_problem`'s `strip`); the build
compiles the rest and hands the removed constructs back as one object
(`stripped`), and `compile_kernels` compiles named observeds and expressions —
residuals, conditions, affects, updates, step limits and step maps — as kernels
sharing the stripped right-hand side's ABI, with algebraic unknowns as the
separate input `z`. `solve` and `init` refuse a stripped Problem. The surface
and its semantics are `API_SPEC.md` §5.8, "Strip and expose".

**Shape.** `tests/conformance/strip_and_expose/manifest.json`, with the §5.39
fixtures reused in place and eleven of its own (plus the coupling library and
the mounted component two of them reference, under `fixtures/components/`). Its
sections:

1. **Default unchanged** — every §5.39 refusal case still refuses with
   `unsupported_construct` when `strip` is empty (reported, not re-gated: §5.39
   runs it).
2. **Per-class strip** — each §5.39 event and implicit-equation document
   builds with its own class stripped and still refuses with each other class
   alone; the Wiener-noise documents refuse under all four together; `D(a + b) ~ 3`
   refuses under `algebraic`; a `crossing` parameter update refuses under
   `parameter_updates` alone and builds with `continuous_events` added; event
   edges that arrive through a `coupling_import` refuse unless their class is
   stripped; events and updates two subsystem levels deep and inside a
   `{ref}`-mounted subsystem are all removed by their classes.
3. **Byte-identical `stripped()`** — the canonical JSON matches a committed
   golden (`goldens/<id>.json`, the bytes with no trailing newline) in Julia,
   Rust and Python. The documents cover subsystem, reaction-system (a nested
   reaction system's included), coupled-document, coupling-level and imported
   coupling-level events, events and parameter updates two subsystem levels deep
   and across a `{ref}` mount, subsystem-local dotted references (an affect's
   target included), parameter updates, and scalar and array implicit
   equations. An entry may carry a `tspan` and a `p`: `z0` is the `ic`
   expression evaluated at the start of the run with the Problem's parameter
   values, the caller's `p` included.
4. **Not solvable** — `solve` and `init` on a stripped Problem raise
   `stripped_problem_not_solvable`; the control, `strip` on a document with
   nothing to strip, is not stripped and still solves.
5. **Remaining right-hand side** — for each event document, the `rhs` kernel
   with empty `z` equals, bitwise, the right-hand side of the same document with
   its events deleted (the transform is applied at run time; no derived
   document is committed), at the probes the manifest lists. Under `jax`, at the
   `algebraic` class of §5.38.2.
6. **Kernel probes** — fixed `(u, z, p, t, dt)` and an analytic anchor per
   output, gated with the §5.38.2 tolerance classes: a 1-D shallow-shelf-shaped
   residual with the velocity algebraic, at the exact discrete profile (where it
   vanishes) and away from it; a geometry-source step map at two `dt` values of
   one kernel; an ignition-time map reading `t` and `dt`; a per-cell CFL limit
   and its scalar minimum; a discrete condition and its simultaneous affect
   with `Pre`; and the stripped right-hand side reading `z`. Julia and Rust also
   compile every kernel under `interpreter` and gate it against `native`
   with the same tolerances.
7. **Refusals** — `affect_reads_post_value` (an affect reading, bare, a
   variable its event assigns, spelled locally or through a subsystem) and
   `kernel_output_unresolved` (an unknown observed, residual, event, target and
   `dt_params` entry, and a condition `index` of 0).
8. **`dt` is live** — the step-map kernel of item 6 answers both `dt` values
   from one build.

**Adapters.** Julia `pkg/EarthSciAST.jl/test/strip_and_expose_conformance_test.jl`,
Rust `pkg/earthsci-ast-rs/tests/strip_and_expose_conformance.rs`, Python
`pkg/earthsci-ast-py/tests/test_strip_and_expose_conformance.py` (every section
under `jax`, gated by `scripts/run-program-surface-conformance.py`; under `native`
sections 1–4 and the refusal of `compile_kernels` with `compiler_unavailable`). Go and
TypeScript do not simulate and register the three codes only.

### 5.58 Document Source Formats: the Golden Set (normative)

**Decision pinned.** An `.esm` document has two source formats besides JSON:
Markdown, with LaTeX math and remark-directive directives, and Typst. The
notation is the table in `formal/Esm/Document/Notation.lean`; the Lean model
proves both formats lossless (printing a document and reading the text back
gives the document, after the canonical form) and proves that prose and labels
between the constructs never change what is read. A binding that prints or
reads either format reproduces the Lean model's printer and parser on the
golden set below: the same text, byte for byte, for every printed document, and
the same document, as JSON values, for every text read.

**Shape.** `tests/conformance/document_format/` holds six hand-picked case files
(`operators`, `names`, `variants`, `documents`, `units`, `refusals`; the contract
is the directory's `README.md`). A `print` case gives a canonical document with
its Markdown and Typst texts (and, for a case about the canonical form, the document as
written: units strings respelled, `neg` and `pow` rewritten, a `const` in the
dimensionless unit without its units); a `variant` case gives a hand-written spelling, the
document it reads as and the canonical text it normalizes to; a `refusal` case
gives input that is refused and the code reported: `removed_op` (§7.1) for an
operator removed from the format, in the call or the escape form, and
`parse_error` for malformed input. The cases cover every operator tier, the name
shapes and the collisions that force the explicit name form, every accepted
hand-written variant, the document constructs (front matter, descriptions,
declarations, equations, reactions, containers, definitions, rules, by-reference
subsystems, path-keyed blocks and the math of their expression-valued fields,
quoted flow-collection attributes, the plot shorthand beside the analyses block
it stands for), prose and label independence, and constants with units.

**Oracle.** Every expected text and value is generated by `esm-lean`
(`scripts/gen-document-format-fixtures.py`), never written by hand, so the tier
is reference-comparing: the oracle is the model the round-trip theorems are
about, outside every binding. `scripts/formal-audit.py fixtures`, run by the
Formal model workflow after `lake build`, regenerates the set in memory and
fails when a committed file no longer matches the model. The generator's
`--validate` compiles every printed Typst document with Typst 0.15.1 and renders
every piece of printed Markdown math in KaTeX in strict mode. The whole-corpus
round trip is generated at run time from `tests/` and is never committed.

**Adapters.** All five bindings implement the document format API (API_SPEC
§5.1: `print_markdown`, `parse_markdown`, `print_typst`, `parse_typst`,
`print_document`, `parse_document`, `print_math`, `parse_math`) and run the
golden set, the `math` field of every expression case through `print_math` and
back through `parse_math` to the case's equation in canonical form (a case
whose display depends on a definition is skipped, as no definition is in scope
there),
and the whole-corpus round trip, in one test file each:
`pkg/EarthSciAST.jl/test/document_format_test.jl` (Julia),
`pkg/earthsci-ast-ts/src/document-format.test.ts` (TypeScript),
`pkg/earthsci-ast-py/tests/test_document_format.py` (Python),
`pkg/earthsci-ast-rs/tests/document_format.rs` (Rust, in the `integration`
test binary) and `pkg/earthsci-ast-go/pkg/esm/document_format_test.go` (Go).
The round trip alone cannot see a printer and a reader that drift together, so
each file also has an optional comparison with the Lean model, run when
`ESM_LEAN` names a built `esm-lean` (`ESM_LEAN_SCRATCH` names its scratch
directory): over the whole corpus, the binding's canonical forms and printed
texts must equal what `esm-lean` writes, and its readers must read the
Lean-printed texts as `esm-lean` does. It is skipped without `ESM_LEAN`; the
Rust test is `#[ignore]`d and runs under `cargo test --test integration
document_format_matches_lean -- --ignored`. The blocking form of that
comparison, across every pair of participants, is the gate of §5.59.

### 5.59 Document Source Formats: the Cross-Binding Gate (normative)

**Decision pinned.** One participant prints and a different participant reads,
across the full matrix of the five bindings and `esm-lean`, on the whole
corpus, and the reference is computed from the corpus file by the Lean model.
A per-binding round trip compares a binding only with itself, so a printer and
a reader that drift together in one binding pass it; this gate is the check
that cannot be passed that way.

**Corpus.** Every `.esm` under `tests/` that is a JSON object (the corpus of
§5.58's round trip and of `formal/scripts/doc-corpus.py`), read at run time and
never stored.

**Rules.** For every corpus document `d`, both formats, every printer `P` and
every reader `Q` among the six participants, with `R(d)` the output of
`esm-lean canon` on the corpus file:

1. `canonicalize_document_P(d) == R(d)`;
2. `print_P(d)` is byte for byte the text `esm-lean` prints;
3. `parse_Q(print_P(d)) == R(d)`.

Documents compare as JSON values, with every number in its canonical kind
(§5.5.3.1: an integral value in Int64 is an integer, any other number a
binary64), so the int-or-float typing of a binding's JSON reader is not a
difference. There is no allowlist: a refusal, a missing output or a different
document anywhere in the matrix fails the gate.

**Harness.** `scripts/run-document-format-gate.py` (`print`, `parse`,
`compare`, and `all` to run every stage locally). Each binding has a batch
driver that prints a list of corpus files, or reads a list of printed texts,
in one process: `scripts/document_format_gate/python_driver.py`,
`scripts/document_format_gate/typescript_driver.mjs`,
`scripts/document_format_gate/julia_driver.jl`, the Rust binary
`earthsci-document-format-adapter-rust` (feature `conformance-adapters`) and
the Go command `pkg/earthsci-ast-go/cmd/esm-document-format`. A reader reads
each distinct printed text once; identical texts from different printers are
the same input. A driver that dies partway (a fatal stack overflow, say) fails
only the item it was on, which gets that error, and runs again on the rest.

**CI.** `.github/workflows/document-format-gate.yml` runs on every pull
request and every push to `main`, with no path filter: a print stage (one job
per participant), a parse stage (one job per participant, reading every
participant's texts) and a gate job that applies the three rules, writes the
printer-by-reader table to the job summary and fails on any failure. The parse
stage runs even when a print job failed, and the gate compares the participants
that did run, listing the missing ones as failures, so one broken job does not
hide the rest of the matrix. The gate job always runs and fails when either
stage did not succeed, so it cannot be skipped into a pass; it is the job to
make a required status check.

### 5.60 Rule Firings Write References (normative)

**Decision pinned.** A firing `match` rule replaces the matched node with a
reference to the rule (esm-spec §9.6.3 constraint 7), rules apply inside
definition bodies once per definition instance (esm-spec §9.6.4 rule 3), and the
elementwise lift keeps references (esm-spec §9.6.11). No step of loading or
flattening inlines a definition body, and eager expansion is retired.

**What is compared.** For every fixture under
`tests/conformance/expression_templates/` in which a rule fires, two goldens:

1. `emitted.esm` — `emit(load(fixture))`, byte for byte across all five
   bindings: the references firings wrote, the rewritten bodies, the variant
   names, and the referenced rules materialized without `match`, `where` and
   `priority`, in the order of esm-spec §9.6.4 rule 5.
2. `expanded.esm` — `Expand(load(fixture))`, structurally, under this
   revision's semantics (esm-spec §9.6.4 rules 3 and 4). For every fixture in
   which no match spans a definition boundary or lies inside the bindings of a
   reference the in-place engine left unexpanded, that is the tree the in-place
   engine produced, so the existing goldens MUST NOT be regenerated: that
   they still hold is the evidence that the reference form denotes what the
   inlined form meant (esm-spec §9.6.4 rule 3, "Equivalence"). A new fixture
   of that kind gains a golden generated by the in-place engine before the
   change. The cases that differ are pinned only in
   `opacity_rule_replacement/`: a compound pattern around another rule's
   replacement; a structured or ground pattern node at a definition parameter;
   a compound pattern across a reference to a definition whose body holds a
   rewrite-target op; and a rule on a core-op node inside the bindings of an
   authored reference that survives load, which now fires there where the
   in-place engine left the binding unrewritten. Its golden is written by
   hand under the new semantics, and the in-place engine fails it by design.

A harness MUST assert both. Asserting only the emitted golden would accept a
binding whose references denote the wrong body; asserting only the expanded
golden would accept a binding that still inlines.

**Non-vacuity.** The set MUST include a rule firing inside a definition body
(`rewrite_in_template_body`), two variants of one definition
(`template_instance_variants`), a single rewritten body registered as
`<name>.variant1` because an entry no reference reaches still references the
definition (`rewrite_shared_by_unreached_entry`), a nonterminating rewrite
detected through a body (`rewrite_depth_through_bodies`), a rewrite-target op
left in a body and refused by the build gate (`unlowered_in_template_body`),
and the pinned opacity cases (`opacity_rule_replacement`).

**The elementwise lift (esm-spec §9.6.11).** The `tests/conformance/flatten_wire/`
goldens are serialized after `Expand` and MUST NOT change: they are the oracle
that a lift which keeps references, reading bindings at the cell, denotes what
the lift of the expansion did. Each case gains a second golden, the flattened
equations with references kept and the reached registry entries, byte for byte
across bindings, and the set gains a case whose application binds an array to a
mixed parameter, pinning the `<name>.cellwise<k>` variant and its `p_cell`
parameter (`mixed_parameter_cellwise`). A case whose application binds arrays to a parameter the body never reads
(`unread_parameter`) pins that binding read at the cell like any scalar-role one, directly, through
a nested reference, and inside a cellwise variant's body, at one cell and at three. A structural time derivative inside a definition body is pinned by
a fixture whose flattened golden (after `Expand`) equals the expansion's
resolution. The rule promises equality in value, not node for node (a zero
term the expansion drops can stay in the body, esm-spec §9.6.4 rule 3); this
fixture binds no parameter that sits under a `D` to a time-invariant name, so
the two agree byte for byte as well: one `D` with `wrt` absent over a
parameter bound to a state, one over a parameter bound to an observed (chain
rule), one over a nested
reference (`<S>.ddt`), one `wrt` parameter bound to `"t"` in one instance and to
a spatial axis in another, and one that the table cannot answer, refused by
the build gate as its expansion is.

**What this category does not pin.** How a binding memoizes instances, and
whether its build compiles a referenced body once or once per call site:
esm-spec §9.6.4 rule 2 governs that. The observables are the two goldens and
the diagnostics.

### 5.61 Source Documents Loaded from Files (normative)

**Decision pinned.** A loader that reads a document from a path or a URL picks
Markdown for a `.md` name, Typst for a `.typ` name and JSON for every other
name, by the extension alone, at the root and at every ref site (esm-spec
§1.2.1). A source document its reader refuses as malformed fails as
unparseable JSON fails there: `parse_error` at the root, the mechanism's
unresolved diagnostic at a ref. A source document refused for a removed
operator keeps `removed_op` everywhere, as a JSON document carrying one does.

**Shape.** `tests/conformance/source_documents/` (contract in its `README.md`)
holds a Typst and a Markdown root that import an operator library and mount a
model written in the other source format, a JSON root that imports a `.typ`
library and mounts a `.md` model, a top-level mount of a `.typ` model and a
coupling import of a `.typ` coupling library, each with a JSON twin under
`twins/` where one exists, and the refusals of `json_content.typ` and
`json_content.md`, two files that hold JSON text: read by their extension they
are refused, at the root and at each ref site. `removed_op.typ` and
`removed_op.md` call the removed `fn`; they are refused with `removed_op` at the
root and at each ref site, and so is the JSON twin `twins/removed_op.esm` when
a definition import reaches it.

**Adapters.** `pkg/EarthSciAST.jl/test/source_documents_test.jl` (Julia),
`pkg/earthsci-ast-py/tests/test_source_documents.py` (Python),
`pkg/earthsci-ast-rs/tests/source_documents_conformance.rs` (Rust),
`pkg/earthsci-ast-ts/src/source-documents.test.ts` (TypeScript) and
`pkg/earthsci-ast-go/pkg/esm/source_documents_test.go` (Go).

### 5.62 Core Names Are Reserved (normative, esm 2.4.0)

**Decision pinned.** The closed §4.2 set is the **core operators**; every other
operator is a **defined operator**, given by definitions (esm-spec §9.6.12). A
definition whose `defines`, written or inferred, is a core op's name is rejected
at load with `operator_defines_core_op`; a rule whose `match` is rooted at a core
op defines no callable name and is exempt. `partial` and `integral` are defined
operators, not core ops.

**Fixtures.** `tests/conformance/expression_templates/operator_defines_core_op/`:
`fixture.esm` (an entry keyed `exp` with no `match`) and `explicit_defines.esm`
(an entry writing `"defines": "exp"`) are each refused with
`operator_defines_core_op` (`error.json`, `error_explicit_defines.json`);
`compound_rule_exempt.esm` (a rule keyed `exp` whose `match` is rooted at
`sqrt`) loads; `pre_2_6_gamma.esm` (an esm 2.5.0 entry keyed `gamma`, a name
that became a core op at 2.6.0) is refused with `operator_defines_core_op`
(`error_pre_2_6_gamma.json`) — a pre-2.6.0 definition of a new core op's name
does not keep its old meaning.
Every binding that loads documents MUST assert all four.

**Emitted rules are reference-only** *(esm 2.4.0, esm-spec §9.6.1 `reference_only`, §9.6.4
rule 5)*. `tests/conformance/expression_templates/reference_only_round_trip/`: `fixture.esm`
holds a referenced rule with a `where` and a compound rule keyed `exp` rooted at `sqrt`; its
`emitted.esm` writes both `reference_only`, and every binding re-emits `emitted.esm` byte for
byte (emit → load → emit is exact). `constrained_match_scope` is no longer exempt from the
emit-idempotency property of §9.6.7.

### 5.63 Intermediate Equations of an Operator Model (normative)

`tests/conformance/placeholder_instances/` pins esm-spec §6.4, "Intermediate
equations": an observed unknown of an operator model that depends on `_var`
exists once per state `operator_compose` matches, in the instance scope of that
state (`Advection.Chemistry.O3.flux`).

`manifest.json` has two lists. Every entry of `cases` flattens, and gives the
names of its states and of its observeds, in order, and both sides of every
equation, in order, with references expanded; `comparison` says how a binding
reads each. `merged_variable_renames` is that field of the flattened metadata:
the authored name of an intermediate maps onto its instance while it has one,
so a test or a caller that holds the authored name reads it (§5.35), and is
absent when it has several. `placeholder_instances` is the metadata's record of
every such intermediate, by its authored name, with its instances in the order of
the matched states: one, several, or none. `warning` is the code of the only
warning flatten may report, and `warning_names` the unmatched variables it names:
no instance is ever among them. `validate()` reports no error for a case. Every entry of `refusals` is
refused by flatten with `code`, and the message contains each of
`message_names`. Refusals are required of flatten only: what `validate()`
reports for one is not compared, so a binding whose `validate()` defers a deep
reference to flatten conforms.

The expected systems are written by hand, not recorded from a binding. Pairs
that differ in one thing keep a binding from passing by accident: one state and
several give the same names; `require_match_satisfied` and
`no_partial_merge_warning` hold only when instances are left out of the count;
`authored_name_one_state` and `ambiguous_in_equation` read the same reference;
`state_merged_away_*` and `bare_name_other_entry_*` differ in the order of their
entries only.

`no_state_left`, `no_state_left_reader` and `no_state_left_no_merge` give the
operator model a target whose only state was merged away: nothing written on
`_var` is left, a reader of an intermediate is refused, and the entry is reported
as one that merged nothing unless it says `require_match: false`.
`operator_onto_operator` keeps a binding from removing such equations too early:
there they are still to be matched.

`species_without_an_equation` has a species in no reaction, which is matched, and
one held fixed, which is not. It follows from §6.4 that a species a constraint
equation defines is not matched either, but no case pins it: where the flattened
system lists such a species is open (how a reaction system's
`constraint_equations` join the derived model, esm-libraries-spec), and the
bindings differ. Rust lists it with the observed unknowns, Python, TypeScript and
Go with the states, and Julia's flattened system has no constraint equation.

**All five bindings** are in scope, because the expansion is a rewrite.

### 5.64 Axes of the Placeholder, and Another Operator Model's Intermediate (normative)

`tests/conformance/placeholder_axes/` pins two rules of esm-spec §6.4. An operator
model written on some axes applies to a state that has more, and each
intermediate gains the state's added axes after its own ("Axes of `_var`"). An
operator model that reads an intermediate of another one, composed onto the same
system, reads the instance for the same state ("Another operator model's
intermediate").

Every entry of `cases` flattens to the named states and observeds, in order, with
the declared `shapes`. How the equations of an instance with added axes are
written is compared only by an entry's `references`, because a binding may write
them as a lift or hold the operator model once with the axes beside it. A binding
with an evaluator runs the inline tests of the fixture instead, whose values are
computed by hand and confirmed with the operator models written out per state;
TypeScript and Go check that flatten gives the names and shapes and that
`validate()` reports no error. Every entry of `refusals` is refused with `code`, at load for
`placeholder_version_too_old` and `undefined_index_set` and at flatten for
the others, and the message contains each of `message_names`.

`references` holds in a binding whose flattened system carries operator
references (Rust and Julia). A definition is read for the added axes once, and
the copies of an equation reference that reading: no flattened equation contains
an operator of `only_in_definitions`, each of which stands in some carried
definition, and the right-hand sides of the equations of each list in
`same_definitions` reference the same definitions, at least one.

`scheme_on_the_placeholder` and `state_with_its_axes_in_another_order` have one
operator model and differ in the order of the state's axes.
`axis_the_operator_uses` keeps a binding from adding every axis the intermediate
does not have. `reads_another_operator_through_a_parameter` has its entries in the
reverse order, and fails in a binding that looks for the dependence on `_var`
before the parameter is replaced.

**All five bindings** are in scope.

## 6. CI Integration

### 6.1 GitHub Actions Workflow

The `.github/workflows/conformance-testing.yml` workflow:

1. **Individual Tests**: Each binding's job runs that binding's own test suite
2. **Shared Fixtures**: The same job then runs every shared fixture once
   (`--binding-only`, §4.5), grades it against its golden or pin, and uploads the
   outputs as the artifact `binding-conformance-<binding>`
3. **Comparison**: `standard-conformance-testing` downloads those artifacts, runs
   the harness self-tests, and compares the bindings (`--compare-only`)
4. **PR Comments**: Posts conformance status on pull requests, naming any binding
   that was not run
5. **Failure Detection**: Fails if critical divergences are detected, or if any
   binding's own job failed or was cancelled

The shared fixtures run on one version per binding:

| Binding | Job | Version |
|---|---|---|
| Julia | `julia-checks` | the current release |
| TypeScript | `typescript-tests` | the newest long-term-support Node |
| Python | `python-tests` | the newest Python 3 |
| Rust | `rust-tests` | `stable` |
| Go | `go-tests` | `stable` |

### 6.2 Triggering

Conformance tests run automatically on:
- Pushes to `main` or `develop` branches
- Pull requests affecting `pkg/`, `tests/`, or `scripts/`
- Manual workflow dispatch

### 6.3 Workflow Dependencies

```yaml
standard-conformance-testing:
  needs: [changes, julia-checks, julia-tests, typescript-tests, python-tests, rust-tests, go-tests]
  if: ${{ always() && needs.changes.result == 'success' }}
```

A pull request that changes files of only some bindings runs only their jobs. The
comparison still runs, over the bindings that ran, and reports the others as not
run. It fails when any of the binding jobs it needs failed or was cancelled,
whatever the outputs say: the numerical tiers are graded only in those jobs.

## 7. Error Handling and Reporting

### 7.1 Standard Error Codes

Validation tests must use these standardized error codes:

| Code | Category | Description |
|---|---|---|
| `schema_validation_failed` | Schema | JSON Schema validation error |
| `equation_count_mismatch` | Structural | Unknowns vs equations mismatch (esm-spec §4.9.4). Since 1.0.0 there is no declared `state` type to count: ODE-state-ness is derived from the equations being counted (§6.3.1), so the balance is over ALL unknowns and ALL equations. Two layers (Q-134): `validate()` counts each top-level model together with its inline subsystems at every depth, skipping a model a coupling entry names and an operator (`_var`) model, pointer `/models/<M>`; flatten counts the whole flattened system once, leaving out a reaction-system species no equation targets (esm-libraries-spec §4.6.1), and refuses with this code. |
| `undefined_variable` | Structural | Equation references undeclared variable |
| `undefined_species` | Structural | Reaction references undeclared species |
| `undefined_parameter` | Structural | Rate expression references undeclared parameter |
| `undefined_system` | Structural | A **DIRECT system reference** names a system that does not exist — i.e. the bad name sits in a `coupling[i].systems[j]` slot (`couple`, `operator_compose`). Pointer: `/coupling/i/systems`. The system position is itself a dot path of arbitrary depth (esm-spec §4.9.2) — walk it before reporting. |
| `unresolved_scoped_ref` | Structural | A **SCOPED `System.var` REFERENCE** does not resolve — the bad name sits inside a scoped reference (`variable_map`'s `from`/`to`, a connector `expression`, a `transform`). Pointer: the slot holding the reference, e.g. `/coupling/i/from`. Scoped references are ARBITRARY DEPTH (esm-spec §4.6, §4.9.2); a resolver must walk every segment, not split on `.` and take `[0]`/`[1]`. |

**Choosing between the two (settled 2026-07-14 — the corpus previously contradicted itself).**
The code is fixed by the **syntactic construct that carries the bad name**, NOT by the semantic
fact that a system happens to be missing. A missing system reached through a `variable_map`'s
`from: "NoSuchSystem.T"` is an `unresolved_scoped_ref` at `/coupling/i/from` — the slot holds a
*scoped reference*, and the resolver fails walking its first segment. The same missing system
named in an `operator_compose`'s `systems: ["M", "NoSuchSystem"]` is an `undefined_system` at
`/coupling/i/systems`. This is decidable locally from the construct, which is what makes it
implementable. Three fixtures pin the contract and now agree:
`undefined_system.esm` (an `operator_compose` → `undefined_system` @ `/coupling/0/systems`),
`unresolved_scoped_ref.esm` and `unresolved_scoped_ref_missing_system.esm` (both `variable_map`
→ `unresolved_scoped_ref` @ `/coupling/0/from`). Previously `undefined_system.esm` was itself a
`variable_map`, so its `undefined_system` pin was **unsatisfiable by construction** — no binding
ever emitted it, and the code had zero real coverage.
| `unresolved_subsystem_ref` | Structural | A §4.7 subsystem `ref` does not resolve — the target file does not exist, or is not reachable. **Canonical spelling.** (Formerly also spelled `ref_not_found`; see §7.1.3.) |
| `ambiguous_subsystem_ref` | Structural | A §4.7 subsystem `ref` resolves to a file containing zero, or more than one, top-level model/reaction system, so the mount target is not unique. **Canonical spelling.** (Formerly `ref_ambiguous_system`; see §7.1.3.) |
| `null_reaction` | Structural | Reaction with both null substrates and products |
| `equation_defines_parameter` | Structural | An equation's left-hand side names a parameter — bare, indexed, inside a `faq`, through a scoped reference into a subsystem, or under a time derivative `D(·)` (esm-spec §6.3.1). Pointer: the equation's `lhs`. Every binding rejects it in validation and refuses to build it; none may drop the equation or let it override the parameter. |
| `unbound_index_symbol` | Structural | A string subscript of an `index` on an equation's left-hand side names no declared variable or metaparameter and is bound by no enclosing left-hand-side `faq` and, for the bare-index definition, by no right-hand-side `faq` `output_idx` (esm-spec §6.3.1). Pointer: the equation's `lhs`. |
| `event_affects_parameter` | Structural | An event `affects` LHS names a parameter; parameter mutation belongs in the parameter's own `update` (esm-spec §5.4) |
| `event_var_undeclared` | Structural | Event affects undeclared variable. NOT emitted for `_var` (esm-spec §6.4, §4.9.1) or for the independent variable. |
| `equation_count_mismatch` (see above) | Structural | Unknowns vs equations. Algebraic and expression-LHS equations COUNT (esm-spec §4.9.4). |
| `unit_dimension_mismatch` | Units | Dimensional analysis failure — a PROVABLE inconsistency (esm-spec §4.8.4). Emitted by the structural layer as `unit_inconsistency`. Hard error. |
| `removed_op` | Structural | **Hard error.** A document uses an `op` spelling, or a top-level field, that was REMOVED rather than deprecated: `arrayop` (the pre-0.8.0 spelling of `faq`, removed at esm 0.8.0); and, removed at esm 2.0.0, `aggregate` (the pre-1.1.0 spelling of `faq`, a deprecated alias from 1.1.0, which the codemod renames to `faq`), the ops `fn`, `table_lookup`, `skolem`, `rank`, `argmin`, `argmax`, `intersect_polygon` and `polygon_intersection_area`, and the `function_tables` block. It MUST be rejected BY NAME at the wire boundary, before schema validation, not left to fall through: each removed op is a well-formed identifier, so esm-spec §4.2 would otherwise admit it as an OPEN rewrite-target op, load it silently, and fail much later (or never) as `unlowered_operator`. The message names the op or field and the offending path, and for a 2.0.0 removal points at the offline codemod (`python -m earthsci_ast.migrate`, module `earthsci_ast.migration`), which rewrites a 1.x document onto the `lib/*.esm` definitions. A binding's `migrate()` refuses such a document with this code rather than rewriting it. Julia's removed `call` op (v0.3.0) is the precedent. Fixtures: `tests/invalid/faq/arrayop_op_removed.esm` and `tests/invalid/removed_ops/removed_op_<name>.esm`, one per 2.0.0 removal, each pinned `parse_error` (§7.1.2); `tests/conformance/removed_spellings/` covers the two removed `faq` spellings in a referenced child. |
| `faq_version_too_old` | Structural | **Hard error.** A document spells `"op": "faq"` while declaring `esm` below 1.1.0. `faq` arrives at esm 1.1.0, the same version gate the top-level `solver` block follows (esm-spec §2.2.4). The rule is transitive through lowering: a document whose EXPANDED form contains `faq` declares 1.1.0 even when its authored bytes do not. Fixtures: `tests/conformance/removed_spellings/` (case `faq_requires_v11`). |
| `deprecated_op` | Structural | **WARNING, not an error.** A document spells a deprecated op (esm-spec §4.2 "Deprecated ops"): `neg`, the word spelling of unary `-`, or `pow`, the word spelling of `^` (or `neg` as a `broadcast` `fn`). At the wire boundary, in the same pass as the `removed_op` check and on every document a load touches, the loader REWRITES each well-formed use to its replacement (`neg(x)` → `-(x)`, `pow(x, n)` → `^(x, n)`, `fn: "neg"` → `fn: "-"`), keeping every other field of the node, and reports this once per DOCUMENT, naming every rewritten node as `<pointer> (<spelling>)`: its RFC 6901 JSON pointer (`~` and `/` in a key escaped) followed by `neg`, `pow` or `broadcast fn neg`. A use with the wrong operand count (a `broadcast` of `neg` with other than one operand included) is left as written, so its arity error is unchanged. The reference-preserving emit path (`emit_document`) applies the same wire boundary as a load. No value changes, and neither spelling survives into the loaded or emitted document or the canonical form. The spellings join `removed_op` in a later major version. Fixtures: `tests/conformance/scalar_operator_semantics/fixtures/pow_alias.esm`, the `negated` observed of `scalar_operator_semantics.esm`, and the `fn: "neg"` broadcast of `tests/fixtures/faq/27_broadcast_unary.esm`. |
| `deprecated_system_kind` | Structural | **WARNING, not an error.** A model declares `"system_kind": "pde"`, a kind esm 2.4.0 dropped (esm-spec §6.3.1). The loader reports this once per DOCUMENT, naming every such model by the JSON pointer of its `system_kind` field, and keeps the field as written (emit writes it back). The declared value is ignored: the declared kind reads as absent, the model is its derived kind (`sde`, `nonlinear` or `ode`), and `system_kind_mismatch` is never reported for it. Fixture: `tests/conformance/classification/fixtures/system_kind_pde.esm` (`DeclaredPde`). |
| `deprecated_records_per_sample` | Structural | **WARNING, not an error.** A document carries the deprecated `from.records_per_sample` or `temporal.records_per_sample` (esm-spec §8.3, §8.5.1); the number of records a data-fed parameter receives is now said by its record shape, whose first axis is a record axis (`"records": true`) or not. The loader reports this once per DOCUMENT, naming every place the field is written (a model variable's rule, a reaction-system parameter's rule, or a source's `temporal`), and keeps the field as written. The field is no longer obeyed, only checked: a written value other than the count the record shape gives is the hard error `records_per_sample_invalid` — so a pre-record-axis document writing `2` over a plain size-2 first axis, which used to receive the pair, is now refused (a breaking change, made with the esm 2.0.0 break; the fix is `"records": true` on that axis). The fields are REMOVED at esm 3.0.0. Fixtures: `tests/conformance/records_per_sample/`. |
| `unit_parse_error` | Units | Unrecognized unit string — does not parse under the esm-spec §4.8.2 grammar, or names a symbol absent from the §4.8.1 registry. Hard error, NOT a warning. |
| `units_dimensionless_literal_mismatch` | Units | **WARNING, not an error.** A check site (an equation, initialization equation or constraint equation, or a reaction rate, of any model or reaction system, inline subsystems included) that the current neutral-literal rule passes or skips fails once every bare numeric literal other than zero is read as dimensionless at scale 1 (esm-spec §4.8.6). Emitted once per site on `unit_warnings`, with `path` the site's pointer (`/models/<M>/equations/<i>`, `/models/<M>/subsystems/<Sub>/initialization_equations/<i>`, `/reaction_systems/<S>/reactions/<i>`, …), and never changes `is_valid`. A site the current rule already rejects carries no warning. A future version of EarthSciAST makes the dimensionless-literal rule the rule, and these sites become `unit_dimension_mismatch` errors. Fixtures: `tests/conformance/dimensionless_literal/` (its golden pins the exact warnings of every `tests/valid` file). |
| `operator_param_unread` | Structural | **WARNING, not an error.** A definition without `match` and not `reference_only` has a parameter whose name is no string anywhere in its `body` and no key of its `where` (esm-spec §9.6.1). Every binding's `validate` reports it once per parameter on the non-unit `warnings` list (never on `unit_warnings`), with `path` the pointer of the `params` entry (`/models/<M>/operators/<name>/params/<i>`, `/reaction_systems/<R>/operators/…`, `/operators/…` in an operator-library file), for the top-level block and each block of a component of `models` or `reaction_systems`, as loaded, and never changes `is_valid`. Fixture: `tests/conformance/operator_param_unread/` (`expected.json` pins the `(code, path)` pairs; all five bindings assert it). |
| `array_shape_mismatch` | Structural | An operand of a BARE array-level expression is declared over an index set the result is not shaped over (esm-spec §4.3.4). Operands align by index-set NAME: one declared over a SUBSET of the result's sets broadcasts along the missing axes and axis order is immaterial, but one carrying an EXTRA set has no axis to align to. Pointer: the containing expression field (`…/equations/i/rhs`, `…/variables/v/expression`). Both shapes are declared, so this is static — hard error, NOT a warning, and NOT a runtime concern. Fixture: `tests/invalid/array_broadcast/operand_index_set_not_in_result.esm`. The same code refuses a right-hand side whose extents are not the declared ones, and an initial condition that sets a cell its target does not have (esm-spec §6.3, §11.4.3): by `validate()` where every extent is known at load, with a definition application followed or left to the build, and at flatten in every binding. Fixtures: `tests/invalid/array_broadcast/*_extent_mismatch.esm`; values and refusals: `tests/conformance/declared_shape_cover/`. |
| `observed_cycle` | Structural | A dependency cycle among a model's OBSERVED unknowns (esm-spec §4.9.6): each observed on the cycle is defined by an equation whose RHS names the next, so no evaluation order satisfies every definition. Decidable from the equations alone — hard error in `validate`, in EVERY binding, executing or not. Pointer: `/models/<M>` (a cycle belongs to no single equation). `details.cycle` is the path in traversal order with the entry node repeated to close it — a PATH, so it is ordered semantically, not by §7.1.0. The self-edge of a §4.3.1.1 recurrence CANDIDATE is dropped (§5.19.5); every other self-reference (`x ~ x + 1`, `s ~ s + 1`) is a cycle of length one and IS reported. Fixture: `tests/invalid/observed_cycle_array_elementwise.esm`. |
| `circular_dependency` | Structural | A cycle among OBSERVED unknowns (esm-spec §4.9.7) that crosses a scope boundary: two top-level models, or a model and one of its subsystems. The graph is §4.9.6's, built over the whole document: nodes are observeds by full scoped name, and `V → W` when `W` occurs in `V`'s defining RHS. States, parameters, species, algebraic unknowns and undefined unknowns are not nodes, so reading them is never an edge. A cycle inside one model or subsystem is `observed_cycle`. Hard error in `validate` in EVERY binding; Rust and Python also refuse at load. Pointer: `/models`. `details.cycle` is the scoped names on the cycle with the entry node repeated, found by the pinned depth-first search of §4.9.7. Fixtures: `tests/invalid/circular_coupling.esm`, `tests/invalid/circular_coupling_subsystem.esm` (invalid); `tests/valid/cross_model_state_reads.esm`, `tests/valid/cross_model_mixing_observed_state_cycle.esm`, `tests/valid/cross_model_observed_reads_no_loop.esm` (valid). |
| `ragged_values_not_gathered` | Structural | A `faq` that is not a value-invention node ranges over a `kind: "ragged"` index set, but its body never reads that set's `values` array (esm-spec §4.3.1 "Ragged ranges", §5.6.4). The range binds the POSITION k in 1..offsets[parent], so the body reads positions where members were meant — a plausible wrong number rather than a failure. Hard error in `validate()` in EVERY binding. Pointer: the containing expression field (`…/equations/i/rhs`). Fixture: `tests/invalid/faq/ragged_values_not_gathered.esm`. |
| `faq_bare_array_operand` | Structural | A `faq`'s `expr` or `filter` reads a variable declared with a non-empty `shape` by bare name in an elementwise position (esm-spec §4.3.1, §5.6.4). The read must say which of the node's symbols the variable's axes are, `index(v, i, …)`. `validate()` in every binding, on the authored equations of every model and inline subsystem, a definition application opaque; refused at build by every evaluating binding on the flattened, definition-expanded system. A derivative's left-hand side exempts nothing. Fixtures: `tests/invalid/faq/bare_array_operand_*.esm`. |
| `faq_array_body` | Build | A `faq` with no output index has a computed or literal array, of one element included, in an elementwise position of its `expr` or `filter` (esm-spec §4.3.1, §5.6.4). Refused at build by every evaluating binding, a definition application that computes the array included. Fixtures: `tests/conformance/build_refusals/invalid/*_reduction_body.esm`, `array_in_reduction_filter.esm`. |
| `output_index_without_range` | Structural | A `faq`'s `output_idx` names a symbol with no `ranges` entry, in a node with neither `key` nor `distinct` (esm-spec §4.3.1). Reported and refused as `repeated_output_index` is. Fixture: `tests/invalid/faq/output_index_without_range.esm`. |
| `repeated_output_index` | Structural | A `faq`'s `output_idx` names one symbol more than once (esm-spec §4.3.1). `validate()` in every binding, at the containing expression field; refused at flatten too. Fixture: `tests/invalid/faq/repeated_output_index.esm`. |
| `recurrence_not_wellfounded` | Structural | A causal self-read (esm-spec §4.3.1.1) that is not strictly earlier along exactly one axis: a read provably at the same cell or later on its axis, an index argument that is not affine in its frame symbol with coefficient 1, an offset on more than one axis, self-reads disagreeing on the axis, a bare read of the variable in its own RHS, a recurrence axis that is ragged / derived / strided or does not start at 1, or an output index with no declared range. Hard error in EVERY binding, executing or not (§5.19.5) — the pre-1.0 behaviour was a plausible wrong number. Pointer: the containing expression field (`…/equations/i/rhs`). |
| `recurrence_unsupported_form` | Structural | A self-read the runtime cannot restrict to one cell: reached through a `makearray` region value or a `reshape`/`transpose`/`concat` operand, or in an equation whose RHS is not a `faq` over the variable's frame or whose output ranges are not statically resolvable (esm-spec §4.3.1.1). Distinct from `recurrence_not_wellfounded`: the READ is causal, the CARRIER cannot sequence it. |
| `recurrence_group_axis_mismatch` | Structural | The members of a recurrence group (esm-spec §4.3.1.2) — array observeds that read one another only through `index`, each read strictly earlier along one shared axis or, acyclically, at exactly the cell being written — do not share one cell frame (the same `output_idx` and ranges, compared as resolved bounds) and one recurrence axis. Pointer: the RHS of the first member, in equation order, whose frame differs from that of the first member, in equation order, that has a recurrence axis. |
| `unknown_override_key` | Structural | An inline test's `initial_conditions` or `parameter_overrides` key that matches no declared name under esm-spec §6.6.2 rules 1-3. Names are qualified by component and inline subsystem, and a trailing element suffix (`u[1]`) is removed from the key first. Pointer: the key, e.g. `/models/M/tests/0/parameter_overrides/rx`. Only the unknown case is a validation error; ambiguous and colliding keys stay runtime diagnostics (§5.15). A document with an unresolved `{ref}` mount skips the check. Fixtures: `tests/invalid/unknown_override_key_*.esm`. |
| `array_override_without_shape` | Structural | An inline test supplies an array in `initial_conditions` or `parameter_overrides` for a target without a non-empty `shape` (esm-spec §6.6.2). Pointer: the override key. Fixture: `tests/invalid/array_override_without_shape.esm`. |
| `assertion_rank_mismatch` | Structural | An assertion whose form does not match the declared rank of the variable it names (esm-spec §6.6.5): pointwise on a variable declared with a non-empty `shape` (unless the target is an element name such as `u[1]`), or `coords` / `reduce` on a variable declared without one. Checked for targets the asserting component declares by a bare name. Pointer: the assertion, e.g. `/models/M/tests/0/assertions/0`. Fixtures: `tests/invalid/assertion_rank_mismatch_*.esm`. |
| `assertion_coords_invalid` | Structural | An assertion's `coords` (esm-spec §6.6.5 convention 1) names a key that is not an index set of the target's declared `shape`, pins a position whose resolved index `ceil(c − 1/2)` lies outside `1..size`, or leaves an axis of extent > 1 unpinned. Checked for the targets `assertion_rank_mismatch` checks. `validate()` reports an unknown key always and the other two whenever the axis has a load-time extent; for an axis sized only at build the inline-test runner refuses the assertion with the same code. Pointer: the assertion, e.g. `/models/M/tests/0/assertions/1`. Fixtures: `tests/invalid/assertion_coords_invalid_*.esm`. |
| `inline_array_shape_mismatch` | Structural | Inline array data — a shaped variable's `default`, or a test's `parameter_overrides` / `initial_conditions` value — that does not match the declared `shape` after metaparameter folding: a wrong extent, a wrong rank, or a ragged array (esm-spec §6.3, §6.6.2). `validate()` reports it whenever every axis of the shape has a load-time extent; otherwise the build refuses it with the same code (§5.28.4). Pointer: the value, e.g. `/models/M/variables/p/default`, `/models/M/tests/0/parameter_overrides/p`. Fixtures: `tests/invalid/inline_array_shape_mismatch_*.esm`; build half `tests/conformance/pde_inline_array_overrides/` (`refusals`). |
| `reference_mentions_time` | Structural | An inline analytic assertion reference reads the document's independent variable free (`domain.independent_variable`, default `t`, esm-spec §6.6.5). Declared assertion target dimensions are in scope, including a dimension whose name matches the independent variable. Pointer: the assertion's `reference` field. Fixtures: `tests/invalid/reference_mentions_time.esm` and `tests/invalid/reference_mentions_renamed_time.esm`. |
| `reserved_variable_name` | Structural | A declaration spelled with a globally-scoped name — the document's independent variable (`domain.independent_variable`, default `"t"`) or the §6.4 `_var` placeholder (esm-spec §4.9.1.1). Both are in scope in every model and resolve BY NAME, so the declaration is unreachable and every reader silently gets the implicit symbol instead. Covers all three declaration maps: `models[M].variables` (recursing into every INLINE subsystem, at any depth), `reaction_systems[S].species`, `reaction_systems[S].parameters`. Pointer: the offending key, e.g. `/models/M/variables/t`, `/models/M/subsystems/S/variables/t`. Hard error in EVERY binding — the pre-fix behaviour was a validated document whose equations silently read the simulation clock. The reserved set FOLLOWS the document, exactly as `reserved_index_symbol` does; a binding that hard-codes the literal `"t"` fails `tests/valid/independent_variable_renamed.esm`. |
| `dotted_declaration_key` | Structural | A key containing `.` in a map whose keys scoped references walk (esm-spec §4.9.1.3): the top-level `models`, `reaction_systems` or `coupling_roles`, or a component's `subsystems`, `variables`, `species` or `parameters`, at any depth. The walk splits a reference on `.`, so such a key is unreachable and can collide with a path it does reach. The schema refuses it too (`$defs/ComponentKey`); `validate()` reports it as this structural finding as well, and a build refuses the document with it. Pointer: the key, e.g. `/models/A.B` or `/models/M/variables/x.y`. Fixtures: `tests/invalid/dotted_declaration_key_model.esm`, `tests/invalid/dotted_declaration_key_variable.esm`. |
| `dotted_independent_variable` | Structural | `domain.independent_variable` contains `.` (esm-spec §4.9.1.5). Every flat name of a declared variable contains a `.`, so a dotted independent variable can spell one (`A.x` is both time and model `A`'s `x` after flattening). The schema refuses it too (a pattern on `independent_variable`); a loader, `validate()`, and a build or flatten refuse it with this code. Pointer: `/domain/independent_variable`. Fixture: `tests/invalid/dotted_independent_variable.esm`. |
| `empty_declaration_key` | Structural | An empty key in a map whose keys scoped references walk, the maps of `dotted_declaration_key` (esm-spec §4.9.1.6): the empty string is not a usable path segment. The schema refuses it too (`$defs/ComponentKey`); a loader, `validate()` and a build refuse it with this code. Pointer: the key, e.g. `/models/` for a model keyed `""`. Fixture: `tests/invalid/empty_declaration_key.esm`. |
| `duplicate_component_key` | Structural | A key that names both a top-level model and a top-level reaction system (esm-spec §4.9.1.4). The first segment of a scoped reference is looked up in either map, so they share one namespace and the reference would be ambiguous. `validate()` reports it as a structural finding, and a build refuses the document with it. Pointer: the reaction system, e.g. `/reaction_systems/X`. Fixture: `tests/invalid/duplicate_component_key.esm`. |
| `array_default_without_shape` | Structural | Inline array data as the `default` of a variable that declares no `shape` — omitted, `null` or empty (esm-spec §6.3). Inline array data is a shaped variable's value, so with no shape there is nothing for it to fill and no scalar reading of it. Covers both declared types and the `variables` of every INLINE subsystem, at any depth. Pointer: the offending `default`, e.g. `/models/M/variables/k/default`, `/models/M/subsystems/S/variables/x/default`. Hard error in every binding, and a structural check rather than a schema constraint because whether an array is legal depends on the sibling `shape` field. Fixture: `tests/invalid/array_default_without_shape.esm`. |
| `conflicting_derivative` | Structural | A species is both the left-hand side of an explicit `D(X, t)` equation of a model and a reactant or product of a reaction, and no one `operator_compose` entry names both components (esm-libraries-spec §4.7.5, "Conflict detection"). It spans two top-level blocks, so it is reported at the document root, `""`, once per species. A document that still holds a `coupling_import`, whose library may supply that entry, is left to flatten. Flatten uses the same code for two equations of one variable, derivatives or definitions, that an `operator_compose` matches but that do not write the same elements in the same loops: it MUST refuse them, neither adding the right-hand sides nor keeping both equations (esm-libraries-spec §4.7.1 step 3). Fixtures: `tests/invalid/conflicting_derivative.esm`, `tests/invalid/conflicting_derivative_separate_composes.esm`, `tests/coupling/compose_per_cell_partial_range.esm`. |
| `duplicate_node_id` | Structural | Two or more expression nodes in one document carry the same `id` (esm-spec §4.7). Reported at the pointer of EVERY node carrying the duplicated `id`, so no traversal order decides which one is the duplicate; the `id` is in the details. Fixture: `tests/invalid/duplicate_node_id.esm`. |
| `variable_bound_shape_mismatch` | Structural | A variable's `lb` or `ub` references a variable whose declared shape is neither scalar nor the bounded variable's declared shape (esm-spec §6.3.2 rule 2). Shapes compare by ordered index-set name, so equal extents over different index sets still mismatch. Pointer: the offending bound, e.g. `/models/M/variables/x/ub`. Fixtures: `tests/invalid/variable_bound_shape_mismatch.esm`, `tests/invalid/variable_bound_shape_mismatch_axes.esm`. |
| `variable_bound_circular` | Structural | A variable's `lb` or `ub` refers to the variable itself, or to an observed whose definition depends on it, transitively through observed definitions (esm-spec §6.3.2 rule 3). Pointer: the offending bound. Fixtures: `tests/invalid/variable_bound_circular_self.esm`, `tests/invalid/variable_bound_circular_observed.esm`. |
| `variable_bounds_inverted` | Structural | Both bounds of a variable are numbers and `lb > ub` (esm-spec §6.3.2 rule 4); `lb == ub` is legal. Pointer: the variable, e.g. `/models/M/variables/x`. Fixture: `tests/invalid/variable_bounds_inverted.esm`. An unresolved bound reference is `undefined_variable` at the bound (`tests/invalid/variable_bound_unresolved.esm`). |
| `variable_bounds_version_too_old` | Structural | A file declaring `esm` below 2.1.0 carries `lb` or `ub` on a variable, or one declaring `esm` below 2.7.0 writes a bound in the expression form (esm-spec §6.3.2). Rejected at load, before schema validation, at the first such field; each file is held to its own declared version, and saving raises the version to the floor. Fixtures: `tests/invalid/variable_bounds_version_too_old.esm`, `tests/invalid/variable_bound_expression_version_too_old.esm`. |
| `special_function_version_too_old` | Structural | A file declaring `esm` below 2.6.0 has an expression node whose `op` is `gamma`, `loggamma`, `erf` or `erfc` (esm-spec §4.2 "Version gate"). Rejected at load, at the first such node in pre-order; each file is held to its own declared version, and saving raises the version to 2.6.0. Fixture: `tests/invalid/special_function_version_too_old.esm` (`resolver_only`). |
| `enum_duplicate_value` | Load | Two symbols of ONE `enums` entry map to the same integer (esm-spec §9.3, §5.26.5). Raised on the block itself, whether or not an `enum` op names either symbol; `0` is a value like any other. Values MAY coincide across different enums. Hard error in every binding. Fixtures: `tests/invalid/enum_duplicate_value.esm`, `tests/invalid/enum_duplicate_zero_value.esm` (`resolver_only`). |
| `join_key_kind` | Structural | A `join.on` key that names a range over a `kind: "ragged"` or `kind: "derived"` index set directly — the range's loop symbol, or the index set's name (§5.5.8 "Direct keys at ragged and derived ranges are refused"). A declared data column over such a range, such as a derived set's `member_factor`, is not refused. Reported by `validate()` at the containing equation field; an evaluating binding's build refuses the same document with the same code. Fixtures: `tests/invalid/faq/build_time/join_key_kind_*.esm`. |
| `float_join_key` | Build | A DECLARED data column used as a `join.on` key (an ingested column, a caller-provided factor, a shaped parameter carrying inline data, or a `const`-defined unknown) holds a value that is not finite and exactly integral at a position the node's range reads (§5.5.8, §5.5.1 rule 1). Raised at build by every evaluating binding, naming the column, the position and the value; never a declined gate. A computed key column is exempt (§5.5.8). Fixtures: `tests/conformance/join_keys/`. |
| `pushdown_computed_cell_position` | Build | The projection-pushdown desugar found a binning `faq` that reads a cell-axis array at a computed cell position (`index(F, c + 1)`, or any subscript that mentions the cell symbol without being it), which the compact derived axis cannot re-point (§5.5.7). Hard error naming the array and the subscript. Fixture: `tests/conformance/pushdown/fixtures/pushdown_computed_cell_position.esm`. |
| `E_NO_DAE_SUPPORT` | DAE | A model's equations contain algebraic equations alongside differential ones, and DAE support is disabled in the binding (RFC §12). The error message must name at least one algebraic-equation path and the enabling knob. |
| `E_TREEWALK_RECUR_UNAVAILABLE` | Runtime | A causal self-read (esm-spec §4.3.1.1) named a position outside the recurrence axis, or a cell the sweep has not published yet. Fail-closed: never the §5.5.5 zero ghost, and never a bare NaN (a `max(x, 0)` in the body would launder one). See §5.19.4. |
| `E_TREEWALK_UNBOUND_NAME` | Runtime | An expression referenced a name bound in NO resolution scope — not the independent variable, a loop binder, a state, an observed, a parameter or a forcing channel. Fail-closed: never a NaN sentinel, which `max(x, floor)` or any comparison launders by DROPPING the operand rather than propagating it. The general case of the previous row. See §5.23. |
| `E_TREEWALK_UNRESOLVED_ORDER` | Runtime | An expression referenced a name the model DOES declare — a state, a parameter or an observed — for which no value existed at the point of evaluation. For an observed that means its defining rule had not run: the materialization order stalled, which is what an `observed_cycle` (esm-spec §4.9.6) looks like from inside the evaluator. Split out of `E_TREEWALK_UNBOUND_NAME` because reporting a DECLARED name as bound-by-nothing is a false statement about the document, and the name it lands on is whichever the walk reached first — routinely an innocent one (issue #181). A binding whose evaluator cannot tell whether the missing name is declared MUST NOT report `E_TREEWALK_UNBOUND_NAME` for it; reporting `E_TREEWALK_UNRESOLVED_ORDER`, or another runtime error that names the variable, is conforming. |
| `E_TREEWALK_INDEX_ON_SCALAR` | Runtime | A subscript was applied to a value with NO axes: `index(x, i, …)` where `x` is 0-D (esm-spec §4.3.4 — a scalar declares no index sets, so there is no axis for `i` to range over). Fail-closed: never the §5.5.5 zero ghost, which is the boundary convention for a gather that HAS an axis to fall outside of, and never a bare NaN, which `max(x, 0)` or any comparison launders into a plausible number. `index(x)` with no subscript is the identity and is NOT this condition — it is how a body reads an unshaped quantity through the gather spelling. A scalar at each cell has no axes even when a whole-box evaluator stores its varying values in an array: `index(index(x, i), i)` and `index(i, i)` are this condition (`tests/conformance/build_refusals/`). |
| `E_NONTRIVIAL_DAE` | DAE | Binding with trivial-DAE-only strategy (Go, Rust) found algebraic equations that could not be factored symbolically — cyclic observed equations, implicit residuals, or genuine algebraic constraints remain after observed-style `y ~ f(...)` substitution (RFC §12, `docs/rfcs/dae-binding-strategies.md`). The error message must name each residual equation path and point the user at a full-DAE-capable binding (Julia). |

#### 7.1.0 List-valued diagnostic details are sorted

A `details` field whose value is a list of names — `unknowns`,
`missing_equations_for`, `available_sources`, and the like — is ordered
**lexicographically by UTF-8 code point**, never in document declaration order.
Same rule, and same reason, as the classification goldens
(`tests/conformance/classification/manifest.json`): a cross-language contract
cannot depend on an ordering that not every binding can produce.

It is not merely inconvenient to require declaration order — for two of the five
bindings it is unavailable. Go decodes `variables` into a plain
`map[string]ModelVariable` and Rust into a `HashMap`; both discard JSON object
key order at parse time. Preserving it into the validator's model would mean
rebuilding those parsers around an ordered map, and the diagnostic's job is to
NAME the offending unknowns, not to reproduce the order the author wrote them
in. (This is separate from the round-trip contract, which does require key order
to survive `emit ∘ load` — that is served on the serialization path, not by the
validator's view of the document.)

#### 7.1.1 Units severity contract

Normative definition: **esm-spec §4.8**. Restated here because it is the contract the
shared corpus pins and the one the five bindings must not re-diverge on:

| Situation | Severity |
|---|---|
| Provable dimensional mismatch (all operand dimensions known, a §4.8.3 rule violated) | **hard error** — `unit_dimension_mismatch` / `unit_inconsistency` |
| Unresolvable or unreal unit string (`"not_a_unit"`, `"1/time"`) | **hard error** — `unit_parse_error` |
| Genuinely undeterminable dimension (symbolic exponent, op with no dimensional rule, undeclared operand) | **warning** — report `unknown` and SKIP the enclosing check |

A transcendental (`log`, `ln`, `exp`, `sinh`, …) applied to a dimensional argument is a
**provable mismatch**, not an undeterminable case (esm-spec §4.8.3). The strict-transcendental
set is CLOSED and `sqrt` is **not** in it — `sqrt` halves a dimension.

ANGLES are the one exception, and they are not optional: `sin`/`cos`/`tan` accept an **angle**
(`rad`/`deg`) as well as a dimensionless argument and return a dimensionless ratio, and
`asin`/`acos`/`atan` take a dimensionless ratio and RETURN an angle. Because `rad` is one of the
eight axes, a checker that demands a dimensionless argument for every transcendental rejects
`cos(θ)` — and with it the shipped `lib/solar.esm` and `tests/valid/lib_solar_subsystem_inclusion.esm`.

An undeterminable dimension MUST NOT be reported as *dimensionless* — that manufactures
false mismatches against well-formed files. An incomplete unit registry MUST NOT be
worked around by downgrading a severity; extend the registry.

Eight further pins from esm-spec §4.8, each of which a binding has violated:

| Pin | esm-spec | What went wrong |
|---|---|---|
| Exponents are **rational**, not integer | §4.8.2 | An integer-only grammar cannot parse `1/s^0.5` and — under hard-error severity — falsely rejects every SDE fixture in the corpus. |
| `*` and `/` are **one precedence level, left to right** | §4.8.2 | One binding parsed `J/mol*K` as `J/(mol*K)`, silently negating K's exponent into a plausible-looking wrong dimension. |
| **Unicode normalisation is mandatory pre-parse** (`²³`, `⁻`, `·`, `⋅`, `µ`/`μ`, `°C`, `Ω`) | §4.8.2 | `W/m²` and `J/(kg·K)` fail in every binding today. |
| **Unit strings carry dimensions only** — no species tags | §4.8.1 | `kg C/m^2` parses (whitespace = multiplication) as kg·coulomb·m⁻², a silently WRONG dimension. The species goes in the name/description. |
| **Counts are dimensionless**; the axes are exactly `m kg s mol K A cd rad` | §4.8.1 | A binding delegating to `pint` typed `molec` as substance and the unit `units` as micro-nit (a luminance), so `units/L` became `cd·m⁻⁵`. |
| **`DU` = 2.6867e20 m⁻²**, exactly; **no SI-prefix mechanism** | §4.8.1 | Two bindings shipped different Dobson roundings (2.6867e20 vs 2.69e20) and one compared to 1e-9 tolerance, so the same file errored in one and not the other. |
| A **numeric atom is legal only when it is spelled exactly `1`** | §4.8.2 | `(m/s)^-1/3` — what an author writes reaching for a rational exponent — parses as `((m/s)^-1)/3`, and FOUR bindings accepted it with THREE different meanings: Julia dropped the 1/3, Rust/Go/TS retained it, Python rejected the string. Two of those differ only in SCALE, which a dimensional checker cannot see. `^(-1/3)` is now the only spelling, and the diagnostic must say "scaling factor". Fixtures: `tests/invalid/units_discriminator_scaling_factor.esm`, `tests/conformance/unit_registry`. |
| The registry holds the **US customary family — `ft`, `mi`, `lb`, `hp`, `gal`, `short_ton`, `tonne`, `inHg`** — plus the **megajoule `MJ`** MOVES tabulates fuel energy content in, the **nanogram `ng`**, **millinewton `mN`** and **dyne `dyn`** aerosol and surface-tension parameters are tabulated in, and deliberately **no `ton`, no `t`, no `in`, no `yd`, no `mph`** | §4.8.1 | The FF10 point-source format stores stack geometry in feet and the annual total in short tons; MOVES stores link length in miles, link speed in mi/h, engine ratings in horsepower, its emission rates in g/(hp*h), fuel consumption in lb/(hp*h), fuel density in g/gal, barometric pressure in inHg and fuel energy content in MJ/kg; WRF-Chem MOSAIC writes aerosol mass concentrations in ng/m^3 and droplet surface tension in mN/m, and the Gunther/MEGAN biogenic emission factors are ng/(m^2*s) (EqWeFiC's `mosaic_phase_parameters`, `mosaic_mesa_parameters`, `mesa_salt_equilibrium`, `aerosol_phase_state` and `gunther_parameters` stopped validating when esm 2.0.0 made the table flat). Without those entries a document must either lie (`kg/yr` on a short-ton column: dimensionally perfect, wrong by 907.18474, invisible) or be rejected. `ton` is excluded because it is three different masses; `t` because a one-letter mass symbol reads as tera-; `in`/`yd` because no corpus column uses them; `mph` because it is a fused spelling of a compound the grammar already builds. Scales are pinned EXACTLY, and the SCALE is the contract wherever two conventions share a dimension: `ft` = 0.3048 m, `mi` = 1609.344 m (= 5280 ft), `lb` = 0.45359237 kg, `short_ton` = 907.18474 kg (= 2000 lb), `hp` = 745.6998715822702 W (MECHANICAL, 550 ft*lbf/s — the metric PS is 735.49875 W, 1.4% away), `gal` = 0.003785411784 m³ (US LIQUID — the imperial gallon is 4.54609 L, 20% away), `inHg` = 3386.388640341 Pa (= 25.4 mmHg). `MJ` = 1e6 J exactly, and it is a flat-table entry like `MW`, not a prefix: `M` alone is molar, and `GJ`, `MPa`, `MWh` and `Mmol` are pinned rejects so a binding that resolves `MJ` through a units library's prefix rules cannot stay green. `ng` = 1e-12 kg, `mN` = 1e-3 N and `dyn` = 1e-5 N exactly, all flat-table entries for the same reason, with `pg`, `kN` and `kdyn` pinned rejects; `dyn` is there as the CGS force (as `erg` is the CGS energy) because surface tensions are still tabulated in dyn/cm, which is exactly mN/m. `short_ton` and `tonne`, `hp` and PS, `gal` and the imperial gallon each share a dimension, so only the scale distinguishes them. Fixtures: `tests/valid/units_inventory_registry.esm`, `tests/valid/units_moves_registry.esm`, `tests/valid/units_aerosol_surface_registry.esm`, `tests/conformance/unit_registry`. |

#### 7.1.2 The `tests/invalid/expected_errors.json` pin contract

Every fixture under `tests/invalid/**` has an entry keyed by its **basename**. An entry is
a claim about *why* the file is invalid, not merely *that* it is:

- `schema_errors` — JSON-Schema violations the file MUST produce. Each pinned entry is a
  `{path, message, keyword}` triple. `(keyword, path)` is the claim, and it is a
  **required subset** of what a binding emits (a binding may emit additional, incidental
  schema errors; ajv-style validators enumerate `oneOf`/`anyOf` branches differently);
  `message` records the reference validator's wording for human readers and is never
  compared.
- `structural_errors` — post-schema findings the file MUST produce, each a `{path, code}`
  pair, again a required subset. **A schema-invalid file never reaches structural
  validation**, so a fixture with a non-empty `schema_errors` MUST have
  `structural_errors: []`. A fixture that wants to pin a structural check must be
  schema-VALID.
  An entry may also carry `names`: the qualified names (§7.2) its `message` MUST contain. The
  rest of the pinned `message` is for human readers and is never compared.
- `path` is the **JSON Pointer of the node that carries the defect** — `/models/M/equations/0/rhs`,
  not `/models/M`; `/coupling/0/from`, not `/coupling/0`. Three corollaries, each of which
  bit a real pin (audit 2026-07-14):
  - **The pointer names where the defect IS, not where the old walkers happened to REACH.**
    Now that every equation RHS is a first-class checked site (§4.9.5), a declared unit that
    contradicts the dimension its own expression computes belongs at the **variable**
    (`/models/M/variables/v`), not at some equation that merely mentions it.
  - **A defect with no single carrier is pinned at the smallest node that CONTAINS it.** A
    dependency cycle `A → B → A` is carried by no one model — naming either member is arbitrary
    — so it pins at `/models`.
  - **A pin is NEVER relaxed to accommodate a binding that lacks the check.** If a fixture pins
    two findings and a binding emits one, the binding has a coverage GAP; the harness going red
    is the pin doing its job. Deleting the pin to make it green is how a corpus stops meaning
    anything. (Relaxing a pin is legitimate ONLY when a spec change makes the pinned finding no
    longer conformant — then the pin is removed *because the spec moved*, in the same change, not
    to paper over a binding gap. That is what happened to `units_gradient_operator_mismatch.esm`:
    it once pinned BOTH a `grad`-over-unitless-coordinate error AND the `bad_sum` addition
    mismatch, but grad/div/laplacian were demoted to ordinary open-tier rewrite-target ops with
    no dimensional rule (esm-spec §4.2/§4.8.3), so the grad finding was never spec-sanctioned and
    the fixture now pins ONLY the `bad_sum` addition at `/models/SpatialModel/variables/bad_sum`.
    A binding that still emits a `unit_inconsistency` for the `grad` at
    `/models/SpatialModel/equations/0` is now the one regressing.)
- `resolver_only: true` — the file is schema-valid and is rejected only by an
  evaluator/resolver that a schema-only binding does not run. Such a binding must assert
  `schema_errors == []` and nothing more.
- `structural_coverage_intended` — a fixture that has ROTTED: it was written to pin the
  listed structural findings but is currently rejected earlier, at the schema layer (a
  legacy shape, or a schema rule that has since absorbed the check). Restoring the coverage
  means modernising the fixture, never relaxing a checker.

A conforming harness MUST compare emitted `(code, path)` pairs (structural) and
`(keyword, path)` pairs (schema) against these pins. It MUST also check that the message of a
structural finding whose pin has `names` contains each as a complete name. Asserting
only "some error was produced" is what let 42 pins drift undetected (audit 2026-07-14, F4).

#### 7.1.3 Checker semantics that MUST NOT re-diverge

The corpus contains conforming files that individual bindings reject. In every case below the
SPEC sanctions the file and the CHECKER is at fault; the normative rules are esm-spec §4.9.
A binding MUST NOT "fix" a rejection by editing the fixture.

| # | Rule | Normative | Fixture that pins it |
|---|---|---|---|
| a | The **independent variable** (`domain.independent_variable`, default `"t"`) and **spatial coordinate names** (`x`, `y`, `lon`, …) are IMPLICITLY DECLARED — never `undefined_variable`. | §4.9.1, §11.3, §11.4 | `tests/valid/cadence/pure_pointwise.esm`, `tests/valid/initial_conditions/expression_ignition_front_1d.esm` |
| b | **`_var`** is legal wherever an ODE state is legal, including a continuous event's `affects`/`affect_neg` LHS and a parameter update handler's `read_vars`, in any operator-composed or coupled model — never `event_var_undeclared`. It ranges over `ode_states` (esm-spec §6.3.1), never the observed or algebraic unknowns. | §4.9.1, §6.4 | `tests/valid/full_coupled.esm` |
| c | **Scoped references are ARBITRARY DEPTH** (`A.B.c`, `A.B.C.d`). A resolver walks every segment; it MUST NOT split on `"."` and take `[0]` as the system and `[1]` as the variable. Applies to the `systems`/`from`/`to` of a coupling entry too. | §4.6, §4.9.2 | `tests/valid/scoped_refs_coupling.esm`, `tests/scoping/*.esm` |
| d | A **reaction `rate` MAY contain scoped references** into other systems. | §4.9.3, §7.3 | `tests/valid/events_cross_system.esm` |
| e | **`equation_count_mismatch` balances UNKNOWNS vs EQUATIONS.** A non-derivative (algebraic) LHS — bare-variable *or* expression — is a credited equation. For `system_kind: "nonlinear"` there are no derivative equations at all. | §4.9.4 | `tests/valid/nonlinear_isorropia_shape.esm` |
| f | The canonical subsystem-ref codes are **`unresolved_subsystem_ref`** and **`ambiguous_subsystem_ref`**. The older `ref_not_found` / `ref_ambiguous_system` spellings are RETIRED. `ref_*` was ambiguous across three distinct reference mechanisms (§4.7 subsystem refs, §9.7 definition imports, §10 coupling-library role edges); the chosen pair parallels the already-canonical `unresolved_scoped_ref`. | §4.7, §7.1 | `tests/invalid/subsystem_ref_not_found.esm`, `tests/invalid/subsystem_ref_ambiguous.esm` |
| g | **Reference integrity applies to EVERY expression-bearing field**, not only `equations`. THIRTEEN fields carry an Expression and ELEVEN were unchecked in every binding: an undefined name in a parameter `update`'s `when` / `expression`, in `guesses`, in an `initialization_equations` RHS, in an event condition / trigger / affect RHS, in an assertion `reference`, in an `update.from`'s `unit_conversion`, or in a coupling connector `expression` / `transform` was INVISIBLE to all five. Within an Expression the walk must also descend `expr`/`filter`/`key`/`lower`/`upper`/`values`/`axes`/`bindings`, not just `args`. | §4.9.5 | `tests/invalid/undefined_variable_in_*.esm` (18), `tests/invalid/unresolved_scoped_ref_in_*.esm` (2) |
| h | **A VALID fixture MUST be asserted `is_valid == true`, not merely round-tripped — and a valid fixture can NEVER, on its own, prove a checker checks anything.** Mutation-testing `tests/valid/units_registry_grammar.esm` (corrupt each observed variable in turn; every corruption still passed) exposed two distinct vacuities. In **Python**, nothing compared a variable's DECLARED units against the dimension its EXPRESSION computes, so the assertion was empty. In **TypeScript**, the valid-corpus conformance test only calls `load`/`emit` — `it.each(validFiles)('should round-trip …')` — and **never calls `validate()`**, so "it validates clean" meant "it was never validated". A valid fixture can only ever prove a checker does not FALSELY REJECT; proving it actually CHECKS requires an INVALID fixture whose sole defect is a violation of the rule. Every discriminator rule therefore needs BOTH halves. This is §9 ("Tests that assert nothing") reappearing inside the conformance harness itself. | §4.8, §9 | `tests/valid/units_registry_grammar.esm` (positive half), `tests/invalid/units_discriminator_*.esm` (9, negative half) |
| i | **`details.variable` is the ONE spelling** for the offending name in a structural error's `details` object — NOT `variable_name`. Two spellings for one thing is the drift this audit exists to kill. `variable` is the incumbent (34 pins). This holds for a scoped reference inside any expression, `transform` and connector expressions included. The one exception is a coupling ENDPOINT (`from`, `to`, a `translate` entry, or an edge a `coupling_import` produces), which is `details.reference`: it is not a name in an expression. `scripts/compare-conformance-outputs.py` compares both keys against the pins of `undefined_variable` and `unresolved_scoped_ref`. | §7.1 | `tests/invalid/expected_errors.json` |
| j | **Reference integrity needs the COMPLETE set of declaration sites, or (g) turns into false REJECTS.** Two sites are easy to miss, and the (g) sweep hit both. (1) **`coupling[i].config.callback_variables[j].name` IS a declaration site** — a callback injects those names into the target system, and `tests/coupling/callback_examples.esm` legitimately references them from `equations`; a checker that consults only `models[M].variables` falsely rejects it. (2) There are **NO bare/undeclared names**: a forcing delivered by the host at runtime MUST still be declared (`type: "discrete"` is the established spelling, §5.10.1). An undeclared forcing name is indistinguishable from a TYPO, which is precisely the false-negative (g) closes — so the escape hatch cannot survive (g) and had to go. `discrete_materialize_contraction.esm` used to carry `src` as a deliberately bare name; it now declares it, with no change to its cadence semantics. | §4.9.5, §5.10.1 | `tests/coupling/callback_examples.esm`, `tests/conformance/discrete_materialize/fixtures/discrete_materialize_contraction.esm` |

### 7.2 Error Message Format

```json
{
  "code": "undefined_variable",
  "path": "/models/SuperFast/equations/0/rhs",
  "message": "Variable 'SuperFast.O4' referenced in equation is not declared",
  "details": {
    "variable": "O4",
    "equation_index": 0,
    "available_variables": ["O3", "NO", "NO2"]
  }
}
```

**A message names a component's variable by its qualified name.** When a structural error's
`message` names a variable, parameter or species that an expression, equation, event, test or
declaration of a component refers to, it MUST write the component path, a `.`, and the name:
`SuperFast.O4`, or `Atmosphere.Chemistry.O4` inside the subsystem `Chemistry` of `Atmosphere`.
The component is the one the error's `path` lies in, whether or not it declares the name.
For an authored dotted reference, apply esm-spec §4.6 first. If its first segment names a
local subsystem, prefix the component path even when the reference already starts with that
path. Any other authored dotted reference is read from the top of the document and is quoted
as written whether or not it resolves. A full path already computed by the implementation
is also written as is.

Three things are quoted as the document writes them:

- a scoped reference in an `unresolved_scoped_ref` error, because the spelling is the defect;
- a document key, such as a test's override key or a declaration key that is itself refused;
- `details.variable`, `details.parameter` and `details.species`, which `path` already locates.

### 7.3 Test Failure Reporting

When a test case fails, implementations must report:

- **Input**: The test case that caused the failure
- **Expected**: What output was expected
- **Actual**: What output was produced
- **Error**: Exception message or error description
- **Context**: Additional debugging information

## 8. Test Fixture Authoring Guidelines

### 8.1 Fixture Creation Process

1. **Design test case** targeting specific functionality or edge case
2. **Author baseline fixture** in appropriate category directory
3. **Generate reference outputs** using a designated reference implementation
4. **Review outputs** for correctness and cross-language applicability
5. **Document rationale** in fixture metadata or README
6. **Commit to repository** after peer review

### 8.2 Fixture Quality Standards

- **Minimal**: Each fixture should test one specific aspect or behavior
- **Comprehensive**: Edge cases and boundary conditions should be covered
- **Documented**: Include reasoning for expected outputs
- **Reproducible**: Results should be deterministic across implementations
- **Maintainable**: Fixtures should be easy to update when specifications change

### 8.3 Version Control

- Test fixtures are version-controlled alongside the ESM schema
- Changes to expected outputs require review and approval
- Breaking changes must be coordinated across all language implementations
- Deprecated fixtures should be marked but preserved for historical testing

## 9. Implementation Requirements

### 9.1 Minimum Conformance

To claim conformance with this specification, an implementation must:

1. **Pass all validation tests** in `tests/valid/` and `tests/invalid/`
2. **Achieve 95% consistency** on display formatting tests
3. **Pass all substitution tests** with 100% accuracy
4. **Generate correct graph structures** for system and expression graphs
5. **Produce standardized output formats** as specified in Section 3

### 9.2 Test Coverage Requirements

Implementations must provide test coverage for:

- All ESM format sections (models, reaction_systems, coupling, domain, etc.)
- All expression operators and functions
- All validation error codes
- All coupling types and transformations
- All event types (continuous, discrete, functional)

### 9.3 Performance Guidelines

While not strictly required for conformance, implementations should:

- Complete the full test suite in under 60 seconds on standard hardware
- Handle large ESM files (1000+ equations) without excessive memory usage
- Provide progress reporting for long-running test operations

## 10. Future Extensions

### 10.1 Planned Additions

- **MathML output format** tests for web/academic publishing
- **Code generation tests** for Julia/Python output quality verification
- **Migration tests** for ESM format version compatibility
- **Performance benchmarks** with standardized timing measurements
- **Fuzzing test cases** for robustness testing

### 10.2 Extensibility

The test fixture format is designed to accommodate:

- New test categories via additional subdirectories
- Extended output formats through additional fields in result objects
- Custom validation rules through metadata in test fixture files
- Language-specific test extensions while maintaining core compatibility

## 11. Reference Implementation

The Julia `EarthSciAST.jl` library serves as the reference implementation for conformance test development. When adding new test fixtures:

1. Verify behavior using `EarthSciAST.jl`
2. Generate expected outputs using Julia implementation
3. Validate that other implementations produce equivalent results
4. Document any acceptable implementation differences

New conformance tests should be developed iteratively with input from all language implementation maintainers to ensure realistic and achievable standards.

---

This specification establishes the foundation for rigorous cross-language testing of ESM Format implementations. By following these protocols, we ensure that ESM files can be processed consistently across Julia, TypeScript, Python, and Rust, enabling reliable interoperability in the EarthSciML ecosystem.
