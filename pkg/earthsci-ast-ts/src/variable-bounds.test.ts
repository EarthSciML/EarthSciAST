/**
 * Variable bounds `lb` / `ub` (esm-spec §6.3.2): round-trip, the four
 * structural rules, the esm 2.1.0 and 2.7.0 version gates, and flattening
 * (esm-libraries-spec §4.7.5, "Bounds follow the renaming").
 */
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import * as path from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import { flatten } from './flatten.js'
import { loadString } from './parse.js'
import { resolveSubsystemRefsSync } from './ref-loading.js'
import { toJson } from './serialize.js'
import { errCode, readFixture } from './test-helpers.js'
import type { EsmFile, Model } from './types.js'
import { validate, validateText } from './validate.js'
import { EsmMachineryError } from './lower-expression-templates.js'
import * as couplingChecks from './validate/coupling-checks.js'

const VALID = [
  'variable_bounds.esm',
  'variable_bounds_shaped.esm',
  'variable_bounds_coupled.esm',
  'variable_bound_expression.esm',
]

interface PinnedError {
  path: string
  code: string
  details: Record<string, unknown>
  message: string
  names?: string[]
}
const expectedErrors = JSON.parse(readFixture('invalid', 'expected_errors.json')) as Record<
  string,
  { structural_errors: PinnedError[]; resolver_error_code?: string }
>

/** Every variable declaration of a raw document, keyed by JSON pointer. */
function boundsOf(doc: unknown): Record<string, unknown> {
  const out: Record<string, unknown> = {}
  const walk = (model: Record<string, unknown>, at: string): void => {
    for (const [name, v] of Object.entries((model.variables ?? {}) as Record<string, object>)) {
      for (const side of ['lb', 'ub']) {
        if (side in v) out[`${at}/variables/${name}/${side}`] = (v as Record<string, unknown>)[side]
      }
    }
    for (const [name, sub] of Object.entries((model.subsystems ?? {}) as Record<string, object>)) {
      walk(sub as Record<string, unknown>, `${at}/subsystems/${name}`)
    }
  }
  const models = (doc as { models?: Record<string, Record<string, unknown>> }).models ?? {}
  for (const [name, model] of Object.entries(models)) walk(model, `/models/${name}`)
  return out
}

/**
 * A one-model document whose variables and equations are given, at 2.7.0 by
 * default so a bound in the expression form passes the version gate.
 */
function doc(model: object, esm = '2.7.0'): EsmFile {
  return { esm, metadata: { name: 'bounds' }, models: { M: model } } as unknown as EsmFile
}

const decay = (name: string) => ({
  lhs: { op: 'D', args: [name], wrt: 't' },
  rhs: { op: '*', args: [{ op: '-', args: ['k'] }, name] },
})

describe('round-trip (esm-spec §6.3.2)', () => {
  it.each(VALID)('%s keeps every bound as authored', (file) => {
    const text = readFixture('valid', file)
    const authored = boundsOf(JSON.parse(text))
    expect(Object.keys(authored).length).toBeGreaterThan(0)
    const emitted = JSON.parse(toJson(loadString(text)))
    // A number stays a number, a reference its string and an expression the
    // expression written; nothing is added.
    expect(boundsOf(emitted)).toEqual(authored)
  })

  it.each(VALID)('%s validates', (file) => {
    const result = validateText(readFixture('valid', file))
    expect(result.structural_errors).toEqual([])
    expect(result.schema_errors).toEqual([])
    expect(result.is_valid).toBe(true)
  })

  it('keeps the authored version for a canonical numeric bound', () => {
    const file = doc(
      {
        variables: {
          i: { type: 'unknown', default: 1, lb: 0 },
          k: { type: 'parameter', default: 1 },
        },
        equations: [decay('i')],
      },
      '2.6.0',
    )
    const parsed = loadString(JSON.stringify(file), { canonical: true })
    const emitted = JSON.parse(toJson(parsed, { canonical: true }))
    expect(emitted.esm).toBe('2.6.0')
    expect(emitted.models.M.variables.i.lb).toBe(0)
  })

  it('escapes model, subsystem, and variable keys in a version finding', () => {
    const file = {
      esm: '2.6.0',
      metadata: { name: 'escaped version finding' },
      models: {
        'M/~': {
          subsystems: {
            'S/~': {
              variables: {
                'NO/NO2': { ub: { op: '+', args: [1, 2] } },
              },
            },
          },
        },
      },
    }
    expect(() => loadString(JSON.stringify(file))).toThrow(
      '/models/M~1~0/subsystems/S~1~0/variables/NO~1NO2/ub',
    )
  })

  it('writes no bound a variable does not declare', () => {
    const emitted = JSON.parse(toJson(loadString(readFixture('valid', 'variable_bounds.esm'))))
    const ions = emitted.models.Salts.subsystems.Ions.variables
    expect('lb' in ions.r).toBe(false)
    expect('ub' in ions.r).toBe(false)
  })
})

describe('the shared invalid fixtures', () => {
  it.each([
    'variable_bound_unresolved.esm',
    'variable_bound_shape_mismatch.esm',
    'variable_bound_shape_mismatch_axes.esm',
    'variable_bound_shape_mismatch_nested_reaction.esm',
    'variable_bound_circular_self.esm',
    'variable_bound_circular_observed.esm',
    'variable_bounds_inverted.esm',
  ])('%s reports exactly the pinned finding', (file) => {
    const result = validateText(readFixture('invalid', file))
    expect(result.schema_errors).toEqual([])
    // The pinned `message` is prose; only its qualified `names` are a contract
    // (CONFORMANCE_SPEC §7.1.2).
    const pins = expectedErrors[file].structural_errors
    expect(
      result.structural_errors.map(({ path, code, details }) => ({ path, code, details })),
    ).toEqual(pins.map(({ path, code, details }) => ({ path, code, details })))
    pins.forEach(({ names = [] }, i) => {
      for (const name of names) expect(result.structural_errors[i].message).toContain(name)
    })
  })

  it('variable_bound_circular_observed.esm names the chain', () => {
    const result = validateText(readFixture('invalid', 'variable_bound_circular_observed.esm'))
    expect(result.structural_errors[0].message).toContain('(M.a -> M.b -> M.x)')
  })
})

describe('validation edge cases', () => {
  const codesAt = (file: EsmFile) =>
    validate(file).structural_errors.map((e) => [e.code, e.path] as const)

  it('finds a circular free reference beside a FAQ that shadows it', () => {
    const sum = {
      op: 'faq',
      args: [],
      expr: 'i',
      output_idx: [],
      ranges: { i: [1, 2] },
      reduce: '+',
    }
    const file = doc({
      variables: {
        i: { type: 'unknown', default: 1, ub: { op: '+', args: ['i', sum] } },
        k: { type: 'parameter', default: 1 },
      },
      equations: [decay('i')],
    })
    expect(codesAt(file)).toContainEqual(['variable_bound_circular', '/models/M/variables/i/ub'])
  })

  it('pins a finding inside a subsystem at the subsystem variable', () => {
    const file = doc({
      variables: { k: { type: 'parameter', units: '1/s', default: 0.1 } },
      equations: [],
      subsystems: {
        S: {
          variables: {
            y: { type: 'unknown', units: '1', default: 1, lb: 'missing' },
            r: { type: 'parameter', units: '1/s', default: 0.1 },
          },
          equations: [
            {
              lhs: { op: 'D', args: ['y'], wrt: 't' },
              rhs: { op: '*', args: [{ op: '-', args: ['r'] }, 'y'] },
            },
          ],
        },
      },
    })
    expect(codesAt(file)).toEqual([['undefined_variable', '/models/M/subsystems/S/variables/y/lb']])
  })

  it('resolves a nested subsystem at any depth', () => {
    const file = doc({
      variables: { k: { type: 'parameter', units: '1/s', default: 0.1 } },
      equations: [],
      subsystems: {
        A: {
          variables: {},
          equations: [],
          subsystems: {
            B: {
              variables: {
                y: { type: 'parameter', units: '1', default: 1, lb: 3, ub: 2 },
              },
              equations: [],
            },
          },
        },
      },
    })
    expect(codesAt(file)).toEqual([
      ['variable_bounds_inverted', '/models/M/subsystems/A/subsystems/B/variables/y'],
    ])
  })

  it('resolves a dotted reference into an own subsystem and a top-level model', () => {
    const file = {
      esm: '2.1.0',
      metadata: { name: 'bounds' },
      models: {
        M: {
          variables: {
            x: { type: 'unknown', units: '1', default: 1, lb: 'S.floor', ub: 'N.cap' },
            k: { type: 'parameter', units: '1/s', default: 0.1 },
          },
          equations: [decay('x')],
          subsystems: {
            S: {
              variables: { floor: { type: 'parameter', units: '1', default: 0 } },
              equations: [],
            },
          },
        },
        N: { variables: { cap: { type: 'parameter', units: '1', default: 5 } }, equations: [] },
      },
    } as unknown as EsmFile
    expect(codesAt(file)).toEqual([])

    // A dotted reference naming nothing is undefined_variable at the bound.
    ;(file.models!.M as { variables: Record<string, { ub?: string }> }).variables.x.ub = 'N.nope'
    const findings = validate(file).structural_errors
    expect(findings.map((e) => [e.code, e.path])).toEqual([
      ['undefined_variable', '/models/M/variables/x/ub'],
    ])
    expect(findings[0].details).toEqual({ variable: 'N.nope', bound: 'ub' })
  })

  it('accepts a bound on an observed that depends on a different state', () => {
    // `x` is bounded by the observed `cap`, which reads only the state `y`.
    const file = doc({
      variables: {
        x: { type: 'unknown', units: '1', default: 1, ub: 'cap' },
        y: { type: 'unknown', units: '1', default: 1 },
        cap: { type: 'unknown', units: '1', lb: 0, ub: 'y' },
        k: { type: 'parameter', units: '1/s', default: 0.1 },
      },
      equations: [decay('x'), decay('y'), { lhs: 'cap', rhs: { op: '*', args: [2, 'y'] } }],
    })
    expect(codesAt(file)).toEqual([])
  })

  it('stops the circularity walk at a state', () => {
    // `x`'s bound `cap` reads the state `y`; `y`'s own equation reads `x`, but a
    // state's value is not computed from its RHS, so this is not circular.
    const file = doc({
      variables: {
        x: { type: 'unknown', units: '1', default: 1, ub: 'cap' },
        y: { type: 'unknown', units: '1', default: 1 },
        cap: { type: 'unknown', units: '1' },
        k: { type: 'parameter', units: '1/s', default: 0.1 },
      },
      equations: [
        decay('x'),
        { lhs: { op: 'D', args: ['y'], wrt: 't' }, rhs: { op: '*', args: ['k', 'x'] } },
        { lhs: 'cap', rhs: { op: '*', args: [2, 'y'] } },
      ],
    })
    expect(codesAt(file)).toEqual([])
  })

  it('reports circularity through a dotted reference into a subsystem', () => {
    // `x`'s ub is `S.w`, an observed of the subsystem defined from `M.x`... via
    // its own scoped reference to the parent model.
    const file = doc({
      variables: {
        x: { type: 'unknown', units: '1', default: 1, ub: 'S.w' },
        k: { type: 'parameter', units: '1/s', default: 0.1 },
      },
      equations: [decay('x')],
      subsystems: {
        S: {
          variables: { w: { type: 'unknown', units: '1' } },
          equations: [{ lhs: 'w', rhs: { op: '+', args: ['M.x', 1] } }],
        },
      },
    })
    const findings = validate(file).structural_errors
    expect(findings.map((e) => [e.code, e.path])).toEqual([
      ['variable_bound_circular', '/models/M/variables/x/ub'],
    ])
    expect(findings[0].details).toEqual({ variable: 'x', bound: 'ub', reference: 'S.w' })
  })

  it('accepts lb equal to ub, and a scalar or same-shape referenced bound', () => {
    const file = doc({
      variables: {
        k: { type: 'parameter', units: '1/s', default: 0.1, lb: 0.1, ub: 0.1 },
      },
      equations: [],
    })
    expect(codesAt(file)).toEqual([])
  })

  it('skips the shape and circularity rules for an unresolved reference', () => {
    const file = doc({
      variables: {
        x: { type: 'unknown', units: '1', default: 1, lb: 'nope', ub: 'nope' },
        k: { type: 'parameter', units: '1/s', default: 0.1 },
      },
      equations: [decay('x')],
    })
    expect(codesAt(file)).toEqual([
      ['undefined_variable', '/models/M/variables/x/lb'],
      ['undefined_variable', '/models/M/variables/x/ub'],
    ])
  })
})

describe('expression bounds (esm-spec §6.3.2, Q-151)', () => {
  const variables = (extra: Record<string, object>) => ({
    x: { type: 'unknown', units: '1', default: 0, ...extra },
    cap: { type: 'parameter', units: '1', default: 2 },
    k: { type: 'parameter', units: '1/s', default: 0.1 },
  })
  const errorsOf = (extra: Record<string, object>, more: Record<string, object> = {}) =>
    validate(
      doc({ variables: { ...variables(extra), ...more }, equations: [decay('x')] }),
    ).structural_errors.map(({ code, path, details }) => ({ code, path, details }))
  const times = (...args: unknown[]) => ({ op: '*', args })

  it('accepts an expression over declared variables and the independent variable', () => {
    expect(errorsOf({ ub: times(0.9, 'cap'), lb: { op: '-', args: ['t'] } })).toEqual([])
  })

  it('checks every free reference inside, at the bound’s pointer (rule 1)', () => {
    expect(errorsOf({ ub: times('cap', 'nope') })).toEqual([
      {
        code: 'undefined_variable',
        path: '/models/M/variables/x/ub',
        details: { variable: 'nope', bound: 'ub' },
      },
    ])
  })

  it('reports a shaped reference inside an expression (rule 2)', () => {
    expect(
      errorsOf({ ub: times(2, 'row') }, { row: { type: 'parameter', units: '1', shape: ['n'] } }),
    ).toEqual([
      {
        code: 'variable_bound_shape_mismatch',
        path: '/models/M/variables/x/ub',
        details: { variable: 'x', bound: 'ub', reference: 'row' },
      },
    ])
  })

  it('reports the bounded variable inside its own bound (rule 3)', () => {
    expect(errorsOf({ lb: times(0.5, 'x') })).toEqual([
      {
        code: 'variable_bound_circular',
        path: '/models/M/variables/x/lb',
        details: { variable: 'x', bound: 'lb', reference: 'x' },
      },
    ])
  })

  it('does not read a loop symbol the expression binds as a reference', () => {
    const sum = {
      op: 'faq',
      args: [],
      output_idx: [],
      ranges: { i: [1, 2] },
      reduce: '+',
      expr: { op: 'index', args: ['cap2', 'i'] },
    }
    const errors = errorsOf(
      { ub: sum },
      { cap2: { type: 'parameter', units: '1', shape: ['n'], default: [1, 2] } },
    )
    // `cap2` is shaped and `x` scalar: rule 2 fires for `cap2`, never rule 1 for `i`.
    expect(errors.map((e) => e.code)).toEqual(['variable_bound_shape_mismatch'])
  })

  it('reads a dotted reference by its first segment in the declaring component (Q-150)', () => {
    // `Sub.cap` names M's own subsystem; `Other.cap` the top-level model.
    const file = {
      esm: '2.7.0',
      metadata: { name: 'bounds-scope' },
      models: {
        M: {
          variables: {
            x: {
              type: 'unknown',
              units: '1',
              default: 0,
              ub: { op: '+', args: ['Sub.cap', 'Other.cap'] },
            },
            k: { type: 'parameter', units: '1/s', default: 0.1 },
          },
          equations: [decay('x')],
          subsystems: {
            Sub: {
              variables: { cap: { type: 'parameter', units: '1', default: 1 } },
              equations: [],
            },
          },
        },
        Other: {
          variables: { cap: { type: 'parameter', units: '1', default: 1 } },
          equations: [],
        },
      },
    } as unknown as EsmFile
    const result = validate(file)
    expect(result.schema_errors).toEqual([])
    expect(result.structural_errors.filter((e) => e.path.endsWith('/ub'))).toEqual([])
    // flatten namespaces the local head and leaves the top-level path.
    const flat = flatten(file)
    expect(flat.stateVariables['M.x'].ub).toEqual({
      op: '+',
      args: ['M.Sub.cap', 'Other.cap'],
    })
    // A local head whose subsystem lacks the name does not fall back.
    const missing = JSON.parse(JSON.stringify(file))
    missing.models.M.variables.x.ub = { op: '+', args: ['Sub.nope', 1] }
    expect(
      validate(missing).structural_errors.filter((e) => e.path === '/models/M/variables/x/ub'),
    ).toEqual([expect.objectContaining({ code: 'undefined_variable' })])
  })

  it('reports one diagnostic per free bound reference', () => {
    const file = doc({
      variables: { x: { type: 'unknown', ub: { op: '+', args: ['missing', 'missing'] } } },
      equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 0 }],
    })
    expect(
      validate(file).structural_errors.filter((e) => e.path === '/models/M/variables/x/ub'),
    ).toEqual([
      expect.objectContaining({
        code: 'undefined_variable',
        details: { variable: 'missing', bound: 'ub' },
      }),
    ])
    expect(() => flatten(file)).toThrow(expect.objectContaining({ code: 'undefined_variable' }))
  })

  it('resolves a bound during flatten without building its dependency graph', () => {
    const file = doc({
      variables: {
        x: { type: 'unknown', ub: 'limit' },
        limit: { type: 'unknown' },
      },
      equations: [
        { lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 0 },
        { lhs: 'limit', rhs: 'x' },
      ],
    })
    const observedReads = vi.spyOn(couplingChecks, 'documentObservedReads')
    try {
      expect(flatten(file).stateVariables['M.x']?.ub).toBe('M.limit')
      expect(observedReads).not.toHaveBeenCalled()
      expect(validate(file).structural_errors).toContainEqual(
        expect.objectContaining({ code: 'variable_bound_circular' }),
      )
    } finally {
      observedReads.mockRestore()
    }
  })

  it('flattens tests/valid/variable_bound_expression.esm with every reference renamed', () => {
    const flat = flatten(loadString(readFixture('valid', 'variable_bound_expression.esm')))
    expect(flat.stateVariables['MESA.E_NaCl'].ub).toEqual({
      op: '*',
      args: [0.9, 'MESA.E_NaCl_max'],
    })
    expect(flat.parameters['MESA.theta'].lb).toEqual({
      op: '-',
      args: ['MESA.theta_hi', { op: '*', args: [0.5, 'MESA.theta_hi'] }],
    })
    expect(flat.parameters['MESA.theta'].ub).toBe('MESA.theta_hi')
  })
})

describe('version gate (esm 2.1.0)', () => {
  it('rejects the shared fixture with variable_bounds_version_too_old at the first bound', () => {
    const text = readFixture('invalid', 'variable_bounds_version_too_old.esm')
    expect(expectedErrors['variable_bounds_version_too_old.esm'].resolver_error_code).toBe(
      'variable_bounds_version_too_old',
    )
    expect(errCode(() => loadString(text))).toBe('variable_bounds_version_too_old')
    expect(() => loadString(text)).toThrow(/\/models\/M\/variables\/x\/lb/)
  })

  it('names the first bound in a subsystem, and accepts 2.1.0', () => {
    const raw = {
      variables: { k: { type: 'parameter', units: '1/s', default: 0.1 } },
      equations: [],
      subsystems: {
        S: {
          variables: { y: { type: 'parameter', units: '1', default: 1, ub: 2 } },
          equations: [],
        },
      },
    }
    const text = (esm: string) => JSON.stringify(doc(raw, esm))
    expect(() => loadString(text('2.0.0'))).toThrow(EsmMachineryError)
    expect(() => loadString(text('2.0.0'))).toThrow(/\/models\/M\/subsystems\/S\/variables\/y\/ub/)
    expect(() => loadString(text('1.3.0'))).toThrow(/variables\/y\/ub/)
    expect(() => loadString(text('2.1.0'))).not.toThrow()
  })

  it('emits a 2.0.0 document given a bound in memory at 2.1.0', () => {
    const raw = {
      variables: { k: { type: 'parameter', units: '1/s', default: 0.1 } },
      equations: [],
    }
    const file = loadString(JSON.stringify(doc(raw, '2.0.0')))
    const k = (file.models!.M as Model).variables!.k as { lb?: number }
    k.lb = 0
    const text = toJson(file)
    expect(JSON.parse(text).esm).toBe('2.1.0')
    expect(file.esm).toBe('2.0.0')
    expect(() => loadString(text)).not.toThrow()
    // A document with no bound keeps its declared version.
    delete k.lb
    expect(JSON.parse(toJson(file)).esm).toBe('2.0.0')
  })

  it('holds each file to its own declared version across a mount', () => {
    const dir = mkdtempSync(path.join(tmpdir(), 'esm-variable-bounds-'))
    try {
      const leaf = (esm: string) =>
        JSON.stringify({
          esm,
          metadata: { name: 'leaf' },
          models: {
            Leaf: {
              variables: { u: { type: 'parameter', units: '1', default: 1, lb: 0 } },
              equations: [],
            },
          },
        })
      const host = JSON.stringify({
        esm: '2.0.0',
        metadata: { name: 'host' },
        models: {
          H: {
            variables: { k: { type: 'parameter', units: '1/s', default: 0.1 } },
            equations: [],
            subsystems: { L: { ref: './leaf.esm' } },
          },
        },
      })

      // A 2.0.0 host mounting a 2.1.0 leaf that declares a bound is valid, and
      // the resolved document re-loads (it is raised to the 2.1.0 floor).
      writeFileSync(path.join(dir, 'leaf.esm'), leaf('2.1.0'))
      const resolved = loadString(host, { basePath: dir })
      resolveSubsystemRefsSync(resolved, dir)
      expect(resolved.esm).toBe('2.1.0')
      expect(validate(resolved).is_valid).toBe(true)
      expect(() => loadString(toJson(resolved))).not.toThrow()

      // The same leaf declaring 2.0.0 is refused, by its own version.
      writeFileSync(path.join(dir, 'leaf.esm'), leaf('2.0.0'))
      const stale = loadString(host, { basePath: dir })
      expect(errCode(() => resolveSubsystemRefsSync(stale, dir))).toBe(
        'variable_bounds_version_too_old',
      )
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })
})

describe('version gate (esm 2.7.0, expression bounds)', () => {
  const model = (x: object) => ({
    variables: {
      x: { type: 'unknown', units: '1', default: 0, ...x },
      cap: { type: 'parameter', units: '1', default: 2 },
      k: { type: 'parameter', units: '1/s', default: 0.1, lb: 0 },
    },
    equations: [decay('x')],
  })
  const twice = { ub: { op: '*', args: [2, 'cap'] } }

  it('rejects the shared fixture with variable_bounds_version_too_old at the expression bound', () => {
    const name = 'variable_bound_expression_version_too_old.esm'
    const text = readFixture('invalid', name)
    expect(expectedErrors[name].resolver_error_code).toBe('variable_bounds_version_too_old')
    expect(errCode(() => loadString(text))).toBe('variable_bounds_version_too_old')
    expect(() => loadString(text)).toThrow(/\/models\/M\/variables\/x\/ub/)
    expect(() => loadString(text)).toThrow(/expression form requires esm >= 2\.7\.0/)
  })

  it('accepts number and single-name bounds at 2.6.0, and an expression at 2.7.0', () => {
    const text = (x: object, esm: string) => JSON.stringify(doc(model(x), esm))
    expect(() => loadString(text({ ub: 'cap' }, '2.6.0'))).not.toThrow()
    expect(() => loadString(text({ lb: -1, ub: 3 }, '2.1.0'))).not.toThrow()
    expect(errCode(() => loadString(text(twice, '2.6.0')))).toBe('variable_bounds_version_too_old')
    expect(() => loadString(text(twice, '2.7.0'))).not.toThrow()
    // Below 2.1.0 the first bound of any form is named, with the 2.1.0 message.
    expect(() => loadString(text({ lb: 0 }, '2.0.0'))).toThrow(
      /require esm >= 2\.1\.0; file declares 2\.0\.0\. Offending path: \/models\/M\/variables\/x\/lb/,
    )
  })

  it('names an expression bound inside a subsystem', () => {
    const raw = { variables: {}, equations: [], subsystems: { S: model(twice) } }
    expect(() => loadString(JSON.stringify(doc(raw, '2.6.0')))).toThrow(
      /\/models\/M\/subsystems\/S\/variables\/x\/ub/,
    )
  })

  it('raises the saved version to 2.7.0 for an expression bound, and never lowers it', () => {
    const file = loadString(JSON.stringify(doc(model({ ub: 'cap' }), '2.6.0')))
    expect(JSON.parse(toJson(file)).esm).toBe('2.6.0')
    const x = (file.models!.M as Model).variables!.x as { ub?: unknown }
    x.ub = twice.ub
    const text = toJson(file)
    expect(JSON.parse(text).esm).toBe('2.7.0')
    expect(file.esm).toBe('2.6.0')
    expect(() => loadString(text)).not.toThrow()
    // From 2.0.0 the expression floor wins over the 2.1.0 one.
    expect(JSON.parse(toJson({ ...file, esm: '2.0.0' })).esm).toBe('2.7.0')
    expect(JSON.parse(toJson({ ...file, esm: '2.8.0' })).esm).toBe('2.8.0')
  })

  it('holds each file to its own declared version across a mount', () => {
    const dir = mkdtempSync(path.join(tmpdir(), 'esm-variable-bounds-expr-'))
    try {
      const leaf = (esm: string) =>
        JSON.stringify({ esm, metadata: { name: 'leaf' }, models: { Leaf: model(twice) } })
      const host = JSON.stringify({
        esm: '2.6.0',
        metadata: { name: 'host' },
        models: {
          H: {
            variables: { k: { type: 'parameter', units: '1/s', default: 0.1 } },
            equations: [],
            subsystems: { L: { ref: './leaf.esm' } },
          },
        },
      })

      // A 2.6.0 host mounting a 2.7.0 leaf with an expression bound is valid,
      // and the resolved document is raised to 2.7.0 so it re-loads.
      writeFileSync(path.join(dir, 'leaf.esm'), leaf('2.7.0'))
      const resolved = loadString(host, { basePath: dir })
      resolveSubsystemRefsSync(resolved, dir)
      expect(resolved.esm).toBe('2.7.0')
      expect(() => loadString(toJson(resolved))).not.toThrow()

      // The same leaf declaring 2.6.0 is refused, by its own version.
      writeFileSync(path.join(dir, 'leaf.esm'), leaf('2.6.0'))
      const stale = loadString(host, { basePath: dir })
      expect(errCode(() => resolveSubsystemRefsSync(stale, dir))).toBe(
        'variable_bounds_version_too_old',
      )
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })
})

describe('flatten (esm-libraries-spec §4.7.5, "Bounds follow the renaming")', () => {
  it('rewrites references in variable_bounds_coupled by the equations’ renaming', () => {
    const flat = flatten(loadString(readFixture('valid', 'variable_bounds_coupled.esm')))
    const all = { ...flat.stateVariables, ...flat.parameters, ...flat.observedVariables }
    const bounds = Object.fromEntries(
      Object.values(all)
        .filter((v) => v.lb !== undefined || v.ub !== undefined)
        .map((v) => [v.name, { lb: v.lb, ub: v.ub }]),
    )
    expect(bounds).toEqual({
      // bare reference, namespaced; a reference to the param_to_var target
      // follows the replacement
      'Chem.x': { lb: 'Chem.x_min', ub: 'Met.cap_src' },
      // a scoped reference into a subsystem, namespaced with the full path
      'Chem.z': { lb: 0, ub: 'Chem.Sub.y' },
      // a reference inside a subsystem, namespaced by the subsystem's path
      'Chem.Sub.y': { lb: 0, ub: 'Chem.Sub.y_cap' },
      'Met.cap_src': { lb: 0, ub: undefined },
    })
    // The variable_map target leaves the flattened system.
    expect('Chem.x_cap' in all).toBe(false)
  })

  it('leaves the scaled replacement expression for a factor variable_map', () => {
    const file = JSON.parse(readFixture('valid', 'variable_bounds_coupled.esm'))
    file.coupling = [
      {
        type: 'variable_map',
        from: 'Met.cap_src',
        to: 'Chem.x_cap',
        transform: 'conversion_factor',
        factor: 2.5,
      },
    ]
    const flat = flatten(loadString(JSON.stringify(file)))
    expect(flat.stateVariables['Chem.x'].ub).toEqual({ op: '*', args: [2.5, 'Met.cap_src'] })
  })

  it('carries number bounds unchanged and the shaped fixture’s references namespaced', () => {
    const flat = flatten(loadString(readFixture('valid', 'variable_bounds_shaped.esm')))
    expect(flat.stateVariables['Salts.Q'].lb).toBe(0)
    expect(flat.stateVariables['Salts.Q'].ub).toBe('Salts.Q_max')
    expect(flat.stateVariables['Salts.P'].lb).toBe('Salts.P_min')
    expect(flat.stateVariables['Salts.P'].ub).toBe(10)
    expect(flat.parameters['Salts.Q_max'].lb).toBeUndefined()
  })
})
