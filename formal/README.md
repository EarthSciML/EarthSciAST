# `formal/` — a Lean 4 model of the ESM specification

This directory holds one Lean model of the ESM format. **It is the specification
wherever a section of `esm-spec.md` or `CONFORMANCE_SPEC.md` names one of its
definitions** (maintainer ruling, 2027-01-01): that section then only describes
the construct and links to the definition. Everywhere else the prose is the
specification, and the model follows it clause by clause. The model is never
written from a binding's source. It serves three purposes:

1. **The specification** of the constructs whose sections name it ("Changing the
   specification" below).
2. **Proofs.** Claims the spec makes (rewriting is deterministic, the units
   checker is sound, an empty `min_sum` reduction is `+∞`, …) are stated as
   Lean theorems about the model and proven, or refuted with a counterexample.
3. **A reference participant.** The model is executable. The `esm-lean`
   adapter reads the same fixture JSON the bindings read and emits the same
   result JSON, so the conformance runners can score every binding against a
   reference that is not one of the bindings.

## Layout

| Path | Contents |
|---|---|
| `lean-toolchain`, `lakefile.toml` | Pinned Lean toolchain and Mathlib version |
| `Esm/` | The model, one module per spec area |
| `Esm/Expr/` | The Expression AST, its evaluator and template expansion (the slice built so far is listed in `Core.lean`) |
| `Esm/Expr/Recurrence/` | Recurrences and recurrence groups (§4.3.1.1, §4.3.1.2): the coefficient walk, the admission and rejection tables, candidacy, the ordered sweep, and proofs that the walk is sound, that a proven lag never faults in range, that a finished sweep is the unique solution of its equations, and that every slice-by-slice order agrees with it |
| `Esm/Lib/` | Standard-library templates as ASTs, generated from `lib/*.esm` by `scripts/gen-lib-templates.py` (`--check` runs in CI) |
| `Esm/Closed/` | Reference definitions (interpolation, calendar, keys and ranks, planar overlap) and the theorems that each standard-library template, expanded and evaluated, computes its reference |
| `Esm/Determinism.lean` | Ordered distinct keys, dense ranks, exact equality matches and exact additive group-by (CONFORMANCE §5.5). The determinism harness compares model output on the existing producer fixtures and their input variants. |
| `Esm/Reactions/Stoichiometry.lean` | Exact rational stoichiometry and kernel-checked conservation weights for the real mass-action ODE (§7.4) |
| `Esm/Reactions/Lowering.lean` | The §4.6.2 reaction lowering (rate law, net coefficient, per-species sum), generic in the coefficient and output types; the flatten adapter instantiates it |
| `Esm/Reactions/LoweringProofs.lean` | The lowering, with exact decimal coefficients and expression trees, evaluates to each species' tendency, which equals the stoichiometric product |
| `Esm/Scoping/Paths.lean` | Scoped references (§4.6, §4.9.2): the segment walk finds exactly the declared paths and agrees with the dotted-name lookup |
| `Esm/Flatten/Namespacing.lean` | Flattening's namespacing step: the flat name list is the document's dotted variable paths, the flat system read back is the hierarchical one (each reference and join name resolved in its owner's scope, first segment deciding, under any loop symbols, for any left-hand side and declared shape), and the flat balance counts are the components' sums; the flatten adapter uses its component list, name list and name resolution |
| `Esm/Flatten/Regions.lean` | The region cover of an arrayed unknown (§4.9.4): the check accepts exactly when every element is written once, and a refusal names a real gap, overlap or outside element |
| `Esm/Flatten/Lift.lean` | The one-grid check of the pointwise lift (§10.5): refused exactly when two candidates name different index sets |
| `Esm/Coupling/Couple.lean` | `couple` connectors (§10.3): an additive or multiplicative connector adds to or scales the last `D(to)` and is refused exactly when there is none; a replacement sets the algebraic definition and is refused when `to` has a tendency or is no declared unknown |
| `Esm/Coupling/Compose.lean` | `operator_compose` matching and merging (§4.7.1, §10.2): the inverted translate map, the direct / translated / bare-name match, the merge (which reads `translate` only through the match plan) and the `require_match` report; `_var` values and bare endpoints change no merge |
| `Esm/Coupling/Import.lean` | Coupling libraries and `coupling_import` (§10.9, §10.10): what the purity and bind checks accept, stated over what they read of a document; the bind path walk in a valid document; role substitution of one reference |
| `Esm/Events/Affects.lean` | Event affect targets (§5.3): only unknowns, `event_affects_parameter` / `event_var_undeclared`, `_var` never faulted |
| `Esm/Initialization/Start.lean` | Start of run (§11.4.2, §11.4.3): the `ic_reads_state` chain search, complete once its depth exceeds the observeds, and forward substitution over a system already in triangular order (finding the order is not modelled). The flatten adapter runs neither. |
| `Esm/Rewrite/FluxConservation.lean` | Exact finite-volume flux balance with nonzero cell measures and cancelling interior orientations |
| `Esm/Simulation/PeriodicHeat.lean` | Exact real trajectory for the four-cell periodic heat stencil, checked for every initial field and diffusion coefficient |
| `Esm/Simulation/PeriodicHeatEight.lean` | Exact real trajectory for the eight-cell periodic heat stencil, including the two modes with square-root eigenvalues |
| `Esm/Document/Source/` | ESM documents as Markdown and Typst sources: the skeleton with its path-keyed fallback, the math entries (equations, initialization equations, constraints, reactions, templates and rules), the two containers, and their round-trip and prose-independence theorems (`parseMd_printMd`, `parseTyp_printTyp`) |
| `Adapter/Main.lean` | The `esm-lean` executable used by the conformance runners (also `print-md`, `parse-md`, `print-typ`, `parse-typ`, `canon`, which generate the golden set in `tests/conformance/document_format/` through `scripts/gen-document-format-fixtures.py`; `formal-audit.py fixtures` checks it is current) |
| `inventory/*.json` | Every normative (`MUST`) clause of the two spec files, classified |
| `properties/*.json` | The property registry, one file per spec area: what is claimed about which clauses, and its status (`properties.json` lists verified checkers) |
| `QUESTIONS.md` | Spec ambiguities awaiting a ruling, and the rulings once made |
| `PHASE3_AUDIT.md`, `PHASE5_AUDIT.md` | Status of each phase-3 (phase-5) clause without a property: scored, unchecked, not modelled or reclassified |
| `../scripts/formal-audit.py` | The audit gate |

## Building locally

On the Illinois cluster, the pinned Lean and Mathlib install lives on project
storage. Use it from an EarthSciAST checkout with matching dependency pins.

```bash
lean_bundle=/projects/illinois/eng/cee/ctessum/ctessum/libs/earthsci-lean/v4.35.0
source "$lean_bundle/env.sh"
"$lean_bundle/attach" formal
(cd formal && lake build)
```

`attach` checks the toolchain and manifest before linking the shared package
cache. A fresh installation needs a filesystem with room for several GB.

```bash
export ELAN_HOME=/projects/illinois/eng/cee/ctessum/ctessum/libs/elan
export PATH=$ELAN_HOME/bin:$PATH
cd formal
lake exe cache get   # prebuilt Mathlib; never build Mathlib from source
lake build
python3 ../scripts/formal-audit.py all
```

## Static assertion conformance

The Lean adapter reads the original ESM documents and evaluates state-free
scalar and array observations at the authored times and parameter overrides.
It supports element names, named-axis `coords`, and the `min`, `max`, `mean`,
and `integral` field reductions. To score it against the current inline-test
goldens, run the shared harness from the repository root after `lake build`.

```bash
EARTHSCI_INLINE_TESTS_ADAPTER_LEAN="python3 scripts/run-lean-inline-tests.py" \
  python3 scripts/run-inline-tests-conformance.py \
  --manifest tests/conformance/scalar_operator_semantics/manifest.json \
  --bindings lean --compiler interpreter
```

The report lists integrated state assertions and out-of-scope fixtures as
exclusions. Select the `faq_pointwise_filter`, `faq_stepped_ranges`,
`array_expression_forms`, `broadcast_alignment`, or `static_array_semantics`
manifest to score state-free array cases. Run `python3 formal/scripts/test_static_array_assertions.py` for
constant-gather values and faults, indexed observations, and the static array
operation checks. The shared cases exercise rank-two indexed LHS spellings and
elementwise gathers, named-axis alias permutation, and whole-array transpose.
Run `python3 formal/scripts/test_ragged_faq.py` for ragged parent tuples, empty
reductions, and scoped backing factors.

Run the `recurrence` manifest and `python3 formal/scripts/test_recurrences.py`
for recurrences. The test covers what the manifest does not score for Lean: the
two expected faults, the rejection codes and paths, the reported axes and lags,
and the cycles that stay an `observed_cycle`. `esm-lean recurrences` reports the
last three for a JSON array of documents. A recurrence with a `join`, or whose
frame has a range other than `1 … n` off the recurrence axis, is refused as
unsupported.

`Adapter/Pieces.lean` joins the equations that each define some cells of an array
into one `faq` over all of it, whose body chooses the piece by the cell's
coordinates. A gap or an overlap is refused as `equation_count_mismatch`. Pieces
that read their own array are then checked and swept as one recurrence.

Static `faq.join.on` gates resolve local loop symbols, interval and categorical
index sets, and rank-one key columns, including constant computed columns.
Self-joins honor the default side order and explicit `syms`. The evaluator
intersects matching partners across gates while keeping the contraction order
and the authored filter. Static `faq.join.overlap` accepts point, rectangle,
and ring envelopes and applies the closed, epsilon-inflated predicate. Both
gate types use the same ordered partner traversal.

The static adapter materializes derived extents and named member-factor arrays
from top-level `distinct: true` Boolean FAQs with integer keys. Ordinary ragged
contractions bind positions and gather the values array explicitly. A ragged
value-invention range binds each member directly (§4.3.1). Top-level overlap
producers can use earlier materialized extents and member arrays. Direct
equality keys on ragged or derived axes, nested and imported producers, and
provider-backed data remain open.

A full gather of an elementwise expression with known extents checks every
subscript and uses the per-cell evaluator at the selected coordinate. An
elementwise conditional chooses its branch at that coordinate. The array
proofs cover both this dispatch and the checked gather on successfully
materialized values. Whole-array operands keep their evaluation scopes.
Partial gathers keep the trailing axes and use the materialized slice path.

The `static-assertions` executable mode also accepts a JSON array
of `{test_id, assertion_idx}` requests on stdin and returns binary64 bit
patterns in the same order. It reports unsupported precision or scaled angle
units explicitly when a model declares Float32 or requires angle conversion. A
recurrence whose members are all Float32 is swept in binary32 when it reads no
other variable and no other equation reads it.

## Expected outputs Lean owns

For some tiers the committed expected outputs are the model's: the manifest, or
one fixture in it, says `reference_binding: "lean"`. `python3
scripts/formal-audit.py fixtures` recomputes them all with the built `esm-lean`,
and the formal workflow fails when a committed one differs.

| Tier | What Lean owns | Regenerate with |
|---|---|---|
| `document_format`, `canonical_document` | every file | `scripts/gen-document-format-fixtures.py`, `scripts/gen-canonical-unit-spelling.py` |
| `canonical` | every `expected` and `expect_error` | `scripts/run-canonical-lean.py --write` |
| `determinism` | every `expected` block | `scripts/run-determinism-conformance.py --write-golden --bindings lean` |
| `tests/closed_functions` | every scenario | `scripts/run-closed-functions-lean.py --write` |
| `interp_templates`, `datetime_templates` | every golden | `scripts/run-inline-tests-conformance.py --manifest <manifest> --write-golden --bindings lean --compiler interpreter` |
| `relational_templates`, `geometry_templates` | the goldens of `argmin_template` and `planar_overlap` | the same |

The determinism and inline-test commands need the adapter variables that
`check_fixtures` in `scripts/formal-audit.py` sets.

The model is the reference only where its answer is the specification's: exact
arithmetic, or the document's own operations each rounded once. A document that
integrates in time keeps its present reference, and so does one whose values
come from a platform's math library (`spherical_fan`), which Lean checks within
the tier's tolerance.

Each command rewrites the committed files, so `git diff` shows what moved. A
changed value is a decision, not a side effect: compare it with the specification text, find which side is wrong,
and show it to the maintainer before committing it.

## Changing the specification

To change what a construct does when its section names a Lean definition:

1. Get the maintainer's ruling, as for any change to the format. An open question
   goes to `QUESTIONS.md` first.
2. Change the Lean definition and its doc comment.
3. Repair the proofs. A theorem whose statement is no longer true is retired with
   a pointer to the ruling, and a new one is stated (Rules, below).
4. Change the shared fixtures under `tests/`, and the bindings.
5. Read the section's description again. It holds no rules, so it usually stays
   as it is.

To change a rule that the prose still states, change the prose, then the model,
the fixtures and the bindings.

To hand a prose section over to Lean ("convert" it):

1. Compare every rule in it with the Lean definition. Where the two differ, or
   Lean says nothing or answers `unsupported_construct`, that rule stays as prose
   under "**Also normative (not in Lean).**", and a difference gets a
   `QUESTIONS.md` entry. Converting a section never changes a rule.
2. Make the definition readable as a specification. It belongs in `Esm/`, not in
   `Adapter/`. Its doc comment says in plain words what it defines, and a refusal
   names its error code.
3. Keep the heading and its number. Write what the construct is for and how to
   write it, at most one small example marked as an illustration, and then the
   references, each link labelled with the full declaration name:

   ```markdown
   **Normative definition (Lean).**

   - [`Esm.Units.table`](formal/Esm/Units/Registry.lean): every symbol, with its
     dimension and exact scale.
   ```

4. Move each inventory clause of the section from `quote` to `lean` (below), and
   run `python3 scripts/formal-audit.py inventory` and `references --lean`. The
   second fails when a named file or declaration is missing, renamed or moved,
   or has no doc comment.

## Rules

- **Properties quantify.** A statement about fixed inputs is a test, not a
  theorem. The audit rejects a `lean_statement` with no quantifier unless the
  entry carries `closed_ok` with a reason.
- **Statements are never edited to make them pass.** If the spec changes
  (in Lean or in prose), the old property is retired (with a pointer to the ruling) and a new one added.
  A fix turns a refuted property into a proven one with its statement unchanged.
  An edit that only adds an instance binder an extended model needs (such as
  `[Elem α]` when the evaluator gained elementary functions) to an existing
  statement is allowed and does not count as weakening it (ruling 17).
- **A refutation needs a reproducer**: a fixture under `tests/` showing the
  behaviour in at least one binding, or a `QUESTIONS.md` entry showing the spec
  admits it. For a rule the prose states, a Lean counterexample with neither is
  presumed to be a model bug.
- **When the model and a binding disagree, the specification decides.** If the
  section names the Lean definition, the binding is wrong, even if every binding
  agrees with it. When every binding disagrees, first check with the maintainer
  that the definition says what was meant; it holds until it is changed. If
  the prose states the rule, compare both with the prose. When the model then
  disagrees with every binding, suspect the model first.
- **No escape hatches.** `sorry`, `admit`, `native_decide`, new `axiom`
  declarations and kernel-check skipping are rejected everywhere except in a
  registered verified checker (`verified_checkers` in `properties.json`), and
  a theorem may depend only on `propext`, `Classical.choice` and `Quot.sound`.
- **Every batch of proofs gets a hollow-proof review** by someone who did not
  write it: a statement that assumes its conclusion, or holds vacuously because
  its hypotheses cannot all be true, passes every automated check.

## Expression property corpus

From the repository root after `lake build`, run the Lean expression
parse/emit adapter against the shared source fixtures:

```bash
EARTHSCI_PROPERTY_CORPUS_ADAPTER_LEAN='formal/.lake/build/bin/esm-lean expressions' \
  python3 scripts/run-property-corpus-conformance.py \
    --bindings lean --fail-on-source-mismatch --check-number-spelling
```

The runner checks every `tests/property_corpus/expressions/expr_*.json` against
`SOURCE`. A fixture with an authored normalization uses its matching
`tests/property_corpus/expected/` file. This covers bare expression syntax and
canonical numbers. Document loading and operator resolution require a document
scope. Include `lean` alongside the other bindings in `--bindings` to score it
in the full cross-binding run.

## The clause inventory (`inventory/*.json`)

Every occurrence of `MUST` (including `MUST NOT`) in `esm-spec.md` and
`CONFORMANCE_SPEC.md` is covered by exactly one clause entry's quote (a clause
whose quote contains several `MUST`s covers them all). A clause whose rule now
lives in Lean names the definitions instead, so the inventory still lists every
requirement. One file per chunk of
one spec file:

```json
{
  "source": "esm-spec.md",
  "clauses": [
    {
      "id": "spec.4.2.minmax-arity",
      "section": "4.2",
      "quote": "Conforming bindings MUST reject `min`/`max` nodes with fewer than two arguments.",
      "class": "semantic",
      "phase": 2,
      "area": "scalar",
      "note": "A min/max node with fewer than two arguments is rejected at load."
    }
  ]
}
```

| Field | Meaning |
|---|---|
| `id` | `spec.<section>.<slug>` for `esm-spec.md`, `conf.<section>.<slug>` for `CONFORMANCE_SPEC.md`. Lower case; the slug names the requirement. Unique across all files. |
| `section` | The number of the nearest numbered heading above the quote (`4.2`, `9.6.3`, `7.3a`). Un-numbered sub-headings belong to the numbered section that contains them. |
| `quote` | Verbatim text from the spec containing the `MUST`, long enough to occur exactly once in the file. Line breaks and runs of spaces are ignored when matching, so a quote may be copied across a hard wrap. |
| `lean` | Instead of `quote`, once Lean states the rule: the definitions or theorems that state it. The clause's section must link to each of them. |
| `replaced_quote` | Only with `lean`: the sentence the spec used to have. It is a record, not a rule, and must no longer occur in the spec. |
| `class` | `semantic`, `later` or `out_of_scope` (below). |
| `phase` | For `semantic` and `later`: the plan phase that formalizes it (below). Omit for `out_of_scope`. |
| `area` | One of the areas listed in `scripts/formal-audit.py` (`AREAS`). |
| `note` | One line. For `semantic`/`later`: the property it becomes, in plain words. For `out_of_scope`: why. |
| `concern` | Optional. Set it when the clause is ambiguous, contradicts another clause, cannot be stated precisely as written, or relies on a fact that seems false. Say exactly what is wrong. Each concern becomes a `QUESTIONS.md` entry. |
| `blocked_by` | Optional, `Q-n`. Set only when the citation itself cannot pass the audit because the spec document is defective (a section number used twice, say). The audit then reports the failure as a known spec defect instead of an error. Once the spec is fixed the citation passes, and the audit fails on the stale `blocked_by` until it is removed and the ruling recorded, so the question is closed in the same change that fixes it. |

### Classes

- **`semantic`** — the clause constrains something the model computes in its
  assigned phase: the value of an expression, an accept/reject verdict and its
  diagnostic code, the output of a structural transform (canonicalization,
  rewriting, flattening, ordering of emitted sets), or an exact constant.
- **`later`** — formalizable in principle, but it depends on something the plan
  does not model in phases 0–7, such as runtime event handling or an
  integrator's trajectory. Give the nearest phase (not 6, which is out of scope).
- **`out_of_scope`** — not a property of the format's semantics: file I/O and
  data access, performance and memory, API shape and naming in a binding,
  review or authoring policy ("reviewers MUST reject…"), the mechanics of the
  conformance harness itself, or integrator behaviour that only the dropped
  phase 6 would have modelled.

### Phases

| Phase | Scope |
|---|---|
| 0 | Infrastructure (no clauses are assigned here) |
| 1 | The unit registry table (§4.8.1) |
| 2 | Scalar expression evaluation (§4.1–4.2), parsing, canonical form, round-trip, the units checker (§4.8.2+), the determinism contract and semiring registry (CONFORMANCE §5.5–5.6), diagnostics for these |
| 3 | Arrays, `faq`, `makearray`, broadcasting, gathers (§4.3 and the array sections of CONFORMANCE §5) |
| 4 | Rewrite rules, templates, imports, metaparameters, discretization rules (§9.6–9.7) |
| 5 | Reaction systems, flattening, coupling, name resolution, subsystem inclusion, events, domain/ICs, inline tests and analyses (§4.4–4.7, §4.9, §5, §6.6–6.7, §7, §10, §11) |
| 6 | Out of scope (maintainer ruling, 2026-12-16). It was simulation against manufactured or exact solutions (proving `pde_simulation` references exact, a new `tests/manufactured` tier, and the solver tiers). The existing periodic heat proofs (`Esm/Simulation/`, `properties/periodic-heat.json`) stay. No clause is assigned here: its clauses moved to phase 5, or to `out_of_scope` when they concern only what an integrator receives or produces. |
| 7 | Compiled backends, precision, anything beyond the spec core |

## The property registry (`properties/*.json`)

```json
{
  "verified_checkers": [],
  "properties": [
    {
      "id": "P-interp-lib-searchsorted-eq",
      "clauses": ["spec.9.6.3.bindings-cover-params"],
      "statement": "The searchsorted template of lib/interp.esm, applied and evaluated, gives the reference searchsorted's result.",
      "lean_statement": "∀ {α : Type} … (a : List ℝ), … → Esm.Expr.evalApply Esm.Lib.Interp.searchsorted … = …",
      "status": "proven",
      "theorem": "Esm.Closed.TemplateAst.searchsorted_template_eq"
    }
  ]
}
```

A property about the document source formats (Markdown, Typst, the math
notation), which `formal/Esm/Document/Notation.lean` defines and the spec does not,
names that defining file as `defined_by` instead of citing inventory clauses
(`properties/document-formats.json`).

`status` is `open`, `proven`, `refuted` (with `reproducer`: a repo path or a
`QUESTIONS.md` anchor) or `question` (with `question`: a `QUESTIONS.md` anchor
`Q-n`). For `proven`, the audit elaborates `example : <lean_statement> :=
@<theorem>`; for `refuted`, `example : ¬ (<lean_statement>) := @<theorem>`.

## Canonical expression bytes

`esm-lean canonical-json <expression.json>` emits the structural expression
format of discretization RFC §5.4. This format retains the integer/float token
kind and signed zero. The `canon` mode applies CONFORMANCE §5.5.3.1's document
number rules. The expression canonicalizer is an explicit serialization API.

From the repository root after `lake build`, run `python3 scripts/run-canonical-lean.py`
to check byte equality and fixture-level fixed points against the shared
`tests/conformance/canonical/` manifest. The scorer also checks the diagnostic
code of each rejected fixture, the kind and sign of float tokens, and the error
path of an overflow and of a literal division by zero.

For a product with literal zero factors, the adapter preserves the type and
sign of the first zero in the flattened, recursively canonicalized argument
list. The ordering of same-valued, same-kind literals is stable, including
opposite signs of floating zero. Value fields are literal payloads, and the
canonical fixture suite lists the supported non-expression fields.

`Esm/Expr/Canonical.lean` proves that flattening, removing or retaining a
typed identity, sorting, and zero annihilation preserve exact sums or products
under their respective algebraic laws. The argument-list proofs cover
flattening with normalized children and stable reordering with a retained
identity. The binary64 model gives a counterexample to value preservation
under reordering, also covered by `tests/differential/scalar/canonical_sum_order.esm`.

The wire adapter uses the terminating tree traversal in
`Esm/Expr/Canonical/Typed.lean`. For arbitrary nesting of field-free sums and
products over typed numeric literals and references, the kernel checks exact
value preservation and idempotence of the resulting expression tree. The
shared byte fixtures cover JSON decoding, emission, and the other operators.

## Rewrite and operator import conformance

`esm-lean rewrite-templates <document.esm> <component>` prints the lowered
equation or reaction roots. The loader resolves local paths and `esm:std/`
imports, preserves the effective declaration order, and merges the renamed
index sets before checking `where` constraints. It carries symbolic edge
bindings through nested imports and folds structural bounds at document close.
Library-local enum references specialize in the file that owns the reference.
Open symbol parameters specialize at their call site.

`--emitted` adds the merged index sets and the component's operator registry
to the expression projection. It keeps authored order, registers rewritten
body variants in canonical order, and repoints each affected reference.
`--expanded` prints the explicit expansion of the reachable bodies and counts
rewrite depth through each reference.

From the repository root, run `python3 scripts/run-lean-rewrite-conformance.py`
to check those expression roots against the shared `expression_templates`
fixtures and their load-time diagnostics. For emitted projections, the check
also compares registry order and reloads the projected result byte for byte.

Use `esm-lean rewrite-templates --emitted --document <document.esm>` to lower
equation and reaction roots across a document, including local subsystem
mounts and coupling-scoped operators. The output keeps the document envelope,
lowers expression-valued `variable_map` transforms in the receiving component's
scope, and materializes surviving operator references there. A local file mount
lowers transforms addressed to its receiver before it prunes the registry.
A transform whose axis name would be captured by the mount's axis rename is
rejected with `unsupported_construct`.
`--expanded --document` expands the references for inspection. The shared
whole-document cases check the coupling transforms, local mount resolution,
and byte-for-byte reloads. URL resolution and generated time-derivative entries
remain open.

`Esm/Expr/ExpansionProofs.lean` proves that successful runs of the typed
`expandRefs` traversal are invariant under extra fuel and equivalent name
lookups. If each authored body reference strictly decreases a rank, fuel
greater than the rank of each input reference suffices, and every successful
result is reference-free. This fuel bounds typed reference expansion. The
JSON rewrite adapter checks its separate 64-pass rewrite budget against the
shared fixtures.

`Esm/Expr/ExpansionOrder.lean` proves that the order of expansion does not
matter (§9.6.4 rule 2). A step replaces one reference anywhere in the
document's own tree, including inside another reference's bindings. If the
body-reference graph is acyclic, every sequence of steps terminates. If also
every reference names a known definition, covers its parameters exactly, and
binds no reference to a parameter that fills a scalar field, every maximal
sequence ends in the one reference-free tree `expandRefs` returns. The last
condition is needed: a reference bound to a range's `from` gives different
trees in different orders, and §9.6.1 requires a literal there. The theorem
does not cover inlining into a stored definition body, which is not
order-independent: inlining `inner()` with free name `p` into `outer(p)`
captures that name when `outer` is later instantiated.

## Flattening conformance

`esm-lean flatten <document.esm>` expands operator references and flattens
models and reaction systems with `variable_map`, `operator_compose`,
and additive or multiplicative `couple` edges. It also expands
`coupling_import` entries. The JSON output
carries declaration-ordered maps, qualified references, per-equation provenance,
and parameter updates with their loader fields. Local mounts use the same loader
as the whole-document rewrite. Data updates resolve against the merged source
registry, with the assembling document's declarations taking precedence.
Reaction equations follow the tree and binary64 coefficient rules in
esm-libraries-spec §4.6.2. Right-hand-side time derivatives resolve
against the assembled equations after coupling. Scheduled update expressions
retain `Pre` reads of qualified variables.

The adapter reads the components into the tree of `Esm/Flatten/Namespacing.lean`
and takes its component list, flat names and per-reference resolution from
there. For components with declarations of any shape and equations with any
left-hand side, the model proves that namespacing keeps the value of both sides
of every equation, under any loop symbols, and of every update expression (the `update` fields and the bounds `lb`/`ub`, which may be
any expression by Q-151, all read in the declaring component's scope by Q-150) and refuses exactly the references that resolve nowhere,
each reference read as esm-spec §4.6 says (its first segment decides: a local
subsystem key is read below the owner only), against a hierarchical system
defined by recursion on the tree; and that the flat counts of unknowns and
equations add up over the top-level components (`properties/flatten.json`).
The reaction lowering, the reading of JSON into terms, rules and equation
kinds, and the JSON expression walk that applies the resolution are not
proved. The adapter refuses a dotted independent variable and an empty walked
key, and checks the equation balance of the whole flattened system, leaving
out a reaction-system species no equation targets (esm-spec §4.9.4). The
adapter looks names up in a hash index whose lookup is proved equivalent to
the model's list lookup.

Two lifts run on the coupled equations, before time derivatives resolve: the
pointwise lift (esm-spec §10.5, esm-libraries-spec §4.7.5) and the elementwise
lift of an operator application (§9.6.11). They are tested, not proved, except
the check that a component has one grid. References are expanded first, so the
output holds no cellwise variant. The region cover of §4.9.4 is checked for every
arrayed unknown an equation writes.

Run `python3 scripts/run-lean-flatten-conformance.py` after `lake build` to check
the flattener against the shared fixtures. It scores every case and refusal of
`tests/conformance/flatten/cases.json` and `tests/conformance/flatten_wire`
except the ones it lists with a reason, and a listed case that starts to match
or is refused with another code fails the run. It also checks a mounted
reaction system and its inline twin, the reaction lowering form corpus, the
region cover, join names, coupling behavior and event affect-target
diagnostics. Events, `guesses`, registered update handlers and `lift_over`
mounts remain open; the flattener refuses them.

## Flux and reaction conservation

The flux proof covers the exact cell-measure-weighted divergence. It reduces
the interior sum to the boundary when opposite face incidences cancel. The
line-stencil theorem derives the cancellation directly from the two adjacent
face samples.

The reaction model distinguishes the chemical stoichiometric matrix from the
matrix acting on the ODE, where reservoir rows are zero. A rational weight
vector accepted against the latter matrix has zero derivative and is constant
along a solution. The boundary theorem covers fractional substrate orders.
Run `python3 formal/scripts/test_reaction_stoichiometry.py` after `lake build`
to check the existing reaction matrices and representative conservation weights
with Lean's kernel.

Run `esm-lean certify conservation <document.esm> [component]` to compute
conservation laws from the exact reaction stoichiometry. Local component mounts
are resolved before the reaction system is selected. The result names the
reaction system and lists its species in declaration order. Each row of
`basis` gives the weights of one conserved linear combination in that order,
encoded as exact rational strings. The calculator interprets the canonical
decimal stoichiometric coefficients as exact rationals. The kernel checks
zero weighted reaction tendency, the identity on the free species, and a
left inverse of the selected pivot minor. These checks certify that the
reported rows form a basis for the left kernel of the component's rational
stoichiometric tendency matrix. The calculation concerns the reaction
tendencies before any couplings, constraints, or events. Omit the component
name when the resolved document contains a single reaction system; a dotted
component name (`Host.Chem`) selects a reaction system mounted below a model.

`python3 formal/scripts/certify_conservation_corpus.py <EarthSciModels>` runs
the command on every reaction system of a model corpus: top-level ones, and
ones mounted below a component at any depth, inline or by a local `ref`, by
their dotted component path. A refused system, an unreadable file, a
`reaction_systems` that is not an object, and a mount the script cannot
inspect all fail the run unless `formal/scripts/conservation_ledger.json`
lists them with a reason equal to the failure's reason line (its last non-empty line, read without the file prefix and with corpus paths made relative); an empty reason fails the run. Every entry of a `reaction_systems` map is certified, even one with no species or reactions, and a `ref` mount whose `model` or `reaction_system` selector names a component the file lacks is reported, not resolved to some other component.
`formal/scripts/test_certify_conservation_corpus.py` checks those rules on a
small corpus. The nightly and manual runs of `.github/workflows/formal.yml`,
and pull requests that change the certifier, the script or the ledger, run it
on EarthSciModels' default branch. On 2026-12-21, at EarthSciModels `5a12ae1`,
all five reaction systems were certified, and the ledger is empty:

| Reaction system | Species | Reactions | Conserved combinations |
|---|---|---|---|
| `components/gaschem/superfast.esm` `SuperFast` | 15 | 27 | 3 (the reservoirs `O2`, `CH4`, `H2O`) |
| `components/gaschem/pollu.esm` `Pollu` | 20 | 25 | 3 |
| `components/gaschem/radm2/radm2.esm` `RADM2` | 59 | 157 | 2 (sulfur, and odd nitrogen) |
| `components/gaschem/cbmz/cbmz.esm` `CBMZ` | 68 | 139 | 8 |
| `components/gaschem/geoschem_fullchem.esm` `GEOSChemGasPhase` | 275 | 819 | 12 |

The certificate is exact for the coefficients as written. CBMZ writes its
fractional coefficients as binary32 values printed in full (`0.30000001192092896`).
Some of its certified weights are therefore rationals such as
`-27000000700354575/9750000201165676` rather than the intended small integers.
The corpus mounts no reaction system below a model, so all five are top-level.
