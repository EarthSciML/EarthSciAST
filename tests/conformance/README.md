# Shared Conformance Harness

Single source of truth for cross-binding conformance tests. Each binding
(Julia, Python, Rust, TypeScript, Go) provides a thin adapter that loads a
manifest, runs its implementation against the listed fixtures, and asserts
a standardized contract. This replaces the ad-hoc per-binding duplication
where each language reinvented the same round-trip / validation / flatten
checks against overlapping but inconsistent fixture sets (see gt-tvz).

## Directory layout

```
tests/conformance/
├── README.md                       # this file — the adapter contract
├── compiled_rhs/                   # the compiled-backend RHS gate (CONFORMANCE_SPEC §5.38)
│   ├── README.md                   #   the contract: manifest schema, adapter CLI, tolerance classes
│   ├── manifest.json               #   fixtures, probes, tolerance classes, exclusions
│   └── golden/<id>.json            #   the Julia-INTERPRETER RHS at every probe
├── compiler_agreement/             # the `compiler` keyword's gate (CONFORMANCE_SPEC §5.44)
│   ├── README.md                   #   the contract: manifest schema, adapter CLI, outcomes, tolerance rule
│   ├── manifest.json               #   fixtures referenced from the simulation tiers, tolerances, the `required` ledger
│   ├── stub_adapter.py             #   a canned stand-in adapter, for the runner's own test only
│   ├── test_runner.py              #   drives the runner through all five outcomes and both ledgers
│   └── golden/<id>.json            #   the Julia-INTERPRETER trajectory (phase 2 mints these)
├── native_coverage/                # the corpus-wide native-builds-where-interpreter-builds ledger (CONFORMANCE_SPEC §5.44.6)
│   ├── README.md                   #   the contract: what the census measures, the ledger format, the one-way check
│   ├── julia.json                  #   every document Julia's native refuses and its interpreter builds
│   └── rust.json                   #   the same for Rust
├── broadcast_alignment/            # esm-spec §4.3.4 operand alignment (CONFORMANCE_SPEC §5.45.3)
│   ├── README.md                   #   the contract: what moved here, and what did not
│   ├── manifest.json               #   `"runner": "inline_tests"`; fixtures, tolerances, the two ledgers
│   ├── fixtures/<id>.esm           #   the three documents authored here (four more are REFERENCED)
│   ├── lowering/<binding>.json     #   the reviewed compiled form of native builds (any inline-test tier may have these; a new fixture needs none)
│   └── golden/<id>.json            #   the Julia-INTERPRETER actual for every assertion
├── scalar_operator_semantics/      # what each scalar core operator COMPUTES (CONFORMANCE_SPEC §5.45.4)
│   ├── README.md                   #   the contract, and the three named exclusions it found
│   ├── manifest.json               #   `"runner": "inline_tests"`
│   ├── fixtures/<id>.esm           #   one algebraic document, plus a fixture per contested operator
│   └── golden/<id>.json            #   the Julia-INTERPRETER actual for every assertion
├── assertion_nonfinite/            # the verdict on a NaN or infinite actual (CONFORMANCE_SPEC §5.20, §5.45.7)
│   ├── README.md                   #   the contract
│   ├── manifest.json               #   `"runner": "inline_tests"`; `cases` declares the value and verdict of each failing assertion
│   ├── fixtures/<id>.esm
│   └── golden/<id>.json            #   the Julia-INTERPRETER actual for every assertion
├── faq_pointwise_filter/           # a `faq` filter with no contracted index (CONFORMANCE_SPEC §5.45.4)
│   ├── README.md                   #   the contract, and the divergence it pins
│   ├── manifest.json               #   `"runner": "inline_tests"`
│   ├── fixtures/<id>.esm           #   one document: a filter on an equation and on an observed
│   └── golden/<id>.json            #   the Julia-INTERPRETER actual for every assertion
├── faq_stepped_ranges/             # what a `faq` range [start, step, stop] iterates (CONFORMANCE_SPEC §5.45.4)
│   ├── README.md                   #   the contract, and the misreading it pins
│   ├── manifest.json               #   `"runner": "inline_tests"`
│   ├── fixtures/<id>.esm           #   one document per position a stepped symbol is read in
│   └── golden/<id>.json            #   the Julia-INTERPRETER actual for every assertion
├── recurrence/                     # a causal self-reference's ordered sweep (CONFORMANCE_SPEC §5.19, §5.45.4)
│   ├── README.md                   #   the contract: why the fixtures pin ORDER, the routes, the refusals
│   ├── manifest.json               #   `"runner": "inline_tests"`; the documents live in tests/fixtures/recurrence
│   ├── golden/<id>.json            #   the Julia-INTERPRETER actual for every assertion
│   └── rejections.json             #   the malformed self-references every binding rejects
├── value_invention_geometry/       # value invention and setup geometry feeding a right-hand side (CONFORMANCE_SPEC §5.45.4)
│   ├── README.md                   #   the contract, and what each binding refused before it
│   ├── manifest.json               #   `"runner": "inline_tests"`
│   ├── fixtures/<id>.esm           #   three documents authored here (three more are REFERENCED)
│   └── golden/<id>.json            #   the Julia-INTERPRETER actual for every assertion
├── array_expression_forms/         # shape ops under `index`, positional broadcast, arrayed definitions (§5.45.4)
│   ├── README.md                   #   the contract
│   ├── manifest.json               #   `"runner": "inline_tests"`
│   ├── fixtures/<id>.esm           #   one document authored here (six more are REFERENCED)
│   └── golden/<id>.json            #   the Julia-INTERPRETER actual for every assertion
├── bool_and_or_reductions/         # scalar `bool_and_or` reductions run everywhere (CONFORMANCE_SPEC §5.6.1, §5.45.4)
├── runtime_gather_rounding/        # run-time gather subscripts: halves away from zero, non-finite ones out of range (§5.45.4)
├── faq_equality_scatter/           # a faq whose filter pins an output index by equality (esm-spec §4.3.1, issue #613)
│   ├── README.md                   #   the contract: what each fixture pins, who runs it
│   ├── generate.py                 #   writes the fixtures, the goldens (an independent naive loop) and the manifest
│   ├── manifest.json
│   ├── fixtures/<id>.esm
│   └── golden/<id>.json            #   the right-hand side at the initial state, bit for bit
├── datetime_templates/            # lib/calendar.esm templates bit-for-bit against the tests/closed_functions/datetime scenarios (CONFORMANCE_SPEC §5.45.4)
│   ├── README.md                   #   the contract
│   ├── manifest.json               #   `"runner": "inline_tests"`; its nine documents are REFERENCED from tests/closed_functions/datetime/<fn>/template.esm
│   └── golden/<id>.json            #   the Julia-INTERPRETER actual for every assertion
├── geometry_templates/            # lib/geometry.esm overlap-area templates in a faq over cell pairs (CONFORMANCE_SPEC §5.45.4)
│   ├── README.md                   #   the contract
│   ├── manifest.json               #   `"runner": "inline_tests"`
│   ├── fixtures/<id>.esm
│   ├── golden/<id>.json            #   the Julia-INTERPRETER actual for every assertion
│   └── pairs.json                  #   every fixture's clipped cell pairs + reference areas, for the per-binding leaf-agreement tests (scripts/gen-geometry-template-pairs.py)
├── build_refusals/                # documents every simulating binding declines, by code (CONFORMANCE_SPEC §5.45.4)
│   ├── README.md                   #   the contract, and the binding that misses each fault
│   ├── manifest.json               #   `"runner": "inline_tests"`; every fixture carries `expected_fault`
│   └── invalid/<id>.esm            #   one document per refusal; no golden
├── interp_templates/              # lib/interp.esm templates bit-for-bit against the interp.* scenarios (CONFORMANCE_SPEC §5.45.4)
│   ├── README.md                   #   the contract
│   ├── manifest.json               #   `"runner": "inline_tests"`; its three documents are REFERENCED from tests/closed_functions/interp/<fn>/template.esm
│   └── golden/<id>.json            #   the Julia-INTERPRETER actual for every assertion
├── template_array_args/           # a lib/interp.esm template applied elementwise over array arguments, esm-spec §9.6.11 (CONFORMANCE_SPEC §5.45.4)
│   ├── README.md                   #   the contract
│   ├── manifest.json               #   `"runner": "inline_tests"`
│   ├── fixtures/<id>.esm
│   ├── golden/<id>.json            #   the Julia-INTERPRETER actual for every assertion
│   └── coupled/template.esm        #   the coupled case, compared bit for bit by each binding's own test
├── relational_templates/          # lib/relational.esm argmin/argmax templates: ties, NaN, the nearest-generator document (CONFORMANCE_SPEC §5.45.4)
│   ├── README.md                   #   the contract
│   ├── generate.py                 #   writes scenarios.json and the two fixtures
│   ├── scenarios.json              #   candidate values, the template's index, the op's where it differs
│   ├── manifest.json               #   `"runner": "inline_tests"`
│   ├── fixtures/<id>.esm
│   └── golden/<id>.json            #   the Julia-INTERPRETER actual for every assertion
├── native_model_shapes/            # downstream-model shapes native must run, static and dynamic (CONFORMANCE_SPEC §5.45.4)
│   ├── README.md                   #   the contract, and the divergence it closed
│   ├── manifest.json               #   `"runner": "inline_tests"`
│   ├── fixtures/<id>.esm           #   one document: three scalar reductions, one filtered
│   └── golden/<id>.json            #   the Julia-INTERPRETER actual for every assertion
├── removed_spellings/              # `aggregate` and `arrayop` rejected with `removed_op`, root and `{ref}` child
│   ├── canonical.esm               #   the `faq` spelling: loads, no diagnostic, emit fixed point
│   ├── ref_parent_*.esm, ref_child_*.esm  #   a removed spelling in a referenced child
│   └── manifest.json
├── dimensionless_literal/          # the bare-literal-is-dimensionless WARNING stage (esm-spec §4.8.6)
│   ├── fixtures/dimensionless_literal.esm  #   one equation per pattern class, plus controls; valid
│   ├── golden/expected_warnings.json       #   exact warning pointers, incl. ten tests/valid files
│   └── manifest.json
├── document_format/                # Markdown and Typst source formats, golden set from the Lean model (CONFORMANCE_SPEC §5.58)
│   ├── README.md                   #   the contract: case kinds, error codes, how to regenerate and validate
│   └── <area>.json                 #   operators, names, variants, documents, units, refusals (scripts/gen-document-format-fixtures.py)
├── stdlib_refs/                    # `esm:std/<file>.esm` refs to each binding's bundled lib/ (esm-spec §4.7)
│   ├── README.md                   #   the contract: the cases and how a binding runs them
│   ├── manifest.json               #   same_as_twin / error cases; run by each binding's stdlib_refs test file
│   ├── <case>.esm                  #   documents with no relative path to lib/
│   └── twins/<case>.esm            #   the same documents reaching lib/ through ../../../../lib/
└── round_trip/
    └── manifest.json               # fixtures, normalizations, transforms, divergences
```

The fixtures themselves live in the existing corpus (`tests/valid/`,
`tests/fixtures/faq/`, etc.). Manifests reference fixtures by path
relative to the repository's `tests/` directory.

## What shape is a conformance stage? Read this before adding one

Every stage in `scripts/test-conformance.sh` is one of three shapes, and
they are **not** equally strong. `check_agreement` in
`scripts/compare-conformance-outputs.py:440` already documents its own
weakness ("five bindings can agree on the wrong answer"); the round-trip
and property stages did not, and both were silently the weakest shape
there is. Pick your shape deliberately:

| Shape | What it proves | What it cannot see |
|---|---|---|
| **Reference-comparing** | Output matches a pinned oracle *outside* the bindings — a committed golden, an analytic solution, an independent reference implementation, or the authored source document. | Nothing structural. This is the strong shape; it can only be wrong if the oracle is wrong. |
| **Cross-binding-agreeing** | All five bindings produce the same answer. | **A shared wrong answer.** Five bindings that all drop the same field agree perfectly. |
| **Self-comparing** | One binding agrees with *itself* on a second pass (idempotence, fixed points). | **Anything lost on the first pass.** The second pass forgets exactly what the first forgot, so the equation holds over an already-damaged document. Weakest shape; never the only gate on a property. |

Classification of every stage in `scripts/test-conformance.sh`. The stages that
name a binding are the ones `--binding-only <binding>` runs, followed by the
comparison and property-corpus gates over that binding alone. The self-tests,
the comparison, the report and the property-corpus gate are what `--compare-only
<bindings>` runs over outputs that already exist. With `--jobs` above 1 the Julia
inline-test producer is launched as one `inline-test <compiler> adapter (julia)`
stage per compiler and graded once both have finished:

| Stage | Shape |
|---|---|
| `binding:<lang>` (each binding's own test suite) | mixed — each suite decides; the per-binding round-trip *fidelity* tests are reference-comparing |
| `cross-language comparison` (`compare_outputs`) | **reference-comparing** for declared outcomes and pinned error codes/paths; **cross-binding-agreeing** for `check_agreement` |
| `conformance report` | neither — it renders, it does not assert |
| `property-corpus producer (<binding>)` | neither — it saves what the binding's driver emitted, for the next stage to compare |
| `property-corpus round-trip` | **reference-comparing** since the source fixture `F` became a participant (was cross-binding-agreeing only) |
| `determinism self-test` | reference-comparing (embedded reference + static golden) |
| `determinism producer (julia/rust/python)` | reference-comparing (byte-identity to the golden) |
| `geometry self-test` | reference-comparing (embedded reference + static golden) |
| `cadence self-test` | reference-comparing (embedded reference classifier + golden) |
| `cadence producer (julia/rust/python)` | reference-comparing (byte-identity to the golden) |
| `PDE-simulation self-test` | reference-comparing (golden reproduces independent analytic anchors) |
| `PDE-simulation producer (julia/rust/python)` | reference-comparing (golden + analytic anchors) |
| `full-pipeline PDE self-test` | reference-comparing (golden vs independent reference integrator) |
| `full-pipeline PDE producer (julia/rust/python)` | reference-comparing (golden + independent reference) |
| `compiled-RHS self-test` | reference-comparing (the committed golden must reproduce every independent `analytic_rhs` anchor; the negative controls assert the harness rejects a value moved 10x its tolerance budget, a missing element, a missing probe, and a refusal from a `compiled_required` binding) |
| `compiled-RHS interpreter producer (julia/rust/python)` | reference-comparing (the Julia-interpreter golden AND the independent `analytic_rhs` anchors). For Rust and Python the golden leg is additionally **cross-binding-agreeing**; the anchor leg is what keeps a shared wrong answer visible |
| `compiled-RHS compiled producer (julia/rust)` | reference-comparing — the golden is the Julia *interpreter*, which lies entirely outside every compiled path. A model the emitter cannot lower is a **named exclusion** in the report, never a silent skip (CONFORMANCE_SPEC §5.38.3) |
| `compiled-RHS compiled producer (julia/rust)` — **where it is required** | The two stages above are the SAME stages in two workflows, gated differently, and the difference is deliberate. In `.github/workflows/conformance-testing.yml` neither compiled engine is provisioned (no `xla` cargo feature, no `XLA_EXTENSION_DIR`, no `ESM_TEST_REACTANT`), so each **skips visibly** — legal because `manifest.json` leaves `engines.compiled.bindings_required` empty and lists julia and rust as `bindings_optional`. Rust skips through the adapter, which answers `unavailable` when it was built without the feature; julia skips because `scripts/test-conformance.sh` gates its stage on `ESM_TEST_REACTANT` — without that gate the adapter's self-bootstrapping environment would *install* Reactant and run the stage for real, since the adapter reserves `unavailable` for Reactant failing to load. In `.github/workflows/xla-backends.yml` both engines ARE provisioned and the skip is a **failure**: that workflow runs `scripts/assert-compiled-rhs-available.py` over the report and fails unless the binding's status is literally `ok`, because the runner's exit code cannot distinguish "passed" from "was never asked". A **refusal** (a model the emitter cannot lower) fails in BOTH workflows wherever the fixture names the binding in its `compiled_required`; optionality is about availability only |
| `compiled-RHS compiled producer (python)`, and every `jax` stage | Python's `jax` compiler, whose runtime is the package's optional `jax` extra. The default run registers only the first and it skips visibly without the extra. The `python-jax` job of `.github/workflows/conformance-testing.yml` installs the extra and runs `scripts/test-conformance.sh --jax-only`: that stage, with `scripts/assert-compiled-rhs-available.py` over its report, the `jax` stage of `compiler_agreement`, every inline-test tier under `jax`, and the program surface below |
| `program-surface self-test` | the runner's negative controls: a report with a case failed, skipped or missing is refused, the comparisons reject a difference beyond the tolerance, and one case of every suite fails against a copy of its expectations with one value changed |
| `program-surface jax tests (python)` | reference-comparing. `scripts/run-program-surface-conformance.py` runs the Python tests of `public_rhs_program/`, `range_restricted_rhs/`, `strip_and_expose/`, `initial_state/`, `provider_forcing/`, `mount_element_type/`, `precision_source/` and `precision_integration/` under `jax` and fails unless every case of every manifest passed. Values written in a manifest are an oracle outside the binding; a tile, a lane or a selected operator is compared with the binding's own whole-domain program, and that program with `native` |
| `compiler-agreement self-test` | reference-comparing (the committed goldens must reproduce every anchor each fixture carries from the tier it came from; the negative controls assert the harness rejects a value outside its band, a missing element, a missing save time, and a refusal from a `required` binding) |
| `compiler-agreement <compiler> producer (<binding>)` | reference-comparing — the golden is the Julia *`interpreter`*, which shares no code with the compiled or vectorized tiers being gated. For the `interpreter` compiler in Rust and Python the golden leg is additionally **cross-binding-agreeing**; the carried anchors are what keep a shared wrong answer visible. A compiler that cannot run a document is a **named exclusion** in the report, never a silent skip, and never a fallback (CONFORMANCE_SPEC §5.44.3) |
| `inline-test self-test` | reference-comparing — every committed golden must reproduce the DOCUMENT's own `expected` at each assertion's resolved §6.6.4 band, so a golden minted from a broken build cannot sit there agreeing with itself; the negative controls assert the harness rejects a value off its band, a missing assertion, an assertion the binding itself failed, a `passed` on a value outside the document's band, an error, an unnamed refusal, a refusal whose code drifted, a per-fixture `compiler_unavailable` and a malformed golden, and that `--write-golden` refuses a failed or non-finite reference assertion |
| `inline-test <compiler> producer (<binding>)` | **reference-comparing** twice over: each binding's `actual` against the document's authored `expected` (an oracle outside every binding), by the runner's own §6.6.3 predicate with the binding's `passed` required to agree, and its `actual` against the golden of the reference `interpreter` the manifest names (Julia or Lean). For Rust and Python the golden leg is additionally **cross-binding-agreeing**; the authored expectation is what keeps a shared wrong answer visible. A refusal is a **named exclusion** in the report, never a silent skip (CONFORMANCE_SPEC §5.45.3) |
| `inline-test` build properties (inside each producer stage) | `rhs_agreement` is **reference-comparing**: each required compiler's right-hand side at the initial state of every test's whole-model build, against the same binding's interpreter's. `whole_model_rhs` (the build evaluates) and `rhs_zero_allocation` (a warm call allocates nothing) are invariants and compare nothing. `lowering_snapshot` is **self-comparing** by design: a `native` build's compiled form against the same binding's reviewed `lowering/<binding>.json`, so it shows that the form changed and not whether it is right; a build with no record is reported as `unrecorded` and does not fail. Adding a fixture needs nothing here; a compiler change that moves a recorded form needs `./scripts/test-conformance.sh --write-lowering <binding>`. A failure is red unless the fixture's `property_exclusions` names the property, with a reason (CONFORMANCE_SPEC §5.45.6) |
| `recurrence` (`recurrence/`, an inline-test tier driven by `scripts/run-inline-tests-conformance.py`) | **reference-comparing** — every assertion is a value pinned at zero tolerance, several against an INDEPENDENT oracle (`07`'s ascending fold in Python) rather than against another binding. Bit-identity is available here (CONFORMANCE_SPEC §5.19.1), so cross-binding agreement is a consequence of each binding matching the reference, not the test |
| `removed_spellings` (`removed_spellings/manifest.json`, driven by each binding's own suite) | **reference-comparing** — `canonical.esm` must load and emit byte-identically to itself; every other case is a rejection with `removed_op` (CONFORMANCE_SPEC §7). |
| `dimensionless_literal` (`dimensionless_literal/manifest.json`, driven by each binding's own suite) | **reference-comparing** — the authored fixture's warning pointers follow from its construction (one equation per pattern class, each with a known verdict), and the ten `tests/valid` pins match the 2026-10-27 impact study, which ran a separately patched checker. All five bindings compare against the same golden, so a binding cannot pass by agreeing with itself. |
| `document_format` (`document_format/*.json`; no binding adapter yet, checked against the Lean model by `scripts/formal-audit.py fixtures`) | **reference-comparing** — every expected text and document is generated by `esm-lean`, the Lean model the round-trip theorems are about, which lies outside every binding (CONFORMANCE_SPEC §5.58). |
| **round-trip** (`round_trip/manifest.json`, below) | **reference-comparing** since the original fixture `F` became the oracle (was self-comparing) |

## Round-trip contract

The oracle is **the authored fixture itself**. Given a fixture `F`, each
binding adapter MUST implement:

```
emitted = save(load(F))

# Parse both as JSON and deep-compare the resulting values.
assert normalize(json_parse(emitted)) == normalize(json_parse(F))
```

This is the **load-preservation** half of esm-spec.md §9.6.4 rule 5, and
it is normative there, not merely a harness policy.

### Why it changed, and what it replaces

This harness used to assert **serializer idempotence** —
`save(load(F))` vs `save(load(save(load(F))))`, passes 2 and 3, with `F`
never a participant. That is the *self-comparing* shape above, and it was
blind to exactly the defect it was the only gate against: a serializer
that silently forgets `metadata.license` is perfectly idempotent about
forgetting it, so the comparison stays green while the document rots.

An empirical audit measured `save(load(F))` against `F` across all five
bindings and found large drop sets — Go 65 fixtures differing, Python 51,
Julia 47, Rust 20. One of them (`Parameter.update`) changed **computed
results**, not annotation: an `update` block is the only channel binding a
parameter to a data source (esm-spec §5.4), so dropping it turned a
data-driven parameter into a constant. None of it was visible to the old
contract.

Idempotence is still required — esm-spec §9.6.4 rule 5 states both, and
neither implies the other — so each adapter asserts it as a second,
cheaper check. It is no longer the *only* check.

### The normalizations

`normalize` is applied to **both** sides, so none of it can hide a drop.
It implements admissions 1 and 2 of esm-spec §9.6.4 rule 5's
load-preservation paragraph. The manifest's `normalizations` array is the
authority; summarized here:

1. Object key order and whitespace are free — comparison is on parsed
   values, not strings.
2. Numbers compare by **mathematical value**, not spelling. A tolerance
   for where the bindings stand today, not a rule the format grants: see
   the manifest entry and `value_diff` in
   `pkg/earthsci-ast-rs/tests/round_trip.rs`. Tighten to a spelling
   comparison once the canonical-number ruling lands in all five.
3. Empty containers (`[]`, `{}`) are dropped from both sides.
4. Two written-out schema defaults the emitters omit are dropped:
   `domain.independent_variable == "t"` and a periodic trigger's
   `initial_offset == 0`.
5. `expect_cadence` is dropped from both sides — a three-way cross-binding
   split, recorded in the manifest rather than hidden.

### The two exemption ledgers — and why they are different

A fixture may be excused from **full equality** by one of two manifest
fields. They mean opposite things and must never be confused:

- **`load_transforms`** — the SPEC REQUIRES this rewrite, so every binding
  performs it and none is at fault. Each entry names the transform, cites
  the clause, and says what it does. Present set: `enum_lowering` (§9.3),
  `eager_template_expansion` (§9.6.4 rule 3), `match_only_registry_drop`
  (§9.6.4 rule 5), `template_import_consumption` (§9.7.6),
  `metaparameter_folding` (§9.7.6 / rule 5 "Instantiating load"),
  `subsystem_ref_resolution` and `index_set_merge` (§4.7).

- **`known_divergences`** — the bindings do NOT agree, and the ones listed
  `nonconformant` are **wrong**. A defect ledger, not a licence. It is a
  **ratchet**: a binding listed `conformant`, and a binding named in
  neither column, stay held to every check the entry relieves for the
  non-conformant ones — so a defect can only ever shrink, and a new
  binding cannot inherit the excuse.

**Precedence when both apply.** `load_transforms` is checked first and
excuses full equality for *every* binding, because the rewrite is
mandated. A `known_divergences` entry on the same fixture then still
binds its `conformant` column to the checks equality does not cover —
field loss and re-loadability. That is not a technicality: the
`inlined_subsystem_default_emitted_as_string` entry exists precisely
because a defect hid inside a subtree that `subsystem_ref_resolution`
legitimately *adds*, where equality is not asserted, and only the
idempotence leg could reach it.

**Do not move a fixture from `known_divergences` into `load_transforms`
to get green.** Laundering a defect as a mandated transform is precisely
the failure this gate exists to prevent. If a fixture fails and the cause
is not one of the transforms above, that is a finding — report it.

### What is checked even on an excused fixture

Every fixture — excused or not — is checked for **field loss** against the
manifest's `preserved_keys`: no key in that set may disappear anywhere in
the document tree. A transform rewrites a *construct*; it does not licence
dropping the document around it. This is the half that still gates the
fixtures that legitimately transform, and it is why an exemption here is a
narrowing rather than a skip.

Each key in `preserved_keys` was a measured drop in at least one binding.
The pattern is taken from
`pkg/earthsci-ast-py/tests/test_roundtrip_against_original.py`
(`RESTORED_KEYS`) and `pkg/EarthSciAST.jl/test/corpus_fidelity_test.jl`.

### What the contract does NOT require

- Byte-identity with the input file.
- A particular key order or whitespace.
- Retention of a field whose authored value carries no distinguishable
  information (an empty collection, a written-out schema default).

### What the contract DOES require

- Every field the author wrote is present **with an equal value**. Key
  presence alone is not preservation.
- Semantic content — variable names, equation structure, species,
  reactions, metadata, data bindings — is never silently dropped.
- The serializer is deterministic, and `emit ∘ load` is a fixed point.

## Manifest schema

`round_trip/manifest.json`:

```json
{
  "category": "round_trip",
  "version": "2.0",
  "normalizations": ["…prose; the authority for `normalize` above…"],
  "preserved_keys": ["reference", "license", "update", "…"],
  "known_divergences": [
    {
      "id": "plot_at_time_dropped",
      "fixtures": ["spatial/pde_tests_analyses"],
      "rule": "esm-spec 9.6.4 rule 5, 'Load preservation'",
      "requirement": "…what the spec demands…",
      "conformant": ["julia", "rust", "typescript"],
      "nonconformant": ["python", "go"],
      "detail": "…why, and what fixing it needs…"
    }
  ],
  "fixtures": [
    {
      "id": "valid/minimal_chemistry",
      "path": "valid/minimal_chemistry.esm",
      "tags": ["core", "reactions"],
      "load_transforms": [
        { "transform": "enum_lowering", "spec": "esm-spec 9.3", "detail": "…" }
      ]
    }
  ]
}
```

Fields:

- `id` — stable identifier used in test output. Slash-separated, no extension.
- `path` — path relative to the `tests/` directory.
- `tags` — free-form labels for filtering (e.g. `core`, `events`,
  `faq`). The labels `transforming` and `divergent` mirror the two
  ledgers for quick filtering; the ledgers themselves are authoritative.
- `load_transforms` — optional; spec-mandated rewrites (see above).
- `saved_esm` — optional; the `esm` that `save(load(F))` MUST declare
  (esm-spec §4.7, "Save-time version floors"). A fixture that mounts a leaf
  carrying a `faq` node, a unit-bearing `const` or a variable bound has the
  construct inlined at load, so its saved version is raised to the construct's
  floor; one that already declares more keeps its version.

- `saves_as` — optional; the path, relative to `tests/`, of the document that
  `save(load(F))` MUST be. It states a mandated rewrite in full where
  `load_transforms` only excuses it.

## Adapter contract (per binding)

Each binding's test suite MUST provide an adapter that:

1. **Locates the manifest** — relative to the repository root, without
   hardcoding absolute paths. Fail loudly if it is not found.
2. **Resolves fixture paths** — relative to `tests/`.
3. **Normalizes both sides** per the five rules above.
4. **Asserts load preservation** — `save(load(F))` equals `F` — unless the
   fixture carries `load_transforms`, or a `known_divergences` entry names
   THIS binding as `nonconformant`.
5. **Asserts no `preserved_keys` loss** on EVERY fixture, excused or not.
6. **Asserts idempotence** — `save(load(save(load(F))))` equals
   `save(load(F))` — on every fixture. One narrow relief: when a
   `known_divergences` entry names THIS binding `nonconformant` and the
   re-load *throws*, the adapter records a visible **known failure**
   naming the ledger entry instead of a hard failure. That happens when a
   drop removes a **schema-required** field, so the emit is not a valid
   document and there is no second emit to compare — the ledger already
   records that defect, and reporting it twice would only stop the run.
   Never a silent pass; every other fixture hard-fails.
7. **Reports per-fixture pass/fail** using the binding's native test
   framework, labelled by the fixture `id`.
8. **Surfaces an excused fixture that now round-trips cleanly** as a
   visible note, not a failure. A binding that stops applying a permitted
   transform, or that fixes its own defect, is improving; the ledger entry
   is then stale and should be trimmed by hand. (A hard "an excused
   fixture MUST differ" assertion — which the per-binding local fidelity
   tests do use — cannot be shared here, because the bindings genuinely
   differ on which optional transforms they apply. Shared, it would fail
   the *correct* binding.)
9. **Asserts the saved version** — when a fixture carries `saved_esm`, the
   `esm` of `save(load(F))` equals it. A binding whose plain load leaves
   `{ref}` mounts as stubs resolves them before this check, since the floor is
   about the document the mounts inline.
10. **Asserts the saved document** — when a fixture carries `saves_as`,
    `save(load(F))` equals that document under the same normalizations, with
    mounts resolved first as in item 9.

Reference implementation:
`pkg/EarthSciAST.jl/test/conformance_round_trip_test.jl`. The adapters run
~150 lines each — larger than the ~40 of the idempotence-only era, because
the contract itself grew a normalization pass and two ledgers. Anything
beyond that is the contract leaking into the adapter: push it back here.

## Optional participant: `lean`

`lean` is the executable Lean model of the spec (`formal/`, adapter
`esm-lean`). The runners below recognize it as an **optional** participant
(`OPTIONAL_BINDINGS` in `scripts/conformance_lib.py`). It joins every
default run. When its adapter is not configured, it is reported as a named,
unrequired exclusion (`optional_exclusions` in the report, `adapter_status`
`not_configured`) and never fails the run. When it is configured, it is gated
exactly like a binding. No manifest may list it in `bindings_required`.

Where a manifest (or an inline-test fixture) names `reference_binding: "lean"`,
the model is also the owner of the expected outputs: they are minted from it, and
`scripts/formal-audit.py fixtures` fails in the formal workflow when one is not
what it computes. `formal/README.md` ("Expected outputs Lean owns") lists those
tiers and how to regenerate each.

| Runner | How to configure `lean` |
|---|---|
| `run-inline-tests-conformance.py` | `$EARTHSCI_INLINE_TESTS_ADAPTER_LEAN`, or `earthsci-inline-tests-adapter-lean` on PATH. The manifest adapter protocol, plus `--compiler`. Its refusals go in the fixture's `named_exclusions`, like any binding's. |
| `run-determinism-conformance.py` | `$EARTHSCI_DETERMINISM_ADAPTER_LEAN`, or `earthsci-determinism-adapter-lean` on PATH. The manifest adapter protocol. Rank base 0 unless `rank_base_pin` says otherwise. |
| `run-property-corpus-conformance.py` | `$EARTHSCI_PROPERTY_CORPUS_ADAPTER_LEAN`, or `earthsci-property-corpus-adapter-lean` on PATH. The round-trip driver protocol (`<cmd> <fixture.json>...` → JSON on stdout, as in `scripts/property_corpus/roundtrip_python.py`). |
| `compare-conformance-outputs.py` | Write `<output-dir>/lean/results.json`. `--optional-languages` with no value turns this off. |

The `test-conformance.sh` stages pass explicit `--bindings` lists, so `lean`
runs there only after a stage names it.

## Adding a fixture

1. Add the `.esm` file under `tests/` in an appropriate category
   subdirectory.
2. Append an entry to `round_trip/manifest.json`. Keep `id` unique.
3. Verify every binding still passes. A fixture that one binding cannot
   round-trip is a legitimate bug — file a bead, don't remove the fixture,
   and don't reach for `load_transforms` unless you can cite the clause
   that REQUIRES the rewrite.
