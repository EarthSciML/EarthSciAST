/**
 * Unit tests for `flatten` on hand-built documents.
 *
 * The cross-binding contract lives in `flatten-conformance.test.ts`, which
 * drives `tests/conformance/flatten/cases.json`. This file covers the small
 * hand-authored cases that corpus does not: subsystem namespacing, the
 * coupling-rule provenance strings, and the `variable_map` transforms.
 *
 * Since `esm 1.0.0` the flattened maps are ORDERED `name -> variable` records
 * carrying full metadata (esm-libraries-spec §4.7.5 step 4), not bare name
 * lists, and `equations` carry Expression TREES rather than pretty-printed
 * strings — so these assertions read `Object.keys(...)` and compare ASTs in
 * canonical JSON.
 */
import { readFileSync } from 'node:fs'
import { describe, it, expect, vi } from 'vitest'
import {
  flatten,
  CoupleAdditiveNoTendencyError,
  CoupleMultiplicativeNoTendencyError,
  CoupleReplacementNotAlgebraicError,
  FlattenError,
} from './flatten.js'
import { canonicalJson, fixturesDir, sameExpr } from './test-helpers.js'
import { loadDocument, loadPath, loadString } from './parse.js'
import { printMath } from './document/index.js'
import { validate } from './validate.js'
import type { EsmFile } from './types.js'
import * as inlineTestChecks from './validate/inline-test-checks.js'
import * as expressionChecks from './validate/expr-utils.js'

it('renders negated summands and compound call arguments in Typst', () => {
  const negated = ['b', 'c', 'd'].map((name) => ({ op: '-', args: [name] }))
  const sum = { op: '+', args: ['a', ...negated] }
  expect(printMath(sum, ['a', 'b', 'c', 'd'], 'typst')).toBe('a + -b + -c + -d')
  const call = { op: 'max', args: [0, { op: '-', args: ['x', 'y'] }] }
  expect(printMath(call, ['x', 'y'], 'typst')).toBe('max(0, x - y)')
})

it('describes an event coupling by name and event type', () => {
  const file = loadPath(fixturesDir('end_to_end', 'land_atmosphere_hydrology.esm'))
  expect(flatten(file).metadata.couplingRules).toContain(
    'event(soil_moisture_saturation_runoff, continuous)',
  )
  const event = file.coupling?.find((entry) => entry.type === 'event')
  if (event === undefined) throw new Error('no coupling event in the fixture')
  event.name = ''
  expect(flatten(file).metadata.couplingRules).toContain('event(unnamed, continuous)')
})

/** `D(x)/Dt`. */
const D = (x: string) => ({ op: 'D', args: [x], wrt: 't' })
const mul = (...args: unknown[]) => ({ op: '*', args })
const add = (...args: unknown[]) => ({ op: '+', args })

/** Compare two expressions in canonical JSON. */
function expectExpr(actual: unknown, expected: unknown): void {
  expect(canonicalJson(actual)).toEqual(canonicalJson(expected))
}

describe('flatten', () => {
  it('namespaces variables from a single model', () => {
    const file = {
      esm: '1.0.0',
      metadata: { name: 'test' },
      models: {
        Atmos: {
          variables: {
            T: { type: 'unknown' },
            k: { type: 'parameter' },
          },
          equations: [
            {
              lhs: { op: 'D', args: ['T'], wrt: 't' },
              rhs: { op: '*', args: ['k', 'T'] },
            },
          ],
        },
      },
    } satisfies EsmFile

    const flat = flatten(file)
    // `stateVariables` is DERIVED in 1.0.0, not read off a declared type: it
    // holds the unknowns the solver carries (ODE states plus algebraic
    // unknowns). `T` is an unknown under `D(·,t)`, so it is an ODE state.
    expect(Object.keys(flat.stateVariables)).toEqual(['Atmos.T'])
    expect(Object.keys(flat.parameters)).toEqual(['Atmos.k'])
    expect(flat.metadata.sourceSystems).toEqual(['Atmos'])
    // Full metadata, not a bare name (step 4): the variable carries its derived
    // role and its owning system, so a consumer can build a problem from the
    // flattened form alone.
    expect(flat.stateVariables['Atmos.T']).toMatchObject({
      name: 'Atmos.T',
      type: 'state',
      sourceSystem: 'Atmos',
    })
    expect(flat.equations).toHaveLength(1)
    expect(flat.equations[0]!.sourceSystem).toBe('Atmos')
    expectExpr(flat.equations[0]!.lhs, D('Atmos.T'))
    expectExpr(flat.equations[0]!.rhs, mul('Atmos.k', 'Atmos.T'))
  })

  it('namespaces species and parameters from a reaction system', () => {
    const file = {
      esm: '1.0.0',
      metadata: { name: 'test' },
      reaction_systems: {
        Chem: {
          species: { O3: { units: 'mol/L' } },
          parameters: { k1: { units: '1/s' } },
          reactions: [
            {
              id: 'R1',
              substrates: [{ species: 'O3', stoichiometry: 1 }],
              products: null,
              rate: { op: '*', args: ['k1', 'O3'] },
            },
          ],
        },
      },
    } satisfies EsmFile

    const flat = flatten(file)
    expect(Object.keys(flat.stateVariables)).toContain('Chem.O3')
    expect(Object.keys(flat.parameters)).toContain('Chem.k1')
    // A species keeps the `species` role — a state that came from a reaction
    // network — and its declared units survive flattening.
    expect(flat.stateVariables['Chem.O3']).toMatchObject({ type: 'species', units: 'mol/L' })
    expect(flat.metadata.sourceSystems).toEqual(['Chem'])
    // One species, one net-consuming reaction: exactly one derived ODE, with the
    // `-1 * rate` form every binding renders (not a unary minus).
    expect(flat.equations).toHaveLength(1)
    expectExpr(flat.equations[0]!.rhs, mul(-1, mul(mul('Chem.k1', 'Chem.O3'), 'Chem.O3')))
  })

  it('records coupling rules in metadata', () => {
    const file = {
      esm: '1.0.0',
      metadata: { name: 'test' },
      models: {
        A: {
          variables: { x: { type: 'unknown' } },
          equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 1 }],
        },
        B: {
          variables: { y: { type: 'parameter' }, z: { type: 'unknown' } },
          equations: [{ lhs: { op: 'D', args: ['z'], wrt: 't' }, rhs: 'y' }],
        },
      },
      coupling: [
        {
          type: 'variable_map',
          from: 'A.x',
          to: 'B.y',
          transform: 'identity',
        },
      ],
    } satisfies EsmFile

    const flat = flatten(file)
    expect(flat.metadata.couplingRules).toEqual(['variable_map(A.x -> B.y, transform=identity)'])
    // The map replaces the target parameter and rewrites its reads to the source.
    expect(flat.parameters).not.toHaveProperty(['B.y'])
    expectExpr(flat.equations[1]!.rhs, 'A.x')
  })

  // A wrapper model whose SUBSYSTEM owns the coupling target: `Src.T` feeds the
  // parameter `Wrap.inner.gain`, which `Wrap.inner`'s own ODE reads. The `to`
  // endpoint is spelled by the caller so a wrong path can be probed against the
  // same document.
  const subsystemMapFile = (toEndpoint: string, fromEndpoint = 'Src.T') =>
    ({
      esm: '1.0.0',
      metadata: { name: 'test' },
      models: {
        Src: {
          variables: { T: { type: 'unknown' } },
          equations: [{ lhs: { op: 'D', args: ['T'], wrt: 't' }, rhs: 1 }],
        },
        Wrap: {
          variables: {},
          equations: [],
          subsystems: {
            inner: {
              variables: { gain: { type: 'parameter', default: 0 }, x: { type: 'unknown' } },
              equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 'gain' }],
            },
          },
        },
      },
      coupling: [
        { type: 'variable_map', from: fromEndpoint, to: toEndpoint, transform: 'param_to_var' },
      ],
    }) satisfies EsmFile

  it('resolves a variable_map endpoint reaching INTO a subsystem (§4.6)', () => {
    // The nested parameter is promoted away by its FULL dot path and the nested
    // equation that read it now reads the source — the shape a two-segment
    // endpoint resolver cannot express (issue #198 item 1).
    const flat = flatten(subsystemMapFile('Wrap.inner.gain'))
    expect(Object.keys(flat.parameters)).not.toContain('Wrap.inner.gain')
    const nested = flat.equations.find((e) => sameExpr(e.lhs, D('Wrap.inner.x')))
    expect(nested).toBeDefined()
    expectExpr(nested!.rhs, 'Src.T')
  })

  it('refuses a variable_map endpoint that resolves to nothing', () => {
    // The same edge with a MISSING segment used to flatten cleanly with the
    // coupling silently dropped: the target kept its declared default and
    // nothing downstream could tell "applied" from "ignored". The `from` half is
    // the NaN case — the substitution runs regardless, so consumers end up
    // reading a name no table binds.
    expect(() => flatten(subsystemMapFile('Wrap.gain'))).toThrow(/'to' endpoint 'Wrap\.gain'/)
    expect(() => flatten(subsystemMapFile('Wrap.inner.gain', 'Src.Nope.T'))).toThrow(
      /'from' endpoint 'Src\.Nope\.T'/,
    )
  })

  it('handles an expression (object) transform in variable_map', () => {
    const file = {
      esm: '1.0.0',
      metadata: { name: 'test' },
      models: {
        Src: {
          variables: { F: { type: 'unknown' } },
          equations: [{ lhs: { op: 'D', args: ['F'], wrt: 't' }, rhs: 0 }],
        },
        Sink: {
          variables: {
            offset: { type: 'parameter' },
            y: { type: 'parameter' },
          },
          equations: [],
        },
      },
      coupling: [
        {
          type: 'variable_map',
          from: 'Src.F',
          to: 'Sink.y',
          transform: {
            op: '+',
            args: [{ op: '*', args: [2.0, 'Src.F'] }, 'Sink.offset'],
          },
        },
      ],
    } satisfies EsmFile

    const flat = flatten(file)
    expect(flat.metadata.couplingRules).toEqual([
      'variable_map(Src.F -> Sink.y, transform=expression)',
    ])
    // An expression transform promotes like `param_to_var`: the target leaves
    // `parameters` and becomes an OBSERVED variable whose defining equation is
    // the transform VERBATIM (its references are already fully scoped).
    expect(Object.keys(flat.parameters)).toEqual(['Sink.offset'])
    expect(Object.keys(flat.observedVariables)).toEqual(['Sink.y'])
    expect(flat.equations).toHaveLength(2)
    const defining = flat.equations.find((e) => sameExpr(e.lhs, 'Sink.y'))
    expect(defining).toBeDefined()
    expectExpr(defining!.rhs, add(mul(2, 'Src.F'), 'Sink.offset'))
  })

  it('applies the factor scaling for additive/multiplicative/conversion_factor transforms', () => {
    const makeFile = (
      transform: 'additive' | 'multiplicative' | 'conversion_factor',
      factor?: number,
    ) =>
      ({
        esm: '1.0.0',
        metadata: { name: 'test' },
        models: {
          A: { variables: { x: { type: 'unknown' } }, equations: [] },
          B: {
            variables: { y: { type: 'parameter' } },
            equations: [{ lhs: { op: 'D', args: ['z'], wrt: 't' }, rhs: 'y' }],
          },
        },
        coupling: [{ type: 'variable_map', from: 'A.x', to: 'B.y', transform, factor }],
      }) satisfies EsmFile

    const substituted = (
      transform: 'additive' | 'multiplicative' | 'conversion_factor',
      factor?: number,
    ) => canonicalJson(flatten(makeFile(transform, factor)).equations[0]!.rhs)

    // Factor applies uniformly across every scaling transform (mirrors Rust /
    // Python / Go: `factor * from`, additive and multiplicative alike).
    expect(substituted('multiplicative', 2.5)).toEqual(canonicalJson(mul(2.5, 'A.x')))
    expect(substituted('additive', 3)).toEqual(canonicalJson(mul(3, 'A.x')))
    expect(substituted('conversion_factor', 1000)).toEqual(canonicalJson(mul(1000, 'A.x')))

    // A factor of 1 (or absent) is a no-op identity map.
    expect(substituted('multiplicative', 1)).toEqual(canonicalJson('A.x'))
    expect(substituted('additive')).toEqual(canonicalJson('A.x'))
  })

  it('produces nested dot-namespacing for subsystems', () => {
    const file = {
      esm: '1.0.0',
      metadata: { name: 'test' },
      models: {
        Outer: {
          variables: { y: { type: 'unknown' } },
          equations: [{ lhs: { op: 'D', args: ['y'], wrt: 't' }, rhs: 0 }],
          subsystems: {
            Inner: {
              variables: { x: { type: 'unknown' } },
              equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 0 }],
            },
          },
        },
      },
    } satisfies EsmFile

    const flat = flatten(file)
    // Document order: the parent's own variables precede its subsystems'.
    expect(Object.keys(flat.stateVariables)).toEqual(['Outer.y', 'Outer.Inner.x'])
  })

  it('derives the state / observed / brownian buckets from equations and updates', () => {
    // The three output buckets used to mirror three DECLARED variable types
    // (`state` / `observed` / `brownian`). 1.0.0 declares only `unknown` and
    // `parameter`, so each bucket is now derived:
    //   - `S` is an unknown under `D(·,t)`          -> stateVariables
    //   - `C` is an unknown with a BARE-string LHS   -> observedVariables, its
    //     definition carried as an ordinary equation
    //   - `W` is a parameter with a `wiener` update  -> parameters AND
    //     brownianParameters (§6.3.1's four sets PARTITION the parameters)
    //   - `k` is a plain parameter                   -> parameters only
    const file = {
      esm: '1.0.0',
      metadata: { name: 'test' },
      models: {
        Box: {
          variables: {
            S: { type: 'unknown' },
            C: { type: 'unknown' },
            W: {
              type: 'parameter',
              distribution: { kind: 'normal', mean: 0, std: 1 },
              update: { kind: 'wiener' },
            },
            k: { type: 'parameter' },
          },
          equations: [
            { lhs: { op: 'D', args: ['S'], wrt: 't' }, rhs: { op: '*', args: ['k', 'S'] } },
            { lhs: 'C', rhs: { op: '*', args: ['k', 'S'] } },
          ],
        },
      },
    } satisfies EsmFile

    const flat = flatten(file)
    expect(Object.keys(flat.stateVariables)).toEqual(['Box.S'])
    expect(Object.keys(flat.observedVariables)).toEqual(['Box.C'])
    // Declaration order is W then k, and the wiener parameter is IN
    // `parameters`. Excluding it (as this binding used to) would make the
    // parameter vector's LENGTH depend on whether the model is stochastic.
    expect(Object.keys(flat.parameters)).toEqual(['Box.W', 'Box.k'])
    expect(Object.keys(flat.brownianParameters)).toEqual(['Box.W'])
    expect(flat.systemKind).toBe('sde')
    // The observed's DEFINING EXPRESSION is its equation, not a side table.
    expectExpr(flat.equations[1]!.lhs, 'Box.C')
    expectExpr(flat.equations[1]!.rhs, mul('Box.k', 'Box.S'))
  })

  it('refuses a document with no models and no reaction systems', () => {
    const file = { esm: '1.0.0', metadata: { name: 'empty' } } satisfies EsmFile
    expect(() => flatten(file)).toThrow(FlattenError)
    expect(() => flatten(file)).toThrow(/no models or reaction systems/)
  })
})

it('does not enter inline assertion reference scopes during flatten', () => {
  const file = loadPath(fixturesDir('valid', 'inline_test_reference_unique_parameter_suffix.esm'))
  const suffixes = vi.spyOn(inlineTestChecks, 'declaredParameterSuffixes')
  try {
    expect(flatten(file).equations).toHaveLength(1)
    expect(suffixes).not.toHaveBeenCalled()
  } finally {
    suffixes.mockRestore()
  }
})

/**
 * A name a variable's `update` rule reads must resolve in the component that
 * declares the variable, as its equations' names do (esm-spec §4.6, Q-150);
 * flatten refuses one that resolves nowhere, as `validate` reports it.
 */
describe('flatten refuses an update rule that reads an unresolved name', () => {
  const doc = (update: unknown): EsmFile =>
    ({
      esm: '2.7.0',
      metadata: { name: 'UpdateRef' },
      models: {
        M: {
          variables: {
            x: { type: 'unknown', units: '1', default: 1 },
            p: { type: 'parameter', units: '1', default: 1, update },
          },
          equations: [
            {
              lhs: { op: 'D', args: ['x'], wrt: 't' },
              rhs: { op: '*', args: ['p', 'x'] },
            },
          ],
        },
      },
    }) as unknown as EsmFile

  it.each([
    ['when', { kind: 'condition', when: { op: '>', args: ['x', 'nothere'] }, expression: 2 }],
    [
      'expression',
      { kind: 'schedule', interval: 1, expression: { op: '*', args: [2, 'nothere'] } },
    ],
  ])('in its %s', (field, update) => {
    expect(() => flatten(doc(update))).toThrow(
      expect.objectContaining({
        code: 'undefined_variable',
        details: expect.objectContaining({
          variable: 'nothere',
          path: `/models/M/variables/p/update/${field}`,
        }),
      }),
    )
  })

  it('in a dotted name whose first segment names nothing', () => {
    const update = { kind: 'schedule', interval: 1, expression: 'Nowhere.q' }
    expect(() => flatten(doc(update))).toThrow(
      expect.objectContaining({ code: 'unresolved_scoped_ref' }),
    )
  })

  it('in a scheduled update that reads a subsystem path matching an index-set key', () => {
    const file = doc({ kind: 'schedule', interval: 1, expression: 'Child.k' })
    file.index_sets = { 'Child.k': { kind: 'interval', size: 2 } }
    const model = file.models!.M!
    if ('ref' in model) throw new Error('expected an inline model')
    model.subsystems = { Child: { variables: {}, equations: [] } }
    expect(() => flatten(file)).toThrow(
      expect.objectContaining({
        code: 'unresolved_scoped_ref',
        details: expect.objectContaining({
          variable: 'Child.k',
          path: '/models/M/variables/p/update/expression',
        }),
      }),
    )
  })

  it('in a unit_conversion', () => {
    const file = loadPath(fixturesDir('invalid', 'undefined_variable_in_unit_conversion.esm'))
    expect(() => flatten(file)).toThrow(
      expect.objectContaining({
        code: 'undefined_variable',
        details: expect.objectContaining({
          variable: 'undefined_xyz',
          path: '/models/TestModel/variables/v/update/from/unit_conversion',
        }),
      }),
    )
  })

  it('but not one that reads its own component', () => {
    const update = { kind: 'schedule', interval: 1, expression: { op: '*', args: [2, 'x'] } }
    expect(() => flatten(doc(update))).not.toThrow()
  })
})

it('accepts a dotted index-set name as an initialization coordinate', () => {
  const file = {
    esm: '2.6.0',
    metadata: { name: 'dotted initialization coordinate' },
    index_sets: { 'mesh.x': { kind: 'interval', size: 2 } },
    models: {
      M: {
        variables: { u: { type: 'unknown', shape: ['mesh.x'] } },
        equations: [
          { lhs: D('u'), rhs: 0 },
          { lhs: { op: 'ic', args: ['u'] }, rhs: 'mesh.x' },
        ],
      },
    },
  } satisfies EsmFile

  expect(validate(file).structural_errors).toEqual([])
  expect(flatten(file).fieldIcs).toEqual([{ state: 'M.u', expr: 'mesh.x' }])

  file.models.M.equations[1]!.lhs.args = ['mesh.x']
  expect(validate(file).structural_errors).toEqual([
    expect.objectContaining({
      code: 'unresolved_scoped_ref',
      path: '/models/M/equations/1/lhs',
    }),
  ])
  expect(() => flatten(file)).toThrow(expect.objectContaining({ code: 'unresolved_scoped_ref' }))
})

/**
 * The `operator_compose` `translate` map, in the direction esm-spec §10.2 and
 * esm-libraries-spec §4.7.1 step 2 fix: for `"systems": [A, B]` every KEY names
 * a variable of A and every VALUE names a variable of B.
 *
 * These are the two failure modes the corpus's new `operator_compose` tier
 * exists to catch, reduced to the smallest documents that show them.
 */
describe('operator_compose translate direction (§10.2 / §4.7.1 step 2)', () => {
  /** A: one ODE state `x`. B: one ODE on a DIFFERENTLY named `y`. */
  function differentlyNamed(translate: Record<string, unknown>): EsmFile {
    return {
      esm: '1.0.0',
      metadata: { name: 'translate-direction' },
      models: {
        A: {
          variables: { x: { type: 'unknown' }, k: { type: 'parameter' } },
          equations: [
            { lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: { op: '*', args: ['k', 'x'] } },
          ],
        },
        B: {
          variables: { y: { type: 'unknown' }, u: { type: 'parameter' } },
          equations: [
            { lhs: { op: 'D', args: ['y'], wrt: 't' }, rhs: { op: '*', args: ['u', 'y'] } },
          ],
        },
      },
      coupling: [{ type: 'operator_compose', systems: ['A', 'B'], translate }],
    } as unknown as EsmFile
  }

  it('composes with the AUTHORED direction: keys in A, values in B', () => {
    const flat = flatten(differentlyNamed({ 'A.x': 'B.y' }))
    // One merged equation, not two: B's `D(y)` was consumed into A's `D(x)`.
    expect(flat.equations).toHaveLength(1)
    expectExpr(flat.equations[0]!.lhs, D('A.x'))
    // §4.7.1 step 4: B's dependent variable is rewritten to A's target
    // throughout `rhs_B`. Leaving `B.y` here would strand it as an unknown
    // nothing defines — its defining equation was just consumed.
    expectExpr(flat.equations[0]!.rhs, add(mul('A.k', 'A.x'), mul('B.u', 'A.x')))
    // `B.y` does NOT survive as a declaration. §4.7.1 step 4's last bullet and
    // esm-spec §10.2 now settle what an earlier revision left open: a
    // translation match consumes the merged-away name, because an unknown whose
    // defining equation was just consumed classifies as ALGEBRAIC (§6.3.1) and
    // would hand the solver an unconstrained state. The rewrite above keeps
    // `B.y` out of the merged RHS; the prune is its other half.
    expect(Object.keys(flat.stateVariables)).toEqual(['A.x'])
  })

  it('applies the translate conversion factor to B`s RHS only', () => {
    const flat = flatten(differentlyNamed({ 'A.x': { var: 'B.y', factor: 2 } }))
    expect(flat.equations).toHaveLength(1)
    // `*` is left-associative and flat in the printer, so the factor node reads
    // without parentheses; the TREE is `2 * (B.u * A.x)`.
    expectExpr(flat.equations[0]!.rhs, add(mul('A.k', 'A.x'), mul(2, mul('B.u', 'A.x'))))
  })

  it('keeps a redundant `B._var` translate value harmless (§10.2)', () => {
    // Placeholder expansion is automatic, so naming `_var` in `translate` asks
    // for something that already happens: the flattened system MUST equal the
    // one produced with no `translate` at all. Consulting an A-keyed map with
    // B's POST-expansion dependent variable made this a spurious
    // ConflictingDerivativeError — bug (b) of the operator_compose defect.
    const withPlaceholder = (translate?: Record<string, unknown>): EsmFile =>
      ({
        esm: '1.0.0',
        metadata: { name: 'redundant-translate' },
        models: {
          A: {
            variables: { x: { type: 'unknown' }, k: { type: 'parameter' } },
            equations: [
              { lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: { op: '*', args: ['k', 'x'] } },
            ],
          },
          B: {
            variables: { u: { type: 'parameter' } },
            equations: [
              { lhs: { op: 'D', args: ['_var'], wrt: 't' }, rhs: { op: '*', args: ['u', '_var'] } },
            ],
          },
        },
        coupling: [
          translate === undefined
            ? { type: 'operator_compose', systems: ['A', 'B'] }
            : { type: 'operator_compose', systems: ['A', 'B'], translate },
        ],
      }) as unknown as EsmFile

    const bare = flatten(withPlaceholder())
    const redundant = flatten(withPlaceholder({ 'A.x': 'B._var' }))
    expectExpr(redundant.equations[0]!.lhs, bare.equations[0]!.lhs)
    expectExpr(redundant.equations[0]!.rhs, bare.equations[0]!.rhs)
    expectExpr(bare.equations[0]!.rhs, add(mul('A.k', 'A.x'), mul('B.u', 'A.x')))
    expect(bare.equations).toHaveLength(1)
    expect(redundant.equations).toHaveLength(1)
  })

  it.each([
    ['a misspelled bare key', { z: 'y' }, 'A.z'],
    ['a misspelled bare value', { x: 'nope' }, 'B.nope'],
    ['a misspelled object value', { x: { var: 'nope', factor: 2 } }, 'B.nope'],
    ['a key in the wrong system', { y: 'y' }, 'A.y'],
    ['an `A._var` key', { 'A._var': 'B.y' }, 'A._var'],
    ['an `A._var` value', { x: 'A._var' }, 'A._var'],
  ])('refuses %s as unresolved_scoped_ref (§10.2)', (_what, translate, endpoint) => {
    const file = differentlyNamed(translate)
    let caught: unknown
    try {
      flatten(file)
    } catch (err) {
      caught = err
    }
    expect((caught as FlattenError).code).toBe('unresolved_scoped_ref')
    expect((caught as Error).message).toContain(`'${endpoint}'`)
    const errors = validate(file).structural_errors.filter((e) => e.path === '/coupling/0')
    expect(errors.map((e) => [e.code, (e.details as { reference: string }).reference])).toEqual([
      ['unresolved_scoped_ref', endpoint],
    ])
  })

  it('checks a nested translate endpoint only in its root component', () => {
    const file = differentlyNamed({ x: 'B.Column.y' })
    const b = file.models!.B
    file.models!.B = { variables: {}, equations: [], subsystems: { Column: b } }
    const hasOwn = vi.spyOn(Object, 'hasOwn')
    try {
      flatten(file)
      expect(hasOwn.mock.calls.filter(([, name]) => name === 'B.Column.y')).toHaveLength(1)
    } finally {
      hasOwn.mockRestore()
    }
  })

  it('accepts bare endpoints and the `_var` / `B._var` placeholder values (§10.2)', () => {
    expect(flatten(differentlyNamed({ x: 'y' })).equations).toHaveLength(1)
    for (const translate of [{ x: 'y' }, { x: '_var' }, { x: 'B._var' }]) {
      const file = differentlyNamed(translate)
      // B has no `_var` equation here, so a placeholder value merges nothing and
      // flatten refuses the entry, but not for an unresolved endpoint.
      try {
        flatten(file)
      } catch (err) {
        expect((err as FlattenError).code).not.toBe('unresolved_scoped_ref')
      }
      expect(validate(file).structural_errors.filter((e) => e.path === '/coupling/0')).toEqual([])
    }
  })
})

/**
 * `couple` connector transforms against their target's existing equations
 * (esm-spec §10.3, esm-libraries-spec §4.7.2): `additive` and `multiplicative`
 * need a `D(to)` tendency, `replacement` needs an unknown without one.
 */
describe('couple transforms require the right kind of target (§10.3)', () => {
  function coupled(to: string, transform: string): EsmFile {
    return {
      esm: '1.0.0',
      metadata: { name: 'multiplicative-tendency' },
      models: {
        A: {
          variables: { x: { type: 'unknown' }, s: { type: 'parameter', default: 3 } },
          equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 'x' }],
        },
        B: {
          variables: { y: { type: 'unknown' } },
          equations: [{ lhs: { op: 'D', args: ['y'], wrt: 't' }, rhs: 'y' }],
        },
      },
      coupling: [
        {
          type: 'couple',
          systems: ['A', 'B'],
          connector: { equations: [{ from: 'B.y', to, transform, expression: 'B.y' }] },
        },
      ],
    } as unknown as EsmFile
  }

  it('raises when `to` names a PARAMETER — it is never silently dropped', () => {
    expect(() => flatten(coupled('A.s', 'multiplicative'))).toThrow(
      CoupleMultiplicativeNoTendencyError,
    )
    try {
      flatten(coupled('A.s', 'multiplicative'))
      expect.unreachable('flatten should have raised')
    } catch (err) {
      expect(err).toBeInstanceOf(FlattenError)
      expect((err as CoupleMultiplicativeNoTendencyError).code).toBe(
        'couple_multiplicative_no_tendency',
      )
      // The diagnostic must NAME the target (§4.7.2).
      expect((err as Error).message).toContain('A.s')
    }
  })

  it('raises when `to` names nothing at all', () => {
    expect(() => flatten(coupled('A.nope', 'multiplicative'))).toThrow(
      CoupleMultiplicativeNoTendencyError,
    )
  })

  it('multiplies normally when `to` DOES carry a tendency', () => {
    const flat = flatten(coupled('A.x', 'multiplicative'))
    const eq = flat.equations.find((e) => sameExpr(e.lhs, D('A.x')))
    expect(eq).toBeDefined()
    expectExpr(eq!.rhs, mul('A.x', 'B.y'))
  })

  it('scales the D(to) tendency, never a later bare `to ~ g` equation', () => {
    const file = coupled('A.x', 'multiplicative') as unknown as {
      models: { A: { variables: Record<string, unknown>; equations: unknown[] } }
    }
    file.models.A.equations.push({ lhs: 'x', rhs: 3 })
    // Two equations for `x` are one too many for the flatten-time count
    // (esm-spec §4.9.4), so `w` keeps the counts equal; the rule under test is
    // only which of `x`'s equations the factor scales.
    file.models.A.variables.w = { type: 'unknown' }
    const flat = flatten(file as unknown as EsmFile)
    const tendency = flat.equations.find((e) => sameExpr(e.lhs, D('A.x')))
    const algebraic = flat.equations.find((e) => sameExpr(e.lhs, 'A.x'))
    expect(tendency).toBeDefined()
    expect(algebraic).toBeDefined()
    expectExpr(tendency!.rhs, mul('A.x', 'B.y'))
    expectExpr(algebraic!.rhs, 3)
  })

  it('adds to the D(to) tendency, never a later bare `to ~ g` equation', () => {
    const file = coupled('A.x', 'additive') as unknown as {
      models: { A: { variables: Record<string, unknown>; equations: unknown[] } }
    }
    file.models.A.equations.push({ lhs: 'x', rhs: 3 })
    // Keep the equation count equal as in the multiplicative case above.
    file.models.A.variables.w = { type: 'unknown' }
    const flat = flatten(file as unknown as EsmFile)
    const tendency = flat.equations.find((e) => sameExpr(e.lhs, D('A.x')))
    const algebraic = flat.equations.find((e) => sameExpr(e.lhs, 'A.x'))
    expect(tendency!.contributions!.map((c) => c.origins)).toEqual([
      [{ component: 'A' }],
      [{ coupling: 0 }],
    ])
    expectExpr(algebraic!.rhs, 3)
  })

  it.each([
    ['a parameter', 'A.s'],
    ['an undeclared name', 'A.nope'],
    ['an unknown with no equation', 'B.z'],
  ])('refuses `additive` onto %s — it neither creates a tendency nor drops', (_what, to) => {
    const file = coupled(to, 'additive') as unknown as {
      models: { B: { variables: Record<string, unknown> } }
    }
    file.models.B.variables.z = { type: 'unknown' }
    let caught: unknown
    try {
      flatten(file as unknown as EsmFile)
    } catch (err) {
      caught = err
    }
    expect(caught).toBeInstanceOf(CoupleAdditiveNoTendencyError)
    expect((caught as FlattenError).code).toBe('couple_additive_no_tendency')
    expect((caught as Error).message).toContain(to)
  })

  it('treats an absent or empty transform as `additive`', () => {
    expect(() => flatten(coupled('A.s', ''))).toThrow(CoupleAdditiveNoTendencyError)
    const flat = flatten(coupled('A.x', ''))
    const eq = flat.equations.find((e) => sameExpr(e.lhs, D('A.x')))
    expectExpr(eq!.rhs, { op: '+', args: ['A.x', 'B.y'] })
  })

  it('refuses `additive` onto an observed (shared fixture)', () => {
    const run = () => flatten(loadPath(fixturesDir('coupling', 'couple_additive_no_tendency.esm')))
    expect(run).toThrow(CoupleAdditiveNoTendencyError)
    expect(run).toThrow(/Atm\.ratio/)
  })

  it('adds to a wrapped tendency and refuses to replace it (shared fixture)', () => {
    const source = readFileSync(fixturesDir('coupling', 'couple_wrapped_tendency.esm'), 'utf8')
    const flat = flatten(loadString(source))
    expect(flat.equations).toHaveLength(1)
    expectExpr(flat.equations[0].rhs, { op: '+', args: [1, 'B.source'] })
    expect(() => flatten(loadString(source.replace('"additive"', '"replacement"')))).toThrow(
      CoupleReplacementNotAlgebraicError,
    )
  })

  it.each([
    ['a parameter', 'A.s'],
    ['an undeclared name', 'A.nope'],
    ['an unknown with a tendency', 'A.x'],
  ])('refuses `replacement` onto %s', (_what, to) => {
    let caught: unknown
    try {
      flatten(coupled(to, 'replacement'))
    } catch (err) {
      caught = err
    }
    expect(caught).toBeInstanceOf(CoupleReplacementNotAlgebraicError)
    expect((caught as FlattenError).code).toBe('couple_replacement_not_algebraic')
    expect((caught as Error).message).toContain(to)
  })

  it('refuses `replacement` onto an unknown an implicit equation mentions (shared fixture)', () => {
    let caught: unknown
    try {
      flatten(loadPath(fixturesDir('coupling', 'couple_replacement_implicit.esm')))
    } catch (err) {
      caught = err
    }
    expect(caught).toBeInstanceOf(CoupleReplacementNotAlgebraicError)
    expect((caught as FlattenError).code).toBe('couple_replacement_not_algebraic')
    expect((caught as Error).message).toContain('Atm.c')
  })

  it('replaces an observed definition and defines an undefined unknown', () => {
    const flat = flatten(
      loadPath(fixturesDir('conformance', 'term_provenance', 'fixtures', 'couple_replacement.esm')),
    )
    const ratio = flat.equations.filter((e) => sameExpr(e.lhs, 'Atm.ratio'))
    expect(ratio).toHaveLength(1)
    expectExpr(ratio[0].rhs, 'Ocean.R')
    expect(ratio[0].contributions!.map((c) => c.origins)).toEqual([[{ coupling: 0 }]])
    const mix = flat.equations.filter((e) => sameExpr(e.lhs, 'Atm.mix'))
    expect(mix).toHaveLength(1)
    expectExpr(mix[0].rhs, { op: '*', args: [2, 'Ocean.R'] })
    expect(mix[0].contributions!.map((c) => c.origins)).toEqual([[{ coupling: 0 }]])
    // The newly defined unknown is an observed now, no longer a state.
    expect(Object.keys(flat.observedVariables)).toContain('Atm.mix')
    expect(Object.keys(flat.stateVariables)).not.toContain('Atm.mix')
  })

  it('makes an arrayed unknown an observed alone when replacement defines it', () => {
    const file = coupled('B.z', 'replacement') as unknown as {
      index_sets?: unknown
      models: { B: { variables: Record<string, unknown> } }
    }
    file.models.B.variables.z = { type: 'unknown', shape: ['i'] }
    file.index_sets = { i: { kind: 'interval', size: 3 } }
    const flat = flatten(file as unknown as EsmFile)
    expect(Object.keys(flat.observedVariables)).toContain('B.z')
    expect(Object.keys(flat.stateVariables)).not.toContain('B.z')
  })

  it('makes a replacement definition visible to the next connector equation', () => {
    const file = coupled('B.z', 'replacement') as unknown as {
      models: { B: { variables: Record<string, unknown> } }
      coupling: Array<{ connector: { equations: unknown[] } }>
    }
    file.models.B.variables.z = { type: 'unknown' }
    file.coupling[0].connector.equations.push({
      from: 'A.x',
      to: 'B.z',
      transform: 'replacement',
      expression: 'A.x',
    })
    const flat = flatten(file as unknown as EsmFile)
    const z = flat.equations.filter((e) => sameExpr(e.lhs, 'B.z'))
    expect(z).toHaveLength(1)
    expectExpr(z[0].rhs, 'A.x')
  })
})

describe("the merged-away rename reaches a `join`'s plain STRINGS", () => {
  // A relational `join` names its `on` key columns and an `overlap` clause's
  // `src_env` / `tgt_env` envelope factors as STRINGS rather than as child
  // expressions, so `mapChildren` preserves them verbatim (that is what it is
  // for) and `substitute` never sees them — yet §4.7.5 step 2 namespaces them
  // like any other reference. A rename that DELETES a name has to reach them
  // the same way, or the join keeps pointing at a variable the flattened
  // system no longer declares (CONFORMANCE_SPEC §5.5.6, §5.35).
  const doc = {
    esm: '1.1.0',
    metadata: { name: 'join-merge' },
    index_sets: { rows: { size: 3 } },
    models: {
      Chem: {
        variables: {
          ozone: { type: 'unknown', default: 1.0 },
          k: { type: 'parameter', default: 1.0 },
        },
        equations: [{ lhs: { op: 'D', args: ['ozone'], wrt: 't' }, rhs: 'k' }],
      },
      Sink: {
        variables: {
          O3: { type: 'unknown', default: 2.0 },
          kd: { type: 'parameter', default: 1.0 },
        },
        equations: [{ lhs: { op: 'D', args: ['O3'], wrt: 't' }, rhs: 'kd' }],
      },
      Consumer: {
        variables: {
          total: { type: 'unknown', default: 0.0 },
          // A parameter: an arrayed unknown would need an equation of its own
          // for the flattened system to balance (esm-spec §4.9.4).
          col: { type: 'parameter', shape: ['rows'] },
        },
        equations: [
          {
            lhs: 'total',
            rhs: {
              op: 'faq',
              args: [{ op: '*', args: ['Sink.O3', 1.0] }],
              ranges: { i: { from: 'rows' } },
              reduce: 'sum',
              join: [
                {
                  on: [['Sink.O3', 'col']],
                  overlap: { src_env: ['Sink.O3'], tgt_env: ['col'] },
                },
              ],
            },
          },
        ],
      },
    },
    coupling: [
      {
        type: 'operator_compose',
        systems: ['Chem', 'Sink'],
        translate: { 'Chem.ozone': 'Sink.O3' },
      },
    ],
  } as unknown as EsmFile

  it('rewrites an `on` key column and an `overlap` envelope onto the survivor', () => {
    const flat = flatten(doc)
    expect(flat.metadata.mergedVariableRenames).toEqual({ 'Sink.O3': 'Chem.ozone' })
    const eq = flat.equations.find((e) => e.lhs === 'Consumer.total')
    expect(eq).toBeDefined()
    const clause = (eq!.rhs as unknown as { join: Array<Record<string, unknown>> }).join[0]!
    expect(clause.on).toEqual([['Chem.ozone', 'Consumer.col']])
    expect(clause.overlap).toEqual({ src_env: ['Chem.ozone'], tgt_env: ['Consumer.col'] })
  })
})

it('indexes scalar writers once when reporting a missing equation', () => {
  const names = Array.from({ length: 128 }, (_, i) => `x${i}`)
  const equations = names.slice(1).map((name) => ({ lhs: D(name), rhs: 0 }))
  const file = loadDocument({
    esm: '2.7.0',
    metadata: { name: 'missing scalar equation' },
    models: {
      M: {
        variables: Object.fromEntries(names.map((name) => [name, { type: 'unknown' }])),
        equations,
      },
    },
  })
  const derivatives = vi.spyOn(expressionChecks, 'countDerivatives')
  try {
    expect(() => flatten(file)).toThrow(
      expect.objectContaining({
        code: 'equation_count_mismatch',
        details: expect.objectContaining({ missing_equations_for: ['M.x0'] }),
      }),
    )
    expect(derivatives).toHaveBeenCalledTimes(equations.length)
  } finally {
    derivatives.mockRestore()
  }
})

// An unknown defined twice — `D(x) ~ k` beside `x ~ k*3` — is reported as such,
// naming the unknown and both equations, rather than by the bare count it
// causes (esm-spec §4.9.4 item 2, CONFORMANCE_SPEC §5.52).
it('names a doubly-defined unknown and both its equations', () => {
  const file = loadDocument({
    esm: '2.7.0',
    metadata: { name: 'both' },
    models: {
      M: {
        variables: {
          x: { type: 'unknown', units: '1', default: 0.0 },
          k: { type: 'parameter', units: '1/s', default: 1.0 },
        },
        equations: [
          { lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 'k' },
          { lhs: 'x', rhs: { op: '*', args: ['k', 3.0] } },
        ],
      },
    },
  })
  let error: unknown
  try {
    flatten(file)
  } catch (e) {
    error = e
  }
  expect(error).toBeInstanceOf(FlattenError)
  const err = error as FlattenError
  expect(err.code).toBe('equation_count_mismatch')
  expect(err.details).toMatchObject({ overtargeted: ['M.x'] })
  // Equations are quoted as Typst math, where `M.x` prints `M"."x`.
  expect(err.message).toContain('M.x is targeted by')
  expect(err.message).toContain('`(dif M"."x)/(dif t) ~ M"."k`')
  expect(err.message).toContain('and by `M"."x ~ M"."k dot 3`')
})

it('refuses a foreign axis dropped by a bare application inside twice', () => {
  const fixture = fixturesDir('conformance', 'flatten', 'fixtures', 'dropped_binding_mismatch.esm')
  const { models, ...doc } = JSON.parse(readFileSync(fixture, 'utf8'))
  models.M.operators.twice = { params: ['p'], body: { op: '+', args: ['p', 'p'] } }
  const eq = models.M.equations[0]
  eq.rhs = { op: 'apply_operator', args: [], name: 'twice', bindings: { p: eq.rhs } }
  const flat = flatten(loadString(JSON.stringify({ ...doc, models })))
  expect(flat.equations.map((e) => e.rhs)).toEqual([{ op: '+', args: ['M.x', 'M.x'] }, 'M.x'])
})
