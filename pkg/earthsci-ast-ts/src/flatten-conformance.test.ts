/**
 * Drives the shared `flatten` conformance corpus
 * (`tests/conformance/flatten/cases.json`).
 *
 * The corpus is generated from the PYTHON oracle
 * (`scripts/generate-flatten-corpus.py`) and pins the canonical
 * `FlattenedSystem` field set of esm-libraries-spec §4.7.5 step 4 for every
 * case, plus the documents it refuses (counts pinned below). TypeScript is a CONSUMER of it, not its oracle, so
 * this suite is where the corpus does its real work: every field is compared as
 * an ORDERED sequence, never as a set.
 *
 * Order is the property most likely to differ silently. Step 4 makes DOCUMENT
 * order normative — components in file order, variables in declaration order,
 * coupling-merged entries keeping first-occurrence position — because a
 * parameter vector is positional. `fixtures/sde/ornstein_uhlenbeck.esm` is the
 * standing witness: it declares `x, theta, sigma, Bw`, so its recorded parameter
 * list `[OU.theta, OU.sigma, OU.Bw]` fails under sorted order, under reverse
 * order, and under any host-map iteration order. The dedicated ordering test at
 * the bottom states that explicitly, so a regression names the rule it broke
 * instead of dumping a diff.
 *
 * Every expression (an equation side, a summand, an event condition or affect
 * side, a bound or default that is an expression, a field initial condition)
 * is recorded in the canonical JSON of CONFORMANCE §5.4 and compared as a JSON
 * value with every number in its canonical kind (§5.5.3.1): see
 * {@link canonicalJson}.
 */
import path from 'node:path'
import { checkCover, type WrittenRegion } from './region-cover.js'
import { beforeAll, describe, expect, it } from 'vitest'
import {
  ConflictingDerivativeError,
  DimensionPromotionError,
  flatten,
  FlattenError,
  type FlattenedSystem,
  type FlattenedVariable,
  type FlattenedVariableMap,
  VariableMapShapeConflictError,
} from './flatten.js'
import { updateRules } from './classification.js'
import { EsmDiagnosticError } from './errors.js'
import { loadString } from './parse.js'
import { emitDocument } from './template-imports.js'
import {
  canonicalJson,
  fixturesDir,
  loadMountedFixture,
  numberKinds,
  readFixture,
} from './test-helpers.js'
import type {
  AffectEquation,
  ContinuousEvent,
  DiscreteEvent,
  EsmFile,
  Expression,
} from './types.js'

// --- the corpus's JSON shape -------------------------------------------------

interface VariableCase {
  name: string
  role: string
  units: string | null
  default: unknown
  shape: string[] | null
  update_kinds: string[]
  distribution_kind: string | null
  source_system: string | null
  lb: unknown
  ub: unknown
}
interface ContributionCase {
  rhs: unknown
  origins: Array<{ component: string } | { coupling: number }>
}
interface EquationCase {
  lhs: unknown
  rhs: unknown
  source_system: string
  contributions: ContributionCase[]
}
interface EventCase {
  name: string | null
  conditions: unknown[]
  affects: Array<{ lhs: unknown; rhs: unknown }>
}
interface LoaderFieldCase {
  name: string
  owner: string
  source: string
  file_variable: string
  cadence: string
}
interface FlattenCase {
  id: string
  tier: string
  fixture: string
  system_kind: string
  independent_variables: string[]
  state_variables: VariableCase[]
  parameters: VariableCase[]
  observed_variables: VariableCase[]
  algebraic_variables: string[]
  brownian_parameters: string[]
  discrete_parameters: string[]
  equation_count: number
  equations: EquationCase[]
  continuous_events: EventCase[]
  discrete_events: EventCase[]
  domain: {
    independent_variable: string | null
    element_type: string | null
    array_type: string | null
  } | null
  metadata: {
    source_systems: string[]
    coupling_rules: string[]
    operator_applies: string[]
    callbacks: string[]
  }
  index_sets: string[]
  template_registry: string[]
  field_ics: Array<{ state: string; expr: unknown }>
  loader_fields: LoaderFieldCase[]
  lifted_shapes: Record<string, number[]>
}
interface Refusal {
  fixture: string
  error: string
  /** The diagnostic code every binding MUST refuse with, where pinned. */
  code?: string
  /** What the message MUST contain. */
  names?: string[]
  reason: string
}
interface Corpus {
  oracle: string
  cases: FlattenCase[]
  refusals: Refusal[]
}

const corpus: Corpus = JSON.parse(readFixture('conformance', 'flatten', 'cases.json')) as Corpus

// --- the TS side of the record, in the corpus's language-neutral form --------

function variableRecord(v: FlattenedVariable): VariableCase {
  return {
    name: v.name,
    role: v.type,
    units: v.units ?? null,
    default: defaultRecord(v.default ?? null),
    shape: v.shape !== undefined && v.shape.length > 0 ? v.shape : null,
    update_kinds: updateRules(v.update).map((r) => r.kind),
    distribution_kind: (v.distribution as { kind?: string } | undefined)?.kind ?? null,
    source_system: v.sourceSystem ?? null,
    lb: boundRecord(v.lb),
    ub: boundRecord(v.ub),
  }
}

/**
 * A default as the corpus records it: an expression node is `{ expr }` with the
 * expression in canonical JSON, an array element-wise, anything else itself.
 */
function defaultRecord(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(defaultRecord)
  if (value !== null && typeof value === 'object' && 'op' in value) {
    return { expr: canonicalJson(value) }
  }
  return numberKinds(value)
}

/**
 * A flattened bound as the corpus records it (esm-libraries-spec §4.7.5):
 * `null` when absent, the number itself, otherwise the flattened bound in
 * canonical JSON, so a reference is its namespaced name.
 */
function boundRecord(bound: Expression | undefined): unknown {
  if (bound === undefined) return null
  return canonicalJson(bound)
}

function variableRecords(map: FlattenedVariableMap): VariableCase[] {
  return Object.values(map).map(variableRecord)
}

function affectRecord(a: AffectEquation): { lhs: unknown; rhs: unknown } {
  return { lhs: canonicalJson(a.lhs), rhs: canonicalJson(a.rhs) }
}

function eventRecord(e: ContinuousEvent | DiscreteEvent): EventCase {
  const conditions = (e as ContinuousEvent).conditions ?? []
  return {
    name: e.name ?? null,
    conditions: conditions.map(canonicalJson),
    affects: (e.affects ?? []).map(affectRecord),
  }
}

describe('flatten conformance corpus (esm-libraries-spec §4.7.5 step 4)', () => {
  it('covers every corpus case', () => {
    // 24 = the 19 of the earlier recording, plus the `operator_compose` tier
    // (minimal_chemistry, metadata_inheritance_coupled,
    // bare_reference_resolution) — the three shared fixtures whose operator
    // model is really spelled with `_var`, which is what makes a composition
    // observable at all — plus `operator_compose_translate`, the one document in
    // the tree that pins a real TRANSLATION match (§4.7.1 step 2's namespaced
    // endpoints and step 4's merged-away-name prune), plus the
    // `chained_compose` tier: three entries chained over one state with the
    // OPERATOR as A, which is what makes step 4's ownership rule observable,
    // plus `variable_map_subsystem_endpoints` — the one document that spells
    // coupling endpoints with THREE segments, so a binding resolving them by
    // splitting on the first dot is distinguishable from one that walks the
    // whole §4.6 path, plus the two `reaction_system` event cases — a reaction
    // system's own `continuous_events` / `discrete_events`, which the schema
    // grants on the same footing as a model's and which Julia's and Rust's
    // flatten used to drop — and the three right-hand-side `D` resolution cases,
    // plus the twelve `term_provenance` cases covering §4.7.5, plus
    // `index_symbol_shadows_variable` and `loop_binder_shadowing_edges` — loop
    // symbols spelled like the model's own parameters, which must stay bare
    // (esm-spec §4.3), plus `definition_symbol_shadows_variable` — the same for
    // the subscript of a bare-index definition, with an index set in `args`
    // (esm-libraries-spec §4.7.5 step 2), plus the five `pointwise_lift` cases — the index sets
    // a lifted state is given, by size, by a shaped operand, and synthesized,
    // an operator `ic(_var)` that `field_ics` records once per lifted state,
    // and a state that already declares a shape, which the lift leaves alone
    // (esm-libraries-spec §4.7.1 step 3, §4.7.5), plus the four
    // `variable_map_data_fed` cases — a data-fed parameter mapped by
    // `param_to_var` onto a shaped target survives exactly as declared, `update`
    // and `shape` included, whatever its data source is keyed, and a state
    // source keyed like a data source stays a state, and a source that declares
    // no shape takes its target's (esm-libraries-spec §4.7.3), plus the three
    // `compose_position` cases — an operator that writes another component's
    // state, whose merge moves to the end of that component's equations
    // (esm-libraries-spec §4.7.1 step 4, §4.7.5 step 4 "Ordering"), plus the
    // `ifelse_mixed_whole_dynamic` case (tier `unshaped_mixed_ifelse`) — an
    // observed declared without a shape and defined by an `ifelse` over an
    // array keeps no shape (esm-libraries-spec §4.7.5), plus the three
    // `variable_bounds` cases — bounds carried and rewritten by the equations'
    // renaming (esm-libraries-spec §4.7.5, "Bounds follow the renaming"),
    // plus the six `pointwise_lift` cases for the routes besides the operator
    // `makearray` — a rate fed a grid field by a `variable_map`, an operator
    // written elementwise, a partial translate, the whole component with its
    // untouched states, a fixpoint across components, and a `lifting: "mean"`
    // map that triggers nothing (esm-libraries-spec §4.7.5, "Pointwise lift:
    // which states are lifted"), plus the two beside a non-pointwise route —
    // a mean `variable_map` into a component another read lifts, and a mean
    // `operator_compose` whose operator is elementwise, plus
    // `variable_map_named_targets`, which removes targets of named maps.
    // plus `coupling_transform_time_dependent`, a transform reading `t` bare,
    // plus `array_region_cover_exact`, an arrayed unknown whose stencil and two
    // ends cover its extent exactly once (esm-spec §4.9.4, Q-149),
    // plus `operator_compose_translate_target_without_equation`, a translation
    // whose A-side endpoint has no equation and so leaves B's variable
    // unmatched with no bare-name fallback (esm-libraries-spec §4.7.1), plus
    // five that pin one rule each: bare coordinates, a declared `shape: []`,
    // the loop symbols of a per-cell definition and of a `makearray`, and the
    // conflict check's exemption, plus seven for the rulings of 2026-12-23: a
    // stepped cover, the loop of a left-hand `faq` read as a number, a definition
    // by the component's own dotted name, the lift reading through references, an
    // elementwise application in a derivative and one that cannot be lifted, and
    // a transform a mount receives; plus six for derivatives written per element
    // that an `operator_compose` merges, and seven for transforms that alone use a
    // definition of the component they feed; plus five for definitions written
    // per element that an `operator_compose` adds, and seven for the
    // `operator_imports` of an inline subsystem; plus seventeen for a subsystem
    // whose definitions stand beside those of the component around it; plus three
    // for a bare-index definition whose right-hand side is a call, and four for a
    // transform into a component mounted inside another; plus the two `couple`
    // replacements of an arrayed target, whole and per element, and the loop of
    // a stencil read outside it, plus a cover by a falling range and one the
    // check does not read, definitions composed region by region, a definition
    // and a derivative that a `translate` joins, and two mounts
    // whose axis renames reach a component mounted inside them, plus an
    // application that expands to a bare name in a subsystem, three whose dropped
    // argument has an axis the result does not, a transform into a subsystem, the
    // calls that may be passed to a definition, the arguments that share a name
    // with a loop of one, and seventeen cases for the intermediate equations
    // of an operator model.
    expect(corpus.cases.length).toBe(173)
    // template_import_lib, couple_multiplicative_no_tendency,
    // couple_additive_no_tendency (an observed target),
    // couple_additive_unknown_no_tendency (an unknown with no equation),
    // couple_replacement_not_algebraic (a target with a tendency), the
    // nonterminating rewrite, `coupling_resolution_edge_cases`, whose EDGE
    // CASE 10 maps onto a target the document declares nowhere,
    // `lift_synthetic_name_clash`, a declared index set that takes the
    // synthetic lift axis's name with another size,
    // `lift_placeholder_ic_conflict`, a state given two `ic(x)` entries, and
    // the three `variable_map_data_fed` shape conflicts
    // (`scalar_source_onto_shaped_target`, `one_source_two_target_shapes`,
    // `shapeless_source_two_target_shapes`), and `lift_two_grids`, a component
    // whose candidates name different index sets, with `lift_two_grids_late`
    // and `lift_two_grids_late_disjoint`, the same seen only once the
    // component is lifted, and `variable_map_transform_missing_from`, a
    // §10.4 transform that never reads its `from`. The remaining cases cover
    // implicit replacement (Q-148), unresolved translate endpoints (Q-154),
    // array cover gaps and overlaps (Q-149), and unresolved bound and equation
    // references (esm-spec §4.6, §6.3.2), and an explicit derivative that
    // conflicts with a reaction (esm-libraries-spec §4.7.5), competing
    // derivatives across components or separate compositions, three composed
    // derivatives and three composed definitions over different elements
    // (§4.7.1), and a transform that calls a definition its mounted receiver
    // does not have (esm-spec §10.4).
    expect(corpus.refusals.length).toBe(40)
    expect(corpus.oracle).toContain('earthsci_ast.flatten')
  })

  // esm-spec §9.6.4 rules 3 and 5: a definition rewritten in two scopes has two
  // entries in the emitted document, which loads to the same system.
  // `emitDocument` leaves a `{ref}` as it is.
  const scoped = corpus.cases
    .map((c) => c.fixture)
    .filter((f) => f.includes('/subsystem_scope/') && !f.includes('mounted'))
  it.each(scoped)('the emitted form of %s keeps the scopes of its definitions', (fixture) => {
    const basePath = path.dirname(fixturesDir(...fixture.split('/')))
    const emitted = emitDocument(JSON.parse(readFixture(fixture)), basePath)
    expect(JSON.stringify(emitted)).not.toContain('__esm')
    expect(emitDocument(emitted, basePath)).toEqual(emitted)
    const reloaded = loadString(JSON.stringify(emitted), { basePath })
    expect(flatten(reloaded)).toEqual(flatten(loadMountedFixture(fixture)))
  })

  describe.each(corpus.cases.map((c) => [c.id, c] as const))('%s', (_id, expected) => {
    // No options: the corpus generator calls `flatten(load_path(path))` with the
    // default base path, and no corpus fixture carries a `coupling_import`.
    // Flattened in `beforeAll`, so a case this binding refuses fails its own
    // tests instead of aborting the collection of the whole file.
    let flat!: FlattenedSystem
    beforeAll(() => {
      flat = flatten(loadMountedFixture(expected.fixture))
    })

    // --- the ordered maps, WITH their per-variable metadata -----------------
    //
    // Compared as ARRAYS: `toEqual` on an array is order-sensitive, which is the
    // whole point. A membership-only assertion would pass under sorted order and
    // hide the exact defect this corpus exists to catch.

    it('state_variables (ordered, with metadata)', () => {
      expect(variableRecords(flat.stateVariables)).toEqual(numberKinds(expected.state_variables))
    })

    it('parameters (ordered, with metadata)', () => {
      expect(variableRecords(flat.parameters)).toEqual(numberKinds(expected.parameters))
    })

    it('observed_variables (ordered, with metadata)', () => {
      expect(variableRecords(flat.observedVariables)).toEqual(
        numberKinds(expected.observed_variables),
      )
    })

    // --- the §6.3.1 SUBSETS -------------------------------------------------

    it('algebraic_variables is an ordered subset of state_variables', () => {
      const names = Object.keys(flat.algebraicVariables)
      expect(names).toEqual(expected.algebraic_variables)
      // esm-libraries-spec §4.7.5 step 4: a subset, not a sibling bucket. A
      // binding that files algebraic unknowns in a bucket DISJOINT from
      // `state_variables` emits a `u` vector that silently omits them.
      for (const name of names) {
        expect(Object.keys(flat.stateVariables)).toContain(name)
      }
    })

    it('brownian_parameters is an ordered subset of parameters', () => {
      const names = Object.keys(flat.brownianParameters)
      expect(names).toEqual(expected.brownian_parameters)
      // esm-spec §6.3.1: the four parameter sets PARTITION the parameters, so a
      // wiener-updated entry is a parameter that ALSO appears here. Removing it
      // from `parameters` makes the vector's LENGTH depend on whether the model
      // happens to be stochastic.
      for (const name of names) expect(Object.keys(flat.parameters)).toContain(name)
    })

    it('discrete_parameters is an ordered subset of parameters', () => {
      const names = Object.keys(flat.discreteParameters)
      expect(names).toEqual(expected.discrete_parameters)
      for (const name of names) expect(Object.keys(flat.parameters)).toContain(name)
      // ... and the two subsets are disjoint.
      for (const name of names) expect(Object.keys(flat.brownianParameters)).not.toContain(name)
    })

    // --- equations, events, registries --------------------------------------

    it('equations (ordered, in canonical JSON), with their contributions', () => {
      // `contributions` is per-term provenance (§4.7.5): compared exactly and in
      // order — the expressions, the origins and their order — for every case.
      const rendered: EquationCase[] = flat.equations.map((eq) => ({
        lhs: canonicalJson(eq.lhs),
        rhs: canonicalJson(eq.rhs),
        source_system: eq.sourceSystem,
        contributions: eq.contributions.map((c) => ({
          rhs: canonicalJson(c.expr),
          origins: c.origins,
        })),
      }))
      const want = expected.equations.map((eq) => ({
        ...eq,
        lhs: numberKinds(eq.lhs),
        rhs: numberKinds(eq.rhs),
        contributions: eq.contributions.map((c) => ({ ...c, rhs: numberKinds(c.rhs) })),
      }))
      expect(rendered).toEqual(want)
      expect(flat.equations.length).toBe(expected.equation_count)
    })

    it('field_ics (ordered) and their removal from equations', () => {
      expect(
        flat.fieldIcs.map((ic) => ({ state: ic.state, expr: canonicalJson(ic.expr) })),
      ).toEqual(numberKinds(expected.field_ics))
      // Normative: an `ic` is a datum, not an equation of motion, so no
      // surviving equation may still carry an `ic` LHS.
      for (const eq of flat.equations) {
        const lhs = eq.lhs as { op?: string }
        expect(lhs?.op).not.toBe('ic')
      }
    })

    it('continuous_events / discrete_events (ordered)', () => {
      expect(flat.continuousEvents.map(eventRecord)).toEqual(
        numberKinds(expected.continuous_events),
      )
      expect(flat.discreteEvents.map(eventRecord)).toEqual(numberKinds(expected.discrete_events))
    })

    it('independent_variables and the derived system_kind', () => {
      expect(flat.independentVariables).toEqual(expected.independent_variables)
      expect(flat.systemKind).toBe(expected.system_kind)
    })

    it('domain and metadata', () => {
      // The FULL domain record is compared. `element_type` / `array_type` were
      // exempted while the oracle could not represent them — Python's `Domain`
      // dataclass carried neither field, so `load` dropped them and the corpus
      // recorded null for every case. That gap is CLOSED (the oracle now parses
      // AND serializes both; its round trip had been lossy too), so these are
      // compared like any other field.
      expect(flat.domain === null).toBe(expected.domain === null)
      if (flat.domain !== null && expected.domain !== null) {
        expect(flat.domain.independent_variable ?? null).toBe(expected.domain.independent_variable)
        expect(flat.domain.element_type ?? null).toBe(expected.domain.element_type)
        expect(flat.domain.array_type ?? null).toBe(expected.domain.array_type)
      }
      expect(flat.metadata.sourceSystems).toEqual(expected.metadata.source_systems)
      expect(flat.metadata.couplingRules).toEqual(expected.metadata.coupling_rules)
      expect(flat.metadata.operatorApplies).toEqual(expected.metadata.operator_applies)
      expect(flat.metadata.callbacks).toEqual(expected.metadata.callbacks)
    })

    it('index_sets / template_registry (ordered keys)', () => {
      expect(Object.keys(flat.indexSets)).toEqual(expected.index_sets)
      expect(Object.keys(flat.templateRegistry)).toEqual(expected.template_registry)
    })

    it('loader_fields (ordered) and lifted_shapes', () => {
      const fields: LoaderFieldCase[] = flat.loaderFields.map((lf) => ({
        name: lf.name,
        owner: lf.owner,
        source: lf.subkey,
        file_variable: lf.var,
        cadence: lf.cadence,
      }))
      expect(fields).toEqual(expected.loader_fields)
      // The generator sorts `lifted_shapes` keys, so this one comparison is
      // key-order-insensitive by construction.
      const shapes: Record<string, number[]> = {}
      for (const k of Object.keys(flat.liftedShapes).sort()) shapes[k] = flat.liftedShapes[k]
      expect(shapes).toEqual(expected.lifted_shapes)
    })
  })

  // --- domain pass-through, pinned independently of the corpus --------------

  it('carries Domain.element_type through flatten unchanged', () => {
    // esm-libraries-spec §4.7.5 step 4: `domain` is "The file's `domain`
    // section, unchanged". `element_type` selects Float32 vs Float64 — a real
    // numerical property of the assembled problem — and `array_type` selects
    // the array backend (e.g. "CuArray").
    //
    // These were once null for EVERY corpus case: the Python oracle's `Domain`
    // dataclass carried neither field, so `load` dropped them before flatten ran
    // and the generator recorded null. TypeScript was right and the oracle was
    // wrong. The oracle was fixed on 2026-08-24 and the corpus regenerated, so
    // the per-case comparison above now covers both fields.
    //
    // This keeps the corpus-INDEPENDENT half: `model_only.esm` declares Float32,
    // so the pass-through stays pinned even if no corpus fixture declares it.
    const flat = flatten(loadMountedFixture('valid/model_only.esm'))
    expect(flat.domain?.element_type).toBe('Float32')
  })

  // --- refusals -------------------------------------------------------------

  it('refuses a pure template LIBRARY (nothing to flatten)', () => {
    const entry = corpus.refusals.find((r) => r.fixture === 'valid/template_import_lib.esm')
    expect(entry).toBeDefined()
    // The oracle raises `ValueError`; TypeScript's equivalent is `FlattenError`
    // (both are "this document cannot be flattened", not a diagnostic finding).
    expect(() => flatten(loadMountedFixture(entry!.fixture))).toThrow(
      /no models or reaction systems/,
    )
  })

  it.each(corpus.refusals.filter((r) => r.code !== undefined).map((r) => [r.fixture, r] as const))(
    'refuses %s with the pinned code',
    (_fixture, entry) => {
      let caught: unknown
      try {
        flatten(loadMountedFixture(entry.fixture))
      } catch (e) {
        caught = e
      }
      expect(caught).toBeInstanceOf(EsmDiagnosticError)
      expect((caught as EsmDiagnosticError).code).toBe(entry.code)
      for (const name of entry.names ?? []) expect((caught as Error).message).toContain(name)
    },
  )

  // The oracle's exception class for each refusal, as this binding reports it.
  // A refusal whose class is missing here fails, so a new kind of refusal in
  // the corpus cannot go unchecked.
  const REFUSAL_CODES: Record<string, string | undefined> = {
    // A `FlattenError` carrying the code.
    CoupleAdditiveNoTendencyError: 'couple_additive_no_tendency',
    CoupleReplacementNotAlgebraicError: 'couple_replacement_not_algebraic',
    EquationCountMismatchError: 'equation_count_mismatch',
    OperatorComposeUnresolvedTranslateError: 'unresolved_scoped_ref',
    VariableMapTransformError: 'variable_map_transform_missing_from',
    // Each pins its code, checked by 'refuses %s with the pinned code' above.
    StructuralValidationError: undefined,
    // Checked by class and message in their own tests below.
    ValueError: undefined,
    CoupleMultiplicativeNoTendencyError: undefined,
    VariableMapUnresolvedEndpointError: undefined,
    VariableMapShapeConflictError: undefined,
    DimensionPromotionError: undefined,
    ConflictingDerivativeError: undefined,
    ExpressionTemplateError: undefined,
  }

  it('knows every refusal class the corpus uses', () => {
    for (const r of corpus.refusals) expect(Object.keys(REFUSAL_CODES)).toContain(r.error)
  })

  it.each(
    corpus.refusals
      .filter((r) => r.code === undefined && REFUSAL_CODES[r.error] !== undefined)
      .map((r) => [r.fixture, r] as const),
  )('refuses %s with the code its class maps to', (_fixture, entry) => {
    expect(() => flatten(loadMountedFixture(entry.fixture))).toThrow(
      expect.objectContaining({ code: REFUSAL_CODES[entry.error] }),
    )
  })

  it('refuses a transform that reads a bare unscoped name (esm-spec §10.4)', () => {
    let caught: unknown
    try {
      flatten(loadMountedFixture('invalid/variable_map_transform_unscoped_reference.esm'))
    } catch (e) {
      caught = e
    }
    expect(caught).toBeInstanceOf(FlattenError)
    expect((caught as FlattenError).code).toBe('undefined_variable')
    expect((caught as FlattenError).message).toContain('/coupling/0/transform')
  })

  it('refuses a connector expression that reads a bare unscoped name (esm-spec §10.3)', () => {
    let caught: unknown
    try {
      flatten(loadMountedFixture('invalid/undefined_variable_in_connector_expression.esm'))
    } catch (e) {
      caught = e
    }
    expect(caught).toBeInstanceOf(FlattenError)
    expect((caught as FlattenError).code).toBe('undefined_variable')
    expect((caught as FlattenError).details).toMatchObject({
      pointer: '/coupling/0/connector/equations/0/expression',
      variable: 'k',
    })
    // The independent variable stays legal bare.
    expect(() =>
      flatten(loadMountedFixture('valid/coupling_connector_independent_variable.esm')),
    ).not.toThrow()
  })

  it('adds an additive connector term that reads the renamed clock', () => {
    // `B.v` has the tendency `D(v, clock) ~ 0`, so the connector term is appended
    // to it (esm-spec §10.3).
    const file = loadMountedFixture('valid/coupling_connector_renamed_clock.esm')
    const result = flatten(file as unknown as EsmFile)
    expect(result.equations).toHaveLength(2)
    expect(result.equations[1]).toMatchObject({ lhs: { op: 'D', args: ['B.v'] } })
    expect(result.equations[1].contributions?.[1]).toEqual({
      expr: { op: '*', args: ['A.u', { op: 'sin', args: ['clock'] }] },
      origins: [{ coupling: 0 }],
    })
  })

  it('refuses a model and a reaction system that share a key (esm-spec §4.9.1.4)', () => {
    let caught: unknown
    try {
      const doc: EsmFile = JSON.parse(readFixture('invalid/duplicate_component_key.esm'))
      flatten(doc)
    } catch (e) {
      caught = e
    }
    expect(caught).toBeInstanceOf(FlattenError)
    expect((caught as FlattenError).code).toBe('duplicate_component_key')
    expect((caught as FlattenError).details).toEqual({ name: 'X' })
    expect((caught as FlattenError).message).toContain('/reaction_systems/X')
  })

  it.each([
    ['empty_declaration_key', '/models/', ''],
    ['dotted_independent_variable', '/domain/independent_variable', 'A.x'],
  ])('refuses tests/invalid/%s.esm (esm-spec §4.9.1.5, §4.9.1.6)', (code, path, name) => {
    const doc: EsmFile = JSON.parse(readFixture(`invalid/${code}.esm`))
    expect(() => flatten(doc)).toThrow(
      expect.objectContaining({ code, details: { name }, message: expect.stringContaining(path) }),
    )
  })

  it('refuses a local-head reference its subsystem does not declare (esm-spec §4.6)', () => {
    const doc: EsmFile = JSON.parse(readFixture('invalid/scoped_ref_local_head_no_fallback.esm'))
    expect(() => flatten(doc)).toThrow(
      expect.objectContaining({
        code: 'unresolved_scoped_ref',
        details: { variable: 'B.k', component: 'A', equation_index: 0 },
      }),
    )
  })

  it('refuses a bare name a subsystem does not declare (esm-spec §4.6)', () => {
    const doc: EsmFile = JSON.parse(readFixture('invalid/undefined_variable_in_subsystem.esm'))
    // Namespacing used to emit `A.S.zzz`, a name nothing declares.
    expect(() => flatten(doc)).toThrow(
      expect.objectContaining({
        code: 'undefined_variable',
        details: {
          variable: 'zzz',
          equation_index: 0,
          path: '/models/A/subsystems/S/equations/0/rhs',
        },
        message: expect.stringContaining("'A.S.zzz'"),
      }),
    )
  })

  it('names an undeclared species by its qualified name (CONFORMANCE_SPEC §7.2)', () => {
    const doc = loadMountedFixture('invalid/undefined_species.esm')
    expect(() => flatten(doc)).toThrow(/'TestReactions\.NO2'/)
  })

  it('refuses a local-head reference one level down (esm-spec §4.6, Q-132)', () => {
    const doc: EsmFile = JSON.parse(
      readFixture('invalid/scoped_ref_local_head_no_fallback_nested.esm'),
    )
    expect(() => flatten(doc)).toThrow(
      expect.objectContaining({
        code: 'unresolved_scoped_ref',
        details: { variable: 'B.k', component: 'A.S', equation_index: 0 },
      }),
    )
  })

  it('reads a reaction system as a model, at every depth (esm-spec §4.6, §4.9.5)', () => {
    expect(
      flatten(loadMountedFixture('valid/reaction_rate_reads_subsystem.esm')).equations,
    ).toHaveLength(4)
    for (const [fixture, code, path] of [
      [
        'undefined_names_in_reaction_subsystem',
        'undefined_parameter',
        '/reaction_systems/Chem/subsystems/Slow/reactions/0/rate',
      ],
      [
        'unresolved_scoped_ref_in_reaction_rate',
        'unresolved_scoped_ref',
        '/reaction_systems/Chem/reactions/0/rate',
      ],
    ] as const) {
      expect(() => flatten(loadMountedFixture(`invalid/${fixture}.esm`))).toThrow(
        expect.objectContaining({ code, message: expect.stringContaining(path) }),
      )
    }
  })

  it('refuses an undeclared bare name in a top-level model too', () => {
    expect(() => flatten(loadMountedFixture('invalid/undefined_variable_in_rhs.esm'))).toThrow(
      expect.objectContaining({ code: 'undefined_variable' }),
    )
  })

  it('refuses a missing top-level scoped reference in an equation', () => {
    const doc = loadMountedFixture('invalid/undefined_variable_in_rhs.esm')
    const model = Object.values(doc.models ?? {})[0]!
    if ('ref' in model) throw new Error('expected an inline model')
    model.equations[0]!.rhs = 'Missing.k'
    expect(() => flatten(doc)).toThrow(
      expect.objectContaining({
        code: 'unresolved_scoped_ref',
        details: expect.objectContaining({ variable: 'Missing.k', equation_index: 0 }),
      }),
    )
  })

  describe('equation balance of the flattened system (esm-spec §4.9.4, Q-134)', () => {
    const state = { type: 'unknown', units: '1', default: 0 }
    const D = (name: string, rhs: unknown = 0) => ({
      lhs: { op: 'D', args: [name], wrt: 't' },
      rhs,
    })
    const doc = (extra: Record<string, unknown>): EsmFile =>
      ({ esm: '2.6.0', metadata: { name: 'balance' }, ...extra }) as unknown as EsmFile

    it('refuses an unbalanced coupled model, which validate does not count', () => {
      // validate() skips `B` because a coupling entry names it; the connector
      // adds no equation for `B.y`, so only the flattened count sees it.
      const file = doc({
        models: {
          A: { variables: { x: state }, equations: [D('x')] },
          B: { variables: { y: state }, equations: [] },
        },
        coupling: [{ type: 'couple', systems: ['A', 'B'], connector: { equations: [] } }],
      })
      expect(() => flatten(file)).toThrow(
        expect.objectContaining({
          code: 'equation_count_mismatch',
          details: { unknowns: ['A.x', 'B.y'], equations: 1, missing_equations_for: ['B.y'] },
        }),
      )
    })

    it('reuses the declaration scope across coupled models', () => {
      let enumerations = 0
      const variables = new Proxy(
        { shared: { type: 'parameter', default: 1 } },
        {
          ownKeys(target) {
            enumerations++
            return Reflect.ownKeys(target)
          },
        },
      )
      const models: Record<string, unknown> = { Source: { variables, equations: [] } }
      const coupling = []
      for (let i = 0; i < 64; i++) {
        const name = `Cell${i}`
        models[name] = { variables: { u: state }, equations: [D('u', 'shared')] }
        coupling.push({ type: 'couple', systems: ['Source', name], connector: { equations: [] } })
      }
      expect(flatten(doc({ models, coupling })).equations).toHaveLength(64)
      expect(enumerations).toBeLessThan(32)
    })

    it('names the unknowns no equation targets', () => {
      const file = doc({
        models: { A: { variables: { x: state, z: state }, equations: [D('x')] } },
      })
      expect(() => flatten(file)).toThrow(
        expect.objectContaining({
          code: 'equation_count_mismatch',
          message: expect.stringContaining('no equation targets A.z'),
          details: { unknowns: ['A.x', 'A.z'], equations: 1, missing_equations_for: ['A.z'] },
        }),
      )
    })

    it('does not count a reaction-system species no equation targets (a catalyst)', () => {
      const species = { units: 'mol/mol', default: 1 }
      const file = doc({
        reaction_systems: {
          R: {
            species: { A: species, B: species, Cat: species },
            parameters: { k: { units: '1/s', default: 1 } },
            // `Cat` appears in the rate only, so no equation is derived for it.
            reactions: [
              {
                id: 'r1',
                substrates: [{ species: 'A', stoichiometry: 1 }],
                products: [{ species: 'B', stoichiometry: 1 }],
                rate: { op: '*', args: ['k', 'Cat'] },
              },
            ],
          },
        },
      })
      const flat = flatten(file)
      expect(Object.keys(flat.stateVariables)).toContain('R.Cat')
      expect(flat.equations).toHaveLength(2)
    })

    // --- arrayed unknowns: one unknown, one equation, regions covering once (Q-149)

    const shaped = (size: number) => ({
      index_sets: { x: { kind: 'interval', size } },
    })
    const u = { type: 'unknown', units: '1', default: 0, shape: ['x'] }
    const Di = (...subscripts: unknown[]) => ({
      lhs: { op: 'D', args: [{ op: 'index', args: ['u', ...subscripts] }], wrt: 't' },
      rhs: 0,
    })
    const faqLhs = (subscript: unknown, range: unknown) => ({
      lhs: {
        op: 'faq',
        args: [],
        output_idx: ['i'],
        ranges: { i: range },
        expr: { op: 'D', args: [{ op: 'index', args: ['u', subscript] }], wrt: 't' },
      },
      rhs: { op: 'faq', args: [], output_idx: ['i'], ranges: { i: range }, expr: 0 },
    })
    const plus = (s: string, c: number) => ({ op: '+', args: [s, c] })
    const rod = (equations: unknown[], extra: Record<string, unknown> = shaped(10)) =>
      doc({ ...extra, models: { A: { variables: { u }, equations } } })

    it('counts element equations of an unshaped unknown as one, and checks their cover', () => {
      const file = doc({
        models: { A: { variables: { u: state }, equations: [Di(1), Di(2)] } },
      })
      expect(() => flatten(file)).not.toThrow()
    })

    it('flattens a stencil and its two ends covering the declared extent exactly', () => {
      const flat = flatten(rod([faqLhs(plus('i', 1), [1, 8]), Di(1), Di(10)]))
      expect(flat.equations).toHaveLength(3)
    })

    it('refuses a gap, naming the uncovered element', () => {
      expect(() => flatten(rod([faqLhs(plus('i', 1), [1, 7]), Di(1), Di(10)]))).toThrow(
        expect.objectContaining({
          code: 'equation_count_mismatch',
          message: expect.stringContaining('no equation writes A.u[9]'),
          details: { unknown: 'A.u', cover: 'gap', element: [9] },
        }),
      )
    })

    it('refuses an overlap, naming the element and both regions', () => {
      expect(() => flatten(rod([faqLhs(plus('i', 1), [1, 8]), Di(1), Di(9), Di(10)]))).toThrow(
        expect.objectContaining({
          code: 'equation_count_mismatch',
          message: expect.stringContaining(
            'A.u[9] is written twice, by equation 0 (A.u[2..9]) and equation 2 (A.u[9])',
          ),
          details: { unknown: 'A.u', cover: 'overlap', element: [9], equation_indices: [0, 2] },
        }),
      )
    })

    it('refuses a whole-variable equation beside an element equation (overlap)', () => {
      const whole = { lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 }
      expect(() => flatten(rod([whole, Di(3)]))).toThrow(
        expect.objectContaining({ details: expect.objectContaining({ element: [3] }) }),
      )
    })

    it('refuses an element written outside the declared index space', () => {
      expect(() => flatten(rod([faqLhs('i', { from: 'x' }), Di(11)]))).toThrow(
        expect.objectContaining({
          code: 'equation_count_mismatch',
          details: { unknown: 'A.u', cover: 'outside', element: [11], equation_indices: [1] },
        }),
      )
    })

    it('reads an undeclared extent as smallest..largest written', () => {
      // `u` is shaped over `y`, which no index set declares: the space runs
      // from the smallest index written to the largest, not from 1.
      const undeclared = (equations: unknown[]) =>
        doc({ models: { A: { variables: { u: { ...u, shape: ['y'] } }, equations } } })
      // [2, 5] alone: exact, with nothing below 2 to cover.
      expect(() => flatten(undeclared([faqLhs(plus('i', 1), [1, 4])]))).not.toThrow()
      // A zero origin is not outside anything.
      expect(() => flatten(undeclared([faqLhs(plus('i', -1), [1, 4]), Di(4)]))).not.toThrow()
      // [2, 5] and u[7]: the space is [2, 7], so u[6] is uncovered.
      expect(() => flatten(undeclared([faqLhs(plus('i', 1), [1, 4]), Di(7)]))).toThrow(
        expect.objectContaining({ details: { unknown: 'A.u', cover: 'gap', element: [6] } }),
      )
    })

    it('flattens tests/fixtures/native_probes/offset_origin_observed.esm', () => {
      // `g` is written over [3, 6] only, on an undeclared axis.
      expect(() =>
        flatten(loadMountedFixture('fixtures/native_probes/offset_origin_observed.esm')),
      ).not.toThrow()
    })

    it('checks a two-axis cover without enumerating it', () => {
      const D2 = (i: unknown, j: unknown, ri: unknown, rj: unknown) => ({
        lhs: {
          op: 'faq',
          args: [],
          output_idx: ['i', 'j'],
          ranges: { i: ri, j: rj },
          expr: { op: 'D', args: [{ op: 'index', args: ['u', i, j] }], wrt: 't' },
        },
        rhs: 0,
      })
      const grid = {
        index_sets: {
          x: { kind: 'interval', size: 100000 },
          y: { kind: 'interval', size: 100000 },
        },
      }
      const u2 = { ...u, shape: ['x', 'y'] }
      const model = (equations: unknown[]) =>
        doc({ ...grid, models: { A: { variables: { u: u2 }, equations } } })
      // The interior, the first and last rows whole, and the first and last
      // columns of the interior rows: exact.
      const exact = [
        D2(plus('i', 1), plus('j', 1), [1, 99998], [1, 99998]),
        D2('i', 'j', [1, 1], { from: 'y' }),
        D2('i', 'j', [100000, 100000], { from: 'y' }),
        D2(plus('i', 1), 'j', [1, 99998], [1, 1]),
        D2(plus('i', 1), 'j', [1, 99998], [100000, 100000]),
      ]
      expect(() => flatten(model(exact))).not.toThrow()
      // Drop the last column of the interior rows: u[2, 100000] is uncovered.
      expect(() => flatten(model(exact.slice(0, -1)))).toThrow(
        expect.objectContaining({
          details: { unknown: 'A.u', cover: 'gap', element: [2, 100000] },
        }),
      )
    })

    it('counts an arrayed unknown no equation writes as missing', () => {
      const file = doc({
        ...shaped(3),
        models: { A: { variables: { u, v: state }, equations: [D('v')] } },
      })
      expect(() => flatten(file)).toThrow(
        expect.objectContaining({
          code: 'equation_count_mismatch',
          details: { unknowns: ['A.u', 'A.v'], equations: 1, missing_equations_for: ['A.u'] },
        }),
      )
    })

    it('covers many disjoint strips that share their first-axis extent', () => {
      const size = 16_000
      const strips = Array.from({ length: size }, (_, i): WrittenRegion => ({
        equation: i,
        region: {
          kind: 'box',
          box: [
            [1, 2, 1],
            [i + 1, i + 1, 1],
          ],
        },
      }))
      expect(checkCover(strips, 2, [2, size])).toBeUndefined()
    })

    it.each([
      ['cover_gap', [9], 'gap'],
      ['cover_overlap', [9], 'overlap'],
    ])('refuses tests/conformance/array_region_cover/fixtures/%s.esm', (name, element, cover) => {
      const run = () =>
        flatten(loadMountedFixture(`conformance/array_region_cover/fixtures/${name}.esm`))
      expect(run).toThrow(
        expect.objectContaining({
          code: 'equation_count_mismatch',
          details: expect.objectContaining({ unknown: 'Rod.u', cover, element }),
        }),
      )
    })

    it.each([
      'conformance/array_region_cover/fixtures/cover_exact.esm',
      ...[
        '03_1d_stencil_mass_conservation',
        '04_weno_wide_stencil',
        '09_makearray_block_assembly',
        '18_interface_bc_2domain',
        '19_einsum_1d_stencil',
      ].map((name) => `fixtures/faq/${name}.esm`),
    ])('flattens the exact cover of tests/%s', (fixture) => {
      expect(() => flatten(loadMountedFixture(fixture))).not.toThrow()
    })

    it.each([
      'mathematical_correctness/conservation_laws.esm',
      'simulation/performance_benchmarks.esm',
      // Their unknowns were left dangling until the Q-153 ruling fixed them.
      'coupling/couple_examples.esm',
      'scoping/deep_nesting_scoped_references.esm',
      'scoping/nested_subsystems.esm',
      'scoping/scoped_reference_resolution.esm',
    ])('still flattens tests/%s', (fixture) => {
      expect(() => flatten(loadMountedFixture(fixture))).not.toThrow()
    })
  })

  it('refuses a declared index set that clashes with a synthetic lift axis', () => {
    const entry = corpus.refusals.find((r) =>
      r.fixture.endsWith('lift_synthetic_name_clash.esm'),
    ) as Refusal
    expect(entry.error).toBe('DimensionPromotionError')
    // esm-libraries-spec §4.7.5, "Pointwise lift: index sets".
    expect(() => flatten(loadMountedFixture(entry.fixture))).toThrow(DimensionPromotionError)
  })

  it('refuses a component whose lift candidates name different index sets', () => {
    const entry = corpus.refusals.find((r) => r.fixture.endsWith('lift_two_grids.esm')) as Refusal
    expect(entry.error).toBe('DimensionPromotionError')
    // esm-libraries-spec §4.7.5, "Pointwise lift: which states are lifted": the
    // whole component lifts onto one grid, so `Box.x` on [lev] and `Box.y` on
    // [lat] cannot both be candidates.
    const run = (): unknown => flatten(loadMountedFixture(entry.fixture))
    expect(run).toThrow(DimensionPromotionError)
    expect(run).toThrow(/component 'Box' would be lifted onto two grids/)
  })

  it.each(
    corpus.refusals
      .filter((r) => r.error === 'ConflictingDerivativeError' && r.code === undefined)
      .map((r) => r.fixture),
  )('refuses two equations or initial conditions for one state: %s', (fixture) => {
    expect(() => flatten(loadMountedFixture(fixture))).toThrow(ConflictingDerivativeError)
  })

  it('refuses a state with two initial conditions (authored + operator ic(_var))', () => {
    const entry = corpus.refusals.find((r) =>
      r.fixture.endsWith('lift_placeholder_ic_conflict.esm'),
    ) as Refusal
    expect(entry.error).toBe('ConflictingDerivativeError')
    // esm-libraries-spec §4.7.5 step 4: `field_ics` holds at most one entry per state.
    expect(() => flatten(loadMountedFixture(entry.fixture))).toThrow(
      /more than one initial condition.*Chem\.c/,
    )
  })

  it.each([
    ['scalar_source_onto_shaped_target', /Met\.K -> Box\.F_k.*declares shape \[\].*\["rec","x"\]/s],
    ['one_source_two_target_shapes', /Met\.K -> Box\.G_k.*\["rec","x"\].*\["x"\]/s],
    [
      'shapeless_source_two_target_shapes',
      /Met\.K -> Box\.G_k.*declares no shape and took \["rec","x"\].*\["x"\]/s,
    ],
  ])("refuses a data-fed source whose declared shape is not its target's: %s", (name, msg) => {
    const entry = corpus.refusals.find((r) =>
      r.fixture.endsWith(`variable_map_data_fed/fixtures/${name}.esm`),
    ) as Refusal
    expect(entry.error).toBe('VariableMapShapeConflictError')
    // esm-libraries-spec §4.7.3: the source survives as declared, so a shape
    // that differs from the shaped target's is refused, never adopted.
    const run = (): unknown => flatten(loadMountedFixture(entry.fixture))
    expect(run).toThrow(VariableMapShapeConflictError)
    expect(run).toThrow(FlattenError)
    expect(run).toThrow(msg)
  })

  it('leaves a state that already declares a shape unlifted', () => {
    const expected = corpus.cases.find((c) => c.id === 'lift_skips_shaped_state')
    expect(expected).toBeDefined()
    const flat = flatten(loadMountedFixture(expected!.fixture))
    // `Chem.m` declares `shape: ["cell"]`: its equation stays un-lifted and its
    // declared shape is not overwritten; only the scalar `Chem.c` is lifted.
    expect(flat.stateVariables['Chem.m'].shape).toEqual(['cell'])
    expect(flat.liftedShapes).toEqual({ 'Chem.c': [4] })
    expect(flat.equations.filter((e) => e.lifted === true).length).toBe(1)
  })

  it('never reaches flatten for a non-terminating rewrite (rejected at LOAD)', () => {
    const entry = corpus.refusals.find((r) =>
      r.fixture.includes('nonterminating_rewrite'),
    ) as Refusal
    expect(entry.error).toBe('ExpressionTemplateError')
    // esm-spec §9.6.3: the fixpoint bound rejects it before flatten ever sees it,
    // so the refusal belongs to LOAD. Recorded here so a binding that reaches
    // flatten with this document knows which pass is wrong.
    expect(() => loadMountedFixture(entry.fixture)).toThrow()
  })
})

// ---------------------------------------------------------------------------
// Ordering, stated as its own rule
// ---------------------------------------------------------------------------

describe('document order is observable (esm-libraries-spec §4.7.5 step 4)', () => {
  it('ornstein_uhlenbeck keeps declaration order, which is NOT sorted order', () => {
    const flat = flatten(loadMountedFixture('fixtures/sde/ornstein_uhlenbeck.esm'))

    // The document declares x, theta, sigma, Bw — deliberately not alphabetical.
    expect(Object.keys(flat.parameters)).toEqual(['OU.theta', 'OU.sigma', 'OU.Bw'])
    expect(Object.keys(flat.stateVariables)).toEqual(['OU.x'])

    // The assertion that fails under sorting: `[...].sort()` differs from what
    // flatten produced. Without this line a binding could sort its maps and the
    // equality above would still be the only thing distinguishing it.
    const sorted = [...Object.keys(flat.parameters)].sort()
    expect(sorted).not.toEqual(Object.keys(flat.parameters))

    // The wiener parameter is IN `parameters` and ALSO in `brownianParameters`
    // (esm-spec §6.3.1's partition), and carrying that bucket is what lets the
    // flattened form report "sde" at all.
    expect(Object.keys(flat.brownianParameters)).toEqual(['OU.Bw'])
    expect(flat.systemKind).toBe('sde')
  })
})
