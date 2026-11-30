/**
 * The special functions `gamma`, `loggamma`, `erf` and `erfc` arrive at esm
 * 2.6.0 (esm-spec §4.2 "Version gate"): a file declaring less that uses one is
 * refused at load, and saving a document that contains one raises its declared
 * version to 2.6.0 (§4.7 "Save-time version floors"). Also the §4.1 namespace
 * rule: a bare string that spells an op name is a variable reference.
 */
import { describe, expect, it } from 'vitest'
import { loadString } from './parse.js'
import { toJson } from './serialize.js'
import { readFixture } from './test-helpers.js'
import { validateText } from './validate.js'
import { ERROR_CODES } from './errors.js'
import { isCoreOp } from './op-registry.js'
import { parseMath, printMath } from './document/index.js'

const expectedErrors = JSON.parse(readFixture('invalid', 'expected_errors.json')) as Record<
  string,
  { resolver_error_code?: string }
>

/** The error `fn` throws, or undefined. */
function errorOf(fn: () => unknown): { code?: string; message?: string } | undefined {
  try {
    fn()
  } catch (e) {
    return e as { code?: string; message?: string }
  }
  return undefined
}

/** A one-equation document declaring `esm` whose right-hand side is `rhs`. */
function doc(esm: string, rhs: unknown): string {
  return JSON.stringify({
    esm,
    metadata: { name: 'gate' },
    models: {
      M: {
        variables: {
          x: { type: 'parameter', units: '1', default: 0.5 },
          y: { type: 'unknown', units: '1' },
        },
        equations: [{ lhs: 'y', rhs }],
      },
    },
  })
}

describe('special_function_version_too_old', () => {
  it('rejects the shared fixture with the pinned code', () => {
    const want = expectedErrors['special_function_version_too_old.esm'].resolver_error_code
    expect(want).toBe(ERROR_CODES.SPECIAL_FUNCTION_VERSION_TOO_OLD)
    const err = errorOf(() =>
      loadString(readFixture('invalid', 'special_function_version_too_old.esm')),
    )
    expect(err?.code).toBe(want)
    expect(err?.message).toContain('/models/M/equations/0/rhs/args/0/args/0')
  })

  it.each(['gamma', 'loggamma', 'erf', 'erfc'])('gates %s below 2.6.0 only', (op) => {
    const rhs = { op, args: ['x'] }
    expect(errorOf(() => loadString(doc('2.5.0', rhs)))?.code).toBe(
      ERROR_CODES.SPECIAL_FUNCTION_VERSION_TOO_OLD,
    )
    expect(() => loadString(doc('2.6.0', rhs))).not.toThrow()
  })

  it('does not gate a variable that is merely named like a special function', () => {
    const text = JSON.stringify({
      esm: '2.5.0',
      metadata: { name: 'gate' },
      models: {
        M: {
          variables: {
            gamma: { type: 'parameter', units: '1', default: 0.5 },
            y: { type: 'unknown', units: '1' },
          },
          equations: [{ lhs: 'y', rhs: { op: '*', args: [2, 'gamma'] } }],
        },
      },
    })
    expect(() => loadString(text)).not.toThrow()
  })

  it('raises the saved version to 2.6.0 and never lowers it', () => {
    const file = loadString(doc('2.6.0', { op: 'erf', args: ['x'] }))
    expect(JSON.parse(toJson({ ...file, esm: '2.5.0' })).esm).toBe('2.6.0')
    expect(JSON.parse(toJson(file)).esm).toBe('2.6.0')
    const plain = loadString(doc('2.5.0', { op: 'exp', args: ['x'] }))
    expect(JSON.parse(toJson(plain)).esm).toBe('2.5.0')
  })
})

describe('op names and variable names are distinct namespaces (esm-spec §4.1)', () => {
  it('validates a variable named gamma beside the gamma op', () => {
    const r = validateText(readFixture('valid', 'op_named_variable.esm'))
    expect(r.structural_errors).toEqual([])
    expect(r.is_valid).toBe(true)
  })

  it('reports an undeclared bare gamma as undefined_variable', () => {
    const r = validateText(readFixture('invalid', 'undefined_variable_named_like_op.esm'))
    expect(r.structural_errors.map((e) => [e.code, e.path])).toEqual([
      ['undefined_variable', '/models/TestModel/equations/0/rhs'],
    ])
  })

  it('follows observed dependencies through variables named gamma and erf', () => {
    const r = validateText(readFixture('invalid', 'observed_cycle_op_named_variable.esm'))
    expect(r.structural_errors.map((e) => [e.code, e.path])).toEqual([
      ['observed_cycle', '/models/M'],
    ])
  })

  it.each(['gamma', 'loggamma', 'erf', 'erfc'])(
    '%s is a core op, so no definition may take its name',
    (op) => {
      expect(isCoreOp(op)).toBe(true)
    },
  )

  it.each(['markdown', 'typst'] as const)(
    'the %s math surface keeps gamma and gamma(x) apart',
    (format) => {
      const e = { op: '*', args: ['gamma', { op: 'gamma', args: ['x'] }] }
      const text = printMath(e, ['gamma', 'x'], format)
      expect(parseMath(text, ['gamma', 'x'], format)).toEqual(e)
    },
  )
})
